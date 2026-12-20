//! Super I/O (Nuvoton NCT6687D / NCT5887D) fan & sensor access via PawnIO `LpcIO`.

use std::time::{Duration, Instant};

use serde::Serialize;

use crate::pawnio::{GlobalMutexGuard, MOD_LPCIO, MUTEX_ISA_BUS, PawnIoHandle};
use crate::{HalError, HalResult};

const SIO_INDEX_PORT: u64 = 0x4E;
const SIO_EXT_ENTER_KEY: u64 = 0x87;
const SIO_EXT_EXIT_KEY: u64 = 0xAA;
const SIO_CHIP_ID_HI_REG: u64 = 0x20;
const SIO_EXPECTED_CHIP_ID_HI: u8 = 0xD5;
const SIO_LDN_REG: u64 = 0x07;
const SIO_LDN_EC: u64 = 0x0B;
const SIO_SUB_ID_REG: u64 = 0xEC;
const SIO_EC_BASE_REG: u64 = 0x60;
const EC_PAGE_SELECT_CMD: u8 = 0xFF;
const ISA_MUTEX_TIMEOUT_MS: u32 = 2000;

const EC_FAN_CTRL_MODE_ADDR: u16 = 0xA00;
const EC_FAN_CFG_CMD_ADDR: u16 = 0xA01;
const EC_FAN_CFG_STS_ADDR: u16 = 0xCF8;
const EC_FAN_PWM_BASE_ADDR: u16 = 0xA28;
const FAN_CFG_REQ: u8 = 0x80;
const FAN_CFG_DONE: u8 = 0x40;
const FAN_CFG_STS_PHASE: u8 = 1 << 3;
const FAN_CFG_STS_LOCK: u8 = 1 << 6;
const FAN_CHANNEL_COUNT: usize = 8;
const FAN_CFG_TIMEOUT: Duration = Duration::from_secs(1);

/// Single fan channel reading from the Super I/O EC.
#[derive(Debug, Clone, Serialize)]
pub struct FanReading {
    pub id: u8,
    pub name: String,
    pub rpm: u16,
    pub duty_pct: u8,
}

/// Single temperature sensor reading from the Super I/O EC.
#[derive(Debug, Clone, Serialize)]
pub struct TempReading {
    pub name: String,
    pub ec_page: u8,
    pub ec_reg: u8,
    pub celsius: f32,
}

/// Snapshot of Super I/O chip metadata, fan channels, and temperatures.
#[derive(Debug, Clone, Serialize)]
pub struct SuperIoSnapshot {
    pub chip_name: String,
    pub chip_id: u8,
    pub sub_id: u8,
    pub ec_base: u16,
    pub fans: Vec<FanReading>,
    pub temps: Vec<TempReading>,
}

/// Raw Page 4 fan register pairs and Page 1 temperature bytes for live parity verification.
#[derive(Debug, Clone, Serialize)]
pub struct SuperIoProbeDump {
    pub chip_id: u8,
    pub sub_id: u8,
    pub chip_name: String,
    pub ec_base: u16,
    pub page4_fan_regs: Vec<(u8, u16)>,
    pub page1_temps: Vec<(u8, u8)>,
}

#[derive(Debug, Clone, Copy)]
struct FanChannelDef {
    id: u8,
    name: &'static str,
    rpm_addr: u16,
    pwm_addr: u16,
}

/// `MS-7E12` Nuvoton `NCT6687D` EC Page 1 fan channel map (`0x140..0x14F`, `0x160..0x167`).
const TABLE_7E12_FANS: &[FanChannelDef] = &[
    FanChannelDef {
        id: 1,
        name: "CPU Fan 1",
        rpm_addr: 0x140,
        pwm_addr: 0x160,
    },
    FanChannelDef {
        id: 2,
        name: "PUMP Fan 1",
        rpm_addr: 0x142,
        pwm_addr: 0x161,
    },
    FanChannelDef {
        id: 4,
        name: "SYS Fan 1",
        rpm_addr: 0x144,
        pwm_addr: 0x162,
    },
    FanChannelDef {
        id: 5,
        name: "SYS Fan 2",
        rpm_addr: 0x146,
        pwm_addr: 0x163,
    },
    FanChannelDef {
        id: 6,
        name: "SYS Fan 3",
        rpm_addr: 0x148,
        pwm_addr: 0x164,
    },
    FanChannelDef {
        id: 7,
        name: "SYS Fan 4",
        rpm_addr: 0x14A,
        pwm_addr: 0x165,
    },
    FanChannelDef {
        id: 8,
        name: "SYS Fan 5",
        rpm_addr: 0x14C,
        pwm_addr: 0x166,
    },
    FanChannelDef {
        id: 9,
        name: "SYS Fan 6",
        rpm_addr: 0x14E,
        pwm_addr: 0x167,
    },
];

