//! Win32 storage SMART/NVMe & memory/disk cleanup utilities.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{MaybeUninit, size_of};
use std::process::Command;
use std::ptr;
use std::time::{Duration, Instant};

use serde::Serialize;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_IDW, CM_Get_Parent, CR_SUCCESS, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    HDEVINFO, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW, SetupDiGetDevicePropertyW,
};
use windows_sys::Win32::Devices::Properties::DEVPROPKEY;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW,
    GetDriveTypeW, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    IOCTL_DISK_GET_LENGTH_INFO, IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY,
    STORAGE_DEVICE_NUMBER, VOLUME_DISK_EXTENTS,
};
use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PdhAddEnglishCounterW, PdhCloseQuery,
    PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32EnumProcesses, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
};
use windows_sys::core::GUID;

use crate::{HalError, HalResult};

const DRIVE_FIXED: u32 = 3;
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
const MAX_PHYSICAL_DRIVES: u32 = 16;
const NVME_QUERY_BUF_LEN: usize = 0x1030;
const NVME_PAYLOAD_OFFSET: usize = 0x30;
const STORAGE_PROPERTY_BUF_LEN: usize = 1024;
const BUS_TYPE_NVME: u8 = 17;

/// GUID_DEVCLASS_SCSIADAPTER: `{4d36e97b-e325-11ce-bfc1-08002be10318}`
const GUID_DEVCLASS_SCSIADAPTER: GUID = GUID {
    data1: 0x4d36_e97b,
    data2: 0xe325,
    data3: 0x11ce,
    data4: [0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18],
};

/// GUID_DEVINTERFACE_DISK: `{53f56307-b6bf-11d0-94f2-00a0c91efb8b}`
const GUID_DEVINTERFACE_DISK: GUID = GUID {
    data1: 0x53f5_6307,
    data2: 0xb6bf,
    data3: 0x11d0,
    data4: [0x94, 0xf2, 0x00, 0xa0, 0xc9, 0x1e, 0xfb, 0x8b],
};

/// `DEVPKEY_PciDevice_*` format GUID: `{3ab22e31-8264-4b4e-9af5-a8d2d8e33e62}`
const DEVPKEY_PCI_DEVICE_FMTID: GUID = GUID {
    data1: 0x3ab2_2e31,
    data2: 0x8264,
    data3: 0x4b4e,
    data4: [0x9a, 0xf5, 0xa8, 0xd2, 0xd8, 0xe3, 0x3e, 0x62],
};

const DEVPKEY_PCI_CURRENT_LINK_SPEED: DEVPROPKEY = DEVPROPKEY {
    fmtid: DEVPKEY_PCI_DEVICE_FMTID,
    pid: 11,
};
const DEVPKEY_PCI_CURRENT_LINK_WIDTH: DEVPROPKEY = DEVPROPKEY {
    fmtid: DEVPKEY_PCI_DEVICE_FMTID,
    pid: 12,
};
const DEVPKEY_PCI_MAX_LINK_SPEED: DEVPROPKEY = DEVPROPKEY {
    fmtid: DEVPKEY_PCI_DEVICE_FMTID,
    pid: 9,
};
const DEVPKEY_PCI_MAX_LINK_WIDTH: DEVPROPKEY = DEVPROPKEY {
    fmtid: DEVPKEY_PCI_DEVICE_FMTID,
    pid: 10,
};

