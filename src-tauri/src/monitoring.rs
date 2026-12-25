use crate::core_catalog::CoreProvider;
use crate::models::{ServerProfile, ServerStatus, ServerType};
use crate::process_manager;
use crate::state::AppState;
use crate::storage;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::AppHandle;
use uuid::Uuid;

const PROBE_WINDOW: Duration = Duration::from_secs(6);
const PROBE_COOLDOWN: Duration = Duration::from_secs(15);
const RESTART_WINDOW: Duration = Duration::from_secs(600);
const RESTART_DELAYS: [u64; 3] = [10, 30, 60];
const MAX_CRASH_REPORTS: usize = 64;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TickSample {
    pid: u32,
    measured_at_ms: i64,
    tps: Option<[f32; 3]>,
    // Each group is avg/min/max, for 5s, 10s, and 60s respectively.
    mspt: Option<[[f32; 3]; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashReport {
    at_ms: i64,
    pid: u32,
    exit_code: Option<i32>,
    category: String,
    explanation: String,
    suggestion: String,
    // These are static diagnostic category labels, never raw logs/commands/secrets.
    detected_signals: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoRestartView {
    enabled: bool,
    pending: bool,
    seconds_until: Option<u64>,
    attempts_in_window: usize,
    max_attempts: usize,
    last_message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitoringView {
    provider: Option<String>,
    can_probe: bool,
    probe_pending: bool,
    probe_message: Option<String>,
    tick_sample: Option<TickSample>,
    autorestart: AutoRestartView,
    last_crash: Option<CrashReport>,
    report_path: Option<String>,
    storage_error: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Persisted {
    policies: BTreeMap<String, bool>,
    crashes: BTreeMap<String, CrashReport>,
}

struct Probe {
    pid: u32,
    deadline: Instant,
    tps: Option<[f32; 3]>,
    mspt_header: bool,
    mspt: Option<[[f32; 3]; 3]>,
}

#[derive(Clone)]
struct RestartTicket {
    token: Uuid,
    old_pid: u32,
    due: Instant,
}

#[derive(Default)]
struct Runtime {
    pid: Option<u32>,
    armed: bool,
    probe: Option<Probe>,
    last_probe: Option<Instant>,
    sample: Option<TickSample>,
    probe_message: Option<String>,
    signals: BTreeSet<Signal>,
    last_crash: Option<CrashReport>,
    pending_restart: Option<RestartTicket>,
    attempts: VecDeque<Instant>,
    restart_message: Option<String>,
}

struct Inner {
    persisted: Persisted,
    runtimes: HashMap<String, Runtime>,
    // A corrupt saved policy never enables anything, and won't be overwritten.
    load_error: Option<String>,
    io_error: Option<String>,
}

pub struct MonitoringManager {
    file: PathBuf,
    inner: Mutex<Inner>,
}

impl MonitoringManager {
    pub fn new(file: PathBuf) -> Self {
        let (persisted, load_error) = match load_settings(&file) {
            Ok(p) => (p, None),
            Err(e) => (Persisted::default(), Some(e)),
        };
        Self {
            file,
            inner: Mutex::new(Inner {
                persisted,
                runtimes: HashMap::new(),
                load_error,
                io_error: None,
            }),
        }
    }

    /// Called only after the actual managed child has been inserted. No policy
    /// starts a server by itself when the application opens.
    pub fn monitoring_started(&self, sid: &str, pid: u32) {
        if let Ok(mut inner) = self.inner.lock() {
            let rt = inner.runtimes.entry(sid.to_string()).or_default();
            rt.pid = Some(pid);
            rt.armed = true;
            rt.probe = None;
            rt.last_probe = None;
            rt.sample = None;
            rt.probe_message = None;
            rt.signals.clear();
            rt.pending_restart = None;
        }
    }

    /// Manual stop/start/restart/kill/update/restore/delete/shutdown invalidates
    /// scheduled tickets and suppresses restart on the current run's eventual exit.
    pub fn cancel_pending(&self, sid: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            let rt = inner.runtimes.entry(sid.to_string()).or_default();
            rt.armed = false;
            if rt.pending_restart.take().is_some() {
                rt.restart_message = Some("Запланированный автоперезапуск отменён".into());
            }
            rt.probe = None;
        }
    }

    fn set_policy(&self, sid: &str, enabled: bool, confirmed: bool) -> Result<(), String> {
        if enabled && !confirmed {
            return Err("Подтвердите включение автоперезапуска".into());
        }
        let mut inner = self.inner.lock().map_err(|_| "Мониторинг недоступен")?;
        if let Some(error) = &inner.load_error {
            return Err(error.clone());
        }
        let mut next = inner.persisted.clone();
        if enabled {
            next.policies.insert(sid.to_string(), true);
        } else {
            next.policies.remove(sid);
        }
        storage::write_json_atomic(&self.file, &next)?;
        inner.persisted = next;
        inner.io_error = None;
        let rt = inner.runtimes.entry(sid.to_string()).or_default();
        if enabled {
            // Enabling while crashed/offline never starts a server. It takes effect on a run.
            rt.armed = rt.pid.is_some();
            rt.restart_message = Some("Автоперезапуск включён для этого профиля".into());
        } else {
            rt.armed = false;
            rt.pending_restart = None;
            rt.restart_message = Some("Автоперезапуск выключен".into());
        }
        Ok(())
    }

    fn begin_probe(&self, sid: &str, pid: u32, now: Instant) -> Result<(), String> {
        let mut inner = self.inner.lock().map_err(|_| "Мониторинг недоступен")?;
        let rt = inner.runtimes.entry(sid.to_string()).or_default();
        if rt.pid != Some(pid) {
            return Err("Нет подтверждённого активного процесса сервера".into());
        }
        expire_probe(rt, now);
        if rt.probe.is_some() {
            return Err("Измерение уже выполняется".into());
        }
        if rt
            .last_probe
            .is_some_and(|last| now.saturating_duration_since(last) < PROBE_COOLDOWN)
        {
            return Err("Повторное измерение доступно через 15 секунд".into());
        }
        rt.last_probe = Some(now);
        rt.sample = None; // Never reuse a previous sample as this request's data.
        rt.probe_message = Some("Ожидание ответа серверной консоли…".into());
        rt.probe = Some(Probe {
            pid,
            deadline: now + PROBE_WINDOW,
            tps: None,
            mspt_header: false,
            mspt: None,
        });
        Ok(())
    }

    fn probe_failed(&self, sid: &str, pid: u32) {
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(rt) = inner.runtimes.get_mut(sid) {
                if rt.pid == Some(pid) {
                    rt.probe = None;
                    rt.sample = None;
                    rt.probe_message = Some("Не удалось отправить запрос серверу".into());
                }
            }
        }
    }

    fn observe(&self, sid: &str, pid: u32, line: &str, stderr: bool, now: Instant) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        let Some(rt) = inner.runtimes.get_mut(sid) else {
            return;
        };
        if rt.pid != Some(pid) {
            return;
        }
        if let Some(signal) = detect_signal(line) {
            rt.signals.insert(signal);
        }
        expire_probe(rt, now);
        if stderr {
            return;
        }
        let Some(probe) = rt.probe.as_mut() else {
            return;
        };
        if probe.pid != pid {
            return;
        }
        // Only a framed INFO line from managed stdout can be a measurement.
        // Chat, historical log imports, manual text, and other PIDs are not samples.
        let Some(body) = console_info_payload(line) else {
            return;
        };
        let body = strip_game_colors(body);
        if probe.tps.is_none() {
            if let Some(tps) = parse_tps(&body) {
                probe.tps = Some(tps);
            }
        }
        if body == "Server tick times (avg/min/max) from last 5s, 10s, 1m:"
            || body == "Server tick times (avg/min/max) from last 5s, 10s, 60s:"
        {
            probe.mspt_header = true;
        } else if probe.mspt_header && probe.mspt.is_none() {
            if let Some(mspt) = parse_mspt(&body) {
                probe.mspt = Some(mspt);
            }
        }
        if probe.tps.is_some() && probe.mspt.is_some() {
            finish_probe(rt, false);
        }
    }

    fn finish_exit(
        &self,
        sid: &str,
        pid: u32,
        unexpected: bool,
        code: Option<i32>,
        schedule_allowed: bool,
        now: Instant,
    ) -> Option<RestartTicket> {
        let Ok(mut inner) = self.inner.lock() else {
            return None;
        };
        let policy = inner.load_error.is_none()
            && inner.persisted.policies.get(sid).copied().unwrap_or(false);
        let rt = inner.runtimes.get_mut(sid)?;
        if rt.pid != Some(pid) {
            return None;
        }
        let armed = rt.armed;
        rt.pid = None;
        rt.armed = false;
        rt.probe = None;
        rt.sample = None;
        if !unexpected {
            rt.pending_restart = None;
            return None;
        }

        let report = make_crash_report(pid, code, &rt.signals);
        rt.last_crash = Some(report.clone());
        prune_attempts(rt, now);
        let ticket = if schedule_allowed && code.is_some_and(|c| c != 0) && policy && armed {
            if rt.attempts.len() >= RESTART_DELAYS.len() {
                rt.restart_message =
                    Some("Лимит: 3 попытки за 10 минут. Нужна ручная проверка.".into());
                None
            } else {
                let seconds = RESTART_DELAYS[rt.attempts.len()];
                let pending = RestartTicket {
                    token: Uuid::new_v4(),
                    old_pid: pid,
                    due: now + Duration::from_secs(seconds),
                };
                rt.restart_message = Some(format!(
                    "Автоперезапуск через {seconds} с (попытка {})",
                    rt.attempts.len() + 1
                ));
                Some(pending)
            }
        } else {
            None
        };
        rt.pending_restart = ticket.clone();

        if inner.load_error.is_none() {
            let mut next = inner.persisted.clone();
            next.crashes.insert(sid.to_string(), report);
            while next.crashes.len() > MAX_CRASH_REPORTS {
                if let Some(oldest) = next
                    .crashes
                    .iter()
                    .min_by_key(|(_, r)| r.at_ms)
                    .map(|(id, _)| id.clone())
                {
                    next.crashes.remove(&oldest);
                } else {
                    break;
                }
            }
            match storage::write_json_atomic(&self.file, &next) {
                Ok(()) => {
                    inner.persisted = next;
                    inner.io_error = None;
                }
                Err(e) => {
                    inner.io_error = Some(format!("Отчёт сбоя остался в памяти: {e}"));
                }
            }
        }
        ticket
    }

    /// Claim one ticket immediately before an actual start under AppState's
    /// operation lock. Only attempts that reach this claim count to the limit.
    fn claim_restart(&self, sid: &str, ticket: &RestartTicket, now: Instant) -> bool {
        let Ok(mut inner) = self.inner.lock() else {
            return false;
        };
        if inner.load_error.is_some()
            || !inner.persisted.policies.get(sid).copied().unwrap_or(false)
        {
            return false;
        }
        let Some(rt) = inner.runtimes.get_mut(sid) else {
            return false;
        };
        let matches = rt.pending_restart.as_ref().is_some_and(|r| {
            r.token == ticket.token && r.old_pid == ticket.old_pid && now >= r.due
        });
        if !matches || rt.pid.is_some() {
            return false;
        }
        rt.pending_restart = None;
        prune_attempts(rt, now);
        if rt.attempts.len() >= RESTART_DELAYS.len() {
            rt.restart_message = Some("Лимит автоперезапуска исчерпан".into());
            return false;
        }
        rt.attempts.push_back(now);
        rt.restart_message = Some(format!(
            "Выполняется автоперезапуск ({}/{})",
            rt.attempts.len(),
            RESTART_DELAYS.len()
        ));
        true
    }

    fn fail_ticket(&self, sid: &str, ticket: &RestartTicket, message: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(rt) = inner.runtimes.get_mut(sid) {
                if rt
                    .pending_restart
                    .as_ref()
                    .is_some_and(|r| r.token == ticket.token)
                {
                    rt.pending_restart = None;
                    rt.restart_message = Some(message.into());
                }
            }
        }
    }

    fn restart_start_failed(&self, sid: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(rt) = inner.runtimes.get_mut(sid) {
                rt.armed = false;
                rt.restart_message = Some(
                    "Автозапуск не удался. Проверьте консоль и настройки; повтор только вручную."
                        .into(),
                );
            }
        }
    }

    fn view(
        &self,
        sid: &str,
        pid: Option<u32>,
        provider: Option<String>,
        online: bool,
        now: Instant,
    ) -> Result<MonitoringView, String> {
        let mut inner = self.inner.lock().map_err(|_| "Мониторинг недоступен")?;
        let enabled = inner.persisted.policies.get(sid).copied().unwrap_or(false)
            && inner.load_error.is_none();
        let persisted_report = inner.persisted.crashes.get(sid).cloned();
        let report_path = persisted_report
            .as_ref()
            .map(|_| self.file.to_string_lossy().to_string());
        let storage_error = inner.load_error.clone().or_else(|| inner.io_error.clone());
        let rt = inner.runtimes.entry(sid.to_string()).or_default();
        expire_probe(rt, now);
        prune_attempts(rt, now);
        let valid_pid = pid.is_some() && rt.pid == pid;
        let can_probe = online && valid_pid && provider.is_some();
        let sample = if can_probe { rt.sample.clone() } else { None };
        let seconds_until = rt.pending_restart.as_ref().map(|ticket| {
            let remaining = ticket.due.saturating_duration_since(now);
            remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)
        });
        Ok(MonitoringView {
            provider,
            can_probe,
            probe_pending: can_probe && rt.probe.is_some(),
            probe_message: if can_probe {
                rt.probe_message.clone()
            } else {
                None
            },
            tick_sample: sample,
            autorestart: AutoRestartView {
                enabled,
                pending: rt.pending_restart.is_some(),
                seconds_until,
                attempts_in_window: rt.attempts.len(),
                max_attempts: RESTART_DELAYS.len(),
                last_message: rt.restart_message.clone(),
            },
            last_crash: rt.last_crash.clone().or(persisted_report),
            report_path,
            storage_error,
        })
    }
}