const NCT6687_TEMP_LABELS: [&str; 7] = [
    "CPU",
    "System",
    "VRM MOS",
    "PCH",
    "CPU Socket",
    "PCIe x1",
    "M2_1",
];

/// Compute EC Port 1 base (`(ec_base & 0xFFF8) + 4`, e.g. `0x0A20 -> 0x0A24`).
#[inline]
pub(crate) fn ec_port_from_base(ec_base: u16) -> u16 {
    (ec_base & 0xFFF8).saturating_add(4)
}

/// Decode a direct 16-bit RPM pair (`(hi << 8) | lo`, treating `0xFFFF` as `0`).
#[inline]
pub(crate) fn decode_page4_rpm(hi: u8, lo: u8) -> u16 {
    let raw = u16::from_be_bytes([hi, lo]);
    if raw == 0xFFFF { 0 } else { raw }
}

/// Decode a raw EC duty byte (`0..=255`) into a rounded percentage (`0..=100`).
#[inline]
pub(crate) fn decode_duty_pct(raw: u8) -> u8 {
    (((raw as f32 / 255.0) * 100.0).round().clamp(0.0, 100.0)) as u8
}

/// Encode a duty percentage (`0..=100`) into an EC PWM byte (`0..=255`).
#[inline]
pub(crate) fn encode_duty_pct(duty_pct: u8) -> u8 {
    let clamped = duty_pct.min(100) as u16;
    ((clamped * 255 + 50) / 100) as u8
}

/// Set `channel_idx` bit in the `0xA00` fan control mode bitmask.
#[inline]
pub(crate) fn set_mode_bit(mask: u8, channel_idx: usize) -> HalResult<u8> {
    if channel_idx >= FAN_CHANNEL_COUNT {
        return Err(HalError::Unsupported(format!(
            "Super I/O fan channel index {channel_idx} out of range (0..{FAN_CHANNEL_COUNT})"
        )));
    }
    Ok(mask | (1u8 << channel_idx))
}

/// Clear `channel_idx` bit in the `0xA00` fan control mode bitmask.
#[inline]
pub(crate) fn clear_mode_bit(mask: u8, channel_idx: usize) -> HalResult<u8> {
    if channel_idx >= FAN_CHANNEL_COUNT {
        return Err(HalError::Unsupported(format!(
            "Super I/O fan channel index {channel_idx} out of range (0..{FAN_CHANNEL_COUNT})"
        )));
    }
    Ok(mask & !(1u8 << channel_idx))
}

/// Decode an NCT6687D Page 1 temperature pair (`hi` signed integer °C, `lo` bit 7 = +0.5 °C).
#[inline]
pub(crate) fn decode_nct6687_temp(hi: u8, lo: u8) -> f32 {
    let whole = (hi as i8) as f32;
    let half = if (lo & 0x80) != 0 { 0.5 } else { 0.0 };
    whole + half
}

/// Active PawnIO `LpcIO` session for Nuvoton Super I/O & EC access.
#[derive(Debug)]
pub struct SuperIoSession {
    pio: PawnIoHandle,
    chip_name: String,
    chip_id: u8,
    sub_id: u8,
    ec_base: u16,
}

impl SuperIoSession {
    /// Open PawnIO and load the embedded `LpcIO` module without probing hardware yet.
    pub fn new() -> HalResult<Self> {
        let pio = PawnIoHandle::open()?;
        pio.load_binary(MOD_LPCIO)?;
        Ok(Self {
            pio,
            chip_name: String::new(),
            chip_id: 0,
            sub_id: 0,
            ec_base: 0,
        })
    }

