# MSI Center Rust

Lightweight **Rust + Tauri v2** rewrite of MSI Center for Windows x64, built without MSI's proprietary `NTIOLib_X64.sys` kernel driver.

## Features (4 Modules)
- **Hardware Monitoring**: AMD Ryzen CPU frequency/temp/usage, NVIDIA GPU clocks/temp/usage/fan RPM, 8 motherboard fan channels (`CPU Fan 1`, `PUMP Fan 1`, `SYS Fan 1..6`), `System` & `VRM MOS` temps, SSD usage %, and `Free Up Memory`.
- **Cooling Wizard**: 5 profiles (Rename/Import/Export/Reset/Apply), `BIOS MODE` vs `Customize` (`Smart` 4-point curve + hysteresis / `Manual %`), **FROZR AI Cooling** (`Performance` / `Silent` / `Customize`), and **Graphics Fan Tool** (`Zero Frozr` + `Cooler Boost`).
- **Mystic Light**: Master On/Off, 3 profiles, Sync All, Motherboard (`0DB0:0076` USB HID), GPU (`NV5000` I2C), and DDR5 DRAM (`SmbusPIIX4` ENE), with styles, color wheel, RGB, favorite colors, speed, and brightness.
- **System Diagnosis**: Disk & Memory usage with `Clean Up Disk` / `Free Up Memory`, plus NVMe Storage Status (Model, Firmware, PCIe link, SMART health/lifecycle, temperature, capacity).

## Architecture
- `crates/msi-hal`: PawnIO (`LpcIO`, `AMDFamily17`, `RyzenSMU`, `SmbusPIIX4`), NVAPI/NVML, pure-Rust Win32 HID & NVMe Storage IOCTLs.
- `crates/msi-core`: Hardware snapshots, SmartFan / FROZR AI curves, Mystic Light config, and Named Pipe IPC (`\\.\pipe\MsiCenterRust`).
- `crates/msi-service`: Elevated background service for 1 Hz SmartFan / FROZR AI / Cooler Boost control with BIOS fail-safe restoration on exit.
- `crates/msi-cli`: CLI diagnostics and control tool (`monitor`, `probe-sio`, `probe-rgb`, `diagnosis`).
- `apps/msi-ui`: React 19 + Tailwind v4 + Tauri v2 UI that destroys its WebView when closed to the system tray for minimal idle RAM.

## Quick Start
1. Install [PawnIO](https://pawnio.eu/) (required for Super I/O, AMD CPU temp/MSR, and DDR5 SMBus access).
2. Download and run the **NSIS Setup `.exe`** (or extract the **Portable `.zip`**) from [GitHub Releases](https://github.com/Lynx-1ST/msi-center-rust/releases).
3. Run `msi-service.exe` in an **Administrator** terminal, then launch `msi-ui.exe` normally.
