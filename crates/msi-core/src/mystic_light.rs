//! Mystic Light RGB state, style mappings, profile persistence, and multi-device apply.

use std::str::FromStr;

use msi_hal::{
    HalError, HalResult,
    gpu_nvidia::{GpuRgbStyle, apply_gpu_rgb_nv5000},
    rgb_dram_smbus::{DramRgbMode, apply_dram_rgb},
    rgb_mb_hid::{MbLightingMode, MbZone, apply_mb_all_zones, apply_mb_zone, set_mb_global_led},
};
use serde::{Deserialize, Serialize};

/// Number of Mystic Light profiles stored in [`MysticLightConfig`].
pub const MYSTIC_PROFILE_COUNT: usize = 3;

/// Number of favorite RGB presets stored in [`MysticLightConfig`].
pub const FAVORITE_COLOR_COUNT: usize = 8;

/// Unified Mystic Light animation style across Motherboard, GPU, and DRAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum LedStyle {
    Off,
    #[default]
    Steady,
    Breathing,
    Flashing,
    DoubleFlashing,
    Flowing,
    Rainbow,
    RainbowWave,
    Wave,
    Meteor,
    Lightning,
    Marquee,
    Chase,
}

/// Motherboard RGB header target when `sync_all` is disabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MbTargetZone {
    #[default]
    All,
    Jrgb1,
    Jrgb2,
    Jrainbow1,
    Jrainbow2,
    OnboardLed,
}

impl MbTargetZone {
    /// Converts to a specific [`MbZone`], or `None` for [`MbTargetZone::All`].
    pub const fn to_hal_zone(self) -> Option<MbZone> {
        match self {
            Self::All => None,
            Self::Jrgb1 => Some(MbZone::Jrgb1),
            Self::Jrgb2 => Some(MbZone::Jrgb2),
            Self::Jrainbow1 => Some(MbZone::Jrainbow1),
            Self::Jrainbow2 => Some(MbZone::Jrainbow2),
            Self::OnboardLed => Some(MbZone::OnboardLed),
        }
    }
}

impl LedStyle {
    /// Converts this unified style to the Motherboard HID lighting mode.
    pub const fn to_mb_mode(self) -> MbLightingMode {
        match self {
            Self::Off => MbLightingMode::Off,
            Self::Steady => MbLightingMode::Steady,
            Self::Breathing => MbLightingMode::Breathing,
            Self::Flashing => MbLightingMode::Flashing,
            Self::DoubleFlashing => MbLightingMode::DoubleFlashing,
            Self::Flowing => MbLightingMode::RainbowWave,
            Self::Rainbow => MbLightingMode::Rainbow,
            Self::RainbowWave | Self::Wave => MbLightingMode::RainbowWave,
            Self::Meteor => MbLightingMode::Meteor,
            Self::Lightning => MbLightingMode::Lightning,
            Self::Marquee | Self::Chase => MbLightingMode::Marquee,
        }
    }

    /// Converts this unified style to the NVIDIA GPU NV5000 I2C style.
    pub const fn to_gpu_style(self) -> GpuRgbStyle {
        match self {
            Self::Off => GpuRgbStyle::Off,
            Self::Steady => GpuRgbStyle::Steady,
            Self::Breathing => GpuRgbStyle::Breath,
            Self::Flashing => GpuRgbStyle::Flashing,
            Self::DoubleFlashing => GpuRgbStyle::DoubleFlashing,
            Self::Flowing => GpuRgbStyle::Flowing,
            Self::Rainbow => GpuRgbStyle::ColorCycle,
            Self::RainbowWave => GpuRgbStyle::FlowingRgb,
            Self::Wave => GpuRgbStyle::Wave,
            Self::Meteor => GpuRgbStyle::Meteor,
            Self::Lightning => GpuRgbStyle::Lightning,
            Self::Marquee | Self::Chase => GpuRgbStyle::Marquee,
        }
    }

    /// Converts this unified style to the ENE DDR5 DRAM SMBus mode.
    pub const fn to_dram_mode(self) -> DramRgbMode {
        match self {
            Self::Off => DramRgbMode::Off,
            Self::Steady => DramRgbMode::Static,
            Self::Breathing => DramRgbMode::Breathing,
            Self::Flashing | Self::DoubleFlashing | Self::Lightning => DramRgbMode::Flashing,
            Self::Flowing | Self::Wave => DramRgbMode::ColorCycle,
            Self::Rainbow | Self::RainbowWave => DramRgbMode::Rainbow,
            Self::Meteor => DramRgbMode::ChaseFade,
            Self::Marquee | Self::Chase => DramRgbMode::Chase,
        }
    }
}

impl From<LedStyle> for MbLightingMode {
    fn from(style: LedStyle) -> Self {
        style.to_mb_mode()
    }
}