    /// Open PawnIO, load `LpcIO`, and run [`SuperIoSession::init`].
    pub fn open() -> HalResult<Self> {
        let mut session = Self::new()?;
        session.init()?;
        Ok(session)
    }

    /// Probe the Super I/O chip (`0x4E/0x4F`), verify `0xD5`, and discover the EC I/O base.
    pub fn init(&mut self) -> HalResult<()> {
        let _guard = GlobalMutexGuard::acquire(MUTEX_ISA_BUS, ISA_MUTEX_TIMEOUT_MS)?;

        self.pio.execute("ioctl_select_slot", &[1], 0)?;

        // Enter Extended Function Mode on 0x4E/0x4F.
        self.pio_outb(SIO_INDEX_PORT as u16, SIO_EXT_ENTER_KEY as u8)?;
        self.pio_outb(SIO_INDEX_PORT as u16, SIO_EXT_ENTER_KEY as u8)?;

        let res = (|| -> HalResult<()> {
            let chip_id = self.superio_inb(SIO_CHIP_ID_HI_REG as u8)?;
            if chip_id != SIO_EXPECTED_CHIP_ID_HI {
                return Err(HalError::Unsupported(format!(
                    "unexpected Super I/O chip ID {chip_id:#04x}, expected {SIO_EXPECTED_CHIP_ID_HI:#04x}"
                )));
            }

            // Select Logical Device 0x0B (EC / Hardware Monitor).
            self.superio_outb(SIO_LDN_REG as u8, SIO_LDN_EC as u8)?;
            std::thread::sleep(Duration::from_millis(10));

            let sub_id = self.superio_inb(SIO_SUB_ID_REG as u8)?;
            let chip_name = if sub_id < 0x80 {
                "NCT6687D".to_string()
            } else {
                "NCT5887D".to_string()
            };

            let ec_base = self.superio_inw(SIO_EC_BASE_REG as u8)?;
            if ec_base == 0 || ec_base == 0xFFFF {
                return Err(HalError::Unsupported(format!(
                    "invalid Super I/O EC base address: {ec_base:#06x}"
                )));
            }

            self.pio.execute("ioctl_find_bars", &[], 0)?;

            self.chip_id = chip_id;
            self.sub_id = sub_id;
            self.chip_name = chip_name;
            self.ec_base = ec_base;
            Ok(())
        })();

        // Always exit Extended Function Mode before returning.
        let exit_res = self.pio_outb(SIO_INDEX_PORT as u16, SIO_EXT_EXIT_KEY as u8);
        res?;
        exit_res?;

        Ok(())
    }

    /// Read a single byte from `(page, reg)` in the EC address space (`ec_port + 0/1/2`).
    pub fn read_ec_byte(&self, page: u8, reg: u8) -> HalResult<u8> {
        let _guard = GlobalMutexGuard::acquire(MUTEX_ISA_BUS, ISA_MUTEX_TIMEOUT_MS)?;
        self.read_ec_byte_unlocked(page, reg)
    }

    /// Read a single byte from a 16-bit EC address (`(page << 8) | reg`).
    pub fn read_ec_addr(&self, addr: u16) -> HalResult<u8> {
        self.read_ec_byte((addr >> 8) as u8, (addr & 0xFF) as u8)
    }

    /// Write a single byte to a 16-bit EC address (`(page << 8) | reg`).
    #[allow(dead_code)]
    pub(crate) fn write_ec_addr(&self, addr: u16, val: u8) -> HalResult<()> {
        let _guard = GlobalMutexGuard::acquire(MUTEX_ISA_BUS, ISA_MUTEX_TIMEOUT_MS)?;
        self.write_ec_addr_unlocked(addr, val)
    }

    /// Read the NCT6687D fan control mode bitmask (`0xA00`, 1 = manual, 0 = BIOS auto).
    pub fn read_fan_ctrl_mode(&self) -> HalResult<u8> {
        self.read_ec_addr(EC_FAN_CTRL_MODE_ADDR)
    }

