import { useEffect, useRef, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { FolderSearch, Scan, X, RefreshCw } from "lucide-react";
import { doctorApi, type ImportInspection, type ImportSelection } from "../../lib/serverDoctor";
import { DoctorCheckRow } from "../doctor/DoctorTab";

interface ImportServerModalProps {
  workingDir?: string;
  onUse: (selection: ImportSelection) => void;
  onClose: () => void;
}
const secondary = "border rounded border-[#293340] text-xs bg-[#171C24] text-[#CBD5E1] px-3 py-2 disabled:opacity-50";
const primary = "border rounded border-[#38BDF8] bg-[#0C4A6E] text-[#E0F2FE] text-xs px-3 py-2 disabled:opacity-45 disabled:cursor-not-allowed";
const providers: Record<string, string> = { vanilla: "Vanilla", paper: "Paper", purpur: "Purpur", fabric: "Fabric", forge: "Forge", neoforge: "NeoForge" };

export function ImportServerModal({ workingDir = "", onUse, onClose }: ImportServerModalProps) {
  const [path, setPath] = useState(workingDir);
  const [report, setReport] = useState<ImportInspection | null>(null);
  const [selection, setSelection] = useState("");
  const [checked, setChecked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const sequence = useRef(0);
  useEffect(() => () => { ++sequence.current; }, []);

  function changePath(value: string) {
    ++sequence.current;
    setPath(value);
    setReport(null);
    setSelection("");
    setChecked(false);
    setBusy(false);
    setError(null);
  }
  async function browse() {
    try {
      const result = await openDialog({ directory: true, multiple: false, title: "Укажите существующую папку Minecraft-сервера" });
      if (typeof result === "string") changePath(result);
    } catch (e) { setError(String(e)); }
  }
  async function scan() {
    if (!path.trim() || busy) return;
    const seq = ++sequence.current;
    setBusy(true);
    setError(null);
    setReport(null);
    setSelection("");
    setChecked(false);
    try {
      const result = await doctorApi.inspectFolder(path.trim());
      if (seq === sequence.current) setReport(result);
    } catch (e) {
      if (seq === sequence.current) setError(String(e));
    } finally {
      if (seq === sequence.current) setBusy(false);
    }
  }
  const candidate = report?.candidates.find(c => c.executablePath === selection);
  function useSelection() {
    if (!report || !candidate || !checked || busy) return;
    onUse({
      workingDir: report.workingDir, name: report.suggestedName, executablePath: candidate.executablePath,
      javaPath: candidate.suggestedJavaPath, port: report.port, xmsMb: report.xmsMb, xmxMb: report.xmxMb,
      launchMode: candidate.launchMode, forgeLaunch: candidate.forgeLaunch, coreMetadata: candidate.coreMetadata ?? null,
    });
  }
  return (
    <div role="dialog" aria-modal="true" aria-labelledby="import-title" className="fixed inset-0 z-[70] bg-black/80 flex items-center justify-center p-4">
      <section className="w-full max-w-[750px] max-h-[92vh] border border-[#293340] rounded bg-[#11151B] shadow-xl flex flex-col overflow-hidden">
        <header className="p-3 flex items-center justify-between border-b border-[#293340] bg-[#171C24]">
          <div>
            <h2 id="import-title" className="font-semibold text-sm text-[#F8FAFC]">Импорт существующего сервера</h2>
            <p className="text-[11px] text-[#94A3B8]">Укажите папку. ServerDock предложит ядро, порт и настройки запуска.</p>
          </div>
          <button type="button" className={secondary} aria-label="Закрыть импорт" onClick={onClose}><X className="w-4 h-4" /></button>
        </header>
        <div className="p-4 min-h-0 overflow-y-auto space-y-3">
          <label htmlFor="server-import-path" className="text-xs text-[#CBD5E1]">Рабочая папка сервера</label>
          <div className="flex items-center gap-2">
            <input id="server-import-path" value={path} onChange={event => changePath(event.target.value)} placeholder="E:\Servers\MyServer"
              className="min-w-0 flex-1 bg-[#0F1318] border border-[#293340] rounded p-2 text-sm text-[#E2E8F0]" />
            <button type="button" className={secondary} onClick={() => void browse()} aria-label="Выбрать папку"><FolderSearch className="w-4 h-4" /></button>
          </div>
          <button type="button" disabled={!path.trim() || busy} onClick={() => void scan()} className={primary + " flex items-center gap-2"}>
            {busy ? <RefreshCw className="w-4 h-4 animate-spin" /> : <Scan className="w-4 h-4" />}
            {busy ? "Осмотр папки..." : "Найти ядро и настройки"}
          </button>
          <p className="text-[11px] leading-relaxed text-[#94A3B8]">Файлы и мир остаются на месте. Неизвестные скрипты не запускаются и не читаются. Дубликат зарегистрированного сервера не импортируется.</p>
          {error && <p role="alert" className="rounded border border-red-800 bg-red-950/30 p-2.5 text-xs text-red-300">{error}</p>}
          {report && (
            <>
              <div className="grid gap-2 grid-cols-2 sm:grid-cols-4 text-xs">
                {[
                  ["Порт", String(report.port)],
                  ["Память (подсказка)", report.xmsMb + "–" + report.xmxMb + " МБ"],
                  ["Мир", report.worldFolder ?? "Не обнаружен"],
                  ["EULA", report.eulaAccepted === true ? "Принята ранее" : report.eulaAccepted === false ? "Не принята" : "Нет подтверждения"],
                ].map(([label, value]) => (
                  <div key={label} className="border border-[#293340] bg-[#171C24] rounded p-2">
                    <div className="text-[10px] uppercase tracking-wide text-[#94A3B8]">{label}</div>
                    <div className="text-[#E2E8F0] mt-1 break-words">{value}</div>
                  </div>
                ))}
              </div>
              <h3 className="text-sm text-[#E2E8F0] font-medium">Выберите файл запуска</h3>
              {report.candidates.length === 0 && (
                <p className="text-xs text-amber-300">Распознанное серверное ядро не найдено. Закройте осмотр и выберите уже проверенный файл вручную или подготовьте новое ядро в отдельной папке.</p>
              )}
              {report.candidates.map(item => (
                <label key={item.executablePath} className={"flex items-start gap-2 rounded border p-3 cursor-pointer " + (selection === item.executablePath ? "border-[#38BDF8] bg-[#0C2F44]" : "border-[#293340] bg-[#171C24]")}>
                  <input type="radio" name="server-import-core" value={item.executablePath} checked={selection === item.executablePath}
                    onChange={() => { setSelection(item.executablePath); setChecked(false); }} className="mt-1 accent-[#38BDF8]" />
                  <div className="flex-1 min-w-0 space-y-1">
                    <div className="flex flex-wrap items-center justify-between gap-1">
                      <span className="text-sm text-[#E2E8F0] font-medium">
                        {item.provider ? providers[item.provider] : "Серверный JAR"} {item.minecraftVersion ?? "· версия неизвестна"}
                        {item.loaderVersion ? " · " + item.loaderVersion : ""}
                      </span>
                      <span className={"text-[10px] " + (item.confidence === "high" ? "text-emerald-300" : "text-amber-300")}>
                        {item.confidence === "high" ? "Уверенность высокая" : "Уверенность средняя"}
                      </span>
                    </div>
                    <span className="block text-xs text-[#CBD5E1] break-all font-mono">{item.executablePath}</span>
                    <p className="text-[11px] leading-relaxed text-[#94A3B8]">{item.reason}</p>
                    <p className="text-[11px] text-[#94A3B8]">
                      {item.minimumJava !== null ? "Java " + item.minimumJava + " (минимум / подсказка)" : "Требования к Java неизвестны"}
                      {item.suggestedJavaPath ? " · найдена подходящая установка" : " · проверьте Java в форме"}
                    </p>
                  </div>
                </label>
              ))}
              <details className="border border-[#293340] rounded p-2 text-xs">
                <summary className="cursor-pointer text-[#CBD5E1]">Подробности проверки ({report.checks.length})</summary>
                <div className="space-y-2 mt-2">{report.checks.map(item => <DoctorCheckRow key={item.id} item={item} />)}</div>
              </details>
              {candidate && (
                <label className="flex items-start gap-2 text-xs text-[#CBD5E1] border border-[#293340] rounded p-3">
                  <input type="checkbox" className="accent-[#38BDF8] mt-0.5" checked={checked} onChange={event => setChecked(event.target.checked)} />
                  <span>Подтверждаю выбранный путь и ядро. Заполнить форму создания профиля, не копировать и не менять существующий мир. Запуск и принятие EULA остаются отдельными действиями.</span>
                </label>
              )}
            </>
          )}
        </div>
        <footer className="p-3 bg-[#171C24] border-t border-[#293340] flex items-center justify-end gap-2">
          <button type="button" className={secondary} onClick={onClose}>Отмена</button>
          <button type="button" className={primary} disabled={!report || !candidate || !checked || busy} onClick={useSelection}>Заполнить форму сервера</button>
        </footer>
      </section>
    </div>
  );
}

