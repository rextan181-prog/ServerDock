//! Managed modern (Neo)Forge server installation. Only the official Maven installer
//! is executed, after a separate UI opt-in and checksum validation. Installer runs in
//! a fresh staging directory, not the existing Minecraft or modpack folder. This is
//! filesystem isolation, not an OS-level security sandbox.
use crate::core_catalog::{
    minimum_java_for_minecraft, CoreBuild, CoreDownloadRequest, CoreLaunchMode, CoreOperation,
    CoreProvider, CoreVersion, InstalledCore,
};
use reqwest::{Client, StatusCode};
use ring::digest::{self, Context, SHA1_FOR_LEGACY_USE_ONLY, SHA256};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tauri::AppHandle;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use uuid::Uuid;

const FORGE_MAVEN: &str = "https://maven.minecraftforge.net/net/minecraftforge/forge";
const NEOFORGE_MAVEN: &str = "https://maven.neoforged.net/releases/net/neoforged/neoforge";
const METADATA_LIMIT: usize = 12 * 1024 * 1024;
const INSTALLER_LIMIT: u64 = 128 * 1024 * 1024;
const ARGFILE_LIMIT: u64 = 2 * 1024 * 1024;
const INSTALLER_NAME: &str = "serverdock-installer.jar";
const MANAGED_PACK_MARKER: &str = ".serverdock-modpack.json";
const MANAGED_FORGE_RECEIPT: &str = ".serverdock-forge.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeLaunchMode {
    pub provider: CoreProvider,
    pub minecraft_version: String,
    pub build_id: String,
    /// Relative and provider-derived; absolute/user-supplied argument files are not allowed.
    pub argfile: String,
    /// SHA-256 of the installer-produced argument file (NOT the installer JAR).
    pub sha256: String,
    pub minimum_java: u32,
}

fn maven_base(provider: CoreProvider) -> Result<&'static str, String> {
    match provider {
        CoreProvider::Forge => Ok(FORGE_MAVEN),
        CoreProvider::NeoForge => Ok(NEOFORGE_MAVEN),
        _ => Err("Выбрано не ядро Forge/NeoForge".into()),
    }
}

fn loader_name(provider: CoreProvider) -> Result<&'static str, String> {
    match provider {
        CoreProvider::Forge => Ok("forge"),
        CoreProvider::NeoForge => Ok("neoforge"),
        _ => Err("Выбрано не ядро Forge/NeoForge".into()),
    }
}

fn numeric_version(s: &str) -> Option<Vec<u32>> {
    if s.len() > 80 || s.is_empty() {
        return None;
    }
    let parts: Option<Vec<_>> = s
        .split('.')
        .map(|part| {
            if part.is_empty()
                || !part.bytes().all(|c| c.is_ascii_digit())
                || (part.len() > 1 && part.starts_with('0'))
            {
                return None;
            }
            part.parse::<u32>().ok()
        })
        .collect();
    parts
}

fn valid_mc(provider: CoreProvider, mc: &str) -> bool {
    match numeric_version(mc).as_deref() {
        Some([1, minor]) | Some([1, minor, _]) => match provider {
            CoreProvider::Forge => *minor >= 17,
            CoreProvider::NeoForge => {
                *minor > 20
                    || (*minor == 20
                        && numeric_version(mc)
                            .and_then(|v| v.get(2).copied())
                            .unwrap_or(0)
                            >= 2)
            }
            _ => false,
        },
        Some([year, release]) | Some([year, release, _]) => {
            *year >= 26
                && *release > 0
                && matches!(provider, CoreProvider::Forge | CoreProvider::NeoForge)
        }
        _ => false,
    }
}

fn parse_artifact(provider: CoreProvider, artifact: &str) -> Option<(String, String, bool)> {
    match provider {
        CoreProvider::Forge => {
            let (mc, loader) = artifact.split_once('-')?;
            let n = numeric_version(loader)?;
            if !valid_mc(provider, mc) || !(3..=4).contains(&n.len()) {
                return None;
            }
            Some((mc.to_string(), loader.to_string(), true))
        }
        CoreProvider::NeoForge => {
            let (base, stable) = if let Some(base) = artifact.strip_suffix("-beta") {
                (base, false)
            } else {
                (artifact, true)
            };
            let n = numeric_version(base)?;
            // Official NeoForge versioning: 20.2.59 is MC 1.20.2; since
            // Minecraft 26.1, the full MC version (including zero patch) precedes build.
            let mc = match n.as_slice() {
                [minor, patch, _build] if *minor < 26 => {
                    if *patch == 0 {
                        format!("1.{minor}")
                    } else {
                        format!("1.{minor}.{patch}")
                    }
                }
                [year, release, patch, _build] if *year >= 26 => {
                    if *patch == 0 {
                        format!("{year}.{release}")
                    } else {
                        format!("{year}.{release}.{patch}")
                    }
                }
                _ => return None,
            };
            if !valid_mc(provider, &mc) {
                return None;
            }
            Some((mc, artifact.to_string(), stable))
        }
        _ => None,
    }
}

fn artifact_for(provider: CoreProvider, mc: &str, build: &str) -> Result<String, String> {
    if !valid_mc(provider, mc) {
        return Err(
            "Эта версия Minecraft не поддерживает современный запуск Forge/NeoForge".into(),
        );
    }
    let artifact = match provider {
        CoreProvider::Forge => format!("{mc}-{build}"),
        CoreProvider::NeoForge => build.to_string(),
        _ => return Err("Выбрано не ядро Forge/NeoForge".into()),
    };
    let parsed =
        parse_artifact(provider, &artifact).ok_or("Недопустимый номер сборки Forge/NeoForge")?;
    if parsed.0 != mc || parsed.1 != build {
        return Err("Сборка Forge/NeoForge несовместима с выбранной версией Minecraft".into());
    }
    Ok(artifact)
}

