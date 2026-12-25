import React, { useEffect, useState } from "react";
import { AlertCircle, FileCode2, RefreshCw, Save } from "lucide-react";
import type { ConfigFileMeta } from "../../types/server";
import { api } from "../../lib/tauri";
import { formatBytes } from "../../lib/formatters";

interface RawConfigEditorProps {
  serverId: string;
  onNotify: (msg: string, isError?: boolean) => void;
}

export const RawConfigEditor: React.FC<RawConfigEditorProps> = ({
  serverId,
  onNotify,
}) => {
  const [files, setFiles] = useState<ConfigFileMeta[]>([]);
  const [selectedPath, setSelectedPath] = useState<string>("");
  const [content, setContent] = useState<string>("");
  const [originalContent, setOriginalContent] = useState<string>("");
  const [fileFilter, setFileFilter] = useState("");
  const [loadingFiles, setLoadingFiles] = useState(false);
  const [loadingContent, setLoadingContent] = useState(false);
  const [saving, setSaving] = useState(false);

  const loadFiles = async () => {
    setLoadingFiles(true);
    try {
      const list = await api.listConfigFiles(serverId);
      setFiles(list);
      if (list.length > 0 && !list.some((f) => f.relativePath === selectedPath)) {
        const preferred =
          list.find((f) => f.relativePath === "server.properties") ?? list[0];
        setSelectedPath(preferred.relativePath);
      }
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      setLoadingFiles(false);
    }
  };

  useEffect(() => {
    setSelectedPath("");
    setContent("");
    setOriginalContent("");
    void loadFiles();
  }, [serverId]);

  useEffect(() => {
    if (!selectedPath) return;
    setLoadingContent(true);
    api
      .readRawConfig(serverId, selectedPath)
      .then((text) => {
        setContent(text);
        setOriginalContent(text);
      })
      .catch((e) => onNotify(String(e), true))
      .finally(() => setLoadingContent(false));
  }, [serverId, selectedPath]);

  const handleSave = async () => {
    if (!selectedPath) return;
    setSaving(true);
    try {
      await api.writeRawConfig(serverId, selectedPath, content);
      setOriginalContent(content);
      onNotify(`Файл ${selectedPath} сохранён.`);
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      setSaving(false);
    }
  };

  const dirty = content !== originalContent;
  const visibleFiles = files.filter((f) =>
    f.relativePath.toLowerCase().includes(fileFilter.trim().toLowerCase())
  );

  return (
    <div className="h-full min-h-[420px] grid grid-cols-12 gap-3">
      {/* File tree list */}
      <div className="col-span-4 lg:col-span-3 bg-[#11151B] border border-[#222A35] rounded-[4px] flex flex-col overflow-hidden">
        <div className="p-2.5 border-b border-[#222A35] space-y-2">
          <div className="flex items-center justify-between">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-[#94A3B8]">
              Файлы ({files.length})
            </span>
            <button
              onClick={() => void loadFiles()}
              className="text-[#64748B] hover:text-[#38BDF8] transition-colors"
              title="Пересканировать"
            >
              <RefreshCw
                className={`w-3.5 h-3.5 ${loadingFiles ? "animate-spin" : ""}`}
              />
            </button>
          </div>
          <input
            type="text"
            value={fileFilter}
            onChange={(e) => setFileFilter(e.target.value)}
            placeholder="Поиск файла..."
            className="w-full h-7 px-2.5 rounded-[4px] bg-[#090B0E] border border-[#222A35] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#E2E8F0]"
          />
        </div>

        <div className="flex-1 overflow-y-auto p-1.5 space-y-0.5">
          {visibleFiles.length === 0 ? (
            <div className="p-4 text-center text-xs text-[#64748B]">
              Конфиги не найдены
            </div>
          ) : (
            visibleFiles.map((file) => {
              const active = file.relativePath === selectedPath;
              return (
                <button
                  key={file.relativePath}
                  onClick={() => setSelectedPath(file.relativePath)}
                  className={`w-full px-2.5 py-2 rounded-[4px] text-left flex items-center justify-between gap-2 transition-colors ${
                    active
                      ? "bg-[#171C24] border border-[#38BDF8]/50 text-[#F8FAFC]"
                      : "border border-transparent hover:bg-[#171C24]/60 text-[#CBD5E1]"
                  }`}
                >
                  <div className="flex items-center gap-2 min-w-0">
                    <FileCode2 className="w-3.5 h-3.5 text-[#38BDF8] shrink-0" />
                    <span className="text-xs mono-metric truncate">
                      {file.relativePath}
                    </span>
                  </div>
                  <span className="text-[10px] mono-metric text-[#64748B] shrink-0">
                    {formatBytes(file.sizeBytes)}
                  </span>
                </button>
              );
            })
          )}
        </div>
      </div>

      {/* Editor pane */}
      <div className="col-span-8 lg:col-span-9 bg-[#11151B] border border-[#222A35] rounded-[4px] flex flex-col overflow-hidden">
        <div className="px-3.5 py-2 border-b border-[#222A35] bg-[#171C24]/50 flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <span className="text-xs font-medium mono-metric text-[#F8FAFC] truncate">
              {selectedPath || "Выберите файл слева"}
            </span>
            {dirty && (
              <span className="text-[10px] px-1.5 py-0.5 rounded-[2px] bg-[#F59E0B]/15 border border-[#F59E0B]/40 text-[#FBBF24]">
                UNSAVED
              </span>
            )}
          </div>

          <div className="flex items-center gap-3">
            <span className="text-[11px] text-[#FBBF24] flex items-center gap-1">
              <AlertCircle className="w-3.5 h-3.5" />
              <span>Изменения применятся после перезапуска</span>
            </span>
            <button
              disabled={!selectedPath || !dirty || saving}
              onClick={() => void handleSave()}
              className="h-7 px-3 rounded-[4px] bg-[#0C4A6E]/70 hover:bg-[#0C4A6E] disabled:opacity-40 disabled:pointer-events-none border border-[#38BDF8]/60 text-xs font-medium text-[#F8FAFC] flex items-center gap-1.5"
            >
              <Save className="w-3.5 h-3.5" />
              <span>{saving ? "Сохранение..." : "Сохранить"}</span>
            </button>
          </div>
        </div>

        <textarea
          value={loadingContent ? "Загрузка файла..." : content}
          disabled={!selectedPath || loadingContent}
          onChange={(e) => setContent(e.target.value)}
          spellCheck={false}
          className="flex-1 w-full p-4 bg-[#090B0E] text-xs mono-metric text-[#E2E8F0] outline-none resize-none leading-relaxed"
        />
      </div>
    </div>
  );
};
