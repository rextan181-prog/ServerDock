use crate::models::{
    BackupCompletedEvent, BackupEntry, BackupKind, BackupProgressEvent, ServerStatus, ServerType,
};
use crate::process_manager;
use crate::state::AppState;
use crate::storage;
use chrono::{DateTime, Local};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use uuid::Uuid;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const INDEX_FILE: &str = ".serverdock-backups.json";
const RECOVERY_MARKER: &str = "RECOVERY_REQUIRED";

fn canonical_root(working_dir: &str) -> Result<PathBuf, String> {
    let root = storage::canonical_directory_no_links(Path::new(working_dir))?;
    if root.parent().is_none() {
        return Err(
            "Рабочая папка должна быть отдельной папкой сервера, не корнем диска".to_string(),
        );
    }
    Ok(root)
}

fn backups_directory(root: &Path, create: bool) -> Result<Option<PathBuf>, String> {
    let dir = root.join("backups");
    if !storage::exists_no_follow(&dir)
        .map_err(|e| format!("Не удалось проверить backups/: {e}"))?
    {
        if !create {
            return Ok(None);
        }
        fs::create_dir(&dir).map_err(|e| format!("Не удалось создать backups/: {e}"))?;
    }
    if !storage::metadata_no_links(&dir)?.is_dir() {
        return Err("backups/ должна быть обычной папкой внутри сервера".to_string());
    }
    Ok(Some(dir))
}
/// Never launch a world whose restore was interrupted after files began moving.
/// The marker survives process termination and identifies the local recovery folder.
pub(crate) fn ensure_no_pending_restore(working_dir: &str) -> Result<(), String> {
    let root = canonical_root(working_dir)?;
    let Some(backups) = backups_directory(&root, false)? else {
        return Ok(());
    };
    for entry in fs::read_dir(&backups)
        .map_err(|e| format!("Ошибка проверки незавершённых восстановлений: {e}"))?
    {
        let entry = entry.map_err(|e| format!("Ошибка чтения backups/: {e}"))?;
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with(".serverdock-restore-")
        {
            continue;
        }
        let path = entry.path();
        if !storage::metadata_no_links(&path)?.is_dir() {
            return Err(format!(
                "Недопустимая папка восстановления: {}",
                path.display()
            ));
        }
        let marker = path.join(RECOVERY_MARKER);
        if storage::exists_no_follow(&marker)
            .map_err(|e| format!("Ошибка проверки восстановления: {e}"))?
        {
            return Err(format!("Обнаружено незавершённое восстановление. Не запускайте сервер; исходные файлы сохранены в {}. Проверьте страховочный архив и состояние файлов.", path.join("previous").display()));
        }
    }
    Ok(())
}

fn checked_archive_name(name: &str) -> Result<(), String> {
    storage::validate_component(name)?;
    if !name.to_lowercase().ends_with(".zip") {
        return Err(format!("Недопустимое имя архива: {name}"));
    }
    Ok(())
}
fn checked_archive(path: &Path) -> Result<fs::Metadata, String> {
    let meta = storage::metadata_no_links(path)?;
    if !meta.is_file() {
        return Err(format!(
            "Не является обычным ZIP-файлом: {}",
            path.display()
        ));
    }
    Ok(meta)
}
pub fn list_backups(working_dir: &str) -> Result<Vec<BackupEntry>, String> {
    let root = canonical_root(working_dir)?;
    let Some(backups_dir) = backups_directory(&root, false)? else {
        return Ok(Vec::new());
    };
    let mut index = load_index(&backups_dir)?;
    let mut changed = false;
    let mut retained = Vec::with_capacity(index.len());
    for entry in index.drain(..) {
        let path = backups_dir.join(&entry.file_name);
        if storage::exists_no_follow(&path).map_err(|e| format!("Ошибка проверки архива: {e}"))?
        {
            checked_archive(&path)?;
            retained.push(entry);
        } else {
            changed = true;
        }
    }
    index = retained;
    let mut known: HashSet<String> = index.iter().map(|e| e.file_name.to_lowercase()).collect();
    for item in fs::read_dir(&backups_dir).map_err(|e| format!("Ошибка чтения backups/: {e}"))?
    {
        let item = item.map_err(|e| format!("Ошибка чтения backups/: {e}"))?;
        let p = item.path();
        let Some(name) = p.file_name().and_then(|s| s.to_str()).map(String::from) else {
            continue;
        };
        if !name.to_lowercase().ends_with(".zip") {
            continue;
        }
        checked_archive_name(&name)?;
        let meta = checked_archive(&p)?;
        if !known.insert(name.to_lowercase()) {
            continue;
        }
        let created_at = meta
            .modified()
            .ok()
            .map(|t| {
                let dt: DateTime<Local> = t.into();
                dt.to_rfc3339()
            })
            .unwrap_or_else(|| Local::now().to_rfc3339());
        index.push(BackupEntry {
            id: Uuid::new_v4().to_string(),
            file_name: name,
            note: "Обнаруженный архив".to_string(),
            kind: BackupKind::Manual,
            created_at,
            size_bytes: meta.len(),
        });
        changed = true;
    }
    index.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    if changed {
        save_index(&backups_dir, &index)?;
    }
    Ok(index)
}

pub async fn create_backup(
    app: &AppHandle,
    state: &Arc<AppState>,
    server_id: &str,
    note: String,
    kind: BackupKind,
) -> Result<BackupEntry, String> {
    {
        let mut locks = state.backup_locks.lock().await;
        if !locks.insert(server_id.to_string()) {
            return Err(
                "Для этого сервера уже выполняется операция резервного копирования".to_string(),
            );
        }
    }

    let result = create_backup_inner(app, state, server_id, note, kind).await;

    {
        let mut locks = state.backup_locks.lock().await;
        locks.remove(server_id);
    }

    match &result {
        Ok(entry) => {
            let _ = app.emit(
                "backup:completed",
                BackupCompletedEvent {
                    server_id: server_id.to_string(),
                    action: "create".to_string(),
                    entry: Some(entry.clone()),
                    error: None,
                },
            );
        }
        Err(err) => {
            let _ = app.emit(
                "backup:completed",
                BackupCompletedEvent {
                    server_id: server_id.to_string(),
                    action: "create".to_string(),
                    entry: None,
                    error: Some(err.clone()),
                },
            );
        }
    }

    result
}

