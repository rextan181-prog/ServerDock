//! Safe Java .properties editing with byte-for-byte preservation of untouched records.
//! Java delimiter / escaping semantics: java.util.Properties.load(Reader).
use crate::models::{ConfigFileMeta, ServerPropertiesDoc, ServerPropertyItem};
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_VALUE_BYTES: usize = 64 * 1024;
const ALLOWED_EXTENSIONS: &[&str] = &[
    "properties",
    "json",
    "toml",
    "yml",
    "yaml",
    "cfg",
    "conf",
    "ini",
    "txt",
];
const IGNORED_DIRS: &[&str] = &[
    "backups",
    "logs",
    "crash-reports",
    "libraries",
    "versions",
    "cache",
    "mods",
    "plugins",
    "world",
    "world_nether",
    "world_the_end",
    ".git",
    "node_modules",
];
const RESERVED_RAW_NAMES: &[&str] = &[
    "user_jvm_args.txt",
    "win_args.txt",
    "unix_args.txt",
    "eula.txt",
];
const STALE: &str =
    "Файл изменился после загрузки. Обновите редактор, сравните изменения и повторите сохранение.";

fn reparse(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also rejects junctions and other indirections.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn server_root(working_dir: &str) -> Result<PathBuf, String> {
    let path =
        fs::canonicalize(working_dir).map_err(|e| format!("Рабочая папка недоступна: {e}"))?;
    if !path.is_dir() {
        return Err("Рабочий путь не является папкой.".into());
    }
    Ok(path)
}

fn same_path(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn read_text(path: &Path) -> Result<Option<String>, String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Не удалось прочитать файл: {e}")),
    };
    if reparse(&metadata)
        || !metadata.is_file()
        || !same_path(
            &fs::canonicalize(path).map_err(|e| format!("Не удалось проверить путь файла: {e}"))?,
            path,
        )
    {
        return Err("Доступ запрещён: файл не является обычным локальным файлом.".into());
    }
    if metadata.len() > MAX_FILE_BYTES as u64 {
        return Err("Файл больше 2 МиБ.".into());
    }
    let file = fs::File::open(path).map_err(|e| format!("Не удалось открыть файл: {e}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Не удалось прочитать файл: {e}"))?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err("Файл больше 2 МиБ.".into());
    }
    String::from_utf8(bytes).map(Some).map_err(|_| {
        "Кодировка файла не UTF-8. Изменения не внесены, чтобы не испортить исходник.".into()
    })
}

#[derive(Clone, Copy)]
struct NaturalLine {
    start: usize,
    content_end: usize,
    end: usize,
}

fn natural_lines(raw: &str) -> Vec<NaturalLine> {
    let bytes = raw.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if matches!(bytes[i], b'\r' | b'\n') {
            let content_end = i;
            i += if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                2
            } else {
                1
            };
            lines.push(NaturalLine {
                start,
                content_end,
                end: i,
            });
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        lines.push(NaturalLine {
            start,
            content_end: bytes.len(),
            end: bytes.len(),
        });
    }
    lines
}

fn property_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{000c}')
}

fn odd_backslash(line: &str) -> bool {
    line.as_bytes()
        .iter()
        .rev()
        .take_while(|&&c| c == b'\\')
        .count()
        % 2
        == 1
}

// Java Unicode escapes are UTF-16 code units, including surrogate pairs.
fn unescape(raw: &str) -> Option<String> {
    let mut chars = raw.chars();
    let mut units = Vec::<u16>::new();
    while let Some(c) = chars.next() {
        if c != '\\' {
            units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            continue;
        }
        let escaped = chars.next()?;
        match escaped {
            't' => units.push(b'\t' as u16),
            'r' => units.push(b'\r' as u16),
            'n' => units.push(b'\n' as u16),
            'f' => units.push(12),
            'u' => {
                let mut value = 0u16;
                for _ in 0..4 {
                    value = (value << 4) | chars.next()?.to_digit(16)? as u16;
                }
                units.push(value);
            }
            c => units.extend_from_slice(c.encode_utf16(&mut [0; 2])),
        }
    }
    String::from_utf16(&units).ok()
}

