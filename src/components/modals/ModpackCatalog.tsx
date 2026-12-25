import React, { useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { AlertTriangle, ArrowLeft, ChevronRight, Download, FolderSearch, Loader2, Search, X } from "lucide-react";
import { modpackApi } from "../../lib/modpacks";
import { coreApi } from "../../lib/coreCatalog";
import type { CoreBuild, CoreProvider } from "../../lib/coreCatalog";
import type { JavaInstallation } from "../../types/server";
import type { InstalledPack, PackHit, PackInspection, PackLoader, PackProgress, PackProvider, PackSearchPage, PackSelection, PackVersion } from "../../lib/modpacks";

interface Props {
  onPrepared: (pack: InstalledPack) => void | Promise<void>;
  onClose: () => void;
  preferredName?: string;
  javaPath?: string | null;
  javaList?: JavaInstallation[];
}
const field = "w-full h-9 px-3 rounded bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs text-[#F8FAFC] disabled:opacity-50";
const btn = "px-3 py-2 rounded border border-[#222A35] bg-[#171C24] text-xs text-[#CBD5E1] hover:border-[#38BDF8] disabled:opacity-50 disabled:cursor-not-allowed";
const primary = "px-3 py-2 rounded border border-[#22C55E]/60 bg-[#22C55E]/15 text-xs font-semibold text-[#86EFAC] hover:bg-[#22C55E]/25 disabled:opacity-50 disabled:cursor-not-allowed";
const label = "block text-[11px] font-medium text-[#94A3B8] mb-1";
const names: Record<PackLoader,string> = { vanilla: "Vanilla", fabric: "Fabric", forge: "Forge", neoforge: "NeoForge", quilt: "Quilt", unknown: "Не определено" };
const safeName = (s: string) => s.replace(/[<>:"/\\|?*\x00-\x1f]/g, "-").trim().replace(/^\.+|[. ]+$/g, "").slice(0, 72) || "Minecraft-server";

export const ModpackCatalog: React.FC<Props> = ({ onPrepared, onClose, preferredName, javaPath, javaList = [] }) => {
  const [provider, setProvider] = useState<PackProvider>("modrinth");
  const [key, setKey] = useState("");
  const [query, setQuery] = useState("");
  const [gameVersion, setGameVersion] = useState("");
  const [loader, setLoader] = useState<Exclude<PackLoader,"unknown"> | "">("");
  const [page, setPage] = useState<PackSearchPage | null>(null);
  const [project, setProject] = useState<PackHit | null>(null);
  const [versions, setVersions] = useState<PackVersion[]>([]);
  const [inspection, setInspection] = useState<PackInspection | null>(null);
  const [selection, setSelection] = useState<PackSelection | null>(null);
  const [optional, setOptional] = useState<string[]>([]);
  const [coreBuild, setCoreBuild] = useState<CoreBuild | null>(null);
  const [minimumJava, setMinimumJava] = useState<number | null>(null);
  const [checkedJavaMajor, setCheckedJavaMajor] = useState<number | null>(null);
  const [javaStatusLoaded, setJavaStatusLoaded] = useState(false);
  const [requirementsLoaded, setRequirementsLoaded] = useState(false);
  const [unknownJavaConsent, setUnknownJavaConsent] = useState(false);
  const [javaChoice, setJavaChoice] = useState(javaPath || "");
  const [eula, setEula] = useState(false);
  const [installerConsent, setInstallerConsent] = useState(false);
  const providerFor = (value: PackLoader): CoreProvider | null =>
    value === "vanilla" || value === "fabric" || value === "forge" || value === "neoforge" ? value : null;
  const [parentDir, setParentDir] = useState("");
  const [folderName, setFolderName] = useState(safeName(preferredName || ""));
  const [busy, setBusy] = useState<"search" | "versions" | "inspect" | "install" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [progress, setProgress] = useState<PackProgress | null>(null);
  const [cancelRequested, setCancelRequested] = useState(false);
  const operation = useRef<string | null>(null);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    let active = true;
    let unsubscribe: (() => void) | undefined;
    let unsubscribeCore: (() => void) | undefined;
    void modpackApi.onProgress((next) => {
      if (active && next.operationId === operation.current) setProgress(next);
    }).then(unlisten => {
      if (!active) unlisten();
      else unsubscribe = unlisten;
    }).catch(() => undefined);
    void coreApi.onProgress((next) => {
      if (active && next.operationId === operation.current) {
        const mb = (n: number) => (n / 1048576).toFixed(1) + " МБ";
        const detail = next.downloadedBytes > 0 ? " · " + mb(next.downloadedBytes) + (next.totalBytes ? " / " + mb(next.totalBytes) : "") : "";
        setProgress({ operationId: next.operationId, stage:"core", completed:0,total:0,
          message:"Устанавливаю точное ядро сервера" + detail });
      }
    }).then(unlisten => { if (!active) unlisten(); else unsubscribeCore = unlisten; }).catch(() => undefined);
    return () => { mounted.current = false; active = false; unsubscribe?.(); unsubscribeCore?.(); operation.current = null; };
  }, []);
  useEffect(() => { if (!javaChoice && javaPath) setJavaChoice(javaPath); }, [javaPath, javaChoice]);
  const javaMajor = (version: string | undefined) => {
    const match=version?.match(/^(?:1\.)?(\d+)(?:[.\s_+"-]|$)/);
    return match ? Number(match[1]) : null;
  };
  useEffect(()=>{
    let active=true;setJavaStatusLoaded(false);setCheckedJavaMajor(null);setUnknownJavaConsent(false);
    if(!javaChoice){setJavaStatusLoaded(true);return;}
    void coreApi.javaStatus(javaChoice).then(major=>{if(active)setCheckedJavaMajor(major);})
      .catch(()=>undefined).finally(()=>{if(active)setJavaStatusLoaded(true);});
    return ()=>{active=false;};
  },[javaChoice]);
  const selectedJava = javaList.find(j => j.path.toLowerCase()===javaChoice.toLowerCase());
  const selectedMajor = javaMajor(selectedJava?.version);
  const javaMismatch = minimumJava!==null && ((selectedMajor!==null&&selectedMajor!==minimumJava)||(checkedJavaMajor!==null&&checkedJavaMajor!==minimumJava));
  const javaUnknown = requirementsLoaded && javaStatusLoaded && (minimumJava===null || checkedJavaMajor===null);
  const recommendedJava = minimumJava!==null ? javaList.find(j=>{const major=javaMajor(j.version);return major!==null&&major===minimumJava;}) : undefined;
  const chooseJava = (path:string) => {setJavaChoice(path);setUnknownJavaConsent(false);};
  const providerChanged = (next: PackProvider) => {
    setProvider(next); setKey(""); setPage(null); setProject(null); setVersions([]);
    setInspection(null); setSelection(null); setOptional([]); setError(null);
  };
  const filter = () => ({ provider, gameVersion: gameVersion.trim() || undefined, loader: loader || undefined, curseforgeKey: provider === "curseforge" ? key.trim() : undefined });
  const search = async (offset = 0) => {
    setError(null); setBusy("search"); setProject(null); setVersions([]); setInspection(null);
    setSelection(null);
    try { setPage(await modpackApi.search({ ...filter(), query: query.trim(), offset })); }
    catch (e) { setError(String(e)); }
    finally { setBusy(null); }
  };
  const showVersions = async (selected: PackHit) => {
    setProject(selected); setVersions([]); setInspection(null); setSelection(null); setError(null); setBusy("versions");
    if (!preferredName) setFolderName(safeName(selected.title));
    try { setVersions(await modpackApi.versions({ ...filter(), projectId: selected.id })); }
    catch (e) { setError(String(e)); }
    finally { setBusy(null); }
  };
  const inspect = async (version: PackVersion) => {
    if (!project) return;
    setError(null); setBusy("inspect"); setProgress(null); setCancelRequested(false); setInspection(null); setOptional([]); setCoreBuild(null); setMinimumJava(null); setRequirementsLoaded(false); setUnknownJavaConsent(false); setEula(false); setInstallerConsent(false);
    const next: PackSelection = { provider, projectId: project.id, versionId: version.id, curseforgeKey: provider === "curseforge" ? key.trim() : undefined };
    try {
      const operationId=crypto.randomUUID(); operation.current=operationId;
      const result = await modpackApi.inspect(next,operationId); setInspection(result); setSelection(next);
      const coreProvider = providerFor(result.loader);
      if (result.installable && coreProvider) {
        const [builds,requiredJava] = await Promise.all([coreApi.builds(coreProvider,result.minecraftVersion),coreApi.requirements(coreProvider,result.minecraftVersion)]);
        setMinimumJava(requiredJava);setRequirementsLoaded(true);
        const exactId = result.loaderVersion ?? result.minecraftVersion;
        const exact = builds.find(b => b.id === exactId);
        if (!exact) setError("Точная версия ядра "+exactId+" недоступна. Сборка не будет установлена с другой версией.");
        else setCoreBuild(exact);
      }
    }
    catch (e) { setError(String(e)); }
    finally { operation.current=null;setCancelRequested(false);setBusy(null); }
  };
  const browse = async () => {
    try { const path = await open({ directory: true, multiple: false, title: "Выберите папку, внутри которой будет создан новый сервер" }); if (typeof path === "string") setParentDir(path); }
    catch(e) { setError(String(e)); }
  };
  const browseJava = async () => {
    try { const path = await open({ directory:false,multiple:false,title:"Выберите java.exe",filters:[{name:"Java",extensions:["exe"]}] }); if(typeof path==="string")chooseJava(path); }
    catch(e){setError(String(e));}
  };
  const forgeInstaller = inspection?.loader === "forge" || inspection?.loader === "neoforge";
  const targetDir = parentDir ? parentDir.replace(/[\\/]+$/,"") + "\\" + folderName.trim() : "";
  const install = async () => {
    if (!inspection?.installable || !selection || !parentDir || !folderName.trim() || !coreBuild || !javaChoice || !eula || !requirementsLoaded || !javaStatusLoaded || javaMismatch || (javaUnknown && !unknownJavaConsent) || (forgeInstaller && !installerConsent)) return;
    const coreProvider=providerFor(inspection.loader); if (!coreProvider) return;
    if (folderName !== safeName(folderName)) { setError("Имя новой папки содержит недопустимые символы."); return; }
    setBusy("install"); setError(null); setCancelRequested(false);
    const operationId = crypto.randomUUID(); operation.current = operationId;
    setProgress({ operationId, stage:"inspect", completed:0,total:0,message:"Подготавливаю установку" });
    try {
      const result = await modpackApi.install({ selection, targetDir, operationId,
        expectedMinecraftVersion: inspection.minecraftVersion, expectedLoader: inspection.loader,
        expectedLoaderVersion: inspection.loaderVersion, selectedOptionalPaths: optional,
        core:{ provider:coreProvider,minecraftVersion:inspection.minecraftVersion,buildId:coreBuild.id,
          workingDir:targetDir,operationId,acceptsEula:eula,javaPath:javaChoice,acceptsInstallerExecution:installerConsent,acceptsUnknownJava:javaUnknown&&unknownJavaConsent } });
      setKey(""); setSelection(null);
      if (!result.core) throw new Error("Ядро не подтверждено");
      if (mounted.current) await onPrepared(result);
    } catch (e) { setError(String(e)); }
    finally { operation.current = null; setBusy(null); setCancelRequested(false); }
  };

  const cancel = async () => {
    if (!operation.current) return;
    setCancelRequested(true);
    try { const requested = await modpackApi.cancel(operation.current); if (!requested) setCancelRequested(false); }
    catch (e) { setError(String(e)); setCancelRequested(false); }
  };
  const close = () => {
    if (busy === "install" || busy === "inspect") return;
    setKey(""); setSelection(null); onClose();
  };
  const disabled = busy !== null;
  const needsKey = provider === "curseforge" && !key.trim();

  return (
    <div className="fixed inset-0 z-[70] bg-black/80 flex items-center justify-center p-4" role="dialog" aria-modal="true" aria-label="Каталог серверных сборок">
      <div className="w-full max-w-3xl bg-[#11151B] border border-[#222A35] rounded shadow-2xl flex flex-col max-h-[92vh] overflow-hidden">
        <header className="px-4 py-3 bg-[#171C24] border-b border-[#222A35] flex items-center justify-between shrink-0">
          <div><h3 className="text-sm font-semibold">Сборки Minecraft</h3><div className="text-xs text-[#94A3B8]">Файлы для выделенного сервера, только в новой папке.</div></div>
          <button type="button" onClick={close} disabled={busy==="install"||busy==="inspect"} aria-label="Закрыть" className={btn}><X className="w-4 h-4"/></button>
        </header>
        <div className="p-4 space-y-3 overflow-y-auto">
          <div className="flex gap-2">
            {(["modrinth","curseforge"] as const).map(p => <button key={p} type="button" disabled={disabled} onClick={() => providerChanged(p)}
              className={provider===p ? primary : btn}>{p==="modrinth"?"Modrinth":"CurseForge"}</button>)}
          </div>
          {provider === "curseforge" && <div className="rounded border border-[#334155] p-3 space-y-2 bg-[#090B0E]">
            <label className={label}>API-ключ CurseForge (только на время этого окна)</label>
            <input type="password" autoComplete="off" disabled={disabled || !!project} value={key} onChange={e => setKey(e.target.value)} className={field} placeholder="Одобренный разработчику ключ" />
            <p className="text-xs text-[#94A3B8]">Ключ не сохраняется. Без доступа API можно вручную скачать официальный server pack с CurseForge; запреты авторов на загрузку соблюдаются.</p>
          </div>}
          {!project && <>
            <div className="grid gap-2 grid-cols-[minmax(0,1fr)_112px_118px_auto] max-sm:grid-cols-2">
              <div><label className={label}>Название сборки</label><input disabled={disabled} value={query} onChange={e=>setQuery(e.target.value)} onKeyDown={e=>{if(e.key==="Enter"){e.preventDefault();if(!disabled&&!needsKey)void search();}}} className={field} placeholder="Например, All the Mods" /></div>
              <div><label className={label}>Minecraft</label><input disabled={disabled} className={field} value={gameVersion} onChange={e=>setGameVersion(e.target.value)} placeholder="Все версии"/></div>
              <div><label className={label}>Загрузчик</label><select disabled={disabled} value={loader} onChange={e=>setLoader(e.target.value as typeof loader)} className={field}>
                <option value="">Все</option>{(["vanilla","fabric","forge","neoforge","quilt"] as const).map(l=><option key={l} value={l}>{names[l]}</option>)}
              </select></div>
              <button type="button" disabled={disabled||needsKey} onClick={()=>void search()} className={btn+" self-end h-9 flex items-center gap-1"}><Search className="w-3.5 h-3.5"/> Найти</button>
            </div>
            {page && <div className="space-y-2">
              <div className="text-xs text-[#94A3B8]">Найдено: {page.total.toLocaleString("ru-RU")}</div>
              {page.hits.length===0 && <p className="text-sm text-[#94A3B8] p-4">Нет доступных сборок по запросу.</p>}
              {page.hits.map(hit => <button type="button" key={hit.id} disabled={disabled} onClick={()=>void showVersions(hit)} className="text-left w-full rounded border border-[#222A35] bg-[#090B0E] p-3 hover:border-[#38BDF8] disabled:opacity-60">
                <div className="flex items-center justify-between gap-2"><span className="text-sm font-semibold break-words">{hit.title}</span><ChevronRight className="w-4 h-4 shrink-0 text-[#38BDF8]"/></div>
                <p className="text-xs text-[#94A3B8] line-clamp-2 mt-1">{hit.description}</p>
                <div className="mt-1 flex flex-wrap gap-2 text-[11px] text-[#64748B]"><span>{hit.author}</span><span>{hit.downloads.toLocaleString("ru-RU")} загрузок</span><span>{hit.loaders.join(", ")}</span>{hit.serverSupport && <span>Сервер: {hit.serverSupport}</span>}</div>
              </button>)}
              <div className="flex justify-between">
                <button type="button" disabled={disabled||page.offset===0} onClick={()=>void search(Math.max(0,page.offset-page.limit))} className={btn}>Назад</button>
                <button type="button" disabled={disabled||page.offset+page.limit>=page.total||page.offset+page.limit>9980} onClick={()=>void search(page.offset+page.limit)} className={btn}>Ещё</button>
              </div>
            </div>}
          </>}
          {project && <>
            <button type="button" disabled={disabled} onClick={()=>{setProject(null);setInspection(null);setSelection(null);setError(null);}} className={btn+" flex items-center gap-1"}><ArrowLeft className="w-3.5 h-3.5"/> К результатам</button>
            <div className="p-3 bg-[#090B0E] border border-[#222A35] rounded">
              <h4 className="text-sm font-semibold">{project.title}</h4>
              <p className="text-xs text-[#94A3B8] mt-1 break-all select-text">{project.url}</p>
            </div>
            <div><div className={label}>Подходящие версии</div>
              {versions.length===0 && busy!=="versions" && <p className="text-sm text-[#94A3B8]">Нет доступных версий для выбранных фильтров.</p>}
              <div className="max-h-44 overflow-auto space-y-1">
                {versions.map(v => <button key={v.id} type="button" disabled={disabled} onClick={()=>void inspect(v)}
                  className={btn+" w-full text-left flex items-start justify-between gap-2 "+(selection?.versionId===v.id?"border-[#38BDF8]":"")}>

                  <span className="min-w-0"><span className="block font-medium break-words">{v.name||v.versionNumber}</span>
                    <span className="text-[11px] text-[#94A3B8]">{v.gameVersions.join(", ")} · {v.loaders.join(", ")} · {v.releaseType}</span></span>
                  <span className="text-[11px] text-[#94A3B8] shrink-0">{v.serverPackAvailable===false?"Нет server pack":"Проверить"}</span>
                </button>)}
              </div>
            </div>
          </>}
          {inspection && <div className="rounded border border-[#334155] p-3 space-y-3 bg-[#090B0E]">
            <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs"><b>{inspection.name}</b><span>Minecraft {inspection.minecraftVersion||"—"}</span><span>{names[inspection.loader]} {inspection.loaderVersion||""}</span></div>
            {provider==="modrinth" && <div className="text-xs text-[#94A3B8]">Обязательных файлов: {inspection.requiredFiles}. Исключено клиентских: {inspection.excludedClientFiles}.</div>}
            {inspection.warnings.map((w,i)=><div key={i} className="flex gap-2 text-xs text-[#FBBF24]"><AlertTriangle className="w-3.5 h-3.5 shrink-0"/><span>{w}</span></div>)}
            {inspection.optionalFiles.length>0 && <div><div className={label}>Необязательные серверные файлы (по умолчанию не скачиваются)</div>
              <div className="max-h-28 overflow-auto space-y-1">
                {inspection.optionalFiles.map(f=><label key={f.path} className="flex items-center gap-2 text-xs break-all"><input type="checkbox" disabled={disabled} checked={optional.includes(f.path)} onChange={e=>setOptional(old=>e.target.checked?[...old,f.path]:old.filter(x=>x!==f.path))}/>{f.path}</label>)}
              </div>
            </div>}
            {inspection.installable && <>
              <div className="rounded border border-[#22C55E]/40 bg-[#22C55E]/5 p-3 space-y-3">
                <div className="text-xs font-semibold text-[#86EFAC]">Точное ядро для сборки</div>
                <div className="text-sm break-words">{coreBuild ? coreBuild.label : "Проверка точного ядра"}</div>
                {coreBuild && !coreBuild.stable && <p className="text-xs text-[#FBBF24]">Сборка требует конкретную предварительную версию. Другую версию не подставляем.</p>}
                {!coreBuild && busy!=="inspect" && <p className="text-xs text-[#FBBF24]">Точное ядро недоступно; установка заблокирована.</p>}
                <div><label className={label}>Java для ядра и сервера</label>
                  {javaList.length>0 && <select className={field+" mb-2"} disabled={disabled} value={javaList.some(j=>j.path===javaChoice)?javaChoice:""} onChange={e=>chooseJava(e.target.value)}>
                    <option value="">Выбрать установленную Java</option>
                    {javaList.map(j=><option key={j.path} value={j.path}>{j.version} · {j.vendor}</option>)}
                  </select>}
                  <div className="flex gap-2"><input className={field} disabled={disabled} value={javaChoice} onChange={e=>chooseJava(e.target.value)} placeholder="Путь к java.exe"/>
                    <button type="button" className={btn+" shrink-0"} disabled={disabled} onClick={()=>void browseJava()}>Обзор</button></div>
                </div>
                {requirementsLoaded && <div className="text-xs space-y-1">
                  <p className="text-[#94A3B8]">Требуемая Java: {minimumJava===null?"не определена по официальным метаданным":String(minimumJava)}. Выбранная: {!javaStatusLoaded?"проверяю…":(checkedJavaMajor??selectedMajor)===null?"не определена":String(checkedJavaMajor??selectedMajor)}.</p>
                  {javaMismatch && <p className="text-[#FBBF24]">Выбрана несовместимая Java. Укажите версию {minimumJava}; установка заблокирована.</p>}
                  {recommendedJava && recommendedJava.path!==javaChoice && <button type="button" className={btn} disabled={disabled} onClick={()=>chooseJava(recommendedJava.path)}>Выбрать подходящую Java {minimumJava}</button>}
                  {javaUnknown && <label className="flex items-start gap-2 text-[#FBBF24]"><input type="checkbox" disabled={disabled} checked={unknownJavaConsent} onChange={e=>setUnknownJavaConsent(e.target.checked)}/>Совместимость Java не удалось подтвердить. Я проверил выбранную Java и принимаю подготовку файлов; запуск сервера будет отдельно проверен.</label>}
                </div>}
                <label className="text-xs flex gap-2 items-start text-[#CBD5E1]"><input type="checkbox" className="mt-0.5" disabled={disabled} checked={eula} onChange={e=>setEula(e.target.checked)}/><span>Я ознакомился с Minecraft EULA и принимаю условия: <span className="select-text break-all text-[#38BDF8]">https://www.minecraft.net/eula</span>. Файл EULA будет создан только при сохранении нового профиля.</span></label>
                {forgeInstaller && <label className="text-xs flex gap-2 items-start text-[#CBD5E1]"><input type="checkbox" className="mt-0.5" disabled={disabled} checked={installerConsent} onChange={e=>setInstallerConsent(e.target.checked)}/><span>Разрешаю запустить проверенный официальный установщик {names[inspection.loader]} для подготовки ядра. Сторонние скрипты сборки и сам сервер не запускаются.</span></label>}
              </div>
              <div><label className={label}>Родительская папка</label><div className="flex gap-2">
                <input className={field} value={parentDir} disabled={disabled} onChange={e=>setParentDir(e.target.value)} placeholder="E:\\Servers"/>
                <button type="button" disabled={disabled} onClick={()=>void browse()} className={btn+" shrink-0 flex gap-1 items-center"}><FolderSearch className="w-3.5 h-3.5"/> Папка</button>
              </div></div>
              <div><label className={label}>Имя новой папки</label><input className={field} disabled={disabled} value={folderName} onChange={e=>setFolderName(e.target.value)}/></div>
              <p className="text-xs text-[#94A3B8] break-all">Будет создана новая папка {targetDir||"(выберите путь)"} только после проверки файлов сборки и ядра. При ошибке или отмене временная папка удаляется; существующие миры не изменяются.</p>
              <button type="button" disabled={disabled||!parentDir||!folderName.trim()||!coreBuild||!javaChoice||!eula||!requirementsLoaded||!javaStatusLoaded||javaMismatch||(javaUnknown&&!unknownJavaConsent)||(forgeInstaller&&!installerConsent)} onClick={()=>void install()} className={primary+" flex items-center gap-2"}><Download className="w-4 h-4"/> Установить сборку и ядро</button>
            </>}
          </div>}
          {busy && <div className="bg-[#171C24] rounded p-3 text-xs flex items-center gap-2" role="status">
            <Loader2 className="w-4 h-4 animate-spin shrink-0 text-[#38BDF8]"/>
            <span className="min-w-0 flex-1 break-all">{(busy==="install"||busy==="inspect") ? (progress?.message||(busy==="inspect"?"Проверяю манифест…":"Подготавливаю сборку"))+(progress?.total && progress.stage!=="archive" ? " ("+progress.completed+"/"+progress.total+")" : "") : busy==="search"?"Поиск в каталоге…":busy==="versions"?"Получаю версии…":"Проверяю манифест…"}</span>
            {(busy==="install"||busy==="inspect")&&<button type="button" disabled={cancelRequested} onClick={()=>void cancel()} className={btn+" shrink-0"}>{cancelRequested?"Отменяю…":"Отмена"}</button>}
          </div>}
          {error && <div role="alert" className="text-xs p-3 rounded border border-red-500/40 bg-red-500/10 text-red-200 break-words">{error}</div>}
        </div>
      </div>
    </div>
  );
};