#[derive(Debug, Clone, Serialize)]
pub struct SystemCheckerSnapshot {
    pub disk_usage_pct: u8,
    pub memory_usage_pct: u8,
    pub total_memory_mb: u64,
    pub available_memory_mb: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryCleanupResult {
    pub before_mb: f64,
    pub after_mb: f64,
    pub freed_mb: f64,
    pub trimmed_processes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum HealthStatus {
    Healthy,
    Good,
    Warning,
    Bad,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct StorageDriveInfo {
    pub disk_number: u32,
    pub drive_letters: Vec<String>,
    pub model: String,
    pub firmware_rev: String,
    pub serial_number: String,
    pub is_nvme: bool,
    pub pcie_current: Option<String>,
    pub pcie_max: Option<String>,
    pub temp_c: Option<i32>,
    pub life_cycle_pct: Option<u8>,
    pub health_status: HealthStatus,
    pub power_on_hours: Option<u32>,
    pub total_gb: f64,
    pub used_gb: f64,
    pub free_gb: f64,
    pub used_pct: u8,
    pub host_reads_gb: Option<u64>,
    pub host_writes_gb: Option<u64>,
}

/// RAII wrapper for a Win32 `HANDLE`.
struct HandleGuard(HANDLE);

impl HandleGuard {
    fn new(handle: HANDLE) -> Option<Self> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn as_raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for HandleGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was validated as non-null and not `INVALID_HANDLE_VALUE` in `new()`.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// RAII wrapper for a PDH query handle (`isize`).
struct PdhQueryGuard(isize);

impl Drop for PdhQueryGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: `self.0` is a valid PDH query handle opened by `PdhOpenQueryW`.
            unsafe {
                PdhCloseQuery(self.0);
            }
        }
    }
}

/// RAII wrapper for a SetupAPI `HDEVINFO` list.
struct DevInfoGuard(HDEVINFO);

impl DevInfoGuard {
    fn new(handle: HDEVINFO) -> Option<Self> {
        if handle == 0 || handle == INVALID_HANDLE_VALUE as isize {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn as_raw(&self) -> HDEVINFO {
        self.0
    }
}

impl Drop for DevInfoGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid device info set returned by `SetupDiGetClassDevsW`.
        unsafe {
            SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_win32_error(context: impl Into<String>) -> HalError {
    // SAFETY: `GetLastError` has no preconditions and reads the calling thread's error slot.
    let code = unsafe { GetLastError() };
    HalError::Win32 {
        code,
        context: context.into(),
    }
}

fn open_device(path: &str, access: u32) -> Option<HandleGuard> {
    let wide = to_wide_null(path);
    // SAFETY: `wide` is NUL-terminated UTF-16 and lives for the duration of `CreateFileW`.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    HandleGuard::new(handle)
}

fn open_device_with_fallback(path: &str, access_levels: &[u32]) -> Option<HandleGuard> {
    for &access in access_levels {
        if let Some(guard) = open_device(path, access) {
            return Some(guard);
        }
    }
    None
}

/// Persistent PDH Disk Activity monitor (`\PhysicalDisk(_Total)\% Idle Time`, 0ms sleep/tick).
pub struct DiskActivityMonitor {
    query: Option<PdhQueryGuard>,
    counter: isize,
}

impl Default for DiskActivityMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl DiskActivityMonitor {
    /// Opens a persistent PDH query and collects the initial baseline sample.
    pub fn new() -> Self {
        let (query, counter) = Self::open();
        Self { query, counter }
    }

    fn open() -> (Option<PdhQueryGuard>, isize) {
        let mut query_raw: isize = 0;
        // SAFETY: `query_raw` is a valid out-pointer; `data_source` is null for real-time data.
        if unsafe { PdhOpenQueryW(ptr::null(), 0, &mut query_raw) } != 0 {
            return (None, 0);
        }
        let guard = PdhQueryGuard(query_raw);
        let counter_path = to_wide_null(r"\PhysicalDisk(_Total)\% Idle Time");
        let mut counter: isize = 0;
        // SAFETY: `guard.0` is open and `counter_path` is NUL-terminated UTF-16.
        if unsafe { PdhAddEnglishCounterW(guard.0, counter_path.as_ptr(), 0, &mut counter) } != 0 {
            return (None, 0);
        }
        // SAFETY: `guard.0` has an active counter; collect initial baseline without sleeping.
        let _ = unsafe { PdhCollectQueryData(guard.0) };
        (Some(guard), counter)
    }

    /// Samples current disk activity percentage (`0..=100`) without sleeping.
    pub fn sample(&mut self) -> HalResult<u8> {
        if self.query.is_none() {
            let (q, c) = Self::open();
            self.query = q;
            self.counter = c;
        }
        let Some(ref query) = self.query else {
            return Err(HalError::Other("PDH disk activity query unavailable".into()));
        };
        // SAFETY: `query.0` is an open PDH query.
        let status = unsafe { PdhCollectQueryData(query.0) };
        if status != 0 {
            self.query = None;
            return Err(HalError::Win32 {
                code: status as u32,
                context: "PdhCollectQueryData".to_string(),
            });
        }
        let mut fmt_val = MaybeUninit::<PDH_FMT_COUNTERVALUE>::zeroed();
        // SAFETY: `self.counter` is valid and `fmt_val` is a properly aligned out-buffer.
        let status = unsafe {
            PdhGetFormattedCounterValue(
                self.counter,
                PDH_FMT_DOUBLE,
                ptr::null_mut(),
                fmt_val.as_mut_ptr(),
            )
        };
        if status != 0 {
            return Err(HalError::Win32 {
                code: status as u32,
                context: "PdhGetFormattedCounterValue".to_string(),
            });
        }
        // SAFETY: `PdhGetFormattedCounterValue` succeeded with `PDH_FMT_DOUBLE`.
        let idle_pct = unsafe { fmt_val.assume_init().Anonymous.doubleValue };
        Ok((100.0 - idle_pct).clamp(0.0, 100.0).round() as u8)
    }
}

/// Reads System Checker metrics using a persistent [`DiskActivityMonitor`] with zero sleep.
pub fn read_system_checker_with(monitor: &mut DiskActivityMonitor) -> HalResult<SystemCheckerSnapshot> {
    let mut mem_status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };

    // SAFETY: `mem_status` has `dwLength` initialized to `size_of::<MEMORYSTATUSEX>()`.
    let ok = unsafe { GlobalMemoryStatusEx(&mut mem_status) };
    if ok == 0 {
        return Err(last_win32_error("GlobalMemoryStatusEx"));
    }

    let total_memory_mb = mem_status.ullTotalPhys / (1024 * 1024);
    let available_memory_mb = mem_status.ullAvailPhys / (1024 * 1024);
    let memory_usage_pct = if mem_status.ullTotalPhys > 0 {
        let used = mem_status
            .ullTotalPhys
            .saturating_sub(mem_status.ullAvailPhys);
        ((used as f64 / mem_status.ullTotalPhys as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8
    } else {
        0
    };

    let disk_usage_pct = monitor
        .sample()
        .or_else(|_| read_system_disk_capacity_pct())?;

    Ok(SystemCheckerSnapshot {
        disk_usage_pct,
        memory_usage_pct,
        total_memory_mb,
        available_memory_mb,
    })
}

/// Reads current disk activity percentage (via PDH `\PhysicalDisk(_Total)\% Idle Time`)
/// and physical memory usage (via `GlobalMemoryStatusEx`).
pub fn read_system_checker() -> HalResult<SystemCheckerSnapshot> {
    let mut mem_status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };

    // SAFETY: `mem_status` has `dwLength` initialized to `size_of::<MEMORYSTATUSEX>()`.
    let ok = unsafe { GlobalMemoryStatusEx(&mut mem_status) };
    if ok == 0 {
        return Err(last_win32_error("GlobalMemoryStatusEx"));
    }

    let total_memory_mb = mem_status.ullTotalPhys / (1024 * 1024);
    let available_memory_mb = mem_status.ullAvailPhys / (1024 * 1024);
    let memory_usage_pct = if mem_status.ullTotalPhys > 0 {
        let used = mem_status
            .ullTotalPhys
            .saturating_sub(mem_status.ullAvailPhys);
        ((used as f64 / mem_status.ullTotalPhys as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8
    } else {
        0
    };

    let disk_usage_pct = read_pdh_disk_usage_pct()
        .or_else(|_| read_system_disk_capacity_pct())?;

    Ok(SystemCheckerSnapshot {
        disk_usage_pct,
        memory_usage_pct,
        total_memory_mb,
        available_memory_mb,
    })
}

fn read_system_disk_capacity_pct() -> HalResult<u8> {
    let sys_drive = std::env::var("SystemDrive").unwrap_or_else(|_| String::from("C:"));
    let root = format!("{}\\", sys_drive.trim_end_matches('\\'));
    let root_wide = to_wide_null(&root);
    let mut free_avail: u64 = 0;
    let mut total_bytes: u64 = 0;
    let mut total_free: u64 = 0;
    // SAFETY: `root_wide` is NUL-terminated UTF-16 and output pointers are valid stack `u64`s.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            root_wide.as_ptr(),
            &mut free_avail,
            &mut total_bytes,
            &mut total_free,
        )
    };
    if ok == 0 {
        return Err(last_win32_error("GetDiskFreeSpaceExW"));
    }
    if total_bytes == 0 {
        return Ok(0);
    }
    let used = total_bytes.saturating_sub(free_avail);
    let pct = ((used as f64 / total_bytes as f64) * 100.0)
        .round()
        .clamp(0.0, 100.0) as u8;
    Ok(pct)
}

fn read_pdh_disk_usage_pct() -> HalResult<u8> {
    let mut query_raw: isize = 0;
    // SAFETY: `query_raw` is a valid out-pointer; `data_source` is null for real-time data.
    let status = unsafe { PdhOpenQueryW(ptr::null(), 0, &mut query_raw) };
    if status != 0 {
        return Err(HalError::Win32 {
            code: status as u32,
            context: "PdhOpenQueryW".to_string(),
        });
    }
    let query = PdhQueryGuard(query_raw);

    let counter_path = to_wide_null(r"\PhysicalDisk(_Total)\% Idle Time");
    let mut counter: isize = 0;
    // SAFETY: `query.0` is an open PDH query and `counter_path` is NUL-terminated UTF-16.
    let status = unsafe { PdhAddEnglishCounterW(query.0, counter_path.as_ptr(), 0, &mut counter) };
    if status != 0 {
        return Err(HalError::Win32 {
            code: status as u32,
            context: "PdhAddEnglishCounterW(\\PhysicalDisk(_Total)\\% Idle Time)".to_string(),
        });
    }

    // SAFETY: `query.0` has an active counter added; first sample establishes baseline.
    let status = unsafe { PdhCollectQueryData(query.0) };
    if status != 0 {
        return Err(HalError::Win32 {
            code: status as u32,
            context: "PdhCollectQueryData (initial)".to_string(),
        });
    }

    std::thread::sleep(Duration::from_millis(200));

    // SAFETY: `query.0` is valid; second sample completes the rate/idle interval.
    let status = unsafe { PdhCollectQueryData(query.0) };
    if status != 0 {
        return Err(HalError::Win32 {
            code: status as u32,
            context: "PdhCollectQueryData (second)".to_string(),
        });
    }

    let mut fmt_val = MaybeUninit::<PDH_FMT_COUNTERVALUE>::zeroed();
    // SAFETY: `counter` is valid and `fmt_val` is a properly aligned out-buffer.
    let status = unsafe {
        PdhGetFormattedCounterValue(
            counter,
            PDH_FMT_DOUBLE,
            ptr::null_mut(),
            fmt_val.as_mut_ptr(),
        )
    };
    if status != 0 {
        return Err(HalError::Win32 {
            code: status as u32,
            context: "PdhGetFormattedCounterValue".to_string(),
        });
    }

    // SAFETY: `PdhGetFormattedCounterValue` succeeded with `PDH_FMT_DOUBLE`, initializing `doubleValue`.
    let idle_pct = unsafe { fmt_val.assume_init().Anonymous.doubleValue };
    let disk_usage = (100.0 - idle_pct).clamp(0.0, 100.0).round() as u8;
    Ok(disk_usage)
}

fn enum_process_ids() -> HalResult<Vec<u32>> {
    let mut cap = 1024usize;
    loop {
        let mut pids = vec![0u32; cap];
        let mut bytes_returned = 0u32;
        let byte_len = (pids.len() * size_of::<u32>()) as u32;
        // SAFETY: `pids` is valid for `byte_len` bytes and `bytes_returned` is a valid out-pointer.
        let ok = unsafe { K32EnumProcesses(pids.as_mut_ptr(), byte_len, &mut bytes_returned) };
        if ok == 0 {
            return Err(last_win32_error("K32EnumProcesses"));
        }
        let count = (bytes_returned as usize) / size_of::<u32>();
        if count < cap {
            pids.truncate(count);
            return Ok(pids);
        }
        cap = cap.saturating_mul(2);
        if cap > 1_048_576 {
            pids.truncate(count);
            return Ok(pids);
        }
    }
}

fn query_process_working_set(handle: HANDLE) -> Option<u64> {
    let mut pmc = MaybeUninit::<PROCESS_MEMORY_COUNTERS>::zeroed();
    let cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: `handle` is an open process handle with `PROCESS_QUERY_LIMITED_INFORMATION`
    // and `pmc` is sized to `PROCESS_MEMORY_COUNTERS`.
    let ok = unsafe { K32GetProcessMemoryInfo(handle, pmc.as_mut_ptr(), cb) };
    if ok == 0 {
        return None;
    }
    // SAFETY: `K32GetProcessMemoryInfo` succeeded and initialized `pmc`.
    let pmc = unsafe { pmc.assume_init() };
    Some(pmc.WorkingSetSize as u64)
}

/// Trims working sets of accessible processes via `K32EmptyWorkingSet`,
/// matching MSI Center's `FreeMemory()` implementation.
pub fn free_up_memory() -> HalResult<MemoryCleanupResult> {
    let pids = enum_process_ids()?;
    let mut before_bytes: u64 = 0;
    let mut after_bytes: u64 = 0;
    let mut trimmed_processes: usize = 0;

    for pid in pids {
        if pid == 0 {
            continue;
        }
        // SAFETY: `OpenProcess` is called with valid access flags and a PID from `K32EnumProcesses`.
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA,
                0,
                pid,
            )
        };
        let Some(guard) = HandleGuard::new(handle) else {
            continue;
        };
        let ws_before = query_process_working_set(guard.as_raw()).unwrap_or(0);
        before_bytes = before_bytes.saturating_add(ws_before);

        // SAFETY: `guard.as_raw()` is an open handle with `PROCESS_SET_QUOTA`.
        let empty_ok = unsafe { K32EmptyWorkingSet(guard.as_raw()) };
        if empty_ok != 0 {
            trimmed_processes += 1;
        }

        let ws_after = query_process_working_set(guard.as_raw()).unwrap_or(ws_before);
        after_bytes = after_bytes.saturating_add(ws_after);
    }

    let before_mb = before_bytes as f64 / 1_000_000.0;
    let after_mb = after_bytes as f64 / 1_000_000.0;
    let freed_mb = ((before_bytes as f64 - after_bytes as f64) / 1_000_000.0).max(0.0);

    Ok(MemoryCleanupResult {
        before_mb,
        after_mb,
        freed_mb,
        trimmed_processes,
    })
}

/// Launches the built-in Windows Disk Cleanup utility (`cleanmgr.exe`) detached.
pub fn launch_disk_cleanup() -> HalResult<()> {
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| String::from(r"C:\Windows"));
    let cleanmgr = std::path::Path::new(&sys_root)
        .join("System32")
        .join("cleanmgr.exe");
    let _child = if cleanmgr.exists() {
        Command::new(cleanmgr).spawn()?
    } else {
        Command::new("cleanmgr.exe").spawn()?
    };
    Ok(())
}

#[derive(Default)]
struct VolumeStats {
    drive_letters: Vec<String>,
    total_bytes: u64,
    free_bytes: u64,
}

fn collect_volume_stats() -> HashMap<u32, VolumeStats> {
    let mut map: HashMap<u32, VolumeStats> = HashMap::new();

    for letter in b'A'..=b'Z' {
        let ch = letter as char;
        let root_path = format!("{ch}:\\");
        let root_wide = to_wide_null(&root_path);
        // SAFETY: `root_wide` is NUL-terminated UTF-16.
        if unsafe { GetDriveTypeW(root_wide.as_ptr()) } != DRIVE_FIXED {
            continue;
        }

        let vol_path = format!(r"\\.\{ch}:");
        let Some(vol_handle) = open_device_with_fallback(&vol_path, &[0, GENERIC_READ]) else {
            continue;
        };

        let mut ext_buf = vec![0u8; size_of::<VOLUME_DISK_EXTENTS>() + 128];
        let mut bytes_returned = 0u32;
        // SAFETY: `vol_handle` is a valid volume handle and `ext_buf` is large enough for `VOLUME_DISK_EXTENTS`.
        let ioctl_ok = unsafe {
            DeviceIoControl(
                vol_handle.as_raw(),
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                ptr::null(),
                0,
                ext_buf.as_mut_ptr().cast::<c_void>(),
                ext_buf.len() as u32,
                &mut bytes_returned,
                ptr::null_mut(),
            )
        };
        if ioctl_ok == 0 || (bytes_returned as usize) < size_of::<VOLUME_DISK_EXTENTS>() {
            continue;
        }

        // SAFETY: `ext_buf` is at least `size_of::<VOLUME_DISK_EXTENTS>()` bytes; `read_unaligned` avoids alignment assumptions.
        let extents = unsafe { ptr::read_unaligned(ext_buf.as_ptr().cast::<VOLUME_DISK_EXTENTS>()) };
        if extents.NumberOfDiskExtents == 0 {
            continue;
        }
        let disk_number = extents.Extents[0].DiskNumber;

        let mut free_avail = 0u64;
        let mut total_bytes = 0u64;
        let mut total_free = 0u64;
        // SAFETY: `root_wide` is NUL-terminated UTF-16 and all out-pointers are valid.
        let space_ok = unsafe {
            GetDiskFreeSpaceExW(
                root_wide.as_ptr(),
                &mut free_avail,
                &mut total_bytes,
                &mut total_free,
            )
        };

        let entry = map.entry(disk_number).or_default();
        entry.drive_letters.push(format!("{ch}:"));
        if space_ok != 0 {
            entry.total_bytes = entry.total_bytes.saturating_add(total_bytes);
            entry.free_bytes = entry.free_bytes.saturating_add(total_free);
        }
    }

    map
}

fn build_nvme_query_buffer(data_type: u32, req_value: u32, sub_value: u32) -> Vec<u8> {
    let mut buf = vec![0u8; NVME_QUERY_BUF_LEN];
    // STORAGE_PROPERTY_QUERY: PropertyId=49, QueryType=0
    buf[0..4].copy_from_slice(&49u32.to_le_bytes());
    buf[4..8].copy_from_slice(&0u32.to_le_bytes());
    // STORAGE_PROTOCOL_SPECIFIC_DATA at offset 8
    buf[8..12].copy_from_slice(&3u32.to_le_bytes()); // ProtocolTypeNvme
    buf[12..16].copy_from_slice(&data_type.to_le_bytes());
    buf[16..20].copy_from_slice(&req_value.to_le_bytes());
    buf[20..24].copy_from_slice(&sub_value.to_le_bytes());
    buf[24..28].copy_from_slice(&40u32.to_le_bytes()); // ProtocolDataOffset = 0x28
    buf[28..32].copy_from_slice(&4096u32.to_le_bytes()); // ProtocolDataLength = 0x1000
    buf
}

fn send_nvme_query(handle: HANDLE, data_type: u32, req_value: u32, sub_value: u32) -> Option<Vec<u8>> {
    let mut buf = build_nvme_query_buffer(data_type, req_value, sub_value);
    let mut bytes_returned = 0u32;
    // SAFETY: `handle` is an open physical drive handle and `buf` is `0x1030` bytes for both input and output.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            buf.as_ptr().cast::<c_void>(),
            buf.len() as u32,
            buf.as_mut_ptr().cast::<c_void>(),
            buf.len() as u32,
            &mut bytes_returned,
            ptr::null_mut(),
        )
    };
    if ok == 0 || (bytes_returned as usize) <= NVME_PAYLOAD_OFFSET {
        return None;
    }
    let payload_offset = {
        let off = u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]) as usize;
        if off >= 40 && 8 + off < buf.len() {
            8 + off
        } else {
            NVME_PAYLOAD_OFFSET
        }
    };
    let end = (bytes_returned as usize).min(buf.len());
    if payload_offset >= end {
        return None;
    }
    Some(buf[payload_offset..end].to_vec())
}

