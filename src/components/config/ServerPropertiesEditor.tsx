import React, { useEffect, useMemo, useRef, useState } from "react";
import { AlertCircle, RefreshCw, Save, Search, CheckCircle2 } from "lucide-react";
import { api } from "../../lib/tauri";
import type { ServerPropertiesDoc, ServerStatus } from "../../types/server";
import { ConfirmModal } from "../modals/ConfirmModal";

interface ServerPropertiesEditorProps {
  serverId: string;
  serverStatus?: ServerStatus;
  minecraftVersion?: string;
  onNotify: (msg: string, isError?: boolean) => void;
  onPortSynced?: () => void;
}

type Kind = "boolean" | "number" | "text" | "select" | "textarea" | "secret";
type Option = [string, string];
interface Field {
  key: string;
  label: string;
  hint: string;
  kind: Kind;
  min?: number;
  max?: number;
  options?: Option[];
}
interface Group {
  name: string;
  fields: Field[];
}

const field = (key: string, label: string, hint: string, kind: Kind = "text"): Field => ({key,label,hint,kind});
const flag = (key: string, label: string, hint: string) => field(key,label,hint,"boolean");
const number = (key: string,label: string,hint: string,min?: number,max?: number): Field => ({key,label,hint,kind:"number",min,max});
const options = (key: string,label: string,hint: string,choices: Option[]): Field => ({key,label,hint,kind:"select",options:choices});
const maxInt = 2147483647;
const groups: Group[] = [
  {name:"Общее",fields:[
    field("motd","Описание сервера","Текст в списке серверов Minecraft.","textarea"),
    field("resource-pack","Ресурспак","URL архива ресурспака."),
    field("resource-pack-sha1","SHA-1 ресурспака","40 шестнадцатеричных символов или пустое значение."),
    field("resource-pack-id","Идентификатор ресурспака","UUID ресурспака, если поддерживается версией."),
    flag("require-resource-pack","Обязательный ресурспак","Игрок должен принять ресурспак для входа."),
    field("resource-pack-prompt","Сообщение о ресурспаке","Дополнительное сообщение клиенту."),
    field("bug-report-link","Ссылка для сообщений об ошибках","Адрес страницы обратной связи."),
    flag("enable-code-of-conduct","Правила при входе","Показывать правила сервера игрокам.")
  ]},
  {name:"Мир",fields:[
    field("level-name","Имя папки мира","Смена имени выбирает другой мир, а не переименовывает существующий."),
    field("level-seed","Сид мира","Сид для создания нового мира, не для перегенерации существующего."),
    field("level-type","Тип мира","Идентификатор генератора текущей версии; моды могут добавлять свои значения."),
    field("generator-settings","Настройки генерации","Дополнительные данные генератора. Формат зависит от версии и модов.","textarea"),
    flag("generate-structures","Генерация структур","Создавать деревни, крепости и другие структуры."),
    flag("allow-nether","Нижний мир","Разрешить перемещение в Незер."),
    number("max-world-size","Максимальный размер мира","Радиус границы мира в блоках.",1,29999984),
    field("initial-enabled-packs","Начальные активные датапаки","Список для создания нового мира."),
    field("initial-disabled-packs","Начальные отключённые датапаки","Список для создания нового мира."),
    flag("spawn-animals","Появление животных","Разрешить естественное появление животных."),
    flag("spawn-monsters","Появление монстров","Разрешить естественное появление монстров."),
    flag("spawn-npcs","Появление жителей","Разрешить появление NPC.")
  ]},
  {name:"Игроки",fields:[
    number("max-players","Максимум игроков","Вместимость сервера.",0,maxInt),
    options("gamemode","Режим игры","Режим по умолчанию для новых игроков.",[["survival","Выживание"],["creative","Творческий"],["adventure","Приключение"],["spectator","Наблюдатель"]]),
    options("difficulty","Сложность","Сложность игры.",[["peaceful","Мирная"],["easy","Лёгкая"],["normal","Нормальная"],["hard","Сложная"]]),
    flag("hardcore","Хардкор","Смерть ограничивает дальнейшую игру; выбирайте осознанно."),
    flag("force-gamemode","Принудительный режим","При входе менять режим игрока на заданный сервером."),
    number("player-idle-timeout","Тайм-аут бездействия","Минуты до отключения; 0 — без ограничения.",0,maxInt),
    flag("white-list","Белый список","Разрешать вход только игрокам из белого списка."),
    flag("enforce-whitelist","Строгий белый список","Отключать игроков, больше не входящих в белый список."),
    flag("online-mode","Проверка учётных записей","Проверять официальную учётную запись Minecraft. Отключение снижает защиту."),
    flag("enforce-secure-profile","Защищённые профили","Требовать проверяемый профиль клиента.")
  ]},
  {name:"Производительность",fields:[
    number("view-distance","Дальность прорисовки","Чанки, передаваемые игроку.",2,32),
    number("simulation-distance","Дальность симуляции","Чанки, в которых выполняется симуляция.",2,32),    number("entity-broadcast-range-percentage","Радиус передачи сущностей","Процент от обычного радиуса.",10,1000),
    number("max-tick-time","Предел времени тика","Миллисекунды до срабатывания watchdog; -1 отключает его.",-1),
    number("network-compression-threshold","Порог сжатия сети","Байты; -1 отключает сжатие.",-1,maxInt),
    flag("sync-chunk-writes","Синхронная запись чанков","Влияет на способ записи данных мира."),
    flag("use-native-transport","Нативный сетевой транспорт","Использовать нативную реализацию, если она доступна."),
    number("rate-limit","Ограничение сетевых пакетов","0 — без ограничения.",0,maxInt),
    number("max-chained-neighbor-updates","Обновления соседних блоков","Лимит цепочки обновлений; отрицательное значение отключает лимит."),
    number("pause-when-empty-seconds","Пауза без игроков","Задержка до приостановки симуляции; зависит от версии."),
    field("region-file-compression","Сжатие файлов регионов","Алгоритм сжатия, поддерживаемый вашим ядром."),
    flag("enable-jmx-monitoring","JMX-мониторинг","Публиковать показатели JVM для локального мониторинга."),
    flag("debug","Отладочный вывод","Дополнительная диагностика ядра.")
  ]},
  {name:"Сеть",fields:[
    number("server-port","Порт Minecraft","TCP-порт игры; прежде чем менять, остановите сервер.",1,65535),
    field("server-ip","Адрес привязки","Пусто — все доступные интерфейсы; изменение влияет на доступность."),
    flag("enable-status","Ответ на запрос статуса","Показывать статус в списке серверов."),
    flag("hide-online-players","Скрывать имена игроков","Не передавать список игроков в ответе о статусе."),
    flag("enable-query","Внешний запрос Query","Разрешать отдельный протокол мониторинга."),
    number("query.port","Порт Query","UDP-порт Query.",1,65535),
    flag("enable-rcon","Удалённая консоль RCON","Включает удалённое исполнение команд. Требует пароль."),
    number("rcon.port","Порт RCON","TCP-порт удалённой консоли.",1,65535),
    field("rcon.password","Пароль RCON","Хранится в server.properties; не публикуйте его.","secret"),
    flag("prevent-proxy-connections","Проверять адрес клиента","Проверка адреса подключения в ходе авторизации."),
    flag("accept-transfers","Межсерверные переходы","Принимать перенаправления от других серверов."),
    flag("management-server-enabled","API управления","Разрешать новый интерфейс удалённого управления, если сервер его поддерживает."),
    field("management-server-host","Адрес API управления","Адрес привязки API управления."),
    number("management-server-port","Порт API управления","0 допускает автоматически выбранный порт.",0,65535),
    field("management-server-secret","Секрет API управления","Не показывайте секрет другим пользователям.","secret"),
    flag("management-server-tls-enabled","TLS для API управления","Защищённое подключение к API управления."),
    field("management-server-tls-keystore","Хранилище ключей TLS","Путь к хранилищу сертификатов."),
    field("management-server-tls-keystore-password","Пароль хранилища TLS","Пароль хранилища сертификатов.","secret")
  ]},
  {name:"Правила",fields:[
    flag("pvp","PvP","Разрешить урон между игроками."),
    flag("allow-flight","Полёты","Разрешить клиентам полёт, когда серверный режим это предусматривает."),
    number("spawn-protection","Защита точки появления","Радиус защиты спавна в блоках; 0 отключает.",0,maxInt),
    flag("enable-command-block","Командные блоки","Разрешить выполнение командными блоками."),
    number("op-permission-level","Уровень оператора","Права операторов: 1–4.",1,4),
    number("function-permission-level","Уровень функций","Права выполнения функций: 1–4.",1,4),
    flag("broadcast-console-to-ops","Ответы консоли операторам","Передавать сообщения серверных команд операторам."),
    flag("broadcast-rcon-to-ops","Ответы RCON операторам","Передавать сообщения удалённых команд операторам."),
    flag("log-ips","Журнал IP-адресов","Записывать IP-адреса подключений в журнал.")
  ]}
];

