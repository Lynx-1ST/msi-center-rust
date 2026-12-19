//! Privileged Windows Named Pipe service for MSI Center Rust (`msi-service`).

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use msi_core::cooling::{CoolingConfig, FAN_CHANNEL_COUNT, FanControlMode, FrozrAiMode};
use msi_core::ipc::{
    self, PIPE_NAME, ServiceRequest, ServiceResponse, load_cooling_config,
    load_mystic_light_config, save_cooling_config, save_mystic_light_config,
};
use msi_core::mystic_light::{self, MysticLightConfig};
use msi_core::{HardwareSnapshot, collect_hardware_snapshot};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
    LocalFree, TRUE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    FlushFileBuffers, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

/// Allows Authenticated Users read/write, LocalSystem and Builtin Administrators full control.
const PIPE_SDDL: &str = "D:(A;;GRGW;;;AU)(A;;GA;;;SY)(A;;GA;;;BA)";
const PIPE_BUFFER_BYTES: u32 = 65_536;
const MAX_REQUEST_BYTES: usize = 1024 * 1024;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

unsafe extern "system" {
    fn SetConsoleCtrlHandler(
        handler_routine: Option<unsafe extern "system" fn(ctrl_type: u32) -> i32>,
        add: i32,
    ) -> i32;
}

/// Console control handler that signals graceful shutdown on Ctrl+C / Ctrl+Break / Close.
unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> i32 {
    SHUTDOWN.store(true, Ordering::SeqCst);
    TRUE
}

struct OwnedPipeHandle(HANDLE);

impl Drop for OwnedPipeHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is an owned Win32 pipe handle returned by `CreateNamedPipeW`.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

struct OwnedSecurityDescriptor(PSECURITY_DESCRIPTOR);