async fn create_backup_inner(
    app: &AppHandle,
    state: &Arc<AppState>,
    server_id: &str,
    note: String,
    kind: BackupKind,
) -> Result<BackupEntry, String> {
    let profile = {
        let servers = state.servers.read().await;
        servers
            .iter()
            .find(|s| s.id == server_id)
            .cloned()
            .ok_or_else(|| format!("Server not found: {server_id}"))?
    };

    ensure_no_pending_restore(&profile.working_dir)?;
    let is_running = {
        let runtimes = state.runtimes.read().await;
        runtimes
            .get(server_id)
            .map(|rt| matches!(rt.status, ServerStatus::Online | ServerStatus::Starting))
            .unwrap_or(false)
    };

    if is_running && profile.server_type == ServerType::Minecraft {
        emit_progress(
            app,
            server_id,
            "saving_world",
            0,
            0,
            5.0,
            "Отправка save-all и ожидание сброса чанков (2с)...",
        );
        process_manager::send_raw_command_silent(state, server_id, "save-all").await?;
        tokio::time::sleep(Duration::from_secs(2)).await;
    }

    emit_progress(
        app,
        server_id,
        "scanning",
        0,
        0,
        10.0,
        "Сканирование файлов сервера...",
    );

    let app_clone = app.clone();
    let sid = server_id.to_string();
    let working_dir = profile.working_dir.clone();
    let exclusions = profile.backup_config.exclusions.clone();
    let max_backups = profile.backup_config.max_backups;

    let note = if is_running {
        let prefix = if note.trim().is_empty() {
            if kind == BackupKind::Auto {
                "Автобэкап по расписанию"
            } else {
                "Ручной снапшот"
            }
        } else {
            note.trim()
        };
        format!("{prefix} · Онлайн-копия: для полной согласованности мира остановите сервер.")
    } else {
        note
    };

    let entry = tokio::task::spawn_blocking(move || {
        create_zip_snapshot(
            Some(&app_clone),
            &sid,
            &working_dir,
            &exclusions,
            note,
            kind,
            max_backups,
        )
    })
    .await
    .map_err(|e| format!("Backup worker panicked: {e}"))??;

    {
        let mut runtimes = state.runtimes.write().await;
        if let Some(rt) = runtimes.get_mut(server_id) {
            rt.last_auto_backup_sec = Local::now().timestamp();
        }
    }

    emit_progress(
        app,
        server_id,
        "done",
        1,
        1,
        100.0,
        "Снапшот успешно создан.",
    );

    Ok(entry)
}

/// A full, CRC-verified safety backup before an approved installer changes an
/// existing offline server. Caller must hold AppState::guard_operation for the
/// whole update (including this snapshot and any staged commit). No pruning.
pub(crate) async fn create_update_snapshot(
    app: &AppHandle,
    state: &Arc<AppState>,
    server_id: &str,
    note: String,
) -> Result<BackupEntry, String> {
    let dir = {
        let profiles = state.servers.read().await;
        profiles
            .iter()
            .find(|p| p.id == server_id)
            .map(|p| p.working_dir.clone())
            .ok_or_else(|| format!("Сервер не найден: {server_id}"))?
    };
    if state.processes.read().await.contains_key(server_id) {
        return Err("Остановите сервер перед снимком для обновления".to_string());
    }
    ensure_no_pending_restore(&dir)?;
    if state.backup_locks.lock().await.contains(server_id) {
        return Err("Уже выполняется операция резервного копирования".to_string());
    }
    let app = app.clone();
    let id = server_id.to_string();
    tokio::task::spawn_blocking(move || {
        create_zip_snapshot(Some(&app), &id, &dir, &[], note, BackupKind::PreRestore, 0)
    })
    .await
    .map_err(|e| format!("Worker страховочного снапшота завершился с ошибкой: {e}"))?
}

pub async fn restore_backup(
    app: &AppHandle,
    state: &Arc<AppState>,
    server_id: &str,
    backup_id: &str,
) -> Result<(), String> {
    {
        let mut locks = state.backup_locks.lock().await;
        if !locks.insert(server_id.to_string()) {
            return Err(
                "Для этого сервера уже выполняется операция бэкапа или восстановления".to_string(),
            );
        }
    }

    let result = restore_backup_inner(app, state, server_id, backup_id).await;

    {
        let mut locks = state.backup_locks.lock().await;
        locks.remove(server_id);
    }

    let _ = app.emit(
        "backup:completed",
        BackupCompletedEvent {
            server_id: server_id.to_string(),
            action: "restore".to_string(),
            entry: None,
            error: result.as_ref().err().cloned(),
        },
    );

    result
}

