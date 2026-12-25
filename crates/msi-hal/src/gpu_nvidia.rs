//! NVIDIA GPU telemetry, fan control (Zero Frozr / Cooler Boost), and I2C RGB.
//!
//! Dynamically loads `nvapi64.dll` via Win32 `LoadLibraryW` and resolves functions
//! through `nvapi_QueryInterface`, with an `nvml.dll` fallback if NVAPI is
//! unavailable or fails on any metric.

use std::ffi::{c_char, c_void};
use std::path::Path;
use std::sync::Mutex;

static GPU_I2C_LOCK: Mutex<()> = Mutex::new(());

use serde::Serialize;
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::{HalError, HalResult};

// ---------------------------------------------------------------------------
// NVAPI constants & function IDs (observed in NDA_x64.dll)
// ---------------------------------------------------------------------------

const NVAPI_OK: i32 = 0;
const NVAPI_MAX_PHYSICAL_GPUS: usize = 64;
const NVAPI_SHORT_STRING_MAX: usize = 64;
const NVAPI_THERMAL_TARGET_GPU: i32 = 1;
const NVAPI_THERMAL_TARGET_ALL: u32 = 15;

const NVAPI_ID_INITIALIZE: u32 = 0x0150_e828;
const NVAPI_ID_UNLOAD: u32 = 0xd22b_dd7e;
const NVAPI_ID_ENUM_PHYSICAL_GPUS: u32 = 0xe5ac_921f;
const NVAPI_ID_GPU_GET_FULL_NAME: u32 = 0xceee_8e9f;
const NVAPI_ID_GPU_GET_THERMAL_SETTINGS: u32 = 0xe364_0a56;
const NVAPI_ID_GPU_GET_ALL_CLOCK_FREQUENCIES: u32 = 0x6ff8_1213;
const NVAPI_ID_GPU_GET_DYNAMIC_PSTATES_INFO_EX: u32 = 0x465f_9bcf;
const NVAPI_ID_GPU_CLIENT_FAN_COOLERS_GET_INFO: u32 = 0xfb85_b01e;
const NVAPI_ID_GPU_CLIENT_FAN_COOLERS_GET_STATUS: u32 = 0x35ae_d5e8;
const NVAPI_ID_GPU_CLIENT_FAN_COOLERS_GET_CONTROL: u32 = 0x814b_209f;
const NVAPI_ID_GPU_CLIENT_FAN_COOLERS_SET_CONTROL: u32 = 0xa589_71a5;
const NVAPI_ID_GPU_CLOCK_CLIENT_CLK_DOMAINS_GET_STATUS: u32 = 0xdcb6_16c3;
const NVAPI_ID_I2C_WRITE_EX: u32 = 0x283a_c65a;

pub const NVAPI_THERMAL_SETTINGS_VER_V2: u32 = 0x2_0044;
pub const NVAPI_THERMAL_SETTINGS_SIZE: usize = 0x44;

pub const NVAPI_ALL_CLOCK_FREQUENCIES_VER_V3: u32 = 0x3_0108;
pub const NVAPI_ALL_CLOCK_FREQUENCIES_VER_V2: u32 = 0x2_0108;
pub const NVAPI_ALL_CLOCK_FREQUENCIES_VER_V1: u32 = 0x1_0108;
pub const NVAPI_ALL_CLOCK_FREQUENCIES_SIZE: usize = 0x108;

pub const NVAPI_CLK_DOMAINS_STATUS_VER_V3: u32 = 0x3_0108;
pub const NVAPI_CLK_DOMAINS_STATUS_SIZE: usize = 0x108;

pub const NVAPI_DYNAMIC_PSTATES_INFO_EX_VER_V1: u32 = 0x1_004c;
pub const NVAPI_DYNAMIC_PSTATES_INFO_EX_SIZE: usize = 0x4c;

pub const NVAPI_FAN_COOLERS_INFO_VER_V1: u32 = 0x1_062c;
pub const NVAPI_FAN_COOLERS_INFO_SIZE: usize = 0x62c;

pub const NVAPI_FAN_COOLERS_STATUS_VER_V1: u32 = 0x1_06a8;
pub const NVAPI_FAN_COOLERS_STATUS_SIZE: usize = 0x6a8;

pub const NVAPI_FAN_COOLERS_CONTROL_VER_V1: u32 = 0x1_05ac;
pub const NVAPI_FAN_COOLERS_CONTROL_SIZE: usize = 0x5ac;

pub const NVAPI_I2C_INFO_VER_V3: u32 = 0x3_0040;
pub const NVAPI_I2C_INFO_SIZE: usize = 0x40;
const NV5000_I2C_ADDR: u8 = 0xD0;
const NV5000_I2C_PORT_ID: u8 = 1;
const NV5000_I2C_SPEED: u32 = 0xffff;
const NV5000_I2C_SPEED_KHZ: u32 = 6;

const FAN_INFO_COUNT_OFFSET: usize = 0x08;
const FAN_INFO_ENTRIES_OFFSET: usize = 0x2c;
const FAN_INFO_ENTRY_STRIDE: usize = 0x30;

const FAN_STATUS_COUNT_OFFSET: usize = 0x04;
const FAN_STATUS_ENTRIES_OFFSET: usize = 0x28;
const FAN_STATUS_ENTRY_STRIDE: usize = 0x34;

const FAN_CONTROL_ENTRIES_OFFSET: usize = 0x2c;
const FAN_CONTROL_FLAGS_BASE_OFFSET: usize = 0x34;
const FAN_CONTROL_ENTRY_STRIDE: usize = 0x2c;

// ---------------------------------------------------------------------------
// NVML constants
// ---------------------------------------------------------------------------

const NVML_SUCCESS: i32 = 0;
const NVML_TEMPERATURE_GPU: u32 = 0;
const NVML_CLOCK_GRAPHICS: u32 = 0;
const NVML_CLOCK_MEM: u32 = 2;

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

// ---------------------------------------------------------------------------
// Public output types
// ---------------------------------------------------------------------------

/// Per-fan telemetry reading for an NVIDIA GPU.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GpuFanReading {
    pub id: u32,
    pub rpm: u32,
    pub duty_pct: u32,
    pub zero_frozr_enabled: Option<bool>,
}

/// NV5000 GPU Mystic Light effect style (`0xD0:0x22`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum GpuRgbStyle {
    Off = 1,
    Flashing = 2,
    DoubleFlashing = 3,
    Breath = 4,
    ColorCycle = 7,
    Wave = 8,
    Flowing = 9,
    FlowingRgb = 10,
    Steady = 19,
    Lightning = 21,
    Meteor = 22,
    Marquee = 24,
    Default = 28,
}

#[repr(C)]
struct NvI2cInfoV3 {
    version: u32,
    display_mask: u32,
    is_ddc_port: u8,
    i2c_dev_address: u8,
    _pad0: [u8; 6],
    reg_address: *mut u8,
    reg_size: u32,
    _pad1: u32,
    data: *mut u8,
    cb_size: u32,
    i2c_speed: u32,
    i2c_speed_khz: u32,
    port_id: u8,
    _pad2: [u8; 3],
    is_port_id_set: u32,
    _pad3: u32,
}

/// Snapshot of NVIDIA GPU telemetry.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GpuTelemetry {
    pub name: String,
    pub core_clock_mhz: u32,
    pub mem_clock_mhz: u32,
    pub temp_c: i32,
    pub usage_pct: u32,
    pub fans: Vec<GpuFanReading>,
    pub backend: String,
    pub power_watts: Option<f32>,
    pub vram_used_mb: Option<u32>,
    pub vram_total_mb: Option<u32>,
}

// ---------------------------------------------------------------------------
// FFI function pointer types
// ---------------------------------------------------------------------------

type NvapiQueryInterfaceFn = unsafe extern "C" fn(u32) -> *const c_void;
type NvapiInitializeFn = unsafe extern "C" fn() -> i32;
type NvapiUnloadFn = unsafe extern "C" fn() -> i32;
type NvapiEnumPhysicalGpusFn =
    unsafe extern "C" fn(handles: *mut [*mut c_void; NVAPI_MAX_PHYSICAL_GPUS], count: *mut u32) -> i32;
type NvapiGpuGetFullNameFn =
    unsafe extern "C" fn(gpu: *mut c_void, name: *mut [c_char; NVAPI_SHORT_STRING_MAX]) -> i32;
type NvapiGpuStructQueryFn = unsafe extern "C" fn(gpu: *mut c_void, buf: *mut u8) -> i32;
type NvapiGpuGetThermalSettingsFn =
    unsafe extern "C" fn(gpu: *mut c_void, sensor_index: u32, buf: *mut u8) -> i32;