    /// Set fan `channel_idx` (`0..8`) to manual PWM `duty_pct` (`0..=100`).
    pub fn set_fan_manual(&self, channel_idx: usize, duty_pct: u8) -> HalResult<()> {
        if channel_idx >= FAN_CHANNEL_COUNT {
            return Err(HalError::Unsupported(format!(
                "Super I/O fan channel index {channel_idx} out of range (0..{FAN_CHANNEL_COUNT})"
            )));
        }
        let pwm = encode_duty_pct(duty_pct);
        self.with_fan_cfg_transaction(|| {
            let mode = self.read_ec_addr_unlocked(EC_FAN_CTRL_MODE_ADDR)?;
            let next_mode = set_mode_bit(mode, channel_idx)?;
            self.write_ec_addr_unlocked(EC_FAN_CTRL_MODE_ADDR, next_mode)?;
            self.write_ec_addr_unlocked(EC_FAN_PWM_BASE_ADDR + channel_idx as u16, pwm)
        })
    }

    /// Restore fan `channel_idx` (`0..8`) to BIOS auto control via the config handshake.
    pub fn set_fan_bios_auto(&self, channel_idx: usize) -> HalResult<()> {
        if channel_idx >= FAN_CHANNEL_COUNT {
            return Err(HalError::Unsupported(format!(
                "Super I/O fan channel index {channel_idx} out of range (0..{FAN_CHANNEL_COUNT})"
            )));
        }
        self.with_fan_cfg_transaction(|| {
            let mode = self.read_ec_addr_unlocked(EC_FAN_CTRL_MODE_ADDR)?;
            let next_mode = clear_mode_bit(mode, channel_idx)?;
            self.write_ec_addr_unlocked(EC_FAN_CTRL_MODE_ADDR, next_mode)
        })
    }

    /// Restore all 8 fan channels to BIOS auto control (`0xA00 = 0x00`).
    pub fn restore_all_bios_auto(&self) -> HalResult<()> {
        self.with_fan_cfg_transaction(|| self.write_ec_addr_unlocked(EC_FAN_CTRL_MODE_ADDR, 0x00))
    }

    /// Read all `Table_7E12` fan channels and Page 1 temperature channels.
    pub fn read_snapshot(&self) -> HalResult<SuperIoSnapshot> {
        if self.ec_base == 0 {
            return Err(HalError::Unsupported(
                "SuperIoSession::init() must succeed before read_snapshot()".into(),
            ));
        }

        let _guard = GlobalMutexGuard::acquire(MUTEX_ISA_BUS, ISA_MUTEX_TIMEOUT_MS)?;
        let mut fans = Vec::with_capacity(TABLE_7E12_FANS.len());

        for ch in TABLE_7E12_FANS {
            let hi = self.read_ec_addr_unlocked(ch.rpm_addr)?;
            let lo = self.read_ec_addr_unlocked(ch.rpm_addr + 1)?;
            let rpm = decode_page4_rpm(hi, lo);

            let pwm_raw = self.read_ec_addr_unlocked(ch.pwm_addr)?;
            let duty_pct = decode_duty_pct(pwm_raw);

            fans.push(FanReading {
                id: ch.id,
                name: ch.name.to_string(),
                rpm,
                duty_pct,
            });
        }

        let mut temps = Vec::with_capacity(NCT6687_TEMP_LABELS.len());
        for (idx, label) in NCT6687_TEMP_LABELS.iter().enumerate() {
            let addr = 0x100u16 + (idx as u16) * 2;
            let hi = self.read_ec_addr_unlocked(addr)?;
            let lo = self.read_ec_addr_unlocked(addr + 1)?;
            let celsius = decode_nct6687_temp(hi, lo);
            if hi != 0xFF && hi != 0x80 && celsius > -50.0 && celsius <= 125.0 {
                temps.push(TempReading {
                    name: (*label).to_string(),
                    ec_page: (addr >> 8) as u8,
                    ec_reg: (addr & 0xFF) as u8,
                    celsius,
                });
            }
        }

        Ok(SuperIoSnapshot {
            chip_name: self.chip_name.clone(),
            chip_id: self.chip_id,
            sub_id: self.sub_id,
            ec_base: self.ec_base,
            fans,
            temps,
        })
    }

