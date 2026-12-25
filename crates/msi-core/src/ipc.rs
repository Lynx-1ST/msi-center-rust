//! Named Pipe IPC protocol and JSON configuration persistence for `msi-service`.

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cooling::CoolingConfig;
use crate::mystic_light::{MysticLightConfig, RgbTarget};

/// Windows Named Pipe endpoint shared between `msi-service` and clients.
pub const PIPE_NAME: &str = r"\\.\pipe\MsiCenterRust";

const COOLING_CONFIG_FILE: &str = "cooling.json";
const MYSTIC_LIGHT_CONFIG_FILE: &str = "mystic_light.json";

/// Request sent from `msi-cli` / GUI clients to `msi-service` over the Named Pipe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", content = "payload")]
pub enum ServiceRequest {
    Ping,
    GetMonitor,
    GetDiagnosis,
    RefreshDiagnosis,
    FreeMemory,
    CleanupDisk,
    GetCoolingConfig,
    SaveCoolingConfig(CoolingConfig),
    ApplyCoolingConfig(CoolingConfig),
    SetFanManual { channel: usize, duty_pct: u8 },
    RestoreBiosFans,
    SetGpuZeroFrozr(bool),
    SetGpuCoolerBoost(bool),
    GetCoolerBoostStatus,
    GetMysticLightConfig,
    SaveMysticLightConfig(MysticLightConfig),
    ApplyMysticLightConfig(MysticLightConfig),
    ApplyMysticLightTarget {
        config: MysticLightConfig,
        target: RgbTarget,
    },
    SetMasterLed(bool),
    ProbeRgb,
    StopMsiMysticLight,
    GetAutostartStatus,
    SetServiceAutostart {
        enable: bool,
        service_exe: String,
    },
}

/// Response returned by `msi-service` as a single JSON line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceResponse {
    pub ok: bool,
    pub data: Option<serde_json::Value>,
    pub error: Option<String>,
}

impl ServiceResponse {
    /// Builds a successful response containing a JSON-serialized payload.
    pub fn ok_json<T: Serialize>(val: &T) -> Self {
        match serde_json::to_value(val) {
            Ok(data) => Self {
                ok: true,
                data: Some(data),
                error: None,
            },
            Err(err) => Self::err(format!("failed to serialize response payload: {err}")),
        }
    }

    /// Builds a successful response with no payload data.
    pub fn ok_empty() -> Self {
        Self {
            ok: true,
            data: None,
            error: None,
        }
    }

    /// Builds an error response with a human-readable message.
    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(msg.into()),
        }
    }
}

unsafe extern "system" {
    fn WaitNamedPipeW(lpNamedPipeName: *const u16, nTimeOut: u32) -> i32;
}

/// Returns `%ProgramData%\MsiCenterRust` for shared `msi-service` configuration storage.
pub fn shared_config_dir() -> PathBuf {
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("MsiCenterRust")
}

/// Returns `%LOCALAPPDATA%\MsiCenterRust` for per-user UI fallback configuration storage.
pub fn local_user_config_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    base.join("MsiCenterRust")
}

fn open_pipe_with_retry() -> Result<std::fs::File, String> {
    const ERROR_PIPE_BUSY: i32 = 231;
    let wide_name: Vec<u16> = PIPE_NAME.encode_utf16().chain(std::iter::once(0)).collect();

    for attempt in 0..6 {
        match OpenOptions::new().read(true).write(true).open(PIPE_NAME) {
            Ok(file) => return Ok(file),
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempt < 5 => {
                // SAFETY: `wide_name` is NUL-terminated UTF-16.
                unsafe {
                    WaitNamedPipeW(wide_name.as_ptr(), 150);
                }
            }
            Err(err) => {
                return Err(format!("failed to connect to service pipe {PIPE_NAME}: {err}"));
            }
        }
    }

    Err(format!("timed out waiting for busy service pipe {PIPE_NAME}"))
}

