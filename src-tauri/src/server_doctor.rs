//! Read-only Server Doctor and existing-folder inspection. No scripts, JARs, JVMs,
//! remote probes, port binding, extraction, profile registration or writes.
use crate::core_catalog::CoreProvider;
use crate::forge_launcher::{self, ForgeLaunchMode};
use crate::models::{CoreMetadata, LaunchMode, ServerProfile, ServerType};
use crate::state::AppState;
use ring::digest::{Context, SHA256};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use sysinfo::System;
use tauri::State;

const SMALL_LIMIT: u64 = 256 * 1024;
const JAR_LIMIT: u64 = 512 * 1024 * 1024;
const MOD_SCAN_LIMIT: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Error,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorCheck {
    pub id: String,
    pub title: String,
    pub status: CheckStatus,
    pub detail: String,
    pub remedy: Option<String>,
}
fn check(
    id: &str,
    title: &str,
    status: CheckStatus,
    detail: impl Into<String>,
    remedy: Option<&str>,
) -> DoctorCheck {
    DoctorCheck {
        id: id.into(),
        title: title.into(),
        status,
        detail: detail.into(),
        remedy: remedy.map(str::to_string),
    }
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorReport {
    pub server_id: String,
    pub checked_at: String,
    pub checks: Vec<DoctorCheck>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportCoreCandidate {
    pub executable_path: String,
    pub provider: Option<CoreProvider>,
    pub minecraft_version: Option<String>,
    pub loader_version: Option<String>,
    pub minimum_java: Option<u32>,
    pub suggested_java_path: Option<String>,
    pub launch_mode: LaunchMode,
    pub forge_launch: Option<ForgeLaunchMode>,
    pub core_metadata: Option<CoreMetadata>,
    pub confidence: String,
    pub reason: String,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportInspection {
    pub working_dir: String,
    pub suggested_name: String,
    pub port: u16,
    pub xms_mb: u32,
    pub xmx_mb: u32,
    pub eula_accepted: Option<bool>,
    pub world_folder: Option<String>,
    pub candidates: Vec<ImportCoreCandidate>,
    pub checks: Vec<DoctorCheck>,
}
fn is_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}
fn safe_root(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() || path.parent().is_none() {
        return Err("Укажите отдельную абсолютную папку сервера".into());
    }
    for ancestor in path.ancestors() {
        let meta =
            fs::symlink_metadata(ancestor).map_err(|e| format!("Папка сервера недоступна: {e}"))?;
        if !meta.is_dir() || is_reparse(&meta) {
            return Err("Папка или один из её родителей является ссылкой/junction".into());
        }
    }
    let root = path
        .canonicalize()
        .map_err(|e| format!("Не удалось проверить папку: {e}"))?;
    if root.parent().is_none() {
        return Err("Выберите отдельную папку, не корень диска".into());
    }
    Ok(root)
}
fn relative_path_is_safe(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.components().all(|c| matches!(c, Component::Normal(_)))
        && !path.to_string_lossy().contains(':')
}
/// Walk every component; never follow a link, reparse point or a path outside the selected root.
fn contained_path(root: &Path, rel: &Path) -> Result<Option<PathBuf>, String> {
    if !relative_path_is_safe(rel) {
        return Err("Небезопасный путь внутри папки сервера".into());
    }
    let mut path = root.to_path_buf();
    for component in rel.components() {
        if let Component::Normal(name) = component {
            path.push(name);
        }
        match fs::symlink_metadata(&path) {
            Ok(m) if is_reparse(&m) => return Err("Ссылки и junction не проверяются".into()),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("Не удалось прочитать метаданные: {e}")),
        }
    }
    let canonical = path.canonicalize().map_err(|e| e.to_string())?;
    if !canonical.starts_with(root) {
        return Err("Путь находится за пределами папки сервера".into());
    }
    Ok(Some(canonical))
}
fn read_small(root: &Path, rel: &str, limit: u64) -> Result<Option<Vec<u8>>, String> {
    let Some(path) = contained_path(root, Path::new(rel))? else {
        return Ok(None);
    };
    let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > limit {
        return Err(format!("Файл {rel} не является обычным небольшим файлом"));
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|e| e.to_string())?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(format!("Файл {rel} изменился или превышает ограничение"));
    }
    Ok(Some(bytes))
}
fn read_text(root: &Path, rel: &str) -> Result<Option<String>, String> {
    read_small(root, rel, SMALL_LIMIT)?
        .map(|b| String::from_utf8(b).map_err(|_| format!("Неизвестная кодировка {rel}")))
        .transpose()
}
fn parse_properties(text: &str) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', '!']) || line.ends_with('\\') {
            continue;
        }
        let Some(index) = line.find(['=', ':']) else {
            continue;
        };
        let key = line[..index].trim();
        let value = line[index + 1..].trim();
        if key.is_empty() {
            continue;
        }
        // No passwords or other unrelated values leave the inspection routine.
        if matches!(key, "server-port" | "level-name" | "server-ip" | "eula") {
            entries.insert(key.into(), value.into());
        }
    }
    entries
}
fn properties(root: &Path) -> Result<Option<BTreeMap<String, String>>, String> {
    Ok(read_text(root, "server.properties")?.map(|t| parse_properties(&t)))
}
fn eula_state(root: &Path) -> Result<Option<bool>, String> {
    let Some(text) = read_text(root, "eula.txt")? else {
        return Ok(None);
    };
    match parse_properties(&text).get("eula").map(String::as_str) {
        Some("true") => Ok(Some(true)),
        Some("false") => Ok(Some(false)),
        _ => Err("В eula.txt нет однозначного значения eula=true/false".into()),
    }
}
fn properties_port(properties: Option<&BTreeMap<String, String>>) -> Result<Option<u16>, String> {
    match properties.and_then(|m| m.get("server-port")) {
        None => Ok(None),
        Some(s) => s
            .parse::<u16>()
            .ok()
            .filter(|n| *n > 0)
            .map(Some)
            .ok_or_else(|| "server-port должен быть числом от 1 до 65535".into()),
    }
}
fn world_state(
    root: &Path,
    properties: Option<&BTreeMap<String, String>>,
) -> Result<(String, bool), String> {
    let name = properties
        .and_then(|m| m.get("level-name"))
        .map(String::as_str)
        .unwrap_or("world");
    let relative = Path::new(name);
    if !relative_path_is_safe(relative) || name.contains('\\') {
        return Err(
            "level-name указывает на абсолютный/небезопасный путь; мир не проверялся".into(),
        );
    }
    let present = contained_path(root, &relative.join("level.dat"))?.is_some_and(|p| p.is_file());
    Ok((name.into(), present))
}
fn java_major(version: &str) -> Option<u32> {
    let text = version.trim().trim_matches('"');
    let mut parts = text.split(|c: char| !c.is_ascii_digit());
    let first = parts.next()?.parse::<u32>().ok()?;
    let major = if first == 1 {
        parts.next()?.parse::<u32>().ok()?
    } else {
        first
    };
    (8..=100).contains(&major).then_some(major)
}
fn java_executable_metadata(path: &Path) -> Option<(String, u32)> {
    if !path.is_absolute()
        || !path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("java.exe") || n == "java")
    {
        return None;
    }
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    // JDK/JRE release metadata: never execute arbitrary java.exe or shell.
    let actual = fs::canonicalize(path).ok()?;
    let parent = actual.parent()?;
    if !parent.file_name()?.to_str()?.eq_ignore_ascii_case("bin") {
        return None;
    }
    let home = parent.parent()?;
    let release = home.join("release");
    let meta = fs::symlink_metadata(&release).ok()?;
    if !meta.is_file() || is_reparse(&meta) || meta.len() > SMALL_LIMIT {
        return None;
    }
    let mut contents = String::new();
    File::open(release)
        .ok()?
        .take(SMALL_LIMIT + 1)
        .read_to_string(&mut contents)
        .ok()?;
    if contents.len() as u64 > SMALL_LIMIT {
        return None;
    }
    let version = contents
        .lines()
        .find_map(|line| line.strip_prefix("JAVA_VERSION="))?;
    Some((path.to_string_lossy().into_owned(), java_major(version)?))
}
fn java_in_path() -> Option<PathBuf> {
    let executable = if cfg!(windows) { "java.exe" } else { "java" };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(executable))
        .find(|p| p.is_file())
}
pub(crate) fn inspect_java(selected: Option<&str>) -> (Option<String>, Option<u32>) {
    let path = selected
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .or_else(java_in_path);
    let Some(path) = path else {
        return (None, None);
    };
    if !path.is_absolute() || !path.is_file() {
        return (None, None);
    }
    let major = java_executable_metadata(&path).map(|(_, m)| m);
    (Some(path.to_string_lossy().into_owned()), major)
}
fn recommended_java(required: Option<u32>) -> Option<String> {
    let required = required?;
    let executable = if cfg!(windows) { "java.exe" } else { "java" };
    let mut candidates = Vec::new();
    if let Some(p) = java_in_path() {
        candidates.push(p);
    }
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        let home = PathBuf::from(home);
        if home.is_absolute() {
            candidates.push(home.join("bin").join(executable));
        }
    }
    #[cfg(windows)]
    if let Some(base) = std::env::var_os("ProgramFiles") {
        let base = PathBuf::from(base);
        for vendor in [
            "Java",
            "Eclipse Adoptium",
            "Microsoft",
            "Zulu",
            "BellSoft",
            "Amazon Corretto",
        ] {
            let root = base.join(vendor);
            if let Ok(entries) = fs::read_dir(root) {
                for entry in entries.flatten().take(32) {
                    if entry
                        .file_type()
                        .is_ok_and(|t| t.is_dir() && !t.is_symlink())
                    {
                        candidates.push(entry.path().join("bin").join(executable));
                    }
                }
            }
        }
    }
    candidates.iter().find_map(|p| {
        java_executable_metadata(p)
            .filter(|(_, major)| *major == required)
            .map(|(p, _)| p)
    })
}
fn mc_java(version: &str) -> Option<u32> {
    let parts: Vec<u32> = version
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<_, _>>()
        .ok()?;
    match (
        parts.first().copied(),
        parts.get(1).copied(),
        parts.get(2).copied().unwrap_or(0),
    ) {
        (Some(26), Some(1..), _) => Some(25),
        (Some(1), Some(21), _) => Some(21),
        (Some(1), Some(20), p) if p >= 5 => Some(21),
        (Some(1), Some(18..=20), _) => Some(17),
        (Some(1), Some(17), _) => Some(16),
        (Some(1), Some(7..=16), _) => Some(8),
        _ => None,
    }
}
fn sha256_regular(path: &Path) -> Result<String, String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_file() || is_reparse(&metadata) || metadata.len() > JAR_LIMIT {
        return Err("Не удалось безопасно проверить контрольную сумму файла".into());
    }
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Context::new(&SHA256);
    let mut buffer = [0; 64 * 1024];
    let mut bytes = 0u64;
    loop {
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        if bytes > JAR_LIMIT {
            return Err("Файл слишком большой".into());
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hex::encode(hasher.finish().as_ref()))
}
fn zip_entry(zip: &mut zip::ZipArchive<File>, entry: &str, limit: u64) -> Option<Vec<u8>> {
    let item = zip.by_name(entry).ok()?;
    if item.size() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    item.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}