#[derive(Debug, PartialEq, Eq)]
struct NvmeIdentifyStrings {
    serial_number: String,
    model: String,
    firmware_rev: String,
}

fn trim_nvme_ascii(bytes: &[u8]) -> String {
    let s: String = bytes
        .iter()
        .take_while(|&&b| b != 0)
        .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { ' ' })
        .collect();
    s.trim().to_string()
}

fn parse_nvme_identify_controller(payload: &[u8]) -> Option<NvmeIdentifyStrings> {
    if payload.len() < 72 {
        return None;
    }
    Some(NvmeIdentifyStrings {
        serial_number: trim_nvme_ascii(&payload[4..24]),
        model: trim_nvme_ascii(&payload[24..64]),
        firmware_rev: trim_nvme_ascii(&payload[64..72]),
    })
}

#[derive(Debug, PartialEq, Eq)]
struct NvmeSmartTelemetry {
    temp_c: Option<i32>,
    life_cycle_pct: Option<u8>,
    health_status: HealthStatus,
    power_on_hours: Option<u32>,
    host_reads_gb: Option<u64>,
    host_writes_gb: Option<u64>,
}

fn kelvin_to_celsius(temp_k: u16) -> Option<i32> {
    if temp_k == 0 {
        None
    } else {
        Some(i32::from(temp_k) - 273)
    }
}

