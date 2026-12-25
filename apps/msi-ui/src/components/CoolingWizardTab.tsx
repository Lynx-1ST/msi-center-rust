import { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  Download,
  Edit3,
  Fan,
  Flame,
  RotateCcw,
  Sliders,
  Snowflake,
  Upload,
  X,
  Zap,
} from "lucide-react";
import { api, formatTemp } from "../api";
import type {
  CoolingConfig,
  CoolingProfile,
  FanControlMode,
  FanCurvePoint,
  HardwareSnapshot,
  SmartFanCurve,
  TempUnit,
} from "../types";

function interpolateCurve(points: FanCurvePoint[], tempC: number): number {
  if (points.length === 0) return 0;
  if (tempC <= points[0].temp_c) return points[0].duty_pct;
  for (let i = 0; i < points.length - 1; i++) {
    const p0 = points[i];
    const p1 = points[i + 1];
    if (tempC <= p1.temp_c) {
      if (p1.temp_c <= p0.temp_c) return p1.duty_pct;
      const ratio = (tempC - p0.temp_c) / (p1.temp_c - p0.temp_c);
      return Math.round(p0.duty_pct + (p1.duty_pct - p0.duty_pct) * ratio);
    }
  }
  return points[points.length - 1].duty_pct;
}

function computeFrozrDuty(
  mode: CoolingProfile["frozr_ai"],
  cpuTemp: number | null | undefined,
  gpuTemp: number | null | undefined
): number | null {
  if (mode === "Off" || cpuTemp == null || gpuTemp == null) return null;
  if (mode === "Performance") {
    const c = interpolateCurve(
      [
        { temp_c: 65, duty_pct: 40 },
        { temp_c: 80, duty_pct: 60 },
        { temp_c: 90, duty_pct: 100 },
      ],
      cpuTemp
    );
    const g = interpolateCurve(
      [
        { temp_c: 60, duty_pct: 45 },
        { temp_c: 70, duty_pct: 60 },
        { temp_c: 75, duty_pct: 80 },
      ],
      gpuTemp
    );
    return Math.floor((c + g) / 2);
  }
  if (mode === "Silent") {
    const c = interpolateCurve(
      [
        { temp_c: 85, duty_pct: 25 },
        { temp_c: 95, duty_pct: 35 },
        { temp_c: 100, duty_pct: 50 },
      ],
      cpuTemp
    );
    const g = interpolateCurve(
      [
        { temp_c: 55, duty_pct: 35 },
        { temp_c: 65, duty_pct: 55 },
        { temp_c: 75, duty_pct: 70 },
      ],
      gpuTemp
    );
    return Math.floor((c + g) / 2);
  }
  return cpuTemp > gpuTemp
    ? interpolateCurve(mode.Customize.cpu_curve, cpuTemp)
    : interpolateCurve(mode.Customize.gpu_curve, gpuTemp);
}

const FAN_LABELS = [
  "CPU1",
  "PUMP1",
  "SYS1",
  "SYS2",
  "SYS3",
  "SYS4",
  "SYS5",
  "SYS6",
];

const DEFAULT_SMART_CURVE: SmartFanCurve = {
  points: [
    { temp_c: 40, duty_pct: 30 },
    { temp_c: 55, duty_pct: 50 },
    { temp_c: 70, duty_pct: 75 },
    { temp_c: 85, duty_pct: 100 },
  ],
  temp_source: "CPU",
  hysteresis_c: 2,
};

function createDefaultProfile(name: string): CoolingProfile {
  return {
    name,
    fans: Array.from({ length: 8 }, () => "Bios"),
    frozr_ai: "Off",
    frozr_sys_fan_mask: 0b00111111,
    gpu: {
      zero_frozr: true,
      cooler_boost_secs: 30,
      software_curve: [
        { temp_c: 50, duty_pct: 30 },
        { temp_c: 65, duty_pct: 50 },
        { temp_c: 75, duty_pct: 75 },
        { temp_c: 85, duty_pct: 100 },
      ],
    },
  };
}

interface FanCurveModalProps {
  fanName: string;
  curve: SmartFanCurve;
  liveTempC?: number;
  hideTempSource?: boolean;
  onSave: (curve: SmartFanCurve) => void;
  onClose: () => void;
}

