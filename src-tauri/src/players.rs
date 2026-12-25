//! Server-local player administration. Only selected registered Minecraft servers
//! are eligible. Inventory is read from saved NBT; no console inventory command,
//! player data write, network lookup, or broadcast is involved.
use crate::models::{ServerProfile, ServerStatus, ServerType};
use crate::process_manager;
use crate::state::{ActiveProcess, AppState};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use tauri::State;
use uuid::Uuid;

const MAX_LIST: u64 = 8 * 1024 * 1024;
const MAX_NBT_COMPRESSED: u64 = 8 * 1024 * 1024;
const MAX_NBT_DECOMPRESSED: u64 = 16 * 1024 * 1024;
const MAX_NBT_DEPTH: usize = 64;
const MAX_NBT_TAGS: usize = 300_000;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerRow {
    pub name: String,
    pub uuid: Option<String>,
    /// Current server log-derived presence, not a network account lookup.
    pub online: bool,
    pub whitelisted: Option<bool>,
    pub operator: Option<bool>,
    pub banned: Option<bool>,
    pub identity_conflict: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayersSnapshot {
    pub players: Vec<PlayerRow>,
    pub server_online: bool,
    pub whitelist_enabled: Option<bool>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InventoryItem {
    pub slot: u8,
    pub item_id: String,
    pub count: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InventorySnapshot {
    pub player_name: String,
    pub player_uuid: String,
    /// Last modified on disk. Even for a connected player this is NOT live state.
    pub saved_at_ms: Option<u64>,
    pub online: bool,
    pub data_version: Option<i32>,
    pub items: Vec<InventoryItem>,
    pub skipped_items: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PlayerAction {
    WhitelistAdd,
    WhitelistRemove,
    Kick,
    Ban,
    Pardon,
    Op,
    Deop,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerActionResult {
    pub action: PlayerAction,
    pub player_name: String,
    pub status: &'static str,
    pub message: String,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 16
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn canonical_uuid(value: &str) -> Option<String> {
    let id = Uuid::parse_str(value).ok()?;
    if id.is_nil() {
        return None;
    }
    Some(id.hyphenated().to_string())
}

fn key(name: &str) -> String {
    name.to_ascii_lowercase()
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

fn server_root(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("Нужен абсолютный путь к папке Minecraft-сервера".into());
    }
    let meta = fs::symlink_metadata(path).map_err(|_| "Папка сервера недоступна")?;
    if !meta.is_dir() || is_reparse(&meta) {
        return Err("Для чтения игроков нужна обычная папка сервера без ссылок/junction".into());
    }
    fs::canonicalize(path).map_err(|_| "Не удалось проверить папку сервера".into())
}

/// Only bounded files inside the selected server. Refuse junctions, symbolic links,
/// alternate streams and parent/absolute paths, including intermediate directories.
fn safe_file(root: &Path, relative: &Path) -> Result<Option<PathBuf>, String> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err("Недопустимый относительный путь к данным игрока".into());
        };
        if name.to_string_lossy().contains([':', '\0']) {
            return Err("Недопустимый компонент пути к данным игрока".into());
        }
        current.push(name);
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("Нет доступа к локальным данным игрока".into()),
        };
        if is_reparse(&meta) {
            return Err("Ссылка/junction в пути к данным игрока не поддерживается".into());
        }
    }
    let canonical =
        fs::canonicalize(&current).map_err(|_| "Не удалось проверить путь к данным игрока")?;
    if !canonical.starts_with(root) {
        return Err("Файл данных игрока находится за пределами сервера".into());
    }
    let meta = fs::symlink_metadata(&canonical).map_err(|_| "Нет доступа к данным игрока")?;
    if !meta.is_file() || is_reparse(&meta) {
        return Err("Ожидался обычный файл данных Minecraft".into());
    }
    Ok(Some(canonical))
}

type LocalFileSnapshot = (Vec<u8>, Option<u64>);

fn read_local(root: &Path, relative: &Path, max: u64) -> Result<Option<LocalFileSnapshot>, String> {
    let Some(path) = safe_file(root, relative)? else {
        return Ok(None);
    };
    let file = fs::File::open(&path).map_err(|_| "Нет доступа к локальному файлу игроков")?;
    let meta = file
        .metadata()
        .map_err(|_| "Не удалось прочитать метаданные файла игроков")?;
    if meta.len() > max {
        return Err("Файл игроков превышает предел размера".into());
    }
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| d.as_millis().try_into().ok());
    let mut bytes = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Не удалось прочитать файл игроков")?;
    if bytes.len() as u64 > max {
        return Err("Файл игроков превышает предел размера".into());
    }
    Ok(Some((bytes, modified)))
}

#[derive(Clone, Debug, Deserialize)]
struct LocalPlayerRecord {
    name: String,
    uuid: String,
}

impl LocalPlayerRecord {
    fn normalized(mut self) -> Result<Self, String> {
        if !valid_name(&self.name) {
            return Err("Некорректное имя в списке Minecraft".into());
        }
        self.uuid = canonical_uuid(&self.uuid).ok_or("Некорректный UUID в списке Minecraft")?;
        Ok(self)
    }
}

fn read_records(root: &Path, file: &str) -> Result<Option<Vec<LocalPlayerRecord>>, String> {
    let Some((bytes, _)) = read_local(root, Path::new(file), MAX_LIST)? else {
        return Ok(None);
    };
    let records: Vec<LocalPlayerRecord> = serde_json::from_slice(&bytes).map_err(|_| {
        format!("Не удалось прочитать {file}; формат списка не поддерживается или файл поврежден.")
    })?;
    if records.len() > 100_000 {
        return Err(format!("Слишком большой список {file}."));
    }
    Ok(Some(
        records
            .into_iter()
            .map(LocalPlayerRecord::normalized)
            .collect::<Result<_, _>>()?,
    ))
}

fn get_property(root: &Path, wanted: &str) -> Result<Option<String>, String> {
    let Some((bytes, _)) = read_local(root, Path::new("server.properties"), 1024 * 1024)? else {
        return Ok(None);
    };
    let text =
        std::str::from_utf8(&bytes).map_err(|_| "Неподдерживаемая кодировка server.properties")?;
    let mut found = None;
    for line in text.lines() {
        let line = line.trim_start();
        if line.starts_with('#') || line.starts_with('!') || line.is_empty() {
            continue;
        }
        // Java .properties permits '=', ':' or whitespace separators.
        // Never silently fall back to another world for an unsupported value.
        let Some(rest) = line.strip_prefix(wanted) else {
            continue;
        };
        if !rest.is_empty() && !rest.starts_with(['=', ':', ' ', '\t']) {
            continue;
        }
        if found.is_some() {
            return Err(format!(
                "Свойство {wanted} неоднозначно; проверьте server.properties"
            ));
        }
        let value = rest.trim_start();
        let value = value
            .strip_prefix('=')
            .or_else(|| value.strip_prefix(':'))
            .unwrap_or(value)
            .trim();
        if value.contains('\\') {
            return Err(format!(
                "Свойство {wanted} использует неподдерживаемые экранирования Java."
            ));
        }
        found = Some(value.to_string());
    }
    Ok(found)
}

fn world_dir(root: &Path) -> Result<PathBuf, String> {
    let level = get_property(root, "level-name")?.unwrap_or_else(|| "world".into());
    // Java .properties escapes/backslashes are deliberately not interpreted.
    // Accept simple names or normal forward-slash relative folder components.
    if level.is_empty()
        || level.len() > 512
        || level.contains(['\\', ':', '\0'])
        || level.chars().any(|c| c.is_control())
    {
        return Err(
            "Указан неподдерживаемый level-name. Нужна локальная папка мира внутри сервера.".into(),
        );
    }
    let path = PathBuf::from(level);
    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("Папка мира выходит за пределы сервера".into());
    }
    Ok(path)
}