fn health_status_from_life_cycle(life_cycle_pct: u8) -> HealthStatus {
    match life_cycle_pct {
        51..=u8::MAX => HealthStatus::Healthy,
        21..=50 => HealthStatus::Good,
        11..=20 => HealthStatus::Warning,
        0..=10 => HealthStatus::Bad,
    }
}

fn parse_nvme_smart_log(log: &[u8]) -> Option<NvmeSmartTelemetry> {
    if log.len() < 116 {
        return None;
    }
    let temp_k = u16::from_le_bytes([log[1], log[2]]);
    let temp_c = kelvin_to_celsius(temp_k);
    let pct_used = log[5];
    let life_cycle_pct = 100u8.saturating_sub(pct_used);
    let power_on_hours = u32::from_le_bytes([log[112], log[113], log[114], log[115]]);

    let units_read = u128::from_le_bytes(log[32..48].try_into().ok()?);
    let units_written = u128::from_le_bytes(log[48..64].try_into().ok()?);
    let host_reads_gb = ((units_read.saturating_mul(512_000)) >> 30) as u64;
    let host_writes_gb = ((units_written.saturating_mul(512_000)) >> 30) as u64;

    Some(NvmeSmartTelemetry {
        temp_c,
        life_cycle_pct: Some(life_cycle_pct),
        health_status: health_status_from_life_cycle(life_cycle_pct),
        power_on_hours: Some(power_on_hours),
        host_reads_gb: Some(host_reads_gb),
        host_writes_gb: Some(host_writes_gb),
    })
}