fn load_settings(file: &Path) -> Result<Persisted, String> {
    if !storage::exists_no_follow(file)
        .map_err(|e| format!("Настройки мониторинга недоступны: {e}"))?
    {
        return Ok(Persisted::default());
    }
    let meta = storage::metadata_no_links(file)?;
    if !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
        return Err("Недопустимый файл настроек мониторинга. Автоперезапуск отключён.".into());
    }
    let bytes = std::fs::read(file).map_err(|e| format!("Не удалось прочитать мониторинг: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|_| {
        "Настройки мониторинга повреждены. Автоперезапуск отключён; исходный файл сохранён.".into()
    })
}

fn prune_attempts(rt: &mut Runtime, now: Instant) {
    while rt
        .attempts
        .front()
        .is_some_and(|t| now.saturating_duration_since(*t) >= RESTART_WINDOW)
    {
        rt.attempts.pop_front();
    }
}

fn expire_probe(rt: &mut Runtime, now: Instant) {
    if rt.probe.as_ref().is_some_and(|p| now >= p.deadline) {
        finish_probe(rt, true);
    }
}
fn finish_probe(rt: &mut Runtime, timeout: bool) {
    let Some(probe) = rt.probe.take() else {
        return;
    };
    let has_tps = probe.tps.is_some();
    let has_mspt = probe.mspt.is_some();
    rt.sample = if has_tps || has_mspt {
        Some(TickSample {
            pid: probe.pid,
            measured_at_ms: Utc::now().timestamp_millis(),
            tps: probe.tps,
            mspt: probe.mspt,
        })
    } else {
        None
    };
    rt.probe_message = Some(if has_tps && has_mspt {
        "Ответ консоли получен".into()
    } else if has_tps || has_mspt {
        "Получена только часть ответа. Остальные показатели недоступны.".into()
    } else if timeout {
        "Сервер не вернул распознаваемый ответ. TPS/MSPT недоступны.".into()
    } else {
        "Измерение недоступно".into()
    });
}