#[derive(Default)]
struct PlayerSources {
    cache: Option<Vec<LocalPlayerRecord>>,
    whitelist: Option<Vec<LocalPlayerRecord>>,
    ops: Option<Vec<LocalPlayerRecord>>,
    bans: Option<Vec<LocalPlayerRecord>>,
    warnings: Vec<String>,
}

fn read_sources(root: &Path) -> PlayerSources {
    let mut src = PlayerSources::default();
    for (name, output) in [
        ("usercache.json", &mut src.cache),
        ("whitelist.json", &mut src.whitelist),
        ("ops.json", &mut src.ops),
        ("banned-players.json", &mut src.bans),
    ] {
        match read_records(root, name) {
            Ok(Some(records)) => *output = Some(records),
            Ok(None) => src.warnings.push(format!("{name}: файла пока нет.")),
            Err(e) => src.warnings.push(format!("{name}: {e}")),
        }
    }
    src
}

fn blank_row(name: &str) -> PlayerRow {
    PlayerRow {
        name: name.into(),
        uuid: None,
        online: false,
        whitelisted: None,
        operator: None,
        banned: None,
        identity_conflict: false,
    }
}

fn merge_record(rows: &mut BTreeMap<String, PlayerRow>, record: &LocalPlayerRecord) {
    let row = rows
        .entry(key(&record.name))
        .or_insert_with(|| blank_row(&record.name));
    if let Some(old) = &row.uuid {
        if old != &record.uuid {
            row.identity_conflict = true;
        }
    } else {
        row.uuid = Some(record.uuid.clone());
    }
}