struct StorageDeviceFallback {
    model: String,
    firmware_rev: String,
    serial_number: String,
    is_nvme: bool,
}

fn read_cstr_at(buf: &[u8], offset: u32) -> String {
    let off = offset as usize;
    if off == 0 || off >= buf.len() {
        return String::new();
    }
    let slice = &buf[off..];
    let len = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..len]).trim().to_string()
}

fn query_storage_device_property(handle: HANDLE) -> Option<StorageDeviceFallback> {
    let query = [0u8; 12]; // PropertyId = 0, QueryType = 0
    let mut out = vec![0u8; STORAGE_PROPERTY_BUF_LEN];
    let mut bytes_returned = 0u32;

    // SAFETY: `handle` is an open drive handle; `query` and `out` are valid buffers.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            query.as_ptr().cast::<c_void>(),
            query.len() as u32,
            out.as_mut_ptr().cast::<c_void>(),
            out.len() as u32,
            &mut bytes_returned,
            ptr::null_mut(),
        )
    };
    let len = (bytes_returned as usize).min(out.len());
    if ok == 0 || len < 32 {
        return None;
    }

    let vendor_off = u32::from_le_bytes([out[12], out[13], out[14], out[15]]);
    let product_off = u32::from_le_bytes([out[16], out[17], out[18], out[19]]);
    let rev_off = u32::from_le_bytes([out[20], out[21], out[22], out[23]]);
    let serial_off = u32::from_le_bytes([out[24], out[25], out[26], out[27]]);
    let bus_type = out[28];

    let vendor = read_cstr_at(&out[..len], vendor_off);
    let product = read_cstr_at(&out[..len], product_off);
    let model = match (vendor.is_empty(), product.is_empty()) {
        (true, true) => String::new(),
        (true, false) => product,
        (false, true) => vendor,
        (false, false) => {
            if product.starts_with(&vendor) {
                product
            } else {
                format!("{vendor} {product}")
            }
        }
    };

    Some(StorageDeviceFallback {
        model,
        firmware_rev: read_cstr_at(&out[..len], rev_off),
        serial_number: read_cstr_at(&out[..len], serial_off),
        is_nvme: bus_type == BUS_TYPE_NVME,
    })
}

fn query_disk_length_bytes(handle: HANDLE) -> Option<u64> {
    let mut length_bytes = 0i64;
    let mut bytes_returned = 0u32;
    // SAFETY: `handle` is an open drive handle and `length_bytes` is 8 bytes (`GET_LENGTH_INFORMATION`).
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_DISK_GET_LENGTH_INFO,
            ptr::null(),
            0,
            (&mut length_bytes as *mut i64).cast::<c_void>(),
            size_of::<i64>() as u32,
            &mut bytes_returned,
            ptr::null_mut(),
        )
    };
    if ok != 0 && bytes_returned as usize >= size_of::<i64>() && length_bytes > 0 {
        Some(length_bytes as u64)
    } else {
        None
    }
}

fn round2(val: f64) -> f64 {
    (val * 100.0).round() / 100.0
}

