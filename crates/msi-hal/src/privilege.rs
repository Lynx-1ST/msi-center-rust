//! Process privilege queries, conflict detection, autostart management, and single-instance guard.

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::ProcessStatus::EnumProcesses;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE,
    REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SERVICE_TASK_NAME: &str = "MsiCenterRustService";
const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "MsiCenterRust";
const PAWNIO_SERVICE_KEY: &str = r"SYSTEM\CurrentControlSet\Services\PawnIO";

const CONFLICTING_RGB_EXES: [&str; 3] = [
    "ledkeeper2.exe",
    "mystic_light_service.exe",
    "lightkeeperservice.exe",
];

const CONFLICTING_COOLING_EXES: [&str; 2] = ["cc_engine_x64.exe", "msi.centralserver.exe"];

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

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

fn detect_processes_matching(targets: &[&str]) -> Vec<String> {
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
        if targets.contains(&lower.as_str()) {
            found.push(exe_name.to_string());
        }
    }

    found.sort_by_key(|s| s.to_ascii_lowercase());
    found.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    found
}

/// Scans running processes and returns sorted, deduplicated executable names of official MSI
/// Mystic Light components that compete with `msi-service` over USB HID, GPU I2C, and SMBus.
pub fn detect_conflicting_rgb_processes() -> Vec<String> {
    detect_processes_matching(&CONFLICTING_RGB_EXES)
}

/// Scans running processes for official MSI Center cooling engines (`CC_Engine_x64.exe`, etc.)
/// that may compete over NCT6687D Super I/O fan registers.
pub fn detect_conflicting_cooling_processes() -> Vec<String> {
    detect_processes_matching(&CONFLICTING_COOLING_EXES)
}

/// Stops official MSI Mystic Light services/processes (`Mystic_Light_Service`, `LightKeeperService`,
/// `LEDKeeper2.exe`) while leaving `MSI_Center_Service` SDK running.
pub fn stop_msi_mystic_light_services() -> Result<String, String> {
    let mut actions = Vec::new();
    for svc in ["Mystic_Light_Service", "LightKeeperService"] {
        let out = Command::new("sc.exe")
            .args(["stop", svc])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|err| format!("failed to run sc.exe stop {svc}: {err}"))?;
        if out.status.success() {
            actions.push(format!("stopped {svc}"));
        }
    }

    let kill_out = Command::new("taskkill.exe")
        .args(["/F", "/IM", "LEDKeeper2.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|err| format!("failed to run taskkill.exe: {err}"))?;
    if kill_out.status.success() {
        actions.push("killed LEDKeeper2.exe".to_string());
    }

    if actions.is_empty() {
        Ok("MSI Mystic Light services already stopped".to_string())
    } else {
        Ok(actions.join(", "))
    }
}

/// Windows autostart & kernel driver availability snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutostartStatus {
    pub service_task_installed: bool,
    pub ui_autostart_enabled: bool,
    pub pawnio_installed: bool,
}

fn reg_key_exists(root: HKEY, subkey: &str) -> bool {
    let wide = to_wide_null(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated UTF-16 and `hkey` is a valid out-pointer.
    let rc = unsafe { RegOpenKeyExW(root, wide.as_ptr(), 0, KEY_READ, &mut hkey) };
    if rc == ERROR_SUCCESS {
        // SAFETY: `hkey` was opened by `RegOpenKeyExW`.
        unsafe { RegCloseKey(hkey) };
        true
    } else {
        false
    }
}

fn reg_value_exists(root: HKEY, subkey: &str, value: &str) -> bool {
    let wide_sub = to_wide_null(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: `wide_sub` is NUL-terminated UTF-16 and `hkey` is a valid out-pointer.
    if unsafe { RegOpenKeyExW(root, wide_sub.as_ptr(), 0, KEY_READ, &mut hkey) } != ERROR_SUCCESS {
        return false;
    }
    let wide_val = to_wide_null(value);
    let mut val_type = 0u32;
    let mut data_len = 0u32;
    // SAFETY: `hkey` is open; null data pointer queries value existence/size.
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            wide_val.as_ptr(),
            std::ptr::null(),
            &mut val_type,
            std::ptr::null_mut(),
            &mut data_len,
        )
    };
    // SAFETY: `hkey` is owned by this function.
    unsafe { RegCloseKey(hkey) };
    rc == ERROR_SUCCESS
}