fn split_property(logical: &str) -> Option<(String, String)> {
    let logical = logical.trim_start_matches(property_ws);
    if logical.is_empty() || logical.starts_with('#') || logical.starts_with('!') {
        return None;
    }
    let mut escaped = false;
    let mut sep = logical.len();
    let mut from_ws = false;
    for (i, c) in logical.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
            continue;
        }
        if c == '=' || c == ':' || property_ws(c) {
            sep = i;
            from_ws = property_ws(c);
            break;
        }
    }
    let key = unescape(&logical[..sep])?;
    if key.is_empty() {
        return None;
    }
    let mut rest = &logical[sep..];
    if from_ws {
        rest = rest.trim_start_matches(property_ws);
        if rest.starts_with('=') || rest.starts_with(':') {
            rest = &rest[1..];
        }
    } else if rest.starts_with('=') || rest.starts_with(':') {
        rest = &rest[1..];
    }
    let value = unescape(rest.trim_start_matches(property_ws))?;
    Some((key, value))
}

#[derive(Clone)]
struct PropertyRecord {
    start: usize,
    end: usize,
    ending_start: usize,
    key: String,
    value: String,
}

/// A continuation is one logical record, but its original byte span is kept
/// so unknown/malformed records and every comment remain untouched.
fn records(raw: &str) -> (Vec<PropertyRecord>, bool) {
    let lines = natural_lines(raw);
    let mut entries = Vec::new();
    let mut i = 0;
    let mut dangling = false;
    while i < lines.len() {
        let first = lines[i];
        let first_text = &raw[first.start..first.content_end];
        let trimmed = first_text.trim_start_matches(property_ws);
        // Comments never continue onto the next line.
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
            i += 1;
            continue;
        }
        let mut logical = first_text.to_owned();
        let mut last = first;
        while odd_backslash(&raw[last.start..last.content_end]) {
            logical.pop();
            i += 1;
            if i == lines.len() {
                dangling = true;
                break;
            }
            last = lines[i];
            logical.push_str(raw[last.start..last.content_end].trim_start_matches(property_ws));
        }
        if dangling {
            break;
        }
        if let Some((key, value)) = split_property(&logical) {
            entries.push(PropertyRecord {
                start: first.start,
                end: last.end,
                ending_start: last.content_end,
                key,
                value,
            });
        }
        i += 1;
    }
    (entries, dangling)
}

fn make_doc(raw: Option<String>) -> ServerPropertiesDoc {
    let exists = raw.is_some();
    let raw = raw.unwrap_or_default();
    let entries = records(&raw)
        .0
        .into_iter()
        .map(|record| ServerPropertyItem {
            key: record.key,
            value: record.value,
        })
        .collect();
    ServerPropertiesDoc {
        exists,
        entries,
        raw,
    }
}

pub fn read_server_properties(working_dir: &str) -> Result<ServerPropertiesDoc, String> {
    let root = server_root(working_dir)?;
    Ok(make_doc(read_text(&root.join("server.properties"))?))
}

fn encode_property(text: &str, key: bool) -> String {
    let mut out = String::new();
    let mut leading = true;
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '\u{000c}' => out.push_str("\\f"),
            ' ' if key || leading => out.push_str("\\ "),
            '=' | ':' | '#' | '!' if key => {
                out.push('\\');
                out.push(c);
            }
            c if !c.is_ascii() || c.is_control() => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04X}"));
                }
            }
            c => out.push(c),
        }
        if c != ' ' {
            leading = false;
        }
    }
    out
}

