import React, { useEffect, useRef, useState } from "react";
import { AlertTriangle, ArrowDownToLine, Loader2, RotateCcw, ShieldCheck } from "lucide-react";
import type { ServerView } from "../../types/server";
import { modpackApi } from "../../lib/modpacks";
import type { PackVersion, PackProgress } from "../../lib/modpacks";
import { packUpdatesApi } from "../../lib/modpackUpdates";
import type { PackLock, UpdatePreview, ChangeKind } from "../../lib/modpackUpdates";

interface Props { server:ServerView; onNotify:(message:string,isError?:boolean)=>void }
const button="px-3 py-2 rounded bg-[#171C24] text-[#CBD5E1] border border-[#222A35] hover:border-[#38BDF8] text-xs disabled:opacity-50 disabled:cursor-not-allowed";
const green=button+" border-[#22C55E]/50 text-[#86EFAC]";
const input="w-full h-9 rounded px-2 bg-[#090B0E] border border-[#222A35] text-xs text-[#F8FAFC] focus:border-[#38BDF8] outline-none disabled:opacity-50";
const changeLabel:Record<ChangeKind,string>={add:"Добавить",replace:"Заменить",remove:"Удалить старый",preserve:"Сохранить",conflict:"Конфликт"};
const changeColor:Record<ChangeKind,string>={add:"text-[#86EFAC]",replace:"text-[#7DD3FC]",remove:"text-[#FBBF24]",preserve:"text-[#94A3B8]",conflict:"text-red-300"};
const PAGE=60;

