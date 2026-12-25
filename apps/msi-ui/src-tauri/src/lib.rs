//! Tauri v2 backend for MSI Center Rust (`msi-ui`).
//!
//! All commands try the elevated `msi-service` named-pipe IPC first via
//! `msi_core::ipc::send_service_request` on a blocking thread and transparently
//! fall back to in-process `msi_core` calls when the service is offline.

use std::{
    ffi::c_void,
    fs,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use msi_core::{
    HardwareSnapshot, TelemetryCollector,
    cooling::{COOLING_PROFILE_COUNT, CoolingConfig, FanControlMode, FrozrAiMode},
    ipc::{ServiceRequest, ServiceResponse, local_user_config_dir, send_service_request},
    msi_hal::privilege::SingleInstanceGuard,
    mystic_light::{
        MysticLightConfig, RgbTarget, apply_config as apply_mystic_light,
        apply_target as apply_mystic_light_target,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use tauri::{
    AppHandle, Manager, RunEvent, WebviewWindowBuilder, WindowEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: *mut c_void,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

/// Managed lifecycle state controlling tray exit and Direct HAL fail-safe restore.
struct AppLifecycleState {
    allow_exit: AtomicBool,
    direct_hal_fans_dirty: AtomicBool,
    direct_hal_gpu_dirty: AtomicBool,
    collector: Mutex<TelemetryCollector>,
}

impl Default for AppLifecycleState {
    fn default() -> Self {
        Self {
            allow_exit: AtomicBool::new(false),
            direct_hal_fans_dirty: AtomicBool::new(false),
            direct_hal_gpu_dirty: AtomicBool::new(false),
            collector: Mutex::new(TelemetryCollector::new()),
        }
    }
}

fn resolve_service_exe_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("msi-service.exe")))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("msi-service.exe"))
}

/// Service connectivity status returned to the frontend (mirrors `ServiceStatus` in `types.ts`).
#[derive(Debug, Clone, Serialize)]
pub struct ServiceStatus {
    pub running: bool,
    pub elevated: bool,
    pub mode: String,
    pub version: String,
}

async fn run_blocking<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|err| format!("background task failed: {err}"))?
}

fn ensure_local_data_dir() -> Result<PathBuf, String> {
    let data_dir = local_user_config_dir();
    fs::create_dir_all(&data_dir).map_err(|err| {
        format!(
            "failed to create config directory {}: {err}",
            data_dir.display()
        )
    })?;
    Ok(data_dir)
}

fn load_local_cooling_config() -> Result<CoolingConfig, String> {
    let path = ensure_local_data_dir()?.join("cooling.json");
    if !path.exists() {
        return Ok(CoolingConfig::default());
    }
    match fs::read_to_string(&path) {
        Ok(raw) => Ok(CoolingConfig::from_json(&raw).unwrap_or_default()),
        Err(_) => Ok(CoolingConfig::default()),
    }
}

fn save_local_cooling_config(config: &CoolingConfig) -> Result<(), String> {
    let path = ensure_local_data_dir()?.join("cooling.json");
    let json = config.to_json().map_err(|err| err.to_string())?;
    fs::write(&path, json).map_err(|err| format!("failed to write {}: {err}", path.display()))
}

fn load_local_mystic_light_config() -> Result<MysticLightConfig, String> {
    let path = ensure_local_data_dir()?.join("mystic_light.json");
    if !path.exists() {
        return Ok(MysticLightConfig::default());
    }
    match fs::read_to_string(&path) {
        Ok(raw) => Ok(MysticLightConfig::from_json(&raw).unwrap_or_default()),
        Err(_) => Ok(MysticLightConfig::default()),
    }
}

fn save_local_mystic_light_config(config: &MysticLightConfig) -> Result<(), String> {
    let path = ensure_local_data_dir()?.join("mystic_light.json");
    let json = config.to_json().map_err(|err| err.to_string())?;
    fs::write(&path, json).map_err(|err| format!("failed to write {}: {err}", path.display()))
}

