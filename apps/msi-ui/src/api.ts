import { invoke } from "@tauri-apps/api/core";
import type {
  ApplyRgbReport,
  AutostartStatus,
  CoolerBoostStatus,
  CoolingConfig,
  CoolingProfile,
  FanControlMode,
  HardwareSnapshot,
  MemoryCleanupResult,
  MysticLightConfig,
  MysticLightProfile,
  RgbProbeSnapshot,
  ServiceStatus,
  SystemDiagnosisSnapshot,
  TempUnit,
} from "./types";

export function formatTemp(celsius: number | null | undefined, unit: TempUnit): string {
  if (celsius == null || Number.isNaN(celsius)) return "--";
  const val = unit === "F" ? (celsius * 9) / 5 + 32 : celsius;
  return `${val.toFixed(1)} °${unit}`;
}

export function formatTempShort(celsius: number | null | undefined, unit: TempUnit): string {
  if (celsius == null || Number.isNaN(celsius)) return "--";
  const val = unit === "F" ? (celsius * 9) / 5 + 32 : celsius;
  return `${Math.round(val)}°${unit}`;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export const isTauriRuntime = (): boolean =>
  typeof window !== "undefined" && Boolean(window.__TAURI_INTERNALS__);

// --- Stateful Mock Fallback for Browser / Vite Dev Preview ---

let mockTick = 0;

function createDefaultCoolingProfile(name: string): CoolingProfile {
  const defaultFans: FanControlMode[] = Array.from({ length: 8 }, () => "Bios");
  return {
    name,
    fans: defaultFans,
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

let mockCoolingConfig: CoolingConfig = {
  active_profile: 0,
  profiles: Array.from({ length: 5 }, (_, idx) =>
    createDefaultCoolingProfile(`Profile ${idx + 1}`)
  ),
};

function createDefaultMysticProfile(name: string): MysticLightProfile {
  return {
    name,
    mb: {
      style: "Steady",
      rgb1: [225, 29, 72],
      rgb2: [99, 102, 241],
      brightness: 100,
      speed: 50,
    },
    gpu: {
      style: "RainbowWave",
      rgb1: [99, 102, 241],
      rgb2: [225, 29, 72],
      brightness: 90,
      speed: 60,
    },
    dram: {
      style: "Breathing",
      rgb1: [225, 29, 72],
      rgb2: [0, 255, 255],
      brightness: 85,
      speed: 50,
    },
  };
}

let mockMysticConfig: MysticLightConfig = {
  master_on: true,
  active_profile: 0,
  sync_all: false,
  profiles: Array.from({ length: 3 }, (_, idx) =>
    createDefaultMysticProfile(`Profile ${idx + 1}`)
  ),
  favorite_colors: [
    [225, 29, 72],
    [249, 115, 22],
    [234, 179, 8],
    [34, 197, 94],
    [6, 182, 212],
    [99, 102, 241],
    [168, 85, 247],
    [248, 250, 252],
  ],
};

let mockZeroFrozr = true;
let mockCoolerBoost = false;

function getMockMonitor(): HardwareSnapshot {
  mockTick += 1;
  const wave = Math.sin(mockTick * 0.45);
  const fanNames = [
    "CPU1",
    "PUMP1",
    "SYS1",
    "SYS2",
    "SYS3",
    "SYS4",
    "SYS5",
    "SYS6",
  ];
  const activeProfile =
    mockCoolingConfig.profiles[mockCoolingConfig.active_profile] ??
    mockCoolingConfig.profiles[0];

  return {
    cpu: {
      name: "AMD Ryzen 9 7950X",
      usage_pct: Math.round((24 + wave * 11) * 10) / 10,
      freq_mhz: Math.round(4850 + wave * 320),
      temp_c: Math.round((51.5 + wave * 4.2) * 10) / 10,
      temp_source: "PawnIO SMU",
      freq_source: "PDH % Processor Performance",
    },
    cpu_error: null,
    gpu: {
      name: "NVIDIA GeForce RTX 4080 SUPER",
      core_clock_mhz: Math.round(2520 + wave * 180),
      mem_clock_mhz: 11200,
      temp_c: Math.round(44 + wave * 3),
      usage_pct: Math.round(32 + wave * 14),
      fans: [
        {
          id: 1,
          rpm: mockCoolerBoost ? 3100 : mockZeroFrozr ? 0 : 1350,
          duty_pct: mockCoolerBoost ? 100 : mockZeroFrozr ? 0 : 42,
          zero_frozr_enabled: mockZeroFrozr,
        },
        {
          id: 2,
          rpm: mockCoolerBoost ? 3080 : mockZeroFrozr ? 0 : 1340,
          duty_pct: mockCoolerBoost ? 100 : mockZeroFrozr ? 0 : 42,
          zero_frozr_enabled: mockZeroFrozr,
        },
      ],
      backend: "NVAPI (Mock)",
      power_watts: Math.round(85 + wave * 25),
      vram_used_mb: 3420,
      vram_total_mb: 10240,
    },
    gpu_error: null,
    superio: {
      chip_name: "Nuvoton NCT6687D",
      chip_id: 0xd5,
      sub_id: 0x92,
      ec_base: 0xa00,
      fans: fanNames.map((name, idx) => {
        const mode = activeProfile.fans[idx];
        let duty = idx === 1 ? 68 : 44 + ((idx * 5) % 25);
        if (typeof mode === "object" && "Manual" in mode) {
          duty = mode.Manual;
        } else if (typeof mode === "object" && "Smart" in mode) {
          duty = mode.Smart.points[1].duty_pct;
        }
        const rpm = duty === 0 ? 0 : Math.round(480 + duty * 22 + wave * 18);
        return { id: idx, name, rpm, duty_pct: duty };
      }),
      temps: [
        { name: "CPU", ec_page: 0x01, ec_reg: 0x00, celsius: 51.5 + wave * 3 },
        { name: "System", ec_page: 0x01, ec_reg: 0x02, celsius: 36.0 + wave * 0.8 },
        { name: "MOS", ec_page: 0x01, ec_reg: 0x04, celsius: 42.5 + wave * 1.2 },
        { name: "Chipset", ec_page: 0x01, ec_reg: 0x06, celsius: 47.0 + wave * 0.5 },
      ],
    },
    superio_error: null,
    storage: [
      {
        disk_number: 0,
        drive_letters: ["C:"],
        model: "Samsung SSD 990 PRO 2TB",
        firmware_rev: "4B2QJXD7",
        serial_number: "S73WNJ0W104921",
        is_nvme: true,
        pcie_current: "PCIe 4.0 x4",
        pcie_max: "PCIe 4.0 x4",
        temp_c: 41,
        life_cycle_pct: 99,
        health_status: "Healthy",
        power_on_hours: 1420,
        total_gb: 1863.0,
        used_gb: 842.4,
        free_gb: 1020.6,
        used_pct: 45,
        host_reads_gb: 18420,
        host_writes_gb: 12350,
      },
      {
        disk_number: 1,
        drive_letters: ["D:"],
        model: "WD_BLACK SN850X 4TB",
        firmware_rev: "624361WD",
        serial_number: "23415F800912",
        is_nvme: true,
        pcie_current: "PCIe 4.0 x4",
        pcie_max: "PCIe 4.0 x4",
        temp_c: 38,
        life_cycle_pct: 100,
        health_status: "Healthy",
        power_on_hours: 612,
        total_gb: 3726.0,
        used_gb: 1940.2,
        free_gb: 1785.8,
        used_pct: 52,
        host_reads_gb: 9120,
        host_writes_gb: 5410,
      },
    ],
    storage_error: null,
  };
}

function getMockDiagnosis(): SystemDiagnosisSnapshot {
  const hw = getMockMonitor();
  return {
    checker: {
      disk_usage_pct: 48,
      memory_usage_pct: 42,
      total_memory_mb: 65536,
      available_memory_mb: 38010,
    },
    checker_error: null,
    drives: hw.storage,
    drives_error: null,
  };
}

// --- Typed Tauri Command Wrappers ---

async function callCommand<T>(
  cmd: string,
  args: Record<string, unknown> | undefined,
  mockFn: () => T | Promise<T>
): Promise<T> {
  if (isTauriRuntime()) {
    return invoke<T>(cmd, args);
  }
  return mockFn();
}

export const api = {
  getServiceStatus: (): Promise<ServiceStatus> =>
    callCommand("get_service_status", undefined, () => ({
      running: false,
      elevated: false,
      mode: "Browser Preview (Mock)",
      version: "0.2.0",
    })),

  startElevatedService: (): Promise<void> =>
    callCommand("start_elevated_service", {}, () => undefined),

  getMonitor: (): Promise<HardwareSnapshot> =>
    callCommand("get_monitor", undefined, getMockMonitor),

  getDiagnosis: (): Promise<SystemDiagnosisSnapshot> =>
    callCommand("get_diagnosis", undefined, getMockDiagnosis),

  refreshDiagnosis: (): Promise<SystemDiagnosisSnapshot> =>
    callCommand("refresh_diagnosis", undefined, getMockDiagnosis),

  freeMemory: (): Promise<MemoryCleanupResult> =>
    callCommand("free_memory", undefined, () => ({
      before_mb: 27526,
      after_mb: 22140,
      freed_mb: 5386,
      trimmed_processes: 84,
    })),

  cleanupDisk: (): Promise<void> =>
    callCommand("cleanup_disk", undefined, () => undefined),

  getCoolingConfig: (): Promise<CoolingConfig> =>
    callCommand("get_cooling_config", undefined, () =>
      structuredClone(mockCoolingConfig)
    ),

  saveCoolingConfig: (config: CoolingConfig): Promise<void> =>
    callCommand("save_cooling_config", { config }, () => {
      mockCoolingConfig = structuredClone(config);
    }),

  applyCoolingConfig: (config: CoolingConfig): Promise<void> =>
    callCommand("apply_cooling_config", { config }, () => {
      mockCoolingConfig = structuredClone(config);
    }),

  setFanManual: (channelIdx: number, dutyPct: number): Promise<void> =>
    callCommand(
      "set_fan_manual",
      { channel: channelIdx, dutyPct },
      () => {
        const profile =
          mockCoolingConfig.profiles[mockCoolingConfig.active_profile];
        if (profile && channelIdx >= 0 && channelIdx < profile.fans.length) {
          profile.fans[channelIdx] = { Manual: dutyPct };
        }
      }
    ),

  restoreBiosFans: (): Promise<void> =>
    callCommand("restore_bios_fans", undefined, () => {
      const profile =
        mockCoolingConfig.profiles[mockCoolingConfig.active_profile];
      if (profile) {
        profile.fans = profile.fans.map(() => "Bios");
      }
    }),

  setGpuZeroFrozr: (enable: boolean): Promise<void> =>
    callCommand("set_gpu_zero_frozr", { enable }, () => {
      mockZeroFrozr = enable;
    }),

  setGpuCoolerBoost: (enable: boolean): Promise<void> =>
    callCommand("set_gpu_cooler_boost", { enable }, () => {
      mockCoolerBoost = enable;
    }),

  getCoolerBoostStatus: (): Promise<CoolerBoostStatus> =>
    callCommand("get_cooler_boost_status", undefined, () => ({
      active: mockCoolerBoost,
      remaining_secs: mockCoolerBoost ? 30 : 0,
      cooling_conflicts: [],
    })),

  getMysticLightConfig: (): Promise<MysticLightConfig> =>
    callCommand("get_mystic_light_config", undefined, () =>
      structuredClone(mockMysticConfig)
    ),

  saveMysticLightConfig: (config: MysticLightConfig): Promise<void> =>
    callCommand("save_mystic_light_config", { config }, () => {
      mockMysticConfig = structuredClone(config);
    }),

  applyMysticLightConfig: (
    config: MysticLightConfig,
    target?: "mb" | "gpu" | "dram"
  ): Promise<ApplyRgbReport> =>
    callCommand(
      "apply_mystic_light_config",
      { config, target: config.sync_all ? null : (target ?? null) },
      () => {
        mockMysticConfig = structuredClone(config);
        return {
          motherboard: { Ok: null },
          gpu: { Ok: null },
          dram: { Ok: null },
        };
      }
    ),

  setMasterLed: (on: boolean): Promise<ApplyRgbReport> =>
    callCommand("set_master_led", { enable: on }, () => {
      mockMysticConfig.master_on = on;
      return {
        motherboard: { Ok: null },
        gpu: { Ok: null },
        dram: { Ok: null },
      };
    }),

  probeRgb: (): Promise<RgbProbeSnapshot> =>
    callCommand("probe_rgb", undefined, () => ({
      mb: {
        path: "\\\\?\\hid#vid_0db0&pid_0076#mock",
        vid: 0x0db0,
        pid: 0x0076,
        serial: "MS-7E12-001",
        board_id: "MPG X870E CARBON WIFI",
        global_led_on: mockMysticConfig.master_on,
      },
      mb_error: null,
      gpu: {
        name: "MSI RTX 4080 SUPER SUPRIM X",
        core_clock_mhz: 2520,
        mem_clock_mhz: 11200,
        temp_c: 44,
        usage_pct: 30,
        fans: [],
        backend: "NVAPI (Mock)",
      },
      gpu_error: null,
      dram: [
        { slot: 1, spd_addr7: 0x51, ene_addr7: 0x71, chip_id: 0x0268 },
        { slot: 3, spd_addr7: 0x53, ene_addr7: 0x73, chip_id: 0x0268 },
      ],
      dram_error: null,
      conflicts: [],
    })),

  stopMsiMysticLight: (): Promise<string> =>
    callCommand("stop_msi_mystic_light", undefined, () => "Stopped mock MSI Mystic Light"),

  getAutostartStatus: (): Promise<AutostartStatus> =>
    callCommand("get_autostart_status", undefined, () => ({
      service_task_installed: false,
      ui_autostart_enabled: false,
      pawnio_installed: true,
    })),

  setServiceAutostart: (enable: boolean): Promise<void> =>
    callCommand("set_service_autostart", { enable }, () => undefined),

  setUiAutostart: (enable: boolean, minimized: boolean): Promise<void> =>
    callCommand("set_ui_autostart", { enable, minimized }, () => undefined),
};