type NvapiI2cWriteExFn =
    unsafe extern "C" fn(gpu: *mut c_void, info: *mut NvI2cInfoV3, unknown: *mut u32) -> i32;

type NvmlInitV2Fn = unsafe extern "C" fn() -> i32;
type NvmlShutdownFn = unsafe extern "C" fn() -> i32;
type NvmlDeviceGetHandleByIndexV2Fn =
    unsafe extern "C" fn(index: u32, device: *mut *mut c_void) -> i32;
type NvmlDeviceGetNameFn =
    unsafe extern "C" fn(device: *mut c_void, name: *mut c_char, length: u32) -> i32;
type NvmlDeviceGetTemperatureFn =
    unsafe extern "C" fn(device: *mut c_void, sensor_type: u32, temp: *mut u32) -> i32;
type NvmlDeviceGetClockInfoFn =
    unsafe extern "C" fn(device: *mut c_void, clock_type: u32, clock: *mut u32) -> i32;
type NvmlDeviceGetUtilizationRatesFn =
    unsafe extern "C" fn(device: *mut c_void, utilization: *mut NvmlUtilization) -> i32;
type NvmlDeviceGetFanSpeedFn = unsafe extern "C" fn(device: *mut c_void, speed: *mut u32) -> i32;
type NvmlDeviceGetPowerUsageFn = unsafe extern "C" fn(device: *mut c_void, power_mw: *mut u32) -> i32;
type NvmlDeviceGetMemoryInfoFn =
    unsafe extern "C" fn(device: *mut c_void, memory: *mut NvmlMemory) -> i32;

// ---------------------------------------------------------------------------
// RAII library sessions
// ---------------------------------------------------------------------------

struct WinLibrary(HMODULE);

impl WinLibrary {
    fn open(path: &str) -> HalResult<Self> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is null-terminated UTF-16 and `LoadLibraryW` returns null on failure.
        let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
        if handle.is_null() {
            return Err(HalError::LibraryNotFound(format!(
                "{path} (win32 {})",
                std::io::Error::last_os_error()
            )));
        }
        Ok(Self(handle))
    }

    unsafe fn get<T: Copy>(&self, symbol: &[u8]) -> HalResult<T> {
        // SAFETY: `self.0` is a valid loaded HMODULE and `symbol` is null-terminated ASCII.
        let proc = unsafe { GetProcAddress(self.0, symbol.as_ptr()) }.ok_or_else(|| {
            let name = String::from_utf8_lossy(symbol);
            HalError::LibraryNotFound(format!("symbol {name} not found"))
        })?;
        // SAFETY: Caller guarantees `T` matches the exported C function pointer signature.
        Ok(unsafe { std::mem::transmute_copy(&proc) })
    }
}

impl Drop for WinLibrary {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was returned by `LoadLibraryW` and is freed once on drop.
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
}

struct NvApiSession {
    _lib: WinLibrary,
    query_interface: NvapiQueryInterfaceFn,
    unload: Option<NvapiUnloadFn>,
    initialized: bool,
}

impl NvApiSession {
    fn open() -> HalResult<Self> {
        let lib = load_system_dll(
            r"C:\Windows\System32\nvapi64.dll",
            "nvapi64.dll",
        )?;

        // SAFETY: `nvapi_QueryInterface` is a standard exported C function in
        // `nvapi64.dll` taking `u32` and returning `*const c_void`.
        let query_interface: NvapiQueryInterfaceFn =
            unsafe { lib.get::<NvapiQueryInterfaceFn>(b"nvapi_QueryInterface\0")? };

        let mut session = Self {
            _lib: lib,
            query_interface,
            unload: None,
            initialized: false,
        };

        let init: NvapiInitializeFn = session.resolve(NVAPI_ID_INITIALIZE, "NvAPI_Initialize")?;
        // SAFETY: `NvAPI_Initialize` takes no arguments and initializes NVAPI
        // process state.
        let status = unsafe { init() };
        if status != NVAPI_OK {
            return Err(HalError::NvApi {
                code: status,
                context: "NvAPI_Initialize failed".to_string(),
            });
        }

        session.initialized = true;
        session.unload = session.resolve(NVAPI_ID_UNLOAD, "NvAPI_Unload").ok();
        Ok(session)
    }

    fn resolve<T: Copy>(&self, func_id: u32, name: &str) -> HalResult<T> {
        // SAFETY: `query_interface` is valid for the lifetime of `_lib`.
        let ptr = unsafe { (self.query_interface)(func_id) };
        if ptr.is_null() {
            return Err(HalError::Unsupported(format!(
                "NVAPI function {name} ({func_id:#010x}) not available"
            )));
        }
        // SAFETY: `T` is a `Copy` function pointer type matching the NVAPI C ABI
        // for `func_id`, and `ptr` is non-null.
        let func = unsafe { std::mem::transmute_copy::<*const c_void, T>(&ptr) };
        Ok(func)
    }

    fn first_physical_gpu(&self) -> HalResult<*mut c_void> {
        let enum_gpus: NvapiEnumPhysicalGpusFn =
            self.resolve(NVAPI_ID_ENUM_PHYSICAL_GPUS, "NvAPI_EnumPhysicalGPUs")?;
        let mut handles = [std::ptr::null_mut(); NVAPI_MAX_PHYSICAL_GPUS];
        let mut count: u32 = 0;

        // SAFETY: `handles` has space for 64 physical GPU handles and `count`
        // points to a valid `u32`.
        let status = unsafe { enum_gpus(&mut handles, &mut count) };
        if status != NVAPI_OK {
            return Err(HalError::NvApi {
                code: status,
                context: "NvAPI_EnumPhysicalGPUs failed".to_string(),
            });
        }
        if count == 0 || handles[0].is_null() {
            return Err(HalError::Unsupported(
                "No NVIDIA physical GPUs found".to_string(),
            ));
        }
        Ok(handles[0])
    }

    fn gpu_name(&self, gpu: *mut c_void) -> Option<String> {
        let get_name: NvapiGpuGetFullNameFn = self
            .resolve(NVAPI_ID_GPU_GET_FULL_NAME, "NvAPI_GPU_GetFullName")
            .ok()?;
        let mut buf = [0 as c_char; NVAPI_SHORT_STRING_MAX];
        // SAFETY: `gpu` is a valid physical GPU handle and `buf` is a 64-byte
        // `NvAPI_ShortString` buffer.
        let status = unsafe { get_name(gpu, &mut buf) };
        if status != NVAPI_OK {
            return None;
        }
        let bytes: Vec<u8> = buf.iter().map(|&c| c as u8).collect();
        let name = parse_c_string(&bytes);
        if name.is_empty() { None } else { Some(name) }
    }

    fn gpu_temp_c(&self, gpu: *mut c_void) -> Option<i32> {
        let get_thermal: NvapiGpuGetThermalSettingsFn = self
            .resolve(
                NVAPI_ID_GPU_GET_THERMAL_SETTINGS,
                "NvAPI_GPU_GetThermalSettings",
            )
            .ok()?;

        for target in [0u32, NVAPI_THERMAL_TARGET_ALL] {
            let mut buf = [0u8; NVAPI_THERMAL_SETTINGS_SIZE];
            write_u32_le(&mut buf, 0, NVAPI_THERMAL_SETTINGS_VER_V2);
            // SAFETY: `gpu` is valid and `buf` is 68 bytes with version `0x20044`.
            let status = unsafe { get_thermal(gpu, target, buf.as_mut_ptr()) };
            if status == NVAPI_OK
                && let Some(temp) = parse_thermal_temp_c(&buf)
            {
                return Some(temp);
            }
        }
        None
    }

