import React, { useState } from "react";
import { SlidersHorizontal, Copy } from "lucide-react";
import type { ServerType, ServerView } from "../../types/server";

export interface SafeProfileTemplate {
  serverType: ServerType;
  javaPath: string | null;
  xmsMb: number;
  xmxMb: number;
  useAikarFlags: boolean;
}

interface Props {
  servers: ServerView[];
  disabled?: boolean;
  onApply: (value: SafeProfileTemplate) => void;
}

const PRESETS: { id: string; label: string; detail: string; value: SafeProfileTemplate }[] = [
  { id: "light", label: "Лёгкий Minecraft", detail: "1–2 ГБ, небольшая компания",
    value: { serverType: "minecraft", javaPath: null, xmsMb: 1024, xmxMb: 2048, useAikarFlags: false } },
  { id: "standard", label: "Обычный Minecraft", detail: "2–4 ГБ, универсальный старт",
    value: { serverType: "minecraft", javaPath: null, xmsMb: 2048, xmxMb: 4096, useAikarFlags: false } },
  { id: "modded", label: "Minecraft с модами", detail: "4–8 ГБ, ориентир для тяжёлых сборок",
    value: { serverType: "minecraft", javaPath: null, xmsMb: 4096, xmxMb: 8192, useAikarFlags: false } },
  { id: "custom", label: "Свой исполняемый файл", detail: "Без параметров JVM",
    value: { serverType: "custom", javaPath: null, xmsMb: 1024, xmxMb: 4096, useAikarFlags: false } },
];

export const ProfileTemplatePicker: React.FC<Props> = ({ servers, disabled = false, onApply }) => {
  const [selected, setSelected] = useState("");
  const [applied, setApplied] = useState(false);

  const preset = PRESETS.find(p => selected === p.id);
  const from = servers.find(s => selected === "profile:" + s.profile.id)?.profile;
  const selectedTemplate: SafeProfileTemplate | null = preset?.value ?? (from ? {
    serverType: from.serverType,
    javaPath: from.serverType === "minecraft" ? from.javaPath : null,
    xmsMb: from.xmsMb,
    xmxMb: from.xmxMb,
    useAikarFlags: from.serverType === "minecraft" && from.useAikarFlags,
  } : null);

  return (
    <section className="rounded border border-[#263241] bg-[#111821] p-3 space-y-2.5">
      <div className="flex items-center gap-2 text-xs font-semibold text-[#E2E8F0]">
        <SlidersHorizontal className="w-4 h-4 text-[#38BDF8]" />
        Шаблон настроек
      </div>
      <p className="text-[11px] leading-relaxed text-[#94A3B8]">
        Заполните безопасные параметры RAM, Java и типа сервера. Папка, ядро, порт,
        команды, данные мира и принятие EULA не копируются.
      </p>
      <div className="flex items-center gap-2">
        <select
          value={selected}
          disabled={disabled}
          aria-label="Шаблон настроек сервера"
          onChange={e => { setSelected(e.target.value); setApplied(false); }}
          className="min-w-0 flex-1 h-9 px-2 bg-[#090B0E] border border-[#263241] rounded text-xs text-[#E2E8F0]"
        >
          <option value="">Не использовать шаблон</option>
          <optgroup label="Готовые пресеты">
            {PRESETS.map(p => <option key={p.id} value={p.id}>{p.label}</option>)}
          </optgroup>
          {servers.length > 0 && (
            <optgroup label="Настройки существующего профиля">
              {servers.map(s => (
                <option key={s.profile.id} value={"profile:" + s.profile.id}>
                  {s.profile.name} ({s.profile.serverType === "minecraft" ? "Minecraft" : "Custom"})
                </option>
              ))}
            </optgroup>
          )}
        </select>
        <button
          type="button"
          disabled={disabled || !selectedTemplate}
          onClick={() => {
            if (selectedTemplate) { onApply({ ...selectedTemplate }); setApplied(true); }
          }}
          className="h-9 shrink-0 rounded px-2.5 flex items-center gap-1.5 text-xs font-medium text-[#E2E8F0] bg-[#172B3B] border border-[#38BDF8]/50 hover:bg-[#203B50] disabled:opacity-40"
        >
          <Copy className="w-3.5 h-3.5" />
          Применить
        </button>
      </div>
      {selectedTemplate && (
        <div className="text-[11px] text-[#94A3B8]" role="status">
          {selectedTemplate.serverType === "minecraft"
            ? (preset?.detail ?? ("RAM " + selectedTemplate.xmsMb + "–" + selectedTemplate.xmxMb + " МБ"))
            : "Параметры Java не используются"}
          {applied && <span className="ml-2 text-[#4ADE80]">Применено, можно настроить вручную.</span>}
        </div>
      )}
    </section>
  );
};
