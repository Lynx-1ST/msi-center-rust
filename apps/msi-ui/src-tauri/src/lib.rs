//! Tauri v2 backend for MSI Center Rust (`msi-ui`).
//!
//! All commands try the elevated `msi-service` named-pipe IPC first via
//! `msi_core::ipc::send_service_request` and transparently fall back to
//! in-process `msi_core` calls when the service is offline.

use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

use msi_core::{
    cooling::{COOLING_PROFILE_COUNT, CoolingConfig, FanControlMode},
    ipc::{ServiceRequest, ServiceResponse, send_service_request},
    msi_hal::rgb_mb_hid::set_mb_global_led,
    mystic_light::{MysticLightConfig, apply_config as apply_mystic_light},
};
use serde::{Serialize, de::DeserializeOwned};
use tauri::{
    AppHandle, Manager, RunEvent, WebviewWindowBuilder, WindowEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

/// Managed lifecycle state controlling whether `ExitRequested` may terminate
/// the process (only when the user explicitly clicks `Quit` in the tray menu).
struct AppLifecycleState {
    allow_exit: AtomicBool,
}

impl Default for AppLifecycleState {
    fn default() -> Self {
        Self {
            allow_exit: AtomicBool::new(false),
        }
    }
}

/// Service connectivity status returned to the frontend (mirrors `ServiceStatus` in `types.ts`).
#[derive(Debug, Clone, Serialize)]
pub struct ServiceStatus {
    /// `msi-service` answered a `Ping` over the named pipe.
    pub running: bool,
    /// Hardware access runs with Administrator rights (via the service or an elevated UI).
    pub elevated: bool,
    pub mode: String,
    pub version: String,
}

/// Returns `<exe_dir>/data` for local fallback configuration persistence.
fn local_data_dir() -> Result<PathBuf, String> {
    let exe_path = std::env::current_exe()
        .map_err(|err| format!("failed to resolve executable path: {err}"))?;
    let exe_dir = exe_path
        .parent()
        .ok_or_else(|| String::from("executable has no parent directory"))?;
    let data_dir = exe_dir.join("data");
    fs::create_dir_all(&data_dir)
        .map_err(|err| format!("failed to create data directory {}: {err}", data_dir.display()))?;
    Ok(data_dir)
}

fn load_local_cooling_config() -> Result<CoolingConfig, String> {
    let path = local_data_dir()?.join("cooling.json");
    if !path.exists() {
        return Ok(CoolingConfig::default());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    CoolingConfig::from_json(&raw).map_err(|err| err.to_string())
}

fn save_local_cooling_config(config: &CoolingConfig) -> Result<(), String> {
    let path = local_data_dir()?.join("cooling.json");
    let json = config.to_json().map_err(|err| err.to_string())?;
    fs::write(&path, json).map_err(|err| format!("failed to write {}: {err}", path.display()))
}

fn load_local_mystic_light_config() -> Result<MysticLightConfig, String> {
    let path = local_data_dir()?.join("mystic_light.json");
    if !path.exists() {
        return Ok(MysticLightConfig::default());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    MysticLightConfig::from_json(&raw).map_err(|err| err.to_string())
}

fn save_local_mystic_light_config(config: &MysticLightConfig) -> Result<(), String> {
    let path = local_data_dir()?.join("mystic_light.json");
    let json = config.to_json().map_err(|err| err.to_string())?;
    fs::write(&path, json).map_err(|err| format!("failed to write {}: {err}", path.display()))
}

fn apply_cooling_in_process(config: &CoolingConfig) -> Result<(), String> {
    let idx = config
        .active_profile
        .min(COOLING_PROFILE_COUNT.saturating_sub(1));
    let profile = &config.profiles[idx];
    let snapshot = msi_core::collect_hardware_snapshot();
    let cpu_temp = snapshot
        .cpu
        .as_ref()
        .and_then(|c| c.temp_c)
        .unwrap_or(50.0);

    for (channel, mode) in profile.fans.iter().enumerate() {
        match mode {
            FanControlMode::Bios => {
                msi_core::set_fan_bios_auto(channel).map_err(|err| err.to_string())?;
            }
            FanControlMode::Manual(duty) => {
                msi_core::apply_fan_manual(channel, *duty).map_err(|err| err.to_string())?;
            }
            FanControlMode::Smart(curve) => {
                let duty = curve.evaluate(cpu_temp, cpu_temp, 0);
                msi_core::apply_fan_manual(channel, duty).map_err(|err| err.to_string())?;
            }
        }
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
    let running = matches!(send_service_request(&ServiceRequest::Ping), Ok(resp) if resp.ok);
    Ok(ServiceStatus {
        running,
        elevated: running || msi_core::msi_hal::privilege::is_process_elevated(),
        mode: String::from(if running { "Service" } else { "Direct HAL" }),
        version: String::from(env!("CARGO_PKG_VERSION")),
    })
}

#[tauri::command]
async fn get_monitor() -> Result<serde_json::Value, String> {
    if let Some(snap) = try_service_json(&ServiceRequest::GetMonitor)? {
        return Ok(snap);
    }
    serde_json::to_value(msi_core::collect_hardware_snapshot()).map_err(|err| err.to_string())
}

#[tauri::command]
async fn get_diagnosis() -> Result<serde_json::Value, String> {
    if let Some(snap) = try_service_json(&ServiceRequest::GetDiagnosis)? {
        return Ok(snap);
    }
    serde_json::to_value(msi_core::collect_system_diagnosis()).map_err(|err| err.to_string())
}

#[tauri::command]
async fn free_memory() -> Result<serde_json::Value, String> {
    if let Some(res) = try_service_json(&ServiceRequest::FreeMemory)? {
        return Ok(res);
    }
    let res = msi_core::free_up_memory().map_err(|err| err.to_string())?;
    serde_json::to_value(res).map_err(|err| err.to_string())
}

#[tauri::command]
async fn cleanup_disk() -> Result<(), String> {
    if try_service_ok(&ServiceRequest::CleanupDisk)? {
        return Ok(());
    }
    msi_core::launch_disk_cleanup().map_err(|err| err.to_string())
}

#[tauri::command]
async fn get_cooling_config() -> Result<CoolingConfig, String> {
    if let Some(cfg) = try_service_json(&ServiceRequest::GetCoolingConfig)? {
        return Ok(cfg);
    }
    load_local_cooling_config()
}

#[tauri::command]
async fn save_cooling_config(config: CoolingConfig) -> Result<(), String> {
    if try_service_ok(&ServiceRequest::SaveCoolingConfig(config.clone()))? {
        return Ok(());
    }
    save_local_cooling_config(&config)
}

#[tauri::command]
async fn apply_cooling_config(config: Option<CoolingConfig>) -> Result<(), String> {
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
    apply_cooling_in_process(&resolved)
}

#[tauri::command]
async fn set_fan_manual(channel: usize, duty_pct: u8) -> Result<(), String> {
    if try_service_ok(&ServiceRequest::SetFanManual { channel, duty_pct })? {
        return Ok(());
    }
    msi_core::apply_fan_manual(channel, duty_pct).map_err(|err| err.to_string())
}

#[tauri::command]
async fn restore_bios_fans() -> Result<(), String> {
    if try_service_ok(&ServiceRequest::RestoreBiosFans)? {
        return Ok(());
    }
    msi_core::restore_bios_fans().map_err(|err| err.to_string())
}

#[tauri::command]
async fn set_gpu_zero_frozr(enable: bool) -> Result<(), String> {
    if try_service_ok(&ServiceRequest::SetGpuZeroFrozr(enable))? {
        return Ok(());
    }
    msi_core::set_gpu_zero_frozr(enable).map_err(|err| err.to_string())
}

#[tauri::command]
async fn set_gpu_cooler_boost(enable: bool) -> Result<(), String> {
    if try_service_ok(&ServiceRequest::SetGpuCoolerBoost(enable))? {
        return Ok(());
    }
    msi_core::set_gpu_cooler_boost(enable).map_err(|err| err.to_string())
}

#[tauri::command]
async fn get_mystic_light_config() -> Result<MysticLightConfig, String> {
    if let Some(cfg) = try_service_json(&ServiceRequest::GetMysticLightConfig)? {
        return Ok(cfg);
    }
    load_local_mystic_light_config()
}

#[tauri::command]
async fn save_mystic_light_config(config: MysticLightConfig) -> Result<(), String> {
    if try_service_ok(&ServiceRequest::SaveMysticLightConfig(config.clone()))? {
        return Ok(());
    }
    save_local_mystic_light_config(&config)
}

#[tauri::command]
async fn apply_mystic_light_config(
    config: Option<MysticLightConfig>,
) -> Result<serde_json::Value, String> {
    let resolved = match config {
        Some(cfg) => cfg,
        None => {
            match try_service_json::<MysticLightConfig>(&ServiceRequest::GetMysticLightConfig)? {
                Some(cfg) => cfg,
                None => load_local_mystic_light_config()?,
            }
        }
    };
    if let Some(report) = try_service_json(&ServiceRequest::ApplyMysticLightConfig(
        resolved.clone(),
    ))? {
        return Ok(report);
    }
    save_local_mystic_light_config(&resolved)?;
    serde_json::to_value(apply_mystic_light(&resolved)).map_err(|err| err.to_string())
}

#[tauri::command]
async fn set_master_led(enable: bool) -> Result<(), String> {
    if try_service_ok(&ServiceRequest::SetMasterLed(enable))? {
        return Ok(());
    }
    if let Ok(mut cfg) = load_local_mystic_light_config() {
        cfg.master_on = enable;
        let _ = save_local_mystic_light_config(&cfg);
    }
    set_mb_global_led(enable).map_err(|err| err.to_string())
}

#[tauri::command]
async fn probe_rgb() -> Result<serde_json::Value, String> {
    if let Some(snap) = try_service_json(&ServiceRequest::ProbeRgb)? {
        return Ok(snap);
    }
    serde_json::to_value(msi_core::probe_rgb_devices()).map_err(|err| err.to_string())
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
    let builder = tauri::Builder::default()
        .manage(AppLifecycleState::default())
        .invoke_handler(tauri::generate_handler![
            get_service_status,
            get_monitor,
            get_diagnosis,
            free_memory,
            cleanup_disk,
            get_cooling_config,
            save_cooling_config,
            apply_cooling_config,
            set_fan_manual,
            restore_bios_fans,
            set_gpu_zero_frozr,
            set_gpu_cooler_boost,
            get_mystic_light_config,
            save_mystic_light_config,
            apply_mystic_light_config,
            set_master_led,
            probe_rgb,
        ])
        .setup(|app| {
            let show_item = MenuItem::with_id(app, "show", "Show Dashboard", true, None::<&str>)?;
            let restore_item = MenuItem::with_id(
                app,
                "restore_fans",
                "Restore BIOS Fans",
                true,
                None::<&str>,
            )?;
            let free_mem_item =
                MenuItem::with_id(app, "free_memory", "Free Up Memory", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;

            let menu = Menu::with_items(
                app,
                &[&show_item, &restore_item, &free_mem_item, &quit_item],
            )?;

            let mut tray_builder = TrayIconBuilder::new()
                .tooltip("MSI Center Rust")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_or_recreate_main_window(app),
                    "restore_fans" => {
                        std::thread::spawn(|| {
                            if let Ok(None) = try_service(&ServiceRequest::RestoreBiosFans) {
                                let _ = msi_core::restore_bios_fans();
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
                        app.state::<AppLifecycleState>()
                            .allow_exit
                            .store(true, Ordering::SeqCst);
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
