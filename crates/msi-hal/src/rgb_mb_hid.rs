//! MSI Motherboard Mystic Light USB HID controller (`VID_0DB0&PID_0076`).

use std::ffi::c_void;
use std::mem::{size_of, transmute_copy};
use std::ptr;
use std::sync::Mutex;

static HID_LOCK: Mutex<()> = Mutex::new(());

const PRIMARY_ALL_ZONES: [MbZone; 5] = [
    MbZone::Jrgb1,
    MbZone::Jrgb2,
    MbZone::Jrainbow1,
    MbZone::Jrainbow2,
    MbZone::OnboardLed,
];

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING,
    ERROR_NO_MORE_ITEMS, FreeLibrary, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, HMODULE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile,
    WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIo, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows_sys::core::GUID;

use crate::{HalError, HalResult};

/// MSI Mystic Light USB HID Vendor ID (`0x0DB0`).
pub const MSI_HID_VID: u16 = 0x0DB0;
/// MSI Mystic Light USB HID Product ID (`0x0076`, e.g. `MS-7E12`).
pub const MSI_HID_PID: u16 = 0x0076;

const REPORT_ID_GLOBAL: u8 = 0x01;
const CMD_GET_LED_GLOBAL: u8 = 0xBA;
const CMD_SET_LED_GLOBAL: u8 = 0xBB;
const CMD_ENABLE_GEN2: u8 = 0x84;
const JARGB_GEN2_PORTS: [u8; 3] = [0, 1, 2];
const GLOBAL_REPORT_LEN: usize = 64;

const FEATURE_REPORT_ID: u8 = 0x52;
const FEATURE_REPORT_LEN: usize = 185;
const SAVE_TO_FLASH_OFFSET: usize = 184;

/// Information about a discovered MSI motherboard Mystic Light HID interface.
#[derive(Debug, Clone, Serialize)]
pub struct MbHidInfo {
    pub path: String,
    pub vid: u16,
    pub pid: u16,
    pub serial: String,
    pub board_id: String,
    pub global_led_on: Option<bool>,
}

/// Motherboard Mystic Light zone base offsets in the 185-byte Feature Report `0x52`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(usize)]
pub enum MbZone {
    Jrgb1 = 1,
    Jpipe1 = 11,
    Jpipe2 = 21,
    Jrainbow1 = 31,
    Jrainbow2 = 42,
    Jcorsair = 53,
    OnboardLed = 74,
    Jrgb2 = 174,
}

/// Motherboard Mystic Light animation modes (`Enum_LightingMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum MbLightingMode {
    Off = 0,
    Steady = 1,
    Breathing = 2,
    Flashing = 3,
    DoubleFlashing = 4,
    Lightning = 5,
    Meteor = 7,
    Marquee = 24,
    Rainbow = 25,
    RainbowWave = 26,
    JRainbow = 28,
}

#[repr(C)]
struct HidAttributes {
    size: u32,
    vendor_id: u16,
    product_id: u16,
    version_number: u16,
}

#[repr(C)]
struct HidPCaps {
    usage: u16,
    usage_page: u16,
    input_report_byte_length: u16,
    output_report_byte_length: u16,
    feature_report_byte_length: u16,
    _reserved: [u16; 27],
}

type HidDGetHidGuidFn = unsafe extern "system" fn(hid_guid: *mut GUID);
type HidDGetAttributesFn =
    unsafe extern "system" fn(hid_device_object: HANDLE, attributes: *mut HidAttributes) -> u8;
type HidDGetSerialNumberStringFn = unsafe extern "system" fn(
    hid_device_object: HANDLE,
    buffer: *mut c_void,
    buffer_length: u32,
) -> u8;
type HidDGetFeatureFn = unsafe extern "system" fn(
    hid_device_object: HANDLE,
    report_buffer: *mut c_void,
    report_buffer_length: u32,
) -> u8;
type HidDSetFeatureFn = unsafe extern "system" fn(
    hid_device_object: HANDLE,
    report_buffer: *const c_void,
    report_buffer_length: u32,
) -> u8;
type HidDGetPreparsedDataFn =
    unsafe extern "system" fn(hid_device_object: HANDLE, preparsed_data: *mut *mut c_void) -> u8;