/// Sends a single [`ServiceRequest`] to `msi-service` over [`PIPE_NAME`] and reads one [`ServiceResponse`].
pub fn send_service_request(req: &ServiceRequest) -> Result<ServiceResponse, String> {
    let mut payload =
        serde_json::to_string(req).map_err(|err| format!("failed to serialize request: {err}"))?;
    payload.push('\n');

    let mut pipe = open_pipe_with_retry()?;

    pipe.write_all(payload.as_bytes())
        .map_err(|err| format!("failed to write request to service pipe: {err}"))?;
    pipe.flush()
        .map_err(|err| format!("failed to flush request to service pipe: {err}"))?;

    let mut reader = BufReader::new(&pipe);
    let mut line = String::new();
    let bytes = reader
        .read_line(&mut line)
        .map_err(|err| format!("failed to read response from service pipe: {err}"))?;

    if bytes == 0 {
        return Err(String::from("service pipe closed before sending a response"));
    }

    serde_json::from_str(line.trim())
        .map_err(|err| format!("failed to parse service response JSON: {err}"))
}

/// Returns `true` if `dir/cooling.json` has been explicitly saved on disk.
pub fn has_saved_cooling_config(dir: &Path) -> bool {
    dir.join(COOLING_CONFIG_FILE).exists()
}

/// Loads [`CoolingConfig`] from `dir/cooling.json`, falling back to [`CoolingConfig::default`]
/// if the file does not exist or cannot be parsed.
pub fn load_cooling_config(dir: &Path) -> CoolingConfig {
    let path = dir.join(COOLING_CONFIG_FILE);
    match fs::read_to_string(&path) {
        Ok(contents) => CoolingConfig::from_json(&contents).unwrap_or_default(),
        Err(_) => CoolingConfig::default(),
    }
}

/// Saves [`CoolingConfig`] to `dir/cooling.json`, creating `dir` if necessary.
pub fn save_cooling_config(dir: &Path, cfg: &CoolingConfig) -> Result<(), String> {
    fs::create_dir_all(dir)
        .map_err(|err| format!("failed to create config directory {}: {err}", dir.display()))?;
    let json = cfg.to_json().map_err(|err| err.to_string())?;
    let path = dir.join(COOLING_CONFIG_FILE);
    fs::write(&path, json)
        .map_err(|err| format!("failed to write cooling config {}: {err}", path.display()))
}

/// Returns `true` if `dir/mystic_light.json` has been explicitly saved on disk.
pub fn has_saved_mystic_light_config(dir: &Path) -> bool {
    dir.join(MYSTIC_LIGHT_CONFIG_FILE).exists()
}

/// Loads [`MysticLightConfig`] from `dir/mystic_light.json`, falling back to
/// [`MysticLightConfig::default`] if the file does not exist or cannot be parsed.
pub fn load_mystic_light_config(dir: &Path) -> MysticLightConfig {
    let path = dir.join(MYSTIC_LIGHT_CONFIG_FILE);
    match fs::read_to_string(&path) {
        Ok(contents) => MysticLightConfig::from_json(&contents).unwrap_or_default(),
        Err(_) => MysticLightConfig::default(),
    }
}

