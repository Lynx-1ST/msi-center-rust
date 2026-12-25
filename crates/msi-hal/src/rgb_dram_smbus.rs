//! DDR5 DRAM RGB control via PawnIO SmbusPIIX4.

use serde::{Deserialize, Serialize};

use crate::pawnio::{GlobalMutexGuard, MOD_SMBUS_PIIX4, MUTEX_SMBUS, PawnIoHandle};
use crate::{HalError, HalResult};

const SMBUS_MUTEX_TIMEOUT_MS: u32 = 2000;
const FN_SMBUS_XFER: &str = "ioctl_smbus_xfer";
const FN_PORT_SEL: &str = "ioctl_piix4_port_sel";

const SMBUS_WRITE: u8 = 0;
const SMBUS_READ: u8 = 1;

const PROTO_BYTE_DATA: u8 = 2;
const PROTO_WORD_DATA: u8 = 3;
const PROTO_BLOCK_DATA: u8 = 5;

const SPD_BASE_ADDR7: u8 = 0x50;
const ENE_BASE_ADDR7: u8 = 0x70;
const MAX_DIMM_SLOTS: u8 = 8;

const SPD_DDR5_DEVICE_TYPE: u8 = 0x12;

const ENE_CHIP_ID_0268: u16 = 0x0268;
const ENE_CHIP_ID_0053: u16 = 0x0053;
const ENE_CHIP_ID_3077: u16 = 0x3077;

const ENE_CMD_REG_SELECT: u8 = 0x00;
const ENE_CMD_WRITE_BYTE: u8 = 0x01;
const ENE_CMD_WRITE_BLOCK: u8 = 0x03;
const ENE_CMD_READ_WORD: u8 = 0x82;

const ENE_REG_CHIP_ID_80XX: u16 = 0xF01C;
const ENE_REG_CHIP_ID_E0XX: u16 = 0x4000;
const ENE_LED_COUNT: usize = 8;

/// ENE DDR5 SMBus controller register bank variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DramControllerKind {
    /// Standard ENE AURA/Mystic Light DDR5 controller (`0x0268` / `0x0053`, `0x80xx` bank).
    Ene80xx,
    /// Alternate ENE DDR5 controller (`0x3077`, `0xE0xx` bank).
    EneE0xx,
}

impl DramControllerKind {
    /// Returns `(reg_direct, reg_mode, reg_direction, reg_color_base, reg_apply)` for this bank.
    pub(crate) const fn registers(self) -> (u16, u16, u16, u16, u16) {
        match self {
            Self::Ene80xx => (0x8020, 0x8021, 0x8022, 0x8160, 0x802F),
            Self::EneE0xx => (0xE020, 0xE021, 0xE022, 0xE300, 0xE02F),
        }
    }
}

/// Discovered ENE DDR5 DRAM DIMM on the SMBus.
#[derive(Debug, Clone, Serialize)]
pub struct DramDimmInfo {
    pub slot: u8,
    pub spd_addr7: u8,
    pub ene_addr7: u8,
    pub chip_id: u16,
    pub kind: DramControllerKind,
    pub port: i64,
}

/// Supported ENE DDR5 DRAM RGB lighting modes (`GSKDDR_MSI_Style` / `GSKDDR_Change`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum DramRgbMode {
    Off = 0,
    Static = 1,
    Breathing = 2,
    Flashing = 3,
    ColorCycle = 4,
    Rainbow = 5,
    ChaseFade = 6,
    Chase = 7,
}

/// Map a DIMM slot (`0..8`) to its 7-bit SPD address (`0x50..=0x57`).
#[inline]
pub(crate) const fn spd_addr7_for_slot(slot: u8) -> u8 {
    SPD_BASE_ADDR7 + slot
}

/// Map a DIMM slot (`0..8`) to its 7-bit ENE RGB controller address (`0x70..=0x77`).
#[inline]
pub(crate) const fn ene_addr7_for_slot(slot: u8) -> u8 {
    ENE_BASE_ADDR7 + slot
}

