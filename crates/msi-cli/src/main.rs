use std::env;
use std::process::ExitCode;

use msi_core::{
    HardwareSnapshot, RgbProbeSnapshot, SystemDiagnosisSnapshot, apply_fan_manual,
    collect_hardware_snapshot, collect_system_diagnosis, free_up_memory, launch_disk_cleanup,
    msi_hal::{
        gpu_nvidia::apply_gpu_rgb_nv5000,
        rgb_dram_smbus::apply_dram_rgb,
        rgb_mb_hid::{apply_mb_all_zones, set_mb_global_led},
    },
    mystic_light::LedStyle,
    probe_rgb_devices, probe_superio, restore_bios_fans, set_fan_bios_auto, set_gpu_cooler_boost,
    set_gpu_fan_duty, set_gpu_zero_frozr,
};

fn print_usage() {
    eprintln!(
        "Usage: msi-cli <command> [args] [--json]\n\
         Commands:\n\
         \x20 monitor [--json]                               Read CPU, GPU, Super I/O, SSD telemetry\n\
         \x20 diagnosis [--json]                             Read System Checker & Storage Status\n\
         \x20 free-memory                                    Trim process working sets\n\
         \x20 cleanup-disk                                   Launch Windows Disk Cleanup (cleanmgr.exe)\n\
         \x20 probe-sio [--json]                             Dump raw NCT6687D EC registers (Admin)\n\
         \x20 fan set <0..7> <0..100>                        Set MB fan channel duty % (Admin)\n\
         \x20 fan auto <0..7>                                Return MB fan channel to BIOS mode (Admin)\n\
         \x20 fan restore-bios                               Return all MB fans to BIOS mode (Admin)\n\
         \x20 gpu-fan zero-frozr <on|off>                    Toggle GPU Zero Frozr (VBIOS auto)\n\
         \x20 gpu-fan cooler-boost <on|off>                  Toggle GPU Cooler Boost (100%)\n\
         \x20 gpu-fan set <1|2> <0..100>                     Set GPU fan duty %\n\
         \x20 probe-rgb [--json]                             Detect MB HID, GPU, and DRAM RGB devices\n\
         \x20 rgb master <on|off>                            Toggle MB global LED power\n\
         \x20 rgb mb <style> <RRGGBB> [bright 0..10] [spd 0..2]\n\
         \x20 rgb gpu <style> <RRGGBB> [bright 1..5] [spd 1..3]\n\
         \x20 rgb dram <style> <RRGGBB>                      Set DRAM RGB (Admin)"
    );
}

fn parse_hex_rgb(hex: &str) -> Result<[u8; 3], String> {
    let s = hex.trim().trim_start_matches('#');
    if s.len() != 6 {
        return Err(format!("Expected 6-digit hex RRGGBB, got '{hex}'"));
    }
    let r = u8::from_str_radix(&s[0..2], 16).map_err(|e| format!("Invalid red hex: {e}"))?;
    let g = u8::from_str_radix(&s[2..4], 16).map_err(|e| format!("Invalid green hex: {e}"))?;
    let b = u8::from_str_radix(&s[4..6], 16).map_err(|e| format!("Invalid blue hex: {e}"))?;
    Ok([r, g, b])
}

fn parse_on_off(val: &str) -> Result<bool, String> {
    match val.to_ascii_lowercase().as_str() {
        "on" | "1" | "true" => Ok(true),
        "off" | "0" | "false" => Ok(false),
        _ => Err(format!("Expected on|off, got '{val}'")),
    }
}

