import React from "react";
import { FolderOpen, Plus, Server, Terminal } from "lucide-react";
import type { ServerStatus, ServerView } from "../../types/server";
import { formatRamMb } from "../../lib/formatters";

interface ServerRailProps {
  servers: ServerView[];
  selectedId: string | null;
  onSelect: (id: string) => void;
  onAddServer: () => void;
  onOpenFolder: (path: string) => void;
}

function statusDotColor(status: ServerStatus): string {
  switch (status) {
    case "online":
      return "bg-[#22C55E]";
    case "starting":
    case "stopping":
      return "bg-[#F59E0B] animate-pulse";
    case "crashed":
      return "bg-[#EF4444]";
    default:
      return "bg-[#64748B]";
  }
}

export const ServerRail: React.FC<ServerRailProps> = ({
  servers,
  selectedId,
  onSelect,
  onAddServer,
  onOpenFolder,
}) => {
  const activeServer = servers.find((s) => s.profile.id === selectedId);
  const runningCount = servers.filter(
    (s) => s.status === "online" || s.status === "starting" || s.status === "stopping"
  ).length;

  return (
    <aside className="w-64 shrink-0 bg-[#11151B] border-r border-[#222A35] flex flex-col h-full select-none">
      {/* Brand header */}
      <div className="h-12 px-3.5 border-b border-[#222A35] flex items-center justify-between">
        <div className="flex items-center gap-2">
          <div className="w-6 h-6 rounded-[4px] bg-[#171C24] border border-[#222A35] flex items-center justify-center">
            <Server className="w-3.5 h-3.5 text-[#38BDF8]" />
          </div>
          <div>
            <div className="text-xs font-semibold tracking-wide text-[#F1F5F9] uppercase">
              ServerDock
            </div>
            <div className="text-[10px] text-[#64748B] mono-metric">
              {runningCount}/{servers.length} ONLINE
            </div>
          </div>
        </div>
      </div>

      {/* Add Server action */}
      <div className="p-2.5 border-b border-[#222A35]">
        <button
          onClick={onAddServer}
          className="w-full h-8 px-3 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] hover:border-[#38BDF8]/60 text-[#E2E8F0] text-xs font-medium flex items-center justify-center gap-1.5 transition-colors"
        >
          <Plus className="w-3.5 h-3.5 text-[#38BDF8]" />
          <span>Add Server</span>
        </button>
      </div>

      {/* Server list */}
      <div className="flex-1 overflow-y-auto p-2 space-y-1">
        {servers.length === 0 ? (
          <div className="px-3 py-6 text-center text-xs text-[#64748B] border border-dashed border-[#222A35] rounded-[4px] bg-[#090B0E]/40">
            Нет добавленных серверов. Нажмите <span className="text-[#E2E8F0]">+ Add Server</span> для настройки.
          </div>
        ) : (
          servers.map((srv) => {
            const selected = srv.profile.id === selectedId;
            const ramText =
              srv.latestMetrics && (srv.status === "online" || srv.status === "starting" || srv.status === "stopping")
                ? formatRamMb(srv.latestMetrics.ramMb)
                : "0 MB";

            return (
              <div
                key={srv.profile.id}
                onClick={() => onSelect(srv.profile.id)}
                className={`group px-2.5 py-2 rounded-[4px] border cursor-pointer transition-colors ${
                  selected
                    ? "bg-[#171C24] border-[#38BDF8]/60"
                    : "bg-transparent border-transparent hover:bg-[#171C24]/60 hover:border-[#222A35]"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-2 min-w-0">
                    <span
                      className={`w-2 h-2 rounded-full shrink-0 ${statusDotColor(
                        srv.status
                      )}`}
                    />
                    <span className="text-xs font-medium text-[#F1F5F9] truncate">
                      {srv.profile.name}
                    </span>
                  </div>
                  <span className="text-[10px] mono-metric text-[#94A3B8] shrink-0">
                    {ramText}
                  </span>
                </div>

                <div className="mt-1.5 flex items-center justify-between gap-1.5 pl-4">
                  <span className="inline-flex items-center gap-1 text-[10px] uppercase tracking-wider px-1.5 py-0.5 rounded-[2px] bg-[#090B0E] border border-[#222A35] text-[#94A3B8]">
                    {srv.profile.serverType === "minecraft" ? (
                      <>
                        <Server className="w-2.5 h-2.5 text-[#22C55E]" />
                        Minecraft
                      </>
                    ) : (
                      <>
                        <Terminal className="w-2.5 h-2.5 text-[#38BDF8]" />
                        Custom
                      </>
                    )}
                  </span>
                  <span className="text-[10px] mono-metric text-[#64748B]">
                    :{srv.profile.port}
                  </span>
                </div>
              </div>
            );
          })
        )}
      </div>

      {/* Footer folder shortcut */}
      {activeServer && (
        <div className="p-2.5 border-t border-[#222A35] bg-[#090B0E]/40">
          <button
            onClick={() => onOpenFolder(activeServer.profile.workingDir)}
            className="w-full h-8 px-2.5 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] text-xs text-[#CBD5E1] flex items-center gap-2 transition-colors"
            title={activeServer.profile.workingDir}
          >
            <FolderOpen className="w-3.5 h-3.5 text-[#94A3B8] shrink-0" />
            <span className="truncate">Открыть папку сервера</span>
          </button>
        </div>
      )}
    </aside>
  );
};