    /// Dump raw NCT6687D EC Page 1 fan (`0x140..=0x14E`) & temp (`0x100..=0x10D`) registers.
    pub fn probe_dump(&self) -> HalResult<SuperIoProbeDump> {
        if self.ec_base == 0 {
            return Err(HalError::Unsupported(
                "SuperIoSession::init() must succeed before probe_dump()".into(),
            ));
        }

        let _guard = GlobalMutexGuard::acquire(MUTEX_ISA_BUS, ISA_MUTEX_TIMEOUT_MS)?;

        let mut page4_fan_regs = Vec::with_capacity(8);
        for reg in (0x40u8..=0x4Eu8).step_by(2) {
            let hi = self.read_ec_byte_unlocked(1, reg)?;
            let lo = self.read_ec_byte_unlocked(1, reg + 1)?;
            page4_fan_regs.push((reg, decode_page4_rpm(hi, lo)));
        }

        let mut page1_temps = Vec::with_capacity(0x0E);
        for reg in 0x00u8..=0x0Du8 {
            let val = self.read_ec_byte_unlocked(1, reg)?;
            page1_temps.push((reg, val));
        }

        Ok(SuperIoProbeDump {
            chip_id: self.chip_id,
            sub_id: self.sub_id,
            chip_name: self.chip_name.clone(),
            ec_base: self.ec_base,
            page4_fan_regs,
            page1_temps,
        })
    }

    fn read_ec_addr_unlocked(&self, addr: u16) -> HalResult<u8> {
        self.read_ec_byte_unlocked((addr >> 8) as u8, (addr & 0xFF) as u8)
    }

    fn write_ec_addr_unlocked(&self, addr: u16, val: u8) -> HalResult<()> {
        self.write_ec_byte_unlocked((addr >> 8) as u8, (addr & 0xFF) as u8, val)
    }

