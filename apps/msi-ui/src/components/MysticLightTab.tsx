import { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  Copy,
  Link2,
  Palette,
  Power,
  RefreshCw,
  Sparkles,
} from "lucide-react";
import { api } from "../api";
import type {
  ApplyRgbReport,
  DeviceRgbSetting,
  LedStyle,
  MbTargetZone,
  MysticLightConfig,
  RgbProbeSnapshot,
  RgbTriple,
} from "../types";

type DeviceTarget = "mb" | "gpu" | "dram";

const LED_STYLES: LedStyle[] = [
  "Off",
  "Steady",
  "Breathing",
  "Flashing",
  "DoubleFlashing",
  "Flowing",
  "Rainbow",
  "RainbowWave",
  "Wave",
  "Meteor",
  "Lightning",
  "Marquee",
  "Chase",
];

const MB_ZONES: { value: MbTargetZone; label: string }[] = [
  { value: "all", label: "All Board Zones (Synced)" },
  { value: "jrgb1", label: "JRGB1 (12V 4-Pin)" },
  { value: "jrgb2", label: "JRGB2 (12V 4-Pin)" },
  { value: "jrainbow1", label: "JRAINBOW1 (5V ARGB)" },
  { value: "jrainbow2", label: "JRAINBOW2 (5V ARGB)" },
  { value: "onboard_led", label: "Onboard LED" },
];

function hsvToRgb(h: number, s: number, v: number): RgbTriple {
  const c = v * s;
  const x = c * (1 - Math.abs(((h / 60) % 2) - 1));
  const m = v - c;
  let r = 0;
  let g = 0;
  let b = 0;
  if (h < 60) [r, g, b] = [c, x, 0];
  else if (h < 120) [r, g, b] = [x, c, 0];
  else if (h < 180) [r, g, b] = [0, c, x];
  else if (h < 240) [r, g, b] = [0, x, c];
  else if (h < 300) [r, g, b] = [x, 0, c];
  else [r, g, b] = [c, 0, x];

  return [
    Math.round((r + m) * 255),
    Math.round((g + m) * 255),
    Math.round((b + m) * 255),
  ];
}

function rgbToHueSat(rgb: RgbTriple): { hue: number; sat: number } {
  const r = rgb[0] / 255;
  const g = rgb[1] / 255;
  const b = rgb[2] / 255;
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const d = max - min;
  let hue = 0;
  if (d !== 0) {
    if (max === r) hue = ((g - b) / d + (g < b ? 6 : 0)) * 60;
    else if (max === g) hue = ((b - r) / d + 2) * 60;
    else hue = ((r - g) / d + 4) * 60;
  }
  const sat = max === 0 ? 0 : d / max;
  return { hue, sat };
}

function ColorWheel({
  color,
  onChange,
}: {
  color: RgbTriple;
  onChange: (rgb: RgbTriple) => void;
}) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const draggingRef = useRef(false);
  const size = 200;
  const radius = size / 2;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const img = ctx.createImageData(size, size);
    const data = img.data;
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        const dx = x - radius;
        const dy = y - radius;
        const dist = Math.sqrt(dx * dx + dy * dy);
        const idx = (y * size + x) * 4;
        if (dist <= radius) {
          const angle = ((Math.atan2(dy, dx) * 180) / Math.PI + 360) % 360;
          const sat = Math.min(1, dist / radius);
          const [r, g, b] = hsvToRgb(angle, sat, 1);
          data[idx] = r;
          data[idx + 1] = g;
          data[idx + 2] = b;
          data[idx + 3] = 255;
        } else {
          data[idx + 3] = 0;
        }
      }
    }
    ctx.putImageData(img, 0, 0);
  }, []);

  const pickAt = (clientX: number, clientY: number) => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const x = ((clientX - rect.left) / rect.width) * size;
    const y = ((clientY - rect.top) / rect.height) * size;
    const dx = x - radius;
    const dy = y - radius;
    const dist = Math.min(radius, Math.sqrt(dx * dx + dy * dy));
    const angle = ((Math.atan2(dy, dx) * 180) / Math.PI + 360) % 360;
    const sat = dist / radius;
    onChange(hsvToRgb(angle, sat, 1));
  };

  const { hue, sat } = rgbToHueSat(color);
  const rad = (hue * Math.PI) / 180;
  const indicatorX = radius + Math.cos(rad) * sat * (radius - 6);
  const indicatorY = radius + Math.sin(rad) * sat * (radius - 6);

  return (
    <div className="relative w-[200px] h-[200px] select-none touch-none">
      <canvas
        ref={canvasRef}
        width={size}
        height={size}
        onPointerDown={(e) => {
          e.currentTarget.setPointerCapture(e.pointerId);
          draggingRef.current = true;
          pickAt(e.clientX, e.clientY);
        }}
        onPointerMove={(e) => {
          if (draggingRef.current) pickAt(e.clientX, e.clientY);
        }}
        onPointerUp={() => {
          draggingRef.current = false;
        }}
        className="w-full h-full rounded-full cursor-crosshair shadow-inner ring-2 ring-[#262b38]"
      />
      <div
        className="pointer-events-none absolute w-4 h-4 -ml-2 -mt-2 rounded-full border-2 border-white shadow-md"
        style={{
          left: `${(indicatorX / size) * 100}%`,
          top: `${(indicatorY / size) * 100}%`,
          backgroundColor: `rgb(${color[0]}, ${color[1]}, ${color[2]})`,
        }}
      />
    </div>
  );
}

