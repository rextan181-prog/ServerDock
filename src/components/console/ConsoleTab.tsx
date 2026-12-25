import React from "react";
import type { LogEntry, ServerMetricsPoint, ServerView } from "../../types/server";
import { MetricsStrip } from "./MetricsStrip";
import { TerminalView } from "./TerminalView";
import { CommandBar } from "./CommandBar";

interface ConsoleTabProps {
  server: ServerView;
  logs: LogEntry[];
  metricsHistory: ServerMetricsPoint[];
  systemFreeRamMb: number;
  systemTotalRamMb: number;
  localPortListening: boolean;
  onClearLogs: () => void;
  onSendCommand: (cmd: string) => Promise<void>;
}

export const ConsoleTab: React.FC<ConsoleTabProps> = ({
  server,
  logs,
  metricsHistory,
  systemFreeRamMb,
  systemTotalRamMb,
  localPortListening,
  onClearLogs,
  onSendCommand,
}) => {
  const isRunning =
    server.status === "online" ||
    server.status === "starting" ||
    server.status === "stopping";

  return (
    <div className="h-full flex flex-col gap-3 min-h-0">
      <MetricsStrip
        server={server}
        history={metricsHistory}
        systemFreeRamMb={systemFreeRamMb}
        systemTotalRamMb={systemTotalRamMb}
        localPortListening={localPortListening}
      />

      <TerminalView logs={logs} onClear={onClearLogs} />

      <CommandBar
        disabled={!isRunning}
        macros={server.profile.macros}
        onSend={onSendCommand}
      />
    </div>
  );
};