fn validate_updates(
    updates: &HashMap<String, String>,
    before: &ServerPropertiesDoc,
) -> Result<(), String> {
    if updates.len() > 1024 {
        return Err("Слишком много изменений за один раз.".into());
    }
    let bool_keys = [
        "online-mode",
        "white-list",
        "enforce-whitelist",
        "pvp",
        "allow-flight",
        "allow-nether",
        "generate-structures",
        "hardcore",
        "force-gamemode",
        "spawn-animals",
        "spawn-monsters",
        "spawn-npcs",
        "enable-command-block",
        "enable-query",
        "enable-rcon",
        "enable-status",
        "hide-online-players",
        "prevent-proxy-connections",
        "enforce-secure-profile",
        "sync-chunk-writes",
        "use-native-transport",
        "broadcast-console-to-ops",
        "broadcast-rcon-to-ops",
        "require-resource-pack",
        "log-ips",
        "enable-jmx-monitoring",
        "accept-transfers",
        "enable-code-of-conduct",
        "management-server-enabled",
        "management-server-tls-enabled",
        "debug",
    ];
    let effective = |key: &str| -> Option<&str> {
        updates.get(key).map(|v| v.as_str()).or_else(|| {
            before
                .entries
                .iter()
                .rev()
                .find(|e| e.key == key)
                .map(|e| e.value.as_str())
        })
    };
    for (key, value) in updates {
        if key.trim().is_empty() || key.len() > 256 || key.chars().any(|c| c.is_control()) {
            return Err("Недопустимый ключ server.properties.".into());
        }
        if value.len() > MAX_VALUE_BYTES || value.contains('\0') {
            return Err(format!("Недопустимое или слишком длинное значение: {key}."));
        }
        if bool_keys.contains(&key.as_str())
            && !matches!(value.to_ascii_lowercase().as_str(), "true" | "false")
        {
            return Err(format!("{key}: ожидается true или false."));
        }
        let range = match key.as_str() {
            "server-port" | "rcon.port" | "query.port" => Some((1, 65535)),
            "management-server-port" => Some((0, 65535)),
            "view-distance" | "simulation-distance" => Some((2, 32)),
            "entity-broadcast-range-percentage" => Some((10, 1000)),
            "max-world-size" => Some((1, 29_999_984)),
            "max-players" | "spawn-protection" | "player-idle-timeout" | "rate-limit" => {
                Some((0, i64::from(i32::MAX)))
            }
            "network-compression-threshold" => Some((-1, i64::from(i32::MAX))),
            "op-permission-level" | "function-permission-level" => Some((1, 4)),
            _ => None,
        };
        if let Some((min, max)) = range {
            if !value
                .parse::<i64>()
                .ok()
                .is_some_and(|n| (min..=max).contains(&n))
            {
                return Err(format!("{key}: допустимое целое число от {min} до {max}."));
            }
        }
        if key == "difficulty"
            && !["peaceful", "easy", "normal", "hard", "0", "1", "2", "3"].contains(&value.as_str())
        {
            return Err("Выберите допустимую сложность.".into());
        }
        if key == "gamemode"
            && ![
                "survival",
                "creative",
                "adventure",
                "spectator",
                "0",
                "1",
                "2",
                "3",
            ]
            .contains(&value.as_str())
        {
            return Err("Выберите допустимый режим игры.".into());
        }
        if key == "resource-pack-sha1"
            && !value.is_empty()
            && (value.len() != 40 || !value.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            return Err(
                "SHA-1 ресурспака: 40 шестнадцатеричных символов или пустое значение.".into(),
            );
        }
        if key == "level-name"
            && (value.is_empty()
                || value == "."
                || value == ".."
                || value
                    .chars()
                    .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c)))
        {
            return Err("Название мира должно быть простым именем папки без пути.".into());
        }
    }
    if (updates.contains_key("enable-rcon") || updates.contains_key("rcon.password"))
        && effective("enable-rcon").is_some_and(|v| v.eq_ignore_ascii_case("true"))
        && effective("rcon.password").is_none_or(|v| v.trim().is_empty())
    {
        return Err("Перед включением RCON задайте непустой пароль.".into());
    }
    Ok(())
}

