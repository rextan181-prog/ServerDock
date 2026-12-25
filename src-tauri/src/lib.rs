mod backup_engine;
mod config_parser;
mod core_catalog;
mod forge_launcher;
mod metrics;
mod models;
mod modpacks;
mod mods_manager;
mod monitoring;
mod network;
mod players;
mod porthole;
mod process_manager;
mod profile_templates;
mod run_ownership;
mod server_doctor;
mod state;
mod storage;

use chrono::Local;
use models::{
    default_minecraft_macros, AppSettings, BackupEntry, BackupKind, CloseRequestedEvent,
    ConfigFileMeta, CreateServerInput, ExternalPortResult, JavaInstallation, LogEntry,
    MetricsHistoryBundle, ModEntry, NetworkDiagnostics, RunningServerBrief, ServerProfile,
    ServerPropertiesDoc, ServerRuntime, ServerStatus, ServerType, ServerView, UpdateServerInput,
};
use state::AppState;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use uuid::Uuid;

struct ExitFlag(AtomicBool);

// A lease held for the whole application lifetime. A stale empty lock file is
// harmless; only another process holding the exclusive OS file handle blocks.
struct InstanceLease {
    _file: std::fs::File,
}
fn acquire_instance_lease(path: &Path) -> Result<InstanceLease, String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|e| format!("ServerDock уже запущен или папка профилей занята. Закройте существующий экземпляр; его процессы не будут завершены автоматически. ({e})"))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("Файл блокировки не может быть ссылкой".into());
        }
    }
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err("Небезопасный файл блокировки".into());
    }
    #[cfg(not(windows))]
    file.try_lock()
        .map_err(|e| format!("Другой экземпляр ServerDock уже запущен: {e}"))?;
    Ok(InstanceLease { _file: file })
}

fn show_start_failure(message: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK};
        let title: Vec<u16> = "ServerDock".encode_utf16().chain(Some(0)).collect();
        let body: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                body.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONWARNING,
            );
        }
    }
    #[cfg(not(windows))]
    eprintln!("{message}");
}

struct TrayState {
    status_item: MenuItem<tauri::Wry>,
}

fn show_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

async fn update_tray_summary(app: &AppHandle, state: &AppState) {
    let running_count = state.processes.read().await.len();
    let total_count = state.servers.read().await.len();

    if let Some(tray) = app.tray_by_id("main-tray") {
        let tooltip = if running_count > 0 {
            format!("ServerDock — онлайн: {running_count} из {total_count}")
        } else {
            format!("ServerDock — серверов: {total_count} (все остановлены)")
        };
        let _ = tray.set_tooltip(Some(tooltip));
    }

    if let Some(tray_state) = app.try_state::<TrayState>() {
        let label = if running_count > 0 {
            format!("Активных серверов: {running_count}")
        } else {
            "Все серверы остановлены".to_string()
        };
        let _ = tray_state.status_item.set_text(label);
    }
}

async fn get_server_working_dir(state: &AppState, server_id: &str) -> Result<String, String> {
    let servers = state.servers.read().await;
    servers
        .iter()
        .find(|s| s.id == server_id)
        .map(|s| s.working_dir.clone())
        .ok_or_else(|| format!("Server not found: {server_id}"))
}

// Mutating filesystem calls share one operation guard and cannot overlap a
// different active profile or an in-progress install within the same tree.
async fn get_mutation_dir(
    state: &AppState,
    id: &str,
    offline_only: bool,
) -> Result<String, String> {
    let profile = state
        .servers
        .read()
        .await
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| format!("Server not found: {id}"))?;
    let dir = profile.working_dir.clone();
    process_manager::ensure_no_external_process(state, &profile).await?;
    state
        .check_work_dir(Path::new(&dir), Some(id), false)
        .await?;
    backup_engine::ensure_no_pending_restore(&dir)?;
    profile_templates::ensure_no_pending_world_clone(&dir)?;
    if offline_only && state.processes.read().await.contains_key(id) {
        return Err("Остановите сервер перед изменением файлов модов".into());
    }
    Ok(dir)
}

#[tauri::command]
async fn list_servers(state: State<'_, Arc<AppState>>) -> Result<Vec<ServerView>, String> {
    let servers = state.servers.read().await.clone();
    let runtimes = state.runtimes.read().await;

    let views = servers
        .into_iter()
        .map(|profile| {
            let rt = runtimes.get(&profile.id);
            ServerView {
                status: rt
                    .map(|r| r.status.clone())
                    .unwrap_or(ServerStatus::Offline),
                pid: rt.and_then(|r| r.pid),
                started_at: rt.and_then(|r| r.started_at),
                exit_code: rt.and_then(|r| r.exit_code),
                online_players: rt.map(|r| r.online_players.clone()).unwrap_or_default(),
                latest_metrics: rt.and_then(|r| r.latest_metrics.clone()),
                profile,
            }
        })
        .collect();

    Ok(views)
}

