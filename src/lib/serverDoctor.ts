import { invoke } from "@tauri-apps/api/core";
import type { CoreProvider } from "./coreCatalog";
import type { CoreMetadata, ForgeLaunchMode, LaunchMode } from "../types/server";

export type CheckStatus = "ok" | "warn" | "error";
export interface DoctorCheck {
  id: string;
  title: string;
  status: CheckStatus;
  detail: string;
  remedy: string | null;
}
export interface DoctorReport {
  serverId: string;
  checkedAt: string;
  checks: DoctorCheck[];
}
export interface ImportCoreCandidate {
  executablePath: string;
  provider: CoreProvider | null;
  minecraftVersion: string | null;
  loaderVersion: string | null;
  minimumJava: number | null;
  suggestedJavaPath: string | null;
  launchMode: LaunchMode;
  forgeLaunch: ForgeLaunchMode | null;
  coreMetadata?: CoreMetadata | null;
  confidence: "high" | "medium";
  reason: string;
}
export interface ImportInspection {
  workingDir: string;
  suggestedName: string;
  port: number;
  xmsMb: number;
  xmxMb: number;
  eulaAccepted: boolean | null;
  worldFolder: string | null;
  candidates: ImportCoreCandidate[];
  checks: DoctorCheck[];
}
export interface ImportSelection {
  workingDir: string;
  name: string;
  executablePath: string;
  javaPath: string | null;
  port: number;
  xmsMb: number;
  xmxMb: number;
  launchMode: LaunchMode;
  forgeLaunch: ForgeLaunchMode | null;
  coreMetadata?: CoreMetadata | null;
}
export const doctorApi = {
  scan: (serverId: string) => invoke<DoctorReport>("scan_server_doctor", { serverId }),
  inspectFolder: (workingDir: string) => invoke<ImportInspection>("inspect_server_folder", { workingDir }),
};

