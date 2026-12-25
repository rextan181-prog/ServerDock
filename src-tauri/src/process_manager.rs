use crate::models::{
    JavaInstallation, LaunchMode, LogEntry, LogLevel, ServerPlayersEvent, ServerProfile,
    ServerStatus, ServerStatusEvent, ServerType,
};
use crate::state::{ActiveProcess, AppState};
use chrono::Local;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex, Notify};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub(crate) fn ensure_no_pending_modpack_update(working_dir: &str) -> Result<(), String> {
    let marker = Path::new(working_dir).join(".serverdock-modpack-update-pending.json");
    match fs::symlink_metadata(&marker) {
        Ok(_) => Err(
            "Незавершённое обновление сборки: восстановите сохранённый снимок перед запуском."
                .into(),
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Не удалось проверить состояние обновления: {e}")),
    }
}

pub async fn ensure_no_external_process(
    state: &AppState,
    profile: &ServerProfile,
) -> Result<(), String> {
    crate::run_ownership::ensure_no_external_process(state, profile).await
}

pub async fn start_server(
    app: &AppHandle,
    state: &Arc<AppState>,
    server_id: &str,
) -> Result<(), String> {
    let profile = {
        let servers = state.servers.read().await;
        servers
            .iter()
            .find(|s| s.id == server_id)
            .cloned()
            .ok_or_else(|| format!("Server not found: {server_id}"))?
    };

    {
        let procs = state.processes.read().await;
        if procs.contains_key(server_id) {
            return Err("Server is already running".to_string());
        }
    }

    let work_dir = Path::new(&profile.working_dir);
    if !work_dir.is_dir() {
        return Err(format!(
            "Working directory does not exist: {}",
            profile.working_dir
        ));
    }

    state
        .check_work_dir(work_dir, Some(server_id), false)
        .await?;
    ensure_no_external_process(state, &profile).await?;
    crate::backup_engine::ensure_no_pending_restore(&profile.working_dir)?;
    crate::profile_templates::ensure_no_pending_world_clone(&profile.working_dir)?;
    ensure_no_pending_modpack_update(&profile.working_dir)?;
    validate_launch_selection(
        &profile.server_type,
        work_dir,
        Path::new(&profile.executable_path),
        profile.launch_mode,
        profile.forge_launch.as_ref(),
    )?;
    verify_core_metadata(&profile).await?;
    if profile.server_type == ServerType::Minecraft && !check_eula(&profile.working_dir)? {
        return Err(
            "Minecraft EULA ещё не принят для этой папки. Примите его явно перед запуском.".into(),
        );
    }
    if profile.server_type == ServerType::Minecraft {
        let doc = crate::config_parser::read_server_properties(&profile.working_dir)?;
        let actual = if let Some(entry) = doc.entries.iter().rev().find(|e| e.key == "server-port")
        {
            entry
                .value
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or_else(|| "Некорректный server-port в server.properties".to_string())?
        } else {
            25565
        };
        if profile.port != actual {
            return Err(format!("Порт профиля {} не совпадает с server.properties ({}). Синхронизируйте настройки перед запуском.", profile.port, actual));
        }
        if crate::network::check_local_port_listening(actual).0 {
            return Err(format!("TCP-порт {actual} занят другим процессом. Выберите свободный порт в свойствах сервера."));
        }
    }
    let required_java = profile
        .forge_launch
        .as_ref()
        .map(|mode| mode.minimum_java)
        .or_else(|| {
            profile
                .core_metadata
                .as_ref()
                .and_then(|core| core.minimum_java)
        });
    if let Some(required_java) = required_java {
        crate::forge_launcher::validate_forge_java(profile.java_path.as_deref(), required_java)
            .await?;
    }

    let mut cmd = build_launch_command(&profile)?;
    cmd.current_dir(work_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut run_receipt = crate::run_ownership::prepare(state, &profile)?;
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            crate::run_ownership::finished(state, &run_receipt);
            return Err(format!("Не удалось запустить сервер: {error}"));
        }
    };

    #[cfg(windows)]
    let owned_job = match OwnedServerJob::attach(&child) {
        Ok(job) => job,
        Err(err) => {
            if child.kill().await.is_ok() {
                crate::run_ownership::finished(state, &run_receipt);
            }
            return Err(format!(
                "Не удалось обеспечить безопасное управление процессом: {err}"
            ));
        }
    };
    let pid = match child.id() {
        Some(pid) => pid,
        None => {
            crate::run_ownership::finished(state, &run_receipt);
            return Err("Процесс завершился до подтверждения запуска".into());
        }
    };
    let receipt_error = crate::run_ownership::spawned(state, &mut run_receipt, pid).err();
    let (force_stop, mut force_rx) = mpsc::unbounded_channel::<()>();
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let now_ms = Local::now().timestamp_millis();
    let now_sec = Local::now().timestamp();
    let initial_status = match profile.server_type {
        ServerType::Minecraft => ServerStatus::Starting,
        ServerType::Custom => ServerStatus::Online,
    };

    {
        let mut runtimes = state.runtimes.write().await;
        let rt = runtimes.entry(server_id.to_string()).or_default();
        rt.status = initial_status.clone();
        rt.pid = Some(pid);
        rt.started_at = Some(now_ms);
        rt.exit_code = None;
        rt.online_players.clear();
        rt.metrics_history.clear();
        rt.latest_metrics = None;
        rt.last_auto_backup_sec = now_sec;
    }

    let active_proc = Arc::new(ActiveProcess {
        pid,
        stdin: Mutex::new(stdin),
        stop_requested: AtomicBool::new(false),
        exit_notify: Arc::new(Notify::new()),
        force_stop,
    });

    {
        let mut procs = state.processes.write().await;
        procs.insert(server_id.to_string(), Arc::clone(&active_proc));
    }
    state.monitoring.monitoring_started(server_id, pid);

    emit_status(
        app,
        server_id,
        initial_status,
        Some(pid),
        None,
        Some(now_ms),
    );
    emit_players(app, server_id, Vec::new());
    if let Some(error) = receipt_error {
        push_log_line(app,state,server_id,format!("[ServerDock] Не удалось сохранить запись PID запуска: {error}. Контроль текущего процесса сохранён."),LogLevel::Warn,false,&profile.server_type).await;
    }

    push_log_line(
        app,
        state,
        server_id,
        format!(
            "[ServerDock] Запуск сервера '{}' (PID {pid})...",
            profile.name
        ),
        LogLevel::System,
        false,
        &profile.server_type,
    )
    .await;

    if let Some(out) = stdout {
        spawn_stream_reader(
            app.clone(),
            Arc::clone(state),
            server_id.to_string(),
            profile.server_type.clone(),
            pid,
            out,
            false,
        );
    }

    if let Some(err) = stderr {
        spawn_stream_reader(
            app.clone(),
            Arc::clone(state),
            server_id.to_string(),
            profile.server_type.clone(),
            pid,
            err,
            true,
        );
    }

    // Monitor child process exit without locking Child across await
    let app_clone = app.clone();
    let state_clone = Arc::clone(state);
    let sid = server_id.to_string();
    let proc_ref = Arc::clone(&active_proc);

    tokio::spawn(async move {
        let status_res = tokio::select! {
            status = child.wait() => status,
            Some(()) = force_rx.recv() => {
                // No PID lookup or taskkill: only terminate the exact owned job/child.
                #[cfg(windows)]
                if let Err(err) = owned_job.terminate() { eprintln!("ServerDock owned job termination failed: {err}"); }
                let _ = child.start_kill();
                child.wait().await
            }
        };
        let code = status_res.ok().and_then(|s| s.code());
        // A launcher script can finish before its game child. Keep the exact
        // owned job registered until all descendants exit, instead of claiming
        // Offline while an unmanaged world is still running. No automatic kill.
        #[cfg(windows)]
        {
            let mut warned = false;
            loop {
                match owned_job.active_processes() {
                    Ok(0) => break,
                    Ok(_) | Err(_) => {
                        if !warned {
                            warned = true;
                            if let Some(rt) = state_clone.runtimes.write().await.get_mut(&sid) {
                                rt.status = ServerStatus::Stopping;
                                rt.latest_metrics = None;
                            }
                            emit_status(
                                &app_clone,
                                &sid,
                                ServerStatus::Stopping,
                                Some(pid),
                                code,
                                None,
                            );
                            let _ = state_clone.porthole.stop(&sid).await;
                            push_log_line(&app_clone,&state_clone,&sid,"[ServerDock] Родительский скрипт завершился, но принадлежащее ему дерево ещё не подтверждено как остановленное. Используйте запуск сервера на переднем плане; для принудительного завершения доступен Kill только собственного дерева.".into(),LogLevel::Warn,false,&ServerType::Custom).await;
                        }
                    }
                }
                tokio::select! {
                    Some(()) = force_rx.recv() => { if let Err(err)=owned_job.terminate(){ eprintln!("ServerDock owned job termination failed: {err}"); } },
                    _ = tokio::time::sleep(Duration::from_millis(300)) => {}
                }
            }
        }
        let requested_stop = proc_ref.stop_requested.load(Ordering::SeqCst);
        // Prevent any delayed ready log from reopening the tunnel while exiting.
        if let Some(rt) = state_clone.runtimes.write().await.get_mut(&sid) {
            rt.status = ServerStatus::Stopping;
        }
        let _ = state_clone.porthole.stop(&sid).await;

        let final_status = if requested_stop {
            ServerStatus::Offline
        } else {
            match code {
                Some(0) => ServerStatus::Offline,
                _ => ServerStatus::Crashed,
            }
        };

        {
            let mut runtimes = state_clone.runtimes.write().await;
            let rt = runtimes.entry(sid.clone()).or_default();
            rt.status = final_status.clone();
            rt.pid = None;
            rt.started_at = None;
            rt.exit_code = code;
            rt.online_players.clear();
            rt.latest_metrics = None;
        }

        emit_players(&app_clone, &sid, Vec::new());
        emit_status(&app_clone, &sid, final_status.clone(), None, code, None);

        let exit_msg = match (final_status, code) {
            (ServerStatus::Crashed, Some(c)) => {
                format!("[ServerDock] Процесс аварийно завершился (код {c}).")
            }
            (ServerStatus::Crashed, None) => {
                "[ServerDock] Процесс аварийно завершился.".to_string()
            }
            (_, Some(c)) => format!("[ServerDock] Сервер остановлен (код выхода {c})."),
            (_, None) => "[ServerDock] Сервер остановлен.".to_string(),
        };

        push_log_line(
            &app_clone,
            &state_clone,
            &sid,
            exit_msg,
            LogLevel::System,
            false,
            &ServerType::Custom,
        )
        .await;

        crate::run_ownership::finished(&state_clone, &run_receipt);
        // Release ownership only once all final runtime/status/log updates finish.
        {
            let mut procs = state_clone.processes.write().await;
            if procs.get(&sid).is_some_and(|p| Arc::ptr_eq(p, &proc_ref)) {
                procs.remove(&sid);
            }
        }
        proc_ref.exit_notify.notify_waiters();
        crate::monitoring::on_exit(
            app_clone,
            state_clone,
            sid,
            !requested_stop && code.is_some_and(|c| c != 0),
            code,
            pid,
        )
        .await;
    });

    Ok(())
}