    fn gpu_clocks_mhz(&self, gpu: *mut c_void) -> Option<(u32, u32)> {
        if let Ok(get_clocks) = self.resolve::<NvapiGpuStructQueryFn>(
            NVAPI_ID_GPU_GET_ALL_CLOCK_FREQUENCIES,
            "NvAPI_GPU_GetAllClockFrequencies",
        ) {
            let mut buf = vec![0u8; NVAPI_ALL_CLOCK_FREQUENCIES_SIZE];
            for ver in [
                NVAPI_ALL_CLOCK_FREQUENCIES_VER_V3,
                NVAPI_ALL_CLOCK_FREQUENCIES_VER_V2,
                NVAPI_ALL_CLOCK_FREQUENCIES_VER_V1,
            ] {
                buf.fill(0);
                write_u32_le(&mut buf, 0, ver);
                // SAFETY: `gpu` is valid and `buf` has size `0x1cf8` with `version`
                // initialized to `ver`.
                let status = unsafe { get_clocks(gpu, buf.as_mut_ptr()) };
                if status == NVAPI_OK
                    && let Some(clocks) = parse_all_clock_frequencies(&buf)
                {
                    return Some(clocks);
                }
            }
        }

        let get_clk_status: NvapiGpuStructQueryFn = self
            .resolve(
                NVAPI_ID_GPU_CLOCK_CLIENT_CLK_DOMAINS_GET_STATUS,
                "NvAPI_GPU_ClockClientClkDomainsGetStatus",
            )
            .ok()?;
        let mut buf = [0u8; NVAPI_CLK_DOMAINS_STATUS_SIZE];
        for mask in [0u32, (1 << 0) | (1 << 4)] {
            buf.fill(0);
            write_u32_le(&mut buf, 0, NVAPI_CLK_DOMAINS_STATUS_VER_V3);
            write_u32_le(&mut buf, 4, mask);
            // SAFETY: `gpu` is valid and `buf` has size `0x108` with version `0x30108`.
            let status = unsafe { get_clk_status(gpu, buf.as_mut_ptr()) };
            if status == NVAPI_OK
                && let Some(clocks) = parse_clk_domains_status(&buf)
            {
                return Some(clocks);
            }
        }
        None
    }

    fn gpu_usage_pct(&self, gpu: *mut c_void) -> Option<u32> {
        let get_pstates: NvapiGpuStructQueryFn = self
            .resolve(
                NVAPI_ID_GPU_GET_DYNAMIC_PSTATES_INFO_EX,
                "NvAPI_GPU_GetDynamicPstatesInfoEx",
            )
            .ok()?;
        let mut buf = [0u8; NVAPI_DYNAMIC_PSTATES_INFO_EX_SIZE];
        write_u32_le(&mut buf, 0, NVAPI_DYNAMIC_PSTATES_INFO_EX_VER_V1);
        // SAFETY: `gpu` is valid and `buf` has size `0x4c` with version `0x1004c`.
        let status = unsafe { get_pstates(gpu, buf.as_mut_ptr()) };
        if status == NVAPI_OK {
            parse_dynamic_pstates_usage(&buf)
        } else {
            None
        }
    }

    fn gpu_fans(&self, gpu: *mut c_void) -> Option<Vec<GpuFanReading>> {
        let get_info: NvapiGpuStructQueryFn = self
            .resolve(
                NVAPI_ID_GPU_CLIENT_FAN_COOLERS_GET_INFO,
                "NvAPI_GPU_ClientFanCoolersGetInfo",
            )
            .ok()?;
        let get_status: NvapiGpuStructQueryFn = self
            .resolve(
                NVAPI_ID_GPU_CLIENT_FAN_COOLERS_GET_STATUS,
                "NvAPI_GPU_ClientFanCoolersGetStatus",
            )
            .ok()?;

        let mut info_buf = vec![0u8; NVAPI_FAN_COOLERS_INFO_SIZE];
        write_u32_le(&mut info_buf, 0, NVAPI_FAN_COOLERS_INFO_VER_V1);
        // SAFETY: `gpu` is valid and `info_buf` has size `0x62c` with version `0x1062c`.
        let info_rc = unsafe { get_info(gpu, info_buf.as_mut_ptr()) };
        let ids = if info_rc == NVAPI_OK {
            parse_fan_coolers_info(&info_buf)
        } else {
            Vec::new()
        };

        let mut status_buf = vec![0u8; NVAPI_FAN_COOLERS_STATUS_SIZE];
        write_u32_le(&mut status_buf, 0, NVAPI_FAN_COOLERS_STATUS_VER_V1);
        // SAFETY: `gpu` is valid and `status_buf` has size `0x6a8` with version `0x106a8`.
        let status_rc = unsafe { get_status(gpu, status_buf.as_mut_ptr()) };
        if status_rc != NVAPI_OK {
            return None;
        }
        let statuses = parse_fan_coolers_status(&status_buf, ids.len());
        if statuses.is_empty() && ids.is_empty() {
            return None;
        }

        let control_buf = self
            .resolve::<NvapiGpuStructQueryFn>(
                NVAPI_ID_GPU_CLIENT_FAN_COOLERS_GET_CONTROL,
                "NvAPI_GPU_ClientFanCoolersGetControl",
            )
            .ok()
            .and_then(|get_control| {
                let mut buf = vec![0u8; NVAPI_FAN_COOLERS_CONTROL_SIZE];
                write_u32_le(&mut buf, 0, NVAPI_FAN_COOLERS_CONTROL_VER_V1);
                // SAFETY: `gpu` is valid and `buf` has size `0x5ac` with version `0x105ac`.
                let rc = unsafe { get_control(gpu, buf.as_mut_ptr()) };
                (rc == NVAPI_OK).then_some(buf)
            });

        Some(assemble_fan_readings(
            &ids,
            &statuses,
            control_buf.as_deref(),
        ))
    }

    fn fan_cooler_ids(&self, gpu: *mut c_void) -> HalResult<Vec<u32>> {
        let get_info: NvapiGpuStructQueryFn = self.resolve(
            NVAPI_ID_GPU_CLIENT_FAN_COOLERS_GET_INFO,
            "NvAPI_GPU_ClientFanCoolersGetInfo",
        )?;
        let mut info_buf = vec![0u8; NVAPI_FAN_COOLERS_INFO_SIZE];
        write_u32_le(&mut info_buf, 0, NVAPI_FAN_COOLERS_INFO_VER_V1);
        // SAFETY: `gpu` is valid and `info_buf` has size `0x62c` with version `0x1062c`.
        let status = unsafe { get_info(gpu, info_buf.as_mut_ptr()) };
        if status == NVAPI_OK {
            let ids = parse_fan_coolers_info(&info_buf);
            if !ids.is_empty() {
                return Ok(ids);
            }
        }

        // Fallback to cooler IDs reported by GetStatus if GetInfo returned none.
        if let Ok(get_status) = self.resolve::<NvapiGpuStructQueryFn>(
            NVAPI_ID_GPU_CLIENT_FAN_COOLERS_GET_STATUS,
            "NvAPI_GPU_ClientFanCoolersGetStatus",
        ) {
            let mut status_buf = vec![0u8; NVAPI_FAN_COOLERS_STATUS_SIZE];
            write_u32_le(&mut status_buf, 0, NVAPI_FAN_COOLERS_STATUS_VER_V1);
            // SAFETY: `gpu` is valid and `status_buf` has size `0x6a8` with version `0x106a8`.
            if unsafe { get_status(gpu, status_buf.as_mut_ptr()) } == NVAPI_OK {
                let ids: Vec<u32> = parse_fan_coolers_status(&status_buf, 0)
                    .into_iter()
                    .map(|(id, _, _)| id)
                    .filter(|&id| id != 0)
                    .collect();
                if !ids.is_empty() {
                    return Ok(ids);
                }
            }
        }

        if status != NVAPI_OK {
            return Err(HalError::NvApi {
                code: status,
                context: "NvAPI_GPU_ClientFanCoolersGetInfo failed".to_string(),
            });
        }
        Ok(vec![1, 2])
    }

    fn set_fan_coolers_control(&self, gpu: *mut c_void, buf: &mut [u8], op: &str) -> HalResult<()> {
        let set_control: NvapiGpuStructQueryFn = self.resolve(
            NVAPI_ID_GPU_CLIENT_FAN_COOLERS_SET_CONTROL,
            "NvAPI_GPU_ClientFanCoolersSetControl",
        )?;
        // SAFETY: `gpu` is valid and `buf` is a `0x5ac`-byte `NV_GPU_CLIENT_FAN_COOLERS_CONTROL_V1` buffer.
        let status = unsafe { set_control(gpu, buf.as_mut_ptr()) };
        if status != NVAPI_OK {
            return Err(HalError::NvApi {
                code: status,
                context: format!("NvAPI_GPU_ClientFanCoolersSetControl ({op}) failed"),
            });
        }
        Ok(())
    }