type HidDFreePreparsedDataFn = unsafe extern "system" fn(preparsed_data: *mut c_void) -> u8;
type HidPGetCapsFn =
    unsafe extern "system" fn(preparsed_data: *mut c_void, capabilities: *mut HidPCaps) -> i32;

struct HidDll {
    module: HMODULE,
    get_hid_guid: HidDGetHidGuidFn,
    get_attributes: HidDGetAttributesFn,
    get_serial: HidDGetSerialNumberStringFn,
    get_feature: HidDGetFeatureFn,
    set_feature: HidDSetFeatureFn,
    get_preparsed_data: Option<HidDGetPreparsedDataFn>,
    free_preparsed_data: Option<HidDFreePreparsedDataFn>,
    get_caps: Option<HidPGetCapsFn>,
}

impl HidDll {
    fn load() -> HalResult<Self> {
        let name = to_wide_null("hid.dll");
        // SAFETY: `name` is NUL-terminated UTF-16. `LoadLibraryW` returns null on failure.
        let module = unsafe { LoadLibraryW(name.as_ptr()) };
        if module.is_null() {
            return Err(HalError::LibraryNotFound("hid.dll".to_string()));
        }

        let load_result = (|| -> HalResult<Self> {
            Ok(Self {
                module,
                get_hid_guid: resolve_proc(module, c"HidD_GetHidGuid")?,
                get_attributes: resolve_proc(module, c"HidD_GetAttributes")?,
                get_serial: resolve_proc(module, c"HidD_GetSerialNumberString")?,
                get_feature: resolve_proc(module, c"HidD_GetFeature")?,
                set_feature: resolve_proc(module, c"HidD_SetFeature")?,
                get_preparsed_data: resolve_proc(module, c"HidD_GetPreparsedData").ok(),
                free_preparsed_data: resolve_proc(module, c"HidD_FreePreparsedData").ok(),
                get_caps: resolve_proc(module, c"HidP_GetCaps").ok(),
            })
        })();

        if load_result.is_err() {
            // SAFETY: `module` was returned by `LoadLibraryW` and is not wrapped in `Self`.
            unsafe {
                FreeLibrary(module);
            }
        }

        load_result
    }
}

impl Drop for HidDll {
    fn drop(&mut self) {
        if !self.module.is_null() {
            // SAFETY: `self.module` is an owned HMODULE from `LoadLibraryW`.
            unsafe {
                FreeLibrary(self.module);
            }
        }
    }
}

fn resolve_proc<T: Copy>(module: HMODULE, name: &std::ffi::CStr) -> HalResult<T> {
    // SAFETY: `module` is a valid loaded DLL handle and `name` is a NUL-terminated ASCII symbol.
    let proc = unsafe { GetProcAddress(module, name.as_ptr().cast()) }.ok_or_else(|| {
        HalError::LibraryNotFound(format!("hid.dll!{}", name.to_string_lossy()))
    })?;
    // SAFETY: Caller supplies the matching `extern "system" fn` type `T` for `name`.
    Ok(unsafe { transmute_copy(&proc) })
}

struct DevInfoSet(HDEVINFO);