/// Queries Scheduled Task (`MsiCenterRustService`), `HKCU\...\Run`, and PawnIO service presence.
pub fn query_autostart_status() -> AutostartStatus {
    let service_task_installed = Command::new("schtasks.exe")
        .args(["/Query", "/TN", SERVICE_TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    let ui_autostart_enabled = reg_value_exists(HKEY_CURRENT_USER, RUN_KEY_PATH, RUN_VALUE_NAME);
    let pawnio_installed = reg_key_exists(HKEY_LOCAL_MACHINE, PAWNIO_SERVICE_KEY);

    AutostartStatus {
        service_task_installed,
        ui_autostart_enabled,
        pawnio_installed,
    }
}

/// Installs or removes the elevated logon Scheduled Task for `msi-service.exe`.
pub fn set_service_autostart_task(enable: bool, service_exe: &Path) -> Result<(), String> {
    if enable {
        let cmd = format!("\"{}\"", service_exe.display());
        let out = Command::new("schtasks.exe")
            .args([
                "/Create",
                "/TN",
                SERVICE_TASK_NAME,
                "/SC",
                "ONLOGON",
                "/RL",
                "HIGHEST",
                "/F",
                "/TR",
                &cmd,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|err| format!("failed to run schtasks.exe: {err}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!("schtasks /Create failed: {}", stderr.trim()));
        }
        Ok(())
    } else {
        let out = Command::new("schtasks.exe")
            .args(["/Delete", "/TN", SERVICE_TASK_NAME, "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|err| format!("failed to run schtasks.exe: {err}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if !stderr.to_ascii_lowercase().contains("cannot find") {
                return Err(format!("schtasks /Delete failed: {}", stderr.trim()));
            }
        }
        Ok(())
    }
}

/// Enables or disables per-user `HKCU\...\Run` autostart for `msi-ui.exe`.
pub fn set_ui_autostart(enable: bool, ui_exe: &Path, minimized: bool) -> Result<(), String> {
    let wide_sub = to_wide_null(RUN_KEY_PATH);
    let mut hkey: HKEY = std::ptr::null_mut();
    let mut disp = 0u32;
    // SAFETY: `wide_sub` is NUL-terminated UTF-16 and `hkey`/`disp` are valid out-pointers.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide_sub.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            std::ptr::null(),
            &mut hkey,
            &mut disp,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(format!("RegCreateKeyExW failed (Win32 error {rc})"));
    }

    let wide_name = to_wide_null(RUN_VALUE_NAME);
    let result = if enable {
        let value = if minimized {
            format!("\"{}\" --minimized", ui_exe.display())
        } else {
            format!("\"{}\"", ui_exe.display())
        };
        let wide_val = to_wide_null(&value);
        let byte_len = (wide_val.len() * 2) as u32;
        // SAFETY: `hkey` is open for `KEY_WRITE`, and `wide_val` is valid for `byte_len` bytes.
        let set_rc = unsafe {
            RegSetValueExW(
                hkey,
                wide_name.as_ptr(),
                0,
                REG_SZ,
                wide_val.as_ptr().cast::<u8>(),
                byte_len,
            )
        };
        if set_rc == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("RegSetValueExW failed (Win32 error {set_rc})"))
        }
    } else {
        // SAFETY: `hkey` is open for `KEY_WRITE` and `wide_name` is NUL-terminated UTF-16.
        let del_rc = unsafe { RegDeleteValueW(hkey, wide_name.as_ptr()) };
        if del_rc == ERROR_SUCCESS || del_rc == 2 {
            Ok(())
        } else {
            Err(format!("RegDeleteValueW failed (Win32 error {del_rc})"))
        }
    };

    // SAFETY: `hkey` is owned by this function.
    unsafe { RegCloseKey(hkey) };
    result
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