fn clock_frame(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 8
        && b[2] == b':'
        && b[5] == b':'
        && b.iter()
            .enumerate()
            .all(|(i, v)| i == 2 || i == 5 || v.is_ascii_digit())
}
fn console_info_payload(line: &str) -> Option<&str> {
    let (frame, tail) = line.trim().strip_prefix('[')?.split_once(']')?;
    if frame.strip_suffix(" INFO").is_some_and(clock_frame) {
        return tail.strip_prefix(':').map(str::trim_start);
    }
    if clock_frame(frame) {
        return tail
            .strip_prefix(" [Server thread/INFO]:")
            .map(str::trim_start);
    }
    None
}

fn strip_game_colors(body: &str) -> String {
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            let _ = chars.next();
        } else {
            out.push(c);
        }
    }
    out.trim().into()
}
fn parse_number(value: &str, max: f32) -> Option<f32> {
    let value = value.trim().strip_prefix('*').unwrap_or(value.trim());
    if value.is_empty()
        || value.len() > 16
        || value.chars().any(|c| !c.is_ascii_digit() && c != '.')
    {
        return None;
    }
    let n: f32 = value.parse().ok()?;
    (n.is_finite() && n >= 0.0 && n <= max).then_some(n)
}
fn parse_tps(body: &str) -> Option<[f32; 3]> {
    let tail = body.strip_prefix("TPS from last 1m, 5m, 15m:")?;
    let nums: Vec<f32> = tail
        .split(',')
        .map(|s| parse_number(s, 10_000.0))
        .collect::<Option<_>>()?;
    nums.try_into().ok()
}
fn parse_mspt(body: &str) -> Option<[[f32; 3]; 3]> {
    let tail = body.strip_prefix('◴')?.trim();
    let mut groups = Vec::new();
    for window in tail.split(',') {
        let v: Vec<f32> = window
            .split('/')
            .map(|s| parse_number(s, 10_000_000.0))
            .collect::<Option<_>>()?;
        let values: [f32; 3] = v.try_into().ok()?;
        // Rounding and zero startup slots can make avg lower than min;
        // but a nonzero max must be at least avg/min.
        if values[1] > values[2] + 0.1 || values[0] > values[2] + 0.1 {
            return None;
        }
        groups.push(values);
    }
    groups.try_into().ok()
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Signal {
    Memory,
    Java,
    Port,
    Disk,
    Eula,
    ModLoad,
    Watchdog,
}
impl Signal {
    fn label(self) -> &'static str {
        match self {
            Self::Memory => "OutOfMemoryError",
            Self::Java => "UnsupportedClassVersionError / JVM",
            Self::Port => "BindException / порт",
            Self::Disk => "Недостаточно места / запись",
            Self::Eula => "Требуется EULA",
            Self::ModLoad => "Ошибка загрузки модов",
            Self::Watchdog => "Таймаут watchdog",
        }
    }
    fn diagnosis(self) -> (&'static str, &'static str) {
        match self {
            Self::Memory => ("JVM сообщила о нехватке памяти.", "Проверьте Xmx, доступную RAM и тяжёлые моды через Doctor."),
            Self::Java => ("Есть признаки несовместимой Java или ошибки запуска JVM.", "Проверьте требуемую версию Java и выбранный путь в Doctor."),
            Self::Port => ("Сервер сообщил об ошибке привязки порта.", "Проверьте, не занят ли порт другим сервером; не завершайте чужие процессы автоматически."),
            Self::Disk => ("В логе есть ошибка нехватки места или записи.", "Проверьте свободное место и доступность рабочей папки."),
            Self::Eula => ("Сервер сообщил, что требуется принять лицензионное соглашение.", "Проверьте условия EULA и подтвердите их вручную, если согласны."),
            Self::ModLoad => ("Сервер сообщил об ошибке загрузки модов/зависимостей.", "Откройте консоль и проверьте версии Minecraft, загрузчика и список модов."),
            Self::Watchdog => ("В логе обнаружен таймаут серверного watchdog.", "Проверьте консоль, время тика, нагрузку и последние изменения сборки."),
        }
    }
}
fn detect_signal(line: &str) -> Option<Signal> {
    // Limit parsing work and never persist raw text. Do not interpret chat
    // or player-issued commands as server crash diagnostics.
    let lower = line.chars().take(4096).collect::<String>().to_lowercase();
    let body = lower
        .rsplit_once("]: ")
        .map_or(lower.as_str(), |(_, body)| body);
    if body.starts_with('<')
        || body.starts_with("[not secure]")
        || lower.contains("issued server command:")
    {
        return None;
    }
    if lower.contains("outofmemoryerror") || lower.contains("java heap space") {
        Some(Signal::Memory)
    } else if lower.contains("unsupportedclassversionerror")
        || lower.contains("could not create the java virtual machine")
    {
        Some(Signal::Java)
    } else if lower.contains("bindexception")
        || lower.contains("failed to bind to port")
        || lower.contains("address already in use")
    {
        Some(Signal::Port)
    } else if lower.contains("no space left on device")
        || lower.contains("not enough space on the disk")
        || lower.contains("disk quota exceeded")
    {
        Some(Signal::Disk)
    } else if lower.contains("you need to agree to the eula")
        || lower.contains("you must agree to the eula")
    {
        Some(Signal::Eula)
    } else if lower.contains("modloadingexception")
        || lower.contains("incompatible mods found")
        || lower.contains("missing mandatory dependencies")
    {
        Some(Signal::ModLoad)
    } else if lower.contains("a single server tick took")
        || lower.contains("server watchdog")
        || lower.contains("paper watchdog thread")
    {
        Some(Signal::Watchdog)
    } else {
        None
    }
}
fn make_crash_report(pid: u32, code: Option<i32>, signals: &BTreeSet<Signal>) -> CrashReport {
    let (category, explanation, suggestion) = if let Some(first) = signals.first() {
        let (explanation, suggestion) = first.diagnosis();
        (first.label(), explanation, suggestion)
    } else {
        (
            "Причина не определена",
            "Процесс аварийно завершился, но известные признаки причины не обнаружены.",
            "Посмотрите последние ошибки в консоли и запустите Doctor.",
        )
    };
    CrashReport {
        at_ms: Utc::now().timestamp_millis(),
        pid,
        exit_code: code,
        category: category.into(),
        explanation: explanation.into(),
        suggestion: suggestion.into(),
        detected_signals: signals.iter().map(|s| s.label().into()).collect(),
    }
}

