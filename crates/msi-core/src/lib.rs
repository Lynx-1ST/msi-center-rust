//! Core domain logic: Hardware Monitoring snapshots, System Diagnosis, Fan Curves,
//! FROZR AI, Profiles, and Mystic Light state.

pub mod cooling;
pub mod ipc;
pub mod mystic_light;

pub use msi_hal;

use msi_hal::{
    HalError, HalResult,
    cpu_amd::{self, CpuTelemetry},
    gpu_nvidia::{self, GpuTelemetry},
    rgb_dram_smbus::{self, DramDimmInfo},
    rgb_mb_hid::{self, MbHidInfo},
    storage_sys::{
        self, MemoryCleanupResult, StorageDriveInfo, SystemCheckerSnapshot,
    },
    superio::{SuperIoProbeDump, SuperIoSession, SuperIoSnapshot},
};
use serde::Serialize;

/// Unified read-only snapshot for the Hardware Monitoring tab.
#[derive(Debug, Clone, Serialize)]
pub struct HardwareSnapshot {
    pub cpu: Option<CpuTelemetry>,
    pub cpu_error: Option<String>,
    pub gpu: Option<GpuTelemetry>,
    pub gpu_error: Option<String>,
    pub superio: Option<SuperIoSnapshot>,
    pub superio_error: Option<String>,
    pub storage: Vec<StorageDriveInfo>,
    pub storage_error: Option<String>,
}

/// Unified snapshot for the System Diagnosis tab.
#[derive(Debug, Clone, Serialize)]
pub struct SystemDiagnosisSnapshot {
    pub checker: Option<SystemCheckerSnapshot>,
    pub checker_error: Option<String>,
    pub drives: Vec<StorageDriveInfo>,
    pub drives_error: Option<String>,
}

fn format_hal_error(err: &HalError) -> String {
    match err {
        HalError::AccessDenied(msg) => format!("Requires Administrator ({msg})"),
        _ => err.to_string(),
    }
}

/// Collects all read-only hardware telemetry, isolating per-subsystem failures so
/// unprivileged runs still return GPU, PDH CPU, and storage capacity data.
pub fn collect_hardware_snapshot() -> HardwareSnapshot {
    let (cpu, cpu_error) = match cpu_amd::read_cpu_telemetry() {
        Ok(val) => (Some(val), None),
        Err(err) => (None, Some(format_hal_error(&err))),
    };

    let (gpu, gpu_error) = match gpu_nvidia::read_gpu_telemetry() {
        Ok(val) => (Some(val), None),
        Err(err) => (None, Some(format_hal_error(&err))),
    };

    let (superio, superio_error) = match SuperIoSession::open() {
        Ok(session) => match session.read_snapshot() {
            Ok(val) => (Some(val), None),
            Err(err) => (None, Some(format_hal_error(&err))),
        },
        Err(err) => (None, Some(format_hal_error(&err))),
    };

    let (storage, storage_error) = match storage_sys::read_storage_drives() {
        Ok(val) => (val, None),
        Err(err) => (Vec::new(), Some(format_hal_error(&err))),
    };

    HardwareSnapshot {
        cpu,
        cpu_error,
        gpu,
        gpu_error,
        superio,
        superio_error,
        storage,
        storage_error,
    }
}

/// Collects System Checker and Storage Status snapshots for System Diagnosis.
pub fn collect_system_diagnosis() -> SystemDiagnosisSnapshot {
    let (checker, checker_error) = match storage_sys::read_system_checker() {
        Ok(val) => (Some(val), None),
        Err(err) => (None, Some(format_hal_error(&err))),
    };

    let (drives, drives_error) = match storage_sys::read_storage_drives() {
        Ok(val) => (val, None),
        Err(err) => (Vec::new(), Some(format_hal_error(&err))),
    };

    SystemDiagnosisSnapshot {
        checker,
        checker_error,
        drives,
        drives_error,
    }
}

/// Trims process working sets to free memory (parity with MSI Center Free Up Memory).
pub fn free_up_memory() -> HalResult<MemoryCleanupResult> {
    storage_sys::free_up_memory()
}