pub async fn stop_server(
    app: &AppHandle,
    state: &Arc<AppState>,
    server_id: &str,
) -> Result<(), String> {
    let stop_cmd = {
        let servers = state.servers.read().await;
        servers
            .iter()
            .find(|s| s.id == server_id)
            .map(|s| s.stop_command.clone())
            .unwrap_or_else(|| "stop".to_string())
    };

    let proc_ref = {
        let procs = state.processes.read().await;
        procs.get(server_id).cloned()
    };

    let Some(proc_ref) = proc_ref else {
        return Ok(());
    };

    let exited = proc_ref.exit_notify.notified();
    tokio::pin!(exited);
    exited.as_mut().enable();
    proc_ref.stop_requested.store(true, Ordering::SeqCst);

    let (pid, started_at) = {
        let mut runtimes = state.runtimes.write().await;
        let Some(rt) = runtimes.get_mut(server_id) else {
            return Ok(());
        };
        if rt.pid != Some(proc_ref.pid)
            || matches!(rt.status, ServerStatus::Offline | ServerStatus::Crashed)
        {
            return Ok(());
        }
        rt.status = ServerStatus::Stopping;
        (rt.pid, rt.started_at)
    };

    emit_status(
        app,
        server_id,
        ServerStatus::Stopping,
        pid,
        None,
        started_at,
    );
    let _ = state.porthole.stop(server_id).await;

    let cmd_to_send = if stop_cmd.trim().is_empty() {
        "stop".to_string()
    } else {
        stop_cmd
    };

    push_log_line(
        app,
        state,
        server_id,
        format!("[ServerDock] Отправка команды мягкой остановки: '{cmd_to_send}'"),
        LogLevel::System,
        false,
        &ServerType::Custom,
    )
    .await;

    if let Err(err) = write_to_stdin(&proc_ref, &cmd_to_send).await {
        if !state.processes.read().await.contains_key(server_id) {
            return Ok(());
        }
        return Err(format!("Не удалось отправить команду остановки: {err}"));
    }
    if !state.processes.read().await.contains_key(server_id) {
        return Ok(());
    }
    // Wait up to 35 seconds for graceful shutdown
    match tokio::time::timeout(Duration::from_secs(35), exited).await {
        Ok(_) => Ok(()),
        Err(_) => {
            // Double check if already removed
            let still_running = state.processes.read().await.contains_key(server_id);
            if still_running {
                Err("Таймаут ожидания мягкой остановки (35с). Если процесс завис, используйте Kill.".to_string())
            } else {
                Ok(())
            }
        }
    }
}

