import React, { useEffect, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { CheckCircle2, FolderSearch, LibraryBig, Plus, RefreshCw, Server, Terminal, X } from "lucide-react";
import type {
  CreateServerInput,
  CoreMetadata,
  ForgeLaunchMode,
  LaunchMode,
  JavaInstallation,
  ServerType,
  ServerView,
} from "../../types/server";
import { api } from "../../lib/tauri";
import { CorePicker } from "./CorePicker";
import { ModpackCatalog } from "./ModpackCatalog";
import { ImportServerModal } from "./ImportServerModal";
import type { ImportSelection } from "../../lib/serverDoctor";
import { ProfileTemplatePicker, type SafeProfileTemplate } from "./ProfileTemplatePicker";
import type { InstalledCore, CoreProvider } from "../../lib/coreCatalog";
import type { InstalledPack } from "../../lib/modpacks";
import { portholeApi } from "../../lib/porthole";

interface AddServerModalProps {
  open: boolean;
  servers: ServerView[];
  onClose: () => void;
  onCreate: (input: CreateServerInput) => Promise<void>;
}

export const AddServerModal: React.FC<AddServerModalProps> = ({
  open,
  servers,
  onClose,
  onCreate,
}) => {
  const [serverType, setServerType] = useState<ServerType>("minecraft");
  const [name, setName] = useState("");
  const [workingDir, setWorkingDir] = useState("");
  const [executablePath, setExecutablePath] = useState("");
  const [javaList, setJavaList] = useState<JavaInstallation[]>([]);
  const [scanningJava, setScanningJava] = useState(false);
  const [javaPath, setJavaPath] = useState("");
  const [xmsMb, setXmsMb] = useState(1024);
  const [xmxMb, setXmxMb] = useState(4096);
  const [useAikarFlags, setUseAikarFlags] = useState(true);
  const [extraArgs, setExtraArgs] = useState("");
  const [stopCommand, setStopCommand] = useState("stop");
  const [port, setPort] = useState(25565);
  const [eulaDetected, setEulaDetected] = useState<boolean | null>(null);
  const [acceptEula, setAcceptEula] = useState(false);
  const [picker, setPicker] = useState<"core" | "pack" | "import" | null>(null);
  const [preparedPack, setPreparedPack] = useState<InstalledPack | null>(null);
  const [launchMode, setLaunchMode] = useState<LaunchMode>("jar");
  const [forgeLaunch, setForgeLaunch] = useState<ForgeLaunchMode | null>(null);
  const [coreMetadata, setCoreMetadata] = useState<CoreMetadata | null>(null);
  const [portholeAuto, setPortholeAuto] = useState(false);
  const [portholePath, setPortholePath] = useState("");
  const [portholeHint, setPortholeHint] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const javaMajor = (v: string) => Number(v.match(/(?:^|\b)(?:1\.)?(\d+)/)?.[1] ?? 0);
  const selectedJava = javaList.find(j => j.path === javaPath);
  const requiredJava = coreMetadata?.minimumJava ?? forgeLaunch?.minimumJava ?? null;
  const javaMismatch = !!requiredJava && !!selectedJava && javaMajor(selectedJava.version) !== requiredJava;
  const matchingJava = requiredJava ? javaList.find(j => javaMajor(j.version) === requiredJava) : undefined;

  const scanJava = async () => {
    setScanningJava(true);
    try {
      const found = await api.detectJavaInstallations();
      setJavaList(found);
      if (found.length > 0 && !javaPath) {
        setJavaPath(found[0].path);
      }
    } catch {
      // ignore scan error, user can pick manually
    } finally {
      setScanningJava(false);
    }
  };

  useEffect(() => {
    if (open) {
      setError(null);
      if (javaList.length === 0) {
        void scanJava();
      }
    }
  }, [open]);

  useEffect(() => {
    let current = true;
    setEulaDetected(null);
    if (serverType === "minecraft" && workingDir.trim()) {
      api.checkEula(workingDir).then((accepted) => {
        if (current) setEulaDetected(accepted);
      }).catch(() => { if (current) setEulaDetected(null); });
    }
    return () => { current = false; };
  }, [workingDir, serverType]);

  useEffect(() => {
    if (!open) { setPicker(null); setAcceptEula(false); setPortholeAuto(false); setPortholePath(""); setPortholeHint(null); }
  }, [open]);

  useEffect(() => {
    if (!portholeAuto) return;
    let current = true;
    void portholeApi.detect().then(result => {
      if (!current) return;
      setPortholePath(old => old || result.standalonePath || "");
      setPortholeHint(result.standalonePath ? "Найден совместимый standalone Porthole." : result.steamLegacyDetected ? "Обнаружена устаревшая Steam-версия. Выберите совместимый standalone Porthole 4.x." : "Выберите совместимый standalone Porthole 4.x.");
    }).catch(() => { if (current) setPortholeHint("Автоматический поиск не удался: укажите путь вручную."); });
    return () => { current = false; };
  }, [portholeAuto]);

  if (!open) return null;

  const parentDirOf = (filePath: string) => {
    const idx = Math.max(filePath.lastIndexOf("\\"), filePath.lastIndexOf("/"));
    return idx > 0 ? filePath.slice(0, idx) : "";
  };

  const clearCore = () => { setExecutablePath(""); setLaunchMode("jar"); setForgeLaunch(null); setCoreMetadata(null); };
  const changeWorkingDir = (value: string) => {
    if (value !== workingDir) setAcceptEula(false);
    if (value !== workingDir && (coreMetadata || launchMode === "forgeArgs" || preparedPack)) {
      clearCore(); setPreparedPack(null);
    }
    setWorkingDir(value);
  };
  const setManualExecutable = (value: string) => { setExecutablePath(value); setLaunchMode("jar"); setForgeLaunch(null); setCoreMetadata(null); setPreparedPack(null); };
  const selectCore = (core: InstalledCore, suggestedJava?: string, selectedDir?: string) => {
    setExecutablePath(core.executablePath);
    setLaunchMode(core.launchMode);
    setForgeLaunch(core.forgeLaunch ?? null);
    setCoreMetadata({ provider: core.provider, minecraftVersion: core.minecraftVersion, buildId: core.buildId, minimumJava: core.minimumJava, sha256: core.sha256, verification: core.verification });
    if (selectedDir) setWorkingDir(selectedDir);
    if (suggestedJava !== undefined) setJavaPath(suggestedJava);
    else if (core.minimumJava != null) {
      const current = javaList.find(j => j.path === javaPath);
      if (!current || javaMajor(current.version) !== core.minimumJava) {
        const matching = javaList.find(j => javaMajor(j.version) === core.minimumJava);
        if (matching) setJavaPath(matching.path);
      }
    }
    if (["forge", "neoforge", "fabric"].includes(core.provider)) setUseAikarFlags(false);
    setName(old => old || `${core.provider} ${core.minecraftVersion}`);
    setAcceptEula(false);
    setPicker(null);
  };
  const preparePack = (pack: InstalledPack) => {
    clearCore(); setPreparedPack(pack); setWorkingDir(pack.workingDir); setName(pack.name); setPort(pack.serverPort);
    if (pack.core) {
      selectCore(pack.core, pack.javaPath ?? undefined, pack.workingDir);
      // This is the explicit checkbox confirmed in the combined pack wizard,
      // not an automatic acceptance. Actual eula.txt is written only on Create.
      setAcceptEula(pack.acceptsEula === true);
    } else { setPicker(null); setError("Совместимое ядро не установлено; профиль не создан."); }
  };

  const useImported = (selection: ImportSelection) => {
    clearCore(); setPreparedPack(null); setServerType("minecraft");
    setWorkingDir(selection.workingDir); setExecutablePath(selection.executablePath); setName(selection.name);
    setJavaPath(selection.javaPath ?? ""); setPort(selection.port); setXmsMb(selection.xmsMb); setXmxMb(selection.xmxMb);
    setLaunchMode(selection.launchMode); setForgeLaunch(selection.forgeLaunch); setCoreMetadata(selection.coreMetadata ?? null);
    setAcceptEula(false); setUseAikarFlags(false); setPicker(null);
  };
  const applyTemplate = (value: SafeProfileTemplate) => {
    if (serverType !== value.serverType) { clearCore(); setPreparedPack(null); setPortholeAuto(false); setAcceptEula(false); }
    setServerType(value.serverType); setJavaPath(value.javaPath ?? ""); setXmsMb(value.xmsMb); setXmxMb(value.xmxMb); setUseAikarFlags(value.useAikarFlags);
  };

  const handleBrowseWorkingDir = async () => {
    const selected = await openDialog({
      directory: true,
      multiple: false,
      title: "Выберите рабочую папку сервера",
    });
    if (typeof selected === "string") {
      changeWorkingDir(selected);
    }
  };

  const handleBrowseExecutable = async () => {
    const selected = await openDialog({
      directory: false,
      multiple: false,
      title:
        serverType === "minecraft"
          ? "Выберите server.jar"
          : "Выберите исполняемый файл или скрипт (.exe / .bat)",
      filters:
        serverType === "minecraft"
          ? [{ name: "Minecraft Server JAR", extensions: ["jar"] }]
          : [
              {
                name: "Executables & Scripts",
                extensions: ["exe", "bat", "cmd", "ps1"],
              },
            ],
    });

    if (typeof selected === "string") {
      setManualExecutable(selected);
      if (!workingDir.trim()) {
        changeWorkingDir(parentDirOf(selected));
      }
      if (!name.trim()) {
        const dirName = parentDirOf(selected).split(/[\\/]/).pop();
        if (dirName) setName(dirName);
      }
    }
  };

  const handleBrowseJava = async () => {
    const selected = await openDialog({
      directory: false,
      multiple: false,
      title: "Выберите java.exe",
      filters: [{ name: "Java Executable", extensions: ["exe"] }],
    });
    if (typeof selected === "string") {
      setJavaPath(selected);
    }
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);

    if (!name.trim()) {
      setError("Укажите имя профиля сервера.");
      return;
    }
    if (!workingDir.trim()) {
      setError("Укажите рабочую папку сервера.");
      return;
    }
    if (!executablePath.trim()) {
      setError(
        serverType === "minecraft"
          ? "Выберите файл server.jar."
          : "Выберите исполняемый файл или скрипт."
      );
      return;
    }

    if (serverType === "minecraft" && eulaDetected !== true && !acceptEula) {
      setError("Ознакомьтесь и явно подтвердите лицензионное соглашение Minecraft."); return;
    }
    if (serverType === "minecraft" && javaMismatch) { setError(`Выберите Java ${requiredJava}, соответствующую ядру; выбранная Java ${selectedJava?.version} не подходит.`); return; }
    if (preparedPack && !coreMetadata) { setError("Сначала установите точное ядро выбранной сборки; профиль пока не создаётся."); return; }
    if (portholeAuto && !portholePath.trim()) { setError("Выберите совместимый Porthole.exe либо отключите автостарт."); return; }
    setSubmitting(true);
    try {
      await onCreate({
        name: name.trim(),
        serverType,
        workingDir: workingDir.trim(),
        executablePath: executablePath.trim(),
        launchMode: serverType === "minecraft" ? launchMode : "jar",
        forgeLaunch: serverType === "minecraft" ? forgeLaunch : null,
        coreMetadata: serverType === "minecraft" ? coreMetadata : null,
        portholeAutoStart: serverType === "minecraft" && portholeAuto,
        portholeExecutablePath: serverType === "minecraft" && portholeAuto ? portholePath.trim() : null,
        javaPath: serverType === "minecraft" ? javaPath.trim() || null : null,
        xmsMb,
        xmxMb: Math.max(xmsMb, xmxMb),
        useAikarFlags: serverType === "minecraft" ? useAikarFlags : false,
        extraArgs: extraArgs.trim(),
        stopCommand: stopCommand.trim() || "stop",
        port: Number(port) || 25565,
        acceptEula: serverType === "minecraft" && eulaDetected !== true && acceptEula,
      });
      setName("");
      setWorkingDir("");
      clearCore(); setPreparedPack(null); setAcceptEula(false); setPortholeAuto(false); setPortholePath("");
      setExtraArgs("");
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <>
    <div className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4">
      <div className="w-full max-w-2xl bg-[#11151B] border border-[#222A35] rounded-[4px] shadow-2xl overflow-hidden flex flex-col max-h-[90vh]">
        <div className="px-4 py-3 border-b border-[#222A35] bg-[#171C24] flex items-center justify-between shrink-0">
          <h3 className="text-sm font-semibold text-[#F8FAFC]">
            Добавить локальный сервер
          </h3>
          <button
            onClick={onClose}
            className="text-[#64748B] hover:text-[#E2E8F0] transition-colors"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <form onSubmit={(e) => void handleSubmit(e)} className="flex-1 overflow-y-auto p-5 space-y-4">
          {/* Mode selector */}
          <div className="grid grid-cols-2 gap-2.5">
            <button
              type="button"
              onClick={() => {
                if (serverType !== "minecraft") { clearCore(); setPreparedPack(null); setAcceptEula(false); }
                setServerType("minecraft");
                setStopCommand("stop");
                setPort(25565);
              }}
              className={`p-3 rounded-[4px] border text-left transition-colors ${
                serverType === "minecraft"
                  ? "bg-[#171C24] border-[#22C55E]/70 text-[#F8FAFC]"
                  : "bg-[#090B0E] border-[#222A35] text-[#94A3B8] hover:border-[#334155]"
              }`}
            >
              <div className="flex items-center gap-2 text-xs font-semibold">
                <Server className="w-4 h-4 text-[#22C55E]" />
                <span>Minecraft (Java Edition)</span>
              </div>
              <p className="mt-1 text-[11px] text-[#64748B]">
                Vanilla, Paper, Purpur, Fabric, Forge + Java / RAM / Aikar / EULA
              </p>
            </button>

            <button
              type="button"
              onClick={() => {
                if (serverType !== "custom") { clearCore(); setPreparedPack(null); setPortholeAuto(false); setAcceptEula(false); }
                setServerType("custom");
                setStopCommand("stop");
              }}
              className={`p-3 rounded-[4px] border text-left transition-colors ${
                serverType === "custom"
                  ? "bg-[#171C24] border-[#38BDF8]/70 text-[#F8FAFC]"
                  : "bg-[#090B0E] border-[#222A35] text-[#94A3B8] hover:border-[#334155]"
              }`}
            >
              <div className="flex items-center gap-2 text-xs font-semibold">
                <Terminal className="w-4 h-4 text-[#38BDF8]" />
                <span>Custom (.exe / .bat / скрипт)</span>
              </div>
              <p className="mt-1 text-[11px] text-[#64748B]">
                Игровые серверы и скрипты, удерживающие процесс на переднем плане. Отдельно запущенные/отсоединённые процессы не поддерживаются.
              </p>
            </button>
          </div>

          {serverType === "minecraft" && (
            <div className="rounded border border-[#222A35] bg-[#090B0E] p-3 space-y-2">
              <div className="text-[11px] font-medium text-[#94A3B8]">Способ подготовки сервера</div>
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
                <button type="button" onClick={() => setPicker("core")} disabled={submitting || !!coreMetadata} className="px-3 py-2 border border-[#38BDF8]/60 rounded bg-[#0C4A6E]/40 text-xs text-[#E2E8F0] disabled:opacity-40 flex gap-2 items-center"><Plus className="w-4 h-4 text-[#38BDF8]" />{preparedPack ? "Установить точное ядро сборки" : "Скачать ядро"}</button>
                <button type="button" onClick={() => setPicker("pack")} disabled={submitting || !!preparedPack || !!coreMetadata} className="px-3 py-2 border border-[#22C55E]/60 rounded bg-[#14532D]/40 text-xs text-[#E2E8F0] disabled:opacity-40 flex gap-2 items-center"><LibraryBig className="w-4 h-4 text-[#22C55E]" />Сборка с модами</button>
                <button type="button" onClick={() => setPicker("import")} disabled={submitting || !!preparedPack || !!coreMetadata} className="px-3 py-2 border border-[#334155] rounded bg-[#171C24] text-xs text-[#E2E8F0] disabled:opacity-40 flex gap-2 items-center"><FolderSearch className="w-4 h-4 text-[#38BDF8]" />Импорт папки</button>
              </div>
              <p className="text-[11px] text-[#64748B]">Выберите тип ядра → версию Minecraft → точную сборку; либо модпак и его совместимое ядро. Уже готовый сервер можно выбрать вручную ниже.</p>
              {preparedPack && <div className="text-[11px] text-[#86EFAC] break-words">{preparedPack.name} • Minecraft {preparedPack.minecraftVersion} • {preparedPack.loader} {preparedPack.loaderVersion ?? ""} • {preparedPack.filesInstalled} файлов</div>}
              {coreMetadata && <div className="text-[11px] text-[#86EFAC] break-words flex items-center gap-1"><CheckCircle2 className="w-3.5 h-3.5 shrink-0" />{coreMetadata.provider} {coreMetadata.minecraftVersion} • {coreMetadata.buildId} {coreMetadata.minimumJava ? `• Java ${coreMetadata.minimumJava}` : ""}</div>}
              {(preparedPack || coreMetadata || launchMode === "forgeArgs") && <button type="button" className="text-xs text-[#38BDF8] hover:underline" onClick={() => { clearCore(); setPreparedPack(null); setAcceptEula(false); }}>Снять выбор (файлы останутся в выбранной папке)</button>}
            </div>
          )}

          <ProfileTemplatePicker servers={servers} disabled={submitting || !!coreMetadata || !!preparedPack || launchMode === "forgeArgs"} onApply={applyTemplate}/>

          {/* Name & Port */}
          <div className="grid grid-cols-12 gap-3">
            <div className="col-span-8">
              <label className="block text-[11px] font-medium text-[#94A3B8] mb-1">
                Название профиля
              </label>
              <input
                type="text"
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={
                  serverType === "minecraft"
                    ? "Survival Paper 1.21"
                    : "Dedicated Game Server"
                }
                className="w-full h-9 px-3 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs text-[#F8FAFC]"
              />
            </div>
            <div className="col-span-4">
              <label className="block text-[11px] font-medium text-[#94A3B8] mb-1">
                Порт (TCP)
              </label>
              <input
                type="number"
                min={1}
                max={65535}
                value={port}
                onChange={(e) => setPort(Number(e.target.value))}
                className="w-full h-9 px-3 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#F8FAFC]"
              />
            </div>
          </div>

          {/* Executable & Working Dir */}
          <div className="space-y-3">
            <div>
              <label className="block text-[11px] font-medium text-[#94A3B8] mb-1">
                {serverType === "minecraft"
                  ? (launchMode === "forgeArgs" ? "Управляемое ядро Forge/NeoForge" : "Ядро сервера (server.jar)")
                  : "Исполняемый файл / скрипт (.exe / .bat / .cmd / .ps1)"}
              </label>
              <div className="flex gap-2">
                <input
                  type="text"
                  value={executablePath}
                  readOnly={!!preparedPack || !!coreMetadata || launchMode === "forgeArgs"}
                  onChange={(e) => setManualExecutable(e.target.value)}
                  placeholder={
                    serverType === "minecraft"
                      ? "E:\\Servers\\Survival\\paper.jar"
                      : "E:\\Servers\\Custom\\start.bat"
                  }
                  className="flex-1 h-9 px-3 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#E2E8F0]"
                />
                <button
                  type="button"
                  onClick={() => void handleBrowseExecutable()}
                  disabled={!!preparedPack || !!coreMetadata || launchMode === "forgeArgs"}
                  className="disabled:opacity-40 h-9 px-3 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] text-xs text-[#CBD5E1] flex items-center gap-1.5 shrink-0"
                >
                  <FolderSearch className="w-3.5 h-3.5 text-[#38BDF8]" />
                  <span>Обзор</span>
                </button>
              </div>
            </div>

            <div>
              <label className="block text-[11px] font-medium text-[#94A3B8] mb-1">
                Рабочая директория (Working Directory)
              </label>
              <div className="flex gap-2">
                <input
                  type="text"
                  value={workingDir}
                  readOnly={!!preparedPack || !!coreMetadata || launchMode === "forgeArgs"}
                  onChange={(e) => changeWorkingDir(e.target.value)}
                  placeholder="E:\\Servers\\Survival"
                  className="flex-1 h-9 px-3 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#E2E8F0]"
                />
                <button
                  type="button"
                  onClick={() => void handleBrowseWorkingDir()}
                  disabled={!!preparedPack || !!coreMetadata || launchMode === "forgeArgs"}
                  className="disabled:opacity-40 h-9 px-3 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] text-xs text-[#CBD5E1] flex items-center gap-1.5 shrink-0"
                >
                  <FolderSearch className="w-3.5 h-3.5 text-[#38BDF8]" />
                  <span>Папка</span>
                </button>
              </div>
            </div>
          </div>

          {serverType === "minecraft" ? (
            <>
              {/* Java selector */}
              <div>
                <div className="flex items-center justify-between mb-1">
                  <label className="text-[11px] font-medium text-[#94A3B8]">
                    Версия Java (java.exe)
                  </label>
                  <button
                    type="button"
                    onClick={() => void scanJava()}
                    className="text-[11px] text-[#38BDF8] hover:underline flex items-center gap-1"
                  >
                    <RefreshCw
                      className={`w-3 h-3 ${scanningJava ? "animate-spin" : ""}`}
                    />
                    <span>Найти в системе</span>
                  </button>
                </div>

                {requiredJava && <div className={`mb-2 p-2 rounded border text-[11px] ${javaMismatch ? "border-[#F59E0B]/50 text-[#FCD34D]" : "border-[#222A35] text-[#94A3B8]"}`}>Для выбранного ядра требуется Java {requiredJava}. {javaMismatch && <>Сейчас выбрана {selectedJava?.version}. {matchingJava && <button type="button" className="text-[#38BDF8] underline ml-1" onClick={() => setJavaPath(matchingJava.path)}>Выбрать Java {requiredJava}</button>}</>}{!selectedJava && " Если версия неизвестна, перед запуском будет проверена Java."}</div>}
                {javaList.length > 0 && (
                  <select
                    value={javaList.some((j) => j.path === javaPath) ? javaPath : ""}
                    onChange={(e) => {
                      if (e.target.value) setJavaPath(e.target.value);
                    }}
                    className="w-full h-9 px-2.5 mb-2 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#E2E8F0]"
                  >
                    <option value="">-- Выберите найденную Java или укажите путь ниже --</option>
                    {javaList.map((j) => (
                      <option key={j.path} value={j.path}>
                        Java {j.version} ({j.vendor}) — {j.path}
                      </option>
                    ))}
                  </select>
                )}

                <div className="flex gap-2">
                  <input
                    type="text"
                    value={javaPath}
                    onChange={(e) => setJavaPath(e.target.value)}
                    placeholder="По умолчанию: java из PATH или путь к java.exe"
                    className="flex-1 h-9 px-3 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#E2E8F0]"
                  />
                  <button
                    type="button"
                    onClick={() => void handleBrowseJava()}
                    className="h-9 px-3 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] text-xs text-[#CBD5E1] shrink-0"
                  >
                    Выбрать .exe
                  </button>
                </div>
              </div>

              {/* RAM sliders */}
              <div className="p-3 rounded-[4px] bg-[#090B0E] border border-[#222A35] space-y-3">
                <div className="flex items-center justify-between text-xs">
                  <span className="text-[#94A3B8]">Выделенная память JVM</span>
                  <span className="mono-metric text-[#22C55E] font-medium">
                    -Xms {xmsMb} MB / -Xmx {xmxMb} MB ({(xmxMb / 1024).toFixed(1)} GB)
                  </span>
                </div>

                <div className="grid grid-cols-2 gap-4">
                  <div>
                    <div className="flex justify-between text-[11px] text-[#64748B] mb-1 mono-metric">
                      <span>Начальная (-Xms)</span>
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
                    <div className="flex justify-between text-[11px] text-[#64748B] mb-1 mono-metric">
                      <span>Максимум (-Xmx)</span>
                      <span>{xmxMb} MB</span>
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
              </div>

              {/* Aikar & EULA */}
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <label className="p-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] flex items-start gap-2.5 cursor-pointer select-none">
                  <input
                    type="checkbox"
                    checked={useAikarFlags}
                    onChange={(e) => setUseAikarFlags(e.target.checked)}
                    className="mt-0.5 w-4 h-4 accent-[#38BDF8]"
                  />
                  <div>
                    <div className="text-xs font-medium text-[#E2E8F0]">
                      Флаги оптимизации Aikar
                    </div>
                    <div className="text-[11px] text-[#64748B]">
                      Рекомендуемые G1GC-флаги для стабильного TPS
                    </div>
                  </div>
                </label>

                <label className="p-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] flex items-start gap-2.5 cursor-pointer select-none">
                  <input
                    type="checkbox"
                    checked={eulaDetected === true || acceptEula}
                    disabled={eulaDetected === true}
                    onChange={(e) => setAcceptEula(e.target.checked)}
                    className="mt-0.5 w-4 h-4 accent-[#22C55E]"
                  />
                  <div>
                    <div className="text-xs font-medium text-[#E2E8F0] flex items-center gap-1.5">
                      <span>Я принимаю Minecraft EULA</span>
                      {eulaDetected === true && (
                        <CheckCircle2 className="w-3.5 h-3.5 text-[#22C55E]" />
                      )}
                    </div>
                    <div className="text-[11px] text-[#64748B]">
                      {eulaDetected === true
                        ? "Файл eula.txt уже содержит eula=true"
                        : "Прочитайте https://aka.ms/MinecraftEULA. Только после вашего подтверждения запишется eula=true."}
                    </div>
                  </div>
                </label>
              </div>
              <div className="p-3 rounded border border-[#222A35] bg-[#090B0E] space-y-2">
                <label className="flex gap-2 items-start text-xs text-[#E2E8F0] cursor-pointer">
                  <input type="checkbox" checked={portholeAuto} onChange={e => setPortholeAuto(e.target.checked)} className="accent-[#22C55E] mt-0.5" />
                  <span><span className="font-medium">Porthole: открывать приватную сессию при запуске</span><br/><span className="text-[11px] text-[#94A3B8]">По вашему явному выбору после готовности сервера будет создан приватный туннель к проверенному локальному порту. Сессия закрывается при остановке. Публичный доступ и проброс порта не включаются.</span></span>
                </label>
                {portholeAuto && <><div className="flex gap-2"><input value={portholePath} onChange={e => setPortholePath(e.target.value)} placeholder="Путь к standalone Porthole.exe" className="flex-1 h-8 px-2.5 bg-[#11151B] border border-[#222A35] text-xs rounded text-[#E2E8F0]"/><button type="button" onClick={async () => { const selected = await openDialog({directory:false,multiple:false,filters:[{name:"Porthole",extensions:["exe"]}]}); if(typeof selected === "string") setPortholePath(selected); }} className="px-3 rounded border border-[#222A35] text-xs">Выбрать</button></div><p className="text-[11px] text-[#64748B]">{portholeHint ?? "Проверяем наличие совместимого Porthole..."}</p></>}
              </div>
            </>
          ) : (
            <div className="grid grid-cols-2 gap-3">
              <div>
                <label className="block text-[11px] font-medium text-[#94A3B8] mb-1">
                  Аргументы запуска
                </label>
                <input
                  type="text"
                  value={extraArgs}
                  onChange={(e) => setExtraArgs(e.target.value)}
                  placeholder="--port 7777 --dedicated"
                  className="w-full h-9 px-3 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#E2E8F0]"
                />
              </div>
              <div>
                <label className="block text-[11px] font-medium text-[#94A3B8] mb-1">
                  Команда мягкой остановки (stdin)
                </label>
                <input
                  type="text"
                  value={stopCommand}
                  onChange={(e) => setStopCommand(e.target.value)}
                  placeholder="stop"
                  className="w-full h-9 px-3 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#E2E8F0]"
                />
              </div>
            </div>
          )}

          {error && (
            <div className="p-2.5 rounded-[4px] bg-[#EF4444]/10 border border-[#EF4444]/40 text-xs text-[#FCA5A5]">
              {error}
            </div>
          )}

          <div className="pt-2 border-t border-[#222A35] flex items-center justify-end gap-2">
            <button
              type="button"
              onClick={onClose}
              className="h-9 px-4 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] text-xs text-[#CBD5E1]"
            >
              Отмена
            </button>
            <button
              type="submit"
              disabled={submitting}
              className="h-9 px-4 rounded-[4px] bg-[#0C4A6E]/70 hover:bg-[#0C4A6E] disabled:opacity-50 border border-[#38BDF8]/60 text-xs font-medium text-[#F8FAFC]"
            >
              {submitting ? "Создание..." : "Создать профиль"}
            </button>
          </div>
        </form>
      </div>
    </div>
    {picker === "core" && <CorePicker workingDir={workingDir} javaPath={javaPath} javaList={javaList} initialMinecraftVersion={preparedPack?.minecraftVersion} initialProvider={preparedPack?.loader as CoreProvider | undefined} initialLoaderVersion={preparedPack?.loaderVersion ?? undefined} onInstalled={selectCore} onClose={() => setPicker(null)} />}
    {picker === "import" && <ImportServerModal workingDir={workingDir} onUse={useImported} onClose={() => setPicker(null)}/>}
    {picker === "pack" && <ModpackCatalog preferredName={name} javaPath={javaPath} javaList={javaList} onPrepared={preparePack} onClose={() => setPicker(null)} />}
    </>
  );
};
