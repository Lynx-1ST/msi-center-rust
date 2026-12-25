import { useCallback, useEffect, useId, useState } from "react";
import {
  Activity,
  Cpu,
  Fan,
  HardDrive,
  MemoryStick,
  RotateCcw,
  Sparkles,
  Thermometer,
  AlertTriangle,
  Zap,
} from "lucide-react";
import { api, formatTemp } from "../api";
import type { HardwareSnapshot, MemoryCleanupResult, TempUnit } from "../types";

const MAX_HISTORY = 60;

interface MinMaxStat {
  min: number;
  max: number;
}

interface TelemetryHistory {
  cpuTemp: number[];
  gpuTemp: number[];
  cpuFreq: number[];
  gpuClock: number[];
  cpuTempStats: MinMaxStat | null;
  gpuTempStats: MinMaxStat | null;
  cpuFreqStats: MinMaxStat | null;
  gpuClockStats: MinMaxStat | null;
}

const EMPTY_HISTORY: TelemetryHistory = {
  cpuTemp: [],
  gpuTemp: [],
  cpuFreq: [],
  gpuClock: [],
  cpuTempStats: null,
  gpuTempStats: null,
  cpuFreqStats: null,
  gpuClockStats: null,
};

function updateMinMax(prev: MinMaxStat | null, val: number): MinMaxStat {
  if (!prev) return { min: val, max: val };
  return { min: Math.min(prev.min, val), max: Math.max(prev.max, val) };
}

function appendSample(arr: number[], val: number): number[] {
  const next = [...arr, val];
  return next.length > MAX_HISTORY ? next.slice(next.length - MAX_HISTORY) : next;
}

