import { useEffect, useRef, useState } from "react";
import { CheckCircle2, AlertTriangle, XCircle, Scan, RefreshCw } from "lucide-react";
import { doctorApi, type DoctorCheck, type DoctorReport } from "../../lib/serverDoctor";
import { api } from "../../lib/tauri";
import type { ServerView } from "../../types/server";

const rowStyle = {
  ok: "border-emerald-900/80 bg-emerald-950/30 text-emerald-300",
  warn: "border-amber-900/80 bg-amber-950/25 text-amber-300",
  error: "border-red-900/80 bg-red-950/30 text-red-300",
} as const;
const stateLabel = { ok: "Норма", warn: "Проверьте", error: "Проблема" } as const;

export function DoctorCheckRow({ item }: { item: DoctorCheck }) {
  const Icon = item.status === "ok" ? CheckCircle2 : item.status === "warn" ? AlertTriangle : XCircle;
  return (
    <article className={"rounded border px-3 py-2.5 space-y-1 " + rowStyle[item.status]}>
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm font-medium flex items-center gap-2"><Icon className="w-4 h-4 shrink-0" /> {item.title}</h3>
        <span className="text-[10px] uppercase shrink-0">{stateLabel[item.status]}</span>
      </div>
      <p className="text-xs leading-relaxed text-[#D1D5DB] break-words">{item.detail}</p>
      {item.remedy && <p className="text-[11px] leading-relaxed text-[#94A3B8]">{item.remedy}</p>}
    </article>
  );
}

export function DoctorTab({ server }: { server: ServerView }) {
  const [report, setReport] = useState<DoctorReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [repairBusy, setRepairBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [eulaAccepted, setEulaAccepted] = useState(false);
  const sequence = useRef(0);
  const currentId = useRef(server.profile.id);
  currentId.current = server.profile.id;

  useEffect(() => {
    ++sequence.current;
    setReport(null);
    setBusy(false);
    setRepairBusy(false);
    setError(null);
    setEulaAccepted(false);
    return () => { ++sequence.current; };
  }, [server.profile.id]);

  async function scan() {
    const seq = ++sequence.current;
    const id = server.profile.id;
    setBusy(true);
    setError(null);
    setEulaAccepted(false);
    try {
      const result = await doctorApi.scan(id);
      if (seq === sequence.current && currentId.current === id && result.serverId === id) setReport(result);
    } catch (e) {
      if (seq === sequence.current && currentId.current === id) setError(String(e));
    } finally {
      if (seq === sequence.current && currentId.current === id) setBusy(false);
    }
  }
  async function acceptEula() {
    if (!eulaAccepted || repairBusy || busy || !["offline", "crashed"].includes(server.status)) return;
    const id = server.profile.id;
    setRepairBusy(true);
    setError(null);
    try {
      await api.writeEula(id, true);
      if (currentId.current === id) await scan();
    } catch (e) {
      if (currentId.current === id) setError(String(e));
    } finally {
      if (currentId.current === id) {
        setRepairBusy(false);
        setEulaAccepted(false);
      }
    }
  }
  const findings = report?.checks ?? [];
  const counts = {
    ok: findings.filter(c => c.status === "ok").length,
    warn: findings.filter(c => c.status === "warn").length,
    error: findings.filter(c => c.status === "error").length,
  };
  const needsEula = findings.some(c => c.id === "eula" && c.status !== "ok");
  const isOffline = ["offline", "crashed"].includes(server.status);
  return (
    <div className="h-full min-h-0 overflow-y-auto p-4 space-y-4">
      <section className="bg-[#171C24] border border-[#293340] rounded p-4 flex flex-wrap items-start justify-between gap-3">
        <div className="space-y-1">
          <h2 className="text-base font-semibold text-[#F8FAFC]">Server Doctor</h2>
          <p className="text-xs text-[#CBD5E1]">Проверить готовность «{server.profile.name}» к запуску.</p>
          <p className="text-[11px] text-[#94A3B8]">Локальная диагностика: ничего не запускает, не меняет и не отправляет в интернет.</p>
        </div>
        <button type="button" disabled={busy || repairBusy} onClick={() => void scan()}
          className="inline-flex items-center gap-2 text-sm rounded border border-[#38BDF8] bg-[#0C4A6E] text-[#E0F2FE] px-3 py-2 disabled:opacity-50">
          {busy ? <RefreshCw className="w-4 h-4 animate-spin" /> : <Scan className="w-4 h-4" />}
          {busy ? "Проверка..." : report ? "Проверить снова" : "Проверить сервер"}
        </button>
      </section>
      {error && <p role="alert" className="text-xs p-3 border rounded border-red-800 text-red-300 bg-red-950/20">{error}</p>}
      {!report && !error && (
        <p className="text-sm text-[#94A3B8] px-2">
          Нажмите «Проверить сервер»: ядро, Java, память, диск, порт, EULA, мир и моды.
        </p>
      )}
      {report && (
        <>
          <div className="flex flex-wrap gap-2 items-center text-xs">
            <span className="px-2 py-1 bg-emerald-950/50 text-emerald-300 rounded">Норма: {counts.ok}</span>
            <span className="px-2 py-1 bg-amber-950/50 text-amber-300 rounded">Проверить: {counts.warn}</span>
            <span className="px-2 py-1 bg-red-950/50 text-red-300 rounded">Проблемы: {counts.error}</span>
            <span className="text-[#94A3B8]">{new Date(report.checkedAt).toLocaleTimeString("ru-RU")}</span>
          </div>
          <div className="grid gap-2 lg:grid-cols-2" aria-live="polite">
            {findings.map(item => <DoctorCheckRow key={item.id} item={item} />)}
          </div>
          {needsEula && (
            <section className="bg-[#171C24] border border-[#293340] p-3 rounded space-y-2">
              <h3 className="text-sm font-medium text-[#E2E8F0]">Подтвердить Minecraft EULA вручную</h3>
              <p className="text-xs text-[#94A3B8]">Только по вашему действию можно записать eula=true для выбранного остановленного сервера.</p>
              <label className="text-xs text-[#CBD5E1] flex items-start gap-2">
                <input type="checkbox" checked={eulaAccepted} disabled={!isOffline || repairBusy || busy}
                  onChange={event => setEulaAccepted(event.target.checked)} className="mt-0.5 accent-[#38BDF8]" />
                <span>Я прочитал и принимаю <a href="https://www.minecraft.net/en-us/eula" target="_blank" rel="noopener noreferrer" className="underline text-[#7DD3FC]">Minecraft EULA</a>.</span>
              </label>
              <button type="button" disabled={!eulaAccepted || !isOffline || repairBusy || busy} onClick={() => void acceptEula()}
                className="rounded border border-[#38BDF8] text-[#E0F2FE] bg-[#0C4A6E] px-3 py-1.5 text-xs disabled:opacity-40">
                {repairBusy ? "Сохранение..." : "Принять и проверить ещё раз"}
              </button>
              {!isOffline && <p className="text-[11px] text-[#94A3B8]">Остановите сервер для изменения EULA; сам Doctor его не остановит.</p>}
            </section>
          )}
          <p className="text-[11px] text-[#94A3B8]">Проверка метаданных модов не гарантирует совместимость всех зависимостей или доступность Minecraft извне.</p>
        </>
      )}
    </div>
  );
}

