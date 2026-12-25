export type TabId = "monitoring" | "cooling" | "mystic" | "diagnosis";
export type TempUnit = "C" | "F";

export interface UserPrefs {
  tempUnit: TempUnit;
  pollMs: number;
}

export interface AutostartStatus {
  service_task_installed: boolean;
  ui_autostart_enabled: boolean;
  pawnio_installed: boolean;
}

export interface CoolerBoostStatus {
  active: boolean;
  remaining_secs: number;
  cooling_conflicts: string[];
}

export interface ServiceStatus {
  running: boolean;
  elevated: boolean;
  mode: string;
  version: string;
}

export interface CpuTelemetry {
  name: string;
  usage_pct: number;
  freq_mhz: number | null;
  temp_c: number | null;
  temp_source: string;
  freq_source: string;
}

export interface GpuFanReading {
  id: number;
  rpm: number;
  duty_pct: number;
  zero_frozr_enabled: boolean | null;
}

export interface GpuTelemetry {
  name: string;
  core_clock_mhz: number;
  mem_clock_mhz: number;
  temp_c: number;
  usage_pct: number;
  fans: GpuFanReading[];
  backend: string;
  power_watts?: number | null;
  vram_used_mb?: number | null;
  vram_total_mb?: number | null;
}

export interface FanReading {
  id: number;
  name: string;
  rpm: number;
  duty_pct: number;
}

export interface TempReading {
  name: string;
  ec_page: number;
  ec_reg: number;
  celsius: number;
}

export interface SuperIoSnapshot {
  chip_name: string;
  chip_id: number;
  sub_id: number;
  ec_base: number;
  fans: FanReading[];
  temps: TempReading[];
}

/** Mirrors `msi_hal::storage_sys::HealthStatus` (MSI SSD Doctor thresholds). */
export type HealthStatus = "Healthy" | "Good" | "Warning" | "Bad" | "Unknown";

export interface StorageDriveInfo {
  disk_number: number;
  drive_letters: string[];
  model: string;
  firmware_rev: string;
  serial_number: string;
  is_nvme: boolean;
  pcie_current: string | null;
  pcie_max: string | null;
  temp_c: number | null;
  life_cycle_pct: number | null;
  health_status: HealthStatus;
  power_on_hours: number | null;
  total_gb: number;
  used_gb: number;
  free_gb: number;
  used_pct: number;
  host_reads_gb?: number | null;
  host_writes_gb?: number | null;
}

export interface HardwareSnapshot {
  cpu: CpuTelemetry | null;
  cpu_error: string | null;
  gpu: GpuTelemetry | null;
  gpu_error: string | null;
  superio: SuperIoSnapshot | null;
  superio_error: string | null;
  storage: StorageDriveInfo[];
  storage_error: string | null;
}

export interface SystemCheckerSnapshot {
  disk_usage_pct: number;
  memory_usage_pct: number;
  total_memory_mb: number;
  available_memory_mb: number;
}

export interface SystemDiagnosisSnapshot {
  checker: SystemCheckerSnapshot | null;
  checker_error: string | null;
  drives: StorageDriveInfo[];
  drives_error: string | null;
}

export interface MemoryCleanupResult {
  before_mb: number;
  after_mb: number;
  freed_mb: number;
  trimmed_processes: number;
}

// --- Cooling Wizard ---

export interface FanCurvePoint {
  temp_c: number;
  duty_pct: number;
}

export interface SmartFanCurve {
  points: [FanCurvePoint, FanCurvePoint, FanCurvePoint, FanCurvePoint];
  temp_source: string;
  hysteresis_c: number;
}

export type FanControlMode =
  | "Bios"
  | { Smart: SmartFanCurve }
  | { Manual: number };

export type FrozrAiMode =
  | "Off"
  | "Performance"
  | "Silent"
  | {
      Customize: {
        cpu_curve: [FanCurvePoint, FanCurvePoint, FanCurvePoint];
        gpu_curve: [FanCurvePoint, FanCurvePoint, FanCurvePoint];
      };
    };

export interface GraphicsFanConfig {
  zero_frozr: boolean;
  cooler_boost_secs: number;
  software_curve: [FanCurvePoint, FanCurvePoint, FanCurvePoint, FanCurvePoint];
}

export interface CoolingProfile {
  name: string;
  fans: FanControlMode[];
  frozr_ai: FrozrAiMode;
  frozr_sys_fan_mask: number;
  gpu: GraphicsFanConfig;
}

export interface CoolingConfig {
  active_profile: number;
  profiles: CoolingProfile[];
}

// --- Mystic Light ---

export type LedStyle =
  | "Off"
  | "Steady"
  | "Breathing"
  | "Flashing"
  | "DoubleFlashing"
  | "Flowing"
  | "Rainbow"
  | "RainbowWave"
  | "Wave"
  | "Meteor"
  | "Lightning"
  | "Marquee"
  | "Chase";

export type MbTargetZone =
  | "all"
  | "jrgb1"
  | "jrgb2"
  | "jrainbow1"
  | "jrainbow2"
  | "onboard_led";

export type RgbTriple = [number, number, number];

export interface DeviceRgbSetting {
  style: LedStyle;
  rgb1: RgbTriple;
  rgb2: RgbTriple;
  brightness: number;
  speed: number;
  mb_zone?: MbTargetZone;
}

export interface MysticLightProfile {
  name: string;
  mb: DeviceRgbSetting;
  gpu: DeviceRgbSetting;
  dram: DeviceRgbSetting;
}

export interface MysticLightConfig {
  master_on: boolean;
  active_profile: number;
  sync_all: boolean;
  profiles: MysticLightProfile[];
  favorite_colors: RgbTriple[];
}

export interface MbHidInfo {
  path: string;
  vid: number;
  pid: number;
  serial: string;
  board_id: string;
  global_led_on: boolean | null;
}

export interface DramDimmInfo {
  slot: number;
  spd_addr7: number;
  ene_addr7: number;
  chip_id: number;
  kind?: string;
  port?: number;
}

export interface RgbProbeSnapshot {
  mb: MbHidInfo | null;
  mb_error: string | null;
  gpu: GpuTelemetry | null;
  gpu_error: string | null;
  dram: DramDimmInfo[];
  dram_error: string | null;
  conflicts?: string[];
}

export type RustResult = { Ok: null } | { Err: string };

export interface ApplyRgbReport {
  motherboard: RustResult;
  gpu: RustResult;
  dram: RustResult;
}