fn resolve_temp_source_in_process(snap: &HardwareSnapshot, source: &str) -> f32 {
    let norm = source.trim().to_ascii_uppercase();
    if norm == "CPU" {
        return snap.cpu.as_ref().and_then(|c| c.temp_c).unwrap_or(50.0);
    }
    if norm == "GPU" {
        return snap.gpu.as_ref().map(|g| g.temp_c as f32).unwrap_or(50.0);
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
        return temp.celsius;
    }
    snap.cpu.as_ref().and_then(|c| c.temp_c).unwrap_or(50.0)
}

fn apply_cooling_in_process(
    config: &CoolingConfig,
    state: &AppLifecycleState,
) -> Result<(), String> {
    let idx = config
        .active_profile
        .min(COOLING_PROFILE_COUNT.saturating_sub(1));
    let profile = &config.profiles[idx];
    let snapshot = state
        .collector
        .lock()
        .map(|mut c| c.collect_hardware_snapshot())
        .unwrap_or_else(|_| msi_core::collect_hardware_snapshot());
    let cpu_temp = snapshot
        .cpu
        .as_ref()
        .and_then(|c| c.temp_c)
        .unwrap_or(50.0);
    let gpu_temp = snapshot
        .gpu
        .as_ref()
        .map(|g| g.temp_c as f32)
        .unwrap_or(50.0);
    let frozr_duty = profile.frozr_ai.evaluate(cpu_temp, gpu_temp);

    let mut any_fans_dirty = false;
    for (channel, mode) in profile.fans.iter().enumerate() {
        if channel >= 2
            && let Some(duty) = frozr_duty
            && (profile.frozr_sys_fan_mask & (1 << (channel - 2))) != 0
        {
            msi_core::apply_fan_manual(channel, duty).map_err(|err| err.to_string())?;
            any_fans_dirty = true;
            continue;
        }
        match mode {
            FanControlMode::Bios => {
                msi_core::set_fan_bios_auto(channel).map_err(|err| err.to_string())?;
            }
            FanControlMode::Manual(duty) => {
                msi_core::apply_fan_manual(channel, *duty).map_err(|err| err.to_string())?;
                any_fans_dirty = true;
            }
            FanControlMode::Smart(curve) => {
                let temp = resolve_temp_source_in_process(&snapshot, &curve.temp_source);
                let duty = curve.evaluate(temp, f32::NAN, 0);
                msi_core::apply_fan_manual(channel, duty).map_err(|err| err.to_string())?;
                any_fans_dirty = true;
            }
        }
    }
    state
        .direct_hal_fans_dirty
        .store(any_fans_dirty, Ordering::SeqCst);

    if profile.gpu.zero_frozr {
        let _ = msi_core::set_gpu_zero_frozr(true);
        state.direct_hal_gpu_dirty.store(false, Ordering::SeqCst);
    } else {
        let gpu_curve = msi_core::cooling::SmartFanCurve {
            temp_source: String::from("GPU"),
            points: profile.gpu.software_curve,
            hysteresis_c: 2,
        };
        let duty = gpu_curve.evaluate(gpu_temp, f32::NAN, 0);
        msi_core::apply_gpu_fan_duty_all(duty).map_err(|err| err.to_string())?;
        state.direct_hal_gpu_dirty.store(true, Ordering::SeqCst);
    }

    Ok(())
}

/// Sends a request to the elevated service; returns `Ok(Some(resp))` if the
/// service responded with `ok: true`, `Ok(None)` if the service appears offline,
/// or `Err(msg)` if the service returned an explicit error response.
fn try_service(req: &ServiceRequest) -> Result<Option<ServiceResponse>, String> {
    match send_service_request(req) {
        Ok(resp) if !resp.ok => Err(resp
            .error
            .unwrap_or_else(|| String::from("service returned an error"))),
        Ok(resp) => Ok(Some(resp)),
        Err(_) => Ok(None),
    }
}

fn try_service_ok(req: &ServiceRequest) -> Result<bool, String> {
    Ok(try_service(req)?.is_some())
}