/// Convert `[R, G, B]` to ENE DDR5 `[R, B, G]` byte order.
#[inline]
pub(crate) const fn rgb_to_ene_rbg(rgb: [u8; 3]) -> [u8; 3] {
    [rgb[0], rgb[2], rgb[1]]
}

/// Encode `ioctl_smbus_xfer` input parameters:
/// `[addr7, rw(1=R/0=W), cmd, proto(2=BYTE_DATA,3=WORD_DATA,5=BLOCK_DATA), data...]`.
///
/// For `PROTO_BLOCK_DATA`, PawnIO `SmbusPIIX4` requires 9 `u64` cells: 4 header cells
/// followed by 5 byte-packed `u64` cells (`buf[0] = len`, `buf[1..1+len] = data`).
pub(crate) fn encode_smbus_xfer(
    addr7: u8,
    rw: u8,
    cmd: u8,
    proto: u8,
    data: &[u8],
) -> Vec<u64> {
    let mut inputs = Vec::with_capacity(if proto == PROTO_BLOCK_DATA { 9 } else { 5 });
    inputs.push(u64::from(addr7));
    inputs.push(u64::from(rw));
    inputs.push(u64::from(cmd));
    inputs.push(u64::from(proto));

    match proto {
        PROTO_BYTE_DATA => {
            inputs.push(u64::from(data.first().copied().unwrap_or(0)));
        }
        PROTO_WORD_DATA => {
            let word = match data {
                [lo, hi, ..] => u16::from_le_bytes([*lo, *hi]),
                [lo] => u16::from(*lo),
                [] => 0,
            };
            inputs.push(u64::from(word));
        }
        PROTO_BLOCK_DATA => {
            let mut packed = [0u8; 40];
            let len = data.len().min(32);
            packed[0] = len as u8;
            packed[1..1 + len].copy_from_slice(&data[..len]);
            for &chunk in packed.as_chunks::<8>().0 {
                inputs.push(u64::from_le_bytes(chunk));
            }
        }
        _ => {
            for &b in data {
                inputs.push(u64::from(b));
            }
        }
    }

    inputs
}

fn select_smbus_port(pio: &PawnIoHandle, port: i64) -> HalResult<i64> {
    let out = pio.execute(FN_PORT_SEL, &[port as u64], 1)?;
    Ok(out.first().copied().unwrap_or(0) as i64)
}

fn smbus_read_byte(pio: &PawnIoHandle, addr7: u8, cmd: u8) -> HalResult<u8> {
    let inputs = encode_smbus_xfer(addr7, SMBUS_READ, cmd, PROTO_BYTE_DATA, &[]);
    let out = pio.execute(FN_SMBUS_XFER, &inputs, 1)?;
    let val = out.first().copied().ok_or_else(|| {
        HalError::Other(format!(
            "SmbusPIIX4 BYTE_DATA read at {addr7:#04x} cmd {cmd:#04x} returned no data"
        ))
    })?;
    Ok(val as u8)
}

fn smbus_write_byte(pio: &PawnIoHandle, addr7: u8, cmd: u8, val: u8) -> HalResult<()> {
    let inputs = encode_smbus_xfer(addr7, SMBUS_WRITE, cmd, PROTO_BYTE_DATA, &[val]);
    pio.execute(FN_SMBUS_XFER, &inputs, 0)?;
    Ok(())
}

fn smbus_read_word(pio: &PawnIoHandle, addr7: u8, cmd: u8) -> HalResult<u16> {
    let inputs = encode_smbus_xfer(addr7, SMBUS_READ, cmd, PROTO_WORD_DATA, &[]);
    let out = pio.execute(FN_SMBUS_XFER, &inputs, 1)?;
    let val = out.first().copied().ok_or_else(|| {
        HalError::Other(format!(
            "SmbusPIIX4 WORD_DATA read at {addr7:#04x} cmd {cmd:#04x} returned no data"
        ))
    })?;
    Ok(val as u16)
}