fn sync_minecraft_port(
    dir: &str,
    port: u16,
) -> Result<Option<(ServerPropertiesDoc, ServerPropertiesDoc)>, String> {
    let previous = config_parser::read_server_properties(dir)?;
    let existing_port = previous
        .entries
        .iter()
        .rev()
        .find(|entry| entry.key == "server-port")
        .and_then(|entry| entry.value.trim().parse::<u16>().ok())
        .filter(|p| *p != 0);
    if existing_port == Some(port)
        || (!previous
            .entries
            .iter()
            .any(|entry| entry.key == "server-port")
            && port == 25565)
    {
        return Ok(None);
    }
    let mut updates = HashMap::new();
    updates.insert("server-port".to_string(), port.to_string());
    let written = config_parser::write_server_properties_checked(
        dir,
        &updates,
        Some(&previous.raw),
        Some(previous.exists),
    )?;
    Ok(Some((previous, written)))
}

fn rollback_port_change(
    dir: &str,
    change: Option<(ServerPropertiesDoc, ServerPropertiesDoc)>,
    error: String,
) -> String {
    if let Some((before, after)) = change {
        return match config_parser::restore_server_properties(dir, &before, &after) {
            Ok(()) => format!("Не сохранён профиль; изменение порта отменено: {error}"),
            Err(rollback) => {
                format!("Не сохранён профиль и порт не восстановлен: {error}; {rollback}")
            }
        };
    }
    error
}

#[tauri::command]
async fn create_server(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    payload: CreateServerInput,
) -> Result<ServerProfile, String> {
    let _operation = state.guard_operation().await?;
    if payload.name.trim().is_empty() {
        return Err("Название сервера не может быть пустым".into());
    }
    let work_dir = Path::new(&payload.working_dir);
    backup_engine::ensure_no_pending_restore(&payload.working_dir)?;
    profile_templates::ensure_no_pending_world_clone(&payload.working_dir)?;
    process_manager::ensure_no_pending_modpack_update(&payload.working_dir)?;
    state.check_work_dir(work_dir, None, true).await?;
    process_manager::validate_launch_selection(
        &payload.server_type,
        work_dir,
        Path::new(&payload.executable_path),
        payload.launch_mode,
        payload.forge_launch.as_ref(),
    )?;
    if payload.server_type == ServerType::Minecraft
        && !process_manager::check_eula(&payload.working_dir)?
        && !payload.accept_eula
    {
        return Err("Ознакомьтесь с Minecraft EULA и подтвердите принятие отдельно".into());
    }
    let porthole_path = if payload.porthole_auto_start {
        if payload.server_type != ServerType::Minecraft {
            return Err("Porthole доступен только для Minecraft".into());
        }
        Some(
            payload
                .porthole_executable_path
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    "Выберите поддерживаемый Porthole.exe для приватной сессии".to_string()
                })?
                .to_string(),
        )
    } else {
        None
    };
    let write_eula_requested = payload.server_type == ServerType::Minecraft && payload.accept_eula;

    let port = if payload.port == 0 {
        if payload.server_type == ServerType::Minecraft {
            read_port_from_properties(&payload.working_dir).unwrap_or(25565)
        } else {
            25565
        }
    } else {
        payload.port
    };

    let macros = match payload.server_type {
        ServerType::Minecraft => default_minecraft_macros(),
        ServerType::Custom => Vec::new(),
    };

    let profile = ServerProfile {
        id: Uuid::new_v4().to_string(),
        name: payload.name.trim().to_string(),
        server_type: payload.server_type,
        working_dir: payload.working_dir,
        executable_path: payload.executable_path,
        launch_mode: payload.launch_mode,
        forge_launch: payload.forge_launch,
        core_metadata: payload.core_metadata,
        java_path: payload.java_path,
        xms_mb: payload.xms_mb.max(256),
        xmx_mb: payload.xmx_mb.max(payload.xms_mb.max(256)),
        use_aikar_flags: payload.use_aikar_flags,
        extra_args: payload.extra_args,
        stop_command: if payload.stop_command.trim().is_empty() {
            "stop".to_string()
        } else {
            payload.stop_command.trim().to_string()
        },
        port,
        macros,
        backup_config: Default::default(),
        created_at: Local::now().to_rfc3339(),
    };

    process_manager::verify_core_metadata(&profile).await?;
    process_manager::ensure_no_external_process(&state, &profile).await?;
    if let Some(path) = porthole_path.as_ref() {
        state
            .porthole
            .configure(&profile.id, Some(path.clone()), true)
            .await?;
    }
    let mut port_change = None;
    let persist_result: Result<(), String> = async {
        if profile.server_type == ServerType::Minecraft {
            port_change = sync_minecraft_port(&profile.working_dir, profile.port)?;
        }
        if write_eula_requested && !process_manager::check_eula(&profile.working_dir)? {
            process_manager::write_eula(&profile.working_dir)?;
        }
        let mut servers = state.servers.write().await;
        let mut next = servers.clone();
        next.push(profile.clone());
        storage::save_servers(&state.servers_file, &next)?;
        *servers = next;
        Ok(())
    }
    .await;
    if let Err(error) = persist_result {
        if porthole_path.is_some() {
            let _ = state.porthole.forget(&profile.id).await;
        }
        return Err(rollback_port_change(
            &profile.working_dir,
            port_change,
            error,
        ));
    }
    {
        let mut runtimes = state.runtimes.write().await;
        runtimes.insert(profile.id.clone(), ServerRuntime::default());
    }

    update_tray_summary(&app, &state).await;
    Ok(profile)
}

