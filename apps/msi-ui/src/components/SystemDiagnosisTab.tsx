import { useCallback, useEffect, useId, useState } from "react";
import {
  HardDrive,
  MemoryStick,
  RefreshCw,
  ShieldCheck,
  Sparkles,
  Trash2,
  AlertTriangle,
} from "lucide-react";
import { api, formatTemp } from "../api";
import type {
  MemoryCleanupResult,
  StorageDriveInfo,
  SystemDiagnosisSnapshot,
  TempUnit,
} from "../types";

function formatDataVolume(gb: number | null | undefined): string {
  if (gb == null) return "--";
  if (gb >= 1000) return `${(gb / 1024).toFixed(2)} TB`;
  return `${gb} GB`;
}

function SmallDonut({
  percent,
  centerText,
  subText,
  colorA = "#e11d48",
  colorB = "#6366f1",
}: {
  percent: number;
  centerText: string;
  subText: string;
  colorA?: string;
  colorB?: string;
}) {
  const gradId = useId();
  const clamped = Math.max(0, Math.min(100, percent));
  const radius = 26;
  const circ = 2 * Math.PI * radius;
  const offset = circ - (clamped / 100) * circ;

  return (
    <div className="flex flex-col items-center">
      <div className="relative w-16 h-16 flex items-center justify-center">
        <svg className="w-16 h-16 -rotate-90" viewBox="0 0 64 64">
          <defs>
            <linearGradient id={gradId} x1="0%" y1="0%" x2="100%" y2="100%">
              <stop offset="0%" stopColor={colorA} />
              <stop offset="100%" stopColor={colorB} />
            </linearGradient>
          </defs>
          <circle
            cx="32"
            cy="32"
            r={radius}
            fill="none"
            stroke="#262b38"
            strokeWidth="6"
          />
          <circle
            cx="32"
            cy="32"
            r={radius}
            fill="none"
            stroke={`url(#${gradId})`}
            strokeWidth="6"
            strokeLinecap="round"
            strokeDasharray={circ}
            strokeDashoffset={offset}
          />
        </svg>
        <span className="absolute text-xs font-bold text-white tabular-nums">
          {centerText}
        </span>
      </div>
      <span className="text-[11px] text-slate-400 mt-1">{subText}</span>
    </div>
  );
}

function HealthBadge({ status }: { status: StorageDriveInfo["health_status"] }) {
  const styles: Record<StorageDriveInfo["health_status"], string> = {
    Healthy: "bg-emerald-500/15 text-emerald-300 border-emerald-500/30",
    Good: "bg-sky-500/15 text-sky-300 border-sky-500/30",
    Warning: "bg-amber-500/15 text-amber-300 border-amber-500/30",
    Bad: "bg-rose-500/15 text-rose-300 border-rose-500/30",
    Unknown: "bg-slate-700/40 text-slate-300 border-slate-600/40",
  };
  const style = styles[status] ?? styles.Unknown;

  return (
    <span
      className={`text-[11px] font-medium px-2.5 py-0.5 rounded-full border ${style}`}
    >
      {status}
    </span>
  );
}

