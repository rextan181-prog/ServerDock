export type ServerType = "minecraft" | "custom";

export type LaunchMode = "jar" | "forgeArgs";
export interface ForgeLaunchMode {
  provider: "forge" | "neoforge";
  minecraftVersion: string;
  buildId: string;
  argfile: string;
  sha256: string;
  minimumJava: number;
}

export interface CoreMetadata {
  provider: "vanilla" | "paper" | "purpur" | "fabric" | "forge" | "neoforge";
  minecraftVersion: string;
  buildId: string;
  minimumJava: number | null;
  sha256: string;
  verification: string;
}

export type ServerStatus = "offline" | "starting" | "online" | "stopping" | "crashed";

export type LogLevel = "info" | "warn" | "error" | "system";

export interface QuickMacro {
  id: string;
  label: string;
  command: string;
}

export interface BackupConfig {
  autoEnabled: boolean;
  intervalMinutes: number;
  maxBackups: number;
  exclusions: string[];
}

export interface ServerProfile {
  id: string;
  name: string;
  serverType: ServerType;
  workingDir: string;
  executablePath: string;
  launchMode?: LaunchMode;
  forgeLaunch?: ForgeLaunchMode | null;
  coreMetadata?: CoreMetadata | null;
  javaPath: string | null;
  xmsMb: number;
  xmxMb: number;
  useAikarFlags: boolean;
  extraArgs: string;
  stopCommand: string;
  port: number;
  macros: QuickMacro[];
  backupConfig: BackupConfig;
  createdAt: string;
}

export interface CreateServerInput {
  name: string;
  serverType: ServerType;
  workingDir: string;
  executablePath: string;
  launchMode?: LaunchMode;
  forgeLaunch?: ForgeLaunchMode | null;
  coreMetadata?: CoreMetadata | null;
  javaPath: string | null;
  xmsMb: number;
  xmxMb: number;
  useAikarFlags: boolean;
  extraArgs: string;
  stopCommand: string;
  port: number;
  acceptEula: boolean;
  portholeAutoStart?: boolean;
  portholeExecutablePath?: string | null;
}

export interface UpdateServerInput {
  name: string;
  workingDir: string;
  executablePath: string;
  javaPath: string | null;
  xmsMb: number;
  xmxMb: number;
  useAikarFlags: boolean;
  extraArgs: string;
  stopCommand: string;
  port: number;
  macros: QuickMacro[];
  backupConfig: BackupConfig;
}

export interface AppSettings {
  maskExternalIp: boolean;
}

export interface JavaInstallation {
  path: string;
  version: string;
  vendor: string;
}

export interface LogEntry {
  id: number;
  serverId: string;
  timestamp: string;
  line: string;
  level: LogLevel;
  isChat: boolean;
}

export interface ServerMetricsPoint {
  timestampMs: number;
  cpuPercent: number;
  ramMb: number;
  uptimeSec: number;
  systemFreeRamMb: number;
  systemTotalRamMb: number;
}

export interface ServerMetricsEvent extends ServerMetricsPoint {
  serverId: string;
}

export interface ServerView {
  profile: ServerProfile;
  status: ServerStatus;
  pid: number | null;
  startedAt: number | null;
  exitCode: number | null;
  onlinePlayers: string[];
  latestMetrics: ServerMetricsPoint | null;
}

export interface ServerStatusEvent {
  serverId: string;
  status: ServerStatus;
  pid: number | null;
  exitCode: number | null;
  startedAt: number | null;
}

export interface ServerPlayersEvent {
  serverId: string;
  onlinePlayers: string[];
  count: number;
}

export interface MetricsHistoryBundle {
  points: ServerMetricsPoint[];
  systemFreeRamMb: number;
  systemTotalRamMb: number;
}

export type BackupKind = "manual" | "auto" | "preRestore";

export interface BackupEntry {
  id: string;
  fileName: string;
  note: string;
  kind: BackupKind;
  createdAt: string;
  sizeBytes: number;
}

export interface BackupProgressEvent {
  serverId: string;
  stage: string;
  processedFiles: number;
  totalFiles: number;
  percent: number;
  message: string;
}

export interface BackupCompletedEvent {
  serverId: string;
  action: "create" | "restore";
  entry: BackupEntry | null;
  error: string | null;
}

export interface ServerPropertyItem {
  key: string;
  value: string;
}

export interface ServerPropertiesDoc {
  exists: boolean;
  entries: ServerPropertyItem[];
  raw: string;
}

export interface ConfigFileMeta {
  relativePath: string;
  name: string;
  extension: string;
  sizeBytes: number;
}

export interface ModEntry {
  folder: "mods" | "plugins";
  fileName: string;
  displayName: string;
  enabled: boolean;
  sizeBytes: number;
  modifiedAt: string;
}

export interface NetworkDiagnostics {
  port: number;
  lanIp: string;
  externalIp: string | null;
  localPortListening: boolean;
  listeningPid: number | null;
}

export interface ExternalPortResult {
  port: number;
  externalIp: string | null;
  reachable: boolean | null;
  message: string;
}

export interface CloseRequestedEvent {
  runningServers: { id: string; name: string }[];
}

export type ActiveTab = "console" | "players" | "backups" | "config" | "network" | "doctor" | "monitoring";