fn tick_provider(profile: &ServerProfile) -> Option<String> {
    if profile.server_type != ServerType::Minecraft {
        return None;
    }
    match profile.core_metadata.as_ref()?.provider {
        CoreProvider::Paper => Some("Paper".into()),
        CoreProvider::Purpur => Some("Purpur".into()),
        // Vanilla tick query returns a target rate, not actual TPS. Unknown
        // and unsupported providers cannot be assigned invented values.
        _ => None,
    }
}

pub fn observe_line(state: &AppState, sid: &str, expected_pid: u32, line: &str) {
    state
        .monitoring
        .observe(sid, expected_pid, line, false, Instant::now());
}
pub fn observe_stderr(state: &AppState, sid: &str, expected_pid: u32, line: &str) {
    state
        .monitoring
        .observe(sid, expected_pid, line, true, Instant::now());
}

async fn get_profile(state: &AppState, sid: &str) -> Result<ServerProfile, String> {
    state
        .servers
        .read()
        .await
        .iter()
        .find(|p| p.id == sid)
        .cloned()
        .ok_or_else(|| format!("Сервер не найден: {sid}"))
}
async fn active_pid(state: &AppState, sid: &str) -> Option<u32> {
    state.processes.read().await.get(sid).map(|p| p.pid)
}
async fn online_status(state: &AppState, sid: &str) -> bool {
    state
        .runtimes
        .read()
        .await
        .get(sid)
        .is_some_and(|rt| rt.status == ServerStatus::Online)
}
pub async fn get_monitoring(state: &AppState, sid: &str) -> Result<MonitoringView, String> {
    let profile = get_profile(state, sid).await?;
    let pid = active_pid(state, sid).await;
    state.monitoring.view(
        sid,
        pid,
        tick_provider(&profile),
        online_status(state, sid).await,
        Instant::now(),
    )
}

