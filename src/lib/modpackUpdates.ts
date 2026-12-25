import { invoke } from "@tauri-apps/api/core";
import type { PackProvider, PackLoader } from "./modpacks";
export interface LockedFile { path:string; size:number; sha512:string }
export interface PackLock {
  schema:number;
  provider:PackProvider;
  projectId:string;
  versionId:string;
  name:string;
  minecraftVersion:string;
  loader:Exclude<PackLoader,"unknown"|"quilt">;
  loaderVersion:string|null;
  optionalPaths:string[];
  files:LockedFile[];
  rollbackId:string|null;
}
export type ChangeKind = "add"|"replace"|"remove"|"preserve"|"conflict";
export interface PackChange {
  path:string;
  kind:ChangeKind;
  before:LockedFile|null;
  after:LockedFile|null;
  current:LockedFile|null;
  reason:string;
}
export interface UpdatePreview {
  previewId:string;
  fromVersion:string;
  toVersion:string;
  changes:PackChange[];
  canApply:boolean;
  warnings:string[];
}
export interface UpdateResult {versionId:string;backupId:string;rollbackId:string;changedFiles:number}
export const packUpdatesApi = {
  status:(serverId:string) => invoke<PackLock|null>("modpack_status",{serverId}),
  preview:(input:{serverId:string;versionId:string;operationId:string;curseforgeKey?:string}) =>
    invoke<UpdatePreview>("modpack_update_preview",{input}),
  apply:(input:{serverId:string;previewId:string;confirmBackup:boolean}) =>
    invoke<UpdateResult>("modpack_update_apply",{input}),
  discard:(previewId:string) => invoke<boolean>("modpack_update_discard",{previewId}),
  rollbackPreview:(serverId:string) => invoke<UpdatePreview>("modpack_rollback_preview",{serverId}),
  rollbackApply:(input:{serverId:string;previewId:string;confirmBackup:boolean}) =>
    invoke<UpdateResult>("modpack_rollback_apply",{input}),
};