async fn restore_backup_inner(
    app: &AppHandle,
    state: &Arc<AppState>,
    server_id: &str,
    backup_id: &str,
) -> Result<(), String> {
    let profile = {
        let servers = state.servers.read().await;
        servers
            .iter()
            .find(|s| s.id == server_id)
            .cloned()
            .ok_or_else(|| format!("Server not found: {server_id}"))?
    };

    ensure_no_pending_restore(&profile.working_dir)?;
    let backups = list_backups(&profile.working_dir)?;
    let target = backups
        .into_iter()
        .find(|b| b.id == backup_id)
        .ok_or_else(|| "Выбранный бэкап не найден".to_string())?;

    let root = canonical_root(&profile.working_dir)?;
    let backups_dir =
        backups_directory(&root, false)?.ok_or_else(|| "Папка backups/ не найдена".to_string())?;
    checked_archive_name(&target.file_name)?;
    let archive_path = backups_dir.join(&target.file_name);
    checked_archive(&archive_path)?;

    // Fully extract, validate path safety and CRC before stopping the server or touching the world.
    let app_stage = app.clone();
    let sid_stage = server_id.to_string();
    let working_dir_stage = profile.working_dir.clone();
    let stage = tokio::task::spawn_blocking(move || {
        prepare_snapshot(
            Some(&app_stage),
            &sid_stage,
            &working_dir_stage,
            &archive_path,
        )
    })
    .await
    .map_err(|e| format!("Restore validation worker failed: {e}"))??;

    let is_running = state.processes.read().await.contains_key(server_id);
    if is_running {
        emit_progress(
            app,
            server_id,
            "stopping",
            0,
            0,
            30.0,
            "Мягкая остановка сервера перед откатом...",
        );
        process_manager::stop_server(app, state, server_id).await?;
        if state.processes.read().await.contains_key(server_id) {
            return Err("Сервер всё ещё запущен, восстановление отменено".to_string());
        }
    }

    emit_progress(
        app,
        server_id,
        "pre_restore",
        0,
        0,
        35.0,
        "Создание страховочного снапшота (pre-restore)...",
    );
    stage.ensure_identity()?;
    let app_clone = app.clone();
    let sid = server_id.to_string();
    let working_dir_clone = profile.working_dir.clone();
    let max_backups = profile.backup_config.max_backups;
    let pre_note = format!("Страховочный снапшот перед откатом на {}", target.file_name);

    tokio::task::spawn_blocking(move || {
        // Insurance copy includes all ordinary files (except backups/ itself).
        create_zip_snapshot(
            Some(&app_clone),
            &sid,
            &working_dir_clone,
            &[],
            pre_note,
            BackupKind::PreRestore,
            max_backups,
        )
    })
    .await
    .map_err(|e| format!("Pre-restore snapshot panicked: {e}"))??;

    let app_restore = app.clone();
    let sid_restore = server_id.to_string();
    tokio::task::spawn_blocking(move || stage.commit(Some(&app_restore), &sid_restore))
        .await
        .map_err(|e| format!("Restore worker panicked: {e}"))??;

    emit_progress(
        app,
        server_id,
        "done",
        1,
        1,
        100.0,
        "Откат завершён. Сервер готов к запуску.",
    );

    Ok(())
}

pub fn delete_backup(working_dir: &str, backup_id: &str) -> Result<(), String> {
    let root = canonical_root(working_dir)?;
    let backups_dir = backups_directory(&root, false)?.ok_or("Папка backups/ не найдена")?;
    let mut index = load_index(&backups_dir)?;
    let pos = index
        .iter()
        .position(|b| b.id == backup_id)
        .ok_or_else(|| "Запись бэкапа не найдена".to_string())?;
    let removed = index.remove(pos);
    let zip_path = backups_dir.join(&removed.file_name);
    if !storage::exists_no_follow(&zip_path).map_err(|e| format!("Ошибка проверки архива: {e}"))?
    {
        return save_index(&backups_dir, &index);
    }
    checked_archive(&zip_path)?;
    let tombstone = backups_dir.join(format!(".serverdock-delete-{}.tmp", Uuid::new_v4()));
    storage::move_no_replace(&zip_path, &tombstone)
        .map_err(|e| format!("Не удалось подготовить удаление архива: {e}"))?;
    if let Err(e) = save_index(&backups_dir, &index) {
        if let Err(re) = storage::move_no_replace(&tombstone, &zip_path) {
            return Err(format!(
                "{e}; не удалось вернуть архив: {re}. Файл сохранён: {}",
                tombstone.display()
            ));
        }
        return Err(e);
    }
    fs::remove_file(&tombstone).map_err(|e| {
        format!(
            "Запись удалена, но временный архив сохранён {}: {e}",
            tombstone.display()
        )
    })
}

