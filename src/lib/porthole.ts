import { invoke } from "@tauri-apps/api/core";

export interface PortholePreferences {
  executablePath: string | null;
  autoStart: boolean;
}

export interface PortholeSession {
  phase: "idle" | "starting" | "ready" | "stopping" | "error";
  port: number | null;
  shareCode: string | null;
  password: string | null;
  message: string | null;
}

export interface PortholeStatus {
  preferences: PortholePreferences;
  session: PortholeSession;
}

export interface PortholeDetection {
  standalonePath: string | null;
  steamLegacyDetected: boolean;
  officialUrl: string;
}

export const PORTHOLE_DOWNLOAD = "https://github.com/SeStudio/porthole/releases/latest";

export const portholeApi = {
  detect: () => invoke<PortholeDetection>("porthole_detect"),
  status: (serverId: string) =>
    invoke<PortholeStatus>("porthole_status", { serverId }),
  configure: (serverId: string, executablePath: string | null, autoStart: boolean) =>
    invoke<PortholePreferences>("porthole_configure", { serverId, executablePath, autoStart }),
  start: (serverId: string) =>
    invoke<PortholeStatus>("porthole_start", { serverId }),
  stop: (serverId: string) =>
    invoke<PortholeStatus>("porthole_stop", { serverId }),
};

