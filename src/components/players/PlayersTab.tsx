import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Ban, Check, ChevronRight, Package, RefreshCw, Search, ShieldCheck, UserPlus, Users } from "lucide-react";
import { playersApi } from "../../lib/playersApi";
import type { InventorySnapshot, PlayerAction, PlayerActionResult, PlayerRow, PlayersSnapshot } from "../../lib/playersApi";
import type { ServerView } from "../../types/server";
import { ConfirmModal } from "../modals/ConfirmModal";

interface PlayersTabProps {
  server: ServerView;
}

interface PendingAction {
  action: PlayerAction;
  name: string;
  uuid: string | null;
}

type Filter = "all" | "online" | "offline";

const btn = "h-8 px-3 rounded border border-border-subtle bg-bg-elevated text-xs text-[#CBD5E1] hover:border-accent-primary/60 disabled:opacity-40 disabled:cursor-not-allowed";
const actionLabels: Record<PlayerAction, string> = {
  whitelistAdd: "Добавить в whitelist",
  whitelistRemove: "Удалить из whitelist",
  kick: "Кикнуть игрока",
  ban: "Забанить игрока",
  pardon: "Разбанить игрока",
  op: "Выдать OP",
  deop: "Снять OP",
};
const actionDescriptions: Record<PlayerAction, string> = {
  whitelistAdd: "Игрок будет добавлен в список разрешённых подключений. Сам режим whitelist не изменится.",
  whitelistRemove: "Игрок будет удалён из списка разрешённых подключений.",
  kick: "Текущее подключение игрока будет завершено. Повторный вход не запрещается.",
  ban: "Игроку будет запрещено снова подключаться к этому серверу до снятия бана.",
  pardon: "Запись игрока будет удалена из бан-листа этого сервера.",
  op: "Игрок получит права оператора Minecraft на этом сервере, включая доступ к административным командам.",
  deop: "Права оператора Minecraft у игрока будут отозваны.",
};

function validName(name: string) {
  return /^[A-Za-z0-9_]{1,16}$/.test(name);
}

function normalizedName(name: string) {
  return name.toLowerCase();
}

function slotLabel(slot: number): string {
  if (slot < 9) return "Хотбар " + (slot + 1);
  if (slot < 36) return "Инвентарь " + (slot - 8);
  if (slot === 100) return "Ботинки";
  if (slot === 101) return "Поножи";
  if (slot === 102) return "Нагрудник";
  if (slot === 103) return "Шлем";
  if (slot === 150) return "Вторая рука";
  return "Слот " + slot;
}

function membershipText(v: boolean | null, label: string) {
  return v === null ? label + ": неизвестно" : v ? label + ": да" : label + ": нет";
}

function MembershipBadge({ value, label, activeTone = "sky" }: {
  value: boolean | null;
  label: string;
  activeTone?: "sky" | "red" | "amber";
}) {
  const active = activeTone === "red" ? "border-red-500/40 text-red-300 bg-red-950/25"
    : activeTone === "amber" ? "border-amber-500/40 text-amber-300 bg-amber-950/25"
    : "border-sky-500/40 text-sky-300 bg-sky-950/25";
  return <span title={membershipText(value, label)} className={"inline-flex px-1.5 py-0.5 border rounded text-[10px] whitespace-nowrap " + (
    value === true ? active : "border-border-subtle text-[#64748B]"
  )}>{label}{value === null ? " ?" : value ? " ✓" : " —"}</span>;
}