impl From<LedStyle> for GpuRgbStyle {
    fn from(style: LedStyle) -> Self {
        style.to_gpu_style()
    }
}

impl From<LedStyle> for DramRgbMode {
    fn from(style: LedStyle) -> Self {
        style.to_dram_mode()
    }
}

impl FromStr for LedStyle {
    type Err = HalError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase().replace(['-', '_', ' '], "");
        match normalized.as_str() {
            "off" | "disable" => Ok(Self::Off),
            "steady" | "static" => Ok(Self::Steady),
            "breathing" | "breath" => Ok(Self::Breathing),
            "flashing" => Ok(Self::Flashing),
            "doubleflashing" => Ok(Self::DoubleFlashing),
            "flowing" => Ok(Self::Flowing),
            "rainbow" | "colorcycle" => Ok(Self::Rainbow),
            "rainbowwave" | "flowingrgb" => Ok(Self::RainbowWave),
            "wave" => Ok(Self::Wave),
            "meteor" => Ok(Self::Meteor),
            "lightning" => Ok(Self::Lightning),
            "marquee" => Ok(Self::Marquee),
            "chase" => Ok(Self::Chase),
            _ => Err(HalError::Other(format!("unknown LED style: {s}"))),
        }
    }
}

/// Per-device RGB parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRgbSetting {
    pub style: LedStyle,
    pub rgb1: [u8; 3],
    pub rgb2: [u8; 3],
    pub brightness: u8,
    pub speed: u8,
    #[serde(default)]
    pub mb_zone: MbTargetZone,
}

impl Default for DeviceRgbSetting {
    fn default() -> Self {
        Self {
            style: LedStyle::Steady,
            rgb1: [255, 0, 0],
            rgb2: [0, 0, 255],
            brightness: 100,
            speed: 50,
            mb_zone: MbTargetZone::All,
        }
    }
}

/// A named Mystic Light profile for Motherboard, GPU, and DRAM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MysticLightProfile {
    pub name: String,
    pub mb: DeviceRgbSetting,
    pub gpu: DeviceRgbSetting,
    pub dram: DeviceRgbSetting,
}

impl MysticLightProfile {
    /// Creates a default Mystic Light profile with the given name.
    pub fn with_name(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            mb: DeviceRgbSetting::default(),
            gpu: DeviceRgbSetting::default(),
            dram: DeviceRgbSetting::default(),
        }
    }
}

impl Default for MysticLightProfile {
    fn default() -> Self {
        Self::with_name("Profile 1")
    }
}

/// Top-level Mystic Light configuration matching MSI Center Profile 1..3 + Sync All.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MysticLightConfig {
    pub master_on: bool,
    pub active_profile: usize,
    pub sync_all: bool,
    pub profiles: [MysticLightProfile; MYSTIC_PROFILE_COUNT],
    pub favorite_colors: [[u8; 3]; FAVORITE_COLOR_COUNT],
}

impl Default for MysticLightConfig {
    fn default() -> Self {
        Self {
            master_on: true,
            active_profile: 0,
            sync_all: false,
            profiles: std::array::from_fn(|idx| {
                MysticLightProfile::with_name(format!("Profile {}", idx + 1))
            }),
            favorite_colors: [
                [255, 0, 0],
                [255, 128, 0],
                [255, 255, 0],
                [0, 255, 0],
                [0, 255, 255],
                [0, 0, 255],
                [128, 0, 255],
                [255, 255, 255],
            ],
        }
    }
}

impl MysticLightConfig {
    /// Serializes the Mystic Light configuration to pretty-printed JSON.
    pub fn to_json(&self) -> HalResult<String> {
        serde_json::to_string_pretty(self).map_err(|err| {
            HalError::Other(format!("failed to serialize Mystic Light config: {err}"))
        })
    }

    /// Deserializes a Mystic Light configuration from JSON and validates `active_profile`.
    pub fn from_json(json: &str) -> HalResult<Self> {
        let cfg: Self = serde_json::from_str(json)
            .map_err(|err| HalError::Other(format!("failed to parse Mystic Light config: {err}")))?;
        if cfg.active_profile >= MYSTIC_PROFILE_COUNT {
            return Err(HalError::Other(format!(
                "active profile index {} out of range (expected 0..{MYSTIC_PROFILE_COUNT})",
                cfg.active_profile
            )));
        }
        Ok(cfg)
    }
}

/// Device target selector for per-device Mystic Light updates when `sync_all` is `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RgbTarget {
    Mb,
    Gpu,
    Dram,
}

/// Per-device result report returned by [`apply_config`] and [`apply_target`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApplyRgbReport {
    pub motherboard: Result<(), String>,
    pub gpu: Result<(), String>,
    pub dram: Result<(), String>,
}

