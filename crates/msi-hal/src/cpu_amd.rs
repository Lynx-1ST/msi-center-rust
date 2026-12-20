//! AMD Ryzen CPU telemetry via PawnIO (`AMDFamily17`), PDH, and Win32 Registry.

use std::ptr;
use std::time::Duration;

use serde::Serialize;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PdhAddEnglishCounterW, PdhCloseQuery,
    PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_SZ, RegCloseKey, RegOpenKeyExW,
    RegQueryValueExW,
};

use crate::pawnio::{GlobalMutexGuard, MOD_AMD_FAMILY17, MUTEX_PCI, PawnIoHandle};
use crate::{HalError, HalResult};

const SMN_THM_TCON_CUR_TMP: u64 = 0x0005_9800;
const MSR_P0_STATE: u64 = 0xC001_0064;
const MSR_MPERF: u64 = 0xC000_00E7;
const MSR_APERF: u64 = 0xC000_00E8;
const PCI_MUTEX_TIMEOUT_MS: u32 = 2000;

const PDH_CPU_UTILITY_COUNTER: &str = r"\Processor Information(_Total)\% Processor Utility";
const PDH_CPU_PERF_COUNTER: &str = r"\Processor Information(_Total)\% Processor Performance";
const REG_CPU0_PATH: &str = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";

/// CPU telemetry snapshot combining PDH usage and PawnIO/PDH frequency & temperature.
#[derive(Debug, Clone, Serialize)]
pub struct CpuTelemetry {
    pub name: String,
    pub usage_pct: f32,
    pub freq_mhz: Option<f64>,
    pub temp_c: Option<f32>,
    pub temp_source: String,
    pub freq_source: String,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decode Zen 4 `THM_TCON_CUR_TMP` (`SMN 0x0005_9800`) into Tctl/Tdie degrees Celsius.
#[inline]
pub(crate) fn decode_smn_tctl_c(val: u32) -> f32 {
    let raw = (val >> 21) & 0x7FF;
    if (val & 0x8_0000) != 0 {
        raw as f32 * 0.125 - 49.0
    } else {
        raw as f32 * 0.125
    }
}

/// Decode AMD Family 17h/19h P0 state MSR (`0xC001_0064`) FID/DID into base MHz.
#[inline]
pub(crate) fn decode_p0_mhz(msr_val: u64) -> f64 {
    let fid = (msr_val & 0xFF) as f64;
    let did = ((msr_val >> 8) & 0x3F) as f64;
    (fid * 200.0) / did.max(1.0)
}

/// Compute effective CPU frequency (MHz) from P0 MHz and `APERF`/`MPERF` deltas.
#[inline]
pub(crate) fn effective_mhz_from_aperf_mperf(
    p0_mhz: f64,
    aperf1: u64,
    mperf1: u64,
    aperf2: u64,
    mperf2: u64,
) -> f64 {
    let d_aperf = aperf2.wrapping_sub(aperf1);
    let d_mperf = mperf2.wrapping_sub(mperf1);
    if d_mperf > 0 {
        p0_mhz * (d_aperf as f64 / d_mperf as f64)
    } else {
        p0_mhz
    }
}

struct PdhQueryGuard(isize);

impl Drop for PdhQueryGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: `self.0` is an owned PDH query handle opened by `PdhOpenQueryW`.
            unsafe {
                PdhCloseQuery(self.0);
            }
        }
    }
}

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned registry key handle opened by `RegOpenKeyExW`.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

fn collect_pdh_double(counter_path: &str, interval: Duration) -> HalResult<f64> {
    let mut query: isize = 0;
    // SAFETY: `query` is a valid out-pointer; null data source and 0 user data are standard.
    let status = unsafe { PdhOpenQueryW(ptr::null(), 0, &mut query) };
    if status != ERROR_SUCCESS {
        return Err(HalError::Win32 {
            code: status,
            context: "PdhOpenQueryW".into(),
        });
    }
    let _guard = PdhQueryGuard(query);

    let wide_counter = to_wide_null(counter_path);
    let mut counter: isize = 0;
    // SAFETY: `query` is valid, `wide_counter` is NUL-terminated UTF-16, and `counter` is a valid out-pointer.
    let status = unsafe { PdhAddEnglishCounterW(query, wide_counter.as_ptr(), 0, &mut counter) };
    if status != ERROR_SUCCESS {
        return Err(HalError::Win32 {
            code: status,
            context: format!("PdhAddEnglishCounterW({counter_path})"),
        });
    }

    // SAFETY: `query` is a valid PDH query with an added counter.
    let status = unsafe { PdhCollectQueryData(query) };
    if status != ERROR_SUCCESS {
        return Err(HalError::Win32 {
            code: status,
            context: "PdhCollectQueryData(sample 1)".into(),
        });
    }

    std::thread::sleep(interval);

    // SAFETY: `query` is a valid PDH query.
    let status = unsafe { PdhCollectQueryData(query) };
    if status != ERROR_SUCCESS {
        return Err(HalError::Win32 {
            code: status,
            context: "PdhCollectQueryData(sample 2)".into(),
        });
    }

    let mut fmt_val: PDH_FMT_COUNTERVALUE = unsafe { std::mem::zeroed() };
    // SAFETY: `counter` is valid, `PDH_FMT_DOUBLE` selects the `doubleValue` union arm,
    // and `fmt_val` is a valid mutable stack buffer.
    let status = unsafe {
        PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, ptr::null_mut(), &mut fmt_val)
    };
    if status != ERROR_SUCCESS {
        return Err(HalError::Win32 {
            code: status,
            context: format!("PdhGetFormattedCounterValue({counter_path})"),
        });
    }

    // SAFETY: `PDH_FMT_DOUBLE` succeeded, so `Anonymous.doubleValue` is the active union field.
    let val = unsafe { fmt_val.Anonymous.doubleValue };
    Ok(val)
}

