import { useCallback, useEffect, useId, useState } from "react";
import {
  Activity,
  Cpu,
  Fan,
  HardDrive,
  MemoryStick,
  Sparkles,
  Thermometer,
  AlertTriangle,
} from "lucide-react";
import { api } from "../api";
import type { HardwareSnapshot, MemoryCleanupResult } from "../types";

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

export function HardwareMonitoringTab() {
  const [snapshot, setSnapshot] = useState<HardwareSnapshot | null>(null);
  const [cleanupResult, setCleanupResult] =
    useState<MemoryCleanupResult | null>(null);
  const [freeing, setFreeing] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const fetchMonitor = useCallback(async () => {
    try {
      const data = await api.getMonitor();
      setSnapshot(data);
      setErrorMsg(null);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  }, []);

  useEffect(() => {
    void fetchMonitor();
    const id = window.setInterval(fetchMonitor, 1500);
    return () => window.clearInterval(id);
  }, [fetchMonitor]);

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
  const primaryDrive = snapshot?.storage?.[0];

  const cpuFreqMhz = cpu?.freq_mhz ?? 0;
  const cpuFreqPct = Math.min(100, (cpuFreqMhz / 6000) * 100);
  const gpuCoreMhz = gpu?.core_clock_mhz ?? 0;
  const gpuCorePct = Math.min(100, (gpuCoreMhz / 3000) * 100);
  const cpuTemp = cpu?.temp_c ?? 0;
  const cpuTempPct = Math.min(100, (cpuTemp / 100) * 100);
  const gpuUsage = gpu?.usage_pct ?? 0;

  const findTemp = (keyword: string) =>
    superio?.temps.find((t) =>
      t.name.toLowerCase().includes(keyword.toLowerCase())
    );
  const sysTemp = findTemp("sys");
  const mosTemp = findTemp("mos");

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
            valueText={cpu?.temp_c != null ? `${cpuTemp.toFixed(1)}` : "--"}
            unit="°C"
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
                  <HardDrive className="w-3.5 h-3.5 text-rose-400" />
                  SSD ({primaryDrive?.drive_letters[0] ?? "C:"})
                </span>
                <span className="font-semibold text-white tabular-nums">
                  {primaryDrive ? `${primaryDrive.used_pct}%` : "--"}
                </span>
              </div>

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
                  {gpu ? `${gpu.temp_c} °C` : "--"}
                </span>
              </div>

              <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-2.5 flex items-center justify-between">
                <span className="text-slate-400">System Temp</span>
                <span className="font-semibold text-white tabular-nums">
                  {sysTemp ? `${sysTemp.celsius.toFixed(1)} °C` : "--"}
                </span>
              </div>

              <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-2.5 flex items-center justify-between">
                <span className="text-slate-400">MOS Temp</span>
                <span className="font-semibold text-white tabular-nums">
                  {mosTemp ? `${mosTemp.celsius.toFixed(1)} °C` : "--"}
                </span>
              </div>
            </div>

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
    </div>
  );
}
