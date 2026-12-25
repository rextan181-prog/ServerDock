//! Official server downloads. Catalog responses are data, never shell commands or local paths.
use crate::forge_launcher::{self, ForgeLaunchMode};
use crate::state::AppState;
use reqwest::{Client, Url};
use ring::digest::{self, Context, SHA1_FOR_LEGACY_USE_ONLY, SHA256};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const PAPER: &str = "https://fill.papermc.io/v3/projects/paper";
const PURPUR: &str = "https://api.purpurmc.org/v2/purpur";
const FABRIC: &str = "https://meta.fabricmc.net/v2/versions";
const MAX_METADATA: u64 = 16 * 1024 * 1024;
const MAX_JAR: u64 = 512 * 1024 * 1024;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoreProvider {
    Vanilla,
    Paper,
    Purpur,
    Fabric,
    Forge,
    NeoForge,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreVersion {
    pub minecraft_version: String,
    pub stable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreBuild {
    pub id: String,
    pub label: String,
    pub stable: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreDownloadRequest {
    pub provider: CoreProvider,
    pub minecraft_version: String,
    pub build_id: String,
    pub working_dir: String,
    pub operation_id: String,
    pub paper_contact: Option<String>,
    #[serde(default)]
    pub accepts_eula: bool,
    pub java_path: Option<String>,
    #[serde(default)]
    pub accepts_installer_execution: bool,
    #[serde(default)]
    pub accepts_unknown_java: bool,
}
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CoreLaunchMode {
    Jar,
    ForgeArgs,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledCore {
    pub executable_path: String,
    pub provider: CoreProvider,
    pub minecraft_version: String,
    pub build_id: String,
    pub minimum_java: Option<u32>,
    pub downloaded_bytes: u64,
    pub sha256: String,
    pub verification: String,
    pub launch_mode: CoreLaunchMode,
    pub forge_launch: Option<ForgeLaunchMode>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CoreProgress<'a> {
    operation_id: &'a str,
    stage: &'a str,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
}
type Operations = Mutex<HashMap<String, Arc<AtomicBool>>>;
static OPERATIONS: OnceLock<Operations> = OnceLock::new();
fn operations() -> &'static Operations {
    OPERATIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub struct CoreOperation {
    id: String,
    cancelled: Arc<AtomicBool>,
}
impl CoreOperation {
    pub fn begin(operation_id: &str) -> Result<Self, String> {
        let parsed =
            Uuid::parse_str(operation_id).map_err(|_| "Некорректный ID загрузки".to_string())?;
        let id = parsed.to_string();
        let mut active = operations()
            .lock()
            .map_err(|_| "Ошибка очереди загрузок".to_string())?;
        if active.contains_key(&id) {
            return Err("Эта загрузка уже запущена".into());
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        active.insert(id.clone(), cancelled.clone());
        Ok(Self { id, cancelled })
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    pub fn check(&self) -> Result<(), String> {
        if self.is_cancelled() {
            Err("Загрузка отменена".into())
        } else {
            Ok(())
        }
    }
    pub async fn cancelled(&self) {
        while !self.is_cancelled() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    pub fn emit(
        &self,
        app: &AppHandle,
        stage: &str,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    ) {
        let _ = app.emit(
            "core:progress",
            CoreProgress {
                operation_id: &self.id,
                stage,
                downloaded_bytes,
                total_bytes,
            },
        );
    }
}
impl Drop for CoreOperation {
    fn drop(&mut self) {
        if let Ok(mut active) = operations().lock() {
            if active
                .get(&self.id)
                .is_some_and(|entry| Arc::ptr_eq(entry, &self.cancelled))
            {
                active.remove(&self.id);
            }
        }
    }
}
#[tauri::command]
pub fn cancel_core_download(operation_id: String) -> Result<(), String> {
    let id = Uuid::parse_str(&operation_id)
        .map_err(|_| "Некорректный ID загрузки".to_string())?
        .to_string();
    let active = operations()
        .lock()
        .map_err(|_| "Ошибка очереди загрузок".to_string())?;
    let token = active
        .get(&id)
        .ok_or_else(|| "Загрузка уже завершилась или ещё не началась".to_string())?;
    token.store(true, Ordering::Release);
    Ok(())
}
#[derive(Debug, Copy, Clone)]
enum Origin {
    Mojang,
    Paper,
    Purpur,
    Fabric,
}
fn allowed_url(url: &Url, origin: Origin) -> bool {
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    matches!(
        (origin, url.host_str()),
        (
            Origin::Mojang,
            Some(
                "piston-meta.mojang.com"
                    | "launchermeta.mojang.com"
                    | "piston-data.mojang.com"
                    | "launcher.mojang.com"
            )
        ) | (
            Origin::Paper,
            Some("fill.papermc.io" | "fill-data.papermc.io")
        ) | (
            Origin::Purpur,
            Some("api.purpurmc.org" | "cdn.purpurmc.org" | "downloads.purpurmc.org")
        ) | (
            Origin::Fabric,
            Some("meta.fabricmc.net" | "maven.fabricmc.net")
        )
    )
}
fn checked_url(raw: &str, origin: Origin) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| "Поставщик вернул некорректный URL".to_string())?;
    if !allowed_url(&url, origin) {
        return Err("Адрес вне разрешённых HTTPS-хостов".into());
    }
    Ok(url)
}
fn paper_user_agent(contact: Option<&str>) -> Result<String, String> {
    let contact = contact.map(str::trim).filter(|v| !v.is_empty()).ok_or_else(||
        "PaperMC требует публичный контакт проекта в User-Agent. Укажите официальный публичный HTTPS-адрес проекта.".to_string())?;
    let url =
        Url::parse(contact).map_err(|_| "Укажите публичный HTTPS-адрес проекта".to_string())?;
    let host = url.host_str().unwrap_or("");
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || host.len() > 200
        || !host.contains('.')
        || host.parse::<std::net::IpAddr>().is_ok()
        || host.ends_with(".local")
        || host.ends_with(".localhost")
        || host.ends_with(".internal")
        || contact.len() > 250
        || !contact.is_ascii()
        || contact
            .chars()
            .any(|c| c.is_ascii_control() || c.is_ascii_whitespace() || c == '(' || c == ')')
    {
        return Err(
            "Нужен публичный HTTPS-адрес проекта без параметров, пароля и локального IP".into(),
        );
    }
    Ok(format!(
        "ServerDock/{} ({})",
        env!("CARGO_PKG_VERSION"),
        contact
    ))
}
fn client(origin: Origin, paper_contact: Option<&str>) -> Result<Client, String> {
    let ua = if matches!(origin, Origin::Paper) {
        paper_user_agent(paper_contact)?
    } else {
        format!("ServerDock/{}", env!("CARGO_PKG_VERSION"))
    };
    Client::builder()
        .user_agent(ua)
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(600))
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 4 || !allowed_url(attempt.url(), origin) {
                attempt.error("Редирект за пределы поставщика")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|e| format!("Не удалось настроить HTTPS: {e}"))
}
async fn read_metadata(c: &Client, url: &str, origin: Origin) -> Result<Vec<u8>, String> {
    let url = checked_url(url, origin)?;
    let mut res = c
        .get(url)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|_| "Не удалось получить каталог. Проверьте сеть и повторите.".to_string())?;
    if !res.status().is_success() {
        return Err(format!(
            "Поставщик вернул HTTP {}. Повторите позже или выберите другое ядро.",
            res.status()
        ));
    }
    if res.content_length().is_some_and(|n| n > MAX_METADATA) {
        return Err("Каталог слишком большой".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|_| "Ошибка чтения каталога".to_string())?
    {
        if bytes.len() as u64 + chunk.len() as u64 > MAX_METADATA {
            return Err("Каталог слишком большой".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
async fn read_json(c: &Client, url: &str, origin: Origin) -> Result<Value, String> {
    serde_json::from_slice(&read_metadata(c, url, origin).await?)
        .map_err(|_| "Неизвестный формат каталога".to_string())
}
fn release_version(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.split('.').all(|part| {
            !part.is_empty() && part.len() <= 5 && part.bytes().all(|b| b.is_ascii_digit())
        })
}
fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && !s.ends_with('.')
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
}
fn numeric_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_digit())
}
fn valid_hash(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn id_string(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::to_string)
        .or_else(|| v.as_u64().map(|n| n.to_string()))
}
fn parse_numeric_version(s: &str) -> Vec<u32> {
    s.split('.')
        .map(|x| x.parse::<u32>().unwrap_or(0))
        .collect()
}
fn fabric_launcher_supported(s: &str) -> bool {
    if !identifier(s) || s.len() > 64 {
        return false;
    }
    let main = s.split('-').next().unwrap_or(s);
    let mut parts = main.split('.').map(str::parse::<u32>);
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => major > 0 || minor >= 12,
        _ => false,
    }
}
fn sorted_versions(mut versions: Vec<CoreVersion>) -> Vec<CoreVersion> {
    versions.sort_by_key(|a| std::cmp::Reverse(parse_numeric_version(&a.minecraft_version)));
    versions.dedup_by(|a, b| a.minecraft_version == b.minecraft_version);
    versions
}

#[derive(Debug, Deserialize)]
struct MojangManifest {
    versions: Vec<MojangVersion>,
}
#[derive(Debug, Deserialize)]
struct MojangVersion {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    url: String,
    sha1: String,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MojangDetail {
    id: String,
    #[serde(default)]
    downloads: HashMap<String, MojangDownload>,
    java_version: Option<MojangJava>,
}
#[derive(Debug, Deserialize)]
struct MojangDownload {
    url: String,
    sha1: String,
    size: u64,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MojangJava {
    major_version: u32,
}
async fn mojang_manifest(c: &Client) -> Result<MojangManifest, String> {
    let bytes = read_metadata(c, MANIFEST, Origin::Mojang).await?;
    serde_json::from_slice(&bytes).map_err(|_| "Неизвестный формат каталога Mojang".to_string())
}
fn decode_mojang_detail(entry: &MojangVersion, bytes: &[u8]) -> Result<MojangDetail, String> {
    if !valid_hash(&entry.sha1, 40)
        || !hex::encode(digest::digest(&SHA1_FOR_LEGACY_USE_ONLY, bytes).as_ref())
            .eq_ignore_ascii_case(&entry.sha1)
    {
        return Err("SHA-1 метаданных Mojang не совпал".into());
    }
    let details: MojangDetail = serde_json::from_slice(bytes)
        .map_err(|_| "Неизвестный формат версии Mojang".to_string())?;
    if details.id != entry.id {
        return Err("Версия в метаданных Mojang не совпадает".into());
    }
    Ok(details)
}
async fn mojang_detail(version: &str) -> Result<MojangDetail, String> {
    if !release_version(version) {
        return Err("Выберите релиз Minecraft из каталога".into());
    }
    let c = client(Origin::Mojang, None)?;
    let manifest = mojang_manifest(&c).await?;
    let entry = manifest
        .versions
        .into_iter()
        .find(|e| e.id == version && e.kind == "release")
        .ok_or_else(|| "Релиз отсутствует в официальном каталоге Minecraft".to_string())?;
    let bytes = read_metadata(&c, &entry.url, Origin::Mojang).await?;
    decode_mojang_detail(&entry, &bytes)
}
fn mojang_java(details: &MojangDetail) -> Option<u32> {
    details
        .java_version
        .as_ref()
        .map(|v| v.major_version)
        .filter(|n| *n >= 8 && *n <= 100)
}
pub async fn minimum_java_for_minecraft(minecraft_version: &str) -> Result<Option<u32>, String> {
    Ok(mojang_java(&mojang_detail(minecraft_version).await?))
}
fn paper_java_recommendation(version: &str) -> Option<u32> {
    // Paper official getting-started version table (Java recommendations).
    let p = parse_numeric_version(version);
    match (p.first().copied(), p.get(1).copied(), p.get(2).copied()) {
        (Some(26), Some(minor), _) if minor >= 1 => Some(25),
        (Some(1), Some(20 | 21), _) => Some(21),
        (Some(1), Some(17..=19), _) => Some(17),
        (Some(1), Some(16), Some(5)) => Some(16),
        (Some(1), Some(12..=16), _) => Some(11),
        (Some(1), Some(7..=11), _) => Some(8),
        _ => None,
    }
}
fn max_java(a: Option<u32>, b: Option<u32>) -> Option<u32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

#[tauri::command]
pub async fn core_requirements(
    provider: CoreProvider,
    minecraft_version: String,
) -> Result<Option<u32>, String> {
    let java = minimum_java_for_minecraft(&minecraft_version).await?;
    Ok(
        if matches!(provider, CoreProvider::Paper | CoreProvider::Purpur) {
            max_java(java, paper_java_recommendation(&minecraft_version))
        } else {
            java
        },
    )
}
#[tauri::command]
pub async fn core_java_status(java_path: Option<String>) -> Result<Option<u32>, String> {
    tokio::task::spawn_blocking(move || crate::server_doctor::inspect_java(java_path.as_deref()).1)
        .await
        .map_err(|_| "Не удалось прочитать локальные метаданные Java".to_string())
}
fn validate_java_preflight(
    required: Option<u32>,
    detected: Option<u32>,
    accepts_unknown: bool,
) -> Result<(), String> {
    match (required,detected){
        (Some(required),Some(actual)) if required!=actual=>Err(format!("Для выбранного ядра нужна Java {required}, выбрана Java {actual}. Укажите совместимую установку.")),
        (Some(_),Some(_))=>Ok(()),
        _ if accepts_unknown=>Ok(()),
        _=>Err("Совместимую версию Java не удалось подтвердить. Выберите подходящую Java или явно подтвердите подготовку файлов без проверки.".into()),
    }
}
/// Used before downloading a combined modpack. Reads JDK release metadata only.
pub async fn core_java_preflight(request: &CoreDownloadRequest) -> Result<Option<u32>, String> {
    let required = core_requirements(request.provider, request.minecraft_version.clone()).await?;
    let (_, actual) = crate::server_doctor::inspect_java(request.java_path.as_deref());
    validate_java_preflight(required, actual, request.accepts_unknown_java)?;
    Ok(required)
}

fn paper_versions_value(v: &Value) -> Result<Vec<CoreVersion>, String> {
    let versions = v
        .get("versions")
        .and_then(Value::as_object)
        .ok_or_else(|| "Неизвестный формат Paper Fill".to_string())?;
    Ok(sorted_versions(
        versions
            .values()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| release_version(s))
            .map(|s| CoreVersion {
                minecraft_version: s.into(),
                stable: true,
            })
            .collect(),
    ))
}
fn purpur_versions_value(v: &Value) -> Result<Vec<CoreVersion>, String> {
    let versions = v
        .get("versions")
        .and_then(Value::as_array)
        .ok_or_else(|| "Неизвестный формат Purpur".to_string())?;
    Ok(sorted_versions(
        versions
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| release_version(s))
            .map(|s| CoreVersion {
                minecraft_version: s.into(),
                stable: true,
            })
            .collect(),
    ))
}
fn fabric_versions_value(v: &Value) -> Result<Vec<CoreVersion>, String> {
    let versions = v
        .as_array()
        .ok_or_else(|| "Неизвестный формат Fabric Meta".to_string())?;
    Ok(sorted_versions(
        versions
            .iter()
            .filter(|v| v.get("stable").and_then(Value::as_bool) == Some(true))
            .filter_map(|v| v.get("version").and_then(Value::as_str))
            .filter(|s| release_version(s))
            .map(|s| CoreVersion {
                minecraft_version: s.into(),
                stable: true,
            })
            .collect(),
    ))
}
fn paper_builds_value(v: &Value) -> Result<Vec<CoreBuild>, String> {
    let builds = v
        .as_array()
        .ok_or_else(|| "Неизвестный формат списка сборок Paper".to_string())?;
    let mut out: Vec<CoreBuild> = builds
        .iter()
        .filter(|b| b["channel"].as_str() == Some("STABLE"))
        .filter(|b| b["downloads"]["server:default"]["url"].is_string())
        .filter_map(|b| id_string(&b["id"]))
        .filter(|id| numeric_id(id))
        .map(|id| CoreBuild {
            label: format!("Сборка {id}"),
            id,
            stable: true,
        })
        .collect();
    out.sort_by_key(|b| std::cmp::Reverse(b.id.parse::<u64>().unwrap_or(0)));
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}
fn purpur_builds_value(v: &Value) -> Result<Vec<CoreBuild>, String> {
    let builds = v["builds"]["all"]
        .as_array()
        .ok_or_else(|| "Неизвестный формат списка сборок Purpur".to_string())?;
    let mut out: Vec<CoreBuild> = builds
        .iter()
        .filter_map(id_string)
        .filter(|s| numeric_id(s))
        .map(|id| CoreBuild {
            label: format!("Сборка {id}"),
            id,
            stable: true,
        })
        .collect();
    out.sort_by_key(|b| std::cmp::Reverse(b.id.parse::<u64>().unwrap_or(0)));
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}
fn fabric_builds_value(v: &Value) -> Result<Vec<CoreBuild>, String> {
    let builds = v
        .as_array()
        .ok_or_else(|| "Неизвестный формат списка загрузчиков Fabric".to_string())?;
    let mut out = Vec::new();
    for b in builds {
        if let Some(id) = b["loader"]["version"]
            .as_str()
            .filter(|s| fabric_launcher_supported(s))
        {
            let stable = b["loader"]["stable"].as_bool().unwrap_or(false);
            out.push(CoreBuild {
                id: id.into(),
                label: format!("Loader {id}{}", if stable { "" } else { " (предрелиз)" }),
                stable,
            });
        }
    }
    out.sort_by_key(|b| !b.stable);
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}
#[tauri::command]
pub async fn core_versions(
    provider: CoreProvider,
    paper_contact: Option<String>,
) -> Result<Vec<CoreVersion>, String> {
    match provider {
        CoreProvider::Vanilla => {
            let c = client(Origin::Mojang, None)?;
            Ok(sorted_versions(
                mojang_manifest(&c)
                    .await?
                    .versions
                    .into_iter()
                    .filter(|v| v.kind == "release" && release_version(&v.id))
                    .map(|v| CoreVersion {
                        minecraft_version: v.id,
                        stable: true,
                    })
                    .collect(),
            ))
        }
        CoreProvider::Paper => {
            let c = client(Origin::Paper, paper_contact.as_deref())?;
            paper_versions_value(&read_json(&c, PAPER, Origin::Paper).await?)
        }
        CoreProvider::Purpur => {
            let c = client(Origin::Purpur, None)?;
            purpur_versions_value(&read_json(&c, PURPUR, Origin::Purpur).await?)
        }
        CoreProvider::Fabric => {
            let c = client(Origin::Fabric, None)?;
            fabric_versions_value(&read_json(&c, &format!("{FABRIC}/game"), Origin::Fabric).await?)
        }
        CoreProvider::Forge | CoreProvider::NeoForge => {
            forge_launcher::forge_versions(provider).await
        }
    }
}
#[tauri::command]
pub async fn core_builds(
    provider: CoreProvider,
    minecraft_version: String,
    paper_contact: Option<String>,
) -> Result<Vec<CoreBuild>, String> {
    if !release_version(&minecraft_version) {
        return Err("Некорректная версия Minecraft".into());
    }
    match provider {
        CoreProvider::Vanilla => {
            let details = mojang_detail(&minecraft_version).await?;
            if !details.downloads.contains_key("server") {
                return Ok(Vec::new());
            }
            Ok(vec![CoreBuild {
                id: minecraft_version.clone(),
                label: format!("Vanilla {minecraft_version}"),
                stable: true,
            }])
        }
        CoreProvider::Paper => {
            let c = client(Origin::Paper, paper_contact.as_deref())?;
            paper_builds_value(
                &read_json(
                    &c,
                    &format!("{PAPER}/versions/{minecraft_version}/builds"),
                    Origin::Paper,
                )
                .await?,
            )
        }
        CoreProvider::Purpur => {
            let c = client(Origin::Purpur, None)?;
            purpur_builds_value(
                &read_json(&c, &format!("{PURPUR}/{minecraft_version}"), Origin::Purpur).await?,
            )
        }
        CoreProvider::Fabric => {
            let c = client(Origin::Fabric, None)?;
            fabric_builds_value(
                &read_json(
                    &c,
                    &format!("{FABRIC}/loader/{minecraft_version}"),
                    Origin::Fabric,
                )
                .await?,
            )
        }
        CoreProvider::Forge | CoreProvider::NeoForge => {
            forge_launcher::forge_builds(provider, &minecraft_version).await
        }
    }
}
#[derive(Clone, Debug)]
enum ExpectedHash {
    Sha1(String),
    Sha256(String),
    Md5(String),
    NoPublisherHash,
}
struct ResolvedCore {
    origin: Origin,
    url: String,
    filename: String,
    expected_size: Option<u64>,
    expected_hash: ExpectedHash,
    minimum_java: Option<u32>,
}
fn paper_resolve_build(
    v: &Value,
    version: &str,
    build: &str,
    java: Option<u32>,
) -> Result<ResolvedCore, String> {
    if id_string(&v["id"]).as_deref() != Some(build) || v["channel"].as_str() != Some("STABLE") {
        return Err("Выбранная стабильная сборка Paper недоступна".into());
    }
    let asset = &v["downloads"]["server:default"];
    let url = asset["url"]
        .as_str()
        .ok_or_else(|| "Paper не вернул ссылку на серверный JAR".to_string())?;
    checked_url(url, Origin::Paper)?;
    let hash = asset["checksums"]["sha256"]
        .as_str()
        .filter(|s| valid_hash(s, 64))
        .ok_or_else(|| "Paper не опубликовал SHA-256".to_string())?;
    let expected_size = asset["size"]
        .as_u64()
        .filter(|n| *n > 0 && *n <= MAX_JAR)
        .ok_or_else(|| "Paper вернул некорректный размер JAR".to_string())?;
    Ok(ResolvedCore {
        origin: Origin::Paper,
        url: url.into(),
        filename: format!("paper-{version}-{build}.jar"),
        expected_size: Some(expected_size),
        expected_hash: ExpectedHash::Sha256(hash.into()),
        minimum_java: java,
    })
}
fn purpur_resolve_build(
    v: &Value,
    version: &str,
    build: &str,
    java: Option<u32>,
) -> Result<ResolvedCore, String> {
    if v["version"].as_str() != Some(version)
        || id_string(&v["build"]).as_deref() != Some(build)
        || v["result"].as_str() != Some("SUCCESS")
    {
        return Err("Сборка Purpur не была успешно опубликована".into());
    }
    let hash = v["md5"]
        .as_str()
        .filter(|s| valid_hash(s, 32))
        .ok_or_else(|| "Purpur не опубликовал MD5 этой сборки".to_string())?;
    Ok(ResolvedCore {
        origin: Origin::Purpur,
        url: format!("{PURPUR}/{version}/{build}/download"),
        filename: format!("purpur-{version}-{build}.jar"),
        expected_size: None,
        expected_hash: ExpectedHash::Md5(hash.into()),
        minimum_java: java,
    })
}
async fn resolve_core(
    provider: CoreProvider,
    minecraft_version: &str,
    build_id: &str,
    paper_contact: Option<&str>,
) -> Result<ResolvedCore, String> {
    if !release_version(minecraft_version) {
        return Err("Некорректная версия Minecraft".into());
    }
    let details = mojang_detail(minecraft_version).await?;
    let java = mojang_java(&details);
    match provider {
        CoreProvider::Vanilla => {
            if build_id != minecraft_version {
                return Err("Сборка Vanilla должна соответствовать выбранному релизу".into());
            }
            let server = details
                .downloads
                .get("server")
                .ok_or_else(|| "Для этой версии не опубликован серверный JAR".to_string())?;
            checked_url(&server.url, Origin::Mojang)?;
            if !valid_hash(&server.sha1, 40) || server.size == 0 || server.size > MAX_JAR {
                return Err("Некорректный размер или SHA-1 серверного файла".into());
            }
            Ok(ResolvedCore {
                origin: Origin::Mojang,
                url: server.url.clone(),
                filename: format!("vanilla-{minecraft_version}.jar"),
                expected_size: Some(server.size),
                expected_hash: ExpectedHash::Sha1(server.sha1.clone()),
                minimum_java: java,
            })
        }
        CoreProvider::Paper => {
            if !numeric_id(build_id) {
                return Err("Некорректный номер сборки Paper".into());
            }
            let c = client(Origin::Paper, paper_contact)?;
            let build = read_json(
                &c,
                &format!("{PAPER}/versions/{minecraft_version}/builds/{build_id}"),
                Origin::Paper,
            )
            .await?;
            paper_resolve_build(
                &build,
                minecraft_version,
                build_id,
                max_java(java, paper_java_recommendation(minecraft_version)),
            )
        }
        CoreProvider::Purpur => {
            if !numeric_id(build_id) {
                return Err("Некорректный номер сборки Purpur".into());
            }
            let c = client(Origin::Purpur, None)?;
            let build = read_json(
                &c,
                &format!("{PURPUR}/{minecraft_version}/{build_id}"),
                Origin::Purpur,
            )
            .await?;
            purpur_resolve_build(
                &build,
                minecraft_version,
                build_id,
                max_java(java, paper_java_recommendation(minecraft_version)),
            )
        }
        CoreProvider::Fabric => {
            if !fabric_launcher_supported(build_id) {
                return Err(
                    "Старый Fabric Loader требует ручной установки (нужен 0.12.0 или новее)".into(),
                );
            }
            let c = client(Origin::Fabric, None)?;
            let loaders = fabric_builds_value(
                &read_json(
                    &c,
                    &format!("{FABRIC}/loader/{minecraft_version}"),
                    Origin::Fabric,
                )
                .await?,
            )?;
            if !loaders.iter().any(|b| b.id == build_id) {
                return Err("Fabric Loader отсутствует для выбранной версии".into());
            }
            let installers = read_json(&c, &format!("{FABRIC}/installer"), Origin::Fabric).await?;
            let installer = installers
                .as_array()
                .and_then(|versions| {
                    versions
                        .iter()
                        .find(|v| v["stable"].as_bool() == Some(true))
                })
                .and_then(|v| v["version"].as_str())
                .filter(|s| identifier(s))
                .ok_or_else(|| "Fabric не вернул стабильную версию launcher".to_string())?;
            let url =
                format!("{FABRIC}/loader/{minecraft_version}/{build_id}/{installer}/server/jar");
            Ok(ResolvedCore {
                origin: Origin::Fabric,
                url,
                filename: format!("fabric-{minecraft_version}-{build_id}-{installer}.jar"),
                expected_size: None,
                expected_hash: ExpectedHash::NoPublisherHash,
                minimum_java: java,
            })
        }
        _ => Err("Этот загрузчик требует отдельного installer".into()),
    }
}

#[cfg(windows)]
fn reject_reparse(path: &Path) -> Result<(), String> {
    use std::os::windows::fs::MetadataExt;
    for ancestor in path.ancestors() {
        // FILE_ATTRIBUTE_REPARSE_POINT; reject both junctions and symlinks before writing.
        let metadata = fs::symlink_metadata(ancestor)
            .map_err(|_| "Не удалось проверить рабочую папку".to_string())?;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err("Выберите обычную папку, а не символическую ссылку или junction".into());
        }
    }
    Ok(())
}
#[cfg(not(windows))]
fn reject_reparse(path: &Path) -> Result<(), String> {
    for ancestor in path.ancestors() {
        if fs::symlink_metadata(ancestor)
            .map_err(|e| e.to_string())?
            .file_type()
            .is_symlink()
        {
            return Err("Выберите обычную рабочую папку".into());
        }
    }
    Ok(())
}
fn canonical_working_dir(raw: &str) -> Result<PathBuf, String> {
    let path = Path::new(raw.trim());
    if !path.is_absolute() || path.parent().is_none() || !path.is_dir() {
        return Err("Выберите существующую отдельную рабочую папку сервера".into());
    }
    reject_reparse(path)?;
    let root = fs::canonicalize(path).map_err(|e| format!("Рабочая папка недоступна: {e}"))?;
    if root.parent().is_none() {
        return Err("Нельзя устанавливать ядро в корень диска".into());
    }
    Ok(root)
}

fn provider_name(provider: CoreProvider) -> &'static str {
    match provider {
        CoreProvider::Vanilla => "vanilla",
        CoreProvider::Paper => "paper",
        CoreProvider::Purpur => "purpur",
        CoreProvider::Fabric => "fabric",
        CoreProvider::Forge => "forge",
        CoreProvider::NeoForge => "neoforge",
    }
}
/// Prepared pack metadata constrains the exact server software and version.
/// Unmanaged nonempty folders belong to manual import, not fresh-core installation.
fn validate_pack_core(
    root: &Path,
    provider: CoreProvider,
    minecraft_version: &str,
    build_id: &str,
) -> Result<(), String> {
    let path = root.join(".serverdock-modpack.json");
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if !meta.is_file() || meta.len() > 256 * 1024 {
                return Err("Некорректный файл метаданных модпака".into());
            }
            reject_reparse(&path)?;
            let mut bytes = Vec::new();
            File::open(&path)
                .map_err(|e| format!("Метаданные модпака недоступны: {e}"))?
                .take(256 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() > 256 * 1024 {
                return Err("Метаданные модпака слишком большие".into());
            }
            let marker: Value = serde_json::from_slice(&bytes)
                .map_err(|_| "Некорректные метаданные модпака".to_string())?;
            if marker["minecraftVersion"].as_str() != Some(minecraft_version)
                || marker["loader"].as_str() != Some(provider_name(provider))
            {
                return Err("Поставщик или версия Minecraft не совпадает с требованиями установленного модпака".into());
            }
            if provider == CoreProvider::Vanilla {
                if build_id != minecraft_version || !marker["loaderVersion"].is_null() {
                    return Err("Версия Vanilla не совпадает с модпаком".into());
                }
            } else if marker["loaderVersion"].as_str() != Some(build_id) {
                return Err("Версия загрузчика не совпадает с требованиями модпака. Автоматическая замена запрещена.".into());
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut dir = fs::read_dir(root)
                .map_err(|e| format!("Не удалось проверить рабочую папку: {e}"))?;
            match dir.next() {
                None=>Ok(()),
                Some(Ok(_))=>Err("Рабочая папка не пуста. Для существующего сервера используйте импорт или выберите новую пустую папку.".into()),
                Some(Err(e))=>Err(format!("Не удалось проверить рабочую папку: {e}")),
            }
        }
        Err(e) => Err(format!("Не удалось проверить метаданные модпака: {e}")),
    }
}

fn target_filename(root: &Path, filename: &str) -> Result<PathBuf, String> {
    if !identifier(filename) || !filename.ends_with(".jar") {
        return Err("Некорректное имя серверного файла".into());
    }
    let path = root.join(filename);
    if fs::symlink_metadata(&path).is_ok() {
        return Err(format!(
            "Файл {filename} уже существует. Выберите другую папку или укажите его вручную."
        ));
    }
    Ok(path)
}
struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
#[cfg(windows)]
mod md5_os {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Security::Cryptography::*;
    pub struct Md5 {
        algorithm: BCRYPT_ALG_HANDLE,
        hash: BCRYPT_HASH_HANDLE,
        _buffer: Vec<u8>,
    }
    impl Md5 {
        pub fn new() -> Result<Self, String> {
            let mut algorithm = null_mut();
            if unsafe {
                BCryptOpenAlgorithmProvider(&mut algorithm, BCRYPT_MD5_ALGORITHM, null(), 0)
            } < 0
            {
                return Err("Windows не поддерживает проверку MD5 Purpur".into());
            }
            let mut length = 0u32;
            let mut output = 0u32;
            let status = unsafe {
                BCryptGetProperty(
                    algorithm,
                    BCRYPT_OBJECT_LENGTH,
                    (&mut length as *mut u32).cast::<u8>(),
                    4,
                    &mut output,
                    0,
                )
            };
            if status < 0 || output != 4 || length == 0 || length > 1024 * 1024 {
                unsafe { BCryptCloseAlgorithmProvider(algorithm, 0) };
                return Err("Ошибка проверки MD5 Purpur".into());
            }
            let mut buffer = vec![0u8; length as usize];
            let mut hash = null_mut();
            if unsafe {
                BCryptCreateHash(
                    algorithm,
                    &mut hash,
                    buffer.as_mut_ptr(),
                    length,
                    null(),
                    0,
                    0,
                )
            } < 0
            {
                unsafe { BCryptCloseAlgorithmProvider(algorithm, 0) };
                return Err("Ошибка создания MD5 Purpur".into());
            }
            Ok(Self {
                algorithm,
                hash,
                _buffer: buffer,
            })
        }
        pub fn update(&mut self, bytes: &[u8]) -> Result<(), String> {
            if unsafe { BCryptHashData(self.hash, bytes.as_ptr(), bytes.len() as u32, 0) } < 0 {
                Err("Ошибка вычисления MD5".into())
            } else {
                Ok(())
            }
        }
        pub fn finish(&mut self) -> Result<String, String> {
            let mut out = [0u8; 16];
            if unsafe { BCryptFinishHash(self.hash, out.as_mut_ptr(), 16, 0) } < 0 {
                Err("Ошибка завершения MD5".into())
            } else {
                Ok(hex::encode(out))
            }
        }
    }
    impl Drop for Md5 {
        fn drop(&mut self) {
            unsafe {
                BCryptDestroyHash(self.hash);
                BCryptCloseAlgorithmProvider(self.algorithm, 0);
            }
        }
    }
}
#[cfg(not(windows))]
mod md5_os {
    pub struct Md5;
    impl Md5 {
        pub fn new() -> Result<Self, String> {
            Err("Проверка MD5 Purpur доступна в Windows".into())
        }
        pub fn update(&mut self, _: &[u8]) -> Result<(), String> {
            Err("MD5 недоступен".into())
        }
        pub fn finish(&mut self) -> Result<String, String> {
            Err("MD5 недоступен".into())
        }
    }
}
fn verify_jar(
    path: &Path,
    expected: ExpectedHash,
    expected_size: Option<u64>,
    cancelled: &AtomicBool,
) -> Result<(String, String, u64), String> {
    let mut file = File::open(path).map_err(|e| format!("Не удалось прочитать JAR: {e}"))?;
    let mut sha256 = Context::new(&SHA256);
    let mut sha1 = if matches!(expected, ExpectedHash::Sha1(_)) {
        Some(Context::new(&SHA1_FOR_LEGACY_USE_ONLY))
    } else {
        None
    };
    let mut md5 = if matches!(expected, ExpectedHash::Md5(_)) {
        Some(md5_os::Md5::new()?)
    } else {
        None
    };
    let mut bytes = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err("Загрузка отменена".into());
        }
        let n = file
            .read(&mut buffer)
            .map_err(|e| format!("Ошибка чтения JAR: {e}"))?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        if bytes > MAX_JAR {
            return Err("Слишком большой JAR".into());
        }
        sha256.update(&buffer[..n]);
        if let Some(ref mut sha) = sha1 {
            sha.update(&buffer[..n]);
        }
        if let Some(ref mut md) = md5 {
            md.update(&buffer[..n])?;
        }
    }
    if bytes == 0 || expected_size.is_some_and(|n| bytes != n) {
        return Err("Размер скачанного JAR не совпадает".into());
    }
    let sha256 = hex::encode(sha256.finish().as_ref());
    let verification = match expected {
        ExpectedHash::Sha1(want) => {
            let got = sha1
                .take()
                .map(|c| hex::encode(c.finish().as_ref()))
                .ok_or_else(|| "Ошибка SHA-1".to_string())?;
            if !got.eq_ignore_ascii_case(&want) {
                return Err("SHA-1 не совпал; файл не установлен".into());
            }
            "publisher-sha1"
        }
        ExpectedHash::Sha256(want) => {
            if !sha256.eq_ignore_ascii_case(&want) {
                return Err("SHA-256 не совпал; файл не установлен".into());
            }
            "publisher-sha256"
        }
        ExpectedHash::Md5(want) => {
            let got = md5
                .as_mut()
                .ok_or_else(|| "Ошибка MD5".to_string())?
                .finish()?;
            if !got.eq_ignore_ascii_case(&want) {
                return Err("MD5 не совпал; файл не установлен".into());
            }
            "publisher-md5-legacy"
        }
        ExpectedHash::NoPublisherHash => "https-jar-structure-local-sha256",
    };
    // Not sufficient to prove a JAR is safe; rejects HTML/error pages and truncated archives.
    let mut archive = zip::ZipArchive::new(File::open(path).map_err(|e| e.to_string())?)
        .map_err(|_| "Скачанный файл не является корректным JAR".to_string())?;
    {
        let manifest = archive
            .by_name("META-INF/MANIFEST.MF")
            .map_err(|_| "В JAR отсутствует манифест".to_string())?;
        if manifest.size() > 256 * 1024 {
            return Err("Некорректный манифест JAR".into());
        }
        let mut text = String::new();
        manifest
            .take(256 * 1024)
            .read_to_string(&mut text)
            .map_err(|_| "Ошибка чтения манифеста JAR".to_string())?;
        if !text.lines().any(|line| {
            line.strip_prefix("Main-Class:")
                .is_some_and(|s| !s.trim().is_empty())
        }) {
            return Err("В скачанном JAR отсутствует точка запуска".into());
        }
    }
    Ok((sha256, verification.into(), bytes))
}
fn publish_no_clobber(part: &Path, target: &Path) -> Result<(), String> {
    // A hard link is atomic and never replaces an existing pathname.
    fs::hard_link(part, target).map_err(|e| format!("Не удалось сохранить JAR без перезаписи: {e}"))
}
async fn install_direct(
    app: &AppHandle,
    req: CoreDownloadRequest,
    op: &CoreOperation,
) -> Result<InstalledCore, String> {
    let root = canonical_working_dir(&req.working_dir)?;
    op.emit(app, "resolving", 0, None);
    let resolved = tokio::select! {
        result=resolve_core(req.provider,&req.minecraft_version,&req.build_id,req.paper_contact.as_deref())=>result?,
        _=op.cancelled()=>return Err("Загрузка отменена".into()),
    };
    let (_, actual_java) = crate::server_doctor::inspect_java(req.java_path.as_deref());
    validate_java_preflight(resolved.minimum_java, actual_java, req.accepts_unknown_java)?;
    let target = target_filename(&root, &resolved.filename)?;
    let part_path = root.join(format!(".serverdock-core-{}.part", Uuid::new_v4()));
    let c = client(resolved.origin, req.paper_contact.as_deref())?;
    let url = checked_url(&resolved.url, resolved.origin)?;
    let mut response = tokio::select! {
        result=c.get(url).header("Accept-Encoding","identity").send()=>result.map_err(|_|"Не удалось загрузить файл ядра".to_string())?,
        _=op.cancelled()=>return Err("Загрузка отменена".into()),
    };
    if !response.status().is_success() {
        return Err(format!(
            "Не удалось загрузить JAR: HTTP {}",
            response.status()
        ));
    }
    let content_length = response.content_length();
    if content_length.is_some_and(|n| n > MAX_JAR)
        || matches!((content_length,resolved.expected_size),(Some(a),Some(b)) if a!=b)
    {
        return Err("Размер ответа поставщика не совпадает с метаданными".into());
    }
    let total = resolved.expected_size.or(content_length);
    // Guard is created only after CREATE_NEW succeeds so another file is never removed.
    let raw_file = tokio::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&part_path)
        .await
        .map_err(|e| format!("Не удалось создать временный файл: {e}"))?;
    let part = TempFile(part_path);
    let mut file = raw_file;
    let mut downloaded = 0u64;
    let mut reported = 0u64;
    op.emit(app, "downloading", downloaded, total);
    loop {
        let chunk = tokio::select! {
            result=response.chunk()=>result.map_err(|_|"Загрузка ядра прервана".to_string())?,
            _=op.cancelled()=>return Err("Загрузка отменена".into()),
        };
        let Some(chunk) = chunk else {
            break;
        };
        downloaded += chunk.len() as u64;
        if downloaded > MAX_JAR || total.is_some_and(|n| downloaded > n) {
            return Err("Файл превысил ожидаемый размер".into());
        }
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("Не удалось записать JAR: {e}"))?;
        if downloaded.saturating_sub(reported) >= 256 * 1024 || total == Some(downloaded) {
            op.emit(app, "downloading", downloaded, total);
            reported = downloaded;
        }
    }
    if total.is_some_and(|n| downloaded != n) {
        return Err("Загрузка неполная".into());
    }
    file.sync_all()
        .await
        .map_err(|e| format!("Ошибка записи JAR: {e}"))?;
    drop(file);
    op.emit(app, "verifying", downloaded, total);
    let verify_path = part.0.clone();
    let expected = resolved.expected_hash.clone();
    let length = resolved.expected_size;
    let cancelled = op.cancelled.clone();
    let (sha256, verification, downloaded_bytes) =
        tokio::task::spawn_blocking(move || verify_jar(&verify_path, expected, length, &cancelled))
            .await
            .map_err(|_| "Не удалось проверить JAR".to_string())??;
    op.check()?;
    if canonical_working_dir(&req.working_dir)? != root {
        return Err("Рабочая папка изменилась во время загрузки".into());
    }
    publish_no_clobber(&part.0, &target)?;
    op.emit(app, "completed", downloaded_bytes, Some(downloaded_bytes));
    let executable_path = Path::new(req.working_dir.trim())
        .join(&resolved.filename)
        .to_string_lossy()
        .into_owned();
    Ok(InstalledCore {
        executable_path,
        provider: req.provider,
        minecraft_version: req.minecraft_version,
        build_id: req.build_id,
        minimum_java: resolved.minimum_java,
        downloaded_bytes,
        sha256,
        verification,
        launch_mode: CoreLaunchMode::Jar,
        forge_launch: None,
    })
}

