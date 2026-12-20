import { useEffect, useState } from "react";
import {
  Activity,
  Fan,
  Palette,
  ShieldCheck,
  ShieldAlert,
  Cpu,
  Radio,
} from "lucide-react";
import { api, isTauriRuntime } from "./api";
import type { ServiceStatus, TabId } from "./types";
import { HardwareMonitoringTab } from "./components/HardwareMonitoringTab";
import { CoolingWizardTab } from "./components/CoolingWizardTab";
import { MysticLightTab } from "./components/MysticLightTab";
import { SystemDiagnosisTab } from "./components/SystemDiagnosisTab";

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
        </div>
      </header>

      {/* Main Content */}
      <main className="flex-1 p-5 max-w-[1440px] w-full mx-auto">
        {activeTab === "monitoring" && <HardwareMonitoringTab />}
        {activeTab === "cooling" && <CoolingWizardTab />}
        {activeTab === "mystic" && <MysticLightTab />}
        {activeTab === "diagnosis" && <SystemDiagnosisTab />}
      </main>
    </div>
  );
}