    fn i2c_write_bytes(&self, gpu: *mut c_void, reg: u8, data: &mut [u8]) -> HalResult<()> {
        let write_ex: NvapiI2cWriteExFn =
            self.resolve(NVAPI_ID_I2C_WRITE_EX, "NvAPI_I2CWriteEx")?;
        let mut reg_addr = reg;
        let mut unknown = 1u32;
        let mut info = NvI2cInfoV3 {
            version: NVAPI_I2C_INFO_VER_V3,
            display_mask: 0,
            is_ddc_port: 0,
            i2c_dev_address: NV5000_I2C_ADDR,
            _pad0: [0; 6],
            reg_address: &mut reg_addr,
            reg_size: 1,
            _pad1: 0,
            data: data.as_mut_ptr(),
            cb_size: data.len() as u32,
            i2c_speed: NV5000_I2C_SPEED,
            i2c_speed_khz: NV5000_I2C_SPEED_KHZ,
            port_id: NV5000_I2C_PORT_ID,
            _pad2: [0; 3],
            is_port_id_set: 1,
            _pad3: 0,
        };
        // SAFETY: `gpu` is valid, `info` is `NV_I2C_INFO_V3` (`0x40` bytes, `0x30040`)
        // pointing to valid stack/slice buffers for the duration of the call, and
        // `unknown` points to a valid `u32`.
        let status = unsafe { write_ex(gpu, &mut info, &mut unknown) };
        if status != NVAPI_OK {
            return Err(HalError::NvApi {
                code: status,
                context: format!("NvAPI_I2CWriteEx reg {reg:#04x} failed"),
            });
        }
        Ok(())
    }
}

impl Drop for NvApiSession {
    fn drop(&mut self) {
        if self.initialized
            && let Some(unload) = self.unload
        {
            // SAFETY: `NvAPI_Initialize` succeeded earlier and `unload` is
            // called at most once before `_lib` is dropped.
            let _ = unsafe { unload() };
        }
    }
}

struct NvmlSession {
    _lib: WinLibrary,
    device: *mut c_void,
    shutdown: Option<NvmlShutdownFn>,
    get_name: Option<NvmlDeviceGetNameFn>,
    get_temp: Option<NvmlDeviceGetTemperatureFn>,
    get_clock: Option<NvmlDeviceGetClockInfoFn>,
    get_util: Option<NvmlDeviceGetUtilizationRatesFn>,
    get_fan: Option<NvmlDeviceGetFanSpeedFn>,
    get_power: Option<NvmlDeviceGetPowerUsageFn>,
    get_memory: Option<NvmlDeviceGetMemoryInfoFn>,
}

impl NvmlSession {
    fn open() -> HalResult<Self> {
        let lib = load_system_dll(r"C:\Windows\System32\nvml.dll", "nvml.dll")?;

        // SAFETY: `nvmlInit_v2` is the standard NVML initialization entry point.
        let init: NvmlInitV2Fn = unsafe { lib.get::<NvmlInitV2Fn>(b"nvmlInit_v2\0")? };
        // SAFETY: `nvmlInit_v2` takes no parameters and initializes NVML.
        let rc = unsafe { init() };
        if rc != NVML_SUCCESS {
            return Err(HalError::Other(format!("nvmlInit_v2 failed ({rc})")));
        }

        // SAFETY: `nvmlShutdown` is the matching cleanup symbol in `nvml.dll`.
        let shutdown = unsafe { lib.get::<NvmlShutdownFn>(b"nvmlShutdown\0").ok() };

        // SAFETY: `nvmlDeviceGetHandleByIndex_v2` matches the NVML C ABI.
        let get_handle = unsafe {
            lib.get::<NvmlDeviceGetHandleByIndexV2Fn>(b"nvmlDeviceGetHandleByIndex_v2\0")
                .inspect_err(|_| {
                    if let Some(s) = shutdown {
                        let _ = s();
                    }
                })?
        };

        let mut device = std::ptr::null_mut();
        // SAFETY: `device` points to a valid `*mut c_void` out-parameter.
        let rc = unsafe { get_handle(0, &mut device) };
        if rc != NVML_SUCCESS || device.is_null() {
            if let Some(s) = shutdown {
                // SAFETY: `nvmlInit_v2` succeeded above.
                let _ = unsafe { s() };
            }
            return Err(HalError::Unsupported(format!(
                "nvmlDeviceGetHandleByIndex_v2(0) failed ({rc})"
            )));
        }

        // SAFETY: Symbol lookups match the documented `nvml.dll` C signatures.
        let (get_name, get_temp, get_clock, get_util, get_fan, get_power, get_memory) = unsafe {
            (
                lib.get::<NvmlDeviceGetNameFn>(b"nvmlDeviceGetName\0").ok(),
                lib.get::<NvmlDeviceGetTemperatureFn>(b"nvmlDeviceGetTemperature\0").ok(),
                lib.get::<NvmlDeviceGetClockInfoFn>(b"nvmlDeviceGetClockInfo\0").ok(),
                lib.get::<NvmlDeviceGetUtilizationRatesFn>(b"nvmlDeviceGetUtilizationRates\0").ok(),
                lib.get::<NvmlDeviceGetFanSpeedFn>(b"nvmlDeviceGetFanSpeed\0").ok(),
                lib.get::<NvmlDeviceGetPowerUsageFn>(b"nvmlDeviceGetPowerUsage\0").ok(),
                lib.get::<NvmlDeviceGetMemoryInfoFn>(b"nvmlDeviceGetMemoryInfo\0").ok(),
            )
        };

        Ok(Self {
            _lib: lib,
            device,
            shutdown,
            get_name,
            get_temp,
            get_clock,
            get_util,
            get_fan,
            get_power,
            get_memory,
        })
    }

    fn name(&self) -> Option<String> {
        let f = self.get_name?;
        let mut buf = [0 as c_char; 96];
        // SAFETY: `self.device` is valid and `buf` has 96 bytes.
        let rc = unsafe { f(self.device, buf.as_mut_ptr(), buf.len() as u32) };
        if rc != NVML_SUCCESS {
            return None;
        }
        let bytes: Vec<u8> = buf.iter().map(|&c| c as u8).collect();
        let s = parse_c_string(&bytes);
        if s.is_empty() { None } else { Some(s) }
    }

    fn temp_c(&self) -> Option<i32> {
        let f = self.get_temp?;
        let mut temp = 0u32;
        // SAFETY: `self.device` is valid and `temp` is a valid out-parameter.
        let rc = unsafe { f(self.device, NVML_TEMPERATURE_GPU, &mut temp) };
        (rc == NVML_SUCCESS).then_some(temp as i32)
    }

    fn clock_mhz(&self, clock_type: u32) -> Option<u32> {
        let f = self.get_clock?;
        let mut mhz = 0u32;
        // SAFETY: `self.device` is valid and `mhz` is a valid out-parameter.
        let rc = unsafe { f(self.device, clock_type, &mut mhz) };
        (rc == NVML_SUCCESS).then_some(mhz)
    }

    fn usage_pct(&self) -> Option<u32> {
        let f = self.get_util?;
        let mut util = NvmlUtilization::default();
        // SAFETY: `self.device` is valid and `util` is a valid `#[repr(C)]` struct.
        let rc = unsafe { f(self.device, &mut util) };
        (rc == NVML_SUCCESS).then_some(util.gpu.min(100))
    }

    fn fan_duty_pct(&self) -> Option<u32> {
        let f = self.get_fan?;
        let mut pct = 0u32;
        // SAFETY: `self.device` is valid and `pct` is a valid out-parameter.
        let rc = unsafe { f(self.device, &mut pct) };
        (rc == NVML_SUCCESS).then_some(pct.min(100))
    }

    fn power_watts(&self) -> Option<f32> {
        let f = self.get_power?;
        let mut power_mw = 0u32;
        // SAFETY: `self.device` is valid and `power_mw` is a valid out-parameter.
        let rc = unsafe { f(self.device, &mut power_mw) };
        (rc == NVML_SUCCESS).then_some((power_mw as f32 / 100.0).round() / 10.0)
    }

    fn vram_mb(&self) -> Option<(u32, u32)> {
        let f = self.get_memory?;
        let mut mem = NvmlMemory::default();
        // SAFETY: `self.device` is valid and `mem` is a valid `#[repr(C)]` struct.
        let rc = unsafe { f(self.device, &mut mem) };
        if rc != NVML_SUCCESS || mem.total == 0 {
            return None;
        }
        Some((
            (mem.used / (1024 * 1024)) as u32,
            (mem.total / (1024 * 1024)) as u32,
        ))
    }
}

impl Drop for NvmlSession {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown {
            // SAFETY: `nvmlInit_v2` succeeded during `NvmlSession::open`.
            let _ = unsafe { shutdown() };
        }
    }
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