impl Drop for DevInfoSet {
    fn drop(&mut self) {
        if self.0 != 0 && self.0 != INVALID_HANDLE_VALUE as isize {
            // SAFETY: `self.0` is an owned `HDEVINFO` from `SetupDiGetClassDevsW`.
            unsafe {
                SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

struct EventGuard(HANDLE);

impl Drop for EventGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned event handle from `CreateEventW`.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

struct HidDevice(HANDLE);

impl HidDevice {
    fn open(path: &str) -> HalResult<Self> {
        let wide = to_wide_null(path);
        // SAFETY: `wide` is NUL-terminated UTF-16; `FILE_FLAG_OVERLAPPED` enables bounded waits.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
            let code = unsafe { GetLastError() };
            return Err(map_win32_error(code, format!("CreateFileW({path})")));
        }
        Ok(Self(handle))
    }

    fn wait_overlapped(
        &self,
        ov: &mut OVERLAPPED,
        event: HANDLE,
        timeout_ms: u32,
        op: &str,
    ) -> HalResult<usize> {
        // SAFETY: `event` is a valid manual-reset Win32 event handle.
        let wait_rc = unsafe { WaitForSingleObject(event, timeout_ms) };
        if wait_rc != WAIT_OBJECT_0 {
            // SAFETY: `self.0` is a valid overlapped handle; cancel pending I/O before returning.
            unsafe {
                CancelIo(self.0);
            }
            if wait_rc == WAIT_TIMEOUT {
                return Err(HalError::Other(format!("{op} timed out after {timeout_ms} ms")));
            }
            let code = unsafe { GetLastError() };
            return Err(map_win32_error(code, op));
        }

        let mut transferred = 0u32;
        // SAFETY: `self.0`, `ov`, and `transferred` are valid after `WAIT_OBJECT_0`.
        let ok = unsafe { GetOverlappedResult(self.0, ov, &mut transferred, 1) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            return Err(map_win32_error(code, op));
        }
        Ok(transferred as usize)
    }

    fn write_report_timeout(&self, report: &[u8], timeout_ms: u32) -> HalResult<()> {
        let len = u32::try_from(report.len())
            .map_err(|_| HalError::Other("HID output report exceeds u32::MAX".to_string()))?;
        // SAFETY: Creates an unnamed manual-reset event.
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            let code = unsafe { GetLastError() };
            return Err(map_win32_error(code, "CreateEventW(HID write)"));
        }
        let _event_guard = EventGuard(event);

        // SAFETY: `OVERLAPPED` is zero-initialized with `hEvent` set.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = event;
        let mut written: u32 = 0;
        // SAFETY: `self.0` is an open overlapped HID handle and `report` is valid for `len` bytes.
        let ok = unsafe { WriteFile(self.0, report.as_ptr(), len, &mut written, &mut ov) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_IO_PENDING {
                return Err(map_win32_error(code, "WriteFile(HID output report)"));
            }
            let _ = self.wait_overlapped(&mut ov, event, timeout_ms, "WriteFile(HID output report)")?;
        }
        Ok(())
    }

    fn read_report_timeout(&self, buf: &mut [u8], timeout_ms: u32) -> HalResult<usize> {
        let len = u32::try_from(buf.len())
            .map_err(|_| HalError::Other("HID input buffer exceeds u32::MAX".to_string()))?;
        // SAFETY: Creates an unnamed manual-reset event.
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            let code = unsafe { GetLastError() };
            return Err(map_win32_error(code, "CreateEventW(HID read)"));
        }
        let _event_guard = EventGuard(event);

        // SAFETY: `OVERLAPPED` is zero-initialized with `hEvent` set.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = event;
        let mut read: u32 = 0;
        // SAFETY: `self.0` is an open overlapped HID handle and `buf` is valid for `len` bytes.
        let ok = unsafe { ReadFile(self.0, buf.as_mut_ptr(), len, &mut read, &mut ov) };
        if ok != 0 {
            return Ok(read as usize);
        }
        let code = unsafe { GetLastError() };
        if code != ERROR_IO_PENDING {
            return Err(map_win32_error(code, "ReadFile(HID input report)"));
        }
        self.wait_overlapped(&mut ov, event, timeout_ms, "ReadFile(HID input report)")
    }
}

impl Drop for HidDevice {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is an owned Win32 handle from `CreateFileW`.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn map_win32_error(code: u32, context: impl Into<String>) -> HalError {
    let context = context.into();
    if code == ERROR_ACCESS_DENIED {
        HalError::AccessDenied(context)
    } else {
        HalError::Win32 { code, context }
    }
}

fn enumerate_hid_paths(hid: &HidDll) -> HalResult<Vec<String>> {
    let mut hid_guid = GUID {
        data1: 0,
        data2: 0,
        data3: 0,
        data4: [0; 8],
    };
    // SAFETY: `hid_guid` is a valid writable `GUID` on the stack.
    unsafe {
        (hid.get_hid_guid)(&mut hid_guid);
    }

    // SAFETY: `hid_guid` is initialized by `HidD_GetHidGuid`.
    let dev_info_raw = unsafe {
        SetupDiGetClassDevsW(
            &hid_guid,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    if dev_info_raw == INVALID_HANDLE_VALUE as isize || dev_info_raw == 0 {
        // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
        let code = unsafe { GetLastError() };
        return Err(map_win32_error(code, "SetupDiGetClassDevsW(HID)"));
    }
    let dev_info = DevInfoSet(dev_info_raw);

    let mut paths = Vec::new();
    let mut index: u32 = 0;

    loop {
        let mut iface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            InterfaceClassGuid: GUID {
                data1: 0,
                data2: 0,
                data3: 0,
                data4: [0; 8],
            },
            Flags: 0,
            Reserved: 0,
        };

        // SAFETY: `dev_info.0` is valid and `iface_data.cbSize` is initialized.
        let ok = unsafe {
            SetupDiEnumDeviceInterfaces(
                dev_info.0,
                ptr::null(),
                &hid_guid,
                index,
                &mut iface_data,
            )
        };
        if ok == 0 {
            // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
            let code = unsafe { GetLastError() };
            if code == ERROR_NO_MORE_ITEMS {
                break;
            }
            return Err(map_win32_error(code, "SetupDiEnumDeviceInterfaces(HID)"));
        }
        index += 1;

        let mut required_size: u32 = 0;
        // SAFETY: Querying required buffer size with null detail buffer is standard Win32 usage.
        unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_info.0,
                &iface_data,
                ptr::null_mut(),
                0,
                &mut required_size,
                ptr::null_mut(),
            );
        }
        // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
        let err = unsafe { GetLastError() };
        if err != ERROR_INSUFFICIENT_BUFFER || required_size < 6 {
            continue;
        }

        // Allocate aligned storage for `SP_DEVICE_INTERFACE_DETAIL_DATA_W`.
        let word_count = (required_size as usize).div_ceil(size_of::<u32>());
        let mut buf = vec![0u32; word_count];
        let detail_ptr = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        // SAFETY: `buf` is at least `required_size` bytes and 4-byte aligned, matching
        // `SP_DEVICE_INTERFACE_DETAIL_DATA_W` alignment; `cbSize` is 8 on 64-bit, 6 on 32-bit.
        unsafe {
            (*detail_ptr).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        }

        // SAFETY: `detail_ptr` points to `required_size` writable bytes with `cbSize` set.
        let detail_ok = unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_info.0,
                &iface_data,
                detail_ptr,
                required_size,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if detail_ok == 0 {
            continue;
        }

        // SAFETY: `DevicePath` starts at offset 4 (`cbSize` is `u32`) and is NUL-terminated
        // within `required_size` bytes.
        let path = unsafe {
            let byte_ptr = buf.as_ptr() as *const u8;
            let path_ptr = byte_ptr.add(4) as *const u16;
            let max_u16 = (required_size as usize - 4) / 2;
            let slice = std::slice::from_raw_parts(path_ptr, max_u16);
            let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            String::from_utf16_lossy(&slice[..nul_pos])
        };

        if !path.is_empty() {
            paths.push(path);
        }
    }