export const PlayersTab: React.FC<PlayersTabProps> = ({ server }) => {
  const serverId = server.profile.id;
  const isMinecraft = server.profile.serverType === "minecraft";
  const [snapshot, setSnapshot] = useState<PlayersSnapshot | null>(null);
  const [filter, setFilter] = useState<Filter>("all");
  const [query, setQuery] = useState("");
  const [newName, setNewName] = useState("");
  const [selectedName, setSelectedName] = useState<string | null>(null);
  const [inventory, setInventory] = useState<InventorySnapshot | null>(null);
  const [inventoryLoading, setInventoryLoading] = useState(false);
  const [inventoryError, setInventoryError] = useState("");
  const [listLoading, setListLoading] = useState(false);
  const [listError, setListError] = useState("");
  const [pendingAction, setPendingAction] = useState<PendingAction | null>(null);
  const [acting, setActing] = useState(false);
  const [actionResult, setActionResult] = useState<PlayerActionResult | null>(null);
  const [actionError, setActionError] = useState("");

  const listSeq = useRef(0);
  const inventorySeq = useRef(0);
  const actionSeq = useRef(0);
  const actionInFlight = useRef(false);
  const mounted = useRef(true);
  const activeServerId = useRef(serverId);
  activeServerId.current = serverId;
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      listSeq.current += 1;
      inventorySeq.current += 1;
      actionSeq.current += 1;
    };
  }, []);

  const loadList = useCallback(async () => {
    if (!isMinecraft) return;
    const seq = ++listSeq.current;
    setListLoading(true);
    setListError("");
    try {
      const row = await playersApi.list(serverId);
      if (mounted.current && activeServerId.current === serverId && listSeq.current === seq) {
        setSnapshot(row);
        setSelectedName(prev => prev && row.players.some(p => normalizedName(p.name) === prev) ? prev : null);
      }
    } catch (e) {
      if (mounted.current && activeServerId.current === serverId && listSeq.current === seq) {
        setListError(String(e));
        setSnapshot(null);
        setSelectedName(null);
      }
    } finally {
      if (mounted.current && activeServerId.current === serverId && listSeq.current === seq) setListLoading(false);
    }
  }, [serverId, isMinecraft]);

  useEffect(() => {
    setSnapshot(null);
    setSelectedName(null);
    setPendingAction(null);
    setActionResult(null);
    setActionError("");
    setNewName("");
    setInventory(null);
    setInventoryError("");
    setInventoryLoading(false);
    inventorySeq.current += 1;
    actionSeq.current += 1;
    actionInFlight.current = false;
    setActing(false);
  }, [serverId]);
  const onlineKey = server.onlinePlayers.join("|");
  useEffect(() => { void loadList(); }, [loadList, server.status, onlineKey]);

  const selected = snapshot?.players.find(p => normalizedName(p.name) === selectedName) ?? null;
  const selectedUuid = selected?.uuid ?? null;
  useEffect(() => {
    inventorySeq.current += 1;
    setInventory(null);
    setInventoryError("");
    setInventoryLoading(false);
    setPendingAction(null);
  }, [serverId, selectedName, selectedUuid]);

  const visible = useMemo(() => {
    const term = query.trim().toLowerCase();
    return (snapshot?.players ?? []).filter(row =>
      (filter === "all" || (filter === "online" ? row.online : !row.online))
        && (!term || row.name.toLowerCase().includes(term) || row.uuid?.includes(term)));
  }, [snapshot, filter, query]);

  const canModerate = Boolean(snapshot?.serverOnline && server.status === "online" && !acting && !listLoading);
  const currentCount = snapshot?.players.filter(p => p.online).length ?? 0;
  const cachedCount = (snapshot?.players.length ?? 0) - currentCount;

  async function loadInventory(row: PlayerRow) {
    if (!row.uuid || row.identityConflict) return;
    const seq = ++inventorySeq.current;
    const id = serverId;
    setInventoryLoading(true);
    setInventoryError("");
    setInventory(null);
    try {
      const result = await playersApi.inventory(id, row.name, row.uuid);
      if (mounted.current && activeServerId.current === id && inventorySeq.current === seq) setInventory(result);
    } catch (e) {
      if (mounted.current && activeServerId.current === id && inventorySeq.current === seq) setInventoryError(String(e));
    } finally {
      if (mounted.current && activeServerId.current === id && inventorySeq.current === seq) setInventoryLoading(false);
    }
  }

  function propose(action: PlayerAction, row: PlayerRow) {
    if (!canModerate || row.identityConflict || !validName(row.name)) return;
    setPendingAction({ action, name: row.name, uuid: row.uuid });
  }

  function addToWhitelist() {
    const name = newName.trim();
    if (!canModerate || !validName(name)) return;
    const existing = snapshot?.players.find(row => normalizedName(row.name) === normalizedName(name));
    if (existing?.identityConflict) {
      setActionError("Имя неоднозначно в локальных записях. Обновите список или исправьте локальные записи Minecraft.");
      return;
    }
    setPendingAction({ action: "whitelistAdd", name: existing?.name ?? name, uuid: existing?.uuid ?? null });
  }

  async function confirmAction() {
    const chosen = pendingAction;
    if (!chosen || actionInFlight.current || !canModerate) return;
    actionInFlight.current = true;
    const seq = ++actionSeq.current;
    const id = serverId;
    setPendingAction(null);
    setActing(true);
    setActionError("");
    setActionResult(null);
    try {
      const result = await playersApi.moderate(id, chosen.action, chosen.name, chosen.uuid, true);
      if (mounted.current && activeServerId.current === id && actionSeq.current === seq) {
        setActionResult(result);
        if (chosen.action === "whitelistAdd" && result.status !== "sentUnconfirmed") setNewName("");
        await loadList();
      }
    } catch (e) {
      if (mounted.current && activeServerId.current === id && actionSeq.current === seq) setActionError(String(e));
    } finally {
      if (mounted.current && activeServerId.current === id && actionSeq.current === seq) {
        setActing(false);
        actionInFlight.current = false;
      }
    }
  }

  if (!isMinecraft) return (
    <div className="h-full flex items-center justify-center text-sm text-[#94A3B8]">
      Управление игроками доступно для профилей Minecraft Java.
    </div>
  );

  return (
    <section className="h-full min-h-0 overflow-y-auto space-y-3 pr-1">
      <header className="flex flex-wrap justify-between items-center gap-2">
        <div>
          <div className="flex items-center gap-2"><Users className="w-4 h-4 text-accent-primary" /><h2 className="text-sm font-semibold text-[#F8FAFC]">Игроки</h2></div>
          <p className="mt-1 text-[11px] text-[#94A3B8]">
            Онлайн по событиям сервера, офлайн — по его локальным записям. Данные модов/плагинов могут отличаться.
          </p>
        </div>
        <button type="button" className={btn + " flex items-center gap-2"} disabled={listLoading || acting} onClick={() => void loadList()}>
          <RefreshCw className={"w-3.5 h-3.5 " + (listLoading ? "animate-spin" : "")} /> Обновить
        </button>
      </header>

      <div className="grid grid-cols-2 sm:grid-cols-3 gap-2">
        <div className="bg-bg-panel border border-border-subtle rounded p-3">
          <div className="text-[11px] text-[#94A3B8]">Онлайн</div>
          <div className="text-xl font-mono text-status-online">{snapshot ? currentCount : "—"}</div>
        </div>
        <div className="bg-bg-panel border border-border-subtle rounded p-3">
          <div className="text-[11px] text-[#94A3B8]">Известные, не в сети</div>
          <div className="text-xl font-mono text-[#CBD5E1]">{snapshot ? cachedCount : "—"}</div>
        </div>
        <div className="bg-bg-panel border border-border-subtle rounded p-3 col-span-2 sm:col-span-1">
          <div className="text-[11px] text-[#94A3B8]">Whitelist (server.properties)</div>
          <div className={"mt-1 text-sm font-medium " + (snapshot?.whitelistEnabled ? "text-status-online" : "text-[#CBD5E1]")}>
            {snapshot?.whitelistEnabled == null ? "Не определён" : snapshot.whitelistEnabled ? "Включён" : "Выключен"}
          </div>
        </div>
      </div>

      <div className="bg-bg-panel border border-border-subtle rounded p-3 flex flex-wrap items-end gap-2">
        <label className="flex-1 min-w-[160px] text-[11px] text-[#94A3B8]">
          Добавить игрока в whitelist
          <input value={newName} onChange={e => setNewName(e.target.value)} maxLength={16}
            placeholder="Имя Minecraft" className="mt-1 block w-full h-8 px-2 bg-bg-app border border-border-subtle rounded text-xs text-[#E2E8F0]" />
        </label>
        <button type="button" className={btn + " flex items-center gap-1.5"} disabled={!canModerate || !validName(newName.trim())}
          onClick={addToWhitelist}><UserPlus className="w-3.5 h-3.5" /> Добавить</button>
        {!canModerate && server.status !== "online" && <span className="text-[11px] text-[#94A3B8]">Команды доступны только на запущенном сервере.</span>}
      </div>

      {listError && <p role="alert" className="text-xs border border-red-500/40 bg-red-950/25 text-red-200 p-2 rounded">{listError}</p>}
      {actionError && <p role="alert" className="text-xs border border-red-500/40 bg-red-950/25 text-red-200 p-2 rounded">{actionError}</p>}
      {actionResult && <p role="status" className={"text-xs p-2 rounded border " + (
        actionResult.status === "sentUnconfirmed" ? "border-amber-500/40 text-amber-200 bg-amber-950/25" : "border-green-500/40 text-green-200 bg-green-950/25"
      )}>{actionResult.playerName}: {actionResult.message}</p>}

      <div className="grid gap-3 xl:grid-cols-[minmax(280px,1fr)_minmax(340px,1.3fr)]">
        <div className="min-w-0 bg-bg-panel border border-border-subtle rounded">
          <div className="p-3 border-b border-border-subtle flex flex-col gap-2">
            <label className="flex items-center gap-2 bg-bg-app border border-border-subtle rounded px-2 h-8">
              <Search className="w-3.5 h-3.5 text-[#64748B]" />
              <input aria-label="Поиск игрока" placeholder="Поиск имени или UUID" value={query} onChange={e => setQuery(e.target.value)}
                className="bg-transparent outline-none text-xs text-[#E2E8F0] w-full min-w-0" />
            </label>
            <div className="flex flex-wrap gap-1">
              {(["all", "online", "offline"] as Filter[]).map(value =>
                <button type="button" key={value} aria-pressed={filter === value} onClick={() => setFilter(value)}
                  className={btn + " " + (filter === value ? "border-accent-primary/60 text-sky-300" : "")}>
                  {value === "all" ? "Все" : value === "online" ? "Онлайн" : "Офлайн"}
                </button>)}
            </div>
          </div>
          <div className="max-h-[440px] overflow-y-auto divide-y divide-border-subtle">
            {visible.map(row =>
              <button type="button" key={normalizedName(row.name)} onClick={() => setSelectedName(normalizedName(row.name))}
                aria-pressed={selectedName === normalizedName(row.name)} className={"w-full text-left px-3 py-2 flex items-center gap-2 " + (
                  selectedName === normalizedName(row.name) ? "bg-accent-muted/60" : "hover:bg-bg-elevated"
                )}>
                <span className={"w-2 h-2 rounded-full shrink-0 " + (row.online ? "bg-status-online" : "bg-status-offline")} />
                <span className="flex-1 min-w-0">
                  <span className="text-xs text-[#F8FAFC] font-medium block truncate">{row.name}</span>
                  <span className="text-[10px] text-[#94A3B8] block">
                    {row.identityConflict ? "Конфликт UUID" : row.online ? "В сети" : "Не наблюдается в сети"}
                  </span>
                </span>
                {row.operator === true && <ShieldCheck className="w-3.5 h-3.5 text-amber-400 shrink-0" aria-label="OP" />}
                {row.banned === true && <Ban className="w-3.5 h-3.5 text-red-400 shrink-0" aria-label="В бан-листе" />}
                {row.whitelisted === true && <Check className="w-3.5 h-3.5 text-sky-400 shrink-0" aria-label="Whitelist" />}
                <ChevronRight className="w-3.5 h-3.5 text-[#64748B] shrink-0" />
              </button>)}
            {!visible.length && <p className="p-4 text-xs text-[#94A3B8]">{listLoading ? "Читаю записи сервера…" : "Нет подходящих игроков."}</p>}
          </div>
        </div>

        <div className="min-w-0 bg-bg-panel border border-border-subtle rounded p-3 space-y-3">
          {!selected ? <div className="min-h-32 flex items-center justify-center text-xs text-[#94A3B8]">Выберите игрока в списке.</div> : <>
            <div className="space-y-1">
              <h3 className="font-semibold text-sm text-[#F8FAFC]">{selected.name}</h3>
              <p className="font-mono break-all text-[10px] text-[#94A3B8]">UUID: {selected.uuid ?? "не подтверждён"}</p>
              <div className="flex flex-wrap gap-1.5">
                <MembershipBadge value={selected.whitelisted} label="Whitelist" />
                <MembershipBadge value={selected.operator} label="OP" activeTone="amber" />
                <MembershipBadge value={selected.banned} label="Бан-лист" activeTone="red" />
              </div>
            </div>
            {selected.identityConflict ? <div className="text-xs text-amber-300 border border-amber-500/40 p-2 rounded">
              Локальные записи содержат конфликт имён/UUID. Управление и чтение инвентаря отключены, пока идентификация не будет однозначной.
            </div> : <>
              <div className="flex flex-wrap gap-1.5">
                <button type="button" className={btn} disabled={!canModerate || !selected.online} onClick={() => propose("kick", selected)}>Кикнуть</button>
                <button type="button" className={btn + " text-red-300"} disabled={!canModerate || !selected.uuid}
                  onClick={() => propose(selected.banned === true ? "pardon" : "ban", selected)}>
                  {selected.banned === true ? "Разбанить" : "Забанить"}
                </button>
                <button type="button" className={btn + " text-amber-300"} disabled={!canModerate || !selected.uuid}
                  onClick={() => propose(selected.operator === true ? "deop" : "op", selected)}>
                  {selected.operator === true ? "Снять OP" : "Выдать OP"}
                </button>
                <button type="button" className={btn} disabled={!canModerate || (selected.whitelisted === true && !selected.uuid)}
                  onClick={() => propose(selected.whitelisted === true ? "whitelistRemove" : "whitelistAdd", selected)}>
                  {selected.whitelisted === true ? "Удалить из whitelist" : "Добавить в whitelist"}
                </button>
              </div>
              <div className="border-t border-border-subtle pt-3 space-y-2">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2 text-xs font-medium text-[#E2E8F0]">
                    <Package className="w-4 h-4 text-accent-primary" /> Инвентарь (только просмотр)
                  </div>
                  <button type="button" className={btn} disabled={!selected.uuid || inventoryLoading}
                    onClick={() => void loadInventory(selected)}>
                    {inventoryLoading ? "Читаю…" : inventory ? "Обновить снимок" : "Посмотреть"}
                  </button>
                </div>
                <p className="text-[11px] text-[#94A3B8]">
                  Читается последнее сохранение playerdata текущего мира. Даже у онлайн-игрока это не текущий инвентарь в игре. Модовые хранилища и эндер-сундук не отображаются.
                </p>
                {!selected.uuid && <p className="text-[11px] text-amber-300">UUID игрока отсутствует; сохранение нельзя уверенно сопоставить.</p>}
                {inventoryError && <p role="alert" className="text-xs text-red-300">{inventoryError}</p>}
                {inventory && <>
                  <div className="text-[11px] text-[#94A3B8]">
                    Снимок: {inventory.savedAtMs == null ? "время неизвестно" : new Date(inventory.savedAtMs).toLocaleString("ru-RU")}
                    {inventory.dataVersion != null && <> · DataVersion {inventory.dataVersion}</>}
                  </div>
                  {inventory.skippedItems > 0 && <p className="text-[11px] text-amber-300">Не отображено неподдерживаемых/неоднозначных записей: {inventory.skippedItems}.</p>}
                  {!inventory.items.length ? <p className="text-xs text-[#94A3B8]">В сохраненном стандартном инвентаре нет отображаемых предметов.</p> :
                    <div className="grid grid-cols-2 sm:grid-cols-3 gap-1.5">
                      {inventory.items.map(item => <div key={item.slot} className="bg-bg-app border border-border-subtle p-2 rounded min-w-0 space-y-1">
                        <div className="text-[10px] text-[#94A3B8]">{slotLabel(item.slot)}</div>
                        <div className="text-[11px] text-[#E2E8F0] break-all font-mono">{item.itemId}</div>
                        <div className="text-xs text-accent-primary font-semibold">× {item.count}</div>
                      </div>)}
                    </div>}
                </>}
              </div>
            </>}
          </>}
        </div>
      </div>

      {snapshot && snapshot.warnings.length > 0 && <details className="bg-bg-panel border border-border-subtle p-3 rounded text-[11px] text-[#94A3B8]">
        <summary className="cursor-pointer">Примечания к локальным спискам ({snapshot.warnings.length})</summary>
        <ul className="mt-2 list-disc pl-4 space-y-1">{snapshot.warnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul>
      </details>}

      <ConfirmModal open={pendingAction !== null} title={pendingAction ? actionLabels[pendingAction.action] : ""}
        description={pendingAction ? <div className="space-y-2">
          <div><strong>{pendingAction.name}</strong> · сервер <strong>{server.profile.name}</strong></div>
          <div>{actionDescriptions[pendingAction.action]}</div>
          <div className="text-[#94A3B8]">Команда будет передана только управляемому процессу сервера; результат проверяется по его локальным записям.</div>
        </div> : null}
        confirmLabel="Подтвердить" confirmTone={pendingAction?.action === "op" ? "amber" : pendingAction?.action === "whitelistAdd" ? "sky" : "red"}
        onCancel={() => setPendingAction(null)} onConfirm={() => void confirmAction()} />
    </section>
  );
};