pub async fn set_autorestart(
    state: &AppState,
    sid: &str,
    enabled: bool,
    confirmed: bool,
) -> Result<MonitoringView, String> {
    get_profile(state, sid).await?;
    state.monitoring.set_policy(sid, enabled, confirmed)?;
    get_monitoring(state, sid).await
}

/// Caller holds AppState's mutating operation guard while issuing these two
/// fixed readonly server-console commands. Observation is asynchronous.
pub async fn probe_ticks(state: &Arc<AppState>, sid: &str) -> Result<MonitoringView, String> {
    let profile = get_profile(state, sid).await?;
    if tick_provider(&profile).is_none() {
        return Err("Для этого ядра фактические TPS/MSPT не поддерживаются".into());
    }
    if !online_status(state, sid).await {
        return Err("Сервер ещё не готов к измерению".into());
    }
    let pid = active_pid(state, sid)
        .await
        .ok_or("Нет активного процесса")?;
    state.monitoring.begin_probe(sid, pid, Instant::now())?;
    for command in ["tps", "mspt"] {
        if active_pid(state, sid).await != Some(pid)
            || process_manager::send_raw_command_silent(state, sid, command)
                .await
                .is_err()
        {
            state.monitoring.probe_failed(sid, pid);
            return Err("Не удалось отправить запрос активному серверу".into());
        }
    }
    get_monitoring(state, sid).await
}