#[tauri::command]
async fn update_server(
    state: State<'_, Arc<AppState>>,
    id: String,
    payload: UpdateServerInput,
) -> Result<ServerProfile, String> {
    let _operation = state.guard_operation().await?;
    if payload.name.trim().is_empty() {
        return Err("Название сервера не может быть пустым".into());
    }
    if payload.port == 0 {
        return Err("Порт должен быть от 1 до 65535".into());
    }
    let old = state
        .servers
        .read()
        .await
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| format!("Server not found: {id}"))?;
    let paths_changed =
        old.working_dir != payload.working_dir || old.executable_path != payload.executable_path;
    if !state.processes.read().await.contains_key(&id) {
        state.monitoring.cancel_pending(&id);
    }
    if Path::new(&old.working_dir).is_dir() {
        process_manager::ensure_no_pending_modpack_update(&old.working_dir)?;
    }
    if paths_changed || old.port != payload.port || old.java_path != payload.java_path {
        if state.processes.read().await.contains_key(&id) {
            return Err("Остановите сервер перед изменением каталога, ядра, Java или порта".into());
        }
        if Path::new(&old.working_dir).is_dir() {
            process_manager::ensure_no_external_process(&state, &old).await?;
        }
    }
    if paths_changed {
        if Path::new(&old.working_dir).is_dir() {
            backup_engine::ensure_no_pending_restore(&old.working_dir)?;
            profile_templates::ensure_no_pending_world_clone(&old.working_dir)?;
        }
        backup_engine::ensure_no_pending_restore(&payload.working_dir)?;
        profile_templates::ensure_no_pending_world_clone(&payload.working_dir)?;
        process_manager::ensure_no_pending_modpack_update(&payload.working_dir)?;
        if old.launch_mode == models::LaunchMode::ForgeArgs {
            return Err("Пути управляемого Forge/NeoForge нельзя изменять отдельно. Импортируйте новое ядро в новый профиль.".into());
        }
        state
            .check_work_dir(Path::new(&payload.working_dir), Some(&id), true)
            .await?;
        process_manager::validate_launch_selection(
            &old.server_type,
            Path::new(&payload.working_dir),
            Path::new(&payload.executable_path),
            old.launch_mode,
            old.forge_launch.as_ref(),
        )?;
        let mut candidate = old.clone();
        candidate.working_dir = payload.working_dir.clone();
        candidate.executable_path = payload.executable_path.clone();
        candidate.port = payload.port;
        process_manager::ensure_no_external_process(&state, &candidate).await?;
    }
    let mut servers = state.servers.write().await;
    let mut next = servers.clone();
    let target = next
        .iter_mut()
        .find(|s| s.id == id)
        .ok_or_else(|| format!("Server not found: {id}"))?;

    target.name = payload.name.trim().to_string();
    target.working_dir = payload.working_dir;
    target.executable_path = payload.executable_path;
    if paths_changed {
        target.core_metadata = None;
    }
    target.java_path = payload.java_path;
    target.xms_mb = payload.xms_mb.max(256);
    target.xmx_mb = payload.xmx_mb.max(target.xms_mb);
    target.use_aikar_flags = payload.use_aikar_flags;
    target.extra_args = payload.extra_args;
    target.stop_command = if payload.stop_command.trim().is_empty() {
        "stop".to_string()
    } else {
        payload.stop_command.trim().to_string()
    };
    target.port = payload.port;
    target.macros = payload.macros;
    target.backup_config = payload.backup_config;

    let updated = target.clone();
    let port_change = if updated.server_type == ServerType::Minecraft && updated.port != old.port {
        sync_minecraft_port(&updated.working_dir, updated.port)?
    } else {
        None
    };
    if let Err(error) = storage::save_servers(&state.servers_file, &next) {
        return Err(rollback_port_change(
            &updated.working_dir,
            port_change,
            error,
        ));
    }
    *servers = next;
    Ok(updated)
}

#[tauri::command]
async fn delete_server(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<(), String> {
    state.monitoring.cancel_pending(&id);
    let _operation = state.guard_operation().await?;
    if state.processes.read().await.contains_key(&id) {
        return Err("Остановите сервер перед удалением профиля".into());
    }
    if !state.servers.read().await.iter().any(|p| p.id == id) {
        return Err("Сервер не найден".into());
    }
    let old_profile = state
        .servers
        .read()
        .await
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| "Сервер не найден".to_string())?;
    let old_dir = old_profile.working_dir.clone();
    if Path::new(&old_dir).is_dir() {
        process_manager::ensure_no_external_process(&state, &old_profile).await?;
    }
    if Path::new(&old_dir).is_dir() {
        backup_engine::ensure_no_pending_restore(&old_dir)?;
        profile_templates::ensure_no_pending_world_clone(&old_dir)?;
        process_manager::ensure_no_pending_modpack_update(&old_dir)?;
    }
    state.porthole.forget(&id).await?;
    {
        let mut servers = state.servers.write().await;
        let mut next = servers.clone();
        next.retain(|s| s.id != id);
        storage::save_servers(&state.servers_file, &next)?;
        *servers = next;
    }
    {
        let mut runtimes = state.runtimes.write().await;
        runtimes.remove(&id);
    }

    update_tray_summary(&app, &state).await;
    Ok(())
}