/// Saves [`MysticLightConfig`] to `dir/mystic_light.json`, creating `dir` if necessary.
pub fn save_mystic_light_config(dir: &Path, cfg: &MysticLightConfig) -> Result<(), String> {
    fs::create_dir_all(dir)
        .map_err(|err| format!("failed to create config directory {}: {err}", dir.display()))?;
    let json = cfg.to_json().map_err(|err| err.to_string())?;
    let path = dir.join(MYSTIC_LIGHT_CONFIG_FILE);
    fs::write(&path, json).map_err(|err| {
        format!(
            "failed to write mystic light config {}: {err}",
            path.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cooling::{FanControlMode, FrozrAiMode};
    use crate::mystic_light::LedStyle;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "msi_core_ipc_test_{label}_{}_{}",
            std::process::id(),
            nanos
        ))
    }

    #[test]
    fn service_request_json_round_trip() {
        let mut cooling = CoolingConfig::default();
        cooling.profiles[0].frozr_ai = FrozrAiMode::Performance;
        cooling.profiles[0].fans[1] = FanControlMode::Manual(70);

        let mut mystic = MysticLightConfig {
            sync_all: true,
            ..Default::default()
        };
        mystic.profiles[0].mb.style = LedStyle::Rainbow;

        let requests = [
            ServiceRequest::Ping,
            ServiceRequest::GetMonitor,
            ServiceRequest::GetDiagnosis,
            ServiceRequest::RefreshDiagnosis,
            ServiceRequest::FreeMemory,
            ServiceRequest::CleanupDisk,
            ServiceRequest::GetCoolingConfig,
            ServiceRequest::SaveCoolingConfig(cooling.clone()),
            ServiceRequest::ApplyCoolingConfig(cooling),
            ServiceRequest::SetFanManual {
                channel: 2,
                duty_pct: 65,
            },
            ServiceRequest::RestoreBiosFans,
            ServiceRequest::SetGpuZeroFrozr(false),
            ServiceRequest::SetGpuCoolerBoost(true),
            ServiceRequest::GetCoolerBoostStatus,
            ServiceRequest::GetMysticLightConfig,
            ServiceRequest::SaveMysticLightConfig(mystic.clone()),
            ServiceRequest::ApplyMysticLightConfig(mystic.clone()),
            ServiceRequest::ApplyMysticLightTarget {
                config: mystic,
                target: RgbTarget::Gpu,
            },
            ServiceRequest::SetMasterLed(false),
            ServiceRequest::ProbeRgb,
            ServiceRequest::StopMsiMysticLight,
            ServiceRequest::GetAutostartStatus,
            ServiceRequest::SetServiceAutostart {
                enable: true,
                service_exe: String::from(r"D:\Program Files\MSI Center Rust\msi-service.exe"),
            },
        ];

        for req in &requests {
            let json = serde_json::to_string(req).expect("serialize request");
            let decoded: ServiceRequest =
                serde_json::from_str(&json).expect("deserialize request");
            assert_eq!(&decoded, req);
        }
    }

    #[test]
    fn service_response_json_round_trip() {
        let ok_resp = ServiceResponse::ok_json(&42_u32);
        assert!(ok_resp.ok);
        assert_eq!(ok_resp.data, Some(serde_json::json!(42)));
        assert_eq!(ok_resp.error, None);

        let json = serde_json::to_string(&ok_resp).expect("serialize ok response");
        let parsed: ServiceResponse =
            serde_json::from_str(&json).expect("deserialize ok response");
        assert_eq!(parsed, ok_resp);

        let err_resp = ServiceResponse::err("access denied");
        assert!(!err_resp.ok);
        assert_eq!(err_resp.data, None);
        assert_eq!(err_resp.error.as_deref(), Some("access denied"));

        let err_json = serde_json::to_string(&err_resp).expect("serialize err response");
        let parsed_err: ServiceResponse =
            serde_json::from_str(&err_json).expect("deserialize err response");
        assert_eq!(parsed_err, err_resp);
    }

    #[test]
    fn cooling_config_save_load_and_fallback() {
        let dir = unique_temp_dir("cooling");
        let default_loaded = load_cooling_config(&dir);
        assert_eq!(default_loaded, CoolingConfig::default());

        let mut cfg = CoolingConfig {
            active_profile: 2,
            ..Default::default()
        };
        cfg.profiles[2].name = String::from("Quiet");
        cfg.profiles[2].fans[0] = FanControlMode::Manual(45);

        save_cooling_config(&dir, &cfg).expect("save cooling config");
        let loaded = load_cooling_config(&dir);
        assert_eq!(loaded, cfg);

        // Corrupted JSON falls back to default.
        fs::write(dir.join(COOLING_CONFIG_FILE), "{not valid json").expect("write corrupt json");
        assert_eq!(load_cooling_config(&dir), CoolingConfig::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mystic_light_config_save_load_and_fallback() {
        let dir = unique_temp_dir("mystic");
        let default_loaded = load_mystic_light_config(&dir);
        assert_eq!(default_loaded, MysticLightConfig::default());

        let mut cfg = MysticLightConfig {
            master_on: false,
            active_profile: 1,
            sync_all: true,
            ..Default::default()
        };
        cfg.profiles[1].mb.style = LedStyle::Breathing;

        save_mystic_light_config(&dir, &cfg).expect("save mystic light config");
        let loaded = load_mystic_light_config(&dir);
        assert_eq!(loaded, cfg);

        // Out-of-range active_profile falls back to default.
        fs::write(
            dir.join(MYSTIC_LIGHT_CONFIG_FILE),
            r#"{"master_on":true,"active_profile":99}"#,
        )
        .expect("write invalid json");
        assert_eq!(load_mystic_light_config(&dir), MysticLightConfig::default());

        let _ = fs::remove_dir_all(&dir);
    }
}