fn smbus_write_word(pio: &PawnIoHandle, addr7: u8, cmd: u8, word: u16) -> HalResult<()> {
    let bytes = word.to_le_bytes();
    let inputs = encode_smbus_xfer(addr7, SMBUS_WRITE, cmd, PROTO_WORD_DATA, &bytes);
    pio.execute(FN_SMBUS_XFER, &inputs, 0)?;
    Ok(())
}

fn smbus_write_block(pio: &PawnIoHandle, addr7: u8, cmd: u8, data: &[u8]) -> HalResult<()> {
    let inputs = encode_smbus_xfer(addr7, SMBUS_WRITE, cmd, PROTO_BLOCK_DATA, data);
    pio.execute(FN_SMBUS_XFER, &inputs, 0)?;
    Ok(())
}

/// Select a 16-bit ENE indirect register (`cmd = 0x00`, `word = reg16.swap_bytes()`).
#[inline]
fn ene_select_reg(pio: &PawnIoHandle, addr7: u8, reg16: u16) -> HalResult<()> {
    smbus_write_word(pio, addr7, ENE_CMD_REG_SELECT, reg16.swap_bytes())
}

fn ene_write_byte(pio: &PawnIoHandle, addr7: u8, reg16: u16, val: u8) -> HalResult<()> {
    ene_select_reg(pio, addr7, reg16)?;
    smbus_write_byte(pio, addr7, ENE_CMD_WRITE_BYTE, val)
}

fn ene_write_rbg_block(
    pio: &PawnIoHandle,
    addr7: u8,
    reg16: u16,
    rgb: [u8; 3],
) -> HalResult<()> {
    ene_select_reg(pio, addr7, reg16)?;
    let rbg = rgb_to_ene_rbg(rgb);
    smbus_write_block(pio, addr7, ENE_CMD_WRITE_BLOCK, &rbg)
}

fn scan_dimms_on_port(pio: &PawnIoHandle, port: i64) -> Vec<DramDimmInfo> {
    let mut dimms = Vec::new();
    for slot in 0..MAX_DIMM_SLOTS {
        let spd_addr7 = spd_addr7_for_slot(slot);
        let is_ddr5 = matches!(
            smbus_read_byte(pio, spd_addr7, 0x82),
            Ok(SPD_DDR5_DEVICE_TYPE)
        ) || matches!(
            smbus_read_byte(pio, spd_addr7, 0x02),
            Ok(SPD_DDR5_DEVICE_TYPE)
        ) || smbus_read_byte(pio, spd_addr7, 0x00).is_ok();
        if !is_ddr5 {
            continue;
        }

        let ene_addr7 = ene_addr7_for_slot(slot);

        if ene_select_reg(pio, ene_addr7, ENE_REG_CHIP_ID_80XX).is_err() {
            continue;
        }
        let Ok(chip_id) = smbus_read_word(pio, ene_addr7, ENE_CMD_READ_WORD) else {
            continue;
        };

        if chip_id == ENE_CHIP_ID_0268 || chip_id == ENE_CHIP_ID_0053 {
            dimms.push(DramDimmInfo {
                slot,
                spd_addr7,
                ene_addr7,
                chip_id,
                kind: DramControllerKind::Ene80xx,
                port,
            });
            continue;
        }

        if chip_id == 0x0000
            && ene_select_reg(pio, ene_addr7, ENE_REG_CHIP_ID_E0XX).is_ok()
            && let Ok(chip_id_alt) = smbus_read_word(pio, ene_addr7, ENE_CMD_READ_WORD)
            && chip_id_alt == ENE_CHIP_ID_3077
        {
            dimms.push(DramDimmInfo {
                slot,
                spd_addr7,
                ene_addr7,
                chip_id: chip_id_alt,
                kind: DramControllerKind::EneE0xx,
                port,
            });
        }
    }
    dimms
}