fn create_zip_snapshot(
    app: Option<&AppHandle>,
    server_id: &str,
    working_dir: &str,
    exclusions: &[String],
    note: String,
    kind: BackupKind,
    max_backups: u32,
) -> Result<BackupEntry, String> {
    let root = canonical_root(working_dir)?;
    let backups_dir = backups_directory(&root, true)?.ok_or("Не удалось открыть backups/")?;
    let mut index = load_index(&backups_dir)?;
    let normalized_exclusions = normalize_exclusions(exclusions);

    let mut files_to_zip: Vec<(PathBuf, String)> = Vec::new();
    let walker = WalkDir::new(&root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            if let Ok(rel) = entry.path().strip_prefix(&root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                return !is_excluded(&rel_str, entry.file_type().is_dir(), &normalized_exclusions);
            }
            false
        });
    for entry in walker {
        let entry =
            entry.map_err(|e| format!("Не удалось полностью просканировать сервер: {e}"))?;
        if entry.depth() == 0 {
            continue;
        }
        let meta = storage::metadata_no_links(entry.path())?;
        if meta.is_file() {
            let rel = entry
                .path()
                .strip_prefix(&root)
                .map_err(|_| "Путь вне сервера")?;
            let rel_str = rel
                .to_str()
                .ok_or("Имя файла не является UTF-8")?
                .replace('\\', "/");
            validated_zip_path(&rel_str, false)?;
            files_to_zip.push((entry.path().to_path_buf(), rel_str));
        } else if !meta.is_dir() {
            return Err(format!("Необычный тип файла: {}", entry.path().display()));
        }
    }

    let total_files = files_to_zip.len();
    if total_files == 0 {
        return Err("Нет файлов для резервного копирования".to_string());
    }
    let now = Local::now();
    let id = Uuid::new_v4().to_string();
    let prefix = match kind {
        BackupKind::Manual => "manual",
        BackupKind::Auto => "auto",
        BackupKind::PreRestore => "pre-restore",
    };
    let file_name = format!(
        "backup-{}-{}-{}.zip",
        prefix,
        now.format("%Y%m%d-%H%M%S"),
        id
    );
    let final_path = backups_dir.join(&file_name);
    let tmp_path = backups_dir.join(format!(".serverdock-backup-{id}.tmp"));

    let build_result = (|| {
        let out_file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| format!("Не удалось создать архив: {e}"))?;
        let mut zip = ZipWriter::new(out_file);
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(0o644);
        let mut last_emit = Instant::now();
        let mut written_files = 0usize;
        for (idx, (abs_path, rel_path)) in files_to_zip.iter().enumerate() {
            match File::open(abs_path) {
                Ok(mut src) => {
                    let before = src
                        .metadata()
                        .map_err(|e| format!("Ошибка доступа к {rel_path}: {e}"))?;
                    zip.start_file(rel_path, options)
                        .map_err(|e| format!("Ошибка записи ZIP ({rel_path}): {e}"))?;
                    // No partial ZIP entry on read error, always abort the archive.
                    let copied = io::copy(&mut src, &mut zip)
                        .map_err(|e| format!("Ошибка чтения файла {rel_path}: {e}"))?;
                    let after = src
                        .metadata()
                        .map_err(|e| format!("Ошибка проверки {rel_path}: {e}"))?;
                    if copied != before.len()
                        || before.len() != after.len()
                        || before.modified().ok() != after.modified().ok()
                    {
                        return Err(format!("Файл изменился во время бэкапа: {rel_path}. Повторите после остановки сервера."));
                    }
                    written_files += 1;
                }
                Err(e)
                    if kind != BackupKind::PreRestore && is_skippable_lock_error(abs_path, &e) =>
                {
                    continue
                }
                Err(e) => return Err(format!("Не удалось открыть файл {rel_path}: {e}")),
            }
            if idx + 1 == total_files || last_emit.elapsed() >= Duration::from_millis(180) {
                let pct = 10.0 + ((idx + 1) as f32 / total_files as f32) * 70.0;
                if let Some(a) = app {
                    emit_progress(
                        a,
                        server_id,
                        "archiving",
                        idx + 1,
                        total_files,
                        pct,
                        &format!("Упаковка ({}/{})...", idx + 1, total_files),
                    );
                }
                last_emit = Instant::now();
            }
        }
        if written_files == 0 {
            return Err("Ни один файл не попал в архив".to_string());
        }
        let finished_file = zip
            .finish()
            .map_err(|e| format!("Ошибка финализации ZIP-архива: {e}"))?;
        finished_file
            .sync_all()
            .map_err(|e| format!("Ошибка записи ZIP-архива на диск: {e}"))?;
        drop(finished_file);
        if let Some(a) = app {
            emit_progress(
                a,
                server_id,
                "verifying",
                written_files,
                written_files,
                85.0,
                "Проверка CRC архива...",
            );
        }
        verify_snapshot_archive(&tmp_path)?;
        storage::move_no_replace(&tmp_path, &final_path)
            .map_err(|e| format!("Ошибка сохранения архива {}: {e}", final_path.display()))?;
        Ok::<(), String>(())
    })();
    if let Err(e) = build_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    let size_bytes = checked_archive(&final_path)?.len();
    let clean_note = if note.trim().is_empty() {
        match kind {
            BackupKind::Manual => "Ручной снапшот".to_string(),
            BackupKind::Auto => "Автобэкап по расписанию".to_string(),
            BackupKind::PreRestore => "Страховочный снапшот".to_string(),
        }
    } else {
        note.trim().to_string()
    };
    let new_entry = BackupEntry {
        id,
        file_name,
        note: clean_note,
        kind: kind.clone(),
        created_at: now.to_rfc3339(),
        size_bytes,
    };
    index.insert(0, new_entry.clone());

    // Make the new archive durable in the index before pruning anything.
    if let Err(e) = save_index(&backups_dir, &index) {
        return Err(format!(
            "{e}. Проверенный архив сохранён: {}",
            final_path.display()
        ));
    }
    if max_backups > 0 && kind != BackupKind::PreRestore {
        if let Some(a) = app {
            emit_progress(
                a,
                server_id,
                "pruning",
                total_files,
                total_files,
                95.0,
                "Проверка лимита хранения копий...",
            );
        }
        prune_old_backups(
            &backups_dir,
            &mut index,
            max_backups as usize,
            &new_entry.id,
        );
        // The new backup and its first successful index commit are safe. If pruning
        // metadata fails, stale rows are reconciled on the next list_backups.
        if let Err(e) = save_index(&backups_dir, &index) {
            if let Some(a) = app {
                emit_progress(
                    a,
                    server_id,
                    "pruning",
                    total_files,
                    total_files,
                    99.0,
                    &format!("Архив сохранён, но индекс очистки не обновлён: {e}"),
                );
            }
        }
    }
    Ok(new_entry)
}

fn validated_zip_path(name: &str, is_dir: bool) -> Result<PathBuf, String> {
    let norm = name.replace('\\', "/");
    let clean = if is_dir {
        norm.strip_suffix('/').unwrap_or(&norm)
    } else {
        &norm
    };
    if clean.is_empty() || clean.starts_with('/') {
        return Err(format!("Небезопасный путь в архиве: {name}"));
    }
    let mut result = PathBuf::new();
    for part in clean.split('/') {
        storage::validate_component(part)?;
        result.push(part);
    }
    Ok(result)
}
fn is_backups_path(path: &Path) -> bool {
    path.components().next().is_some_and(|c| {
        c.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("backups")
    })
}
fn validated_entry_name<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> Result<PathBuf, String> {
    let path = validated_zip_path(entry.name(), entry.is_dir())?;
    if let Some(mode) = entry.unix_mode() {
        let file_type = mode & 0o170000;
        if !matches!(file_type, 0 | 0o100000 | 0o040000)
            || (entry.is_dir() && file_type == 0o100000)
            || (!entry.is_dir() && file_type == 0o040000)
        {
            return Err(format!(
                "Ссылка или неподдерживаемый тип в ZIP: {}",
                entry.name()
            ));
        }
    }
    Ok(path)
}

#[derive(Default)]
struct ArchiveNames {
    names: HashMap<String, (PathBuf, bool)>,
    explicit: HashSet<String>,
}
impl ArchiveNames {
    fn insert(&mut self, rel: &Path, is_dir: bool) -> Result<(), String> {
        let key = rel.to_string_lossy().replace('\\', "/").to_lowercase();
        if !self.explicit.insert(key) {
            return Err(format!("Повторяющийся путь в ZIP: {}", rel.display()));
        }
        for parent in rel
            .ancestors()
            .skip(1)
            .filter(|p| !p.as_os_str().is_empty())
        {
            self.add(parent, true)?;
        }
        self.add(rel, is_dir)
    }
    fn add(&mut self, path: &Path, is_dir: bool) -> Result<(), String> {
        let key = path.to_string_lossy().replace('\\', "/").to_lowercase();
        if let Some((existing, was_dir)) = self.names.get(&key) {
            if existing != path || *was_dir != is_dir {
                return Err(format!("Конфликт имён файлов в ZIP: {}", path.display()));
            }
        } else {
            self.names.insert(key, (path.to_path_buf(), is_dir));
        }
        Ok(())
    }
}