    fn with_fan_cfg_transaction<F>(&self, op: F) -> HalResult<()>
    where
        F: FnOnce() -> HalResult<()>,
    {
        if self.ec_base == 0 {
            return Err(HalError::Unsupported(
                "SuperIoSession::init() must succeed before configuring fans".into(),
            ));
        }

        let _guard = GlobalMutexGuard::acquire(MUTEX_ISA_BUS, ISA_MUTEX_TIMEOUT_MS)?;

        let idle_start = Instant::now();
        loop {
            let sts = self.read_ec_addr_unlocked(EC_FAN_CFG_STS_ADDR)?;
            let cmd = self.read_ec_addr_unlocked(EC_FAN_CFG_CMD_ADDR)?;
            if (sts & FAN_CFG_STS_PHASE) == 0 && (cmd & FAN_CFG_REQ) == 0 {
                break;
            }
            if idle_start.elapsed() >= FAN_CFG_TIMEOUT {
                return Err(HalError::Other(format!(
                    "NCT6687D fan config idle timeout (sts={sts:#04x}, cmd={cmd:#04x})"
                )));
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        self.write_ec_addr_unlocked(EC_FAN_CFG_CMD_ADDR, FAN_CFG_REQ)?;

        let phase_start = Instant::now();
        loop {
            let sts = self.read_ec_addr_unlocked(EC_FAN_CFG_STS_ADDR)?;
            if (sts & FAN_CFG_STS_LOCK) == 0 && (sts & FAN_CFG_STS_PHASE) != 0 {
                break;
            }
            if phase_start.elapsed() >= FAN_CFG_TIMEOUT {
                let _ = self.write_ec_addr_unlocked(EC_FAN_CFG_CMD_ADDR, FAN_CFG_DONE);
                return Err(HalError::Other(format!(
                    "NCT6687D fan config lock/phase timeout (sts={sts:#04x})"
                )));
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        let res = op();
        let done_res = self.write_ec_addr_unlocked(EC_FAN_CFG_CMD_ADDR, FAN_CFG_DONE);
        res?;
        done_res
    }

    fn read_ec_byte_unlocked(&self, page: u8, reg: u8) -> HalResult<u8> {
        if self.ec_base == 0 {
            return Err(HalError::Unsupported(
                "SuperIoSession::init() must succeed before reading EC".into(),
            ));
        }
        let ec_port = ec_port_from_base(self.ec_base);
        self.pio_outb(ec_port, EC_PAGE_SELECT_CMD)?;
        self.pio_outb(ec_port, page)?;
        self.pio_outb(ec_port + 1, reg)?;
        let val = self.pio_inb(ec_port + 2)?;
        let _ = self.pio_outb(ec_port, EC_PAGE_SELECT_CMD);
        Ok(val)
    }

    fn write_ec_byte_unlocked(&self, page: u8, reg: u8, val: u8) -> HalResult<()> {
        if self.ec_base == 0 {
            return Err(HalError::Unsupported(
                "SuperIoSession::init() must succeed before writing EC".into(),
            ));
        }
        let ec_port = ec_port_from_base(self.ec_base);
        self.pio_outb(ec_port, EC_PAGE_SELECT_CMD)?;
        self.pio_outb(ec_port, page)?;
        self.pio_outb(ec_port + 1, reg)?;
        self.pio_outb(ec_port + 2, val)?;
        let _ = self.pio_outb(ec_port, EC_PAGE_SELECT_CMD);
        Ok(())
    }

    fn pio_outb(&self, port: u16, val: u8) -> HalResult<()> {
        self.pio
            .execute("ioctl_pio_outb", &[port as u64, val as u64], 0)?;
        Ok(())
    }

    fn pio_inb(&self, port: u16) -> HalResult<u8> {
        let out = self.pio.execute("ioctl_pio_inb", &[port as u64], 1)?;
        out.first()
            .map(|&v| v as u8)
            .ok_or_else(|| HalError::Other("ioctl_pio_inb returned no output".into()))
    }

    fn superio_inb(&self, reg: u8) -> HalResult<u8> {
        let out = self.pio.execute("ioctl_superio_inb", &[reg as u64], 1)?;
        out.first()
            .map(|&v| v as u8)
            .ok_or_else(|| HalError::Other("ioctl_superio_inb returned no output".into()))
    }

    fn superio_outb(&self, reg: u8, val: u8) -> HalResult<()> {
        self.pio
            .execute("ioctl_superio_outb", &[reg as u64, val as u64], 0)?;
        Ok(())
    }

    fn superio_inw(&self, reg: u8) -> HalResult<u16> {
        let out = self.pio.execute("ioctl_superio_inw", &[reg as u64], 1)?;
        out.first()
            .map(|&v| v as u16)
            .ok_or_else(|| HalError::Other("ioctl_superio_inw returned no output".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_page4_rpm_combines_big_endian_bytes() {
        assert_eq!(decode_page4_rpm(0x04, 0xB0), 1200);
        assert_eq!(decode_page4_rpm(0x00, 0x00), 0);
        assert_eq!(decode_page4_rpm(0xFF, 0xFF), 0);
        assert_eq!(decode_page4_rpm(0x13, 0x88), 5000);
    }

    #[test]
    fn decode_duty_pct_scales_and_rounds() {
        assert_eq!(decode_duty_pct(0), 0);
        assert_eq!(decode_duty_pct(128), 50);
        assert_eq!(decode_duty_pct(255), 100);
    }

    #[test]
    fn encode_duty_pct_scales_and_clamps() {
        assert_eq!(encode_duty_pct(0), 0);
        assert_eq!(encode_duty_pct(50), 128);
        assert_eq!(encode_duty_pct(100), 255);
        assert_eq!(encode_duty_pct(150), 255);
    }

    #[test]
    fn mode_bitmask_set_and_clear_helpers() {
        assert_eq!(set_mode_bit(0b0000_0000, 0).ok(), Some(0b0000_0001));
        assert_eq!(set_mode_bit(0b0000_0101, 7).ok(), Some(0b1000_0101));
        assert_eq!(clear_mode_bit(0b1000_0101, 2).ok(), Some(0b1000_0001));
        assert_eq!(clear_mode_bit(0b0000_0001, 0).ok(), Some(0b0000_0000));
        assert!(set_mode_bit(0, 8).is_err());
        assert!(clear_mode_bit(0, 8).is_err());
    }

    #[test]
    fn decode_nct6687_temp_handles_half_and_negative() {
        assert_eq!(decode_nct6687_temp(34, 0x00), 34.0);
        assert_eq!(decode_nct6687_temp(28, 0x80), 28.5);
        assert_eq!(decode_nct6687_temp((-5i8) as u8, 0x00), -5.0);
    }

    #[test]
    fn ec_port_from_base_selects_port1_at_plus_4() {
        assert_eq!(ec_port_from_base(0x0A20), 0x0A24);
        assert_eq!(ec_port_from_base(0x0A25), 0x0A24);
    }
}