fn try_service_json<T: DeserializeOwned>(req: &ServiceRequest) -> Result<Option<T>, String> {
    let Some(resp) = try_service(req)? else {
        return Ok(None);
    };
    let data = resp
        .data
        .ok_or_else(|| String::from("service response missing payload"))?;
    serde_json::from_value(data)
        .map(Some)
        .map_err(|err| format!("failed to decode service payload: {err}"))
}

#[tauri::command]
async fn get_service_status() -> Result<ServiceStatus, String> {
    run_blocking(|| {
        let ping_resp = send_service_request(&ServiceRequest::Ping);
        let (running, service_elevated) = match ping_resp {
            Ok(resp) if resp.ok => {
                let elevated = resp
                    .data
                    .as_ref()
                    .and_then(|v| v.get("elevated"))
                    .and_then(|b| b.as_bool())
                    .unwrap_or(false);
                (true, elevated)
            }
            _ => (false, false),
        };
        let elevated = if running {
            service_elevated
        } else {
            msi_core::msi_hal::privilege::is_process_elevated()
        };
        Ok(ServiceStatus {
            running,
            elevated,
            mode: String::from(if running { "Service" } else { "Direct HAL" }),
            version: String::from(env!("CARGO_PKG_VERSION")),
        })
    })
    .await
}

