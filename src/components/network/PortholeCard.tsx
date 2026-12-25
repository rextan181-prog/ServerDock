import React, { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Copy, DoorOpen, Eye, EyeOff, FolderOpen, Play, RefreshCw, Save, Square } from "lucide-react";
import { portholeApi, PORTHOLE_DOWNLOAD, type PortholeDetection, type PortholeStatus } from "../../lib/porthole";
import type { ServerView } from "../../types/server";
import { ConfirmModal } from "../modals/ConfirmModal";

interface Props {
  server: ServerView;
  onNotify: (message: string, isError?: boolean) => void;
}

const button = "h-8 px-3 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] disabled:opacity-40 text-xs text-[#CBD5E1] inline-flex items-center gap-1.5";
const phases = {
  idle: "Доступ закрыт",
  starting: "Создаётся сессия…",
  ready: "Приватная сессия готова",
  stopping: "Закрытие доступа…",
  error: "Подключение не подтверждено",
};

export const PortholeCard: React.FC<Props> = ({ server, onNotify }) => {
  const id = server.profile.id;
  const [status, setStatus] = useState<PortholeStatus | null>(null);
  const [detection, setDetection] = useState<PortholeDetection | null>(null);
  const [path, setPath] = useState("");
  const [autoStart, setAutoStart] = useState(false);
  const [busy, setBusy] = useState(false);
  const [showCredentials, setShowCredentials] = useState(false);
  const [confirmation, setConfirmation] = useState<"save" | "start" | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const phase = status?.session.phase ?? "idle";
  const active = phase === "ready" || phase === "starting" || phase === "stopping";
  const dirty = path !== (status?.preferences.executablePath ?? "") || autoStart !== (status?.preferences.autoStart ?? false);

  useEffect(() => {
    let live = true;
    let initial = true;
    let loading = false;
    const refresh = async () => {
      if (loading || document.hidden) return;
      loading = true;
      try {
        const next = await portholeApi.status(id);
        if (!live) return;
        setStatus(next);
        setLoadError(null);
        if (initial) {
          initial = false;
          setPath(next.preferences.executablePath ?? "");
          setAutoStart(next.preferences.autoStart);
        }
      } catch (e) {
        if (live) setLoadError(String(e));
      } finally {
        loading = false;
      }
    };
    void refresh();
    portholeApi.detect().then((result) => {
      if (live) setDetection(result);
    }).catch(() => {});
    const timer = window.setInterval(refresh, 1500);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      live = false;
      clearInterval(timer);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, [id]);

  useEffect(() => {
    if (phase !== "ready") setShowCredentials(false);
  }, [phase]);

  const choose = async () => {
    try {
      const file = await open({
        directory: false,
        multiple: false,
        title: "Выберите официальный porthole.exe (Standalone)",
        filters: [{ name: "Porthole Executable", extensions: ["exe"] }],
      });
      if (typeof file === "string") setPath(file);
    } catch (e) { onNotify(String(e), true); }
  };

  const perform = async (action: "save" | "start" | "stop") => {
    setConfirmation(null);
    setBusy(true);
    if (action === "stop") setShowCredentials(false);
    try {
      if (action === "save") {
        const preferences = await portholeApi.configure(id, path || null, autoStart);
        setPath(preferences.executablePath ?? "");
        setAutoStart(preferences.autoStart);
        setStatus(await portholeApi.status(id));
        onNotify("Настройки Porthole сохранены.");
      } else {
        const result = await (action === "start" ? portholeApi.start(id) : portholeApi.stop(id));
        setStatus(result);
        if (action === "stop") onNotify("Доступ через Porthole закрыт.");
      }
    } catch (e) { onNotify(String(e), true); }
    finally { setBusy(false); }
  };

  const copy = async (text: string, msg: string) => {
    try {
      await navigator.clipboard.writeText(text);
      onNotify(msg);
    } catch { onNotify("Не удалось скопировать; скопируйте вручную.", true); }
  };

  const invite = status?.session;
  return (
    <section className="bg-[#11151B] border border-[#222A35] rounded-[4px] p-4 space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-sm font-semibold text-[#F8FAFC] flex items-center gap-2">
          <DoorOpen className="w-4 h-4 text-[#38BDF8]" /> Porthole Standalone
        </h2>
        <span className={"px-2 py-1 rounded-[4px] border text-[11px] " + (phase === "ready"
          ? "text-[#22C55E] bg-[#22C55E]/10 border-[#22C55E]/40"
          : phase === "error" ? "text-[#FCA5A5] bg-[#7F1D1D]/40 border-[#EF4444]/40"
          : "text-[#94A3B8] bg-[#090B0E] border-[#222A35]")}>{phases[phase]}</span>
      </div>
      <p className="text-xs text-[#CBD5E1]">
        Пригласите друзей на локальный сервер: только игровой TCP-порт, без ручной настройки роутера.
        У всех участников должна быть отдельная версия Porthole Standalone 4.x.
      </p>
      {detection?.steamLegacyDetected && <div className="text-xs text-[#FDE68A]">
        Обнаружена Steam-версия. После прекращения доступа к Steam Relay она не поддерживается надёжно;
        установите Standalone отдельно.
      </div>}
      <div className="flex flex-wrap gap-2">
        <a href={PORTHOLE_DOWNLOAD} target="_blank" rel="noopener noreferrer" className="text-xs text-[#38BDF8] underline underline-offset-2">Официальная загрузка</a>
        <button type="button" className="text-xs text-[#94A3B8] hover:text-[#CBD5E1]"
          onClick={() => void copy(PORTHOLE_DOWNLOAD, "Ссылка скопирована.")}>Скопировать ссылку</button>
      </div>
      <div>
        <label className="block text-[11px] mb-1 text-[#94A3B8]">Локальный porthole.exe (Standalone)</label>
        <div className="flex flex-wrap gap-2">
          <input value={path} readOnly placeholder="Выберите распакованный porthole.exe"
            className="min-w-[220px] flex-1 h-8 px-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] text-xs mono-metric text-[#E2E8F0]" />
          <button type="button" disabled={active || busy} className={button} onClick={() => void choose()}>
            <FolderOpen className="w-3.5 h-3.5" /> Выбрать
          </button>
          {detection?.standalonePath && <button type="button" disabled={active || busy} className={button}
            onClick={() => setPath(detection.standalonePath ?? "")}>
            <RefreshCw className="w-3.5 h-3.5" /> Найденный
          </button>}
          {path && <button type="button" disabled={active || busy} className={button} onClick={() => { setPath(""); setAutoStart(false); }}>Очистить</button>}
        </div>
      </div>
      <label className="flex items-start gap-2 text-xs text-[#CBD5E1]">
        <input type="checkbox" checked={autoStart} disabled={active || busy || !path}
          onChange={(e) => setAutoStart(e.target.checked)} />
        <span>Автоматически открывать приватную сессию после запуска этого сервера.
          При выключении сервера доступ закрывается. Пароль новой сессии будет случайным.</span>
      </label>
      <div className="flex flex-wrap gap-2">
        <button type="button" className={button} disabled={!status || !dirty || busy || active || (autoStart && !path)}
          onClick={() => autoStart ? setConfirmation("save") : void perform("save")}>
          <Save className="w-3.5 h-3.5" /> Сохранить
        </button>
        {!active ? <button type="button" className={button} disabled={!status || dirty || busy || !path || server.status !== "online"}
          onClick={() => setConfirmation("start")}>
          <Play className="w-3.5 h-3.5 text-[#22C55E]" /> Открыть доступ
        </button> : <button type="button" className={button} disabled={busy || phase === "stopping"} onClick={() => void perform("stop")}>
          <Square className="w-3.5 h-3.5 text-[#F87171]" /> Закрыть доступ
        </button>}
      </div>
      {server.status !== "online" && !active && <div className="text-[11px] text-[#64748B]">Сначала запустите Minecraft и дождитесь полной готовности сервера.</div>}
      {dirty && <div className="text-[11px] text-[#FDE68A]">Сохраните изменения перед подключением.</div>}
      {(status?.session.message || loadError) && <div className="text-xs text-[#FCA5A5] break-words">{loadError || status?.session.message}</div>}
      {phase === "ready" && !busy && !loadError && invite?.shareCode && invite.password && (
        <div className="p-3 bg-[#090B0E] rounded-[4px] border border-[#22C55E]/30 space-y-2">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs text-[#CBD5E1]">Код и пароль приглашения</span>
            <button type="button" className={button} onClick={() => setShowCredentials((x) => !x)}>
              {showCredentials ? <EyeOff className="w-3.5 h-3.5" /> : <Eye className="w-3.5 h-3.5" />}
              {showCredentials ? "Скрыть" : "Показать"}
            </button>
          </div>
          {showCredentials && <div className="text-xs mono-metric break-all text-[#E2E8F0]">
            Код: {invite.shareCode}<br />Пароль: {invite.password}
          </div>}
          <button type="button" className={button} onClick={() => void copy(
            "Porthole Standalone 4.x\nКод: " + invite.shareCode + "\nПароль: " + invite.password +
            "\nПодтвердите игровой TCP-порт в Porthole. В Minecraft подключитесь по локальному адресу из Porthole (обычно 127.0.0.1:" + invite.port + ").",
            "Приглашение скопировано. Отправляйте только тем, кому доверяете."
          )}><Copy className="w-3.5 h-3.5" /> Скопировать приглашение</button>
          <div className="text-[11px] text-[#94A3B8]">Создание сессии подтверждено; доступность для друга ещё зависит от его подключения. Не отключайте проверку аккаунтов Minecraft и список доступа.</div>
        </div>
      )}
      <ConfirmModal open={confirmation !== null}
        title={confirmation === "save" ? "Разрешить автоматический доступ?" : "Открыть доступ к серверу через Porthole?"}
        description={confirmation === "save"
          ? "Porthole будет автоматически создавать приватную сессию с паролем при каждом успешном запуске этого Minecraft-сервера. Игровой порт станет доступен приглашённым участникам. Можно отключить эту настройку."
          : "Будет создана приватная защищённая паролем сессия только для игрового TCP-порта этого Minecraft-сервера. Доступ можно закрыть здесь в любой момент."}
        confirmLabel={confirmation === "save" ? "Разрешить автозапуск" : "Открыть доступ"}
        confirmTone="sky" onCancel={() => setConfirmation(null)}
        onConfirm={() => { if (confirmation) void perform(confirmation); }} />
    </section>
  );
};

