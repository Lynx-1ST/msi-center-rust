//! PawnIO kernel driver interface (`\Device\PawnIO` opened via `ntdll!NtOpenFile`).

use std::ffi::c_void;
use std::mem::{size_of, transmute_copy};
use std::ptr;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, GENERIC_READ,
    GENERIC_WRITE, GetLastError, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree, WAIT_ABANDONED,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

use crate::{HalError, HalResult};

/// Embedded PawnIO module for Super I/O (`0x4E/0x4F`) and EC (`0xA25/0xA26`) access.
pub const MOD_LPCIO: &[u8] = include_bytes!("../assets/pawnio/LpcIO.bin");
/// Embedded PawnIO module for AMD Family 17h/19h SMN & MSR access.
pub const MOD_AMD_FAMILY17: &[u8] = include_bytes!("../assets/pawnio/AMDFamily17.bin");
/// Embedded PawnIO module for AMD Ryzen SMU PM table & mailbox access.
pub const MOD_RYZEN_SMU: &[u8] = include_bytes!("../assets/pawnio/RyzenSMU.bin");
/// Embedded PawnIO module for AMD PIIX4 SMBus access.
pub const MOD_SMBUS_PIIX4: &[u8] = include_bytes!("../assets/pawnio/SmbusPIIX4.bin");

/// Win32 global mutex serializing ISA/Super I/O bus accesses.
pub const MUTEX_ISA_BUS: &str = "Global\\Access_ISABUS.HTP.Method";
/// Win32 global mutex serializing PCI/SMN config space accesses.
pub const MUTEX_PCI: &str = "Global\\Access_PCI";
/// Win32 global mutex serializing SMBus controller accesses.
pub const MUTEX_SMBUS: &str = "Global\\Access_SMBUS.HTP.Method";

const PAWNIO_NT_DEVICE_PATH: &str = r"\Device\PawnIO";
const IOCTL_PIO_LOAD_BINARY: u32 = 0xA1B2_2084;
const IOCTL_PIO_EXECUTE_FN: u32 = 0xA1B2_2104;
const FN_NAME_SLOT_BYTES: usize = 32;

const STATUS_ACCESS_DENIED: i32 = 0xC000_0022u32 as i32;
const STATUS_OBJECT_NAME_NOT_FOUND: i32 = 0xC000_0034u32 as i32;
const STATUS_OBJECT_PATH_NOT_FOUND: i32 = 0xC000_003Au32 as i32;

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: HANDLE,
    object_name: *const UnicodeString,
    attributes: u32,
    security_descriptor: *const c_void,
    security_quality_of_service: *const c_void,
}

#[repr(C)]
#[derive(Default)]
struct IoStatusBlock {
    status: i32,
    information: usize,
}

type NtOpenFileFn = unsafe extern "system" fn(
    file_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const ObjectAttributes,
    io_status_block: *mut IoStatusBlock,
    share_access: u32,
    open_options: u32,
) -> i32;

type RtlNtStatusToDosErrorFn = unsafe extern "system" fn(status: i32) -> u32;

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn map_win32_error(code: u32, context: impl Into<String>) -> HalError {
    let context = context.into();
    match code {
        ERROR_ACCESS_DENIED => HalError::AccessDenied(context),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => HalError::DriverUnavailable(context),
        _ => HalError::Win32 { code, context },
    }
}

/// Encode a PawnIO `IOCTL_PIO_EXECUTE_FN` input buffer:
/// 32-byte zero-padded ASCII function name followed by little-endian `u64` inputs.
pub(crate) fn encode_execute_input(fn_name: &str, inputs: &[u64]) -> HalResult<Vec<u8>> {
    if fn_name.len() > FN_NAME_SLOT_BYTES - 1 {
        return Err(HalError::Other(format!(
            "PawnIO function name exceeds 31 bytes: {fn_name}"
        )));
    }
    if !fn_name.is_ascii() || fn_name.bytes().any(|b| b == 0) {
        return Err(HalError::Other(format!(
            "PawnIO function name must be non-NUL ASCII: {fn_name}"
        )));
    }

    let mut buf = vec![0u8; FN_NAME_SLOT_BYTES + inputs.len() * 8];
    buf[..fn_name.len()].copy_from_slice(fn_name.as_bytes());
    for (idx, val) in inputs.iter().enumerate() {
        let offset = FN_NAME_SLOT_BYTES + idx * 8;
        buf[offset..offset + 8].copy_from_slice(&val.to_le_bytes());
    }
    Ok(buf)
}