fn build_rows(src: &PlayerSources, current: &[String], running: bool) -> Vec<PlayerRow> {
    let mut rows = BTreeMap::new();
    // Name precedence: usercache first, then other server records, then the
    // observed current join list. Same UUID/name conflict is never guessed.
    for source in [&src.cache, &src.whitelist, &src.ops, &src.bans]
        .into_iter()
        .flatten()
    {
        for record in source {
            merge_record(&mut rows, record);
        }
    }
    if running {
        for name in current.iter().filter(|n| valid_name(n)) {
            let row = rows.entry(key(name)).or_insert_with(|| blank_row(name));
            row.name = name.clone();
            row.online = true;
        }
    }
    // Include every UUID/name pair, including secondary UUIDs belonging to
    // an already-conflicting name. Do not lose alias conflicts by merging first.
    let mut aliases: HashMap<String, HashSet<String>> = HashMap::new();
    for source in [&src.cache, &src.whitelist, &src.ops, &src.bans]
        .into_iter()
        .flatten()
    {
        for record in source {
            aliases
                .entry(record.uuid.clone())
                .or_default()
                .insert(key(&record.name));
        }
    }
    let conflicts: HashSet<_> = aliases
        .into_values()
        .filter(|names| names.len() > 1)
        .flatten()
        .collect();
    // Membership sets prevent repeated scans of potentially long player lists.
    let as_set = |source: &Option<Vec<LocalPlayerRecord>>| {
        source
            .as_ref()
            .map(|list| list.iter().map(|r| key(&r.name)).collect::<HashSet<_>>())
    };
    let whitelist = as_set(&src.whitelist);
    let ops = as_set(&src.ops);
    let bans = as_set(&src.bans);
    for (name, row) in &mut rows {
        if conflicts.contains(name) {
            row.identity_conflict = true;
        }
        row.whitelisted = whitelist.as_ref().map(|list| list.contains(name));
        row.operator = ops.as_ref().map(|list| list.contains(name));
        row.banned = bans.as_ref().map(|list| list.contains(name));
        if row.identity_conflict {
            row.uuid = None;
        }
    }
    let mut list: Vec<_> = rows.into_values().collect();
    list.sort_by(|a, b| {
        b.online
            .cmp(&a.online)
            .then_with(|| key(&a.name).cmp(&key(&b.name)))
    });
    list
}

async fn selected_minecraft(state: &AppState, id: &str) -> Result<ServerProfile, String> {
    let profile = state
        .servers
        .read()
        .await
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or("Сервер не найден")?;
    if profile.server_type != ServerType::Minecraft {
        return Err("Управление игроками доступно только для Minecraft Java".into());
    }
    Ok(profile)
}
async fn current_players(state: &AppState, id: &str) -> (bool, Vec<String>) {
    let rt = state.runtimes.read().await;
    if let Some(runtime) = rt.get(id) {
        (
            runtime.status == ServerStatus::Online,
            runtime.online_players.clone(),
        )
    } else {
        (false, Vec::new())
    }
}

fn snapshot_at(root: &Path, current: &[String], running: bool) -> PlayersSnapshot {
    let sources = read_sources(root);
    let list = build_rows(&sources, current, running);
    let mut warnings = sources.warnings;
    let whitelist_enabled = match get_property(root, "white-list") {
        Ok(Some(v)) if v.eq_ignore_ascii_case("true") => Some(true),
        Ok(Some(v)) if v.eq_ignore_ascii_case("false") => Some(false),
        Ok(_) => None,
        Err(e) => {
            warnings.push(e);
            None
        }
    };
    PlayersSnapshot {
        players: list,
        server_online: running,
        whitelist_enabled,
        warnings,
    }
}

#[tauri::command]
pub async fn list_players(
    state: State<'_, Arc<AppState>>,
    server_id: String,
) -> Result<PlayersSnapshot, String> {
    let profile = selected_minecraft(&state, &server_id).await?;
    let root = server_root(Path::new(&profile.working_dir))?;
    let (running, current) = current_players(&state, &server_id).await;
    tokio::task::spawn_blocking(move || snapshot_at(&root, &current, running))
        .await
        .map_err(|_| "Не удалось прочитать список игроков".into())
}

fn action_command(action: PlayerAction, name: &str) -> Result<String, String> {
    if !valid_name(name) {
        return Err("Допустимо только имя Minecraft: латиница, цифры и _ (до 16 символов)".into());
    }
    let verb = match action {
        PlayerAction::WhitelistAdd => "whitelist add",
        PlayerAction::WhitelistRemove => "whitelist remove",
        PlayerAction::Kick => "kick",
        PlayerAction::Ban => "ban",
        PlayerAction::Pardon => "pardon",
        PlayerAction::Op => "op",
        PlayerAction::Deop => "deop",
    };
    Ok(format!("{verb} {name}"))
}

