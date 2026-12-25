//! Server-side catalog, verified downloads, exclusive staging and cancellation.
#[path = "modpack_updates.rs"]
pub mod updates;
use crate::core_catalog::{self, CoreDownloadRequest, CoreLaunchMode, CoreProvider, InstalledCore};
use reqwest::{Client, Url};
use ring::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY, SHA512};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use uuid::Uuid;
use zip::ZipArchive;
const MR: &str = "https://api.modrinth.com/v2";
const CF: &str = "https://api.curseforge.com/v1";
const PAGE: u32 = 20;
const MAX_JSON: u64 = 32 * 1024 * 1024;
const MAX_INDEX: u64 = 16 * 1024 * 1024;
// .mrpack files contain embedded assets as well as a small JSON manifest.
const MAX_ARCHIVE: u64 = 4 * 1024 * 1024 * 1024;
const MAX_CENTRAL_DIRECTORY: u64 = 64 * 1024 * 1024;
const TEMP_HEADROOM: u64 = 64 * 1024 * 1024;
const MR_CACHE_TTL: Duration = Duration::from_secs(600);
const MAX_FILE: u64 = 4 * 1024 * 1024 * 1024;
const MAX_TOTAL: u64 = 12 * 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 50_000;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackProvider {
    Modrinth,
    Curseforge,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackSearchInput {
    provider: PackProvider,
    #[serde(default)]
    query: String,
    game_version: Option<String>,
    loader: Option<String>,
    #[serde(default)]
    offset: u32,
    curseforge_key: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackSearchPage {
    hits: Vec<PackHit>,
    total: u64,
    offset: u32,
    limit: u32,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PackHit {
    provider: PackProvider,
    id: String,
    title: String,
    description: String,
    downloads: u64,
    game_versions: Vec<String>,
    loaders: Vec<String>,
    url: String,
    author: String,
    server_support: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackVersionQuery {
    provider: PackProvider,
    project_id: String,
    game_version: Option<String>,
    loader: Option<String>,
    curseforge_key: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackVersion {
    id: String,
    name: String,
    version_number: String,
    game_versions: Vec<String>,
    loaders: Vec<String>,
    release_type: String,
    server_pack_available: Option<bool>,
}
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackSelection {
    provider: PackProvider,
    project_id: String,
    version_id: String,
    curseforge_key: Option<String>,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackOptionalFile {
    path: String,
    size: u64,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackInspection {
    provider: PackProvider,
    project_id: String,
    version_id: String,
    name: String,
    minecraft_version: String,
    loader: String,
    loader_version: Option<String>,
    required_files: usize,
    optional_files: Vec<PackOptionalFile>,
    excluded_client_files: usize,
    installable: bool,
    warnings: Vec<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackInstallRequest {
    selection: PackSelection,
    target_dir: String,
    operation_id: String,
    #[serde(default)]
    selected_optional_paths: Vec<String>,
    expected_minecraft_version: String,
    expected_loader: String,
    expected_loader_version: Option<String>,
    core: CoreDownloadRequest,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPack {
    pub working_dir: String,
    pub minecraft_version: String,
    pub loader: String,
    pub loader_version: Option<String>,
    pub name: String,
    pub files_installed: usize,
    pub warnings: Vec<String>,
    pub core: Option<InstalledCore>,
    pub java_path: Option<String>,
    pub accepts_eula: bool,
    pub server_port: u16,
}
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct PackProgress {
    operation_id: String,
    stage: String,
    completed: usize,
    total: usize,
    message: String,
}
#[derive(Clone, Deserialize)]
struct MrHashes {
    sha1: String,
    sha512: String,
}
#[derive(Clone, Deserialize)]
struct MrEnv {
    client: String,
    server: String,
}
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MrFile {
    path: String,
    hashes: MrHashes,
    env: Option<MrEnv>,
    downloads: Vec<String>,
    file_size: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MrIndex {
    format_version: u32,
    game: String,
    name: String,
    version_id: String,
    files: Vec<MrFile>,
    dependencies: BTreeMap<String, String>,
}
#[derive(Clone, PartialEq, Eq)]
struct Artifact {
    urls: Vec<String>,
    size: u64,
    sha1: String,
    sha512: Option<String>,
}
enum PackContent {
    Mr {
        archive: VerifiedArchive,
        artifact: Artifact,
        files: Vec<MrFile>,
    },
    Cf {
        server: Option<Artifact>,
    },
}
struct Prepared {
    info: PackInspection,
    content: PackContent,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or_default().into()
}
fn n(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

fn vecstr(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_owned))
        .collect()
}
fn arr<'a>(v: &'a Value, k: &str) -> Result<&'a Vec<Value>, String> {
    v.get(k)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("Некорректный ответ каталога: {k}"))
}
fn id(value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        Err("Некорректный ID каталога".into())
    } else {
        Ok(())
    }
}
fn cfid(value: &str) -> Result<u64, String> {
    value
        .parse::<u32>()
        .ok()
        .filter(|x| *x > 0)
        .map(u64::from)
        .ok_or("Некорректный CurseForge ID".into())
}
fn ver(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b'+'))
}
fn filter(q: &str, g: Option<&str>, l: Option<&str>, offset: u32) -> Result<(), String> {
    if q.len() > 250
        || q.chars().any(char::is_control)
        || offset > 9980
        || g.is_some_and(|x| !ver(x))
        || l.is_some_and(|x| !matches!(x, "vanilla" | "fabric" | "forge" | "neoforge" | "quilt"))
    {
        Err("Некорректный запрос".into())
    } else {
        Ok(())
    }
}
fn qp(k: &str, v: impl ToString) -> (String, String) {
    (k.into(), v.to_string())
}
fn cfloader(l: &str) -> Option<&str> {
    match l {
        "forge" => Some("1"),
        "fabric" => Some("4"),
        "quilt" => Some("5"),
        "neoforge" => Some("6"),
        _ => None,
    }
}
fn cfkey(key: Option<&str>) -> Result<reqwest::header::HeaderValue, String> {
    let key = key.unwrap_or("").trim();
    if key.is_empty() {
        return Err("Для CurseForge нужен собственный одобренный API-ключ. Без него скачайте официальный server pack вручную.".into());
    }
    if key.len() > 512 {
        return Err("Некорректный API-ключ".into());
    }
    let mut h = reqwest::header::HeaderValue::from_str(key)
        .map_err(|_| "Некорректный API-ключ".to_string())?;
    h.set_sensitive(true);
    Ok(h)
}
async fn api(
    provider: PackProvider,
    path: &str,
    params: &[(String, String)],
    key: Option<&str>,
) -> Result<Value, String> {
    let client = Client::builder()
        .user_agent("ServerDock/0.1.0")
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(50))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Ошибка создания клиента")?;
    let base = if provider == PackProvider::Modrinth {
        MR
    } else {
        CF
    };
    let mut req = client.get(format!("{base}{path}")).query(params);
    if provider == PackProvider::Curseforge {
        req = req.header("x-api-key", cfkey(key)?);
    }
    let mut res = req
        .send()
        .await
        .map_err(|_| "Каталог недоступен. Проверьте сеть.")?;
    if res.status().as_u16() == 429 {
        return Err("Каталог ограничил частоту запросов. Повторите позже.".into());
    }
    if !res.status().is_success() {
        return Err(format!(
            "Каталог вернул HTTP {}. Проверьте доступ.",
            res.status().as_u16()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|_| "Не удалось прочитать ответ каталога")?
    {
        if bytes.len() as u64 + chunk.len() as u64 > MAX_JSON {
            return Err("Ответ каталога слишком большой".into());
        }
        bytes.extend(chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "Некорректный ответ каталога".into())
}
fn mrsupport(v: &Value) -> Option<String> {
    let e = s(v, "environment");
    if !e.is_empty() {
        Some(e)
    } else {
        let e = s(v, "server_side");
        (!e.is_empty()).then_some(e)
    }
}
fn clientonly(v: &Value) -> bool {
    matches!(
        mrsupport(v).as_deref(),
        Some("unsupported" | "client_only" | "singleplayer_only")
    )
}
fn mrloaders(v: &Value) -> Vec<String> {
    let mut a = vecstr(v, "loaders");
    if a.is_empty() {
        a = vecstr(v, "categories")
            .into_iter()
            .filter(|l| {
                matches!(
                    l.as_str(),
                    "forge" | "fabric" | "quilt" | "neoforge" | "vanilla"
                )
            })
            .collect();
    }
    a
}
fn cfgames(v: &Value) -> Vec<String> {
    vecstr(v, "gameVersions")
        .into_iter()
        .filter(|x| x.starts_with("1.") && ver(x))
        .collect()
}
fn cfloaders(v: &Value) -> Vec<String> {
    vecstr(v, "gameVersions")
        .into_iter()
        .map(|x| x.to_ascii_lowercase())
        .filter(|x| matches!(x.as_str(), "forge" | "fabric" | "quilt" | "neoforge"))
        .collect()
}
fn cfrelease(x: u64) -> String {
    match x {
        1 => "release",
        2 => "beta",
        3 => "alpha",
        _ => "unknown",
    }
    .into()
}
async fn cfclass(key: Option<&str>) -> Result<u64, String> {
    let x = api(
        PackProvider::Curseforge,
        "/categories",
        &[qp("gameId", 432), qp("classesOnly", true)],
        key,
    )
    .await?;
    arr(&x, "data")?
        .iter()
        .find(|c| {
            c.get("isClass") == Some(&Value::Bool(true))
                && (s(c, "slug") == "modpacks" || s(c, "name").eq_ignore_ascii_case("modpacks"))
        })
        .map(|c| n(c, "id"))
        .filter(|x| *x > 0)
        .ok_or("CurseForge: класс сборок не найден".into())
}
async fn cfproject(project: u64, key: Option<&str>) -> Result<Value, String> {
    let class = cfclass(key).await?;
    let v = api(
        PackProvider::Curseforge,
        &format!("/mods/{project}"),
        &[],
        key,
    )
    .await?;
    let p = v.get("data").ok_or("CurseForge: сборка не найдена")?;
    if n(p, "classId") != class || p.get("allowModDistribution") == Some(&Value::Bool(false)) {
        return Err("Сборка недоступна через официальный API CurseForge".into());
    }
    Ok(p.clone())
}

#[tauri::command]
pub async fn modpack_search(input: PackSearchInput) -> Result<PackSearchPage, String> {
    filter(
        &input.query,
        input.game_version.as_deref(),
        input.loader.as_deref(),
        input.offset,
    )?;
    let (hits, total) = match input.provider {
        PackProvider::Modrinth => {
            let mut facets = vec![vec!["project_type:modpack".to_owned()]];
            if let Some(game) = &input.game_version {
                facets.push(vec![format!("versions:{game}")]);
            }
            if let Some(loader) = &input.loader {
                facets.push(vec![format!("categories:{loader}")]);
            }
            let x = api(
                input.provider,
                "/search",
                &[
                    qp("query", input.query.trim()),
                    qp("facets", serde_json::json!(facets)),
                    qp("limit", PAGE),
                    qp("offset", input.offset),
                ],
                None,
            )
            .await?;
            let hits = arr(&x, "hits")?
                .iter()
                .filter_map(|p| {
                    let pid = s(p, "project_id");
                    if id(&pid).is_err() {
                        return None;
                    }
                    let slug = s(p, "slug");
                    let part = if id(&slug).is_ok() { slug } else { pid.clone() };
                    Some(PackHit {
                        provider: input.provider,
                        id: pid,
                        title: s(p, "title"),
                        description: s(p, "description"),
                        downloads: n(p, "downloads"),
                        game_versions: vecstr(p, "versions"),
                        loaders: mrloaders(p),
                        url: format!("https://modrinth.com/modpack/{part}"),
                        author: s(p, "author"),
                        server_support: mrsupport(p),
                    })
                })
                .collect();
            (hits, n(&x, "total_hits"))
        }
        PackProvider::Curseforge => {
            let key = input.curseforge_key.as_deref();
            let class = cfclass(key).await?;
            let mut params = vec![
                qp("gameId", 432),
                qp("classId", class),
                qp("searchFilter", input.query.trim()),
                qp("pageSize", PAGE),
                qp("index", input.offset),
            ];
            if let Some(game) = &input.game_version {
                params.push(qp("gameVersion", game));
            }
            if let Some(loader) = input.loader.as_deref().and_then(cfloader) {
                params.push(qp("modLoaderType", loader));
            }
            let x = api(input.provider, "/mods/search", &params, key).await?;
            let hits = arr(&x, "data")?
                .iter()
                .filter_map(|p| {
                    let pid = n(p, "id");
                    if pid == 0 || p.get("allowModDistribution") == Some(&Value::Bool(false)) {
                        return None;
                    }
                    let author = p
                        .get("authors")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .map(|a| s(a, "name"))
                        .unwrap_or_default();
                    let mut games = Vec::new();
                    let mut loaders = Vec::new();
                    if let Some(a) = p.get("latestFiles").and_then(Value::as_array) {
                        for f in a {
                            for g in cfgames(f) {
                                if !games.contains(&g) {
                                    games.push(g);
                                }
                            }
                            for l in cfloaders(f) {
                                if !loaders.contains(&l) {
                                    loaders.push(l);
                                }
                            }
                        }
                    }
                    let slug = s(p, "slug");
                    let url = if id(&slug).is_ok() {
                        format!("https://www.curseforge.com/minecraft/modpacks/{slug}")
                    } else {
                        "https://www.curseforge.com/minecraft/modpacks".into()
                    };
                    Some(PackHit {
                        provider: input.provider,
                        id: pid.to_string(),
                        title: s(p, "name"),
                        description: s(p, "summary"),
                        downloads: n(p, "downloadCount"),
                        game_versions: games,
                        loaders,
                        url,
                        author,
                        server_support: None,
                    })
                })
                .collect();
            (
                hits,
                x.pointer("/pagination/totalCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            )
        }
    };
    Ok(PackSearchPage {
        hits,
        total,
        offset: input.offset,
        limit: PAGE,
    })
}
#[tauri::command]
pub async fn modpack_versions(input: PackVersionQuery) -> Result<Vec<PackVersion>, String> {
    filter(
        "",
        input.game_version.as_deref(),
        input.loader.as_deref(),
        0,
    )?;
    match input.provider {
        PackProvider::Modrinth => {
            id(&input.project_id)?;
            let mut params = vec![qp("include_changelog", false)];
            if let Some(game) = &input.game_version {
                params.push(qp("game_versions", serde_json::json!([game])));
            }
            if let Some(loader) = &input.loader {
                params.push(qp("loaders", serde_json::json!([loader])));
            }
            let x = api(
                input.provider,
                &format!("/project/{}/version", input.project_id),
                &params,
                None,
            )
            .await?;
            Ok(x.as_array()
                .ok_or("Некорректный список версий")?
                .iter()
                .filter(|v| !clientonly(v))
                .filter_map(|v| {
                    let vid = s(v, "id");
                    if id(&vid).is_err()
                        || !v.get("files").and_then(Value::as_array).is_some_and(|a| {
                            a.iter().any(|f| s(f, "filename").ends_with(".mrpack"))
                        })
                    {
                        return None;
                    }
                    Some(PackVersion {
                        id: vid,
                        name: s(v, "name"),
                        version_number: s(v, "version_number"),
                        game_versions: vecstr(v, "game_versions"),
                        loaders: mrloaders(v),
                        release_type: s(v, "version_type"),
                        server_pack_available: Some(true),
                    })
                })
                .take(300)
                .collect())
        }

        PackProvider::Curseforge => {
            let pid = cfid(&input.project_id)?;
            let key = input.curseforge_key.as_deref();
            cfproject(pid, key).await?;
            let mut params = vec![qp("pageSize", 50)];
            if let Some(game) = &input.game_version {
                params.push(qp("gameVersion", game));
            }
            if let Some(loader) = input.loader.as_deref().and_then(cfloader) {
                params.push(qp("modLoaderType", loader));
            }
            let mut out = Vec::new();
            for page in 0..5 {
                let mut query = params.clone();
                query.push(qp("index", page * 50));
                let x = api(input.provider, &format!("/mods/{pid}/files"), &query, key).await?;
                let rows = arr(&x, "data")?;
                for v in rows {
                    if v.get("isServerPack") == Some(&Value::Bool(true))
                        || v.get("isAvailable") == Some(&Value::Bool(false))
                        || n(v, "id") == 0
                    {
                        continue;
                    }
                    out.push(PackVersion {
                        id: n(v, "id").to_string(),
                        name: s(v, "displayName"),
                        version_number: s(v, "fileName"),
                        game_versions: cfgames(v),
                        loaders: cfloaders(v),
                        release_type: cfrelease(n(v, "releaseType")),
                        server_pack_available: Some(n(v, "serverPackFileId") > 0),
                    });
                }
                if rows.len() < 50 {
                    break;
                }
            }
            Ok(out)
        }
    }
}

fn allowed(url: &Url, p: PackProvider, redirect: bool) -> bool {
    if url.scheme() != "https"
        || url.username() != ""
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return false;
    }
    match (p, url.host_str().unwrap_or_default()) {
        (
            PackProvider::Modrinth,
            "cdn.modrinth.com" | "github.com" | "raw.githubusercontent.com" | "gitlab.com",
        ) => true,
        (
            PackProvider::Modrinth,
            "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com",
        ) => redirect,
        (
            PackProvider::Curseforge,
            "media.forgecdn.net" | "edge.forgecdn.net" | "mediafilez.forgecdn.net",
        ) => true,
        _ => false,
    }
}
fn download_client(p: PackProvider) -> Result<Client, String> {
    Client::builder()
        .user_agent("ServerDock/0.1.0")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(40))
        .timeout(Duration::from_secs(1800))
        .redirect(reqwest::redirect::Policy::custom(move |a| {
            if a.previous().len() >= 5 || !allowed(a.url(), p, true) {
                a.error("Forbidden redirect")
            } else {
                a.follow()
            }
        }))
        .build()
        .map_err(|_| "Не удалось создать загрузчик".into())
}
fn hash_valid(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|c| c.is_ascii_hexdigit())
}
fn validate_art(a: &Artifact, p: PackProvider) -> Result<(), String> {
    if a.size == 0
        || a.size > MAX_FILE
        || !hash_valid(&a.sha1, 40)
        || (p == PackProvider::Modrinth && a.sha512.as_deref().is_none_or(|x| !hash_valid(x, 128)))
        || a.sha512.as_deref().is_some_and(|x| !hash_valid(x, 128))
    {
        return Err("Нет корректного размера или контрольных сумм файла".into());
    }
    if !a
        .urls
        .iter()
        .filter_map(|u| Url::parse(u).ok())
        .any(|u| allowed(&u, p, false))
    {
        return Err("Нет разрешённого HTTPS-адреса загрузки".into());
    }
    Ok(())
}
fn check_art(a: &Artifact, size: u64, sha1: Context, sha512: Context) -> Result<(), String> {
    if size != a.size
        || !a
            .sha1
            .eq_ignore_ascii_case(&hex::encode(sha1.finish().as_ref()))
        || a.sha512.as_deref().is_some_and(|expected| {
            !expected.eq_ignore_ascii_case(&hex::encode(sha512.finish().as_ref()))
        })
    {
        Err("Размер или контрольная сумма файла не совпали".into())
    } else {
        Ok(())
    }
}
fn cancelled(flag: &AtomicBool) -> Result<(), String> {
    if flag.load(Ordering::Acquire) {
        Err("Установка отменена".into())
    } else {
        Ok(())
    }
}
async fn wait_cancel(flag: &AtomicBool) {
    while !flag.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}
async fn response(
    client: &Client,
    url: &str,
    p: PackProvider,
    a: &Artifact,
    flag: &AtomicBool,
) -> Result<reqwest::Response, String> {
    let url = Url::parse(url).map_err(|_| "Некорректная ссылка загрузки")?;
    if !allowed(&url, p, false) {
        return Err("Недопустимый домен загрузки".into());
    }
    let res = tokio::select! {v=client.get(url).send()=>v.map_err(|_|"Ошибка загрузки файла")?,_=wait_cancel(flag)=>return Err("Установка отменена".into())};
    if !res.status().is_success() {
        return Err(format!(
            "Загрузка недоступна: HTTP {}",
            res.status().as_u16()
        ));
    }
    if res.content_length().is_some_and(|n| n != a.size) {
        return Err("Некорректный размер загрузки".into());
    }
    Ok(res)
}
fn ioe(e: std::io::Error) -> String {
    format!("Ошибка файловой системы: {e}")
}
async fn download(
    p: PackProvider,
    a: &Artifact,
    target: &Path,
    flag: &AtomicBool,
) -> Result<(), String> {
    download_report(p, a, target, flag, |_, _| {}).await
}
async fn download_report(
    p: PackProvider,
    a: &Artifact,
    target: &Path,
    flag: &AtomicBool,
    mut report: impl FnMut(u64, u64),
) -> Result<(), String> {
    validate_art(a, p)?;
    let client = download_client(p)?;
    let parent = target.parent().ok_or("Нет папки назначения")?;
    fs::create_dir_all(parent).map_err(ioe)?;
    if target.try_exists().map_err(ioe)? {
        return Err("Конфликт путей в сборке".into());
    }
    let mut last = "Нет доступной ссылки".to_string();
    for url in &a.urls {
        cancelled(flag)?;
        let part = parent.join(format!(".serverdock-download-{}.part", Uuid::new_v4()));
        let mut file = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&part)
            .await
            .map_err(ioe)?;
        let result=async{
            let mut res=response(&client,url,p,a,flag).await?;let mut size=0u64;let mut d1=Context::new(&SHA1_FOR_LEGACY_USE_ONLY);let mut d512=Context::new(&SHA512);let mut last_report=Instant::now();report(0,a.size);
            loop{let chunk=tokio::select!{c=res.chunk()=>c.map_err(|_|"Соединение прервано")?,_=wait_cancel(flag)=>return Err("Установка отменена".into())};let Some(chunk)=chunk else{break;};
                size=size.checked_add(chunk.len() as u64).ok_or("Переполнение размера")?;
                if size>a.size{return Err("Файл превысил ожидаемый размер".into());}d1.update(&chunk);d512.update(&chunk);file.write_all(&chunk).await.map_err(ioe)?;if last_report.elapsed()>=Duration::from_millis(180){report(size,a.size);last_report=Instant::now();}}
            check_art(a,size,d1,d512)?;file.flush().await.map_err(ioe)?;file.sync_all().await.map_err(ioe)?;cancelled(flag)?;report(size,a.size);Ok(())
        }.await;
        drop(file);
        match result {
            Ok(()) => {
                let committed = move_noclobber(&part, target);
                if committed.is_err() {
                    let _ = fs::remove_file(&part);
                }
                return committed;
            }
            Err(e) => {
                last = e;
                let _ = fs::remove_file(&part);
            }
        }
    }
    cancelled(flag)?;
    Err(last)
}
// Exclusive temporary archive. Hold the verified read-only handle through ZIP parsing;
// on Windows DELETE_ON_CLOSE also releases large files if the app exits mid-inspection.
struct VerifiedArchive {
    dir: PathBuf,
    file: Option<File>,
}
impl VerifiedArchive {
    fn create(parent: &Path) -> Result<Self, String> {
        let parent = parent.canonicalize().map_err(ioe)?;
        let dir = parent.join(format!(".serverdock-archive-{}", Uuid::new_v4()));
        fs::create_dir(&dir).map_err(ioe)?;
        Ok(Self { dir, file: None })
    }
    fn path(&self) -> PathBuf {
        self.dir.join("pack.zip")
    }
    fn open(&mut self) -> Result<(), String> {
        let path = self.path();
        let m = fs::symlink_metadata(&path).map_err(ioe)?;
        if !m.is_file() || is_reparse(&m) {
            return Err("Архив подменён ссылкой".into());
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ,
            };
            options
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
        }
        self.file = Some(options.open(&path).map_err(ioe)?);
        Ok(())
    }
    fn reader(&self) -> Result<File, String> {
        self.file
            .as_ref()
            .ok_or("Архив ещё не проверен")?
            .try_clone()
            .map_err(ioe)
    }
}
impl Drop for VerifiedArchive {
    fn drop(&mut self) {
        self.file.take();
        // Never recurse into an unknown directory or follow links; only remove files in our UUID folder.
        if self
            .dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(".serverdock-archive-"))
            && fs::symlink_metadata(&self.dir).is_ok_and(|m| m.is_dir() && !is_reparse(&m))
        {
            let _ = fs::remove_file(self.path());
            if let Ok(entries) = fs::read_dir(&self.dir) {
                for entry in entries.flatten() {
                    let n = entry.file_name();
                    let n = n.to_string_lossy();
                    if n.starts_with(".serverdock-download-")
                        && n.ends_with(".part")
                        && entry.file_type().is_ok_and(|t| t.is_file())
                    {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
            let _ = fs::remove_dir(&self.dir);
        }
    }
}
fn validate_archive(a: &Artifact, p: PackProvider) -> Result<(), String> {
    if a.size > MAX_ARCHIVE {
        return Err(format!(
            "Архив сборки занимает {:.2} ГиБ; предел 4 ГиБ",
            a.size as f64 / 1073741824.0
        ));
    }
    validate_art(a, p)
}
fn check_disk(path: &Path, required: u64) -> Result<(), String> {
    if let Some(free) = crate::storage::available_disk_bytes(path)? {
        let needed = required
            .checked_add(TEMP_HEADROOM)
            .ok_or("Переполнение размера")?;
        if free < needed {
            return Err(format!("Недостаточно места в {}: нужно {:.2} ГиБ, доступно {:.2} ГиБ. Освободите место или выберите другой диск.",path.display(),needed as f64/1073741824.0,free as f64/1073741824.0));
        }
    }
    Ok(())
}
struct CachedArchive {
    token: Uuid,
    project: String,
    version: String,
    artifact: Artifact,
    archive: VerifiedArchive,
    expires: Instant,
}
static MR_CACHE: OnceLock<Mutex<Option<CachedArchive>>> = OnceLock::new();
fn mr_cache() -> &'static Mutex<Option<CachedArchive>> {
    MR_CACHE.get_or_init(|| Mutex::new(None))
}
fn take_archive(sel: &PackSelection, a: &Artifact) -> Option<VerifiedArchive> {
    let entry = mr_cache().lock().ok()?.take()?;
    if entry.expires > Instant::now()
        && entry.project == sel.project_id
        && entry.version == sel.version_id
        && &entry.artifact == a
    {
        Some(entry.archive)
    } else {
        None
    }
}
fn remember_archive(sel: &PackSelection, artifact: Artifact, archive: VerifiedArchive) {
    let token = Uuid::new_v4();
    let old = if let Ok(mut g) = mr_cache().lock() {
        g.replace(CachedArchive {
            token,
            project: sel.project_id.clone(),
            version: sel.version_id.clone(),
            artifact,
            archive,
            expires: Instant::now() + MR_CACHE_TTL,
        })
    } else {
        return;
    };
    drop(old);
    tokio::spawn(async move {
        tokio::time::sleep(MR_CACHE_TTL).await;
        let old = if let Ok(mut g) = mr_cache().lock() {
            if g.as_ref().is_some_and(|e| e.token == token) {
                g.take()
            } else {
                None
            }
        } else {
            None
        };
        drop(old);
    });
}
async fn archive_file(
    sel: &PackSelection,
    a: &Artifact,
    flag: &AtomicBool,
    parent: &Path,
    notify: Option<(&AppHandle, &Job)>,
) -> Result<VerifiedArchive, String> {
    validate_archive(a, sel.provider)?;
    cancelled(flag)?;
    if sel.provider == PackProvider::Modrinth {
        if let Some(archive) = take_archive(sel, a) {
            if let Some((app, job)) = notify {
                progress(
                    app,
                    job,
                    "archive",
                    0,
                    0,
                    "Использую уже проверенный архив этой версии",
                );
            }
            // File handle denies writers on Windows. Recheck exact bytes even on other platforms.
            let mut reader = tokio::fs::File::from_std(archive.reader()?);
            reader.seek(SeekFrom::Start(0)).await.map_err(ioe)?;
            let mut sha1 = Context::new(&SHA1_FOR_LEGACY_USE_ONLY);
            let mut sha512 = Context::new(&SHA512);
            let mut buf = [0u8; 65536];
            let mut count = 0u64;
            loop {
                cancelled(flag)?;
                let n = reader.read(&mut buf).await.map_err(ioe)?;
                if n == 0 {
                    break;
                }
                count = count.checked_add(n as u64).ok_or("Переполнение размера")?;
                if count > a.size {
                    return Err("Архив изменился".into());
                }
                sha1.update(&buf[..n]);
                sha512.update(&buf[..n]);
            }
            check_art(a, count, sha1, sha512)?;
            return Ok(archive);
        }
    }
    check_disk(parent, a.size)?;
    let mut archive = VerifiedArchive::create(parent)?;
    download_report(sel.provider, a, &archive.path(), flag, |done, total| {
        if let Some((app, job)) = notify {
            let (done, total) = (done / 1048576, total.div_ceil(1048576));
            progress(
                app,
                job,
                "archive",
                done as usize,
                total as usize,
                &format!("Загружаю и проверяю архив: {done}/{total} МиБ"),
            );
        }
    })
    .await?;
    cancelled(flag)?;
    archive.open()?;
    Ok(archive)
}
fn safe_rel(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() || raw.len() > 512 || raw.contains('\\') || raw.starts_with('/') {
        return Err("Небезопасный путь сборки".into());
    }
    let mut path = PathBuf::new();
    for part in raw.split('/') {
        let device = part.split('.').next().unwrap_or("").to_ascii_uppercase();

        if part.is_empty()
            || part == "."
            || part == ".."
            || part.ends_with('.')
            || part.ends_with(' ')
            || part.len() > 240
            || part
                .chars()
                .any(|c| c.is_control() || matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*'))
            || matches!(
                device.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
            )
            || (device.starts_with("COM") || device.starts_with("LPT"))
                && device.chars().count() == 4
                && device
                    .chars()
                    .last()
                    .is_some_and(|c| matches!(c, '1'..='9' | '¹' | '²' | '³'))
        {
            return Err("Небезопасный путь сборки".into());
        }
        path.push(part);
    }
    Ok(path)
}
fn reserved(raw: &str) -> bool {
    let low = raw.to_lowercase();
    let first = low.split('/').next().unwrap_or("");
    let name = low.split('/').next_back().unwrap_or("");
    first.starts_with('.')
        || matches!(
            first,
            "libraries"
                | "versions"
                | "logs"
                | "crash-reports"
                | "backups"
                | "saves"
                | "screenshots"
                | "natives"
                | "runtime"
                | "jre"
                | "jdk"
        )
        || matches!(
            name,
            "eula.txt"
                | "user_jvm_args.txt"
                | "win_args.txt"
                | "unix_args.txt"
                | "manifest.json"
                | "modrinth.index.json"
                | "launcher_profiles.json"
                | "launcher_accounts.json"
                | "servers.dat"
        )
        || [
            ".exe", ".dll", ".bat", ".cmd", ".ps1", ".sh", ".com", ".msi", ".scr", ".lnk", ".url",
            ".vbs", ".hta", ".reg", ".sys", ".so", ".dylib",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix))
        || name.ends_with(".jar") && !low.contains('/')
}
fn valid_env(s: &str) -> bool {
    matches!(s, "required" | "optional" | "unsupported")
}
fn side(f: &MrFile) -> &str {
    f.env
        .as_ref()
        .map(|e| e.server.as_str())
        .unwrap_or("required")
}
fn mr_art(f: &MrFile) -> Artifact {
    Artifact {
        urls: f.downloads.clone(),
        size: f.file_size,
        sha1: f.hashes.sha1.clone(),
        sha512: Some(f.hashes.sha512.clone()),
    }
}
fn mr_loader(deps: &BTreeMap<String, String>) -> Result<(String, String, Option<String>), String> {
    let game = deps
        .get("minecraft")
        .filter(|x| ver(x))
        .ok_or("В сборке не указана версия Minecraft")?;
    let mut loaders = Vec::new();
    for (k, v) in deps {
        if k == "minecraft" {
            continue;
        }
        let loader = match k.as_str() {
            "forge" => "forge",
            "neoforge" => "neoforge",
            "fabric-loader" => "fabric",
            "quilt-loader" => "quilt",
            _ => return Err(format!("Неизвестный тип зависимости: {k}")),
        };
        if !ver(v) {
            return Err("Некорректная версия загрузчика".into());
        }
        loaders.push((loader, v));
    }
    match loaders.as_slice() {
        [] => Ok((game.clone(), "vanilla".into(), None)),
        [(loader, version)] => Ok((game.clone(), (*loader).into(), Some((*version).clone()))),
        _ => Err("Несколько несовместимых загрузчиков в сборке".into()),
    }
}
// Bound central directory allocation before ZipArchive exposes its entry count.
fn open_zip<R: Read + Seek>(mut reader: R, broken: &str) -> Result<ZipArchive<R>, String> {
    let size = reader.seek(SeekFrom::End(0)).map_err(ioe)?;
    if !(22..=MAX_ARCHIVE).contains(&size) {
        return Err("Архив сборки вне допустимого размера (4 ГиБ)".into());
    }
    let tail_len = size.min(65557) as usize;
    reader
        .seek(SeekFrom::End(-(tail_len as i64)))
        .map_err(ioe)?;
    let mut tail = vec![0u8; tail_len];
    reader.read_exact(&mut tail).map_err(ioe)?;
    let u16at = |b: &[u8], i: usize| u16::from_le_bytes(b[i..i + 2].try_into().unwrap());
    let u32at = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let u64at = |b: &[u8], i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    let pos = (0..=tail_len - 22)
        .rev()
        .find(|&i| {
            tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06]
                && i + 22 + u16at(&tail, i + 20) as usize == tail_len
        })
        .ok_or_else(|| broken.to_string())?;
    let eocd = size - tail_len as u64 + pos as u64;
    let end = &tail[pos..];
    if u16at(end, 4) != 0 || u16at(end, 6) != 0 || u16at(end, 8) != u16at(end, 10) {
        return Err("Многотомный ZIP не поддерживается".into());
    }
    let count = u16at(end, 10) as u64;
    let cdsize = u32at(end, 12) as u64;
    let offset = u32at(end, 16) as u64;
    let (count, cdsize, offset, bound) = if eocd >= 20 {
        let mut locator = [0u8; 20];
        reader.seek(SeekFrom::Start(eocd - 20)).map_err(ioe)?;
        reader.read_exact(&mut locator).map_err(ioe)?;
        if locator[..4] == [0x50, 0x4b, 0x06, 0x07] {
            let at = u64at(&locator, 8);
            if u32at(&locator, 4) != 0
                || u32at(&locator, 16) != 1
                || at.checked_add(56).is_none_or(|x| x > eocd - 20)
            {
                return Err(broken.into());
            }
            let mut record = [0u8; 56];
            reader.seek(SeekFrom::Start(at)).map_err(ioe)?;
            reader.read_exact(&mut record).map_err(ioe)?;
            if record[..4] != [0x50, 0x4b, 0x06, 0x06]
                || u64at(&record, 4) < 44
                || u64at(&record, 4)
                    .checked_add(12)
                    .and_then(|n| at.checked_add(n))
                    != Some(eocd - 20)
                || u32at(&record, 16) != 0
                || u32at(&record, 20) != 0
                || u64at(&record, 24) != u64at(&record, 32)
            {
                return Err(broken.into());
            }
            let c = u64at(&record, 32);
            let sz = u64at(&record, 40);
            let off = u64at(&record, 48);
            if (count != u16::MAX as u64 && count != c)
                || (cdsize != u32::MAX as u64 && cdsize != sz)
                || (offset != u32::MAX as u64 && offset != off)
            {
                return Err(broken.into());
            }
            (c, sz, off, at)
        } else {
            (count, cdsize, offset, eocd)
        }
    } else {
        (count, cdsize, offset, eocd)
    };
    if count > MAX_ENTRIES as u64
        || cdsize > MAX_CENTRAL_DIRECTORY
        || count.checked_mul(46).is_none_or(|min| min > cdsize)
        || offset.checked_add(cdsize).is_none_or(|end| end > bound)
    {
        return Err("ZIP превышает допустимый размер каталога или число файлов".into());
    }
    reader.seek(SeekFrom::Start(0)).map_err(ioe)?;
    ZipArchive::new(reader).map_err(|_| broken.into())
}
fn zipjson<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str) -> Result<Value, String> {
    if zip.len() > MAX_ENTRIES {
        return Err("В архиве слишком много файлов".into());
    }
    let mut entry = zip
        .by_name(name)
        .map_err(|_| format!("В архиве отсутствует {name}"))?;
    if entry.size() > MAX_INDEX {
        return Err("Манифест слишком большой".into());
    }
    let mut b = Vec::new();
    (&mut entry)
        .take(MAX_INDEX + 1)
        .read_to_end(&mut b)
        .map_err(ioe)?;
    if b.len() as u64 > MAX_INDEX {
        return Err("Манифест слишком большой".into());
    }
    serde_json::from_slice(&b).map_err(|_| "Повреждённый манифест сборки".into())
}
fn parse_mr<R: Read + Seek>(reader: R) -> Result<MrIndex, String> {
    let mut z = open_zip(reader, "Повреждённый архив Modrinth")?;
    zip_paths(&mut z)?;
    let ix: MrIndex = serde_json::from_value(zipjson(&mut z, "modrinth.index.json")?)
        .map_err(|_| "Несовместимый манифест Modrinth")?;
    if ix.format_version != 1
        || ix.game != "minecraft"
        || ix.version_id.trim().is_empty()
        || ix.name.trim().is_empty()
        || ix.files.len() > MAX_ENTRIES
    {
        return Err("Неподдерживаемый формат сборки".into());
    }
    let mut seen = HashSet::new();
    let mut total = 0u64;
    for f in &ix.files {
        safe_rel(&f.path)?;
        if !seen.insert(f.path.to_lowercase()) {
            return Err("Дублирующийся путь в сборке".into());
        }
        if f.env
            .as_ref()
            .is_some_and(|e| !valid_env(&e.client) || !valid_env(&e.server))
        {
            return Err("Неизвестное окружение файла".into());
        }
        if side(f) == "unsupported" || reserved(&f.path) {
            continue;
        }
        validate_art(&mr_art(f), PackProvider::Modrinth)?;
        total = total
            .checked_add(f.file_size)
            .ok_or("Переполнение размера сборки")?;
        if total > MAX_TOTAL {
            return Err("Сборка слишком большая".into());
        }
    }
    mr_loader(&ix.dependencies)?;
    Ok(ix)
}

fn mr_api_art(v: &Value) -> Result<Artifact, String> {
    let f = arr(v, "files")?
        .iter()
        .filter(|f| s(f, "filename").to_lowercase().ends_with(".mrpack"))
        .max_by_key(|f| f.get("primary") == Some(&Value::Bool(true)))
        .ok_or("Версия не содержит .mrpack")?;
    Ok(Artifact {
        urls: vec![s(f, "url")],
        size: n(f, "size"),
        sha1: f
            .pointer("/hashes/sha1")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into(),
        sha512: f
            .pointer("/hashes/sha512")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}
fn cf_art(v: &Value) -> Result<Artifact, String> {
    if v.get("isAvailable") != Some(&Value::Bool(true)) || s(v, "downloadUrl").is_empty() {
        return Err("CurseForge не разрешил автоматическую загрузку. Откройте официальный сайт для ручной установки.".into());
    }
    let sha1 = arr(v, "hashes")?
        .iter()
        .find(|h| n(h, "algo") == 1)
        .map(|h| s(h, "value"))
        .unwrap_or_default();
    let a = Artifact {
        urls: vec![s(v, "downloadUrl")],
        size: n(v, "fileLength"),
        sha1,
        sha512: None,
    };
    validate_art(&a, PackProvider::Curseforge)?;
    Ok(a)
}
fn cf_manifest<R: Read + Seek>(reader: R) -> Result<(String, String, Option<String>), String> {
    let mut z = open_zip(reader, "Повреждённый архив CurseForge")?;
    zip_paths(&mut z)?;
    let x = zipjson(&mut z, "manifest.json")?;
    if s(&x, "manifestType") != "minecraftModpack" || n(&x, "manifestVersion") != 1 {
        return Err("Неподдерживаемый манифест CurseForge".into());
    }
    let game = x
        .pointer("/minecraft/version")
        .and_then(Value::as_str)
        .filter(|x| ver(x))
        .ok_or("Нет версии Minecraft")?
        .to_owned();
    let loaders = x
        .pointer("/minecraft/modLoaders")
        .and_then(Value::as_array)
        .ok_or("Нет загрузчика CurseForge")?;
    let primary = loaders
        .iter()
        .filter(|l| l.get("primary") == Some(&Value::Bool(true)))
        .collect::<Vec<_>>();
    let chosen = match (primary.as_slice(), loaders.as_slice()) {
        ([one], _) => Some(*one),
        ([], []) => None,
        ([], [one]) => Some(one),
        _ => return Err("Неоднозначные загрузчики в манифесте".into()),
    };
    let Some(chosen) = chosen else {
        return Ok((game, "vanilla".into(), None));
    };
    let lid = s(chosen, "id");
    let (loader, version) = lid
        .split_once('-')
        .ok_or("Неподдерживаемый загрузчик CurseForge")?;
    if !matches!(loader, "forge" | "fabric" | "quilt" | "neoforge") || !ver(version) {
        return Err("Неподдерживаемый загрузчик CurseForge".into());
    }
    Ok((game, loader.into(), Some(version.into())))
}
fn info(
    sel: &PackSelection,
    name: String,
    game: String,
    loader: String,
    lv: Option<String>,
) -> PackInspection {
    let mut warnings = Vec::new();
    let installable = loader != "quilt" && loader != "unknown";
    if loader == "quilt" {
        warnings.push("Автоматическое ядро Quilt пока не поддерживается. Выберите другую версию или установите сервер вручную.".into());
    }
    PackInspection {
        provider: sel.provider,
        project_id: sel.project_id.clone(),
        version_id: sel.version_id.clone(),
        name,
        minecraft_version: game,
        loader,
        loader_version: lv,
        required_files: 0,
        optional_files: Vec::new(),
        excluded_client_files: 0,
        installable,
        warnings,
    }
}
async fn prepare(
    sel: &PackSelection,
    flag: &AtomicBool,
    parent: &Path,
    notify: Option<(&AppHandle, &Job)>,
) -> Result<Prepared, String> {
    cancelled(flag)?;
    match sel.provider {
        PackProvider::Modrinth => {
            id(&sel.project_id)?;
            id(&sel.version_id)?;
            let project = api(
                sel.provider,
                &format!("/project/{}", sel.project_id),
                &[],
                None,
            )
            .await?;
            if s(&project, "project_type") != "modpack" || clientonly(&project) {
                return Err("Проект не предназначен для выделенного сервера".into());
            }
            let version = api(
                sel.provider,
                &format!("/version/{}", sel.version_id),
                &[],
                None,
            )
            .await?;
            if s(&version, "project_id") != s(&project, "id") || clientonly(&version) {
                return Err(
                    "Версия не принадлежит сборке или предназначена только для клиента".into(),
                );
            }
            let artifact = mr_api_art(&version)?;
            let archive = archive_file(sel, &artifact, flag, parent, notify).await?;
            let reader = archive.reader()?;
            let ix = tokio::task::spawn_blocking(move || parse_mr(reader))
                .await
                .map_err(|_| "Не удалось прочитать манифест")??;
            cancelled(flag)?;
            let (game, loader, lv) = mr_loader(&ix.dependencies)?;
            let games = vecstr(&version, "game_versions");
            if !games.is_empty() && !games.contains(&game) {
                return Err("Версия Minecraft манифеста отличается от каталога".into());
            }
            let loaders = mrloaders(&version);
            if loader != "vanilla" && !loaders.is_empty() && !loaders.contains(&loader) {
                return Err("Загрузчик манифеста отличается от каталога".into());
            }
            let mut ins = info(sel, ix.name, game, loader, lv);
            let mut skipped = 0;
            for f in &ix.files {
                if side(f) == "unsupported" {
                    ins.excluded_client_files += 1;
                    continue;
                }
                if reserved(&f.path) {
                    skipped += 1;
                    continue;
                }
                if side(f) == "optional" {
                    ins.optional_files.push(PackOptionalFile {
                        path: f.path.clone(),
                        size: f.file_size,
                    });
                } else {
                    ins.required_files += 1;
                }
            }
            if skipped > 0 {
                ins.warnings.push(format!(
                    "Пропущено {skipped} файлов запуска/EULA и файлов ядра."
                ));
            }
            ins.warnings.push("Установим только серверные и выбранные необязательные файлы. Скрипты запуска не выполняются.".into());
            Ok(Prepared {
                info: ins,
                content: PackContent::Mr {
                    archive,
                    artifact,
                    files: ix.files,
                },
            })
        }
        PackProvider::Curseforge => {
            let pid = cfid(&sel.project_id)?;
            let vid = cfid(&sel.version_id)?;
            let key = sel.curseforge_key.as_deref();
            let project = cfproject(pid, key).await?;
            let v = api(sel.provider, &format!("/mods/{pid}/files/{vid}"), &[], key).await?;
            let file = v.get("data").ok_or("Версия не найдена")?;
            if n(file, "modId") != pid
                || n(file, "id") != vid
                || file.get("isServerPack") == Some(&Value::Bool(true))
            {
                return Err("Выберите основную версию сборки".into());
            }
            let server_id = n(file, "serverPackFileId");
            if server_id == 0 {
                let mut ins = info(
                    sel,
                    s(&project, "name"),
                    String::new(),
                    "unknown".into(),
                    None,
                );
                ins.warnings.push("У версии нет официального server pack. Клиентский манифест не определяет, какие моды можно безопасно запускать на выделенном сервере. Выберите другую версию или установите вручную.".into());
                return Ok(Prepared {
                    info: ins,
                    content: PackContent::Cf { server: None },
                });
            }
            // Read only the client manifest to obtain exact loader version; never install client manifest files.
            let client = match cf_art(file) {
                Ok(a) => a,
                Err(e) => {
                    let mut ins = info(
                        sel,
                        s(&project, "name"),
                        String::new(),
                        "unknown".into(),
                        None,
                    );
                    ins.warnings.push(e);
                    return Ok(Prepared {
                        info: ins,
                        content: PackContent::Cf { server: None },
                    });
                }
            };
            let raw = archive_file(sel, &client, flag, parent, notify).await?;
            let reader = raw.reader()?;
            let (game, loader, lv) = tokio::task::spawn_blocking(move || cf_manifest(reader))
                .await
                .map_err(|_| "Не удалось прочитать манифест")??;
            drop(raw);
            cancelled(flag)?;

            let mut ins = info(sel, s(&project, "name"), game, loader, lv);
            let result = api(
                sel.provider,
                &format!("/mods/{pid}/files/{server_id}"),
                &[],
                key,
            )
            .await?;
            let server = result
                .get("data")
                .ok_or("Server pack CurseForge не найден")?;
            let artifact = if n(server, "modId") != pid
                || n(server, "id") != server_id
                || server.get("isServerPack") != Some(&Value::Bool(true))
                || !s(server, "fileName").to_lowercase().ends_with(".zip")
            {
                Err("Связанный файл не подтверждён как серверный ZIP-архив".into())
            } else {
                cf_art(server)
            };
            match artifact {
                Ok(a) => {
                    ins.warnings.push("Распакуем официальный server pack. Его скрипты установки не выполняются. Ядро выбирается по точной версии манифеста.".into());
                    Ok(Prepared {
                        info: ins,
                        content: PackContent::Cf { server: Some(a) },
                    })
                }
                Err(e) => {
                    ins.installable = false;
                    ins.warnings.push(e);
                    Ok(Prepared {
                        info: ins,
                        content: PackContent::Cf { server: None },
                    })
                }
            }
        }
    }
}
#[tauri::command]
pub async fn modpack_inspect(
    app: AppHandle,
    input: PackSelection,
    operation_id: Option<String>,
) -> Result<PackInspection, String> {
    let id = operation_id.unwrap_or_else(|| Uuid::new_v4().to_string());
    let job = Job::new(&id)?;
    let prepared = prepare(
        &input,
        &job.cancelled,
        &std::env::temp_dir(),
        Some((&app, &job)),
    )
    .await?;
    cancelled(&job.cancelled)?;
    if prepared.info.installable {
        if let PackContent::Mr {
            archive, artifact, ..
        } = prepared.content
        {
            remember_archive(&input, artifact, archive);
        }
    }
    Ok(prepared.info)
}
static JOBS: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();
fn jobs() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}
struct Job {
    id: String,
    cancelled: Arc<AtomicBool>,
}
impl Job {
    fn new(id: &str) -> Result<Self, String> {
        Uuid::parse_str(id).map_err(|_| "Некорректный ID установки")?;
        let mut g = jobs().lock().map_err(|_| "Ошибка установщика")?;
        if g.contains_key(id) {
            return Err("Установка уже выполняется".into());
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        g.insert(id.into(), cancelled.clone());
        Ok(Self {
            id: id.into(),
            cancelled,
        })
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if let Ok(mut g) = jobs().lock() {
            g.remove(&self.id);
        }
    }
}
#[tauri::command]
pub fn modpack_cancel(operation_id: String) -> bool {
    let _ = core_catalog::cancel_core_download(operation_id.clone());
    jobs()
        .lock()
        .ok()
        .and_then(|g| g.get(&operation_id).cloned())
        .is_some_and(|flag| {
            flag.store(true, Ordering::Release);
            true
        })
}
fn progress(
    app: &AppHandle,
    job: &Job,
    stage: &str,
    completed: usize,
    total: usize,
    message: &str,
) {
    let _ = app.emit(
        "modpack:progress",
        PackProgress {
            operation_id: job.id.clone(),
            stage: stage.into(),
            completed,
            total,
            message: message.into(),
        },
    );
}
fn move_noclobber(source: &Path, target: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileW;
        let from: Vec<u16> = source
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let to: Vec<u16> = target
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // Atomic on the same volume; never replaces an existing destination.
        if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
            Err(ioe(std::io::Error::last_os_error()))
        } else {
            Ok(())
        }
    }
    #[cfg(not(windows))]
    {
        // This app ships on Windows; portable fixture tests can move regular files without replacement.
        fs::hard_link(source, target).map_err(ioe)?;
        fs::remove_file(source).map_err(ioe)
    }
}
fn is_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 || meta.file_type().is_symlink()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}
struct Stage {
    path: PathBuf,
    target: PathBuf,
    committed: bool,
}
impl Stage {
    fn create(target: &Path) -> Result<Self, String> {
        if !target.is_absolute() {
            return Err("Выберите абсолютный путь к новой папке".into());
        }
        let name = target
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Некорректное имя папки")?;
        if safe_rel(name)?.components().count() != 1 || name.starts_with('.') {
            return Err("Некорректное имя папки".into());
        }
        let parent = target
            .parent()
            .ok_or("Выберите родительскую папку")?
            .canonicalize()
            .map_err(ioe)?;
        if !parent.is_dir() {
            return Err("Родительская папка не существует".into());
        }
        let target = parent.join(name);
        if target.try_exists().map_err(ioe)? {
            return Err(
                "Папка уже существует; выберите новое имя. Существующие серверы не изменяются."
                    .into(),
            );
        }
        let path = parent.join(format!(".serverdock-pack-{}", Uuid::new_v4()));
        fs::create_dir(&path).map_err(ioe)?;
        Ok(Self {
            path,
            target,
            committed: false,
        })
    }
    fn commit(&mut self) -> Result<(), String> {
        if self.target.try_exists().map_err(ioe)? {
            return Err(
                "Папка появилась во время установки. Существующие данные не изменяются.".into(),
            );
        }
        // Windows rename does not replace an existing destination directory.
        #[cfg(not(windows))]
        return Err("Автоматический перенос сборки поддерживается в Windows".into());
        #[cfg(windows)]
        {
            move_noclobber(&self.path, &self.target)?;
            self.committed = true;
            Ok(())
        }
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        // Cleanup only our exclusive, UUID-named temporary folder, never the chosen final folder.
        if !self.committed
            && self.path.parent() == self.target.parent()
            && self
                .path
                .file_name()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.starts_with(".serverdock-pack-"))
            && fs::symlink_metadata(&self.path).is_ok_and(|m| m.is_dir() && !is_reparse(&m))
        {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
fn ordinary_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(drive) = path.strip_prefix(r"\\?\") {
        drive.to_string()
    } else {
        path.to_string()
    }
}

fn extract_file<R: Read>(
    entry: &mut R,
    expected: u64,
    target: &Path,
    replace: bool,
    flag: &AtomicBool,
) -> Result<(), String> {
    cancelled(flag)?;
    if expected > MAX_FILE {
        return Err("Файл архива слишком большой".into());
    }
    fs::create_dir_all(target.parent().ok_or("Нет папки назначения")?).map_err(ioe)?;
    let mut out = if replace && target.is_file() {
        OpenOptions::new().write(true).truncate(true).open(target)
    } else {
        OpenOptions::new().write(true).create_new(true).open(target)
    }
    .map_err(ioe)?;
    let mut buf = [0u8; 65536];
    let mut bytes = 0u64;
    loop {
        cancelled(flag)?;
        let n = entry.read(&mut buf).map_err(ioe)?;
        if n == 0 {
            break;
        }
        bytes = bytes.checked_add(n as u64).ok_or("Переполнение размера")?;
        if bytes > expected || bytes > MAX_FILE {
            return Err("Некорректный распакованный размер".into());
        }
        out.write_all(&buf[..n]).map_err(ioe)?;
    }
    if bytes != expected {
        return Err("Не совпал размер распакованного файла".into());
    }
    out.flush().map_err(ioe)
}
fn zip_paths<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Result<Vec<(usize, String, u64)>, String> {
    if zip.len() > MAX_ENTRIES {
        return Err("В архиве слишком много файлов".into());
    }
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let f = zip.by_index(i).map_err(|_| "Повреждённый архив")?;
        let raw = f.name().trim_end_matches('/').to_owned();
        safe_rel(&raw)?;
        if f.unix_mode().is_some_and(|m| {
            let kind = m & 0o170000;
            kind != 0 && kind != 0o100000 && kind != 0o040000
        }) {
            return Err("Ссылки или специальные файлы в архиве запрещены".into());
        }
        if f.is_dir() {
            continue;
        }
        if !seen.insert(raw.to_lowercase()) {
            return Err("Архив содержит дублирующийся путь".into());
        }
        total = total
            .checked_add(f.size())
            .ok_or("Переполнение размера архива")?;
        if total > MAX_TOTAL || f.size() > MAX_FILE {
            return Err("Архив превышает лимит объёма".into());
        }
        entries.push((i, raw, f.size()));
    }
    Ok(entries)
}
fn extract_mr<R: Read + Seek>(
    archive: R,
    stage: &Path,
    mut known: HashMap<String, String>,
    flag: &AtomicBool,
) -> Result<(usize, usize), String> {
    let mut z = open_zip(archive, "Повреждённый архив Modrinth")?;
    let paths = zip_paths(&mut z)?;
    let mut count = 0;
    let mut skipped = 0;
    for prefix in ["overrides/", "server-overrides/"] {
        for (i, raw, size) in &paths {
            let Some(name) = raw.strip_prefix(prefix) else {
                continue;
            };
            let path = safe_rel(name)?;
            if reserved(name) {
                skipped += 1;
                continue;
            }
            let key = name.to_lowercase();
            let replace = if let Some(previous) = known.get(&key) {
                if previous != name {
                    return Err("Конфликт путей с разным регистром".into());
                }
                true
            } else {
                false
            };
            let mut entry = z.by_index(*i).map_err(|_| "Повреждённый архив")?;
            extract_file(&mut entry, *size, &stage.join(path), replace, flag)?;
            if !replace {
                count += 1;
            }
            known.insert(key, name.into());
        }
    }
    Ok((count, skipped))
}
fn known_root(part: &str) -> bool {
    matches!(
        part.to_ascii_lowercase().as_str(),
        "mods"
            | "config"
            | "defaultconfigs"
            | "kubejs"
            | "scripts"
            | "resourcepacks"
            | "datapacks"
            | "world"
            | "plugins"
            | "libraries"
            | "versions"
            | "serverconfig"
            | "global_packs"
    )
}
fn wrapper(entries: &[(usize, String, u64)]) -> Option<String> {
    let first = entries.first()?.1.split_once('/')?.0;
    if known_root(first) {
        return None;
    }
    if !entries
        .iter()
        .all(|(_, name, _)| name.split_once('/').is_some_and(|(p, _)| p == first))
    {
        return None;
    }
    if !entries.iter().any(|(_, name, _)| {
        name.split_once('/')
            .and_then(|(_, t)| t.split_once('/'))
            .is_some_and(|(next, _)| known_root(next))
    }) {
        return None;
    }
    Some(format!("{first}/"))
}
fn extract_cf(archive: &Path, stage: &Path, flag: &AtomicBool) -> Result<(usize, usize), String> {
    let mut z = open_zip(
        File::open(archive).map_err(ioe)?,
        "Повреждённый server pack CurseForge",
    )?;
    let paths = zip_paths(&mut z)?;
    let needed = paths
        .iter()
        .try_fold(0u64, |sum, (_, _, n)| sum.checked_add(*n))
        .ok_or("Переполнение размера")?;
    check_disk(stage, needed)?;
    let prefix = wrapper(&paths);
    let mut seen = HashSet::new();
    let mut count = 0;
    let mut skipped = 0;
    for (i, raw, size) in paths {
        let name = prefix
            .as_ref()
            .and_then(|p| raw.strip_prefix(p))
            .unwrap_or(&raw);
        let path = safe_rel(name)?;
        if reserved(name) {
            skipped += 1;
            continue;
        }
        if !seen.insert(name.to_lowercase()) {
            return Err("Конфликт путей server pack".into());
        }
        let mut f = z.by_index(i).map_err(|_| "Повреждённый архив")?;
        extract_file(&mut f, size, &stage.join(path), false, flag)?;
        count += 1;
    }
    Ok((count, skipped))
}
fn validate_expected(info: &PackInspection, input: &PackInstallRequest) -> Result<(), String> {
    if !info.installable {
        return Err(format!("Установка недоступна: {}", info.warnings.join(" ")));
    }
    if info.minecraft_version != input.expected_minecraft_version
        || info.loader != input.expected_loader
        || info.loader_version != input.expected_loader_version
    {
        return Err("Версия или загрузчик сборки изменились. Проверьте сборку ещё раз.".into());
    }
    if input.selected_optional_paths.len() > MAX_ENTRIES
        || input
            .selected_optional_paths
            .iter()
            .any(|p| !info.optional_files.iter().any(|f| &f.path == p))
    {
        return Err("Некорректный выбор необязательных модов".into());
    }
    Ok(())
}
fn validate_core_request(info: &PackInspection, core: &CoreDownloadRequest) -> Result<(), String> {
    let provider = match info.loader.as_str() {
        "vanilla" => CoreProvider::Vanilla,
        "fabric" => CoreProvider::Fabric,
        "forge" => CoreProvider::Forge,
        "neoforge" => CoreProvider::NeoForge,
        _ => return Err("Для загрузчика сборки нет автоматического ядра".into()),
    };
    let expected = info
        .loader_version
        .as_deref()
        .unwrap_or(&info.minecraft_version);
    if core.provider != provider
        || core.minecraft_version != info.minecraft_version
        || core.build_id != expected
    {
        return Err("Ядро не соответствует точным требованиям сборки".into());
    }
    if !core.accepts_eula {
        return Err("Ознакомьтесь с Minecraft EULA и подтвердите условия".into());
    }
    if matches!(provider, CoreProvider::Forge | CoreProvider::NeoForge)
        && !core.accepts_installer_execution
    {
        return Err(
            "Подтвердите запуск проверенного официального установщика Forge/NeoForge".into(),
        );
    }
    if !core
        .java_path
        .as_deref()
        .is_some_and(|p| Path::new(p).is_absolute() && Path::new(p).is_file())
    {
        return Err("Выберите установленный java.exe".into());
    }
    Ok(())
}
fn marker_write(path: &Path, result: &InstalledPack, replace: bool) -> Result<(), String> {
    if replace {
        let m = fs::symlink_metadata(path).map_err(ioe)?;
        if !m.is_file() || is_reparse(&m) {
            return Err("Метка установки замещена ссылкой".into());
        }
    }
    let marker =
        serde_json::to_vec_pretty(result).map_err(|_| "Не удалось сохранить метаданные сборки")?;
    let mut file = if replace {
        OpenOptions::new().write(true).truncate(true).open(path)
    } else {
        OpenOptions::new().write(true).create_new(true).open(path)
    }
    .map_err(ioe)?;
    file.write_all(&marker).map_err(ioe)?;
    file.sync_all().map_err(ioe)
}
fn rebase_core(stage: &Stage, mut core: InstalledCore) -> Result<InstalledCore, String> {
    let root = stage.path.canonicalize().map_err(ioe)?;
    let executable = Path::new(&core.executable_path)
        .canonicalize()
        .map_err(ioe)?;
    let relative = executable
        .strip_prefix(&root)
        .map_err(|_| "Ядро оказалось вне подготовленной папки")?;
    if relative.as_os_str().is_empty() || !executable.is_file() {
        return Err("Проверенное ядро отсутствует".into());
    }
    let expected = match core.launch_mode {
        CoreLaunchMode::Jar => &core.sha256,
        CoreLaunchMode::ForgeArgs => {
            &core
                .forge_launch
                .as_ref()
                .ok_or("Нет аргументов Forge/NeoForge")?
                .sha256
        }
    };
    let mut f = File::open(&executable).map_err(ioe)?;
    let mut digest = Context::new(&ring::digest::SHA256);
    let mut buffer = [0u8; 65536];
    loop {
        let n = f.read(&mut buffer).map_err(ioe)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    if !expected.eq_ignore_ascii_case(&hex::encode(digest.finish().as_ref())) {
        return Err("Файл запуска ядра не совпал с контрольной суммой".into());
    }
    core.executable_path = ordinary_path(&stage.target.join(relative));
    Ok(core)
}
async fn populate_stage(
    app: &AppHandle,
    job: &Job,
    stage: &Path,
    prepared: Prepared,
    optional: &[String],
) -> Result<(PackInspection, usize, usize), String> {
    let mut info = prepared.info;
    let (files_installed, skipped) = match prepared.content {
        PackContent::Mr { archive, files, .. } => {
            let selected: HashSet<&str> = optional.iter().map(String::as_str).collect();
            let files: Vec<_> = files
                .into_iter()
                .filter(|f| {
                    !reserved(&f.path)
                        && (side(f) == "required"
                            || side(f) == "optional" && selected.contains(f.path.as_str()))
                })
                .collect();
            let selected_bytes = files
                .iter()
                .try_fold(0u64, |sum, f| sum.checked_add(f.file_size))
                .ok_or("Переполнение размера")?;
            let reader = archive.reader()?;
            let override_bytes = tokio::task::spawn_blocking(move || {
                let mut z = open_zip(reader, "Повреждённый архив Modrinth")?;
                zip_paths(&mut z)?
                    .iter()
                    .filter(|(_, name, _)| {
                        ["overrides/", "server-overrides/"]
                            .iter()
                            .any(|prefix| name.strip_prefix(prefix).is_some_and(|p| !reserved(p)))
                    })
                    .try_fold(0u64, |sum, (_, _, n)| sum.checked_add(*n))
                    .ok_or_else(|| "Переполнение размера".to_string())
            })
            .await
            .map_err(|_| "Не удалось проверить объём данных")??;
            let needed = selected_bytes
                .checked_add(override_bytes)
                .ok_or("Переполнение размера")?;
            if needed > MAX_TOTAL {
                return Err("Общий объём серверных файлов превышает лимит 12 ГиБ".into());
            }
            check_disk(stage, needed)?;
            let mut known = HashMap::new();
            for (i, f) in files.iter().enumerate() {
                cancelled(&job.cancelled)?;
                progress(app, job, "download", i, files.len(), &f.path);
                download(
                    PackProvider::Modrinth,
                    &mr_art(f),
                    &stage.join(safe_rel(&f.path)?),
                    &job.cancelled,
                )
                .await?;
                known.insert(f.path.to_lowercase(), f.path.clone());
            }

            progress(
                app,
                job,
                "extract",
                files.len(),
                files.len(),
                "Применяю настройки сборки",
            );
            let path = stage.to_path_buf();
            let flag = job.cancelled.clone();
            let (extra, skipped) = tokio::task::spawn_blocking(move || {
                extract_mr(archive.reader()?, &path, known, &flag)
            })
            .await
            .map_err(|_| "Не удалось распаковать сборку")??;
            (files.len() + extra, skipped)
        }
        PackContent::Cf { server: Some(a) } => {
            validate_archive(&a, PackProvider::Curseforge)?;
            check_disk(stage, a.size)?;
            let archive = stage.join(format!(".serverdock-serverpack-{}.zip", Uuid::new_v4()));
            progress(
                app,
                job,
                "download",
                0,
                1,
                "Загружаю и проверяю официальный server pack",
            );
            download_report(
                PackProvider::Curseforge,
                &a,
                &archive,
                &job.cancelled,
                |done, total| {
                    let (d, t) = (done / 1048576, total.div_ceil(1048576));
                    progress(
                        app,
                        job,
                        "archive",
                        d as usize,
                        t as usize,
                        &format!("Загружаю и проверяю server pack: {d}/{t} МиБ"),
                    );
                },
            )
            .await?;
            cancelled(&job.cancelled)?;
            progress(
                app,
                job,
                "extract",
                1,
                1,
                "Распаковываю server pack без запуска скриптов",
            );
            let ar = archive.clone();
            let path = stage.to_path_buf();
            let flag = job.cancelled.clone();
            let res = tokio::task::spawn_blocking(move || extract_cf(&ar, &path, &flag))
                .await
                .map_err(|_| "Не удалось распаковать server pack")??;
            fs::remove_file(archive).map_err(ioe)?;
            res
        }
        PackContent::Cf { server: None } => return Err("Официальный server pack недоступен".into()),
    };
    cancelled(&job.cancelled)?;
    if skipped > 0 {
        info.warnings.push(format!("Пропущено {skipped} файлов запуска/EULA, клиентских данных и файлов ядра. Точное ядро устанавливается отдельно из официального каталога."));
    }
    Ok((info, files_installed, skipped))
}
#[tauri::command]
pub async fn modpack_install(
    app: AppHandle,
    input: PackInstallRequest,
) -> Result<InstalledPack, String> {
    use tauri::Manager;
    let state = app.state::<Arc<crate::state::AppState>>();
    let _reservation = state.reserve_install(Path::new(&input.target_dir)).await?;
    let job = Job::new(&input.operation_id)?;
    let mut stage = Stage::create(Path::new(&input.target_dir))?;
    progress(&app, &job, "inspect", 0, 0, "Проверяю манифест и версии");
    let prepared = prepare(
        &input.selection,
        &job.cancelled,
        stage.path.parent().ok_or("Нет родительской папки")?,
        Some((&app, &job)),
    )
    .await?;
    validate_expected(&prepared.info, &input)?;
    validate_core_request(&prepared.info, &input.core)?;
    core_catalog::core_java_preflight(&input.core).await?;
    // Prove the exact loader build is available BEFORE downloading any server-side mod files.
    let available = core_catalog::core_builds(
        input.core.provider,
        input.core.minecraft_version.clone(),
        None,
    )
    .await?;
    if !available.iter().any(|b| b.id == input.core.build_id) {
        return Err(
            "Точная версия ядра отсутствует в официальном каталоге. Сборка не устанавливалась."
                .into(),
        );
    }
    cancelled(&job.cancelled)?;
    let (mut info, files_installed, _) = populate_stage(
        &app,
        &job,
        &stage.path,
        prepared,
        &input.selected_optional_paths,
    )
    .await?;
    updates::write_initial_lock(
        &stage.path,
        &input.selection,
        &info,
        &input.selected_optional_paths,
    )?;
    let server_port = match crate::config_parser::read_server_properties(&ordinary_path(
        &stage.path,
    )) {
        Ok(doc) => match doc.entries.iter().rev().find(|e| e.key == "server-port") {
            Some(e) => match e.value.trim().parse::<u16>() {
                Ok(port) if port > 0 => port,
                _ => {
                    info.warnings.push("В сборке некорректный server-port. Укажите правильный порт при создании профиля.".into());
                    25565
                }
            },
            None => 25565,
        },
        Err(_) => {
            info.warnings.push("Не удалось определить порт server.properties. Проверьте порт при создании профиля.".into());
            25565
        }
    };
    let mut result = InstalledPack {
        working_dir: ordinary_path(&stage.path),
        minecraft_version: info.minecraft_version,
        loader: info.loader,
        loader_version: info.loader_version,
        name: info.name,
        files_installed,
        warnings: info.warnings,
        core: None,
        java_path: input.core.java_path.clone(),
        accepts_eula: true,
        server_port,
    };
    // This marker is inside our uncommitted stage; the core installer requires it
    // to prove exact game/loader and refuses arbitrary nonempty directories.
    let marker = stage.path.join(".serverdock-modpack.json");
    marker_write(&marker, &result, false)?;
    cancelled(&job.cancelled)?;
    progress(
        &app,
        &job,
        "core",
        files_installed,
        files_installed,
        "Устанавливаю точное ядро сервера",
    );
    let mut request = input.core;
    request.working_dir = ordinary_path(&stage.path);
    request.operation_id = job.id.clone();
    // Forward cancellation even if the core's operation token is being created.
    // Never drop the install future while its verified installer process is active.
    let flag = job.cancelled.clone();
    let operation_id = job.id.clone();
    let watcher = tokio::spawn(async move {
        wait_cancel(&flag).await;
        loop {
            if core_catalog::cancel_core_download(operation_id.clone()).is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    let installed = core_catalog::install_core(&app, request).await;
    watcher.abort();
    let installed = installed?;
    cancelled(&job.cancelled)?;
    if stage.path.join("eula.txt").try_exists().map_err(ioe)? {
        return Err(
            "Установщик неожиданно создал EULA. Сборка не сохранена; принятие EULA остаётся явным."
                .into(),
        );
    }
    let stage_copy = stage.path.clone();
    let target_copy = stage.target.clone();
    let core = tokio::task::spawn_blocking(move || {
        // Non-owning view, so this temporary helper must never clean the stage.
        rebase_core(
            &Stage {
                path: stage_copy,
                target: target_copy,
                committed: true,
            },
            installed,
        )
    })
    .await
    .map_err(|_| "Не удалось проверить ядро после установки")??;
    result.working_dir = ordinary_path(&stage.target);
    result.core = Some(core);
    // No API key, account details, or remote URL admitted into persistent metadata.
    marker_write(&marker, &result, true)?;
    cancelled(&job.cancelled)?;
    stage.commit()?;
    progress(
        &app,
        &job,
        "ready",
        files_installed,
        files_installed,
        "Сборка и точное ядро готовы.",
    );

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;
    fn zip(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (n, b) in entries {
            w.start_file(*n, SimpleFileOptions::default()).unwrap();
            w.write_all(b.as_bytes()).unwrap();
        }
        w.finish().unwrap().into_inner()
    }
    fn temp() -> PathBuf {
        let p = std::env::temp_dir().join(format!("serverdock-test-{}", Uuid::new_v4()));
        fs::create_dir(&p).unwrap();
        p
    }
    #[test]
    fn large_stored_mrpack_reads_manifest_from_disk_and_cleans_temp() {
        let parent = temp();
        let mut archive = VerifiedArchive::create(&parent).unwrap();
        let path = archive.path();
        let mut w = zip::ZipWriter::new(File::create(&path).unwrap());
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        w.start_file("modrinth.index.json", opts).unwrap();
        w.write_all(br#"{"formatVersion":1,"game":"minecraft","name":"Large fixture","versionId":"test","files":[],"dependencies":{"minecraft":"1.20.1","fabric-loader":"0.18.4"}}"#).unwrap();
        w.start_file("client-overrides/resourcepacks/padding.bin", opts)
            .unwrap();
        let chunk = [0u8; 65536];
        for _ in 0..(129 * 16) {
            w.write_all(&chunk).unwrap();
        }
        w.finish().unwrap().sync_all().unwrap();
        assert!(fs::metadata(&path).unwrap().len() > 128 * 1024 * 1024);
        archive.open().unwrap();
        let ix = parse_mr(archive.reader().unwrap()).unwrap();
        assert_eq!(ix.name, "Large fixture");
        let (game, loader, build) = mr_loader(&ix.dependencies).unwrap();
        assert_eq!(
            (game, loader, build),
            ("1.20.1".into(), "fabric".into(), Some("0.18.4".into()))
        );
        drop(archive);
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 0);
        fs::remove_dir(parent).unwrap();
    }
    #[test]
    fn archive_limits_are_independent_and_reject_oversized_declarations() {
        let mut a = Artifact {
            urls: vec!["https://cdn.modrinth.com/test.mrpack".into()],
            size: 3 * 1024 * 1024 * 1024,
            sha1: "a".repeat(40),
            sha512: Some("b".repeat(128)),
        };
        assert!(validate_archive(&a, PackProvider::Modrinth).is_ok());
        a.size = MAX_ARCHIVE;
        assert!(validate_archive(&a, PackProvider::Modrinth).is_ok());
        a.size += 1;
        assert!(validate_archive(&a, PackProvider::Modrinth).is_err());
        let mut data = zip(&[("modrinth.index.json", "{}")]);
        let end = data.len() - 22;
        data[end + 8..end + 10].copy_from_slice(&u16::MAX.to_le_bytes());
        data[end + 10..end + 12].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(open_zip(Cursor::new(&data), "broken").is_err());
        let mut data = zip(&[("modrinth.index.json", "{}")]);
        let end = data.len() - 22;
        data[end + 12..end + 16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(open_zip(Cursor::new(&data), "broken").is_err());
        let mut data = zip(&[("modrinth.index.json", "{}")]);
        let central = data
            .windows(4)
            .position(|w| w == [0x50, 0x4b, 0x01, 0x02])
            .unwrap();
        data[central + 24..central + 28].copy_from_slice(&(MAX_INDEX as u32 + 1).to_le_bytes());
        assert!(parse_mr(Cursor::new(data)).is_err());
    }
    #[test]
    fn rejects_traversal_and_aliases() {
        for p in [
            "../bad.jar",
            "mods/../../bad",
            "C:/evil",
            "/abs",
            "mods\\bad",
            "mods/con.txt",
            "mods/COM1.jar",
            "mods/LPT¹.jar",
            "mods/ok. ",
            "mods/foo:bar",
            "mods//foo",
            "mods/./x",
        ] {
            assert!(safe_rel(p).is_err(), "{p}");
        }
        assert!(safe_rel("mods/normal.jar").is_ok());
    }
    #[test]
    fn reserved_core_and_installers() {
        for p in [
            "server.jar",
            "EULA.txt",
            "run.bat",
            "libraries/org/x.jar",
            "versions/x",
            "config/a.ps1",
            "user_jvm_args.txt",
            ".serverdock-modpack.json",
            "launcher_accounts.json",
            "mods/x.dll",
        ] {
            assert!(reserved(p), "{p}");
        }
        assert!(!reserved("mods/legit.jar"));
        assert!(!reserved("kubejs/server_scripts/hello.js"));
    }
    #[test]
    fn mr_environment_and_loader() {
        let entry = |path: &str, env: &str| serde_json::json!({"path":path,"hashes":{"sha1":"a".repeat(40),"sha512":"b".repeat(128)},"downloads":["https://cdn.modrinth.com/test.jar"],"fileSize":1,"env":{"client":"required","server":env}});
        let ix=serde_json::json!({"formatVersion":1,"game":"minecraft","name":"Demo","versionId":"test","files":[entry("mods/a.jar","required"),entry("mods/b.jar","optional"),entry("mods/c.jar","unsupported")],"dependencies":{"minecraft":"1.21.1","neoforge":"21.1.2"}}).to_string();
        let data = zip(&[("modrinth.index.json", &ix)]);
        let parsed = parse_mr(Cursor::new(&data)).unwrap();
        assert_eq!(
            mr_loader(&parsed.dependencies).unwrap(),
            ("1.21.1".into(), "neoforge".into(), Some("21.1.2".into()))
        );
        assert_eq!(
            parsed.files.iter().map(side).collect::<Vec<_>>(),
            vec!["required", "optional", "unsupported"]
        );
    }
    #[test]
    fn overrides_server_wins() {
        let data = zip(&[
            ("overrides/config/a.txt", "common"),
            ("client-overrides/config/a.txt", "client"),
            ("server-overrides/config/a.txt", "server"),
            ("server-overrides/eula.txt", "eula=true"),
        ]);
        let dir = temp();
        assert_eq!(
            extract_mr(
                Cursor::new(data),
                &dir,
                HashMap::new(),
                &AtomicBool::new(false)
            )
            .unwrap(),
            (1, 1)
        );
        assert_eq!(
            fs::read_to_string(dir.join("config/a.txt")).unwrap(),
            "server"
        );
        assert!(!dir.join("eula.txt").exists());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn archive_traversal_and_case_collision() {
        let dir = temp();
        let other = zip(&[
            ("overrides/config/A.txt", "a"),
            ("overrides/config/a.txt", "b"),
        ]);
        assert!(extract_mr(
            Cursor::new(other),
            &dir,
            HashMap::new(),
            &AtomicBool::new(false)
        )
        .is_err());
        let traversal = zip(&[("overrides/../../evil.txt", "x")]);
        assert!(extract_mr(
            Cursor::new(traversal),
            &dir,
            HashMap::new(),
            &AtomicBool::new(false)
        )
        .is_err());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn cf_server_archive_wrapper() {
        let bytes = zip(&[
            ("MyServer/mods/test.jar", "jar fixture"),
            ("MyServer/config/test.txt", "config file"),
            ("MyServer/start.bat", "not executed"),
            ("MyServer/libraries/file.txt", "reserved"),
        ]);
        let dir = temp();
        let archive = dir.join("fixture.zip");
        fs::write(&archive, bytes).unwrap();
        let target = dir.join("output");
        fs::create_dir(&target).unwrap();
        assert_eq!(
            extract_cf(&archive, &target, &AtomicBool::new(false)).unwrap(),
            (2, 2)
        );
        assert!(target.join("mods/test.jar").is_file());
        assert!(!target.join("start.bat").exists());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn cf_exact_manifest() {
        let data = zip(&[(
            "manifest.json",
            r#"{"manifestType":"minecraftModpack","manifestVersion":1,"minecraft":{"version":"1.20.1","modLoaders":[{"id":"forge-47.2.0","primary":true}]}}"#,
        )]);
        assert_eq!(
            cf_manifest(Cursor::new(&data)).unwrap(),
            ("1.20.1".into(), "forge".into(), Some("47.2.0".into()))
        );
    }
    #[test]
    fn hash_check_and_allowed_domains() {
        let art = Artifact {
            urls: vec!["https://cdn.modrinth.com/a".into()],
            size: 5,
            sha1: "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d".into(),
            sha512: None,
        };
        let d1 = || {
            let mut d = Context::new(&SHA1_FOR_LEGACY_USE_ONLY);
            d.update(b"hello");
            d
        };
        assert!(check_art(&art, 5, d1(), Context::new(&SHA512)).is_ok());
        assert!(check_art(&art, 4, d1(), Context::new(&SHA512)).is_err());
        for u in [
            "https://localhost/a",
            "https://cdn.modrinth.com.evil.example/a",
            "http://cdn.modrinth.com/a",
            "https://user@cdn.modrinth.com/a",
            "https://cdn.modrinth.com:8443/a",
        ] {
            assert!(!allowed(
                &Url::parse(u).unwrap(),
                PackProvider::Modrinth,
                false
            ));
        }
        assert!(allowed(
            &Url::parse("https://cdn.modrinth.com/data/test.jar").unwrap(),
            PackProvider::Modrinth,
            false
        ));
    }
    #[test]
    fn exact_core_selection_not_latest_and_explicit_consent() {
        let dir = temp();
        let java = dir.join("java.exe");
        fs::write(&java, b"fixture never executed").unwrap();
        let selection = PackSelection {
            provider: PackProvider::Modrinth,
            project_id: "pack".into(),
            version_id: "version".into(),
            curseforge_key: None,
        };
        let inspected = info(
            &selection,
            "demo".into(),
            "1.20.1".into(),
            "forge".into(),
            Some("47.2.0".into()),
        );
        let mut req = CoreDownloadRequest {
            provider: CoreProvider::Forge,
            minecraft_version: "1.20.1".into(),
            build_id: "47.2.0".into(),
            working_dir: dir.to_string_lossy().to_string(),
            operation_id: Uuid::new_v4().to_string(),
            paper_contact: None,
            accepts_eula: true,
            java_path: Some(java.to_string_lossy().to_string()),
            accepts_installer_execution: true,
            accepts_unknown_java: false,
        };
        assert!(validate_core_request(&inspected, &req).is_ok());
        req.build_id = "47.2.1".into();
        assert!(validate_core_request(&inspected, &req).is_err());
        req.build_id = "47.2.0".into();
        req.accepts_installer_execution = false;
        assert!(validate_core_request(&inspected, &req).is_err());
        req.accepts_installer_execution = true;
        req.accepts_eula = false;
        assert!(validate_core_request(&inspected, &req).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn core_rebase_checks_containment_and_hash() {
        let dir = temp();
        let stage = Stage::create(&dir.join("final")).unwrap();
        let file = stage.path.join("server.jar");
        fs::write(&file, b"fixture never executed").unwrap();
        let outside = dir.join("outside.jar");
        fs::write(&outside, b"fixture never executed").unwrap();
        let digest = hex::encode(
            ring::digest::digest(&ring::digest::SHA256, b"fixture never executed").as_ref(),
        );
        let installed = InstalledCore {
            executable_path: ordinary_path(&file),
            provider: CoreProvider::Vanilla,
            minecraft_version: "1.20.1".into(),
            build_id: "1.20.1".into(),
            minimum_java: Some(17),
            downloaded_bytes: 22,
            sha256: digest,
            verification: "fixture".into(),
            launch_mode: CoreLaunchMode::Jar,
            forge_launch: None,
        };
        let result = rebase_core(&stage, installed.clone()).unwrap();
        assert_eq!(
            Path::new(&result.executable_path).file_name().unwrap(),
            "server.jar"
        );
        assert!(!Path::new(&result.executable_path).exists());
        let mut wrong = installed.clone();
        wrong.executable_path = ordinary_path(&outside);
        assert!(rebase_core(&stage, wrong).is_err());
        fs::write(&file, b"wrong").unwrap();
        assert!(rebase_core(&stage, installed).is_err());
        drop(stage);
        assert!(!dir.join("final").exists());
        assert!(outside.exists());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn cancellation_preserves_existing_folder() {
        let dir = temp();
        assert!(Stage::create(&dir).is_err());
        let target = dir.join("new");
        let stage = Stage::create(&target).unwrap();
        let path = stage.path.clone();
        let id = Uuid::new_v4().to_string();
        let job = Job::new(&id).unwrap();
        assert!(modpack_cancel(id));
        assert!(cancelled(&job.cancelled).is_err());
        drop(stage);
        assert!(!path.exists());
        assert!(!target.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
