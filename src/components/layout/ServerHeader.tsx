import React, { useState } from "react";
import {
  Check,
  Copy,
  Eye,
  EyeOff,
  FolderOpen,
  Play,
  RotateCw,
  Skull,
  Square,
} from "lucide-react";
import type { ActiveTab, ServerStatus, ServerView } from "../../types/server";
import { maskIpAddress } from "../../lib/formatters";

interface ServerHeaderProps {
  server: ServerView;
  lanIp: string;
  externalIp: string | null;
  maskExternalIp: boolean;
  onToggleMaskIp: () => void;
  activeTab: ActiveTab;
  onChangeTab: (tab: ActiveTab) => void;
  onStart: () => void;
  onRestart: () => void;
  onStop: () => void;
  onKill: () => void;
  onOpenFolder: () => void;
  busyAction: string | null;
}

const STATUS_META: Record<
  ServerStatus,
  { label: string; dot: string; badge: string }
> = {
  online: {
    label: "ONLINE",
    dot: "bg-[#22C55E]",
    badge: "text-[#22C55E] bg-[#22C55E]/10 border-[#22C55E]/30",
  },
  starting: {
    label: "STARTING",
    dot: "bg-[#F59E0B] animate-pulse",
    badge: "text-[#F59E0B] bg-[#F59E0B]/10 border-[#F59E0B]/30",
  },
  stopping: {
    label: "STOPPING",
    dot: "bg-[#F59E0B] animate-pulse",
    badge: "text-[#F59E0B] bg-[#F59E0B]/10 border-[#F59E0B]/30",
  },
  offline: {
    label: "OFFLINE",
    dot: "bg-[#64748B]",
    badge: "text-[#94A3B8] bg-[#64748B]/10 border-[#64748B]/30",
  },
  crashed: {
    label: "CRASHED",
    dot: "bg-[#EF4444]",
    badge: "text-[#EF4444] bg-[#EF4444]/10 border-[#EF4444]/30",
  },
};