/// Owned handle to the PawnIO kernel device (`\\?\GLOBALROOT\Device\PawnIO`).
#[derive(Debug)]
pub struct PawnIoHandle {
    handle: HANDLE,
}

// SAFETY: Win32 device handles are process-wide and safe to move across threads under exclusive access.
unsafe impl Send for PawnIoHandle {}

impl PawnIoHandle {
    /// Open a handle to the PawnIO kernel driver via `ntdll.dll!NtOpenFile(\Device\PawnIO)`,
    /// matching `PawnIOLib.dll!pawnio_open`.
    pub fn open() -> HalResult<Self> {
        let ntdll_name = to_wide_null("ntdll.dll");
        // SAFETY: `ntdll.dll` is always loaded in every Win32 process and `ntdll_name` is NUL-terminated.
        let ntdll = unsafe { GetModuleHandleW(ntdll_name.as_ptr()) };
        if ntdll.is_null() {
            return Err(HalError::LibraryNotFound("ntdll.dll".to_string()));
        }

        // SAFETY: `NtOpenFile` and `RtlNtStatusToDosError` are standard `ntdll.dll` exports.
        let (nt_open_file, rtl_to_dos) = unsafe {
            let open_ptr = GetProcAddress(ntdll, c"NtOpenFile".as_ptr().cast()).ok_or_else(|| {
                HalError::LibraryNotFound("ntdll.dll!NtOpenFile not found".to_string())
            })?;
            let dos_ptr =
                GetProcAddress(ntdll, c"RtlNtStatusToDosError".as_ptr().cast()).ok_or_else(|| {
                    HalError::LibraryNotFound(
                        "ntdll.dll!RtlNtStatusToDosError not found".to_string(),
                    )
                })?;
            (
                transmute_copy::<_, NtOpenFileFn>(&open_ptr),
                transmute_copy::<_, RtlNtStatusToDosErrorFn>(&dos_ptr),
            )
        };

        let utf16_no_nul: Vec<u16> = PAWNIO_NT_DEVICE_PATH.encode_utf16().collect();
        let mut wide_null = utf16_no_nul.clone();
        wide_null.push(0);

        let unicode_str = UnicodeString {
            length: (utf16_no_nul.len() * 2) as u16,
            maximum_length: (wide_null.len() * 2) as u16,
            buffer: wide_null.as_ptr(),
        };
        let oa = ObjectAttributes {
            length: size_of::<ObjectAttributes>() as u32,
            root_directory: ptr::null_mut(),
            object_name: &unicode_str,
            attributes: 0,
            security_descriptor: ptr::null(),
            security_quality_of_service: ptr::null(),
        };
        let mut iosb = IoStatusBlock::default();
        let mut handle: HANDLE = ptr::null_mut();

        const SYNCHRONIZE: u32 = 0x0010_0000;
        const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;

        // SAFETY: `handle`, `oa`, `unicode_str`, `wide_null`, and `iosb` are valid on the stack
        // for the duration of `NtOpenFile`.
        let status = unsafe {
            nt_open_file(
                &mut handle,
                SYNCHRONIZE | GENERIC_READ | GENERIC_WRITE,
                &oa,
                &mut iosb,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_SYNCHRONOUS_IO_NONALERT,
            )
        };

        if status < 0 {
            return Err(match status {
                STATUS_ACCESS_DENIED => {
                    HalError::AccessDenied(r"NtOpenFile(\Device\PawnIO)".to_string())
                }
                STATUS_OBJECT_NAME_NOT_FOUND | STATUS_OBJECT_PATH_NOT_FOUND => {
                    HalError::DriverUnavailable(r"NtOpenFile(\Device\PawnIO)".to_string())
                }
                _ => {
                    // SAFETY: `rtl_to_dos` takes any `NTSTATUS` value and returns a Win32 error code.
                    let win32_code = unsafe { rtl_to_dos(status) };
                    HalError::Win32 {
                        code: win32_code,
                        context: format!(
                            r"NtOpenFile(\Device\PawnIO) NTSTATUS={:#010x}",
                            status as u32
                        ),
                    }
                }
            });
        }

        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(HalError::DriverUnavailable(
                r"NtOpenFile(\Device\PawnIO) returned null handle".to_string(),
            ));
        }

