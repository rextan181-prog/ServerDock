use crate::models::{ExternalPortResult, NetworkDiagnostics};
use serde::Deserialize;
use std::net::{IpAddr, UdpSocket};
use std::time::Duration;

pub fn get_lan_ip() -> String {
    if let Ok(socket) = UdpSocket::bind("0.0.0.0:0") {
        if socket.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = socket.local_addr() {
                return addr.ip().to_string();
            }
        }
    }
    "127.0.0.1".to_string()
}

pub async fn fetch_external_ip() -> Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    let resp = client
        .get("https://api.ipify.org?format=text")
        .send()
        .await
        .map_err(|e| format!("Failed to reach IP lookup service: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("IP lookup returned HTTP {}", resp.status()));
    }

    let bytes = limited_response(resp, 128).await?;
    let ip =
        std::str::from_utf8(&bytes).map_err(|_| "Некорректный ответ IP сервиса".to_string())?;
    let address = ip
        .trim()
        .parse::<IpAddr>()
        .map_err(|_| "Сервис вернул некорректный IP".to_string())?;
    Ok(address.to_string())
}

async fn limited_response(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, String> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err("Слишком большой ответ сетевого сервиса".into());
    }
    let mut buffer = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if chunk.len() > limit.saturating_sub(buffer.len()) {
            return Err("Слишком большой ответ сетевого сервиса".into());
        }
        buffer.extend_from_slice(&chunk);
    }
    Ok(buffer)
}

pub async fn get_diagnostics(
    port: u16,
    fetch_external: bool,
) -> Result<NetworkDiagnostics, String> {
    let lan_ip = get_lan_ip();
    let (local_port_listening, listening_pid) = check_local_port_listening(port);
    let external_ip = if fetch_external {
        fetch_external_ip().await.ok()
    } else {
        None
    };

    Ok(NetworkDiagnostics {
        port,
        lan_ip,
        external_ip,
        local_port_listening,
        listening_pid,
    })
}

#[derive(Deserialize)]
struct PortCheckerResponse {
    reachable: Option<bool>,
}

pub async fn check_external_port(port: u16) -> Result<ExternalPortResult, String> {
    let (local_listening, _) = check_local_port_listening(port);
    if !local_listening {
        return Ok(ExternalPortResult {
            port,
            external_ip: None,
            reachable: Some(false),
            message: format!(
                "Порт {port} сейчас не слушается локально. Сначала запустите сервер, чтобы сервис проверки смог до него достучаться."
            ),
        });
    }

    let external_ip = fetch_external_ip().await.ok();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("ServerDock/0.1")
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    // Attempt external TCP probe via ifconfig.co port endpoint
    let url = format!("https://ifconfig.co/port/{port}");
    match client.get(&url).send().await {
        Ok(resp) if resp.status().is_success() => {
            if let Ok(parsed) = limited_response(resp, 64 * 1024).await.and_then(|body| serde_json::from_slice::<PortCheckerResponse>(&body).map_err(|e| e.to_string())) {
                if let Some(reachable) = parsed.reachable {
                    let message = if reachable {
                        format!(
                            "Порт {port} открыт и доступен из интернета ({})",
                            external_ip.as_deref().unwrap_or("внешний IP")
                        )
                    } else {
                        format!(
                            "Порт {port} недоступен снаружи. Проверьте проброс порта (Port Forwarding) на роутере, Windows Firewall или наличие CGNAT у провайдера."
                        )
                    };
                    return Ok(ExternalPortResult {
                        port,
                        external_ip,
                        reachable: Some(reachable),
                        message,
                    });
                }
            }
            Ok(ExternalPortResult {
                port,
                external_ip,
                reachable: None,
                message: "Внешний сервис проверки вернул нестандартный ответ.".to_string(),
            })
        }
        Ok(resp) => Ok(ExternalPortResult {
            port,
            external_ip,
            reachable: None,
            message: format!(
                "Внешний сервис проверки порта временно ответил кодом {}. Локально порт {port} слушается (OK).",
                resp.status()
            ),
        }),
        Err(err) => Ok(ExternalPortResult {
            port,
            external_ip,
            reachable: None,
            message: format!(
                "Не удалось связаться с внешним сервисом проверки ({err}). Локально порт {port} слушается (OK)."
            ),
        }),
    }
}