/// The boxed future breaks the recursive future type: a real process exit
/// can schedule another start, whose monitor again calls on_exit.
pub fn on_exit(
    app: AppHandle,
    state: Arc<AppState>,
    sid: String,
    unexpected: bool,
    code: Option<i32>,
    old_pid: u32,
) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        let allowed =
            !state.shutting_down.load(Ordering::SeqCst) && get_profile(&state, &sid).await.is_ok();
        let Some(ticket) =
            state
                .monitoring
                .finish_exit(&sid, old_pid, unexpected, code, allowed, Instant::now())
        else {
            return;
        };
        tokio::spawn(async move {
            tokio::time::sleep(ticket.due.saturating_duration_since(Instant::now())).await;
            let Ok(_guard) = state.guard_operation().await else {
                state.monitoring.fail_ticket(
                    &sid,
                    &ticket,
                    "Автоперезапуск отменён: приложение завершает работу",
                );
                return;
            };
            let Ok(profile) = get_profile(&state, &sid).await else {
                state
                    .monitoring
                    .fail_ticket(&sid, &ticket, "Профиль удалён");
                return;
            };
            let crashed = state
                .runtimes
                .read()
                .await
                .get(&sid)
                .is_some_and(|rt| rt.status == ServerStatus::Crashed);
            let backup_busy = { state.backup_locks.lock().await.contains(&sid) };
            if !crashed
                || active_pid(&state, &sid).await.is_some()
                || backup_busy
                || state
                    .check_work_dir(Path::new(&profile.working_dir), Some(&sid), true)
                    .await
                    .is_err()
                || crate::backup_engine::ensure_no_pending_restore(&profile.working_dir).is_err()
                || crate::profile_templates::ensure_no_pending_world_clone(&profile.working_dir)
                    .is_err()
            {
                state.monitoring.fail_ticket(
                    &sid,
                    &ticket,
                    "Автоперезапуск отменён: сервер или его файлы заняты/требуют проверки",
                );
                return;
            }
            if !state
                .monitoring
                .claim_restart(&sid, &ticket, Instant::now())
            {
                return;
            }
            if let Err(error) = process_manager::start_server(&app, &state, &sid).await {
                state.monitoring.restart_start_failed(&sid);
                process_manager::push_log_line(
                    &app,
                    &state,
                    &sid,
                    format!("[ServerDock] Автозапуск не удался: {error}"),
                    crate::models::LogLevel::Error,
                    false,
                    &profile.server_type,
                )
                .await;
            }
        });
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> (PathBuf, MonitoringManager) {
        let root = std::env::temp_dir().join(format!("sd_monitor_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let manager = MonitoringManager::new(root.join("monitoring.json"));
        (root, manager)
    }
    const TPS: &str = "[12:34:56 INFO]: TPS from last 1m, 5m, 15m: 19.9, 20.0, 20.1";
    const MSPT_HEADER: &str =
        "[12:34:56] [Server thread/INFO]: Server tick times (avg/min/max) from last 5s, 10s, 1m:";
    const MSPT: &str =
        "[12:34:56] [Server thread/INFO]: ◴ 2.6/1.5/10.1, 2.6/1.5/10.1, 2.6/1.4/10.1";

    #[test]
    fn only_managed_pid_and_pending_framed_stdout_can_supply_ticks() {
        let (root, m) = fixture();
        let now = Instant::now();
        m.monitoring_started("s", 41);
        m.observe("s", 41, TPS, false, now); // no probe, ignored
        m.begin_probe("s", 41, now).unwrap();
        m.observe("s", 42, TPS, false, now); // different PID
        m.observe("other", 41, TPS, false, now); // another server
        m.observe("s", 41, TPS, true, now); // stderr not measurement data
        m.observe("s", 41, "TPS from last 1m, 5m, 15m: 1, 1, 1", false, now);
        m.observe(
            "s",
            41,
            "[12:34:56 INFO]: <Player> TPS from last 1m, 5m, 15m: 1,1,1",
            false,
            now,
        );
        m.observe("s", 41, MSPT, false, now); // missing exact preceding header
        let view = m
            .view("s", Some(41), Some("Paper".into()), true, now)
            .unwrap();
        assert!(view.probe_pending);
        assert!(view.tick_sample.is_none());
        m.observe("s", 41, TPS, false, now);
        m.observe("s", 41, MSPT_HEADER, false, now);
        m.observe("s", 41, MSPT, false, now);
        let view = m
            .view("s", Some(41), Some("Paper".into()), true, now)
            .unwrap();
        assert!(!view.probe_pending);
        let sample = view.tick_sample.unwrap();
        assert_eq!(sample.pid, 41);
        assert_eq!(sample.tps.unwrap(), [19.9, 20.0, 20.1]);
        assert_eq!(sample.mspt.unwrap()[0], [2.6, 1.5, 10.1]);
        assert!(m
            .view("s", Some(42), Some("Paper".into()), true, now)
            .unwrap()
            .tick_sample
            .is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn probe_timeout_and_pid_replacement_never_reuse_old_values() {
        let (root, m) = fixture();
        let now = Instant::now();
        m.monitoring_started("s", 41);
        m.begin_probe("s", 41, now).unwrap();
        m.observe("s", 41, TPS, false, now);
        let after = now + PROBE_WINDOW + Duration::from_secs(1);
        let view = m
            .view("s", Some(41), Some("Paper".into()), true, after)
            .unwrap();
        let sample = view.tick_sample.unwrap();
        assert!(sample.tps.is_some());
        assert!(sample.mspt.is_none());
        assert!(!view.probe_pending);
        assert!(m.begin_probe("s", 41, after).is_err());
        m.monitoring_started("s", 55);
        let view = m
            .view("s", Some(55), Some("Paper".into()), true, after)
            .unwrap();
        assert!(view.tick_sample.is_none());
        assert!(!m.view("s", Some(55), None, true, after).unwrap().can_probe);
        assert!(parse_tps("TPS from last 1m, 5m, 15m: -1, NaN, 20").is_none());
        assert!(parse_mspt("◴ 2.0/5.0/4.0, 2/1/5, 3/1/4").is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn autorestart_default_off_and_exact_bounded_ticket_policy() {
        let (root, m) = fixture();
        let start = Instant::now();
        assert!(
            !m.view("s", None, None, false, start)
                .unwrap()
                .autorestart
                .enabled
        );
        assert!(m.set_policy("s", true, false).is_err());
        m.set_policy("s", true, true).unwrap();
        let mut now = start;
        for (i, delay) in RESTART_DELAYS.iter().enumerate() {
            let pid = 100 + i as u32;
            m.monitoring_started("s", pid);
            let ticket = m.finish_exit("s", pid, true, Some(1), true, now).unwrap();
            assert_eq!(
                ticket.due.saturating_duration_since(now),
                Duration::from_secs(*delay)
            );
            assert!(!m.claim_restart("s", &ticket, now));
            now = ticket.due;
            assert!(m.claim_restart("s", &ticket, now));
            assert!(!m.claim_restart("s", &ticket, now)); // cannot claim twice
            now += Duration::from_secs(1);
        }
        m.monitoring_started("s", 200);
        assert!(m.finish_exit("s", 200, true, Some(1), true, now).is_none());
        let view = m.view("s", None, None, false, now).unwrap();
        assert_eq!(view.autorestart.attempts_in_window, 3);
        assert!(!view.autorestart.pending);
        // Persisted opt-in never creates a scheduled start when app opens.
        let reopened = MonitoringManager::new(root.join("monitoring.json"));
        let view = reopened.view("s", None, None, false, now).unwrap();
        assert!(view.autorestart.enabled);
        assert!(!view.autorestart.pending);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn manual_cancel_stop_unknown_exit_and_shutdown_do_not_restart() {
        let (root, m) = fixture();
        let now = Instant::now();
        m.set_policy("s", true, true).unwrap();
        m.monitoring_started("s", 1);
        let ticket = m.finish_exit("s", 1, true, Some(2), true, now).unwrap();
        m.cancel_pending("s");
        assert!(!m.claim_restart("s", &ticket, ticket.due));
        m.monitoring_started("s", 2);
        m.cancel_pending("s"); // manual stop occurred before exit
        assert!(m.finish_exit("s", 2, true, Some(1), true, now).is_none());
        m.monitoring_started("s", 3);
        assert!(m.finish_exit("s", 3, false, Some(1), true, now).is_none());
        m.monitoring_started("s", 4);
        assert!(m.finish_exit("s", 4, true, None, true, now).is_none());
        m.monitoring_started("s", 5);
        assert!(m.finish_exit("s", 5, true, Some(1), false, now).is_none());
        m.set_policy("s", false, false).unwrap();
        assert!(
            !m.view("s", None, None, false, now)
                .unwrap()
                .autorestart
                .enabled
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn crash_reports_are_bounded_static_diagnostics_no_raw_secrets() {
        let (root, m) = fixture();
        let now = Instant::now();
        m.monitoring_started("s", 1);
        m.observe(
            "s",
            1,
            "[12:34:56 INFO]: <Player> OutOfMemoryError",
            false,
            now,
        );
        m.observe("s", 2, "java.lang.OutOfMemoryError", true, now);
        m.observe(
            "s",
            1,
            "UnsupportedClassVersionError password=PRIVATE_FIXTURE_SECRET",
            true,
            now,
        );
        assert!(m.finish_exit("s", 1, true, Some(1), true, now).is_none()); // disabled
        let view = m.view("s", None, None, false, now).unwrap();
        let report = view.last_crash.unwrap();
        assert_eq!(report.category, "UnsupportedClassVersionError / JVM");
        assert_eq!(report.detected_signals.len(), 1);
        assert!(view.report_path.is_some());
        let persisted = fs::read_to_string(root.join("monitoring.json")).unwrap();
        assert!(!persisted.contains("PRIVATE_FIXTURE_SECRET"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_monitoring_config_fails_closed_and_keeps_source() {
        let (root, _) = fixture();
        let path = root.join("monitoring.json");
        fs::write(&path, b"broken json fixture").unwrap();
        let m = MonitoringManager::new(path.clone());
        let now = Instant::now();
        let view = m.view("s", None, None, false, now).unwrap();
        assert!(!view.autorestart.enabled);
        assert!(view.storage_error.is_some());
        assert!(m.set_policy("s", true, true).is_err());
        assert_eq!(fs::read(path).unwrap(), b"broken json fixture");
        let _ = fs::remove_dir_all(root);
    }
}