/// Read the official Maven <versions> sequence. Maven coordinates cannot contain
/// arbitrary XML/markup; parse only exact bounded <version> values, no entities/DTD.
fn metadata_versions(xml: &str) -> Result<Vec<&str>, String> {
    if xml.contains("<!DOCTYPE") || xml.contains("<!ENTITY") {
        return Err("Неожиданная структура каталога Maven".into());
    }
    let (_, rest) = xml
        .split_once("<versions>")
        .ok_or("В каталоге Maven нет <versions>")?;
    let (mut versions, _) = rest
        .split_once("</versions>")
        .ok_or("Каталог Maven поврежден")?;
    let mut out = Vec::new();
    while let Some((_, rest)) = versions.split_once("<version>") {
        let (version, remaining) = rest
            .split_once("</version>")
            .ok_or("Каталог Maven поврежден")?;
        let version = version.trim();
        if out.len() >= 80_000 {
            return Err("Слишком большой каталог Maven".into());
        }
        if !version.is_empty() && version.len() <= 100 && !version.contains(['<', '&']) {
            out.push(version);
        }
        versions = remaining;
    }
    Ok(out)
}

fn forge_http() -> Result<Client, String> {
    // All paths constructed from provider enum and validated numeric version tokens.
    // Avoid following Maven redirects to a different or insecure host.
    Client::builder()
        .user_agent("ServerDock/0.1.0")
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(240))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("Не удалось создать клиент Maven: {e}"))
}

async fn get_bounded(client: &Client, url: &str, limit: usize) -> Result<Option<Vec<u8>>, String> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Ошибка Maven: {e}"))?;
    if resp.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("Ошибка Maven: HTTP {}", resp.status()));
    }
    let mut resp = resp;
    if resp.content_length().is_some_and(|len| len > limit as u64) {
        return Err("Ответ Maven превышает допустимый размер".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Ошибка чтения Maven: {e}"))?
    {
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            return Err("Ответ Maven превышает допустимый размер".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

async fn catalog(provider: CoreProvider) -> Result<Vec<(String, String, bool)>, String> {
    let client = forge_http()?;
    let url = format!("{}/maven-metadata.xml", maven_base(provider)?);
    let bytes = get_bounded(&client, &url, METADATA_LIMIT)
        .await?
        .ok_or("Официальный каталог Forge/NeoForge не найден")?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "Неверная кодировка каталога Maven")?;
    let mut seen = HashSet::new();
    Ok(metadata_versions(text)?
        .into_iter()
        .filter_map(|item| parse_artifact(provider, item))
        .filter(|item| seen.insert((item.0.clone(), item.1.clone())))
        .collect())
}

pub async fn forge_versions(provider: CoreProvider) -> Result<Vec<CoreVersion>, String> {
    let mut map: BTreeMap<String, bool> = BTreeMap::new();
    for (mc, _, stable) in catalog(provider).await? {
        map.entry(mc).and_modify(|v| *v |= stable).or_insert(stable);
    }
    let mut entries: Vec<_> = map.into_iter().collect();
    entries.sort_by_key(|a| std::cmp::Reverse(numeric_version(&a.0)));
    Ok(entries
        .into_iter()
        .map(|(minecraft_version, stable)| CoreVersion {
            minecraft_version,
            stable,
        })
        .collect())
}

pub async fn forge_builds(provider: CoreProvider, mc: &str) -> Result<Vec<CoreBuild>, String> {
    if !valid_mc(provider, mc) {
        return Err("Эта версия Minecraft требует другого, ручного способа установки".into());
    }
    let mut builds: Vec<_> = catalog(provider)
        .await?
        .into_iter()
        .filter(|(version, _, _)| version == mc)
        .collect();
    // Prefer stable builds, sorted numerically instead of lexicographically.
    builds.sort_by(|a, b| {
        b.2.cmp(&a.2).then_with(|| {
            numeric_version(b.1.trim_end_matches("-beta"))
                .cmp(&numeric_version(a.1.trim_end_matches("-beta")))
        })
    });
    Ok(builds
        .into_iter()
        .map(|(_, id, stable)| {
            let label = if stable {
                id.clone()
            } else {
                format!("{id} (beta)")
            };
            CoreBuild { id, label, stable }
        })
        .collect())
}

fn expected_argfile(provider: CoreProvider, mc: &str, build: &str) -> Result<String, String> {
    let artifact = artifact_for(provider, mc, build)?;
    let group = match provider {
        CoreProvider::Forge => "net/minecraftforge/forge",
        CoreProvider::NeoForge => "net/neoforged/neoforge",
        _ => return Err("Выбрано не ядро Forge/NeoForge".into()),
    };
    Ok(format!("libraries/{group}/{artifact}/win_args.txt"))
}

fn is_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT, including junctions and symlinks.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn regular_existing_dir(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("Нужен абсолютный путь к папке сервера".into());
    }
    let meta = fs::symlink_metadata(path).map_err(|e| format!("Папка сервера недоступна: {e}"))?;
    if !meta.is_dir() || is_reparse(&meta) {
        return Err("Папка сервера должна быть обычной папкой, без ссылок/junction".into());
    }
    fs::canonicalize(path).map_err(|e| format!("Не удалось проверить путь папки: {e}"))
}

fn contained_regular_file(root: &Path, rel: &str, size_limit: u64) -> Result<PathBuf, String> {
    if rel.contains(['\\', ':', '@']) {
        return Err("Недопустимый путь к аргументам Forge/NeoForge".into());
    }
    let relative = Path::new(rel);
    let mut current = root.to_path_buf();
    for component in relative.components() {
        match component {
            Component::Normal(name) => current.push(name),
            _ => return Err("Аргументы Forge/NeoForge должны находиться внутри сервера".into()),
        }
        let m = fs::symlink_metadata(&current)
            .map_err(|e| format!("Отсутствуют файлы установленного ядра: {e}"))?;
        if is_reparse(&m) {
            return Err("Ссылки и junction внутри управляемого ядра не поддерживаются".into());
        }
    }
    let meta = fs::symlink_metadata(&current).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > size_limit {
        return Err("Некорректный файл аргументов Forge/NeoForge".into());
    }
    let resolved = fs::canonicalize(&current).map_err(|e| e.to_string())?;
    if !resolved.starts_with(root) {
        return Err("Файл аргументов находится вне папки сервера".into());
    }
    Ok(resolved)
}

fn sha256_bytes(bytes: &[u8]) -> String {
    hex::encode(digest::digest(&SHA256, bytes).as_ref())
}

fn good_hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|v| v.is_ascii_hexdigit())
}