impl ApplyRgbReport {
    /// Returns `true` if all three devices succeeded.
    pub fn all_ok(&self) -> bool {
        self.motherboard.is_ok() && self.gpu.is_ok() && self.dram.is_ok()
    }
}

fn map_hal_res<T>(res: HalResult<T>) -> Result<(), String> {
    res.map(|_| ()).map_err(|err| err.to_string())
}

fn scale_gpu_brightness(brightness_0_100: u8) -> u8 {
    (brightness_0_100.clamp(1, 100) as u16).div_ceil(20) as u8
}

/// Maps the UI speed slider (`0..=100%`) to the 3 hardware levels (`0 = Low`, `1 = Medium`, `2 = High`).
fn speed_level(speed_0_100: u8) -> u8 {
    match speed_0_100 {
        0..=33 => 0,
        34..=66 => 1,
        _ => 2,
    }
}

fn scale_gpu_speed(speed_0_100: u8) -> u8 {
    speed_level(speed_0_100) + 1
}

fn scale_mb_brightness(brightness_0_100: u8) -> u8 {
    (brightness_0_100.min(100) as u16).div_ceil(10) as u8
}

fn gpu_color_mode(style: LedStyle, rgb1: [u8; 3], rgb2: [u8; 3]) -> u8 {
    match style {
        LedStyle::Rainbow | LedStyle::RainbowWave => 0,
        LedStyle::Wave if rgb1 == rgb2 => 0,
        _ => 1,
    }
}

fn scale_rgb_brightness(rgb: [u8; 3], brightness_0_100: u8) -> [u8; 3] {
    let pct = u16::from(brightness_0_100.min(100));
    [
        ((u16::from(rgb[0]) * pct) / 100) as u8,
        ((u16::from(rgb[1]) * pct) / 100) as u8,
        ((u16::from(rgb[2]) * pct) / 100) as u8,
    ]
}

/// Applies the active Mystic Light configuration across all devices (`target == None` or
/// `sync_all == true`) or only the selected [`RgbTarget`] (`sync_all == false`).
pub fn apply_target(config: &MysticLightConfig, target: Option<RgbTarget>) -> ApplyRgbReport {
    if !config.master_on {
        let motherboard = map_hal_res(set_mb_global_led(false));
        let gpu = map_hal_res(apply_gpu_rgb_nv5000(
            GpuRgbStyle::Off,
            [0, 0, 0],
            [0, 0, 0],
            [0, 0, 0],
            1,
            1,
            0,
        ));
        let dram = map_hal_res(apply_dram_rgb(DramRgbMode::Off, [0, 0, 0], [0, 0, 0], 0));
        return ApplyRgbReport {
            motherboard,
            gpu,
            dram,
        };
    }

    let profile = &config.profiles[config.active_profile.min(MYSTIC_PROFILE_COUNT - 1)];
    let mb_cfg = profile.mb;
    let gpu_cfg = if config.sync_all {
        profile.mb
    } else {
        profile.gpu
    };
    let dram_cfg = if config.sync_all {
        profile.mb
    } else {
        profile.dram
    };

    let apply_mb = config.sync_all || matches!(target, None | Some(RgbTarget::Mb));
    let apply_gpu = config.sync_all || matches!(target, None | Some(RgbTarget::Gpu));
    let apply_dram = config.sync_all || matches!(target, None | Some(RgbTarget::Dram));

    let motherboard = if apply_mb {
        map_hal_res(set_mb_global_led(true).and_then(|()| {
            let bright = scale_mb_brightness(mb_cfg.brightness);
            let spd = speed_level(mb_cfg.speed);
            if !config.sync_all
                && let Some(zone) = mb_cfg.mb_zone.to_hal_zone()
            {
                apply_mb_zone(
                    zone,
                    mb_cfg.style.into(),
                    mb_cfg.rgb1,
                    mb_cfg.rgb2,
                    bright,
                    spd,
                    true,
                )
            } else {
                apply_mb_all_zones(
                    mb_cfg.style.into(),
                    mb_cfg.rgb1,
                    mb_cfg.rgb2,
                    bright,
                    spd,
                    true,
                )
            }
        }))
    } else {
        Ok(())
    };

    let gpu = if apply_gpu {
        let gpu_rgb2 = if gpu_cfg.style == LedStyle::Breathing && gpu_cfg.rgb2 == gpu_cfg.rgb1 {
            [0, 0, 0]
        } else {
            gpu_cfg.rgb2
        };
        map_hal_res(apply_gpu_rgb_nv5000(
            gpu_cfg.style.into(),
            gpu_cfg.rgb1,
            gpu_rgb2,
            gpu_rgb2,
            scale_gpu_brightness(gpu_cfg.brightness),
            scale_gpu_speed(gpu_cfg.speed),
            gpu_color_mode(gpu_cfg.style, gpu_cfg.rgb1, gpu_cfg.rgb2),
        ))
    } else {
        Ok(())
    };

    let dram = if apply_dram {
        let dram_rgb1 = scale_rgb_brightness(dram_cfg.rgb1, dram_cfg.brightness);
        let dram_rgb2 = if dram_cfg.style == LedStyle::Steady {
            dram_rgb1
        } else {
            scale_rgb_brightness(dram_cfg.rgb2, dram_cfg.brightness)
        };
        map_hal_res(apply_dram_rgb(
            dram_cfg.style.into(),
            dram_rgb1,
            dram_rgb2,
            speed_level(dram_cfg.speed),
        ))
    } else {
        Ok(())
    };

    ApplyRgbReport {
        motherboard,
        gpu,
        dram,
    }
}

