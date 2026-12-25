import React, { useState } from "react";
import { CornerDownLeft, Terminal, Zap } from "lucide-react";
import type { QuickMacro } from "../../types/server";

interface CommandBarProps {
  disabled: boolean;
  macros: QuickMacro[];
  onSend: (command: string) => Promise<void>;
}

export const CommandBar: React.FC<CommandBarProps> = ({
  disabled,
  macros,
  onSend,
}) => {
  const [input, setInput] = useState("");
  const [history, setHistory] = useState<string[]>([]);
  const [historyIdx, setHistoryIdx] = useState<number>(-1);

  const submitCommand = async (raw: string) => {
    const cmd = raw.trim();
    if (!cmd || disabled) return;

    setHistory((prev) => {
      const next = prev[0] === cmd ? prev : [cmd, ...prev.slice(0, 99)];
      return next;
    });
    setHistoryIdx(-1);
    setInput("");
    await onSend(cmd);
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Enter") {
      e.preventDefault();
      void submitCommand(input);
      return;
    }

    if (e.key === "ArrowUp") {
      e.preventDefault();
      if (history.length === 0) return;
      const nextIdx = Math.min(historyIdx + 1, history.length - 1);
      setHistoryIdx(nextIdx);
      setInput(history[nextIdx]);
      return;
    }

    if (e.key === "ArrowDown") {
      e.preventDefault();
      if (historyIdx <= 0) {
        setHistoryIdx(-1);
        setInput("");
      } else {
        const nextIdx = historyIdx - 1;
        setHistoryIdx(nextIdx);
        setInput(history[nextIdx]);
      }
    }
  };

  return (
    <div className="bg-[#11151B] border border-[#222A35] rounded-[4px] p-2.5 space-y-2 shrink-0">
      {/* Quick macros strip */}
      {macros.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="text-[10px] uppercase tracking-wider text-[#64748B] flex items-center gap-1 mr-1">
            <Zap className="w-3 h-3 text-[#F59E0B]" />
            Macros
          </span>
          {macros.map((macro) => (
            <button
              key={macro.id}
              disabled={disabled}
              onClick={() => void onSend(macro.command)}
              className="h-6 px-2 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] disabled:opacity-40 disabled:pointer-events-none border border-[#222A35] hover:border-[#38BDF8]/50 text-[11px] mono-metric text-[#CBD5E1] transition-colors"
              title={`Отправить: ${macro.command}`}
            >
              {macro.label}
            </button>
          ))}
        </div>
      )}

      {/* Stdin input */}
      <div className="flex items-center gap-2">
        <div className="flex-1 flex items-center bg-[#090B0E] border border-[#222A35] focus-within:border-[#38BDF8] rounded-[4px] px-3 h-9">
          <Terminal className="w-3.5 h-3.5 text-[#38BDF8] mr-2 shrink-0" />
          <input
            type="text"
            value={input}
            disabled={disabled}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={handleKeyDown}
            placeholder={
              disabled
                ? "Запустите сервер для ввода команд в stdin..."
                : "Введите команду для stdin (стрелки ↑ / ↓ для истории)..."
            }
            className="w-full bg-transparent outline-none text-xs mono-metric text-[#F8FAFC] placeholder:text-[#475569] disabled:cursor-not-allowed"
          />
        </div>
        <button
          disabled={disabled || !input.trim()}
          onClick={() => void submitCommand(input)}
          className="h-9 px-3.5 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] disabled:opacity-40 disabled:pointer-events-none border border-[#222A35] hover:border-[#38BDF8]/60 text-xs font-medium text-[#E2E8F0] flex items-center gap-1.5 transition-colors"
        >
          <span>Send</span>
          <CornerDownLeft className="w-3.5 h-3.5 text-[#38BDF8]" />
        </button>
      </div>
    </div>
  );
};
