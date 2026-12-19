//! Hardware Abstraction Layer (HAL) for MSI Center Rewrite.
//!
//! All `unsafe` Win32/FFI/driver interactions are isolated in this crate.

pub mod cpu_amd;
pub mod error;
pub mod gpu_nvidia;
pub mod pawnio;
pub mod privilege;
pub mod rgb_dram_smbus;
pub mod rgb_mb_hid;
pub mod storage_sys;
pub mod superio;

pub use error::{HalError, HalResult};