fn target_file(action: PlayerAction) -> Option<(&'static str, bool)> {
    match action {
        PlayerAction::WhitelistAdd => Some(("whitelist.json", true)),
        PlayerAction::WhitelistRemove => Some(("whitelist.json", false)),
        PlayerAction::Ban => Some(("banned-players.json", true)),
        PlayerAction::Pardon => Some(("banned-players.json", false)),
        PlayerAction::Op => Some(("ops.json", true)),
        PlayerAction::Deop => Some(("ops.json", false)),
        PlayerAction::Kick => None,
    }
}

fn file_postcondition(
    root: &Path,
    action: PlayerAction,
    name: &str,
    uuid: Option<&str>,
) -> Result<Option<bool>, String> {
    let Some((file, desired_present)) = target_file(action) else {
        return Ok(None);
    };
    let Some(records) = read_records(root, file)? else {
        return Ok(None);
    };
    let mut matches = records.iter().filter(|p| key(&p.name) == key(name));
    if let Some(record) = matches.next() {
        if matches.next().is_some()
            || uuid.is_some_and(|value| record.uuid != value)
            || records
                .iter()
                .any(|other| other.uuid == record.uuid && key(&other.name) != key(name))
        {
            return Err("Запись игрока неоднозначна; результат нельзя подтвердить".into());
        }
        Ok(Some(desired_present))
    } else if let Some(uuid) = uuid {
        // A renamed account may still be listed under its old name.
        if records.iter().any(|r| r.uuid == uuid) {
            Err("UUID игрока указан под другим именем; результат нельзя подтвердить".into())
        } else {
            Ok(Some(!desired_present))
        }
    } else {
        Ok(Some(!desired_present))
    }
}

async fn same_process(state: &AppState, id: &str, previous: &Arc<ActiveProcess>) -> bool {
    let procs = state.processes.read().await;
    procs.get(id).is_some_and(|p| Arc::ptr_eq(p, previous))
}

#[tauri::command]
pub async fn moderate_player(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    action: PlayerAction,
    player_name: String,
    player_uuid: Option<String>,
    confirmed: bool,
) -> Result<PlayerActionResult, String> {
    if !confirmed {
        return Err("Подтвердите выбранное действие".into());
    }
    let command = action_command(action, &player_name)?;
    let _operation = state.guard_operation().await?;
    let profile = selected_minecraft(&state, &server_id).await?;
    let root = server_root(Path::new(&profile.working_dir))?;
    let (running, current) = current_players(&state, &server_id).await;
    if !running {
        return Err("Для команд управления игроками запустите сервер через ServerDock".into());
    }
    let process = state
        .processes
        .read()
        .await
        .get(&server_id)
        .cloned()
        .ok_or("ServerDock не управляет запущенным процессом сервера")?;
    if process
        .stop_requested
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err("Сервер останавливается; действие не выполнялось".into());
    }
    let snapshot = snapshot_at(&root, &current, running);
    let chosen = snapshot
        .players
        .iter()
        .find(|r| key(&r.name) == key(&player_name));
    let provided_uuid = player_uuid
        .as_deref()
        .map(|v| canonical_uuid(v).ok_or("Некорректный UUID игрока"))
        .transpose()?;
    let uuid = match chosen {
        Some(row) if row.identity_conflict => {
            return Err(
                "Имя игрока неоднозначно; сначала устраните конфликт локальных записей".into(),
            )
        }
        Some(row) => {
            if provided_uuid.is_some() && provided_uuid != row.uuid {
                return Err("Данные игрока изменились. Обновите список.".into());
            }
            if action != PlayerAction::Kick
                && row.uuid.is_none()
                && action != PlayerAction::WhitelistAdd
            {
                return Err("Сервер не подтвердил UUID игрока; действие заблокировано".into());
            }
            row.uuid.clone()
        }
        None if action == PlayerAction::WhitelistAdd && provided_uuid.is_none() => None,
        None => return Err("Игрок не найден в локальных записях сервера".into()),
    };
    if action == PlayerAction::Kick && !chosen.is_some_and(|r| r.online) {
        return Err("Игрок не наблюдается в сети".into());
    }
    if target_file(action).is_some()
        && file_postcondition(&root, action, &player_name, uuid.as_deref())? == Some(true)
    {
        return Ok(PlayerActionResult { action, player_name, status: "alreadySatisfied",
                message: "Локальный список сервера уже соответствует выбранному действию. Команда не отправлена.".into() });
    }
    if !same_process(&state, &server_id, &process).await {
        return Err("Процесс сервера изменился; действие не выполнено".into());
    }
    // No arbitrary command or reason from the UI; username syntax checked above.
    // Keep global operation guard through sending, then release for normal stop/restart.
    process_manager::send_raw_command_silent(state.inner(), &server_id, &command).await?;
    drop(_operation);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        if !same_process(&state, &server_id, &process).await {
            break;
        }
        let verified = if action == PlayerAction::Kick {
            let (_, players) = current_players(&state, &server_id).await;
            !players.iter().any(|p| key(p) == key(&player_name))
        } else {
            // The server updates its own whitelist/OP/ban file. No direct file write,
            // no success claim based solely on a dispatched console command.
            file_postcondition(&root, action, &player_name, uuid.as_deref())
                .ok()
                .flatten()
                == Some(true)
        };
        if verified && same_process(&state, &server_id, &process).await {
            return Ok(PlayerActionResult {
                action,
                player_name,
                status: "verified",
                message: if action == PlayerAction::Kick {
                    "После команды игрок больше не наблюдается в сети.".into()
                } else {
                    "Изменение подтверждено локальным списком Minecraft-сервера.".into()
                },
            });
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    Ok(PlayerActionResult { action, player_name, status: "sentUnconfirmed",
        message: "Команда отправлена, но результат не подтверждён сервером. Обновите список или проверьте консоль; не повторяйте действие вслепую.".into() })
}

