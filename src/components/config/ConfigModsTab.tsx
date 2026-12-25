import React, { useEffect, useState } from "react";
import { Copy, FileCode2, Package, RefreshCw, Sliders } from "lucide-react";
import type { ServerView } from "../../types/server";
import { ServerPropertiesEditor } from "./ServerPropertiesEditor";
import { RawConfigEditor } from "./RawConfigEditor";
import { ModsManager } from "./ModsManager";
import { ModpackUpdates } from "./ModpackUpdates";
import { WorldClonePanel } from "./WorldClonePanel";

interface ConfigModsTabProps {
  server: ServerView;
  servers: ServerView[];
  onNotify: (msg: string, isError?: boolean) => void;
  onRefreshServers: () => void;
}

type ConfigSubMode = "visual" | "raw" | "mods" | "updates" | "worlds";

export const ConfigModsTab: React.FC<ConfigModsTabProps> = ({
  server,
  servers,
  onNotify,
  onRefreshServers,
}) => {
  const isMinecraft = server.profile.serverType === "minecraft";
  const running = ["online", "starting", "stopping"].includes(server.status);
  const [mode, setMode] = useState<ConfigSubMode>(isMinecraft ? "visual" : "raw");

  useEffect(() => {
    if (!isMinecraft && mode !== "raw") {
      setMode("raw");
    }
  }, [server.profile.id, isMinecraft]);

  return (
    <div className="h-full flex flex-col gap-3 min-h-0">
      {/* Sub-mode switcher */}
      <div className="flex items-center justify-between gap-3 shrink-0">
        <div className="inline-flex flex-wrap items-center bg-[#11151B] border border-[#222A35] rounded-[4px] p-1 gap-1">
          {isMinecraft && (
            <button
              onClick={() => setMode("visual")}
              className={`h-7 px-3 rounded-[2px] text-xs font-medium flex items-center gap-1.5 transition-colors ${
                mode === "visual"
                  ? "bg-[#171C24] text-[#F8FAFC] border border-[#38BDF8]/50"
                  : "text-[#94A3B8] hover:text-[#E2E8F0] border border-transparent"
              }`}
            >
              <Sliders className="w-3.5 h-3.5 text-[#38BDF8]" />
              <span>Visual (server.properties)</span>
            </button>
          )}

          <button
            onClick={() => setMode("raw")}
            className={`h-7 px-3 rounded-[2px] text-xs font-medium flex items-center gap-1.5 transition-colors ${
              mode === "raw"
                ? "bg-[#171C24] text-[#F8FAFC] border border-[#38BDF8]/50"
                : "text-[#94A3B8] hover:text-[#E2E8F0] border border-transparent"
            }`}
          >
            <FileCode2 className="w-3.5 h-3.5 text-[#F59E0B]" />
            <span>Raw File Editor</span>
          </button>

          {isMinecraft && (
            <button
              onClick={() => setMode("mods")}
              className={`h-7 px-3 rounded-[2px] text-xs font-medium flex items-center gap-1.5 transition-colors ${
                mode === "mods"
                  ? "bg-[#171C24] text-[#F8FAFC] border border-[#38BDF8]/50"
                  : "text-[#94A3B8] hover:text-[#E2E8F0] border border-transparent"
              }`}
            >
              <Package className="w-3.5 h-3.5 text-[#22C55E]" />
              <span>Mods & Plugins</span>
            </button>
          )}
          {isMinecraft && <>
            <button type="button" onClick={() => setMode("updates")} className={`h-7 px-3 rounded-[2px] text-xs font-medium flex items-center gap-1.5 ${mode === "updates" ? "bg-[#171C24] text-[#F8FAFC] border border-[#38BDF8]/50" : "text-[#94A3B8] border border-transparent hover:text-[#E2E8F0]"}`}><RefreshCw className="w-3.5 h-3.5"/>Обновление сборки</button>
            <button type="button" onClick={() => setMode("worlds")} className={`h-7 px-3 rounded-[2px] text-xs font-medium flex items-center gap-1.5 ${mode === "worlds" ? "bg-[#171C24] text-[#F8FAFC] border border-[#38BDF8]/50" : "text-[#94A3B8] border border-transparent hover:text-[#E2E8F0]"}`}><Copy className="w-3.5 h-3.5"/>Клонирование мира</button>
          </>}
        </div>
      </div>

      {/* Content */}
      <div className="flex-1 min-h-0 overflow-y-auto pr-1">
        {mode === "visual" && isMinecraft && (
          <ServerPropertiesEditor
            serverId={server.profile.id}
            serverStatus={server.status}
            minecraftVersion={server.profile.coreMetadata?.minecraftVersion ?? server.profile.forgeLaunch?.minecraftVersion}
            onNotify={onNotify}
            onPortSynced={onRefreshServers}
          />
        )}
        {mode === "raw" && (
          <RawConfigEditor serverId={server.profile.id} onNotify={onNotify} />
        )}
        {mode === "mods" && isMinecraft && (
          <ModsManager serverId={server.profile.id} onNotify={onNotify} readOnly={running} />
        )}
        {mode === "updates" && isMinecraft && <ModpackUpdates server={server} onNotify={onNotify}/>}
        {mode === "worlds" && isMinecraft && <WorldClonePanel targetServer={server} servers={servers} onCloned={onRefreshServers}/>}
      </div>
    </div>
  );
};
