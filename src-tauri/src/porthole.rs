//! ServerDock's opt-in controller for the documented Porthole Standalone v4 CLI.
//! Protocol reference: github.com/SeStudio/porthole/tree/v4.0.0/crates/porthole-app/src
//! The only backend allowed is the managed Minecraft Java server's verified loopback TCP port.
//! No public lobby, automatic firewall changes, arbitrary commands, or share-code logging.
use crate::models::{ServerStatus, ServerType};
use crate::state::{ActiveProcess, AppState};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{watch, Mutex};

const OFFICIAL_URL: &str = "https://github.com/SeStudio/porthole/releases/latest";
// Dedicated config prevents importing the user's GUI's last-used ports, auto-approved
// ports, public lobby presets and addon preferences. Never answer report prompts with yes.
const SAFE_CONFIG: &str = r#"
visibility = "private"
show_in_browser = false
members_may_invite = false
allow_anonymous = false
relay_through_me = "off"
auto_approve = false
remember_lobby = false
firewall_always_manage = false
report_crashes = "ask"
"#;

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct PortholePreferences {
    pub executable_path: Option<String>,
    pub auto_start: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Idle,
    Starting,
    Ready,
    Stopping,
    Error,
}

impl Phase {
    fn active(&self) -> bool {
        matches!(self, Self::Starting | Self::Ready | Self::Stopping)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortholeSessionView {
    phase: Phase,
    port: Option<u16>,
    share_code: Option<String>,
    password: Option<String>,
    message: Option<String>,
}

impl Default for PortholeSessionView {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            port: None,
            share_code: None,
            password: None,
            message: None,
        }
    }
}

impl PortholeSessionView {
    fn failed(message: String) -> Self {
        Self {
            phase: Phase::Error,
            message: Some(message),
            ..Self::default()
        }
    }

