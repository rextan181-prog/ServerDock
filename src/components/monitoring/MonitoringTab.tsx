import React, { useEffect, useRef, useState } from "react";
import { Activity, AlertTriangle, Clock3, Gauge, RotateCw, ShieldCheck } from "lucide-react";
import type { ServerView } from "../../types/server";
import { monitoringApi } from "../../lib/monitoringApi";
import type { MonitoringView } from "../../lib/monitoringApi";

interface Props {
  server: ServerView;
  onNotify: (message: string, isError?: boolean) => void;
}

const card = "rounded border border-[#263241] bg-[#11151B] p-4 min-w-0";
const button = "rounded h-8 px-3 inline-flex items-center gap-1.5 border text-xs font-medium disabled:opacity-40";
const blueButton = button + " border-[#38BDF8]/50 bg-[#172B3B] hover:bg-[#203B50] text-[#E2E8F0]";

const value = (n: number | undefined, unit = "") =>
  typeof n === "number" && Number.isFinite(n) ? n.toFixed(1) + unit : "—";

export const MonitoringTab: React.FC<Props> = ({ server, onNotify }) => {
  const id = server.profile.id;
  const [view, setView] = useState<MonitoringView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [confirm, setConfirm] = useState(false);
  const generation = useRef(0);
  const runningAction = useRef(false);

  useEffect(() => {
    const current = ++generation.current;
    let inFlight = false;
    runningAction.current = false;
    setView(null); setError(null); setBusy(null); setConfirm(false);
    const refresh = async () => {
      if (inFlight || runningAction.current || generation.current !== current) return;
      inFlight = true;
      try {
        const updated = await monitoringApi.get(id);
        if (generation.current === current && !runningAction.current) {
          setView(updated); setError(null);
        }
      } catch (e) {
        if (generation.current === current && !runningAction.current) setError(String(e));
      } finally { inFlight = false; }
    };
    void refresh();
    // Read local monitoring state only; no automatic server-console commands or
    // measurements are issued in the background. Interval lives in this tab.
    const timer = window.setInterval(() => void refresh(), 1000);
    return () => { window.clearInterval(timer); generation.current++; };
  }, [id]);

  const action = async (label: string, execute: () => Promise<MonitoringView>, message?: string) => {
    if (runningAction.current) return;
    const current = generation.current;
    runningAction.current = true;
    setBusy(label); setError(null);
    try {
      const updated = await execute();
      if (generation.current === current) {
        setView(updated);
        setConfirm(false);
        if (message) onNotify(message);
      }
    } catch (e) {
      if (generation.current === current) {
        setError(String(e));
        onNotify(String(e), true);
      }
    } finally {
      if (generation.current === current) {
        runningAction.current = false;
        setBusy(null);
      }
    }
  };

  const sample = view?.tickSample;
  const restart = view?.autorestart;
  const crash = view?.lastCrash;
  const metrics = server.latestMetrics;
  const online = server.status === "online";
  const measured = sample ? new Date(sample.measuredAtMs).toLocaleTimeString("ru-RU") : null;

  return (
    <div className="p-4 space-y-4 overflow-y-auto min-h-0 h-full text-[#E2E8F0]">
      {error && <div role="alert" className="rounded border border-[#EF4444]/50 bg-[#EF4444]/10 p-2 text-xs text-[#FCA5A5]">{error}</div>}
      {view?.storageError && <div className="rounded border border-[#F59E0B]/50 bg-[#F59E0B]/10 p-2 text-xs text-[#FBBF24]">{view.storageError}</div>}
      <section className={card + " space-y-3"}>
        <div className="flex items-center justify-between flex-wrap gap-2">
          <div className="flex items-center gap-2 text-sm font-semibold">
            <Gauge className="w-4 h-4 text-[#38BDF8]" /> Нагрузка и время тика
          </div>
          <button type="button" className={blueButton}
            disabled={!view?.canProbe || !!busy || view.probePending}
            onClick={() => void action("probe", () => monitoringApi.probe(id))}>
            <Activity className="w-3.5 h-3.5" />
            {view?.probePending || busy === "probe" ? "Измерение…" : "Измерить TPS / MSPT"}
          </button>
        </div>
        <div className="grid gap-2 sm:grid-cols-3 text-xs">
          <div className="border border-[#263241] bg-[#090B0E] rounded p-2">
            <div className="text-[11px] text-[#94A3B8]">CPU процесса</div>
            <div className="mt-1 text-lg mono-metric">{value(online ? metrics?.cpuPercent : undefined, "%")}</div>
          </div>
          <div className="border border-[#263241] bg-[#090B0E] rounded p-2">
            <div className="text-[11px] text-[#94A3B8]">RAM процесса</div>
            <div className="mt-1 text-lg mono-metric">{value(online ? metrics?.ramMb : undefined, " МБ")}</div>
          </div>
          <div className="border border-[#263241] bg-[#090B0E] rounded p-2">
            <div className="text-[11px] text-[#94A3B8]">Ядро / источник</div>
            <div className="mt-1 text-sm font-medium">{view?.provider ?? "Не подтверждено"}</div>
          </div>
        </div>
        <div className="grid gap-2 sm:grid-cols-2">
          <div className="border border-[#263241] bg-[#090B0E] rounded p-2.5 space-y-2">
            <div className="text-xs font-medium">TPS (фактический ответ ядра)</div>
            <div className="grid grid-cols-3 gap-1">
              {["1 мин", "5 мин", "15 мин"].map((label, index) => (
                <div key={label} className="min-w-0">
                  <div className="text-[10px] text-[#94A3B8]">{label}</div>
                  <div className="text-lg mono-metric">{value(sample?.tps?.[index])}</div>
                </div>
              ))}
            </div>
          </div>
          <div className="border border-[#263241] bg-[#090B0E] rounded p-2.5 space-y-2">
            <div className="text-xs font-medium">MSPT (среднее время тика, мс)</div>
            <div className="grid grid-cols-3 gap-1">
              {["5 сек", "10 сек", "60 сек"].map((label, index) => (
                <div key={label} className="min-w-0">
                  <div className="text-[10px] text-[#94A3B8]">{label}</div>
                  <div className="text-lg mono-metric">{value(sample?.mspt?.[index]?.[0])}</div>
                  {sample?.mspt?.[index] && (
                    <div className="text-[10px] text-[#94A3B8]">мин {value(sample.mspt[index][1])} · макс {value(sample.mspt[index][2])}</div>
                  )}
                </div>
              ))}
            </div>
          </div>
        </div>
        {measured && <div className="text-[11px] text-[#94A3B8]">Измерено {measured}, PID {sample?.pid}. Значения не вычислены из CPU/RAM.</div>}
        <p role="status" className="text-xs leading-relaxed text-[#94A3B8]">
          {!view ? "Загрузка состояния мониторинга…" : view.probeMessage ?? (
            !view.provider
              ? "Показатели недоступны: подтверждённые Paper/Purpur поддерживают команды tps/mspt. Для других ядер значения не подставляются."
              : !view.canProbe
                ? "Сервер должен быть запущен и готов принимать команды."
                : "Нажмите «Измерить» для запроса фактического ответа консоли. Без ответа значения останутся пустыми."
          )}
        </p>
      </section>

      <section className={card + " space-y-3"}>
        <div className="flex items-center gap-2 text-sm font-semibold">
          <ShieldCheck className="w-4 h-4 text-[#38BDF8]" /> Ограниченный автоперезапуск
          <span className={"rounded border px-1.5 py-0.5 ml-auto text-[11px] "
            + (restart?.enabled ? "border-[#22C55E]/50 text-[#4ADE80]" : "border-[#64748B]/50 text-[#94A3B8]")}>
            {restart?.enabled ? "ВКЛ" : "ВЫКЛ"}
          </span>
        </div>
        <p className="text-xs leading-relaxed text-[#94A3B8]">
          По умолчанию выключен. Для включённого профиля ServerDock может перезапустить
          только упавший процесс: до 3 попыток за 10 минут, задержки 10 / 30 / 60 секунд.
          Ручная остановка и закрытие приложения отменяют ожидание. Само открытие ServerDock сервер не запускает.
        </p>
        <div className="rounded bg-[#090B0E] border border-[#263241] p-2 text-xs">
          Попытки за 10 мин: <span className="mono-metric">{restart?.attemptsInWindow ?? 0}/{restart?.maxAttempts ?? 3}</span>
          {restart?.lastMessage && <div role="status" className="mt-1 text-[#94A3B8]">{restart.lastMessage}</div>}
          {restart?.pending && (
            <div role="status" className="mt-1 flex items-center gap-1.5 text-[#FBBF24]">
              <Clock3 className="w-3.5 h-3.5" /> Запуск через {restart.secondsUntil ?? 0} с
            </div>
          )}
        </div>
        {!restart?.enabled && (
          <label className="flex items-start gap-2 text-xs text-[#CBD5E1] leading-relaxed">
            <input type="checkbox" className="mt-0.5" checked={confirm}
              disabled={!view || Boolean(busy)} onChange={e => setConfirm(e.target.checked)} />
            <span>Разрешаю этому профилю автоматически запускаться после аварийного завершения при работающем ServerDock.</span>
          </label>
        )}
        <div className="flex flex-wrap gap-2">
          <button type="button" className={blueButton}
            disabled={!view || Boolean(busy) || (!restart?.enabled && !confirm)}
            onClick={() => {
              const enabled = !restart?.enabled;
              void action("policy", () => monitoringApi.setAutorestart(id, enabled, confirm),
                enabled ? "Автоперезапуск включён для профиля." : "Автоперезапуск выключен.");
            }}>
            <RotateCw className="w-3.5 h-3.5" />
            {restart?.enabled ? "Выключить" : "Включить автоперезапуск"}
          </button>
          {restart?.pending && (
            <button type="button" className={button + " text-[#FBBF24] border-[#F59E0B]/50 bg-[#F59E0B]/10"}
              disabled={Boolean(busy)}
              onClick={() => void action("cancel", () => monitoringApi.cancelRestart(id), "Ожидающий автоперезапуск отменён.")}>
              Отменить ожидающий запуск
            </button>
          )}
        </div>
      </section>

      <section className={card + " space-y-3"}>
        <div className="flex items-center gap-2 text-sm font-semibold">
          <AlertTriangle className="w-4 h-4 text-[#F59E0B]" /> Последний аварийный отчёт
        </div>
        {crash ? (
          <div className="space-y-2 text-xs leading-relaxed">
            <div className="text-[11px] text-[#94A3B8]">
              {new Date(crash.atMs).toLocaleString("ru-RU")} · PID {crash.pid} · код выхода {crash.exitCode ?? "неизвестен"}
            </div>
            <div className="text-[#FBBF24] font-semibold">{crash.category}</div>
            <p>{crash.explanation}</p>
            <p className="text-[#CBD5E1]">{crash.suggestion}</p>
            {crash.detectedSignals.length > 0 && <div className="text-[11px] text-[#94A3B8]">Признаки: {crash.detectedSignals.join(", ")}</div>}
            {view?.reportPath && <div className="break-all text-[10px] text-[#64748B]">Локальный отчёт: {view.reportPath}</div>}
            <p className="text-[11px] text-[#94A3B8]">Сохраняются только ограниченные диагностические категории, PID и код выхода. Полные логи, команды и секреты не копируются и никуда не отправляются.</p>
          </div>
        ) : <p className="text-xs text-[#94A3B8]">Нет записанного отчёта аварийного завершения этого профиля.</p>}
      </section>
    </div>
  );
};