/// Launches Windows Disk Cleanup (`cleanmgr.exe`).
pub fn launch_disk_cleanup() -> HalResult<()> {
    storage_sys::launch_disk_cleanup()
}

/// Dumps raw Super I/O EC registers for live parity verification (requires Administrator).
pub fn probe_superio() -> HalResult<SuperIoProbeDump> {
    let session = SuperIoSession::open()?;
    session.probe_dump()
}

/// Read-only snapshot of detected RGB hardware across Motherboard, GPU, and DRAM.
#[derive(Debug, Clone, Serialize)]
pub struct RgbProbeSnapshot {
    pub mb: Option<MbHidInfo>,
    pub mb_error: Option<String>,
    pub gpu: Option<GpuTelemetry>,
    pub gpu_error: Option<String>,
    pub dram: Vec<DramDimmInfo>,
    pub dram_error: Option<String>,
    pub conflicts: Vec<String>,
}

/// Set a single NCT6687D fan channel (`0..7`) to manual duty (`0..=100%`).
pub fn apply_fan_manual(channel_idx: usize, duty_pct: u8) -> HalResult<()> {
    let session = SuperIoSession::open()?;
    session.set_fan_manual(channel_idx, duty_pct)
}

/// Return a single NCT6687D fan channel (`0..7`) to BIOS automatic control.
pub fn set_fan_bios_auto(channel_idx: usize) -> HalResult<()> {
    let session = SuperIoSession::open()?;
    session.set_fan_bios_auto(channel_idx)
}

/// Restore all 8 NCT6687D fan channels to BIOS automatic control (`0xA00 = 0x00`).
pub fn restore_bios_fans() -> HalResult<()> {
    let session = SuperIoSession::open()?;
    session.restore_all_bios_auto()
}

/// Toggle NVIDIA GPU Zero Frozr (auto VBIOS fan curve) or leave manual control ready.
pub fn set_gpu_zero_frozr(enable: bool) -> HalResult<()> {
    if enable {
        gpu_nvidia::set_gpu_zero_frozr_auto()
    } else {
        gpu_nvidia::set_gpu_all_fans_duty(40)
    }
}

/// Set all NVIDIA GPU fans to a uniform manual duty (`0..=100%`).
pub fn apply_gpu_fan_duty_all(duty_pct: u8) -> HalResult<()> {
    gpu_nvidia::set_gpu_all_fans_duty(duty_pct)
}

/// Toggle NVIDIA GPU Cooler Boost (100% all fans vs VBIOS auto).
pub fn set_gpu_cooler_boost(enable: bool) -> HalResult<()> {
    gpu_nvidia::set_gpu_cooler_boost(enable)
}

/// Set a specific NVIDIA GPU fan (`1` or `2`) to manual duty (`0..=100%`).
pub fn set_gpu_fan_duty(cooler_id: u32, duty_pct: u8) -> HalResult<()> {
    gpu_nvidia::set_gpu_fan_duty(cooler_id, duty_pct)
}

/// Probe Motherboard USB HID (`0DB0:0076`), GPU, and A-DATA DDR5 DRAM SMBus RGB devices.
pub fn probe_rgb_devices() -> RgbProbeSnapshot {
    let (mb, mb_error) = match rgb_mb_hid::probe_mb_hid() {
        Ok(val) => (Some(val), None),
        Err(err) => (None, Some(format_hal_error(&err))),
    };

    let (gpu, gpu_error) = match gpu_nvidia::read_gpu_telemetry() {
        Ok(val) => (Some(val), None),
        Err(err) => (None, Some(format_hal_error(&err))),
    };

    let (dram, dram_error) = match rgb_dram_smbus::probe_ene_ddr5_dimms() {
        Ok(val) => (val, None),
        Err(err) => (Vec::new(), Some(format_hal_error(&err))),
    };

    let conflicts = msi_hal::privilege::detect_conflicting_rgb_processes();

    RgbProbeSnapshot {
        mb,
        mb_error,
        gpu,
        gpu_error,
        dram,
        dram_error,
        conflicts,
    }
}