/// Read every ZIP file entry to EOF to validate CRC before declaring it usable.
fn verify_snapshot_archive(archive_path: &Path) -> Result<(), String> {
    let file = File::open(archive_path).map_err(|e| format!("Не удалось открыть ZIP: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("Повреждённый ZIP: {e}"))?;
    let mut names = ArchiveNames::default();
    let mut files = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Ошибка чтения ZIP #{i}: {e}"))?;
        let rel = validated_entry_name(&entry)?;
        if is_backups_path(&rel) {
            continue;
        }
        names.insert(&rel, entry.is_dir())?;
        if !entry.is_dir() {
            let n = io::copy(&mut entry, &mut io::sink())
                .map_err(|e| format!("Повреждён файл {}: {e}", rel.display()))?;
            if n != entry.size() {
                return Err(format!(
                    "Размер файла в ZIP не совпадает: {}",
                    rel.display()
                ));
            }
            files += 1;
        }
    }
    if files == 0 {
        return Err("В ZIP нет восстанавливаемых файлов".to_string());
    }
    Ok(())
}

struct RestoreStage {
    working_dir: String,
    root: PathBuf,
    backups_dir: PathBuf,
    txn: PathBuf,
    extracted: PathBuf,
    previous: PathBuf,
    preserve: bool,
}
impl RestoreStage {
    fn new(working_dir: &str) -> Result<Self, String> {
        let root = canonical_root(working_dir)?;
        let backups_dir = backups_directory(&root, true)?.ok_or("Не удалось открыть backups/")?;
        let txn = backups_dir.join(format!(".serverdock-restore-{}", Uuid::new_v4()));
        fs::create_dir(&txn).map_err(|e| format!("Не удалось создать staging: {e}"))?;
        let stage = Self {
            working_dir: working_dir.to_string(),
            root,
            backups_dir,
            extracted: txn.join("incoming"),
            previous: txn.join("previous"),
            txn,
            preserve: false,
        };
        fs::create_dir(&stage.extracted)
            .map_err(|e| format!("Не удалось создать incoming: {e}"))?;
        fs::create_dir(&stage.previous).map_err(|e| format!("Не удалось создать previous: {e}"))?;
        Ok(stage)
    }
    fn ensure_identity(&self) -> Result<(), String> {
        if canonical_root(&self.working_dir)? != self.root {
            return Err("Рабочая папка изменилась после подготовки восстановления".into());
        }
        for directory in [
            &self.backups_dir,
            &self.txn,
            &self.extracted,
            &self.previous,
        ] {
            if storage::canonical_directory_no_links(directory)? != *directory {
                return Err(
                    "Временная папка восстановления изменилась; операция остановлена".into(),
                );
            }
        }
        Ok(())
    }

    fn commit(self, app: Option<&AppHandle>, server_id: &str) -> Result<(), String> {
        self.commit_with_move(app, server_id, storage::move_no_replace)
    }
    fn commit_with_move(
        mut self,
        app: Option<&AppHandle>,
        server_id: &str,
        mut mover: impl FnMut(&Path, &Path) -> io::Result<()>,
    ) -> Result<(), String> {
        // Enumerate and check the whole operation before moving the first file.
        self.ensure_identity()?;
        let old = children(&self.root, true)?;
        let incoming = children(&self.extracted, false)?;
        if incoming.is_empty() {
            return Err("Восстановление пустого сервера отменено".to_string());
        }
        if let Some(a) = app {
            emit_progress(
                a,
                server_id,
                "restoring",
                0,
                old.len() + incoming.len(),
                95.0,
                "Безопасная замена файлов с возможностью отката...",
            );
        }
        // Never destroy original files during unwind/cancellation.
        let marker = self.txn.join(RECOVERY_MARKER);
        let mut marker_file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
            .map_err(|e| format!("Не удалось создать журнал восстановления: {e}"))?;
        writeln!(
            marker_file,
            "Server directory: {}\nOriginal files: {}",
            self.root.display(),
            self.previous.display()
        )
        .map_err(|e| format!("Не удалось записать журнал восстановления: {e}"))?;
        marker_file
            .sync_all()
            .map_err(|e| format!("Не удалось сохранить журнал восстановления: {e}"))?;
        drop(marker_file);
        self.preserve = true;
        let mut moved_old = Vec::new();
        let mut moved_new = Vec::new();
        let result = (|| {
            for name in &old {
                mover(&self.root.join(name), &self.previous.join(name))
                    .map_err(|e| format!("Не удалось сохранить текущий {}: {e}", name.display()))?;
                moved_old.push(name.clone());
            }
            for name in &incoming {
                mover(&self.extracted.join(name), &self.root.join(name)).map_err(|e| {
                    format!(
                        "Не удалось установить восстановленный {}: {e}",
                        name.display()
                    )
                })?;
                moved_new.push(name.clone());
            }
            Ok::<(), String>(())
        })();
        if let Err(error) = result {
            let mut rollback_errors = Vec::new();
            for name in moved_new.iter().rev() {
                if let Err(e) =
                    storage::move_no_replace(&self.root.join(name), &self.extracted.join(name))
                {
                    rollback_errors.push(format!("{}: {e}", name.display()));
                }
            }
            for name in moved_old.iter().rev() {
                if let Err(e) =
                    storage::move_no_replace(&self.previous.join(name), &self.root.join(name))
                {
                    rollback_errors.push(format!("{}: {e}", name.display()));
                }
            }
            if rollback_errors.is_empty() {
                if let Err(e) = fs::remove_file(&marker) {
                    return Err(format!("{error}. Исходные файлы возвращены, но журнал не очищен: {e}. Проверьте {}.", self.txn.display()));
                }
                self.preserve = false;
                return Err(format!("{error}. Исходные файлы возвращены."));
            }
            return Err(format!(
                "{error}. Откат не завершён: {}. Исходные файлы сохранены в {}.",
                rollback_errors.join("; "),
                self.previous.display()
            ));
        }
        // A verified, full pre-restore archive was saved by the caller.
        fs::remove_file(&marker).map_err(|e| {
            format!(
                "Файлы восстановлены, но журнал не очищен: {e}. Проверьте {}.",
                self.txn.display()
            )
        })?;
        self.preserve = false;
        Ok(())
    }
}
impl Drop for RestoreStage {
    fn drop(&mut self) {
        if self.preserve {
            return;
        }
        // Only remove this exact private operation dir under checked backups/.
        if let (Ok(parent), Ok(txn)) = (
            storage::canonical_directory_no_links(&self.backups_dir),
            storage::canonical_directory_no_links(&self.txn),
        ) {
            if parent == self.backups_dir
                && txn == self.txn
                && txn.parent() == Some(parent.as_path())
                && txn
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(".serverdock-restore-"))
                && storage::metadata_no_links(&self.txn).is_ok()
            {
                let _ = fs::remove_dir_all(txn);
            }
        }
    }
}