pub async fn restart_server(
    app: &AppHandle,
    state: &Arc<AppState>,
    server_id: &str,
) -> Result<(), String> {
    let is_running = state.processes.read().await.contains_key(server_id);
    if is_running {
        stop_server(app, state, server_id).await?;
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    start_server(app, state, server_id).await
}

pub async fn kill_server(
    app: &AppHandle,
    state: &Arc<AppState>,
    server_id: &str,
) -> Result<(), String> {
    let proc_ref = {
        let procs = state.processes.read().await;
        procs.get(server_id).cloned()
    };

    let Some(proc_ref) = proc_ref else {
        return Ok(());
    };

    let exited = proc_ref.exit_notify.notified();
    tokio::pin!(exited);
    exited.as_mut().enable();
    proc_ref.stop_requested.store(true, Ordering::SeqCst);
    let (pid, started_at) = {
        let mut runtimes = state.runtimes.write().await;
        let Some(rt) = runtimes.get_mut(server_id) else {
            return Ok(());
        };
        if rt.pid != Some(proc_ref.pid)
            || matches!(rt.status, ServerStatus::Offline | ServerStatus::Crashed)
        {
            return Ok(());
        }
        rt.status = ServerStatus::Stopping;
        (rt.pid, rt.started_at)
    };
    emit_status(
        app,
        server_id,
        ServerStatus::Stopping,
        pid,
        None,
        started_at,
    );
    let _ = state.porthole.stop(server_id).await;

    push_log_line(
        app,
        state,
        server_id,
        "[ServerDock] Принудительное завершение дерева процессов (Kill)...".to_string(),
        LogLevel::Warn,
        false,
        &ServerType::Custom,
    )
    .await;

    if !state.processes.read().await.contains_key(server_id) {
        return Ok(());
    }
    if proc_ref.force_stop.send(()).is_err() && state.processes.read().await.contains_key(server_id)
    {
        return Err("Не удалось передать запрос завершения собственному процессу".into());
    }
    if tokio::time::timeout(Duration::from_secs(8), exited)
        .await
        .is_err()
        && state.processes.read().await.contains_key(server_id)
    {
        return Err("Не подтверждено завершение процесса. Подождите и проверьте состояние.".into());
    }
    Ok(())
}

pub async fn send_command(
    app: &AppHandle,
    state: &Arc<AppState>,
    server_id: &str,
    command: &str,
) -> Result<(), String> {
    let trimmed = command.trim_end_matches(&['\r', '\n'][..]);
    if trimmed.is_empty() {
        return Ok(());
    }

    let proc_ref = {
        let procs = state.processes.read().await;
        procs
            .get(server_id)
            .cloned()
            .ok_or_else(|| "Сервер не запущен".to_string())?
    };

    write_to_stdin(&proc_ref, trimmed).await?;

    push_log_line(
        app,
        state,
        server_id,
        format!("> {trimmed}"),
        LogLevel::System,
        false,
        &ServerType::Custom,
    )
    .await;

    Ok(())
}

pub async fn send_raw_command_silent(
    state: &Arc<AppState>,
    server_id: &str,
    command: &str,
) -> Result<(), String> {
    let proc_ref = {
        let procs = state.processes.read().await;
        procs
            .get(server_id)
            .cloned()
            .ok_or_else(|| "Server is not running".to_string())?
    };
    write_to_stdin(&proc_ref, command).await
}

async fn write_to_stdin(proc_ref: &ActiveProcess, command: &str) -> Result<(), String> {
    if command.contains(['\r', '\n', '\0']) || command.trim().is_empty() {
        return Err("Команда должна быть одной непустой строкой".into());
    }
    let mut guard = proc_ref.stdin.lock().await;
    let stdin = guard
        .as_mut()
        .ok_or_else(|| "Process stdin is closed".to_string())?;
    let payload = format!("{command}\n");
    stdin
        .write_all(payload.as_bytes())
        .await
        .map_err(|e| format!("Failed to write to stdin: {e}"))?;
    stdin
        .flush()
        .await
        .map_err(|e| format!("Failed to flush stdin: {e}"))?;
    Ok(())
}

// Drain excessively large lines at bounded memory instead of read_until
// allocating indefinitely for a malformed/modded process with no newline.
async fn bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<Option<bool>> {
    out.clear();
    let mut truncated = false;
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            return Ok(if out.is_empty() && !truncated {
                None
            } else {
                Some(truncated)
            });
        }
        let newline = chunk.iter().position(|b| *b == b'\n');
        let take = newline.unwrap_or(chunk.len());
        let keep = take.min(limit.saturating_sub(out.len()));
        out.extend_from_slice(&chunk[..keep]);
        if keep < take {
            truncated = true;
        }
        reader.consume(take + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(Some(truncated));
        }
    }
}