export const ServerHeader: React.FC<ServerHeaderProps> = ({
  server,
  lanIp,
  externalIp,
  maskExternalIp,
  onToggleMaskIp,
  activeTab,
  onChangeTab,
  onStart,
  onRestart,
  onStop,
  onKill,
  onOpenFolder,
  busyAction,
}) => {
  const [copied, setCopied] = useState(false);

  const meta = STATUS_META[server.status];
  const isRunning =
    server.status === "online" ||
    server.status === "starting" ||
    server.status === "stopping";
  const isOffline = server.status === "offline" || server.status === "crashed";

  const rawIp = externalIp || lanIp || "127.0.0.1";
  const shownIp = externalIp && maskExternalIp ? maskIpAddress(externalIp) : rawIp;
  const connectString = `${shownIp}:${server.profile.port}`;
  const copyValue = `${rawIp}:${server.profile.port}`;

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(copyValue);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch {
      // ignore clipboard errors
    }
  };

  const tabs: { id: ActiveTab; label: string }[] = [
    { id: "console", label: "КОНСОЛЬ" },
    ...(server.profile.serverType === "minecraft" ? [{ id: "players" as const, label: "ИГРОКИ" }] : []),
    { id: "doctor", label: "ДИАГНОСТИКА" },
    { id: "monitoring", label: "МОНИТОРИНГ" },
    { id: "backups", label: "БЭКАПЫ" },
    { id: "config", label: "КОНФИГ И МОДЫ" },
    { id: "network", label: "СЕТЬ И НАСТРОЙКИ" },
  ];

  return (
    <header className="bg-[#11151B] border-b border-[#222A35] shrink-0">
      {/* Top row: identity + controls */}
      <div className="px-5 py-3 flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-3 min-w-0">
          <div className="min-w-0">
            <div className="flex items-center gap-2.5">
              <h1 className="text-base font-semibold text-[#F8FAFC] truncate">
                {server.profile.name}
              </h1>
              <span
                className={`inline-flex items-center gap-1.5 px-2 py-0.5 rounded-[4px] border text-[11px] font-semibold mono-metric ${meta.badge}`}
              >
                <span className={`w-1.5 h-1.5 rounded-full ${meta.dot}`} />
                {meta.label}
              </span>
              {server.pid && (
                <span className="text-[11px] mono-metric text-[#64748B]">
                  PID {server.pid}
                </span>
              )}
            </div>

            <div className="mt-1 flex items-center gap-2 text-xs text-[#94A3B8]">
              <div className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-[4px] bg-[#090B0E] border border-[#222A35]">
                <span className="text-[10px] uppercase tracking-wider text-[#64748B]">
                  {externalIp ? "EXT" : "LAN"}
                </span>
                <span className="mono-metric text-xs text-[#E2E8F0]">
                  {connectString}
                </span>
                <button
                  onClick={handleCopy}
                  className="text-[#94A3B8] hover:text-[#38BDF8] transition-colors ml-1"
                  title="Скопировать адрес подключения"
                >
                  {copied ? (
                    <Check className="w-3.5 h-3.5 text-[#22C55E]" />
                  ) : (
                    <Copy className="w-3.5 h-3.5" />
                  )}
                </button>
                <button
                  onClick={onToggleMaskIp}
                  className="text-[#94A3B8] hover:text-[#E2E8F0] transition-colors"
                  title={
                    maskExternalIp
                      ? "Показать внешний IP"
                      : "Скрыть внешний IP (режим стрима)"
                  }
                >
                  {maskExternalIp ? (
                    <EyeOff className="w-3.5 h-3.5 text-[#F59E0B]" />
                  ) : (
                    <Eye className="w-3.5 h-3.5" />
                  )}
                </button>
              </div>

              <button
                onClick={onOpenFolder}
                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] text-[11px] text-[#94A3B8] hover:text-[#E2E8F0] transition-colors"
                title={server.profile.workingDir}
              >
                <FolderOpen className="w-3 h-3" />
                <span>Explorer</span>
              </button>
            </div>
          </div>
        </div>

        {/* Process controls */}
        <div className="flex items-center gap-2">
          <button
            disabled={!isOffline || busyAction !== null}
            onClick={onStart}
            className="h-8 px-3 rounded-[4px] bg-[#166534]/40 hover:bg-[#166534]/70 disabled:opacity-40 disabled:pointer-events-none border border-[#22C55E]/50 text-[#4ADE80] text-xs font-medium flex items-center gap-1.5 transition-colors"
          >
            <Play className="w-3.5 h-3.5" />
            <span>Start</span>
          </button>

          <button
            disabled={!isRunning || busyAction !== null}
            onClick={onRestart}
            className="h-8 px-3 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] disabled:opacity-40 disabled:pointer-events-none border border-[#222A35] text-[#E2E8F0] text-xs font-medium flex items-center gap-1.5 transition-colors"
          >
            <RotateCw
              className={`w-3.5 h-3.5 text-[#38BDF8] ${
                busyAction === "restart" ? "animate-spin" : ""
              }`}
            />
            <span>Restart</span>
          </button>

          <button
            disabled={!isRunning || server.status === "stopping" || busyAction !== null}
            onClick={onStop}
            className="h-8 px-3 rounded-[4px] bg-[#78350F]/30 hover:bg-[#78350F]/60 disabled:opacity-40 disabled:pointer-events-none border border-[#F59E0B]/40 text-[#FBBF24] text-xs font-medium flex items-center gap-1.5 transition-colors"
          >
            <Square className="w-3.5 h-3.5" />
            <span>Stop</span>
          </button>

          <button
            disabled={!isRunning || busyAction !== null}
            onClick={onKill}
            className="h-8 px-3 rounded-[4px] bg-[#7F1D1D]/30 hover:bg-[#7F1D1D]/60 disabled:opacity-40 disabled:pointer-events-none border border-[#EF4444]/40 text-[#F87171] text-xs font-medium flex items-center gap-1.5 transition-colors"
          >
            <Skull className="w-3.5 h-3.5" />
            <span>Kill</span>
          </button>
        </div>
      </div>

      {/* Tabs navigation */}
      <nav className="px-5 flex items-center gap-1 overflow-x-auto border-t border-[#222A35]/70 bg-[#090B0E]/40">
        {tabs.map((tab) => {
          const active = activeTab === tab.id;
          return (
            <button
              key={tab.id}
              onClick={() => onChangeTab(tab.id)}
              className={`px-3.5 py-2 shrink-0 whitespace-nowrap text-xs font-medium tracking-wide border-b-2 transition-colors ${
                active
                  ? "border-[#38BDF8] text-[#F8FAFC] bg-[#171C24]/50"
                  : "border-transparent text-[#64748B] hover:text-[#CBD5E1]"
              }`}
            >
              {tab.label}
            </button>
          );
        })}
      </nav>
    </header>
  );
};