fn open_cpu0_reg_key() -> HalResult<RegKeyGuard> {
    let wide_subkey = to_wide_null(REG_CPU0_PATH);
    let mut hkey: HKEY = ptr::null_mut();
    // SAFETY: `HKEY_LOCAL_MACHINE` is a predefined root key, `wide_subkey` is NUL-terminated UTF-16,
    // and `hkey` is a valid out-pointer.
    let status =
        unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide_subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
    if status != ERROR_SUCCESS {
        return Err(HalError::Win32 {
            code: status,
            context: format!("RegOpenKeyExW({REG_CPU0_PATH})"),
        });
    }
    Ok(RegKeyGuard(hkey))
}

fn read_registry_cpu_base_mhz() -> HalResult<u32> {
    let key = open_cpu0_reg_key()?;
    let wide_name = to_wide_null("~MHz");
    let mut val_type: u32 = 0;
    let mut data: u32 = 0;
    let mut data_len: u32 = std::mem::size_of::<u32>() as u32;

    // SAFETY: `key.0` is an open registry key, `wide_name` is NUL-terminated UTF-16,
    // and `data` has `data_len` = 4 writable bytes.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            wide_name.as_ptr(),
            ptr::null(),
            &mut val_type,
            (&mut data as *mut u32).cast::<u8>(),
            &mut data_len,
        )
    };
    if status != ERROR_SUCCESS || val_type != REG_DWORD {
        return Err(HalError::Win32 {
            code: status,
            context: "RegQueryValueExW(~MHz)".into(),
        });
    }
    Ok(data)
}