fn regular_jar_zip(path: &Path) -> Result<zip::ZipArchive<File>, String> {
    let m = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !m.is_file() || is_reparse(&m) || m.len() > JAR_LIMIT || m.len() == 0 {
        return Err("JAR не является обычным файлом или слишком большой".into());
    }
    let zip = zip::ZipArchive::new(File::open(path).map_err(|e| e.to_string())?)
        .map_err(|_| "Некорректная структура JAR".to_string())?;
    if zip.len() > 100_000 {
        return Err("Слишком много записей в JAR".into());
    }
    Ok(zip)
}
fn numeric_mc(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.split('.')
            .all(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
}
fn inferred_version(filename: &str) -> Option<String> {
    let lowercase = filename.to_ascii_lowercase();
    let stem = lowercase.strip_suffix(".jar")?;
    for prefix in [
        "vanilla-",
        "minecraft_server.",
        "minecraft-server-",
        "paper-",
        "purpur-",
        "fabric-",
        "fabric-server-mc.",
        "spigot-",
        "forge-",
    ] {
        if let Some(rest) = stem.strip_prefix(prefix) {
            let first = rest.split('-').next()?;
            if numeric_mc(first) {
                return Some(first.into());
            }
        }
    }
    None
}
#[derive(Debug)]
struct JarInfo {
    provider: Option<CoreProvider>,
    minecraft_version: Option<String>,
    loader_version: Option<String>,
    minimum_java: Option<u32>,
    confidence: String,
    reason: String,
}
fn inspect_jar(path: &Path) -> Result<JarInfo, String> {
    let mut zip = regular_jar_zip(path)?;
    let manifest = zip_entry(&mut zip, "META-INF/MANIFEST.MF", SMALL_LIMIT)
        .ok_or_else(|| "В JAR отсутствует манифест".to_string())?;
    let manifest = String::from_utf8_lossy(&manifest);
    let main = manifest
        .lines()
        .find_map(|line| line.strip_prefix("Main-Class:").map(str::trim))
        .ok_or_else(|| "JAR без точки запуска".to_string())?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let is_purpur = name.to_ascii_lowercase().starts_with("purpur-");
    let provider = match main {
        "net.minecraft.bundler.Main"
        | "net.minecraft.server.Main"
        | "net.minecraft.server.MinecraftServer" => Some(CoreProvider::Vanilla),
        "io.papermc.paperclip.Main"
        | "io.papermc.paperclip.Paperclip"
        | "com.destroystokyo.paperclip.Paperclip" => Some(if is_purpur {
            CoreProvider::Purpur
        } else {
            CoreProvider::Paper
        }),
        "net.fabricmc.installer.ServerLauncher"
        | "net.fabricmc.loader.impl.launch.server.FabricServerLauncher"
        | "net.fabricmc.loader.launch.server.FabricServerLauncher" => Some(CoreProvider::Fabric),
        "org.bukkit.craftbukkit.Main"
        | "org.quiltmc.loader.impl.launch.server.QuiltServerLauncher" => None,
        "net.minecraftforge.installer.SimpleInstaller"
        | "net.neoforged.installer.SimpleInstaller" => {
            return Err("Это установщик Forge/NeoForge, а не серверный JAR".into())
        }
        _ => {
            return Err(
                "Точка запуска неизвестна: файл не предлагается для автоматического импорта".into(),
            )
        }
    };
    let metadata_version = zip_entry(&mut zip, "version.json", SMALL_LIMIT)
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| {
            v.get("id")
                .and_then(Value::as_str)
                .filter(|s| numeric_mc(s))
                .map(str::to_string)
        })
        .or_else(|| {
            zip_entry(&mut zip, "META-INF/versions.list", SMALL_LIMIT).and_then(|b| {
                let text = String::from_utf8(b).ok()?;
                let mut rows = text
                    .lines()
                    .filter_map(|line| line.split('\t').nth(1))
                    .filter(|s| numeric_mc(s));
                let first = rows.next()?.to_string();
                rows.next().is_none().then_some(first)
            })
        });
    let filename_version = inferred_version(name);
    let version = metadata_version.clone().or(filename_version);
    let loader_version = if provider == Some(CoreProvider::Fabric) {
        manifest
            .lines()
            .find_map(|line| line.strip_prefix("Fabric-Loader-Version:").map(str::trim))
            .filter(|s| s.len() <= 64)
            .map(str::to_string)
    } else {
        None
    };
    // The launcher class can target an older Java than the game. It is a lower bound only.
    let main_entry = format!("{}.class", main.replace('.', "/"));
    let class_bytes = zip_entry(&mut zip, &main_entry, 1024 * 1024)
        .ok_or_else(|| "В JAR отсутствует распознанный класс запуска".to_string())?;
    if class_bytes.len() < 8 || class_bytes[..4] != [0xca, 0xfe, 0xba, 0xbe] {
        return Err("Класс запуска JAR повреждён".into());
    }
    let class_java = Some(class_bytes).and_then(|bytes| {
        if bytes.len() >= 8 && bytes[..4] == [0xca, 0xfe, 0xba, 0xbe] {
            let major = u16::from_be_bytes([bytes[6], bytes[7]]) as u32;
            (52..=100).contains(&major).then_some(major - 44)
        } else {
            None
        }
    });
    let minimum_java = match (version.as_deref().and_then(mc_java), class_java) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    let confidence = if metadata_version.is_some() {
        "high"
    } else {
        "medium"
    }
    .into();
    let reason=if metadata_version.is_some(){"Известная точка запуска и версия из метаданных JAR (подлинность издателя не подтверждена)."}
        else{"Известная серверная точка запуска. Версия может быть выведена из имени файла; подлинность издателя не проверена."}.into();
    Ok(JarInfo {
        provider,
        minecraft_version: version,
        loader_version,
        minimum_java,
        confidence,
        reason,
    })
}

