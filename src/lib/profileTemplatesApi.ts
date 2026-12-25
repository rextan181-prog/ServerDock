import { invoke } from "@tauri-apps/api/core";

export interface WorldClonePart {
  sourceName: string;
  targetName: string;
  files: number;
  bytes: number;
}
export interface WorldClonePreview {
  sourceId: string;
  targetId: string;
  sourceLevel: string;
  targetLevel: string;
  worlds: WorldClonePart[];
  files: number;
  bytes: number;
  fingerprint: string;
  warnings: string[];
}
export interface WorldCloneResult {
  files: number;
  bytes: number;
  targetWorlds: string[];
}

export const profileTemplatesApi = {
  previewWorldClone: (sourceId: string, targetId: string) =>
    invoke<WorldClonePreview>("preview_world_clone", { sourceId, targetId }),
  cloneWorlds: (sourceId: string, targetId: string, fingerprint: string, confirmed: boolean) =>
    invoke<WorldCloneResult>("clone_worlds", { sourceId, targetId, fingerprint, confirmed }),
};