/// Applies the active Mystic Light configuration independently to Motherboard, GPU, and DRAM,
/// isolating per-device errors into [`ApplyRgbReport`].
pub fn apply_config(config: &MysticLightConfig) -> ApplyRgbReport {
    apply_target(config, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_percent_maps_to_three_hardware_levels() {
        assert_eq!(speed_level(0), 0);
        assert_eq!(speed_level(33), 0);
        assert_eq!(speed_level(50), 1);
        assert_eq!(speed_level(100), 2);
        assert_eq!(scale_gpu_speed(0), 1);
        assert_eq!(scale_gpu_speed(100), 3);
    }

    #[test]
    fn led_style_from_str_parses_variants_and_aliases() {
        assert_eq!(LedStyle::from_str("off").ok(), Some(LedStyle::Off));
        assert_eq!(LedStyle::from_str("Static").ok(), Some(LedStyle::Steady));
        assert_eq!(
            LedStyle::from_str("double_flashing").ok(),
            Some(LedStyle::DoubleFlashing)
        );
        assert_eq!(
            LedStyle::from_str("rainbow-wave").ok(),
            Some(LedStyle::RainbowWave)
        );
        assert!(LedStyle::from_str("unknown_mode").is_err());
    }

    #[test]
    fn led_style_maps_to_all_hal_enums() {
        assert_eq!(MbLightingMode::from(LedStyle::Off), MbLightingMode::Off);
        assert_eq!(
            MbLightingMode::from(LedStyle::Steady),
            MbLightingMode::Steady
        );
        assert_eq!(
            MbLightingMode::from(LedStyle::RainbowWave),
            MbLightingMode::RainbowWave
        );
        assert_eq!(
            MbLightingMode::from(LedStyle::Marquee),
            MbLightingMode::Marquee
        );

        assert_eq!(GpuRgbStyle::from(LedStyle::Breathing), GpuRgbStyle::Breath);
        assert_eq!(
            GpuRgbStyle::from(LedStyle::Rainbow),
            GpuRgbStyle::ColorCycle
        );
        assert_eq!(
            GpuRgbStyle::from(LedStyle::RainbowWave),
            GpuRgbStyle::FlowingRgb
        );

        assert_eq!(DramRgbMode::from(LedStyle::Steady), DramRgbMode::Static);
        assert_eq!(
            DramRgbMode::from(LedStyle::DoubleFlashing),
            DramRgbMode::Flashing
        );
        assert_eq!(DramRgbMode::from(LedStyle::Meteor), DramRgbMode::ChaseFade);
        assert_eq!(DramRgbMode::from(LedStyle::Marquee), DramRgbMode::Chase);
        assert_eq!(DramRgbMode::from(LedStyle::Wave), DramRgbMode::ColorCycle);
    }

    #[test]
    fn rgb_target_serializes_lowercase() {
        assert_eq!(serde_json::to_string(&RgbTarget::Mb).unwrap(), "\"mb\"");
        assert_eq!(serde_json::to_string(&RgbTarget::Gpu).unwrap(), "\"gpu\"");
        assert_eq!(
            serde_json::to_string(&RgbTarget::Dram).unwrap(),
            "\"dram\""
        );
    }

    #[test]
    fn mystic_light_config_json_round_trip_and_validation() {
        let mut cfg = MysticLightConfig {
            sync_all: true,
            active_profile: 1,
            ..Default::default()
        };
        cfg.profiles[1].mb = DeviceRgbSetting {
            style: LedStyle::Breathing,
            rgb1: [12, 34, 56],
            rgb2: [78, 90, 12],
            brightness: 80,
            speed: 40,
            mb_zone: MbTargetZone::Jrainbow1,
        };

        let json = cfg.to_json().expect("serialize mystic light config");
        let parsed = MysticLightConfig::from_json(&json).expect("parse mystic light config");
        assert_eq!(parsed, cfg);

        let invalid_json = json.replace("\"active_profile\": 1", "\"active_profile\": 3");
        assert!(MysticLightConfig::from_json(&invalid_json).is_err());
    }
}