fn collect_gpu_telemetry(
    nvapi: Option<(&NvApiSession, *mut c_void)>,
    nvml: Option<&NvmlSession>,
) -> HalResult<GpuTelemetry> {
    let mut name: Option<String> = None;
    let mut clocks: Option<(u32, u32)> = None;
    let mut temp_c: Option<i32> = None;
    let mut usage_pct: Option<u32> = None;
    let mut fans: Option<Vec<GpuFanReading>> = None;
    let mut power_watts: Option<f32> = None;
    let mut vram_used_mb: Option<u32> = None;
    let mut vram_total_mb: Option<u32> = None;
    let used_nvapi = nvapi.is_some();
    let used_nvml = nvml.is_some();

    if let Some((nvapi, gpu)) = nvapi {
        name = nvapi.gpu_name(gpu);
        clocks = nvapi.gpu_clocks_mhz(gpu);
        temp_c = nvapi.gpu_temp_c(gpu);
        usage_pct = nvapi.gpu_usage_pct(gpu);
        fans = nvapi.gpu_fans(gpu);
    }

    if let Some(nvml) = nvml {
        if name.is_none() {
            name = nvml.name();
        }
        if clocks.is_none() {
            let core = nvml.clock_mhz(NVML_CLOCK_GRAPHICS);
            let mem = nvml.clock_mhz(NVML_CLOCK_MEM);
            if core.is_some() || mem.is_some() {
                clocks = Some((core.unwrap_or(0), mem.unwrap_or(0)));
            }
        }
        if temp_c.is_none() {
            temp_c = nvml.temp_c();
        }
        if usage_pct.is_none() {
            usage_pct = nvml.usage_pct();
        }
        if fans.is_none()
            && let Some(duty_pct) = nvml.fan_duty_pct()
        {
            fans = Some(vec![GpuFanReading {
                id: 0,
                rpm: 0,
                duty_pct,
                zero_frozr_enabled: None,
            }]);
        }
        power_watts = nvml.power_watts();
        if let Some((used, total)) = nvml.vram_mb() {
            vram_used_mb = Some(used);
            vram_total_mb = Some(total);
        }
    }

    if !used_nvapi && !used_nvml {
        return Err(HalError::LibraryNotFound(
            "Neither nvapi64.dll nor nvml.dll could be initialized".to_string(),
        ));
    }

    let backend = match (used_nvapi, used_nvml) {
        (true, false) => "nvapi",
        (false, true) => "nvml",
        (true, true) => "nvapi+nvml",
        (false, false) => "none",
    }
    .to_string();

    let (core_clock_mhz, mem_clock_mhz) = clocks.unwrap_or((0, 0));

    Ok(GpuTelemetry {
        name: name.unwrap_or_else(|| "NVIDIA GPU".to_string()),
        core_clock_mhz,
        mem_clock_mhz,
        temp_c: temp_c.unwrap_or(0),
        usage_pct: usage_pct.unwrap_or(0),
        fans: fans.unwrap_or_default(),
        backend,
        power_watts,
        vram_used_mb,
        vram_total_mb,
    })
}

/// Persistent GPU telemetry monitor reusing `nvapi64.dll` and `nvml.dll` handles across ticks.
pub struct GpuMonitor {
    nvapi: Option<(NvApiSession, *mut c_void)>,
    nvml: Option<NvmlSession>,
    probed: bool,
}

// SAFETY: `GpuMonitor` owns its NVAPI/NVML handles and is accessed exclusively via `&mut self`.
unsafe impl Send for GpuMonitor {}

impl Default for GpuMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuMonitor {
    /// Creates a lazily initialized persistent GPU monitor.
    pub fn new() -> Self {
        Self {
            nvapi: None,
            nvml: None,
            probed: false,
        }
    }

    fn ensure_sessions(&mut self) {
        if !self.probed {
            self.probed = true;
            if let Ok(session) = NvApiSession::open()
                && let Ok(gpu) = session.first_physical_gpu()
            {
                self.nvapi = Some((session, gpu));
            }
            self.nvml = NvmlSession::open().ok();
        }
    }

    /// Reads GPU telemetry using persistent NVAPI + NVML sessions without reloading DLLs.
    pub fn read_telemetry(&mut self) -> HalResult<GpuTelemetry> {
        self.ensure_sessions();
        let nvapi_ref = self.nvapi.as_ref().map(|(s, g)| (s, *g));
        let nvml_ref = self.nvml.as_ref();
        collect_gpu_telemetry(nvapi_ref, nvml_ref)
    }
}

/// Reads telemetry for the primary NVIDIA GPU using `nvapi64.dll` with `nvml.dll`
/// for power/VRAM and automatic fallback for any unavailable metric.
pub fn read_gpu_telemetry() -> HalResult<GpuTelemetry> {
    let nvapi_pair = NvApiSession::open()
        .ok()
        .and_then(|s| s.first_physical_gpu().ok().map(|g| (s, g)));
    let nvml = NvmlSession::open().ok();
    collect_gpu_telemetry(
        nvapi_pair.as_ref().map(|(s, g)| (s, *g)),
        nvml.as_ref(),
    )
}

/// Restores VBIOS automatic fan control / Zero Frozr on the primary NVIDIA GPU.
pub fn set_gpu_zero_frozr_auto() -> HalResult<()> {
    let nvapi = NvApiSession::open()?;
    let gpu = nvapi.first_physical_gpu()?;
    let ids = nvapi.fan_cooler_ids(gpu)?;
    if ids.is_empty() {
        return Err(HalError::Unsupported(
            "No GPU fan coolers reported by GetInfo".to_string(),
        ));
    }
    let mut buf = build_fan_zero_frozr_auto_buf(ids.len() as u32);
    nvapi.set_fan_coolers_control(gpu, &mut buf, "Zero Frozr auto")
}

/// Sets a manual fan duty percentage (`0..=100`) for a specific `cooler_id`.
pub fn set_gpu_fan_duty(cooler_id: u32, duty_pct: u8) -> HalResult<()> {
    let nvapi = NvApiSession::open()?;
    let gpu = nvapi.first_physical_gpu()?;
    let mut buf = build_fan_duty_buf(&[(cooler_id, duty_pct)]);
    nvapi.set_fan_coolers_control(gpu, &mut buf, "manual duty")
}

/// Sets a uniform manual fan duty percentage (`0..=100`) across all discovered GPU fan coolers.
pub fn set_gpu_all_fans_duty(duty_pct: u8) -> HalResult<()> {
    let nvapi = NvApiSession::open()?;
    let gpu = nvapi.first_physical_gpu()?;
    let ids = nvapi.fan_cooler_ids(gpu)?;
    let duty = duty_pct.min(100);
    let pairs: Vec<(u32, u8)> = ids.into_iter().map(|id| (id, duty)).collect();
    let mut buf = build_fan_duty_buf(&pairs);
    nvapi.set_fan_coolers_control(gpu, &mut buf, "manual duty all")
}

/// Enables Cooler Boost (100% on all fans) or restores VBIOS Zero Frozr auto.
pub fn set_gpu_cooler_boost(enable: bool) -> HalResult<()> {
    if !enable {
        return set_gpu_zero_frozr_auto();
    }
    let nvapi = NvApiSession::open()?;
    let gpu = nvapi.first_physical_gpu()?;
    let ids = nvapi.fan_cooler_ids(gpu)?;
    if ids.is_empty() {
        return Err(HalError::Unsupported(
            "No GPU fan coolers reported by GetInfo".to_string(),
        ));
    }
    let pairs: Vec<(u32, u8)> = ids.into_iter().map(|id| (id, 100)).collect();
    let mut buf = build_fan_duty_buf(&pairs);
    nvapi.set_fan_coolers_control(gpu, &mut buf, "Cooler Boost")
}

