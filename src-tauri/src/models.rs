use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ServerType {
    Minecraft,
    Custom,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LaunchMode {
    #[default]
    Jar,
    ForgeArgs,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ServerStatus {
    Offline,
    Starting,
    Online,
    Stopping,
    Crashed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickMacro {
    pub id: String,
    pub label: String,
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupConfig {
    pub auto_enabled: bool,
    pub interval_minutes: u32,
    pub max_backups: u32,
    pub exclusions: Vec<String>,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            auto_enabled: false,
            interval_minutes: 60,
            max_backups: 10,
            exclusions: vec![
                "backups/".to_string(),
                "logs/".to_string(),
                "crash-reports/".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreMetadata {
    pub provider: crate::core_catalog::CoreProvider,
    pub minecraft_version: String,
    pub build_id: String,
    pub minimum_java: Option<u32>,
    pub sha256: String,
    pub verification: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProfile {
    pub id: String,
    pub name: String,
    pub server_type: ServerType,
    pub working_dir: String,
    pub executable_path: String,
    #[serde(default)]
    pub launch_mode: LaunchMode,
    #[serde(default)]
    pub forge_launch: Option<crate::forge_launcher::ForgeLaunchMode>,
    #[serde(default)]
    pub core_metadata: Option<CoreMetadata>,
    pub java_path: Option<String>,
    pub xms_mb: u32,
    pub xmx_mb: u32,
    pub use_aikar_flags: bool,
    pub extra_args: String,
    pub stop_command: String,
    pub port: u16,
    pub macros: Vec<QuickMacro>,
    pub backup_config: BackupConfig,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateServerInput {
    pub name: String,
    pub server_type: ServerType,
    pub working_dir: String,
    pub executable_path: String,
    #[serde(default)]
    pub launch_mode: LaunchMode,
    #[serde(default)]
    pub forge_launch: Option<crate::forge_launcher::ForgeLaunchMode>,
    #[serde(default)]
    pub core_metadata: Option<CoreMetadata>,
    pub java_path: Option<String>,
    pub xms_mb: u32,
    pub xmx_mb: u32,
    pub use_aikar_flags: bool,
    pub extra_args: String,
    pub stop_command: String,
    pub port: u16,
    pub accept_eula: bool,
    #[serde(default)]
    pub porthole_auto_start: bool,
    #[serde(default)]
    pub porthole_executable_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateServerInput {
    pub name: String,
    pub working_dir: String,
    pub executable_path: String,
    pub java_path: Option<String>,
    pub xms_mb: u32,
    pub xmx_mb: u32,
    pub use_aikar_flags: bool,
    pub extra_args: String,
    pub stop_command: String,
    pub port: u16,
    pub macros: Vec<QuickMacro>,
    pub backup_config: BackupConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub mask_external_ip: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            mask_external_ip: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaInstallation {
    pub path: String,
    pub version: String,
    pub vendor: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub id: u64,
    pub server_id: String,
    pub timestamp: String,
    pub line: String,
    pub level: LogLevel,
    pub is_chat: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerMetricsPoint {
    pub timestamp_ms: i64,
    pub cpu_percent: f32,
    pub ram_mb: f64,
    pub uptime_sec: u64,
    pub system_free_ram_mb: f64,
    pub system_total_ram_mb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerMetricsEvent {
    pub server_id: String,
    pub cpu_percent: f32,
    pub ram_mb: f64,
    pub uptime_sec: u64,
    pub system_free_ram_mb: f64,
    pub system_total_ram_mb: f64,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerView {
    pub profile: ServerProfile,
    pub status: ServerStatus,
    pub pid: Option<u32>,
    pub started_at: Option<i64>,
    pub exit_code: Option<i32>,
    pub online_players: Vec<String>,
    pub latest_metrics: Option<ServerMetricsPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerStatusEvent {
    pub server_id: String,
    pub status: ServerStatus,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub started_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerPlayersEvent {
    pub server_id: String,
    pub online_players: Vec<String>,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricsHistoryBundle {
    pub points: Vec<ServerMetricsPoint>,
    pub system_free_ram_mb: f64,
    pub system_total_ram_mb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BackupKind {
    Manual,
    Auto,
    PreRestore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    pub id: String,
    pub file_name: String,
    pub note: String,
    pub kind: BackupKind,
    pub created_at: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupProgressEvent {
    pub server_id: String,
    pub stage: String,
    pub processed_files: usize,
    pub total_files: usize,
    pub percent: f32,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupCompletedEvent {
    pub server_id: String,
    pub action: String,
    pub entry: Option<BackupEntry>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerPropertyItem {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerPropertiesDoc {
    pub exists: bool,
    pub entries: Vec<ServerPropertyItem>,
    pub raw: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigFileMeta {
    pub relative_path: String,
    pub name: String,
    pub extension: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModEntry {
    pub folder: String,
    pub file_name: String,
    pub display_name: String,
    pub enabled: bool,
    pub size_bytes: u64,
    pub modified_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkDiagnostics {
    pub port: u16,
    pub lan_ip: String,
    pub external_ip: Option<String>,
    pub local_port_listening: bool,
    pub listening_pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalPortResult {
    pub port: u16,
    pub external_ip: Option<String>,
    pub reachable: Option<bool>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningServerBrief {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseRequestedEvent {
    pub running_servers: Vec<RunningServerBrief>,
}

pub struct ServerRuntime {
    pub status: ServerStatus,
    pub pid: Option<u32>,
    pub started_at: Option<i64>,
    pub exit_code: Option<i32>,
    pub online_players: Vec<String>,
    pub latest_metrics: Option<ServerMetricsPoint>,
    pub metrics_history: VecDeque<ServerMetricsPoint>,
    pub log_buffer: VecDeque<LogEntry>,
    pub next_log_id: u64,
    pub last_auto_backup_sec: i64,
}

impl Default for ServerRuntime {
    fn default() -> Self {
        Self {
            status: ServerStatus::Offline,
            pid: None,
            started_at: None,
            exit_code: None,
            online_players: Vec::new(),
            latest_metrics: None,
            metrics_history: VecDeque::with_capacity(60),
            log_buffer: VecDeque::with_capacity(5000),
            next_log_id: 1,
            last_auto_backup_sec: 0,
        }
    }
}

pub fn default_minecraft_macros() -> Vec<QuickMacro> {
    vec![
        QuickMacro {
            id: "macro-save".to_string(),
            label: "save-all".to_string(),
            command: "save-all".to_string(),
        },
        QuickMacro {
            id: "macro-list".to_string(),
            label: "list".to_string(),
            command: "list".to_string(),
        },
        QuickMacro {
            id: "macro-day".to_string(),
            label: "time set day".to_string(),
            command: "time set day".to_string(),
        },
        QuickMacro {
            id: "macro-wl".to_string(),
            label: "whitelist reload".to_string(),
            command: "whitelist reload".to_string(),
        },
    ]
}