#[cfg(windows)]
fn tcp_listener_owners(port: u16) -> Result<Vec<u32>, String> {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    fn table(family: u32) -> Result<(Vec<u32>, usize), String> {
        for _ in 0..3 {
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
            if status != ERROR_INSUFFICIENT_BUFFER || !(4..=16 * 1024 * 1024).contains(&size) {
                return Err("Windows не вернула таблицу TCP".into());
            }
            let mut buffer = vec![0u32; (size as usize).div_ceil(4)];
            let status = unsafe {
                GetExtendedTcpTable(
                    buffer.as_mut_ptr().cast(),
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
            if status != NO_ERROR || size < 4 || size as usize > buffer.len() * 4 {
                return Err("Windows не вернула таблицу TCP".into());
            }
            return Ok((buffer, size as usize));
        }
        Err("Таблица TCP изменилась во время проверки".into())
    }
    let (a, alen) = table(AF_INET as u32)?;
    let (b, blen) = table(AF_INET6 as u32)?;
    let count4 = a[0] as usize;
    let count6 = b[0] as usize;
    if 4usize.saturating_add(count4.saturating_mul(std::mem::size_of::<MIB_TCPROW_OWNER_PID>()))
        > alen
        || 4usize
            .saturating_add(count6.saturating_mul(std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>()))
            > blen
    {
        return Err("Некорректный размер таблицы TCP".into());
    }
    let mut owners = Vec::new();
    // Table bytes have DWORD alignment, one DWORD count followed by C rows; validate bounds above.
    unsafe {
        for row in
            std::slice::from_raw_parts(a.as_ptr().add(1).cast::<MIB_TCPROW_OWNER_PID>(), count4)
        {
            if row.dwState == 2 && u16::from_be(row.dwLocalPort as u16) == port {
                owners.push(row.dwOwningPid);
            }
        }
        for row in
            std::slice::from_raw_parts(b.as_ptr().add(1).cast::<MIB_TCP6ROW_OWNER_PID>(), count6)
        {
            if row.dwState == 2 && u16::from_be(row.dwLocalPort as u16) == port {
                owners.push(row.dwOwningPid);
            }
        }
    }
    owners.sort_unstable();
    owners.dedup();
    Ok(owners)
}
#[cfg(not(windows))]
fn tcp_listener_owners(_port: u16) -> Result<Vec<u32>, String> {
    Err("Проверка владельцев TCP доступна в Windows".into())
}
fn belongs_to_process(pid: u32, root_pid: u32) -> bool {
    if pid == root_pid {
        return true;
    }
    use sysinfo::{Pid, ProcessesToUpdate};
    let mut system = System::new();
    let mut current = Pid::from_u32(pid);
    let mut visited = Vec::new();
    for _ in 0..8 {
        if current.as_u32() == root_pid {
            return true;
        }
        if visited.contains(&current) {
            return false;
        }
        visited.push(current);
        system.refresh_processes(ProcessesToUpdate::Some(&[current]), true);
        let Some(parent) = system.process(current).and_then(|process| process.parent()) else {
            return false;
        };
        current = parent;
    }
    false
}
fn owner_class(owners: &[u32], own_pid: Option<u32>) -> CheckStatus {
    if owners.is_empty()
        || own_pid.is_some_and(|p| owners.iter().all(|owner| belongs_to_process(*owner, p)))
    {
        CheckStatus::Ok
    } else {
        CheckStatus::Warn
    }
}
fn port_check(port: u16, own_pid: Option<u32>) -> DoctorCheck {
    if port == 0 {
        return check(
            "port",
            "Порт TCP",
            CheckStatus::Error,
            "Порт 0 недопустим",
            Some("Укажите порт от 1 до 65535"),
        );
    }
    match tcp_listener_owners(port){
        Ok(owners) if owners.is_empty()=>check("port","Порт TCP",CheckStatus::Ok,format!("На порту {port} сейчас нет TCP-слушателя. Это не гарантирует возможность старта или внешний доступ."),None),
        Ok(owners) if owner_class(&owners,own_pid)==CheckStatus::Ok=>check("port","Порт TCP",CheckStatus::Ok,format!("Порт {port} уже слушает этот сервер"),None),
        Ok(owners)=>check("port","Порт TCP",CheckStatus::Warn,format!("Порт {port} занят другим слушателем (PID: {}). Возможен конфликт при запуске.",owners.iter().map(u32::to_string).collect::<Vec<_>>().join(", ")),Some("Выберите свободный порт или проверьте владельца в диспетчере задач; ничего не останавливаем автоматически")),
        Err(e)=>check("port","Порт TCP",CheckStatus::Warn,e,Some("Повторите проверку позже; порт не тестировался привязкой")),
    }
}
#[cfg(windows)]
fn available_disk(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free = 0u64;
    let rc = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (rc != 0).then_some(free)
}
#[cfg(not(windows))]
fn available_disk(_: &Path) -> Option<u64> {
    None
}
fn disk_check(root: &Path) -> DoctorCheck {
    match available_disk(root) {
        Some(bytes) => {
            let status = if bytes < 512 * 1024 * 1024 {
                CheckStatus::Error
            } else if bytes < 2 * 1024 * 1024 * 1024 {
                CheckStatus::Warn
            } else {
                CheckStatus::Ok
            };
            check(
                "disk",
                "Место на диске",
                status,
                format!(
                    "Доступно {:.1} ГБ. Мир, моды и резервные копии увеличивают требования.",
                    bytes as f64 / 1073741824.0
                ),
                (status != CheckStatus::Ok)
                    .then_some("Освободите место или перенесите сервер в другую папку вручную"),
            )
        }
        None => check(
            "disk",
            "Место на диске",
            CheckStatus::Warn,
            "Не удалось измерить свободное место в выбранной папке",
            Some("Проверьте диск в проводнике"),
        ),
    }
}
fn memory_values() -> (u64, u64) {
    let mut system = System::new();
    system.refresh_memory();
    (
        system.total_memory() / 1048576,
        system.available_memory() / 1048576,
    )
}
fn memory_check(
    xms: u32,
    xmx: u32,
    own_pid: Option<u32>,
    total: u64,
    available: u64,
) -> DoctorCheck {
    let detail = format!(
        "Настроено {}–{} МБ; установлено {} МБ, сейчас доступно {} МБ.",
        xms, xmx, total, available
    );
    if xms < 256 || xmx < xms || (total > 0 && xmx as u64 > total) {
        return check("ram","Оперативная память",CheckStatus::Error,detail,Some("Укажите Xms не меньше 256 МБ, Xmx не меньше Xms и меньше объёма установленной памяти"));
    }
    if total == 0 {
        return check(
            "ram",
            "Оперативная память",
            CheckStatus::Warn,
            detail,
            Some("Не удалось измерить память Windows"),
        );
    }
    if xmx as u64 > total.saturating_mul(3) / 4
        || own_pid.is_none() && available < (xms as u64).saturating_add(512)
    {
        return check(
            "ram",
            "Оперативная память",
            CheckStatus::Warn,
            detail,
            Some("Оставьте запас для Windows, Java и других приложений"),
        );
    }
    check("ram", "Оперативная память", CheckStatus::Ok, detail, None)
}
fn memory_hint(total: u64, available: u64, mod_count: usize) -> (u32, u32) {
    let target = if mod_count >= 100 {
        6144
    } else if mod_count >= 20 {
        4096
    } else {
        2048
    };
    let budget = if total == 0 {
        2048
    } else {
        (total / 2).min(available.saturating_sub(1024).max(512))
    };
    let xmx = (target as u64).min(budget).max(512) as u32;
    (xmx.min(1024), xmx)
}
fn eula_check(root: &Path) -> DoctorCheck {
    match eula_state(root) {
        Ok(Some(true)) => check(
            "eula",
            "Minecraft EULA",
            CheckStatus::Ok,
            "eula.txt содержит eula=true",
            None,
        ),
        Ok(Some(false)) => check(
            "eula",
            "Minecraft EULA",
            CheckStatus::Error,
            "eula.txt содержит eula=false",
            Some("Прочитайте Minecraft EULA и подтвердите условия вручную перед запуском"),
        ),
        Ok(None) => check(
            "eula",
            "Minecraft EULA",
            CheckStatus::Warn,
            "eula.txt ещё не создан",
            Some("При первом создании сервера потребуется ваше согласие с EULA"),
        ),
        Err(e) => check(
            "eula",
            "Minecraft EULA",
            CheckStatus::Warn,
            e,
            Some("Проверьте файл вручную; он не изменён"),
        ),
    }
}
fn world_check(root: &Path, properties: Option<&BTreeMap<String, String>>) -> DoctorCheck {
    match world_state(root,properties){
        Ok((name,true))=>check("world","Мир",CheckStatus::Ok,format!("Обнаружен {name}/level.dat. Содержимое мира не изменялось."),None),
        Ok((name,false))=>check("world","Мир",CheckStatus::Warn,format!("В папке {name} ещё нет level.dat."),Some("Новый мир создаётся при первом запуске; если это существующий сервер, проверьте level-name")),
        Err(e)=>check("world","Мир",CheckStatus::Warn,e,Some("Проверьте level-name в server.properties")),
    }
}
fn java_check(selected: Option<&str>, required: Option<u32>, exact_managed: bool) -> DoctorCheck {
    let (path, actual) = inspect_java(selected);
    let Some(path) = path else {
        return check(
            "java",
            "Java",
            CheckStatus::Error,
            "Не найден выбранный java.exe и Java в PATH",
            Some("Укажите папку установленного JDK в настройках сервера"),
        );
    };
    match (actual,required){
        (Some(actual),Some(need)) if actual<need=>check("java","Java",CheckStatus::Error,format!("Установлена Java {actual}, для ядра нужна или рекомендуется Java {need}. {path}"),Some("Выберите совместимую Java в настройках сервера. Не обновляем её автоматически")),
        (Some(actual),Some(need)) if actual>need=>check("java","Java",if exact_managed{CheckStatus::Error}else{CheckStatus::Warn},format!("Java {actual}, ядро рассчитано на Java {need}. Более высокая версия не всегда совместима."),Some("Предпочтительно выбрать указанную ядром версию Java")),
        (Some(actual),Some(_))=>check("java","Java",CheckStatus::Ok,format!("Java {actual}. Версия из локального release-файла, executable не запускался."),None),
        (Some(actual),None)=>check("java","Java",CheckStatus::Warn,format!("Java {actual} найдена; требования ядра неизвестны."),Some("Уточните версию Minecraft/ядра")),
        (None,required)=>check("java","Java",CheckStatus::Warn,format!("Файл Java найден: {path}. Точную версию без выполнения определить не удалось{}.",required.map(|v|format!("; ожидается Java {v}")).unwrap_or_default()),Some("Выберите проверенную установку JDK и укажите её версию")),
    }
}
fn list_mod_jars(root: &Path, folder: &str) -> Result<(Vec<PathBuf>, bool), String> {
    let Some(path) = contained_path(root, Path::new(folder))? else {
        return Ok((Vec::new(), false));
    };
    if !path.is_dir() {
        return Err(format!("{folder} не является папкой"));
    }
    let mut result = Vec::new();
    let mut capped = false;
    for (index, entry) in fs::read_dir(path).map_err(|e| e.to_string())?.enumerate() {
        if index >= MOD_SCAN_LIMIT.saturating_mul(4) {
            capped = true;
            break;
        }
        let e = entry.map_err(|e| e.to_string())?;
        let m = fs::symlink_metadata(e.path()).map_err(|e| e.to_string())?;
        if !is_reparse(&m)
            && m.is_file()
            && e.path()
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("jar"))
        {
            if result.len() >= MOD_SCAN_LIMIT {
                capped = true;
                break;
            }
            result.push(e.path());
        }
    }
    Ok((result, capped))
}
fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    if !numeric_mc(a) || !numeric_mc(b) {
        return None;
    }
    let mut a: Vec<u32> = a
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<_, _>>()
        .ok()?;
    let mut b: Vec<u32> = b
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<_, _>>()
        .ok()?;
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    Some(a.cmp(&b))
}
fn minecraft_constraint(s: &str, mc: &str) -> Option<bool> {
    let s = s.trim();
    if numeric_mc(s) {
        return compare_versions(mc, s).map(|o| o.is_eq());
    }
    if s.starts_with('[') || s.starts_with('(') {
        let end = s.chars().last()?;
        if !matches!(end, ']' | ')') {
            return None;
        }
        let inner = &s[1..s.len() - 1];
        if let Some((lower, upper)) = inner.split_once(',') {
            let lower = lower.trim();
            let upper = upper.trim();
            let lower_ok = if lower.is_empty() {
                true
            } else {
                let c = compare_versions(mc, lower)?;
                c.is_gt() || s.starts_with('[') && c.is_eq()
            };
            let upper_ok = if upper.is_empty() {
                true
            } else {
                let c = compare_versions(mc, upper)?;
                c.is_lt() || end == ']' && c.is_eq()
            };
            return Some(lower_ok && upper_ok);
        }
        if s.starts_with('[') && end == ']' && numeric_mc(inner) {
            return compare_versions(mc, inner).map(|o| o.is_eq());
        }
        return None;
    }
    for (prefix, op) in [(">=", 0), ("<=", 1), (">", 2), ("<", 3), ("=", 4)] {
        if let Some(v) = s.strip_prefix(prefix) {
            return compare_versions(mc, v.trim()).map(|o| match op {
                0 => !o.is_lt(),
                1 => !o.is_gt(),
                2 => o.is_gt(),
                3 => o.is_lt(),
                _ => o.is_eq(),
            });
        }
    }
    None
}
fn fabric_mc_constraint(v: &Value, mc: &str) -> Option<bool> {
    if let Some(s) = v.as_str() {
        let mut tokens = s.split_whitespace().peekable();
        tokens.peek()?;
        let mut known = true;
        for token in tokens {
            match minecraft_constraint(token, mc) {
                Some(false) => return Some(false),
                Some(true) => {}
                None => known = false,
            }
        }
        known.then_some(true)
    } else if let Some(a) = v.as_array() {
        let mut all_known = !a.is_empty();
        for v in a {
            match fabric_mc_constraint(v, mc) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => all_known = false,
            }
        }
        all_known.then_some(false)
    } else {
        None
    }
}
fn quoted_toml_value(line: &str, key: &str) -> Option<String> {
    let (k, v) = line.split_once('=')?;
    if k.trim() != key {
        return None;
    }
    let v = v.trim();
    let quote = v.chars().next()?;
    if !matches!(quote, '"' | '\'') {
        return None;
    }
    let part = v[1..].split(quote).next()?;
    if part.contains('\\') {
        return None;
    }
    Some(part.into())
}
fn forge_mc_constraint(text: &str, mc: &str) -> Option<bool> {
    let mut dependency = false;
    let mut mod_id = None;
    let mut range = None;
    let mut restrictions = Vec::new();
    for line in text.lines().chain(std::iter::once("[end]")) {
        let line = line.trim();
        if line.starts_with('[') {
            if dependency && mod_id.as_deref() == Some("minecraft") {
                restrictions.push(
                    range
                        .take()
                        .and_then(|r: String| minecraft_constraint(&r, mc)),
                );
            }
            dependency = line.starts_with("[[dependencies.");
            mod_id = None;
            range = None;
        } else if dependency {
            if let Some(id) = quoted_toml_value(line, "modId") {
                mod_id = Some(id);
            }
            if let Some(value) = quoted_toml_value(line, "versionRange") {
                range = Some(value);
            }
        }
    }
    if restrictions.contains(&Some(false)) {
        Some(false)
    } else if !restrictions.is_empty() && restrictions.iter().all(|x| *x == Some(true)) {
        Some(true)
    } else {
        None
    }
}
fn mods_check(root: &Path, provider: Option<CoreProvider>, version: Option<&str>) -> DoctorCheck {
    let (jars, capped) = match list_mod_jars(root, "mods") {
        Ok(v) => v,
        Err(e) => {
            return check(
                "mods",
                "Совместимость модов",
                CheckStatus::Warn,
                e,
                Some("Папка mods не проверялась"),
            )
        }
    };
    if jars.is_empty() {
        return check(
            "mods",
            "Совместимость модов",
            CheckStatus::Ok,
            "Активных JAR в папке mods не найдено",
            None,
        );
    }
    let mut conflicts = Vec::new();
    let mut unknown = 0usize;
    let mut checked = 0usize;
    for path in &jars {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let Ok(mut zip) = regular_jar_zip(path) else {
            unknown += 1;
            continue;
        };
        let fabric = zip_entry(&mut zip, "fabric.mod.json", SMALL_LIMIT)
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let forge = zip_entry(&mut zip, "META-INF/mods.toml", SMALL_LIMIT)
            .and_then(|b| String::from_utf8(b).ok());
        let neo = zip_entry(&mut zip, "META-INF/neoforge.mods.toml", SMALL_LIMIT)
            .and_then(|b| String::from_utf8(b).ok());
        let quilt = zip_entry(&mut zip, "quilt.mod.json", SMALL_LIMIT).is_some();
        let known = fabric.is_some() || forge.is_some() || neo.is_some() || quilt;
        if !known {
            unknown += 1;
            continue;
        }
        checked += 1;
        let wrong_loader = match provider {
            Some(CoreProvider::Fabric) => {
                fabric.is_none() && (forge.is_some() || neo.is_some() || quilt)
            }
            Some(CoreProvider::Forge) => {
                forge.is_none() && (fabric.is_some() || neo.is_some() || quilt)
            }
            Some(CoreProvider::NeoForge) => {
                neo.is_none() && forge.is_none() && (fabric.is_some() || quilt)
            }
            Some(CoreProvider::Vanilla | CoreProvider::Paper | CoreProvider::Purpur) => true,
            None => false,
        };
        let wrong_side = provider == Some(CoreProvider::Fabric)
            && fabric
                .as_ref()
                .and_then(|v| v.get("environment"))
                .and_then(Value::as_str)
                == Some("client");
        let matches_version = version.and_then(|mc| match provider {
            Some(CoreProvider::Fabric) => fabric
                .as_ref()
                .and_then(|v| v.get("depends"))
                .and_then(|v| v.get("minecraft"))
                .and_then(|v| fabric_mc_constraint(v, mc)),
            Some(CoreProvider::Forge) => forge.as_ref().and_then(|s| forge_mc_constraint(s, mc)),
            Some(CoreProvider::NeoForge) => neo
                .as_ref()
                .or(forge.as_ref())
                .and_then(|s| forge_mc_constraint(s, mc)),
            _ => None,
        });
        if wrong_loader || wrong_side || matches_version == Some(false) {
            if conflicts.len() < 6 {
                conflicts.push(name);
            }
        } else if matches_version.is_none() {
            unknown += 1;
        }
    }
    if !conflicts.is_empty() {
        return check("mods","Совместимость модов",CheckStatus::Warn,format!("Возможные несовместимости: {}. Проверено метаданных: {checked}; часть диапазонов или зависимостей могла быть неизвестна.",conflicts.join(", ")),Some("Проверьте сторону server, загрузчик и диапазоны версий этих модов; ничего не удалено"));
    }
    let incomplete = capped || unknown > 0 || provider.is_none() || version.is_none();
    check("mods","Совместимость модов",if incomplete{CheckStatus::Warn}else{CheckStatus::Ok},
        format!("Просмотрено {} JAR, распознано {checked}; неопределённые требования: {unknown}{}. Это проверка метаданных, не запуск и не гарантия совместимости.",jars.len(),if capped{" (лимит сканирования)"}else{""}),
        incomplete.then_some("Уточните недостающие зависимости и загрузчик по описанию модпака"))
}
fn pack_marker_check(
    root: &Path,
    provider: Option<CoreProvider>,
    version: Option<&str>,
    loader: Option<&str>,
) -> Option<DoctorCheck> {
    let bytes = match read_small(root, ".serverdock-modpack.json", SMALL_LIMIT) {
        Ok(Some(b)) => b,
        Ok(None) => return None,
        Err(e) => {
            return Some(check(
                "pack",
                "Модпак",
                CheckStatus::Warn,
                e,
                Some("Проверьте метаданные модпака"),
            ))
        }
    };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
        return Some(check(
            "pack",
            "Модпак",
            CheckStatus::Warn,
            "Не удалось прочитать метаданные модпака",
            Some("Проверьте файл подготовки"),
        ));
    };
    let expected_mc = v["minecraftVersion"].as_str();
    let expected_loader = v["loader"].as_str();
    let expected_build = v["loaderVersion"].as_str();
    let name = match provider {
        Some(CoreProvider::Vanilla) => Some("vanilla"),
        Some(CoreProvider::Paper) => Some("paper"),
        Some(CoreProvider::Purpur) => Some("purpur"),
        Some(CoreProvider::Fabric) => Some("fabric"),
        Some(CoreProvider::Forge) => Some("forge"),
        Some(CoreProvider::NeoForge) => Some("neoforge"),
        None => None,
    };
    let mismatch = matches!((name,expected_loader),(Some(a),Some(b))if a!=b)
        || matches!((version,expected_mc),(Some(a),Some(b))if a!=b)
        || matches!((loader,expected_build),(Some(a),Some(b))if a!=b);
    let exact = !mismatch
        && name.is_some()
        && name == expected_loader
        && version.is_some()
        && version == expected_mc
        && (expected_build.is_none() || loader == expected_build && loader.is_some());
    Some(check(
        "pack",
        "Модпак",
        if mismatch {
            CheckStatus::Error
        } else if exact {
            CheckStatus::Ok
        } else {
            CheckStatus::Warn
        },
        format!(
            "Требуется Minecraft {}, загрузчик {} {}.",
            expected_mc.unwrap_or("неизвестно"),
            expected_loader.unwrap_or("неизвестно"),
            expected_build.unwrap_or("")
        ),
        (!exact).then_some("Выберите ровно ядро и версию загрузчика, заданные модпаком"),
    ))
}