        Ok(Self { handle })
    }

    /// Load a compiled PawnIO module binary into this handle's session.
    pub fn load_binary(&self, bin: &[u8]) -> HalResult<()> {
        let in_len = u32::try_from(bin.len())
            .map_err(|_| HalError::Other("PawnIO binary exceeds u32::MAX bytes".into()))?;
        let mut bytes_returned: u32 = 0;

        // SAFETY: `self.handle` is a valid open device handle, `bin` is valid for `in_len`
        // bytes, output buffer is null with size 0, and `bytes_returned` is a valid stack `u32`.
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_PIO_LOAD_BINARY,
                bin.as_ptr() as *const c_void,
                in_len,
                ptr::null_mut(),
                0,
                &mut bytes_returned,
                ptr::null_mut(),
            )
        };

        if ok == 0 {
            // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
            let code = unsafe { GetLastError() };
            return Err(map_win32_error(code, "DeviceIoControl(IOCTL_PIO_LOAD_BINARY)"));
        }

        Ok(())
    }

    /// Execute a named function exported by the currently loaded PawnIO module.
    pub fn execute(
        &self,
        fn_name: &str,
        inputs: &[u64],
        max_outputs: usize,
    ) -> HalResult<Vec<u64>> {
        let in_buf = encode_execute_input(fn_name, inputs)?;
        let in_len = u32::try_from(in_buf.len())
            .map_err(|_| HalError::Other("PawnIO input buffer exceeds u32::MAX bytes".into()))?;

        let out_byte_len = max_outputs
            .checked_mul(8)
            .ok_or_else(|| HalError::Other("PawnIO output buffer size overflow".into()))?;
        let out_len_u32 = u32::try_from(out_byte_len)
            .map_err(|_| HalError::Other("PawnIO output buffer exceeds u32::MAX bytes".into()))?;

        let mut out_buf = vec![0u8; out_byte_len];
        let out_ptr = if out_buf.is_empty() {
            ptr::null_mut()
        } else {
            out_buf.as_mut_ptr() as *mut c_void
        };
        let mut bytes_returned: u32 = 0;

        // SAFETY: `self.handle` is valid, `in_buf` is valid for `in_len` bytes,
        // `out_ptr` is either null (when `out_len_u32 == 0`) or valid for `out_len_u32`
        // writable bytes, and `bytes_returned` is a valid stack `u32`.
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_PIO_EXECUTE_FN,
                in_buf.as_ptr() as *const c_void,
                in_len,
                out_ptr,
                out_len_u32,
                &mut bytes_returned,
                ptr::null_mut(),
            )
        };

        if ok == 0 {
            // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
            let code = unsafe { GetLastError() };
            return Err(map_win32_error(
                code,
                format!("DeviceIoControl(IOCTL_PIO_EXECUTE_FN: {fn_name})"),
            ));
        }

        let valid_bytes = (bytes_returned as usize).min(out_buf.len());
        let count = valid_bytes / 8;
        let mut results = Vec::with_capacity(count);
        for &chunk in out_buf[..count * 8].as_chunks::<8>().0 {
            results.push(u64::from_le_bytes(chunk));
        }

        Ok(results)
    }
}