fn read_argfile(root: &Path, rel: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let path = contained_regular_file(root, rel, ARGFILE_LIMIT)?;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(ARGFILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.is_empty() || bytes.len() as u64 > ARGFILE_LIMIT {
        return Err("Файл аргументов превышает допустимый размер".into());
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| "Неподдерживаемая кодировка аргументов Forge/NeoForge")?;
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
    {
        return Err("Недопустимые управляющие символы в файле аргументов".into());
    }
    // Official managed argument files do not need nested argfiles, external JVM
    // agents, alternate jar main, or memory overrides. Fail closed if unexpected.
    let tokens = text
        .lines()
        .map(|line| line.split('#').next().unwrap_or(""))
        .flat_map(str::split_whitespace)
        .map(|token| token.trim_matches(['"', '\'']));
    for token in tokens {
        if token.starts_with('@')
            || token.starts_with("-javaagent:")
            || token.starts_with("-agentpath:")
            || token.starts_with("-agentlib:")
            || token.starts_with("-Xms")
            || token.starts_with("-Xmx")
            || token == "-jar"
            || token == "--disable-@files"
        {
            return Err("Неожиданные параметры в файле аргументов Forge/NeoForge".into());
        }
    }
    // Validate the actual installed library tree and reject links/reparse points;
    // this also prevents a pack from supplying a relocated classpath namespace.
    verify_tree(&root.join("libraries"))?;
    Ok(bytes)
}

/// Used only for a managed launch descriptor created by a successful installer.
/// Java expands this as one structured launcher argument with cwd=server folder.
/// Do not invoke the installer JAR or a batch script.
pub fn forge_launch_argument(work_dir: &Path, mode: &ForgeLaunchMode) -> Result<String, String> {
    let expected = expected_argfile(mode.provider, &mode.minecraft_version, &mode.build_id)?;
    if mode.argfile != expected || !good_hex(&mode.sha256, 64) || mode.minimum_java < 16 {
        return Err("Некорректные данные управляемого ядра Forge/NeoForge".into());
    }
    let root = regular_existing_dir(work_dir)?;
    let bytes = read_argfile(&root, &expected)?;
    if !sha256_bytes(&bytes).eq_ignore_ascii_case(&mode.sha256) {
        return Err("Файл аргументов ядра изменён после установки. Переустановите ядро.".into());
    }
    Ok(format!("@{expected}"))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManagedForgeReceipt {
    schema_version: u32,
    launch: ForgeLaunchMode,
    installer_sha256: String,
    verification: String,
}

fn write_forge_receipt(
    stage: &Path,
    mode: &ForgeLaunchMode,
    sha256: &str,
    verification: &str,
) -> Result<(), String> {
    use std::io::Write;
    let receipt = ManagedForgeReceipt {
        schema_version: 1,
        launch: mode.clone(),
        installer_sha256: sha256.into(),
        verification: verification.into(),
    };
    let bytes = serde_json::to_vec_pretty(&receipt).map_err(|e| e.to_string())?;
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(stage.join(MANAGED_FORGE_RECEIPT))
        .map_err(|e| format!("Не удалось создать метку ядра: {e}"))?;
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    Ok(())
}

/// Inspect only a previously managed installation receipt. This is local
/// integrity evidence (not a cryptographic signature of installer/library
/// provenance); never infer trust from arbitrary third-party win_args.txt/run.bat.
pub fn inspect_existing_managed_forge(work_dir: &Path) -> Result<Option<ForgeLaunchMode>, String> {
    use std::io::Read;
    let root = regular_existing_dir(work_dir)?;
    match fs::symlink_metadata(root.join(MANAGED_FORGE_RECEIPT)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(_) => {}
    }
    let path = contained_regular_file(&root, MANAGED_FORGE_RECEIPT, 64 * 1024)?;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(64 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 64 * 1024 {
        return Err("Метка ядра слишком велика".into());
    }
    let receipt: ManagedForgeReceipt = serde_json::from_slice(&bytes)
        .map_err(|_| "Некорректная метка установленного Forge/NeoForge")?;
    if receipt.schema_version != 1
        || !good_hex(&receipt.installer_sha256, 64)
        || !matches!(
            receipt.verification.as_str(),
            "Maven SHA-256" | "Maven SHA-1 (legacy)"
        )
    {
        return Err("Некорректная метка установленного Forge/NeoForge".into());
    }
    forge_launch_argument(work_dir, &receipt.launch)?;
    Ok(Some(receipt.launch))
}

fn parse_java_major(output: &str) -> Option<u32> {
    for line in output.lines().map(str::trim) {
        let value = line
            .strip_prefix("openjdk version ")
            .or_else(|| line.strip_prefix("java version "))
            .or_else(|| line.strip_prefix("openjdk "));
        if let Some(value) = value {
            let token = value
                .trim_start_matches('"')
                .split_whitespace()
                .next()?
                .trim_end_matches('"');
            let mut numbers = token.split(|ch: char| !ch.is_ascii_digit());
            let first = numbers.next()?.parse::<u32>().ok()?;
            return if first == 1 {
                numbers.next()?.parse().ok()
            } else {
                Some(first)
            };
        }
    }
    None
}

fn java_executable(java_path: Option<&str>) -> Result<String, String> {
    if let Some(path) = java_path.filter(|p| !p.trim().is_empty()) {
        let path = Path::new(path);
        if !path.is_absolute()
            || !path.is_file()
            || !path
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("java.exe") || name == "java")
        {
            return Err("Выберите действительный исполняемый файл java.exe".into());
        }
        Ok(path.to_string_lossy().to_string())
    } else {
        Ok(if cfg!(windows) { "java.exe" } else { "java" }.into())
    }
}

fn java_command(executable: &str) -> Command {
    let mut cmd = Command::new(executable);
    cmd.env_remove("JAVA_TOOL_OPTIONS")
        .env_remove("_JAVA_OPTIONS")
        .env_remove("JDK_JAVA_OPTIONS")
        .env_remove("CLASSPATH")
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd
}

pub async fn validate_forge_java(java_path: Option<&str>, minimum_java: u32) -> Result<(), String> {
    let executable = java_executable(java_path)?;
    let mut cmd = java_command(&executable);
    cmd.arg("-version").stdin(Stdio::null());
    let output = tokio::time::timeout(Duration::from_secs(15), cmd.output())
        .await
        .map_err(|_| "Java не ответила на проверку версии")?
        .map_err(|e| format!("Не удалось запустить Java: {e}"))?;
    if !output.status.success() {
        return Err("Не удалось определить версию Java".into());
    }
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let found = parse_java_major(&text).ok_or("Не удалось определить версию Java")?;
    // The recommended Minecraft major is deliberately required, not just >=:
    // older Forge mods/loaders may fail on later JDKs.
    if found != minimum_java {
        return Err(format!(
            "Для этой версии Minecraft выберите Java {minimum_java}; сейчас Java {found}."
        ));
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum Checksum {
    Sha256(String),
    Sha1(String),
}
fn parse_checksum(body: &[u8], digits: usize) -> Result<String, String> {
    let text = std::str::from_utf8(body).map_err(|_| "Недопустимая контрольная сумма Maven")?;
    let token = text
        .split_whitespace()
        .next()
        .ok_or("Пустая контрольная сумма Maven")?;
    if !good_hex(token, digits) {
        return Err("Некорректная контрольная сумма Maven".into());
    }
    Ok(token.to_ascii_lowercase())
}

async fn official_checksum(client: &Client, url: &str) -> Result<Checksum, String> {
    if let Some(body) = get_bounded(client, &format!("{url}.sha256"), 4096).await? {
        return Ok(Checksum::Sha256(parse_checksum(&body, 64)?));
    }
    if let Some(body) = get_bounded(client, &format!("{url}.sha1"), 4096).await? {
        return Ok(Checksum::Sha1(parse_checksum(&body, 40)?));
    }
    Err(
        "Для официального установщика нет SHA-256 или SHA-1; автоматический запуск заблокирован."
            .into(),
    )
}

async fn download_installer(
    app: &AppHandle,
    op: &CoreOperation,
    client: &Client,
    url: &str,
    checksum: &Checksum,
    dest: &Path,
) -> Result<(u64, String, String), String> {
    op.check()?;
    let mut response = tokio::select! {
        _ = op.cancelled() => return Err("Установка отменена".into()),
        result = client.get(url).send() => result.map_err(|e| format!("Не удалось скачать установщик: {e}"))?
    }.error_for_status().map_err(|e| format!("Не удалось скачать установщик: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Ошибка загрузки установщика: HTTP {}",
            response.status()
        ));
    }
    let total = response.content_length();
    if total.is_some_and(|n| n == 0 || n > INSTALLER_LIMIT) {
        return Err("Некорректный размер официального установщика".into());
    }
    let mut file = tokio::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(dest)
        .await
        .map_err(|e| format!("Не удалось создать файл установщика: {e}"))?;
    let mut s256 = Context::new(&SHA256);
    let mut s1 = Context::new(&SHA1_FOR_LEGACY_USE_ONLY);
    let mut bytes = 0u64;
    op.emit(app, "downloading", bytes, total);
    let mut next_progress = std::time::Instant::now();
    loop {
        let chunk = tokio::select! {
            _ = op.cancelled() => return Err("Установка отменена".into()),
            result = response.chunk() => result.map_err(|e| format!("Ошибка скачивания: {e}"))?
        };
        let Some(chunk) = chunk else { break };
        bytes = bytes
            .checked_add(chunk.len() as u64)
            .ok_or("Слишком большой установщик")?;
        if bytes > INSTALLER_LIMIT {
            return Err("Размер установщика превышает лимит".into());
        }
        s256.update(&chunk);
        s1.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("Ошибка записи установщика: {e}"))?;
        if std::time::Instant::now() >= next_progress {
            op.emit(app, "downloading", bytes, total);
            next_progress = std::time::Instant::now() + Duration::from_millis(100);
        }
    }
    file.sync_all()
        .await
        .map_err(|e| format!("Ошибка синхронизации установщика: {e}"))?;
    drop(file);
    if bytes == 0 || total.is_some_and(|expected| bytes != expected) {
        return Err("Установщик скачан не полностью".into());
    }
    let sha256 = hex::encode(s256.finish().as_ref());
    let sha1 = hex::encode(s1.finish().as_ref());
    let verification = match checksum {
        Checksum::Sha256(expected) if expected.eq_ignore_ascii_case(&sha256) => "Maven SHA-256",
        Checksum::Sha1(expected) if expected.eq_ignore_ascii_case(&sha1) => "Maven SHA-1 (legacy)",
        _ => return Err("Контрольная сумма установщика не совпадает; запуск заблокирован.".into()),
    };
    op.emit(app, "verifying", bytes, total);
    Ok((bytes, sha256, verification.into()))
}

fn check_reserved_outputs(root: &Path) -> Result<(), String> {
    for entry in fs::read_dir(root).map_err(|e| format!("Ошибка чтения папки сервера: {e}"))?
    {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "libraries"
                | "versions"
                | "run.bat"
                | "run.sh"
                | "user_jvm_args.txt"
                | ".serverdock-forge.json"
        ) || name.ends_with(".jar")
        {
            return Err(format!("Папка уже содержит файлы ядра ({name}). Автоматическая установка не перезаписывает ядро."));
        }
        let meta = fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
        if is_reparse(&meta) {
            return Err("В каталоге сервера обнаружена ссылка/junction".into());
        }
    }
    Ok(())
}

fn read_pack_marker(root: &Path) -> Result<Option<serde_json::Value>, String> {
    let marker = root.join(MANAGED_PACK_MARKER);
    match fs::symlink_metadata(&marker) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(meta) if !meta.is_file() || is_reparse(&meta) || meta.len() > 256 * 1024 => {
            return Err("Некорректная метка установленного модпака".into())
        }
        Ok(_) => {}
    }
    let raw = fs::read(&marker).map_err(|e| e.to_string())?;
    let value =
        serde_json::from_slice(&raw).map_err(|_| "Некорректная метка установленного модпака")?;
    Ok(Some(value))
}

