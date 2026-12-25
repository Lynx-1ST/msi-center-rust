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
use msi_core::{HardwareSnapshot, TelemetryCollector};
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
static SHUTDOWN_DONE: AtomicBool = AtomicBool::new(false);

unsafe extern "system" {
    fn SetConsoleCtrlHandler(
        handler_routine: Option<unsafe extern "system" fn(ctrl_type: u32) -> i32>,
        add: i32,
    ) -> i32;
}

/// Console control handler that signals graceful shutdown and waits briefly for hardware restore.
unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> i32 {
    SHUTDOWN.store(true, Ordering::SeqCst);
    let _ = thread::spawn(wake_pipe_listener);
    for _ in 0..60 {
        if SHUTDOWN_DONE.load(Ordering::Acquire) {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    TRUE
}

struct OwnedPipeHandle(HANDLE);

// SAFETY: Named pipe server handles are safe to transfer to a worker thread for synchronous I/O.
unsafe impl Send for OwnedPipeHandle {}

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
    collector: Arc<Mutex<TelemetryCollector>>,
    cached_monitor: HardwareSnapshot,
    fan_control_active: bool,
    gpu_fan_control_active: bool,
    cooler_boost_until: Option<Instant>,
    last_fan_temps: [f32; FAN_CHANNEL_COUNT],
    last_fan_duties: [u8; FAN_CHANNEL_COUNT],
    applied_fan_duties: [Option<u8>; FAN_CHANNEL_COUNT],
    last_gpu_temp: f32,
    last_gpu_duty: u8,
    applied_gpu_duty: Option<u8>,
}

impl ServiceState {
    fn new(config_dir: PathBuf) -> Self {
        let cooling = load_cooling_config(&config_dir);
        let mystic_light = load_mystic_light_config(&config_dir);
        let collector = Arc::new(Mutex::new(TelemetryCollector::new()));
        let cached_monitor = collector
            .lock()
            .map(|mut c| c.collect_hardware_snapshot())
            .unwrap_or_else(|_| msi_core::collect_hardware_snapshot());

        Self {
            config_dir,
            cooling,
            mystic_light,
            collector,
            cached_monitor,
            fan_control_active: false,
            gpu_fan_control_active: false,
            cooler_boost_until: None,
            last_fan_temps: [f32::NAN; FAN_CHANNEL_COUNT],
            last_fan_duties: [0; FAN_CHANNEL_COUNT],
            applied_fan_duties: [None; FAN_CHANNEL_COUNT],
            last_gpu_temp: f32::NAN,
            last_gpu_duty: 0,
            applied_gpu_duty: None,
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn default_config_dir() -> PathBuf {
    ipc::shared_config_dir()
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
    let canonical = match norm.as_str() {
        "MOS" | "VRM MOS" | "VRM" => "VRM MOS",
        "CHIPSET" | "PCH" => "PCH",
        "SYSTEM" | "SYS" => "System",
        "CPU SOCKET" | "SOCKET" => "CPU Socket",
        _ => source.trim(),
    };
    if let Some(sio) = &snap.superio
        && let Some(temp) = sio
            .temps
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(canonical))
    {
        return Some(temp.celsius);
    }
    snap.cpu.as_ref().and_then(|c| c.temp_c)
}

struct AppliedCoolingState {
    fans_active: bool,
    gpu_active: bool,
    applied_fans: [Option<u8>; FAN_CHANNEL_COUNT],
    applied_gpu: Option<u8>,
}

fn apply_cooling_profile_hardware(
    profile: &msi_core::cooling::CoolingProfile,
    snap: &HardwareSnapshot,
) -> Result<AppliedCoolingState, String> {
    let mut any_manual_or_smart = false;
    let mut applied_fans = [None; FAN_CHANNEL_COUNT];
    let frozr_duty_opt = if let (Some(cpu_temp), Some(gpu_temp)) = (
        snap.cpu.as_ref().and_then(|c| c.temp_c),
        snap.gpu.as_ref().map(|g| g.temp_c as f32),
    ) {
        profile.frozr_ai.evaluate(cpu_temp, gpu_temp)
    } else {
        None
    };

    for (ch, mode) in profile.fans.iter().enumerate() {
        let frozr_overrides = ch >= 2
            && !matches!(profile.frozr_ai, FrozrAiMode::Off)
            && (profile.frozr_sys_fan_mask & (1 << (ch - 2))) != 0;
        if frozr_overrides {
            if let Some(duty) = frozr_duty_opt {
                msi_core::apply_fan_manual(ch, duty).map_err(|err| err.to_string())?;
                applied_fans[ch] = Some(duty);
            }
            any_manual_or_smart = true;
            continue;
        }
        match mode {
            FanControlMode::Bios => {
                msi_core::set_fan_bios_auto(ch).map_err(|err| err.to_string())?;
            }
            FanControlMode::Manual(duty) => {
                msi_core::apply_fan_manual(ch, *duty).map_err(|err| err.to_string())?;
                applied_fans[ch] = Some(*duty);
                any_manual_or_smart = true;
            }
            FanControlMode::Smart(curve) => {
                if let Some(temp_c) = resolve_temp_source(snap, &curve.temp_source) {
                    let duty = curve.evaluate(temp_c, f32::NAN, 0);
                    msi_core::apply_fan_manual(ch, duty).map_err(|err| err.to_string())?;
                    applied_fans[ch] = Some(duty);
                }
                any_manual_or_smart = true;
            }
        }
    }

    if !matches!(profile.frozr_ai, FrozrAiMode::Off) && profile.frozr_sys_fan_mask != 0 {
        any_manual_or_smart = true;
    }

    let (gpu_active, applied_gpu) = if profile.gpu.zero_frozr {
        msi_core::set_gpu_zero_frozr(true).map_err(|err| err.to_string())?;
        (false, None)
    } else {
        let gpu_temp = snap.gpu.as_ref().map(|g| g.temp_c as f32).unwrap_or(50.0);
        let gpu_curve = msi_core::cooling::SmartFanCurve {
            temp_source: String::from("GPU"),
            points: profile.gpu.software_curve,
            hysteresis_c: 2,
        };
        let duty = gpu_curve.evaluate(gpu_temp, f32::NAN, 0);
        msi_core::apply_gpu_fan_duty_all(duty).map_err(|err| err.to_string())?;
        (true, Some(duty))
    };

    Ok(AppliedCoolingState {
        fans_active: any_manual_or_smart,
        gpu_active,
        applied_fans,
        applied_gpu,
    })
}

fn handle_request(state: &Arc<Mutex<ServiceState>>, req: ServiceRequest) -> ServiceResponse {
    match req {
        ServiceRequest::Ping => ServiceResponse::ok_json(&serde_json::json!({
            "pong": true,
            "elevated": msi_core::msi_hal::privilege::is_process_elevated(),
            "version": env!("CARGO_PKG_VERSION"),
        })),
        ServiceRequest::GetMonitor => {
            let guard = match state.lock() {
                Ok(g) => g,
                Err(_) => return ServiceResponse::err("service state lock poisoned"),
            };
            ServiceResponse::ok_json(&guard.cached_monitor)
        }
        ServiceRequest::GetDiagnosis | ServiceRequest::RefreshDiagnosis => {
            let force = matches!(req, ServiceRequest::RefreshDiagnosis);
            let collector = match state.lock() {
                Ok(g) => Arc::clone(&g.collector),
                Err(_) => return ServiceResponse::err("service state lock poisoned"),
            };
            let diag = match collector.lock() {
                Ok(mut c) => c.collect_system_diagnosis(force),
                Err(_) => return ServiceResponse::err("telemetry collector lock poisoned"),
            };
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
            let (profile, snap) = {
                let mut guard = match state.lock() {
                    Ok(g) => g,
                    Err(_) => return ServiceResponse::err("service state lock poisoned"),
                };
                if let Err(err) = save_cooling_config(&guard.config_dir, &cfg) {
                    return ServiceResponse::err(err);
                }
                guard.cooling = cfg;
                guard.last_fan_temps = [f32::NAN; FAN_CHANNEL_COUNT];
                guard.last_gpu_temp = f32::NAN;
                let idx = guard
                    .cooling
                    .active_profile
                    .min(guard.cooling.profiles.len().saturating_sub(1));
                (guard.cooling.profiles[idx].clone(), guard.cached_monitor.clone())
            };
            match apply_cooling_profile_hardware(&profile, &snap) {
                Ok(applied) => {
                    if let Ok(mut guard) = state.lock() {
                        guard.fan_control_active = applied.fans_active;
                        guard.gpu_fan_control_active = applied.gpu_active;
                        guard.applied_fan_duties = applied.applied_fans;
                        guard.applied_gpu_duty = applied.applied_gpu;
                    }
                    ServiceResponse::ok_empty()
                }
                Err(err) => ServiceResponse::err(err),
            }
        }
        ServiceRequest::SetFanManual { channel, duty_pct } => {
            if let Err(err) = msi_core::apply_fan_manual(channel, duty_pct) {
                return ServiceResponse::err(err.to_string());
            }
            if let Ok(mut guard) = state.lock() {
                let idx = guard
                    .cooling
                    .active_profile
                    .min(guard.cooling.profiles.len().saturating_sub(1));
                if channel < guard.cooling.profiles[idx].fans.len() {
                    guard.cooling.profiles[idx].fans[channel] = FanControlMode::Manual(duty_pct);
                }
                if channel >= 2 {
                    guard.cooling.profiles[idx].frozr_sys_fan_mask &= !(1 << (channel - 2));
                }
                guard.last_fan_temps[channel.min(FAN_CHANNEL_COUNT - 1)] = f32::NAN;
                guard.last_fan_duties[channel.min(FAN_CHANNEL_COUNT - 1)] = duty_pct;
                guard.applied_fan_duties[channel.min(FAN_CHANNEL_COUNT - 1)] = Some(duty_pct);
                guard.fan_control_active = true;
                let _ = save_cooling_config(&guard.config_dir, &guard.cooling);
            }
            ServiceResponse::ok_empty()
        }
        ServiceRequest::RestoreBiosFans => {
            if let Err(err) = msi_core::restore_bios_fans() {
                return ServiceResponse::err(err.to_string());
            }
            if let Ok(mut guard) = state.lock() {
                let idx = guard
                    .cooling
                    .active_profile
                    .min(guard.cooling.profiles.len().saturating_sub(1));
                guard.cooling.profiles[idx].fans.fill(FanControlMode::Bios);
                guard.cooling.profiles[idx].frozr_ai = FrozrAiMode::Off;
                guard.last_fan_temps = [f32::NAN; FAN_CHANNEL_COUNT];
                guard.applied_fan_duties = [None; FAN_CHANNEL_COUNT];
                guard.fan_control_active = false;
                let _ = save_cooling_config(&guard.config_dir, &guard.cooling);
            }
            ServiceResponse::ok_empty()
        }
        ServiceRequest::SetGpuZeroFrozr(enable) => {
            let (curve, snap) = {
                let guard = match state.lock() {
                    Ok(g) => g,
                    Err(_) => return ServiceResponse::err("service state lock poisoned"),
                };
                let idx = guard
                    .cooling
                    .active_profile
                    .min(guard.cooling.profiles.len().saturating_sub(1));
                (
                    guard.cooling.profiles[idx].gpu.software_curve,
                    guard.cached_monitor.clone(),
                )
            };
            let applied_duty = if enable {
                if let Err(err) = msi_core::set_gpu_zero_frozr(true) {
                    return ServiceResponse::err(err.to_string());
                }
                None
            } else {
                let gpu_temp = snap.gpu.as_ref().map(|g| g.temp_c as f32).unwrap_or(50.0);
                let gpu_curve = msi_core::cooling::SmartFanCurve {
                    temp_source: String::from("GPU"),
                    points: curve,
                    hysteresis_c: 2,
                };
                let duty = gpu_curve.evaluate(gpu_temp, f32::NAN, 0);
                if let Err(err) = msi_core::apply_gpu_fan_duty_all(duty) {
                    return ServiceResponse::err(err.to_string());
                }
                Some(duty)
            };
            if let Ok(mut guard) = state.lock() {
                let idx = guard
                    .cooling
                    .active_profile
                    .min(guard.cooling.profiles.len().saturating_sub(1));
                guard.cooling.profiles[idx].gpu.zero_frozr = enable;
                guard.gpu_fan_control_active = !enable;
                guard.last_gpu_temp = f32::NAN;
                guard.applied_gpu_duty = applied_duty;
                let _ = save_cooling_config(&guard.config_dir, &guard.cooling);
            }
            ServiceResponse::ok_empty()
        }
        ServiceRequest::SetGpuCoolerBoost(enable) => {
            if enable {
                if let Err(err) = msi_core::set_gpu_cooler_boost(true) {
                    return ServiceResponse::err(err.to_string());
                }
                if let Ok(mut guard) = state.lock() {
                    let idx = guard
                        .cooling
                        .active_profile
                        .min(guard.cooling.profiles.len().saturating_sub(1));
                    let secs = u64::from(guard.cooling.profiles[idx].gpu.cooler_boost_secs).max(1);
                    guard.cooler_boost_until = Some(Instant::now() + Duration::from_secs(secs));
                    guard.applied_gpu_duty = Some(100);
                }
                return ServiceResponse::ok_empty();
            }

            let (zero_frozr, curve, snap) = {
                let guard = match state.lock() {
                    Ok(g) => g,
                    Err(_) => return ServiceResponse::err("service state lock poisoned"),
                };
                let idx = guard
                    .cooling
                    .active_profile
                    .min(guard.cooling.profiles.len().saturating_sub(1));
                let gpu_cfg = &guard.cooling.profiles[idx].gpu;
                (
                    gpu_cfg.zero_frozr,
                    gpu_cfg.software_curve,
                    guard.cached_monitor.clone(),
                )
            };

            let applied_duty = if zero_frozr {
                if let Err(err) = msi_core::set_gpu_zero_frozr(true) {
                    return ServiceResponse::err(err.to_string());
                }
                None
            } else {
                let gpu_temp = snap.gpu.as_ref().map(|g| g.temp_c as f32).unwrap_or(50.0);
                let gpu_curve = msi_core::cooling::SmartFanCurve {
                    temp_source: String::from("GPU"),
                    points: curve,
                    hysteresis_c: 2,
                };
                let duty = gpu_curve.evaluate(gpu_temp, f32::NAN, 0);
                if let Err(err) = msi_core::apply_gpu_fan_duty_all(duty) {
                    return ServiceResponse::err(err.to_string());
                }
                Some(duty)
            };

            if let Ok(mut guard) = state.lock() {
                guard.cooler_boost_until = None;
                guard.gpu_fan_control_active = !zero_frozr;
                guard.last_gpu_temp = f32::NAN;
                guard.applied_gpu_duty = applied_duty;
            }
            ServiceResponse::ok_empty()
        }
        ServiceRequest::GetCoolerBoostStatus => {
            let remaining_secs = match state.lock() {
                Ok(g) => g
                    .cooler_boost_until
                    .and_then(|d| d.checked_duration_since(Instant::now()))
                    .map(|d| d.as_secs().max(1))
                    .unwrap_or(0),
                Err(_) => return ServiceResponse::err("service state lock poisoned"),
            };
            let cooling_conflicts = msi_core::detect_conflicting_cooling_processes();
            ServiceResponse::ok_json(&serde_json::json!({
                "active": remaining_secs > 0,
                "remaining_secs": remaining_secs,
                "cooling_conflicts": cooling_conflicts,
            }))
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
        ServiceRequest::ApplyMysticLightTarget { config, target } => {
            let mut guard = match state.lock() {
                Ok(g) => g,
                Err(_) => return ServiceResponse::err("service state lock poisoned"),
            };
            if let Err(err) = save_mystic_light_config(&guard.config_dir, &config) {
                return ServiceResponse::err(err);
            }
            guard.mystic_light = config.clone();
            drop(guard);
            let report = mystic_light::apply_target(&config, Some(target));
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
        ServiceRequest::StopMsiMysticLight => match msi_core::stop_msi_mystic_light_services() {
            Ok(msg) => ServiceResponse::ok_json(&msg),
            Err(err) => ServiceResponse::err(err),
        },
        ServiceRequest::GetAutostartStatus => {
            let status = msi_core::query_autostart_status();
            ServiceResponse::ok_json(&status)
        }
        ServiceRequest::SetServiceAutostart {
            enable,
            service_exe,
        } => {
            match msi_core::set_service_autostart_task(enable, Path::new(&service_exe)) {
                Ok(()) => ServiceResponse::ok_empty(),
                Err(err) => ServiceResponse::err(err),
            }
        }
    }
}

fn background_tick(state: &Arc<Mutex<ServiceState>>) {
    let collector = match state.lock() {
        Ok(g) => Arc::clone(&g.collector),
        Err(_) => return,
    };
    let snap = match collector.lock() {
        Ok(mut c) => c.collect_hardware_snapshot(),
        Err(_) => return,
    };

    let mut expired_cooler_boost = false;
    let mut expired_restore_zero_frozr = true;
    let mut gpu_duty_update: Option<u8> = None;
    let mut fan_updates: Vec<(usize, u8)> = Vec::new();

    if let Ok(mut guard) = state.lock() {
        guard.cached_monitor = snap.clone();

        if let Some(deadline) = guard.cooler_boost_until
            && Instant::now() >= deadline
        {
            guard.cooler_boost_until = None;
            guard.applied_gpu_duty = None;
            expired_cooler_boost = true;
        }

        let active_idx = guard
            .cooling
            .active_profile
            .min(guard.cooling.profiles.len().saturating_sub(1));
        let profile = guard.cooling.profiles[active_idx].clone();
        expired_restore_zero_frozr = profile.gpu.zero_frozr;

        let frozr_duty_opt = if let (Some(cpu_temp), Some(gpu_temp)) = (
            snap.cpu.as_ref().and_then(|c| c.temp_c),
            snap.gpu.as_ref().map(|g| g.temp_c as f32),
        ) {
            profile.frozr_ai.evaluate(cpu_temp, gpu_temp)
        } else {
            None
        };

        for (ch, mode) in profile.fans.iter().enumerate() {
            // FROZR AI bits 0..6 map to SYS Fan 1..6 (channels 2..=7) and take precedence over Smart.
            if ch >= 2
                && let Some(frozr_duty) = frozr_duty_opt
                && (profile.frozr_sys_fan_mask & (1 << (ch - 2))) != 0
            {
                if guard.applied_fan_duties[ch] != Some(frozr_duty) {
                    guard.applied_fan_duties[ch] = Some(frozr_duty);
                    fan_updates.push((ch, frozr_duty));
                }
                continue;
            }
            if let FanControlMode::Smart(curve) = mode
                && let Some(temp_c) = resolve_temp_source(&snap, &curve.temp_source)
            {
                let duty =
                    curve.evaluate(temp_c, guard.last_fan_temps[ch], guard.last_fan_duties[ch]);
                if guard.last_fan_temps[ch].is_nan()
                    || duty != guard.last_fan_duties[ch]
                    || temp_c >= guard.last_fan_temps[ch]
                {
                    guard.last_fan_temps[ch] = temp_c;
                }
                guard.last_fan_duties[ch] = duty;
                if guard.applied_fan_duties[ch] != Some(duty) {
                    guard.applied_fan_duties[ch] = Some(duty);
                    fan_updates.push((ch, duty));
                }
            }
        }

        if !fan_updates.is_empty() {
            guard.fan_control_active = true;
        }

        if !profile.gpu.zero_frozr
            && guard.cooler_boost_until.is_none()
            && let Some(gpu_temp) = snap.gpu.as_ref().map(|g| g.temp_c as f32)
        {
            let gpu_curve = msi_core::cooling::SmartFanCurve {
                temp_source: String::from("GPU"),
                points: profile.gpu.software_curve,
                hysteresis_c: 2,
            };
            let duty = gpu_curve.evaluate(
                gpu_temp,
                guard.last_gpu_temp,
                guard.last_gpu_duty,
            );
            if guard.last_gpu_temp.is_nan()
                || duty != guard.last_gpu_duty
                || gpu_temp >= guard.last_gpu_temp
            {
                guard.last_gpu_temp = gpu_temp;
            }
            guard.last_gpu_duty = duty;
            guard.gpu_fan_control_active = true;
            if guard.applied_gpu_duty != Some(duty) {
                guard.applied_gpu_duty = Some(duty);
                gpu_duty_update = Some(duty);
            }
        }
    }

    if expired_cooler_boost {
        if expired_restore_zero_frozr {
            let _ = msi_core::set_gpu_zero_frozr(true);
        } else if let Some(duty) = gpu_duty_update {
            let _ = msi_core::apply_gpu_fan_duty_all(duty);
        }
    } else if let Some(duty) = gpu_duty_update {
        let _ = msi_core::apply_gpu_fan_duty_all(duty);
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
            let boost = guard.cooler_boost_until.take().is_some();
            let gpu = guard.gpu_fan_control_active || boost;
            guard.fan_control_active = false;
            guard.gpu_fan_control_active = false;
            (fans, gpu)
        }
        Err(_) => (true, true),
    };

    if restore_fans {
        let _ = msi_core::restore_bios_fans();
    }
    if restore_gpu {
        let _ = msi_core::set_gpu_zero_frozr(true);
    }
}

fn handle_pipe_client(pipe: OwnedPipeHandle, state: &Arc<Mutex<ServiceState>>) {
    let response = match read_line_from_pipe(pipe.0) {
        Ok(Some(line)) => match serde_json::from_str::<ServiceRequest>(line.trim()) {
            Ok(req) => handle_request(state, req),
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

fn apply_saved_startup_configs(state: &Arc<Mutex<ServiceState>>) {
    let (config_dir, profile, snap, ml_cfg) = {
        let guard = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let idx = guard
            .cooling
            .active_profile
            .min(guard.cooling.profiles.len().saturating_sub(1));
        (
            guard.config_dir.clone(),
            guard.cooling.profiles[idx].clone(),
            guard.cached_monitor.clone(),
            guard.mystic_light.clone(),
        )
    };

    let has_non_default_cooling = profile.fans.iter().any(|m| !matches!(m, FanControlMode::Bios))
        || (!matches!(profile.frozr_ai, FrozrAiMode::Off) && profile.frozr_sys_fan_mask != 0)
        || !profile.gpu.zero_frozr;
    if ipc::has_saved_cooling_config(&config_dir) && has_non_default_cooling {
        match apply_cooling_profile_hardware(&profile, &snap) {
            Ok(applied) => {
                if let Ok(mut guard) = state.lock() {
                    guard.fan_control_active = applied.fans_active;
                    guard.gpu_fan_control_active = applied.gpu_active;
                    guard.applied_fan_duties = applied.applied_fans;
                    guard.applied_gpu_duty = applied.applied_gpu;
                }
            }
            Err(err) => eprintln!("warning: failed to apply saved cooling config: {err}"),
        }
    }

    if ipc::has_saved_mystic_light_config(&config_dir) {
        let ml_report = mystic_light::apply_config(&ml_cfg);
        if !ml_report.all_ok() {
            eprintln!("warning: startup Mystic Light apply partial: {ml_report:?}");
        }
    }
}

fn run_server(config_dir: PathBuf) -> Result<(), String> {
    // SAFETY: `console_ctrl_handler` is a valid `extern "system"` callback.
    let ctrl_ok = unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), TRUE) };
    if ctrl_ok == 0 {
        // SAFETY: `GetLastError` reads the calling thread's Win32 last-error code.
        let err = unsafe { GetLastError() };
        eprintln!("warning: SetConsoleCtrlHandler failed (Win32 error {err})");
    }

    let sd = build_pipe_security_descriptor()?;
    let pipe_name_wide = to_wide_null(ipc::PIPE_NAME);
    let state = Arc::new(Mutex::new(ServiceState::new(config_dir)));
    apply_saved_startup_configs(&state);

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

        let req_state = Arc::clone(&state);
        thread::spawn(move || handle_pipe_client(pipe, &req_state));
    }

    let _ = bg_handle.join();
    restore_hardware_on_shutdown(&state);
    SHUTDOWN_DONE.store(true, Ordering::Release);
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