impl Drop for OwnedSecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`
            // and must be released with `LocalFree` exactly once.
            unsafe {
                LocalFree(self.0 as HLOCAL);
            }
        }
    }
}

struct ServiceState {
    config_dir: PathBuf,
    cooling: CoolingConfig,
    mystic_light: MysticLightConfig,
    cached_monitor: HardwareSnapshot,
    fan_control_active: bool,
    cooler_boost_until: Option<Instant>,
    last_fan_temps: [f32; FAN_CHANNEL_COUNT],
    last_fan_duties: [u8; FAN_CHANNEL_COUNT],
}

impl ServiceState {
    fn new(config_dir: PathBuf) -> Self {
        let cooling = load_cooling_config(&config_dir);
        let mystic_light = load_mystic_light_config(&config_dir);
        let cached_monitor = collect_hardware_snapshot();

        Self {
            config_dir,
            cooling,
            mystic_light,
            cached_monitor,
            fan_control_active: false,
            cooler_boost_until: None,
            last_fan_temps: [f32::NAN; FAN_CHANNEL_COUNT],
            last_fan_duties: [0; FAN_CHANNEL_COUNT],
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn default_config_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("data")))
        .unwrap_or_else(|| PathBuf::from("data"))
}

fn parse_config_dir_arg() -> Result<PathBuf, String> {
    let mut args = std::env::args().skip(1);
    let mut config_dir = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config-dir" => {
                let value = args
                    .next()
                    .ok_or_else(|| String::from("--config-dir requires a directory path"))?;
                config_dir = Some(PathBuf::from(value));
            }
            "--help" | "-h" => {
                println!("Usage: msi-service [--config-dir <path>]");
                std::process::exit(0);
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }

    Ok(config_dir.unwrap_or_else(default_config_dir))
}

fn build_pipe_security_descriptor() -> Result<OwnedSecurityDescriptor, String> {
    let sddl_wide = to_wide_null(PIPE_SDDL);
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();

    // SAFETY: `sddl_wide` is NUL-terminated UTF-16 and `sd` is a valid out-pointer.
    // On success, `sd` is wrapped in `OwnedSecurityDescriptor` for `LocalFree` cleanup.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_wide.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        )
    };

    if ok == 0 || sd.is_null() {
        // SAFETY: `GetLastError` reads the calling thread's Win32 last-error code.
        let err = unsafe { GetLastError() };
        return Err(format!(
            "ConvertStringSecurityDescriptorToSecurityDescriptorW failed (Win32 error {err})"
        ));
    }

    Ok(OwnedSecurityDescriptor(sd))
}

fn create_named_pipe_instance(
    pipe_name_wide: &[u16],
    sd: &OwnedSecurityDescriptor,
) -> Result<OwnedPipeHandle, String> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };

    // SAFETY: `pipe_name_wide` is NUL-terminated UTF-16 and `sa` points to a live
    // `SECURITY_ATTRIBUTES` with a valid security descriptor for the duration of this call.
    let handle = unsafe {
        CreateNamedPipeW(
            pipe_name_wide.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            PIPE_BUFFER_BYTES,
            PIPE_BUFFER_BYTES,
            0,
            &sa,
        )
    };

    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        // SAFETY: `GetLastError` reads the calling thread's Win32 last-error code.
        let err = unsafe { GetLastError() };
        return Err(format!("CreateNamedPipeW failed (Win32 error {err})"));
    }

    Ok(OwnedPipeHandle(handle))
}

fn read_line_from_pipe(handle: HANDLE) -> Result<Option<String>, String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0_u8; 1024];

    loop {
        let mut bytes_read: u32 = 0;
        // SAFETY: `handle` is a connected pipe handle, `chunk` is a valid mutable byte
        // buffer of `chunk.len()` bytes, and `bytes_read` is a valid out-pointer.
        let ok = unsafe {
            ReadFile(
                handle,
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                &mut bytes_read,
                ptr::null_mut(),
            )
        };

        if ok == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }

        if bytes_read == 0 {
            break;
        }

        let slice = &chunk[..bytes_read as usize];
        if let Some(newline_pos) = slice.iter().position(|&b| b == b'\n') {
            buf.extend_from_slice(&slice[..newline_pos]);
            break;
        }

        buf.extend_from_slice(slice);
        if buf.len() >= MAX_REQUEST_BYTES {
            return Err(String::from("request exceeded maximum size limit"));
        }
    }

    if buf.is_empty() {
        return Ok(None);
    }

    let text = String::from_utf8(buf)
        .map_err(|err| format!("request payload is not valid UTF-8: {err}"))?;
    Ok(Some(text))
}

fn write_response_to_pipe(handle: HANDLE, resp: &ServiceResponse) -> Result<(), String> {
    let mut payload =
        serde_json::to_string(resp).map_err(|err| format!("failed to serialize response: {err}"))?;
    payload.push('\n');

    let bytes = payload.as_bytes();
    let mut offset = 0;

    while offset < bytes.len() {
        let mut written: u32 = 0;
        let remaining = &bytes[offset..];
        // SAFETY: `handle` is a connected pipe handle, `remaining` is a valid readable
        // byte slice, and `written` is a valid out-pointer.
        let ok = unsafe {
            WriteFile(
                handle,
                remaining.as_ptr(),
                remaining.len() as u32,
                &mut written,
                ptr::null_mut(),
            )
        };

        if ok == 0 {
            // SAFETY: `GetLastError` reads the calling thread's Win32 last-error code.
            let err = unsafe { GetLastError() };
            return Err(format!("WriteFile failed (Win32 error {err})"));
        }
        offset += written as usize;
    }

    // SAFETY: `handle` is a valid open pipe handle.
    unsafe {
        FlushFileBuffers(handle);
    }

    Ok(())
}

fn resolve_temp_source(snap: &HardwareSnapshot, source: &str) -> Option<f32> {
    let norm = source.trim().to_ascii_uppercase();
    if norm == "CPU" {
        return snap.cpu.as_ref().and_then(|c| c.temp_c);
    }
    if norm == "GPU" {
        return snap.gpu.as_ref().map(|g| g.temp_c as f32);
    }
    if let Some(sio) = &snap.superio
        && let Some(temp) = sio
            .temps
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(source.trim()))
    {
        return Some(temp.celsius);
    }
    snap.cpu.as_ref().and_then(|c| c.temp_c)
}

fn apply_static_cooling_profile(state: &mut ServiceState) -> Result<(), String> {
    let active_idx = state
        .cooling
        .active_profile
        .min(state.cooling.profiles.len().saturating_sub(1));
    let profile = state.cooling.profiles[active_idx].clone();

    let mut any_manual_or_smart = false;
    for (ch, mode) in profile.fans.iter().enumerate() {
        match mode {
            FanControlMode::Bios => {
                msi_core::set_fan_bios_auto(ch).map_err(|err| err.to_string())?;
            }
            FanControlMode::Manual(duty) => {
                msi_core::apply_fan_manual(ch, *duty).map_err(|err| err.to_string())?;
                any_manual_or_smart = true;
            }
            FanControlMode::Smart(_) => {
                any_manual_or_smart = true;
            }
        }
    }

    if !matches!(profile.frozr_ai, FrozrAiMode::Off) && profile.frozr_sys_fan_mask != 0 {
        any_manual_or_smart = true;
    }

    state.fan_control_active = any_manual_or_smart;

    if profile.gpu.zero_frozr {
        msi_core::set_gpu_zero_frozr(true).map_err(|err| err.to_string())?;
    }

    Ok(())
}

fn handle_request(state: &Arc<Mutex<ServiceState>>, req: ServiceRequest) -> ServiceResponse {
    match req {
        ServiceRequest::Ping => ServiceResponse::ok_json(&"pong"),
        ServiceRequest::GetMonitor => {
            let guard = match state.lock() {
                Ok(g) => g,
                Err(_) => return ServiceResponse::err("service state lock poisoned"),
            };
            ServiceResponse::ok_json(&guard.cached_monitor)
        }
        ServiceRequest::GetDiagnosis => {
            let diag = msi_core::collect_system_diagnosis();
            ServiceResponse::ok_json(&diag)
        }
        ServiceRequest::FreeMemory => match msi_core::free_up_memory() {
            Ok(res) => ServiceResponse::ok_json(&res),
            Err(err) => ServiceResponse::err(err.to_string()),
        },
        ServiceRequest::CleanupDisk => match msi_core::launch_disk_cleanup() {
            Ok(()) => ServiceResponse::ok_empty(),
            Err(err) => ServiceResponse::err(err.to_string()),
        },
        ServiceRequest::GetCoolingConfig => {
            let guard = match state.lock() {
                Ok(g) => g,
                Err(_) => return ServiceResponse::err("service state lock poisoned"),
            };
            ServiceResponse::ok_json(&guard.cooling)
        }
        ServiceRequest::SaveCoolingConfig(cfg) => {
            let mut guard = match state.lock() {
                Ok(g) => g,
                Err(_) => return ServiceResponse::err("service state lock poisoned"),
            };
            if let Err(err) = save_cooling_config(&guard.config_dir, &cfg) {
                return ServiceResponse::err(err);
            }
            guard.cooling = cfg;
            ServiceResponse::ok_empty()
        }
        ServiceRequest::ApplyCoolingConfig(cfg) => {
            let mut guard = match state.lock() {
                Ok(g) => g,
                Err(_) => return ServiceResponse::err("service state lock poisoned"),
            };
            if let Err(err) = save_cooling_config(&guard.config_dir, &cfg) {
                return ServiceResponse::err(err);
            }
            guard.cooling = cfg;
            match apply_static_cooling_profile(&mut guard) {
                Ok(()) => ServiceResponse::ok_empty(),
                Err(err) => ServiceResponse::err(err),
            }
        }
        ServiceRequest::SetFanManual { channel, duty_pct } => {
            if let Err(err) = msi_core::apply_fan_manual(channel, duty_pct) {
                return ServiceResponse::err(err.to_string());
            }
            if let Ok(mut guard) = state.lock() {
                guard.fan_control_active = true;
            }
            ServiceResponse::ok_empty()
        }
        ServiceRequest::RestoreBiosFans => {
            if let Err(err) = msi_core::restore_bios_fans() {
                return ServiceResponse::err(err.to_string());
            }
            if let Ok(mut guard) = state.lock() {
                guard.fan_control_active = false;
            }
            ServiceResponse::ok_empty()
        }
        ServiceRequest::SetGpuZeroFrozr(enable) => match msi_core::set_gpu_zero_frozr(enable) {
            Ok(()) => ServiceResponse::ok_empty(),
            Err(err) => ServiceResponse::err(err.to_string()),
        },
        ServiceRequest::SetGpuCoolerBoost(enable) => {
            if let Err(err) = msi_core::set_gpu_cooler_boost(enable) {
                return ServiceResponse::err(err.to_string());
            }
            if let Ok(mut guard) = state.lock() {
                if enable {
                    let idx = guard
                        .cooling
                        .active_profile
                        .min(guard.cooling.profiles.len().saturating_sub(1));
                    let secs = u64::from(guard.cooling.profiles[idx].gpu.cooler_boost_secs).max(1);
                    guard.cooler_boost_until = Some(Instant::now() + Duration::from_secs(secs));
                } else {
                    guard.cooler_boost_until = None;
                }
            }
            ServiceResponse::ok_empty()
        }
        ServiceRequest::GetMysticLightConfig => {
            let guard = match state.lock() {
                Ok(g) => g,
                Err(_) => return ServiceResponse::err("service state lock poisoned"),
            };
            ServiceResponse::ok_json(&guard.mystic_light)
        }
        ServiceRequest::SaveMysticLightConfig(cfg) => {
            let mut guard = match state.lock() {
                Ok(g) => g,
                Err(_) => return ServiceResponse::err("service state lock poisoned"),
            };
            if let Err(err) = save_mystic_light_config(&guard.config_dir, &cfg) {
                return ServiceResponse::err(err);
            }
            guard.mystic_light = cfg;
            ServiceResponse::ok_empty()
        }
        ServiceRequest::ApplyMysticLightConfig(cfg) => {
            let mut guard = match state.lock() {
                Ok(g) => g,
                Err(_) => return ServiceResponse::err("service state lock poisoned"),
            };
            if let Err(err) = save_mystic_light_config(&guard.config_dir, &cfg) {
                return ServiceResponse::err(err);
            }
            guard.mystic_light = cfg.clone();
            drop(guard);
            let report = mystic_light::apply_config(&cfg);
            ServiceResponse::ok_json(&report)
        }
        ServiceRequest::SetMasterLed(on) => {
            let cfg = {
                let mut guard = match state.lock() {
                    Ok(g) => g,
                    Err(_) => return ServiceResponse::err("service state lock poisoned"),
                };
                guard.mystic_light.master_on = on;
                if let Err(err) = save_mystic_light_config(&guard.config_dir, &guard.mystic_light) {
                    return ServiceResponse::err(err);
                }
                guard.mystic_light.clone()
            };
            let report = mystic_light::apply_config(&cfg);
            ServiceResponse::ok_json(&report)
        }
        ServiceRequest::ProbeRgb => {
            let probe = msi_core::probe_rgb_devices();
            ServiceResponse::ok_json(&probe)
        }
    }
}

fn background_tick(state: &Arc<Mutex<ServiceState>>) {
    let snap = collect_hardware_snapshot();

    let mut expired_cooler_boost = false;
    let mut fan_updates: Vec<(usize, u8)> = Vec::new();

    if let Ok(mut guard) = state.lock() {
        guard.cached_monitor = snap.clone();

        if let Some(deadline) = guard.cooler_boost_until
            && Instant::now() >= deadline
        {
            guard.cooler_boost_until = None;
            expired_cooler_boost = true;
        }

        let active_idx = guard
            .cooling
            .active_profile
            .min(guard.cooling.profiles.len().saturating_sub(1));
        let profile = guard.cooling.profiles[active_idx].clone();

        for (ch, mode) in profile.fans.iter().enumerate() {
            if let FanControlMode::Smart(curve) = mode
                && let Some(temp_c) = resolve_temp_source(&snap, &curve.temp_source)
            {
                let duty =
                    curve.evaluate(temp_c, guard.last_fan_temps[ch], guard.last_fan_duties[ch]);
                guard.last_fan_temps[ch] = temp_c;
                guard.last_fan_duties[ch] = duty;
                fan_updates.push((ch, duty));
            }
        }

        if let (Some(cpu_temp), Some(gpu_temp)) = (
            snap.cpu.as_ref().and_then(|c| c.temp_c),
            snap.gpu.as_ref().map(|g| g.temp_c as f32),
        ) && let Some(frozr_duty) = profile.frozr_ai.evaluate(cpu_temp, gpu_temp)
        {
            for ch in 0..FAN_CHANNEL_COUNT {
                if (profile.frozr_sys_fan_mask & (1 << ch)) != 0 {
                    fan_updates.push((ch, frozr_duty));
                }
            }
        }

        if !fan_updates.is_empty() {
            guard.fan_control_active = true;
        }
    }

    if expired_cooler_boost {
        let _ = msi_core::set_gpu_zero_frozr(true);
    }

    for (ch, duty) in fan_updates {
        let _ = msi_core::apply_fan_manual(ch, duty);
    }
}

fn wake_pipe_listener() {
    let _ = OpenOptions::new().read(true).write(true).open(PIPE_NAME);
}

fn restore_hardware_on_shutdown(state: &Arc<Mutex<ServiceState>>) {
    let (restore_fans, restore_gpu) = match state.lock() {
        Ok(mut guard) => {
            let fans = guard.fan_control_active;
            let gpu = guard.cooler_boost_until.take().is_some();
            guard.fan_control_active = false;
            (fans, gpu)
        }
        Err(_) => (true, false),
    };

    if restore_fans {
        let _ = msi_core::restore_bios_fans();
    }
    if restore_gpu {
        let _ = msi_core::set_gpu_zero_frozr(true);
    }
}

fn run_server(config_dir: PathBuf) -> Result<(), String> {
    // SAFETY: `console_ctrl_handler` is a valid `extern "system"` callback that only
    // performs an atomic store and returns `TRUE`.
    let ctrl_ok = unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), TRUE) };
    if ctrl_ok == 0 {
        // SAFETY: `GetLastError` reads the calling thread's Win32 last-error code.
        let err = unsafe { GetLastError() };
        eprintln!("warning: SetConsoleCtrlHandler failed (Win32 error {err})");
    }

    let sd = build_pipe_security_descriptor()?;
    let pipe_name_wide = to_wide_null(ipc::PIPE_NAME);
    let state = Arc::new(Mutex::new(ServiceState::new(config_dir)));

    let bg_state = Arc::clone(&state);
    let bg_handle = thread::spawn(move || {
        while !SHUTDOWN.load(Ordering::Acquire) {
            background_tick(&bg_state);
            for _ in 0..5 {
                if SHUTDOWN.load(Ordering::Acquire) {
                    break;
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
        wake_pipe_listener();
    });

    println!("msi-service listening on {PIPE_NAME}");

    while !SHUTDOWN.load(Ordering::Acquire) {
        let pipe = match create_named_pipe_instance(&pipe_name_wide, &sd) {
            Ok(p) => p,
            Err(err) => {
                eprintln!("{err}");
                thread::sleep(Duration::from_millis(250));
                continue;
            }
        };

        // SAFETY: `pipe.0` is an open server pipe handle created by `CreateNamedPipeW`.
        let connected = unsafe { ConnectNamedPipe(pipe.0, ptr::null_mut()) };
        if connected == 0 {
            // SAFETY: `GetLastError` reads the calling thread's Win32 last-error code.
            let err = unsafe { GetLastError() };
            if err != ERROR_PIPE_CONNECTED {
                continue;
            }
        }

        if SHUTDOWN.load(Ordering::Acquire) {
            // SAFETY: `pipe.0` is a connected pipe handle.
            unsafe {
                DisconnectNamedPipe(pipe.0);
            }
            break;
        }

        let response = match read_line_from_pipe(pipe.0) {
            Ok(Some(line)) => match serde_json::from_str::<ServiceRequest>(line.trim()) {
                Ok(req) => handle_request(&state, req),
                Err(err) => ServiceResponse::err(format!("invalid request JSON: {err}")),
            },
            Ok(None) => ServiceResponse::err("empty request"),
            Err(err) => ServiceResponse::err(err),
        };

        let _ = write_response_to_pipe(pipe.0, &response);

        // SAFETY: `pipe.0` is a connected pipe handle.
        unsafe {
            DisconnectNamedPipe(pipe.0);
        }
    }

    let _ = bg_handle.join();
    restore_hardware_on_shutdown(&state);
    println!("msi-service stopped cleanly");
    Ok(())
}

fn ensure_config_dir_writable(dir: &Path) {
    if let Err(err) = std::fs::create_dir_all(dir) {
        eprintln!(
            "warning: unable to create config directory {}: {err}",
            dir.display()
        );
    }
}

fn main() {
    let config_dir = match parse_config_dir_arg() {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(2);
        }
    };

    ensure_config_dir_writable(&config_dir);

    if let Err(err) = run_server(config_dir) {
        eprintln!("fatal: {err}");
        std::process::exit(1);
    }
}