#[cfg(windows)]
pub fn check_local_port_listening(port: u16) -> (bool, Option<u32>) {
    use std::{ffi::c_void, mem::size_of};
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    if port == 0 {
        return (false, None);
    }
    const MAX_TABLE: usize = 64 * 1024 * 1024;
    const LISTEN: u32 = 2;
    fn query(family: u32) -> Option<(Vec<u32>, usize)> {
        let mut size = 0u32;
        let status = unsafe {
            GetExtendedTcpTable(
                std::ptr::null_mut(),
                &mut size,
                0,
                family,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if status != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
        for _ in 0..3 {
            let needed = size as usize;
            if !(size_of::<u32>()..=MAX_TABLE).contains(&needed) {
                return None;
            }
            let mut buffer = vec![0u32; needed.div_ceil(size_of::<u32>())];
            let status = unsafe {
                GetExtendedTcpTable(
                    buffer.as_mut_ptr().cast::<c_void>(),
                    &mut size,
                    0,
                    family,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            if status == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            let written = size as usize;
            if status != NO_ERROR || written < 4 || written > buffer.len() * size_of::<u32>() {
                return None;
            }
            return Some((buffer, written));
        }
        None
    }
    // Never form a reference to a C variable-tail table: an empty table may
    // contain only its four-byte count. Check byte bounds for every row first.
    fn find<Row: Copy>(
        table: &(Vec<u32>, usize),
        mut predicate: impl FnMut(Row) -> Option<u32>,
    ) -> Option<u32> {
        let count = *table.0.first()? as usize;
        let stride = size_of::<Row>();
        if stride == 0 || count > table.1.saturating_sub(4) / stride {
            return None;
        }
        let base = table.0.as_ptr().cast::<u8>();
        for i in 0..count {
            let row = unsafe { std::ptr::read_unaligned(base.add(4 + i * stride).cast::<Row>()) };
            if let Some(pid) = predicate(row) {
                return Some(pid);
            }
        }
        None
    }
    if let Some(table) = query(AF_INET as u32) {
        if let Some(pid) = find::<MIB_TCPROW_OWNER_PID>(&table, |r| {
            (r.dwState == LISTEN && u16::from_be(r.dwLocalPort as u16) == port)
                .then_some(r.dwOwningPid)
        }) {
            return (true, Some(pid));
        }
    }
    if let Some(table) = query(AF_INET6 as u32) {
        if let Some(pid) = find::<MIB_TCP6ROW_OWNER_PID>(&table, |r| {
            (r.dwState == LISTEN && u16::from_be(r.dwLocalPort as u16) == port)
                .then_some(r.dwOwningPid)
        }) {
            return (true, Some(pid));
        }
    }
    // Access denied or other failures are not evidence of an occupied port.
    if let Err(e) = std::net::TcpListener::bind(("127.0.0.1", port)) {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            return (true, None);
        }
    }
    (false, None)
}

#[cfg(not(windows))]
pub fn check_local_port_listening(port: u16) -> (bool, Option<u32>) {
    use std::net::TcpListener;
    let listening = TcpListener::bind(("0.0.0.0", port)).is_err();
    (listening, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn detects_local_listening_tcp_port_and_lan_ip() {
        let lan = get_lan_ip();
        assert!(!lan.is_empty());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (listening, pid) = check_local_port_listening(port);
        assert!(listening);
        if let Some(p) = pid {
            assert_eq!(p, std::process::id());
        }
    }
}