function FanCurveModal({
  fanName,
  curve,
  liveTempC,
  hideTempSource = false,
  onSave,
  onClose,
}: FanCurveModalProps) {
  const [draft, setDraft] = useState<SmartFanCurve>(() =>
    structuredClone(curve)
  );
  const [draggingIdx, setDraggingIdx] = useState<number | null>(null);
  const svgRef = useRef<SVGSVGElement | null>(null);

  const W = 440;
  const H = 240;
  const PAD_L = 42;
  const PAD_R = 18;
  const PAD_T = 18;
  const PAD_B = 34;
  const plotW = W - PAD_L - PAD_R;
  const plotH = H - PAD_T - PAD_B;

  const tempToX = (t: number) => PAD_L + ((t - 20) / 80) * plotW;
  const dutyToY = (d: number) => PAD_T + (1 - d / 100) * plotH;

  const handlePointerMove = (e: React.PointerEvent<SVGSVGElement>) => {
    if (draggingIdx === null || !svgRef.current) return;
    const rect = svgRef.current.getBoundingClientRect();
    const scaleX = W / rect.width;
    const scaleY = H / rect.height;
    const px = (e.clientX - rect.left) * scaleX;
    const py = (e.clientY - rect.top) * scaleY;

    let temp = Math.round(20 + ((px - PAD_L) / plotW) * 80);
    let duty = Math.round((1 - (py - PAD_T) / plotH) * 100);

    duty = Math.max(0, Math.min(100, duty));
    const minT =
      draggingIdx === 0 ? 20 : draft.points[draggingIdx - 1].temp_c + 2;
    const maxT =
      draggingIdx === 3 ? 100 : draft.points[draggingIdx + 1].temp_c - 2;
    temp = Math.max(minT, Math.min(maxT, temp));

    setDraft((prev) => {
      const next = structuredClone(prev);
      next.points[draggingIdx] = { temp_c: temp, duty_pct: duty };
      return next;
    });
  };

  const polylinePts = [
    `${tempToX(20)},${dutyToY(draft.points[0].duty_pct)}`,
    ...draft.points.map((p) => `${tempToX(p.temp_c)},${dutyToY(p.duty_pct)}`),
    `${tempToX(100)},${dutyToY(draft.points[3].duty_pct)}`,
  ].join(" ");

  return (
    <div className="fixed inset-0 z-50 bg-black/70 backdrop-blur-sm flex items-center justify-center p-4">
      <div className="bg-[#1a1d26] border border-[#262b38] rounded-2xl w-full max-w-xl p-5 space-y-4 shadow-2xl">
        <div className="flex items-center justify-between">
          <div>
            <h3 className="text-sm font-semibold text-white">
              Smart Fan Curve &mdash; {fanName}
            </h3>
            <p className="text-xs text-slate-400">
              Drag the 4 control points to adjust temperature vs. PWM duty (%)
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="p-1.5 rounded-lg text-slate-400 hover:text-white hover:bg-[#262b38] cursor-pointer"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="grid grid-cols-2 gap-3 text-xs">
          {!hideTempSource && (
            <label className="flex items-center justify-between bg-[#12141a] border border-[#262b38] rounded-xl px-3 py-2">
              <span className="text-slate-400">Temp Source</span>
              <select
                value={draft.temp_source}
                onChange={(e) =>
                  setDraft((p) => ({ ...p, temp_source: e.target.value }))
                }
                className="bg-transparent text-white font-medium outline-none cursor-pointer"
              >
                <option value="CPU" className="bg-[#1a1d26]">
                  CPU
                </option>
                <option value="System" className="bg-[#1a1d26]">
                  System
                </option>
                <option value="MOS" className="bg-[#1a1d26]">
                  MOS
                </option>
                <option value="Chipset" className="bg-[#1a1d26]">
                  Chipset
                </option>
              </select>
            </label>
          )}

          <label className="flex items-center justify-between bg-[#12141a] border border-[#262b38] rounded-xl px-3 py-2">
            <span className="text-slate-400">Hysteresis (°C)</span>
            <input
              type="number"
              min={0}
              max={10}
              value={draft.hysteresis_c}
              onChange={(e) =>
                setDraft((p) => ({
                  ...p,
                  hysteresis_c: Math.max(0, Math.min(10, Number(e.target.value) || 0)),
                }))
              }
              className="w-14 text-right bg-transparent text-white font-medium outline-none tabular-nums"
            />
          </label>
        </div>

        {/* Interactive SVG Curve */}
        <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3">
          <svg
            ref={svgRef}
            viewBox={`0 0 ${W} ${H}`}
            className="w-full h-auto select-none touch-none"
            onPointerMove={handlePointerMove}
            onPointerUp={() => setDraggingIdx(null)}
            onPointerLeave={() => setDraggingIdx(null)}
          >
            <defs>
              <linearGradient id="curveGrad" x1="0%" y1="0%" x2="100%" y2="0%">
                <stop offset="0%" stopColor="#e11d48" />
                <stop offset="100%" stopColor="#6366f1" />
              </linearGradient>
            </defs>

            {/* Grid */}
            {[0, 25, 50, 75, 100].map((d) => (
              <g key={d}>
                <line
                  x1={PAD_L}
                  y1={dutyToY(d)}
                  x2={W - PAD_R}
                  y2={dutyToY(d)}
                  stroke="#262b38"
                  strokeDasharray="3 3"
                />
                <text
                  x={PAD_L - 8}
                  y={dutyToY(d) + 3}
                  textAnchor="end"
                  fill="#64748b"
                  fontSize="10"
                >
                  {d}%
                </text>
              </g>
            ))}
            {[20, 40, 60, 80, 100].map((t) => (
              <g key={t}>
                <line
                  x1={tempToX(t)}
                  y1={PAD_T}
                  x2={tempToX(t)}
                  y2={H - PAD_B}
                  stroke="#262b38"
                  strokeDasharray="3 3"
                />
                <text
                  x={tempToX(t)}
                  y={H - 12}
                  textAnchor="middle"
                  fill="#64748b"
                  fontSize="10"
                >
                  {t}°C
                </text>
              </g>
            ))}

            {/* Live temperature marker */}
            {liveTempC != null && liveTempC >= 20 && liveTempC <= 100 && (
              <line
                x1={tempToX(liveTempC)}
                y1={PAD_T}
                x2={tempToX(liveTempC)}
                y2={H - PAD_B}
                stroke="#10b981"
                strokeWidth="1.5"
                strokeDasharray="4 2"
              />
            )}

            {/* Curve Line */}
            <polyline
              fill="none"
              stroke="url(#curveGrad)"
              strokeWidth="3"
              strokeLinejoin="round"
              points={polylinePts}
            />

            {/* 4 Draggable Points */}
            {draft.points.map((pt, idx) => (
              <g
                key={idx}
                onPointerDown={(e) => {
                  e.currentTarget.setPointerCapture(e.pointerId);
                  setDraggingIdx(idx);
                }}
                className="cursor-grab active:cursor-grabbing"
              >
                <circle
                  cx={tempToX(pt.temp_c)}
                  cy={dutyToY(pt.duty_pct)}
                  r={draggingIdx === idx ? 9 : 7}
                  fill="#e11d48"
                  stroke="#f8fafc"
                  strokeWidth="2"
                />
                <text
                  x={tempToX(pt.temp_c)}
                  y={dutyToY(pt.duty_pct) - 12}
                  textAnchor="middle"
                  fill="#e2e8f0"
                  fontSize="10"
                  fontWeight="600"
                >
                  {pt.temp_c}° / {pt.duty_pct}%
                </text>
              </g>
            ))}
          </svg>
        </div>

        <div className="flex items-center justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="px-3.5 py-2 rounded-xl text-xs font-medium bg-[#12141a] border border-[#262b38] text-slate-300 hover:text-white cursor-pointer"
          >
            Cancel
          </button>
          <button
            type="button"
            onClick={() => onSave(draft)}
            className="px-4 py-2 rounded-xl text-xs font-medium bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white hover:opacity-95 cursor-pointer"
          >
            Save Curve
          </button>
        </div>
      </div>
    </div>
  );
}

export function CoolingWizardTab({
  tempUnit = "C",
  pollMs = 1500,
}: {
  tempUnit?: TempUnit;
  pollMs?: number;
}) {
  const [config, setConfig] = useState<CoolingConfig | null>(null);
  const [monitor, setMonitor] = useState<HardwareSnapshot | null>(null);
  const [editingName, setEditingName] = useState(false);
  const [nameDraft, setNameDraft] = useState("");
  const [modalTarget, setModalTarget] = useState<number | "gpu" | null>(null);
  const [coolerBoostRemaining, setCoolerBoostRemaining] = useState(0);
  const [coolingConflicts, setCoolingConflicts] = useState<string[]>([]);
  const [statusBanner, setStatusBanner] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const loadInitial = useCallback(async () => {
    try {
      const [cfg, hw, cb] = await Promise.all([
        api.getCoolingConfig(),
        api.getMonitor(),
        api.getCoolerBoostStatus(),
      ]);
      setConfig(cfg);
      setMonitor(hw);
      setCoolerBoostRemaining(cb.remaining_secs);
      setCoolingConflicts(cb.cooling_conflicts ?? []);
    } catch (err) {
      setStatusBanner(err instanceof Error ? err.message : String(err));
    }
  }, []);

  useEffect(() => {
    void loadInitial();
    const id = window.setInterval(async () => {
      try {
        const [hw, cb] = await Promise.all([
          api.getMonitor(),
          api.getCoolerBoostStatus(),
        ]);
        setMonitor(hw);
        setCoolingConflicts(cb.cooling_conflicts ?? []);
        if (cb.active && cb.remaining_secs > 0) {
          setCoolerBoostRemaining(cb.remaining_secs);
        }
      } catch {
        // Ignore poll error
      }
    }, pollMs);
    return () => window.clearInterval(id);
  }, [loadInitial, pollMs]);

  const coolerBoostActive = coolerBoostRemaining > 0;

  // Cooler Boost 30s countdown timer (single interval while active)
  useEffect(() => {
    if (!coolerBoostActive) return;
    const timer = window.setInterval(() => {
      setCoolerBoostRemaining((prev) => {
        if (prev <= 1) {
          void api.setGpuCoolerBoost(false).catch((err) => {
            setStatusBanner(err instanceof Error ? err.message : String(err));
          });
          return 0;
        }
        return prev - 1;
      });
    }, 1000);
    return () => window.clearInterval(timer);
  }, [coolerBoostActive]);

  if (!config) {
    return (
      <div className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-8 text-center text-sm text-slate-400 space-y-3">
        <div>
          {statusBanner
            ? `Failed to load Cooling Wizard configuration: ${statusBanner}`
            : "Loading Cooling Wizard configuration..."}
        </div>
        {statusBanner && (
          <button
            type="button"
            onClick={() => {
              setStatusBanner(null);
              void loadInitial();
            }}
            className="px-3.5 py-1.5 rounded-xl bg-[#12141a] border border-[#262b38] text-xs text-slate-200 hover:text-white cursor-pointer"
          >
            Retry
          </button>
        )}
      </div>
    );
  }

  const activeIdx = config.active_profile;
  const profile = config.profiles[activeIdx] ?? config.profiles[0];
  const isAllBios =
    profile.fans.every((f) => f === "Bios") && profile.frozr_ai === "Off";

  const applyManualFan = (idx: number, duty: number) => {
    void api.setFanManual(idx, duty).catch((err) => {
      setStatusBanner(err instanceof Error ? err.message : String(err));
    });
  };

  const updateActiveProfile = (updater: (p: CoolingProfile) => CoolingProfile) => {
    setConfig((prev) => {
      if (!prev) return prev;
      const next = structuredClone(prev);
      next.profiles[activeIdx] = updater(next.profiles[activeIdx]);
      return next;
    });
  };

  const handleApplyProfile = async () => {
    try {
      await api.saveCoolingConfig(config);
      await api.applyCoolingConfig(config);
      setStatusBanner(`Applied "${profile.name}" to hardware.`);
    } catch (err) {
      setStatusBanner(err instanceof Error ? err.message : String(err));
    }
  };

  const handleBiosMode = async () => {
    const next = structuredClone(config);
    next.profiles[activeIdx] = {
      ...next.profiles[activeIdx],
      fans: next.profiles[activeIdx].fans.map(() => "Bios" as const),
      frozr_ai: "Off",
    };
    setConfig(next);
    try {
      await api.applyCoolingConfig(next);
      setStatusBanner("Restored all 8 motherboard fans to BIOS automatic control.");
    } catch (err) {
      setStatusBanner(err instanceof Error ? err.message : String(err));
    }
  };

  const handleCustomizeMode = () => {
    updateActiveProfile((p) => ({
      ...p,
      fans: p.fans.map((f) =>
        f === "Bios" ? { Smart: structuredClone(DEFAULT_SMART_CURVE) } : f
      ),
    }));
  };

  const handleExport = () => {
    const blob = new Blob([JSON.stringify(config, null, 2)], {
      type: "application/json",
    });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "msi-cooling-profiles.json";
    a.click();
    URL.revokeObjectURL(url);
  };

  const handleImport = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const reader = new FileReader();
    reader.onload = async () => {
      try {
        const parsed = JSON.parse(String(reader.result)) as CoolingConfig;
        const valid =
          parsed &&
          typeof parsed.active_profile === "number" &&
          parsed.active_profile >= 0 &&
          parsed.active_profile < 5 &&
          Array.isArray(parsed.profiles) &&
          parsed.profiles.length === 5 &&
          parsed.profiles.every(
            (p) =>
              p &&
              typeof p.name === "string" &&
              Array.isArray(p.fans) &&
              p.fans.length === 8
          );
        if (!valid) {
          setStatusBanner(
            "Import failed: invalid cooling profile JSON (expected 5 profiles with 8 fans each)."
          );
          return;
        }
        await api.saveCoolingConfig(parsed);
        setConfig(parsed);
        setStatusBanner("Imported cooling profiles.");
      } catch (err) {
        setStatusBanner(
          `Import failed: ${err instanceof Error ? err.message : String(err)}`
        );
      }
    };
    reader.readAsText(file);
    e.target.value = "";
  };

  const handleResetProfile = () => {
    updateActiveProfile((p) => createDefaultProfile(p.name));
    setStatusBanner(`Reset "${profile.name}" to defaults.`);
  };

  const handleToggleCoolerBoost = async () => {
    try {
      if (coolerBoostRemaining > 0) {
        await api.setGpuCoolerBoost(false);
        setCoolerBoostRemaining(0);
      } else {
        const secs = profile.gpu.cooler_boost_secs || 30;
        await api.setGpuCoolerBoost(true);
        setCoolerBoostRemaining(secs);
      }
    } catch (err) {
      setStatusBanner(err instanceof Error ? err.message : String(err));
    }
  };

  const handleFrozrMode = (mode: "Off" | "Performance" | "Silent" | "Customize") => {
    updateActiveProfile((p) => {
      if (mode !== "Customize") {
        return { ...p, frozr_ai: mode };
      }
      if (typeof p.frozr_ai === "object" && "Customize" in p.frozr_ai) {
        return p;
      }
      return {
        ...p,
        frozr_ai: {
          Customize: {
            cpu_curve: [
              { temp_c: 65, duty_pct: 40 },
              { temp_c: 80, duty_pct: 65 },
              { temp_c: 90, duty_pct: 100 },
            ],
            gpu_curve: [
              { temp_c: 60, duty_pct: 45 },
              { temp_c: 70, duty_pct: 65 },
              { temp_c: 80, duty_pct: 90 },
            ],
          },
        },
      };
    });
  };

  const frozrKind =
    typeof profile.frozr_ai === "string" ? profile.frozr_ai : "Customize";
  const frozrTargetDuty = computeFrozrDuty(
    profile.frozr_ai,
    monitor?.cpu?.temp_c,
    monitor?.gpu?.temp_c
  );

  return (
    <div className="space-y-4">
      {coolingConflicts.length > 0 && (
        <div className="bg-amber-500/10 border border-amber-500/35 rounded-2xl px-4 py-3 text-xs text-amber-200 flex items-center gap-2.5">
          <AlertTriangle className="w-4 h-4 text-amber-400 shrink-0" />
          <span>
            Official MSI Cooling engine detected ({coolingConflicts.join(", ")}). Switch MSI
            Center Cooling Wizard to BIOS/Default or close it to prevent fan PWM conflicts.
          </span>
        </div>
      )}
      {/* Profile Bar */}
      <div className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-4 flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2">
          {config.profiles.map((p, idx) => {
            const active = idx === activeIdx;
            return (
              <button
                key={idx}
                type="button"
                onClick={() =>
                  setConfig((prev) =>
                    prev ? { ...prev, active_profile: idx } : prev
                  )
                }
                className={`px-3 py-1.5 rounded-xl text-xs font-medium transition cursor-pointer ${
                  active
                    ? "bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white shadow-md shadow-rose-600/20"
                    : "bg-[#12141a] border border-[#262b38] text-slate-300 hover:text-white"
                }`}
              >
                {p.name}
              </button>
            );
          })}

          {editingName ? (
            <div className="flex items-center gap-1 ml-1">
              <input
                type="text"
                value={nameDraft}
                onChange={(e) => setNameDraft(e.target.value)}
                className="bg-[#12141a] border border-[#262b38] rounded-lg px-2 py-1 text-xs text-white outline-none w-28"
                autoFocus
              />
              <button
                type="button"
                onClick={() => {
                  if (nameDraft.trim()) {
                    updateActiveProfile((p) => ({
                      ...p,
                      name: nameDraft.trim(),
                    }));
                  }
                  setEditingName(false);
                }}
                className="p-1 rounded-lg bg-emerald-500/20 text-emerald-300 cursor-pointer"
              >
                <Check className="w-3.5 h-3.5" />
              </button>
            </div>
          ) : (
            <button
              type="button"
              onClick={() => {
                setNameDraft(profile.name);
                setEditingName(true);
              }}
              className="p-1.5 rounded-lg bg-[#12141a] border border-[#262b38] text-slate-400 hover:text-white cursor-pointer"
              title="Rename active profile"
            >
              <Edit3 className="w-3.5 h-3.5" />
            </button>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <input
            ref={fileInputRef}
            type="file"
            accept="application/json"
            onChange={handleImport}
            className="hidden"
          />
          <button
            type="button"
            onClick={() => fileInputRef.current?.click()}
            className="flex items-center gap-1.5 px-2.5 py-1.5 rounded-xl text-xs bg-[#12141a] border border-[#262b38] text-slate-300 hover:text-white cursor-pointer"
          >
            <Upload className="w-3.5 h-3.5" />
            <span>Import</span>
          </button>
          <button
            type="button"
            onClick={handleExport}
            className="flex items-center gap-1.5 px-2.5 py-1.5 rounded-xl text-xs bg-[#12141a] border border-[#262b38] text-slate-300 hover:text-white cursor-pointer"
          >
            <Download className="w-3.5 h-3.5" />
            <span>Export</span>
          </button>
          <button
            type="button"
            onClick={handleResetProfile}
            className="flex items-center gap-1.5 px-2.5 py-1.5 rounded-xl text-xs bg-[#12141a] border border-[#262b38] text-slate-300 hover:text-white cursor-pointer"
          >
            <RotateCcw className="w-3.5 h-3.5" />
            <span>Reset</span>
          </button>
          <button
            type="button"
            onClick={handleApplyProfile}
            className="flex items-center gap-1.5 px-3.5 py-1.5 rounded-xl text-xs font-medium bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white hover:opacity-95 cursor-pointer"
          >
            <Check className="w-3.5 h-3.5" />
            <span>Apply</span>
          </button>
        </div>
      </div>

      {statusBanner && (
        <div className="bg-indigo-500/10 border border-indigo-500/30 rounded-xl px-4 py-2 text-xs text-indigo-200 flex items-center justify-between">
          <span>{statusBanner}</span>
          <button
            type="button"
            onClick={() => setStatusBanner(null)}
            className="text-indigo-300 hover:text-white cursor-pointer"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      )}

      {/* BIOS MODE / Customize Toggle */}
      <div className="flex items-center justify-between bg-[#1a1d26] border border-[#262b38] rounded-2xl px-4 py-3">
        <div className="flex items-center gap-2 text-xs text-slate-300">
          <Fan className="w-4 h-4 text-rose-400" />
          <span className="font-semibold text-white">
            Motherboard Fan Control
          </span>
          <span className="text-slate-400">
            ({monitor?.superio?.chip_name ?? "NCT6687D"})
          </span>
        </div>

        <div className="flex items-center gap-1 bg-[#12141a] p-1 rounded-xl border border-[#262b38]">
          <button
            type="button"
            onClick={handleBiosMode}
            className={`px-3 py-1 rounded-lg text-xs font-medium transition cursor-pointer ${
              isAllBios
                ? "bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white"
                : "text-slate-400 hover:text-white"
            }`}
          >
            BIOS MODE
          </button>
          <button
            type="button"
            onClick={handleCustomizeMode}
            className={`px-3 py-1 rounded-lg text-xs font-medium transition cursor-pointer ${
              !isAllBios
                ? "bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white"
                : "text-slate-400 hover:text-white"
            }`}
          >
            Customize
          </button>
        </div>
      </div>

      {/* 8 Fan Cards */}
      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-3">
        {FAN_LABELS.map((label, idx) => {
          const mode: FanControlMode = profile.fans[idx] ?? "Bios";
          const liveFan = monitor?.superio?.fans[idx];
          const isBios = mode === "Bios";
          const isSmart = typeof mode === "object" && "Smart" in mode;
          const isManual = typeof mode === "object" && "Manual" in mode;
          const manualDuty = isManual ? mode.Manual : 50;

          return (
            <div
              key={label}
              className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-3.5 space-y-3"
            >
              <div className="flex items-center justify-between">
                <span className="text-xs font-semibold text-white">{label}</span>
                <span className="text-xs text-slate-400 tabular-nums">
                  {liveFan ? `${liveFan.rpm} RPM` : "-- RPM"}
                  {liveFan ? ` (${liveFan.duty_pct}%)` : ""}
                </span>
              </div>

              <div className="grid grid-cols-3 gap-1 bg-[#12141a] p-1 rounded-xl border border-[#262b38] text-[11px]">
                <button
                  type="button"
                  onClick={() =>
                    updateActiveProfile((p) => {
                      const fans = [...p.fans];
                      fans[idx] = "Bios";
                      return { ...p, fans };
                    })
                  }
                  className={`py-1 rounded-lg font-medium cursor-pointer ${
                    isBios
                      ? "bg-[#262b38] text-white"
                      : "text-slate-400 hover:text-white"
                  }`}
                >
                  BIOS
                </button>
                <button
                  type="button"
                  onClick={() => {
                    if (!isSmart) {
                      updateActiveProfile((p) => {
                        const fans = [...p.fans];
                        fans[idx] = {
                          Smart: structuredClone(DEFAULT_SMART_CURVE),
                        };
                        return { ...p, fans };
                      });
                    }
                    setModalTarget(idx);
                  }}
                  className={`py-1 rounded-lg font-medium cursor-pointer ${
                    isSmart
                      ? "bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white"
                      : "text-slate-400 hover:text-white"
                  }`}
                >
                  Smart
                </button>
                <button
                  type="button"
                  onClick={() => {
                    updateActiveProfile((p) => {
                      const fans = [...p.fans];
                      fans[idx] = { Manual: manualDuty };
                      const frozr_sys_fan_mask =
                        idx >= 2
                          ? p.frozr_sys_fan_mask & ~(1 << (idx - 2))
                          : p.frozr_sys_fan_mask;
                      return { ...p, fans, frozr_sys_fan_mask };
                    });
                    applyManualFan(idx, manualDuty);
                  }}
                  className={`py-1 rounded-lg font-medium cursor-pointer ${
                    isManual
                      ? "bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white"
                      : "text-slate-400 hover:text-white"
                  }`}
                >
                  Manual
                </button>
              </div>

              {isManual && (
                <div className="space-y-1">
                  <div className="flex justify-between text-[11px] text-slate-400 tabular-nums">
                    <span>Manual Duty</span>
                    <span className="text-white font-semibold">
                      {manualDuty}%
                    </span>
                  </div>
                  <input
                    type="range"
                    min={0}
                    max={100}
                    value={manualDuty}
                    onChange={(e) => {
                      const val = Number(e.target.value);
                      updateActiveProfile((p) => {
                        const fans = [...p.fans];
                        fans[idx] = { Manual: val };
                        return { ...p, fans };
                      });
                    }}
                    onMouseUp={() => applyManualFan(idx, manualDuty)}
                    onTouchEnd={() => applyManualFan(idx, manualDuty)}
                    className="w-full msi-slider"
                  />
                </div>
              )}

              {isSmart && (
                <button
                  type="button"
                  onClick={() => setModalTarget(idx)}
                  className="w-full py-1.5 rounded-xl text-[11px] font-medium bg-[#12141a] border border-[#262b38] text-indigo-300 hover:border-indigo-500/50 flex items-center justify-center gap-1.5 cursor-pointer"
                >
                  <Sliders className="w-3 h-3" />
                  <span>Edit 4-Point Curve</span>
                </button>
              )}

              {isBios && (
                <div className="text-[11px] text-slate-500 text-center py-1">
                  Controlled by BIOS VBIOS/EC
                </div>
              )}
            </div>
          );
        })}
      </div>

      {/* Bottom Panels: FROZR AI Cooling + Graphics Fan Tool */}
      <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
        {/* FROZR AI Cooling */}
        <div className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-4 space-y-3">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-2">
              <Zap className="w-4 h-4 text-indigo-400" />
              <h3 className="text-sm font-semibold text-white">
                FROZR AI Cooling
              </h3>
            </div>
            <span className="text-[11px] text-slate-400 tabular-nums">
              {frozrTargetDuty != null
                ? `Live Target: ${frozrTargetDuty}%`
                : "CPU + GPU Thermal Sync"}
            </span>
          </div>

          <div className="grid grid-cols-4 gap-1.5 bg-[#12141a] p-1 rounded-xl border border-[#262b38] text-xs">
            {(["Off", "Performance", "Silent", "Customize"] as const).map(
              (m) => (
                <button
                  key={m}
                  type="button"
                  onClick={() => handleFrozrMode(m)}
                  className={`py-1.5 rounded-lg font-medium transition cursor-pointer ${
                    frozrKind === m
                      ? "bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white"
                      : "text-slate-400 hover:text-white"
                  }`}
                >
                  {m}
                </button>
              )
            )}
          </div>

          {/* SYS Fan Toggles */}
          <div className="space-y-1.5">
            <span className="text-xs text-slate-400">
              SYS Fan Participation
            </span>
            <div className="grid grid-cols-6 gap-1.5">
              {["SYS1", "SYS2", "SYS3", "SYS4", "SYS5", "SYS6"].map(
                (name, bit) => {
                  const enabled =
                    (profile.frozr_sys_fan_mask & (1 << bit)) !== 0;
                  return (
                    <button
                      key={name}
                      type="button"
                      onClick={() =>
                        updateActiveProfile((p) => ({
                          ...p,
                          frozr_sys_fan_mask: p.frozr_sys_fan_mask ^ (1 << bit),
                        }))
                      }
                      className={`py-1.5 rounded-lg text-[11px] font-medium border transition cursor-pointer ${
                        enabled
                          ? "bg-indigo-500/20 border-indigo-500/50 text-indigo-200"
                          : "bg-[#12141a] border-[#262b38] text-slate-500"
                      }`}
                    >
                      {name}
                    </button>
                  );
                }
              )}
            </div>
          </div>

          {typeof profile.frozr_ai === "object" &&
            "Customize" in profile.frozr_ai && (
              <div className="grid grid-cols-2 gap-2 pt-1 text-[11px]">
                {(["cpu_curve", "gpu_curve"] as const).map((key) => {
                  const customObj = (
                    profile.frozr_ai as {
                      Customize: {
                        cpu_curve: FanCurvePoint[];
                        gpu_curve: FanCurvePoint[];
                      };
                    }
                  ).Customize;
                  const pts = customObj[key];
                  return (
                    <div
                      key={key}
                      className="bg-[#12141a] border border-[#262b38] rounded-xl p-2 space-y-1.5"
                    >
                      <span className="text-slate-300 font-medium uppercase">
                        {key === "cpu_curve" ? "CPU Curve" : "GPU Curve"}
                      </span>
                      {pts.map((pt, i) => (
                        <div
                          key={i}
                          className="flex items-center justify-between gap-1.5 text-slate-300 tabular-nums"
                        >
                          <label className="flex items-center gap-1">
                            <input
                              type="number"
                              min={20}
                              max={110}
                              value={pt.temp_c}
                              onChange={(e) => {
                                const val = Math.max(20, Math.min(110, Number(e.target.value) || 20));
                                updateActiveProfile((p) => {
                                  if (typeof p.frozr_ai !== "object" || !("Customize" in p.frozr_ai)) {
                                    return p;
                                  }
                                  const nextCurve = p.frozr_ai.Customize[key].map((item, idx2) =>
                                    idx2 === i ? { ...item, temp_c: val } : item
                                  );
                                  return {
                                    ...p,
                                    frozr_ai: {
                                      Customize: {
                                        ...p.frozr_ai.Customize,
                                        [key]: nextCurve,
                                      },
                                    },
                                  };
                                });
                              }}
                              className="w-11 px-1 py-0.5 rounded bg-[#1a1d26] border border-[#262b38] text-right text-white outline-none"
                            />
                            <span className="text-slate-500">°C</span>
                          </label>
                          <label className="flex items-center gap-1">
                            <input
                              type="number"
                              min={0}
                              max={100}
                              value={pt.duty_pct}
                              onChange={(e) => {
                                const val = Math.max(0, Math.min(100, Number(e.target.value) || 0));
                                updateActiveProfile((p) => {
                                  if (typeof p.frozr_ai !== "object" || !("Customize" in p.frozr_ai)) {
                                    return p;
                                  }
                                  const nextCurve = p.frozr_ai.Customize[key].map((item, idx2) =>
                                    idx2 === i ? { ...item, duty_pct: val } : item
                                  );
                                  return {
                                    ...p,
                                    frozr_ai: {
                                      Customize: {
                                        ...p.frozr_ai.Customize,
                                        [key]: nextCurve,
                                      },
                                    },
                                  };
                                });
                              }}
                              className="w-11 px-1 py-0.5 rounded bg-[#1a1d26] border border-[#262b38] text-right text-white outline-none"
                            />
                            <span className="text-slate-500">%</span>
                          </label>
                        </div>
                      ))}
                    </div>
                  );
                })}
              </div>
            )}
        </div>

        {/* Graphics Fan Tool */}
        <div className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-4 space-y-4">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-2">
              <Snowflake className="w-4 h-4 text-rose-400" />
              <h3 className="text-sm font-semibold text-white">
                Graphics Fan Tool
              </h3>
            </div>
            <span className="text-xs text-slate-400 tabular-nums">
              {monitor?.gpu ? formatTemp(monitor.gpu.temp_c, tempUnit) : `-- °${tempUnit}`}
            </span>
          </div>

          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
            {/* Zero Frozr */}
            <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3 flex items-center justify-between">
              <div>
                <div className="text-xs font-semibold text-white">
                  Zero Frozr
                </div>
                <div className="text-[11px] text-slate-400">
                  Stop GPU fans at idle
                </div>
              </div>
              <button
                type="button"
                onClick={() => {
                  const prevVal = profile.gpu.zero_frozr;
                  const next = !prevVal;
                  updateActiveProfile((p) => ({
                    ...p,
                    gpu: { ...p.gpu, zero_frozr: next },
                  }));
                  void api.setGpuZeroFrozr(next).catch((err) => {
                    updateActiveProfile((p) => ({
                      ...p,
                      gpu: { ...p.gpu, zero_frozr: prevVal },
                    }));
                    setStatusBanner(err instanceof Error ? err.message : String(err));
                  });
                }}
                className={`px-3 py-1.5 rounded-lg text-xs font-medium transition cursor-pointer ${
                  profile.gpu.zero_frozr
                    ? "bg-emerald-500/20 border border-emerald-500/40 text-emerald-300"
                    : "bg-[#1a1d26] border border-[#262b38] text-slate-400"
                }`}
              >
                {profile.gpu.zero_frozr ? "ON" : "OFF"}
              </button>
            </div>

            {/* Cooler Boost */}
            <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3 flex items-center justify-between">
              <div>
                <div className="text-xs font-semibold text-white flex items-center gap-1.5">
                  <Flame className="w-3.5 h-3.5 text-rose-400" />
                  Cooler Boost
                </div>
                <div className="text-[11px] text-slate-400 tabular-nums">
                  {coolerBoostRemaining > 0
                    ? `100% PWM (${coolerBoostRemaining}s left)`
                    : "30s max fan burst"}
                </div>
              </div>
              <button
                type="button"
                onClick={handleToggleCoolerBoost}
                className={`px-3 py-1.5 rounded-lg text-xs font-medium transition cursor-pointer tabular-nums ${
                  coolerBoostRemaining > 0
                    ? "bg-rose-500 text-white shadow-md shadow-rose-500/30"
                    : "bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white"
                }`}
              >
                {coolerBoostRemaining > 0
                  ? `${coolerBoostRemaining}s`
                  : "Boost"}
              </button>
            </div>
          </div>

          {!profile.gpu.zero_frozr && (
            <button
              type="button"
              onClick={() => setModalTarget("gpu")}
              className="w-full py-1.5 rounded-xl text-xs font-medium bg-[#12141a] border border-[#262b38] text-indigo-300 hover:border-indigo-500/50 flex items-center justify-center gap-1.5 cursor-pointer"
            >
              <Sliders className="w-3.5 h-3.5" />
              <span>Edit GPU Software Fan Curve</span>
            </button>
          )}

          {monitor?.gpu && monitor.gpu.fans.length > 0 && (
            <div className="flex flex-wrap gap-2">
              {monitor.gpu.fans.map((f) => (
                <div
                  key={f.id}
                  className="flex-1 min-w-[130px] bg-[#12141a] border border-[#262b38] rounded-xl px-3 py-2 flex items-center justify-between text-xs tabular-nums"
                >
                  <span className="text-slate-400">GPU Fan {f.id}</span>
                  <span className="text-white font-semibold">
                    {f.rpm} RPM ({f.duty_pct}%)
                  </span>
                </div>
              ))}
            </div>
          )}
        </div>
      </div>

      {/* Smart Fan / GPU Curve Modal */}
      {modalTarget === "gpu" && (
        <FanCurveModal
          fanName="NVIDIA GPU Software Curve"
          curve={{
            temp_source: "GPU",
            points: profile.gpu.software_curve,
            hysteresis_c: 2,
          }}
          liveTempC={monitor?.gpu?.temp_c ?? undefined}
          hideTempSource
          onClose={() => setModalTarget(null)}
          onSave={(newCurve) => {
            updateActiveProfile((p) => ({
              ...p,
              gpu: { ...p.gpu, software_curve: newCurve.points },
            }));
            setModalTarget(null);
          }}
        />
      )}
      {typeof modalTarget === "number" && (() => {
        const activeCurve =
          typeof profile.fans[modalTarget] === "object" &&
          "Smart" in (profile.fans[modalTarget] as object)
            ? (profile.fans[modalTarget] as { Smart: SmartFanCurve }).Smart
            : DEFAULT_SMART_CURVE;
        const src = activeCurve.temp_source.toUpperCase();
        const modalLiveTemp =
          src === "GPU"
            ? monitor?.gpu?.temp_c
            : src === "MOS" || src === "VRM MOS"
              ? monitor?.superio?.temps.find((t) => t.name.toUpperCase() === "VRM MOS")?.celsius
              : src === "CHIPSET" || src === "PCH"
                ? monitor?.superio?.temps.find((t) => t.name.toUpperCase() === "PCH")?.celsius
                : src === "SYSTEM"
                  ? monitor?.superio?.temps.find((t) => t.name.toUpperCase() === "SYSTEM")?.celsius
                  : monitor?.cpu?.temp_c ?? undefined;
        return (
          <FanCurveModal
            fanName={FAN_LABELS[modalTarget]}
            curve={activeCurve}
            liveTempC={modalLiveTemp ?? monitor?.cpu?.temp_c ?? undefined}
            onClose={() => setModalTarget(null)}
            onSave={(newCurve) => {
              updateActiveProfile((p) => {
                const fans = [...p.fans];
                fans[modalTarget] = { Smart: newCurve };
                return { ...p, fans };
              });
              setModalTarget(null);
            }}
          />
        );
      })()}
    </div>
  );
}