fn spawn_stream_reader<R>(
    app: AppHandle,
    state: Arc<AppState>,
    server_id: String,
    server_type: ServerType,
    expected_pid: u32,
    reader: R,
    is_stderr: bool,
) where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut buf_reader = BufReader::new(reader);
        let mut buf = Vec::with_capacity(512);
        while let Ok(Some(truncated)) = bounded_line(&mut buf_reader, &mut buf, 8 * 1024).await {
            while matches!(buf.last(), Some(b'\r')) {
                buf.pop();
            }
            let mut line = String::from_utf8_lossy(&buf).to_string();
            if truncated {
                line.push_str(" … [длинная строка обрезана]");
            }
            let stripped = strip_ansi(&line);
            if !truncated {
                if is_stderr {
                    crate::monitoring::observe_stderr(&state, &server_id, expected_pid, &stripped);
                } else {
                    crate::monitoring::observe_line(&state, &server_id, expected_pid, &stripped);
                }
            }
            let (level, is_chat) = classify_log(&stripped, is_stderr);
            let effective_type = if truncated {
                &ServerType::Custom
            } else {
                &server_type
            };
            push_log_line_impl(
                &app,
                &state,
                &server_id,
                line,
                level,
                is_chat,
                effective_type,
                Some(expected_pid),
            )
            .await;
        }
    });
}

pub async fn push_log_line(
    app: &AppHandle,
    state: &Arc<AppState>,
    server_id: &str,
    line: String,
    level: LogLevel,
    is_chat: bool,
    server_type: &ServerType,
) {
    push_log_line_impl(
        app,
        state,
        server_id,
        line,
        level,
        is_chat,
        server_type,
        None,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn push_log_line_impl(
    app: &AppHandle,
    state: &Arc<AppState>,
    server_id: &str,
    line: String,
    level: LogLevel,
    is_chat: bool,
    server_type: &ServerType,
    expected_pid: Option<u32>,
) {
    let timestamp = Local::now().format("%H:%M:%S").to_string();
    let stripped = strip_ansi(&line);

    let mut status_transition: Option<(ServerStatus, Option<u32>, Option<i64>)> = None;
    let mut players_changed: Option<Vec<String>> = None;

    let entry = {
        let mut runtimes = state.runtimes.write().await;
        let rt = runtimes.entry(server_id.to_string()).or_default();
        if expected_pid.is_some() && rt.pid != expected_pid {
            return;
        }
        let entry = LogEntry {
            id: rt.next_log_id,
            server_id: server_id.to_string(),
            timestamp,
            line,
            level,
            is_chat,
        };
        rt.next_log_id += 1;
        if rt.log_buffer.len() >= 5000 {
            rt.log_buffer.pop_front();
        }
        rt.log_buffer.push_back(entry.clone());

        if *server_type == ServerType::Minecraft {
            if rt.status == ServerStatus::Starting && is_minecraft_ready_line(&stripped) {
                rt.status = ServerStatus::Online;
                status_transition = Some((ServerStatus::Online, rt.pid, rt.started_at));
            }
            if let Some(joined) = parse_player_join(&stripped) {
                if !rt.online_players.contains(&joined) {
                    rt.online_players.push(joined);
                    players_changed = Some(rt.online_players.clone());
                }
            } else if let Some(left) = parse_player_leave(&stripped) {
                let before = rt.online_players.len();
                rt.online_players.retain(|p| p != &left);
                if rt.online_players.len() != before {
                    players_changed = Some(rt.online_players.clone());
                }
            }
        }

        entry
    };

    let _ = app.emit("server:log", &entry);

    if let Some((status, pid, started_at)) = status_transition {
        if state
            .runtimes
            .read()
            .await
            .get(server_id)
            .is_some_and(|rt| rt.status == status && rt.pid == pid)
        {
            emit_status(app, server_id, status, pid, None, started_at);
            let state = Arc::clone(state);
            let server_id = server_id.to_string();
            tokio::spawn(async move {
                crate::porthole::auto_start(&state, &server_id).await;
            });
        }
    }
    if let Some(players) = players_changed {
        emit_players(app, server_id, players);
    }
}

pub fn emit_status(
    app: &AppHandle,
    server_id: &str,
    status: ServerStatus,
    pid: Option<u32>,
    exit_code: Option<i32>,
    started_at: Option<i64>,
) {
    let payload = ServerStatusEvent {
        server_id: server_id.to_string(),
        status,
        pid,
        exit_code,
        started_at,
    };
    let _ = app.emit("server:status", payload);
}

pub fn emit_players(app: &AppHandle, server_id: &str, online_players: Vec<String>) {
    let count = online_players.len();
    let payload = ServerPlayersEvent {
        server_id: server_id.to_string(),
        online_players,
        count,
    };
    let _ = app.emit("server:players", payload);
}

// Verify local provenance when a core was downloaded by ServerDock. A hash is
// integrity evidence, not proof of publisher identity; manual imports omit it.
pub async fn verify_core_metadata(profile: &ServerProfile) -> Result<(), String> {
    let Some(metadata) = profile.core_metadata.as_ref() else {
        return Ok(());
    };
    if profile.server_type != ServerType::Minecraft
        || metadata.sha256.len() != 64
        || !metadata.sha256.bytes().all(|c| c.is_ascii_hexdigit())
        || metadata.minecraft_version.trim().is_empty()
        || metadata.build_id.trim().is_empty()
    {
        return Err("Некорректные метаданные установленного ядра".into());
    }
    if let Some(mode) = profile.forge_launch.as_ref() {
        if metadata.provider != mode.provider
            || metadata.minecraft_version != mode.minecraft_version
            || metadata.build_id != mode.build_id
            || metadata.minimum_java != Some(mode.minimum_java)
        {
            return Err("Метаданные ядра не соответствуют установленному Forge/NeoForge".into());
        }
        return Ok(()); // The generated launch argfile is separately validated.
    }
    let path = PathBuf::from(&profile.executable_path);
    let expected = metadata.sha256.clone();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > 2 * 1024 * 1024 * 1024 { return Err("Некорректный файл установленного ядра".to_string()); }
        let mut file = fs::File::open(&path).map_err(|e| e.to_string())?;
        let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
        let mut buffer = vec![0u8; 64 * 1024];
        loop { let n = file.read(&mut buffer).map_err(|e| e.to_string())?; if n == 0 { break; } ctx.update(&buffer[..n]); }
        let actual = hex::encode(ctx.finish().as_ref());
        if !actual.eq_ignore_ascii_case(&expected) { return Err("Файл ядра изменён после установки. Проверьте его или импортируйте обновлённое ядро отдельным профилем.".into()); }
        Ok(())
    }).await.map_err(|e| format!("Не удалось проверить ядро: {e}"))?
}

