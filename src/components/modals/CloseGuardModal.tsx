import React, { useState } from "react";
import { AlertTriangle, Minimize2, Power, X } from "lucide-react";

interface CloseGuardModalProps {
  runningServers: { id: string; name: string }[];
  onMinimizeToTray: () => void;
  onStopAllAndQuit: () => Promise<void>;
  onCancel: () => void;
}

export const CloseGuardModal: React.FC<CloseGuardModalProps> = ({
  runningServers,
  onMinimizeToTray,
  onStopAllAndQuit,
  onCancel,
}) => {
  const [shuttingDown, setShuttingDown] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (runningServers.length === 0) return null;

  const handleStopAndQuit = async () => {
    setShuttingDown(true); setError(null);
    try { await onStopAllAndQuit(); }
    catch (e) { setError(String(e)); }
    finally { setShuttingDown(false); }
  };

  return (
    <div className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4">
      <div className="w-full max-w-lg bg-[#11151B] border border-[#222A35] rounded-[4px] shadow-2xl overflow-hidden">
        <div className="px-4 py-3 border-b border-[#222A35] bg-[#171C24] flex items-center justify-between">
          <div className="flex items-center gap-2">
            <AlertTriangle className="w-4 h-4 text-[#F59E0B]" />
            <h3 className="text-sm font-semibold text-[#F8FAFC]">
              Активные серверы ({runningServers.length})
            </h3>
          </div>
          {!shuttingDown && (
            <button
              onClick={onCancel}
              className="text-[#64748B] hover:text-[#E2E8F0] transition-colors"
            >
              <X className="w-4 h-4" />
            </button>
          )}
        </div>

        <div className="p-4 space-y-3 text-xs text-[#CBD5E1]">
          <p>
            Следующие серверы сейчас работают в фоне. Выберите действие перед закрытием окна:
          </p>
          <div className="p-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] space-y-1 max-h-36 overflow-y-auto">
            {runningServers.map((s) => (
              <div
                key={s.id}
                className="flex items-center gap-2 text-xs mono-metric text-[#E2E8F0]"
              >
                <span className="w-2 h-2 rounded-full bg-[#22C55E]" />
                <span>{s.name}</span>
              </div>
            ))}
          </div>
          {error && <div role="alert" className="text-xs text-[#FCA5A5]">{error}</div>}
          {shuttingDown && (
            <div className="text-xs text-[#F59E0B] mono-metric">
              Отправка команд остановки и ожидание сохранения миров...
            </div>
          )}
        </div>

        <div className="px-4 py-3 border-t border-[#222A35] bg-[#090B0E]/60 flex flex-wrap items-center justify-end gap-2">
          <button
            disabled={shuttingDown}
            onClick={onCancel}
            className="h-8 px-3 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] disabled:opacity-40 border border-[#222A35] text-xs text-[#94A3B8]"
          >
            Отмена
          </button>

          <button
            disabled={shuttingDown}
            onClick={onMinimizeToTray}
            className="h-8 px-3.5 rounded-[4px] bg-[#0C4A6E]/50 hover:bg-[#0C4A6E]/80 disabled:opacity-40 border border-[#38BDF8]/50 text-xs font-medium text-[#BAE6FD] flex items-center gap-1.5"
          >
            <Minimize2 className="w-3.5 h-3.5" />
            <span>Свернуть в трей</span>
          </button>

          <button
            disabled={shuttingDown}
            onClick={() => void handleStopAndQuit()}
            className="h-8 px-3.5 rounded-[4px] bg-[#7F1D1D]/50 hover:bg-[#7F1D1D]/80 disabled:opacity-40 border border-[#EF4444]/60 text-xs font-medium text-[#FCA5A5] flex items-center gap-1.5"
          >
            <Power className="w-3.5 h-3.5" />
            <span>
              {shuttingDown
                ? "Остановка..."
                : "Корректно остановить все серверы и выйти"}
            </span>
          </button>
        </div>
      </div>
    </div>
  );
};