/// Builds the exact per-style NV5000 I2C register write sequence matching `CControl.cs!NV5000_Preview`.
pub(crate) fn build_nv5000_writes(
    style: GpuRgbStyle,
    rgb1: [u8; 3],
    rgb2: [u8; 3],
    rgb3: [u8; 3],
    brightness_1_5: u8,
    speed_1_3: u8,
    color_mode: u8,
) -> Vec<(u8, Vec<u8>)> {
    let mut writes = Vec::with_capacity(9);
    writes.push((0x06, vec![0x01]));

    if style == GpuRgbStyle::Off {
        writes.push((0x22, vec![GpuRgbStyle::Off as u8]));
        writes.push((0x3F, vec![0x00]));
        return writes;
    }

    let bgr1 = rgb_to_bgr(rgb1).to_vec();
    let bgr2 = rgb_to_bgr(rgb2).to_vec();
    let bgr3 = rgb_to_bgr(rgb3).to_vec();
    let bright = encode_nv5000_brightness(brightness_1_5);
    let speed = encode_nv5000_speed(speed_1_3);

    match style {
        GpuRgbStyle::Off => unreachable!(),
        GpuRgbStyle::Steady => {
            writes.push((0x27, bgr1));
            writes.push((0x36, vec![bright]));
            writes.push((0x22, vec![style as u8]));
        }
        GpuRgbStyle::Breath => {
            writes.push((0x27, bgr1));
            writes.push((0x28, bgr2));
            writes.push((0x36, vec![bright]));
            writes.push((0x38, vec![speed]));
            writes.push((0x22, vec![style as u8]));
        }
        GpuRgbStyle::Flashing
        | GpuRgbStyle::DoubleFlashing
        | GpuRgbStyle::Flowing
        | GpuRgbStyle::FlowingRgb
        | GpuRgbStyle::Meteor
        | GpuRgbStyle::Marquee => {
            writes.push((0x27, bgr1));
            writes.push((0x36, vec![bright]));
            writes.push((0x38, vec![speed]));
            writes.push((0x22, vec![style as u8]));
        }
        GpuRgbStyle::Lightning => {
            writes.push((0x36, vec![bright]));
            writes.push((0x38, vec![speed]));
            writes.push((0x22, vec![style as u8]));
        }
        GpuRgbStyle::ColorCycle => {
            writes.push((0x46, vec![color_mode]));
            if color_mode != 0 {
                writes.push((0x27, bgr1));
                writes.push((0x28, bgr2));
                writes.push((0x29, bgr3));
            }
            writes.push((0x36, vec![bright]));
            writes.push((0x38, vec![speed]));
            writes.push((0x22, vec![style as u8]));
        }
        GpuRgbStyle::Wave => {
            writes.push((0x46, vec![color_mode]));
            if color_mode != 0 {
                writes.push((0x29, bgr1));
                writes.push((0x27, bgr2));
                writes.push((0x28, bgr3));
            }
            writes.push((0x36, vec![bright]));
            writes.push((0x38, vec![speed]));
            writes.push((0x22, vec![style as u8]));
        }
        GpuRgbStyle::Default => {
            writes.push((0x22, vec![style as u8]));
        }
    }

    writes.push((0x3F, vec![0x00]));
    writes
}

/// Applies an NV5000 Mystic Light RGB effect over NVAPI I2C (`0xD0`).
pub fn apply_gpu_rgb_nv5000(
    style: GpuRgbStyle,
    rgb1: [u8; 3],
    rgb2: [u8; 3],
    rgb3: [u8; 3],
    brightness_1_5: u8,
    speed_1_3: u8,
    color_mode: u8,
) -> HalResult<()> {
    let _guard = GPU_I2C_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let nvapi = NvApiSession::open()?;
    let gpu = nvapi.first_physical_gpu()?;

    for (reg, mut data) in build_nv5000_writes(
        style,
        rgb1,
        rgb2,
        rgb3,
        brightness_1_5,
        speed_1_3,
        color_mode,
    ) {
        nvapi.i2c_write_bytes(gpu, reg, &mut data)?;
        let delay_ms = if reg == 0x22 { 10 } else { 5 };
        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers & pure byte-level parsers
// ---------------------------------------------------------------------------

fn load_system_dll(abs_path: &str, fallback_name: &str) -> HalResult<WinLibrary> {
    if Path::new(abs_path).exists()
        && let Ok(lib) = WinLibrary::open(abs_path)
    {
        return Ok(lib);
    }
    WinLibrary::open(fallback_name)
}

fn read_u32_le(buf: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_i32_le(buf: &[u8], offset: usize) -> Option<i32> {
    let bytes: [u8; 4] = buf.get(offset..offset + 4)?.try_into().ok()?;
    Some(i32::from_le_bytes(bytes))
}

fn write_u32_le(buf: &mut [u8], offset: usize, val: u32) {
    if let Some(dst) = buf.get_mut(offset..offset + 4) {
        dst.copy_from_slice(&val.to_le_bytes());
    }
}

pub(crate) fn build_fan_zero_frozr_auto_buf(fan_count: u32) -> Vec<u8> {
    let mut buf = vec![0u8; NVAPI_FAN_COOLERS_CONTROL_SIZE];
    write_u32_le(&mut buf, 0x00, NVAPI_FAN_COOLERS_CONTROL_VER_V1);
    let flags = read_u32_le(&buf, 0x04).unwrap_or(0) | 1;
    write_u32_le(&mut buf, 0x04, flags);
    write_u32_le(&mut buf, 0x08, fan_count);
    buf
}

pub(crate) fn build_fan_duty_buf(entries: &[(u32, u8)]) -> Vec<u8> {
    let mut buf = vec![0u8; NVAPI_FAN_COOLERS_CONTROL_SIZE];
    write_u32_le(&mut buf, 0x00, NVAPI_FAN_COOLERS_CONTROL_VER_V1);
    let max_entries =
        (NVAPI_FAN_COOLERS_CONTROL_SIZE - FAN_CONTROL_ENTRIES_OFFSET) / FAN_CONTROL_ENTRY_STRIDE;
    let count = entries.len().min(max_entries);
    write_u32_le(&mut buf, 0x08, count as u32);
    for (i, &(cooler_id, pct)) in entries.iter().take(count).enumerate() {
        let base = FAN_CONTROL_ENTRIES_OFFSET + i * FAN_CONTROL_ENTRY_STRIDE;
        write_u32_le(&mut buf, base, cooler_id);
        write_u32_le(&mut buf, base + 0x04, pct.min(100) as u32);
        write_u32_le(&mut buf, base + 0x08, u32::from(pct > 0));
    }
    buf
}

#[inline]
pub(crate) fn rgb_to_bgr(rgb: [u8; 3]) -> [u8; 3] {
    [rgb[2], rgb[1], rgb[0]]
}

#[inline]
pub(crate) fn encode_nv5000_brightness(brightness_1_5: u8) -> u8 {
    brightness_1_5.clamp(1, 5) * 20
}

#[inline]
pub(crate) fn encode_nv5000_speed(speed_1_3: u8) -> u8 {
    if (2..=3).contains(&speed_1_3) {
        4 - speed_1_3
    } else {
        4
    }
}

fn parse_c_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).trim().to_string()
}

/// Parses `NV_GPU_THERMAL_SETTINGS_V2` (`0x20044`, 68 bytes) and returns GPU core
/// temperature in °C.
pub(crate) fn parse_thermal_temp_c(buf: &[u8]) -> Option<i32> {
    if buf.len() < NVAPI_THERMAL_SETTINGS_SIZE {
        return None;
    }
    let count = (read_u32_le(buf, 0x04)? as usize).min(3);
    if count == 0 {
        return None;
    }
    let mut fallback = None;
    for i in 0..count {
        let sensor_base = 0x08 + i * 0x14;
        let current_temp = read_i32_le(buf, sensor_base + 0x0c)?;
        let target = read_i32_le(buf, sensor_base + 0x10)?;
        if target == NVAPI_THERMAL_TARGET_GPU {
            return Some(current_temp);
        }
        if fallback.is_none() {
            fallback = Some(current_temp);
        }
    }
    fallback
}

/// Parses `NV_GPU_CLOCK_FREQUENCIES` (`0x31cf8` / `0x21cf8` / `0x11cf8`) for
/// domain 0 (Graphics) and domain 4 (Memory) in MHz.
pub(crate) fn parse_all_clock_frequencies(buf: &[u8]) -> Option<(u32, u32)> {
    let gfx_flags = read_u32_le(buf, 0x08)?;
    let gfx_khz = read_u32_le(buf, 0x0c)?;
    let mem_flags = read_u32_le(buf, 0x28)?;
    let mem_khz = read_u32_le(buf, 0x2c)?;

    let gfx_present = (gfx_flags & 1) != 0;
    let mem_present = (mem_flags & 1) != 0;
    if !gfx_present && !mem_present {
        return None;
    }

    let core_mhz = if gfx_present { gfx_khz / 1000 } else { 0 };
    let mem_mhz = if mem_present { mem_khz / 1000 } else { 0 };
    if core_mhz == 0 && mem_mhz == 0 {
        return None;
    }
    Some((core_mhz, mem_mhz))
}

/// Parses `NV_GPU_CLOCK_CLIENT_CLK_DOMAINS_STATUS_V3` (`0x30108`, `0x108` bytes)
/// for domain 0 (Graphics) and domain 4 (Memory) in MHz.
pub(crate) fn parse_clk_domains_status(buf: &[u8]) -> Option<(u32, u32)> {
    if buf.len() < NVAPI_CLK_DOMAINS_STATUS_SIZE {
        return None;
    }
    let core_mhz = read_u32_le(buf, 0x0c)? / 1000;
    let mem_mhz = read_u32_le(buf, 0x2c)? / 1000;
    if core_mhz == 0 && mem_mhz == 0 {
        return None;
    }
    Some((core_mhz, mem_mhz))
}

/// Parses `NV_GPU_DYNAMIC_PSTATES_INFO_EX` (`0x1004c`, 76 bytes) for GPU usage %.
pub(crate) fn parse_dynamic_pstates_usage(buf: &[u8]) -> Option<u32> {
    if buf.len() < NVAPI_DYNAMIC_PSTATES_INFO_EX_SIZE {
        return None;
    }
    let flags = read_u32_le(buf, 0x08)?;
    if (flags & 1) == 0 {
        return None;
    }
    let pct = read_u32_le(buf, 0x0c)?;
    Some(pct.min(100))
}

/// Parses `NvAPI_GPU_ClientFanCoolersGetInfo` (`0x1062c`) cooler IDs.
pub(crate) fn parse_fan_coolers_info(buf: &[u8]) -> Vec<u32> {
    let Some(count) = read_u32_le(buf, FAN_INFO_COUNT_OFFSET) else {
        return Vec::new();
    };
    let max_entries = buf.len().saturating_sub(FAN_INFO_ENTRIES_OFFSET) / FAN_INFO_ENTRY_STRIDE;
    let n = (count as usize).min(max_entries);
    let mut ids = Vec::with_capacity(n);
    for i in 0..n {
        if let Some(id) = read_u32_le(buf, FAN_INFO_ENTRIES_OFFSET + i * FAN_INFO_ENTRY_STRIDE)
            && id != 0
        {
            ids.push(id);
        }
    }
    ids
}

/// Parses `NvAPI_GPU_ClientFanCoolersGetStatus` (`0x106a8`) `(id, duty_pct, rpm)` tuples.
pub(crate) fn parse_fan_coolers_status(buf: &[u8], count_hint: usize) -> Vec<(u32, u32, u32)> {
    let count = read_u32_le(buf, FAN_STATUS_COUNT_OFFSET).unwrap_or(0) as usize;
    let n = if count > 0 { count } else { count_hint };
    let max_entries = buf.len().saturating_sub(FAN_STATUS_ENTRIES_OFFSET) / FAN_STATUS_ENTRY_STRIDE;
    let n = n.min(max_entries);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let base = FAN_STATUS_ENTRIES_OFFSET + i * FAN_STATUS_ENTRY_STRIDE;
        if let (Some(cooler_id), Some(rpm)) = (read_u32_le(buf, base), read_u32_le(buf, base + 4)) {
            let duty_pct = read_u32_le(buf, base + 0x10)
                .filter(|&v| v <= 100)
                .unwrap_or(0);
            out.push((cooler_id, duty_pct, rpm));
        }
    }
    out
}