    Ok(paths)
}

fn read_serial_string(hid: &HidDll, dev: &HidDevice) -> String {
    let mut buf = [0u16; 128];
    let byte_len = (buf.len() * size_of::<u16>()) as u32;
    // SAFETY: `dev.0` is an open HID handle and `buf` is valid for `byte_len` writable bytes.
    let ok = unsafe { (hid.get_serial)(dev.0, buf.as_mut_ptr().cast(), byte_len) };
    if ok == 0 {
        return String::new();
    }
    let nul_pos = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..nul_pos])
}

/// Extract the 4-character hex board ID (e.g. `"0x7E12"` from `"7E1224102103"`).
pub(crate) fn parse_board_id(serial: &str) -> String {
    if serial.len() >= 4
        && let Ok(id) = u16::from_str_radix(&serial[..4], 16)
    {
        return format!("0x{id:04X}");
    }
    serial.chars().take(4).collect()
}

fn query_hid_caps(hid: &HidDll, dev: &HidDevice) -> Option<HidPCaps> {
    let get_pp = hid.get_preparsed_data?;
    let free_pp = hid.free_preparsed_data?;
    let get_caps = hid.get_caps?;
    let mut pp: *mut c_void = ptr::null_mut();
    // SAFETY: `dev.0` is an open HID handle and `pp` receives an opaque preparsed data pointer.
    if unsafe { get_pp(dev.0, &mut pp) } == 0 || pp.is_null() {
        return None;
    }
    let mut caps: HidPCaps = unsafe { std::mem::zeroed() };
    // SAFETY: `pp` is valid preparsed data and `caps` is sized for `HIDP_CAPS`.
    let status = unsafe { get_caps(pp, &mut caps) };
    // SAFETY: `pp` must be freed via `HidD_FreePreparsedData`.
    unsafe {
        free_pp(pp);
    }
    (status >= 0).then_some(caps)
}