// Minimal bounded NBT parser. It deliberately does not deserialize arbitrary
// tags/items into the UI, read EnderItems, or expose lore/components/NBT text.
struct Nbt<'a> {
    data: &'a [u8],
    at: usize,
    budget: usize,
}
impl<'a> Nbt<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            at: 0,
            budget: MAX_NBT_TAGS,
        }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).ok_or("Некорректный размер NBT")?;
        if end > self.data.len() {
            return Err("Файл NBT поврежден или записывается сервером".into());
        }
        let slice = &self.data[self.at..end];
        self.at = end;
        Ok(slice)
    }
    fn tick(&mut self, depth: usize) -> Result<(), String> {
        if depth > MAX_NBT_DEPTH || self.budget == 0 {
            return Err("NBT превышает предел сложности".into());
        }
        self.budget -= 1;
        Ok(())
    }
    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn int(&mut self) -> Result<i32, String> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn long(&mut self) -> Result<i64, String> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<&'a [u8], String> {
        let n = u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize;
        self.take(n)
    }
    fn length(&mut self) -> Result<usize, String> {
        let n = self.int()?;
        usize::try_from(n).map_err(|_| "Отрицательная длина NBT".into())
    }
    fn skip(&mut self, kind: u8, depth: usize) -> Result<(), String> {
        self.tick(depth)?;
        match kind {
            1 => {
                self.take(1)?;
            }
            2 => {
                self.take(2)?;
            }
            3 | 5 => {
                self.take(4)?;
            }
            4 | 6 => {
                self.take(8)?;
            }
            7 | 11 | 12 => {
                let item_size = match kind {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                };
                let n = self
                    .length()?
                    .checked_mul(item_size)
                    .ok_or("Слишком большой массив NBT")?;
                self.take(n)?;
            }
            8 => {
                self.string()?;
            }
            9 => {
                let inner = self.byte()?;
                let count = self.length()?;
                if count > self.budget || inner > 12 || (inner == 0 && count != 0) {
                    return Err("Некорректный список NBT".into());
                }
                for _ in 0..count {
                    self.skip(inner, depth + 1)?;
                }
            }
            10 => loop {
                let child = self.byte()?;
                if child == 0 {
                    break;
                }
                self.string()?;
                self.skip(child, depth + 1)?;
            },
            _ => return Err("Неподдерживаемый тип тега NBT".into()),
        }
        Ok(())
    }
}

#[derive(Default)]
struct StackFields {
    slot: Option<u8>,
    id: Option<String>,
    count: Option<u32>,
    saw_count: bool,
    modern: bool,
}

fn item_id(raw: &[u8]) -> Option<String> {
    if raw.is_empty()
        || raw.len() > 256
        || !raw
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(*c, b'_' | b':' | b'.' | b'/' | b'-'))
    {
        return None;
    }
    String::from_utf8(raw.to_vec()).ok()
}

fn parse_stack(nbt: &mut Nbt<'_>) -> Result<StackFields, String> {
    let mut stack = StackFields::default();
    let mut seen_slot = false;
    let mut seen_id = false;
    loop {
        nbt.tick(3)?;
        let kind = nbt.byte()?;
        if kind == 0 {
            break;
        }
        let name = nbt.string()?;
        match name {
            b"Slot" | b"slot" => {
                if seen_slot {
                    return Err("Повторяющийся Slot в NBT".into());
                }
                seen_slot = true;
                stack.slot = match kind {
                    1 => Some(nbt.byte()?),
                    3 => u8::try_from(nbt.int()?).ok(),
                    other => {
                        nbt.skip(other, 4)?;
                        None
                    }
                };
            }
            b"id" => {
                if seen_id {
                    return Err("Повторяющийся item id в NBT".into());
                }
                seen_id = true;
                if kind == 8 {
                    stack.id = item_id(nbt.string()?);
                } else {
                    nbt.skip(kind, 4)?;
                }
            }
            b"Count" | b"count" => {
                if stack.saw_count {
                    return Err("Повторяющийся count в NBT".into());
                }
                stack.saw_count = true;
                stack.modern |= name == b"count";
                stack.count = match kind {
                    1 => u32::try_from(nbt.byte()? as i8).ok(),
                    3 => u32::try_from(nbt.int()?).ok(),
                    other => {
                        nbt.skip(other, 4)?;
                        None
                    }
                };
            }
            b"components" => {
                stack.modern = true;
                nbt.skip(kind, 4)?;
            }
            _ => nbt.skip(kind, 4)?,
        }
    }
    Ok(stack)
}