/// Parses `NvAPI_GPU_ClientFanCoolersGetControl` (`0x105ac`) Zero Frozr / Auto state
/// (`~flags & 1`).
pub(crate) fn parse_fan_coolers_control_zero_frozr(buf: &[u8], fan_idx: usize) -> Option<bool> {
    let offset = FAN_CONTROL_FLAGS_BASE_OFFSET + fan_idx * FAN_CONTROL_ENTRY_STRIDE;
    let flags = read_u32_le(buf, offset)?;
    Some((!flags & 1) != 0)
}

fn assemble_fan_readings(
    ids: &[u32],
    statuses: &[(u32, u32, u32)],
    control_buf: Option<&[u8]>,
) -> Vec<GpuFanReading> {
    let n = ids.len().max(statuses.len());
    let mut fans = Vec::with_capacity(n);
    for i in 0..n {
        let (status_id, duty_pct, rpm) = statuses.get(i).copied().unwrap_or((0, 0, 0));
        let id = if status_id > 0 {
            status_id
        } else {
            ids.get(i).copied().filter(|&v| v > 0).unwrap_or((i + 1) as u32)
        };
        let zero_frozr_enabled =
            control_buf.and_then(|buf| parse_fan_coolers_control_zero_frozr(buf, i));
        fans.push(GpuFanReading {
            id,
            rpm,
            duty_pct,
            zero_frozr_enabled,
        });
    }
    fans
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvapi_version_and_size_constants_match_spec() {
        assert_eq!(NVAPI_THERMAL_SETTINGS_VER_V2, 0x2_0044);
        assert_eq!(NVAPI_THERMAL_SETTINGS_SIZE, 68);
        assert_eq!(NVAPI_DYNAMIC_PSTATES_INFO_EX_VER_V1, 0x1_004c);
        assert_eq!(NVAPI_DYNAMIC_PSTATES_INFO_EX_SIZE, 76);
        assert_eq!(NVAPI_FAN_COOLERS_INFO_VER_V1, 0x1_062c);
        assert_eq!(NVAPI_FAN_COOLERS_INFO_SIZE, 0x62c);
        assert_eq!(NVAPI_FAN_COOLERS_STATUS_VER_V1, 0x1_06a8);
        assert_eq!(NVAPI_FAN_COOLERS_STATUS_SIZE, 0x6a8);
        assert_eq!(NVAPI_FAN_COOLERS_CONTROL_VER_V1, 0x1_05ac);
        assert_eq!(NVAPI_FAN_COOLERS_CONTROL_SIZE, 0x5ac);
        assert_eq!(NVAPI_ALL_CLOCK_FREQUENCIES_VER_V3, 0x3_0108);
        assert_eq!(NVAPI_ALL_CLOCK_FREQUENCIES_SIZE, 0x108);
        assert_eq!(NVAPI_CLK_DOMAINS_STATUS_VER_V3, 0x3_0108);
    }

    #[test]
    fn nvml_utilization_layout_is_8_bytes() {
        assert_eq!(std::mem::size_of::<NvmlUtilization>(), 8);
        assert_eq!(std::mem::size_of::<NvmlMemory>(), 24);
    }

    #[test]
    fn parse_thermal_prefers_gpu_target() {
        let mut buf = [0u8; NVAPI_THERMAL_SETTINGS_SIZE];
        write_u32_le(&mut buf, 0x00, NVAPI_THERMAL_SETTINGS_VER_V2);
        write_u32_le(&mut buf, 0x04, 2);
        // Sensor 0: non-GPU target (2), temp 40
        write_u32_le(&mut buf, 0x08 + 0x0c, 40);
        write_u32_le(&mut buf, 0x08 + 0x10, 2);
        // Sensor 1: GPU target (1), temp 63
        write_u32_le(&mut buf, 0x08 + 0x14 + 0x0c, 63);
        write_u32_le(&mut buf, 0x08 + 0x14 + 0x10, 1);

        assert_eq!(parse_thermal_temp_c(&buf), Some(63));
    }

    #[test]
    fn parse_all_clocks_reads_core_and_memory_mhz() {
        let mut buf = vec![0u8; NVAPI_ALL_CLOCK_FREQUENCIES_SIZE];
        write_u32_le(&mut buf, 0x00, NVAPI_ALL_CLOCK_FREQUENCIES_VER_V3);
        // Domain 0 (Graphics): present, 1_890_000 kHz -> 1890 MHz
        write_u32_le(&mut buf, 0x08, 1);
        write_u32_le(&mut buf, 0x0c, 1_890_000);
        // Domain 4 (Memory): present, 9_501_000 kHz -> 9501 MHz
        write_u32_le(&mut buf, 0x28, 1);
        write_u32_le(&mut buf, 0x2c, 9_501_000);

        assert_eq!(parse_all_clock_frequencies(&buf), Some((1890, 9501)));
    }

    #[test]
    fn parse_clk_domains_status_reads_mhz() {
        let mut buf = [0u8; NVAPI_CLK_DOMAINS_STATUS_SIZE];
        write_u32_le(&mut buf, 0x00, NVAPI_CLK_DOMAINS_STATUS_VER_V3);
        write_u32_le(&mut buf, 0x0c, 1_710_000);
        write_u32_le(&mut buf, 0x2c, 9_500_000);

        assert_eq!(parse_clk_domains_status(&buf), Some((1710, 9500)));
    }

    #[test]
    fn parse_dynamic_pstates_reads_gpu_usage() {
        let mut buf = [0u8; NVAPI_DYNAMIC_PSTATES_INFO_EX_SIZE];
        write_u32_le(&mut buf, 0x00, NVAPI_DYNAMIC_PSTATES_INFO_EX_VER_V1);
        write_u32_le(&mut buf, 0x08, 1); // bIsPresent
        write_u32_le(&mut buf, 0x0c, 78);

        assert_eq!(parse_dynamic_pstates_usage(&buf), Some(78));
    }

    #[test]
    fn parse_fan_info_status_and_control_buffers() {
        let mut info = vec![0u8; NVAPI_FAN_COOLERS_INFO_SIZE];
        write_u32_le(&mut info, FAN_INFO_COUNT_OFFSET, 2);
        write_u32_le(&mut info, FAN_INFO_ENTRIES_OFFSET, 1);
        write_u32_le(&mut info, FAN_INFO_ENTRIES_OFFSET + FAN_INFO_ENTRY_STRIDE, 2);
        let ids = parse_fan_coolers_info(&info);
        assert_eq!(ids, vec![1, 2]);

        let mut status = vec![0u8; NVAPI_FAN_COOLERS_STATUS_SIZE];
        write_u32_le(&mut status, FAN_STATUS_COUNT_OFFSET, 2);
        write_u32_le(&mut status, FAN_STATUS_ENTRIES_OFFSET, 1);
        write_u32_le(&mut status, FAN_STATUS_ENTRIES_OFFSET + 4, 1450);
        write_u32_le(&mut status, FAN_STATUS_ENTRIES_OFFSET + 0x10, 45);
        write_u32_le(
            &mut status,
            FAN_STATUS_ENTRIES_OFFSET + FAN_STATUS_ENTRY_STRIDE,
            2,
        );
        write_u32_le(
            &mut status,
            FAN_STATUS_ENTRIES_OFFSET + FAN_STATUS_ENTRY_STRIDE + 4,
            0,
        );
        let statuses = parse_fan_coolers_status(&status, ids.len());
        assert_eq!(statuses, vec![(1, 45, 1450), (2, 0, 0)]);

        let mut control = vec![0u8; NVAPI_FAN_COOLERS_CONTROL_SIZE];
        // Fan 0: flags = 1 (manual -> zero_frozr_enabled = false)
        write_u32_le(&mut control, FAN_CONTROL_FLAGS_BASE_OFFSET, 1);
        // Fan 1: flags = 0 (auto -> zero_frozr_enabled = true)
        write_u32_le(
            &mut control,
            FAN_CONTROL_FLAGS_BASE_OFFSET + FAN_CONTROL_ENTRY_STRIDE,
            0,
        );

        let fans = assemble_fan_readings(&ids, &statuses, Some(&control));
        assert_eq!(
            fans,
            vec![
                GpuFanReading {
                    id: 1,
                    rpm: 1450,
                    duty_pct: 45,
                    zero_frozr_enabled: Some(false),
                },
                GpuFanReading {
                    id: 2,
                    rpm: 0,
                    duty_pct: 0,
                    zero_frozr_enabled: Some(true),
                },
            ]
        );
    }

    #[test]
    fn nv_i2c_info_v3_layout_matches_spec() {
        assert_eq!(NVAPI_I2C_INFO_VER_V3, 0x3_0040);
        assert_eq!(NVAPI_I2C_INFO_SIZE, 0x40);
        assert_eq!(std::mem::size_of::<NvI2cInfoV3>(), 0x40);
        assert_eq!(std::mem::offset_of!(NvI2cInfoV3, is_ddc_port), 0x08);
        assert_eq!(std::mem::offset_of!(NvI2cInfoV3, i2c_dev_address), 0x09);
        assert_eq!(std::mem::offset_of!(NvI2cInfoV3, reg_address), 0x10);
        assert_eq!(std::mem::offset_of!(NvI2cInfoV3, reg_size), 0x18);
        assert_eq!(std::mem::offset_of!(NvI2cInfoV3, data), 0x20);
        assert_eq!(std::mem::offset_of!(NvI2cInfoV3, cb_size), 0x28);
        assert_eq!(std::mem::offset_of!(NvI2cInfoV3, i2c_speed), 0x2c);
        assert_eq!(std::mem::offset_of!(NvI2cInfoV3, i2c_speed_khz), 0x30);
        assert_eq!(std::mem::offset_of!(NvI2cInfoV3, port_id), 0x34);
        assert_eq!(std::mem::offset_of!(NvI2cInfoV3, is_port_id_set), 0x38);
        assert_eq!(NV5000_I2C_PORT_ID, 1);
        assert_eq!(NV5000_I2C_SPEED_KHZ, 6);
    }

    #[test]
    fn nv5000_bgr_brightness_and_speed_encoding() {
        assert_eq!(rgb_to_bgr([0xAA, 0xBB, 0xCC]), [0xCC, 0xBB, 0xAA]);
        assert_eq!(encode_nv5000_brightness(0), 20);
        assert_eq!(encode_nv5000_brightness(1), 20);
        assert_eq!(encode_nv5000_brightness(3), 60);
        assert_eq!(encode_nv5000_brightness(5), 100);
        assert_eq!(encode_nv5000_brightness(9), 100);
        assert_eq!(encode_nv5000_speed(0), 4);
        assert_eq!(encode_nv5000_speed(1), 4);
        assert_eq!(encode_nv5000_speed(2), 2);
        assert_eq!(encode_nv5000_speed(3), 1);
        assert_eq!(encode_nv5000_speed(7), 4);
    }

    #[test]
    fn fan_control_buffers_match_nvapi_offsets() {
        let auto_buf = build_fan_zero_frozr_auto_buf(3);
        assert_eq!(read_u32_le(&auto_buf, 0x00), Some(NVAPI_FAN_COOLERS_CONTROL_VER_V1));
        assert_eq!(read_u32_le(&auto_buf, 0x04), Some(1));
        assert_eq!(read_u32_le(&auto_buf, 0x08), Some(3));

        let duty_buf = build_fan_duty_buf(&[(2, 120)]);
        assert_eq!(read_u32_le(&duty_buf, 0x00), Some(NVAPI_FAN_COOLERS_CONTROL_VER_V1));
        assert_eq!(read_u32_le(&duty_buf, 0x08), Some(1));
        assert_eq!(read_u32_le(&duty_buf, 0x2c), Some(2));
        assert_eq!(read_u32_le(&duty_buf, 0x30), Some(100));
        assert_eq!(read_u32_le(&duty_buf, 0x34), Some(1));

        let zero_buf = build_fan_duty_buf(&[(1, 0)]);
        assert_eq!(read_u32_le(&zero_buf, 0x30), Some(0));
        assert_eq!(read_u32_le(&zero_buf, 0x34), Some(0));
    }

    #[test]
    fn nv5000_per_style_registers_match_ccontrol_spec() {
        let steady = build_nv5000_writes(
            GpuRgbStyle::Steady,
            [10, 20, 30],
            [40, 50, 60],
            [70, 80, 90],
            5,
            2,
            1,
        );
        let steady_regs: Vec<u8> = steady.iter().map(|(r, _)| *r).collect();
        assert_eq!(steady_regs, vec![0x06, 0x27, 0x36, 0x22, 0x3F]);

        let breath = build_nv5000_writes(
            GpuRgbStyle::Breath,
            [10, 20, 30],
            [40, 50, 60],
            [70, 80, 90],
            3,
            2,
            1,
        );
        let breath_regs: Vec<u8> = breath.iter().map(|(r, _)| *r).collect();
        assert_eq!(breath_regs, vec![0x06, 0x27, 0x28, 0x36, 0x38, 0x22, 0x3F]);

        let flowing = build_nv5000_writes(
            GpuRgbStyle::Flowing,
            [10, 20, 30],
            [40, 50, 60],
            [70, 80, 90],
            4,
            3,
            1,
        );
        let flowing_regs: Vec<u8> = flowing.iter().map(|(r, _)| *r).collect();
        assert_eq!(flowing_regs, vec![0x06, 0x27, 0x36, 0x38, 0x22, 0x3F]);

        let cycle_rainbow = build_nv5000_writes(
            GpuRgbStyle::ColorCycle,
            [1, 2, 3],
            [4, 5, 6],
            [7, 8, 9],
            5,
            2,
            0,
        );
        let cycle_regs: Vec<u8> = cycle_rainbow.iter().map(|(r, _)| *r).collect();
        assert_eq!(cycle_regs, vec![0x06, 0x46, 0x36, 0x38, 0x22, 0x3F]);

        let wave_user = build_nv5000_writes(
            GpuRgbStyle::Wave,
            [1, 2, 3],
            [4, 5, 6],
            [7, 8, 9],
            5,
            2,
            1,
        );
        let wave_regs: Vec<u8> = wave_user.iter().map(|(r, _)| *r).collect();
        assert_eq!(
            wave_regs,
            vec![0x06, 0x46, 0x29, 0x27, 0x28, 0x36, 0x38, 0x22, 0x3F]
        );
    }
}