    fn clear_credentials(&mut self) {
        self.share_code = None;
        self.password = None;
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortholeStatus {
    preferences: PortholePreferences,
    session: PortholeSessionView,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortholeDetection {
    standalone_path: Option<String>,
    steam_legacy_detected: bool,
    official_url: &'static str,
}

struct Session {
    status: watch::Sender<PortholeSessionView>,
    stop: watch::Sender<bool>,
}

impl Session {
    fn new(view: PortholeSessionView) -> Arc<Self> {
        let (status, _) = watch::channel(view);
        let (stop, _) = watch::channel(false);
        Arc::new(Self { status, stop })
    }

    fn snapshot(&self) -> PortholeSessionView {
        self.status.borrow().clone()
    }
}

pub struct PortholeManager {
    preferences_file: PathBuf,
    operations: Mutex<()>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
}

impl PortholeManager {
    pub fn new(preferences_file: PathBuf) -> Self {
        Self {
            preferences_file,
            operations: Mutex::new(()),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    fn read_preferences(&self) -> Result<HashMap<String, PortholePreferences>, String> {
        match std::fs::read_to_string(&self.preferences_file) {
            Ok(raw) => serde_json::from_str(&raw)
                .map_err(|_| "Настройки Porthole повреждены; исходный файл сохранён.".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(HashMap::new()),
            Err(_) => Err("Не удалось прочитать настройки Porthole.".into()),
        }
    }

    pub async fn configure(
        &self,
        server_id: &str,
        executable_path: Option<String>,
        auto_start: bool,
    ) -> Result<PortholePreferences, String> {
        let _operation = self.operations.lock().await;
        if self
            .sessions
            .lock()
            .await
            .get(server_id)
            .is_some_and(|s| s.snapshot().phase.active())
        {
            return Err("Сначала закройте текущую сессию Porthole.".into());
        }
        let executable_path = executable_path
            .filter(|s| !s.trim().is_empty())
            .map(|s| checked_executable(Path::new(&s)).map(|p| p.to_string_lossy().into_owned()))
            .transpose()?;
        if auto_start && executable_path.is_none() {
            return Err("Для автозапуска выберите Porthole Standalone.".into());
        }
        let preference = PortholePreferences {
            executable_path,
            auto_start,
        };
        let mut preferences = self.read_preferences()?;
        preferences.insert(server_id.to_owned(), preference.clone());
        crate::storage::write_json_atomic(&self.preferences_file, &preferences)?;
        self.sessions.lock().await.remove(server_id);
        Ok(preference)
    }

    async fn status(&self, server_id: &str) -> Result<PortholeStatus, String> {
        let preferences = self
            .read_preferences()?
            .remove(server_id)
            .unwrap_or_default();
        let session = self
            .sessions
            .lock()
            .await
            .get(server_id)
            .map(|s| s.snapshot())
            .unwrap_or_default();
        Ok(PortholeStatus {
            preferences,
            session,
        })
    }

    pub async fn forget(&self, server_id: &str) -> Result<(), String> {
        self.stop(server_id).await?;
        let _operation = self.operations.lock().await;
        let mut preferences = self.read_preferences()?;
        if preferences.remove(server_id).is_some() {
            crate::storage::write_json_atomic(&self.preferences_file, &preferences)?;
        }
        self.sessions.lock().await.remove(server_id);
        Ok(())
    }

    pub async fn stop(&self, server_id: &str) -> Result<(), String> {
        let session = {
            let _operation = self.operations.lock().await;
            let session = self.sessions.lock().await.get(server_id).cloned();
            if let Some(session) = &session {
                session.stop.send_replace(true);
                session.status.send_modify(|view| {
                    if view.phase.active() {
                        view.phase = Phase::Stopping;
                        view.clear_credentials();
                    }
                });
            }
            session
        };
        let Some(session) = session else {
            return Ok(());
        };
        let mut status = session.status.subscribe();
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if !status.borrow().phase.active() {
                    break;
                }
                if status.changed().await.is_err() {
                    break;
                }
            }
        })
        .await
        .map_err(|_| "Не удалось подтвердить остановку Porthole.".to_string())?;
        Ok(())
    }

    pub async fn stop_all(&self) {
        let sessions: Vec<String> = self.sessions.lock().await.keys().cloned().collect();
        for server_id in sessions {
            let _ = self.stop(&server_id).await;
        }
    }

    async fn start(
        &self,
        state: &Arc<AppState>,
        server_id: &str,
    ) -> Result<PortholeStatus, String> {
        let _operation = self.operations.lock().await;
        let preferences = self
            .read_preferences()?
            .remove(server_id)
            .unwrap_or_default();
        let path = checked_executable(Path::new(
            preferences
                .executable_path
                .as_deref()
                .ok_or("Сначала выберите Porthole Standalone.")?,
        ))?;
        ensure_no_addons(&self.preferences_file, &path)?;
        let profile = state
            .servers
            .read()
            .await
            .iter()
            .find(|p| p.id == server_id)
            .cloned()
            .ok_or("Сервер не найден.")?;
        if profile.server_type != ServerType::Minecraft {
            return Err("Porthole здесь поддерживает только Minecraft Java.".into());
        }
        if state
            .runtimes
            .read()
            .await
            .get(server_id)
            .map(|r| r.status.clone())
            != Some(ServerStatus::Online)
        {
            return Err("Сначала дождитесь полноценного запуска сервера Minecraft.".into());
        }
        let active = state
            .processes
            .read()
            .await
            .get(server_id)
            .cloned()
            .ok_or("Сервер не запущен.")?;
        if active.pid == 0 || active.stop_requested.load(Ordering::SeqCst) {
            return Err("Сервер останавливается или не запущен.".into());
        }
        let port = game_port(&profile.working_dir, profile.port)?;
        let pid = active.pid;
        // Exact endpoint owner, not simply 'port is busy'. A foreign listener or unknown
        // PID must never accidentally be exposed. A Java process may be a child of Forge's launcher.
        tokio::task::spawn_blocking(move || verify_loopback_owner(port, pid, true))
            .await
            .map_err(|_| "Не удалось проверить локальный порт.".to_string())??;
        if !server_is_current(state, server_id, &active).await {
            return Err("Сервер остановлен во время проверки.".into());
        }

        let mut sessions = self.sessions.lock().await;
        if let Some(existing) = sessions.get(server_id) {
            let view = existing.snapshot();
            if view.phase.active() {
                return Ok(PortholeStatus {
                    preferences,
                    session: view,
                });
            }
        }
        if sessions.values().any(|s| s.snapshot().phase.active()) {
            return Err("Закройте другую управляемую сессию Porthole: один хост за раз.".into());
        }
        let session = Session::new(PortholeSessionView {
            phase: Phase::Starting,
            port: Some(port),
            ..PortholeSessionView::default()
        });
        let config_dir = self
            .preferences_file
            .parent()
            .ok_or("Не найдена папка приложения.")?
            .join("porthole-session")
            .join(uuid::Uuid::new_v4().simple().to_string());
        std::fs::create_dir_all(&config_dir)
            .map_err(|_| "Не удалось создать отдельную папку Porthole.")?;
        let config = config_dir.join("config.toml");
        std::fs::write(&config, SAFE_CONFIG)
            .map_err(|_| "Не удалось записать отдельный конфиг Porthole.")?;
        let password = uuid::Uuid::new_v4().simple().to_string();
        let mut cmd = Command::new(&path);
        // Keep this argument list fixed; no shell, profile label or arbitrary user arguments.
        cmd.args(build_args(&config, port, &password))
            .current_dir(path.parent().ok_or("Не найдена папка Porthole.")?)
            .env_remove("PORTHOLE_CONFIG")
            .env_remove("PORTHOLE_APP_ID")
            .env_remove("PORTHOLE_SERVER_TOKEN")
            .env_remove("PORTHOLE_ADDON_DEV")
            .env_remove("SteamAppId")
            .env_remove("SteamGameId")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        if !server_is_current(state, server_id, &active).await {
            return Err("Сервер остановлен до открытия доступа.".into());
        }
        let job = OwnedJob::new()?;
        let mut child = cmd
            .spawn()
            .map_err(|_| "Porthole не запустился; проверьте Standalone и его зависимости.")?;
        if let Err(e) = job.assign(&child) {
            let _ = child.kill().await;
            return Err(e);
        }
        sessions.insert(server_id.to_owned(), Arc::clone(&session));
        drop(sessions);
        let view = session.snapshot();
        tokio::spawn(run_session(
            Arc::clone(state),
            server_id.to_owned(),
            active,
            session,
            child,
            job,
            port,
            password,
        ));
        Ok(PortholeStatus {
            preferences,
            session: view,
        })
    }
}

/// Called only on an actual Minecraft ready transition by the process manager.
/// An absent/corrupt preference never opens a tunnel, and the error is displayed locally.
pub async fn auto_start(state: &Arc<AppState>, server_id: &str) {
    let Ok(_application_operation) = state.guard_operation().await else {
        return;
    };
    let enabled = state
        .porthole
        .read_preferences()
        .ok()
        .and_then(|mut p| p.remove(server_id))
        .is_some_and(|p| p.auto_start);
    if !enabled {
        return;
    }
    match state.porthole.start(state, server_id).await {
        Ok(_) => {}
        Err(error) => {
            let _op = state.porthole.operations.lock().await;
            let mut sessions = state.porthole.sessions.lock().await;
            if !sessions
                .get(server_id)
                .is_some_and(|s| s.snapshot().phase.active())
            {
                sessions.insert(
                    server_id.to_owned(),
                    Session::new(PortholeSessionView::failed(error)),
                );
            }
        }
    }
}

async fn require_minecraft(state: &AppState, server_id: &str) -> Result<(), String> {
    if state
        .servers
        .read()
        .await
        .iter()
        .any(|p| p.id == server_id && p.server_type == ServerType::Minecraft)
    {
        Ok(())
    } else {
        Err("Профиль Minecraft не найден.".into())
    }
}

#[tauri::command]
pub async fn porthole_detect() -> Result<PortholeDetection, String> {
    tokio::task::spawn_blocking(detect)
        .await
        .map_err(|_| "Ошибка поиска Porthole.".into())
}

#[tauri::command]
pub async fn porthole_status(
    state: tauri::State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<PortholeStatus, String> {
    require_minecraft(&state, &server_id).await?;
    state.porthole.status(&server_id).await
}

#[tauri::command]
pub async fn porthole_configure(
    state: tauri::State<'_, Arc<AppState>>,
    server_id: String,
    executable_path: Option<String>,
    auto_start: bool,
) -> Result<PortholePreferences, String> {
    let _application_operation = state.guard_operation().await?;
    require_minecraft(&state, &server_id).await?;
    state
        .porthole
        .configure(&server_id, executable_path, auto_start)
        .await
}

#[tauri::command]
pub async fn porthole_start(
    state: tauri::State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<PortholeStatus, String> {
    let _application_operation = state.guard_operation().await?;
    state.porthole.start(state.inner(), &server_id).await
}

#[tauri::command]
pub async fn porthole_stop(
    state: tauri::State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<PortholeStatus, String> {
    require_minecraft(&state, &server_id).await?;
    state.porthole.stop(&server_id).await?;
    state.porthole.status(&server_id).await
}

async fn server_is_current(state: &AppState, server_id: &str, active: &Arc<ActiveProcess>) -> bool {
    if active.stop_requested.load(Ordering::SeqCst) {
        return false;
    }
    let same_process = state
        .processes
        .read()
        .await
        .get(server_id)
        .is_some_and(|current| Arc::ptr_eq(current, active));
    same_process
        && state
            .runtimes
            .read()
            .await
            .get(server_id)
            .is_some_and(|r| r.status == ServerStatus::Online && r.pid == Some(active.pid))
}

fn game_port(working_dir: &str, profile_port: u16) -> Result<u16, String> {
    let doc = crate::config_parser::read_server_properties(working_dir)?;
    if !doc.exists || profile_port == 0 {
        return Err("Не удалось определить игровой порт из server.properties.".into());
    }
    let configured: u16 = doc
        .entries
        .iter()
        .rev()
        .find(|e| e.key == "server-port")
        .and_then(|e| e.value.trim().parse().ok())
        .filter(|p| *p != 0)
        .ok_or("server-port не задан или некорректен.")?;
    if configured != profile_port {
        return Err(format!("Игровой порт Minecraft ({configured}) не совпадает с портом профиля ({profile_port}). Исправьте порт профиля и перезапустите сервер."));
    }
    if doc
        .entries
        .iter()
        .any(|e| e.key == "rcon.port" && e.value.trim().parse::<u16>().ok() == Some(configured))
    {
        return Err("Игровой порт совпадает с RCON; такой порт публиковать небезопасно.".into());
    }
    Ok(configured)
}

fn build_args(config: &Path, port: u16, password: &str) -> Vec<OsString> {
    vec![
        "--json".into(),
        "--config".into(),
        config.as_os_str().to_owned(),
        "expose".into(),
        format!("tcp/127.0.0.1:{port}").into(),
        "--visibility".into(),
        "private".into(),
        "--max-peers".into(),
        "8".into(),
        "--password".into(),
        password.into(),
    ]
}

/// Porthole publishes a static host code before the lobby is ready. Both markers are required.
/// Never pass arbitrary stdout/stderr contents into application logs.
#[derive(Default)]
struct HostHandshake {
    code: Option<String>,
    ready: bool,
}

fn safe_code(value: &serde_json::Value) -> Option<String> {
    let code = value.as_str()?;
    if (1..=64).contains(&code.len())
        && code.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        Some(code.to_owned())
    } else {
        None
    }
}

impl HostHandshake {
    fn receive(&mut self, line: &str) -> Result<Option<String>, String> {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            return Ok(None);
        };
        match value.get("event").and_then(|v| v.as_str()) {
            Some("static_code") => self.code = value.get("code").and_then(safe_code),
            Some("lobby_ready") => {
                self.ready = value
                    .get("lobby_id")
                    .and_then(|v| v.as_u64())
                    .is_some_and(|v| v != 0)
            }
            // The standalone server-only build hosts a non-discoverable headless code.
            // Treat it as ready only when it reports its own valid code, and still require
            // the random per-session password.
            Some("server_ready") => {
                self.code = value.get("code").and_then(safe_code);
                self.ready = self.code.is_some();
            }
            Some("error") => return Err("Porthole сообщил об ошибке подключения.".into()),
            _ => {}
        }
        Ok(if self.ready { self.code.clone() } else { None })
    }
}

// The task owns all resources for one explicitly approved session.
#[allow(clippy::too_many_arguments)]
async fn run_session(
    state: Arc<AppState>,
    server_id: String,
    active: Arc<ActiveProcess>,
    session: Arc<Session>,
    mut child: Child,
    job: OwnedJob,
    port: u16,
    password: String,
) {
    let mut stop = session.stop.subscribe();
    let mut stdout = match child.stdout.take() {
        Some(out) => BufReader::new(out).lines(),
        None => {
            let _ = child.kill().await;
            drop(job);
            session.status.send_replace(PortholeSessionView::failed(
                "Porthole не предоставил поток событий.".into(),
            ));
            return;
        }
    };
    let stderr_task = child.stderr.take().map(|mut stderr| {
        tokio::spawn(async move {
            // Drain output to prevent a pipe deadlock. No secrets or third-party messages are stored.
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        })
    });
    let mut input = child.stdin.take();
    let mut handshake = HostHandshake::default();
    let mut hosted = false;
    let startup_deadline = tokio::time::sleep(Duration::from_secs(35));
    tokio::pin!(startup_deadline);
    let mut check = tokio::time::interval(Duration::from_secs(2));
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut error: Option<String> = None;
    let mut exited = false;
    loop {
        if *stop.borrow() {
            break;
        }
        tokio::select! {
            _ = stop.changed() => { if *stop.borrow() { break; } }
            result = child.wait() => {
                exited = true;
                let stop_requested = *stop.borrow();
                if !stop_requested && server_is_current(&state, &server_id, &active).await {
                    error = Some(if result.is_ok_and(|s| s.success()) {
                        "Porthole завершил сессию.".to_owned()
                    } else { "Porthole аварийно завершился или не смог создать подключение.".to_owned() });
                }
                break;
            }
            line = stdout.next_line() => {
                match line {
                    Ok(Some(line)) if !hosted => match handshake.receive(&line) {
                        Ok(Some(code)) => {
                            let stop_requested = *stop.borrow();
                            if stop_requested || !server_is_current(&state, &server_id, &active).await { break; }
                            session.status.send_replace(PortholeSessionView {
                                phase: Phase::Ready, port: Some(port), share_code: Some(code),
                                password: Some(password.clone()), message: None,
                            });
                            hosted = true;
                        }
                        Ok(None) => {}
                        Err(e) => { error = Some(e); break; }
                    }
                    Ok(Some(line)) => {
                        if let Err(e) = handshake.receive(&line) {
                            error = Some(e); break;
                        }
                    }
                    Ok(None) => { error = Some("Porthole закрыл поток событий.".into()); break; }
                    Err(_) => { error = Some("Не удалось читать события Porthole.".into()); break; }
                }
            }
            _ = &mut startup_deadline, if !hosted => {
                error = Some("Porthole не подтвердил готовность за 35 секунд. Проверьте Standalone и подключение.".into());
                break;
            }
            _ = check.tick() => {
                if !server_is_current(&state, &server_id, &active).await { break; }
                let pid = active.pid;
                let owner_ok = tokio::task::spawn_blocking(move || verify_loopback_owner(port, pid, false))
                    .await.is_ok_and(|r| r.is_ok());
                if !owner_ok {
                    error = Some("Локальный игровой порт больше не подтверждён; доступ закрыт.".into());
                    break;
                }
            }
        }
    }
    session.status.send_modify(|s| {
        s.phase = Phase::Stopping;
        s.clear_credentials();
    });
    if !exited {
        // Closing stdin does NOT stop Porthole. Its documented host command "quit" does.
        if let Some(mut input) = input.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                input.write_all(b"quit\n").await?;
                input.flush().await
            })
            .await;
        }
        if tokio::time::timeout(Duration::from_secs(3), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
    }
    // Job object kill-on-close also covers a child crash/lingering subtree and application
    // termination. It owns only the process this exact session spawned.
    drop(job);
    if let Some(task) = stderr_task {
        task.abort();
    }
    session.status.send_replace(match error {
        Some(error) if !*stop.borrow() => PortholeSessionView::failed(error),
        _ => PortholeSessionView::default(),
    });
}

fn steam_path(path: &Path) -> bool {
    path.components().any(|component| {
        component
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("steamapps")
    })
}

fn checked_executable(path: &Path) -> Result<PathBuf, String> {
    // Network paths and relative paths are not valid choices for the local executable.
    let text = path.to_string_lossy();
    if !path.is_absolute()
        || (text.starts_with(r"\\") && !text.starts_with(r"\\?\"))
        || text.starts_with(r"\\?\UNC\")
    {
        return Err("Выберите локальный абсолютный путь к Porthole Standalone.".into());
    }
    let canonical = path
        .canonicalize()
        .map_err(|_| "Файл Porthole не найден.".to_owned())?;
    if canonical.to_string_lossy().starts_with(r"\\?\UNC\")
        || steam_path(path)
        || steam_path(&canonical)
    {
        return Err("Steam-версия Porthole больше не поддерживается надёжно. Выберите отдельный Standalone.".into());
    }
    if !canonical.is_file()
        || !canonical
            .file_name()
            .is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case("porthole.exe"))
    {
        return Err("Выберите официальный файл porthole.exe (Standalone).".into());
    }
    verify_file_version(&canonical)?;
    verify_standalone_manifest(&canonical)?;
    Ok(canonical)
}

/// Verify the package's own file inventory without running or installing anything.
/// This checks package integrity, not a publisher signature; the user must select the official ZIP.
fn verify_standalone_manifest(path: &Path) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let parent = path.parent().ok_or("Не найдена папка Porthole.")?;
    let manifest = std::fs::read_to_string(parent.join(".porthole-files.json")).map_err(|_| {
        "Нужна полностью распакованная официальная сборка Porthole Standalone с манифестом файлов."
    })?;
    let entries: HashMap<String, String> =
        serde_json::from_str(&manifest).map_err(|_| "Некорректный манифест Porthole.")?;
    if !entries.contains_key("install-steam-runtime.ps1") {
        return Err("Пакет не распознан как Porthole Standalone для Windows.".into());
    }
    for name in ["porthole.exe", "steam_api64.dll"] {
        let expected = entries
            .get(name)
            .ok_or("В манифесте Porthole отсутствует необходимый файл.")?;
        let file_path = parent.join(name);
        let mut file = std::fs::File::open(&file_path)
            .map_err(|_| "Не хватает файлов распакованного Porthole.")?;
        let size = file
            .metadata()
            .map_err(|_| "Не удалось проверить пакет Porthole.")?
            .len();
        if size == 0 || size > 512 * 1024 * 1024 {
            return Err("Некорректный размер файла Porthole.".into());
        }
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let count = file
                .read(&mut buf)
                .map_err(|_| "Не удалось проверить пакет Porthole.")?;
            if count == 0 {
                break;
            }
            hasher.update(&buf[..count]);
        }
        let actual = hex::encode(hasher.finalize());
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(format!(
                "Контрольная сумма {name} не совпадает с манифестом Porthole."
            ));
        }
    }
    Ok(())
}

/// Porthole 4.0's GUI CLI loads enabled addons from the normal Porthole location
/// regardless of --config. Addons may open more ports / helpers, so guard against
/// this instead of editing the user's settings or assuming --config disables them.
fn ensure_no_addons(preferences_file: &Path, exe: &Path) -> Result<(), String> {
    let appdata = preferences_file
        .parent()
        .and_then(Path::parent)
        .ok_or("Не удалось определить папку конфигурации дополнений Porthole.")?;
    let dirs = [
        appdata.join("porthole").join("config").join("addons"),
        appdata.join("porthole").join("addons"),
        exe.parent()
            .ok_or("Не найдена папка Porthole.")?
            .join("addons"),
    ];
    for dir in dirs {
        match std::fs::read_to_string(dir.join("enabled.txt")) {
            Ok(text) if text.lines().any(|line| !line.trim().is_empty()) => {
                return Err("В Porthole включены дополнения. Отключите их перед автоматическим доступом: ServerDock разрешает только игровой порт.".into());
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err("Не удалось безопасно проверить дополнения Porthole.".into()),
        }
        // Third-party addons are enabled by default unless their manifest name is denied.
        // Conservatively decline if installed, rather than trying to parse or run their code.
        for tier in ["user", "workshop"] {
            match std::fs::read_dir(dir.join(tier)) {
                Ok(mut entries) => {
                    if entries.next().is_some() {
                        return Err("Обнаружены сторонние дополнения Porthole; автоматическое открытие только игрового порта требует чистой конфигурации.".into());
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return Err("Не удалось безопасно проверить дополнения Porthole.".into()),
            }
        }
    }
    Ok(())
}

fn detect() -> PortholeDetection {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        // Find a portable Porthole folder next to the installation/project,
        // including ServerDock's unpacked target/release on the same drive.
        for ancestor in exe.ancestors().skip(1).take(6) {
            candidates.push(ancestor.join("Porthole").join("porthole.exe"));
        }
    }
    for env in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(env) {
            let base = PathBuf::from(base);
            candidates.push(base.join("Porthole").join("porthole.exe"));
            candidates.push(base.join("Programs").join("Porthole").join("porthole.exe"));
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&paths).map(|p| p.join("porthole.exe")));
    }
    let standalone_path = candidates.into_iter().find_map(|p| {
        checked_executable(&p)
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    });
    let mut libraries = Vec::new();
    if let Some(base) = std::env::var_os("ProgramFiles(x86)") {
        let steam = PathBuf::from(base).join("Steam");
        libraries.push(steam.clone());
        if let Ok(text) =
            std::fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf"))
        {
            for line in text.lines() {
                let mut quoted = line.split('"');
                let _ = quoted.next();
                if quoted.next() == Some("path") {
                    let _ = quoted.next();
                    if let Some(path) = quoted.next() {
                        libraries.push(PathBuf::from(path.replace(r"\\", r"\")));
                    }
                }
            }
        }
    }
    let steam_legacy_detected = libraries.iter().any(|library| {
        library
            .join("steamapps")
            .join("appmanifest_4963920.acf")
            .is_file()
    });
    PortholeDetection {
        standalone_path,
        steam_legacy_detected,
        official_url: OFFICIAL_URL,
    }
}

#[cfg(windows)]
fn verify_file_version(path: &Path) -> Result<(), String> {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
    };
    let name: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut dummy = 0u32;
    unsafe {
        let len = GetFileVersionInfoSizeW(name.as_ptr(), &mut dummy);
        if len == 0 || len > 1024 * 1024 {
            return Err(
                "Не удалось проверить версию Porthole; нужен официальный Standalone 4.x.".into(),
            );
        }
        let mut buf = vec![0u32; (len as usize).div_ceil(4)];
        if GetFileVersionInfoW(name.as_ptr(), 0, len, buf.as_mut_ptr() as *mut c_void) == 0 {
            return Err("Не удалось прочитать версию Porthole.".into());
        }
        let mut ptr = std::ptr::null_mut::<c_void>();
        let mut value_len = 0u32;
        let root = [b'\\' as u16, 0];
        if VerQueryValueW(
            buf.as_ptr() as *const c_void,
            root.as_ptr(),
            &mut ptr,
            &mut value_len,
        ) == 0
            || ptr.is_null()
            || value_len < std::mem::size_of::<VS_FIXEDFILEINFO>() as u32
        {
            return Err("Не удалось проверить сведения о версии Porthole.".into());
        }
        let fixed = std::ptr::read_unaligned(ptr as *const VS_FIXEDFILEINFO);
        if fixed.dwSignature != 0xFEEF04BD || fixed.dwProductVersionMS >> 16 != 4 {
            return Err(
                "Для этой интеграции нужен Porthole Standalone 4.x с документированным CLI.".into(),
            );
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn verify_file_version(_: &Path) -> Result<(), String> {
    Err("Проверка Porthole поддерживается в Windows.".into())
}

#[cfg(windows)]
struct OwnedJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for OwnedJob {}

#[cfg(windows)]
impl OwnedJob {
    fn new() -> Result<Self, String> {
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err("Не удалось создать безопасный контейнер процесса Porthole.".into());
            }
            let job = Self(handle);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const std::ffi::c_void,
                std::mem::size_of_val(&limits) as u32,
            ) == 0
            {
                return Err("Не удалось включить остановку Porthole при выходе ServerDock.".into());
            }
            Ok(job)
        }
    }

    fn assign(&self, child: &Child) -> Result<(), String> {
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        let handle = child
            .raw_handle()
            .ok_or("Не удалось получить handle Porthole.")?;
        if unsafe { AssignProcessToJobObject(self.0, handle as _) } == 0 {
            return Err(
                "Не удалось связать Porthole с жизненным циклом ServerDock; запуск отменён.".into(),
            );
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for OwnedJob {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(not(windows))]
struct OwnedJob;

#[cfg(not(windows))]
impl OwnedJob {
    fn new() -> Result<Self, String> {
        Err("Porthole контролируется только в Windows.".into())
    }
    fn assign(&self, _child: &Child) -> Result<(), String> {
        Err("Платформа не поддерживается.".into())
    }
}

#[cfg(windows)]
fn verify_loopback_owner(port: u16, root_pid: u32, probe: bool) -> Result<(), String> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    let mut owners = HashSet::new();
    let mut ipv4 = false;
    let get_table = |family: u32| -> Result<(Vec<u32>, usize), String> {
        unsafe {
            let mut size = 0u32;
            let rc = GetExtendedTcpTable(
                std::ptr::null_mut(),
                &mut size,
                0,
                family,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            );
            if rc != ERROR_INSUFFICIENT_BUFFER || !(4..=16 * 1024 * 1024).contains(&size) {
                return Err("Не удалось подтвердить владельца локального порта.".into());
            }
            let mut buf = vec![0u32; (size as usize).div_ceil(4)];
            if GetExtendedTcpTable(
                buf.as_mut_ptr() as *mut c_void,
                &mut size,
                0,
                family,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            ) != NO_ERROR
            {
                return Err("Не удалось подтвердить владельца локального порта.".into());
            }
            if size < 4 || size as usize > buf.len() * 4 {
                return Err("Некорректная длина таблицы TCP.".into());
            }
            Ok((buf, size as usize))
        }
    };
    let (table4, len4) = get_table(AF_INET as u32)?;
    let (table6, len6) = get_table(AF_INET6 as u32)?;
    unsafe {
        // The native table contains one DWORD count followed by variable-length rows.
        // An empty table is only 4 bytes, so do not construct a reference to the fixed header+row.
        let count = table4[0] as usize;
        if 4usize.saturating_add(count.saturating_mul(std::mem::size_of::<MIB_TCPROW_OWNER_PID>()))
            > len4
        {
            return Err("Некорректная таблица TCP.".into());
        }
        for row in
            std::slice::from_raw_parts(table4.as_ptr().add(1) as *const MIB_TCPROW_OWNER_PID, count)
        {
            let addr = row.dwLocalAddr.to_ne_bytes();
            if row.dwState == 2
                && u16::from_be(row.dwLocalPort as u16) == port
                && (addr == [0, 0, 0, 0] || addr == [127, 0, 0, 1])
            {
                ipv4 = true;
                owners.insert(row.dwOwningPid);
            }
        }
        let count = table6[0] as usize;
        if 4usize.saturating_add(count.saturating_mul(std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>()))
            > len6
        {
            return Err("Некорректная таблица TCP6.".into());
        }
        // IPv6 wildcard may accept IPv4-mapped addresses. Only include it or mapped loopback.
        for row in std::slice::from_raw_parts(
            table6.as_ptr().add(1) as *const MIB_TCP6ROW_OWNER_PID,
            count,
        ) {
            if row.dwState == 2
                && u16::from_be(row.dwLocalPort as u16) == port
                && (row.ucLocalAddr == [0; 16]
                    || row.ucLocalAddr == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 127, 0, 0, 1])
            {
                owners.insert(row.dwOwningPid);
            }
        }
    }
    if owners.is_empty() || owners.contains(&0) {
        return Err("Игровой порт ещё не слушается на 127.0.0.1 или не подтверждён.".into());
    }
    use sysinfo::{Pid, ProcessesToUpdate, System};
    // Most profiles run Java directly. Avoid a full process scan on each tick.
    let mut system = System::new();
    if owners.iter().any(|pid| *pid != root_pid) {
        system.refresh_processes(ProcessesToUpdate::All, true);
        if system.process(Pid::from_u32(root_pid)).is_none() {
            return Err("Процесс сервера не найден.".into());
        }
    }
    for owner in owners {
        let mut pid = Pid::from_u32(owner);
        let mut seen = HashSet::new();
        loop {
            if pid.as_u32() == root_pid {
                break;
            }
            if !seen.insert(pid) || seen.len() > 64 {
                return Err("Игровой порт принадлежит другому процессу.".into());
            }
            pid = system
                .process(pid)
                .and_then(|p| p.parent())
                .ok_or("Игровой порт принадлежит другому или неизвестному процессу.")?;
        }
    }
    if probe && !ipv4 {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(1))
            .map_err(|_| "Сервер не принимает IPv4 loopback; проверьте server-ip.")?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn verify_loopback_owner(_: u16, _: u32, _: bool) -> Result<(), String> {
    Err("Подтверждение владельца порта поддерживается только в Windows.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("serverdock-porthole-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            // This random temporary directory belongs solely to the fixture.
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn package_manifest_accepts_intact_files_and_rejects_changed_files() {
        use sha2::{Digest, Sha256};
        let tmp = TestDir::new();
        let exe = tmp.0.join("porthole.exe");
        std::fs::write(&exe, b"synthetic executable").unwrap();
        std::fs::write(tmp.0.join("steam_api64.dll"), b"synthetic dll").unwrap();
        std::fs::write(
            tmp.0.join(".porthole-files.json"),
            serde_json::json!({
                "porthole.exe": hex::encode(Sha256::digest(b"synthetic executable")),
                "steam_api64.dll": hex::encode(Sha256::digest(b"synthetic dll")),
                "install-steam-runtime.ps1": "not executed"
            })
            .to_string(),
        )
        .unwrap();
        assert!(verify_standalone_manifest(&exe).is_ok());
        std::fs::write(tmp.0.join("steam_api64.dll"), b"corrupted dll").unwrap();
        assert!(verify_standalone_manifest(&exe).is_err());
    }

    #[test]
    fn game_port_requires_real_property_and_rejects_rcon_conflict() {
        let tmp = TestDir::new();
        let folder = tmp.0.to_string_lossy();
        assert!(game_port(&folder, 25565).is_err());
        let properties = tmp.0.join("server.properties");
        std::fs::write(&properties, "server-port=25566\nrcon.port=25575\n").unwrap();
        assert_eq!(game_port(&folder, 25566).unwrap(), 25566);
        assert!(game_port(&folder, 25565).is_err());
        std::fs::write(&properties, "server-port=25566\nrcon.port=25566\n").unwrap();
        assert!(game_port(&folder, 25566).is_err());
    }

    #[test]
    fn enabled_or_third_party_addons_block_controlled_session() {
        let tmp = TestDir::new();
        let prefs = tmp.0.join("com.serverdock").join("porthole.json");
        let exe = tmp.0.join("Porthole").join("porthole.exe");
        assert!(ensure_no_addons(&prefs, &exe).is_ok());
        let dir = tmp.0.join("porthole").join("config").join("addons");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("enabled.txt"), "virtual-lan\n").unwrap();
        assert!(ensure_no_addons(&prefs, &exe).is_err());
        std::fs::write(dir.join("enabled.txt"), "").unwrap();
        std::fs::create_dir_all(dir.join("user").join("thirdparty")).unwrap();
        assert!(ensure_no_addons(&prefs, &exe).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn listener_owner_only_accepts_matching_local_process() {
        // Entirely local test socket, no Porthole or remote network activity.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(verify_loopback_owner(port, std::process::id(), false).is_ok());
        assert!(verify_loopback_owner(port, u32::MAX, false).is_err());
    }

    #[test]
    fn exact_private_loopback_arguments_and_no_shell() {
        let args = build_args(
            Path::new("C:\\Program Files\\ServerDock\\test.toml"),
            25566,
            "test-password",
        );
        let strings: Vec<_> = args.iter().map(|s| s.to_string_lossy()).collect();
        assert_eq!(
            strings,
            [
                "--json",
                "--config",
                "C:\\Program Files\\ServerDock\\test.toml",
                "expose",
                "tcp/127.0.0.1:25566",
                "--visibility",
                "private",
                "--max-peers",
                "8",
                "--password",
                "test-password"
            ]
        );
    }

    #[test]
    fn share_code_not_ready_until_lobby_event() {
        let mut h = HostHandshake::default();
        assert!(h
            .receive(r#"{"event":"static_code","code":"ABC123"}"#)
            .unwrap()
            .is_none());
        assert!(h
            .receive(r#"{"event":"chat","code":"ignored"}"#)
            .unwrap()
            .is_none());
        assert_eq!(
            h.receive(r#"{"event":"lobby_ready","lobby_id":42}"#)
                .unwrap()
                .as_deref(),
            Some("ABC123")
        );
    }

    #[test]
    fn rejects_fake_or_invalid_codes_and_accepts_headless_ready() {
        let mut h = HostHandshake::default();
        assert!(h
            .receive(r#"{"event":"static_code","code":"<script>"}"#)
            .unwrap()
            .is_none());
        assert!(h
            .receive(r#"{"event":"lobby_ready","lobby_id":42}"#)
            .unwrap()
            .is_none());
        assert!(h
            .receive(r#"{"event":"server_ready","code":"ABCD-123"}"#)
            .unwrap()
            .is_some());
        assert!(h
            .receive(r#"{"event":"error","message":"secret"}"#)
            .unwrap_err()
            .find("secret")
            .is_none());
    }

    #[test]
    fn errors_and_stop_clear_credentials() {
        let mut s = PortholeSessionView {
            phase: Phase::Ready,
            port: Some(25565),
            share_code: Some("test".into()),
            password: Some("test-password".into()),
            message: None,
        };
        s.clear_credentials();
        assert!(s.share_code.is_none() && s.password.is_none());
        assert!(!PortholeSessionView::failed("failure".into()).phase.active());
    }
}