#[derive(Default)]
struct ParsedInventory {
    data_version: Option<i32>,
    embedded_uuid: Option<Uuid>,
    items: Vec<InventoryItem>,
    skipped: usize,
}

fn parse_inventory(data: &[u8]) -> Result<ParsedInventory, String> {
    let mut nbt = Nbt::new(data);
    if nbt.byte()? != 10 {
        return Err("Неподдерживаемый корневой тег NBT игрока".into());
    }
    nbt.string()?; // root compound name (usually empty)
    let mut data_version = None;
    let mut stacks = None;
    let mut embedded_uuid = None;
    let mut uuid_most = None;
    let mut uuid_least = None;
    loop {
        nbt.tick(1)?;
        let kind = nbt.byte()?;
        if kind == 0 {
            break;
        }
        let field = nbt.string()?;
        match (field, kind) {
            (b"DataVersion", 3) => {
                if data_version.is_some() {
                    return Err("Дублирующийся DataVersion".into());
                }
                data_version = Some(nbt.int()?);
            }
            (b"Inventory", 9) => {
                if stacks.is_some() {
                    return Err("Дублирующийся Inventory".into());
                }
                let inner = nbt.byte()?;
                let len = nbt.length()?;
                if len > 1024 || (inner != 10 && !(inner == 0 && len == 0)) {
                    return Err("Формат инвентаря этой версии не поддерживается".into());
                }
                let mut list = Vec::with_capacity(len);
                for _ in 0..len {
                    list.push(parse_stack(&mut nbt)?);
                }
                stacks = Some(list);
            }
            (b"Inventory", _) => {
                return Err("Формат инвентаря этой версии не поддерживается".into())
            }
            (b"UUID", 11) => {
                if embedded_uuid.is_some() || nbt.length()? != 4 {
                    return Err("Некорректный UUID в данных игрока".into());
                }
                embedded_uuid = Some(Uuid::from_bytes(nbt.take(16)?.try_into().unwrap()));
            }
            (b"UUIDMost", 4) => {
                if uuid_most.is_some() {
                    return Err("Дублирующийся UUIDMost в NBT".into());
                }
                uuid_most = Some(nbt.long()?);
            }
            (b"UUIDLeast", 4) => {
                if uuid_least.is_some() {
                    return Err("Дублирующийся UUIDLeast в NBT".into());
                }
                uuid_least = Some(nbt.long()?);
            }
            _ => nbt.skip(kind, 2)?,
        }
    }
    if nbt.at != data.len() {
        return Err("Неподдерживаемые лишние данные после NBT игрока".into());
    }
    if let (Some(most), Some(least)) = (uuid_most, uuid_least) {
        let old = Uuid::from_u128(((most as u64 as u128) << 64) | least as u64 as u128);
        if embedded_uuid.is_some_and(|id| id != old) {
            return Err("Конфликт UUID в сохранении игрока".into());
        }
        embedded_uuid = Some(old);
    } else if uuid_most.is_some() || uuid_least.is_some() {
        return Err("Неполный UUID в сохранении игрока".into());
    }
    let stacks = stacks.ok_or("В сохранении отсутствует поддерживаемый список Inventory")?;
    let mut result = ParsedInventory {
        data_version,
        embedded_uuid,
        ..Default::default()
    };
    let mut slots: HashMap<u8, InventoryItem> = HashMap::new();
    let mut conflicting = HashSet::new();
    for stack in stacks {
        let count = if !stack.saw_count && (stack.modern || data_version.is_some_and(|v| v >= 3837))
        {
            Some(1) // Java 1.20.5+ item-stack count may be omitted and defaults to 1.
        } else {
            stack.count
        };
        match (stack.slot, stack.id, count) {
            (Some(slot), Some(item_id), Some(count))
                if count > 0
                    && count <= 1_000_000
                    && item_id != "minecraft:air"
                    && item_id != "air" =>
            {
                if conflicting.contains(&slot) {
                    result.skipped += 1;
                    continue;
                }
                if slots
                    .insert(
                        slot,
                        InventoryItem {
                            slot,
                            item_id,
                            count,
                        },
                    )
                    .is_some()
                {
                    slots.remove(&slot);
                    conflicting.insert(slot);
                    result.skipped += 2;
                }
            }
            _ => result.skipped += 1,
        }
    }
    result.items = slots.into_values().collect();
    result.items.sort_by_key(|item| item.slot);
    Ok(result)
}

