import React from "react";
import { Activity, Clock, Cpu, HardDrive, Users, Wifi } from "lucide-react";
import type { ServerMetricsPoint, ServerView } from "../../types/server";
import { formatRamMb, formatUptime } from "../../lib/formatters";
import { SparklineChart } from "./SparklineChart";

interface MetricsStripProps {
  server: ServerView;
  history: ServerMetricsPoint[];
  systemFreeRamMb: number;
  systemTotalRamMb: number;
  localPortListening: boolean;
}

export const MetricsStrip: React.FC<MetricsStripProps> = ({
  server,
  history,
  systemFreeRamMb,
  systemTotalRamMb,
  localPortListening,
}) => {
  const isRunning =
    server.status === "online" ||
    server.status === "starting" ||
    server.status === "stopping";

  const latest = isRunning ? server.latestMetrics : null;
  const cpuVal = latest ? latest.cpuPercent : 0;
  const ramVal = latest ? latest.ramMb : 0;
  const uptimeVal = latest ? latest.uptimeSec : 0;

  const cpuSeries = history.map((p) => p.cpuPercent);
  const ramSeries = history.map((p) => p.ramMb);

  const ramPeak =
    server.profile.serverType === "minecraft"
      ? server.profile.xmxMb
      : Math.max(...ramSeries, 512);

  const freeRamText =
    latest && latest.systemFreeRamMb > 0
      ? formatRamMb(latest.systemFreeRamMb)
      : systemFreeRamMb > 0
      ? formatRamMb(systemFreeRamMb)
      : "—";

  const totalRamText =
    latest && latest.systemTotalRamMb > 0
      ? formatRamMb(latest.systemTotalRamMb)
      : systemTotalRamMb > 0
      ? formatRamMb(systemTotalRamMb)
      : "—";

  return (
    <div className="grid grid-cols-2 xl:grid-cols-4 gap-3">
      {/* CPU Card */}
      <div className="bg-[#11151B] border border-[#222A35] rounded-[4px] p-3 flex flex-col justify-between">
        <div className="flex items-center justify-between">
          <span className="text-[11px] font-medium uppercase tracking-wider text-[#64748B] flex items-center gap-1.5">
            <Cpu className="w-3.5 h-3.5 text-[#38BDF8]" />
            CPU (TREE)
          </span>
          <span className="text-sm font-semibold mono-metric text-[#F8FAFC]">
            {cpuVal.toFixed(1)}%
          </span>
        </div>
        <div className="mt-2">
          <SparklineChart values={cpuSeries} max={100} color="#38BDF8" height={28} />
        </div>
        <div className="mt-1 flex items-center justify-between text-[10px] text-[#64748B] mono-metric">
          <span>60s window</span>
          <span>{server.pid ? `PID ${server.pid}` : "IDLE"}</span>
        </div>
      </div>

      {/* MEMORY Card */}
      <div className="bg-[#11151B] border border-[#222A35] rounded-[4px] p-3 flex flex-col justify-between">
        <div className="flex items-center justify-between">
          <span className="text-[11px] font-medium uppercase tracking-wider text-[#64748B] flex items-center gap-1.5">
            <HardDrive className="w-3.5 h-3.5 text-[#22C55E]" />
            MEMORY
          </span>
          <span className="text-sm font-semibold mono-metric text-[#F8FAFC]">
            {formatRamMb(ramVal)}
            {server.profile.serverType === "minecraft" && (
              <span className="text-[#64748B] font-normal">
                {" "}
                / {formatRamMb(server.profile.xmxMb)}
              </span>
            )}
          </span>
        </div>
        <div className="mt-2">
          <SparklineChart
            values={ramSeries}
            max={ramPeak}
            color="#22C55E"
            height={28}
          />
        </div>
        <div className="mt-1 flex items-center justify-between text-[10px] text-[#64748B] mono-metric">
          <span>Sys Free: {freeRamText}</span>
          <span>Total: {totalRamText}</span>
        </div>
      </div>

      {/* UPTIME Card */}
      <div className="bg-[#11151B] border border-[#222A35] rounded-[4px] p-3 flex flex-col justify-between">
        <div className="flex items-center justify-between">
          <span className="text-[11px] font-medium uppercase tracking-wider text-[#64748B] flex items-center gap-1.5">
            <Clock className="w-3.5 h-3.5 text-[#F59E0B]" />
            UPTIME
          </span>
          <span
            className={`text-[10px] px-1.5 py-0.5 rounded-[2px] border mono-metric ${
              isRunning
                ? "text-[#22C55E] bg-[#22C55E]/10 border-[#22C55E]/30"
                : "text-[#64748B] bg-[#090B0E] border-[#222A35]"
            }`}
          >
            {isRunning ? "ACTIVE" : "STOPPED"}
          </span>
        </div>
        <div className="my-1.5 text-xl font-semibold mono-metric text-[#F8FAFC] tracking-tight">
          {formatUptime(uptimeVal)}
        </div>
        <div className="text-[10px] text-[#64748B] mono-metric truncate">
          {server.exitCode !== null && !isRunning
            ? `Last exit code: ${server.exitCode}`
            : server.profile.serverType === "minecraft"
            ? `Heap: ${server.profile.xmsMb}M – ${server.profile.xmxMb}M`
            : `Stop cmd: ${server.profile.stopCommand || "stop"}`}
        </div>
      </div>

      {/* PLAYERS / PORT STATUS Card */}
      <div className="bg-[#11151B] border border-[#222A35] rounded-[4px] p-3 flex flex-col justify-between">
        <div className="flex items-center justify-between">
          <span className="text-[11px] font-medium uppercase tracking-wider text-[#64748B] flex items-center gap-1.5">
            {server.profile.serverType === "minecraft" ? (
              <>
                <Users className="w-3.5 h-3.5 text-[#38BDF8]" />
                PLAYERS
              </>
            ) : (
              <>
                <Wifi className="w-3.5 h-3.5 text-[#38BDF8]" />
                PORT STATUS
              </>
            )}
          </span>
          <Activity
            className={`w-3.5 h-3.5 ${
              localPortListening ? "text-[#22C55E]" : "text-[#64748B]"
            }`}
          />
        </div>

        {server.profile.serverType === "minecraft" ? (
          <>
            <div className="my-1.5 flex items-baseline gap-2">
              <span className="text-xl font-semibold mono-metric text-[#F8FAFC]">
                {server.onlinePlayers.length}
              </span>
              <span className="text-xs text-[#64748B]">онлайн</span>
            </div>
            <div className="text-[10px] text-[#94A3B8] truncate mono-metric">
              {server.onlinePlayers.length > 0
                ? server.onlinePlayers.join(", ")
                : localPortListening
                ? `Port :${server.profile.port} listening`
                : "Нет активных игроков"}
            </div>
          </>
        ) : (
          <>
            <div className="my-1.5 flex items-center gap-2">
              <span
                className={`text-sm font-semibold mono-metric ${
                  localPortListening ? "text-[#22C55E]" : "text-[#94A3B8]"
                }`}
              >
                {localPortListening ? "LISTENING" : "CLOSED"}
              </span>
            </div>
            <div className="text-[10px] text-[#64748B] mono-metric">
              TCP :{server.profile.port} (local check)
            </div>
          </>
        )}
      </div>
    </div>
  );
};