fn children(root: &Path, exclude_backups: bool) -> Result<Vec<PathBuf>, String> {
    let mut names = Vec::new();
    for item in
        fs::read_dir(root).map_err(|e| format!("Не удалось прочитать {}: {e}", root.display()))?
    {
        let item = item.map_err(|e| format!("Ошибка чтения папки {}: {e}", root.display()))?;
        let name = item.file_name();
        let text = name.to_str().ok_or("Имя не является UTF-8")?;
        storage::validate_component(text)?;
        if exclude_backups && text.eq_ignore_ascii_case("backups") {
            continue;
        }
        storage::metadata_no_links(&item.path())?;
        names.push(PathBuf::from(name));
    }
    names.sort();
    Ok(names)
}
fn prepare_snapshot(
    app: Option<&AppHandle>,
    server_id: &str,
    working_dir: &str,
    archive_path: &Path,
) -> Result<RestoreStage, String> {
    let root = canonical_root(working_dir)?;
    let backups = backups_directory(&root, false)?.ok_or("Папка backups/ не найдена")?;
    let parent = archive_path.parent().ok_or("Неверный путь ZIP")?;
    if storage::canonical_directory_no_links(parent)? != backups {
        return Err("ZIP находится вне проверенной папки backups/".into());
    }
    checked_archive(archive_path)?;
    let file = File::open(archive_path)
        .map_err(|e| format!("Не удалось открыть архив {}: {e}", archive_path.display()))?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("Повреждённый ZIP-архив: {e}"))?;
    if archive.len() > 1_000_000 {
        return Err("Слишком много записей в ZIP-архиве".to_string());
    }
    let mut planned_names = ArchiveNames::default();
    let mut required = 0u64;
    let mut file_count = 0usize;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("Ошибка чтения ZIP #{i}: {e}"))?;
        let path = validated_entry_name(&entry)?;
        if is_backups_path(&path) {
            continue;
        }
        planned_names.insert(&path, entry.is_dir())?;
        if !entry.is_dir() {
            required = required
                .checked_add(entry.size())
                .ok_or("Слишком большой ZIP-архив")?;
            file_count += 1;
        }
    }
    drop(planned_names);
    if file_count == 0 {
        return Err("В ZIP нет восстанавливаемых файлов".to_string());
    }
    if let Some(available) = storage::available_disk_bytes(&root)? {
        let reserve = 64 * 1024 * 1024;
        if required > available.saturating_sub(reserve) {
            return Err(format!("Недостаточно места для безопасной распаковки: требуется {required} байт плюс резерв."));
        }
    }
    let stage = RestoreStage::new(working_dir)?;
    if stage.root != root {
        return Err("Папка сервера изменилась во время подготовки".into());
    }
    let mut names = ArchiveNames::default();
    let mut files = 0usize;
    let total = archive.len().max(1);
    let mut last_emit = Instant::now();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Ошибка чтения элемента архива #{i}: {e}"))?;
        let rel_path = validated_entry_name(&entry)?;
        // Ignore backups/ from older archives; never replace the source archive.
        if is_backups_path(&rel_path) {
            continue;
        }
        names.insert(&rel_path, entry.is_dir())?;
        let out_path = stage.extracted.join(&rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|e| format!("Ошибка создания папки {}: {e}", out_path.display()))?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Ошибка создания папки {}: {e}", parent.display()))?;
            }
            let mut out = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&out_path)
                .map_err(|e| format!("Ошибка создания файла {}: {e}", out_path.display()))?;
            let expected = entry.size();
            let written = io::copy(
                &mut entry.by_ref().take(expected.saturating_add(1)),
                &mut out,
            )
            .map_err(|e| format!("Ошибка проверки/распаковки {}: {e}", rel_path.display()))?;
            if written != expected {
                return Err(format!(
                    "Размер файла в ZIP не совпадает: {}",
                    rel_path.display()
                ));
            }
            out.sync_all().map_err(|e| {
                format!(
                    "Ошибка записи распакованного файла {}: {e}",
                    rel_path.display()
                )
            })?;
            files += 1;
        }
        if i + 1 == total || last_emit.elapsed() >= Duration::from_millis(180) {
            if let Some(a) = app {
                let pct = 5.0 + ((i + 1) as f32 / total as f32) * 20.0;
                emit_progress(
                    a,
                    server_id,
                    "validating",
                    i + 1,
                    total,
                    pct,
                    &format!(
                        "Проверка и распаковка во временную папку ({}/{})",
                        i + 1,
                        total
                    ),
                );
            }
            last_emit = Instant::now();
        }
    }
    if files == 0 {
        return Err("В ZIP нет восстанавливаемых файлов".to_string());
    }
    Ok(stage)
}
#[cfg(test)]
fn extract_snapshot(
    app: Option<&AppHandle>,
    server_id: &str,
    working_dir: &str,
    archive_path: &Path,
) -> Result<(), String> {
    prepare_snapshot(app, server_id, working_dir, archive_path)?.commit(app, server_id)
}