impl Drop for PawnIoHandle {
    fn drop(&mut self) {
        if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
            // SAFETY: `self.handle` is an owned Win32 handle opened by `CreateFileW`
            // and is closed exactly once on drop.
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

/// RAII guard for a named Win32 global mutex (`Global\Access_*`).
#[derive(Debug)]
pub struct GlobalMutexGuard {
    handle: HANDLE,
}

unsafe extern "system" {
    fn OpenMutexW(dwDesiredAccess: u32, bInheritHandle: i32, lpName: *const u16) -> HANDLE;
}

impl GlobalMutexGuard {
    /// Open or create the named Win32 mutex and wait up to `timeout_ms` to acquire it.
    pub fn acquire(name: &str, timeout_ms: u32) -> HalResult<Self> {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const MUTEX_MODIFY_STATE: u32 = 0x0000_0001;
        const MUTEX_SDDL: &str = "D:(A;;0x00100001;;;AU)(A;;GA;;;SY)(A;;GA;;;BA)";

        let wide_name = to_wide_null(name);

        // First try opening an existing mutex with minimal synchronize/modify rights so
        // mutexes created by SYSTEM/HWiNFO/MSI Center do not fail with ERROR_ACCESS_DENIED.
        // SAFETY: `wide_name` is NUL-terminated UTF-16.
        let mut handle =
            unsafe { OpenMutexW(SYNCHRONIZE | MUTEX_MODIFY_STATE, 0, wide_name.as_ptr()) };

        if handle.is_null() {
            let sddl_wide = to_wide_null(MUTEX_SDDL);
            let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
            // SAFETY: `sddl_wide` is NUL-terminated UTF-16 and `sd` receives a LocalAlloc SD.
            let sd_ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl_wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    ptr::null_mut(),
                )
            };
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: if sd_ok != 0 { sd } else { ptr::null_mut() },
                bInheritHandle: 0,
            };
            let sa_ptr: *const SECURITY_ATTRIBUTES = if sd_ok != 0 { &sa } else { ptr::null() };
            // SAFETY: `wide_name` is NUL-terminated UTF-16 and `sa_ptr` is null or valid.
            handle = unsafe { CreateMutexW(sa_ptr, 0, wide_name.as_ptr()) };
            if sd_ok != 0 && !sd.is_null() {
                // SAFETY: `sd` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
                unsafe {
                    LocalFree(sd as HLOCAL);
                }
            }
        }

        if handle.is_null() {
            // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
            let code = unsafe { GetLastError() };
            return Err(map_win32_error(code, format!("CreateMutexW({name})")));
        }

        // SAFETY: `handle` is a valid Win32 mutex handle from `CreateMutexW`.
        let wait_rc = unsafe { WaitForSingleObject(handle, timeout_ms) };
        if wait_rc == WAIT_OBJECT_0 || wait_rc == WAIT_ABANDONED {
            return Ok(Self { handle });
        }

        // SAFETY: `GetLastError` reads the calling thread's last error before closing `handle`.
        let err = if wait_rc == WAIT_TIMEOUT {
            HalError::Other(format!("timed out waiting for mutex {name} ({timeout_ms} ms)"))
        } else {
            let code = unsafe { GetLastError() };
            map_win32_error(code, format!("WaitForSingleObject({name})"))
        };

        // SAFETY: `handle` was not wrapped in `Self`, so close it on the error path.
        unsafe {
            CloseHandle(handle);
        }

        Err(err)
    }
}

impl Drop for GlobalMutexGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` is owned by this guard and currently acquired by this thread;
            // we release ownership and close the handle exactly once.
            unsafe {
                ReleaseMutex(self.handle);
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_execute_input_pads_fn_name_and_encodes_le_u64() {
        let buf = encode_execute_input("ioctl_read_smn", &[0x0005_9800, 0x1234_5678_9ABC_DEF0])
            .expect("valid function name should encode");
        assert_eq!(buf.len(), 32 + 16);
        assert_eq!(&buf[..14], b"ioctl_read_smn");
        assert!(buf[14..32].iter().all(|&b| b == 0));
        assert_eq!(&buf[32..40], &0x0005_9800u64.to_le_bytes());
        assert_eq!(&buf[40..48], &0x1234_5678_9ABC_DEF0u64.to_le_bytes());
    }

    #[test]
    fn encode_execute_input_rejects_name_over_31_bytes() {
        let long_name = "a".repeat(32);
        let err = encode_execute_input(&long_name, &[]).unwrap_err();
        assert!(matches!(err, HalError::Other(_)));
    }

    #[test]
    fn encode_execute_input_allows_31_byte_name() {
        let max_name = "a".repeat(31);
        let buf = encode_execute_input(&max_name, &[]).expect("31-byte name should succeed");
        assert_eq!(buf.len(), 32);
        assert_eq!(buf[31], 0);
    }

    #[test]
    fn embedded_pawnio_binaries_are_non_empty() {
        assert!(!MOD_LPCIO.is_empty());
        assert!(!MOD_AMD_FAMILY17.is_empty());
        assert!(!MOD_RYZEN_SMU.is_empty());
        assert!(!MOD_SMBUS_PIIX4.is_empty());
    }

    #[test]
    fn object_attributes_size_matches_x64_ntopenfile_0x30() {
        assert_eq!(size_of::<ObjectAttributes>(), 0x30);
    }
}