fn render_updates(
    before: &ServerPropertiesDoc,
    updates: &HashMap<String, String>,
) -> Result<String, String> {
    let (entries, dangling) = records(&before.raw);
    let mut last = HashMap::<&str, usize>::new();
    for (index, record) in entries.iter().enumerate() {
        last.insert(&record.key, index);
    }
    let mut result = String::with_capacity(before.raw.len());
    let mut cursor = 0;
    for (index, record) in entries.iter().enumerate() {
        let Some(value) = updates.get(&record.key) else {
            continue;
        };
        if last.get(record.key.as_str()) != Some(&index) || *value == record.value {
            continue;
        }
        result.push_str(&before.raw[cursor..record.start]);
        result.push_str(&encode_property(&record.key, true));
        result.push('=');
        result.push_str(&encode_property(value, false));
        result.push_str(&before.raw[record.ending_start..record.end]);
        cursor = record.end;
    }
    result.push_str(&before.raw[cursor..]);
    let mut added: Vec<_> = updates
        .iter()
        .filter(|(k, _)| !last.contains_key(k.as_str()))
        .collect();
    added.sort_by(|a, b| a.0.cmp(b.0));
    if !added.is_empty() {
        if dangling {
            return Err(
                "В конце файла незавершённое продолжение строки; добавление нового ключа отменено."
                    .into(),
            );
        }
        let ending = natural_lines(&before.raw)
            .into_iter()
            .find(|l| l.end > l.content_end)
            .map(|l| &before.raw[l.content_end..l.end])
            .unwrap_or("\n");
        if !result.is_empty() && !result.ends_with('\n') && !result.ends_with('\r') {
            result.push_str(ending);
        }
        for (key, value) in added {
            result.push_str(&encode_property(key, true));
            result.push('=');
            result.push_str(&encode_property(value, false));
            result.push_str(ending);
        }
    }
    Ok(result)
}

fn snapshot_matches(path: &Path, expected: Option<&str>) -> Result<(), String> {
    if read_text(path)?.as_deref() != expected {
        return Err(STALE.into());
    }
    Ok(())
}