fn validate_destination(
    root: &Path,
    provider: CoreProvider,
    mc: &str,
    build: &str,
) -> Result<(), String> {
    if fs::read_dir(root)
        .map_err(|e| e.to_string())?
        .next()
        .is_none()
    {
        return Ok(());
    }
    let marker = read_pack_marker(root)?
        .ok_or("Для автоматической установки ядра выберите пустую папку или установленный ServerDock модпак.")?;
    // Marker is written only by our transactional modpack installer.
    let marker_root = marker
        .get("workingDir")
        .and_then(|v| v.as_str())
        .and_then(|s| regular_existing_dir(Path::new(s)).ok());
    let matches = marker_root.as_deref() == Some(root)
        && marker
            .get("name")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty())
        && marker
            .get("filesInstalled")
            .and_then(|v| v.as_u64())
            .is_some()
        && marker.get("minecraftVersion").and_then(|v| v.as_str()) == Some(mc)
        && marker.get("loader").and_then(|v| v.as_str()) == Some(loader_name(provider)?)
        && marker.get("loaderVersion").and_then(|v| v.as_str()) == Some(build);
    if !matches {
        return Err("Выбранное ядро не соответствует точной версии Minecraft и загрузчика установленного модпака.".into());
    }
    check_reserved_outputs(root)
}