pub fn validate_launch_selection(
    server_type: &ServerType,
    working_dir: &Path,
    executable: &Path,
    launch_mode: LaunchMode,
    forge_launch: Option<&crate::forge_launcher::ForgeLaunchMode>,
) -> Result<(), String> {
    if !working_dir.is_dir() {
        return Err("Рабочая папка сервера не существует".into());
    }
    if !executable.is_file() {
        return Err(format!("Файл запуска не найден: {}", executable.display()));
    }
    match (server_type, launch_mode, forge_launch) {
        (ServerType::Minecraft, LaunchMode::ForgeArgs, Some(mode)) => {
            crate::forge_launcher::forge_launch_argument(working_dir, mode)?;
            let expected = working_dir
                .join(&mode.argfile)
                .canonicalize()
                .map_err(|e| e.to_string())?;
            let actual = executable.canonicalize().map_err(|e| e.to_string())?;
            if expected != actual {
                return Err("Файл запуска не соответствует установленному Forge/NeoForge".into());
            }
        }
        (ServerType::Minecraft, LaunchMode::Jar, None) => {
            if !executable
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("jar"))
            {
                return Err("Выберите JAR Minecraft или установите поддерживаемое ядро".into());
            }
        }
        (ServerType::Custom, LaunchMode::Jar, None) => {}
        _ => return Err("Недопустимый режим или метаданные запуска сервера".into()),
    }
    Ok(())
}

fn build_launch_command(profile: &ServerProfile) -> Result<Command, String> {
    match profile.server_type {
        ServerType::Minecraft => {
            let java = profile
                .java_path
                .as_deref()
                .filter(|p| !p.trim().is_empty())
                .unwrap_or("java");
            let mut cmd = Command::new(java);
            cmd.arg(format!("-Xms{}M", profile.xms_mb));
            cmd.arg(format!("-Xmx{}M", profile.xmx_mb));
            if profile.use_aikar_flags {
                for flag in aikar_flags(profile.xmx_mb) {
                    cmd.arg(flag);
                }
            }
            let extra = split_args(&profile.extra_args);
            match profile.launch_mode {
                LaunchMode::Jar => {
                    if profile.forge_launch.is_some() {
                        return Err("Неправильный режим запуска ядра".into());
                    }
                    cmd.args(extra).arg("-jar").arg(&profile.executable_path);
                }
                LaunchMode::ForgeArgs => {
                    let mode = profile
                        .forge_launch
                        .as_ref()
                        .ok_or_else(|| "Не найдены метаданные Forge/NeoForge".to_string())?;
                    // Managed launch descriptors cannot be overridden by environment
                    // arguments or another application/argfile injected into Java.
                    for key in [
                        "JAVA_TOOL_OPTIONS",
                        "_JAVA_OPTIONS",
                        "JDK_JAVA_OPTIONS",
                        "CLASSPATH",
                    ] {
                        cmd.env_remove(key);
                    }
                    if extra.iter().any(|arg| {
                        !(arg.starts_with("-D") || arg.starts_with("-X"))
                            || arg.starts_with("-Xbootclasspath")
                            || arg.starts_with("-Xms")
                            || arg.starts_with("-Xmx")
                    }) {
                        return Err(
                            "Управляемое ядро принимает только дополнительные JVM-флаги -D/-X/-XX"
                                .into(),
                        );
                    }
                    cmd.args(extra)
                        .arg(crate::forge_launcher::forge_launch_argument(
                            Path::new(&profile.working_dir),
                            mode,
                        )?);
                }
            }
            cmd.arg("nogui");
            Ok(cmd)
        }
        ServerType::Custom => {
            let lower = profile.executable_path.to_lowercase();
            let extra = split_args(&profile.extra_args);
            if lower.ends_with(".bat") || lower.ends_with(".cmd") {
                let mut cmd = Command::new("cmd.exe");
                cmd.arg("/C");
                cmd.arg(&profile.executable_path);
                for arg in extra {
                    cmd.arg(arg);
                }
                Ok(cmd)
            } else if lower.ends_with(".ps1") {
                let mut cmd = Command::new("powershell.exe");
                cmd.arg("-ExecutionPolicy");
                cmd.arg("Bypass");
                cmd.arg("-File");
                cmd.arg(&profile.executable_path);
                for arg in extra {
                    cmd.arg(arg);
                }
                Ok(cmd)
            } else {
                let mut cmd = Command::new(&profile.executable_path);
                for arg in extra {
                    cmd.arg(arg);
                }
                Ok(cmd)
            }
        }
    }
}