fn scan_dimms(pio: &PawnIoHandle) -> Vec<DramDimmInfo> {
    if let Ok(old_port) = select_smbus_port(pio, 0) {
        let dimms = scan_dimms_on_port(pio, 0);
        let _ = select_smbus_port(pio, old_port);
        if !dimms.is_empty() {
            return dimms;
        }
    } else {
        let dimms = scan_dimms_on_port(pio, 0);
        if !dimms.is_empty() {
            return dimms;
        }
    }

    if let Ok(old_port) = select_smbus_port(pio, 1) {
        let aux_dimms = scan_dimms_on_port(pio, 1);
        let _ = select_smbus_port(pio, old_port);
        if !aux_dimms.is_empty() {
            return aux_dimms;
        }
    }

    Vec::new()
}

/// Probe SMBus slots `0..8` (`0x50..0x57` / `0x70..0x77`) for ENE DDR5 RGB DIMMs.
pub fn probe_ene_ddr5_dimms() -> HalResult<Vec<DramDimmInfo>> {
    let _mutex = GlobalMutexGuard::acquire(MUTEX_SMBUS, SMBUS_MUTEX_TIMEOUT_MS)?;
    let pio = PawnIoHandle::open()?;
    pio.load_binary(MOD_SMBUS_PIIX4)?;
    Ok(scan_dimms(&pio))
}

