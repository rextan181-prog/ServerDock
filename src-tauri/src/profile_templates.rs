use crate::models::{ServerProfile, ServerType};
use crate::storage;
use serde::Serialize;
use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use uuid::Uuid;
use walkdir::WalkDir;

const STAGE_PREFIX: &str = ".serverdock-world-clone-";
const RECOVERY_MARKER: &str = "RECOVERY_REQUIRED";
const WORLD_SUFFIXES: [&str; 3] = ["", "_nether", "_the_end"];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldClonePart {
    source_name: String,
    target_name: String,
    files: usize,
    bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldClonePreview {
    source_id: String,
    target_id: String,
    source_level: String,
    target_level: String,
    worlds: Vec<WorldClonePart>,
    files: usize,
    bytes: u64,
    fingerprint: String,
    warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldCloneResult {
    files: usize,
    bytes: u64,
    target_worlds: Vec<String>,
}

#[derive(Debug)]
struct PlannedEntry {
    source: PathBuf,
    destination: PathBuf,
    is_dir: bool,
    bytes: u64,
    modified: Option<SystemTime>,
}

struct ClonePlan {
    preview: WorldClonePreview,
    root: PathBuf,
    entries: Vec<PlannedEntry>,
}

fn root_directory(working_dir: &str) -> Result<PathBuf, String> {
    let path = storage::canonical_directory_no_links(Path::new(working_dir))?;
    if path.parent().is_none() || !storage::metadata_no_links(&path)?.is_dir() {
        return Err("Рабочая папка должна быть отдельной папкой сервера".into());
    }
    Ok(path)
}

fn folded_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Block starting/mutating a destination after an interrupted world clone has
/// already begun publishing directories. A preview-only or copy-only stage
/// has no marker and cannot overwrite any destination world.
pub(crate) fn ensure_no_pending_world_clone(working_dir: &str) -> Result<(), String> {
    let root = root_directory(working_dir)?;
    for item in
        fs::read_dir(&root).map_err(|e| format!("Не удалось проверить операции с мирами: {e}"))?
    {
        let item = item.map_err(|e| format!("Не удалось прочитать папку сервера: {e}"))?;
        if !item.file_name().to_string_lossy().starts_with(STAGE_PREFIX) {
            continue;
        }
        let path = item.path();
        if !storage::metadata_no_links(&path)?.is_dir() {
            return Err(format!(
                "Недопустимая папка копирования: {}",
                path.display()
            ));
        }
        let marker = path.join(RECOVERY_MARKER);
        if storage::exists_no_follow(&marker)
            .map_err(|e| format!("Ошибка проверки копирования: {e}"))?
        {
            return Err(format!("Обнаружено незавершённое копирование мира: {}. Проверьте папку назначения перед запуском. Исходный сервер не изменялся.", path.display()));
        }
    }
    Ok(())
}

pub fn preview_world_clone(
    source: &ServerProfile,
    target: &ServerProfile,
) -> Result<WorldClonePreview, String> {
    Ok(plan_world_clone(source, target)?.preview)
}

pub fn clone_worlds(
    source: &ServerProfile,
    target: &ServerProfile,
    fingerprint: &str,
) -> Result<WorldCloneResult, String> {
    let plan = plan_world_clone(source, target)?;
    if plan.preview.fingerprint != fingerprint {
        return Err("Мир или параметры изменились после предпросмотра. Повторите проверку.".into());
    }
    if let Some(available) = storage::available_disk_bytes(&plan.root)? {
        let reserve = 64 * 1024 * 1024;
        if plan.preview.bytes > available.saturating_sub(reserve) {
            return Err("Недостаточно места для копирования мира с резервом 64 МБ".into());
        }
    }
    stage_and_commit(source, target, plan)
}

fn plan_world_clone(source: &ServerProfile, target: &ServerProfile) -> Result<ClonePlan, String> {
    if source.id == target.id
        || source.server_type != ServerType::Minecraft
        || target.server_type != ServerType::Minecraft
    {
        return Err("Выберите два разных Minecraft-сервера".into());
    }
    let from = root_directory(&source.working_dir)?;
    let to = root_directory(&target.working_dir)?;
    let from_key = folded_path(&from);
    let to_key = folded_path(&to);
    if from_key.starts_with(&to_key) || to_key.starts_with(&from_key) {
        return Err("Папки серверов должны быть раздельными и не вложенными друг в друга".into());
    }
    crate::backup_engine::ensure_no_pending_restore(&source.working_dir)?;
    crate::backup_engine::ensure_no_pending_restore(&target.working_dir)?;
    ensure_no_pending_world_clone(&source.working_dir)?;
    ensure_no_pending_world_clone(&target.working_dir)?;

    let mut warnings = vec![
        "Копируются данные мира и игроков, не моды/плагины, серверные конфиги и права доступа. Исходный сервер не изменяется.".to_string(),
        "Сборки и моды целевого сервера должны быть совместимы с миром. Конфигурации модов serverconfig и известные файлы секретов не копируются.".to_string(),
    ];
    match (&source.core_metadata, &target.core_metadata) {
        (Some(a), Some(b)) => {
            if a.minecraft_version != b.minecraft_version {
                return Err(format!("Версии Minecraft различаются: {} и {}. Выберите совместимое ядро.", a.minecraft_version, b.minecraft_version));
            }
            if a.provider != b.provider {
                return Err("Типы серверных ядер различаются; миграция мира между разными ядрами здесь не выполняется".into());
            }
        }
        _ => warnings.push("Версия или тип одного из ядер не подтверждены. Проверьте совместимость вручную перед запуском.".to_string()),
    }

    let source_level = read_level_name(&from)?;
    let target_level = read_level_name(&to)?;
    // Reject even dimensions absent in the source if they exist in target; never mix worlds.
    for suffix in WORLD_SUFFIXES {
        let name = format!("{target_level}{suffix}");
        storage::validate_component(&name)?;
        if storage::exists_no_follow(&to.join(&name))
            .map_err(|e| format!("Не удалось проверить мир назначения: {e}"))?
        {
            return Err(format!(
                "Мир назначения уже существует: {name}. Перезапись запрещена."
            ));
        }
    }
    let mut entries = Vec::new();
    let mut worlds = Vec::new();
    let mut files = 0usize;
    let mut bytes = 0u64;
    let mut fingerprint = DefaultHasher::new();
    source.id.hash(&mut fingerprint);
    target.id.hash(&mut fingerprint);
    from_key.hash(&mut fingerprint);
    to_key.hash(&mut fingerprint);
    source_level.hash(&mut fingerprint);
    target_level.hash(&mut fingerprint);

    for suffix in WORLD_SUFFIXES {
        let source_name = format!("{source_level}{suffix}");
        let target_name = format!("{target_level}{suffix}");
        storage::validate_component(&source_name)?;
        let world_root = from.join(&source_name);
        let exists = storage::exists_no_follow(&world_root)
            .map_err(|e| format!("Не удалось проверить мир: {e}"))?;
        if !exists {
            if suffix.is_empty() {
                return Err(format!("Мир {source_name} пока не существует"));
            }
            continue;
        }
        if !storage::metadata_no_links(&world_root)?.is_dir()
            || !storage::metadata_no_links(&world_root.join("level.dat"))?.is_file()
        {
            return Err(format!(
                "Папка {source_name} не похожа на Minecraft-мир с level.dat"
            ));
        }

        let mut part_files = 0usize;
        let mut part_bytes = 0u64;
        let walker = WalkDir::new(&world_root)
            .follow_links(false)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| {
                entry.depth() == 0 || !excluded_world_name(&entry.file_name().to_string_lossy())
            });
        for entry in walker {
            let entry =
                entry.map_err(|e| format!("Не удалось полностью просканировать мир: {e}"))?;
            let metadata = storage::metadata_no_links(entry.path())?;
            if !metadata.is_file() && !metadata.is_dir() {
                return Err(format!("Необычный тип файла: {}", entry.path().display()));
            }
            let rel = entry
                .path()
                .strip_prefix(&world_root)
                .map_err(|_| "Путь вне мира")?;
            for component in rel.components() {
                let name = component
                    .as_os_str()
                    .to_str()
                    .ok_or("Недопустимое имя файла мира")?;
                storage::validate_component(name)?;
            }
            let destination = PathBuf::from(&target_name).join(rel);
            let modified = metadata.modified().ok();
            let size = if metadata.is_file() {
                metadata.len()
            } else {
                0
            };
            destination.hash(&mut fingerprint);
            size.hash(&mut fingerprint);
            modified.hash(&mut fingerprint);
            metadata.is_dir().hash(&mut fingerprint);
            if metadata.is_file() {
                part_bytes = part_bytes
                    .checked_add(size)
                    .ok_or("Размер мира слишком большой")?;
                part_files += 1;
            }
            entries.push(PlannedEntry {
                source: entry.path().to_path_buf(),
                destination,
                is_dir: metadata.is_dir(),
                bytes: size,
                modified,
            });
            if entries.len() > 1_000_000 {
                return Err("Слишком много файлов и папок мира для одного копирования".into());
            }
        }
        if part_files == 0 {
            return Err(format!("Мир {source_name} пуст"));
        }
        files += part_files;
        bytes = bytes
            .checked_add(part_bytes)
            .ok_or("Размер мира слишком большой")?;
        worlds.push(WorldClonePart {
            source_name,
            target_name,
            files: part_files,
            bytes: part_bytes,
        });
    }

    if files == 0 {
        return Err("Нет данных мира для копирования".into());
    }
    let preview = WorldClonePreview {
        source_id: source.id.clone(),
        target_id: target.id.clone(),
        source_level,
        target_level,
        worlds,
        files,
        bytes,
        fingerprint: format!("{:016x}", fingerprint.finish()),
        warnings,
    };
    Ok(ClonePlan {
        preview,
        root: to,
        entries,
    })
}

fn excluded_world_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    matches!(
        lower.as_str(),
        "logs"
            | "cache"
            | "crash-reports"
            | "backups"
            | "config"
            | "serverconfig"
            | "mods"
            | "plugins"
            | "libraries"
            | ".git"
            | ".ssh"
            | "session.lock"
            | "latest.log"
            | ".env"
            | "secrets"
            | "credentials"
            | "tokens"
            | "auth"
            | "server.properties"
            | "ops.json"
            | "whitelist.json"
            | "banned-ips.json"
            | "banned-players.json"
            | "usercache.json"
    ) || lower.starts_with(".serverdock")
        || lower.starts_with(".env.")
        || [
            ".lock", ".log", ".pem", ".key", ".pfx", ".p12", ".exe", ".dll", ".jar", ".bat",
            ".cmd", ".ps1",
        ]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

// Parse the effective Java properties key, including whitespace separators,
// escaped Unicode and continued lines, instead of guessing "world" when a
// different level-name was configured.
fn property_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{000c}')
}