// Unique create-new temp file in the exact target directory, flushed before replace.
// A stale read is checked again after staging and immediately before the atomic rename.
fn atomic_replace(path: &Path, expected: Option<&str>, content: &str) -> Result<(), String> {
    if content.len() > MAX_FILE_BYTES {
        return Err("Результат больше 2 МиБ.".into());
    }
    snapshot_matches(path, expected)?;
    let parent = path.parent().ok_or("Не найдена папка файла.")?;
    let tmp = parent.join(format!(".serverdock-edit-{}.tmp", uuid::Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| format!("Не удалось создать временный файл: {e}"))?;
    let write = file
        .write_all(content.as_bytes())
        .and_then(|_| file.sync_all());
    drop(file);
    let result = write
        .map_err(|e| format!("Не удалось записать временный файл: {e}"))
        .and_then(|_| snapshot_matches(path, expected))
        .and_then(|_| fs::rename(&tmp, path).map_err(|e| format!("Не удалось заменить файл: {e}")));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub fn write_server_properties_checked(
    working_dir: &str,
    updates: &HashMap<String, String>,
    expected_raw: Option<&str>,
    expected_exists: Option<bool>,
) -> Result<ServerPropertiesDoc, String> {
    let root = server_root(working_dir)?;
    let path = root.join("server.properties");
    let raw = read_text(&path)?;
    let before = make_doc(raw.clone());
    match (expected_raw, expected_exists) {
        (Some(text), Some(exists)) if exists == before.exists && text == before.raw => {}
        (None, None) => {} // internal callers/tests only; UI enforces both parts.
        (Some(_), Some(_)) => return Err(STALE.into()),
        _ => return Err("Некорректный снимок server.properties.".into()),
    }
    validate_updates(updates, &before)?;
    if updates.is_empty() {
        return Ok(before);
    }
    let content = render_updates(&before, updates)?;
    if raw.as_deref() == Some(content.as_str()) {
        return Ok(before);
    }
    atomic_replace(&path, raw.as_deref(), &content)?;
    // Return the exact bytes we wrote; never make a racing external update look like our own.
    Ok(make_doc(Some(content)))
}

#[cfg(test)]
fn write_server_properties(
    working_dir: &str,
    updates: &HashMap<String, String>,
) -> Result<ServerPropertiesDoc, String> {
    write_server_properties_checked(working_dir, updates, None, None)
}

// Transaction rollback called when synchronizing the selected profile port fails.
pub fn restore_server_properties(
    working_dir: &str,
    previous: &ServerPropertiesDoc,
    written: &ServerPropertiesDoc,
) -> Result<(), String> {
    let path = server_root(working_dir)?.join("server.properties");
    let expected = written.exists.then_some(written.raw.as_str());
    snapshot_matches(&path, expected)?;
    if previous.exists {
        atomic_replace(&path, expected, &previous.raw)
    } else if written.exists {
        // Remove only the exact file created by our transaction, and only if unchanged.
        snapshot_matches(&path, expected)?;
        fs::remove_file(&path).map_err(|e| format!("Не удалось отменить создание файла: {e}"))
    } else {
        Ok(())
    }
}

fn valid_raw_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.starts_with(".serverdock")
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, ':' | '\\' | '/'))
}

fn normal_config_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ALLOWED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

pub fn list_config_files(working_dir: &str) -> Result<Vec<ConfigFileMeta>, String> {
    let root = server_root(working_dir)?;
    let walker = WalkDir::new(&root)
        .max_depth(3)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !valid_raw_name(&name) || !entry.metadata().ok().is_some_and(|meta| !reparse(&meta))
            {
                return false;
            }
            if entry.file_type().is_dir() && IGNORED_DIRS.contains(&name.as_str()) {
                return false;
            }
            true
        });
    let mut files = Vec::new();
    for entry in walker.flatten() {
        let path = entry.path();
        if !entry.file_type().is_file() || !normal_config_file(path) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.len() > MAX_FILE_BYTES as u64 {
            continue;
        }
        if let Ok(rel) = path.strip_prefix(&root) {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| rel_str.clone());
            let extension = path
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            files.push(ConfigFileMeta {
                relative_path: rel_str,
                name,
                extension,
                size_bytes: meta.len(),
            });
        }
    }
    files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(files)
}

pub fn read_raw_config(working_dir: &str, relative_path: &str) -> Result<String, String> {
    let target = resolve_safe_config_path(working_dir, relative_path)?;
    read_text(&target)?.ok_or("Файл конфигурации не найден.".into())
}

pub fn write_raw_config(
    working_dir: &str,
    relative_path: &str,
    content: &str,
) -> Result<(), String> {
    let target = resolve_safe_config_path(working_dir, relative_path)?;
    let root = server_root(working_dir)?;
    let file_name = target
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if same_path(&target, &root.join("server.properties"))
        || RESERVED_RAW_NAMES.contains(&file_name.as_str())
    {
        return Err(
            "Этот файл управляется специальным редактором или установщиком ServerDock.".into(),
        );
    }
    if content.contains('\0') {
        return Err("Файл содержит NUL-символы.".into());
    }
    let before = read_text(&target)?.ok_or("Файл конфигурации не найден.")?;
    if before == content {
        return Ok(());
    }
    atomic_replace(&target, Some(&before), content)
}

