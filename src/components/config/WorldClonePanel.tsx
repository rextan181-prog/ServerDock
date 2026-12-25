import React, { useEffect, useRef, useState } from "react";
import { AlertTriangle, CheckCircle2, Copy, Search } from "lucide-react";
import type { ServerView } from "../../types/server";
import { profileTemplatesApi } from "../../lib/profileTemplatesApi";
import type { WorldClonePreview, WorldCloneResult } from "../../lib/profileTemplatesApi";

interface Props {
  targetServer: ServerView;
  servers: ServerView[];
  onCloned?: () => void;
}

function isOffline(s: ServerView): boolean {
  return s.status === "offline" || s.status === "crashed";
}

function sizeLabel(bytes: number): string {
  if (bytes >= 1024 ** 3) return (bytes / 1024 ** 3).toFixed(2) + " ГБ";
  if (bytes >= 1024 ** 2) return (bytes / 1024 ** 2).toFixed(1) + " МБ";
  if (bytes >= 1024) return (bytes / 1024).toFixed(1) + " КБ";
  return bytes + " Б";
}

export const WorldClonePanel: React.FC<Props> = ({ targetServer, servers, onCloned }) => {
  const targetId = targetServer.profile.id;
  const sources = servers.filter(s => s.profile.id !== targetId
    && s.profile.serverType === "minecraft" && isOffline(s));
  const [sourceId, setSourceId] = useState("");
  const [preview, setPreview] = useState<WorldClonePreview | null>(null);
  const [result, setResult] = useState<WorldCloneResult | null>(null);
  const [confirmed, setConfirmed] = useState(false);
  const [busy, setBusy] = useState<"preview" | "copy" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const request = useRef(0);

  useEffect(() => {
    request.current++;
    setPreview(null);
    setResult(null);
    setSourceId("");
    setConfirmed(false);
    setBusy(null);
    setError(null);
    return () => { request.current++; };
  }, [targetId]);

  const eligible = targetServer.profile.serverType === "minecraft" && isOffline(targetServer);
  const source = sources.find(s => s.profile.id === sourceId);

  const runPreview = async () => {
    if (!source || !eligible || busy) return;
    const token = ++request.current;
    setBusy("preview");
    setPreview(null);
    setConfirmed(false);
    setResult(null);
    setError(null);
    try {
      const plan = await profileTemplatesApi.previewWorldClone(sourceId, targetId);
      if (request.current === token) setPreview(plan);
    } catch (e) {
      if (request.current === token) setError(String(e));
    } finally {
      if (request.current === token) setBusy(null);
    }
  };

  const copy = async () => {
    if (!eligible || !source || !preview || !confirmed || busy
      || preview.sourceId !== sourceId || preview.targetId !== targetId) return;
    const token = ++request.current;
    setBusy("copy");
    setError(null);
    try {
      const finished = await profileTemplatesApi.cloneWorlds(sourceId, targetId, preview.fingerprint, confirmed);
      if (request.current === token) {
        setResult(finished);
        setPreview(null);
        setConfirmed(false);
        onCloned?.();
      }
    } catch (e) {
      if (request.current === token) {
        setError(String(e));
        setPreview(null);
        setConfirmed(false);
      }
    } finally {
      if (request.current === token) setBusy(null);
    }
  };

  if (targetServer.profile.serverType !== "minecraft") {
    return <div className="p-5 text-xs text-[#94A3B8]">Копирование миров доступно только для Minecraft.</div>;
  }

  return (
    <div className="p-4 space-y-4 overflow-y-auto h-full min-h-0 text-[#E2E8F0]">
      <div className="rounded border border-[#263241] bg-[#11151B] p-4 space-y-3">
        <div className="flex items-center gap-2 text-sm font-semibold">
          <Copy className="w-4 h-4 text-[#38BDF8]" /> Копирование мира
        </div>
        <p className="text-xs leading-relaxed text-[#94A3B8]">
          Необязательный перенос данных своего мира на новый настроенный сервер. Исходный мир
          остаётся на месте, серверы не запускаются. Конфигурации, моды, плагины, секреты и сессионные файлы не копируются.
        </p>
        <div className="text-xs">
          Назначение: <span className="font-medium text-[#E2E8F0]">{targetServer.profile.name}</span>
          <div className="break-all mt-1 text-[11px] text-[#64748B]">{targetServer.profile.workingDir}</div>
        </div>
        {!eligible ? (
          <div role="status" className="rounded border border-[#F59E0B]/50 bg-[#F59E0B]/10 p-2 text-xs text-[#FBBF24]">
            Остановите сервер назначения перед копированием.
          </div>
        ) : (
          <div className="flex flex-wrap gap-2 items-center">
            <select
              aria-label="Исходный Minecraft-сервер"
              className="flex-1 min-w-[180px] h-9 rounded border border-[#263241] bg-[#090B0E] px-2 text-xs"
              value={sourceId}
              disabled={busy !== null}
              onChange={e => {
                request.current++;
                setSourceId(e.target.value); setPreview(null); setResult(null); setConfirmed(false); setError(null);
              }}
            >
              <option value="">Выберите остановленный сервер…</option>
              {sources.map(s => <option value={s.profile.id} key={s.profile.id}>{s.profile.name}</option>)}
            </select>
            <button type="button" disabled={!source || busy !== null}
              onClick={() => void runPreview()}
              className="h-9 rounded px-3 flex items-center gap-2 bg-[#172B3B] border border-[#38BDF8]/50 text-xs font-medium disabled:opacity-40">
              <Search className="w-3.5 h-3.5" />
              {busy === "preview" ? "Проверка…" : "Проверить мир"}
            </button>
          </div>
        )}
        {eligible && sources.length === 0 && <p className="text-xs text-[#94A3B8]">Нет других остановленных Minecraft-серверов.</p>}
      </div>

      {error && (
        <div role="alert" className="rounded p-3 border border-[#EF4444]/50 bg-[#EF4444]/10 text-xs break-words text-[#FCA5A5]">{error}</div>
      )}

      {preview && preview.targetId === targetId && preview.sourceId === sourceId && (
        <div className="rounded border border-[#263241] bg-[#11151B] p-4 space-y-3">
          <div className="flex items-center justify-between flex-wrap gap-2">
            <span className="text-xs font-semibold">Готово к копированию</span>
            <span className="text-xs text-[#38BDF8]">{preview.files} файлов · {sizeLabel(preview.bytes)}</span>
          </div>
          <div className="space-y-1">
            {preview.worlds.map(w => (
              <div key={w.targetName} className="border border-[#263241] bg-[#090B0E] rounded p-2 text-xs flex items-center justify-between gap-2">
                <span className="break-all">{w.sourceName} → {w.targetName}</span>
                <span className="shrink-0 text-[#94A3B8]">{sizeLabel(w.bytes)}</span>
              </div>
            ))}
          </div>
          {preview.warnings.map((w, index) => (
            <div key={index} className="flex items-start gap-2 text-[11px] leading-relaxed text-[#D4B77F]">
              <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" /> <span>{w}</span>
            </div>
          ))}
          <label className="flex items-start gap-2 rounded bg-[#0F1922] border border-[#263241] p-2.5 text-xs leading-relaxed">
            <input type="checkbox" className="mt-0.5" checked={confirmed} disabled={busy !== null}
              onChange={e => setConfirmed(e.target.checked)} />
            <span>Подтверждаю копирование выбранных миров в папку назначения и проверил совместимость сборки.</span>
          </label>
          <button type="button" disabled={!confirmed || !eligible || !source || busy !== null}
            onClick={() => void copy()}
            className="flex items-center gap-2 h-9 px-3 rounded bg-[#163B2D] border border-[#22C55E]/60 hover:bg-[#21523F] text-xs font-semibold disabled:opacity-40">
            <Copy className="w-3.5 h-3.5" /> {busy === "copy" ? "Копирование мира…" : "Скопировать без перезаписи"}
          </button>
          {busy === "copy" && <p role="status" className="text-[11px] text-[#94A3B8]">Копирование большой папки может занять время. Не запускайте серверы до завершения.</p>}
        </div>
      )}

      {result && (
        <div role="status" className="rounded border border-[#22C55E]/40 bg-[#22C55E]/10 p-3 flex gap-2 text-xs text-[#86EFAC]">
          <CheckCircle2 className="w-4 h-4 shrink-0" />
          <span>Скопировано {result.files} файлов ({sizeLabel(result.bytes)}): {result.targetWorlds.join(", ")}. Исходный мир сохранён, сервер не запущен.</span>
        </div>
      )}
    </div>
  );
};