fn open_msi_mb_hid(hid: &HidDll) -> HalResult<(String, HidDevice, HidAttributes)> {
    let paths = enumerate_hid_paths(hid)?;
    let mut fallback: Option<(String, HidDevice, HidAttributes)> = None;

    for path in paths {
        let Ok(dev) = HidDevice::open(&path) else {
            continue;
        };
        let mut attrs = HidAttributes {
            size: size_of::<HidAttributes>() as u32,
            vendor_id: 0,
            product_id: 0,
            version_number: 0,
        };
        // SAFETY: `dev.0` is an open HID handle and `attrs.size` is initialized.
        let ok = unsafe { (hid.get_attributes)(dev.0, &mut attrs) };
        if ok == 0 || attrs.vendor_id != MSI_HID_VID || attrs.product_id != MSI_HID_PID {
            continue;
        }
        if let Some(caps) = query_hid_caps(hid, &dev)
            && caps.feature_report_byte_length as usize == FEATURE_REPORT_LEN
            && caps.output_report_byte_length as usize == GLOBAL_REPORT_LEN
        {
            return Ok((path, dev, attrs));
        }
        if fallback.is_none() {
            fallback = Some((path, dev, attrs));
        }
    }

    fallback.ok_or_else(|| {
        HalError::Unsupported(format!(
            "MSI Mystic Light HID device VID_{MSI_HID_VID:04X}&PID_{MSI_HID_PID:04X} not found"
        ))
    })
}

fn get_led_global(dev: &HidDevice) -> HalResult<bool> {
    let out = build_get_led_global_report();
    dev.write_report_timeout(&out, 500)?;
    let mut input = [0u8; GLOBAL_REPORT_LEN];
    let n = dev.read_report_timeout(&mut input, 500)?;
    if n <= 11 {
        return Err(HalError::Other(format!(
            "Get_LEDGlobal input report too short ({n} bytes)"
        )));
    }
    Ok(input[11] == 1)
}

fn get_feature_report(hid: &HidDll, dev: &HidDevice) -> HalResult<[u8; FEATURE_REPORT_LEN]> {
    let mut buf = [0u8; FEATURE_REPORT_LEN];
    buf[0] = FEATURE_REPORT_ID;
    // SAFETY: `dev.0` is an open HID handle and `buf` is valid for `FEATURE_REPORT_LEN` bytes
    // with `buf[0] == FEATURE_REPORT_ID`.
    let ok = unsafe {
        (hid.get_feature)(
            dev.0,
            buf.as_mut_ptr().cast(),
            FEATURE_REPORT_LEN as u32,
        )
    };
    if ok == 0 {
        // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
        let code = unsafe { GetLastError() };
        return Err(map_win32_error(code, "HidD_GetFeature(0x52)"));
    }
    Ok(buf)
}

fn set_feature_report(
    hid: &HidDll,
    dev: &HidDevice,
    buf: &[u8; FEATURE_REPORT_LEN],
) -> HalResult<()> {
    // SAFETY: `dev.0` is an open HID handle and `buf` is valid for `FEATURE_REPORT_LEN` bytes.
    let ok = unsafe {
        (hid.set_feature)(dev.0, buf.as_ptr().cast(), FEATURE_REPORT_LEN as u32)
    };
    if ok == 0 {
        // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
        let code = unsafe { GetLastError() };
        return Err(map_win32_error(code, "HidD_SetFeature(0x52)"));
    }
    Ok(())
}

/// Build the 64-byte Output Report `0x01` for `Get_LEDGlobal` (`[0]=0x01, [1]=0xBA`, padded `0xCC`).
pub(crate) fn build_get_led_global_report() -> [u8; GLOBAL_REPORT_LEN] {
    let mut buf = [0xCCu8; GLOBAL_REPORT_LEN];
    buf[0] = REPORT_ID_GLOBAL;
    buf[1] = CMD_GET_LED_GLOBAL;
    buf
}

