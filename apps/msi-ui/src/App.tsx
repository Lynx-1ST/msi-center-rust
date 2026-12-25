import { useEffect, useState } from "react";
import {
  Activity,
  Fan,
  Palette,
  Settings,
  ShieldCheck,
  ShieldAlert,
  Cpu,
  Radio,
  X,
} from "lucide-react";
import { api, isTauriRuntime } from "./api";
import type { AutostartStatus, ServiceStatus, TabId, TempUnit, UserPrefs } from "./types";
import { HardwareMonitoringTab } from "./components/HardwareMonitoringTab";
import { CoolingWizardTab } from "./components/CoolingWizardTab";
import { MysticLightTab } from "./components/MysticLightTab";
import { SystemDiagnosisTab } from "./components/SystemDiagnosisTab";

const PREFS_STORAGE_KEY = "msi_center_rust_prefs_v1";

function loadUserPrefs(): UserPrefs {
  try {
    const raw = window.localStorage.getItem(PREFS_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<UserPrefs>;
      const tempUnit: TempUnit = parsed.tempUnit === "F" ? "F" : "C";
      const pollMs =
        parsed.pollMs === 1000 || parsed.pollMs === 2000 || parsed.pollMs === 5000
          ? parsed.pollMs
          : 1500;
      return { tempUnit, pollMs };
    }
  } catch {
    // Ignore storage parse error
  }
  return { tempUnit: "C", pollMs: 1500 };
}

interface NavItem {
  id: TabId;
  label: string;
  subtitle: string;
  icon: typeof Activity;
}

const NAV_ITEMS: NavItem[] = [
  {
    id: "monitoring",
    label: "Hardware Monitoring",
    subtitle: "Live CPU, GPU & Super I/O",
    icon: Activity,
  },
  {
    id: "cooling",
    label: "Cooling Wizard",
    subtitle: "Smart Fan & FROZR AI",
    icon: Fan,
  },
  {
    id: "mystic",
    label: "Mystic Light",
    subtitle: "MB, GPU & DDR5 RGB",
    icon: Palette,
  },
  {
    id: "diagnosis",
    label: "System Diagnosis",
    subtitle: "Checker & NVMe Health",
    icon: ShieldCheck,
  },
];