fn compute_capacity_metrics(total_bytes: u64, free_bytes: u64) -> (f64, f64, f64, u8) {
    const GIB: f64 = 1_073_741_824.0;
    let free_clamped = free_bytes.min(total_bytes);
    let used_bytes = total_bytes.saturating_sub(free_clamped);
    let total_gb = round2(total_bytes as f64 / GIB);
    let free_gb = round2(free_clamped as f64 / GIB);
    let used_gb = round2(used_bytes as f64 / GIB);
    let used_pct = if total_bytes > 0 {
        ((u128::from(used_bytes) * 100) / u128::from(total_bytes)).min(100) as u8
    } else {
        0
    };
    (total_gb, used_gb, free_gb, used_pct)
}

fn format_pcie_link(speed: u8, width: u8) -> Option<String> {
    if speed == 0 || width == 0 {
        None
    } else {
        Some(format!("PCIe {speed}.0 x{width}"))
    }
}

fn read_devprop_u8(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u8> {
    let mut prop_type = 0u32;
    let mut buf = [0u8; 8];
    let mut required_size = 0u32;
    // SAFETY: `dev_info` and `dev_data` are valid SetupAPI descriptors; `buf` is 8 bytes.
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            dev_data,
            key,
            &mut prop_type,
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut required_size,
            0,
        )
    };
    if ok != 0 && required_size >= 1 {
        Some(buf[0])
    } else {
        None
    }
}

fn get_dev_instance_id(dev_inst: u32) -> Option<String> {
    let mut buf = [0u16; 260];
    // SAFETY: `dev_inst` is a valid device instance handle and `buf` is 260 `u16` elements.
    let cr = unsafe { CM_Get_Device_IDW(dev_inst, buf.as_mut_ptr(), buf.len() as u32, 0) };
    if cr != CR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

/// Maps `DiskNumber` -> parent SCSI/NVMe controller `DeviceInstanceId`.
fn map_disks_to_parent_controllers() -> HashMap<u32, String> {
    let mut map = HashMap::new();
    // SAFETY: `GUID_DEVINTERFACE_DISK` is valid; returns an `HDEVINFO` handle or `INVALID_HANDLE_VALUE`.
    let raw_set = unsafe {
        SetupDiGetClassDevsW(
            &GUID_DEVINTERFACE_DISK,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    let Some(dev_set) = DevInfoGuard::new(raw_set) else {
        return map;
    };

    let mut index = 0u32;
    loop {
        let mut iface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            InterfaceClassGuid: GUID::from_u128(0),
            Flags: 0,
            Reserved: 0,
        };
        // SAFETY: `dev_set` is valid and `iface_data.cbSize` is initialized.
        let enum_ok = unsafe {
            SetupDiEnumDeviceInterfaces(
                dev_set.as_raw(),
                ptr::null(),
                &GUID_DEVINTERFACE_DISK,
                index,
                &mut iface_data,
            )
        };
        if enum_ok == 0 {
            break;
        }
        index += 1;

        let mut required_size = 0u32;
        // SAFETY: Querying required buffer size for `SetupDiGetDeviceInterfaceDetailW`.
        unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_set.as_raw(),
                &iface_data,
                ptr::null_mut(),
                0,
                &mut required_size,
                ptr::null_mut(),
            );
        }
        #[cfg(target_pointer_width = "64")]
        let cb_size = 8u32;
        #[cfg(target_pointer_width = "32")]
        let cb_size = 6u32;
        // SAFETY: `GetLastError` reads the thread's last error.
        if required_size < cb_size || unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
            continue;
        }

        // Allocate `u32` words so `detail_buf` is guaranteed 4-byte aligned for `SP_DEVICE_INTERFACE_DETAIL_DATA_W`.
        let mut detail_buf = vec![0u32; (required_size as usize).div_ceil(4)];
        detail_buf[0] = cb_size;

        let mut dev_info_data = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ClassGuid: GUID::from_u128(0),
            DevInst: 0,
            Reserved: 0,
        };
        // SAFETY: `detail_buf` is 4-byte aligned, sized to >= `required_size`, and `dev_info_data.cbSize` is initialized.
        let detail_ok = unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_set.as_raw(),
                &iface_data,
                detail_buf.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>(),
                required_size,
                ptr::null_mut(),
                &mut dev_info_data,
            )
        };
        if detail_ok == 0 {
            continue;
        }

        // `DevicePath` starts at byte offset 4 (`u32 cbSize`, i.e. `detail_buf[1..]`).
        let path_u16_ptr = detail_buf[1..].as_ptr().cast::<u16>();
        // SAFETY: `detail_buf` holds a NUL-terminated UTF-16 `DevicePath` starting at byte offset 4.
        let disk_handle = unsafe {
            CreateFileW(
                path_u16_ptr,
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            )
        };
        let Some(disk_guard) = HandleGuard::new(disk_handle) else {
            continue;
        };

        let mut sdn = MaybeUninit::<STORAGE_DEVICE_NUMBER>::zeroed();
        let mut bytes_ret = 0u32;
        // SAFETY: `disk_guard` is an open disk interface handle and `sdn` is sized for `STORAGE_DEVICE_NUMBER`.
        let ioctl_ok = unsafe {
            DeviceIoControl(
                disk_guard.as_raw(),
                IOCTL_STORAGE_GET_DEVICE_NUMBER,
                ptr::null(),
                0,
                sdn.as_mut_ptr().cast::<c_void>(),
                size_of::<STORAGE_DEVICE_NUMBER>() as u32,
                &mut bytes_ret,
                ptr::null_mut(),
            )
        };
        if ioctl_ok == 0 {
            continue;
        }
        // SAFETY: `DeviceIoControl` succeeded and initialized `sdn`.
        let disk_num = unsafe { sdn.assume_init().DeviceNumber };

        let mut parent_inst = 0u32;
        // SAFETY: `dev_info_data.DevInst` is a valid device instance node.
        let cr = unsafe { CM_Get_Parent(&mut parent_inst, dev_info_data.DevInst, 0) };
        if cr == CR_SUCCESS
            && let Some(parent_id) = get_dev_instance_id(parent_inst)
        {
            map.insert(disk_num, parent_id);
        }
    }

    map
}

