import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Plus, Server } from "lucide-react";
import { api, events } from "./lib/tauri";
import type {
  ActiveTab,
  AppSettings,
  BackupProgressEvent,
  CreateServerInput,
  LogEntry,
  NetworkDiagnostics,
  ServerMetricsPoint,
  ServerView,
  UpdateServerInput,
} from "./types/server";
import { ServerRail } from "./components/layout/ServerRail";
import { ServerHeader } from "./components/layout/ServerHeader";
import { ConsoleTab } from "./components/console/ConsoleTab";
import { BackupsTab } from "./components/backups/BackupsTab";
import { ConfigModsTab } from "./components/config/ConfigModsTab";
import { NetworkSettingsTab } from "./components/network/NetworkSettingsTab";
import { AddServerModal } from "./components/modals/AddServerModal";
import { CloseGuardModal } from "./components/modals/CloseGuardModal";
import { ConfirmModal } from "./components/modals/ConfirmModal";
import { PlayersTab } from "./components/players/PlayersTab";
import { DoctorTab } from "./components/doctor/DoctorTab";
import { MonitoringTab } from "./components/monitoring/MonitoringTab";

interface ToastMessage {
  id: number;
  text: string;
  isError: boolean;
}

export default function App() {
  const [servers, setServers] = useState<ServerView[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<ActiveTab>("console");
  const [settings, setSettings] = useState<AppSettings>({ maskExternalIp: true });

  const [logsByServer, setLogsByServer] = useState<Record<string, LogEntry[]>>({});
  const [metricsByServer, setMetricsByServer] = useState<
    Record<string, ServerMetricsPoint[]>
  >({});
  const [systemFreeRamMb, setSystemFreeRamMb] = useState(0);
  const [systemTotalRamMb, setSystemTotalRamMb] = useState(0);
  const [diagnosticsByServer, setDiagnosticsByServer] = useState<
    Record<string, NetworkDiagnostics>
  >({});
  const [backupProgressByServer, setBackupProgressByServer] = useState<
    Record<string, BackupProgressEvent | null>
  >({});

  const [showAddModal, setShowAddModal] = useState(false);
  const [showKillModal, setShowKillModal] = useState(false);
  const [closeGuardServers, setCloseGuardServers] = useState<
    { id: string; name: string }[]
  >([]);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [toasts, setToasts] = useState<ToastMessage[]>([]);
  const serverRequest = useRef(0);
  const runtimeClock = useRef(0);
  const runtimeRevision = useRef<Record<string, number>>({});

  const notify = useCallback((text: string, isError = false) => {
    const id = Date.now() + Math.random();
    setToasts((prev) => [...prev.slice(-3), { id, text, isError }]);
    setTimeout(() => {
      setToasts((prev) => prev.filter((t) => t.id !== id));
    }, 4500);
  }, []);

  const refreshServers = useCallback(async () => {
    try {
      const request = ++serverRequest.current;
      const capture = runtimeClock.current;
      const list = await api.listServers();
      if (request !== serverRequest.current) return;
      setServers(prev => list.map(s => {
        const live = prev.find(p => p.profile.id === s.profile.id);
        if (live && (runtimeRevision.current[s.profile.id] ?? 0) > capture) {
          return { ...s, status: live.status, pid: live.pid, exitCode: live.exitCode, startedAt: live.startedAt, onlinePlayers: live.onlinePlayers, latestMetrics: live.latestMetrics };
        }
        return s;
      }));
      setSelectedId((prev) => {
        if (prev && list.some((s) => s.profile.id === prev)) return prev;
        return list.length > 0 ? list[0].profile.id : null;
      });
    } catch (e) {
      notify(String(e), true);
    }
  }, [notify]);

  const refreshDiagnostics = useCallback(
    async (serverId: string, fetchExternal = false) => {
      try {
        const diag = await api.getNetworkDiagnostics(serverId, fetchExternal);
        setDiagnosticsByServer((prev) => {
          const existing = prev[serverId];
          return {
            ...prev,
            [serverId]: {
              ...diag,
              externalIp: diag.externalIp ?? existing?.externalIp ?? null,
            },
          };
        });
      } catch {
        // ignore periodic diagnostics failure
      }
    },
    []
  );

  // Initial load
  useEffect(() => {
    void refreshServers();
    api
      .getAppSettings()
      .then(setSettings)
      .catch(() => {});
  }, [refreshServers]);

  // Subscribe to backend Tauri events
  useEffect(() => {
    let active = true;
    const unlisteners: (() => void)[] = [];
    const track = (unlisten: () => void) => { if (active) unlisteners.push(unlisten); else unlisten(); };

    const setup = async () => {
      track(
        await events.onLog((entry) => {
          if (!active) return;
          setLogsByServer((prev) => {
            const cur = prev[entry.serverId] ?? [];
            const next =
              cur.length >= 5000
                ? [...cur.slice(cur.length - 4999), entry]
                : [...cur, entry];
            return { ...prev, [entry.serverId]: next };
          });
        })
      );

      track(
        await events.onStatus((ev) => {
          if (!active) return;
          runtimeRevision.current[ev.serverId] = ++runtimeClock.current;
          setServers((prev) =>
            prev.map((s) =>
              s.profile.id === ev.serverId
                ? {
                    ...s,
                    status: ev.status,
                    pid: ev.pid,
                    exitCode: ev.exitCode,
                    startedAt: ev.startedAt,
                    latestMetrics:
                      ev.status === "offline" || ev.status === "crashed"
                        ? null
                        : s.latestMetrics,
                  }
                : s
            )
          );
          void refreshDiagnostics(ev.serverId, false);
        })
      );

      track(
        await events.onPlayers((ev) => {
          if (!active) return;
          runtimeRevision.current[ev.serverId] = ++runtimeClock.current;
          setServers((prev) =>
            prev.map((s) =>
              s.profile.id === ev.serverId
                ? { ...s, onlinePlayers: ev.onlinePlayers }
                : s
            )
          );
        })
      );

      track(
        await events.onMetrics((ev) => {
          if (!active) return;
          runtimeRevision.current[ev.serverId] = ++runtimeClock.current;
          const point: ServerMetricsPoint = {
            timestampMs: ev.timestampMs,
            cpuPercent: ev.cpuPercent,
            ramMb: ev.ramMb,
            uptimeSec: ev.uptimeSec,
            systemFreeRamMb: ev.systemFreeRamMb,
            systemTotalRamMb: ev.systemTotalRamMb,
          };
          setSystemFreeRamMb(ev.systemFreeRamMb);
          setSystemTotalRamMb(ev.systemTotalRamMb);

          setServers((prev) =>
            prev.map((s) =>
              s.profile.id === ev.serverId ? { ...s, latestMetrics: point } : s
            )
          );
          setMetricsByServer((prev) => {
            const cur = prev[ev.serverId] ?? [];
            const next =
              cur.length >= 60
                ? [...cur.slice(cur.length - 59), point]
                : [...cur, point];
            return { ...prev, [ev.serverId]: next };
          });
        })
      );

      track(
        await events.onBackupProgress((ev) => {
          if (!active) return;
          setBackupProgressByServer((prev) => ({
            ...prev,
            [ev.serverId]: ev,
          }));
        })
      );

      track(
        await events.onBackupCompleted((ev) => {
          if (!active) return;
          if (ev.error) {
            notify(`Ошибка бэкапа: ${ev.error}`, true);
          }
          setTimeout(() => {
            setBackupProgressByServer((prev) => ({
              ...prev,
              [ev.serverId]: null,
            }));
          }, 1200);
        })
      );

      track(await events.onOperationBlocked(message => { if (active) notify(message, true); }));
      track(
        await events.onCloseRequested((ev) => {
          if (!active) return;
          setCloseGuardServers(ev.runningServers);
        })
      );
    };

    void setup().catch(e => { if (active) notify(`Не удалось подписаться на события: ${String(e)}`, true); });

    return () => {
      active = false;
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, [notify, refreshDiagnostics]);

  // Load history & diagnostics when active server changes
  useEffect(() => {
    if (!selectedId) return;

    api
      .getConsoleHistory(selectedId)
      .then((lines) => {
        setLogsByServer(prev => {
          const merged = new Map<number, LogEntry>();
          for (const entry of [...lines, ...(prev[selectedId] ?? [])]) merged.set(entry.id, entry);
          return { ...prev, [selectedId]: Array.from(merged.values()).sort((a,b) => a.id-b.id).slice(-5000) };
        });
      })
      .catch(() => {});

    api
      .getMetricsHistory(selectedId)
      .then((bundle) => {
        setSystemFreeRamMb(bundle.systemFreeRamMb);
        setSystemTotalRamMb(bundle.systemTotalRamMb);
        setMetricsByServer(prev => {
          const merged = new Map<number, ServerMetricsPoint>();
          for (const point of [...bundle.points, ...(prev[selectedId] ?? [])]) merged.set(point.timestampMs, point);
          return { ...prev, [selectedId]: Array.from(merged.values()).sort((a,b) => a.timestampMs-b.timestampMs).slice(-60) };
        });
      })
      .catch(() => {});

    void refreshDiagnostics(selectedId, false);
  }, [selectedId, refreshDiagnostics]);

  // Refresh local listening state every 4s for the active server
  useEffect(() => {
    if (!selectedId) return;
    const timer = setInterval(() => {
      void refreshDiagnostics(selectedId, false);
    }, 4000);
    return () => clearInterval(timer);
  }, [selectedId, refreshDiagnostics]);

  const activeServer = useMemo(
    () => servers.find((s) => s.profile.id === selectedId) ?? null,
    [servers, selectedId]
  );

  useEffect(() => {
    if (activeTab === "players" && activeServer?.profile.serverType !== "minecraft") setActiveTab("console");
  }, [activeTab, activeServer?.profile.serverType]);

  const handleCreateServer = async (input: CreateServerInput) => {
    const created = await api.createServer(input);
    await refreshServers();
    setSelectedId(created.id);
    setActiveTab("console");
    notify(`Сервер "${created.name}" добавлен.`);
  };

  const handleUpdateProfile = async (id: string, input: UpdateServerInput) => {
    await api.updateServer(id, input);
    await refreshServers();
  };

  const handleDeleteProfile = async (id: string) => {
    try {
      await api.deleteServer(id);
      await refreshServers();
      notify("Профиль сервера удалён.");
    } catch (e) {
      notify(String(e), true);
    }
  };

  const handleToggleMaskIp = async () => {
    const next: AppSettings = {
      ...settings,
      maskExternalIp: !settings.maskExternalIp,
    };
    setSettings(next);
    try {
      await api.updateAppSettings(next);
    } catch {
      // ignore
    }
  };

  const runServerAction = async (
    actionName: string,
    fn: () => Promise<void>
  ) => {
    setBusyAction(actionName);
    try {
      await fn();
    } catch (e) {
      notify(String(e), true);
    } finally {
      setBusyAction(null);
    }
  };

  const activeDiag = activeServer
    ? diagnosticsByServer[activeServer.profile.id] ?? null
    : null;

  return (
    <div className="h-screen w-screen bg-[#090B0E] text-[#E2E8F0] flex overflow-hidden">
      {/* Left Server Rail */}
      <ServerRail
        servers={servers}
        selectedId={selectedId}
        onSelect={setSelectedId}
        onAddServer={() => setShowAddModal(true)}
        onOpenFolder={(path) => {
          api.openInExplorer(path).catch((e) => notify(String(e), true));
        }}
      />

      {/* Main Workspace */}
      <main className="flex-1 min-w-0 flex flex-col h-full overflow-hidden">
        {activeServer ? (
          <>
            <ServerHeader
              server={activeServer}
              lanIp={activeDiag?.lanIp ?? "127.0.0.1"}
              externalIp={activeDiag?.externalIp ?? null}
              maskExternalIp={settings.maskExternalIp}
              onToggleMaskIp={() => void handleToggleMaskIp()}
              activeTab={activeTab}
              onChangeTab={setActiveTab}
              busyAction={busyAction}
              onStart={() =>
                void runServerAction("start", () =>
                  api.startServer(activeServer.profile.id)
                )
              }
              onRestart={() =>
                void runServerAction("restart", () =>
                  api.restartServer(activeServer.profile.id)
                )
              }
              onStop={() =>
                void runServerAction("stop", () =>
                  api.stopServer(activeServer.profile.id)
                )
              }
              onKill={() => setShowKillModal(true)}
              onOpenFolder={() => {
                api
                  .openInExplorer(activeServer.profile.workingDir)
                  .catch((e) => notify(String(e), true));
              }}
            />

            <div className="flex-1 min-h-0 p-4 overflow-hidden">
              {activeTab === "console" && (
                <ConsoleTab
                  server={activeServer}
                  logs={logsByServer[activeServer.profile.id] ?? []}
                  metricsHistory={
                    metricsByServer[activeServer.profile.id] ?? []
                  }
                  systemFreeRamMb={systemFreeRamMb}
                  systemTotalRamMb={systemTotalRamMb}
                  localPortListening={Boolean(activeDiag?.localPortListening)}
                  onClearLogs={() => {
                    api
                      .clearConsoleHistory(activeServer.profile.id)
                      .then(() => {
                        setLogsByServer((prev) => ({
                          ...prev,
                          [activeServer.profile.id]: [],
                        }));
                      })
                      .catch((e) => notify(String(e), true));
                  }}
                  onSendCommand={async (cmd) => {
                    try {
                      await api.sendCommand(activeServer.profile.id, cmd);
                    } catch (e) {
                      notify(String(e), true);
                    }
                  }}
                />
              )}

              {activeTab === "players" && activeServer.profile.serverType === "minecraft" && <PlayersTab key={activeServer.profile.id} server={activeServer}/>}
              {activeTab === "doctor" && <DoctorTab key={activeServer.profile.id} server={activeServer}/>}
              {activeTab === "monitoring" && <MonitoringTab key={activeServer.profile.id} server={activeServer} onNotify={notify}/>}

              {activeTab === "backups" && (
                <BackupsTab
                  key={activeServer.profile.id}
                  server={activeServer}
                  progress={
                    backupProgressByServer[activeServer.profile.id] ?? null
                  }
                  onUpdateProfile={handleUpdateProfile}
                  onStartServer={(id) =>
                    runServerAction("start", () => api.startServer(id))
                  }
                  onNotify={notify}
                />
              )}

              {activeTab === "config" && (
                <ConfigModsTab
                  key={activeServer.profile.id}
                  server={activeServer}
                  servers={servers}
                  onNotify={notify}
                  onRefreshServers={() => void refreshServers()}
                />
              )}

              {activeTab === "network" && (
                <NetworkSettingsTab
                  key={activeServer.profile.id}
                  server={activeServer}
                  diagnostics={activeDiag}
                  maskExternalIp={settings.maskExternalIp}
                  onToggleMaskIp={() => void handleToggleMaskIp()}
                  onRefreshDiagnostics={(fetchExt) =>
                    refreshDiagnostics(activeServer.profile.id, fetchExt)
                  }
                  onUpdateProfile={handleUpdateProfile}
                  onDeleteProfile={handleDeleteProfile}
                  onNotify={notify}
                />
              )}
            </div>
          </>
        ) : (
          <div className="flex-1 flex items-center justify-center p-6">
            <div className="max-w-md w-full bg-[#11151B] border border-[#222A35] rounded-[4px] p-6 text-center space-y-4">
              <div className="w-11 h-11 mx-auto rounded-[4px] bg-[#171C24] border border-[#222A35] flex items-center justify-center">
                <Server className="w-5 h-5 text-[#38BDF8]" />
              </div>
              <div className="space-y-1.5">
                <h2 className="text-base font-semibold text-[#F8FAFC]">
                  Добро пожаловать в ServerDock
                </h2>
                <p className="text-xs text-[#94A3B8]">
                  Локальная панель управления серверами Minecraft (Vanilla, Paper,
                  Fabric, Forge) и любых кастомных процессов (.exe / .bat).
                </p>
              </div>
              <button
                onClick={() => setShowAddModal(true)}
                className="h-9 px-4 mx-auto rounded-[4px] bg-[#0C4A6E]/70 hover:bg-[#0C4A6E] border border-[#38BDF8]/60 text-xs font-medium text-[#F8FAFC] inline-flex items-center gap-1.5 transition-colors"
              >
                <Plus className="w-4 h-4" />
                <span>Добавить первый сервер</span>
              </button>
            </div>
          </div>
        )}
      </main>

      {/* Modals */}
      <AddServerModal
        open={showAddModal}
        servers={servers}
        onClose={() => setShowAddModal(false)}
        onCreate={handleCreateServer}
      />

      <ConfirmModal
        open={showKillModal && activeServer !== null}
        title="Принудительное завершение (Kill)"
        description={
          activeServer
            ? `Принудительно убить процесс "${activeServer.profile.name}" и только принадлежащее ServerDock дерево процессов? Используйте только если сервер завис и не отвечает на мягкую команду Stop — для Minecraft это может привести к потере несохранённых чанков.`
            : ""
        }
        confirmLabel="Принудительно завершить (Kill)"
        confirmTone="red"
        onConfirm={() => {
          setShowKillModal(false);
          if (activeServer) {
            void runServerAction("kill", () =>
              api.killServer(activeServer.profile.id)
            );
          }
        }}
        onCancel={() => setShowKillModal(false)}
      />

      <CloseGuardModal
        runningServers={closeGuardServers}
        onMinimizeToTray={() => {
          setCloseGuardServers([]);
          void api.hideToTray();
        }}
        onStopAllAndQuit={async () => {
          await api.gracefulShutdownAll();
        }}
        onCancel={() => setCloseGuardServers([])}
      />

      {/* Toast stack */}
      {toasts.length > 0 && (
        <div className="fixed bottom-4 right-4 z-50 space-y-2 max-w-sm">
          {toasts.map((t) => (
            <div
              key={t.id}
              className={`px-3.5 py-2.5 rounded-[4px] border text-xs shadow-lg ${
                t.isError
                  ? "bg-[#11151B] border-[#EF4444]/60 text-[#FCA5A5]"
                  : "bg-[#11151B] border-[#22C55E]/60 text-[#E2E8F0]"
              }`}
            >
              {t.text}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
