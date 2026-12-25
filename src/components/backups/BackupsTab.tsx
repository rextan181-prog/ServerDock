import React, { useEffect, useState } from "react";
import {
  Archive,
  Clock,
  Play,
  RotateCcw,
  Save,
  ShieldAlert,
  Trash2,
} from "lucide-react";
import type {
  BackupConfig,
  BackupEntry,
  BackupKind,
  BackupProgressEvent,
  ServerView,
  UpdateServerInput,
} from "../../types/server";
import { api } from "../../lib/tauri";
import { formatBytes, formatDateTime } from "../../lib/formatters";
import { ConfirmModal } from "../modals/ConfirmModal";

interface BackupsTabProps {
  server: ServerView;
  progress: BackupProgressEvent | null;
  onUpdateProfile: (id: string, input: UpdateServerInput) => Promise<void>;
  onStartServer: (id: string) => Promise<void>;
  onNotify: (msg: string, isError?: boolean) => void;
}

const KIND_BADGE: Record<BackupKind, { label: string; cls: string }> = {
  manual: {
    label: "MANUAL",
    cls: "text-[#38BDF8] bg-[#38BDF8]/10 border-[#38BDF8]/30",
  },
  auto: {
    label: "AUTO",
    cls: "text-[#22C55E] bg-[#22C55E]/10 border-[#22C55E]/30",
  },
  preRestore: {
    label: "PRE-RESTORE",
    cls: "text-[#F59E0B] bg-[#F59E0B]/10 border-[#F59E0B]/30",
  },
};