fn decode_playerdata(bytes: &[u8]) -> Result<ParsedInventory, String> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut data = Vec::new();
        GzDecoder::new(bytes)
            .take(MAX_NBT_DECOMPRESSED + 1)
            .read_to_end(&mut data)
            .map_err(|_| "Сжатое NBT сохранение повреждено или обновляется")?;
        if data.len() as u64 > MAX_NBT_DECOMPRESSED {
            return Err("Инвентарь превышает предел размера NBT".into());
        }
        parse_inventory(&data)
    } else if bytes.first() == Some(&10) {
        parse_inventory(bytes)
    } else {
        Err("Неподдерживаемый формат сохранения Java Edition".into())
    }
}

fn saved_inventory(
    root: &Path,
    name: &str,
    uuid: &str,
    online: bool,
) -> Result<InventorySnapshot, String> {
    let id = Uuid::parse_str(uuid).map_err(|_| "Некорректный UUID игрока")?;
    let relative = world_dir(root)?
        .join("playerdata")
        .join(format!("{}.dat", id.hyphenated()));
    let Some((bytes, modified)) = read_local(root, &relative, MAX_NBT_COMPRESSED)? else {
        return Err("Нет сохранения playerdata для игрока в текущем мире. Возможно, он еще не заходил или сервер использует иной формат.".into());
    };
    let parsed = decode_playerdata(&bytes)?;
    if parsed.embedded_uuid.is_some_and(|value| value != id) {
        return Err("UUID внутри сохранения не соответствует выбранному игроку".into());
    }
    Ok(InventorySnapshot {
        player_name: name.into(),
        player_uuid: id.hyphenated().to_string(),
        saved_at_ms: modified,
        online,
        data_version: parsed.data_version,
        items: parsed.items,
        skipped_items: parsed.skipped,
    })
}