fn decode_property(input: &str) -> Result<String, String> {
    let mut utf16 = Vec::new();
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut buffer = [0u16; 2];
            utf16.extend_from_slice(c.encode_utf16(&mut buffer));
            continue;
        }
        match chars
            .next()
            .ok_or("Некорректное экранирование server.properties")?
        {
            'u' => {
                let mut value = 0u16;
                for _ in 0..4 {
                    let digit = chars
                        .next()
                        .and_then(|c| c.to_digit(16))
                        .ok_or("Некорректный Unicode server.properties")?;
                    value = value * 16 + digit as u16;
                }
                utf16.push(value);
            }
            c => {
                let substituted = match c {
                    't' => '\t',
                    'n' => '\n',
                    'r' => '\r',
                    'f' => '\u{000c}',
                    other => other,
                };
                let mut buffer = [0u16; 2];
                utf16.extend_from_slice(substituted.encode_utf16(&mut buffer));
            }
        }
    }
    String::from_utf16(&utf16).map_err(|_| "Некорректная строка server.properties".into())
}

fn level_name_from_properties(content: &str) -> Result<String, String> {
    let mut current = String::new();
    let mut continued = false;
    let mut level = None;
    for physical in content.lines() {
        let line = physical.trim_start_matches(property_whitespace);
        if !continued && (line.is_empty() || line.starts_with('#') || line.starts_with('!')) {
            continue;
        }
        current.push_str(line);
        let trailing_slashes = current.chars().rev().take_while(|c| *c == '\\').count();
        continued = trailing_slashes % 2 == 1;
        if continued {
            current.pop();
            continue;
        }
        let mut escaped = false;
        let mut delim = current.len();
        for (i, c) in current.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if c == '=' || c == ':' || property_whitespace(c) {
                delim = i;
                break;
            }
        }
        if decode_property(&current[..delim])? == "level-name" {
            let mut value = current[delim..].trim_start_matches(property_whitespace);
            if value.starts_with('=') || value.starts_with(':') {
                value = &value[1..];
            }
            level = Some(decode_property(
                value.trim_start_matches(property_whitespace),
            )?);
        }
        current.clear();
    }
    if continued {
        return Err("Незавершённая строка server.properties".into());
    }
    let name = level.unwrap_or_else(|| "world".to_string());
    storage::validate_component(&name)?;
    if excluded_world_name(&name) {
        return Err(format!("Недопустимое имя мира: {name}"));
    }
    Ok(name)
}
fn read_level_name(root: &Path) -> Result<String, String> {
    let path = root.join("server.properties");
    if !storage::exists_no_follow(&path)
        .map_err(|e| format!("Не удалось проверить server.properties: {e}"))?
    {
        return Ok("world".to_string());
    }
    let meta = storage::metadata_no_links(&path)?;
    if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
        return Err("Недопустимый server.properties".into());
    }
    let raw =
        fs::read(&path).map_err(|e| format!("Не удалось прочитать server.properties: {e}"))?;
    let content = match String::from_utf8(raw) {
        Ok(s) => s,
        Err(e) => e.into_bytes().into_iter().map(char::from).collect(),
    };
    level_name_from_properties(&content)
}