fn read_registry_cpu_name() -> HalResult<String> {
    let key = open_cpu0_reg_key()?;
    let wide_name = to_wide_null("ProcessorNameString");
    let mut val_type: u32 = 0;
    let mut byte_len: u32 = 0;

    // SAFETY: Query required buffer size first with null data pointer.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            wide_name.as_ptr(),
            ptr::null(),
            &mut val_type,
            ptr::null_mut(),
            &mut byte_len,
        )
    };
    if status != ERROR_SUCCESS || val_type != REG_SZ || byte_len == 0 {
        return Err(HalError::Win32 {
            code: status,
            context: "RegQueryValueExW(ProcessorNameString size)".into(),
        });
    }

    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let mut actual_bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` has `actual_bytes` writable bytes.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            wide_name.as_ptr(),
            ptr::null(),
            &mut val_type,
            buf.as_mut_ptr().cast::<u8>(),
            &mut actual_bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(HalError::Win32 {
            code: status,
            context: "RegQueryValueExW(ProcessorNameString)".into(),
        });
    }

    let u16_len = (actual_bytes as usize / 2).min(buf.len());
    let end = buf[..u16_len]
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(u16_len);
    Ok(String::from_utf16_lossy(&buf[..end]).trim().to_string())
}

/// Read total CPU utilization percentage (`0.0..=100.0`) via Windows PDH.
pub fn read_cpu_usage_pdh() -> HalResult<f32> {
    let val = collect_pdh_double(PDH_CPU_UTILITY_COUNTER, Duration::from_millis(200))?;
    Ok((val as f32).clamp(0.0, 100.0))
}

/// Read approximate CPU frequency (MHz) via PDH `% Processor Performance` * Registry `~MHz`.
pub fn read_cpu_freq_pdh_fallback() -> HalResult<f64> {
    let base_mhz = read_registry_cpu_base_mhz()? as f64;
    let perf_pct = collect_pdh_double(PDH_CPU_PERF_COUNTER, Duration::from_millis(200))?;
    Ok(base_mhz * (perf_pct / 100.0))
}

fn read_msr(pio: &PawnIoHandle, msr: u64) -> HalResult<u64> {
    let out = pio.execute("ioctl_read_msr", &[msr], 1)?;
    out.first()
        .copied()
        .ok_or_else(|| HalError::Other(format!("ioctl_read_msr({msr:#x}) returned no output")))
}

unsafe extern "system" {
    fn GetCurrentThread() -> windows_sys::Win32::Foundation::HANDLE;
    fn SetThreadAffinityMask(
        hThread: windows_sys::Win32::Foundation::HANDLE,
        dwThreadAffinityMask: usize,
    ) -> usize;
}

struct ThreadAffinityGuard {
    prev_mask: usize,
}

impl ThreadAffinityGuard {
    fn pin_to_core0() -> Self {
        // SAFETY: `GetCurrentThread` returns a pseudo-handle; mask `1` pins to logical CPU 0.
        let prev_mask = unsafe { SetThreadAffinityMask(GetCurrentThread(), 1) };
        Self { prev_mask }
    }
}

impl Drop for ThreadAffinityGuard {
    fn drop(&mut self) {
        if self.prev_mask != 0 {
            // SAFETY: Restores the caller's original thread affinity mask.
            unsafe {
                SetThreadAffinityMask(GetCurrentThread(), self.prev_mask);
            }
        }
    }
}

/// Read AMD Ryzen Tctl/Tdie temperature (°C) and effective clock (MHz) via PawnIO `AMDFamily17`.
pub fn read_ryzen_pawnio() -> HalResult<(f32, f64)> {
    let pio = PawnIoHandle::open()?;
    pio.load_binary(MOD_AMD_FAMILY17)?;

    let temp_c = {
        let _guard = GlobalMutexGuard::acquire(MUTEX_PCI, PCI_MUTEX_TIMEOUT_MS)?;
        let smn_out = pio.execute("ioctl_read_smn", &[SMN_THM_TCON_CUR_TMP], 1)?;
        let smn_val = smn_out
            .first()
            .copied()
            .ok_or_else(|| HalError::Other("ioctl_read_smn returned no output".into()))?;
        decode_smn_tctl_c(smn_val as u32)
    };

    let _affinity = ThreadAffinityGuard::pin_to_core0();
    let p0_msr = read_msr(&pio, MSR_P0_STATE)?;
    let p0_mhz = decode_p0_mhz(p0_msr);

    let aperf1 = read_msr(&pio, MSR_APERF)?;
    let mperf1 = read_msr(&pio, MSR_MPERF)?;
    std::thread::sleep(Duration::from_millis(100));
    let aperf2 = read_msr(&pio, MSR_APERF)?;
    let mperf2 = read_msr(&pio, MSR_MPERF)?;

    let effective_mhz = effective_mhz_from_aperf_mperf(p0_mhz, aperf1, mperf1, aperf2, mperf2);
    Ok((temp_c, effective_mhz))
}

/// Read combined CPU telemetry: PDH usage + PawnIO Ryzen temp/freq with PDH fallback.
pub fn read_cpu_telemetry() -> HalResult<CpuTelemetry> {
    let name = read_registry_cpu_name().unwrap_or_else(|_| "AMD CPU".to_string());
    let usage_pct = read_cpu_usage_pdh()?;

    match read_ryzen_pawnio() {
        Ok((temp_c, freq_mhz)) => Ok(CpuTelemetry {
            name,
            usage_pct,
            freq_mhz: Some(freq_mhz),
            temp_c: Some(temp_c),
            temp_source: "PawnIO SMN (THM_TCON_CUR_TMP)".to_string(),
            freq_source: "PawnIO MSR (P0 + APERF/MPERF)".to_string(),
        }),
        Err(_) => {
            let (freq_mhz, freq_source) = match read_cpu_freq_pdh_fallback() {
                Ok(mhz) => (Some(mhz), "PDH (% Processor Performance)".to_string()),
                Err(_) => (None, "Unavailable".to_string()),
            };
            Ok(CpuTelemetry {
                name,
                usage_pct,
                freq_mhz,
                temp_c: None,
                temp_source: "Unavailable (non-elevated or PawnIO missing)".to_string(),
                freq_source,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_smn_tctl_c_without_offset_bit() {
        // raw = 400 -> 400 * 0.125 = 50.0 C
        let val = 400u32 << 21;
        assert!((decode_smn_tctl_c(val) - 50.0).abs() < 1e-4);
    }

    #[test]
    fn decode_smn_tctl_c_with_49c_offset_bit() {
        // raw = 800 (100.0) - 49.0 = 51.0 C
        let val = (800u32 << 21) | 0x8_0000;
        assert!((decode_smn_tctl_c(val) - 51.0).abs() < 1e-4);
    }

    #[test]
    fn decode_p0_mhz_computes_fid_did_ratio() {
        // FID = 0xA8 (168), DID = 0x08 (8) -> 168 * 200 / 8 = 4200.0 MHz
        let msr = (0x08u64 << 8) | 0xA8u64;
        assert!((decode_p0_mhz(msr) - 4200.0).abs() < 1e-6);

        // DID = 0 clamps to 1.0
        let msr_zero_did = 21u64;
        assert!((decode_p0_mhz(msr_zero_did) - 4200.0).abs() < 1e-6);
    }

    #[test]
    fn effective_mhz_handles_wraparound_and_zero_mperf() {
        let mhz = effective_mhz_from_aperf_mperf(4200.0, u64::MAX - 9, 100, 90, 200);
        // d_aperf = 100, d_mperf = 100 -> 4200.0 MHz
        assert!((mhz - 4200.0).abs() < 1e-6);

        let fallback = effective_mhz_from_aperf_mperf(4200.0, 10, 50, 20, 50);
        assert!((fallback - 4200.0).abs() < 1e-6);
    }
}
