//! Cooling, Smart Fan curves, FROZR AI Cooling, and profile configuration.

use msi_hal::{HalError, HalResult};
use serde::{Deserialize, Serialize};

/// Number of fan channels in a cooling profile (`CPU1`, `PUMP1`, `SYS1`..`SYS6`).
pub const FAN_CHANNEL_COUNT: usize = 8;

/// Number of cooling profiles stored in [`CoolingConfig`].
pub const COOLING_PROFILE_COUNT: usize = 5;

/// A single temperature-to-duty point on a fan curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanCurvePoint {
    pub temp_c: u8,
    pub duty_pct: u8,
}

impl FanCurvePoint {
    /// Creates a new curve point, clamping `duty_pct` to `0..=100`.
    pub const fn new(temp_c: u8, duty_pct: u8) -> Self {
        let clamped = if duty_pct > 100 { 100 } else { duty_pct };
        Self {
            temp_c,
            duty_pct: clamped,
        }
    }
}

/// Piecewise linear interpolation over an ordered slice of [`FanCurvePoint`]s.
///
/// Matches `CC_Engine_x64.exe` (`0x1403818d0` / `0x14038d480`):
/// - `T <= T_first` -> `D_first`
/// - `T_i < T <= T_{i+1}` -> `round(D_i + (D_{i+1} - D_i) * (T - T_i) / (T_{i+1} - T_i))`
/// - `T >= T_last` -> `D_last`
pub fn interpolate_curve(points: &[FanCurvePoint], temp_c: f32) -> u8 {
    let Some(first) = points.first() else {
        return 0;
    };
    let Some(last) = points.last() else {
        return 0;
    };

    if !temp_c.is_finite() {
        return first.duty_pct.min(100);
    }

    if temp_c <= f32::from(first.temp_c) {
        return first.duty_pct.min(100);
    }

    for pair in points.windows(2) {
        let p0 = pair[0];
        let p1 = pair[1];
        let t1 = f32::from(p1.temp_c);
        if temp_c <= t1 {
            if p1.temp_c <= p0.temp_c {
                return p1.duty_pct.min(100);
            }
            let t0 = f32::from(p0.temp_c);
            let d0 = f32::from(p0.duty_pct.min(100));
            let d1 = f32::from(p1.duty_pct.min(100));
            let ratio = (temp_c - t0) / (t1 - t0);
            return (d0 + (d1 - d0) * ratio).round().clamp(0.0, 100.0) as u8;
        }
    }

    last.duty_pct.min(100)
}

/// 4-point Smart Fan curve with temperature source and step-down hysteresis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartFanCurve {
    pub points: [FanCurvePoint; 4],
    pub temp_source: String,
    pub hysteresis_c: u8,
}

impl Default for SmartFanCurve {
    fn default() -> Self {
        Self {
            points: [
                FanCurvePoint::new(40, 30),
                FanCurvePoint::new(55, 50),
                FanCurvePoint::new(70, 75),
                FanCurvePoint::new(85, 100),
            ],
            temp_source: String::from("CPU"),
            hysteresis_c: 2,
        }
    }
}

impl SmartFanCurve {
    /// Evaluates the target duty percentage (`0..=100`) using piecewise linear
    /// interpolation and step-down hysteresis.
    ///
    /// Rising temperatures update immediately. Falling temperatures hold `last_duty`
    /// until `last_temp_c - temp_c >= hysteresis_c`.
    pub fn evaluate(&self, temp_c: f32, last_temp_c: f32, last_duty: u8) -> u8 {
        if !temp_c.is_finite() {
            return last_duty.min(100);
        }

        if self.hysteresis_c > 0
            && last_temp_c.is_finite()
            && temp_c < last_temp_c
            && (last_temp_c - temp_c) < f32::from(self.hysteresis_c)
        {
            return last_duty.min(100);
        }

        interpolate_curve(&self.points, temp_c)
    }
}

/// Per-fan control mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FanControlMode {
    #[default]
    Bios,
    Smart(SmartFanCurve),
    Manual(u8),
}

