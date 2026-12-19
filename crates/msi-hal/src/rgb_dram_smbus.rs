//! DDR5 DRAM RGB control via PawnIO SmbusPIIX4.

use serde::{Deserialize, Serialize};

use crate::pawnio::{GlobalMutexGuard, MOD_SMBUS_PIIX4, MUTEX_SMBUS, PawnIoHandle};
use crate::{HalError, HalResult};

const SMBUS_MUTEX_TIMEOUT_MS: u32 = 2000;
const FN_SMBUS_XFER: &str = "ioctl_smbus_xfer";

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

/// Discovered ENE DDR5 DRAM DIMM on the SMBus.
#[derive(Debug, Clone, Serialize)]
pub struct DramDimmInfo {
    pub slot: u8,
    pub spd_addr7: u8,
    pub ene_addr7: u8,
    pub chip_id: u16,
}

/// Supported ENE DDR5 DRAM RGB lighting modes (`GSKDDR_MSI_Style` / `GSKDDR_Change`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum DramRgbMode {
    Off = 0,
    Static = 1,
    Breathing = 2,
    Flashing = 3,
    Rainbow = 7,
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

/// Encode `ioctl_smbus_xfer` input parameters:
/// `[addr7, rw(1=R/0=W), cmd, proto(2=BYTE_DATA,3=WORD_DATA,5=BLOCK_DATA), data...]`.
pub(crate) fn encode_smbus_xfer(
    addr7: u8,
    rw: u8,
    cmd: u8,
    proto: u8,
    data: &[u8],
) -> Vec<u64> {
    let mut inputs = Vec::with_capacity(4 + data.len().max(1));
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
            inputs.push(data.len() as u64);
            for &b in data {
                inputs.push(u64::from(b));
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

fn smbus_write_block(pio: &PawnIoHandle, addr7: u8, cmd: u8, data: &[u8]) -> HalResult<()> {
    let inputs = encode_smbus_xfer(addr7, SMBUS_WRITE, cmd, PROTO_BLOCK_DATA, data);
    pio.execute(FN_SMBUS_XFER, &inputs, 0)?;
    Ok(())
}

fn scan_dimms(pio: &PawnIoHandle) -> Vec<DramDimmInfo> {
    let mut dimms = Vec::new();
    for slot in 0..MAX_DIMM_SLOTS {
        let spd_addr7 = spd_addr7_for_slot(slot);
        let Ok(spd_byte0) = smbus_read_byte(pio, spd_addr7, 0x00) else {
            continue;
        };
        if spd_byte0 != SPD_DDR5_DEVICE_TYPE {
            continue;
        }

        let ene_addr7 = ene_addr7_for_slot(slot);
        let Ok(chip_id) = smbus_read_word(pio, ene_addr7, 0x00) else {
            continue;
        };
        if chip_id == ENE_CHIP_ID_0268 || chip_id == ENE_CHIP_ID_0053 {
            dimms.push(DramDimmInfo {
                slot,
                spd_addr7,
                ene_addr7,
                chip_id,
            });
        }
    }
    dimms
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
pub fn apply_dram_rgb(mode: DramRgbMode, rgb1: [u8; 3], rgb2: [u8; 3]) -> HalResult<usize> {
    let _mutex = GlobalMutexGuard::acquire(MUTEX_SMBUS, SMBUS_MUTEX_TIMEOUT_MS)?;
    let pio = PawnIoHandle::open()?;
    pio.load_binary(MOD_SMBUS_PIIX4)?;

    let dimms = scan_dimms(&pio);
    if dimms.is_empty() {
        return Ok(0);
    }

    let (style, c1, c2) = match mode {
        DramRgbMode::Off => (DramRgbMode::Static as u8, [0, 0, 0], [0, 0, 0]),
        _ => (mode as u8, rgb1, rgb2),
    };

    for dimm in &dimms {
        // Prepare/reset, write style ID, then 0x00.
        smbus_write_byte(&pio, dimm.ene_addr7, 0x00, 0x00)?;
        smbus_write_byte(&pio, dimm.ene_addr7, 0x00, style)?;
        smbus_write_byte(&pio, dimm.ene_addr7, 0x00, 0x00)?;

        // Write 3 pairs of 3-byte [R, G, B] blocks (Color1 then Color2).
        for _ in 0..3 {
            smbus_write_block(&pio, dimm.ene_addr7, 0x00, &c1)?;
            smbus_write_block(&pio, dimm.ene_addr7, 0x00, &c2)?;
        }

        // Commit/apply.
        smbus_write_byte(&pio, dimm.ene_addr7, 0x00, 0x01)?;
    }

    Ok(dimms.len())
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
    fn encode_smbus_xfer_byte_read_and_write() {
        let rd = encode_smbus_xfer(0x50, SMBUS_READ, 0x00, PROTO_BYTE_DATA, &[]);
        assert_eq!(rd, vec![0x50, 1, 0x00, 2, 0]);

        let wr = encode_smbus_xfer(0x70, SMBUS_WRITE, 0x00, PROTO_BYTE_DATA, &[0x01]);
        assert_eq!(wr, vec![0x70, 0, 0x00, 2, 0x01]);
    }

    #[test]
    fn encode_smbus_xfer_word_read() {
        let rd = encode_smbus_xfer(0x71, SMBUS_READ, 0x00, PROTO_WORD_DATA, &[]);
        assert_eq!(rd, vec![0x71, 1, 0x00, 3, 0]);
    }

    #[test]
    fn encode_smbus_xfer_block_write_rgb() {
        let wr = encode_smbus_xfer(0x72, SMBUS_WRITE, 0x00, PROTO_BLOCK_DATA, &[0xAA, 0xBB, 0xCC]);
        assert_eq!(wr, vec![0x72, 0, 0x00, 5, 3, 0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn dram_rgb_mode_discriminants_match_spec() {
        assert_eq!(DramRgbMode::Off as u8, 0);
        assert_eq!(DramRgbMode::Static as u8, 1);
        assert_eq!(DramRgbMode::Breathing as u8, 2);
        assert_eq!(DramRgbMode::Flashing as u8, 3);
        assert_eq!(DramRgbMode::Rainbow as u8, 7);
    }
}