export function MysticLightTab() {
  const [config, setConfig] = useState<MysticLightConfig | null>(null);
  const [probe, setProbe] = useState<RgbProbeSnapshot | null>(null);
  const [target, setTarget] = useState<DeviceTarget>("mb");
  const [colorSlot, setColorSlot] = useState<1 | 2>(1);
  const [saveFavMode, setSaveFavMode] = useState(false);
  const [stoppingConflicts, setStoppingConflicts] = useState(false);
  const [applying, setApplying] = useState(false);
  const [report, setReport] = useState<ApplyRgbReport | null>(null);
  const [lastAppliedTarget, setLastAppliedTarget] = useState<
    DeviceTarget | "all" | null
  >(null);
  const [copiedCmd, setCopiedCmd] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const loadAll = useCallback(async () => {
    setErrorMsg(null);
    try {
      const [cfg, probed] = await Promise.all([
        api.getMysticLightConfig(),
        api.probeRgb(),
      ]);
      setConfig(cfg);
      setProbe(probed);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  }, []);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  if (!config) {
    return (
      <div className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-8 text-center text-sm text-slate-400 space-y-3">
        <div>
          {errorMsg
            ? `Failed to load Mystic Light configuration: ${errorMsg}`
            : "Loading Mystic Light configuration..."}
        </div>
        {errorMsg && (
          <button
            type="button"
            onClick={() => void loadAll()}
            className="px-3.5 py-1.5 rounded-xl bg-[#12141a] border border-[#262b38] text-xs text-slate-200 hover:text-white cursor-pointer"
          >
            Retry
          </button>
        )}
      </div>
    );
  }

  const profile = config.profiles[config.active_profile] ?? config.profiles[0];
  const currentSetting: DeviceRgbSetting = profile[target];

  const updateSetting = (patch: Partial<DeviceRgbSetting>) => {
    setConfig((prev) => {
      if (!prev) return prev;
      const next = structuredClone(prev);
      const p = next.profiles[next.active_profile];
      if (next.sync_all) {
        p.mb = { ...p.mb, ...patch };
        p.gpu = { ...p.gpu, ...patch };
        p.dram = { ...p.dram, ...patch };
      } else {
        p[target] = { ...p[target], ...patch };
      }
      return next;
    });
  };

  const handleToggleMaster = async () => {
    const nextOn = !config.master_on;
    setErrorMsg(null);
    setConfig((prev) => (prev ? { ...prev, master_on: nextOn } : prev));
    try {
      const res = await api.setMasterLed(nextOn);
      setLastAppliedTarget("all");
      setReport(res);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleApply = async () => {
    setApplying(true);
    setErrorMsg(null);
    const applyScope = config.sync_all ? undefined : target;
    try {
      await api.saveMysticLightConfig(config);
      const res = await api.applyMysticLightConfig(config, applyScope);
      setLastAppliedTarget(config.sync_all ? "all" : target);
      setReport(res);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setApplying(false);
    }
  };

  const stopConflictCmd =
    "Stop-Service Mystic_Light_Service,LightKeeperService -Force; Stop-Process -Name LEDKeeper2 -Force -ErrorAction SilentlyContinue";

  const handleCopyStopCmd = async () => {
    try {
      await navigator.clipboard.writeText(stopConflictCmd);
      setCopiedCmd(true);
      setTimeout(() => setCopiedCmd(false), 2000);
    } catch {
      // Clipboard may be unavailable in restricted contexts
    }
  };

  const activeColor: RgbTriple =
    colorSlot === 1 ? currentSetting.rgb1 : currentSetting.rgb2;

  const setActiveColor = (rgb: RgbTriple) => {
    if (colorSlot === 1) {
      updateSetting({ rgb1: rgb });
    } else {
      updateSetting({ rgb2: rgb });
    }
  };

  const handleStopConflicts = async () => {
    setStoppingConflicts(true);
    setErrorMsg(null);
    try {
      await api.stopMsiMysticLight();
      await loadAll();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setStoppingConflicts(false);
    }
  };

  const rgbCss = `rgb(${activeColor[0]}, ${activeColor[1]}, ${activeColor[2]})`;

  return (
    <div className="space-y-4">
      {probe?.conflicts && probe.conflicts.length > 0 && (
        <div className="bg-rose-500/10 border border-rose-500/35 rounded-2xl p-4 text-xs text-rose-100 space-y-2">
          <div className="flex items-start gap-2.5">
            <AlertTriangle className="w-4 h-4 text-rose-400 shrink-0 mt-0.5" />
            <div className="space-y-1 flex-1">
              <div className="font-semibold text-rose-200">
                MSI Mystic Light Conflict Detected ({probe.conflicts.join(", ")})
              </div>
              <p className="text-rose-200/80 leading-relaxed">
                MSI Center&apos;s Mystic Light process is running concurrently and
                competing for USB HID / GPU I2C / SMBus. Stopping only Mystic
                Light keeps MSI_Center_Service SDK working:
              </p>
              <div className="flex items-center gap-2 pt-1">
                <code className="flex-1 bg-[#12141a] border border-rose-500/30 rounded-lg px-2.5 py-1.5 text-[11px] text-slate-200 font-mono overflow-x-auto select-all">
                  {stopConflictCmd}
                </code>
                <button
                  type="button"
                  onClick={() => void handleCopyStopCmd()}
                  className="flex items-center gap-1 px-2.5 py-1.5 rounded-lg bg-[#12141a] border border-rose-500/30 text-[11px] text-rose-200 hover:text-white cursor-pointer shrink-0"
                >
                  <Copy className="w-3 h-3" />
                  <span>{copiedCmd ? "Copied" : "Copy"}</span>
                </button>
                <button
                  type="button"
                  onClick={() => void handleStopConflicts()}
                  disabled={stoppingConflicts}
                  className="px-3 py-1.5 rounded-lg bg-rose-500 text-white text-[11px] font-semibold hover:bg-rose-600 disabled:opacity-50 cursor-pointer shrink-0"
                >
                  {stoppingConflicts ? "Stopping..." : "Stop MSI Mystic Light"}
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
      {errorMsg && (
        <div className="bg-amber-500/10 border border-amber-500/30 rounded-xl px-4 py-2.5 text-xs text-amber-200 flex items-center justify-between gap-2">
          <span>{errorMsg}</span>
          <button
            type="button"
            onClick={() => setErrorMsg(null)}
            className="text-amber-300 hover:text-white cursor-pointer"
          >
            Dismiss
          </button>
        </div>
      )}
      {/* Top Bar: Master On/Off, Profiles, Sync All */}
      <div className="bg-[#1a1d26] border border-[#262b38] rounded-2xl p-4 flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-3">
          <button
            type="button"
            onClick={handleToggleMaster}
            className={`flex items-center gap-2 px-3.5 py-2 rounded-xl text-xs font-semibold transition cursor-pointer ${
              config.master_on
                ? "bg-emerald-500/15 border border-emerald-500/40 text-emerald-300"
                : "bg-[#12141a] border border-[#262b38] text-slate-400"
            }`}
          >
            <Power className="w-3.5 h-3.5" />
            <span>Master LED: {config.master_on ? "ON" : "OFF"}</span>
          </button>

          <div className="flex items-center gap-1.5">
            {config.profiles.map((p, idx) => (
              <button
                key={idx}
                type="button"
                onClick={() =>
                  setConfig((prev) =>
                    prev ? { ...prev, active_profile: idx } : prev
                  )
                }
                className={`px-3 py-1.5 rounded-xl text-xs font-medium cursor-pointer ${
                  config.active_profile === idx
                    ? "bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white"
                    : "bg-[#12141a] border border-[#262b38] text-slate-300 hover:text-white"
                }`}
              >
                {p.name}
              </button>
            ))}
          </div>
        </div>

        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={() =>
              setConfig((prev) => {
                if (!prev) return prev;
                const next = structuredClone(prev);
                next.sync_all = !next.sync_all;
                if (next.sync_all) {
                  const p = next.profiles[next.active_profile];
                  const source = structuredClone(p[target]);
                  p.mb = structuredClone(source);
                  p.gpu = structuredClone(source);
                  p.dram = structuredClone(source);
                }
                return next;
              })
            }
            className={`flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-medium border cursor-pointer ${
              config.sync_all
                ? "bg-indigo-500/20 border-indigo-500/50 text-indigo-200"
                : "bg-[#12141a] border-[#262b38] text-slate-400 hover:text-white"
            }`}
          >
            <Link2 className="w-3.5 h-3.5" />
            <span>Sync All</span>
          </button>

          <button
            type="button"
            onClick={() => void loadAll()}
            className="p-2 rounded-xl bg-[#12141a] border border-[#262b38] text-slate-400 hover:text-white cursor-pointer"
            title="Re-probe RGB devices"
          >
            <RefreshCw className="w-3.5 h-3.5" />
          </button>

          <button
            type="button"
            onClick={handleApply}
            disabled={applying}
            className="flex items-center gap-1.5 px-4 py-2 rounded-xl text-xs font-semibold bg-gradient-to-r from-[#e11d48] to-[#6366f1] text-white hover:opacity-95 disabled:opacity-50 cursor-pointer"
          >
            <Check className="w-3.5 h-3.5" />
            <span>
              {applying
                ? "Applying..."
                : config.sync_all
                  ? "Apply All"
                  : `Apply ${target.toUpperCase()}`}
            </span>
          </button>
        </div>
      </div>

      {/* Device Tabs + Probe Info */}
      <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
        {(
          [
            {
              id: "mb" as const,
              title: "Motherboard",
              sub: probe?.mb
                ? `${probe.mb.board_id} (0x${probe.mb.pid.toString(16)})`
                : probe?.mb_error ?? "HID 0DB0:0076",
            },
            {
              id: "gpu" as const,
              title: "Graphics Card",
              sub: probe?.gpu
                ? probe.gpu.name
                : probe?.gpu_error ?? "NV5000 I2C",
            },
            {
              id: "dram" as const,
              title: "DDR5 DRAM",
              sub:
                probe && probe.dram.length > 0
                  ? `${probe.dram.length} DIMM(s) detected`
                  : probe?.dram_error ?? "SMBus ENE RGB",
            },
          ] as const
        ).map((d) => {
          const active = target === d.id;
          return (
            <button
              key={d.id}
              type="button"
              onClick={() => setTarget(d.id)}
              className={`text-left p-3.5 rounded-2xl border transition cursor-pointer ${
                active
                  ? "bg-[#1a1d26] border-rose-500/60 ring-1 ring-rose-500/30"
                  : "bg-[#1a1d26]/70 border-[#262b38] hover:border-slate-600"
              }`}
            >
              <div className="flex items-center justify-between">
                <span className="text-xs font-semibold text-white">
                  {d.title}
                </span>
                <span className="text-[11px] text-indigo-300">
                  {profile[d.id].style}
                </span>
              </div>
              <p className="text-[11px] text-slate-400 mt-1 truncate">
                {d.sub}
              </p>
            </button>
          );
        })}
      </div>

      {/* Main RGB Editor */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-4">
        {/* Left: Color Wheel + Preview */}
        <div className="lg:col-span-5 bg-[#1a1d26] border border-[#262b38] rounded-2xl p-5 flex flex-col items-center justify-center gap-4">
          <div className="w-full flex items-center justify-between">
            <span className="text-xs font-semibold text-white flex items-center gap-1.5">
              <Palette className="w-4 h-4 text-rose-400" />
              Color Wheel
            </span>
            <div className="flex items-center gap-2">
              <span
                className="w-5 h-5 rounded-full border border-white/30 shadow"
                style={{ backgroundColor: rgbCss }}
              />
              <span className="text-xs text-slate-300 tabular-nums">
                rgb({activeColor.join(", ")})
              </span>
            </div>
          </div>

          <div className="w-full grid grid-cols-2 gap-2 text-xs">
            <button
              type="button"
              onClick={() => setColorSlot(1)}
              className={`flex items-center justify-center gap-2 py-1.5 rounded-xl border cursor-pointer ${
                colorSlot === 1
                  ? "bg-[#12141a] border-rose-500/60 text-white font-semibold"
                  : "bg-[#12141a]/60 border-[#262b38] text-slate-400 hover:text-white"
              }`}
            >
              <span
                className="w-3 h-3 rounded-full border border-white/30"
                style={{
                  backgroundColor: `rgb(${currentSetting.rgb1[0]}, ${currentSetting.rgb1[1]}, ${currentSetting.rgb1[2]})`,
                }}
              />
              <span>Color 1</span>
            </button>
            <button
              type="button"
              onClick={() => setColorSlot(2)}
              className={`flex items-center justify-center gap-2 py-1.5 rounded-xl border cursor-pointer ${
                colorSlot === 2
                  ? "bg-[#12141a] border-indigo-500/60 text-white font-semibold"
                  : "bg-[#12141a]/60 border-[#262b38] text-slate-400 hover:text-white"
              }`}
            >
              <span
                className="w-3 h-3 rounded-full border border-white/30"
                style={{
                  backgroundColor: `rgb(${currentSetting.rgb2[0]}, ${currentSetting.rgb2[1]}, ${currentSetting.rgb2[2]})`,
                }}
              />
              <span>Color 2</span>
            </button>
          </div>

          <ColorWheel color={activeColor} onChange={setActiveColor} />

          {/* RGB Numeric Inputs */}
          <div className="grid grid-cols-3 gap-2 w-full">
            {(["R", "G", "B"] as const).map((ch, idx) => (
              <label
                key={ch}
                className="bg-[#12141a] border border-[#262b38] rounded-xl px-3 py-2 flex items-center justify-between text-xs"
              >
                <span className="text-slate-400 font-medium">{ch}</span>
                <input
                  type="number"
                  min={0}
                  max={255}
                  value={activeColor[idx]}
                  onChange={(e) => {
                    const val = Math.max(
                      0,
                      Math.min(255, Number(e.target.value) || 0)
                    );
                    const nextRgb: RgbTriple = [...activeColor] as RgbTriple;
                    nextRgb[idx] = val;
                    setActiveColor(nextRgb);
                  }}
                  className="w-12 text-right bg-transparent text-white font-semibold outline-none tabular-nums"
                />
              </label>
            ))}
          </div>
        </div>

        {/* Right: Style, Speed, Brightness, 8 Favorite Colors */}
        <div className="lg:col-span-7 bg-[#1a1d26] border border-[#262b38] rounded-2xl p-5 space-y-5">
          {/* LED Style */}
          <div className="space-y-1.5">
            <label className="text-xs font-medium text-slate-300 flex items-center gap-1.5">
              <Sparkles className="w-3.5 h-3.5 text-indigo-400" />
              LED Style
            </label>
            <select
              value={currentSetting.style}
              onChange={(e) =>
                updateSetting({ style: e.target.value as LedStyle })
              }
              className="w-full bg-[#12141a] border border-[#262b38] rounded-xl px-3 py-2.5 text-xs text-white font-medium outline-none cursor-pointer"
            >
              {LED_STYLES.map((st) => (
                <option key={st} value={st} className="bg-[#1a1d26]">
                  {st}
                </option>
              ))}
            </select>
          </div>

          {target === "mb" && !config.sync_all && (
            <div className="space-y-1.5">
              <label className="text-xs font-medium text-slate-300">
                Motherboard Header / Zone
              </label>
              <select
                value={currentSetting.mb_zone ?? "all"}
                onChange={(e) =>
                  updateSetting({ mb_zone: e.target.value as MbTargetZone })
                }
                className="w-full bg-[#12141a] border border-[#262b38] rounded-xl px-3 py-2 text-xs text-white font-medium outline-none cursor-pointer"
              >
                {MB_ZONES.map((z) => (
                  <option key={z.value} value={z.value} className="bg-[#1a1d26]">
                    {z.label}
                  </option>
                ))}
              </select>
            </div>
          )}

          {/* Light Speed & Brightness */}
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
            <div className="space-y-2 bg-[#12141a] border border-[#262b38] rounded-xl p-3.5">
              <div className="flex justify-between text-xs tabular-nums">
                <span className="text-slate-300">Light Speed</span>
                <span className="text-white font-semibold">
                  {currentSetting.speed}%
                </span>
              </div>
              <input
                type="range"
                min={0}
                max={100}
                value={currentSetting.speed}
                onChange={(e) =>
                  updateSetting({ speed: Number(e.target.value) })
                }
                className="w-full msi-slider"
              />
            </div>

            <div className="space-y-2 bg-[#12141a] border border-[#262b38] rounded-xl p-3.5">
              <div className="flex justify-between text-xs tabular-nums">
                <span className="text-slate-300">Brightness</span>
                <span className="text-white font-semibold">
                  {currentSetting.brightness}%
                </span>
              </div>
              <input
                type="range"
                min={0}
                max={100}
                value={currentSetting.brightness}
                onChange={(e) =>
                  updateSetting({ brightness: Number(e.target.value) })
                }
                className="w-full msi-slider"
              />
            </div>
          </div>

          {/* 8 Favorite Colors */}
          <div className="space-y-2">
            <div className="flex items-center justify-between text-xs">
              <span className="text-slate-300 font-medium">
                Favorite Colors
              </span>
              <button
                type="button"
                onClick={() => setSaveFavMode((v) => !v)}
                className={`text-[11px] px-2 py-0.5 rounded-md border cursor-pointer ${
                  saveFavMode
                    ? "bg-rose-500/20 border-rose-500/50 text-rose-200"
                    : "bg-[#12141a] border-[#262b38] text-slate-400 hover:text-white"
                }`}
              >
                {saveFavMode ? "Click slot to save Color" : "Save Color to Slot"}
              </button>
            </div>
            <div className="grid grid-cols-8 gap-2">
              {config.favorite_colors.map((fav, idx) => {
                const bg = `rgb(${fav[0]}, ${fav[1]}, ${fav[2]})`;
                const selected =
                  fav[0] === activeColor[0] &&
                  fav[1] === activeColor[1] &&
                  fav[2] === activeColor[2];
                return (
                  <button
                    key={idx}
                    type="button"
                    onClick={() => {
                      if (saveFavMode) {
                        const nextCfg = structuredClone(config);
                        nextCfg.favorite_colors[idx] = [...activeColor] as RgbTriple;
                        setConfig(nextCfg);
                        setSaveFavMode(false);
                        void api.saveMysticLightConfig(nextCfg);
                      } else {
                        const next = [...fav] as RgbTriple;
                        setActiveColor(next);
                      }
                    }}
                    className={`h-9 rounded-xl border transition cursor-pointer ${
                      selected
                        ? "border-white ring-2 ring-rose-500/50 scale-105"
                        : "border-[#262b38] hover:scale-105"
                    }`}
                    style={{ backgroundColor: bg }}
                    title={
                      saveFavMode
                        ? `Save RGB(${activeColor.join(", ")}) to Slot ${idx + 1}`
                        : `RGB(${fav.join(", ")})`
                    }
                  />
                );
              })}
            </div>
          </div>

          {report && (
            <div className="bg-[#12141a] border border-[#262b38] rounded-xl p-3 text-xs space-y-1">
              <div className="font-semibold text-slate-200">
                Apply Report
              </div>
              <div className="grid grid-cols-3 gap-2 text-[11px]">
                {(
                  [
                    { key: "motherboard", dev: "mb" },
                    { key: "gpu", dev: "gpu" },
                    { key: "dram", dev: "dram" },
                  ] as const
                ).map(({ key, dev }) => {
                  const r = report[key];
                  const ok = "Ok" in r;
                  const skipped =
                    ok &&
                    lastAppliedTarget !== null &&
                    lastAppliedTarget !== "all" &&
                    lastAppliedTarget !== dev;
                  return (
                    <div
                      key={key}
                      className={`px-2 py-1 rounded-lg border ${
                        skipped
                          ? "bg-[#1a1d26] border-[#262b38] text-slate-400"
                          : ok
                            ? "bg-emerald-500/10 border-emerald-500/30 text-emerald-300"
                            : "bg-amber-500/10 border-amber-500/30 text-amber-200"
                      }`}
                    >
                      <span className="uppercase font-medium">{key}: </span>
                      <span>
                        {skipped ? "Skipped" : ok ? "OK" : r.Err}
                      </span>
                    </div>
                  );
                })}
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
