import { invoke } from "@tauri-apps/api/core";
import { listen, UnlistenFn } from "@tauri-apps/api/event";
import type {
  AppSettings,
  BackupCompletedEvent,
  BackupEntry,
  BackupProgressEvent,
  CloseRequestedEvent,
  ConfigFileMeta,
  CreateServerInput,
  ExternalPortResult,
  JavaInstallation,
  LogEntry,
  MetricsHistoryBundle,
  ModEntry,
  NetworkDiagnostics,
  ServerMetricsEvent,
  ServerPlayersEvent,
  ServerProfile,
  ServerPropertiesDoc,
  ServerStatusEvent,
  ServerView,
  UpdateServerInput,
} from "../types/server";

export const api = {
  listServers: () => invoke<ServerView[]>("list_servers"),
  createServer: (payload: CreateServerInput) =>
    invoke<ServerProfile>("create_server", { payload }),
  updateServer: (id: string, payload: UpdateServerInput) =>
    invoke<ServerProfile>("update_server", { id, payload }),
  deleteServer: (id: string) => invoke<void>("delete_server", { id }),

  getAppSettings: () => invoke<AppSettings>("get_app_settings"),
  updateAppSettings: (settings: AppSettings) =>
    invoke<AppSettings>("update_app_settings", { settings }),

  detectJavaInstallations: () =>
    invoke<JavaInstallation[]>("detect_java_installations"),
  checkEula: (workingDir: string) =>
    invoke<boolean>("check_eula", { workingDir }),
  writeEula: (serverId: string, accepted: boolean) =>
    invoke<void>("write_eula", { serverId, accepted }),
  openInExplorer: (path: string) =>
    invoke<void>("open_in_explorer", { path }),

  startServer: (id: string) => invoke<void>("start_server", { id }),
  stopServer: (id: string) => invoke<void>("stop_server", { id }),
  restartServer: (id: string) => invoke<void>("restart_server", { id }),
  killServer: (id: string) => invoke<void>("kill_server", { id }),
  sendCommand: (id: string, command: string) =>
    invoke<void>("send_command", { id, command }),
  getConsoleHistory: (id: string) =>
    invoke<LogEntry[]>("get_console_history", { id }),
  clearConsoleHistory: (id: string) =>
    invoke<void>("clear_console_history", { id }),
  getMetricsHistory: (id: string) =>
    invoke<MetricsHistoryBundle>("get_metrics_history", { id }),

  listBackups: (serverId: string) =>
    invoke<BackupEntry[]>("list_backups", { serverId }),
  createBackup: (serverId: string, note: string) =>
    invoke<BackupEntry>("create_backup", { serverId, note }),
  restoreBackup: (serverId: string, backupId: string) =>
    invoke<void>("restore_backup", { serverId, backupId }),
  deleteBackup: (serverId: string, backupId: string) =>
    invoke<void>("delete_backup", { serverId, backupId }),

  readServerProperties: (serverId: string) =>
    invoke<ServerPropertiesDoc>("read_server_properties", { serverId }),
  writeServerProperties: (serverId: string, updates: Record<string, string>, expectedRaw: string, expectedExists: boolean) =>
    invoke<ServerPropertiesDoc>("write_server_properties", {
      serverId, updates, expectedRaw, expectedExists,
    }),
  listConfigFiles: (serverId: string) =>
    invoke<ConfigFileMeta[]>("list_config_files", { serverId }),
  readRawConfig: (serverId: string, relativePath: string) =>
    invoke<string>("read_raw_config", { serverId, relativePath }),
  writeRawConfig: (serverId: string, relativePath: string, content: string) =>
    invoke<void>("write_raw_config", { serverId, relativePath, content }),

  listMods: (serverId: string) => invoke<ModEntry[]>("list_mods", { serverId }),
  toggleMod: (serverId: string, folder: string, fileName: string) =>
    invoke<ModEntry>("toggle_mod", { serverId, folder, fileName }),
  addMods: (serverId: string, folder: string, sourcePaths: string[]) =>
    invoke<ModEntry[]>("add_mods", { serverId, folder, sourcePaths }),
  deleteMod: (serverId: string, folder: string, fileName: string) =>
    invoke<void>("delete_mod", { serverId, folder, fileName }),

  getNetworkDiagnostics: (serverId: string, fetchExternalIp: boolean) =>
    invoke<NetworkDiagnostics>("get_network_diagnostics", {
      serverId,
      fetchExternalIp,
    }),
  checkExternalPort: (port: number) =>
    invoke<ExternalPortResult>("check_external_port", { port }),

  hideToTray: () => invoke<void>("hide_to_tray"),
  gracefulShutdownAll: () => invoke<void>("graceful_shutdown_all"),
};

export const events = {
  onLog: (cb: (payload: LogEntry) => void): Promise<UnlistenFn> =>
    listen<LogEntry>("server:log", (e) => cb(e.payload)),
  onStatus: (cb: (payload: ServerStatusEvent) => void): Promise<UnlistenFn> =>
    listen<ServerStatusEvent>("server:status", (e) => cb(e.payload)),
  onPlayers: (cb: (payload: ServerPlayersEvent) => void): Promise<UnlistenFn> =>
    listen<ServerPlayersEvent>("server:players", (e) => cb(e.payload)),
  onMetrics: (cb: (payload: ServerMetricsEvent) => void): Promise<UnlistenFn> =>
    listen<ServerMetricsEvent>("server:metrics", (e) => cb(e.payload)),
  onBackupProgress: (
    cb: (payload: BackupProgressEvent) => void
  ): Promise<UnlistenFn> =>
    listen<BackupProgressEvent>("backup:progress", (e) => cb(e.payload)),
  onBackupCompleted: (
    cb: (payload: BackupCompletedEvent) => void
  ): Promise<UnlistenFn> =>
    listen<BackupCompletedEvent>("backup:completed", (e) => cb(e.payload)),
  onOperationBlocked: (cb: (message: string) => void): Promise<UnlistenFn> =>
    listen<string>("app:operation-blocked", (e) => cb(e.payload)),
  onCloseRequested: (
    cb: (payload: CloseRequestedEvent) => void
  ): Promise<UnlistenFn> =>
    listen<CloseRequestedEvent>("app:close-requested", (e) => cb(e.payload)),
};
