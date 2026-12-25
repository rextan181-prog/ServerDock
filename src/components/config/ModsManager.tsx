import React, { useEffect, useMemo, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { Package, Plus, RefreshCw, Search, Trash2 } from "lucide-react";
import type { ModEntry } from "../../types/server";
import { api } from "../../lib/tauri";
import { formatBytes } from "../../lib/formatters";
import { ConfirmModal } from "../modals/ConfirmModal";

interface ModsManagerProps {
  serverId: string;
  readOnly?: boolean;
  onNotify: (msg: string, isError?: boolean) => void;
}

export const ModsManager: React.FC<ModsManagerProps> = ({
  serverId,
  readOnly = false,
  onNotify,
}) => {
  const [mods, setMods] = useState<ModEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [mutating, setMutating] = useState(false);
  const [search, setSearch] = useState("");
  const [folderFilter, setFolderFilter] = useState<"all" | "mods" | "plugins">(
    "all"
  );
  const [deleteTarget, setDeleteTarget] = useState<ModEntry | null>(null);

  const loadMods = async () => {
    setLoading(true);
    try {
      const list = await api.listMods(serverId);
      setMods(list);
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void loadMods();
  }, [serverId]);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return mods.filter((m) => {
      if (folderFilter !== "all" && m.folder !== folderFilter) return false;
      if (q && !m.fileName.toLowerCase().includes(q)) return false;
      return true;
    });
  }, [mods, search, folderFilter]);

  const handleToggle = async (mod: ModEntry) => {
    if (readOnly || mutating) return; setMutating(true);
    try {
      const updated = await api.toggleMod(serverId, mod.folder, mod.fileName);
      setMods((prev) =>
        prev.map((m) =>
          m.folder === mod.folder && m.fileName === mod.fileName ? updated : m
        )
      );
    } catch (e) {
      onNotify(String(e), true);
    } finally { setMutating(false); }
  };

  const handleAddJar = async (folder: "mods" | "plugins") => {
    if (readOnly || mutating) return;
    const selected = await openDialog({
      directory: false,
      multiple: true,
      title: `Добавить .jar файлы в ${folder}/`,
      filters: [{ name: "JAR Plugins / Mods", extensions: ["jar"] }],
    });
    if (!selected) return;
    const paths = Array.isArray(selected) ? selected : [selected];
    if (paths.length === 0) return;
    setMutating(true);
    try {
      const next = await api.addMods(serverId, folder, paths);
      setMods(next);
      onNotify(`Добавлено файлов: ${paths.length} в ${folder}/`);
    } catch (e) {
      onNotify(String(e), true);
    } finally { setMutating(false); }
  };

  const handleDelete = async () => {
    if (!deleteTarget || readOnly || mutating) return; setMutating(true);
    const target = deleteTarget;
    setDeleteTarget(null);
    try {
      await api.deleteMod(serverId, target.folder, target.fileName);
      setMods((prev) =>
        prev.filter(
          (m) => !(m.folder === target.folder && m.fileName === target.fileName)
        )
      );
      onNotify(`Удалён файл ${target.fileName}`);
    } catch (e) {
      onNotify(String(e), true);
    } finally { setMutating(false); }
  };

  return (
    <div className="space-y-3">
      {readOnly && <p role="status" className="rounded border border-[#F59E0B]/40 bg-[#F59E0B]/10 px-3 py-2 text-xs text-[#FCD34D]">Сервер работает. Остановите его, чтобы безопасно изменить моды или плагины.</p>}
      {/* Toolbar */}
      <div className="p-3 rounded-[4px] bg-[#11151B] border border-[#222A35] flex flex-wrap items-center justify-between gap-2.5">
        <div className="flex items-center gap-2">
          <div className="relative">
            <Search className="w-3.5 h-3.5 text-[#64748B] absolute left-2.5 top-1/2 -translate-y-1/2" />
            <input
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Поиск мода или плагина..."
              className="h-8 w-56 pl-8 pr-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs text-[#E2E8F0]"
            />
          </div>

          <div className="flex items-center rounded-[4px] bg-[#090B0E] border border-[#222A35] p-0.5">
            {(["all", "mods", "plugins"] as const).map((f) => (
              <button
                key={f}
                onClick={() => setFolderFilter(f)}
                className={`px-2.5 py-1 rounded-[2px] text-[11px] font-medium uppercase ${
                  folderFilter === f
                    ? "bg-[#171C24] text-[#F8FAFC]"
                    : "text-[#64748B] hover:text-[#CBD5E1]"
                }`}
              >
                {f}
              </button>
            ))}
          </div>
        </div>

        <div className="flex items-center gap-2">
          <button
            onClick={() => void loadMods()}
            className="h-8 px-2.5 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] text-xs text-[#CBD5E1] flex items-center gap-1.5"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${loading ? "animate-spin" : ""}`} />
          </button>
          <button
            onClick={() => void handleAddJar("mods")}
            disabled={readOnly || mutating}
            className="h-8 px-3 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] hover:border-[#38BDF8]/60 text-xs font-medium text-[#E2E8F0] flex items-center gap-1.5"
          >
            <Plus className="w-3.5 h-3.5 text-[#38BDF8]" />
            <span>Add .jar → mods/</span>
          </button>
          <button
            onClick={() => void handleAddJar("plugins")}
            disabled={readOnly || mutating}
            className="h-8 px-3 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] hover:border-[#22C55E]/60 text-xs font-medium text-[#E2E8F0] flex items-center gap-1.5"
          >
            <Plus className="w-3.5 h-3.5 text-[#22C55E]" />
            <span>Add .jar → plugins/</span>
          </button>
        </div>
      </div>

      {/* Mods/Plugins table */}
      <div className="bg-[#11151B] border border-[#222A35] rounded-[4px] overflow-hidden">
        {filtered.length === 0 ? (
          <div className="p-8 text-center text-xs text-[#64748B]">
            {mods.length === 0
              ? "В папках mods/ и plugins/ пока нет .jar файлов."
              : "Совпадений по фильтру не найдено."}
          </div>
        ) : (
          <div className="divide-y divide-[#222A35]">
            {filtered.map((mod) => (
              <div
                key={`${mod.folder}/${mod.fileName}`}
                className="px-4 py-2.5 flex items-center justify-between gap-3 hover:bg-[#171C24]/50 transition-colors"
              >
                <div className="flex items-center gap-3 min-w-0">
                  <Package
                    className={`w-4 h-4 shrink-0 ${
                      mod.enabled ? "text-[#22C55E]" : "text-[#64748B]"
                    }`}
                  />
                  <div className="min-w-0">
                    <div className="flex items-center gap-2">
                      <span
                        className={`text-xs font-medium mono-metric truncate ${
                          mod.enabled
                            ? "text-[#F8FAFC]"
                            : "text-[#64748B] line-through"
                        }`}
                      >
                        {mod.displayName}
                      </span>
                      <span className="text-[10px] px-1.5 py-0.5 rounded-[2px] bg-[#090B0E] border border-[#222A35] mono-metric text-[#94A3B8]">
                        {mod.folder}/
                      </span>
                    </div>
                    <div className="mt-0.5 flex items-center gap-3 text-[11px] mono-metric text-[#64748B]">
                      <span>{mod.fileName}</span>
                      <span>•</span>
                      <span>{formatBytes(mod.sizeBytes)}</span>
                      <span>•</span>
                      <span>{mod.modifiedAt}</span>
                    </div>
                  </div>
                </div>

                <div className="flex items-center gap-2 shrink-0">
                  <button
                    onClick={() => void handleToggle(mod)}
            disabled={readOnly || mutating}
                    className={`h-7 px-3 rounded-[4px] border text-[11px] font-semibold mono-metric transition-colors ${
                      mod.enabled
                        ? "bg-[#22C55E]/15 border-[#22C55E]/60 text-[#4ADE80]"
                        : "bg-[#090B0E] border-[#222A35] text-[#64748B] hover:text-[#CBD5E1]"
                    }`}
                  >
                    {mod.enabled ? "ENABLED" : "DISABLED"}
                  </button>

                  <button
                    onClick={() => setDeleteTarget(mod)}
            disabled={readOnly || mutating}
                    className="h-7 px-2 rounded-[4px] bg-[#090B0E] hover:bg-[#7F1D1D]/30 border border-[#222A35] hover:border-[#EF4444]/50 text-[#64748B] hover:text-[#F87171]"
                    title="Удалить файл"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>

      <ConfirmModal
        open={deleteTarget !== null}
        title="Удаление мода / плагина"
        description={
          deleteTarget
            ? `Удалить файл ${deleteTarget.folder}/${deleteTarget.fileName}? Если вы хотите просто временно отключить его, используйте переключатель ENABLED/DISABLED.`
            : ""
        }
        confirmLabel="Удалить"
        confirmTone="red"
        onConfirm={() => void handleDelete()}
        onCancel={() => setDeleteTarget(null)}
      />
    </div>
  );
};