export const BackupsTab: React.FC<BackupsTabProps> = ({
  server,
  progress,
  onUpdateProfile,
  onStartServer,
  onNotify,
}) => {
  const [backups, setBackups] = useState<BackupEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [note, setNote] = useState("");
  const [creating, setCreating] = useState(false);
  const [restoreTarget, setRestoreTarget] = useState<BackupEntry | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<BackupEntry | null>(null);
  const [restoredReadyPrompt, setRestoredReadyPrompt] = useState(false);

  const [autoEnabled, setAutoEnabled] = useState(
    server.profile.backupConfig.autoEnabled
  );
  const [intervalMinutes, setIntervalMinutes] = useState(
    server.profile.backupConfig.intervalMinutes
  );
  const [maxBackups, setMaxBackups] = useState(
    server.profile.backupConfig.maxBackups
  );

  useEffect(() => {
    setAutoEnabled(server.profile.backupConfig.autoEnabled);
    setIntervalMinutes(server.profile.backupConfig.intervalMinutes);
    setMaxBackups(server.profile.backupConfig.maxBackups);
  }, [server.profile]);

  const loadBackups = async () => {
    setLoading(true);
    try {
      const list = await api.listBackups(server.profile.id);
      setBackups(list);
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void loadBackups();
  }, [server.profile.id]);

  // Refresh list when progress finishes
  useEffect(() => {
    if (progress && progress.stage === "done") {
      void loadBackups();
    }
  }, [progress?.stage]);

  const handleCreateSnapshot = async () => {
    setCreating(true);
    setRestoredReadyPrompt(false);
    try {
      await api.createBackup(server.profile.id, note);
      setNote("");
      await loadBackups();
      onNotify("Снапшот успешно создан.");
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      setCreating(false);
    }
  };

  const handleConfirmRestore = async () => {
    if (!restoreTarget) return;
    const target = restoreTarget;
    setRestoreTarget(null);
    setCreating(true);
    try {
      await api.restoreBackup(server.profile.id, target.id);
      await loadBackups();
      setRestoredReadyPrompt(true);
      onNotify(`Откат на ${target.fileName} выполнен.`);
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      setCreating(false);
    }
  };

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    const target = deleteTarget;
    setDeleteTarget(null);
    try {
      await api.deleteBackup(server.profile.id, target.id);
      await loadBackups();
      onNotify(`Удалён бэкап ${target.fileName}`);
    } catch (e) {
      onNotify(String(e), true);
    }
  };

  const handleSaveScheduler = async () => {
    const p = server.profile;
    const nextCfg: BackupConfig = {
      ...p.backupConfig,
      autoEnabled,
      intervalMinutes: Math.max(1, Number(intervalMinutes) || 60),
      maxBackups: Math.max(1, Number(maxBackups) || 10),
    };
    try {
      await onUpdateProfile(p.id, {
        name: p.name,
        workingDir: p.workingDir,
        executablePath: p.executablePath,
        javaPath: p.javaPath,
        xmsMb: p.xmsMb,
        xmxMb: p.xmxMb,
        useAikarFlags: p.useAikarFlags,
        extraArgs: p.extraArgs,
        stopCommand: p.stopCommand,
        port: p.port,
        macros: p.macros,
        backupConfig: nextCfg,
      });
      onNotify("Настройки планировщика бэкапов сохранены.");
    } catch (e) {
      onNotify(String(e), true);
    }
  };

  const isRunning =
    server.status === "online" ||
    server.status === "starting" ||
    server.status === "stopping";

  return (
    <div className="h-full flex flex-col gap-4 overflow-y-auto pr-1">
      {/* Top Row: Create Snapshot + Scheduler */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-4 shrink-0">
        {/* Manual snapshot box */}
        <div className="lg:col-span-7 bg-[#11151B] border border-[#222A35] rounded-[4px] p-4 flex flex-col justify-between gap-3">
          <div>
            <div className="flex items-center justify-between">
              <h2 className="text-sm font-semibold text-[#F8FAFC] flex items-center gap-2">
                <Archive className="w-4 h-4 text-[#38BDF8]" />
                <span>Создать снапшот</span>
              </h2>
              <span className="text-[11px] text-[#64748B] mono-metric">
                Исключения: {server.profile.backupConfig.exclusions.join(", ") || "нет"}
              </span>
            </div>
            <p className="mt-1 text-xs text-[#94A3B8]">
              {server.profile.serverType === "minecraft" && isRunning
                ? "Сервер онлайн: перед архивацией будет отправлена команда save-all и выдержана пауза 2 сек."
                : "Полный ZIP-архив рабочей директории сервера (папка backups/ исключается автоматически)."}
            </p>
          </div>

          <div className="flex items-center gap-2">
            <input
              type="text"
              value={note}
              onChange={(e) => setNote(e.target.value)}
              placeholder="Короткая заметка (например: До обновления модов)..."
              className="flex-1 h-9 px-3 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs text-[#E2E8F0] placeholder:text-[#475569]"
            />
            <button
              disabled={creating}
              onClick={() => void handleCreateSnapshot()}
              className="h-9 px-4 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] disabled:opacity-50 border border-[#38BDF8]/60 text-xs font-medium text-[#F8FAFC] whitespace-nowrap transition-colors"
            >
              {creating ? "Выполняется..." : "Create Snapshot Now"}
            </button>
          </div>

          {progress && progress.stage !== "done" && (
            <div className="space-y-1.5 pt-1">
              <div className="flex items-center justify-between text-[11px] mono-metric">
                <span className="text-[#38BDF8]">{progress.message}</span>
                <span className="text-[#94A3B8]">{Math.round(progress.percent)}%</span>
              </div>
              <div className="h-1.5 w-full bg-[#090B0E] rounded-[2px] overflow-hidden border border-[#222A35]">
                <div
                  className="h-full bg-[#38BDF8] transition-all duration-150"
                  style={{ width: `${Math.min(100, Math.max(0, progress.percent))}%` }}
                />
              </div>
            </div>
          )}

          {restoredReadyPrompt && (
            <div className="px-3 py-2 rounded-[4px] bg-[#22C55E]/10 border border-[#22C55E]/40 flex items-center justify-between gap-3">
              <span className="text-xs text-[#4ADE80]">
                Снимок восстановлен, страховочный pre-restore сохранён. Проверьте в диагностике ядро, Java и порт: профиль ServerDock не входит в архив. Запуск только по вашему выбору.
              </span>
              <button
                onClick={() => {
                  setRestoredReadyPrompt(false);
                  void onStartServer(server.profile.id);
                }}
                className="h-7 px-3 rounded-[4px] bg-[#22C55E]/20 hover:bg-[#22C55E]/30 border border-[#22C55E]/50 text-xs font-medium text-[#4ADE80] flex items-center gap-1.5 shrink-0"
              >
                <Play className="w-3 h-3" />
                <span>Запустить</span>
              </button>
            </div>
          )}
        </div>

        {/* Auto-backup scheduler box */}
        <div className="lg:col-span-5 bg-[#11151B] border border-[#222A35] rounded-[4px] p-4 flex flex-col justify-between gap-3">
          <div className="flex items-center justify-between">
            <h2 className="text-sm font-semibold text-[#F8FAFC] flex items-center gap-2">
              <Clock className="w-4 h-4 text-[#22C55E]" />
              <span>Планировщик автобэкапов</span>
            </h2>
            <label className="inline-flex items-center gap-2 cursor-pointer select-none">
              <input
                type="checkbox"
                checked={autoEnabled}
                onChange={(e) => setAutoEnabled(e.target.checked)}
                className="w-4 h-4 accent-[#22C55E] rounded-[2px]"
              />
              <span className="text-xs text-[#CBD5E1]">Включён</span>
            </label>
          </div>

          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className="block text-[11px] text-[#94A3B8] mb-1">
                Интервал (мин, пока ONLINE)
              </label>
              <input
                type="number"
                min={1}
                max={1440}
                value={intervalMinutes}
                onChange={(e) => setIntervalMinutes(Number(e.target.value))}
                className="w-full h-8 px-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#F8FAFC]"
              />
            </div>

            <div>
              <label className="block text-[11px] text-[#94A3B8] mb-1">
                Хранить последних копий
              </label>
              <input
                type="number"
                min={1}
                max={100}
                value={maxBackups}
                onChange={(e) => setMaxBackups(Number(e.target.value))}
                className="w-full h-8 px-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#F8FAFC]"
              />
            </div>
          </div>

          <div className="flex items-center justify-between pt-1">
            <span className="text-[11px] text-[#64748B]">
              Старые копии удаляются автоматически
            </span>
            <button
              onClick={() => void handleSaveScheduler()}
              className="h-8 px-3 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] text-xs font-medium text-[#E2E8F0] flex items-center gap-1.5"
            >
              <Save className="w-3.5 h-3.5 text-[#22C55E]" />
              <span>Сохранить</span>
            </button>
          </div>
        </div>
      </div>

      {/* Timeline list */}
      <div className="flex-1 min-h-[260px] bg-[#11151B] border border-[#222A35] rounded-[4px] flex flex-col overflow-hidden">
        <div className="px-4 py-2.5 border-b border-[#222A35] flex items-center justify-between bg-[#171C24]/40">
          <span className="text-xs font-semibold uppercase tracking-wider text-[#CBD5E1]">
            Таймлайн снапшотов ({backups.length})
          </span>
          <button
            onClick={() => void loadBackups()}
            className="text-xs text-[#94A3B8] hover:text-[#38BDF8] transition-colors"
          >
            Обновить
          </button>
        </div>

        <div className="flex-1 overflow-y-auto divide-y divide-[#222A35]">
          {loading && backups.length === 0 ? (
            <div className="p-8 text-center text-xs text-[#64748B]">
              Загрузка списка снапшотов...
            </div>
          ) : backups.length === 0 ? (
            <div className="p-8 text-center text-xs text-[#64748B]">
              Снапшотов пока нет. Создайте первый снимок выше.
            </div>
          ) : (
            backups.map((item) => {
              const badge = KIND_BADGE[item.kind];
              return (
                <div
                  key={item.id}
                  className="px-4 py-3 flex flex-wrap items-center justify-between gap-3 hover:bg-[#171C24]/50 transition-colors"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2.5">
                      <span
                        className={`text-[10px] font-semibold px-1.5 py-0.5 rounded-[2px] border mono-metric ${badge.cls}`}
                      >
                        {badge.label}
                      </span>
                      <span className="text-xs font-medium text-[#F8FAFC] truncate">
                        {item.note}
                      </span>
                    </div>
                    <div className="mt-1 flex items-center gap-3 text-[11px] text-[#64748B] mono-metric">
                      <span>{formatDateTime(item.createdAt)}</span>
                      <span>•</span>
                      <span>{item.fileName}</span>
                      <span>•</span>
                      <span className="text-[#94A3B8]">{formatBytes(item.sizeBytes)}</span>
                    </div>
                  </div>

                  <div className="flex items-center gap-2 shrink-0">
                    <button
                      disabled={creating}
                      onClick={() => setRestoreTarget(item)}
                      className="h-8 px-3 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] disabled:opacity-40 border border-[#222A35] hover:border-[#F59E0B]/60 text-xs font-medium text-[#FBBF24] flex items-center gap-1.5 transition-colors"
                    >
                      <RotateCcw className="w-3.5 h-3.5" />
                      <span>Restore</span>
                    </button>
                    <button
                      disabled={creating}
                      onClick={() => setDeleteTarget(item)}
                      className="h-8 px-2.5 rounded-[4px] bg-[#090B0E] hover:bg-[#7F1D1D]/30 disabled:opacity-40 border border-[#222A35] hover:border-[#EF4444]/50 text-xs text-[#94A3B8] hover:text-[#F87171] flex items-center gap-1 transition-colors"
                      title="Удалить снапшот"
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                    </button>
                  </div>
                </div>
              );
            })
          )}
        </div>
      </div>

      {/* Safe restore confirmation modal */}
      <ConfirmModal
        open={restoreTarget !== null}
        title="Безопасный откат сервера"
        description={
          restoreTarget ? (
            <div className="space-y-2 text-xs text-[#CBD5E1]">
              <p>
                Вы собираетесь откатить сервер к снапшоту{" "}
                <span className="mono-metric text-[#F8FAFC]">
                  {restoreTarget.fileName}
                </span>
                .
              </p>
              <div className="p-2.5 rounded-[4px] bg-[#171C24] border border-[#222A35] space-y-1 text-[#94A3B8]">
                <div className="flex items-center gap-1.5 text-[#FBBF24] font-medium">
                  <ShieldAlert className="w-3.5 h-3.5" />
                  <span>Порядок безопасного отката:</span>
                </div>
                {isRunning && (
                  <p>1. Сервер сейчас запущен — будет выполнена мягкая остановка.</p>
                )}
                <p>
                  {isRunning ? "2." : "1."} Автоматически создастся страховочный бэкап
                  текущего состояния (<span className="mono-metric">pre-restore</span>).
                </p>
                <p>
                  {isRunning ? "3." : "2."} Выбранный архив будет распакован в рабочую
                  папку (каталог <span className="mono-metric">backups/</span> не
                  затрагивается). Файлы текущего сервера, отсутствующие в архиве (включая исключённые при создании бэкапа), будут убраны из рабочей папки. Страховочная копия сохраняется.
                </p>
              </div>
            </div>
          ) : null
        }
        confirmLabel="Выполнить откат"
        confirmTone="amber"
        onConfirm={() => void handleConfirmRestore()}
        onCancel={() => setRestoreTarget(null)}
      />

      {/* Delete confirmation modal */}
      <ConfirmModal
        open={deleteTarget !== null}
        title="Удаление снапшота"
        description={
          deleteTarget
            ? `Удалить файл ${deleteTarget.fileName} (${formatBytes(
                deleteTarget.sizeBytes
              )}) с диска безвозвратно?`
            : ""
        }
        confirmLabel="Удалить"
        confirmTone="red"
        onConfirm={() => void handleConfirmDelete()}
        onCancel={() => setDeleteTarget(null)}
      />
    </div>
  );
};
