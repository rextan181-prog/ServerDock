import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { CoreDownloadRequest, InstalledCore } from "./coreCatalog";

export type PackProvider = "modrinth" | "curseforge";
export type PackLoader = "vanilla" | "fabric" | "forge" | "neoforge" | "quilt" | "unknown";

export interface PackSearchInput {
  provider: PackProvider;
  query: string;
  gameVersion?: string;
  loader?: Exclude<PackLoader, "unknown">;
  offset: number;
  curseforgeKey?: string;
}
export interface PackHit {
  provider: PackProvider;
  id: string;
  title: string;
  description: string;
  downloads: number;
  gameVersions: string[];
  loaders: string[];
  url: string;
  author: string;
  serverSupport: string | null;
}
export interface PackSearchPage {
  hits: PackHit[];
  total: number;
  offset: number;
  limit: number;
}
export interface PackVersion {
  id: string;
  name: string;
  versionNumber: string;
  gameVersions: string[];
  loaders: string[];
  releaseType: string;
  serverPackAvailable: boolean | null;
}
export interface PackSelection {
  provider: PackProvider;
  projectId: string;
  versionId: string;
  curseforgeKey?: string;
}
export interface PackInspection {
  provider: PackProvider;
  projectId: string;
  versionId: string;
  name: string;
  minecraftVersion: string;
  loader: PackLoader;
  loaderVersion: string | null;
  requiredFiles: number;
  optionalFiles: { path: string; size: number }[];
  excludedClientFiles: number;
  installable: boolean;
  warnings: string[];
}
export interface PackInstallRequest {
  selection: PackSelection;
  targetDir: string;
  operationId: string;
  selectedOptionalPaths: string[];
  expectedMinecraftVersion: string;
  expectedLoader: PackLoader;
  expectedLoaderVersion: string | null;
  core: CoreDownloadRequest;
}
export interface InstalledPack {
  workingDir: string;
  minecraftVersion: string;
  loader: PackLoader;
  loaderVersion: string | null;
  name: string;
  filesInstalled: number;
  warnings: string[];
  core: InstalledCore | null;
  javaPath: string | null;
  acceptsEula: boolean;
  serverPort: number;
}
export type InstalledModpack = InstalledPack;
export interface PackProgress {
  operationId: string;
  stage: string;
  completed: number;
  total: number;
  message: string;
}
export const modpackApi = {
  search: (input: PackSearchInput) => invoke<PackSearchPage>("modpack_search", { input }),
  versions: (input: Omit<PackSearchInput, "query" | "offset"> & { projectId: string }) =>
    invoke<PackVersion[]>("modpack_versions", { input }),
  inspect: (input: PackSelection, operationId?: string) => invoke<PackInspection>("modpack_inspect", { input, operationId }),
  install: (input: PackInstallRequest) => invoke<InstalledPack>("modpack_install", { input }),
  cancel: (operationId: string) => invoke<boolean>("modpack_cancel", { operationId }),
  onProgress: (onProgress: (progress: PackProgress) => void) =>
    listen<PackProgress>("modpack:progress", ({ payload }) => onProgress(payload)),
};