fn print_monitor_human(snap: &HardwareSnapshot) {
    println!("=== Hardware Monitoring ===");
    if let Some(cpu) = &snap.cpu {
        let freq = cpu
            .freq_mhz
            .map(|f| format!("{f:.0} MHz ({})", cpu.freq_source))
            .unwrap_or_else(|| format!("N/A ({})", cpu.freq_source));
        let temp = cpu
            .temp_c
            .map(|t| format!("{t:.1} C ({})", cpu.temp_source))
            .unwrap_or_else(|| format!("N/A ({})", cpu.temp_source));
        println!("CPU : {}", cpu.name);
        println!("      Usage: {:.1}% | Freq: {freq} | Temp: {temp}", cpu.usage_pct);
    } else if let Some(err) = &snap.cpu_error {
        println!("CPU : [error] {err}");
    }

    if let Some(gpu) = &snap.gpu {
        println!("GPU : {} [{}]", gpu.name, gpu.backend);
        println!(
            "      Core: {} MHz | Mem: {} MHz | Temp: {} C | Usage: {}%",
            gpu.core_clock_mhz, gpu.mem_clock_mhz, gpu.temp_c, gpu.usage_pct
        );
        if gpu.fans.is_empty() {
            println!("      Fans: (none reported)");
        } else {
            for fan in &gpu.fans {
                let zf = fan
                    .zero_frozr_enabled
                    .map(|v| if v { "ON" } else { "OFF" })
                    .unwrap_or("?");
                println!(
                    "      GPU Fan {}: {} RPM ({}%) [Zero Frozr: {zf}]",
                    fan.id, fan.rpm, fan.duty_pct
                );
            }
        }
    } else if let Some(err) = &snap.gpu_error {
        println!("GPU : [error] {err}");
    }

    if let Some(sio) = &snap.superio {
        println!(
            "SIO : {} (ID {:#04x}, Sub {:#04x}, EC {:#06x})",
            sio.chip_name, sio.chip_id, sio.sub_id, sio.ec_base
        );
        for fan in &sio.fans {
            println!("      {:<10} : {:>4} RPM ({:>3}%)", fan.name, fan.rpm, fan.duty_pct);
        }
        for temp in &sio.temps {
            println!(
                "      {:<14} : {:.1} C (pg {} reg {:#04x})",
                temp.name, temp.celsius, temp.ec_page, temp.ec_reg
            );
        }
    } else if let Some(err) = &snap.superio_error {
        println!("SIO : [unavailable] {err}");
    }

    if !snap.storage.is_empty() {
        println!("SSD :");
        for d in &snap.storage {
            let temp = d
                .temp_c
                .map(|t| format!("{t} C"))
                .unwrap_or_else(|| "N/A".to_string());
            println!(
                "      Disk {} [{}]: {} | {:.2}/{:.2} GB free ({}% used) | Temp: {temp}",
                d.disk_number,
                d.drive_letters.join(","),
                d.model,
                d.free_gb,
                d.total_gb,
                d.used_pct
            );
        }
    } else if let Some(err) = &snap.storage_error {
        println!("SSD : [error] {err}");
    }
}

fn print_diagnosis_human(diag: &SystemDiagnosisSnapshot) {
    println!("=== System Diagnosis ===");
    if let Some(chk) = &diag.checker {
        println!(
            "System Checker: Disk {}% | Memory {}% ({} MB avail / {} MB total)",
            chk.disk_usage_pct,
            chk.memory_usage_pct,
            chk.available_memory_mb,
            chk.total_memory_mb
        );
    } else if let Some(err) = &diag.checker_error {
        println!("System Checker: [error] {err}");
    }

    if !diag.drives.is_empty() {
        println!("Storage Status:");
        for d in &diag.drives {
            let pcie = match (&d.pcie_current, &d.pcie_max) {
                (Some(c), Some(m)) => format!("{c} / {m}"),
                (Some(c), None) => c.clone(),
                _ => "N/A".to_string(),
            };
            let temp = d
                .temp_c
                .map(|t| format!("{t} C"))
                .unwrap_or_else(|| "N/A".to_string());
            let life = d
                .life_cycle_pct
                .map(|l| format!("{l}%"))
                .unwrap_or_else(|| "N/A".to_string());
            println!(
                "  Disk {} ({}): {}",
                d.disk_number,
                d.drive_letters.join(","),
                d.model
            );
            println!(
                "    FW: {} | Link: {pcie} | Health: {:?} (Life: {life}) | Temp: {temp}",
                if d.firmware_rev.is_empty() {
                    "N/A"
                } else {
                    &d.firmware_rev
                },
                d.health_status
            );
            println!(
                "    Total: {:.2} GB | Used: {:.2} GB ({}%) | Free: {:.2} GB",
                d.total_gb, d.used_gb, d.used_pct, d.free_gb
            );
        }
    } else if let Some(err) = &diag.drives_error {
        println!("Storage Status: [error] {err}");
    }
}