fn diagnose(profile: &ServerProfile, pid: Option<u32>) -> DoctorReport {
    let mut checks = Vec::new();
    let root = match safe_root(Path::new(&profile.working_dir)) {
        Ok(root) => {
            checks.push(check(
                "folder",
                "Рабочая папка",
                CheckStatus::Ok,
                "Обычная доступная папка, ссылки не используются",
                None,
            ));
            Some(root)
        }
        Err(e) => {
            checks.push(check(
                "folder",
                "Рабочая папка",
                CheckStatus::Error,
                e,
                Some("Укажите существующую папку сервера"),
            ));
            None
        }
    };
    let exe = Path::new(&profile.executable_path);
    let mut provider = None;
    let mut version: Option<String> = None;
    let mut loader: Option<String> = None;
    let mut required: Option<u32> = None;
    if let Some(meta) = profile.core_metadata.as_ref() {
        provider = Some(meta.provider);
        version = Some(meta.minecraft_version.clone());
        required = meta.minimum_java;
        if matches!(
            meta.provider,
            CoreProvider::Fabric | CoreProvider::Forge | CoreProvider::NeoForge
        ) {
            loader = Some(meta.build_id.clone());
        }
    }
    let file_ok = exe.is_absolute()
        && fs::symlink_metadata(exe).is_ok_and(|m| m.is_file() && !is_reparse(&m));
    if !file_ok {
        checks.push(check(
            "executable",
            "Файл запуска",
            CheckStatus::Error,
            "Файл запуска отсутствует или является ссылкой",
            Some("Выберите корректный файл или восстановите ядро вручную"),
        ));
    } else if profile.server_type == ServerType::Minecraft {
        match profile.launch_mode {
            LaunchMode::ForgeArgs => {
                if let Some(mode) = profile.forge_launch.as_ref() {
                    provider = Some(mode.provider);
                    version = Some(mode.minecraft_version.clone());
                    loader = Some(mode.build_id.clone());
                    required = Some(mode.minimum_java);
                    match crate::process_manager::validate_launch_selection(&profile.server_type,Path::new(&profile.working_dir),exe,profile.launch_mode,Some(mode)){
                        Ok(())=>checks.push(check("executable","Ядро Forge/NeoForge",CheckStatus::Ok,format!("{} · {}, аргументы установки совпадают с сохранённой контрольной суммой.",mode.minecraft_version,mode.build_id),None)),
                        Err(e)=>checks.push(check("executable","Ядро Forge/NeoForge",CheckStatus::Error,e,Some("Восстановите управляемую установку ядра; скрипты не запускаются"))),
                    }
                } else {
                    checks.push(check(
                        "executable",
                        "Ядро Forge/NeoForge",
                        CheckStatus::Error,
                        "Отсутствует проверенный дескриптор установки",
                        Some("Используйте установщик в мастере ядра"),
                    ));
                }
            }
            LaunchMode::Jar => {
                match inspect_jar(exe) {
                    Ok(info) => {
                        if provider.is_none() {
                            provider = info.provider;
                        }
                        if version.is_none() {
                            version = info.minecraft_version.clone();
                        }
                        if loader.is_none() {
                            loader = info.loader_version.clone();
                        }
                        if required.is_none() {
                            required = info.minimum_java;
                        }
                        checks.push(check(
                            "executable",
                            "Серверный JAR",
                            CheckStatus::Ok,
                            info.reason,
                            None,
                        ));
                    }
                    Err(e) => {
                        let status = if e.contains("установщик") {
                            CheckStatus::Error
                        } else {
                            CheckStatus::Warn
                        };
                        checks.push(check("executable","Серверный JAR",status,e,Some("Убедитесь, что выбран именно серверный JAR, а не установщик или мод")));
                    }
                }
                if let Some(meta) = profile.core_metadata.as_ref() {
                    match sha256_regular(exe){
                        Ok(sha) if sha.eq_ignore_ascii_case(&meta.sha256)=>checks.push(check("core_hash","Контрольная сумма ядра",CheckStatus::Ok,"Файл совпадает с сохранённой при загрузке SHA-256",None)),
                        Ok(_)=>checks.push(check("core_hash","Контрольная сумма ядра",CheckStatus::Error,"Содержимое JAR изменилось после загрузки",Some("Проверьте, не заменён ли файл; импортируйте обновлённое ядро после проверок"))),
                        Err(e)=>checks.push(check("core_hash","Контрольная сумма ядра",CheckStatus::Warn,e,Some("Контрольная сумма не подтверждена"))),
                    }
                }
            }
        }
        checks.push(java_check(
            profile.java_path.as_deref(),
            required,
            profile.core_metadata.is_some() || profile.forge_launch.is_some(),
        ));
    } else {
        checks.push(check(
            "executable",
            "Файл запуска",
            CheckStatus::Ok,
            "Файл существует. Пользовательский EXE/скрипт не запускался и не читался.",
            None,
        ));
    }
    let (total, available) = memory_values();
    if profile.server_type == ServerType::Minecraft {
        checks.push(memory_check(
            profile.xms_mb,
            profile.xmx_mb,
            pid,
            total,
            available,
        ));
    } else {
        checks.push(check("ram","Оперативная память",if total>0{CheckStatus::Ok}else{CheckStatus::Warn},format!("Установлено {total} МБ, доступно {available} МБ. Для пользовательского процесса лимиты Java не применяются."),None));
    }
    checks.push(port_check(profile.port, pid));
    if let Some(root) = root.as_ref() {
        checks.push(disk_check(root));
        if profile.server_type == ServerType::Minecraft {
            let properties = match properties(root) {
                Ok(p) => p,
                Err(e) => {
                    checks.push(check(
                        "properties",
                        "server.properties",
                        CheckStatus::Warn,
                        e,
                        Some("Проверьте конфигурацию"),
                    ));
                    None
                }
            };
            match properties_port(properties.as_ref()) {
                Ok(Some(p)) if p != profile.port => {
                    checks.push(check(
                        "port_config",
                        "Порт в конфигурации",
                        CheckStatus::Warn,
                        format!(
                            "В профиле порт {}, в server.properties — {p}.",
                            profile.port
                        ),
                        Some("Согласуйте порт профиля с server.properties"),
                    ));
                    // If the actual properties port differs, check it independently (do not guess which one the server uses).
                    let mut secondary = port_check(p, pid);
                    secondary.id = "port_actual".into();
                    secondary.title = "TCP-порт из server.properties".into();
                    checks.push(secondary);
                }
                Ok(Some(_)) => checks.push(check(
                    "port_config",
                    "Порт в конфигурации",
                    CheckStatus::Ok,
                    "server-port совпадает с профилем",
                    None,
                )),
                Err(e) => checks.push(check(
                    "port_config",
                    "Порт в конфигурации",
                    CheckStatus::Error,
                    e,
                    Some("Исправьте server-port в конфигурации"),
                )),
                _ => {}
            }
            checks.push(eula_check(root));
            checks.push(world_check(root, properties.as_ref()));
            if let Some(result) =
                pack_marker_check(root, provider, version.as_deref(), loader.as_deref())
            {
                checks.push(result);
            }
            checks.push(mods_check(root, provider, version.as_deref()));
        }
    }
    DoctorReport {
        server_id: profile.id.clone(),
        checked_at: chrono::Local::now().to_rfc3339(),
        checks,
    }
}
#[tauri::command]
pub async fn scan_server_doctor(
    state: State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<DoctorReport, String> {
    let profile = state
        .servers
        .read()
        .await
        .iter()
        .find(|p| p.id == server_id)
        .cloned()
        .ok_or_else(|| "Сервер не найден".to_string())?;
    let pid = state.processes.read().await.get(&server_id).map(|p| p.pid);
    tokio::task::spawn_blocking(move || diagnose(&profile, pid))
        .await
        .map_err(|e| format!("Диагностика прервана: {e}"))
}

fn direct_pack_receipt(root: &Path) -> Result<Option<(String, CoreMetadata)>, String> {
    let Some(bytes) = read_small(root, ".serverdock-modpack.json", SMALL_LIMIT)? else {
        return Ok(None);
    };
    let marker: Value =
        serde_json::from_slice(&bytes).map_err(|_| "Некорректная квитанция модпака".to_string())?;
    let Some(core) = marker.get("core").filter(|c| !c.is_null()) else {
        return Ok(None);
    };
    // Forge arguments are independently validated by its managed receipt.
    if core["launchMode"].as_str() != Some("jar") {
        return Ok(None);
    }
    let mut metadata: CoreMetadata = serde_json::from_value(core.clone())
        .map_err(|_| "Некорректная квитанция ядра".to_string())?;
    let loader = match metadata.provider {
        CoreProvider::Vanilla => "vanilla",
        CoreProvider::Fabric => "fabric",
        CoreProvider::Paper => "paper",
        CoreProvider::Purpur => "purpur",
        _ => return Err("Неожиданный тип JAR в квитанции".into()),
    };
    let expected_mc = marker["minecraftVersion"].as_str();
    let expected_loader = marker["loader"].as_str();
    let expected_build = marker["loaderVersion"].as_str().or(expected_mc);
    if expected_mc != Some(metadata.minecraft_version.as_str())
        || expected_loader != Some(loader)
        || expected_build != Some(metadata.build_id.as_str())
        || !numeric_mc(&metadata.minecraft_version)
        || metadata.sha256.len() != 64
        || !metadata.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        || metadata
            .minimum_java
            .is_some_and(|java| !(8..=100).contains(&java))
    {
        return Err("Квитанция ядра не совпадает с закреплёнными требованиями модпака".into());
    }
    // Marker may name an old absolute root after a user moved the folder. Never open
    // that external path; only consider its filename under the selected folder.
    let old = core["executablePath"]
        .as_str()
        .ok_or_else(|| "В квитанции нет пути ядра".to_string())?;
    let filename = Path::new(old)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| relative_path_is_safe(Path::new(s)) && s.to_ascii_lowercase().ends_with(".jar"))
        .ok_or_else(|| "Некорректное имя JAR в квитанции".to_string())?;
    metadata.verification = "local-pack-receipt".into();
    Ok(Some((filename.into(), metadata)))
}