fn prune_old_backups(
    backups_dir: &Path,
    index: &mut Vec<BackupEntry>,
    max_regular: usize,
    keep_id: &str,
) {
    index.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let mut regular_count = 1usize; // Keep the new archive regardless of timestamp ties.
    let mut pre_restore_count = 0usize;
    let mut kept = Vec::with_capacity(index.len());
    for entry in index.drain(..) {
        let remove = if entry.id == keep_id {
            false
        } else if entry.kind == BackupKind::PreRestore {
            pre_restore_count += 1;
            pre_restore_count > 5
        } else {
            regular_count += 1;
            regular_count > max_regular
        };
        if !remove {
            kept.push(entry);
            continue;
        }
        let path = backups_dir.join(&entry.file_name);
        // Preserve the record and retry later if removal fails.
        if checked_archive_name(&entry.file_name).is_err()
            || checked_archive(&path).is_err()
            || fs::remove_file(&path).is_err()
        {
            kept.push(entry);
        }
    }
    *index = kept;
}

fn normalize_exclusions(exclusions: &[String]) -> Vec<String> {
    let mut out = vec!["backups".to_string()];
    for item in exclusions {
        let trimmed = item.trim().replace('\\', "/");
        let clean = trimmed.trim_start_matches("./").trim_end_matches('/');
        if !clean.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(clean)) {
            out.push(clean.to_string());
        }
    }
    out
}

fn is_excluded(rel_path: &str, _is_dir: bool, exclusions: &[String]) -> bool {
    let lower = rel_path.to_lowercase();
    // Never archive our own private world-clone stage (including a stale pre-commit copy).
    if lower
        .split('/')
        .next()
        .and_then(|n| n.strip_prefix(".serverdock-world-clone-"))
        .is_some_and(|id| Uuid::parse_str(id).is_ok())
    {
        return true;
    }
    for rule in exclusions {
        let r = rule.to_lowercase();
        if let Some(ext) = r.strip_prefix("*.") {
            if lower.ends_with(&format!(".{ext}")) {
                return true;
            }
        } else if lower == r || lower.starts_with(&format!("{r}/")) {
            return true;
        }
    }
    false
}

fn is_skippable_lock_error(path: &Path, err: &io::Error) -> bool {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    let is_lock_file = name == "session.lock" || name == "latest.log";
    if !is_lock_file {
        return false;
    }
    matches!(err.raw_os_error(), Some(32 | 33)) || err.kind() == io::ErrorKind::PermissionDenied
}

fn load_index(backups_dir: &Path) -> Result<Vec<BackupEntry>, String> {
    let idx_path = backups_dir.join(INDEX_FILE);
    if !storage::exists_no_follow(&idx_path)
        .map_err(|e| format!("Failed to inspect backups index: {e}"))?
    {
        return Ok(Vec::new());
    }
    if !storage::metadata_no_links(&idx_path)?.is_file() {
        return Err("Backup index is not a regular file".to_string());
    }
    let raw =
        fs::read_to_string(&idx_path).map_err(|e| format!("Failed to read backups index: {e}"))?;
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let entries: Vec<BackupEntry> =
        serde_json::from_str(&raw).map_err(|e| format!("Failed to parse backups index: {e}"))?;
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    for entry in &entries {
        checked_archive_name(&entry.file_name)?;
        if entry.id.is_empty()
            || !ids.insert(&entry.id)
            || !names.insert(entry.file_name.to_lowercase())
        {
            return Err("Дубли или недопустимые записи в индексе бэкапов".to_string());
        }
    }
    Ok(entries)
}

fn save_index(backups_dir: &Path, entries: &[BackupEntry]) -> Result<(), String> {
    let idx_path = backups_dir.join(INDEX_FILE);
    storage::write_json_atomic(&idx_path, entries)
}