fn aikar_flags(xmx_mb: u32) -> Vec<&'static str> {
    let mut flags = vec![
        "-XX:+UseG1GC",
        "-XX:+ParallelRefProcEnabled",
        "-XX:MaxGCPauseMillis=200",
        "-XX:+UnlockExperimentalVMOptions",
        "-XX:+DisableExplicitGC",
        "-XX:+AlwaysPreTouch",
        "-XX:G1HeapWastePercent=5",
        "-XX:G1MixedGCCountTarget=4",
        "-XX:G1MixedGCLiveThresholdPercent=90",
        "-XX:G1RSetUpdatingPauseTimePercent=5",
        "-XX:SurvivorRatio=32",
        "-XX:+PerfDisableSharedMem",
        "-XX:MaxTenuringThreshold=1",
        "-Dusing.aikars.flags=https://mcflags.emc.gs",
        "-Daikars.new.flags=true",
    ];

    if xmx_mb >= 12288 {
        flags.extend([
            "-XX:G1NewSizePercent=40",
            "-XX:G1MaxNewSizePercent=50",
            "-XX:G1HeapRegionSize=16M",
            "-XX:G1ReservePercent=15",
            "-XX:InitiatingHeapOccupancyPercent=20",
        ]);
    } else {
        flags.extend([
            "-XX:G1NewSizePercent=30",
            "-XX:G1MaxNewSizePercent=40",
            "-XX:G1HeapRegionSize=8M",
            "-XX:G1ReservePercent=20",
            "-XX:InitiatingHeapOccupancyPercent=15",
        ]);
    }

    flags
}