export const ModpackUpdates:React.FC<Props> = ({server,onNotify}) => {
  const [lock,setLock]=useState<PackLock|null|undefined>(undefined);
  const [key,setKey]=useState("");
  const [versions,setVersions]=useState<PackVersion[]>([]);
  const [selection,setSelection]=useState("");
  const [preview,setPreview]=useState<UpdatePreview|null>(null);
  const [mode,setMode]=useState<"update"|"rollback">("update");
  const [confirmed,setConfirmed]=useState(false);
  const [page,setPage]=useState(0);
  const [busy,setBusy]=useState<"status"|"versions"|"preview"|"apply"|null>("status");
  const [error,setError]=useState<string|null>(null);
  const [progress,setProgress]=useState<PackProgress|null>(null);
  const [cancelRequested,setCancelRequested]=useState(false);
  const generation=useRef(0);const operation=useRef<string|null>(null);
  const stagedPreview=useRef<string|null>(null);
  const serverId=server.profile.id;
  const offline=server.status==="offline"||server.status==="crashed";

  useEffect(()=>{
    const gen=++generation.current;
    setLock(undefined);setError(null);setBusy("status");setVersions([]);setSelection("");setPreview(null);
    setConfirmed(false);setKey("");setPage(0);setProgress(null);
    let unlisten:(()=>void)|undefined;
    void modpackApi.onProgress(p=>{if(generation.current===gen&&p.operationId===operation.current)setProgress(p);})
      .then(remove=>{if(generation.current!==gen)remove();else unlisten=remove;}).catch(()=>undefined);
    void packUpdatesApi.status(serverId).then(result=>{if(generation.current===gen)setLock(result);})
      .catch(e=>{if(generation.current===gen)setError(String(e));}).finally(()=>{if(generation.current===gen)setBusy(null);});
    return ()=>{
      generation.current++;
      unlisten?.();
      if(operation.current)void modpackApi.cancel(operation.current).catch(()=>undefined);
      if(stagedPreview.current)void packUpdatesApi.discard(stagedPreview.current).catch(()=>undefined);
      operation.current=null;stagedPreview.current=null;
    };
  },[serverId]);

  const discard = async()=>{
    const token=stagedPreview.current;stagedPreview.current=null;
    if(token)await packUpdatesApi.discard(token).catch(()=>undefined);
    setPreview(null);setConfirmed(false);setPage(0);
  };
  const loadVersions=async()=>{
    if(!lock)return;await discard();const gen=generation.current;
    setBusy("versions");setError(null);setSelection("");
    try{
      const data=await modpackApi.versions({provider:lock.provider,projectId:lock.projectId,gameVersion:lock.minecraftVersion,loader:lock.loader,
        curseforgeKey:lock.provider==="curseforge"?key.trim():undefined});
      if(generation.current===gen)setVersions(data);
    }catch(e){if(generation.current===gen)setError(String(e));}
    finally{if(generation.current===gen)setBusy(null);}
  };
  const makePreview=async()=>{
    if(!lock||!selection||!offline)return;const gen=generation.current;
    await discard();setBusy("preview");setMode("update");setError(null);setCancelRequested(false);
    const operationId=crypto.randomUUID();operation.current=operationId;
    setProgress({operationId,stage:"inspect",completed:0,total:0,message:"Проверяю манифест"});
    try{
      const result=await packUpdatesApi.preview({serverId,versionId:selection,operationId,curseforgeKey:lock.provider==="curseforge"?key.trim():undefined});
      if(generation.current!==gen){void packUpdatesApi.discard(result.previewId).catch(()=>undefined);return;}
      stagedPreview.current=result.previewId;setPreview(result);setConfirmed(false);
    }catch(e){if(generation.current===gen)setError(String(e));}
    finally{if(generation.current===gen){operation.current=null;setBusy(null);setCancelRequested(false);}}
  };
  const previewRollback=async()=>{
    if(!offline||!lock?.rollbackId)return;const gen=generation.current;
    await discard();setBusy("preview");setMode("rollback");setError(null);setProgress(null);
    try{const result=await packUpdatesApi.rollbackPreview(serverId);if(generation.current===gen){setPreview(result);setConfirmed(false);}}
    catch(e){if(generation.current===gen)setError(String(e));}
    finally{if(generation.current===gen)setBusy(null);}
  };
  const cancel=async()=>{
    if(!operation.current)return;setCancelRequested(true);
    try{const requested=await modpackApi.cancel(operation.current);if(!requested)setCancelRequested(false);}
    catch(e){setCancelRequested(false);setError(String(e));}
  };
  const apply=async()=>{
    if(!preview?.canApply||!offline||!confirmed)return;
    const gen=generation.current, requested=mode;
    setBusy("apply");setError(null);stagedPreview.current=null;
    try{
      const data={serverId,previewId:preview.previewId,confirmBackup:true};
      const result=await (requested==="rollback"?packUpdatesApi.rollbackApply(data):packUpdatesApi.apply(data));

      onNotify((requested==="rollback"?"Модпак откачен":"Модпак обновлён")+". Изменённых файлов: "+result.changedFiles+". Снимок: "+result.backupId);
      if(generation.current===gen){setPreview(null);setConfirmed(false);setSelection("");setKey("");setLock(await packUpdatesApi.status(serverId));}
    }catch(e){
      if(generation.current===gen){setError(String(e));setPreview(null);setConfirmed(false);}
      onNotify(String(e),true);
    }finally{if(generation.current===gen)setBusy(null);}
  };
  const counts=preview?Object.fromEntries((["add","replace","remove","preserve","conflict"] as const).map(kind=>[kind,preview.changes.filter(x=>x.kind===kind).length])):null;
  if(lock===undefined && !error)return <div className="p-3 text-xs text-[#94A3B8]">Проверяю lockfile сборки…</div>;
  if(lock===null)return <section className="rounded border border-[#222A35] bg-[#11151B] p-3 text-xs text-[#94A3B8]">
    <b>Управление версиями сборки</b><p className="mt-1">Этот сервер добавлен вручную, lockfile отсутствует. Автоматическое обновление не затронет его файлы.</p>
  </section>;
  if(!lock)return <div role="alert" className="text-xs border border-red-500/40 rounded bg-red-500/10 text-red-200 p-3">{error}</div>;
  const disabled=busy!==null;
  const currentName=versions.find(v=>v.id===lock.versionId)?.name||lock.versionId;
  return <section className="rounded border border-[#222A35] bg-[#11151B] p-3 space-y-3">
    <div className="flex items-start gap-2"><ShieldCheck className="w-5 h-5 text-[#22C55E] shrink-0"/>
      <div className="min-w-0"><h4 className="text-sm font-semibold">Версия управляемой сборки</h4>
        <p className="mt-1 text-xs text-[#94A3B8] break-all">{lock.name} · {lock.provider==="modrinth"?"Modrinth":"CurseForge"} · {currentName}</p>
        <p className="text-xs text-[#94A3B8]">Minecraft {lock.minecraftVersion} / {lock.loader} {lock.loaderVersion||""} · {lock.files.length} отслеживаемых файлов</p>
      </div>
    </div>
    <details className="text-xs text-[#94A3B8]">
      <summary className="cursor-pointer">Контрольные суммы SHA-512 в lockfile</summary>
      <p className="mt-1">.serverdock-modpack-lock.json в папке сервера, содержит точные версии и управляемые файлы. Показываю первые {Math.min(lock.files.length,200)}.</p>
      <div className="max-h-44 overflow-y-auto mt-2 space-y-1">
        {lock.files.slice(0,200).map(f=><div key={f.path} className="break-all p-1 bg-[#090B0E]"><div>{f.path} ({f.size.toLocaleString("ru-RU")} байт)</div><code className="text-[10px] text-[#64748B] select-text">{f.sha512}</code></div>)}
      </div>
    </details>
    {!offline&&<div className="text-xs text-[#FBBF24] flex gap-2"><AlertTriangle className="w-4 h-4 shrink-0"/>Для обновления или отката остановите сервер. Никаких автоматических остановок.</div>}
    {lock.provider==="curseforge"&&<label className="text-xs text-[#94A3B8] block">API-ключ CurseForge (только на время этой вкладки)
      <input type="password" autoComplete="off" disabled={disabled} value={key} onChange={e=>setKey(e.target.value)} className={input+" mt-1"} placeholder="Одобренный API-ключ" />
    </label>}
    <div className="flex flex-wrap gap-2">
      <button type="button" className={button} disabled={!offline||disabled||(lock.provider==="curseforge"&&!key.trim())} onClick={()=>void loadVersions()}>Проверить версии</button>
      {lock.rollbackId&&<button type="button" className={button+" inline-flex gap-1 items-center"} disabled={!offline||disabled} onClick={()=>void previewRollback()}><RotateCcw className="w-3.5 h-3.5"/> Предыдущая версия</button>}
    </div>
    {versions.length>0&&<div className="flex flex-wrap gap-2 items-center">
      <select value={selection} disabled={disabled} onChange={e=>{setSelection(e.target.value);void discard();}} className={input+" flex-1 min-w-[200px]"}>
        <option value="">Выберите новую версию сборки</option>
        {versions.filter(v=>v.id!==lock.versionId).map(v=><option key={v.id} value={v.id}>{v.name||v.versionNumber} · {v.releaseType}</option>)}
      </select>
      <button type="button" className={button} disabled={disabled||!offline||!selection} onClick={()=>void makePreview()}>Предварительный просмотр</button>
    </div>}
    {busy&&<div role="status" className="flex items-center gap-2 text-xs text-[#94A3B8]">
      <Loader2 className="w-4 h-4 animate-spin text-[#38BDF8] shrink-0"/>
      <span className="min-w-0 flex-1 break-all">{busy==="preview"?(progress?.message||"Проверяю файлы и версию")+(progress?.total?" ("+progress.completed+"/"+progress.total+")":""):busy==="apply"?"Создаю снимок и применяю проверенную транзакцию. Не запускайте сервер…":busy==="versions"?"Получаю версии…":"Проверяю lockfile…"}</span>
      {busy==="preview"&&operation.current&&<button type="button" disabled={cancelRequested} onClick={()=>void cancel()} className={button}>{cancelRequested?"Отменяю…":"Отменить"}</button>}
    </div>}
    {preview&&<div className="border border-[#334155] rounded p-3 bg-[#090B0E] space-y-2">
      <div className="text-xs font-semibold">{mode==="rollback"?"План отката":"План обновления"}: {preview.fromVersion} → {preview.toVersion}</div>
      {counts&&<div className="flex flex-wrap gap-2 text-[11px]">{(Object.keys(changeLabel) as ChangeKind[]).map(k=><span key={k} className={changeColor[k]}>{changeLabel[k]}: {counts[k]}</span>)}</div>}
      {preview.warnings.map((w,i)=><p key={i} className="text-xs text-[#FBBF24]">{w}</p>)}
      {preview.changes.length===0&&<p className="text-xs text-[#94A3B8]">Файловых изменений нет; будет обновлён lockfile версии.</p>}
      <div className="max-h-56 overflow-y-auto space-y-1">{preview.changes.slice(page*PAGE,(page+1)*PAGE).map(c=><div key={c.path} className="text-xs border-b border-[#222A35] p-1 break-all">
        <b className={changeColor[c.kind]}>{changeLabel[c.kind]}</b> {c.path}
        <div className="text-[11px] text-[#94A3B8]">{c.reason}</div>
        <div className="text-[10px] text-[#64748B]">SHA-512: {c.before?.sha512.slice(0,14)||"—"} → {c.after?.sha512.slice(0,14)||"—"}</div>
      </div>)}</div>

      {preview.changes.length>PAGE&&<div className="flex items-center justify-between text-xs"><button className={button} type="button" disabled={page===0} onClick={()=>setPage(v=>v-1)}>Назад</button><span>{page+1} / {Math.ceil(preview.changes.length/PAGE)}</span><button className={button} type="button" disabled={(page+1)*PAGE>=preview.changes.length} onClick={()=>setPage(v=>v+1)}>Дальше</button></div>}
      {preview.canApply&&<label className="flex items-start gap-2 text-xs text-[#CBD5E1]"><input type="checkbox" checked={confirmed} disabled={disabled} onChange={e=>setConfirmed(e.target.checked)}/>Проверил план. Создать полный проверенный снимок и изменить только перечисленные управляемые файлы. Сервер останется остановлен.</label>}
      <div className="flex flex-wrap gap-2">
        <button type="button" disabled={disabled||!offline||!confirmed||!preview.canApply} onClick={()=>void apply()} className={green+" flex gap-1 items-center"}><ArrowDownToLine className="w-4 h-4"/>{mode==="rollback"?"Создать снимок и откатить":"Создать снимок и обновить"}</button>
        <button type="button" disabled={disabled} className={button} onClick={()=>void discard()}>Закрыть план</button>
      </div>
    </div>}
    {error&&<div role="alert" className="text-xs border border-red-500/40 rounded bg-red-500/10 text-red-200 p-2 break-words">{error}</div>}
  </section>;
};