export default function App() {
  const [activeTab, setActiveTab] = useState<TabId>("monitoring");
  const [serviceStatus, setServiceStatus] = useState<ServiceStatus | null>(null);
  const [startingService, setStartingService] = useState(false);
  const [prefs, setPrefs] = useState<UserPrefs>(loadUserPrefs);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [autostart, setAutostart] = useState<AutostartStatus | null>(null);
  const [startMinimized, setStartMinimized] = useState(true);
  const [settingsMsg, setSettingsMsg] = useState<string | null>(null);

  useEffect(() => {
    try {
      window.localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify(prefs));
    } catch {
      // Ignore storage write error
    }
  }, [prefs]);

  useEffect(() => {
    if (!settingsOpen) return;
    setSettingsMsg(null);
    void api
      .getAutostartStatus()
      .then(setAutostart)
      .catch((err) => setSettingsMsg(err instanceof Error ? err.message : String(err)));
  }, [settingsOpen]);

  useEffect(() => {
    let mounted = true;
    const fetchStatus = async () => {
      try {
        const status = await api.getServiceStatus();
        if (mounted) setServiceStatus(status);
      } catch {
        // Ignore transient status poll errors
      }
    };
    void fetchStatus();
    const timer = window.setInterval(fetchStatus, 5000);
    return () => {
      mounted = false;
      window.clearInterval(timer);
    };
  }, []);

  const handleStartService = async () => {
    setStartingService(true);
    try {
      await api.startElevatedService();
      window.setTimeout(async () => {
        try {
          const status = await api.getServiceStatus();
          setServiceStatus(status);
        } catch {
          // Ignore poll error
        } finally {
          setStartingService(false);
        }
      }, 1200);
    } catch {
      setStartingService(false);
    }
  };

  const tauriMode = isTauriRuntime();

  return (
    <div className="min-h-screen bg-[#12141a] text-slate-100 flex flex-col">
      {/* Top Header */}
      <header className="h-14 border-b border-[#262b38] bg-[#161922]/90 backdrop-blur-md px-5 flex items-center justify-between shrink-0">
        <div className="flex items-center gap-3">
          <div className="w-8 h-8 rounded-lg bg-gradient-to-br from-[#e11d48] to-[#6366f1] flex items-center justify-center shadow-lg shadow-rose-600/20">
            <Cpu className="w-4 h-4 text-white" />
          </div>
          <div>
            <div className="flex items-center gap-2">
              <span className="font-semibold tracking-tight text-sm text-white">
                MSI CENTER
              </span>
              <span className="text-[10px] font-medium uppercase tracking-wider px-1.5 py-0.5 rounded bg-[#262b38] text-slate-300">
                Rust HAL
              </span>
            </div>
            <p className="text-[11px] text-slate-400 leading-none mt-0.5">
              Hardware Control &amp; Telemetry
            </p>
          </div>
        </div>

        {/* Navigation Tabs */}
        <nav className="flex items-center gap-1.5 bg-[#12141a] p-1 rounded-xl border border-[#262b38]">
          {NAV_ITEMS.map((item) => {
            const Icon = item.icon;
            const active = activeTab === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => setActiveTab(item.id)}
                className={`flex items-center gap-2 px-3.5 py-1.5 rounded-lg text-xs font-medium transition-all cursor-pointer ${
                  active
                    ? "bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white shadow-md shadow-rose-600/20"
                    : "text-slate-400 hover:text-slate-100 hover:bg-[#1a1d26]"
                }`}
              >
                <Icon className="w-3.5 h-3.5" />
                <span>{item.label}</span>
              </button>
            );
          })}
        </nav>

        {/* Service / Privilege Status */}
        <div className="flex items-center gap-2.5 text-xs">
          {!tauriMode && (
            <span className="px-2 py-1 rounded-md bg-amber-500/10 border border-amber-500/30 text-amber-300 text-[11px] font-medium">
              Mock Mode
            </span>
          )}
          <div className="flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-[#1a1d26] border border-[#262b38]">
            <Radio
              className={`w-3.5 h-3.5 ${
                serviceStatus?.running ? "text-emerald-400" : "text-slate-400"
              }`}
            />
            <span className="text-slate-300">
              {serviceStatus?.running ? "Service Active" : serviceStatus?.mode ?? "Direct HAL"}
            </span>
          </div>
          {serviceStatus && (
            <div
              className={`flex items-center gap-1 px-2 py-1 rounded-lg border text-[11px] ${
                serviceStatus.elevated
                  ? "bg-emerald-500/10 border-emerald-500/30 text-emerald-300"
                  : "bg-slate-800/70 border-[#262b38] text-slate-400"
              }`}
              title={
                serviceStatus.elevated
                  ? "Running with Administrator privileges"
                  : "Unprivileged mode (Super I/O & PawnIO require Admin)"
              }
            >
              {serviceStatus.elevated ? (
                <ShieldCheck className="w-3.5 h-3.5" />
              ) : (
                <ShieldAlert className="w-3.5 h-3.5" />
              )}
              <span>{serviceStatus.elevated ? "Admin" : "Standard"}</span>
            </div>
          )}
          {tauriMode && serviceStatus && (!serviceStatus.running || !serviceStatus.elevated) && (
            <button
              type="button"
              onClick={handleStartService}
              disabled={startingService}
              className="px-2.5 py-1 rounded-lg bg-rose-500/15 border border-rose-500/40 text-rose-200 hover:bg-rose-500/25 disabled:opacity-50 text-[11px] font-medium cursor-pointer transition"
              title="Launch msi-service.exe as Administrator"
            >
              {startingService ? "Starting..." : "Start Service (Admin)"}
            </button>
          )}
          <button
            type="button"
            onClick={() => setSettingsOpen(true)}
            className="p-1.5 rounded-lg bg-[#1a1d26] border border-[#262b38] text-slate-300 hover:text-white hover:border-slate-500 cursor-pointer transition"
            title="Settings & Autostart"
          >
            <Settings className="w-4 h-4" />
          </button>
        </div>
      </header>

      {/* Main Content */}
      <main className="flex-1 p-5 max-w-[1440px] w-full mx-auto">
        {activeTab === "monitoring" && (
          <HardwareMonitoringTab tempUnit={prefs.tempUnit} pollMs={prefs.pollMs} />
        )}
        {activeTab === "cooling" && (
          <CoolingWizardTab tempUnit={prefs.tempUnit} pollMs={prefs.pollMs} />
        )}
        {activeTab === "mystic" && <MysticLightTab />}
        {activeTab === "diagnosis" && (
          <SystemDiagnosisTab tempUnit={prefs.tempUnit} />
        )}
      </main>

      {/* Settings Modal */}
      {settingsOpen && (
        <div className="fixed inset-0 z-50 bg-black/70 backdrop-blur-sm flex items-center justify-center p-4">
          <div className="bg-[#1a1d26] border border-[#262b38] rounded-2xl w-full max-w-md p-5 space-y-4 shadow-2xl">
            <div className="flex items-center justify-between">
              <div>
                <h3 className="text-sm font-semibold text-white">
                  Application Settings
                </h3>
                <p className="text-xs text-slate-400">
                  Units, polling rate, Windows autostart &amp; driver status
                </p>
              </div>
              <button
                type="button"
                onClick={() => setSettingsOpen(false)}
                className="p-1.5 rounded-lg text-slate-400 hover:text-white hover:bg-[#262b38] cursor-pointer"
              >
                <X className="w-4 h-4" />
              </button>
            </div>

            {settingsMsg && (
              <div className="bg-indigo-500/10 border border-indigo-500/30 rounded-xl px-3 py-2 text-xs text-indigo-200">
                {settingsMsg}
              </div>
            )}

            <div className="space-y-3 text-xs">
              {/* Temperature Unit */}
              <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3 flex items-center justify-between">
                <span className="text-slate-300 font-medium">Temperature Unit</span>
                <div className="flex gap-1 bg-[#1a1d26] p-1 rounded-lg border border-[#262b38]">
                  {(["C", "F"] as const).map((u) => (
                    <button
                      key={u}
                      type="button"
                      onClick={() => setPrefs((p) => ({ ...p, tempUnit: u }))}
                      className={`px-3 py-1 rounded-md font-semibold cursor-pointer ${
                        prefs.tempUnit === u
                          ? "bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white"
                          : "text-slate-400 hover:text-white"
                      }`}
                    >
                      °{u}
                    </button>
                  ))}
                </div>
              </div>

              {/* Polling Rate */}
              <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3 flex items-center justify-between">
                <span className="text-slate-300 font-medium">Telemetry Refresh</span>
                <div className="flex gap-1 bg-[#1a1d26] p-1 rounded-lg border border-[#262b38]">
                  {[1000, 1500, 2000, 5000].map((ms) => (
                    <button
                      key={ms}
                      type="button"
                      onClick={() => setPrefs((p) => ({ ...p, pollMs: ms }))}
                      className={`px-2.5 py-1 rounded-md font-medium cursor-pointer tabular-nums ${
                        prefs.pollMs === ms
                          ? "bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white"
                          : "text-slate-400 hover:text-white"
                      }`}
                    >
                      {ms / 1000}s
                    </button>
                  ))}
                </div>
              </div>

              {/* Elevated Service Task */}
              <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3 flex items-center justify-between gap-3">
                <div>
                  <div className="text-slate-200 font-medium">
                    Elevated Service Autostart
                  </div>
                  <div className="text-[11px] text-slate-400">
                    Run msi-service at logon with Task Scheduler (no UAC prompt)
                  </div>
                </div>
                <button
                  type="button"
                  onClick={async () => {
                    if (!autostart) return;
                    const next = !autostart.service_task_installed;
                    try {
                      await api.setServiceAutostart(next);
                      setAutostart(await api.getAutostartStatus());
                      setSettingsMsg(
                        next
                          ? "Installed elevated logon task for msi-service."
                          : "Removed elevated logon task."
                      );
                    } catch (err) {
                      setSettingsMsg(err instanceof Error ? err.message : String(err));
                    }
                  }}
                  className={`px-3 py-1.5 rounded-lg font-medium cursor-pointer shrink-0 ${
                    autostart?.service_task_installed
                      ? "bg-emerald-500/20 border border-emerald-500/40 text-emerald-300"
                      : "bg-[#1a1d26] border border-[#262b38] text-slate-300 hover:text-white"
                  }`}
                >
                  {autostart?.service_task_installed ? "Enabled" : "Disabled"}
                </button>
              </div>

              {/* UI Autostart */}
              <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3 space-y-2">
                <div className="flex items-center justify-between gap-3">
                  <div>
                    <div className="text-slate-200 font-medium">
                      Start Dashboard with Windows
                    </div>
                    <div className="text-[11px] text-slate-400">
                      Adds HKCU Run entry ({startMinimized ? "minimized to tray" : "visible"})
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={async () => {
                      if (!autostart) return;
                      const next = !autostart.ui_autostart_enabled;
                      try {
                        await api.setUiAutostart(next, startMinimized);
                        setAutostart(await api.getAutostartStatus());
                        setSettingsMsg(
                          next
                            ? "Enabled Windows startup for Dashboard."
                            : "Disabled Windows startup for Dashboard."
                        );
                      } catch (err) {
                        setSettingsMsg(err instanceof Error ? err.message : String(err));
                      }
                    }}
                    className={`px-3 py-1.5 rounded-lg font-medium cursor-pointer shrink-0 ${
                      autostart?.ui_autostart_enabled
                        ? "bg-emerald-500/20 border border-emerald-500/40 text-emerald-300"
                        : "bg-[#1a1d26] border border-[#262b38] text-slate-300 hover:text-white"
                    }`}
                  >
                    {autostart?.ui_autostart_enabled ? "Enabled" : "Disabled"}
                  </button>
                </div>
                <label className="flex items-center gap-2 text-[11px] text-slate-400 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={startMinimized}
                    onChange={(e) => setStartMinimized(e.target.checked)}
                    className="accent-rose-500"
                  />
                  <span>Start minimized to System Tray (--minimized)</span>
                </label>
              </div>

              {/* Driver & Version */}
              <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3 flex items-center justify-between text-[11px]">
                <div className="space-y-0.5">
                  <div className="text-slate-300 font-medium">
                    PawnIO Kernel Driver:{" "}
                    <span
                      className={
                        autostart?.pawnio_installed ? "text-emerald-300" : "text-amber-300"
                      }
                    >
                      {autostart
                        ? autostart.pawnio_installed
                          ? "Installed"
                          : "Missing"
                        : "Checking..."}
                    </span>
                  </div>
                  <div className="text-slate-500">
                    Version {serviceStatus?.version ?? "0.2.0"}
                  </div>
                </div>
                <a
                  href="https://github.com/Lynx-1ST/msi-center-rust/releases"
                  target="_blank"
                  rel="noreferrer"
                  className="px-2.5 py-1 rounded-lg bg-[#1a1d26] border border-[#262b38] text-indigo-300 hover:text-white"
                >
                  Releases
                </a>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