/// Build the 64-byte Output Report `0x01` for `Set_LEDGlobal` (`[0]=0x01, [1]=0xBB, [6]=on as u8`).
pub(crate) fn build_set_led_global_report(on: bool) -> [u8; GLOBAL_REPORT_LEN] {
    let mut buf = [0u8; GLOBAL_REPORT_LEN];
    buf[0] = REPORT_ID_GLOBAL;
    buf[1] = CMD_SET_LED_GLOBAL;
    buf[6] = u8::from(on);
    buf
}

/// Build the 64-byte Output Report `0x01` for `Gen2Control.Enable_Gen2` (`[0]=0x01, [1]=0x84, [6]=port, [7]=enable`).
pub(crate) fn build_enable_gen2_report(port: u8, enable: bool) -> [u8; GLOBAL_REPORT_LEN] {
    let mut buf = [0u8; GLOBAL_REPORT_LEN];
    buf[0] = REPORT_ID_GLOBAL;
    buf[1] = CMD_ENABLE_GEN2;
    buf[6] = port;
    buf[7] = u8::from(enable);
    buf
}

fn switch_jargb_ports_to_gen1(dev: &HidDevice) {
    for port in JARGB_GEN2_PORTS {
        let report = build_enable_gen2_report(port, false);
        if dev.write_report_timeout(&report, 250).is_ok() {
            let mut ack = [0u8; GLOBAL_REPORT_LEN];
            let _ = dev.read_report_timeout(&mut ack, 250);
        }
    }
}

/// Sets `BoardSync` combine flags (`CombineJRGB`, `OnboardSync`, `CombineJRAINBOW1/2`) and
/// clamps `JRAINBOW1/2` LED count bytes `[41]`/`[52]` per `MSI_7B10Led.cs:1128-1134, 1318-1338`.
pub(crate) fn apply_board_sync_flags(report: &mut [u8; FEATURE_REPORT_LEN]) {
    report[78] |= 0x80;
    report[82] |= 0x07;
    if report[41] > 200 {
        report[41] = 100;
    }
    if report[52] > 200 && report[52] != 37 {
        report[52] = 100;
    }
}

fn is_rainbow_mode(mode: MbLightingMode) -> bool {
    matches!(
        mode,
        MbLightingMode::Rainbow | MbLightingMode::RainbowWave | MbLightingMode::JRainbow
    )
}

/// Patch a 10-byte zone block inside the 185-byte Feature Report `0x52`, preserving bit 7 of
/// `base + 4` and bits `0..=6` of `base + 8` (including `[82]` bits `0..=5` BoardSync flags).
pub(crate) fn patch_zone_block(
    report: &mut [u8; FEATURE_REPORT_LEN],
    zone: MbZone,
    mode: MbLightingMode,
    rgb1: [u8; 3],
    rgb2: [u8; 3],
    brightness_0_10: u8,
    speed_0_2: u8,
) {
    let base = zone as usize;
    let brightness = brightness_0_10.min(10);
    let speed = speed_0_2.min(2);
    let color_sel_bit = if is_rainbow_mode(mode) { 0x00 } else { 0x80 };

    report[0] = FEATURE_REPORT_ID;
    report[base] = mode as u8;
    report[base + 1] = rgb1[0];
    report[base + 2] = rgb1[1];
    report[base + 3] = rgb1[2];
    report[base + 4] = (report[base + 4] & 0x80) | ((brightness & 0x1F) << 2) | (speed & 0x03);
    report[base + 5] = rgb2[0];
    report[base + 6] = rgb2[1];
    report[base + 7] = rgb2[2];
    report[base + 8] = (report[base + 8] & 0x7F) | color_sel_bit;
}

/// Probe the MSI motherboard Mystic Light USB HID controller (`VID_0DB0&PID_0076`).
pub fn probe_mb_hid() -> HalResult<MbHidInfo> {
    let _guard = HID_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let hid = HidDll::load()?;
    let (path, dev, attrs) = open_msi_mb_hid(&hid)?;
    let serial = read_serial_string(&hid, &dev);
    let board_id = parse_board_id(&serial);
    let global_led_on = get_led_global(&dev).ok();

    Ok(MbHidInfo {
        path,
        vid: attrs.vendor_id,
        pid: attrs.product_id,
        serial,
        board_id,
        global_led_on,
    })
}