#[tauri::command]
async fn start_elevated_service() -> Result<(), String> {
    run_blocking(|| {
        let exe_path = resolve_service_exe_path();

        let op: Vec<u16> = "runas\0".encode_utf16().collect();
        let file: Vec<u16> = exe_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        const SW_HIDE: i32 = 0;

        // SAFETY: `op` and `file` are NUL-terminated UTF-16 strings.
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_HIDE,
            )
        };
        if rc <= 32 {
            return Err(format!(
                "failed to launch elevated {} (ShellExecuteW code {rc})",
                exe_path.display()
            ));
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn get_monitor(app: AppHandle) -> Result<serde_json::Value, String> {
    run_blocking(move || {
        if let Some(snap) = try_service_json(&ServiceRequest::GetMonitor)? {
            return Ok(snap);
        }
        let lifecycle = app.state::<AppLifecycleState>();
        let snap = lifecycle
            .collector
            .lock()
            .map(|mut c| c.collect_hardware_snapshot())
            .unwrap_or_else(|_| msi_core::collect_hardware_snapshot());
        serde_json::to_value(snap).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command]
async fn get_diagnosis(app: AppHandle) -> Result<serde_json::Value, String> {
    run_blocking(move || {
        if let Some(snap) = try_service_json(&ServiceRequest::GetDiagnosis)? {
            return Ok(snap);
        }
        let lifecycle = app.state::<AppLifecycleState>();
        let diag = lifecycle
            .collector
            .lock()
            .map(|mut c| c.collect_system_diagnosis(false))
            .unwrap_or_else(|_| msi_core::collect_system_diagnosis());
        serde_json::to_value(diag).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command]
async fn refresh_diagnosis(app: AppHandle) -> Result<serde_json::Value, String> {
    run_blocking(move || {
        if let Some(snap) = try_service_json(&ServiceRequest::RefreshDiagnosis)? {
            return Ok(snap);
        }
        let lifecycle = app.state::<AppLifecycleState>();
        let diag = lifecycle
            .collector
            .lock()
            .map(|mut c| c.collect_system_diagnosis(true))
            .unwrap_or_else(|_| msi_core::collect_system_diagnosis());
        serde_json::to_value(diag).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command]
async fn get_cooler_boost_status() -> Result<serde_json::Value, String> {
    run_blocking(|| {
        if let Some(status) = try_service_json(&ServiceRequest::GetCoolerBoostStatus)? {
            return Ok(status);
        }
        Ok(serde_json::json!({
            "active": false,
            "remaining_secs": 0,
            "cooling_conflicts": msi_core::detect_conflicting_cooling_processes(),
        }))
    })
    .await
}

#[tauri::command]
async fn stop_msi_mystic_light() -> Result<String, String> {
    run_blocking(|| {
        if let Some(msg) = try_service_json::<String>(&ServiceRequest::StopMsiMysticLight)? {
            return Ok(msg);
        }
        msi_core::stop_msi_mystic_light_services()
    })
    .await
}

#[tauri::command]
async fn get_autostart_status() -> Result<msi_core::AutostartStatus, String> {
    run_blocking(|| {
        if let Some(status) = try_service_json(&ServiceRequest::GetAutostartStatus)? {
            return Ok(status);
        }
        Ok(msi_core::query_autostart_status())
    })
    .await
}

#[tauri::command]
async fn set_service_autostart(enable: bool) -> Result<(), String> {
    run_blocking(move || {
        let exe_str = resolve_service_exe_path().to_string_lossy().into_owned();
        if try_service_ok(&ServiceRequest::SetServiceAutostart {
            enable,
            service_exe: exe_str.clone(),
        })? {
            return Ok(());
        }
        msi_core::set_service_autostart_task(enable, std::path::Path::new(&exe_str))
    })
    .await
}

#[tauri::command]
async fn set_ui_autostart(enable: bool, minimized: bool) -> Result<(), String> {
    run_blocking(move || {
        let ui_exe = std::env::current_exe()
            .map_err(|err| format!("failed to locate msi-ui.exe: {err}"))?;
        msi_core::set_ui_autostart(enable, &ui_exe, minimized)
    })
    .await
}

#[tauri::command]
async fn free_memory() -> Result<serde_json::Value, String> {
    run_blocking(|| {
        if let Some(res) = try_service_json(&ServiceRequest::FreeMemory)? {
            return Ok(res);
        }
        let res = msi_core::free_up_memory().map_err(|err| err.to_string())?;
        serde_json::to_value(res).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command]
async fn cleanup_disk() -> Result<(), String> {
    // Always launch `cleanmgr.exe` in the interactive desktop session (not Session 0 service).
    run_blocking(|| msi_core::launch_disk_cleanup().map_err(|err| err.to_string())).await
}

#[tauri::command]
async fn get_cooling_config() -> Result<CoolingConfig, String> {
    run_blocking(|| {
        if let Some(cfg) = try_service_json(&ServiceRequest::GetCoolingConfig)? {
            return Ok(cfg);
        }
        load_local_cooling_config()
    })
    .await
}

#[tauri::command]
async fn save_cooling_config(config: CoolingConfig) -> Result<(), String> {
    run_blocking(move || {
        if try_service_ok(&ServiceRequest::SaveCoolingConfig(config.clone()))? {
            return Ok(());
        }
        save_local_cooling_config(&config)
    })
    .await
}

#[tauri::command]
async fn apply_cooling_config(
    app: AppHandle,
    config: Option<CoolingConfig>,
) -> Result<(), String> {
    run_blocking(move || {
        let resolved = match config {
            Some(cfg) => cfg,
            None => match try_service_json::<CoolingConfig>(&ServiceRequest::GetCoolingConfig)? {
                Some(cfg) => cfg,
                None => load_local_cooling_config()?,
            },
        };
        if try_service_ok(&ServiceRequest::ApplyCoolingConfig(resolved.clone()))? {
            return Ok(());
        }
        save_local_cooling_config(&resolved)?;
        let lifecycle = app.state::<AppLifecycleState>();
        apply_cooling_in_process(&resolved, &lifecycle)
    })
    .await
}

#[tauri::command]
async fn set_fan_manual(app: AppHandle, channel: usize, duty_pct: u8) -> Result<(), String> {
    run_blocking(move || {
        if try_service_ok(&ServiceRequest::SetFanManual { channel, duty_pct })? {
            return Ok(());
        }
        msi_core::apply_fan_manual(channel, duty_pct).map_err(|err| err.to_string())?;
        app.state::<AppLifecycleState>()
            .direct_hal_fans_dirty
            .store(true, Ordering::SeqCst);
        if let Ok(mut cfg) = load_local_cooling_config() {
            let idx = cfg.active_profile.min(COOLING_PROFILE_COUNT - 1);
            if channel < cfg.profiles[idx].fans.len() {
                cfg.profiles[idx].fans[channel] = FanControlMode::Manual(duty_pct);
            }
            if channel >= 2 {
                cfg.profiles[idx].frozr_sys_fan_mask &= !(1 << (channel - 2));
            }
            let _ = save_local_cooling_config(&cfg);
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn restore_bios_fans(app: AppHandle) -> Result<(), String> {
    run_blocking(move || {
        if try_service_ok(&ServiceRequest::RestoreBiosFans)? {
            return Ok(());
        }
        msi_core::restore_bios_fans().map_err(|err| err.to_string())?;
        app.state::<AppLifecycleState>()
            .direct_hal_fans_dirty
            .store(false, Ordering::SeqCst);
        if let Ok(mut cfg) = load_local_cooling_config() {
            let idx = cfg.active_profile.min(COOLING_PROFILE_COUNT - 1);
            cfg.profiles[idx].fans.fill(FanControlMode::Bios);
            cfg.profiles[idx].frozr_ai = FrozrAiMode::Off;
            let _ = save_local_cooling_config(&cfg);
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn set_gpu_zero_frozr(app: AppHandle, enable: bool) -> Result<(), String> {
    run_blocking(move || {
        if try_service_ok(&ServiceRequest::SetGpuZeroFrozr(enable))? {
            return Ok(());
        }
        msi_core::set_gpu_zero_frozr(enable).map_err(|err| err.to_string())?;
        app.state::<AppLifecycleState>()
            .direct_hal_gpu_dirty
            .store(!enable, Ordering::SeqCst);
        if let Ok(mut cfg) = load_local_cooling_config() {
            let idx = cfg.active_profile.min(COOLING_PROFILE_COUNT - 1);
            cfg.profiles[idx].gpu.zero_frozr = enable;
            let _ = save_local_cooling_config(&cfg);
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn set_gpu_cooler_boost(app: AppHandle, enable: bool) -> Result<(), String> {
    run_blocking(move || {
        if try_service_ok(&ServiceRequest::SetGpuCoolerBoost(enable))? {
            return Ok(());
        }
        msi_core::set_gpu_cooler_boost(enable).map_err(|err| err.to_string())?;
        app.state::<AppLifecycleState>()
            .direct_hal_gpu_dirty
            .store(enable, Ordering::SeqCst);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn get_mystic_light_config() -> Result<MysticLightConfig, String> {
    run_blocking(|| {
        if let Some(cfg) = try_service_json(&ServiceRequest::GetMysticLightConfig)? {
            return Ok(cfg);
        }
        load_local_mystic_light_config()
    })
    .await
}

#[tauri::command]
async fn save_mystic_light_config(config: MysticLightConfig) -> Result<(), String> {
    run_blocking(move || {
        if try_service_ok(&ServiceRequest::SaveMysticLightConfig(config.clone()))? {
            return Ok(());
        }
        save_local_mystic_light_config(&config)
    })
    .await
}

#[tauri::command]
async fn apply_mystic_light_config(
    config: Option<MysticLightConfig>,
    target: Option<RgbTarget>,
) -> Result<serde_json::Value, String> {
    run_blocking(move || {
        let resolved = match config {
            Some(cfg) => cfg,
            None => {
                match try_service_json::<MysticLightConfig>(&ServiceRequest::GetMysticLightConfig)? {
                    Some(cfg) => cfg,
                    None => load_local_mystic_light_config()?,
                }
            }
        };
        if let Some(t) = target
            && !resolved.sync_all
            && resolved.master_on
        {
            if let Some(report) = try_service_json(&ServiceRequest::ApplyMysticLightTarget {
                config: resolved.clone(),
                target: t,
            })? {
                return Ok(report);
            }
            save_local_mystic_light_config(&resolved)?;
            return serde_json::to_value(apply_mystic_light_target(&resolved, Some(t)))
                .map_err(|err| err.to_string());
        }
        if let Some(report) =
            try_service_json(&ServiceRequest::ApplyMysticLightConfig(resolved.clone()))?
        {
            return Ok(report);
        }
        save_local_mystic_light_config(&resolved)?;
        serde_json::to_value(apply_mystic_light(&resolved)).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command]
async fn set_master_led(enable: bool) -> Result<serde_json::Value, String> {
    run_blocking(move || {
        if let Some(report) = try_service_json(&ServiceRequest::SetMasterLed(enable))? {
            return Ok(report);
        }
        let mut cfg = load_local_mystic_light_config()?;
        cfg.master_on = enable;
        save_local_mystic_light_config(&cfg)?;
        serde_json::to_value(apply_mystic_light(&cfg)).map_err(|err| err.to_string())
    })
    .await
}

#[tauri::command]
async fn probe_rgb() -> Result<serde_json::Value, String> {
    run_blocking(|| {
        if let Some(snap) = try_service_json(&ServiceRequest::ProbeRgb)? {
            return Ok(snap);
        }
        serde_json::to_value(msi_core::probe_rgb_devices()).map_err(|err| err.to_string())
    })
    .await
}

/// Shows the existing `"main"` window or recreates it from `tauri.conf.json`
/// if its WebView was destroyed on close.
fn show_or_recreate_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }

    let Some(win_cfg) = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "main")
        .cloned()
    else {
        return;
    };

    if let Ok(builder) = WebviewWindowBuilder::from_config(app, &win_cfg)
        && let Ok(window) = builder.build()
    {
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Initializes and runs the Tauri v2 application.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let Some(_single_instance) = SingleInstanceGuard::acquire("Local\\MsiCenterRustUiSingleInstance")
    else {
        eprintln!("msi-ui is already running; exiting duplicate instance");
        return;
    };

    let builder = tauri::Builder::default()
        .manage(AppLifecycleState::default())
        .invoke_handler(tauri::generate_handler![
            get_service_status,
            start_elevated_service,
            get_monitor,
            get_diagnosis,
            refresh_diagnosis,
            free_memory,
            cleanup_disk,
            get_cooling_config,
            save_cooling_config,
            apply_cooling_config,
            set_fan_manual,
            restore_bios_fans,
            set_gpu_zero_frozr,
            set_gpu_cooler_boost,
            get_cooler_boost_status,
            get_mystic_light_config,
            save_mystic_light_config,
            apply_mystic_light_config,
            set_master_led,
            probe_rgb,
            stop_msi_mystic_light,
            get_autostart_status,
            set_service_autostart,
            set_ui_autostart,
        ])
        .setup(|app| {
            if std::env::args().any(|a| a == "--minimized")
                && let Some(window) = app.get_webview_window("main")
            {
                let _ = window.destroy();
            }

            let show_item = MenuItem::with_id(app, "show", "Show Dashboard", true, None::<&str>)?;
            let prof1_item =
                MenuItem::with_id(app, "cooling_p0", "Cooling: Profile 1", true, None::<&str>)?;
            let prof2_item =
                MenuItem::with_id(app, "cooling_p1", "Cooling: Profile 2", true, None::<&str>)?;
            let prof3_item =
                MenuItem::with_id(app, "cooling_p2", "Cooling: Profile 3", true, None::<&str>)?;
            let restore_item = MenuItem::with_id(
                app,
                "restore_fans",
                "Restore BIOS Fans",
                true,
                None::<&str>,
            )?;
            let led_on_item =
                MenuItem::with_id(app, "led_on", "Master LED: ON", true, None::<&str>)?;
            let led_off_item =
                MenuItem::with_id(app, "led_off", "Master LED: OFF", true, None::<&str>)?;
            let boost_item = MenuItem::with_id(
                app,
                "cooler_boost",
                "GPU Cooler Boost (30s)",
                true,
                None::<&str>,
            )?;
            let free_mem_item =
                MenuItem::with_id(app, "free_memory", "Free Up Memory", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;

            let menu = Menu::with_items(
                app,
                &[
                    &show_item,
                    &prof1_item,
                    &prof2_item,
                    &prof3_item,
                    &restore_item,
                    &led_on_item,
                    &led_off_item,
                    &boost_item,
                    &free_mem_item,
                    &quit_item,
                ],
            )?;

            let mut tray_builder = TrayIconBuilder::new()
                .tooltip("MSI Center Rust")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_or_recreate_main_window(app),
                    id @ ("cooling_p0" | "cooling_p1" | "cooling_p2") => {
                        let idx = match id {
                            "cooling_p0" => 0,
                            "cooling_p1" => 1,
                            _ => 2,
                        };
                        let app_handle = app.clone();
                        std::thread::spawn(move || {
                            if let Ok(Some(mut cfg)) =
                                try_service_json::<CoolingConfig>(&ServiceRequest::GetCoolingConfig)
                            {
                                cfg.active_profile = idx;
                                let _ = try_service(&ServiceRequest::ApplyCoolingConfig(cfg));
                            } else if let Ok(mut cfg) = load_local_cooling_config() {
                                cfg.active_profile = idx;
                                let _ = save_local_cooling_config(&cfg);
                                let lifecycle = app_handle.state::<AppLifecycleState>();
                                let _ = apply_cooling_in_process(&cfg, &lifecycle);
                            }
                        });
                    }
                    "restore_fans" => {
                        let app_handle = app.clone();
                        std::thread::spawn(move || {
                            if let Ok(None) = try_service(&ServiceRequest::RestoreBiosFans) {
                                let _ = msi_core::restore_bios_fans();
                                app_handle
                                    .state::<AppLifecycleState>()
                                    .direct_hal_fans_dirty
                                    .store(false, Ordering::SeqCst);
                            }
                        });
                    }
                    "led_on" | "led_off" => {
                        let on = event.id.as_ref() == "led_on";
                        std::thread::spawn(move || {
                            if let Ok(None) = try_service(&ServiceRequest::SetMasterLed(on))
                                && let Ok(mut cfg) = load_local_mystic_light_config()
                            {
                                cfg.master_on = on;
                                let _ = save_local_mystic_light_config(&cfg);
                                let _ = apply_mystic_light(&cfg);
                            }
                        });
                    }
                    "cooler_boost" => {
                        let app_handle = app.clone();
                        std::thread::spawn(move || {
                            if let Ok(None) = try_service(&ServiceRequest::SetGpuCoolerBoost(true))
                                && msi_core::set_gpu_cooler_boost(true).is_ok()
                            {
                                app_handle
                                    .state::<AppLifecycleState>()
                                    .direct_hal_gpu_dirty
                                    .store(true, Ordering::SeqCst);
                            }
                        });
                    }
                    "free_memory" => {
                        std::thread::spawn(|| {
                            if let Ok(None) = try_service(&ServiceRequest::FreeMemory) {
                                let _ = msi_core::free_up_memory();
                            }
                        });
                    }
                    "quit" => {
                        let lifecycle = app.state::<AppLifecycleState>();
                        if lifecycle.direct_hal_fans_dirty.swap(false, Ordering::SeqCst) {
                            let _ = msi_core::restore_bios_fans();
                        }
                        if lifecycle.direct_hal_gpu_dirty.swap(false, Ordering::SeqCst) {
                            let _ = msi_core::set_gpu_zero_frozr(true);
                        }
                        lifecycle.allow_exit.store(true, Ordering::SeqCst);
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_or_recreate_main_window(tray.app_handle());
                    }
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }

            tray_builder.build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.destroy();
            }
        });

    let app = match builder.build(tauri::generate_context!()) {
        Ok(app) => app,
        Err(err) => {
            eprintln!("failed to build Tauri application: {err}");
            return;
        }
    };

    app.run(|app_handle, event| {
        if let RunEvent::ExitRequested { api, .. } = event
            && !app_handle
                .state::<AppLifecycleState>()
                .allow_exit
                .load(Ordering::SeqCst)
        {
            api.prevent_exit();
        }
    });
}