#[tauri::command]
pub async fn read_player_inventory(
    state: State<'_, Arc<AppState>>,
    server_id: String,
    player_name: String,
    player_uuid: String,
) -> Result<InventorySnapshot, String> {
    if !valid_name(&player_name) {
        return Err("Некорректное имя Minecraft".into());
    }
    let uuid = canonical_uuid(&player_uuid).ok_or("Некорректный UUID Minecraft")?;
    let profile = selected_minecraft(&state, &server_id).await?;
    let root = server_root(Path::new(&profile.working_dir))?;
    let (running, current) = current_players(&state, &server_id).await;
    tokio::task::spawn_blocking(move || {
        let snapshot = snapshot_at(&root, &current, running);
        let row = snapshot
            .players
            .into_iter()
            .find(|r| {
                key(&r.name) == key(&player_name)
                    && !r.identity_conflict
                    && r.uuid.as_deref() == Some(uuid.as_str())
            })
            .ok_or("Игрок или его UUID не подтверждены локальными записями сервера")?;
        saved_inventory(&root, &row.name, &uuid, row.online)
    })
    .await
    .map_err(|_| "Не удалось прочитать сохранение игрока".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("serverdock-players-fixture-{}", Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn write(&self, name: &str, data: &[u8]) {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        }
        fn root(&self) -> PathBuf {
            server_root(&self.0).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const UUID_A: &str = "11111111-2222-4333-8444-555555555555";
    const UUID_B: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

    #[test]
    fn player_identity_conflicts_and_missing_lists() {
        let f = Fixture::new();
        f.write(
            "usercache.json",
            format!(
                r#"[{{"name":"Alex","uuid":"{UUID_A}"}},{{"name":"Steve","uuid":"{UUID_B}"}}]"#
            )
            .as_bytes(),
        );
        f.write(
            "whitelist.json",
            format!(r#"[{{"name":"alex","uuid":"{UUID_A}"}}]"#).as_bytes(),
        );
        f.write(
            "ops.json",
            format!(r#"[{{"name":"Alex","uuid":"{UUID_B}"}}]"#).as_bytes(),
        );
        let rows = build_rows(&read_sources(&f.root()), &["Alex".into()], true);
        let alex = &rows[0];
        assert!(alex.online && alex.identity_conflict && alex.uuid.is_none());
        let steve = rows.iter().find(|row| row.name == "Steve").unwrap();
        assert!(steve.identity_conflict && steve.uuid.is_none());
        assert_eq!(alex.whitelisted, Some(true));
        assert_eq!(alex.banned, None);
    }

    #[test]
    fn only_fixed_safe_moderation_commands() {
        assert_eq!(
            action_command(PlayerAction::WhitelistAdd, "Steve_123").unwrap(),
            "whitelist add Steve_123"
        );
        assert_eq!(action_command(PlayerAction::Op, "Alex").unwrap(), "op Alex");
        for name in ["@a", "Steve\nop Evil", "Steve;op", "a b", "../p", "кто"] {
            assert!(action_command(PlayerAction::Ban, name).is_err());
        }
    }

    #[test]
    fn postcondition_reads_exact_identity_without_writes() {
        let f = Fixture::new();
        f.write(
            "ops.json",
            format!(r#"[{{"name":"Alex","uuid":"{UUID_A}"}}]"#).as_bytes(),
        );
        let root = f.root();
        assert_eq!(
            file_postcondition(&root, PlayerAction::Op, "alex", Some(UUID_A)).unwrap(),
            Some(true)
        );
        assert_eq!(
            file_postcondition(&root, PlayerAction::Deop, "Alex", Some(UUID_A)).unwrap(),
            Some(false)
        );
        assert!(file_postcondition(&root, PlayerAction::Op, "Alex", Some(UUID_B)).is_err());
        assert_eq!(
            file_postcondition(&root, PlayerAction::Ban, "Alex", Some(UUID_A)).unwrap(),
            None
        );
    }

    #[test]
    fn world_path_cannot_escape() {
        let f = Fixture::new();
        f.write("server.properties", b"level-name=../elsewhere");
        assert!(world_dir(&f.root()).is_err());
        f.write("server.properties", b"level-name=world/custom\n");
        assert_eq!(world_dir(&f.root()).unwrap(), PathBuf::from("world/custom"));
        assert!(safe_file(&f.root(), Path::new("../anything")).is_err());
        f.write("server.properties", b"level-name=C:/private");
        assert!(world_dir(&f.root()).is_err());
    }

    fn nbt_str(out: &mut Vec<u8>, value: &[u8]) {
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(value);
    }
    fn header(out: &mut Vec<u8>, kind: u8, name: &[u8]) {
        out.push(kind);
        nbt_str(out, name);
    }
    fn inventory_fixture(modern: bool, uuid: &str) -> Vec<u8> {
        let mut out = vec![10, 0, 0];
        header(&mut out, 3, b"DataVersion");
        out.extend_from_slice(&(if modern { 3953i32 } else { 3465i32 }).to_be_bytes());
        header(&mut out, 11, b"UUID");
        out.extend_from_slice(&4i32.to_be_bytes());
        out.extend_from_slice(Uuid::parse_str(uuid).unwrap().as_bytes());
        header(&mut out, 9, b"Inventory");
        out.push(10);
        out.extend_from_slice(&1i32.to_be_bytes());
        header(&mut out, 1, b"Slot");
        out.push(if modern { 150 } else { 3 });
        header(&mut out, 8, b"id");
        nbt_str(&mut out, b"minecraft:diamond");
        if modern {
            header(&mut out, 3, b"count");
            out.extend_from_slice(&12i32.to_be_bytes());
            header(&mut out, 10, b"components");
        } else {
            header(&mut out, 1, b"Count");
            out.push(7);
            header(&mut out, 10, b"tag");
        }
        header(&mut out, 8, b"privateName");
        nbt_str(&mut out, b"Secret should never appear");
        out.push(0); // item components/tag
        out.push(0); // item
        out.push(0); // root
        out
    }

    #[test]
    fn inventory_old_and_new_stack_formats_and_gzip() {
        for modern in [false, true] {
            let raw = inventory_fixture(modern, UUID_A);
            let mut gzip =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            gzip.write_all(&raw).unwrap();
            let compressed = gzip.finish().unwrap();
            let parsed = decode_playerdata(&compressed).unwrap();
            assert_eq!(parsed.embedded_uuid.unwrap().to_string(), UUID_A);
            assert_eq!(parsed.items[0].item_id, "minecraft:diamond");
            assert_eq!(parsed.items[0].slot, if modern { 150 } else { 3 });
            assert_eq!(parsed.items[0].count, if modern { 12 } else { 7 });
            assert!(!serde_json::to_string(&parsed.items)
                .unwrap()
                .contains("Secret"));
        }
    }

    #[test]
    fn saved_inventory_uuid_mismatch_and_malformed_nbt() {
        let f = Fixture::new();
        let data = inventory_fixture(true, UUID_B);
        f.write(&format!("world/playerdata/{UUID_A}.dat"), &data);
        assert!(saved_inventory(&f.root(), "Alex", UUID_A, false).is_err());
        f.write(
            &format!("world/playerdata/{UUID_A}.dat"),
            &inventory_fixture(false, UUID_A),
        );
        let snapshot = saved_inventory(&f.root(), "Alex", UUID_A, true).unwrap();
        assert!(snapshot.online && snapshot.saved_at_ms.is_some());
        assert_eq!(snapshot.items[0].count, 7);
        let mut truncated = inventory_fixture(false, UUID_A);
        truncated.pop();
        assert!(decode_playerdata(&truncated).is_err());
        assert!(decode_playerdata(&[
            10, 0, 0, 9, 0, 9, b'I', b'n', b'v', b'e', b'n', b't', b'o', b'r', b'y', 10, 255, 255,
            255, 255, 0
        ])
        .is_err());
    }
}