/// FROZR AI Cooling mode (`01-cooling-and-sensors.md` §4.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FrozrAiMode {
    #[default]
    Off,
    Performance,
    Silent,
    Customize {
        cpu_curve: [FanCurvePoint; 3],
        gpu_curve: [FanCurvePoint; 3],
    },
}

/// Hardcoded FROZR AI Performance CPU curve: `(65°C, 40%)`, `(80°C, 60%)`, `(90°C, 100%)`.
pub const FROZR_PERFORMANCE_CPU_CURVE: [FanCurvePoint; 3] = [
    FanCurvePoint::new(65, 40),
    FanCurvePoint::new(80, 60),
    FanCurvePoint::new(90, 100),
];

/// Hardcoded FROZR AI Performance GPU curve: `(60°C, 45%)`, `(70°C, 60%)`, `(75°C, 80%)`.
pub const FROZR_PERFORMANCE_GPU_CURVE: [FanCurvePoint; 3] = [
    FanCurvePoint::new(60, 45),
    FanCurvePoint::new(70, 60),
    FanCurvePoint::new(75, 80),
];

/// Hardcoded FROZR AI Silent CPU curve: `(85°C, 25%)`, `(95°C, 35%)`, `(100°C, 50%)`.
pub const FROZR_SILENT_CPU_CURVE: [FanCurvePoint; 3] = [
    FanCurvePoint::new(85, 25),
    FanCurvePoint::new(95, 35),
    FanCurvePoint::new(100, 50),
];

/// Hardcoded FROZR AI Silent GPU curve: `(55°C, 35%)`, `(65°C, 55%)`, `(75°C, 70%)`.
pub const FROZR_SILENT_GPU_CURVE: [FanCurvePoint; 3] = [
    FanCurvePoint::new(55, 35),
    FanCurvePoint::new(65, 55),
    FanCurvePoint::new(75, 70),
];

impl FrozrAiMode {
    /// Evaluates the FROZR AI target fan duty (`0..=100`) from CPU and GPU temperatures.
    ///
    /// - `Off` -> `None`
    /// - `Performance` / `Silent` -> `(cpu_duty + gpu_duty) / 2`
    /// - `Customize` -> evaluates the curve corresponding to `max(T_cpu, T_gpu)`
    ///   (`cpu_curve(T_cpu)` if `T_cpu > T_gpu`, else `gpu_curve(T_gpu)`)
    pub fn evaluate(&self, cpu_temp_c: f32, gpu_temp_c: f32) -> Option<u8> {
        match self {
            Self::Off => None,
            Self::Performance => {
                let cpu_duty = interpolate_curve(&FROZR_PERFORMANCE_CPU_CURVE, cpu_temp_c);
                let gpu_duty = interpolate_curve(&FROZR_PERFORMANCE_GPU_CURVE, gpu_temp_c);
                Some(((u16::from(cpu_duty) + u16::from(gpu_duty)) / 2) as u8)
            }
            Self::Silent => {
                let cpu_duty = interpolate_curve(&FROZR_SILENT_CPU_CURVE, cpu_temp_c);
                let gpu_duty = interpolate_curve(&FROZR_SILENT_GPU_CURVE, gpu_temp_c);
                Some(((u16::from(cpu_duty) + u16::from(gpu_duty)) / 2) as u8)
            }
            Self::Customize {
                cpu_curve,
                gpu_curve,
            } => {
                if cpu_temp_c > gpu_temp_c {
                    Some(interpolate_curve(cpu_curve, cpu_temp_c))
                } else {
                    Some(interpolate_curve(gpu_curve, gpu_temp_c))
                }
            }
        }
    }
}

/// GPU fan configuration (Zero Frozr, Cooler Boost duration, and software curve).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphicsFanConfig {
    pub zero_frozr: bool,
    pub cooler_boost_secs: u16,
    pub software_curve: [FanCurvePoint; 4],
}

impl Default for GraphicsFanConfig {
    fn default() -> Self {
        Self {
            zero_frozr: true,
            cooler_boost_secs: 30,
            software_curve: [
                FanCurvePoint::new(50, 30),
                FanCurvePoint::new(65, 50),
                FanCurvePoint::new(75, 75),
                FanCurvePoint::new(85, 100),
            ],
        }
    }
}