fn verify_tree(root: &Path) -> Result<(), String> {
    let meta =
        fs::symlink_metadata(root).map_err(|e| format!("Неполная установка библиотек: {e}"))?;
    if !meta.is_dir() || is_reparse(&meta) {
        return Err("Каталог библиотек должен быть обычной папкой".into());
    }
    for entry in walkdir::WalkDir::new(root).follow_links(false) {
        let entry = entry.map_err(|e| format!("Ошибка проверки библиотек: {e}"))?;
        let meta = fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
        if is_reparse(&meta) || (!meta.is_file() && !meta.is_dir()) {
            return Err("Неожиданный тип файла в библиотеках ядра".into());
        }
    }
    Ok(())
}

struct OwnedStage {
    path: PathBuf,
    parent: PathBuf,
    keep: bool,
}
impl OwnedStage {
    fn new(root: &Path) -> Result<Self, String> {
        let parent = root
            .parent()
            .ok_or("Нельзя устанавливать сервер в корень диска")?
            .to_owned();
        let path = parent.join(format!(".serverdock-forge-{}", Uuid::new_v4()));
        fs::create_dir(&path)
            .map_err(|e| format!("Не удалось создать отдельную временную папку установки: {e}"))?;
        Ok(Self {
            path,
            parent,
            keep: false,
        })
    }
}
impl Drop for OwnedStage {
    fn drop(&mut self) {
        // Only our uniquely created staging folder. If an installer was aborted
        // or rollback failed, leave it alone for diagnostics (no live server touched).
        if !self.keep
            && self.path.parent() == Some(self.parent.as_path())
            && self
                .path
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|v| v.starts_with(".serverdock-forge-"))
            && fs::symlink_metadata(&self.path).is_ok_and(|m| m.is_dir() && !is_reparse(&m))
            && fs::canonicalize(&self.path).is_ok_and(|p| p.starts_with(&self.parent))
        {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

async fn drain_tail(mut reader: impl AsyncRead + Unpin) -> String {
    // Keep diagnostics bounded while continuously draining child pipes.
    let mut buf = [0u8; 8192];
    let mut tail = Vec::new();
    while let Ok(n) = reader.read(&mut buf).await {
        if n == 0 {
            break;
        }
        tail.extend_from_slice(&buf[..n]);
        if tail.len() > 32 * 1024 {
            tail.drain(..tail.len() - 32 * 1024);
        }
    }
    String::from_utf8_lossy(&tail).into_owned()
}

// Guard the verified installer bytes through execution. On Windows deny other
// writers/deletes while Java opens the file for reading.
fn lock_verified_installer(stage: &Path, expected: &str) -> Result<fs::File, String> {
    use std::io::Read;
    let path = contained_regular_file(stage, INSTALLER_NAME, INSTALLER_LIMIT)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("Не удалось открыть проверенный установщик: {e}"))?;
    let mut context = Context::new(&SHA256);
    let mut size = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > INSTALLER_LIMIT {
            return Err("Размер установщика превышает лимит".into());
        }
        context.update(&buf[..n]);
    }
    if size == 0 || !hex::encode(context.finish().as_ref()).eq_ignore_ascii_case(expected) {
        return Err("Файл установщика изменился после загрузки; запуск заблокирован".into());
    }
    Ok(file)
}

#[cfg(windows)]
struct InstallerJob(std::os::windows::io::OwnedHandle);
#[cfg(windows)]
impl InstallerJob {
    fn new() -> io::Result<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        use windows_sys::Win32::System::JobObjects::*;
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(raw) };
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let result = unsafe {
            SetInformationJobObject(
                handle.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }
    fn attach(&self, child: &tokio::process::Child) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        let process = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("installer process exited"))?;
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    fn active(&self) -> io::Result<u32> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        let result = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        if result == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(info.ActiveProcesses)
        }
    }
}

#[cfg(not(windows))]
struct InstallerJob;
#[cfg(not(windows))]
impl InstallerJob {
    fn new() -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows-only installer",
        ))
    }
    fn attach(&self, _child: &tokio::process::Child) -> io::Result<()> {
        Ok(())
    }
    fn active(&self) -> io::Result<u32> {
        Ok(0)
    }
}