function Sparkline({
  values,
  color,
  minBound,
  maxBound,
}: {
  values: number[];
  color: string;
  minBound?: number;
  maxBound?: number;
}) {
  if (values.length < 2) {
    return <div className="h-7 flex items-center text-[10px] text-slate-600">Collecting...</div>;
  }
  const w = 140;
  const h = 28;
  const lo = minBound ?? Math.min(...values);
  const hi = maxBound ?? Math.max(...values);
  const span = Math.max(1, hi - lo);
  const pts = values
    .map((v, i) => {
      const x = (i / (values.length - 1)) * w;
      const y = h - 2 - ((v - lo) / span) * (h - 4);
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");

  return (
    <svg viewBox={`0 0 ${w} ${h}`} className="w-full h-7 overflow-visible">
      <polyline
        fill="none"
        stroke={color}
        strokeWidth="1.8"
        strokeLinecap="round"
        strokeLinejoin="round"
        points={pts}
      />
    </svg>
  );
}

interface CircularGaugeProps {
  label: string;
  valueText: string;
  unit: string;
  sublabel?: string;
  percent: number;
}

function CircularGauge({
  label,
  valueText,
  unit,
  sublabel,
  percent,
}: CircularGaugeProps) {
  const gradId = useId();
  const clamped = Math.max(0, Math.min(100, percent));
  const radius = 52;
  const circumference = 2 * Math.PI * radius;
  const strokeDashoffset = circumference - (clamped / 100) * circumference;

  return (
    <div className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-4 flex flex-col items-center justify-between relative overflow-hidden">
      <div className="w-full flex items-center justify-between text-xs text-slate-400 mb-2">
        <span className="font-medium text-slate-300">{label}</span>
        <span className="tabular-nums text-[11px] text-slate-500">
          {Math.round(clamped)}%
        </span>
      </div>

      <div className="relative w-32 h-32 flex items-center justify-center">
        <svg className="w-32 h-32 -rotate-90" viewBox="0 0 128 128">
          <defs>
            <linearGradient id={gradId} x1="0%" y1="0%" x2="100%" y2="100%">
              <stop offset="0%" stopColor="#e11d48" />
              <stop offset="100%" stopColor="#6366f1" />
            </linearGradient>
          </defs>
          <circle
            cx="64"
            cy="64"
            r={radius}
            fill="none"
            stroke="#262b38"
            strokeWidth="10"
          />
          <circle
            cx="64"
            cy="64"
            r={radius}
            fill="none"
            stroke={`url(#${gradId})`}
            strokeWidth="10"
            strokeLinecap="round"
            strokeDasharray={circumference}
            strokeDashoffset={strokeDashoffset}
            className="transition-[stroke-dashoffset] duration-500 ease-out"
          />
        </svg>
        <div className="absolute inset-0 flex flex-col items-center justify-center text-center">
          <span className="text-2xl font-bold tracking-tight text-white tabular-nums leading-none">
            {valueText}
          </span>
          <span className="text-[11px] text-slate-400 mt-1">{unit}</span>
        </div>
      </div>

      <p className="text-[11px] text-slate-400 mt-2 truncate max-w-full">
        {sublabel ?? "\u00A0"}
      </p>
    </div>
  );
}

export function HardwareMonitoringTab({
  tempUnit = "C",
  pollMs = 1500,
}: {
  tempUnit?: TempUnit;
  pollMs?: number;
}) {
  const [snapshot, setSnapshot] = useState<HardwareSnapshot | null>(null);
  const [cleanupResult, setCleanupResult] =
    useState<MemoryCleanupResult | null>(null);
  const [freeing, setFreeing] = useState(false);
  const [history, setHistory] = useState<TelemetryHistory>(EMPTY_HISTORY);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const fetchMonitor = useCallback(async () => {
    try {
      const data = await api.getMonitor();
      setSnapshot(data);
      setHistory((prev) => {
        const cpuT = data.cpu?.temp_c;
        const gpuT = data.gpu?.temp_c;
        const cpuF = data.cpu?.freq_mhz;
        const gpuC = data.gpu?.core_clock_mhz;
        return {
          cpuTemp: cpuT != null ? appendSample(prev.cpuTemp, cpuT) : prev.cpuTemp,
          gpuTemp: gpuT != null ? appendSample(prev.gpuTemp, gpuT) : prev.gpuTemp,
          cpuFreq: cpuF != null ? appendSample(prev.cpuFreq, cpuF) : prev.cpuFreq,
          gpuClock: gpuC != null ? appendSample(prev.gpuClock, gpuC) : prev.gpuClock,
          cpuTempStats: cpuT != null ? updateMinMax(prev.cpuTempStats, cpuT) : prev.cpuTempStats,
          gpuTempStats: gpuT != null ? updateMinMax(prev.gpuTempStats, gpuT) : prev.gpuTempStats,
          cpuFreqStats: cpuF != null ? updateMinMax(prev.cpuFreqStats, cpuF) : prev.cpuFreqStats,
          gpuClockStats: gpuC != null ? updateMinMax(prev.gpuClockStats, gpuC) : prev.gpuClockStats,
        };
      });
      setErrorMsg(null);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  }, []);

  useEffect(() => {
    void fetchMonitor();
    const id = window.setInterval(fetchMonitor, pollMs);
    return () => window.clearInterval(id);
  }, [fetchMonitor, pollMs]);

  const handleFreeMemory = async () => {
    setFreeing(true);
    try {
      const res = await api.freeMemory();
      setCleanupResult(res);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setFreeing(false);
    }
  };

  const cpu = snapshot?.cpu;
  const gpu = snapshot?.gpu;
  const superio = snapshot?.superio;
  const drives = snapshot?.storage ?? [];

  const cpuFreqMhz = cpu?.freq_mhz ?? 0;
  const cpuFreqPct = Math.min(100, (cpuFreqMhz / 6000) * 100);
  const gpuCoreMhz = gpu?.core_clock_mhz ?? 0;
  const gpuCorePct = Math.min(100, (gpuCoreMhz / 3000) * 100);
  const cpuTemp = cpu?.temp_c ?? 0;
  const cpuTempPct = Math.min(100, (cpuTemp / 100) * 100);
  const gpuUsage = gpu?.usage_pct ?? 0;

  const displayTempVal = (c: number | null | undefined) => {
    if (c == null || Number.isNaN(c)) return "--";
    const val = tempUnit === "F" ? (c * 9) / 5 + 32 : c;
    return val.toFixed(1);
  };

  const warnings = [
    snapshot?.cpu_error && `CPU: ${snapshot.cpu_error}`,
    snapshot?.gpu_error && `GPU: ${snapshot.gpu_error}`,
    snapshot?.superio_error && `Super I/O: ${snapshot.superio_error}`,
    snapshot?.storage_error && `Storage: ${snapshot.storage_error}`,
    errorMsg,
  ].filter(Boolean) as string[];

  return (
    <div className="space-y-4">
      {/* Top Action Bar */}
      <div className="flex flex-wrap items-center justify-between gap-3 bg-[#1a1d26] border border-[#262b38] rounded-2xl px-4 py-3">
        <div className="flex items-center gap-3">
          <Activity className="w-4 h-4 text-rose-400" />
          <div>
            <h2 className="text-sm font-semibold text-white">
              Real-Time Hardware Telemetry
            </h2>
            <p className="text-xs text-slate-400">
              {cpu?.name ?? "Detecting CPU..."} &bull;{" "}
              {gpu?.name ?? "Detecting GPU..."}
            </p>
          </div>
        </div>

        <div className="flex items-center gap-3">
          {cleanupResult && (
            <span className="text-xs px-2.5 py-1 rounded-lg bg-emerald-500/10 border border-emerald-500/30 text-emerald-300 tabular-nums">
              Freed {cleanupResult.freed_mb.toFixed(0)} MB (
              {cleanupResult.trimmed_processes} processes)
            </span>
          )}
          <button
            type="button"
            onClick={handleFreeMemory}
            disabled={freeing}
            className="flex items-center gap-2 px-3.5 py-2 rounded-xl text-xs font-medium bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white hover:opacity-95 disabled:opacity-50 transition cursor-pointer shadow-md shadow-rose-600/20"
          >
            <Sparkles className="w-3.5 h-3.5" />
            <span>{freeing ? "Freeing..." : "Free Up Memory"}</span>
          </button>
        </div>
      </div>

      {warnings.length > 0 && (
        <div className="bg-amber-500/10 border border-amber-500/30 rounded-xl px-4 py-2.5 text-xs text-amber-200 flex items-start gap-2">
          <AlertTriangle className="w-4 h-4 text-amber-400 shrink-0 mt-0.5" />
          <div className="space-y-0.5">
            {warnings.map((w, i) => (
              <div key={i}>{w}</div>
            ))}
          </div>
        </div>
      )}

      {/* Main Grid: 4 Gauges + Right Metrics */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-4">
        {/* Left: 4 Circular SVG Gauges */}
        <div className="lg:col-span-7 grid grid-cols-1 sm:grid-cols-2 gap-4">
          <CircularGauge
            label="CPU Frequency"
            valueText={cpu?.freq_mhz != null ? `${Math.round(cpuFreqMhz)}` : "--"}
            unit="MHz"
            sublabel={cpu?.freq_source ?? "PDH Performance"}
            percent={cpuFreqPct}
          />
          <CircularGauge
            label="GPU Core Clock"
            valueText={gpu ? `${gpuCoreMhz}` : "--"}
            unit="MHz"
            sublabel={gpu?.backend ?? "NVAPI"}
            percent={gpuCorePct}
          />
          <CircularGauge
            label="CPU Temperature"
            valueText={displayTempVal(cpu?.temp_c)}
            unit={`°${tempUnit}`}
            sublabel={cpu?.temp_source ?? "PawnIO SMU"}
            percent={cpuTempPct}
          />
          <CircularGauge
            label="GPU Usage"
            valueText={gpu ? `${gpuUsage}` : "--"}
            unit="%"
            sublabel={gpu?.name ?? "NVIDIA GPU"}
            percent={gpuUsage}
          />
        </div>

        {/* Right: Detailed Metrics List */}
        <div className="lg:col-span-5 space-y-4">
          {/* Quick Utilization & Board Temps */}
          <div className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-4 space-y-3">
            <h3 className="text-xs font-semibold uppercase tracking-wider text-slate-400 flex items-center gap-2">
              <Cpu className="w-3.5 h-3.5 text-indigo-400" />
              System &amp; GPU Metrics
            </h3>

            <div className="grid grid-cols-2 gap-2.5 text-xs">
              <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-2.5 flex items-center justify-between">
                <span className="text-slate-400 flex items-center gap-1.5">
                  <Cpu className="w-3.5 h-3.5 text-indigo-400" />
                  CPU Usage
                </span>
                <span className="font-semibold text-white tabular-nums">
                  {cpu ? `${cpu.usage_pct.toFixed(1)}%` : "--"}
                </span>
              </div>

              <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-2.5 flex items-center justify-between">
                <span className="text-slate-400 flex items-center gap-1.5">
                  <Zap className="w-3.5 h-3.5 text-amber-400" />
                  GPU Power
                </span>
                <span className="font-semibold text-white tabular-nums">
                  {gpu?.power_watts != null ? `${gpu.power_watts.toFixed(1)} W` : "--"}
                </span>
              </div>

              <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-2.5 flex items-center justify-between">
                <span className="text-slate-400 flex items-center gap-1.5">
                  <MemoryStick className="w-3.5 h-3.5 text-indigo-400" />
                  GPU Mem Clock
                </span>
                <span className="font-semibold text-white tabular-nums">
                  {gpu ? `${gpu.mem_clock_mhz} MHz` : "--"}
                </span>
              </div>

              <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-2.5 flex items-center justify-between">
                <span className="text-slate-400 flex items-center gap-1.5">
                  <Thermometer className="w-3.5 h-3.5 text-rose-400" />
                  GPU Temp
                </span>
                <span className="font-semibold text-white tabular-nums">
                  {gpu ? formatTemp(gpu.temp_c, tempUnit) : "--"}
                </span>
              </div>

              <div className="col-span-2 bg-[#12141a] border border-[#262b38] rounded-xl p-2.5 flex items-center justify-between">
                <span className="text-slate-400 flex items-center gap-1.5">
                  <MemoryStick className="w-3.5 h-3.5 text-rose-400" />
                  GPU VRAM Usage
                </span>
                <span className="font-semibold text-white tabular-nums">
                  {gpu?.vram_used_mb != null && gpu?.vram_total_mb != null
                    ? `${(gpu.vram_used_mb / 1024).toFixed(1)} / ${(gpu.vram_total_mb / 1024).toFixed(1)} GB`
                    : "--"}
                </span>
              </div>
            </div>

            {/* All Super I/O Board Temperatures */}
            {superio && superio.temps.length > 0 && (
              <div className="pt-1 border-t border-[#262b38] grid grid-cols-2 sm:grid-cols-3 gap-2 text-xs">
                {superio.temps.map((t) => (
                  <div
                    key={`${t.ec_page}-${t.ec_reg}`}
                    className="bg-[#12141a] border border-[#262b38] rounded-xl px-2.5 py-1.5 flex items-center justify-between"
                  >
                    <span className="text-slate-400 truncate pr-1">{t.name}</span>
                    <span className="font-semibold text-white tabular-nums shrink-0">
                      {formatTemp(t.celsius, tempUnit)}
                    </span>
                  </div>
                ))}
              </div>
            )}

            {/* All SSD Drives */}
            {drives.length > 0 && (
              <div className="pt-1 border-t border-[#262b38] space-y-1.5 text-xs">
                {drives.map((d) => (
                  <div
                    key={`${d.disk_number}-${d.serial_number}`}
                    className="bg-[#12141a] border border-[#262b38] rounded-xl px-3 py-2 flex items-center justify-between gap-2 tabular-nums"
                  >
                    <span className="text-slate-300 flex items-center gap-1.5 truncate">
                      <HardDrive className="w-3.5 h-3.5 text-rose-400 shrink-0" />
                      <span className="truncate">
                        {d.drive_letters.join(", ") || `Disk ${d.disk_number}`} &bull; {d.model}
                      </span>
                    </span>
                    <span className="text-white font-semibold shrink-0">
                      {d.used_pct}%
                      {d.temp_c != null ? ` • ${formatTemp(d.temp_c, tempUnit)}` : ""}
                    </span>
                  </div>
                ))}
              </div>
            )}

            {/* GPU Fans */}
            {gpu && gpu.fans.length > 0 && (
              <div className="pt-1 border-t border-[#262b38] flex flex-wrap gap-2">
                {gpu.fans.map((f) => (
                  <div
                    key={f.id}
                    className="flex-1 min-w-[120px] bg-[#12141a] border border-[#262b38] rounded-xl px-3 py-2 flex items-center justify-between text-xs"
                  >
                    <span className="text-slate-400">GPU Fan {f.id}</span>
                    <span className="font-medium text-white tabular-nums">
                      {f.rpm} RPM ({f.duty_pct}%)
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>

          {/* 8 Motherboard Fans */}
          <div className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-4 space-y-3">
            <div className="flex items-center justify-between">
              <h3 className="text-xs font-semibold uppercase tracking-wider text-slate-400 flex items-center gap-2">
                <Fan className="w-3.5 h-3.5 text-rose-400" />
                Motherboard Fans ({superio?.chip_name ?? "NCT6687D"})
              </h3>
              <span className="text-[11px] text-slate-500 tabular-nums">
                8 Channels
              </span>
            </div>

            <div className="grid grid-cols-2 gap-2">
              {(superio?.fans ??
                ["CPU1", "PUMP1", "SYS1", "SYS2", "SYS3", "SYS4", "SYS5", "SYS6"].map(
                  (name, id) => ({ id, name, rpm: 0, duty_pct: 0 })
                )
              ).map((fan) => (
                <div
                  key={fan.id}
                  className="bg-[#12141a] border border-[#262b38] rounded-xl px-3 py-2 flex items-center justify-between text-xs"
                >
                  <span className="font-medium text-slate-300">{fan.name}</span>
                  <div className="text-right tabular-nums">
                    <span className="text-white font-semibold">
                      {superio ? `${fan.rpm}` : "--"}
                    </span>
                    <span className="text-slate-500 text-[11px] ml-1">RPM</span>
                    {superio && (
                      <span className="text-indigo-400 text-[11px] ml-1.5">
                        {fan.duty_pct}%
                      </span>
                    )}
                  </div>
                </div>
              ))}
            </div>
          </div>
        </div>
      </div>

      {/* Live 60-Sample Trend Sparklines & Min/Max */}
      <div className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-4 space-y-3">
        <div className="flex items-center justify-between">
          <h3 className="text-xs font-semibold uppercase tracking-wider text-slate-400 flex items-center gap-2">
            <Activity className="w-3.5 h-3.5 text-indigo-400" />
            Live History (Last {MAX_HISTORY} Samples)
          </h3>
          <button
            type="button"
            onClick={() => setHistory(EMPTY_HISTORY)}
            className="flex items-center gap-1 px-2.5 py-1 rounded-lg bg-[#12141a] border border-[#262b38] text-[11px] text-slate-300 hover:text-white cursor-pointer"
          >
            <RotateCcw className="w-3 h-3" />
            <span>Reset Min/Max</span>
          </button>
        </div>
        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-3 text-xs">
          <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3 space-y-1.5">
            <div className="flex justify-between">
              <span className="text-slate-400">CPU Temp</span>
              <span className="text-[11px] text-slate-300 tabular-nums">
                {history.cpuTempStats
                  ? `${formatTemp(history.cpuTempStats.min, tempUnit)} / ${formatTemp(history.cpuTempStats.max, tempUnit)}`
                  : "--"}
              </span>
            </div>
            <Sparkline values={history.cpuTemp} color="#e11d48" minBound={20} maxBound={95} />
          </div>
          <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3 space-y-1.5">
            <div className="flex justify-between">
              <span className="text-slate-400">GPU Temp</span>
              <span className="text-[11px] text-slate-300 tabular-nums">
                {history.gpuTempStats
                  ? `${formatTemp(history.gpuTempStats.min, tempUnit)} / ${formatTemp(history.gpuTempStats.max, tempUnit)}`
                  : "--"}
              </span>
            </div>
            <Sparkline values={history.gpuTemp} color="#6366f1" minBound={20} maxBound={90} />
          </div>
          <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3 space-y-1.5">
            <div className="flex justify-between">
              <span className="text-slate-400">CPU Clock</span>
              <span className="text-[11px] text-slate-300 tabular-nums">
                {history.cpuFreqStats
                  ? `${Math.round(history.cpuFreqStats.min)} / ${Math.round(history.cpuFreqStats.max)} MHz`
                  : "--"}
              </span>
            </div>
            <Sparkline values={history.cpuFreq} color="#10b981" minBound={1000} maxBound={5500} />
          </div>
          <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3 space-y-1.5">
            <div className="flex justify-between">
              <span className="text-slate-400">GPU Core</span>
              <span className="text-[11px] text-slate-300 tabular-nums">
                {history.gpuClockStats
                  ? `${Math.round(history.gpuClockStats.min)} / ${Math.round(history.gpuClockStats.max)} MHz`
                  : "--"}
              </span>
            </div>
            <Sparkline values={history.gpuClock} color="#f59e0b" minBound={0} maxBound={2500} />
          </div>
        </div>
      </div>
    </div>
  );
}