/// A named cooling profile covering all 8 motherboard fan channels, FROZR AI, and GPU fans.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoolingProfile {
    pub name: String,
    pub fans: [FanControlMode; FAN_CHANNEL_COUNT],
    pub frozr_ai: FrozrAiMode,
    pub frozr_sys_fan_mask: u8,
    pub gpu: GraphicsFanConfig,
}

impl CoolingProfile {
    /// Creates a default cooling profile with the given name.
    pub fn with_name(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            fans: std::array::from_fn(|_| FanControlMode::Bios),
            frozr_ai: FrozrAiMode::Off,
            frozr_sys_fan_mask: 0b0011_1111,
            gpu: GraphicsFanConfig::default(),
        }
    }
}

impl Default for CoolingProfile {
    fn default() -> Self {
        Self::with_name("Profile 1")
    }
}

/// Top-level cooling configuration with 5 user profiles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoolingConfig {
    pub active_profile: usize,
    pub profiles: [CoolingProfile; COOLING_PROFILE_COUNT],
}

impl Default for CoolingConfig {
    fn default() -> Self {
        Self {
            active_profile: 0,
            profiles: std::array::from_fn(|idx| {
                CoolingProfile::with_name(format!("Profile {}", idx + 1))
            }),
        }
    }
}

impl CoolingConfig {
    /// Renames the profile at `index` (`0..5`).
    pub fn rename_profile(&mut self, index: usize, name: impl Into<String>) -> HalResult<()> {
        let profile = self.profiles.get_mut(index).ok_or_else(|| {
            HalError::Other(format!(
                "profile index {index} out of range (expected 0..{COOLING_PROFILE_COUNT})"
            ))
        })?;
        let trimmed = name.into().trim().to_owned();
        if trimmed.is_empty() {
            return Err(HalError::Other(String::from(
                "profile name cannot be empty",
            )));
        }
        profile.name = trimmed;
        Ok(())
    }

    /// Resets the currently active profile back to its default state.
    pub fn reset_active(&mut self) -> HalResult<()> {
        let idx = self.active_profile;
        let slot = self.profiles.get_mut(idx).ok_or_else(|| {
            HalError::Other(format!(
                "active profile index {idx} out of range (expected 0..{COOLING_PROFILE_COUNT})"
            ))
        })?;
        *slot = CoolingProfile::with_name(format!("Profile {}", idx + 1));
        Ok(())
    }

    /// Serializes the cooling configuration to pretty-printed JSON.
    pub fn to_json(&self) -> HalResult<String> {
        serde_json::to_string_pretty(self)
            .map_err(|err| HalError::Other(format!("failed to serialize cooling config: {err}")))
    }

