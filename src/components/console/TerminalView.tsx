import React, { useEffect, useMemo, useRef, useState } from "react";
import { Lock, Search, Trash2, Unlock } from "lucide-react";
import type { LogEntry } from "../../types/server";
import { parseAnsiSegments } from "../../lib/ansi";

interface TerminalViewProps {
  logs: LogEntry[];
  onClear: () => void;
}

type FilterMode = "all" | "warn" | "error";

export const TerminalView: React.FC<TerminalViewProps> = ({ logs, onClear }) => {
  const [filterMode, setFilterMode] = useState<FilterMode>("all");
  const [searchQuery, setSearchQuery] = useState("");
  const [autoScroll, setAutoScroll] = useState(true);
  const containerRef = useRef<HTMLDivElement | null>(null);

  const filteredLogs = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return logs.filter((entry) => {
      if (filterMode === "warn" && entry.level !== "warn" && entry.level !== "error") {
        return false;
      }
      if (filterMode === "error" && entry.level !== "error") {
        return false;
      }
      if (q && !entry.line.toLowerCase().includes(q)) {
        return false;
      }
      return true;
    });
  }, [logs, filterMode, searchQuery]);

  useEffect(() => {
    if (autoScroll && containerRef.current) {
      containerRef.current.scrollTop = containerRef.current.scrollHeight;
    }
  }, [filteredLogs, autoScroll]);

  const handleScroll = () => {
    const el = containerRef.current;
    if (!el) return;
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    if (distanceFromBottom > 48 && autoScroll) {
      setAutoScroll(false);
    }
  };

  return (
    <div className="flex-1 min-h-0 flex flex-col bg-[#090B0E] border border-[#222A35] rounded-[4px] overflow-hidden">
      {/* Terminal toolbar */}
      <div className="px-3 py-2 bg-[#11151B] border-b border-[#222A35] flex flex-wrap items-center justify-between gap-2 shrink-0">
        <div className="flex items-center gap-1.5">
          {(["all", "warn", "error"] as FilterMode[]).map((mode) => {
            const active = filterMode === mode;
            const activeColors =
              mode === "error"
                ? "bg-[#EF4444]/15 border-[#EF4444]/50 text-[#F87171]"
                : mode === "warn"
                ? "bg-[#F59E0B]/15 border-[#F59E0B]/50 text-[#FBBF24]"
                : "bg-[#171C24] border-[#38BDF8]/50 text-[#F8FAFC]";

            return (
              <button
                key={mode}
                onClick={() => setFilterMode(mode)}
                className={`h-7 px-2.5 rounded-[4px] border text-[11px] font-medium uppercase tracking-wider transition-colors ${
                  active
                    ? activeColors
                    : "bg-[#090B0E] border-[#222A35] text-[#64748B] hover:text-[#CBD5E1]"
                }`}
              >
                {mode}
              </button>
            );
          })}
          <span className="ml-2 text-[11px] mono-metric text-[#64748B]">
            {filteredLogs.length} / {logs.length} строк
          </span>
        </div>

        <div className="flex items-center gap-2">
          <div className="relative">
            <Search className="w-3.5 h-3.5 text-[#64748B] absolute left-2.5 top-1/2 -translate-y-1/2" />
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="Поиск в логе..."
              className="h-7 w-52 pl-8 pr-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs text-[#E2E8F0] placeholder:text-[#475569] mono-metric"
            />
          </div>

          <button
            onClick={() => setAutoScroll((v) => !v)}
            className={`h-7 px-2.5 rounded-[4px] border text-[11px] font-medium flex items-center gap-1.5 transition-colors ${
              autoScroll
                ? "bg-[#171C24] border-[#38BDF8]/50 text-[#38BDF8]"
                : "bg-[#090B0E] border-[#222A35] text-[#94A3B8] hover:text-[#E2E8F0]"
            }`}
            title="Переключить автопрокрутку"
          >
            {autoScroll ? (
              <>
                <Unlock className="w-3 h-3" />
                <span>Auto-scroll</span>
              </>
            ) : (
              <>
                <Lock className="w-3 h-3 text-[#F59E0B]" />
                <span>Paused</span>
              </>
            )}
          </button>

          <button
            onClick={onClear}
            className="h-7 px-2.5 rounded-[4px] bg-[#090B0E] hover:bg-[#171C24] border border-[#222A35] text-[11px] text-[#94A3B8] hover:text-[#F87171] flex items-center gap-1.5 transition-colors"
            title="Очистить буфер консоли"
          >
            <Trash2 className="w-3 h-3" />
            <span>Clear</span>
          </button>
        </div>
      </div>

      {/* Log stream */}
      <div
        ref={containerRef}
        onScroll={handleScroll}
        className="flex-1 overflow-y-auto p-3 mono-metric text-[12px] leading-[1.55] select-text"
      >
        {filteredLogs.length === 0 ? (
          <div className="h-full flex items-center justify-center text-xs text-[#475569]">
            {logs.length === 0
              ? "Консоль пуста. Запустите сервер для просмотра вывода stdout/stderr."
              : "Совпадений по текущему фильтру не найдено."}
          </div>
        ) : (
          filteredLogs.map((entry) => {
            const segments = parseAnsiSegments(entry.line);
            const fallbackColor = entry.isChat
              ? "#38BDF8"
              : entry.level === "error"
              ? "#EF4444"
              : entry.level === "warn"
              ? "#F59E0B"
              : entry.level === "system"
              ? "#94A3B8"
              : "#CBD5E1";

            return (
              <div
                key={entry.id}
                className={`flex items-start gap-2.5 px-1.5 py-0.5 rounded-[2px] hover:bg-[#11151B] ${
                  entry.level === "error"
                    ? "bg-[#EF4444]/[0.04]"
                    : entry.level === "warn"
                    ? "bg-[#F59E0B]/[0.03]"
                    : ""
                }`}
              >
                <span className="text-[#475569] shrink-0 select-none">
                  [{entry.timestamp}]
                </span>
                <span className="whitespace-pre-wrap break-all">
                  {segments.map((seg, i) => (
                    <span
                      key={i}
                      style={{
                        color: seg.color || fallbackColor,
                        fontWeight: seg.bold ? 600 : 400,
                      }}
                    >
                      {seg.text}
                    </span>
                  ))}
                </span>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
};