fn resolve_safe_config_path(working_dir: &str, relative_path: &str) -> Result<PathBuf, String> {
    let root = server_root(working_dir)?;
    let clean = relative_path.replace('\\', "/");
    let parts: Vec<_> = clean.split('/').collect();
    if parts.is_empty()
        || parts
            .iter()
            .any(|p| !valid_raw_name(&p.to_ascii_lowercase()))
        || parts
            .iter()
            .take(parts.len() - 1)
            .any(|p| IGNORED_DIRS.contains(&p.to_ascii_lowercase().as_str()))
    {
        return Err("Доступ запрещён: недопустимый путь конфигурации.".into());
    }
    let mut candidate = root.clone();
    for (i, part) in parts.iter().enumerate() {
        candidate.push(part);
        let meta = fs::symlink_metadata(&candidate)
            .map_err(|_| "Файл или папка конфигурации не найдены.")?;
        if reparse(&meta) || (i + 1 < parts.len() && !meta.is_dir()) {
            return Err(
                "Доступ запрещён: ссылки и точки повторного анализа не поддерживаются.".into(),
            );
        }
        let canonical =
            fs::canonicalize(&candidate).map_err(|_| "Не удалось проверить путь конфигурации.")?;
        if !same_path(&canonical, &candidate) {
            return Err("Доступ запрещён: путь конфигурации изменён.".into());
        }
    }
    if !normal_config_file(&candidate) || !candidate.is_file() {
        return Err("Файл не является поддерживаемой текстовой конфигурацией.".into());
    }
    Ok(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("sd_cfg_test_{}", Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn dir(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
        fn props(&self) -> PathBuf {
            self.0.join("server.properties")
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn server_properties_preserves_comments_and_order() {
        let tmp = Fixture::new();
        let initial =
            "# Header comment\nserver-port=25565\n# World comment\nmotd=Old MOTD\npvp=true\n";
        fs::write(tmp.props(), initial).unwrap();
        let updates = HashMap::from([
            ("motd".into(), "New ServerDock MOTD".into()),
            ("max-players".into(), "40".into()),
        ]);
        let saved = write_server_properties(&tmp.dir(), &updates).unwrap();
        assert_eq!(saved.raw,"# Header comment\nserver-port=25565\n# World comment\nmotd=New ServerDock MOTD\npvp=true\nmax-players=40\n");
        assert!(read_raw_config(&tmp.dir(), "../outside.txt").is_err());
    }

    #[test]
    fn java_escapes_continuations_whitespace_and_duplicates() {
        let tmp = Fixture::new();
        let raw = "# Preserve\r\nmotd:first\r\nmotd = \\u041F\\u0440\\u0438\\u0432\\u0435\\u0442\\\r\n   world\r\ncustom\\ key:one\\ttwo\ninvalid=\\uZZZZ\nlast=value";
        fs::write(tmp.props(), raw).unwrap();
        let before = read_server_properties(&tmp.dir()).unwrap();
        assert_eq!(
            before
                .entries
                .iter()
                .rev()
                .find(|e| e.key == "motd")
                .unwrap()
                .value,
            "Приветworld"
        );
        assert_eq!(
            before
                .entries
                .iter()
                .find(|e| e.key == "custom key")
                .unwrap()
                .value,
            "one\ttwo"
        );
        let updates = HashMap::from([("motd".into(), "строка\nне новый ключ=true".into())]);
        let saved = write_server_properties_checked(
            &tmp.dir(),
            &updates,
            Some(&before.raw),
            Some(before.exists),
        )
        .unwrap();
        assert!(saved.raw.starts_with("# Preserve\r\nmotd:first\r\nmotd="));
        assert!(saved
            .raw
            .ends_with("custom\\ key:one\\ttwo\ninvalid=\\uZZZZ\nlast=value"));
        assert!(!saved.raw.contains("\nне новый ключ"));
        assert_eq!(
            saved
                .entries
                .iter()
                .rev()
                .find(|e| e.key == "motd")
                .unwrap()
                .value,
            "строка\nне новый ключ=true"
        );
    }

    #[test]
    fn rejects_stale_snapshot_and_wrong_exists_flag() {
        let tmp = Fixture::new();
        let before = read_server_properties(&tmp.dir()).unwrap();
        fs::write(tmp.props(), "").unwrap();
        let updates = HashMap::from([("motd".into(), "new".into())]);
        assert!(write_server_properties_checked(
            &tmp.dir(),
            &updates,
            Some(&before.raw),
            Some(before.exists)
        )
        .is_err());
        let before = read_server_properties(&tmp.dir()).unwrap();
        fs::write(tmp.props(), "motd=external").unwrap();
        assert!(write_server_properties_checked(
            &tmp.dir(),
            &updates,
            Some(&before.raw),
            Some(before.exists)
        )
        .is_err());
        assert_eq!(fs::read_to_string(tmp.props()).unwrap(), "motd=external");
    }

    #[test]
    fn reject_key_injection_invalid_port_and_rcon_empty_password() {
        let tmp = Fixture::new();
        fs::write(tmp.props(), "motd=hello\nrcon.password=\n").unwrap();
        for updates in [
            HashMap::from([("motd\nnew-key".into(), "bad".into())]),
            HashMap::from([("server-port".into(), "65536".into())]),
            HashMap::from([("enable-rcon".into(), "true".into())]),
        ] {
            assert!(write_server_properties(&tmp.dir(), &updates).is_err());
        }
        assert_eq!(
            fs::read_to_string(tmp.props()).unwrap(),
            "motd=hello\nrcon.password=\n"
        );
    }

    #[test]
    fn no_op_preserves_exact_line_endings_and_absence() {
        let tmp = Fixture::new();
        assert!(
            !write_server_properties(&tmp.dir(), &HashMap::new())
                .unwrap()
                .exists
        );
        let raw = "# mixed CR\rfoo : bar\r\nmotd=unchanged";
        fs::write(tmp.props(), raw).unwrap();
        let doc = write_server_properties(
            &tmp.dir(),
            &HashMap::from([("motd".into(), "unchanged".into())]),
        )
        .unwrap();
        assert_eq!(doc.raw, raw);
        assert_eq!(fs::read_to_string(tmp.props()).unwrap(), raw);
    }

    #[test]
    fn rollback_restores_existing_and_refuses_external_conflict() {
        let tmp = Fixture::new();
        fs::write(tmp.props(), "motd=old").unwrap();
        let before = read_server_properties(&tmp.dir()).unwrap();
        let written =
            write_server_properties(&tmp.dir(), &HashMap::from([("motd".into(), "new".into())]))
                .unwrap();
        restore_server_properties(&tmp.dir(), &before, &written).unwrap();
        assert_eq!(fs::read_to_string(tmp.props()).unwrap(), before.raw);
        let written =
            write_server_properties(&tmp.dir(), &HashMap::from([("motd".into(), "new".into())]))
                .unwrap();
        fs::write(tmp.props(), "motd=external").unwrap();
        assert!(restore_server_properties(&tmp.dir(), &before, &written).is_err());
        assert_eq!(fs::read_to_string(tmp.props()).unwrap(), "motd=external");
    }

    #[test]
    fn rollback_removes_only_new_unchanged_file_and_raw_alias_blocked() {
        let tmp = Fixture::new();
        let before = read_server_properties(&tmp.dir()).unwrap();
        let written =
            write_server_properties(&tmp.dir(), &HashMap::from([("motd".into(), "new".into())]))
                .unwrap();
        assert!(read_raw_config(&tmp.dir(), "server.properties").is_ok());
        assert!(write_raw_config(&tmp.dir(), "./server.properties", "motd=bad").is_err());
        assert!(write_raw_config(&tmp.dir(), "server.properties", "motd=bad").is_err());
        restore_server_properties(&tmp.dir(), &before, &written).unwrap();
        assert!(!tmp.props().exists());
    }
}
