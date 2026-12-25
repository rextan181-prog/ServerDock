//! Managed pack versions, staged dry-run and rollback. Never modify a running server.
use super::*;
use crate::{
    models::{ServerProfile, ServerStatus},
    state::AppState,
};
use std::time::Instant;
const LOCK: &str = ".serverdock-modpack-lock.json";
const PENDING: &str = ".serverdock-modpack-update-pending.json";
const MAX_LOCK: u64 = 32 * 1024 * 1024;
const PREVIEW_TTL: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LockedFile {
    path: String,
    size: u64,
    sha512: String,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PackLock {
    schema: u32,
    provider: PackProvider,
    project_id: String,
    version_id: String,
    name: String,
    minecraft_version: String,
    loader: String,
    loader_version: Option<String>,
    optional_paths: Vec<String>,
    files: Vec<LockedFile>,
    rollback_id: Option<String>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Add,
    Replace,
    Remove,
    Preserve,
    Conflict,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Change {
    path: String,
    kind: Kind,
    before: Option<LockedFile>,
    after: Option<LockedFile>,
    current: Option<LockedFile>,
    reason: String,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePreview {
    preview_id: String,
    from_version: String,
    to_version: String,
    changes: Vec<Change>,
    can_apply: bool,
    warnings: Vec<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRequest {
    server_id: String,
    version_id: String,
    operation_id: String,
    curseforge_key: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyRequest {
    server_id: String,
    preview_id: String,
    confirm_backup: bool,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateResult {
    version_id: String,
    backup_id: String,
    rollback_id: String,
    changed_files: usize,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ledger {
    schema: u32,
    rollback_id: String,
    server_path: String,
    backup_id: String,
    old_version: String,
    new_version: String,
    old_lock_hash: String,
    new_lock_hash: String,
    changes: Vec<Change>,
}
struct PreviewRecord {
    server_id: String,
    root: PathBuf,
    old: PackLock,
    next: PackLock,
    preview: UpdatePreview,
    stage: Stage,
    created: Instant,
}
static PREVIEWS: OnceLock<Mutex<HashMap<String, PreviewRecord>>> = OnceLock::new();
fn previews() -> &'static Mutex<HashMap<String, PreviewRecord>> {
    PREVIEWS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn reparse(meta: &fs::Metadata) -> bool {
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
fn regular(meta: &fs::Metadata) -> bool {
    meta.is_file() && !reparse(meta)
}
fn read_regular(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(ioe)?;
    if !regular(&meta) || meta.len() > limit {
        return Err("Некорректный файл метаданных или ссылка".into());
    }
    let mut data = Vec::new();
    File::open(path)
        .map_err(ioe)?
        .take(limit + 1)
        .read_to_end(&mut data)
        .map_err(ioe)?;
    if data.len() as u64 > limit {
        return Err("Файл метаданных слишком большой".into());
    }
    Ok(data)
}
fn sha(data: &[u8]) -> String {
    hex::encode(ring::digest::digest(&SHA512, data).as_ref())
}
fn file_hash(path: &Path, relative: &str) -> Result<LockedFile, String> {
    let m = fs::symlink_metadata(path).map_err(ioe)?;
    if !regular(&m) || m.len() > MAX_FILE {
        return Err(format!("Нельзя проверить обычный файл: {relative}"));
    }
    let mut file = File::open(path).map_err(ioe)?;
    let mut digest = Context::new(&SHA512);
    let mut buffer = [0; 65536];
    let mut bytes = 0u64;
    loop {
        let n = file.read(&mut buffer).map_err(ioe)?;
        if n == 0 {
            break;
        }
        bytes = bytes
            .checked_add(n as u64)
            .ok_or("Размер файла переполнен")?;
        if bytes > MAX_FILE {
            return Err("Файл слишком большой".into());
        }
        digest.update(&buffer[..n]);
    }
    if bytes != m.len() {
        return Err(format!("Файл изменился при проверке: {relative}"));
    }
    Ok(LockedFile {
        path: relative.into(),
        size: bytes,
        sha512: hex::encode(digest.finish().as_ref()),
    })
}
fn check_path(root: &Path, relative: &str) -> Result<Option<PathBuf>, String> {
    let root_meta = fs::symlink_metadata(root).map_err(ioe)?;
    if !root_meta.is_dir() || reparse(&root_meta) {
        return Err("Папка управляемых файлов является ссылкой".into());
    }
    let rel = safe_rel(relative)?;
    let mut at = root.to_owned();
    let parts = rel.components().collect::<Vec<_>>();
    for (i, p) in parts.iter().enumerate() {
        at.push(p.as_os_str());
        match fs::symlink_metadata(&at) {
            Ok(m) => {
                if reparse(&m)
                    || (i + 1 == parts.len() && !m.is_file())
                    || (i + 1 < parts.len() && !m.is_dir())
                {
                    return Err(format!("Ссылка или неподходящий тип пути: {relative}"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(ioe(e)),
        }
    }
    Ok(Some(at))
}
fn current(root: &Path, relative: &str) -> Result<Option<LockedFile>, String> {
    check_path(root, relative)?
        .map(|p| file_hash(&p, relative))
        .transpose()
}
fn directory(root: &Path, rel: &Path) -> Result<(), String> {
    let mut at = root.to_owned();
    for part in rel.components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err("Недопустимый путь папки".into());
        }
        at.push(part.as_os_str());
        match fs::symlink_metadata(&at) {
            Ok(m) if m.is_dir() && !reparse(&m) => {}
            Ok(_) => return Err("Папка назначения содержит ссылку или файл".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&at).map_err(ioe)?
            }
            Err(e) => return Err(ioe(e)),
        }
    }
    Ok(())
}
fn make_parent(root: &Path, rel: &Path) -> Result<(), String> {
    if let Some(p) = rel.parent() {
        directory(root, p)?;
    }
    Ok(())
}
fn write_new(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(ioe)?;
    f.write_all(data).map_err(ioe)?;
    f.sync_all().map_err(ioe)
}
fn json_bytes<T: Serialize>(v: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec_pretty(v).map_err(|_| "Не удалось сохранить метаданные обновления".into())
}
fn lock_from_stage(
    stage: &Path,
    selection: &PackSelection,
    info: &PackInspection,
    optional: &[String],
) -> Result<PackLock, String> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut total = 0u64;
    for entry in walkdir::WalkDir::new(stage)
        .follow_links(false)
        .min_depth(1)
    {
        let e = entry.map_err(|_| "Не удалось проверить подготовленные файлы")?;
        let m = fs::symlink_metadata(e.path()).map_err(ioe)?;
        if reparse(&m) || (!m.is_file() && !m.is_dir()) {
            return Err("Неожиданный тип подготовленного файла".into());
        }
        if !m.is_file() {
            continue;
        }
        let path = e
            .path()
            .strip_prefix(stage)
            .map_err(|_| "Файл оказался вне временной папки")?
            .to_string_lossy()
            .replace('\\', "/");
        safe_rel(&path)?;
        if reserved(&path) {
            return Err("В подготовленных файлах обнаружен зарезервированный путь".into());
        }
        if !seen.insert(path.to_lowercase()) {
            return Err("Конфликт путей подготовленных файлов".into());
        }
        let f = file_hash(e.path(), &path)?;
        total = total.checked_add(f.size).ok_or("Переполнение размера")?;
        if files.len() >= MAX_ENTRIES || total > MAX_TOTAL {
            return Err("Превышен размер управляемой сборки".into());
        }
        files.push(f);
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(PackLock {
        schema: 1,
        provider: selection.provider,
        project_id: selection.project_id.clone(),
        version_id: selection.version_id.clone(),
        name: info.name.clone(),
        minecraft_version: info.minecraft_version.clone(),
        loader: info.loader.clone(),
        loader_version: info.loader_version.clone(),
        optional_paths: optional.to_vec(),
        files,
        rollback_id: None,
    })
}
pub(super) fn write_initial_lock(
    stage: &Path,
    selection: &PackSelection,
    info: &PackInspection,
    optional: &[String],
) -> Result<(), String> {
    let lock = lock_from_stage(stage, selection, info, optional)?;
    write_new(&stage.join(LOCK), &json_bytes(&lock)?)
}
fn validate_lock(lock: &PackLock) -> Result<(), String> {
    if lock.schema != 1
        || lock.files.len() > MAX_ENTRIES
        || !ver(&lock.minecraft_version)
        || !matches!(
            lock.loader.as_str(),
            "vanilla" | "fabric" | "forge" | "neoforge"
        )
        || (lock.loader != "vanilla" && !lock.loader_version.as_deref().is_some_and(ver))
        || lock
            .rollback_id
            .as_deref()
            .is_some_and(|x| Uuid::parse_str(x).is_err())
    {
        return Err("Несовместимый lockfile сборки".into());
    }
    match lock.provider {
        PackProvider::Modrinth => {
            id(&lock.project_id)?;
            id(&lock.version_id)?;
        }
        PackProvider::Curseforge => {
            cfid(&lock.project_id)?;
            cfid(&lock.version_id)?;
        }
    }
    let mut seen = HashSet::new();
    let mut total = 0u64;
    for f in &lock.files {
        safe_rel(&f.path)?;
        if reserved(&f.path)
            || !hash_valid(&f.sha512, 128)
            || !seen.insert(f.path.to_lowercase())
            || f.size > MAX_FILE
        {
            return Err("Некорректный путь или хеш в lockfile".into());
        }
        total = total.checked_add(f.size).ok_or("Переполнение размера")?;
        if total > MAX_TOTAL {
            return Err("Некорректный размер lockfile".into());
        }
    }
    Ok(())
}
fn read_lock_at(path: &Path) -> Result<PackLock, String> {
    let bytes = read_regular(path, MAX_LOCK)?;
    let lock = serde_json::from_slice(&bytes).map_err(|_| "Lockfile сборки повреждён")?;
    validate_lock(&lock)?;
    Ok(lock)
}
fn same_core(old: &PackLock, next: &PackInspection) -> bool {
    old.minecraft_version == next.minecraft_version
        && old.loader == next.loader
        && old.loader_version == next.loader_version
}
fn safe_update_path(path: &str, world: &str) -> bool {
    let low = path.to_lowercase();
    let first = low.split('/').next().unwrap_or("");
    !world.eq_ignore_ascii_case(first)
        && !reserved(path)
        && matches!(
            first,
            "mods"
                | "plugins"
                | "config"
                | "defaultconfigs"
                | "kubejs"
                | "scripts"
                | "resourcepacks"
                | "datapacks"
                | "global_packs"
                | "serverconfig"
        )
}
fn world_dir(root: &Path) -> Result<String, String> {
    let path = root.join("server.properties");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok("world".into()),
        Ok(m) if regular(&m) => {
            if m.len() > 1024 * 1024 {
                return Err("server.properties слишком большой".into());
            }
            let doc = crate::config_parser::read_server_properties(&ordinary_path(root))?;
            let name = doc
                .entries
                .iter()
                .rev()
                .find(|e| e.key == "level-name")
                .map(|e| e.value.as_str())
                .unwrap_or("world");
            if name.contains('\\') || name.contains('/') || safe_rel(name).is_err() {
                return Err("Нестандартный путь мира: автоматическое обновление недоступно".into());
            }
            Ok(name.into())
        }
        Ok(_) => Err("server.properties является ссылкой".into()),
        Err(e) => Err(ioe(e)),
    }
}
fn diff(root: &Path, old: &PackLock, next: &PackLock) -> Result<(Vec<Change>, PackLock), String> {
    let world = world_dir(root)?;
    let a: BTreeMap<_, _> = old
        .files
        .iter()
        .map(|f| (f.path.to_lowercase(), f.clone()))
        .collect();
    let b: BTreeMap<_, _> = next
        .files
        .iter()
        .map(|f| (f.path.to_lowercase(), f.clone()))
        .collect();
    let keys = a
        .keys()
        .chain(b.keys())
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    let mut changes = Vec::new();
    let mut kept = Vec::new();
    for key in keys {
        let before = a.get(&key).cloned();
        let after = b.get(&key).cloned();
        let path = after.as_ref().or(before.as_ref()).unwrap().path.clone();
        let same = before == after;
        if same {
            if let Some(f) = after {
                kept.push(f);
            }
            continue;
        }
        // Never hash unrelated or protected world data. It is not a transaction target.
        let protected = !safe_update_path(&path, &world);
        let actual = if protected {
            None
        } else {
            current(root, &path)?
        };
        let (kind, reason, retain) = if before
            .as_ref()
            .zip(after.as_ref())
            .is_some_and(|(x, y)| x.path != y.path)
        {
            (
                Kind::Conflict,
                "Регистр пути изменился".into(),
                before.clone(),
            )
        } else if !safe_update_path(&path, &world) {
            (
                Kind::Preserve,
                "Защищённые файлы мира, конфигурации сервера и запуска не изменяются".into(),
                before.clone(),
            )
        } else {
            match (&before, &after, &actual) {
                (None, Some(_), None) => (Kind::Add, "Новый файл сборки".into(), after.clone()),
                (None, Some(_), Some(_)) => (
                    Kind::Conflict,
                    "Этот путь уже занят пользовательским файлом".into(),
                    None,
                ),
                (Some(old), Some(_), Some(now)) if old == now => (
                    Kind::Replace,
                    "Неизменённый файл предыдущей сборки".into(),
                    after.clone(),
                ),
                (Some(_), Some(_), _) => (
                    Kind::Conflict,
                    "Файл был изменён или удалён пользователем".into(),
                    before.clone(),
                ),
                (Some(old), None, Some(now))
                    if old == now
                        && (path.to_lowercase().starts_with("mods/")
                            || path.to_lowercase().starts_with("plugins/")) =>
                {
                    (
                        Kind::Remove,
                        "Неизменённый мод больше не входит в сборку".into(),
                        None,
                    )
                }
                (Some(_), None, _) => (
                    Kind::Preserve,
                    "Файл исключён из новой сборки, но сохранён без удаления".into(),
                    None,
                ),
                _ => return Err("Некорректный план изменений".into()),
            }
        };
        if let Some(f) = retain {
            kept.push(f);
        }
        changes.push(Change {
            path,
            kind,
            before,
            after,
            current: actual,
            reason,
        });
    }

    let mut merged = next.clone();
    kept.sort_by(|a, b| a.path.cmp(&b.path));
    merged.files = kept;
    Ok((changes, merged))
}
fn mutable(c: &Change) -> bool {
    matches!(c.kind, Kind::Add | Kind::Replace | Kind::Remove)
}
fn make_preview(
    id: String,
    old: &PackLock,
    next: &PackLock,
    changes: Vec<Change>,
) -> UpdatePreview {
    let can_apply = !changes.iter().any(|c| c.kind == Kind::Conflict);
    let warnings = if can_apply {
        vec!["Перед изменением будет создан полный проверенный снимок. Пользовательские файлы и миры не удаляются, сервер останется остановлен.".into()]
    } else {
        vec!["Обнаружены конфликтующие пользовательские файлы. Автоматическое обновление заблокировано: сохраните исходный сервер и установите новую версию отдельно.".into()]
    };
    UpdatePreview {
        preview_id: id,
        from_version: old.version_id.clone(),
        to_version: next.version_id.clone(),
        changes,
        can_apply,
        warnings,
    }
}

async fn registered(
    state: &AppState,
    sid: &str,
    offline: bool,
) -> Result<(ServerProfile, PathBuf), String> {
    let profile = state
        .servers
        .read()
        .await
        .iter()
        .find(|p| p.id == sid)
        .cloned()
        .ok_or("Сервер не найден")?;
    if profile.server_type != crate::models::ServerType::Minecraft {
        return Err("Обновление доступно только для Minecraft".into());
    }
    if offline {
        if state.processes.read().await.contains_key(sid)
            || state
                .runtimes
                .read()
                .await
                .get(sid)
                .is_some_and(|r| !matches!(r.status, ServerStatus::Offline | ServerStatus::Crashed))
        {
            return Err("Остановите сервер перед обновлением сборки".into());
        }
        state
            .check_work_dir(Path::new(&profile.working_dir), Some(sid), true)
            .await?;
        crate::process_manager::ensure_no_external_process(state, &profile).await?;
    }
    let raw = Path::new(&profile.working_dir);
    let m = fs::symlink_metadata(raw).map_err(ioe)?;
    if !m.is_dir() || reparse(&m) {
        return Err("Рабочая папка сервера должна быть обычной папкой".into());
    }
    let root = raw.canonicalize().map_err(ioe)?;
    if root.parent().is_none() {
        return Err("Папка сервера не может быть корнем диска".into());
    }
    if offline && fs::symlink_metadata(root.join(LOCK)).is_ok() {
        let lock = read_lock_at(&root.join(LOCK))?;
        check_core_provenance(&root, &profile, &lock)?;
    }
    Ok((profile, root))
}
fn check_core_provenance(
    root: &Path,
    profile: &ServerProfile,
    lock: &PackLock,
) -> Result<(), String> {
    let raw = read_regular(&root.join(".serverdock-modpack.json"), MAX_INDEX)?;
    let v: Value =
        serde_json::from_slice(&raw).map_err(|_| "Метка установленного модпака повреждена")?;
    let core = v.get("core").filter(|c| c.is_object()).ok_or(
        "Нет подтверждённых метаданных исходного ядра. Автоматическое обновление недоступно.",
    )?;
    let expected_build = lock
        .loader_version
        .as_deref()
        .unwrap_or(&lock.minecraft_version);
    if s(core, "provider") != lock.loader
        || s(core, "minecraftVersion") != lock.minecraft_version
        || s(core, "buildId") != expected_build
    {
        return Err("Исходное ядро не соответствует lockfile сборки".into());
    }
    let marker_path = s(core, "executablePath");
    let profile_path = Path::new(&profile.executable_path);
    for path in [Path::new(&marker_path), profile_path] {
        let meta = fs::symlink_metadata(path).map_err(ioe)?;
        if !regular(&meta) {
            return Err("Путь запуска ядра является ссылкой или не существует".into());
        }
    }
    let executable = profile_path.canonicalize().map_err(ioe)?;
    if !executable.starts_with(root)
        || Path::new(&marker_path).canonicalize().map_err(ioe)? != executable
    {
        return Err("Путь запуска изменён. Автоматическое обновление сборки заблокировано.".into());
    }
    let mode =
        serde_json::to_value(profile.launch_mode).map_err(|_| "Некорректный режим запуска ядра")?;
    if core.get("launchMode") != Some(&mode) {
        return Err("Режим запуска ядра изменён".into());
    }
    if let Some(meta) = &profile.core_metadata {
        let provider =
            serde_json::to_value(meta.provider).map_err(|_| "Некорректный поставщик ядра")?;
        if core.get("provider") != Some(&provider)
            || meta.minecraft_version != lock.minecraft_version
            || meta.build_id != expected_build
            || meta.sha256 != s(core, "sha256")
        {
            return Err("Метаданные профиля не совпадают с проверенным ядром сборки".into());
        }
    }
    let expected = if s(core, "launchMode") == "forgeArgs" {
        let mode = serde_json::to_value(&profile.forge_launch)
            .map_err(|_| "Некорректный дескриптор Forge")?;
        if core.get("forgeLaunch") != Some(&mode) {
            return Err("Дескриптор запуска Forge изменён".into());
        }
        core.pointer("/forgeLaunch/sha256")
            .and_then(Value::as_str)
            .unwrap_or_default()
    } else {
        core.get("sha256")
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    if !hash_valid(expected, 64) {
        return Err("Нет контрольной суммы файла запуска ядра".into());
    }
    let mut digest = Context::new(&ring::digest::SHA256);
    let mut file = File::open(&executable).map_err(ioe)?;
    let mut buf = [0u8; 65536];
    let mut bytes = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(ioe)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        if bytes > MAX_FILE {
            return Err("Файл запуска ядра слишком большой".into());
        }
        digest.update(&buf[..n]);
    }
    if !expected.eq_ignore_ascii_case(&hex::encode(digest.finish().as_ref())) {
        return Err("Файл запуска ядра был изменён".into());
    }
    Ok(())
}
fn check_marker(root: &Path, lock: &PackLock) -> Result<(), String> {
    match fs::symlink_metadata(root.join(PENDING)){
        Ok(_)=>return Err("Обнаружено незавершённое обновление. Восстановите проверенный снимок перед запуском или повторной установкой.".into()),
        Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},
        Err(e)=>return Err(ioe(e))
    }
    let raw = read_regular(&root.join(".serverdock-modpack.json"), MAX_INDEX)?;
    let v: Value =
        serde_json::from_slice(&raw).map_err(|_| "Метка установленного модпака повреждена")?;
    if s(&v, "minecraftVersion") != lock.minecraft_version
        || s(&v, "loader") != lock.loader
        || v.get("loaderVersion").and_then(Value::as_str) != lock.loader_version.as_deref()
    {
        return Err("Метка установленного ядра не совпадает с lockfile".into());
    }
    Ok(())
}
#[tauri::command]
pub async fn modpack_status(
    state: tauri::State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<Option<PackLock>, String> {
    let (_, root) = registered(&state, &server_id, false).await?;
    match fs::symlink_metadata(root.join(LOCK)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ioe(e)),
        Ok(_) => {
            let lock = read_lock_at(&root.join(LOCK))?;
            check_marker(&root, &lock)?;
            Ok(Some(lock))
        }
    }
}
#[tauri::command]
pub async fn modpack_update_preview(
    app: AppHandle,
    input: UpdateRequest,
) -> Result<UpdatePreview, String> {
    use tauri::Manager;
    let state = app.state::<Arc<AppState>>();
    let (root, old) = {
        let _guard = state.guard_operation().await?;
        let (_, root) = registered(&state, &input.server_id, true).await?;
        let old = read_lock_at(&root.join(LOCK))?;
        check_marker(&root, &old)?;
        (root, old)
    };
    if input.version_id == old.version_id {
        return Err("Эта версия сборки уже установлена".into());
    }
    let select = PackSelection {
        provider: old.provider,
        project_id: old.project_id.clone(),
        version_id: input.version_id,
        curseforge_key: input.curseforge_key,
    };
    let job = Job::new(&input.operation_id)?;
    progress(
        &app,
        &job,
        "inspect",
        0,
        0,
        "Проверяю новую версию без изменения сервера",
    );
    let prepared = prepare(
        &select,
        &job.cancelled,
        root.parent().ok_or("Нет родительской папки")?,
        Some((&app, &job)),
    )
    .await?;
    if !prepared.info.installable || !same_core(&old, &prepared.info) {
        return Err("Для этой сборки нужно другое ядро или версия Minecraft. Создайте новый сервер с точной версией; существующий мир не изменяется.".into());
    }
    // Retain only optional files explicitly selected on the previous installation;
    // new optional files are not silently enabled.
    let optional: Vec<String> = old
        .optional_paths
        .iter()
        .filter(|p| prepared.info.optional_files.iter().any(|f| &f.path == *p))
        .cloned()
        .collect();
    let target = root
        .parent()
        .ok_or("Нет родительской папки")?
        .join(format!("ServerDock-Preview-{}", Uuid::new_v4()));
    let _reservation = state.reserve_install(&target).await?;
    let stage = Stage::create(&target)?;
    let (info, _, _) = populate_stage(&app, &job, &stage.path, prepared, &optional).await?;
    cancelled(&job.cancelled)?;
    let next = lock_from_stage(&stage.path, &select, &info, &optional)?;
    let (changes, merged) = {
        let _guard = state.guard_operation().await?;
        let (_, now) = registered(&state, &input.server_id, true).await?;
        if now != root || read_lock_at(&root.join(LOCK))? != old {
            return Err(
                "Профиль или версия изменилась во время подготовки. Повторите проверку.".into(),
            );
        }
        diff(&root, &old, &next)?
    };
    let token = Uuid::new_v4().to_string();
    let mut preview = make_preview(token.clone(), &old, &merged, changes);
    preview.warnings.extend(info.warnings);
    let mut guard = previews()
        .lock()
        .map_err(|_| "Ошибка списка предварительных просмотров")?;
    guard.retain(|_, r| r.created.elapsed() < PREVIEW_TTL && r.server_id != input.server_id);
    if guard.len() >= 4 {
        return Err("Закройте предыдущие предварительные просмотры обновления".into());
    }
    guard.insert(
        token.clone(),
        PreviewRecord {
            server_id: input.server_id,
            root,
            old,
            next: merged,
            preview: preview.clone(),
            stage,
            created: Instant::now(),
        },
    );
    drop(guard);
    tokio::spawn(async move {
        tokio::time::sleep(PREVIEW_TTL).await;
        if let Ok(mut g) = previews().lock() {
            g.remove(&token);
        }
    });
    Ok(preview)
}
#[tauri::command]
pub fn modpack_update_discard(preview_id: String) -> bool {
    previews()
        .lock()
        .ok()
        .and_then(|mut g| g.remove(&preview_id))
        .is_some()
}
fn rollback_dir(root: &Path, id: &str) -> Result<PathBuf, String> {
    Uuid::parse_str(id).map_err(|_| "Некорректный ID отката")?;
    Ok(root
        .parent()
        .ok_or("Нет родительской папки сервера")?
        .join(format!(".serverdock-pack-rollback-{id}")))
}
fn rename_new(from: &Path, to: &Path) -> Result<(), String> {
    if fs::symlink_metadata(to).is_ok() {
        return Err("Путь назначения уже занят; файл не перезаписывается".into());
    }
    move_noclobber(from, to)
}
fn verify_at(root: &Path, file: &LockedFile) -> Result<(), String> {
    if current(root, &file.path)?.as_ref() != Some(file) {
        return Err(format!("Файл изменился после проверки: {}", file.path));
    }
    Ok(())
}
struct Applied {
    change: Change,
    moved_old: bool,
    moved_new: bool,
}
fn undo(
    root: &Path,
    rollback: &Path,
    applied: &[Applied],
    old_lock_moved: bool,
    new_lock_moved: bool,
    new_lock_sha: &str,
    old_lock_sha: &str,
) -> Result<(), String> {
    let mut problems = Vec::new();
    if new_lock_moved {
        match read_regular(&root.join(LOCK), MAX_LOCK) {
            Ok(raw) if sha(&raw) == new_lock_sha => {
                if let Err(e) = fs::remove_file(root.join(LOCK)) {
                    problems.push(e.to_string());
                }
            }
            _ => problems.push("Lockfile изменился после записи".into()),
        }
    }
    if old_lock_moved {
        let previous = rollback.join("previous-lock.json");
        match read_regular(&previous, MAX_LOCK) {
            Ok(raw) if sha(&raw) == old_lock_sha => {
                if let Err(e) = rename_new(&previous, &root.join(LOCK)) {
                    problems.push(e);
                }
            }
            _ => problems.push("Предыдущий lockfile повреждён".into()),
        }
    }
    for a in applied.iter().rev() {
        let result = (|| -> Result<(), String> {
            let c = &a.change;
            let rel = safe_rel(&c.path)?;
            let target = root.join(&rel);
            if a.moved_new {
                let file = c.after.as_ref().ok_or("Нет ожидаемого хеша нового файла")?;
                verify_at(root, file)?;
                fs::remove_file(&target).map_err(ioe)?;
            }
            if a.moved_old {
                let file = c
                    .before
                    .as_ref()
                    .ok_or("Нет ожидаемого хеша старого файла")?;
                verify_at(&rollback.join("files"), file)?;
                make_parent(root, &rel)?;
                rename_new(&rollback.join("files").join(&rel), &target)?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            problems.push(format!("{}: {e}", a.change.path));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}
fn remove_owned_rollback(path: &Path, root: &Path) {
    if path.parent() == root.parent()
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(".serverdock-pack-rollback-"))
        && fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !reparse(&m))
    {
        let _ = fs::remove_dir_all(path);
    }
}
fn transaction(
    root: &Path,
    source: &Path,
    old: &PackLock,
    mut next: PackLock,
    changes: &[Change],
    backup_id: &str,
) -> Result<UpdateResult, String> {
    if changes.iter().any(|c| c.kind == Kind::Conflict) {
        return Err("Конфликтующие файлы; обновление заблокировано".into());
    }
    let old_raw = read_regular(&root.join(LOCK), MAX_LOCK)?;
    if read_lock_at(&root.join(LOCK))? != *old {
        return Err("Lockfile изменился после проверки".into());
    }
    let actions: Vec<Change> = changes.iter().filter(|c| mutable(c)).cloned().collect();
    // Verify every original and staged replacement before mutating anything.
    for c in &actions {
        if current(root, &c.path)? != c.current {
            return Err(format!("Файл изменился после проверки: {}", c.path));
        }
        if let Some(after) = &c.after {
            verify_at(source, after)?;
        }
        if matches!(c.kind, Kind::Replace | Kind::Remove) && c.before != c.current {
            return Err("План меняет пользовательский файл".into());
        }
    }
    let rollback_id = Uuid::new_v4().to_string();
    let rollback = rollback_dir(root, &rollback_id)?;
    next.rollback_id = Some(rollback_id.clone());
    validate_lock(&next)?;
    let new_raw = json_bytes(&next)?;
    let old_hash = sha(&old_raw);
    let new_hash = sha(&new_raw);
    let ledger = Ledger {
        schema: 1,
        rollback_id: rollback_id.clone(),
        server_path: ordinary_path(root),
        backup_id: backup_id.into(),
        old_version: old.version_id.clone(),
        new_version: next.version_id.clone(),
        old_lock_hash: old_hash.clone(),
        new_lock_hash: new_hash.clone(),
        changes: actions.clone(),
    };
    let ledger_bytes = json_bytes(&ledger)?;
    if ledger_bytes.len() as u64 > MAX_LOCK {
        return Err("План обновления слишком большой".into());
    }
    let pending = json_bytes(
        &serde_json::json!({"rollbackId":rollback_id,"backupId":backup_id,"oldVersion":old.version_id,"newVersion":next.version_id}),
    )?;
    let pending_hash = sha(&pending);
    fs::create_dir(&rollback).map_err(ioe)?;
    let mut applied = Vec::<Applied>::new();
    let mut old_lock_moved = false;
    let mut new_lock_moved = false;
    let mut pending_created = false;
    let result = (|| -> Result<(), String> {
        fs::create_dir(rollback.join("files")).map_err(ioe)?;
        write_new(&rollback.join("ledger.json"), &ledger_bytes)?;
        write_new(&rollback.join("new-lock.tmp"), &new_raw)?;
        // Persist a verified copy of the old lock before the first file move.
        write_new(&rollback.join("previous-lock.json"), &old_raw)?;
        // A crash cannot silently leave a startable mixed-version server.
        write_new(&root.join(PENDING), &pending)?;
        pending_created = true;
        for c in actions {
            let rel = safe_rel(&c.path)?;
            let target = root.join(&rel);
            if current(root, &c.path)? != c.current {
                return Err(format!("Файл изменился во время обновления: {}", c.path));
            }
            applied.push(Applied {
                change: c.clone(),
                moved_old: false,
                moved_new: false,
            });
            let step = applied.last_mut().unwrap();
            if let Some(old) = &c.before {
                verify_at(root, old)?;
                make_parent(&rollback.join("files"), &rel)?;
                rename_new(&target, &rollback.join("files").join(&rel))?;
                step.moved_old = true;
            }
            if let Some(new) = &c.after {
                verify_at(source, new)?;
                make_parent(root, &rel)?;
                rename_new(&source.join(&rel), &target)?;
                step.moved_new = true;
            }
        }
        let current_lock = read_regular(&root.join(LOCK), MAX_LOCK)?;
        if sha(&current_lock) != old_hash {
            return Err("Lockfile изменился во время обновления".into());
        }
        // No destructive replacement: move prior file out, then move new file in.
        rename_new(&root.join(LOCK), &rollback.join("old-lock.moved"))?;
        old_lock_moved = true;
        rename_new(&rollback.join("new-lock.tmp"), &root.join(LOCK))?;
        new_lock_moved = true;
        Ok(())
    })();
    if let Err(error) = result {
        return match undo(root,&rollback,&applied,old_lock_moved,new_lock_moved,&new_hash,&old_hash){
            Ok(())=>{
                if pending_created{
                    if let Err(e)=clear_pending(root,&pending_hash){return Err(format!("Файлы откачены, но запуск заблокирован до проверки снимка {backup_id}: {e}"));}
                }
                remove_owned_rollback(&rollback,root);Err(format!("Обновление отменено, изменения откачены. {error}. Снимок: {backup_id}"))
            }
            Err(undo_error)=>Err(format!("Обновление остановлено. Часть файлов требует ручного восстановления; полный снимок {backup_id}, временные оригиналы {}. {error}; {undo_error}",ordinary_path(&rollback)))
        };
    }
    clear_pending(root, &pending_hash).map_err(|e| {
        format!("Обновление записано, но маркер запуска не снят. Проверьте снимок {backup_id}: {e}")
    })?;
    Ok(UpdateResult {
        version_id: next.version_id,
        backup_id: backup_id.into(),
        rollback_id,
        changed_files: applied.len(),
    })
}
fn clear_pending(root: &Path, expected: &str) -> Result<(), String> {
    let path = root.join(PENDING);
    if sha(&read_regular(&path, MAX_INDEX)?) != expected {
        return Err("Маркер транзакции изменён".into());
    }
    fs::remove_file(path).map_err(ioe)
}
#[tauri::command]
pub async fn modpack_update_apply(
    app: AppHandle,
    input: ApplyRequest,
) -> Result<UpdateResult, String> {
    use tauri::Manager;
    if !input.confirm_backup {
        return Err("Подтвердите проверенный план и создание снимка перед обновлением".into());
    }
    let record = previews()
        .lock()
        .map_err(|_| "Ошибка списка предварительных просмотров")?
        .remove(&input.preview_id)
        .ok_or("Предварительный просмотр истёк. Проверьте обновление ещё раз.")?;
    if record.server_id != input.server_id
        || record.created.elapsed() >= PREVIEW_TTL
        || !record.preview.can_apply
    {
        return Err("Предварительный просмотр недействителен или имеет конфликты".into());
    }
    let state = app.state::<Arc<AppState>>();
    let _operation = state.guard_operation().await?;
    state.monitoring.cancel_pending(&input.server_id);

    let (_, root) = registered(&state, &input.server_id, true).await?;
    if root != record.root || read_lock_at(&root.join(LOCK))? != record.old {
        return Err("Профиль или сборка изменились после проверки".into());
    }
    check_marker(&root, &record.old)?;
    // Revalidate exact preview changes and source checks, then take a full verified backup.
    for c in record.preview.changes.iter().filter(|c| mutable(c)) {
        if current(&root, &c.path)? != c.current {
            return Err(
                "Файлы изменились после предварительного просмотра. Повторите проверку.".into(),
            );
        }
    }
    let backup = crate::backup_engine::create_update_snapshot(
        &app,
        state.inner(),
        &input.server_id,
        format!(
            "Перед обновлением модпака {} → {}",
            record.old.version_id, record.next.version_id
        ),
    )
    .await?;
    let stage_path = record.stage.path.clone();
    let root_copy = root.clone();
    let old = record.old.clone();
    let next = record.next.clone();
    let changes = record.preview.changes.clone();
    let backup_id = backup.id.clone();
    let result = tokio::task::spawn_blocking(move || {
        transaction(&root_copy, &stage_path, &old, next, &changes, &backup_id)
    })
    .await
    .map_err(|_| "Не удалось завершить транзакцию обновления".to_string())?;
    // Record owns stage and cleans unused verified files after the transaction.
    drop(record);
    result
}

fn reverse_plan(
    root: &Path,
    old: &PackLock,
    expected_id: Option<&str>,
) -> Result<(UpdatePreview, PackLock, PathBuf), String> {
    let rid = old
        .rollback_id
        .as_deref()
        .ok_or("У этой сборки нет предыдущего обновления для отката")?;
    if expected_id.is_some_and(|x| x != rid) {
        return Err("Версия изменилась после предварительного просмотра отката".into());
    }
    let directory = rollback_dir(root, rid)?;
    let meta = fs::symlink_metadata(&directory).map_err(ioe)?;
    if !meta.is_dir() || reparse(&meta) {
        return Err("Папка отката недоступна".into());
    }
    let raw = read_regular(&directory.join("ledger.json"), MAX_LOCK)?;
    let ledger: Ledger = serde_json::from_slice(&raw).map_err(|_| "Повреждён журнал отката")?;
    let old_raw = read_regular(&root.join(LOCK), MAX_LOCK)?;
    let previous_raw = read_regular(&directory.join("previous-lock.json"), MAX_LOCK)?;
    if ledger.schema != 1
        || ledger.rollback_id != rid
        || ledger.server_path != ordinary_path(root)
        || ledger.new_version != old.version_id
        || ledger.new_lock_hash != sha(&old_raw)
        || ledger.old_lock_hash != sha(&previous_raw)
        || ledger.changes.len() > MAX_ENTRIES
    {
        return Err("Журнал отката не соответствует текущей сборке".into());
    }
    let previous = read_lock_at(&directory.join("previous-lock.json"))?;
    if previous.provider != old.provider
        || previous.project_id != old.project_id
        || previous.version_id != ledger.old_version
        || previous.minecraft_version != old.minecraft_version
        || previous.loader != old.loader
        || previous.loader_version != old.loader_version
    {
        return Err("Предыдущая версия не соответствует точному ядру и сборке".into());
    }
    let world = world_dir(root)?;
    let mut output = Vec::new();
    let mut seen = HashSet::new();
    for change in ledger.changes {
        if !mutable(&change)
            || !seen.insert(change.path.to_lowercase())
            || !safe_update_path(&change.path, &world)
        {
            return Err(
                "Журнал отката содержит защищённый, повторный или неподдерживаемый путь".into(),
            );
        }
        let before = change.after;
        let after = change.before;
        for f in before.iter().chain(after.iter()) {
            if f.path != change.path || !hash_valid(&f.sha512, 128) || f.size > MAX_FILE {
                return Err("Некорректный хеш журнала отката".into());
            }
        }
        // Verify paths recorded in both locks so an edited ledger cannot introduce arbitrary files.
        if before.as_ref().is_some_and(|f| !old.files.contains(f))
            || after.as_ref().is_some_and(|f| !previous.files.contains(f))
        {
            return Err("Журнал отката не соответствует lockfile".into());
        }
        let current_file = current(root, &change.path)?;
        let backup_ok = if let Some(file) = &after {
            verify_at(&directory.join("files"), file).is_ok()
        } else {
            true
        };
        let (kind, reason) = if current_file != before || !backup_ok {
            (
                Kind::Conflict,
                "Файл изменился после обновления или оригинал отсутствует".into(),
            )
        } else {
            match (&before, &after) {
                (None, Some(_)) => (Kind::Add, "Вернуть предыдущий файл".into()),
                (Some(_), None) => (
                    Kind::Remove,
                    "Удалить неизменённый файл, добавленный обновлением".into(),
                ),
                (Some(_), Some(_)) => (Kind::Replace, "Вернуть точную предыдущую версию".into()),
                _ => return Err("Некорректное действие журнала отката".into()),
            }
        };
        output.push(Change {
            path: change.path,
            kind,
            before,
            after,
            current: current_file,
            reason,
        });
    }
    let mut preview = make_preview(rid.into(), old, &previous, output);
    preview.warnings.push("Откат меняет только управляемые файлы предыдущего обновления. Миры, настройки сервера и новые пользовательские файлы не восстанавливаются поверх существующих.".into());
    Ok((preview, previous, directory))
}
#[tauri::command]
pub async fn modpack_rollback_preview(
    state: tauri::State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<UpdatePreview, String> {
    let _operation = state.guard_operation().await?;
    let (_, root) = registered(&state, &server_id, true).await?;
    let lock = read_lock_at(&root.join(LOCK))?;
    check_marker(&root, &lock)?;
    Ok(reverse_plan(&root, &lock, None)?.0)
}
fn copy_verified(from: &Path, to: &Path, locked: &LockedFile) -> Result<(), String> {
    verify_at(from, locked)?;
    let rel = safe_rel(&locked.path)?;
    make_parent(to, &rel)?;
    let mut source = File::open(from.join(&rel)).map_err(ioe)?;
    let mut target = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(to.join(&rel))
        .map_err(ioe)?;
    let copied = std::io::copy(&mut source, &mut target).map_err(ioe)?;
    target.sync_all().map_err(ioe)?;
    drop(target);
    if copied != locked.size {
        return Err("Размер файла отката изменился".into());
    }
    verify_at(to, locked)
}
#[tauri::command]
pub async fn modpack_rollback_apply(
    app: AppHandle,
    input: ApplyRequest,
) -> Result<UpdateResult, String> {
    use tauri::Manager;
    if !input.confirm_backup {
        return Err("Подтвердите проверенный план отката и новый снимок текущего сервера".into());
    }
    let state = app.state::<Arc<AppState>>();
    let _operation = state.guard_operation().await?;
    state.monitoring.cancel_pending(&input.server_id);
    let (_, root) = registered(&state, &input.server_id, true).await?;
    let old = read_lock_at(&root.join(LOCK))?;
    check_marker(&root, &old)?;
    let (preview, previous, originals) = reverse_plan(&root, &old, Some(&input.preview_id))?;
    if !preview.can_apply {
        return Err(
            "После обновления файлы изменились; безопасный автоматический откат невозможен".into(),
        );
    }
    let target = root
        .parent()
        .ok_or("Нет родительской папки")?
        .join(format!("ServerDock-Restore-{}", Uuid::new_v4()));
    let stage = Stage::create(&target)?;
    for change in &preview.changes {
        if let Some(file) = &change.after {
            copy_verified(&originals.join("files"), &stage.path, file)?;
        }
    }
    let backup = crate::backup_engine::create_update_snapshot(
        &app,
        state.inner(),
        &input.server_id,
        format!(
            "Перед откатом модпака {} → {}",
            old.version_id, previous.version_id
        ),
    )
    .await?;
    let stage_path = stage.path.clone();
    let root_copy = root.clone();
    let backup_id = backup.id.clone();
    let changes = preview.changes;
    let result = tokio::task::spawn_blocking(move || {
        transaction(
            &root_copy,
            &stage_path,
            &old,
            previous,
            &changes,
            &backup_id,
        )
    })
    .await
    .map_err(|_| "Не удалось завершить транзакцию отката".to_string())?;
    drop(stage);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp() -> PathBuf {
        let p = std::env::temp_dir().join(format!("serverdock-update-test-{}", Uuid::new_v4()));
        fs::create_dir(&p).unwrap();
        p
    }
    fn write_fixture(root: &Path, path: &str, data: &[u8]) -> LockedFile {
        let rel = safe_rel(path).unwrap();
        make_parent(root, &rel).unwrap();
        fs::write(root.join(&rel), data).unwrap();
        file_hash(&root.join(&rel), path).unwrap()
    }
    fn lock(version: &str, files: Vec<LockedFile>) -> PackLock {
        PackLock {
            schema: 1,
            provider: PackProvider::Modrinth,
            project_id: "test".into(),
            version_id: version.into(),
            name: "Fixture".into(),
            minecraft_version: "1.20.1".into(),
            loader: "forge".into(),
            loader_version: Some("47.2.0".into()),
            optional_paths: vec![],
            files,
            rollback_id: None,
        }
    }
    #[test]
    fn dryrun_preserves_world_and_user_changes() {
        let root = temp();
        let stage = temp();
        let oldmod = write_fixture(&root, "mods/old.jar", b"old");
        let changed = write_fixture(&root, "config/custom.toml", b"pack");
        let world = write_fixture(&root, "world/level.dat", b"player world");
        fs::write(root.join("config/custom.toml"), b"user modified").unwrap();
        write_fixture(&root, "mods/user.jar", b"user mod");
        let newmod = write_fixture(&stage, "mods/new.jar", b"new");
        let newconfig = write_fixture(&stage, "config/custom.toml", b"updated config");
        let newworld = write_fixture(&stage, "world/level.dat", b"fresh world");
        let old = lock("v1", vec![oldmod, changed, world]);
        let next = lock("v2", vec![newmod, newconfig, newworld]);
        let (changes, _) = diff(&root, &old, &next).unwrap();
        assert!(changes
            .iter()
            .any(|c| c.path == "config/custom.toml" && c.kind == Kind::Conflict));
        assert!(changes
            .iter()
            .any(|c| c.path == "world/level.dat" && c.kind == Kind::Preserve));
        assert!(changes
            .iter()
            .any(|c| c.path == "mods/new.jar" && c.kind == Kind::Add));
        assert!(changes
            .iter()
            .any(|c| c.path == "mods/old.jar" && c.kind == Kind::Remove));
        assert!(!changes.iter().any(|c| c.path == "mods/user.jar"));
        assert!(!make_preview("p".into(), &old, &next, changes).can_apply);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(stage).unwrap();
    }
    #[test]
    fn escaped_last_level_name_protects_custom_world() {
        let root = temp();
        let stage = temp();
        // Escaped key and Unicode/continued value use the actual shared Java parser.
        fs::write(
            root.join("server.properties"),
            b"level-name=world\nlevel\\u002dname=m\\\n  ods\n",
        )
        .unwrap();
        assert_eq!(world_dir(&root).unwrap(), "mods");
        let oldmod = write_fixture(&root, "mods/data.dat", b"custom world");
        let newmod = write_fixture(&stage, "mods/data.dat", b"new pack file");
        let (changes, _) =
            diff(&root, &lock("v1", vec![oldmod]), &lock("v2", vec![newmod])).unwrap();
        assert_eq!(changes.len(), 1);
        assert!(changes[0].kind == Kind::Preserve);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(stage).unwrap();
    }
    #[test]
    fn update_and_managed_rollback_preserve_world() {
        let parent = temp();
        let root = parent.join("server");
        let stage = parent.join("stage");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&stage).unwrap();
        let oldmod = write_fixture(&root, "mods/old.jar", b"old");
        let same = write_fixture(&root, "config/same.toml", b"unchanged");
        write_fixture(&root, "world/level.dat", b"world");
        write_fixture(&root, "mods/user.jar", b"user");
        let newmod = write_fixture(&stage, "mods/new.jar", b"new");
        let same_new = write_fixture(&stage, "config/same.toml", b"unchanged");
        let old = lock("v1", vec![oldmod, same]);
        let next = lock("v2", vec![newmod, same_new]);
        write_new(&root.join(LOCK), &json_bytes(&old).unwrap()).unwrap();
        let (changes, merged) = diff(&root, &old, &next).unwrap();
        let res = transaction(&root, &stage, &old, merged, &changes, "fixture-backup").unwrap();
        assert_eq!(res.changed_files, 2);
        assert!(!root.join("mods/old.jar").exists());
        assert!(root.join("mods/new.jar").is_file());
        assert!(root.join("mods/user.jar").is_file());
        let installed = read_lock_at(&root.join(LOCK)).unwrap();
        assert_eq!(installed.version_id, "v2");
        let (preview, previous, originals) = reverse_plan(&root, &installed, None).unwrap();
        assert!(preview.can_apply);
        let source = parent.join("restore");
        fs::create_dir(&source).unwrap();
        for change in &preview.changes {
            if let Some(file) = &change.after {
                copy_verified(&originals.join("files"), &source, file).unwrap();
            }
        }
        let restored = transaction(
            &root,
            &source,
            &installed,
            previous,
            &preview.changes,
            "fixture-rollback-backup",
        )
        .unwrap();
        assert_eq!(restored.version_id, "v1");
        assert_eq!(fs::read(root.join("mods/old.jar")).unwrap(), b"old");
        assert!(!root.join("mods/new.jar").exists());
        assert_eq!(fs::read(root.join("world/level.dat")).unwrap(), b"world");
        assert_eq!(fs::read(root.join("mods/user.jar")).unwrap(), b"user");
        fs::remove_dir_all(parent).unwrap();
    }
    #[test]
    fn stale_diff_and_conflict_do_not_mutate() {
        let parent = temp();
        let root = parent.join("server");
        let stage = parent.join("stage");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&stage).unwrap();
        let before = write_fixture(&root, "mods/a.jar", b"old");
        let after = write_fixture(&stage, "mods/a.jar", b"new");
        let old = lock("v1", vec![before]);
        let next = lock("v2", vec![after]);
        write_new(&root.join(LOCK), &json_bytes(&old).unwrap()).unwrap();
        let (changes, merged) = diff(&root, &old, &next).unwrap();
        fs::write(root.join("mods/a.jar"), b"changed by user").unwrap();
        assert!(transaction(&root, &stage, &old, merged, &changes, "fixture").is_err());
        assert_eq!(
            fs::read(root.join("mods/a.jar")).unwrap(),
            b"changed by user"
        );
        assert_eq!(read_lock_at(&root.join(LOCK)).unwrap().version_id, "v1");
        fs::remove_dir_all(parent).unwrap();
    }
}