fn print_rgb_probe_human(probe: &RgbProbeSnapshot) {
    println!("=== Mystic Light Probe ===");
    if let Some(mb) = &probe.mb {
        let global = mb
            .global_led_on
            .map(|v| if v { "ON" } else { "OFF" })
            .unwrap_or("unknown");
        println!(
            "MB   : VID {:04x} PID {:04x} | Board: {} | Serial: {} | Global LED: {global}",
            mb.vid, mb.pid, mb.board_id, mb.serial
        );
    } else if let Some(err) = &probe.mb_error {
        println!("MB   : [unavailable] {err}");
    }

    if let Some(gpu) = &probe.gpu {
        println!("GPU  : {} (NV5000 I2C 0xD0)", gpu.name);
    } else if let Some(err) = &probe.gpu_error {
        println!("GPU  : [unavailable] {err}");
    }

    if !probe.dram.is_empty() {
        for dimm in &probe.dram {
            println!(
                "DRAM : Slot {} | SPD {:#04x} | ENE {:#04x} | ChipID {:#06x}",
                dimm.slot, dimm.spd_addr7, dimm.ene_addr7, dimm.chip_id
            );
        }
    } else if let Some(err) = &probe.dram_error {
        println!("DRAM : [unavailable] {err}");
    } else {
        println!("DRAM : (no ENE DDR5 RGB DIMMs detected)");
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        return ExitCode::FAILURE;
    }

    let json = args.iter().any(|a| a == "--json");
    let cmd = args[0].as_str();

    match cmd {
        "monitor" => {
            let snap = collect_hardware_snapshot();
            if json {
                match serde_json::to_string_pretty(&snap) {
                    Ok(s) => println!("{s}"),
                    Err(e) => {
                        eprintln!("JSON error: {e}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print_monitor_human(&snap);
            }
            ExitCode::SUCCESS
        }
        "diagnosis" => {
            let diag = collect_system_diagnosis();
            if json {
                match serde_json::to_string_pretty(&diag) {
                    Ok(s) => println!("{s}"),
                    Err(e) => {
                        eprintln!("JSON error: {e}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print_diagnosis_human(&diag);
            }
            ExitCode::SUCCESS
        }
        "free-memory" => match free_up_memory() {
            Ok(res) => {
                if json {
                    if let Ok(s) = serde_json::to_string_pretty(&res) {
                        println!("{s}");
                    }
                } else {
                    println!(
                        "Freed {:.1} MB across {} processes ({:.1} MB -> {:.1} MB)",
                        res.freed_mb, res.trimmed_processes, res.before_mb, res.after_mb
                    );
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("free-memory failed: {e}");
                ExitCode::FAILURE
            }
        },
        "cleanup-disk" => match launch_disk_cleanup() {
            Ok(()) => {
                println!("Launched cleanmgr.exe");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("cleanup-disk failed: {e}");
                ExitCode::FAILURE
            }
        },
        "probe-sio" => match probe_superio() {
            Ok(dump) => {
                if json {
                    if let Ok(s) = serde_json::to_string_pretty(&dump) {
                        println!("{s}");
                    }
                } else {
                    println!(
                        "Super I/O: {} (ID {:#04x}, Sub {:#04x}, EC {:#06x})",
                        dump.chip_name, dump.chip_id, dump.sub_id, dump.ec_base
                    );
                    println!("Page 1 fan regs:");
                    for (reg, rpm) in &dump.page4_fan_regs {
                        println!("  {reg:#04x}: {rpm} RPM");
                    }
                    println!("Page 1 temp bytes (0x00..=0x0D):");
                    for (reg, val) in &dump.page1_temps {
                        println!("  {reg:#04x}: {val:#04x} ({val} C)");
                    }
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("probe-sio failed: {e}");
                ExitCode::FAILURE
            }
        },
        "fan" => match args.get(1).map(String::as_str) {
            Some("set") => {
                let ch: usize = match args.get(2).and_then(|s| s.parse().ok()) {
                    Some(v) => v,
                    None => {
                        eprintln!("Invalid channel index (expected 0..7)");
                        return ExitCode::FAILURE;
                    }
                };
                let duty: u8 = match args.get(3).and_then(|s| s.parse().ok()) {
                    Some(v) => v,
                    None => {
                        eprintln!("Invalid duty % (expected 0..100)");
                        return ExitCode::FAILURE;
                    }
                };
                match apply_fan_manual(ch, duty) {
                    Ok(()) => {
                        println!("Set MB fan channel {ch} to manual {duty}%");
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("fan set failed: {e}");
                        ExitCode::FAILURE
                    }
                }
            }
            Some("auto") => {
                let ch: usize = match args.get(2).and_then(|s| s.parse().ok()) {
                    Some(v) => v,
                    None => {
                        eprintln!("Invalid channel index (expected 0..7)");
                        return ExitCode::FAILURE;
                    }
                };
                match set_fan_bios_auto(ch) {
                    Ok(()) => {
                        println!("Restored MB fan channel {ch} to BIOS auto");
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("fan auto failed: {e}");
                        ExitCode::FAILURE
                    }
                }
            }
            Some("restore-bios") => match restore_bios_fans() {
                Ok(()) => {
                    println!("Restored all MB fan channels to BIOS auto");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("fan restore-bios failed: {e}");
                    ExitCode::FAILURE
                }
            },
            _ => {
                print_usage();
                ExitCode::FAILURE
            }
        },
        "gpu-fan" => match args.get(1).map(String::as_str) {
            Some("zero-frozr") => match args.get(2).map(|s| parse_on_off(s)) {
                Some(Ok(on)) => match set_gpu_zero_frozr(on) {
                    Ok(()) => {
                        println!("Set GPU Zero Frozr {}", if on { "ON" } else { "OFF" });
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("gpu-fan zero-frozr failed: {e}");
                        ExitCode::FAILURE
                    }
                },
                _ => {
                    eprintln!("Usage: msi-cli gpu-fan zero-frozr <on|off>");
                    ExitCode::FAILURE
                }
            },
            Some("cooler-boost") => match args.get(2).map(|s| parse_on_off(s)) {
                Some(Ok(on)) => match set_gpu_cooler_boost(on) {
                    Ok(()) => {
                        println!("Set GPU Cooler Boost {}", if on { "ON (100%)" } else { "OFF" });
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("gpu-fan cooler-boost failed: {e}");
                        ExitCode::FAILURE
                    }
                },
                _ => {
                    eprintln!("Usage: msi-cli gpu-fan cooler-boost <on|off>");
                    ExitCode::FAILURE
                }
            },
            Some("set") => {
                let id: u32 = match args.get(2).and_then(|s| s.parse().ok()) {
                    Some(v) => v,
                    None => {
                        eprintln!("Invalid GPU cooler ID (expected 1 or 2)");
                        return ExitCode::FAILURE;
                    }
                };
                let duty: u8 = match args.get(3).and_then(|s| s.parse().ok()) {
                    Some(v) => v,
                    None => {
                        eprintln!("Invalid duty % (expected 0..100)");
                        return ExitCode::FAILURE;
                    }
                };
                match set_gpu_fan_duty(id, duty) {
                    Ok(()) => {
                        println!("Set GPU fan {id} to {duty}%");
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("gpu-fan set failed: {e}");
                        ExitCode::FAILURE
                    }
                }
            }
            _ => {
                print_usage();
                ExitCode::FAILURE
            }
        },
        "probe-rgb" => {
            let probe = probe_rgb_devices();
            if json {
                match serde_json::to_string_pretty(&probe) {
                    Ok(s) => println!("{s}"),
                    Err(e) => {
                        eprintln!("JSON error: {e}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print_rgb_probe_human(&probe);
            }
            ExitCode::SUCCESS
        }
        "rgb" => match args.get(1).map(String::as_str) {
            Some("master") => match args.get(2).map(|s| parse_on_off(s)) {
                Some(Ok(on)) => match set_mb_global_led(on) {
                    Ok(()) => {
                        println!("Set MB global LED {}", if on { "ON" } else { "OFF" });
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("rgb master failed: {e}");
                        ExitCode::FAILURE
                    }
                },
                _ => {
                    eprintln!("Usage: msi-cli rgb master <on|off>");
                    ExitCode::FAILURE
                }
            },
            Some("mb") => {
                let style: LedStyle = match args.get(2).and_then(|s| s.parse().ok()) {
                    Some(v) => v,
                    None => {
                        eprintln!("Invalid LED style");
                        return ExitCode::FAILURE;
                    }
                };
                let rgb = match args.get(3).map(|s| parse_hex_rgb(s)) {
                    Some(Ok(v)) => v,
                    Some(Err(e)) => {
                        eprintln!("{e}");
                        return ExitCode::FAILURE;
                    }
                    None => [255, 0, 0],
                };
                let bright: u8 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(10);
                let speed: u8 = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(1);
                match apply_mb_all_zones(style.into(), rgb, [0, 0, 0], bright, speed, false) {
                    Ok(()) => {
                        println!("Applied MB RGB {:?} #{:02x}{:02x}{:02x}", style, rgb[0], rgb[1], rgb[2]);
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("rgb mb failed: {e}");
                        ExitCode::FAILURE
                    }
                }
            }
            Some("gpu") => {
                let style: LedStyle = match args.get(2).and_then(|s| s.parse().ok()) {
                    Some(v) => v,
                    None => {
                        eprintln!("Invalid LED style");
                        return ExitCode::FAILURE;
                    }
                };
                let rgb = match args.get(3).map(|s| parse_hex_rgb(s)) {
                    Some(Ok(v)) => v,
                    Some(Err(e)) => {
                        eprintln!("{e}");
                        return ExitCode::FAILURE;
                    }
                    None => [255, 104, 0],
                };
                let bright: u8 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(5);
                let speed: u8 = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(2);
                match apply_gpu_rgb_nv5000(style.into(), rgb, [0, 0, 0], [0, 0, 0], bright, speed, 1) {
                    Ok(()) => {
                        println!("Applied GPU RGB {:?} #{:02x}{:02x}{:02x}", style, rgb[0], rgb[1], rgb[2]);
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("rgb gpu failed: {e}");
                        ExitCode::FAILURE
                    }
                }
            }
            Some("dram") => {
                let style: LedStyle = match args.get(2).and_then(|s| s.parse().ok()) {
                    Some(v) => v,
                    None => {
                        eprintln!("Invalid LED style");
                        return ExitCode::FAILURE;
                    }
                };
                let rgb = match args.get(3).map(|s| parse_hex_rgb(s)) {
                    Some(Ok(v)) => v,
                    Some(Err(e)) => {
                        eprintln!("{e}");
                        return ExitCode::FAILURE;
                    }
                    None => [255, 0, 0],
                };
                match apply_dram_rgb(style.into(), rgb, [0, 0, 0]) {
                    Ok(cnt) => {
                        println!("Applied DRAM RGB {:?} to {cnt} DIMM(s)", style);
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("rgb dram failed: {e}");
                        ExitCode::FAILURE
                    }
                }
            }
            _ => {
                print_usage();
                ExitCode::FAILURE
            }
        },
        _ => {
            print_usage();
            ExitCode::FAILURE
        }
    }
}