#[tauri::command]
async fn get_app_settings(state: State<'_, Arc<AppState>>) -> Result<AppSettings, String> {
    Ok(state.settings.read().await.clone())
}

#[tauri::command]
async fn update_app_settings(
    state: State<'_, Arc<AppState>>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    let _operation = state.guard_operation().await?;
    let mut guard = state.settings.write().await;
    storage::save_settings(&state.settings_file, &settings)?;
    *guard = settings.clone();
    Ok(settings)
}

#[tauri::command]
async fn detect_java_installations() -> Result<Vec<JavaInstallation>, String> {
    tokio::task::spawn_blocking(process_manager::detect_java_installations)
        .await
        .map_err(|e| format!("Failed to scan Java installations: {e}"))
}

#[tauri::command]
async fn check_eula(working_dir: String) -> Result<bool, String> {
    process_manager::check_eula(&working_dir)
}

#[tauri::command]
async fn write_eula(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    accepted: bool,
) -> Result<(), String> {
    if !accepted {
        return Err("Необходимо явно подтвердить лицензионное соглашение Minecraft".into());
    }
    let _operation = state.guard_operation().await?;
    let is_minecraft = state
        .servers
        .read()
        .await
        .iter()
        .any(|p| p.id == server_id && p.server_type == ServerType::Minecraft);
    if !is_minecraft {
        return Err("Профиль Minecraft не найден".into());
    }
    let dir = get_mutation_dir(&state, &server_id, true).await?;
    if process_manager::check_eula(&dir)? {
        return Ok(());
    }
    process_manager::write_eula(&dir)
}

