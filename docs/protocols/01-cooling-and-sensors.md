# Cooling, Fan Control, Super I/O & CPU/Sensor Protocols (`MS-7E12` / Ryzen 7 7800X3D)

> **Target Hardware:** `MSI MAG X670E TOMAHAWK WIFI (MS-7E12)` + `AMD Ryzen 7 7800X3D`  
> **Analyzed Binaries:**
> - `C:\Program Files (x86)\MSI\MSI Center\AI Cooling\API_AI Cooling.dll` (decompiled at `d:\Test\.re_work\ai_cooling`)
> - `C:\Program Files (x86)\MSI\MSI Center\Engine\API_Engine.dll` (decompiled at `d:\Test\.re_work\api_engine`)
> - `C:\Program Files (x86)\MSI\MSI Center\CS_CommonAPI.dll` (managed metadata)
> - `C:\Program Files (x86)\MSI\MSI Center\API_Kernel.dll` (native x86)
> - `C:\Program Files (x86)\MSI\MSI Center\Engine\CC_Engine_x64.exe` (native x64)
> - `C:\Program Files (x86)\MSI\MSI Center\Lib\SYS\Driver_Engine_x64.dll` (native x64)
> - `C:\Program Files (x86)\MSI\MSI Center\Engine\Platform.dll` & `Device.dll` (native x64)

---

## 1. IPC & Command Protocol (`API_AI Cooling` / `API_Engine` ↔ `CC_Engine_x64.exe`)

### 1.1 Plugin-to-Plugin Byte Commands (`IPlugin_SDK::Transfer_Command` / `Transfer_ToAPI`) — **Verified**
Plugins exchange binary command frames via `Transfer_ToAPI.Invoke("Engine", bytes)` and `C_Feedback.DataResponse(byte[])`:

| Source / Target | Command Bytes (Hex) | Meaning / Action |
|---|---|---|
| `API_AI Cooling` → `Engine` | `05 03 01 08 01 00 06 01` | `CMD_AICooling_Enabled` (`DataCenter.IsAICoolingEnabled = true`) |
| `API_AI Cooling` → `Engine` | `05 03 01 08 01 00 06 02` | `CMD_AICooling_Disabled` (`DataCenter.IsAICoolingEnabled = false`) |
| `API_AI Cooling` | `05 03 01 08 07 00 00 06` + UTF-8 ver | `CMD_SendUWP_Version` |
| `API_AI Cooling` | `05 03 02 00 00 00` | `CMD_Delete_AI_Cooling_Reg` (deletes `Setting\GPU Sync Fan`) |
| `API_AI Cooling` | `05 03 02 00 00 01` + UTF-8 `"key,val"` | `CMD_Setkey_AI_Cooling_Reg` (string) |
| `API_AI Cooling` | `05 03 02 00 00 02` + UTF-8 `"blk,key,val"` | `CMD_Setkey_AI_Cooling_Block_Reg` |
| `API_AI Cooling` | `05 03 02 00 00 03` + UTF-8 `"blk,key,u16"` | `CMD_SetIntkey_AI_Cooling_Block_CPU_Reg` (DWORD) |
| `API_AI Cooling` | `05 03 02 00 00 04` + UTF-8 `"blk,key,u16"` | `CMD_SetIntkey_AI_Cooling_Block_GPU_Reg` (DWORD) |
| `API_AI Cooling` | `05 03 02 00 00 05` + UTF-8 `"key,u16"` | `CMD_SetIntkey_AI_Cooling_Reg` (DWORD) |
| `API_AI Cooling` | `05 03 02 00 00 06` + JSON | `CMD_Setkey_AI_Cooling_Setting` (`Component\AI Cooling\Data\<CurUser>`) |
| `API_AI Cooling` | `05 03 02 00 00 07` + payload | `CMD_Setkey_AI_Cooling_Apply` (`FanGroup` + 3-point CPU/GPU curves) |
| `API_AI Cooling` | `05 03 02 00 00 08` | `CMD_Setkey_AI_Cooling_UpdateProfile` |
| `API_Engine` | `05 03 01 08 01 00 07 01` | `CMD_CoolingWizardUpdate` (reloads `CW_Data`) |
| `API_Engine` | `CMD_CC_Engine_TransferCMD` (8-byte prefix) + UTF-8 cmd | Forwards text commands to `CC_Engine_x64.exe` |

