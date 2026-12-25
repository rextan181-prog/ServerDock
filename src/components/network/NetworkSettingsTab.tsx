import React, { useEffect, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  Check,
  Copy,
  Eye,
  EyeOff,
  Globe,
  Network,
  Plus,
  RefreshCw,
  Save,
  Trash2,
} from "lucide-react";
import type {
  ExternalPortResult,
  JavaInstallation,
  NetworkDiagnostics,
  QuickMacro,
  ServerView,
  UpdateServerInput,
} from "../../types/server";
import { api } from "../../lib/tauri";
import { maskIpAddress } from "../../lib/formatters";
import { ConfirmModal } from "../modals/ConfirmModal";
import { PortholeCard } from "./PortholeCard";

interface NetworkSettingsTabProps {
  server: ServerView;
  diagnostics: NetworkDiagnostics | null;
  maskExternalIp: boolean;
  onToggleMaskIp: () => void;
  onRefreshDiagnostics: (fetchExternal: boolean) => Promise<void>;
  onUpdateProfile: (id: string, input: UpdateServerInput) => Promise<void>;
  onDeleteProfile: (id: string) => Promise<void>;
  onNotify: (msg: string, isError?: boolean) => void;
}

export const NetworkSettingsTab: React.FC<NetworkSettingsTabProps> = ({
  server,
  diagnostics,
  maskExternalIp,
  onToggleMaskIp,
  onRefreshDiagnostics,
  onUpdateProfile,
  onDeleteProfile,
  onNotify,
}) => {
  const p = server.profile;
  const managedForge = p.launchMode === "forgeArgs";

  const [name, setName] = useState(p.name);
  const [workingDir, setWorkingDir] = useState(p.workingDir);
  const [executablePath, setExecutablePath] = useState(p.executablePath);
  const [javaPath, setJavaPath] = useState(p.javaPath ?? "");
  const [xmsMb, setXmsMb] = useState(p.xmsMb);
  const [xmxMb, setXmxMb] = useState(p.xmxMb);
  const [useAikarFlags, setUseAikarFlags] = useState(p.useAikarFlags);
  const [extraArgs, setExtraArgs] = useState(p.extraArgs);
  const [stopCommand, setStopCommand] = useState(p.stopCommand);
  const [port, setPort] = useState(p.port);
  const [exclusionsText, setExclusionsText] = useState(
    p.backupConfig.exclusions.join(", ")
  );
  const [macros, setMacros] = useState<QuickMacro[]>(p.macros);
  const [javaList, setJavaList] = useState<JavaInstallation[]>([]);

  const [checkingExtIp, setCheckingExtIp] = useState(false);
  const [checkingExtPort, setCheckingExtPort] = useState(false);
  const [portProbe, setPortProbe] = useState<ExternalPortResult | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    setName(p.name);
    setWorkingDir(p.workingDir);
    setExecutablePath(p.executablePath);
    setJavaPath(p.javaPath ?? "");
    setXmsMb(p.xmsMb);
    setXmxMb(p.xmxMb);
    setUseAikarFlags(p.useAikarFlags);
    setExtraArgs(p.extraArgs);
    setStopCommand(p.stopCommand);
    setPort(p.port);
    setExclusionsText(p.backupConfig.exclusions.join(", "));
    setMacros(p.macros);
    setPortProbe(null);
  }, [p]);

  useEffect(() => {
    if (p.serverType === "minecraft" && javaList.length === 0) {
      api
        .detectJavaInstallations()
        .then(setJavaList)
        .catch(() => {});
    }
  }, [p.serverType]);

  const copyValue = async (key: string, val: string) => {
    try {
      await navigator.clipboard.writeText(val);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey(null), 1400);
    } catch {
      // ignore
    }
  };

  const handleFetchExternalIp = async () => {
    setCheckingExtIp(true);
    try {
      await onRefreshDiagnostics(true);
    } finally {
      setCheckingExtIp(false);
    }
  };

  const handleCheckExternalPort = async () => {
    setCheckingExtPort(true);
    try {
      const res = await api.checkExternalPort(p.port);
      setPortProbe(res);
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      setCheckingExtPort(false);
    }
  };

  const handleAddMacro = () => {
    setMacros((prev) => [
      ...prev,
      {
        id: `macro-${Date.now()}`,
        label: "say Hello",
        command: "say Hello",
      },
    ]);
  };

  const handleSaveProfile = async (e: React.FormEvent) => {
    e.preventDefault();
    setSaving(true);
    try {
      const exclusions = exclusionsText
        .split(",")
        .map((s) => s.trim())
        .filter((s) => s.length > 0);
      await onUpdateProfile(p.id, {
        name: name.trim(),
        workingDir: workingDir.trim(),
        executablePath: executablePath.trim(),
        javaPath: p.serverType === "minecraft" ? javaPath.trim() || null : null,
        xmsMb,
        xmxMb: Math.max(xmsMb, xmxMb),
        useAikarFlags: p.serverType === "minecraft" ? useAikarFlags : false,
        extraArgs: extraArgs.trim(),
        stopCommand: stopCommand.trim() || "stop",
        port: Number(port) || 25565,
        macros: macros.filter((m) => m.label.trim() && m.command.trim()),
        backupConfig: {
          ...p.backupConfig,
          exclusions,
        },
      });
      onNotify("Параметры профиля сохранены.");
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      setSaving(false);
    }
  };

  const isRunning =
    server.status === "online" ||
    server.status === "starting" ||
    server.status === "stopping";

  const extIp = diagnostics?.externalIp ?? null;
  const shownExtIp = extIp
    ? maskExternalIp
      ? maskIpAddress(extIp)
      : extIp
    : "Не запрашивался";

  return (
    <div className="h-full overflow-y-auto pr-1 space-y-4">
      {/* Network diagnostics card */}
      <section className="bg-[#11151B] border border-[#222A35] rounded-[4px] p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className="text-sm font-semibold text-[#F8FAFC] flex items-center gap-2">
            <Network className="w-4 h-4 text-[#38BDF8]" />
            <span>Сетевая диагностика</span>
          </h2>

          <div className="flex items-center gap-2">
            <button
              onClick={() => void onRefreshDiagnostics(Boolean(extIp))}
              className="h-7 px-2.5 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] text-xs text-[#CBD5E1] flex items-center gap-1.5"
            >
              <RefreshCw className="w-3 h-3" />
              <span>Обновить локальный статус</span>
            </button>
          </div>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
          {/* Local port status */}
          <div className="p-3 rounded-[4px] bg-[#090B0E] border border-[#222A35]">
            <div className="text-[11px] uppercase tracking-wider text-[#64748B]">
              Локальный порт
            </div>
            <div className="mt-1.5 flex items-center justify-between">
              <span className="text-base font-semibold mono-metric text-[#F8FAFC]">
                :{diagnostics?.port ?? p.port}
              </span>
              <span
                className={`text-[11px] font-semibold px-2 py-0.5 rounded-[4px] border mono-metric ${
                  diagnostics?.localPortListening
                    ? "text-[#22C55E] bg-[#22C55E]/10 border-[#22C55E]/40"
                    : "text-[#64748B] bg-[#11151B] border-[#222A35]"
                }`}
              >
                {diagnostics?.localPortListening ? "LISTENING (OK)" : "CLOSED"}
              </span>
            </div>
            <div className="mt-1 text-[11px] text-[#64748B] mono-metric">
              {diagnostics?.listeningPid
                ? `Слушается процессом PID ${diagnostics.listeningPid}`
                : "Сокет сейчас не открыт"}
            </div>
          </div>

          {/* LAN IP */}
          <div className="p-3 rounded-[4px] bg-[#090B0E] border border-[#222A35]">
            <div className="text-[11px] uppercase tracking-wider text-[#64748B]">
              Локальный IP (LAN)
            </div>
            <div className="mt-1.5 flex items-center justify-between gap-2">
              <span className="text-base font-semibold mono-metric text-[#F8FAFC] truncate">
                {diagnostics?.lanIp ?? "127.0.0.1"}:{p.port}
              </span>
              <button
                onClick={() =>
                  void copyValue(
                    "lan",
                    `${diagnostics?.lanIp ?? "127.0.0.1"}:${p.port}`
                  )
                }
                className="text-[#94A3B8] hover:text-[#38BDF8]"
                title="Скопировать LAN адрес"
              >
                {copiedKey === "lan" ? (
                  <Check className="w-4 h-4 text-[#22C55E]" />
                ) : (
                  <Copy className="w-4 h-4" />
                )}
              </button>
            </div>
            <div className="mt-1 text-[11px] text-[#64748B]">
              Для подключения игроков из локальной сети
            </div>
          </div>

          {/* External IP */}
          <div className="p-3 rounded-[4px] bg-[#090B0E] border border-[#222A35]">
            <div className="flex items-center justify-between">
              <span className="text-[11px] uppercase tracking-wider text-[#64748B]">
                Внешний IP (WAN)
              </span>
              <button
                onClick={onToggleMaskIp}
                className="text-[#94A3B8] hover:text-[#E2E8F0]"
                title="Переключить маскировку IP"
              >
                {maskExternalIp ? (
                  <EyeOff className="w-3.5 h-3.5 text-[#F59E0B]" />
                ) : (
                  <Eye className="w-3.5 h-3.5" />
                )}
              </button>
            </div>
            <div className="mt-1.5 flex items-center justify-between gap-2">
              <span className="text-sm font-semibold mono-metric text-[#F8FAFC] truncate">
                {extIp ? `${shownExtIp}:${p.port}` : shownExtIp}
              </span>
              {extIp ? (
                <button
                  onClick={() => void copyValue("ext", `${extIp}:${p.port}`)}
                  className="text-[#94A3B8] hover:text-[#38BDF8]"
                  title="Скопировать внешний адрес"
                >
                  {copiedKey === "ext" ? (
                    <Check className="w-4 h-4 text-[#22C55E]" />
                  ) : (
                    <Copy className="w-4 h-4" />
                  )}
                </button>
              ) : (
                <button
                  disabled={checkingExtIp}
                  onClick={() => void handleFetchExternalIp()}
                  className="h-6 px-2 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] text-[11px] text-[#38BDF8]"
                >
                  {checkingExtIp ? "..." : "Узнать IP"}
                </button>
              )}
            </div>
            <div className="mt-1 text-[11px] text-[#64748B]">
              Запрашивается только по нажатию кнопки
            </div>
          </div>
        </div>

        <div className="pt-1 flex flex-wrap items-center justify-between gap-3">
          <button
            disabled={checkingExtPort}
            onClick={() => void handleCheckExternalPort()}
            className="h-8 px-3.5 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] disabled:opacity-50 border border-[#38BDF8]/50 text-xs font-medium text-[#E2E8F0] flex items-center gap-1.5"
          >
            <Globe className="w-3.5 h-3.5 text-[#38BDF8]" />
            <span>
              {checkingExtPort
                ? "Проверка доступности порта..."
                : "Проверить доступность порта снаружи"}
            </span>
          </button>

          {portProbe && (
            <div
              className={`px-3 py-1.5 rounded-[4px] border text-xs ${
                portProbe.reachable === true
                  ? "bg-[#22C55E]/10 border-[#22C55E]/40 text-[#4ADE80]"
                  : portProbe.reachable === false
                  ? "bg-[#EF4444]/10 border-[#EF4444]/40 text-[#FCA5A5]"
                  : "bg-[#171C24] border-[#222A35] text-[#CBD5E1]"
              }`}
            >
              {portProbe.message}
            </div>
          )}
        </div>
      </section>

      {p.serverType === "minecraft" && <PortholeCard key={p.id} server={server} onNotify={onNotify} />}

      {/* Profile launch settings */}
      <form
        onSubmit={(e) => void handleSaveProfile(e)}
        className="bg-[#11151B] border border-[#222A35] rounded-[4px] p-4 space-y-4"
      >
        <div className="flex items-center justify-between">
          <h2 className="text-sm font-semibold text-[#F8FAFC]">
            Параметры запуска профиля
          </h2>
          <button
            type="submit"
            disabled={saving}
            className="h-8 px-4 rounded-[4px] bg-[#0C4A6E]/70 hover:bg-[#0C4A6E] disabled:opacity-50 border border-[#38BDF8]/60 text-xs font-medium text-[#F8FAFC] flex items-center gap-1.5"
          >
            <Save className="w-3.5 h-3.5" />
            <span>{saving ? "Сохранение..." : "Сохранить настройки"}</span>
          </button>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-12 gap-3">
          <div className="md:col-span-6">
            <label className="block text-[11px] text-[#94A3B8] mb-1">
              Название профиля
            </label>
            <input
              type="text"
              value={name}
              onChange={(e) => setName(e.target.value)}
              className="w-full h-8 px-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs text-[#F8FAFC]"
            />
          </div>
          <div className="md:col-span-3">
            <label className="block text-[11px] text-[#94A3B8] mb-1">
              Порт (TCP)
            </label>
            <input
              type="number"
              min={1}
              max={65535}
              value={port}
              onChange={(e) => setPort(Number(e.target.value))}
              className="w-full h-8 px-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#F8FAFC]"
            />
          </div>
          <div className="md:col-span-3">
            <label className="block text-[11px] text-[#94A3B8] mb-1">
              Команда остановки (stdin)
            </label>
            <input
              type="text"
              value={stopCommand}
              onChange={(e) => setStopCommand(e.target.value)}
              className="w-full h-8 px-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#F8FAFC]"
            />
          </div>
        </div>

        {managedForge && <p className="text-[11px] text-[#94A3B8]">Управляемая установка: рабочая папка и файл аргументов связаны с выбранной версией загрузчика. Их нельзя изменять отдельно.</p>}
        <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
          <div>
            <label className="block text-[11px] text-[#94A3B8] mb-1">
              Рабочая директория
            </label>
            <div className="flex gap-2">
              <input
                type="text"
                disabled={managedForge}
                value={workingDir}
                onChange={(e) => setWorkingDir(e.target.value)}
                className="flex-1 h-8 px-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#E2E8F0]"
              />
              <button
                type="button"
                disabled={managedForge}
                onClick={async () => {
                  if (managedForge) return;
                  const sel = await openDialog({ directory: true });
                  if (typeof sel === "string") setWorkingDir(sel);
                }}
                className="h-8 px-2.5 rounded-[4px] bg-[#171C24] border border-[#222A35] text-xs text-[#CBD5E1]"
              >
                ...
              </button>
            </div>
          </div>

          <div>
            <label className="block text-[11px] text-[#94A3B8] mb-1">
              {managedForge ? "Аргументы установленного Forge / NeoForge" : p.serverType === "minecraft" ? "Файл server.jar" : "Файл запуска"}
            </label>
            <div className="flex gap-2">
              <input
                type="text"
                disabled={managedForge}
                value={executablePath}
                onChange={(e) => setExecutablePath(e.target.value)}
                className="flex-1 h-8 px-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#E2E8F0]"
              />
              <button
                type="button"
                disabled={managedForge}
                onClick={async () => {
                  if (managedForge) return;
                  const sel = await openDialog({ directory: false });
                  if (typeof sel === "string") setExecutablePath(sel);
                }}
                className="h-8 px-2.5 rounded-[4px] bg-[#171C24] border border-[#222A35] text-xs text-[#CBD5E1]"
              >
                ...
              </button>
            </div>
          </div>
        </div>

        {p.serverType === "minecraft" && (
          <>
            <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
              <div>
                <label className="block text-[11px] text-[#94A3B8] mb-1">
                  Путь к java.exe
                </label>
                <div className="flex gap-2">
                  <input
                    type="text"
                    value={javaPath}
                    onChange={(e) => setJavaPath(e.target.value)}
                    placeholder="java (из PATH)"
                    className="flex-1 h-8 px-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#E2E8F0]"
                  />
                  {javaList.length > 0 && (
                    <select
                      value=""
                      onChange={(e) => {
                        if (e.target.value) setJavaPath(e.target.value);
                      }}
                      className="h-8 w-36 px-2 rounded-[4px] bg-[#171C24] border border-[#222A35] text-xs text-[#CBD5E1]"
                    >
                      <option value="">Выбрать Java</option>
                      {javaList.map((j) => (
                        <option key={j.path} value={j.path}>
                          Java {j.version}
                        </option>
                      ))}
                    </select>
                  )}
                </div>
              </div>

              <div className="flex items-end pb-1">
                <label className="inline-flex items-center gap-2 cursor-pointer select-none">
                  <input
                    type="checkbox"
                    checked={useAikarFlags}
                    onChange={(e) => setUseAikarFlags(e.target.checked)}
                    className="w-4 h-4 accent-[#38BDF8]"
                  />
                  <span className="text-xs text-[#E2E8F0]">
                    Применять оптимизированные флаги Aikar (G1GC)
                  </span>
                </label>
              </div>
            </div>

            <div className="p-3 rounded-[4px] bg-[#090B0E] border border-[#222A35] grid grid-cols-1 md:grid-cols-2 gap-4">
              <div>
                <div className="flex justify-between text-[11px] text-[#94A3B8] mono-metric mb-1">
                  <span>-Xms (мин. RAM)</span>
                  <span>{xmsMb} MB</span>
                </div>
                <input
                  type="range"
                  min={512}
                  max={16384}
                  step={256}
                  value={xmsMb}
                  onChange={(e) => {
                    const v = Number(e.target.value);
                    setXmsMb(v);
                    if (v > xmxMb) setXmxMb(v);
                  }}
                  className="w-full devops-range"
                />
              </div>
              <div>
                <div className="flex justify-between text-[11px] text-[#94A3B8] mono-metric mb-1">
                  <span>-Xmx (макс. RAM)</span>
                  <span className="text-[#22C55E]">{xmxMb} MB</span>
                </div>
                <input
                  type="range"
                  min={512}
                  max={32768}
                  step={256}
                  value={xmxMb}
                  onChange={(e) => {
                    const v = Number(e.target.value);
                    setXmxMb(v);
                    if (v < xmsMb) setXmsMb(v);
                  }}
                  className="w-full devops-range"
                />
              </div>
            </div>
          </>
        )}

        <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
          <div>
            <label className="block text-[11px] text-[#94A3B8] mb-1">
              {p.serverType === "minecraft"
                ? "Дополнительные JVM-аргументы"
                : "Аргументы запуска"}
            </label>
            <input
              type="text"
              value={extraArgs}
              onChange={(e) => setExtraArgs(e.target.value)}
              className="w-full h-8 px-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#E2E8F0]"
            />
          </div>

          <div>
            <label className="block text-[11px] text-[#94A3B8] mb-1">
              Исключения для бэкапов (через запятую)
            </label>
            <input
              type="text"
              value={exclusionsText}
              onChange={(e) => setExclusionsText(e.target.value)}
              placeholder="backups/, logs/, crash-reports/"
              className="w-full h-8 px-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#E2E8F0]"
            />
          </div>
        </div>

        {/* Quick macros editor */}
        <div className="pt-2 border-t border-[#222A35] space-y-2">
          <div className="flex items-center justify-between">
            <span className="text-xs font-medium text-[#CBD5E1]">
              Быстрые макросы консоли
            </span>
            <button
              type="button"
              onClick={handleAddMacro}
              className="h-7 px-2.5 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] text-xs text-[#38BDF8] flex items-center gap-1"
            >
              <Plus className="w-3 h-3" />
              <span>Добавить макрос</span>
            </button>
          </div>
          {macros.length > 0 && (
            <div className="grid grid-cols-1 md:grid-cols-2 gap-2">
              {macros.map((m, idx) => (
                <div
                  key={m.id}
                  className="p-2 rounded-[4px] bg-[#090B0E] border border-[#222A35] flex items-center gap-2"
                >
                  <input
                    type="text"
                    value={m.label}
                    onChange={(e) => {
                      const v = e.target.value;
                      setMacros((prev) =>
                        prev.map((x, i) => (i === idx ? { ...x, label: v } : x))
                      );
                    }}
                    placeholder="Кнопка"
                    className="w-28 h-7 px-2 rounded-[4px] bg-[#11151B] border border-[#222A35] text-xs text-[#F8FAFC]"
                  />
                  <input
                    type="text"
                    value={m.command}
                    onChange={(e) => {
                      const v = e.target.value;
                      setMacros((prev) =>
                        prev.map((x, i) => (i === idx ? { ...x, command: v } : x))
                      );
                    }}
                    placeholder="Команда stdin"
                    className="flex-1 h-7 px-2 rounded-[4px] bg-[#11151B] border border-[#222A35] text-xs mono-metric text-[#CBD5E1]"
                  />
                  <button
                    type="button"
                    onClick={() =>
                      setMacros((prev) => prev.filter((_, i) => i !== idx))
                    }
                    className="text-[#64748B] hover:text-[#EF4444]"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>

        {/* Danger zone */}
        <div className="pt-3 border-t border-[#222A35] flex items-center justify-between">
          <span className="text-[11px] text-[#64748B]">
            Удаление удаляет только профиль из ServerDock (файлы сервера на диске сохраняются).
          </span>
          <button
            type="button"
            disabled={isRunning}
            onClick={() => setConfirmDelete(true)}
            className="h-8 px-3 rounded-[4px] bg-[#7F1D1D]/25 hover:bg-[#7F1D1D]/50 disabled:opacity-40 border border-[#EF4444]/40 text-xs text-[#F87171] flex items-center gap-1.5"
          >
            <Trash2 className="w-3.5 h-3.5" />
            <span>Удалить профиль</span>
          </button>
        </div>
      </form>

      <ConfirmModal
        open={confirmDelete}
        title="Удалить профиль сервера?"
        description={`Профиль "${p.name}" будет удалён из ServerDock. Файлы сервера в папке "${p.workingDir}" останутся нетронутыми.`}
        confirmLabel="Удалить профиль"
        confirmTone="red"
        onConfirm={() => {
          setConfirmDelete(false);
          void onDeleteProfile(p.id);
        }}
        onCancel={() => setConfirmDelete(false)}
      />
    </div>
  );
};
