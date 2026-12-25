import React from "react";
import { X } from "lucide-react";

interface ConfirmModalProps {
  open: boolean;
  title: string;
  description: React.ReactNode;
  confirmLabel: string;
  confirmTone?: "red" | "amber" | "sky";
  onConfirm: () => void;
  onCancel: () => void;
}

export const ConfirmModal: React.FC<ConfirmModalProps> = ({
  open,
  title,
  description,
  confirmLabel,
  confirmTone = "red",
  onConfirm,
  onCancel,
}) => {
  if (!open) return null;

  const btnTone =
    confirmTone === "red"
      ? "bg-[#7F1D1D]/50 hover:bg-[#7F1D1D]/80 border-[#EF4444]/60 text-[#FCA5A5]"
      : confirmTone === "amber"
      ? "bg-[#78350F]/50 hover:bg-[#78350F]/80 border-[#F59E0B]/60 text-[#FDE68A]"
      : "bg-[#0C4A6E]/60 hover:bg-[#0C4A6E]/90 border-[#38BDF8]/60 text-[#BAE6FD]";

  return (
    <div className="fixed inset-0 z-50 bg-black/70 flex items-center justify-center p-4">
      <div className="w-full max-w-md bg-[#11151B] border border-[#222A35] rounded-[4px] shadow-2xl overflow-hidden">
        <div className="px-4 py-3 border-b border-[#222A35] bg-[#171C24] flex items-center justify-between">
          <h3 className="text-sm font-semibold text-[#F8FAFC]">{title}</h3>
          <button
            onClick={onCancel}
            className="text-[#64748B] hover:text-[#E2E8F0] transition-colors"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="p-4 text-xs text-[#CBD5E1]">{description}</div>

        <div className="px-4 py-3 border-t border-[#222A35] bg-[#090B0E]/50 flex items-center justify-end gap-2">
          <button
            onClick={onCancel}
            className="h-8 px-3 rounded-[4px] bg-[#171C24] hover:bg-[#1E2530] border border-[#222A35] text-xs text-[#CBD5E1]"
          >
            Отмена
          </button>
          <button
            onClick={onConfirm}
            className={`h-8 px-3.5 rounded-[4px] border text-xs font-medium transition-colors ${btnTone}`}
          >
            {confirmLabel}
          </button>
        </div>
      </div>
    </div>
  );
};
