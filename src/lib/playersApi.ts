import { invoke } from "@tauri-apps/api/core";

export interface PlayerRow {
  name: string;
  uuid: string | null;
  online: boolean;
  whitelisted: boolean | null;
  operator: boolean | null;
  banned: boolean | null;
  identityConflict: boolean;
}

export interface PlayersSnapshot {
  players: PlayerRow[];
  serverOnline: boolean;
  whitelistEnabled: boolean | null;
  warnings: string[];
}

export interface InventoryItem {
  slot: number;
  itemId: string;
  count: number;
}

export interface InventorySnapshot {
  playerName: string;
  playerUuid: string;
  savedAtMs: number | null;
  online: boolean;
  dataVersion: number | null;
  items: InventoryItem[];
  skippedItems: number;
}

export type PlayerAction = "whitelistAdd" | "whitelistRemove" | "kick" | "ban" | "pardon" | "op" | "deop";

export interface PlayerActionResult {
  action: PlayerAction;
  playerName: string;
  status: "alreadySatisfied" | "verified" | "sentUnconfirmed";
  message: string;
}

export const playersApi = {
  list: (serverId: string) => invoke<PlayersSnapshot>("list_players", { serverId }),
  inventory: (serverId: string, playerName: string, playerUuid: string) =>
    invoke<InventorySnapshot>("read_player_inventory", { serverId, playerName, playerUuid }),
  moderate: (serverId: string, action: PlayerAction, playerName: string, playerUuid: string | null, confirmed: boolean) =>
    invoke<PlayerActionResult>("moderate_player", { serverId, action, playerName, playerUuid, confirmed }),
};