    /// Deserializes a cooling configuration from JSON and validates `active_profile`.
    pub fn from_json(json: &str) -> HalResult<Self> {
        let cfg: Self = serde_json::from_str(json)
            .map_err(|err| HalError::Other(format!("failed to parse cooling config: {err}")))?;
        if cfg.active_profile >= COOLING_PROFILE_COUNT {
            return Err(HalError::Other(format!(
                "active profile index {} out of range (expected 0..{COOLING_PROFILE_COUNT})",
                cfg.active_profile
            )));
        }
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_curve_interpolates_piecewise_linearly() {
        let curve = SmartFanCurve {
            points: [
                FanCurvePoint::new(40, 20),
                FanCurvePoint::new(60, 50),
                FanCurvePoint::new(80, 90),
                FanCurvePoint::new(90, 100),
            ],
            temp_source: String::from("CPU"),
            hysteresis_c: 0,
        };

        assert_eq!(curve.evaluate(30.0, 30.0, 20), 20);
        assert_eq!(curve.evaluate(40.0, 35.0, 20), 20);
        assert_eq!(curve.evaluate(50.0, 40.0, 20), 35);
        assert_eq!(curve.evaluate(70.0, 60.0, 50), 70);
        assert_eq!(curve.evaluate(95.0, 90.0, 100), 100);
    }

    #[test]
    fn smart_curve_applies_step_down_hysteresis() {
        let curve = SmartFanCurve {
            points: [
                FanCurvePoint::new(40, 30),
                FanCurvePoint::new(50, 50),
                FanCurvePoint::new(60, 70),
                FanCurvePoint::new(80, 100),
            ],
            temp_source: String::from("CPU"),
            hysteresis_c: 3,
        };

        // Rising temperature updates immediately.
        assert_eq!(curve.evaluate(60.0, 50.0, 50), 70);
        // Falling by 2°C (< 3°C hysteresis) holds last duty (70%).
        assert_eq!(curve.evaluate(58.0, 60.0, 70), 70);
        // Falling by 3°C (>= 3°C hysteresis) steps down to interpolated 64%.
        assert_eq!(curve.evaluate(57.0, 60.0, 70), 64);
        // Non-finite temperature holds last duty safely.
        assert_eq!(curve.evaluate(f32::NAN, 60.0, 70), 70);
    }

    #[test]
    fn frozr_ai_off_returns_none() {
        assert_eq!(FrozrAiMode::Off.evaluate(70.0, 65.0), None);
    }

    #[test]
    fn frozr_ai_performance_uses_average_of_cpu_and_gpu_curves() {
        // CPU 80°C -> 60%, GPU 70°C -> 60% => average 60%
        assert_eq!(FrozrAiMode::Performance.evaluate(80.0, 70.0), Some(60));
        // CPU 65°C -> 40%, GPU 75°C -> 80% => average 60%
        assert_eq!(FrozrAiMode::Performance.evaluate(65.0, 75.0), Some(60));
        // CPU 90°C -> 100%, GPU 60°C -> 45% => (100 + 45) / 2 = 72%
        assert_eq!(FrozrAiMode::Performance.evaluate(90.0, 60.0), Some(72));
    }

    #[test]
    fn frozr_ai_silent_uses_average_of_cpu_and_gpu_curves() {
        // CPU 85°C -> 25%, GPU 55°C -> 35% => average 30%
        assert_eq!(FrozrAiMode::Silent.evaluate(85.0, 55.0), Some(30));
        // CPU 100°C -> 50%, GPU 75°C -> 70% => average 60%
        assert_eq!(FrozrAiMode::Silent.evaluate(100.0, 75.0), Some(60));
    }

    #[test]
    fn frozr_ai_customize_picks_max_temp_source_curve() {
        let mode = FrozrAiMode::Customize {
            cpu_curve: [
                FanCurvePoint::new(50, 30),
                FanCurvePoint::new(70, 60),
                FanCurvePoint::new(90, 100),
            ],
            gpu_curve: [
                FanCurvePoint::new(40, 20),
                FanCurvePoint::new(60, 50),
                FanCurvePoint::new(80, 90),
            ],
        };

        // T_cpu (70) > T_gpu (60) -> evaluates cpu_curve(70) = 60%
        assert_eq!(mode.evaluate(70.0, 60.0), Some(60));
        // T_gpu (80) >= T_cpu (70) -> evaluates gpu_curve(80) = 90%
        assert_eq!(mode.evaluate(70.0, 80.0), Some(90));
    }

    #[test]
    fn cooling_config_rename_reset_and_json_round_trip() {
        let mut cfg = CoolingConfig::default();
        assert_eq!(cfg.profiles[0].name, "Profile 1");
        assert_eq!(cfg.profiles[0].frozr_sys_fan_mask, 0b0011_1111);
        assert!(cfg.rename_profile(0, "Gaming").is_ok());
        assert_eq!(cfg.profiles[0].name, "Gaming");
        assert!(cfg.rename_profile(0, "   ").is_err());
        assert!(cfg.rename_profile(9, "Invalid").is_err());

        cfg.profiles[0].frozr_ai = FrozrAiMode::Performance;
        cfg.profiles[0].fans[2] = FanControlMode::Manual(65);

        let json = cfg.to_json().expect("serialize cooling config");
        let parsed = CoolingConfig::from_json(&json).expect("parse cooling config");
        assert_eq!(parsed, cfg);

        assert!(cfg.reset_active().is_ok());
        assert_eq!(cfg.profiles[0].name, "Profile 1");
        assert_eq!(cfg.profiles[0].frozr_ai, FrozrAiMode::Off);
        assert_eq!(cfg.profiles[0].fans[2], FanControlMode::Bios);
    }
}
