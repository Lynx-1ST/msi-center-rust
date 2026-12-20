//! Process privilege queries, RGB conflict detection, and single-instance guard.

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::ProcessStatus::EnumProcesses;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

const CONFLICTING_RGB_EXES: [&str; 3] = [
    "ledkeeper2.exe",
    "mystic_light_service.exe",
    "lightkeeperservice.exe",
];

/// Returns `true` when the current process token is elevated (Administrator).
pub fn is_process_elevated() -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle; `token` is a valid out-pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }

    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned = 0u32;
    // SAFETY: `token` was opened with TOKEN_QUERY and `elevation` is sized for `TokenElevation`.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    };
    // SAFETY: `token` is a valid handle owned by this function.
    unsafe { CloseHandle(token) };

    ok != 0 && elevation.TokenIsElevated != 0
}

/// Scans running processes and returns sorted, deduplicated executable names of official MSI
/// Mystic Light components that compete with `msi-service` over USB HID, GPU I2C, and SMBus.
pub fn detect_conflicting_rgb_processes() -> Vec<String> {
    let mut pids = vec![0u32; 2048];
    let mut bytes_returned = 0u32;

    for _ in 0..2 {
        let buf_bytes = (pids.len() * size_of::<u32>()) as u32;
        // SAFETY: `pids` is writable for `buf_bytes` bytes and `bytes_returned` is a valid out-pointer.
        let ok = unsafe { EnumProcesses(pids.as_mut_ptr(), buf_bytes, &mut bytes_returned) };
        if ok == 0 {
            return Vec::new();
        }
        let count = (bytes_returned as usize) / size_of::<u32>();
        if count < pids.len() {
            pids.truncate(count);
            break;
        }
        pids.resize(pids.len() * 2, 0);
    }

    let mut found = Vec::new();
    let mut name_buf = vec![0u16; 512];

    for pid in pids {
        if pid == 0 {
            continue;
        }
        // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` is read-only.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            continue;
        }

        let mut len = name_buf.len() as u32;
        // SAFETY: `handle` is valid and `name_buf` has capacity `len` UTF-16 code units.
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, name_buf.as_mut_ptr(), &mut len) };
        // SAFETY: `handle` is owned by this loop iteration.
        unsafe { CloseHandle(handle) };

        if ok == 0 || len == 0 {
            continue;
        }

        let full_path = String::from_utf16_lossy(&name_buf[..len as usize]);
        let exe_name = full_path
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&full_path);
        let lower = exe_name.to_ascii_lowercase();
        if CONFLICTING_RGB_EXES.contains(&lower.as_str()) {
            found.push(exe_name.to_string());
        }
    }

    found.sort_by_key(|s| s.to_ascii_lowercase());
    found.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    found
}

/// Named Win32 mutex guard ensuring only one instance of a desktop UI runs at a time.
pub struct SingleInstanceGuard(HANDLE);

// SAFETY: The underlying Win32 mutex handle is closed only when `SingleInstanceGuard` drops.
unsafe impl Send for SingleInstanceGuard {}

impl SingleInstanceGuard {
    /// Attempts to acquire a named Win32 mutex; returns `None` if another instance already holds it.
    pub fn acquire(name: &str) -> Option<Self> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is NUL-terminated UTF-16; security attributes are null.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: `GetLastError` checks whether `CreateMutexW` opened an existing mutex.
        let err = unsafe { GetLastError() };
        if err == ERROR_ALREADY_EXISTS {
            // SAFETY: `handle` is a valid handle that must be closed before returning `None`.
            unsafe { CloseHandle(handle) };
            return None;
        }
        Some(Self(handle))
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned Win32 mutex handle.
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_guard_blocks_duplicate_until_dropped() {
        let unique = format!(
            "Local\\MsiCenterRustTestMutex_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        );
        let guard1 = SingleInstanceGuard::acquire(&unique).expect("first acquire should succeed");
        assert!(
            SingleInstanceGuard::acquire(&unique).is_none(),
            "second acquire while held should fail"
        );
        drop(guard1);
        assert!(
            SingleInstanceGuard::acquire(&unique).is_some(),
            "acquire after drop should succeed"
        );
    }
}