pub async fn install_core(
    app: &AppHandle,
    request: CoreDownloadRequest,
) -> Result<InstalledCore, String> {
    if !request.accepts_eula {
        return Err("Сначала ознакомьтесь с Minecraft EULA и подтвердите условия загрузки".into());
    }
    let working_dir = canonical_working_dir(&request.working_dir)?;
    validate_pack_core(
        &working_dir,
        request.provider,
        &request.minecraft_version,
        &request.build_id,
    )?;
    let op = CoreOperation::begin(&request.operation_id)?;
    op.emit(app, "resolving", 0, None);
    let result = match request.provider {
        CoreProvider::Forge | CoreProvider::NeoForge => {
            forge_launcher::install_forge_core(app, request, &op).await
        }
        _ => install_direct(app, request, &op).await,
    };
    if result.is_err() {
        op.emit(
            app,
            if op.is_cancelled() {
                "cancelled"
            } else {
                "failed"
            },
            0,
            None,
        );
    }
    result
}
#[tauri::command]
pub async fn download_core(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    request: CoreDownloadRequest,
) -> Result<InstalledCore, String> {
    // Wrapper for a new profile, never a live server or another pending install.
    let _reservation = state
        .reserve_install(Path::new(&request.working_dir))
        .await?;
    install_core(&app, request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn fake_jar(root: &Path) -> PathBuf {
        let path = root.join("fixture.jar");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        zip.start_file(
            "META-INF/MANIFEST.MF",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"Manifest-Version: 1.0\r\nMain-Class: test.Main\r\n\r\n")
            .unwrap();
        zip.finish().unwrap();
        path
    }
    fn temp_dir() -> PathBuf {
        let p = std::env::temp_dir().join(format!("serverdock-core-test-{}", Uuid::new_v4()));
        fs::create_dir(&p).unwrap();
        p
    }
    #[test]
    fn metadata_url_allowlist() {
        assert!(checked_url(
            "https://piston-data.mojang.com/v1/objects/abc/server.jar",
            Origin::Mojang
        )
        .is_ok());
        for url in [
            "http://piston-data.mojang.com/a",
            "https://piston-data.mojang.com.evil.test/a",
            "https://user@piston-data.mojang.com/a",
            "https://piston-data.mojang.com:444/a",
            "https://127.0.0.1/a",
        ] {
            assert!(checked_url(url, Origin::Mojang).is_err());
        }
        assert!(checked_url(
            "https://fill-data.papermc.io/v1/objects/a/paper.jar",
            Origin::Paper
        )
        .is_ok());
        assert!(checked_url(
            "https://fill-data.papermc.io/v1/objects/a/paper.jar",
            Origin::Mojang
        )
        .is_err());
    }
    #[test]
    fn validate_input_and_paper_contact() {
        for value in ["../1.21", "1.21/evil", "1..2", "1.21-beta", "1.21."] {
            assert!(!release_version(value));
        }
        assert!(release_version("26.4.1"));
        assert!(!identifier(".."));
        assert!(!identifier("a/b.jar"));
        assert!(!identifier("a:stream"));
        assert!(!numeric_id("latest"));
        assert!(numeric_id("2416"));
        assert!(paper_user_agent(None).is_err());
        assert!(paper_user_agent(Some("https://127.0.0.1/x")).is_err());
        assert!(paper_user_agent(Some("https://example.org/project?key=x")).is_err());
        assert!(paper_user_agent(Some("https://example.org/project"))
            .unwrap()
            .contains("ServerDock/"));
    }
    #[test]
    fn mojang_metadata_hash_and_id() {
        let bytes = b"{\"id\":\"1.21.4\",\"downloads\":{},\"javaVersion\":{\"majorVersion\":21}}";
        let entry = MojangVersion {
            id: "1.21.4".into(),
            kind: "release".into(),
            url: MANIFEST.into(),
            sha1: hex::encode(digest::digest(&SHA1_FOR_LEGACY_USE_ONLY, bytes).as_ref()),
        };
        assert_eq!(
            mojang_java(&decode_mojang_detail(&entry, bytes).unwrap()),
            Some(21)
        );
        assert!(decode_mojang_detail(&entry, b"{}").is_err());
    }
    #[test]
    fn provider_catalog_fixtures() {
        let paper =
            serde_json::json!({"versions":{"1.21":["1.21.4","1.21.3-pre1"],"26.1":["26.1.1"]}});
        assert_eq!(
            paper_versions_value(&paper)
                .unwrap()
                .iter()
                .map(|v| v.minecraft_version.as_str())
                .collect::<Vec<_>>(),
            vec!["26.1.1", "1.21.4"]
        );
        let paper_builds = serde_json::json!([{"id":10,"channel":"STABLE","downloads":{"server:default":{"url":"https://fill-data.papermc.io/test"}}},{"id":11,"channel":"EXPERIMENTAL","downloads":{"server:default":{"url":"https://fill-data.papermc.io/test"}}}]);
        assert_eq!(paper_builds_value(&paper_builds).unwrap()[0].id, "10");
        assert_eq!(paper_builds_value(&paper_builds).unwrap().len(), 1);
        let purpur = serde_json::json!({"builds":{"latest":"2416","all":["2415","2416","latest"]}});
        assert_eq!(purpur_builds_value(&purpur).unwrap()[0].id, "2416");
        let fabric = serde_json::json!([{"loader":{"version":"0.11.0","stable":true}},{"loader":{"version":"0.16.0","stable":true}},{"loader":{"version":"0.17.0-beta.1","stable":false}}]);
        assert_eq!(fabric_builds_value(&fabric).unwrap().len(), 2);
        assert!(fabric_builds_value(&fabric).unwrap()[0].stable);
    }
    #[test]
    fn exact_build_and_hash_required() {
        let paper = serde_json::json!({"id":10,"channel":"STABLE","downloads":{"server:default":{"url":"https://fill-data.papermc.io/a","checksums":{"sha256":"a".repeat(64)},"size":123}}});
        assert!(paper_resolve_build(&paper, "1.21.4", "10", Some(21)).is_ok());
        assert!(paper_resolve_build(&paper, "1.21.4", "11", Some(21)).is_err());
        let purpur = serde_json::json!({"version":"1.21.4","build":"2416","result":"SUCCESS","md5":"b".repeat(32)});
        assert!(purpur_resolve_build(&purpur, "1.21.4", "2416", Some(21)).is_ok());
        assert!(purpur_resolve_build(&purpur, "1.21.5", "2416", Some(21)).is_err());
    }
    #[test]
    fn hash_and_jar_validation_no_execution() {
        let dir = temp_dir();
        let path = fake_jar(&dir);
        let data = fs::read(&path).unwrap();
        let sha = hex::encode(digest::digest(&SHA256, &data).as_ref());
        let flag = AtomicBool::new(false);
        assert_eq!(
            verify_jar(
                &path,
                ExpectedHash::Sha256(sha.clone()),
                Some(data.len() as u64),
                &flag
            )
            .unwrap()
            .0,
            sha
        );
        assert!(verify_jar(&path, ExpectedHash::Sha256("0".repeat(64)), None, &flag).is_err());
        assert!(verify_jar(&path, ExpectedHash::NoPublisherHash, Some(1), &flag).is_err());
        let html = dir.join("html.jar");
        fs::write(&html, b"<html>not a jar</html>").unwrap();
        assert!(verify_jar(&html, ExpectedHash::NoPublisherHash, None, &flag).is_err());
        assert!(verify_jar(
            &path,
            ExpectedHash::NoPublisherHash,
            None,
            &AtomicBool::new(true)
        )
        .is_err());
        fs::remove_file(path).unwrap();
        fs::remove_file(html).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn publish_never_clobbers_existing() {
        let dir = temp_dir();
        let source = dir.join("source.part");
        let target = dir.join("target.jar");
        fs::write(&source, b"new").unwrap();
        fs::write(&target, b"old").unwrap();
        assert!(publish_no_clobber(&source, &target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old");
        fs::remove_file(&target).unwrap();
        publish_no_clobber(&source, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        fs::remove_file(source).unwrap();
        fs::remove_file(target).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn pack_core_selection_is_exact_and_unmanaged_nonempty_is_rejected() {
        let dir = temp_dir();
        assert!(validate_pack_core(&dir, CoreProvider::Fabric, "1.21.4", "0.16.0").is_ok());
        let ordinary = dir.join("old-world.dat");
        fs::write(&ordinary, b"fixture").unwrap();
        assert!(validate_pack_core(&dir, CoreProvider::Fabric, "1.21.4", "0.16.0").is_err());
        let marker = dir.join(".serverdock-modpack.json");
        fs::write(
            &marker,
            b"{\"minecraftVersion\":\"1.21.4\",\"loader\":\"fabric\",\"loaderVersion\":\"0.16.0\"}",
        )
        .unwrap();
        assert!(validate_pack_core(&dir, CoreProvider::Fabric, "1.21.4", "0.16.0").is_ok());
        assert!(validate_pack_core(&dir, CoreProvider::Fabric, "1.21.4", "0.17.0").is_err());
        assert!(validate_pack_core(&dir, CoreProvider::Forge, "1.21.4", "0.16.0").is_err());
        assert!(validate_pack_core(&dir, CoreProvider::Fabric, "1.21.5", "0.16.0").is_err());
        fs::write(
            &marker,
            b"{\"minecraftVersion\":\"1.21.4\",\"loader\":\"vanilla\",\"loaderVersion\":null}",
        )
        .unwrap();
        assert!(validate_pack_core(&dir, CoreProvider::Vanilla, "1.21.4", "1.21.4").is_ok());
        assert!(validate_pack_core(&dir, CoreProvider::Vanilla, "1.21.4", "latest").is_err());
        fs::write(&marker, b"{not json}").unwrap();
        assert!(validate_pack_core(&dir, CoreProvider::Vanilla, "1.21.4", "1.21.4").is_err());
        fs::remove_file(marker).unwrap();
        fs::remove_file(ordinary).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn java_preflight_never_allows_known_mismatch() {
        assert!(validate_java_preflight(Some(21), Some(21), false).is_ok());
        assert!(validate_java_preflight(Some(21), Some(17), true).is_err());
        assert!(validate_java_preflight(Some(21), Some(25), true).is_err());
        assert!(validate_java_preflight(Some(21), None, false).is_err());
        assert!(validate_java_preflight(Some(21), None, true).is_ok());
        assert!(validate_java_preflight(None, Some(21), false).is_err());
    }

    #[test]
    fn operation_cancel_and_reuse() {
        let id = Uuid::new_v4().to_string();
        let op = CoreOperation::begin(&id).unwrap();
        assert!(CoreOperation::begin(&id).is_err());
        cancel_core_download(id.clone()).unwrap();
        assert!(op.check().is_err());
        drop(op);
        assert!(CoreOperation::begin(&id).is_ok());
    }
    #[cfg(windows)]
    #[test]
    fn operating_system_md5_known_vector() {
        let mut md5 = md5_os::Md5::new().unwrap();
        md5.update(b"abc").unwrap();
        assert_eq!(md5.finish().unwrap(), "900150983cd24fb0d6963f7d28e17f72");
    }
}