#[tauri::command]
async fn open_in_explorer(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    if !p.exists() {
        return Err(format!("Путь не существует: {path}"));
    }
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(&path)
            .spawn()
            .map_err(|e| format!("Не удалось открыть Проводник: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
async fn start_server(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<(), String> {
    state.monitoring.cancel_pending(&id);
    let _operation = state.guard_operation().await?;
    let res = process_manager::start_server(&app, state.inner(), &id).await;
    update_tray_summary(&app, &state).await;
    res
}

#[tauri::command]
async fn stop_server(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<(), String> {
    state.monitoring.cancel_pending(&id);
    let _operation = state.guard_operation().await?;
    let res = process_manager::stop_server(&app, state.inner(), &id).await;
    update_tray_summary(&app, &state).await;
    res
}

#[tauri::command]
async fn restart_server(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<(), String> {
    state.monitoring.cancel_pending(&id);
    let _operation = state.guard_operation().await?;
    let res = process_manager::restart_server(&app, state.inner(), &id).await;
    update_tray_summary(&app, &state).await;
    res
}

#[tauri::command]
async fn kill_server(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<(), String> {
    state.monitoring.cancel_pending(&id);
    let _operation = state.guard_operation().await?;
    let res = process_manager::kill_server(&app, state.inner(), &id).await;
    update_tray_summary(&app, &state).await;
    res
}

#[tauri::command]
async fn send_command(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
    command: String,
) -> Result<(), String> {
    process_manager::send_command(&app, state.inner(), &id, &command).await
}

#[tauri::command]
async fn get_console_history(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<Vec<LogEntry>, String> {
    let runtimes = state.runtimes.read().await;
    Ok(runtimes
        .get(&id)
        .map(|rt| rt.log_buffer.iter().cloned().collect())
        .unwrap_or_default())
}

#[tauri::command]
async fn clear_console_history(state: State<'_, Arc<AppState>>, id: String) -> Result<(), String> {
    let mut runtimes = state.runtimes.write().await;
    if let Some(rt) = runtimes.get_mut(&id) {
        rt.log_buffer.clear();
    }
    Ok(())
}

#[tauri::command]
async fn get_metrics_history(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<MetricsHistoryBundle, String> {
    metrics::get_metrics_history(state.inner(), &id).await
}

#[tauri::command]
async fn list_backups(
    state: State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<Vec<BackupEntry>, String> {
    let _operation = state.guard_operation().await?;
    let dir = get_server_working_dir(&state, &server_id).await?;
    state
        .check_work_dir(Path::new(&dir), Some(&server_id), false)
        .await?;
    tokio::task::spawn_blocking(move || backup_engine::list_backups(&dir))
        .await
        .map_err(|e| format!("Backup list task failed: {e}"))?
}

#[tauri::command]
async fn create_backup(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    server_id: String,
    note: String,
) -> Result<BackupEntry, String> {
    let _operation = state.guard_operation().await?;
    get_mutation_dir(&state, &server_id, false).await?;
    backup_engine::create_backup(&app, state.inner(), &server_id, note, BackupKind::Manual).await
}

#[tauri::command]
async fn restore_backup(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    server_id: String,
    backup_id: String,
) -> Result<(), String> {
    state.monitoring.cancel_pending(&server_id);
    let _operation = state.guard_operation().await?;
    get_mutation_dir(&state, &server_id, false).await?;
    let res = backup_engine::restore_backup(&app, state.inner(), &server_id, &backup_id).await;
    update_tray_summary(&app, &state).await;
    res
}

#[tauri::command]
async fn delete_backup(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    backup_id: String,
) -> Result<(), String> {
    let _operation = state.guard_operation().await?;
    let dir = get_mutation_dir(&state, &server_id, false).await?;
    tokio::task::spawn_blocking(move || backup_engine::delete_backup(&dir, &backup_id))
        .await
        .map_err(|e| format!("Delete backup task failed: {e}"))?
}

#[tauri::command]
async fn read_server_properties(
    state: State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<ServerPropertiesDoc, String> {
    let dir = get_server_working_dir(&state, &server_id).await?;
    config_parser::read_server_properties(&dir)
}

#[tauri::command]
async fn write_server_properties(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    updates: HashMap<String, String>,
    expected_raw: String,
    expected_exists: bool,
) -> Result<ServerPropertiesDoc, String> {
    let _operation = state.guard_operation().await?;
    let dir = get_mutation_dir(&state, &server_id, false).await?;
    process_manager::ensure_no_pending_modpack_update(&dir)?;
    // Port changes affect the actual listener and Porthole. Require a stop
    // first instead of displaying a new port for a still-running old socket.
    let new_port = updates
        .get("server-port")
        .map(|v| {
            v.trim()
                .parse::<u16>()
                .ok()
                .filter(|p| *p != 0)
                .ok_or_else(|| "Порт должен быть от 1 до 65535".to_string())
        })
        .transpose()?;
    if new_port.is_some() && state.processes.read().await.contains_key(&server_id) {
        let old_port = read_port_from_properties(&dir).unwrap_or(25565);
        if new_port != Some(old_port) {
            return Err("Остановите сервер перед изменением server-port".into());
        }
    }
    let previous = config_parser::read_server_properties(&dir)?;
    if previous.raw != expected_raw || previous.exists != expected_exists {
        return Err(
            "Файл изменился после загрузки. Обновите редактор, чтобы не потерять чужие изменения."
                .into(),
        );
    }
    let doc = config_parser::write_server_properties_checked(
        &dir,
        &updates,
        Some(&expected_raw),
        Some(expected_exists),
    )?;
    if let Some(new_port) = new_port {
        let mut servers = state.servers.write().await;
        let mut next = servers.clone();
        let target = next
            .iter_mut()
            .find(|s| s.id == server_id)
            .ok_or_else(|| "Профиль не найден".to_string())?;
        target.port = new_port;
        if let Err(error) = storage::save_servers(&state.servers_file, &next) {
            let rollback = config_parser::restore_server_properties(&dir, &previous, &doc);
            return match rollback { Ok(()) => Err(format!("Не сохранён профиль; server.properties восстановлен: {error}")), Err(rollback) => Err(format!("Не сохранён профиль и не удалось восстановить server.properties: {error}; {rollback}")) };
        }
        *servers = next;
    }
    Ok(doc)
}

#[tauri::command]
async fn list_config_files(
    state: State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<Vec<ConfigFileMeta>, String> {
    let dir = get_server_working_dir(&state, &server_id).await?;
    tokio::task::spawn_blocking(move || config_parser::list_config_files(&dir))
        .await
        .map_err(|e| format!("Failed to scan config files: {e}"))?
}

#[tauri::command]
async fn read_raw_config(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    relative_path: String,
) -> Result<String, String> {
    let dir = get_server_working_dir(&state, &server_id).await?;
    config_parser::read_raw_config(&dir, &relative_path)
}

#[tauri::command]
async fn write_raw_config(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    relative_path: String,
    content: String,
) -> Result<(), String> {
    let _operation = state.guard_operation().await?;
    let dir = get_mutation_dir(&state, &server_id, false).await?;
    process_manager::ensure_no_pending_modpack_update(&dir)?;
    if relative_path
        .replace('\\', "/")
        .eq_ignore_ascii_case("server.properties")
    {
        return Err("Для server.properties используйте специализированный редактор: он проверяет значения и синхронизирует порт профиля".into());
    }
    config_parser::write_raw_config(&dir, &relative_path, &content)
}

#[tauri::command]
async fn list_mods(
    state: State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<Vec<ModEntry>, String> {
    let dir = get_server_working_dir(&state, &server_id).await?;
    tokio::task::spawn_blocking(move || mods_manager::list_mods(&dir))
        .await
        .map_err(|e| format!("Failed to list mods: {e}"))?
}

#[tauri::command]
async fn toggle_mod(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    folder: String,
    file_name: String,
) -> Result<ModEntry, String> {
    let _operation = state.guard_operation().await?;
    let dir = get_mutation_dir(&state, &server_id, true).await?;
    process_manager::ensure_no_pending_modpack_update(&dir)?;
    mods_manager::toggle_mod(&dir, &folder, &file_name)
}

#[tauri::command]
async fn add_mods(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    folder: String,
    source_paths: Vec<String>,
) -> Result<Vec<ModEntry>, String> {
    let _operation = state.guard_operation().await?;
    let dir = get_mutation_dir(&state, &server_id, true).await?;
    process_manager::ensure_no_pending_modpack_update(&dir)?;
    mods_manager::add_mods(&dir, &folder, &source_paths)
}

#[tauri::command]
async fn delete_mod(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    folder: String,
    file_name: String,
) -> Result<(), String> {
    let _operation = state.guard_operation().await?;
    let dir = get_mutation_dir(&state, &server_id, true).await?;
    process_manager::ensure_no_pending_modpack_update(&dir)?;
    mods_manager::delete_mod(&dir, &folder, &file_name)
}

async fn world_clone_profiles(
    state: &AppState,
    source_id: &str,
    target_id: &str,
) -> Result<(ServerProfile, ServerProfile), String> {
    if source_id == target_id {
        return Err("Выберите два разных профиля".into());
    }
    let (source, target) = {
        let profiles = state.servers.read().await;
        let source = profiles
            .iter()
            .find(|p| p.id == source_id)
            .cloned()
            .ok_or_else(|| "Исходный профиль не найден".to_string())?;
        let target = profiles
            .iter()
            .find(|p| p.id == target_id)
            .cloned()
            .ok_or_else(|| "Целевой профиль не найден".to_string())?;
        (source, target)
    };
    if source.server_type != ServerType::Minecraft || target.server_type != ServerType::Minecraft {
        return Err("Клонирование доступно только для Minecraft".into());
    }
    {
        let processes = state.processes.read().await;
        if processes.contains_key(source_id) || processes.contains_key(target_id) {
            return Err("Остановите оба сервера перед клонированием мира".into());
        }
    }
    for (profile, id) in [(&source, source_id), (&target, target_id)] {
        process_manager::ensure_no_external_process(state, profile).await?;
        state
            .check_work_dir(Path::new(&profile.working_dir), Some(id), true)
            .await?;
        backup_engine::ensure_no_pending_restore(&profile.working_dir)?;
        profile_templates::ensure_no_pending_world_clone(&profile.working_dir)?;
        process_manager::ensure_no_pending_modpack_update(&profile.working_dir)?;
    }
    Ok((source, target))
}

#[tauri::command]
async fn preview_world_clone(
    state: State<'_, Arc<AppState>>,
    source_id: String,
    target_id: String,
) -> Result<profile_templates::WorldClonePreview, String> {
    let _operation = state.guard_operation().await?;
    let (source, target) = world_clone_profiles(&state, &source_id, &target_id).await?;
    tokio::task::spawn_blocking(move || profile_templates::preview_world_clone(&source, &target))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn clone_worlds(
    state: State<'_, Arc<AppState>>,
    source_id: String,
    target_id: String,
    fingerprint: String,
    confirmed: bool,
) -> Result<profile_templates::WorldCloneResult, String> {
    if !confirmed {
        return Err("Подтвердите копирование мира в отдельную целевую папку".into());
    }
    state.monitoring.cancel_pending(&source_id);
    state.monitoring.cancel_pending(&target_id);
    let _operation = state.guard_operation().await?;
    let (source, target) = world_clone_profiles(&state, &source_id, &target_id).await?;
    tokio::task::spawn_blocking(move || {
        profile_templates::clone_worlds(&source, &target, &fingerprint)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_monitoring(
    state: State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<monitoring::MonitoringView, String> {
    monitoring::get_monitoring(&state, &server_id).await
}
#[tauri::command]
async fn probe_ticks(
    state: State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<monitoring::MonitoringView, String> {
    let _operation = state.guard_operation().await?;
    monitoring::probe_ticks(state.inner(), &server_id).await
}
#[tauri::command]
async fn set_autorestart(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    enabled: bool,
    confirmed: bool,
) -> Result<monitoring::MonitoringView, String> {
    let _operation = state.guard_operation().await?;
    monitoring::set_autorestart(&state, &server_id, enabled, confirmed).await
}
#[tauri::command]
async fn cancel_restart(
    state: State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<monitoring::MonitoringView, String> {
    state.monitoring.cancel_pending(&server_id);
    monitoring::get_monitoring(&state, &server_id).await
}

#[tauri::command]
async fn get_network_diagnostics(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    fetch_external_ip: bool,
) -> Result<NetworkDiagnostics, String> {
    let port = {
        let servers = state.servers.read().await;
        servers
            .iter()
            .find(|s| s.id == server_id)
            .map(|s| s.port)
            .ok_or_else(|| format!("Server not found: {server_id}"))?
    };
    network::get_diagnostics(port, fetch_external_ip).await
}

#[tauri::command]
async fn check_external_port(port: u16) -> Result<ExternalPortResult, String> {
    network::check_external_port(port).await
}

#[tauri::command]
async fn hide_to_tray(app: AppHandle) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("main") {
        win.hide()
            .map_err(|e| format!("Failed to hide window: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
async fn graceful_shutdown_all(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    shutdown_all_and_exit(&app, state.inner(), true).await
}

async fn shutdown_all_and_exit(
    app: &AppHandle,
    state: &Arc<AppState>,
    allow_stop: bool,
) -> Result<(), String> {
    let _operation = state.operation_lock.lock().await;
    if state.has_active_installs() {
        return Err(
            "Загрузка/установка ещё выполняется. Дождитесь завершения или отмените её.".into(),
        );
    }
    if state.shutting_down.swap(true, Ordering::SeqCst) {
        return Err("Остановка уже выполняется".into());
    }
    let running_ids: Vec<String> = state.processes.read().await.keys().cloned().collect();
    if !allow_stop && !running_ids.is_empty() {
        let running_servers = state
            .servers
            .read()
            .await
            .iter()
            .filter(|s| running_ids.contains(&s.id))
            .map(|s| RunningServerBrief {
                id: s.id.clone(),
                name: s.name.clone(),
            })
            .collect();
        state.shutting_down.store(false, Ordering::SeqCst);
        let _ = app.emit(
            "app:close-requested",
            CloseRequestedEvent { running_servers },
        );
        return Ok(());
    }
    for profile in state.servers.read().await.iter() {
        state.monitoring.cancel_pending(&profile.id);
    }
    state.porthole.stop_all().await;
    let mut handles = Vec::new();
    for sid in running_ids {
        let app_c = app.clone();
        let state_c = Arc::clone(state);
        handles.push(tokio::spawn(async move {
            process_manager::stop_server(&app_c, &state_c, &sid).await
        }));
    }
    let mut errors = Vec::new();
    for handle in handles {
        match handle.await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => errors.push(err),
            Err(err) => errors.push(err.to_string()),
        }
    }
    if !errors.is_empty() || !state.processes.read().await.is_empty() {
        state.shutting_down.store(false, Ordering::SeqCst);
        show_main_window(app);
        return Err(format!(
            "Не все серверы остановились. ServerDock оставлен открытым: {}",
            errors.join("; ")
        ));
    }
    if let Some(flag) = app.try_state::<ExitFlag>() {
        flag.0.store(true, Ordering::SeqCst);
    }
    app.exit(0);
    Ok(())
}

fn read_port_from_properties(working_dir: &str) -> Option<u16> {
    let doc = config_parser::read_server_properties(working_dir).ok()?;
    doc.entries
        .into_iter()
        .rev()
        .find(|e| e.key == "server-port")
        .and_then(|e| e.value.trim().parse::<u16>().ok())
        .filter(|p| *p > 0)
}

fn spawn_auto_backup_scheduler(app: AppHandle, state: Arc<AppState>) {
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(20));
        loop {
            ticker.tick().await;
            let now_sec = Local::now().timestamp();

            let candidates: Vec<String> = {
                let servers = state.servers.read().await;
                let runtimes = state.runtimes.read().await;
                let mut due = Vec::new();
                for srv in servers.iter() {
                    if !srv.backup_config.auto_enabled {
                        continue;
                    }
                    let interval_sec = (srv.backup_config.interval_minutes.max(1) as i64) * 60;
                    if let Some(rt) = runtimes.get(&srv.id) {
                        if rt.status == ServerStatus::Online
                            && now_sec - rt.last_auto_backup_sec >= interval_sec
                        {
                            due.push(srv.id.clone());
                        }
                    }
                }
                due
            };

            for sid in candidates {
                // Avoid triggering overlapping auto-backups if locked
                let locked = state.backup_locks.lock().await.contains(&sid);
                if locked {
                    continue;
                }
                let app_c = app.clone();
                let state_c = Arc::clone(&state);
                tokio::spawn(async move {
                    let Ok(_operation) = state_c.operation_lock.try_lock() else {
                        return;
                    };
                    if state_c.shutting_down.load(Ordering::SeqCst)
                        || get_mutation_dir(&state_c, &sid, false).await.is_err()
                    {
                        return;
                    }
                    let still_due = {
                        let servers = state_c.servers.read().await;
                        let runtimes = state_c.runtimes.read().await;
                        servers.iter().find(|p| p.id == sid).is_some_and(|p| {
                            p.backup_config.auto_enabled
                                && runtimes.get(&sid).is_some_and(|rt| {
                                    rt.status == ServerStatus::Online
                                        && Local::now().timestamp() - rt.last_auto_backup_sec
                                            >= (p.backup_config.interval_minutes.max(1) as i64) * 60
                                })
                        })
                    };
                    if !still_due {
                        return;
                    }
                    let _ = backup_engine::create_backup(
                        &app_c,
                        &state_c,
                        &sid,
                        "Автобэкап по расписанию".to_string(),
                        BackupKind::Auto,
                    )
                    .await;
                });
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let app_handle = app.handle().clone();
            let paths = storage::StoragePaths::from_app(&app_handle)
                .map_err(std::io::Error::other)?;
            let lease = match acquire_instance_lease(&paths.servers_file.with_file_name(".serverdock-instance.lock")) {
                Ok(lease) => lease,
                Err(error) => { show_start_failure(&error); return Err(std::io::Error::other(error).into()); }
            };
            app.manage(lease);
            let servers = storage::load_servers(&paths.servers_file)
                .map_err(std::io::Error::other)?;
            let settings = storage::load_settings(&paths.settings_file)
                .map_err(std::io::Error::other)?;

            let shared_state = Arc::new(AppState::new(
                servers,
                settings,
                paths.servers_file,
                paths.settings_file,
            ));

            app.manage(Arc::clone(&shared_state));
            app.manage(ExitFlag(AtomicBool::new(false)));

            // Build Windows system tray
            let open_item = MenuItem::with_id(app, "open", "Открыть ServerDock", true, None::<&str>)?;
            let status_item =
                MenuItem::with_id(app, "status", "Все серверы остановлены", false, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let quit_item =
                MenuItem::with_id(app, "quit", "Остановить все и выйти", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open_item, &status_item, &sep, &quit_item])?;

            app.manage(TrayState { status_item });

            let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                .menu(&menu)
                .tooltip("ServerDock")
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => show_main_window(app),
                    "quit" => {
                        let app_c = app.clone();
                        let state = Arc::clone(&app.state::<Arc<AppState>>());
                        tauri::async_runtime::spawn(async move {
                            if let Err(error) = shutdown_all_and_exit(&app_c, &state, true).await {
                                show_main_window(&app_c);
                                let _ = app_c.emit("app:operation-blocked", error);
                            }
                        });
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            tray_builder.build(app)?;

            metrics::spawn_metrics_loop(app_handle.clone(), Arc::clone(&shared_state));
            spawn_auto_backup_scheduler(app_handle.clone(), Arc::clone(&shared_state));

            // Keep tray status refreshed every 3s cleanly
            let tray_app = app_handle;
            let tray_state = shared_state;
            tauri::async_runtime::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(3));
                loop {
                    ticker.tick().await;
                    update_tray_summary(&tray_app, &tray_state).await;
                }
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                if let Some(flag) = app.try_state::<ExitFlag>() {
                    if flag.0.load(Ordering::SeqCst) {
                        return;
                    }
                }
                let state = app.state::<Arc<AppState>>();
                api.prevent_close();
                if state.has_active_installs() || state.shutting_down.load(Ordering::SeqCst) || state.operation_lock.try_lock().is_err() {
                    let _ = app.emit("app:operation-blocked", "Дождитесь завершения установки или остановки серверов (или отмените установку).".to_string());
                    return;
                }
                let running_servers: Vec<RunningServerBrief> =
                    tauri::async_runtime::block_on(async {
                        let procs = state.processes.read().await;
                        if procs.is_empty() {
                            return Vec::new();
                        }
                        let servers = state.servers.read().await;
                        servers
                            .iter()
                            .filter(|s| procs.contains_key(&s.id))
                            .map(|s| RunningServerBrief {
                                id: s.id.clone(),
                                name: s.name.clone(),
                            })
                            .collect()
                    });

                if !running_servers.is_empty() {
                    let _ = app.emit("app:close-requested", CloseRequestedEvent { running_servers });
                } else {
                    let app_c = app.clone();
                    let state = Arc::clone(state.inner());
                    tauri::async_runtime::spawn(async move {
                        if let Err(error) = shutdown_all_and_exit(&app_c, &state, false).await { let _ = app_c.emit("app:operation-blocked", error); }
                    });
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            list_servers,
            core_catalog::core_versions,
            core_catalog::core_builds,
            core_catalog::core_requirements,
            core_catalog::core_java_status,
            core_catalog::download_core,
            core_catalog::cancel_core_download,
            modpacks::modpack_search,
            modpacks::modpack_versions,
            modpacks::modpack_inspect,
            modpacks::modpack_install,
            modpacks::modpack_cancel,
            modpacks::updates::modpack_status,
            modpacks::updates::modpack_update_preview,
            modpacks::updates::modpack_update_apply,
            modpacks::updates::modpack_update_discard,
            modpacks::updates::modpack_rollback_preview,
            modpacks::updates::modpack_rollback_apply,
            porthole::porthole_detect,
            porthole::porthole_status,
            porthole::porthole_configure,
            porthole::porthole_start,
            porthole::porthole_stop,
            players::list_players,
            players::read_player_inventory,
            players::moderate_player,
            server_doctor::scan_server_doctor,
            server_doctor::inspect_server_folder,
            preview_world_clone,
            clone_worlds,
            get_monitoring,
            probe_ticks,
            set_autorestart,
            cancel_restart,
            create_server,
            update_server,
            delete_server,
            get_app_settings,
            update_app_settings,
            detect_java_installations,
            check_eula,
            write_eula,
            open_in_explorer,
            start_server,
            stop_server,
            restart_server,
            kill_server,
            send_command,
            get_console_history,
            clear_console_history,
            get_metrics_history,
            list_backups,
            create_backup,
            restore_backup,
            delete_backup,
            read_server_properties,
            write_server_properties,
            list_config_files,
            read_raw_config,
            write_raw_config,
            list_mods,
            toggle_mod,
            add_mods,
            delete_mod,
            get_network_diagnostics,
            check_external_port,
            hide_to_tray,
            graceful_shutdown_all
        ])
        .run(tauri::generate_context!())
        .expect("error while running ServerDock");
}

#[cfg(test)]
mod integration_safety_tests {
    use super::*;
    #[test]
    fn instance_lease_rejects_second_owner_and_releases() {
        let dir = std::env::temp_dir().join(format!("serverdock_instance_{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("instance.lock");
        let first = acquire_instance_lease(&path).unwrap();
        assert!(acquire_instance_lease(&path).is_err());
        drop(first);
        let second = acquire_instance_lease(&path).unwrap();
        drop(second);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