const known = new Set(groups.flatMap(g => g.fields.map(f => f.key)));
const own = (map: Record<string,string>, key: string) => Object.prototype.hasOwnProperty.call(map,key);
const valuesOf = (doc: ServerPropertiesDoc): Record<string,string> =>
  Object.fromEntries(doc.entries.map(({key,value}) => [key,value]));
const isBoolean = (value:string) => /^(true|false)$/i.test(value);
const isNumeric = (value:string) => /^-?[0-9]+$/.test(value);
const isSensitive = (key:string) => /(?:password|secret|token|credential)/i.test(key);
const unknownField = (key:string,value:string):Field =>
  field(key,key,"Параметр ядра или мода. Формат определяется текущей версией сервера.",
    isSensitive(key) ? "secret" : isBoolean(value) ? "boolean" : isNumeric(value) ? "number" : "text");const baseInput = "w-full min-w-0 px-2.5 py-1.5 rounded-[4px] bg-[#11151B] border border-[#334155] focus:border-[#38BDF8] outline-none text-xs mono-metric text-[#F8FAFC] disabled:opacity-50";
const actionButton = "h-8 px-3 rounded-[4px] border border-[#334155] flex items-center gap-1.5 disabled:opacity-40 disabled:pointer-events-none text-xs";

function fieldError(spec:Field,value:string):string | undefined {
  if (value.includes("\0")) return "Недопустимый символ NUL.";
  if (spec.kind==="boolean" && !isBoolean(value)) return "Выберите Вкл или Выкл.";
  if (spec.kind==="number") {
    if (!isNumeric(value) || !Number.isSafeInteger(Number(value))) return "Введите целое число.";
    if ((spec.min!==undefined && Number(value)<spec.min) || (spec.max!==undefined && Number(value)>spec.max))
      return "Допустимый диапазон: " + (spec.min ?? "−∞") + " … " + (spec.max ?? "+∞") + ".";
  }
  if (spec.key==="resource-pack-sha1" && value && !/^[0-9a-f]{40}$/i.test(value)) return "Введите 40 шестнадцатеричных символов.";
  if (spec.key==="level-name" && (!value || value==="." || value===".." || /[\\/:*?"<>|\x00-\x1f]/.test(value)))
    return "Введите имя папки мира без пути.";
  return undefined;
}

const warningFor = (key:string,value:string):string | null => {
  const lower = value.toLowerCase();
  if (key==="online-mode" && lower==="false") return "Отключается проверка учётных записей. Возможна подмена имени игрока.";
  if (key==="white-list" && lower==="false") return "Отключается белый список, ограничивающий вход игроков.";
  if (key==="enforce-secure-profile" && lower==="false") return "Отключается требование защищённого профиля клиента.";
  if (key==="enable-rcon" && lower==="true") return "Включается удалённая консоль RCON. Не публикуйте её порт и пароль.";
  if (key==="management-server-enabled" && lower==="true") return "Включается отдельный API управления сервером. Не публикуйте его порт и секрет.";
  if (key==="server-ip") return "Меняется привязка сервера к сетевому интерфейсу.";
  if (key==="level-name") return "Сервер выберет мир с новым именем. Существующий мир не будет переименован.";
  return null;
};

export const ServerPropertiesEditor: React.FC<ServerPropertiesEditorProps> = ({
  serverId, serverStatus, minecraftVersion, onNotify, onPortSynced,
}) => {
  const [snapshot,setSnapshot] = useState<{id:string; doc:ServerPropertiesDoc} | null>(null);
  const [values,setValues] = useState<Record<string,string>>({});
  const [loading,setLoading] = useState(true);
  const [saving,setSaving] = useState(false);
  const [search,setSearch] = useState("");
  const [activeGroup,setActiveGroup] = useState("Все");
  const [error,setError] = useState("");
  const [saved,setSaved] = useState(false);
  const [confirm,setConfirm] = useState<"reload" | "save" | null>(null);
  const revision = useRef(0);

  const load = async () => {
    const request = ++revision.current;
    setLoading(true);
    setError("");
    setSaved(false);
    try {
      const doc = await api.readServerProperties(serverId);
      if (request!==revision.current) return;
      setSnapshot({id:serverId,doc});
      setValues(valuesOf(doc));
    } catch (e) {
      if (request!==revision.current) return;
      const message = String(e);
      setError(message);
      onNotify(message,true);
    } finally {
      if (request===revision.current) setLoading(false);
    }
  };

  useEffect(() => {
    setSnapshot(null);
    setValues({});
    setSaving(false);
    setConfirm(null);
    setSearch("");
    setActiveGroup("Все");
    void load();
    return () => { revision.current++; };
  },[serverId]);

  const doc = snapshot?.id===serverId ? snapshot.doc : null;
  const original = useMemo(() => doc ? valuesOf(doc) : {},[doc]);
  const allGroups = useMemo(() => {
    // A field is displayed only if the selected server actually supplied it.
    const available = groups.map(group => ({...group,fields:group.fields.filter(f=>own(original,f.key))}));
    const others = Object.keys(original).filter(key=>!known.has(key)).sort()
      .map(key=>unknownField(key,original[key]));
    return [...available,{name:"Другие параметры",fields:others}].filter(g=>g.fields.length);
  },[original]);
  const visibleGroups = useMemo(() => {
    const query = search.trim().toLowerCase();
    return allGroups.filter(g=>activeGroup==="Все" || g.name===activeGroup)
      .map(g=>({...g,fields:g.fields.filter(f=>!query || [f.key,f.label,f.hint].some(v=>v.toLowerCase().includes(query)))}))
      .filter(g=>g.fields.length);
  },[allGroups,activeGroup,search]);
  const updates = useMemo(() => Object.fromEntries(
    Object.entries(original).flatMap(([key,value]) => own(values,key) && values[key]!==value ? [[key,values[key]]] : [])
  ) as Record<string,string>,[original,values]);
  const dirtyCount = Object.keys(updates).length;
  const errors = useMemo(() => Object.fromEntries(
    allGroups.flatMap(g=>g.fields).flatMap(f=>{
      if (!own(updates,f.key)) return [];
      const message=fieldError(f,values[f.key]);
      return message ? [[f.key,message]] : [];
    })
  ) as Record<string,string>,[allGroups,updates,values]);
  const warnings = useMemo(() => Object.entries(updates).flatMap(([key,value])=>{
    const warning = warningFor(key,value);
    return warning ? [warning] : [];
  }),[updates]);
  const serverRunning = serverStatus!==undefined && serverStatus!=="offline" && serverStatus!=="crashed";
  const portBlocked = serverRunning && own(updates,"server-port");
  const rconError = (own(updates,"enable-rcon") || own(updates,"rcon.password")) &&
    values["enable-rcon"]?.toLowerCase()==="true" && !(values["rcon.password"] ?? "").trim();
  const canSave = !!doc?.exists && dirtyCount>0 && !loading && !saving &&
    !portBlocked && !rconError && Object.keys(errors).length===0;

  const setField = (key:string,value:string) => {
    if (!doc?.exists || !own(original,key) || loading || saving) return;
    if (serverRunning && key==="server-port") return;
    setSaved(false);
    setValues(prev=>({...prev,[key]:value}));
  };

  const handleSave = async () => {
    setConfirm(null);
    if (!canSave || !doc) return;
    const request = ++revision.current;
    setSaving(true);
    setError("");
    try {
      const result = await api.writeServerProperties(serverId,updates,doc.raw,doc.exists);
      if (request!==revision.current) return;
      setSnapshot({id:serverId,doc:result});
      setValues(valuesOf(result));
      setSaved(true);
      onNotify("Настройки сохранены. Для применения нужен перезапуск сервера.");
      if (own(updates,"server-port")) onPortSynced?.();
    } catch (e) {
      if (request!==revision.current) return;
      const message = String(e);
      setError(message);
      onNotify(message,true);
    } finally {
      if (request===revision.current) setSaving(false);
    }
  };

  function renderField(spec:Field) {    const value = values[spec.key] ?? original[spec.key];
    const changed = own(updates,spec.key);
    const invalid = own(errors,spec.key) ? errors[spec.key] : undefined;
    const disabled = loading || saving || (serverRunning && spec.key==="server-port");
    const id = "sd-property-" + spec.key;
    // Minecraft used numeric game modes and difficulties in older versions.
    const choices:Option[] | undefined = spec.options && isNumeric(original[spec.key]) &&
      (spec.key==="difficulty" || spec.key==="gamemode")
      ? spec.options.map(([,label],i)=>[String(i),label]) : spec.options;
    let control:React.ReactNode;
    if (spec.kind==="boolean" && isBoolean(value)) {
      const enabled=value.toLowerCase()==="true";
      control = <button id={id} type="button" disabled={disabled} role="switch" aria-checked={enabled}
        aria-label={spec.label} onClick={()=>setField(spec.key,enabled?"false":"true")}
        className={"inline-flex w-[96px] h-8 gap-2 items-center justify-between px-2.5 rounded-[4px] border text-xs font-medium disabled:opacity-50 " +
          (enabled ? "bg-[#22C55E]/15 border-[#22C55E]/60 text-[#4ADE80]" : "bg-[#171C24] border-[#475569] text-[#CBD5E1]")}>
        <span>{enabled?"Вкл":"Выкл"}</span><span className={"inline-block h-3 w-3 rounded-full "+(enabled?"bg-[#4ADE80]":"bg-[#64748B]")}/>
      </button>;
    } else if (spec.kind==="select" || spec.kind==="boolean") {
      const available = spec.kind==="boolean" ? [["true","Вкл"],["false","Выкл"]] as Option[] : choices ?? [];
      control = <select id={id} aria-label={spec.label} className={baseInput} disabled={disabled} value={value}
        onChange={e=>setField(spec.key,e.target.value)}>
        {!available.some(([v])=>v===value) && <option value={value}>Текущее: {value || "(пусто)"}</option>}
        {available.map(([v,label])=><option key={v} value={v}>{label}</option>)}
      </select>;
    } else if (spec.kind==="textarea") {
      control = <textarea id={id} aria-label={spec.label} className={baseInput+" resize-y min-h-[56px]"} rows={2}
        disabled={disabled} value={value} onChange={e=>setField(spec.key,e.target.value)}/>;
    } else {
      const numeric=spec.kind==="number" && (value==="" || isNumeric(value)) && Number.isSafeInteger(Number(value));
      control = <input id={id} aria-label={spec.label} type={spec.kind==="secret"?"password":numeric?"number":"text"}
        inputMode={spec.kind==="number"?"numeric":undefined} autoComplete={spec.kind==="secret"?"new-password":"off"}
        spellCheck={false} min={numeric?spec.min:undefined} max={numeric?spec.max:undefined} step={numeric?1:undefined}
        className={baseInput} value={value} disabled={disabled} aria-invalid={!!invalid}
        onChange={e=>setField(spec.key,e.target.value)}/>;
    }
    return <div key={spec.key} className={"p-3 rounded-[4px] bg-[#090B0E] min-w-0 border " +
      (invalid?"border-[#EF4444]/80":changed?"border-[#38BDF8]/70":"border-[#222A35]")}>
      <div className="flex flex-wrap gap-2 items-center justify-between">
        <label htmlFor={id} className="text-xs font-medium text-[#F1F5F9] break-words min-w-0">{spec.label}</label>
        {changed && <button type="button" disabled={disabled} className="text-[11px] text-[#7DD3FC] hover:underline disabled:opacity-40"
          onClick={()=>setField(spec.key,original[spec.key])}>Сбросить</button>}
      </div>
      <p className="mt-1 text-[10px] mono-metric text-[#64748B] break-all">{spec.key}</p>
      <p className="mt-1 text-[11px] text-[#94A3B8]">{spec.hint}</p>
      <div className="mt-2">{control}</div>
      {serverRunning && spec.key==="server-port" && <p className="mt-1.5 text-[11px] text-[#FBBF24]">Остановите сервер для смены порта.</p>}
      {invalid && <p role="alert" className="mt-1.5 text-[11px] text-[#FCA5A5]">{invalid}</p>}
    </div>;
  }

  return <div className="space-y-4">
    <div className="px-4 py-3 rounded-[4px] bg-[#11151B] border border-[#222A35] space-y-3">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <h3 className="text-sm font-semibold text-[#F1F5F9]">Настройки Minecraft</h3>
          <p className="mt-1 text-[11px] text-[#94A3B8]">{minecraftVersion ? "Версия Minecraft: "+minecraftVersion+". " : ""}
            Показываются только параметры, присутствующие в server.properties.</p>
          <p className="mt-1 flex items-start gap-1.5 text-[11px] text-[#FBBF24]"><AlertCircle className="w-3.5 h-3.5 shrink-0"/>
            Изменения применяются после перезапуска сервера. Сохранение его не перезапускает.</p>
        </div>
        <div className="flex flex-wrap gap-2">
          <button type="button" disabled={loading||saving}            onClick={()=>dirtyCount>0?setConfirm("reload"):void load()}
            className={actionButton+" bg-[#171C24] hover:bg-[#1E2530] text-[#CBD5E1]"}>
            <RefreshCw className={"w-3.5 h-3.5 "+(loading?"animate-spin":"")}/> Обновить
          </button>
          <button type="button" disabled={!canSave}
            onClick={()=>warnings.length?setConfirm("save"):void handleSave()}
            className={actionButton+" bg-[#0C4A6E]/70 hover:bg-[#0C4A6E] border-[#38BDF8]/60 text-[#F8FAFC]"}>
            <Save className="w-3.5 h-3.5"/> {saving?"Сохранение…":dirtyCount? "Сохранить ("+dirtyCount+")":"Сохранить"}
          </button>
        </div>
      </div>
      {error && <div role="alert" className="rounded border border-[#EF4444]/40 bg-[#7F1D1D]/20 p-2.5 text-xs text-[#FCA5A5] break-words">{error}
        {dirtyCount>0 && <p className="mt-1">Ваши правки остались в редакторе. Обновление загрузит файл заново после подтверждения.</p>}
      </div>}
      {saved && <p role="status" className="flex items-center gap-1.5 text-xs text-[#4ADE80]"><CheckCircle2 className="w-4 h-4"/>Настройки сохранены в файл.</p>}
      {portBlocked && <p role="alert" className="text-xs text-[#FCA5A5]">Остановите сервер, чтобы сохранить новый сетевой порт.</p>}
      {rconError && <p role="alert" className="text-xs text-[#FCA5A5]">Для включённой удалённой консоли требуется непустой пароль RCON.</p>}
      {Object.keys(errors).length>0 && <p role="alert" className="text-xs text-[#FCA5A5]">Исправьте выделенные параметры перед сохранением.</p>}
    </div>
    {loading && !doc ? <div className="p-8 text-center text-xs text-[#94A3B8]">Загрузка server.properties…</div>
    : doc&&!doc.exists ? <div className="p-5 rounded border border-[#334155] bg-[#11151B] text-xs text-[#CBD5E1]">
      Файл server.properties ещё не существует. Запустите сервер обычным способом, затем обновите этот экран. ServerDock не подставляет вымышленные значения отсутствующих настроек.
    </div>
    : doc?.exists ? <>
      <div className="px-3 py-3 rounded-[4px] bg-[#11151B] border border-[#222A35] space-y-3">
        <div className="relative max-w-[500px]">
          <Search className="w-4 h-4 text-[#64748B] absolute top-2 left-2.5"/>
          <input type="search" aria-label="Поиск по параметрам" value={search} onChange={e=>setSearch(e.target.value)}
            className={baseInput+" pl-8"} placeholder="Поиск по названию или ключу…"/>
        </div>
        <div className="flex flex-wrap gap-1.5" aria-label="Группы настроек">
          {["Все",...allGroups.map(g=>g.name)].map(name=><button type="button" key={name}
            aria-pressed={activeGroup===name} onClick={()=>setActiveGroup(name)}
            className={"px-2.5 py-1.5 rounded border text-[11px] "+(activeGroup===name?"bg-[#0C4A6E]/50 border-[#38BDF8]/60 text-[#BAE6FD]":"bg-[#090B0E] border-[#334155] text-[#CBD5E1] hover:border-[#64748B]")}>{name}</button>)}
        </div>
      </div>
      {visibleGroups.map(group=><section key={group.name} className="bg-[#11151B] border border-[#222A35] rounded-[4px] p-3 space-y-2.5">
        <h3 className="text-xs font-semibold tracking-wider text-[#E2E8F0]">{group.name} <span className="font-normal text-[#64748B]">({group.fields.length})</span></h3>
        <div className="grid grid-cols-1 xl:grid-cols-2 gap-2.5">{group.fields.map(renderField)}</div>
      </section>)}
      {!visibleGroups.length&&<p className="p-4 text-sm text-[#94A3B8]">{search?"Нет параметров по запросу.":"Нет распознанных параметров в этой группе."}</p>}
      <p className="text-[11px] text-[#94A3B8]">Неизвестные параметры сохраняются без изменения. Список файлов конфигурации доступен во вкладке текстового редактора.</p>
    </>:null}
    <ConfirmModal open={confirm!==null} title={confirm==="reload"?"Загрузить настройки заново?":"Подтвердить изменение настроек?"}
      description={confirm==="reload"?"Несохранённые правки будут отброшены при успешной загрузке файла.":<ul className="list-disc ml-4 space-y-2">{warnings.map(message=><li key={message}>{message}</li>)}</ul>}
      confirmLabel={confirm==="reload"?"Обновить":"Сохранить"} confirmTone="amber"
      onConfirm={()=>{if(confirm==="reload"){setConfirm(null);void load();}else void handleSave();}}
      onCancel={()=>setConfirm(null)}/>
  </div>;
};