### 1.2 Named Pipe (`API_Kernel.dll!_SendCommand@4` → `CC_Engine_x64.exe`) — **Verified**
`API_Engine.dll` P/Invokes `API_Kernel.dll!SendCommand(string Command)` (`CharSet.Unicode`, `StdCall`).
`API_Kernel.dll` connects to the named pipe:
- **Pipe Name:** `\\.\pipe\MSI_CC_Engine` (observed in `API_Kernel.dll` at `0xECAA4` / `0xECE78` and `CC_Engine_x64.exe` at `0x1407c5040` / `0x9F8F60`).
- **Observed String Commands** (semicolon-delimited):
  - `DC_Launch`, `DC_Close`, `DC_SCEWIN`, `ReleaseDriver`
  - `SetManualFAN;<FanID>;<DutyPct>;`
  - `SetSmartFAN;<FanID>;<T1>;<D1>;<T2>;<D2>;<T3>;<D3>;<T4>;<D4>;`
  - `SetSmartFANTemperatureSource;<FanID>;<TempSourceID>;`
  - `SetFanModebyCoolingWizard;<Mode>;`
  - `SetSmartFANv0;<FanName>;0;<Curve>`, `SetSmartFANv1;...`, `SetSmartFANv2;...`, `SetSmartFANv3;...`, `SetSmartFANv4;...`, `SetSmartFANv5;...`

### 1.3 Shared Memory (`SharedMemory_CC_Engine`) — **Verified**
- **Mutex:** `Global\Access_CC_SharedMemory`
- **Memory-Mapped File:** `SharedMemory_CC_Engine` (also string `SharedMemory_CC_Engine_x64` in `CC_Engine_x64.exe` at `0x9C9218`)
- **Payload Format:** UTF-8 JSON (null-padded) deserialized into `CS_CommonAPI.Struct_CC_Engine` (`API_Engine/C_CC_Engine.cs:193-205`).
- **Key `Struct_CC_Engine` Fields** (observed in `CS_CommonAPI.dll`):
  - Board/SIO: `MBSupport (i4)`, `SuperIO (u1[])`, `SuperIOLenth (i4)`, `NBChip (u1[])`, `CurrentTick (u8)`
  - CPU: `CPUusage (r8[])`, `CurFreqency (r8)`, `HWCPUClock (r8)`, `CurCPURatioValue (r4)`, `CurCPURatio (r4[])`, `CurT (i4[])`, `CurCPUPower (r4)`, `CurTotalPower (r4)`
  - Fans: `FanCounts (i4)`, `CurFanID (i4[])`, `FanType (i4[])`, `FanControl (i4[])`, `FanName (Struct_Fan_Name[])`, `CurMode (i4[])`, `CurFanSpeed (r4[])`, `CurFanDuty (i4[])`, `CurManualDuty (i4[])`, `SmartFAN_Info (Struct_Info_SmartFAN[])`, `BIOSSmartFAN_Info`, `DefSmartFAN_Info`, `DefFan_TempID (Temperature_ID[])`, `SmartFAN_Level_Count (i4)`
  - Temps: `TemperatureCounts (i4)`, `CurTempID (i4[])`, `TemperatureValue (i4[])`