async fn run_installer(
    app: &AppHandle,
    op: &CoreOperation,
    java_path: Option<&str>,
    stage: &mut OwnedStage,
    bytes: u64,
    installer_sha256: &str,
) -> Result<(), String> {
    op.check()?;
    let _locked_installer = lock_verified_installer(&stage.path, installer_sha256)?;
    let job =
        InstallerJob::new().map_err(|e| format!("Не удалось создать группу установщика: {e}"))?;
    let executable = java_executable(java_path)?;
    let mut cmd = java_command(&executable);
    cmd.current_dir(&stage.path)
        .arg("-jar")
        .arg(INSTALLER_NAME)
        .arg("--installServer")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Не удалось запустить официальный установщик: {e}"))?;
    // The installer can spawn processor subprocesses. Preserve the isolated
    // stage on cancellation/failure instead of removing files they may still use.
    stage.keep = true;
    if let Err(e) = job.attach(&child) {
        let _ = child.kill().await;
        return Err(format!(
            "Не удалось ограничить дочерние процессы установщика: {e}. Рабочая папка: {}",
            stage.path.display()
        ));
    }
    let mut stdout = tokio::spawn(drain_tail(
        child.stdout.take().ok_or("Нет журнала установщика")?,
    ));
    let mut stderr = tokio::spawn(drain_tail(
        child
            .stderr
            .take()
            .ok_or("Нет журнала ошибок установщика")?,
    ));
    op.emit(app, "installing", bytes, Some(bytes));
    let status = tokio::select! {
        _ = op.cancelled() => {
            drop(job);
            let _ = child.kill().await;
            stdout.abort(); stderr.abort();
            return Err(format!("Установка отменена. Рабочие файлы оставлены отдельно: {}", stage.path.display()));
        }
        result = tokio::time::timeout(Duration::from_secs(20 * 60), child.wait()) => {
            match result {
                Ok(Ok(status)) => status,
                Ok(Err(e)) => {
                    drop(job);
                    let _ = child.kill().await;
                    stdout.abort(); stderr.abort();
                    return Err(format!("Не удалось дождаться установщика: {e}. Рабочая папка: {}", stage.path.display()));
                }
                Err(_) => {
                    drop(job);
                    let _ = child.kill().await;
                    stdout.abort(); stderr.abort();
                    return Err(format!("Установщик превысил лимит времени. Рабочая папка: {}", stage.path.display()));
                }
            }
        }
    };
    // Wait for the process group to finish (official installer normally waits
    // for processors). A successful parent exit with active descendants is
    // not yet an installation receipt. Otherwise the job kills remaining children.
    if status.success() {
        let wait_group = async {
            loop {
                if job.active().map_err(|e| e.to_string())? == 0 {
                    return Ok::<(), String>(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let done = tokio::select! {
            _ = op.cancelled() => false,
            r = tokio::time::timeout(Duration::from_secs(10), wait_group) => matches!(r, Ok(Ok(()))),
        };
        if !done {
            drop(job);
            stdout.abort();
            stderr.abort();
            return Err(format!("Дочерние процессы установщика не завершились; установка не опубликована. Рабочая папка: {}", stage.path.display()));
        }
    }
    drop(job);
    // Do not wait indefinitely on captured pipes. Stop detached reader tasks.
    let out = match tokio::time::timeout(Duration::from_secs(3), &mut stdout).await {
        Ok(Ok(out)) => out,
        _ => {
            stdout.abort();
            String::new()
        }
    };
    let err = match tokio::time::timeout(Duration::from_secs(3), &mut stderr).await {
        Ok(Ok(err)) => err,
        _ => {
            stderr.abort();
            String::new()
        }
    };
    if !status.success() {
        let tail = if err.trim().is_empty() { out } else { err };
        let diagnostic = tail
            .lines()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "Официальный установщик завершился с ошибкой ({}).\n{}\nРабочая папка: {}",
            status,
            diagnostic,
            stage.path.display()
        ));
    }
    stage.keep = false;
    Ok(())
}

#[cfg(windows)]
fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;
    let from: Vec<u16> = from
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let to: Vec<u16> = to
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // MoveFileW (unlike rename/MoveFileExW REPLACE_EXISTING) fails if destination exists.
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
#[cfg(not(windows))]
fn move_no_replace(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Managed Forge installer targets Windows",
    ))
}

/// Publish only provider-generated libraries and optional versions directory.
/// Neither installer, generated scripts, nor user_jvm_args.txt are required by
/// the structured launcher; they remain disposable staging files. No overwrite.
fn publish_libraries(stage: &mut OwnedStage, destination: &Path) -> Result<(), String> {
    let mut roots = vec!["libraries"];
    if stage.path.join("versions").exists() {
        roots.push("versions");
    }
    // Receipt is published LAST; a failed move rolls back only our entries.
    roots.push(MANAGED_FORGE_RECEIPT);
    for name in &roots {
        if *name == MANAGED_FORGE_RECEIPT {
            contained_regular_file(&stage.path, name, 64 * 1024)?;
        } else {
            verify_tree(&stage.path.join(name))?;
        }
        match fs::symlink_metadata(destination.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Не удалось проверить путь назначения: {e}")),
            Ok(_) => {
                return Err(format!(
                    "Назначение уже содержит {name}; файлы не перезаписаны."
                ))
            }
        }
    }
    let mut moved = Vec::new();
    for name in roots {
        if let Err(e) = move_no_replace(&stage.path.join(name), &destination.join(name)) {
            let mut rollback_error = None;
            for installed in moved.into_iter().rev() {
                if let Err(err) =
                    move_no_replace(&destination.join(installed), &stage.path.join(installed))
                {
                    rollback_error = Some(err);
                }
            }
            if let Some(err) = rollback_error {
                stage.keep = true;
                return Err(format!("Не удалось полностью отменить перенос собственных файлов установки: {err}. Проверьте {} и {}", destination.display(), stage.path.display()));
            }
            return Err(format!(
                "Не удалось перенести файлы ядра без перезаписи: {e}"
            ));
        }
        moved.push(name);
    }
    Ok(())
}