/// Queries `GUID_DEVCLASS_SCSIADAPTER` devices for `DEVPKEY_PciDevice_*` link speed/width,
/// returning `ControllerInstanceId -> (pcie_current, pcie_max)`.
fn query_scsi_adapter_pcie_links() -> HashMap<String, (Option<String>, Option<String>)> {
    let mut map = HashMap::new();
    // SAFETY: `GUID_DEVCLASS_SCSIADAPTER` is valid; `DIGCF_PRESENT` enumerates present adapters.
    let raw_set = unsafe {
        SetupDiGetClassDevsW(
            &GUID_DEVCLASS_SCSIADAPTER,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT,
        )
    };
    let Some(dev_set) = DevInfoGuard::new(raw_set) else {
        return map;
    };

    let mut index = 0u32;
    loop {
        let mut dev_data = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ClassGuid: GUID::from_u128(0),
            DevInst: 0,
            Reserved: 0,
        };
        // SAFETY: `dev_set` is valid and `dev_data.cbSize` is initialized.
        let ok = unsafe { SetupDiEnumDeviceInfo(dev_set.as_raw(), index, &mut dev_data) };
        if ok == 0 {
            break;
        }
        index += 1;

        let Some(dev_id) = get_dev_instance_id(dev_data.DevInst) else {
            continue;
        };

        let cur_speed = read_devprop_u8(dev_set.as_raw(), &dev_data, &DEVPKEY_PCI_CURRENT_LINK_SPEED).unwrap_or(0);
        let cur_width = read_devprop_u8(dev_set.as_raw(), &dev_data, &DEVPKEY_PCI_CURRENT_LINK_WIDTH).unwrap_or(0);
        let max_speed = read_devprop_u8(dev_set.as_raw(), &dev_data, &DEVPKEY_PCI_MAX_LINK_SPEED).unwrap_or(0);
        let max_width = read_devprop_u8(dev_set.as_raw(), &dev_data, &DEVPKEY_PCI_MAX_LINK_WIDTH).unwrap_or(0);

        let current = format_pcie_link(cur_speed, cur_width);
        let max = format_pcie_link(max_speed, max_width);
        if current.is_some() || max.is_some() {
            map.insert(dev_id, (current, max));
        }
    }

    map
}

/// Cached storage & NVMe SMART monitor that avoids re-querying SetupAPI PCIe topology
/// and throttles SMART IOCTLs to `max_age`.
pub struct StorageMonitor {
    disk_to_controller: HashMap<u32, String>,
    controller_pcie: HashMap<String, (Option<String>, Option<String>)>,
    last_drives: Vec<StorageDriveInfo>,
    last_updated: Option<Instant>,
}

impl Default for StorageMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageMonitor {
    /// Creates an empty [`StorageMonitor`] that populates on the first read.
    pub fn new() -> Self {
        Self {
            disk_to_controller: HashMap::new(),
            controller_pcie: HashMap::new(),
            last_drives: Vec::new(),
            last_updated: None,
        }
    }

    /// Reads storage drives, returning cached results if newer than `max_age` and `!force_topology`.
    pub fn read_drives(
        &mut self,
        max_age: Duration,
        force_topology: bool,
    ) -> HalResult<Vec<StorageDriveInfo>> {
        if !force_topology
            && let Some(ts) = self.last_updated
            && ts.elapsed() < max_age
        {
            return Ok(self.last_drives.clone());
        }

        if force_topology || self.last_updated.is_none() {
            self.disk_to_controller = map_disks_to_parent_controllers();
            self.controller_pcie = query_scsi_adapter_pcie_links();
        }

        let drives = read_storage_drives_with_topology(
            &self.disk_to_controller,
            &self.controller_pcie,
        )?;
        self.last_drives = drives.clone();
        self.last_updated = Some(Instant::now());
        Ok(drives)
    }
}

/// Probes `\\.\PhysicalDrive0..15`, fixed volume mappings, NVMe Identify/SMART telemetry,
/// and SetupAPI PCIe link speeds.
pub fn read_storage_drives() -> HalResult<Vec<StorageDriveInfo>> {
    let disk_to_controller = map_disks_to_parent_controllers();
    let controller_pcie = query_scsi_adapter_pcie_links();
    read_storage_drives_with_topology(&disk_to_controller, &controller_pcie)
}