fn split_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut quote_char = '"';

    for ch in input.chars() {
        if in_quotes {
            if ch == quote_char {
                in_quotes = false;
            } else {
                current.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            in_quotes = true;
            quote_char = ch;
        } else if ch.is_whitespace() {
            if !current.is_empty() {
                args.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }

    if !current.is_empty() {
        args.push(current);
    }
    args
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if matches!(chars.peek(), Some('[')) {
                chars.next();
                for ch in chars.by_ref() {
                    if ch.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn classify_log(stripped: &str, is_stderr: bool) -> (LogLevel, bool) {
    let upper = stripped.to_uppercase();
    let is_chat = stripped.contains("]: <")
        || stripped.contains("]: [Not Secure] <")
        || upper.contains("[CHAT]");

    let level = if upper.contains("/ERROR]")
        || upper.contains(" ERROR]")
        || upper.contains("[ERROR]")
        || upper.contains("/FATAL]")
        || upper.contains(" FATAL]")
        || upper.contains("[FATAL]")
        || upper.contains("EXCEPTION")
        || upper.contains("CAUSED BY:")
        || upper.contains("TRACEBACK (MOST RECENT CALL LAST)")
    {
        LogLevel::Error
    } else if upper.contains("/WARN]")
        || upper.contains(" WARN]")
        || upper.contains("[WARN]")
        || upper.contains("/WARNING]")
        || upper.contains(" WARNING]")
        || upper.contains("[WARNING]")
    {
        LogLevel::Warn
    } else if is_stderr
        && !upper.contains("/INFO]")
        && !upper.contains(" INFO]")
        && !upper.contains("[INFO]")
    {
        LogLevel::Error
    } else {
        LogLevel::Info
    };

    (level, is_chat)
}

fn is_minecraft_ready_line(stripped: &str) -> bool {
    stripped.contains("Done (")
        || stripped.contains("Listening on /")
        || stripped.contains("RCON running on")
}

fn extract_mc_message(stripped: &str) -> &str {
    if let Some(idx) = stripped.find("]: ") {
        &stripped[idx + 3..]
    } else {
        stripped.trim()
    }
}

fn parse_player_join(stripped: &str) -> Option<String> {
    let msg = extract_mc_message(stripped);
    let prefix = msg.strip_suffix(" joined the game")?.trim();
    if is_valid_player_name(prefix) {
        Some(prefix.to_string())
    } else {
        None
    }
}

fn parse_player_leave(stripped: &str) -> Option<String> {
    let msg = extract_mc_message(stripped);
    if let Some(prefix) = msg.strip_suffix(" left the game") {
        let name = prefix.trim();
        if is_valid_player_name(name) {
            return Some(name.to_string());
        }
    }
    None
}

fn is_valid_player_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 16
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

#[cfg(windows)]
struct OwnedServerJob(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl OwnedServerJob {
    fn attach(child: &tokio::process::Child) -> Result<Self, String> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        let child_handle = child
            .raw_handle()
            .ok_or_else(|| "Процесс уже завершён".to_string())?;
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let owned = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle.cast()) };
        let ok =
            unsafe { AssignProcessToJobObject(owned.as_raw_handle().cast(), child_handle.cast()) };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // Do not set KILL_ON_JOB_CLOSE for game servers: a UI crash must not
        // forcibly terminate a running Minecraft world. Explicit Kill owns job.
        Ok(Self(owned))
    }
    fn active_processes(&self) -> Result<u32, String> {
        use std::{
            mem::{size_of, zeroed},
            os::windows::io::AsRawHandle,
        };
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicAccountingInformation, QueryInformationJobObject,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        };
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { zeroed() };
        let ok = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle().cast(),
                JobObjectBasicAccountingInformation,
                (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(std::io::Error::last_os_error().to_string())
        } else {
            Ok(info.ActiveProcesses)
        }
    }
    fn terminate(&self) -> Result<(), String> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        if unsafe { TerminateJobObject(self.0.as_raw_handle().cast(), 1) } == 0 {
            Err(std::io::Error::last_os_error().to_string())
        } else {
            Ok(())
        }
    }
}

fn safe_eula_path(working_dir: &str) -> Result<PathBuf, String> {
    let root = fs::canonicalize(working_dir)
        .map_err(|e| format!("Не удалось проверить рабочую папку: {e}"))?;
    if !root.is_dir() {
        return Err("Рабочий путь не является папкой".into());
    }
    let path = root.join("eula.txt");
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if !meta.is_file()
                || meta.file_type().is_symlink()
                || fs::canonicalize(&path).map_err(|e| e.to_string())? != path
            {
                return Err("Небезопасный путь eula.txt".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    Ok(path)
}

pub fn check_eula(working_dir: &str) -> Result<bool, String> {
    let path = safe_eula_path(working_dir)?;
    if !path.is_file() {
        return Ok(false);
    }
    let content = fs::read_to_string(&path).map_err(|e| format!("Failed to read eula.txt: {e}"))?;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim().eq_ignore_ascii_case("eula") {
                return Ok(v.trim().eq_ignore_ascii_case("true"));
            }
        }
    }
    Ok(false)
}

pub fn write_eula(working_dir: &str) -> Result<(), String> {
    use std::io::Write;
    let path = safe_eula_path(working_dir)?;
    let parent = path
        .parent()
        .ok_or_else(|| "Рабочий путь не найден".to_string())?;
    let tmp = parent.join(format!(".serverdock-eula-{}.tmp", uuid::Uuid::new_v4()));
    let content = "#By changing the setting below to TRUE you are indicating your agreement to our EULA (https://aka.ms/MinecraftEULA).\neula=true\n";
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    let result = file
        .write_all(content.as_bytes())
        .and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = result.and_then(|_| fs::rename(&tmp, &path)) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Не удалось записать eula.txt: {e}"));
    }
    Ok(())
}

pub fn detect_java_installations() -> Vec<JavaInstallation> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut add_candidate = |p: PathBuf| {
        if p.is_file() {
            let norm = p.to_string_lossy().to_lowercase();
            if seen.insert(norm) {
                candidates.push(p);
            }
        }
    };

    if let Ok(java_home) = std::env::var("JAVA_HOME") {
        add_candidate(PathBuf::from(java_home).join("bin").join("java.exe"));
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if let Ok(out) = std::process::Command::new("where.exe")
            .arg("java")
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            if out.status.success() {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        add_candidate(PathBuf::from(trimmed));
                    }
                }
            }
        }

        let roots = [
            PathBuf::from(r"C:\Program Files\Java"),
            PathBuf::from(r"C:\Program Files\Eclipse Adoptium"),
            PathBuf::from(r"C:\Program Files\AdoptOpenJDK"),
            PathBuf::from(r"C:\Program Files\Microsoft"),
            PathBuf::from(r"C:\Program Files\Zulu"),
            PathBuf::from(r"C:\Program Files\Amazon Corretto"),
            PathBuf::from(r"C:\Program Files\BellSoft"),
            PathBuf::from(r"C:\Program Files\Semeru"),
        ];

        for root in roots {
            if let Ok(entries) = fs::read_dir(&root) {
                for entry in entries.flatten() {
                    let candidate = entry.path().join("bin").join("java.exe");
                    add_candidate(candidate);
                }
            }
        }

        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            let adoptium_local = PathBuf::from(local_app)
                .join("Programs")
                .join("Eclipse Adoptium");
            if let Ok(entries) = fs::read_dir(&adoptium_local) {
                for entry in entries.flatten() {
                    add_candidate(entry.path().join("bin").join("java.exe"));
                }
            }
        }
    }

    candidates
        .into_iter()
        .filter_map(|p| probe_java_binary(&p))
        .collect()
}

fn probe_java_binary(path: &Path) -> Option<JavaInstallation> {
    let mut cmd = std::process::Command::new(path);
    cmd.arg("-version");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let out = cmd.output().ok()?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or("Java");
    let second = lines.next().unwrap_or("");

    let version = extract_quoted(first).unwrap_or_else(|| first.to_string());
    let vendor = if second.contains("Temurin") || second.contains("Adoptium") {
        "Eclipse Temurin"
    } else if second.contains("Corretto") {
        "Amazon Corretto"
    } else if second.contains("Zulu") {
        "Azul Zulu"
    } else if second.contains("Microsoft") {
        "Microsoft Build"
    } else if second.contains("GraalVM") {
        "GraalVM"
    } else {
        "HotSpot / OpenJDK"
    };

    Some(JavaInstallation {
        path: path.to_string_lossy().to_string(),
        version,
        vendor: vendor.to_string(),
    })
}