struct CloneStage {
    root: PathBuf,
    path: PathBuf,
    preserve: bool,
}
impl CloneStage {
    fn new(root: &Path) -> Result<Self, String> {
        let path = root.join(format!("{STAGE_PREFIX}{}", Uuid::new_v4()));
        fs::create_dir(&path)
            .map_err(|e| format!("Не удалось создать временную папку копирования: {e}"))?;
        Ok(Self {
            root: root.to_path_buf(),
            path,
            preserve: false,
        })
    }
}
impl Drop for CloneStage {
    fn drop(&mut self) {
        if self.preserve {
            return;
        }
        // Only recursively clean the exact private stage owned by this invocation.
        if let (Ok(parent), Ok(path)) = (
            storage::canonical_directory_no_links(&self.root),
            storage::canonical_directory_no_links(&self.path),
        ) {
            if parent == self.root
                && path == self.path
                && path.parent() == Some(parent.as_path())
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(STAGE_PREFIX))
                && storage::metadata_no_links(&self.path).is_ok()
            {
                let _ = fs::remove_dir_all(path);
            }
        }
    }
}

fn stage_and_commit(
    source: &ServerProfile,
    target: &ServerProfile,
    plan: ClonePlan,
) -> Result<WorldCloneResult, String> {
    let mut stage = CloneStage::new(&plan.root)?;
    for item in &plan.entries {
        let output = stage.path.join(&item.destination);
        let before = storage::metadata_no_links(&item.source)?;
        if before.is_dir() != item.is_dir || before.modified().ok() != item.modified {
            return Err("Мир изменился во время копирования, операция отменена".into());
        }
        if item.is_dir {
            fs::create_dir_all(&output)
                .map_err(|e| format!("Не удалось создать папку мира: {e}"))?;
        } else {
            if before.len() != item.bytes || !before.is_file() {
                return Err("Файл мира изменился, копирование отменено".into());
            }
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Не удалось создать папку мира: {e}"))?;
            }
            let mut input = File::open(&item.source)
                .map_err(|e| format!("Не удалось прочитать файл мира: {e}"))?;
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&output)
                .map_err(|e| format!("Не удалось создать файл мира: {e}"))?;
            let copied = io::copy(&mut input, &mut out)
                .map_err(|e| format!("Ошибка копирования мира: {e}"))?;
            let after = input
                .metadata()
                .map_err(|e| format!("Ошибка проверки файла мира: {e}"))?;
            if copied != item.bytes
                || after.len() != item.bytes
                || after.modified().ok() != item.modified
            {
                return Err("Файл мира изменился во время копирования".into());
            }
            out.sync_all()
                .map_err(|e| format!("Не удалось сохранить файл мира: {e}"))?;
        }
    }

    // Re-evaluate the exact world list, file metadata and target emptiness after
    // potentially long I/O. User must re-confirm a changed preview.
    if plan_world_clone(source, target)?.preview.fingerprint != plan.preview.fingerprint {
        return Err(
            "Мир или параметры изменились после предпросмотра; исходный сервер не затронут".into(),
        );
    }
    if storage::canonical_directory_no_links(&stage.path)? != stage.path {
        return Err("Временная папка копирования изменилась".into());
    }
    let marker = stage.path.join(RECOVERY_MARKER);
    let mut log = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
        .map_err(|e| format!("Не удалось создать журнал копирования: {e}"))?;
    writeln!(
        log,
        "World clone into {}: {:?}",
        plan.root.display(),
        plan.preview
            .worlds
            .iter()
            .map(|world| &world.target_name)
            .collect::<Vec<_>>()
    )
    .map_err(|e| format!("Не удалось записать журнал копирования: {e}"))?;
    log.sync_all()
        .map_err(|e| format!("Не удалось сохранить журнал копирования: {e}"))?;
    drop(log);
    stage.preserve = true;
    let mut published: Vec<&str> = Vec::new();
    for world in &plan.preview.worlds {
        let name = &world.target_name;
        if let Err(e) = storage::move_no_replace(&stage.path.join(name), &plan.root.join(name)) {
            let mut errors = Vec::new();
            for installed in published.iter().rev() {
                if let Err(err) = storage::move_no_replace(
                    &plan.root.join(installed),
                    &stage.path.join(installed),
                ) {
                    errors.push(format!("{installed}: {err}"));
                }
            }
            if errors.is_empty() {
                fs::remove_file(&marker)
                    .map_err(|err| format!("Откат выполнен, журнал не очищен: {err}"))?;
                stage.preserve = false;
                return Err(format!(
                    "Не удалось установить мир {name}: {e}. Копирование отменено без перезаписи."
                ));
            }
            return Err(format!(
                "Не удалось установить мир {name}: {e}. Проверьте незавершённую копию {}: {}.",
                stage.path.display(),
                errors.join("; ")
            ));
        }
        published.push(name.as_str());
    }
    fs::remove_file(&marker).map_err(|e| {
        format!(
            "Миры скопированы, но журнал не очищен: {e}. Проверьте {}",
            stage.path.display()
        )
    })?;
    stage.preserve = false;

    Ok(WorldCloneResult {
        files: plan.preview.files,
        bytes: plan.preview.bytes,
        target_worlds: plan
            .preview
            .worlds
            .iter()
            .map(|w| w.target_name.clone())
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{BackupConfig, LaunchMode};

    fn profiles() -> (PathBuf, ServerProfile, ServerProfile) {
        let root = std::env::temp_dir().join(format!("sd_clone_test_{}", Uuid::new_v4()));
        let src = root.join("source");
        let dst = root.join("target");
        fs::create_dir_all(src.join("oldworld/region")).unwrap();
        fs::create_dir_all(src.join("oldworld_nether/DIM-1")).unwrap();
        fs::create_dir_all(dst.clone()).unwrap();
        fs::write(
            src.join("server.properties"),
            b"level-name=oldworld\nrcon.password=test_secret",
        )
        .unwrap();
        fs::write(dst.join("server.properties"), b"level-name=newworld").unwrap();
        fs::write(src.join("oldworld/level.dat"), b"base-world").unwrap();
        fs::write(src.join("oldworld/region/r.0.0.mca"), b"chunk").unwrap();
        fs::write(src.join("oldworld/session.lock"), b"do not copy").unwrap();
        fs::write(src.join("oldworld/.env"), b"secret").unwrap();
        fs::create_dir_all(src.join("oldworld/serverconfig")).unwrap();
        fs::write(src.join("oldworld/serverconfig/secret.toml"), b"secret").unwrap();
        fs::write(src.join("oldworld_nether/level.dat"), b"nether-world").unwrap();
        fs::write(src.join("oldworld_nether/DIM-1/data.dat"), b"nether data").unwrap();
        let make = |id: &str, dir: &Path| ServerProfile {
            id: id.into(),
            name: id.into(),
            server_type: ServerType::Minecraft,
            working_dir: dir.to_string_lossy().to_string(),
            executable_path: "unused.jar".into(),
            launch_mode: LaunchMode::Jar,
            forge_launch: None,
            core_metadata: None,
            java_path: None,
            xms_mb: 1024,
            xmx_mb: 4096,
            use_aikar_flags: true,
            extra_args: String::new(),
            stop_command: "stop".into(),
            port: 25565,
            macros: Vec::new(),
            backup_config: BackupConfig::default(),
            created_at: String::new(),
        };
        (root, make("source", &src), make("target", &dst))
    }

    #[test]
    fn level_name_parses_whitespace_escapes_continuation_and_rejects_traversal() {
        assert_eq!(
            level_name_from_properties("motd=unrelated\nlevel-name old\\\n  world").unwrap(),
            "oldworld"
        );
        assert_eq!(
            level_name_from_properties("level-name=first\nlevel\\u002dname=\\u006eew").unwrap(),
            "new"
        );
        assert!(level_name_from_properties("level-name=..").is_err());
        assert!(level_name_from_properties("level-name=backups").is_err());
        assert!(level_name_from_properties("level-name=other:stream").is_err());
        assert!(level_name_from_properties("level-name=..\\\\outside").is_err());
    }

    #[test]
    fn clone_worlds_no_config_or_secret_overwrite() {
        let (root, src, dst) = profiles();
        let preview = preview_world_clone(&src, &dst).unwrap();
        assert_eq!(preview.files, 4);
        assert_eq!(preview.worlds.len(), 2);
        let result = clone_worlds(&src, &dst, &preview.fingerprint).unwrap();
        assert_eq!(result.files, 4);
        assert_eq!(
            fs::read(root.join("target/newworld/level.dat")).unwrap(),
            b"base-world"
        );
        assert_eq!(
            fs::read(root.join("target/newworld_nether/DIM-1/data.dat")).unwrap(),
            b"nether data"
        );
        assert_eq!(
            fs::read(root.join("target/server.properties")).unwrap(),
            b"level-name=newworld"
        );
        assert_eq!(
            fs::read(root.join("source/oldworld/level.dat")).unwrap(),
            b"base-world"
        );
        assert!(!root.join("target/newworld/.env").exists());
        assert!(!root.join("target/newworld/session.lock").exists());
        assert!(!root.join("target/newworld/serverconfig").exists());
        assert!(clone_worlds(&src, &dst, &preview.fingerprint).is_err());
        assert_eq!(
            fs::read(root.join("target/newworld/level.dat")).unwrap(),
            b"base-world"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn stale_preview_and_existing_world_rejected_before_copy() {
        let (root, src, dst) = profiles();
        let preview = preview_world_clone(&src, &dst).unwrap();
        fs::write(
            root.join("source/oldworld/region/r.0.0.mca"),
            b"changed chunk data",
        )
        .unwrap();
        assert!(clone_worlds(&src, &dst, &preview.fingerprint).is_err());
        assert!(!root.join("target/newworld").exists());
        fs::create_dir(root.join("target/newworld_the_end")).unwrap();
        assert!(preview_world_clone(&src, &dst).is_err());
        assert!(root.join("target/newworld_the_end").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_same_or_nested_server_and_pending_clone_marker() {
        let (root, src, mut dst) = profiles();
        let original_dst = dst.working_dir.clone();
        dst.working_dir = src.working_dir.clone();
        assert!(preview_world_clone(&src, &dst).is_err());
        dst.working_dir = root.join("source/oldworld").to_string_lossy().to_string();
        assert!(preview_world_clone(&src, &dst).is_err());
        dst.working_dir = original_dst;
        let pending = root.join("target").join(format!("{STAGE_PREFIX}fixture"));
        fs::create_dir(&pending).unwrap();
        fs::write(pending.join(RECOVERY_MARKER), b"pending").unwrap();
        assert!(ensure_no_pending_world_clone(&dst.working_dir).is_err());
        assert!(preview_world_clone(&src, &dst).is_err());
        assert_eq!(
            fs::read(root.join("source/oldworld/level.dat")).unwrap(),
            b"base-world"
        );
        let _ = fs::remove_dir_all(root);
    }
}
