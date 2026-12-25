//! Durable launch intents + conservative read-only orphan checks. Never kills
//! a PID discovered via process enumeration. Only the monitor owns kill handles.
use crate::{
    models::{ServerProfile, ServerType},
    state::AppState,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use sysinfo::{Pid, ProcessesToUpdate, System};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunReceipt {
    token: String,
    profile_id: String,
    working_dir: String,
    pid: Option<u32>,
    started: Option<u64>,
}
fn receipt_path(settings: &Path, id: &str) -> PathBuf {
    let hash = hex::encode(ring::digest::digest(&ring::digest::SHA256, id.as_bytes()).as_ref());
    settings.with_file_name(format!("active-run-{hash}.json"))
}
fn read_receipt(path: &Path, id: &str) -> Result<Option<RunReceipt>, String> {
    if !crate::storage::exists_no_follow(path).map_err(|e| e.to_string())? {
        return Ok(None);
    }
    let meta = crate::storage::metadata_no_links(path)?;
    if !meta.is_file() || meta.len() > 16 * 1024 {
        return Err("Некорректная запись предыдущего запуска".into());
    }
    let raw = fs::read(path).map_err(|e| e.to_string())?;
    let receipt: RunReceipt = serde_json::from_slice(&raw)
        .map_err(|_| "Не удалось проверить запись предыдущего запуска")?;
    if receipt.profile_id != id || Uuid::parse_str(&receipt.token).is_err() {
        return Err("Запись предыдущего запуска повреждена".into());
    }
    Ok(Some(receipt))
}
pub(crate) fn prepare(state: &AppState, profile: &ServerProfile) -> Result<RunReceipt, String> {
    let receipt = RunReceipt {
        token: Uuid::new_v4().to_string(),
        profile_id: profile.id.clone(),
        working_dir: profile.working_dir.clone(),
        pid: None,
        started: None,
    };
    crate::storage::write_json_atomic(&receipt_path(&state.settings_file, &profile.id), &receipt)?;
    Ok(receipt)
}
pub(crate) fn spawned(state: &AppState, receipt: &mut RunReceipt, pid: u32) -> Result<(), String> {
    let pid_key = Pid::from_u32(pid);
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::Some(&[pid_key]), true);
    receipt.pid = Some(pid);
    receipt.started = sys
        .process(pid_key)
        .map(|p| p.start_time())
        .filter(|t| *t != 0);
    crate::storage::write_json_atomic(
        &receipt_path(&state.settings_file, &receipt.profile_id),
        receipt,
    )
}
pub(crate) fn finished(state: &AppState, receipt: &RunReceipt) {
    let path = receipt_path(&state.settings_file, &receipt.profile_id);
    if read_receipt(&path, &receipt.profile_id)
        .ok()
        .flatten()
        .is_some_and(|r| r.token == receipt.token)
    {
        let _ = fs::remove_file(path);
    }
}
fn normalized(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    let s = s.to_lowercase();
    s.trim_start_matches("//?/")
        .trim_end_matches('/')
        .to_owned()
}
fn check_external(settings: &Path, profile: &ServerProfile) -> Result<(), String> {
    let config = Path::new(&profile.working_dir);
    let canonical = crate::storage::canonical_directory_no_links(config)?;
    let cwd_key = normalized(&canonical);
    let cwd_raw = normalized(config);
    let executable = Path::new(&profile.executable_path);
    let exec_key = normalized(executable);
    let exec_canonical = executable.canonicalize().ok().map(|p| normalized(&p));
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    if let Some(receipt) = read_receipt(&receipt_path(settings, &profile.id), &profile.id)? {
        if let Some(pid) = receipt.pid {
            if let Some(proc) = system.process(Pid::from_u32(pid)) {
                if receipt.started.is_none() || receipt.started == Some(proc.start_time()) {
                    return Err(format!("Обнаружен ещё работающий процесс предыдущего запуска (PID {pid}). ServerDock не владеет его консолью; завершите его корректно самостоятельно перед изменением файлов."));
                }
            }
        }
    }
    for (pid, proc) in system.processes() {
        if pid.as_u32() == std::process::id() {
            continue;
        }
        let name = proc.name().to_string_lossy().to_ascii_lowercase();
        let interested = matches!(
            name.as_str(),
            "java.exe" | "javaw.exe" | "java" | "javaw" | "cmd.exe" | "powershell.exe" | "pwsh.exe"
        ) || proc.exe().is_some_and(|path| {
            normalized(path) == exec_key
                || exec_canonical
                    .as_ref()
                    .is_some_and(|key| &normalized(path) == key)
        });
        if !interested {
            continue;
        }
        let same_cwd = proc.cwd().is_some_and(|path| {
            let key = normalized(path);
            key == cwd_key || key == cwd_raw
        });
        let exact_exe = proc.exe().is_some_and(|path| {
            normalized(path) == exec_key
                || exec_canonical
                    .as_ref()
                    .is_some_and(|key| &normalized(path) == key)
        });
        let exact_arg = proc.cmd().iter().any(|arg| {
            let key = normalized(Path::new(arg));
            key == exec_key || exec_canonical.as_ref().is_some_and(|key2| &key == key2)
        });
        if same_cwd || (exact_exe && proc.cwd().is_none()) || exact_arg {
            return Err(format!("Возможно, этот сервер уже запущен вне ServerDock (PID {}). Сначала корректно остановите внешний процесс; автоматическое завершение неизвестных процессов отключено.",pid.as_u32()));
        }
    }
    if profile.server_type == ServerType::Minecraft {
        let actual = crate::config_parser::read_server_properties(&profile.working_dir)
            .ok()
            .filter(|doc| doc.exists)
            .map(|doc| {
                doc.entries
                    .iter()
                    .rev()
                    .find(|e| e.key == "server-port")
                    .and_then(|e| e.value.trim().parse::<u16>().ok())
                    .unwrap_or(25565)
            });
        for port in [Some(profile.port), actual].into_iter().flatten() {
            if port != 0 && crate::network::check_local_port_listening(port).0 {
                return Err(format!("TCP-порт {port} занят внешним процессом. ServerDock не будет изменять файлы возможно работающего мира; корректно остановите внешний сервер или освободите порт."));
            }
        }
    }
    Ok(())
}
pub(crate) async fn ensure_no_external_process(
    state: &AppState,
    profile: &ServerProfile,
) -> Result<(), String> {
    if state.processes.read().await.contains_key(&profile.id) {
        return Ok(());
    }
    let settings = state.settings_file.clone();
    let profile = profile.clone();
    tokio::task::spawn_blocking(move || check_external(&settings, &profile))
        .await
        .map_err(|e| format!("Не удалось проверить внешние процессы: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receipt_name_cannot_escape_app_data() {
        let path = receipt_path(Path::new("C:/app/settings.json"), "../outside");
        assert_eq!(path.parent(), Some(Path::new("C:/app")));
        assert!(path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("active-run-"));
    }
}