export function SystemDiagnosisTab({
  tempUnit = "C",
}: {
  tempUnit?: TempUnit;
}) {
  const [diag, setDiag] = useState<SystemDiagnosisSnapshot | null>(null);
  const [loading, setLoading] = useState(false);
  const [freeing, setFreeing] = useState(false);
  const [cleanupResult, setCleanupResult] =
    useState<MemoryCleanupResult | null>(null);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);

  const refresh = useCallback(async (showSpinner = true, forceDrives = false) => {
    if (showSpinner) {
      setLoading(true);
    }
    try {
      const data = forceDrives
        ? await api.refreshDiagnosis()
        : await api.getDiagnosis();
      setDiag(data);
      setStatusMsg(null);
    } catch (err) {
      if (showSpinner) {
        setStatusMsg(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (showSpinner) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    void refresh(true, false);
    const id = window.setInterval(() => {
      void refresh(false, false);
    }, 2000);
    return () => window.clearInterval(id);
  }, [refresh]);

  const handleCleanupDisk = async () => {
    try {
      await api.cleanupDisk();
      setStatusMsg("Launched Windows Disk Cleanup (cleanmgr.exe).");
    } catch (err) {
      setStatusMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleFreeMemory = async () => {
    setFreeing(true);
    try {
      const res = await api.freeMemory();
      setCleanupResult(res);
      await refresh();
    } catch (err) {
      setStatusMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setFreeing(false);
    }
  };

  const checker = diag?.checker;

  return (
    <div className="space-y-5">
      {/* System Checker */}
      <section className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-5 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <ShieldCheck className="w-5 h-5 text-rose-400" />
            <div>
              <h2 className="text-sm font-semibold text-white">
                System Checker
              </h2>
              <p className="text-xs text-slate-400">
                Disk capacity &amp; physical memory optimization
              </p>
            </div>
          </div>

          <button
            type="button"
            onClick={() => void refresh(true, true)}
            disabled={loading}
            className="flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-medium bg-[#12141a] border border-[#262b38] text-slate-300 hover:text-white hover:border-slate-500 transition cursor-pointer"
          >
            <RefreshCw
              className={`w-3.5 h-3.5 ${loading ? "animate-spin" : ""}`}
            />
            <span>Refresh</span>
          </button>
        </div>

        {diag?.checker_error && (
          <div className="bg-amber-500/10 border border-amber-500/30 rounded-xl px-3.5 py-2 text-xs text-amber-200 flex items-center gap-2">
            <AlertTriangle className="w-4 h-4 text-amber-400 shrink-0" />
            <span>{diag.checker_error}</span>
          </div>
        )}
        {statusMsg && (
          <div className="bg-indigo-500/10 border border-indigo-500/30 rounded-xl px-3.5 py-2 text-xs text-indigo-200 flex items-center gap-2">
            <AlertTriangle className="w-4 h-4 text-indigo-400 shrink-0" />
            <span>{statusMsg}</span>
          </div>
        )}

        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
          {/* Disk Card */}
          <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-4 flex items-center justify-between gap-4">
            <div className="flex-1 space-y-2">
              <div className="flex items-center justify-between text-xs">
                <span className="text-slate-300 font-medium flex items-center gap-1.5">
                  <HardDrive className="w-4 h-4 text-rose-400" />
                  Disk Activity
                </span>
                <span className="font-bold text-white tabular-nums">
                  {checker ? `${checker.disk_usage_pct}%` : "--"}
                </span>
              </div>
              <div className="h-2 rounded-full bg-[#1a1d26] overflow-hidden">
                <div
                  className="h-full rounded-full bg-gradient-to-r from-[#e11d48] to-[#6366f1] transition-all duration-500"
                  style={{ width: `${checker?.disk_usage_pct ?? 0}%` }}
                />
              </div>
              <p className="text-[11px] text-slate-400">
                Real-time disk I/O load &bull; Launch Windows Disk Cleanup
              </p>
            </div>

            <button
              type="button"
              onClick={handleCleanupDisk}
              className="shrink-0 flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-xs font-medium bg-[#1a1d26] border border-[#262b38] text-slate-200 hover:border-rose-500/60 hover:text-white transition cursor-pointer"
            >
              <Trash2 className="w-3.5 h-3.5 text-rose-400" />
              <span>Clean Up Disk</span>
            </button>
          </div>

          {/* Memory Card */}
          <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-4 flex items-center justify-between gap-4">
            <div className="flex-1 space-y-2">
              <div className="flex items-center justify-between text-xs">
                <span className="text-slate-300 font-medium flex items-center gap-1.5">
                  <MemoryStick className="w-4 h-4 text-indigo-400" />
                  Memory Usage
                </span>
                <span className="font-bold text-white tabular-nums">
                  {checker ? `${checker.memory_usage_pct}%` : "--"}
                </span>
              </div>
              <div className="h-2 rounded-full bg-[#1a1d26] overflow-hidden">
                <div
                  className="h-full rounded-full bg-gradient-to-r from-[#6366f1] to-[#e11d48] transition-all duration-500"
                  style={{ width: `${checker?.memory_usage_pct ?? 0}%` }}
                />
              </div>
              <p className="text-[11px] text-slate-400 tabular-nums">
                {checker
                  ? `${Math.round(
                      (checker.total_memory_mb - checker.available_memory_mb) /
                        1024
                    )} GB / ${Math.round(
                      checker.total_memory_mb / 1024
                    )} GB used`
                  : "Reading physical memory..."}
                {cleanupResult &&
                  ` • Freed ${cleanupResult.freed_mb.toFixed(0)} MB`}
              </p>
            </div>

            <button
              type="button"
              onClick={handleFreeMemory}
              disabled={freeing}
              className="shrink-0 flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-xs font-medium bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white hover:opacity-95 disabled:opacity-50 transition cursor-pointer"
            >
              <Sparkles className="w-3.5 h-3.5" />
              <span>{freeing ? "Freeing..." : "Free Up Memory"}</span>
            </button>
          </div>
        </div>
      </section>

      {/* Storage Status */}
      <section className="space-y-3">
        <div className="flex items-center justify-between">
          <h3 className="text-sm font-semibold text-white flex items-center gap-2">
            <HardDrive className="w-4 h-4 text-indigo-400" />
            Storage Status ({diag?.drives.length ?? 0} Drives)
          </h3>
          {diag?.drives_error && (
            <span className="text-xs text-amber-300">{diag.drives_error}</span>
          )}
        </div>

        <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
          {(diag?.drives ?? []).map((drive) => (
            <div
              key={`${drive.disk_number}-${drive.serial_number}`}
              className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-4 flex flex-col sm:flex-row items-start sm:items-center justify-between gap-4"
            >
              <div className="space-y-2 min-w-0 flex-1">
                <div className="flex items-center gap-2 flex-wrap">
                  <span className="text-sm font-semibold text-white truncate">
                    {drive.model}
                  </span>
                  <HealthBadge status={drive.health_status} />
                </div>

                <div className="grid grid-cols-2 gap-x-4 gap-y-1 text-xs text-slate-400 tabular-nums">
                  <div>
                    Volumes:{" "}
                    <span className="text-slate-200 font-medium">
                      {drive.drive_letters.join(", ") || `Disk ${drive.disk_number}`}
                    </span>
                  </div>
                  <div>
                    Firmware:{" "}
                    <span className="text-slate-200 font-medium">
                      {drive.firmware_rev || "N/A"}
                    </span>
                  </div>
                  <div>
                    PCIe Link:{" "}
                    <span className="text-slate-200 font-medium">
                      {drive.pcie_current ?? (drive.is_nvme ? "NVMe" : "SATA")}
                      {drive.pcie_max ? ` / ${drive.pcie_max}` : ""}
                    </span>
                  </div>
                  <div>
                    Life / Hours:{" "}
                    <span className="text-slate-200 font-medium">
                      {drive.life_cycle_pct != null
                        ? `${drive.life_cycle_pct}%`
                        : "--"}{" "}
                      {drive.power_on_hours != null
                        ? `(${drive.power_on_hours}h)`
                        : ""}
                    </span>
                  </div>
                </div>

                <div className="text-[11px] text-slate-400 tabular-nums pt-1">
                  <div>
                    Used{" "}
                    <span className="text-slate-200 font-medium">
                      {drive.used_gb.toFixed(1)} GB
                    </span>{" "}
                    &bull; Free{" "}
                    <span className="text-slate-200 font-medium">
                      {drive.free_gb.toFixed(1)} GB
                    </span>{" "}
                    &bull; Total{" "}
                    <span className="text-slate-200 font-medium">
                      {drive.total_gb.toFixed(1)} GB
                    </span>
                  </div>
                  {(drive.host_reads_gb != null || drive.host_writes_gb != null || drive.serial_number) && (
                    <div className="pt-0.5 text-slate-400">
                      Reads{" "}
                      <span className="text-slate-200 font-medium">
                        {formatDataVolume(drive.host_reads_gb)}
                      </span>{" "}
                      &bull; Writes{" "}
                      <span className="text-slate-200 font-medium">
                        {formatDataVolume(drive.host_writes_gb)}
                      </span>
                      {drive.serial_number ? ` • SN: ${drive.serial_number}` : ""}
                    </div>
                  )}
                </div>
              </div>

              <div className="flex items-center gap-4 shrink-0 self-center sm:self-auto">
                <SmallDonut
                  percent={drive.used_pct}
                  centerText={`${drive.used_pct}%`}
                  subText="Capacity"
                />
                <SmallDonut
                  percent={
                    drive.temp_c != null
                      ? Math.min(100, Math.max(0, drive.temp_c))
                      : 0
                  }
                  centerText={
                    drive.temp_c != null
                      ? formatTemp(drive.temp_c, tempUnit).replace(/\s*°[CF]$/, "°")
                      : "--"
                  }
                  subText={`Temp °${tempUnit}`}
                  colorA="#6366f1"
                  colorB="#e11d48"
                />
              </div>
            </div>
          ))}
        </div>
      </section>
    </div>
  );
}