fn import_candidates(
    root: &Path,
    ordinary_root: &Path,
) -> (Vec<ImportCoreCandidate>, Vec<DoctorCheck>) {
    let mut candidates = Vec::new();
    let mut checks = Vec::new();
    let pack_receipt = match direct_pack_receipt(root) {
        Ok(v) => v,
        Err(e) => {
            checks.push(check(
                "pack_receipt",
                "Квитанция ядра",
                CheckStatus::Warn,
                e,
                Some("Точные версии из квитанции не перенесены"),
            ));
            None
        }
    };
    match forge_launcher::inspect_existing_managed_forge(root){
        Ok(Some(mode))=>{
            let executable=ordinary_root.join(&mode.argfile).to_string_lossy().into_owned();
            candidates.push(ImportCoreCandidate{
                executable_path:executable,provider:Some(mode.provider),minecraft_version:Some(mode.minecraft_version.clone()),
                loader_version:Some(mode.build_id.clone()),minimum_java:Some(mode.minimum_java),suggested_java_path:recommended_java(Some(mode.minimum_java)),
                launch_mode:LaunchMode::ForgeArgs,forge_launch:Some(mode),core_metadata:None,confidence:"high".into(),
                reason:"Найдена сохранённая управляемая установка и совпадающая контрольная сумма аргументов (локальная квитанция, не подпись издателя)".into()
            });
        },
        Err(e)=>checks.push(check("forge_installed","Forge/NeoForge",CheckStatus::Warn,e,Some("Не используйте повреждённые или изменённые аргументы; восстановите управляемое ядро"))),
        Ok(None)=>{
            let forge_dir=contained_path(root,Path::new("libraries/net/minecraftforge/forge")).ok().flatten().is_some_and(|p|p.is_dir());
            let neo_dir=contained_path(root,Path::new("libraries/net/neoforged/neoforge")).ok().flatten().is_some_and(|p|p.is_dir());
            if forge_dir||neo_dir{checks.push(check("forge_installed","Forge/NeoForge",CheckStatus::Warn,"Обнаружены библиотеки Forge/NeoForge, но нет проверенной квитанции ServerDock. Неизвестные win_args.txt/run.bat не используются автоматически.",Some("Создайте проверенную управляемую установку отдельно или выберите существующий сервер вручную")));}
        }
    }
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) => {
            checks.push(check(
                "candidates",
                "Поиск ядра",
                CheckStatus::Error,
                e.to_string(),
                Some("Проверьте доступ к папке"),
            ));
            return (candidates, checks);
        }
    };
    let mut count = 0usize;
    let mut unknown = 0usize;
    let mut limit = false;
    for (index, entry) in entries.enumerate() {
        if index >= 512 || count >= 64 {
            limit = true;
            break;
        }
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        if !path
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| x.eq_ignore_ascii_case("jar"))
        {
            continue;
        }
        count += 1;
        let Ok(mut info) = inspect_jar(&path) else {
            unknown += 1;
            continue;
        };

        let mut copied_metadata = None;
        if let Some((filename, receipt)) = pack_receipt.as_ref() {
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(filename))
            {
                if info.provider != Some(receipt.provider)
                    || info
                        .minecraft_version
                        .as_deref()
                        .is_some_and(|v| v != receipt.minecraft_version)
                    || sha256_regular(&path)
                        .ok()
                        .is_none_or(|hash| !hash.eq_ignore_ascii_case(&receipt.sha256))
                {
                    checks.push(check("pack_receipt", "Квитанция ядра", CheckStatus::Warn, "JAR из квитанции не соответствует сохранённому типу, версии или SHA-256. Автоматический импорт этого файла пропущен.",Some("Проверьте, не изменилось ли ядро; подготовьте его заново в отдельной папке")));
                    continue;
                }
                info.provider = Some(receipt.provider);
                info.minecraft_version = Some(receipt.minecraft_version.clone());
                info.loader_version =
                    (receipt.provider == CoreProvider::Fabric).then(|| receipt.build_id.clone());
                info.minimum_java = receipt.minimum_java.or(info.minimum_java);
                info.confidence = "high".into();
                info.reason = "Известный серверный JAR; точные версии и SHA-256 совпадают с локальной квитанцией модпака. Подпись издателя не перепроверялась.".into();
                copied_metadata = Some(receipt.clone());
                checks.push(check(
                    "pack_receipt",
                    "Квитанция ядра",
                    CheckStatus::Ok,
                    "SHA-256 совпала с локальной квитанцией модпака",
                    None,
                ));
            }
        }

        candidates.push(ImportCoreCandidate {
            executable_path: ordinary_root
                .join(entry.file_name())
                .to_string_lossy()
                .into_owned(),
            provider: info.provider,
            minecraft_version: info.minecraft_version,
            loader_version: info.loader_version,
            minimum_java: info.minimum_java,
            suggested_java_path: recommended_java(info.minimum_java),
            launch_mode: LaunchMode::Jar,
            forge_launch: None,
            core_metadata: copied_metadata,
            confidence: info.confidence,
            reason: info.reason,
        });
    }
    candidates.sort_by(|a, b| {
        a.confidence
            .cmp(&b.confidence)
            .then_with(|| a.executable_path.cmp(&b.executable_path))
    });
    if candidates.is_empty() {
        checks.push(check("candidates","Поиск ядра",CheckStatus::Warn,format!("Не найдено распознанного серверного JAR или проверенной установки. Неопознанных JAR: {unknown}."),Some("Проверьте рабочую папку; неизвестный файл можно указать вручную после проверки")));
    } else {
        checks.push(check(
            "candidates",
            "Поиск ядра",
            if unknown > 0 || limit {
                CheckStatus::Warn
            } else {
                CheckStatus::Ok
            },
            format!(
                "Найдено подходящих вариантов: {}. Неопознанных JAR: {unknown}{}.",
                candidates.len(),
                if limit {
                    " (просмотр ограничен)"
                } else {
                    ""
                }
            ),
            Some("Выберите точный файл. При импорте он не запускается"),
        ));
    }
    (candidates, checks)
}
fn inspect_folder(raw: &str) -> Result<ImportInspection, String> {
    let ordinary = Path::new(raw);
    let root = safe_root(ordinary)?;
    let mut checks = vec![check(
        "folder",
        "Рабочая папка",
        CheckStatus::Ok,
        "Папка существует. Проверка только для чтения.",
        None,
    )];
    let properties = match properties(&root) {
        Ok(p) => p,
        Err(e) => {
            checks.push(check(
                "properties",
                "server.properties",
                CheckStatus::Warn,
                e,
                Some("Проверьте файл конфигурации"),
            ));
            None
        }
    };
    let port = match properties_port(properties.as_ref()) {
        Ok(Some(p)) => p,
        Ok(None) => {
            checks.push(check(
                "port_default",
                "Порт в конфигурации",
                CheckStatus::Warn,
                "server-port отсутствует; предложен стандартный 25565",
                Some("Подтвердите порт в форме импорта"),
            ));
            25565
        }
        Err(e) => {
            checks.push(check(
                "port_default",
                "Порт в конфигурации",
                CheckStatus::Warn,
                e,
                Some("Исправьте порт в форме импорта"),
            ));
            25565
        }
    };
    checks.push(port_check(port, None));
    checks.push(eula_check(&root));
    checks.push(world_check(&root, properties.as_ref()));
    checks.push(disk_check(&root));
    let world_folder = world_state(&root, properties.as_ref())
        .ok()
        .and_then(|(name, present)| present.then_some(name));
    let (total, available) = memory_values();
    let mods = list_mod_jars(&root, "mods")
        .map(|(m, _)| m.len())
        .unwrap_or_default();
    let (xms_mb, xmx_mb) = memory_hint(total, available, mods);
    checks.push(check("ram_hint","Подсказка памяти",CheckStatus::Ok,format!("Предлагаем {}–{} МБ на основании доступной памяти. Настройку можно изменить перед созданием.",xms_mb,xmx_mb),None));
    let (candidates, mut candidate_checks) = import_candidates(&root, ordinary);
    checks.append(&mut candidate_checks);
    let suggested_name = ordinary
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Ok(ImportInspection {
        working_dir: raw.into(),
        suggested_name,
        port,
        xms_mb,
        xmx_mb,
        eula_accepted: eula_state(&root).ok().flatten(),
        world_folder,
        candidates,
        checks,
    })
}
#[tauri::command]
pub async fn inspect_server_folder(
    state: State<'_, Arc<AppState>>,
    working_dir: String,
) -> Result<ImportInspection, String> {
    // Check duplicates across existing profiles and installation reservations; no profile is registered here.
    {
        let _guard = state.guard_operation().await?;
        state
            .check_work_dir(Path::new(working_dir.trim()), None, true)
            .await?;
    }
    let path = working_dir.trim().to_string();
    tokio::task::spawn_blocking(move || inspect_folder(&path))
        .await
        .map_err(|e| format!("Осмотр папки прерван: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use uuid::Uuid;
    fn temp_dir() -> PathBuf {
        let p = std::env::temp_dir().join(format!("serverdock-doctor-test-{}", Uuid::new_v4()));
        fs::create_dir(&p).unwrap();
        p
    }
    fn jar(root: &Path, name: &str, main: &str, version: Option<&str>) -> PathBuf {
        let path = root.join(name);
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        zip.start_file(
            "META-INF/MANIFEST.MF",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        write!(zip, "Manifest-Version: 1.0\r\nMain-Class: {main}\r\n\r\n").unwrap();
        zip.start_file(
            format!("{}.class", main.replace('.', "/")),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(&[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 65])
            .unwrap();
        if let Some(version) = version {
            zip.start_file("version.json", zip::write::SimpleFileOptions::default())
                .unwrap();
            write!(zip, "{{\"id\":\"{version}\"}}").unwrap();
        }
        zip.finish().unwrap();
        path
    }
    #[test]
    fn properties_redacts_and_validates_port() {
        let p = parse_properties(
            "#comment\nserver-port=25566\nrcon.password=SECRET\nlevel-name=world\n",
        );
        assert_eq!(p.len(), 2);
        assert_eq!(properties_port(Some(&p)).unwrap(), Some(25566));
        assert!(properties_port(Some(&parse_properties("server-port=0"))).is_err());
    }
    #[test]
    fn safe_path_eula_and_world() {
        assert!(!relative_path_is_safe(Path::new("../private")));
        assert!(!relative_path_is_safe(Path::new("world/../other")));
        let dir = temp_dir();
        let path = safe_root(&dir).unwrap();
        assert_eq!(eula_state(&path).unwrap(), None);
        fs::write(dir.join("eula.txt"), b"eula=false").unwrap();
        assert_eq!(eula_state(&path).unwrap(), Some(false));
        fs::create_dir(dir.join("world")).unwrap();
        fs::write(dir.join("world/level.dat"), b"fixture").unwrap();
        assert!(world_state(&path, None).unwrap().1);
        assert!(world_state(&path, Some(&parse_properties("level-name=../private"))).is_err());
        fs::remove_file(dir.join("eula.txt")).unwrap();
        fs::remove_file(dir.join("world/level.dat")).unwrap();
        fs::remove_dir(dir.join("world")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn java_major_and_version_hints() {
        assert_eq!(java_major("\"1.8.0_402\""), Some(8));
        assert_eq!(java_major("21.0.2"), Some(21));
        assert_eq!(java_major("bogus"), None);
        assert_eq!(mc_java("1.17.1"), Some(16));
        assert_eq!(mc_java("1.20.4"), Some(17));
        assert_eq!(mc_java("1.20.5"), Some(21));
        assert_eq!(mc_java("26.4.1"), Some(25));
        assert_eq!(
            inferred_version("paper-1.21.4-123.jar").as_deref(),
            Some("1.21.4")
        );
    }
    #[test]
    fn known_jar_without_execution_and_reject_installer() {
        let dir = temp_dir();
        let server = jar(
            &dir,
            "server.jar",
            "net.minecraft.bundler.Main",
            Some("1.21.4"),
        );
        let info = inspect_jar(&server).unwrap();
        assert_eq!(info.provider, Some(CoreProvider::Vanilla));
        assert_eq!(info.minecraft_version.as_deref(), Some("1.21.4"));
        assert_eq!(info.minimum_java, Some(21));
        let installer = jar(
            &dir,
            "server.jar-installer.jar",
            "net.minecraftforge.installer.SimpleInstaller",
            None,
        );
        assert!(inspect_jar(&installer).is_err());
        let unknown = jar(&dir, "unknown.jar", "example.Main", None);
        assert!(inspect_jar(&unknown).is_err());
        fs::remove_file(server).unwrap();
        fs::remove_file(installer).unwrap();
        fs::remove_file(unknown).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn minecraft_constraints_only_known_ranges() {
        assert_eq!(minecraft_constraint("[1.20.1,1.21)", "1.20.4"), Some(true));
        assert_eq!(minecraft_constraint("[1.20.1,1.21)", "1.21"), Some(false));
        assert_eq!(minecraft_constraint(">=1.20.5", "1.20.4"), Some(false));
        assert_eq!(minecraft_constraint("~1.21", "1.21.4"), None);
        assert_eq!(
            fabric_mc_constraint(&serde_json::json!(["1.21.2", "1.21.4"]), "1.21.4"),
            Some(true)
        );
        assert_eq!(
            forge_mc_constraint(
                "[[dependencies.example]]\nmodId=\"minecraft\"\nversionRange=\"[1.20.1,1.21)\"\n",
                "1.22.0"
            ),
            Some(false)
        );
    }
    #[test]
    fn owner_and_ram_classification_no_network() {
        assert_eq!(owner_class(&[], None), CheckStatus::Ok);
        assert_eq!(owner_class(&[42], Some(42)), CheckStatus::Ok);
        assert_eq!(owner_class(&[42], None), CheckStatus::Warn);
        assert_eq!(
            memory_check(1024, 4096, None, 8192, 6000).status,
            CheckStatus::Ok
        );
        assert_eq!(
            memory_check(4096, 1024, None, 8192, 6000).status,
            CheckStatus::Error
        );
        assert_eq!(memory_hint(16384, 12000, 100), (1024, 6144));
    }
    #[test]
    fn pack_marker_matches_exact_version() {
        let dir = temp_dir();
        let root = safe_root(&dir).unwrap();
        let path = dir.join(".serverdock-modpack.json");
        fs::write(
            &path,
            br#"{"minecraftVersion":"1.21.4","loader":"fabric","loaderVersion":"0.16.0"}"#,
        )
        .unwrap();
        assert_eq!(
            pack_marker_check(
                &root,
                Some(CoreProvider::Fabric),
                Some("1.21.4"),
                Some("0.16.0")
            )
            .unwrap()
            .status,
            CheckStatus::Ok
        );
        assert_eq!(
            pack_marker_check(
                &root,
                Some(CoreProvider::Fabric),
                Some("1.21.4"),
                Some("0.17.0")
            )
            .unwrap()
            .status,
            CheckStatus::Error
        );
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn import_preserves_only_matching_local_pack_core_receipt() {
        let dir = temp_dir();
        let server = jar(
            &dir,
            "vanilla-1.21.4.jar",
            "net.minecraft.bundler.Main",
            Some("1.21.4"),
        );
        let marker = dir.join(".serverdock-modpack.json");
        let meta = serde_json::json!({"minecraftVersion":"1.21.4","loader":"vanilla","loaderVersion":null,
            "core":{"provider":"vanilla","minecraftVersion":"1.21.4","buildId":"1.21.4","minimumJava":21,
                "sha256":sha256_regular(&server).unwrap(),"verification":"publisher-sha1","launchMode":"jar","executablePath":server.to_string_lossy()}});
        fs::write(&marker, serde_json::to_vec(&meta).unwrap()).unwrap();
        let root = safe_root(&dir).unwrap();
        let (candidates, _) = import_candidates(&root, &dir);
        assert_eq!(candidates.len(), 1);
        assert_eq!(
            candidates[0].core_metadata.as_ref().unwrap().verification,
            "local-pack-receipt"
        );
        let mut modified = meta;
        modified["core"]["sha256"] = Value::String("0".repeat(64));
        fs::write(&marker, serde_json::to_vec(&modified).unwrap()).unwrap();
        let (candidates, _) = import_candidates(&root, &dir);
        assert!(candidates.is_empty());
        fs::remove_file(server).unwrap();
        fs::remove_file(marker).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn import_scan_does_not_change_folder() {
        let dir = temp_dir();
        let server = jar(
            &dir,
            "server.jar",
            "net.minecraft.bundler.Main",
            Some("1.21.4"),
        );
        fs::write(
            dir.join("server.properties"),
            b"server-port=25567\nlevel-name=world\n",
        )
        .unwrap();
        let before = sha256_regular(&server).unwrap();
        let report = inspect_folder(dir.to_str().unwrap()).unwrap();
        assert_eq!(report.port, 25567);
        assert_eq!(report.candidates.len(), 1);
        assert_eq!(sha256_regular(&server).unwrap(), before);
        assert!(!dir.join("eula.txt").exists());
        fs::remove_file(server).unwrap();
        fs::remove_file(dir.join("server.properties")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