fn emit_progress(
    app: &AppHandle,
    server_id: &str,
    stage: &str,
    processed_files: usize,
    total_files: usize,
    percent: f32,
    message: &str,
) {
    let _ = app.emit(
        "backup:progress",
        BackupProgressEvent {
            server_id: server_id.to_string(),
            stage: stage.to_string(),
            processed_files,
            total_files,
            percent,
            message: message.to_string(),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_create_prune_and_restore_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("sd_backup_test_{}", Uuid::new_v4()));
        fs::create_dir_all(tmp.join("world")).unwrap();
        fs::create_dir_all(tmp.join("logs")).unwrap();
        fs::write(tmp.join("world/level.dat"), b"original-world-v1").unwrap();
        fs::write(tmp.join("server.properties"), b"motd=Original").unwrap();
        fs::write(tmp.join("logs/latest.log"), b"ignored-log").unwrap();

        let exclusions = vec!["backups/".to_string(), "logs/".to_string()];
        let dir_str = tmp.to_string_lossy().to_string();

        let snap1 = create_zip_snapshot(
            None,
            "srv-1",
            &dir_str,
            &exclusions,
            "Before mod update".to_string(),
            BackupKind::Manual,
            2,
        )
        .unwrap();

        assert!(tmp.join("backups").join(&snap1.file_name).is_file());

        // Mutate world & add extra file
        fs::write(tmp.join("world/level.dat"), b"corrupted-world-v2").unwrap();
        fs::write(tmp.join("extra-bad.txt"), b"should-be-removed").unwrap();

        // Create two more snapshots so max_backups=2 prunes snap1? Wait: keep snap1 to restore -> test prune separately!
        // Here test restore directly on snap1 first:
        let zip_path = tmp.join("backups").join(&snap1.file_name);
        extract_snapshot(None, "srv-1", &dir_str, &zip_path).unwrap();

        assert_eq!(
            fs::read(tmp.join("world/level.dat")).unwrap(),
            b"original-world-v1"
        );
        assert!(!tmp.join("extra-bad.txt").exists());
        assert!(!tmp.join("logs/latest.log").exists()); // excluded during snapshot
        assert!(zip_path.is_file()); // backups/ preserved

        // Test auto-prune max_backups = 1
        std::thread::sleep(Duration::from_millis(1100));
        let snap2 = create_zip_snapshot(
            None,
            "srv-1",
            &dir_str,
            &exclusions,
            "Second".to_string(),
            BackupKind::Auto,
            1,
        )
        .unwrap();

        let listed = list_backups(&dir_str).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, snap2.id);

        let _ = fs::remove_dir_all(&tmp);
    }
    fn temp_fixture() -> PathBuf {
        let root = std::env::temp_dir().join(format!("sd_backup_test_{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("backups")).unwrap();
        fs::create_dir_all(root.join("world")).unwrap();
        fs::write(root.join("world/level.dat"), b"original").unwrap();
        fs::write(root.join("server.properties"), b"motd=old").unwrap();
        root
    }
    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        for (name, data) in entries {
            zip.start_file(
                *name,
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }
    #[test]
    fn corrupt_zip_leaves_world_untouched() {
        let tmp = temp_fixture();
        let zip_path = tmp.join("backups/bad.zip");
        fs::write(&zip_path, b"not a zip").unwrap();
        assert!(extract_snapshot(None, "s", tmp.to_str().unwrap(), &zip_path).is_err());
        assert_eq!(fs::read(tmp.join("world/level.dat")).unwrap(), b"original");
        assert_eq!(
            fs::read(tmp.join("server.properties")).unwrap(),
            b"motd=old"
        );
        assert_eq!(fs::read_dir(tmp.join("backups")).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&tmp);
    }
    #[test]
    fn malicious_paths_and_collisions_leave_world_untouched() {
        for entries in [
            vec![
                ("world/level.dat", &b"new"[..]),
                ("../escape.txt", &b"x"[..]),
            ],
            vec![
                ("world/level.dat", &b"new"[..]),
                ("world/LEVEL.dat", &b"x"[..]),
            ],
            vec![
                ("world/level.dat", &b"new"[..]),
                ("C:/escape.txt", &b"x"[..]),
            ],
            vec![("world", &b"new"[..]), ("world/a", &b"x"[..])],
            vec![("world/level.dat:stream", &b"x"[..])],
            vec![("world/CON.txt", &b"x"[..])],
        ] {
            let tmp = temp_fixture();
            let zip_path = tmp.join("backups/bad.zip");
            make_zip(&zip_path, &entries);
            assert!(
                extract_snapshot(None, "s", tmp.to_str().unwrap(), &zip_path).is_err(),
                "{entries:?}"
            );
            assert_eq!(fs::read(tmp.join("world/level.dat")).unwrap(), b"original");
            assert_eq!(fs::read_dir(tmp.join("backups")).unwrap().count(), 1);
            let _ = fs::remove_dir_all(&tmp);
        }
    }
    #[test]
    fn archive_crc_failure_leaves_world_untouched() {
        let tmp = temp_fixture();
        let zip_path = tmp.join("backups/bad.zip");
        let payload = b"CRC_FIXTURE_PAYLOAD";
        make_zip(&zip_path, &[("world/level.dat", payload)]);
        let mut raw = fs::read(&zip_path).unwrap();
        let pos = raw
            .windows(payload.len())
            .position(|slice| slice == payload)
            .unwrap();
        raw[pos] ^= 0x01;
        fs::write(&zip_path, raw).unwrap();
        assert!(extract_snapshot(None, "s", tmp.to_str().unwrap(), &zip_path).is_err());
        assert_eq!(fs::read(tmp.join("world/level.dat")).unwrap(), b"original");
        let _ = fs::remove_dir_all(&tmp);
    }
    #[test]
    fn failed_commit_rolls_back_original_files() {
        let tmp = temp_fixture();
        let zip_path = tmp.join("backups/good.zip");
        make_zip(
            &zip_path,
            &[
                ("world/level.dat", b"new"),
                ("server.properties", b"motd=new"),
            ],
        );
        let stage = prepare_snapshot(None, "s", tmp.to_str().unwrap(), &zip_path).unwrap();
        let mut install_count = 0usize;
        let result = stage.commit_with_move(None, "s", |src, dst| {
            if src
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|n| n == "incoming")
            {
                install_count += 1;
                if install_count == 2 {
                    return Err(io::Error::other("simulated commit failure"));
                }
            }
            storage::move_no_replace(src, dst)
        });
        assert!(result.is_err());
        assert_eq!(install_count, 2);
        assert_eq!(fs::read(tmp.join("world/level.dat")).unwrap(), b"original");
        assert_eq!(
            fs::read(tmp.join("server.properties")).unwrap(),
            b"motd=old"
        );
        assert_eq!(fs::read_dir(tmp.join("backups")).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&tmp);
    }
    #[test]
    fn invalid_backup_index_cannot_point_outside_backup_folder() {
        let tmp = temp_fixture();
        let entry = BackupEntry {
            id: "x".to_string(),
            file_name: "../outside.zip".to_string(),
            note: String::new(),
            kind: BackupKind::Manual,
            created_at: String::new(),
            size_bytes: 0,
        };
        fs::write(
            tmp.join("backups").join(INDEX_FILE),
            serde_json::to_string(&vec![entry]).unwrap(),
        )
        .unwrap();
        fs::write(tmp.join("outside.zip"), b"leave me").unwrap();
        assert!(list_backups(tmp.to_str().unwrap()).is_err());
        assert!(delete_backup(tmp.to_str().unwrap(), "x").is_err());
        assert_eq!(fs::read(tmp.join("outside.zip")).unwrap(), b"leave me");
        let _ = fs::remove_dir_all(&tmp);
    }
    #[test]
    fn rapid_backups_have_distinct_file_names() {
        let tmp = temp_fixture();
        let dir = tmp.to_str().unwrap();
        let first = create_zip_snapshot(None, "s", dir, &[], "first".into(), BackupKind::Manual, 3)
            .unwrap();
        let second =
            create_zip_snapshot(None, "s", dir, &[], "second".into(), BackupKind::Manual, 3)
                .unwrap();
        assert_ne!(first.file_name, second.file_name);
        assert_eq!(list_backups(dir).unwrap().len(), 2);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn pending_restore_marker_blocks_operation() {
        let tmp = temp_fixture();
        let recovery = tmp.join("backups/.serverdock-restore-fixture");
        fs::create_dir_all(recovery.join("previous")).unwrap();
        assert!(ensure_no_pending_restore(tmp.to_str().unwrap()).is_ok());
        fs::write(recovery.join(RECOVERY_MARKER), b"pending").unwrap();
        assert!(ensure_no_pending_restore(tmp.to_str().unwrap()).is_err());
        assert_eq!(fs::read(tmp.join("world/level.dat")).unwrap(), b"original");
        let _ = fs::remove_dir_all(&tmp);
    }
}