fn extract_quoted(s: &str) -> Option<String> {
    let start = s.find('"')? + 1;
    let rest = &s[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{BackupConfig, ServerProfile};
    use uuid::Uuid;

    #[test]
    fn managed_launch_rejects_missing_descriptor_and_nonjar() {
        let tmp = std::env::temp_dir().join(format!("sd_launch_test_{}", Uuid::new_v4()));
        fs::create_dir(&tmp).unwrap();
        let file = tmp.join("fixture.jar");
        fs::write(&file, b"fixture").unwrap();
        let not_jar = tmp.join("fixture.txt");
        fs::write(&not_jar, b"fixture").unwrap();
        assert!(validate_launch_selection(
            &ServerType::Minecraft,
            &tmp,
            &file,
            LaunchMode::Jar,
            None
        )
        .is_ok());
        assert!(validate_launch_selection(
            &ServerType::Minecraft,
            &tmp,
            &not_jar,
            LaunchMode::Jar,
            None
        )
        .is_err());
        assert!(validate_launch_selection(
            &ServerType::Minecraft,
            &tmp,
            &file,
            LaunchMode::ForgeArgs,
            None
        )
        .is_err());
        assert!(validate_launch_selection(
            &ServerType::Custom,
            &tmp,
            &file,
            LaunchMode::ForgeArgs,
            None
        )
        .is_err());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn explicit_eula_write_only_own_file() {
        let tmp = std::env::temp_dir().join(format!("sd_eula_test_{}", Uuid::new_v4()));
        fs::create_dir(&tmp).unwrap();
        let dir = tmp.to_string_lossy();
        assert!(!check_eula(&dir).unwrap());
        assert!(!tmp.join("eula.txt").exists());
        write_eula(&dir).unwrap();
        assert!(check_eula(&dir).unwrap());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn bounded_log_drains_overlong_line_without_losing_next() {
        let mut data = vec![b'x'; 50000];
        data.extend_from_slice(b"\nnext\nlast");
        let mut reader = BufReader::new(std::io::Cursor::new(data));
        let mut line = Vec::new();
        assert_eq!(
            bounded_line(&mut reader, &mut line, 8192).await.unwrap(),
            Some(true)
        );
        assert_eq!(line.len(), 8192);
        assert_eq!(
            bounded_line(&mut reader, &mut line, 8192).await.unwrap(),
            Some(false)
        );
        assert_eq!(&line, b"next");
        assert_eq!(
            bounded_line(&mut reader, &mut line, 8192).await.unwrap(),
            Some(false)
        );
        assert_eq!(&line, b"last");
        assert_eq!(
            bounded_line(&mut reader, &mut line, 8192).await.unwrap(),
            None
        );
    }

    #[test]
    fn log_parsing_and_ansi_stripping() {
        let ansi = "\x1b[33m[12:00:00 WARN]: Something risky\x1b[0m";
        let stripped = strip_ansi(ansi);
        assert_eq!(stripped, "[12:00:00 WARN]: Something risky");
        let (lvl, is_chat) = classify_log(&stripped, false);
        assert_eq!(lvl, LogLevel::Warn);
        assert!(!is_chat);

        assert_eq!(
            parse_player_join("[12:01:00] [Server thread/INFO]: Steve joined the game"),
            Some("Steve".to_string())
        );
        assert_eq!(
            parse_player_leave("[12:02:00] [Server thread/INFO]: Steve left the game"),
            Some("Steve".to_string())
        );
        assert!(is_minecraft_ready_line(
            "[12:00:05] [Server thread/INFO]: Done (2.341s)! For help, type \"help\""
        ));
    }

    #[tokio::test]
    async fn custom_console_script_stdin_and_stdout_no_window() {
        let tmp = std::env::temp_dir().join(format!("sd_proc_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let script = tmp.join("echo_server.bat");
        // Batch script reads stdin lines with findstr or PowerShell/Node; Node is available on test host
        let js_path = tmp.join("server.mjs");
        fs::write(
            &js_path,
            r#"
import readline from 'node:readline';
console.log('BOOT_READY');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (line.trim() === 'stop') {
    console.log('STOPPING_CLEAN');
    process.exit(0);
  }
  console.log('ECHO:' + line);
});
"#,
        )
        .unwrap();
        fs::write(
            &script,
            format!("@echo off\r\nnode \"{}\"\r\n", js_path.display()),
        )
        .unwrap();

        let profile = ServerProfile {
            id: "test".to_string(),
            name: "Test".to_string(),
            server_type: ServerType::Custom,
            working_dir: tmp.to_string_lossy().to_string(),
            executable_path: script.to_string_lossy().to_string(),
            launch_mode: LaunchMode::Jar,
            forge_launch: None,
            core_metadata: None,
            java_path: None,
            xms_mb: 512,
            xmx_mb: 1024,
            use_aikar_flags: false,
            extra_args: String::new(),
            stop_command: "stop".to_string(),
            port: 25565,
            macros: Vec::new(),
            backup_config: BackupConfig::default(),
            created_at: String::new(),
        };

        let mut cmd = build_launch_command(&profile).unwrap();
        cmd.current_dir(&tmp)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap()).lines();

        let boot = tokio::time::timeout(Duration::from_secs(5), reader.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(boot, "BOOT_READY");

        stdin.write_all(b"ping\n").await.unwrap();
        stdin.flush().await.unwrap();

        let echo = tokio::time::timeout(Duration::from_secs(5), reader.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(echo, "ECHO:ping");

        stdin.write_all(b"stop\n").await.unwrap();
        stdin.flush().await.unwrap();

        let stopped = tokio::time::timeout(Duration::from_secs(5), reader.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(stopped, "STOPPING_CLEAN");

        let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success());

        let _ = fs::remove_dir_all(&tmp);
    }
}
