import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { ForgeLaunchMode, LaunchMode } from "../types/server";

export type CoreProvider = "vanilla" | "paper" | "purpur" | "fabric" | "forge" | "neoforge";
export interface CoreVersion { minecraftVersion: string; stable: boolean }
export interface CoreBuild { id: string; label: string; stable: boolean }
export interface CoreDownloadRequest {
  provider: CoreProvider;
  minecraftVersion: string;
  buildId: string;
  workingDir: string;
  operationId: string;
  paperContact?: string | null;
  acceptsEula: boolean;
  javaPath?: string | null;
  acceptsInstallerExecution?: boolean;
  acceptsUnknownJava?: boolean;
}
export interface InstalledCore {
  executablePath: string;
  provider: CoreProvider;
  minecraftVersion: string;
  buildId: string;
  minimumJava: number | null;
  downloadedBytes: number;
  sha256: string;
  verification: string;
  launchMode: LaunchMode;
  forgeLaunch?: ForgeLaunchMode | null;
}
export interface CoreProgress {
  operationId: string;
  stage: string;
  downloadedBytes: number;
  totalBytes: number | null;
}
export const coreApi = {
  versions: (provider: CoreProvider, paperContact: string | null = null) =>
    invoke<CoreVersion[]>("core_versions", { provider, paperContact }),
  builds: (provider: CoreProvider, minecraftVersion: string, paperContact: string | null = null) =>
    invoke<CoreBuild[]>("core_builds", { provider, minecraftVersion, paperContact }),
  requirements: (provider: CoreProvider, minecraftVersion: string) =>
    invoke<number | null>("core_requirements", { provider, minecraftVersion }),
  javaStatus: (javaPath: string | null) =>
    invoke<number | null>("core_java_status", { javaPath }),
  download: (request: CoreDownloadRequest) => invoke<InstalledCore>("download_core", { request }),
  cancel: (operationId: string) => invoke<void>("cancel_core_download", { operationId }),
  onProgress: (callback: (progress: CoreProgress) => void): Promise<UnlistenFn> =>
    listen<CoreProgress>("core:progress", ({ payload }) => callback(payload)),
};