### 1.4 Registry-Backed State & Watchers — **Verified**
`CC_Engine_x64.exe` watches registry keys using `RegOpenKeyExW` + `RegNotifyChangeKeyValue` + `WaitForSingleObject` under `HKLM\SOFTWARE\WOW6432Node\MSI\MSI Center\`:
- `Setting\FAN<FanID>`: `Mode` (DWORD), `Duty` (DWORD), `Level_1_T`..`Level_4_T` (DWORD), `Level_1_D`..`Level_4_D` (DWORD), `TempSource` (DWORD).
- `Setting\GPU Sync Fan`: `Control` (DWORD: `1` = enabled, `0` = disabled), `Mode` (String: `"Performance"`, `"Silent"`, `"Manual"`), `Block\FanGroup` (or `Block1..4`), `Block\CPU\Level_1..3_T/D`, `Block\GPU\Level_1..3_T/D`.

---

## 2. Super I/O Identification & Register/Bank Map (`MS-7E12`)

### 2.1 Hardware Access Driver (`Driver_Engine_x64.dll` / `NTIOLib_X64.sys`) — **Verified**
`CC_Engine_x64.exe` loads `Lib\SYS\Driver_Engine_x64.dll` (and `NTIOLib_X64.sys`, service `NTIOLib_CC_COMM`), which exports 24 primitives including `ReadIoPortByte`, `WriteIoPortByte`, `ReadIoPortWord`, `WriteIoPortWord`, `PCIConfigRead`, `PCIConfigWrite`, `Rdmsr`, `Wrmsr`, `ReadPhysicalMemory*`, `WritePhysicalMemory*`.
Accesses are serialized via `SuperIOMutex` and `Driver_mutex`.

### 2.2 Nuvoton `NCT6687D` / `NCT5887D` Detection (`CC_Engine_x64.exe` @ `0x1407a2ad0`) — **Verified**
1. Enter Extended Function Mode on Super I/O config port **`0x4E` / `0x4F`**:
   - `outb(0x4E, 0x87); outb(0x4E, 0x87);`
2. Read Chip ID High Byte (index `0x20`):
   - `outb(0x4E, 0x20); id_hi = inb(0x4F);`
   - Checks `id_hi == 0xD5` (`-0x2B` signed).
3. Select Logical Device `0x0B` (EC / Hardware Monitor):
   - `outb(0x4E, 0x07); outb(0x4F, 0x0B); Sleep(10);`
4. Read sub-variant register `0xEC`:
   - `outb(0x4E, 0xEC); sub = inb(0x4F);`
   - If `sub < 0x80` → **`NCT6687D`**; else → **`NCT5887D`**.

### 2.3 EC I/O Base Address Discovery (`CC_Engine_x64.exe` @ `0x140292330`) — **Verified**
1. Reads cached `ECAddress` from registry; probes `inb(ec_base + 3)`.
2. If `inb(ec_base + 3) == 0xFF`, selects LDN `0x0B` (`outb(0x4E, 7); outb(0x4F, 0x0B); Sleep(10)`) and reads base address from `0x60` (high byte, default `0x0A`) and `0x61` (low byte, default `0x20`) → default EC I/O base **`0x0A20`**.
   - `ec_base + 5` (`0x0A25`): EC Index Port
   - `ec_base + 6` (`0x0A26`): EC Data Port
   - Page Selection (`0x1406594b0`): `outb(ec_base + 5, 0x4E); outb(ec_base + 6, page);`
   - Alternative "SetPort1" protocol (`0x14042aaf0`): uses 3 ports (`+0xB8`, `+0xBC`, `+0xC0` in object) writing `page`, `reg`, reading data, then writing `0xFF` to exit.

### 2.4 `Table_7E12` (`MS-7E12`) Fan & Sensor Map — **Verified**
RTTI `.?AVTable_7E12@@` (`0x140aba890`) → vtable at `0x1409e5db8`:

#### Fan IDs (`CS_CommonAPI.Fan_ID`) & NCT6687D EC Mapping (`0x1405ed800`, `0x14036bc40`, `0x14036c840`, `0x1407b65a0`)

| `Fan_ID` | Name | RPM Reg (EC Page `4`) | Smart/Manual EC Page | Notes |
|---|---|---|---|---|
| `1` (`m_CPU1`) | `CPU Fan 1` | `0xC2` / `0xC3` | Page `2` | Standard `NCT6687D` channel |
| `2` (`m_PUMP`) | `PUMP Fan 1` | `0xC0` / `0xC1` | Page `1` | Standard `NCT6687D` channel |
| `4` (`m_SYS1`) | `SYS Fan 1` | `0xC4` / `0xC5` | Page `3` | Standard `NCT6687D` channel |
| `5` (`m_SYS2`) | `SYS Fan 2` | `0xC6` / `0xC7` | Page `8` | Standard `NCT6687D` channel |
| `6` (`m_SYS3`) | `SYS Fan 3` | `0xC8` / `0xC9` | Page `9` | Standard `NCT6687D` channel |
| `7` (`m_SYS4`) | `SYS Fan 4` | `0xCA` / `0xCB` | Page `10` | Standard `NCT6687D` channel |
| `8` (`m_SYS5`) | `SYS Fan 5` | `(page << 8) \| 0x10` or `0xCE` | Page `11` or `page` | `page = *(*DAT_140ac04f0 + 0xD)` |
| `9` (`m_SYS6`) | `SYS Fan 6` | `(page << 8) \| 0x11` | `page` | `page = *(*DAT_140ac04f0 + 0xD)` |

- **RPM Formula (Page 4, `0x14036c840`):** `rpm = (hi << 8) | lo` (direct 16-bit RPM in EC Page 4).
- **RPM Formula (Extended Page, `0x14038c2e0`):** `count = (b1 * 32) + (b2 >> 3)`; if `count == 0 || count == 0x1FFF || b1 == 0xFF` → `0`, else `rpm = 1350000 / count` (`0x149970 / count`).
- **Duty Read Formula (`0x14036bc40`, `0x1407a3150`):** reads reg `0x0B` (or `0x60..0x62` on extended page); `duty_pct = (int)(((raw / 255.0) * 100.0 * 10.0 + 5.0) / 10.0)`.

#### Temperature IDs (`CS_CommonAPI.Temperature_ID` & `Table_7E12::vtable[2]` / `vtable[4]`)

| `Temperature_ID` | Name | `Table_7E12` Source (`0x14035d110`, `0x1402ad220`, `0x140577630`) |
|---|---|---|
| `1` (`m_CPU1_T`) | CPU | `CreateBiosTemperatureSource` index `0` |
| `3` (`m_SYS_T`) | System | `CreateTemperatureInfo` slot 1; `CreateBiosTemperatureSource` index `1` |
| `4` (`m_MOS_T`) | MOS / VRM | `CreateTemperatureInfo` slot 2; `FUN_1407a8ed0(..., 0xC2, 0)` (fallback `FUN_140429480`) |
| `19` (`0x13`) | Extended sensor 1 | `CreateTemperatureInfo` slot 3; `CreateBiosTemperatureSource` index `3` |
| `20` (`0x14`) | Extended sensor 2 | `CreateTemperatureInfo` slot 4; `CreateBiosTemperatureSource` index `4` |

### 2.5 Unknown / Needs Runtime Verification (Super I/O)
- Exact runtime value of `*(*DAT_140ac04f0 + 0xD)` / `+0xE` for `SYS Fan 5` / `SYS Fan 6` on `MS-7E12` BIOS/EC firmware.
- Exact `CurFanID[]` active subset and `Temperature_ID` `19`/`20` labels reported in `SharedMemory_CC_Engine` on `MS-7E12`.
- Exact EC Page/Index backing `FUN_14064f7e0(DAT_140abffa0, 0x20, 2)` and `FUN_1407a8ed0(..., 0xC2, 0)` on `MS-7E12`.

---

## 3. Fan Control Modes (`BIOS MODE` vs `Customize`: `Smart` vs `Manual`)

### 3.1 `BIOS MODE` vs `Customize` — **Verified**
- `API_Engine` tracks `DataCenter.iCoolingWizard_CurrentMode` (stored in `Component\User Scenario\User Scenario\CoolingWizardMode`):
  - `2` = **BIOS MODE** (MSI Center does not override BIOS fan curves on startup; `C_CC_Engine.SetCoolingWizard()` skips sending `SetFanModebyCoolingWizard` when mode == `2`).
  - `1` / `3` = **Customize / Active Software Control** (`Setting\FAN<id>\Mode`: `1` = Smart, `2` = Manual, `0` = BIOS/Default).

### 3.2 `Smart` Mode (4-Point Curve + Temp Source) (`0x1407b65a0`) — **Verified**
When writing a Smart Fan curve to EC page `fan_page`:
- **Temperature Thresholds (°C):** written to EC registers `0x21` (`Level_1_T`), `0x22` (`Level_2_T`), `0x23` (`Level_3_T`), `0x24` (`Level_4_T`).
- **Duty Percentages (0–100% → 0–255):** written to EC registers `0x27` (`Level_1_D`), `0x28` (`Level_2_D`), `0x29` (`Level_3_D`), `0x2A` (`Level_4_D`).
- **Optional 5th Point / Step Register:** if `param_12 != 0 && param_13 != param_10`, writes `0x36 = 1`, `0x35 = temp`, `0x37 = duty_raw`.
- **Temperature Source:** `SetSmartFANTemperatureSource;<FanID>;<TempSourceID>` updates `Setting\FAN<id>\TempSource` and BIOS/EC source selection.
- **Step-Up / Step-Down Hysteresis:** Handled in EC/BIOS firmware in `Smart` mode; exact EC hysteresis register offsets (if exposed beyond `0x35..0x37`) are **Unknown / Needs runtime verification**.

### 3.3 `Manual` Mode (% Duty) (`0x14065c680` → `0x1406562a0`) — **Verified**
- Sets all 4 curve duty registers (`0x27..0x2A`) to the target `duty_raw` (`0..255` scaled from `0..100%`) and temperature thresholds (`0x21..0x24`) to `0x20` (32 °C) on the fan's EC page, locking the fan at constant duty.

---

## 4. FROZR AI Cooling Logic (`API_AI Cooling.dll` + `CC_Engine_x64.exe!0x140761680`)

### 4.1 Registry & `SYS Fan` Toggle Mapping — **Verified**
- `API_AI Cooling` writes:
  - `Setting\GPU Sync Fan\Control` (`1` = enabled, `0` = disabled)
  - `Setting\GPU Sync Fan\Mode` (`"Performance"`, `"Silent"`, or `"Manual"` for Customize)
  - `Setting\GPU Sync Fan\Block\FanGroup` (semicolon-separated indices `0;1;2;...` where `_SYSFan[i] > 0`)
- `CC_Engine_x64.exe` (`0x140761680` line 6748) maps each `FanGroup` index `i` to **`Fan_ID = i + 4`**:
  - `0` → `4` (`m_SYS1`), `1` → `5` (`m_SYS2`), `2` → `6` (`m_SYS3`), ..., `7` → `11` (`m_SYS8`).
- When `Control` transitions `1 → 0`, `CC_Engine_x64.exe` (`0x14064b840`) restores `FAN4..FAN11` from `Setting\FAN<id>`.

### 4.2 Hardcoded Curves & CPU+GPU Temperature Weighting — **Verified**
Observed in `CC_Engine_x64.exe` at `0x140ab6640..0x140ab66cc` and `0x140761680`:

| Mode | CPU Curve `(T1, T2, T3)` °C | CPU Duty `(D1, D2, D3)` % | GPU Curve `(T1, T2, T3)` °C | GPU Duty `(D1, D2, D3)` % | Combination Rule |
|---|---|---|---|---|---|
| **Performance** | `65, 80, 90` | `40, 60, 100` | `60, 70, 75` | `45, 60, 80` | `(AICooling_CPUDuty(T_cpu) + AICooling_GPUDuty(T_gpu)) / 2` (average) |
| **Silent** | `85, 95, 100` | `25, 35, 50` | `55, 65, 75` | `35, 55, 70` | `(AICooling_CPUDuty(T_cpu) + AICooling_GPUDuty(T_gpu)) / 2` (average) |
| **Customize (`Manual`)** | User `Block\CPU\Level_1..3_T` | User `Block\CPU\Level_1..3_D` | User `Block\GPU\Level_1..3_T` | User `Block\GPU\Level_1..3_D` | If `T_cpu > T_gpu` use `AICooling_CPUDuty(T_cpu)`, else `AICooling_GPUDuty(T_gpu)` |

- **Curve Interpolation (`0x1403818d0` / `0x14038d480`):** 3-point piecewise linear interpolation:
  - `T <= T1` → `D1`
  - `T1 < T <= T2` → `round(D1 + (D2 - D1) * (T - T1) / (T2 - T1))`
  - `T2 < T < T3` → `round(D2 + (D3 - D2) * (T - T2) / (T3 - T2))`
  - `T >= T3` → `D3`
- **Temp Inputs:** `T_cpu` from `CurT` (`m_CPU1_T`), `T_gpu` = max `TempC` across `HWInfo\VGA` registry entries.

---

## 5. Ryzen 7 7800X3D Telemetry (`CPU Frequency`, `Core Temp`, `CPU Usage`)

1. **CPU Usage (`0x140290690`) — Verified:**
   - `CC_Engine_x64.exe` imports `pdh.dll` (`PdhOpenQueryW`, `PdhAddCounterW`, `PdhCollectQueryData`, `PdhGetFormattedCounterValue`, `PdhCloseQuery`).
   - Queries `\Processor Information(_Total)\% Processor Utility` with a `1000 ms` interval (`Sleep(1000)`), formats as `PDH_FMT_DOUBLE` (`0x200`), and clamps to `100.0`.
2. **CPU Frequency & Core Temperature (`Platform.dll` / `Device.dll`) — Verified:**
   - `CC_Engine_x64.exe` imports `Platform.dll!GetRmCpuParameters` (`0x180006ff0`), which calls `CRmSDKInterface::GetPMTableData` (`0x180002500`) backed by `Device.dll!GetDeviceManager()` (AMD Ryzen Master SDK).
   - Reads CPU temperature (`vtable +0x160`) and subtracts the AMD Tctl offset (`local_78`, e.g. `0` on Zen 4 7800X3D), plus PM Table metrics (`vtable +0x268`).
   - Super I/O EC also provides board/socket CPU temp (`FUN_14064f7e0(DAT_140abffa0, 0x20, 2)`).
   - **Unknown / Needs runtime verification:** Exact PM Table byte offsets inside `Device.dll` for Ryzen 7 7800X3D (Family `0x19`, Model `0x61`, Raphael) vs PawnIO `RyzenSMU` PM table version.

---

## 6. Mapping to PawnIO (`LpcIO` / `RyzenSMU`) for Rust `msi-hal`

| MSI Center Mechanism | PawnIO / Windows Replacement in `msi-hal` | Notes |
|---|---|---|
| `Driver_Engine_x64.dll` (`0x4E/0x4F` Super I/O & `0xA25/0xA26` EC) | **PawnIO `LpcIO` module** (`pio_lpc_read` / `pio_lpc_write` or `inb`/`outb` on `0x4E/0x4F` and `0xA25/0xA26`) | Detect `0xD5` + LDN `0x0B` (`0xEC < 0x80` = `NCT6687D`), read EC base (`0x60:0x61`), select EC page via `0x4E`, read RPM/Duty/Temps, write `0x21..0x24` & `0x27..0x2A` |
| `Platform.dll` / `Device.dll` (Ryzen 7800X3D Freq & Tctl/Tdie) | **PawnIO `RyzenSMU` module** | Query SMU PM Table / SMN `THM_TCON_CUR_TMP` (`0x00059800`) for Tctl/Tdie & per-core effective clock / PPT / TDC / EDC |
| `pdh.dll` (`% Processor Utility`) | **Windows `pdh` crate / `windows-rs` PDH API** | Same `\Processor Information(_Total)\% Processor Utility` counter (no kernel driver needed) |
| FROZR AI Cooling (`API_AI Cooling.dll` + `0x140761680`) | **Pure Rust loop in `msi-core` / `msi-service`** | Poll CPU temp (`RyzenSMU`) + GPU temp (`nvapi` / `adlx`), evaluate 3-point curve, write `Manual` duty to selected `m_SYS1..N` EC pages |
