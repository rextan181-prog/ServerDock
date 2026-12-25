import { invoke } from "@tauri-apps/api/core";

export interface TickSample {
  pid: number;
  measuredAtMs: number;
  tps: [number, number, number] | null;
  mspt: [[number, number, number], [number, number, number], [number, number, number]] | null;
}
export interface CrashReport {
  atMs: number;
  pid: number;
  exitCode: number | null;
  category: string;
  explanation: string;
  suggestion: string;
  detectedSignals: string[];
}
export interface AutoRestartView {
  enabled: boolean;
  pending: boolean;
  secondsUntil: number | null;
  attemptsInWindow: number;
  maxAttempts: number;
  lastMessage: string | null;
}
export interface MonitoringView {
  provider: string | null;
  canProbe: boolean;
  probePending: boolean;
  probeMessage: string | null;
  tickSample: TickSample | null;
  autorestart: AutoRestartView;
  lastCrash: CrashReport | null;
  reportPath: string | null;
  storageError: string | null;
}

export const monitoringApi = {
  get: (serverId: string) => invoke<MonitoringView>("get_monitoring", { serverId }),
  probe: (serverId: string) => invoke<MonitoringView>("probe_ticks", { serverId }),
  setAutorestart: (serverId: string, enabled: boolean, confirmed: boolean) =>
    invoke<MonitoringView>("set_autorestart", { serverId, enabled, confirmed }),
  cancelRestart: (serverId: string) => invoke<MonitoringView>("cancel_restart", { serverId }),
};