pub async fn install_forge_core(
    app: &AppHandle,
    request: CoreDownloadRequest,
    op: &CoreOperation,
) -> Result<InstalledCore, String> {
    if !cfg!(windows) {
        return Err("Автоматический Forge/NeoForge запуск поддерживается только на Windows".into());
    }
    if !request.accepts_installer_execution {
        return Err(
            "Подтвердите запуск скачанного официального установщика Forge/NeoForge.".into(),
        );
    }
    let provider = request.provider;
    let mc = request.minecraft_version.as_str();
    let build = request.build_id.as_str();
    let artifact = artifact_for(provider, mc, build)?;
    let relative = expected_argfile(provider, mc, build)?;
    let root = regular_existing_dir(Path::new(&request.working_dir))?;
    validate_destination(&root, provider, mc, build)?;
    op.check()?;
    let java = tokio::select! {
        _ = op.cancelled() => return Err("Установка отменена".into()),
        result = minimum_java_for_minecraft(mc) => result?.ok_or("Не указана необходимая версия Java")?
    };
    if java < 16 {
        return Err("Эта версия требует ручной установки устаревшего ядра".into());
    }
    tokio::select! {
        _ = op.cancelled() => return Err("Установка отменена".into()),
        result = validate_forge_java(request.java_path.as_deref(), java) => result?
    };
    // Confirm the exact selected artifact exists in the official catalog.
    let entries = tokio::select! {
        _ = op.cancelled() => return Err("Установка отменена".into()),
        result = catalog(provider) => result?
    };
    if !entries
        .iter()
        .any(|(version, id, _)| version == mc && id == build)
    {
        return Err("Выбранная сборка не найдена в официальном каталоге Maven".into());
    }
    let client = forge_http()?;
    let url = format!(
        "{}/{artifact}/{}-{artifact}-installer.jar",
        maven_base(provider)?,
        loader_name(provider)?
    );
    let checksum = tokio::select! {
        _ = op.cancelled() => return Err("Установка отменена".into()),
        result = official_checksum(&client, &url) => result?
    };
    let mut stage = OwnedStage::new(&root)?;
    let (downloaded_bytes, sha256, verification) = download_installer(
        app,
        op,
        &client,
        &url,
        &checksum,
        &stage.path.join(INSTALLER_NAME),
    )
    .await?;
    run_installer(
        app,
        op,
        request.java_path.as_deref(),
        &mut stage,
        downloaded_bytes,
        &sha256,
    )
    .await?;
    // The installer can exit 0 without expected output; require the exact
    // generated Windows args file and a non-symlink library tree.
    let args = match read_argfile(&stage.path, &relative) {
        Ok(bytes) => bytes,
        Err(e) => {
            stage.keep = true;
            return Err(format!(
                "{e}. Вывод установщика оставлен в {}",
                stage.path.display()
            ));
        }
    };
    let descriptor = ForgeLaunchMode {
        provider,
        minecraft_version: mc.to_string(),
        build_id: build.to_string(),
        argfile: relative.clone(),
        sha256: sha256_bytes(&args),
        minimum_java: java,
    };
    // No EULA write, no pre-launch scripts, no Minecraft world creation.
    // Check destination and cancellation again just before commit.
    op.check()?;
    let current_root = regular_existing_dir(Path::new(&request.working_dir))?;
    if current_root != root {
        return Err("Папка сервера изменилась в ходе установки".into());
    }
    validate_destination(&root, provider, mc, build)?;
    write_forge_receipt(&stage.path, &descriptor, &sha256, &verification)?;
    op.emit(app, "publishing", downloaded_bytes, Some(downloaded_bytes));
    publish_libraries(&mut stage, &root)?;
    let executable_path = Path::new(&request.working_dir)
        .join(&relative)
        .to_string_lossy()
        .into_owned();
    op.emit(app, "complete", downloaded_bytes, Some(downloaded_bytes));
    Ok(InstalledCore {
        executable_path,
        provider,
        minecraft_version: mc.to_string(),
        build_id: build.to_string(),
        minimum_java: Some(java),
        downloaded_bytes,
        sha256,
        verification,
        launch_mode: CoreLaunchMode::ForgeArgs,
        forge_launch: Some(descriptor),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("serverdock-forge-fixture-{}", Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn write(&self, relative: &str, data: &[u8]) {
            let file = self.0.join(relative);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, data).unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn exact_forge_and_neoforge_version_mapping() {
        assert_eq!(
            parse_artifact(CoreProvider::Forge, "1.20.1-47.4.10"),
            Some(("1.20.1".into(), "47.4.10".into(), true))
        );
        assert_eq!(
            parse_artifact(CoreProvider::NeoForge, "20.2.59"),
            Some(("1.20.2".into(), "20.2.59".into(), true))
        );
        assert_eq!(
            parse_artifact(CoreProvider::NeoForge, "21.0.5-beta"),
            Some(("1.21".into(), "21.0.5-beta".into(), false))
        );
        assert_eq!(
            parse_artifact(CoreProvider::NeoForge, "26.1.0.5-beta"),
            Some(("26.1".into(), "26.1.0.5-beta".into(), false))
        );
        assert_eq!(
            parse_artifact(CoreProvider::NeoForge, "26.1.2.71"),
            Some(("26.1.2".into(), "26.1.2.71".into(), true))
        );
        assert!(parse_artifact(CoreProvider::Forge, "1.16.5-36.2.42").is_none());
        assert!(parse_artifact(CoreProvider::NeoForge, "20.1.1").is_none());
        assert!(artifact_for(CoreProvider::NeoForge, "1.21.1", "21.0.5").is_err());
        assert!(artifact_for(CoreProvider::Forge, "1.20.1", "../../bad").is_err());
        assert!(artifact_for(CoreProvider::Forge, "1.20.1", "47.4.10%2f").is_err());
    }

    #[test]
    fn strict_maven_listing_and_checksum() {
        let xml = "<metadata><versioning><latest>not-an-item</latest><versions><version>1.20.1-47.4.10</version><version>bad&amp;</version></versions></versioning></metadata>";
        assert_eq!(metadata_versions(xml).unwrap(), vec!["1.20.1-47.4.10"]);
        assert!(metadata_versions("<!DOCTYPE x><versions></versions>").is_err());
        assert!(metadata_versions("<versions><version>1.2</versions>").is_err());
        let hash = "a".repeat(64);
        assert_eq!(
            parse_checksum(format!("{hash}  file.jar\n").as_bytes(), 64).unwrap(),
            hash
        );
        assert!(parse_checksum(b"not-a-hash", 64).is_err());
    }

    #[test]
    fn java_version_parser() {
        assert_eq!(
            parse_java_major("openjdk version \"21.0.5\" 2024-10-15"),
            Some(21)
        );
        assert_eq!(parse_java_major("java version \"1.8.0_202\""), Some(8));
        assert_eq!(parse_java_major("openjdk 25.0.1 2026-01-01"), Some(25));
        assert_eq!(parse_java_major("not-java 21"), None);
    }

    #[test]
    fn launch_descriptor_is_exact_hashed_relative_argfile() {
        let f = Fixture::new();
        let relative = expected_argfile(CoreProvider::Forge, "1.20.1", "47.4.10").unwrap();
        let contents = b"-DlibraryDirectory=libraries\ncpw.mods.bootstraplauncher.BootstrapLauncher\n--launchTarget forgeserver\n";
        f.write(&relative, contents);
        let mode = ForgeLaunchMode {
            provider: CoreProvider::Forge,
            minecraft_version: "1.20.1".into(),
            build_id: "47.4.10".into(),
            argfile: relative.clone(),
            sha256: sha256_bytes(contents),
            minimum_java: 17,
        };
        assert_eq!(
            forge_launch_argument(&f.0, &mode).unwrap(),
            format!("@{relative}")
        );
        let mut bad = mode.clone();
        bad.argfile = "../win_args.txt".into();
        assert!(forge_launch_argument(&f.0, &bad).is_err());
        f.write(&relative, b"changed");
        assert!(forge_launch_argument(&f.0, &mode).is_err());
        f.write(&relative, b"@other-file\n");
        bad = mode.clone();
        bad.sha256 = sha256_bytes(b"@other-file\n");
        assert!(forge_launch_argument(&f.0, &bad).is_err());
    }

    #[test]
    fn destination_refuses_existing_or_wrong_pack() {
        let f = Fixture::new();
        let root = regular_existing_dir(&f.0).unwrap();
        assert!(validate_destination(&root, CoreProvider::Forge, "1.20.1", "47.4.10").is_ok());
        f.write("world/level.dat", b"existing world");
        assert!(validate_destination(&root, CoreProvider::Forge, "1.20.1", "47.4.10").is_err());
        f.write(
            MANAGED_PACK_MARKER,
            &serde_json::to_vec(&serde_json::json!({
                "workingDir": f.0,
                "name": "Fixture pack",
                "filesInstalled": 1,
                "minecraftVersion":"1.20.1",
                "loader":"forge",
                "loaderVersion":"47.4.10"
            }))
            .unwrap(),
        );
        assert!(validate_destination(&root, CoreProvider::Forge, "1.20.1", "47.4.10").is_ok());
        assert!(validate_destination(&root, CoreProvider::Forge, "1.20.1", "47.4.11").is_err());
        f.write("libraries/existing.jar", b"preserve");
        assert!(validate_destination(&root, CoreProvider::Forge, "1.20.1", "47.4.10").is_err());
        assert_eq!(
            fs::read(f.0.join("libraries/existing.jar")).unwrap(),
            b"preserve"
        );
    }

    #[test]
    fn managed_forge_receipt_requires_verified_args() {
        let f = Fixture::new();
        assert!(inspect_existing_managed_forge(&f.0).unwrap().is_none());
        let relative = expected_argfile(CoreProvider::NeoForge, "1.21.1", "21.1.70").unwrap();
        let data = b"-DlibraryDirectory=libraries\ncpw.mods.bootstraplauncher.BootstrapLauncher\n--launchTarget neoforgeserver\n";
        f.write(&relative, data);
        let mode = ForgeLaunchMode {
            provider: CoreProvider::NeoForge,
            minecraft_version: "1.21.1".into(),
            build_id: "21.1.70".into(),
            argfile: relative.clone(),
            sha256: sha256_bytes(data),
            minimum_java: 21,
        };
        write_forge_receipt(&f.0, &mode, &"1".repeat(64), "Maven SHA-256").unwrap();
        assert_eq!(
            inspect_existing_managed_forge(&f.0)
                .unwrap()
                .unwrap()
                .argfile,
            relative
        );
        assert!(write_forge_receipt(&f.0, &mode, &"1".repeat(64), "Maven SHA-256").is_err());
        f.write(&relative, b"tampered");
        assert!(inspect_existing_managed_forge(&f.0).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn publish_no_replacement_and_no_scripts() {
        let f = Fixture::new();
        let root = regular_existing_dir(&f.0).unwrap();
        let mut stage = OwnedStage::new(&root).unwrap();
        fs::create_dir(stage.path.join("libraries")).unwrap();
        fs::write(stage.path.join("libraries/lib.jar"), b"new").unwrap();
        fs::write(stage.path.join("run.bat"), b"this is never run").unwrap();
        fs::write(stage.path.join(MANAGED_FORGE_RECEIPT), b"fixture receipt").unwrap();
        fs::create_dir(root.join("libraries")).unwrap();
        fs::write(root.join("libraries/lib.jar"), b"prior").unwrap();
        assert!(publish_libraries(&mut stage, &root).is_err());
        assert_eq!(fs::read(root.join("libraries/lib.jar")).unwrap(), b"prior");
        // Distinct empty destination: test fixture only, no real world.
        let other = Fixture::new();
        let other_root = regular_existing_dir(&other.0).unwrap();
        publish_libraries(&mut stage, &other_root).unwrap();
        assert_eq!(
            fs::read(other_root.join("libraries/lib.jar")).unwrap(),
            b"new"
        );
        assert!(!other_root.join("run.bat").exists());
        assert_eq!(
            fs::read(other_root.join(MANAGED_FORGE_RECEIPT)).unwrap(),
            b"fixture receipt"
        );
    }
}
