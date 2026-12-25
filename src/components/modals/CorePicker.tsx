import { useEffect, useRef, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { CheckCircle2, Download, FolderSearch, RefreshCw, X } from "lucide-react";
import { coreApi, type CoreBuild, type CoreProgress, type CoreProvider, type CoreVersion, type InstalledCore } from "../../lib/coreCatalog";
import type { JavaInstallation } from "../../types/server";

interface CorePickerProps {
  workingDir: string;
  javaPath: string;
  javaList: JavaInstallation[];
  initialMinecraftVersion?: string;
  initialProvider?: CoreProvider;
  initialLoaderVersion?: string;
  onInstalled: (core: InstalledCore, selectedJavaPath?: string, selectedWorkingDir?: string) => void;
  onClose: () => void;
}
const providers: { id: CoreProvider; name: string; detail: string }[] = [
  { id: "vanilla", name: "Vanilla", detail: "Официальное ядро Mojang" },
  { id: "paper", name: "Paper", detail: "Оптимизация и плагины" },
  { id: "purpur", name: "Purpur", detail: "Paper с доп. настройками" },
  { id: "fabric", name: "Fabric", detail: "Моды Fabric" },
  { id: "forge", name: "Forge", detail: "Моды Forge • installer" },
  { id: "neoforge", name: "NeoForge", detail: "Моды NeoForge • installer" },
];
const field = "w-full bg-[#0F1318] border border-[#293340] rounded px-2.5 py-2 text-sm text-[#E2E8F0] disabled:opacity-50";
const button = "px-3 py-2 text-xs rounded border disabled:opacity-45 disabled:cursor-not-allowed";
const primary = button + " border-[#38BDF8] bg-[#0C4A6E] hover:bg-[#075985] text-[#E0F2FE]";
const secondary = button + " border-[#293340] bg-[#171C24] text-[#CBD5E1] hover:border-[#64748B]";
const small = "text-[11px] leading-relaxed text-[#94A3B8]";
const labelClass = "block mb-1 text-[11px] uppercase tracking-wide text-[#94A3B8]";
function operationId(): string {
  const b = crypto.getRandomValues(new Uint8Array(16));
  b[6] = (b[6] & 15) | 64;
  b[8] = (b[8] & 63) | 128;
  const s = Array.from(b, n => n.toString(16).padStart(2, "0")).join("");
  return [s.slice(0, 8), s.slice(8, 12), s.slice(12, 16), s.slice(16, 20), s.slice(20)].join("-");
}
const parseJavaMajor = (version: string): number | null => {
  const match = version.match(/^(?:1\.)?(\d+)/);
  return match ? Number(match[1]) : null;
};
const formattedBytes = (n: number) => (n / 1048576).toFixed(1) + " МБ";
const phaseLabel: Record<string, string> = {
  resolving: "Получение метаданных выбранной версии",
  downloading: "Скачивание",
  verifying: "Проверка контрольной суммы и файла",
  installing: "Установка загрузчика",
  publishing: "Сохранение файлов",
  completed: "Завершено",
  complete: "Завершено",
  cancelled: "Отменено",
  failed: "Ошибка",
};
const verificationLabel: Record<string, string> = {
  "publisher-sha1": "SHA-1 Mojang совпал",
  "publisher-sha256": "SHA-256 PaperMC совпал",
  "publisher-md5-legacy": "MD5 Purpur совпал (устаревшая проверка целостности)",
  "https-jar-structure-local-sha256": "HTTPS, структура JAR и локальный SHA-256; Fabric не публикует отдельную контрольную сумму launcher",
};

export function CorePicker({
  workingDir, javaPath, javaList, initialMinecraftVersion, initialProvider, initialLoaderVersion,
  onInstalled, onClose,
}: CorePickerProps) {
  const [provider, setProvider] = useState<CoreProvider>(initialProvider ?? "vanilla");
  const [targetDir, setTargetDir] = useState(workingDir);
  const [versions, setVersions] = useState<CoreVersion[]>([]);
  const [version, setVersion] = useState("");
  const [builds, setBuilds] = useState<CoreBuild[]>([]);
  const [buildId, setBuildId] = useState("");
  const [paperContact, setPaperContact] = useState("");
  const [confirmedContact, setConfirmedContact] = useState<string | null>(null);
  const [acceptsEula, setAcceptsEula] = useState(false);
  const [acceptsInstaller, setAcceptsInstaller] = useState(false);
  const [acceptsUnknownJava, setAcceptsUnknownJava] = useState(false);
  const [requiredJava, setRequiredJava] = useState<number | null>(null);
  const [loadingRequirement, setLoadingRequirement] = useState(false);
  const [requirementError, setRequirementError] = useState<string | null>(null);
  const [localJavaMajor, setLocalJavaMajor] = useState<number | null>(null);
  const [loadingLocalJava, setLoadingLocalJava] = useState(false);
  const [localJavaError, setLocalJavaError] = useState<string | null>(null);
  const [installerJava, setInstallerJava] = useState(javaPath ?? "");
  const [loadingVersions, setLoadingVersions] = useState(false);
  const [loadingBuilds, setLoadingBuilds] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [active, setActive] = useState<string | null>(null);
  const [cancelling, setCancelling] = useState(false);
  const [progress, setProgress] = useState<CoreProgress | null>(null);
  const [installed, setInstalled] = useState<InstalledCore | null>(null);
  const versionSequence = useRef(0);
  const buildSequence = useRef(0);
  const requirementSequence = useRef(0);
  const javaStatusSequence = useRef(0);
  const javaTouched = useRef(false);
  const activeRef = useRef<string | null>(null);
  const loadedProvider = useRef<CoreProvider>(provider);
  const isForge = provider === "forge" || provider === "neoforge";
  const fixedPack = !!initialProvider && !!initialMinecraftVersion;
  const fixedLoader = fixedPack && !!initialLoaderVersion;
  const matchesPack = !fixedPack || (provider === initialProvider && version === initialMinecraftVersion && (!fixedLoader || buildId === initialLoaderVersion));

  async function loadVersions(p: CoreProvider, contact: string | null = null) {
    const sequence = ++versionSequence.current;
    ++buildSequence.current;
    loadedProvider.current = p;
    setLoadingBuilds(false);
    setVersions([]);
    setVersion("");
    setBuilds([]);
    setBuildId("");
    setError(null);
    setNotice(null);
    setLoadingVersions(true);
    try {
      const result = await coreApi.versions(p, contact);
      if (sequence !== versionSequence.current) return;
      setVersions(result);
      if (initialMinecraftVersion && p === (initialProvider ?? "vanilla")) {
        const exact = result.find(v => v.minecraftVersion === initialMinecraftVersion);
        if (exact) setVersion(exact.minecraftVersion);
        else setNotice("Нужная сборке версия " + initialMinecraftVersion + " не найдена в каталоге. Версия не заменена автоматически.");
      } else {
        setVersion(result[0]?.minecraftVersion ?? "");
      }
      if (!result.length) setNotice("Поставщик не вернул доступных релизов.");
    } catch (e) {
      if (sequence === versionSequence.current) setError(String(e));
    } finally {
      if (sequence === versionSequence.current) setLoadingVersions(false);
    }
  }

  useEffect(() => {
    loadedProvider.current = provider;
    setConfirmedContact(null);
    setAcceptsEula(false);
    setAcceptsInstaller(false);
    setAcceptsUnknownJava(false);
    setInstalled(null);
    setProgress(null);
    setError(null);
    setNotice(null);
    setVersions([]);
    setVersion("");
    setBuilds([]);
    setBuildId("");
    setLoadingBuilds(false);
    if (provider === "paper") {
      ++versionSequence.current;
      ++buildSequence.current;
      setLoadingVersions(false);
    } else {
      void loadVersions(provider);
    }
    return () => { ++versionSequence.current; ++buildSequence.current; };
  }, [provider]);

  useEffect(() => {
    if (!version || loadedProvider.current !== provider || (provider === "paper" && !confirmedContact)) return;
    const seq = ++buildSequence.current;
    setBuilds([]);
    setBuildId("");
    setLoadingBuilds(true);
    setError(null);
    const isExact = provider === initialProvider && version === initialMinecraftVersion && !!initialLoaderVersion;
    if (!isExact) setNotice(null);
    void coreApi.builds(provider, version, provider === "paper" ? confirmedContact : null).then(result => {
      if (seq !== buildSequence.current) return;
      setBuilds(result);
      if (isExact) {
        const exact = result.find(b => b.id === initialLoaderVersion);
        if (exact) setBuildId(exact.id);
        else setNotice("Нужный загрузчик " + initialLoaderVersion + " не найден. Автоматическая замена не выполнена.");
      } else {
        setBuildId(result.find(b => b.stable)?.id ?? "");
      }
      if (!result.length) setNotice("Нет доступной серверной сборки для Minecraft " + version + ".");
    }).catch(e => {
      if (seq === buildSequence.current) setError(String(e));
    }).finally(() => {
      if (seq === buildSequence.current) setLoadingBuilds(false);
    });
    return () => { ++buildSequence.current; };
  }, [provider, version, confirmedContact, initialProvider, initialMinecraftVersion, initialLoaderVersion]);


  useEffect(() => {
    const seq = ++requirementSequence.current;
    setRequiredJava(null);
    setRequirementError(null);
    setAcceptsUnknownJava(false);
    if (!version) { setLoadingRequirement(false); return; }
    setLoadingRequirement(true);
    void coreApi.requirements(provider, version).then(required => {
      if (seq !== requirementSequence.current) return;
      setRequiredJava(required);
      if (required != null && !javaTouched.current && !javaPath) {
        const match = javaList.find(j => parseJavaMajor(j.version) === required);
        if (match) setInstallerJava(match.path);
      }
    }).catch(e => {
      if (seq === requirementSequence.current) setRequirementError(String(e));
    }).finally(() => {
      if (seq === requirementSequence.current) setLoadingRequirement(false);
    });
    return () => { ++requirementSequence.current; };
  }, [provider, version]);

  useEffect(() => {
    const seq = ++javaStatusSequence.current;
    setLocalJavaMajor(null);
    setLocalJavaError(null);
    setAcceptsUnknownJava(false);
    setLoadingLocalJava(true);
    void coreApi.javaStatus(installerJava.trim() || null).then(actual => {
      if (seq === javaStatusSequence.current) setLocalJavaMajor(actual);
    }).catch(e => {
      if (seq === javaStatusSequence.current) setLocalJavaError(String(e));
    }).finally(() => {
      if (seq === javaStatusSequence.current) setLoadingLocalJava(false);
    });
    return () => { ++javaStatusSequence.current; };
  }, [installerJava]);

  function updateContact(value: string) {
    ++versionSequence.current;
    ++buildSequence.current;
    setPaperContact(value);
    setConfirmedContact(null);
    setVersions([]); setVersion(""); setBuilds([]); setBuildId("");
    setLoadingVersions(false); setLoadingBuilds(false);
    setError(null); setNotice(null);
  }

  async function download() {
    if (activeRef.current || !version || !buildId || !targetDir.trim() || !acceptsEula || !matchesPack || !javaReady || (isForge && !acceptsInstaller)) return;
    const id = operationId();
    activeRef.current = id;
    setActive(id);
    setCancelling(false);
    setError(null);
    setNotice(null);
    setProgress(null);
    setInstalled(null);
    let unlisten: (() => void) | null = null;
    try {
      unlisten = await coreApi.onProgress(p => {
        if (p.operationId === id && activeRef.current === id) setProgress(p);
      });
      const result = await coreApi.download({
        provider, minecraftVersion: version, buildId, workingDir: targetDir.trim(), operationId: id,
        paperContact: provider === "paper" ? confirmedContact : null,
        acceptsEula, javaPath: installerJava.trim() || null,
        acceptsUnknownJava,
        acceptsInstallerExecution: isForge && acceptsInstaller,
      });
      setInstalled(result);
      setProgress({
        operationId: id, stage: "completed", downloadedBytes: result.downloadedBytes,
        totalBytes: result.downloadedBytes,
      });
    } catch (e) {
      setError(String(e));
    } finally {
      unlisten?.();
      activeRef.current = null;
      setActive(null);
      setCancelling(false);
    }
  }
  async function cancelDownload() {
    if (!active || cancelling) return;
    setCancelling(true);
    try {
      await coreApi.cancel(active);
    } catch (e) {
      setCancelling(false);
      setError(String(e));
    }
  }
  const busy = !!active;
  const percent = progress?.totalBytes && progress.totalBytes > 0
    ? Math.max(0, Math.min(100, Math.round(progress.downloadedBytes / progress.totalBytes * 100)))
    : null;
  const selectedBuild = builds.find(b => b.id === buildId);

  const shownJava = javaList.find(j => j.path === installerJava);
  const selectedMajor = localJavaMajor ?? (shownJava ? parseJavaMajor(shownJava.version) : null);
  const javaWrong = requiredJava != null && selectedMajor != null && requiredJava !== selectedMajor;
  const javaUnknown = requiredJava == null || localJavaMajor == null;
  const javaReady = !loadingRequirement && !loadingLocalJava && !javaWrong && (!javaUnknown || acceptsUnknownJava);

  const canDownload = !!targetDir.trim() && !!version && !!selectedBuild && acceptsEula &&
    (!isForge || acceptsInstaller) && matchesPack && javaReady && !busy && !loadingVersions && !loadingBuilds;
  async function browseTargetDir() {
    try {
      const folder = await openDialog({ directory: true, multiple: false, title: "Выберите новую рабочую папку сервера" });
      if (typeof folder === "string") setTargetDir(folder);
    } catch (e) { setError(String(e)); }
  }
  function refresh() {
    if (provider === "paper") {
      const contact = paperContact.trim();
      if (!contact) return;
      setConfirmedContact(contact);
      void loadVersions(provider, contact);
    } else { void loadVersions(provider); }
  }
  const needsJava = installed?.minimumJava ?? requiredJava;
  const javaMismatch = needsJava !== null && selectedMajor !== null && selectedMajor !== needsJava;


  return (
    <div role="dialog" aria-modal="true" aria-labelledby="core-picker-title" className="fixed inset-0 z-[70] bg-black/80 flex items-center justify-center p-4">
      <section className="w-full max-w-[670px] max-h-[92vh] border border-[#293340] rounded bg-[#11151B] shadow-xl flex flex-col overflow-hidden">
        <header className="flex items-center justify-between p-3 border-b border-[#293340] bg-[#171C24]">
          <div>
            <h2 id="core-picker-title" className="font-semibold text-sm text-[#F8FAFC]">Добавить серверное ядро</h2>
            <p className={small}>Выберите официальный поставщик и конкретную версию.</p>
          </div>
          <button type="button" className={secondary} aria-label="Закрыть каталог" onClick={onClose} disabled={busy}>
            <X className="w-4 h-4" />
          </button>
        </header>
        <div className="p-4 overflow-y-auto min-h-0 space-y-4">

          {!installed && (
            <>
              <div>
                <div className={labelClass}>Тип ядра</div>
                {fixedPack && <p className={small + " mb-2"}>Тип, версия Minecraft и версия загрузчика заданы выбранным модпаком. Несовместимое ядро не будет загружено.</p>}
                <div className="grid gap-2 grid-cols-2 sm:grid-cols-3">
                  {providers.map(item => (
                    <button key={item.id} type="button" aria-pressed={provider === item.id} disabled={busy || (fixedPack && provider !== item.id)}
                      onClick={() => setProvider(item.id)}
                      className={"rounded border p-2.5 text-left disabled:opacity-50 " + (provider === item.id
                        ? "border-[#38BDF8] bg-[#0C2F44]" : "border-[#293340] bg-[#171C24] hover:border-[#64748B]")}>
                      <div className="font-semibold text-sm text-[#E2E8F0]">{item.name}</div>
                      <div className={small}>{item.detail}</div>
                    </button>
                  ))}
                </div>
              </div>

              {provider === "paper" && (
                <div className="border border-[#293340] rounded p-3 space-y-2 bg-[#171C24]">
                  <label htmlFor="paper-contact" className="text-xs text-[#CBD5E1] font-medium">Публичный HTTPS-адрес проекта</label>
                  <input id="paper-contact" type="url" className={field} disabled={busy} value={paperContact}
                    onChange={e => updateContact(e.target.value)} placeholder="https://... (публичный сайт проекта)" />
                  <p className={small}>PaperMC Fill требует идентифицируемый User-Agent с настоящим контактом разработчика. Введённый публичный адрес будет передан только PaperMC. Не указывайте личную почту, токен или приватную ссылку.</p>
                  <button type="button" className={secondary} onClick={refresh} disabled={!paperContact.trim() || loadingVersions || busy}>Получить каталог Paper</button>
                </div>
              )}
              {provider === "fabric" && (
                <p className={small}>Официальный launcher Fabric Loader 0.12.0 и новее. Для него опубликован HTTPS-адрес, но отдельная контрольная сумма launcher не предоставляется; ServerDock проверяет структуру JAR и рассчитывает локальный SHA-256. Fabric загружает зависимости при первом запуске.</p>
              )}
              {provider === "purpur" && <p className={small}>Purpur публикует MD5 как проверку целостности. Дополнительно рассчитывается локальный SHA-256; MD5 не является цифровой подписью.</p>}

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <label className="block">
                  <span className={labelClass}>Minecraft</span>
                  <select value={version} disabled={busy || fixedPack || loadingVersions || !versions.length} className={field}
                    onChange={e => { setVersion(e.target.value); setBuildId(""); }}>
                    <option value="">{loadingVersions ? "Загрузка списка..." : "Выбрать версию"}</option>
                    {versions.map(v => <option key={v.minecraftVersion} value={v.minecraftVersion}>{v.minecraftVersion}</option>)}
                  </select>
                </label>
                <label className="block">
                  <span className={labelClass}>{provider === "vanilla" ? "Серверный JAR" : "Сборка / загрузчик"}</span>
                  <select value={buildId} disabled={busy || fixedLoader || loadingBuilds || !builds.length} className={field}
                    onChange={e => setBuildId(e.target.value)}>
                    <option value="">{loadingBuilds ? "Загрузка сборок..." : "Выбрать сборку"}</option>
                    {builds.map(b => <option key={b.id} value={b.id}>{b.label}</option>)}
                  </select>
                </label>
              </div>
              <button type="button" className={secondary + " inline-flex items-center gap-1.5"} onClick={refresh}
                disabled={busy || loadingVersions || (provider === "paper" && !paperContact.trim())}>
                <RefreshCw className={"w-3.5 h-3.5" + (loadingVersions ? " animate-spin" : "")} /> Обновить каталог
              </button>
              {selectedBuild && !selectedBuild.stable && <p className="text-xs text-amber-400">Вы выбрали нестабильную сборку; используйте её только если она нужна вашему модпаку.</p>}

              <div className="rounded border border-[#293340] p-2.5 bg-[#0F1318] space-y-2">
                <label htmlFor="core-target-dir" className={labelClass}>Папка сервера</label>
                <div className="flex items-center gap-2">
                  <input id="core-target-dir" className={field + " min-w-0"} value={targetDir} readOnly={fixedPack} disabled={busy}
                    onChange={e => setTargetDir(e.target.value)} placeholder="Выберите новую пустую папку" />
                  <button type="button" className={secondary + " shrink-0"} disabled={busy || fixedPack}
                    onClick={() => void browseTargetDir()} aria-label="Выбрать рабочую папку"><FolderSearch className="w-4 h-4" /></button>
                </div>
                <p className={small}>{fixedPack ? "Ядро будет добавлено в подготовленную папку модпака." : "Для нового сервера выберите существующую пустую папку. Для имеющегося мира используйте импорт."} Ядро не запускается автоматически.</p>
              </div>



              <div className="bg-[#171C24] rounded border border-[#293340] p-3 space-y-2">
                <label className="block">
                  <span className={labelClass}>Java для ядра</span>
                  <select className={field} value={installerJava} disabled={busy} onChange={e => {
                    javaTouched.current = true; setInstallerJava(e.target.value); setAcceptsUnknownJava(false);
                  }}>
                    <option value="">Java из PATH (версия не подтверждена каталогом)</option>
                    {installerJava && !javaList.some(j => j.path === installerJava) && <option value={installerJava}>{installerJava}</option>}
                    {javaList.map(j => <option key={j.path} value={j.path}>Java {j.version} ({j.vendor}) — {j.path}</option>)}
                  </select>
                </label>
                <p className={small}>{loadingRequirement ? "Уточняем требуемую версию Java…" : requiredJava != null ? "Для выбранной версии ядра нужна Java " + requiredJava + "." : "Не удалось подтвердить точную версию Java для ядра."}</p>
                {requirementError && <p className={small}>{requirementError}</p>}
                {loadingLocalJava && <p className={small}>Проверяем локальные метаданные Java…</p>}
                {localJavaError && <p className={small}>{localJavaError}</p>}
                {javaWrong && <p role="alert" className="text-xs text-red-300">Выбрана Java {selectedMajor}, но для этой версии нужна Java {requiredJava}. Выберите совпадающую Java перед загрузкой.</p>}
                {!loadingRequirement && !loadingLocalJava && !javaWrong && requiredJava != null && localJavaMajor === requiredJava && <p className="text-xs text-emerald-300">Выбранная Java совпадает с требуемой версией.</p>}
                {!!version && !loadingRequirement && !loadingLocalJava && !javaWrong && javaUnknown && (
                  <label className="flex items-start gap-2 text-xs text-[#CBD5E1]">
                    <input id="core-accept-unknown" type="checkbox" className="mt-0.5 accent-[#38BDF8]" checked={acceptsUnknownJava}
                      disabled={busy} onChange={e => setAcceptsUnknownJava(e.target.checked)} />
                    <span>Совместимость Java пока не подтверждена. Подготовить файлы сейчас; перед запуском (или запуском installer) совместимость будет проверена, если требование известно.</span>
                  </label>
                )}
              </div>

              <div className="bg-[#171C24] rounded border border-[#293340] p-3 space-y-2.5">
                <label className="flex gap-2 text-xs text-[#CBD5E1] items-start">
                  <input id="core-accept-eula" type="checkbox" className="mt-0.5 accent-[#38BDF8]" checked={acceptsEula}
                    disabled={busy} onChange={e => setAcceptsEula(e.target.checked)} />
                  <span>Я ознакомился с <a className="underline text-[#7DD3FC]" href="https://www.minecraft.net/en-us/eula" target="_blank" rel="noopener noreferrer">Minecraft EULA</a> и <a className="underline text-[#7DD3FC]" href="https://privacy.microsoft.com/privacystatement" target="_blank" rel="noopener noreferrer">политикой конфиденциальности</a> и согласен с условиями загрузки. Файл eula.txt здесь не создаётся.</span>
                </label>
                {isForge && (
                  <div className="border-t border-[#293340] pt-3 space-y-2">

                    <label className="flex gap-2 text-xs text-[#CBD5E1] items-start">
                      <input id="core-accept-installer" type="checkbox" className="accent-[#38BDF8] mt-0.5" checked={acceptsInstaller}
                        disabled={busy} onChange={e => setAcceptsInstaller(e.target.checked)} />
                      <span>Разрешаю скачать и запустить официальный Java installer выбранного Forge/NeoForge в отдельной подготовительной папке. Сам сервер и файлы запуска не будут выполняться автоматически.</span>
                    </label>
                  </div>
                )}
              </div>
            </>
          )}

          {notice && <p role="status" className="text-xs border border-amber-800 rounded bg-[#2B2112] text-amber-300 p-2.5">{notice}</p>}
          {error && <p role="alert" className="text-xs border border-red-800 rounded bg-[#2A171B] text-[#FCA5A5] p-2.5 whitespace-pre-wrap">{error}</p>}
          {progress && (
            <div className="space-y-1.5" role="status" aria-live="polite">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-[#CBD5E1]">
                <span>{phaseLabel[progress.stage] ?? progress.stage}{cancelling ? " · отмена..." : ""}</span>
                <span>{formattedBytes(progress.downloadedBytes)}{progress.totalBytes ? " / " + formattedBytes(progress.totalBytes) : ""}</span>
              </div>
              {percent !== null && <progress className="w-full h-2 accent-[#38BDF8]" value={percent} max={100} />}
            </div>
          )}
          {installed && (
            <div className="rounded border border-emerald-800 bg-[#102B25] text-[#D1FAE5] p-3 space-y-2">
              <div className="flex items-center gap-1.5 font-semibold text-sm"><CheckCircle2 className="w-4 h-4" /> Ядро подготовлено</div>
              <p className="text-xs break-all">{installed.executablePath}</p>
              <p className="text-xs">{verificationLabel[installed.verification] ?? installed.verification}</p>
              <p className="text-[11px] break-all font-mono">SHA-256: {installed.sha256}</p>
              <p className="text-xs">{needsJava ? "Требуемая или рекомендуемая Java: " + needsJava : "Версия Java не указана в каталоге."}</p>
              {javaMismatch && <p role="status" className="text-xs text-amber-300">Выбранная Java {shownJava?.version} не совпадает с указанной версией. После выбора ядра укажите совместимую Java в настройках сервера.</p>}
              <p className={small}>Файлы уже сохранены в рабочей папке. При закрытии каталога они останутся там, но сервер не будет создан или запущен.</p>
            </div>
          )}
        </div>
        <footer className="flex items-center justify-end gap-2 p-3 border-t border-[#293340] bg-[#171C24]">
          {busy ? (
            <button type="button" onClick={() => void cancelDownload()} disabled={!progress || cancelling || ["completed", "complete"].includes(progress.stage)} className={secondary}>
              {cancelling ? "Отмена..." : "Отменить загрузку"}
            </button>
          ) : (
            <button type="button" onClick={onClose} className={secondary}>Закрыть</button>
          )}
          {installed ? (
            <button type="button" className={primary}
              onClick={() => onInstalled(installed, installerJava, targetDir.trim())}>Использовать это ядро</button>
          ) : (
            <button type="button" className={primary + " flex items-center gap-1.5"} disabled={!canDownload} onClick={() => void download()}>
              <Download className="w-4 h-4" /> {isForge ? "Скачать и установить" : "Скачать ядро"}
            </button>
          )}
        </footer>
      </section>
    </div>
  );
}