/// Toggle the motherboard global Mystic Light LED switch (`Set_LEDGlobal`).
pub fn set_mb_global_led(on: bool) -> HalResult<()> {
    let _guard = HID_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let hid = HidDll::load()?;
    let (_path, dev, _attrs) = open_msi_mb_hid(&hid)?;
    let report = build_set_led_global_report(on);
    dev.write_report_timeout(&report, 500)?;
    let mut ack = [0u8; GLOBAL_REPORT_LEN];
    let _ = dev.read_report_timeout(&mut ack, 250);
    Ok(())
}

/// Apply lighting settings to a single motherboard Mystic Light zone via Feature Report `0x52`.
pub fn apply_mb_zone(
    zone: MbZone,
    mode: MbLightingMode,
    rgb1: [u8; 3],
    rgb2: [u8; 3],
    brightness_0_10: u8,
    speed_0_2: u8,
    save_flash: bool,
) -> HalResult<()> {
    let _guard = HID_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let hid = HidDll::load()?;
    let (_path, dev, _attrs) = open_msi_mb_hid(&hid)?;
    let mut report = get_feature_report(&hid, &dev)?;
    patch_zone_block(
        &mut report,
        zone,
        mode,
        rgb1,
        rgb2,
        brightness_0_10,
        speed_0_2,
    );
    report[SAVE_TO_FLASH_OFFSET] = u8::from(save_flash);
    set_feature_report(&hid, &dev, &report)
}