/// Apply an RGB lighting mode across all detected ENE DDR5 DIMMs under `MUTEX_SMBUS`.
/// Returns the number of DIMMs updated.
pub fn apply_dram_rgb(
    mode: DramRgbMode,
    rgb1: [u8; 3],
    rgb2: [u8; 3],
    _speed_0_2: u8,
) -> HalResult<usize> {
    let _mutex = GlobalMutexGuard::acquire(MUTEX_SMBUS, SMBUS_MUTEX_TIMEOUT_MS)?;
    let pio = PawnIoHandle::open()?;
    pio.load_binary(MOD_SMBUS_PIIX4)?;

    let dimms = scan_dimms(&pio);
    if dimms.is_empty() {
        return Err(HalError::Unsupported(String::from(
            "no ENE DDR5 RGB DIMMs found on SMBus 0x70..0x77",
        )));
    }

    let (style, c1, c2) = match mode {
        DramRgbMode::Off => (DramRgbMode::Static as u8, [0, 0, 0], [0, 0, 0]),
        DramRgbMode::Static => (DramRgbMode::Static as u8, rgb1, rgb1),
        _ => (mode as u8, rgb1, rgb2),
    };

    let mut updated = 0usize;
    let mut last_err: Option<HalError> = None;

    for dimm in &dimms {
        let prev_port = select_smbus_port(&pio, dimm.port).ok();

        let mut dimm_res = Ok(());
        for attempt in 0..2 {
            dimm_res = (|| -> HalResult<()> {
                let (reg_direct, reg_mode, reg_direction, reg_color_base, reg_apply) =
                    dimm.kind.registers();

                ene_write_byte(&pio, dimm.ene_addr7, reg_direct, 0x00)?;
                ene_write_byte(&pio, dimm.ene_addr7, reg_mode, style)?;
                ene_write_byte(&pio, dimm.ene_addr7, reg_direction, 0x00)?;

                for led_idx in 0..ENE_LED_COUNT {
                    let color = if led_idx % 2 == 0 { c1 } else { c2 };
                    let reg_color = reg_color_base + (led_idx * 3) as u16;
                    ene_write_rbg_block(&pio, dimm.ene_addr7, reg_color, color)?;
                }

                ene_write_byte(&pio, dimm.ene_addr7, reg_apply, 0x01)
            })();
            if dimm_res.is_ok() {
                break;
            }
            if attempt == 0 {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }

        if let Some(old_port) = prev_port {
            let _ = select_smbus_port(&pio, old_port);
        }

        match dimm_res {
            Ok(()) => updated += 1,
            Err(err) => last_err = Some(err),
        }
    }

    if updated > 0 {
        Ok(updated)
    } else {
        Err(last_err.unwrap_or_else(|| HalError::Other("failed to update DRAM RGB".into())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_mapping_matches_spd_and_ene_ranges() {
        assert_eq!(spd_addr7_for_slot(0), 0x50);
        assert_eq!(spd_addr7_for_slot(7), 0x57);
        assert_eq!(ene_addr7_for_slot(0), 0x70);
        assert_eq!(ene_addr7_for_slot(7), 0x77);
    }

    #[test]
    fn encode_smbus_xfer_byte_and_word() {
        let rd = encode_smbus_xfer(0x50, SMBUS_READ, 0x00, PROTO_BYTE_DATA, &[]);
        assert_eq!(rd, vec![0x50, 1, 0x00, 2, 0]);

        let wr = encode_smbus_xfer(0x70, SMBUS_WRITE, 0x01, PROTO_BYTE_DATA, &[0x01]);
        assert_eq!(wr, vec![0x70, 0, 0x01, 2, 0x01]);

        let rd_w = encode_smbus_xfer(0x71, SMBUS_READ, 0x82, PROTO_WORD_DATA, &[]);
        assert_eq!(rd_w, vec![0x71, 1, 0x82, 3, 0]);

        let wr_w = encode_smbus_xfer(
            0x71,
            SMBUS_WRITE,
            0x00,
            PROTO_WORD_DATA,
            &0xF01Cu16.swap_bytes().to_le_bytes(),
        );
        assert_eq!(wr_w, vec![0x71, 0, 0x00, 3, 0x1CF0]);
    }

    #[test]
    fn encode_smbus_xfer_block_write_packs_9_cells_le() {
        let wr = encode_smbus_xfer(
            0x72,
            SMBUS_WRITE,
            ENE_CMD_WRITE_BLOCK,
            PROTO_BLOCK_DATA,
            &[0xAA, 0xBB, 0xCC],
        );
        assert_eq!(wr.len(), 9);
        assert_eq!(&wr[0..4], &[0x72, 0, 0x03, 5]);
        assert_eq!(wr[4], u64::from_le_bytes([3, 0xAA, 0xBB, 0xCC, 0, 0, 0, 0]));
        assert_eq!(&wr[5..9], &[0, 0, 0, 0]);
    }

    #[test]
    fn ene_helpers_and_register_banks_match_spec() {
        assert_eq!(0xF01Cu16.swap_bytes(), 0x1CF0);
        assert_eq!(rgb_to_ene_rbg([0x11, 0x22, 0x33]), [0x11, 0x33, 0x22]);
        assert_eq!(
            DramControllerKind::Ene80xx.registers(),
            (0x8020, 0x8021, 0x8022, 0x8160, 0x802F)
        );
        assert_eq!(
            DramControllerKind::EneE0xx.registers(),
            (0xE020, 0xE021, 0xE022, 0xE300, 0xE02F)
        );
    }

    #[test]
    fn dram_rgb_mode_discriminants_match_spec() {
        assert_eq!(DramRgbMode::Off as u8, 0);
        assert_eq!(DramRgbMode::Static as u8, 1);
        assert_eq!(DramRgbMode::Breathing as u8, 2);
        assert_eq!(DramRgbMode::Flashing as u8, 3);
        assert_eq!(DramRgbMode::ColorCycle as u8, 4);
        assert_eq!(DramRgbMode::Rainbow as u8, 5);
        assert_eq!(DramRgbMode::ChaseFade as u8, 6);
        assert_eq!(DramRgbMode::Chase as u8, 7);
    }
}