fn read_storage_drives_with_topology(
    disk_to_controller: &HashMap<u32, String>,
    controller_pcie: &HashMap<String, (Option<String>, Option<String>)>,
) -> HalResult<Vec<StorageDriveInfo>> {
    let volume_map = collect_volume_stats();

    let mut drives = Vec::new();
    for disk_number in 0..MAX_PHYSICAL_DRIVES {
        let drive_path = format!(r"\\.\PhysicalDrive{disk_number}");
        let Some(handle) =
            open_device_with_fallback(&drive_path, &[GENERIC_READ | GENERIC_WRITE, GENERIC_READ, 0])
        else {
            continue;
        };

        let nvme_id = send_nvme_query(handle.as_raw(), 1, 1, 0)
            .and_then(|payload| parse_nvme_identify_controller(&payload));

        let fallback = if nvme_id.is_none() {
            query_storage_device_property(handle.as_raw())
        } else {
            None
        };

        let (model, firmware_rev, serial_number, is_nvme) = match (&nvme_id, &fallback) {
            (Some(id), _) => (
                id.model.clone(),
                id.firmware_rev.clone(),
                id.serial_number.clone(),
                true,
            ),
            (None, Some(fb)) => (
                fb.model.clone(),
                fb.firmware_rev.clone(),
                fb.serial_number.clone(),
                fb.is_nvme,
            ),
            (None, None) => (String::new(), String::new(), String::new(), false),
        };

        let smart = send_nvme_query(handle.as_raw(), 2, 2, 0)
            .or_else(|| send_nvme_query(handle.as_raw(), 2, 2, 0xFFFF_FFFF))
            .and_then(|log| parse_nvme_smart_log(&log));

        let (temp_c, life_cycle_pct, health_status, power_on_hours, host_reads_gb, host_writes_gb) =
            match smart {
                Some(s) => (
                    s.temp_c,
                    s.life_cycle_pct,
                    s.health_status,
                    s.power_on_hours,
                    s.host_reads_gb,
                    s.host_writes_gb,
                ),
                None => (None, None, HealthStatus::Unknown, None, None, None),
            };

        let vol_stats = volume_map.get(&disk_number);
        let drive_letters = vol_stats
            .map(|v| v.drive_letters.clone())
            .unwrap_or_default();
        let raw_total_bytes = vol_stats
            .map(|v| v.total_bytes)
            .filter(|&b| b > 0)
            .or_else(|| query_disk_length_bytes(handle.as_raw()))
            .unwrap_or(0);
        let raw_free_bytes = vol_stats.map(|v| v.free_bytes).unwrap_or(0);
        let (total_gb, used_gb, free_gb, used_pct) =
            compute_capacity_metrics(raw_total_bytes, raw_free_bytes);

        let (pcie_current, pcie_max) = disk_to_controller
            .get(&disk_number)
            .and_then(|ctrl_id| controller_pcie.get(ctrl_id))
            .cloned()
            .unwrap_or((None, None));

        drives.push(StorageDriveInfo {
            disk_number,
            drive_letters,
            model,
            firmware_rev,
            serial_number,
            is_nvme,
            pcie_current,
            pcie_max,
            temp_c,
            life_cycle_pct,
            health_status,
            power_on_hours,
            total_gb,
            used_gb,
            free_gb,
            used_pct,
            host_reads_gb,
            host_writes_gb,
        });
    }

    Ok(drives)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_nvme_identify_controller_extracts_trimmed_fields() {
        let mut payload = vec![0u8; 512];
        payload[4..16].copy_from_slice(b"SN1234567890");
        payload[16..24].fill(b' ');
        payload[24..39].copy_from_slice(b"HFS512GEJ9X125N");
        payload[39..64].fill(b' ');
        payload[64..72].copy_from_slice(b"41730C20");

        let parsed = parse_nvme_identify_controller(&payload).expect("valid identify payload");
        assert_eq!(parsed.serial_number, "SN1234567890");
        assert_eq!(parsed.model, "HFS512GEJ9X125N");
        assert_eq!(parsed.firmware_rev, "41730C20");
    }

    #[test]
    fn parse_nvme_identify_controller_rejects_short_buffer() {
        assert!(parse_nvme_identify_controller(&[0u8; 71]).is_none());
    }

    #[test]
    fn parse_nvme_smart_log_extracts_temp_lifecycle_and_poh() {
        let mut log = vec![0u8; 512];
        // Composite temperature: 318 K -> 45 C
        log[1..3].copy_from_slice(&318u16.to_le_bytes());
        // Percentage used: 3% -> 97% remaining
        log[5] = 3;
        // Data Units Read = 2_097_152 -> 2_097_152 * 512_000 / 1024^3 = 1000 GB
        log[32..48].copy_from_slice(&2_097_152u128.to_le_bytes());
        // Data Units Written = 4_194_304 -> 2000 GB
        log[48..64].copy_from_slice(&4_194_304u128.to_le_bytes());
        // Power on hours: 1234
        log[112..116].copy_from_slice(&1234u32.to_le_bytes());

        let smart = parse_nvme_smart_log(&log).expect("valid smart log");
        assert_eq!(smart.temp_c, Some(45));
        assert_eq!(smart.life_cycle_pct, Some(97));
        assert_eq!(smart.health_status, HealthStatus::Healthy);
        assert_eq!(smart.power_on_hours, Some(1234));
        assert_eq!(smart.host_reads_gb, Some(1000));
        assert_eq!(smart.host_writes_gb, Some(2000));
    }

    #[test]
    fn kelvin_to_celsius_handles_zero_and_normal_values() {
        assert_eq!(kelvin_to_celsius(0), None);
        assert_eq!(kelvin_to_celsius(273), Some(0));
        assert_eq!(kelvin_to_celsius(313), Some(40));
        assert_eq!(kelvin_to_celsius(263), Some(-10));
    }

    #[test]
    fn health_status_thresholds_match_spec() {
        assert_eq!(health_status_from_life_cycle(100), HealthStatus::Healthy);
        assert_eq!(health_status_from_life_cycle(51), HealthStatus::Healthy);
        assert_eq!(health_status_from_life_cycle(50), HealthStatus::Good);
        assert_eq!(health_status_from_life_cycle(21), HealthStatus::Good);
        assert_eq!(health_status_from_life_cycle(20), HealthStatus::Warning);
        assert_eq!(health_status_from_life_cycle(11), HealthStatus::Warning);
        assert_eq!(health_status_from_life_cycle(10), HealthStatus::Bad);
        assert_eq!(health_status_from_life_cycle(0), HealthStatus::Bad);
    }

    #[test]
    fn capacity_metrics_compute_gib_and_used_pct() {
        let gib = 1_073_741_824u64;
        let (total_gb, used_gb, free_gb, used_pct) = compute_capacity_metrics(500 * gib, 125 * gib);
        assert!((total_gb - 500.0).abs() < f64::EPSILON);
        assert!((used_gb - 375.0).abs() < f64::EPSILON);
        assert!((free_gb - 125.0).abs() < f64::EPSILON);
        assert_eq!(used_pct, 75);
    }

    #[test]
    fn capacity_metrics_handle_zero_total() {
        let (total_gb, used_gb, free_gb, used_pct) = compute_capacity_metrics(0, 0);
        assert_eq!(total_gb, 0.0);
        assert_eq!(used_gb, 0.0);
        assert_eq!(free_gb, 0.0);
        assert_eq!(used_pct, 0);
    }

    #[test]
    fn format_pcie_link_formats_non_zero_and_skips_zero() {
        assert_eq!(format_pcie_link(4, 4).as_deref(), Some("PCIe 4.0 x4"));
        assert_eq!(format_pcie_link(0, 4), None);
        assert_eq!(format_pcie_link(4, 0), None);
    }
}