/// Apply lighting settings to all primary motherboard zones (`Jrgb1`, `Jrgb2`, `Jrainbow1`,
/// `Jrainbow2`, `OnboardLed`) in a single Feature Report `0x52` write.
pub fn apply_mb_all_zones(
    mode: MbLightingMode,
    rgb1: [u8; 3],
    rgb2: [u8; 3],
    brightness_0_10: u8,
    speed_0_2: u8,
    save_flash: bool,
) -> HalResult<()> {
    let _guard = HID_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let hid = HidDll::load()?;
    let (_path, dev, _attrs) = open_msi_mb_hid(&hid)?;
    switch_jargb_ports_to_gen1(&dev);
    let mut report = get_feature_report(&hid, &dev)?;
    for zone in PRIMARY_ALL_ZONES {
        patch_zone_block(
            &mut report,
            zone,
            mode,
            rgb1,
            rgb2,
            brightness_0_10,
            speed_0_2,
        );
    }
    apply_board_sync_flags(&mut report);
    report[SAVE_TO_FLASH_OFFSET] = u8::from(save_flash);
    set_feature_report(&hid, &dev, &report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zone_offsets_match_spec() {
        assert_eq!(MbZone::Jrgb1 as usize, 1);
        assert_eq!(MbZone::Jpipe1 as usize, 11);
        assert_eq!(MbZone::Jpipe2 as usize, 21);
        assert_eq!(MbZone::Jrainbow1 as usize, 31);
        assert_eq!(MbZone::Jrainbow2 as usize, 42);
        assert_eq!(MbZone::Jcorsair as usize, 53);
        assert_eq!(MbZone::OnboardLed as usize, 74);
        assert_eq!(MbZone::Jrgb2 as usize, 174);
    }

    #[test]
    fn patch_zone_block_encodes_colors_brightness_speed_and_preserves_flags() {
        let mut report = [0u8; FEATURE_REPORT_LEN];
        report[1 + 4] = 0x80; // bit 7 set in +4
        report[1 + 8] = 0x15; // lower bits set in +8

        patch_zone_block(
            &mut report,
            MbZone::Jrgb1,
            MbLightingMode::Steady,
            [0x11, 0x22, 0x33],
            [0x44, 0x55, 0x66],
            10,
            2,
        );

        assert_eq!(report[0], 0x52);
        assert_eq!(report[1], MbLightingMode::Steady as u8);
        assert_eq!(&report[2..5], &[0x11, 0x22, 0x33]);
        // 0x80 | (10 << 2) | 2 = 0x80 | 0x28 | 0x02 = 0xAA
        assert_eq!(report[5], 0xAA);
        assert_eq!(&report[6..9], &[0x44, 0x55, 0x66]);
        // 0x15 | 0x80 (UserDefined) = 0x95
        assert_eq!(report[9], 0x95);
    }

    #[test]
    fn patch_zone_block_clamps_brightness_and_speed() {
        let mut report = [0u8; FEATURE_REPORT_LEN];
        patch_zone_block(
            &mut report,
            MbZone::Jrgb2,
            MbLightingMode::Rainbow,
            [1, 2, 3],
            [4, 5, 6],
            99,
            99,
        );

        // Clamped: brightness=10 (0x28), speed=2 (0x02) -> 0x2A
        assert_eq!(report[174 + 4], (10 << 2) | 2);
        // Rainbow mode clears bit 7 (ColorSelection = 0)
        assert_eq!(report[174 + 8] & 0x80, 0x00);
        // Jrgb2 block fits within 0..184 (last patched byte is 174+8=182)
        assert_eq!(report[183], 0);
        assert_eq!(report[184], 0);
    }

    #[test]
    fn patch_onboard_led_preserves_byte_82_board_sync_bits() {
        let mut report = [0u8; FEATURE_REPORT_LEN];
        // Set BoardSync bits 0..=5 (0b0011_1111 = 0x3F) in byte [82] (74 + 8)
        report[82] = 0x3F;

        patch_zone_block(
            &mut report,
            MbZone::OnboardLed,
            MbLightingMode::Breathing,
            [255, 0, 128],
            [0, 255, 64],
            5,
            1,
        );

        // Bits 0..=5 must remain 0x3F, and bit 7 becomes 1 (UserDefined) -> 0xBF
        assert_eq!(report[82] & 0x3F, 0x3F);
        assert_eq!(report[82], 0xBF);

        // Switching to Rainbow clears bit 7 while preserving bits 0..=5
        patch_zone_block(
            &mut report,
            MbZone::OnboardLed,
            MbLightingMode::RainbowWave,
            [0, 0, 0],
            [0, 0, 0],
            5,
            1,
        );
        assert_eq!(report[82], 0x3F);
    }

    #[test]
    fn global_led_reports_match_spec() {
        let get_rep = build_get_led_global_report();
        assert_eq!(get_rep[0], 0x01);
        assert_eq!(get_rep[1], 0xBA);
        assert!(get_rep[2..].iter().all(|&b| b == 0xCC));

        let set_on = build_set_led_global_report(true);
        assert_eq!(set_on[0], 0x01);
        assert_eq!(set_on[1], 0xBB);
        assert_eq!(set_on[6], 1);

        let set_off = build_set_led_global_report(false);
        assert_eq!(set_off[0], 0x01);
        assert_eq!(set_off[1], 0xBB);
        assert_eq!(set_off[6], 0);
    }

    #[test]
    fn primary_all_zones_leaves_corsair_metadata_bytes_untouched() {
        let mut report = [0u8; FEATURE_REPORT_LEN];
        report[61] = 0xAA;
        report[62] = 0xBB;

        for zone in PRIMARY_ALL_ZONES {
            patch_zone_block(
                &mut report,
                zone,
                MbLightingMode::Steady,
                [10, 20, 30],
                [40, 50, 60],
                10,
                1,
            );
        }

        assert_eq!(report[61], 0xAA);
        assert_eq!(report[62], 0xBB);
    }

    #[test]
    fn enable_gen2_and_board_sync_helpers_match_spec() {
        let rep = build_enable_gen2_report(2, false);
        assert_eq!(rep[0], 0x01);
        assert_eq!(rep[1], 0x84);
        assert_eq!(rep[6], 2);
        assert_eq!(rep[7], 0);

        let mut feat = [0u8; FEATURE_REPORT_LEN];
        feat[41] = 250;
        feat[52] = 250;
        feat[82] = 0x80;
        apply_board_sync_flags(&mut feat);
        assert_eq!(feat[78] & 0x80, 0x80);
        assert_eq!(feat[82], 0x87);
        assert_eq!(feat[41], 100);
        assert_eq!(feat[52], 100);
    }

    #[test]
    fn parse_board_id_extracts_hex_prefix() {
        assert_eq!(parse_board_id("7E1224102103"), "0x7E12");
        assert_eq!(parse_board_id("7e12"), "0x7E12");
        assert_eq!(parse_board_id("AB"), "AB");
    }
}
