# Graphics Fan Tool, NDA_x64.dll NVAPI & RTX 3080 SUPRIM RGB I2C Protocol

Target Hardware:
- GPU: `MSI GeForce RTX 3080 SUPRIM` (`PCI\VEN_10DE&DEV_2216&SUBSYS_38971462`)
- Binaries analyzed:
  - `C:\Program Files (x86)\MSI\MSI Center\Graphics Fan Tool\API_Graphics Fan Tool.dll` (decompiled at `d:\Test\.re_work\gfx_fan`)
  - `API_Engine.dll` (decompiled at `d:\Test\.re_work\api_engine`)
  - `LEDKeeper2.exe` (decompiled at `d:\Test\.re_work\ledkeeper2`)
  - `C:\Program Files (x86)\MSI\MSI Center\Lib\NDA_x64.dll` (Ghidra 12.2, SHA256 `63b43b9ed75829fcb6bcf6ace632c610b41842a0724665805469635f887c4a18`)

---

## 1. Graphics Fan Tool -> API_Engine -> NDA_x64.dll Call Sequences

**Verified (observed in decompiled C#):**
`API_Graphics Fan Tool.dll` does **not** P/Invoke `NDA_x64.dll` directly. It dispatches 8-byte IPC commands to `"Engine"` (`API_Engine.dll`) via `DataCenter.Transfer_ToAPI.Invoke("Engine", cmd)` and `C_Client.SendData(9999, ...)`:

| Command Name | Byte Sequence | Handler in `API_Engine` |
|---|---|---|
| `CMD_VGA_Engine_GetZeroFrozr` | `{ 5, 3, 1, 8, 2, 0, 3, 0 }` | Returns `[IsSupport_ZeroFrozr ? 1 : 2, IsZeroFrozrDefaultOn ? 1 : 2]` |
| `CMD_VGA_Engine_ZeroFrozr_ON` | `{ 5, 3, 1, 8, 2, 0, 3, 1 }` | `C_VGA_Engine.SetZeroFrozr(true, false)` |
| `CMD_VGA_Engine_ZeroFrozr_OFF` | `{ 5, 3, 1, 8, 2, 0, 3, 2 }` | `C_VGA_Engine.SetZeroFrozr(false, false)` |
| `CMD_VGA_Engine_GetSnow` | `{ 5, 3, 1, 8, 2, 0, 3, 3 }` | Returns `[1]` if `Fan_VeryCool_Status \| Fan_VeryCool_WaitNext_Status`, else `[2]` |
| `CMD_VGA_Engine_LaunchSnow` | `{ 5, 3, 1, 8, 2, 0, 3, 4 }` | Sets `DataCenter.VGA_Engine.Fan_VeryCool_Status = true` |

### 1.1 Zero Frozr Toggle (`API_Engine\C_VGA_Engine.cs`)
- **Get**: `API_Graphics Fan Tool` queries `CMD_VGA_Engine_GetZeroFrozr` (from `PlatformInfo.Graphics_CardSettings` flags `bSupportZero` / `bZeroFrozrDefaultOn`) and reads/writes registry `Component\Graphics Fan Tool\ZeroFrozr` (`1` = ON, `2` = OFF).
  - Note: `NDA_x64.dll` exports `NDA_GetZeroFrozr` (`0x180014ebb`), which calls `NvAPI_GPU_ClientFanCoolersGetControl` (`0x814b209f`) and returns `~policy_flags & 1`, but `API_Engine` does not call it.
- **Set ON** (`bZeroFrozr_Switch = true`):
  - If `!Fan_VeryCool_Status`, `SetZeroFrozrCore(true, ...)` calls `EX_NDA.NDA_SetDefaultFanSpeed_3(SDKIndex)` for NVIDIA GPUs (`Manufacturer == 2`), restoring VBIOS auto/Zero Frozr fan control.
- **Set OFF** (`bZeroFrozr_Switch = false`):
  - `SetZeroFrozrCore(false, ...)` calls `NDA_SetDefaultFanSpeed_3(SDKIndex)` once; then on each monitor tick (`C_VGA_Engine.cs:431-438`), if `bSupportZero && bZeroFrozr_Switch` is false, it reads GPU temperature `num` (clamped to `1..100`) and loops `k = 0 .. ArrFanTable.Count - 1` calling:
    `EX_NDA.NDA_SetFanSpeedPercent_2(SDKIndex, k, ArrFanTable[k][num - 1])`.

### 1.2 Cooler Boost ("Snow" / `Fan_VeryCool_Status`) (`API_Engine\C_VGA_Engine.cs`)
- **Start**: `CMD_VGA_Engine_LaunchSnow` sets `Fan_VeryCool_Status = true`.
  - On the next monitor tick (`!bSNOW_Change`), it sets `bSNOW_Change = true`, `bSmartFAN_Change = true`, `bZeroFrozr_Change = true`, and loops `j = 0 .. ArrFanTable.Count - 1` calling:
    `EX_NDA.NDA_SetFanSpeedPercent_2(SDKIndex, j, 100)` (100% duty on all fans).
- **Duration**: Each monitor tick increments `Fan_VeryCool_Run_Counts`. When `Fan_VeryCool_Run_Counts > 30` (~30 seconds at 1 tick/sec), it sets `Fan_VeryCool_Status = false`, `Fan_VeryCool_Run_Counts = 0`, and `Fan_VeryCool_WaitNext_Status = true`.
- **Default Restore**: On the tick when `!Fan_VeryCool_Status && bSNOW_Change`, it sets `bSNOW_Change = false` and calls `EX_NDA.NDA_SetDefaultFanSpeed_3(SDKIndex)`. (If Zero Frozr is OFF, subsequent ticks resume `NDA_SetFanSpeedPercent_2` using `ArrFanTable`).
- **Cooldown**: `Fan_VeryCool_WaitNext_Status` remains `true` until `Fan_VeryCool_WaitNext_Counts > 300` (~300 seconds / 5 minutes), unless `DataCenter.IsMSIRobot_CoolorBoost` is `true` (which resets cooldown immediately).
- **Manual Stop**: **Not observed** in `API_Graphics Fan Tool` or `API_Engine` (there is no `StopSnow` command; it auto-stops after `Fan_VeryCool_Run_Counts > 30`).

---

## 2. `NDA_x64.dll` NVAPI Function IDs & Struct Versions

**Verified (observed in Ghidra decompilation of `NDA_x64.dll`):**
All NVAPI calls resolve function pointers via `*DAT_1805af4d8(func_id)` (`nvapi_QueryInterface`).

| Thunk in `NDA_x64.dll` | NVAPI Function ID (`u32`) | NvAPI Function (from logs/usage) | Struct Version/Size (`u32`) | Callers in `NDA_x64.dll` |
|---|---|---|---|---|
| `thunk_FUN_180037590` | `0xfb85b01e` | `NvAPI_GPU_ClientFanCoolersGetInfo` | `0x1062c` (V1, `0x62c` B) | `NDA_SetDefaultFanSpeed_3`, `NDA_SetFanSpeedPercent_2`, `NDA_GetFanRPM`, `NDA_GetFanPercent`, `NDA_GetFanPercent_2`, `NDA_GetSensorsV2` |
| `thunk_FUN_180037690` | `0x35aed5e8` | `NvAPI_GPU_ClientFanCoolersGetStatus` | `0x106a8` (V1, `0x6a8` B) | `NDA_GetFanRPM`, `NDA_GetFanPercent`, `NDA_GetFanPercent_2`, `NDA_GetSensorsV2` |
| `thunk_FUN_180037790` | `0x814b209f` | `NvAPI_GPU_ClientFanCoolersGetControl` | `0x105ac` (V1, `0x5ac` B) | `NDA_GetZeroFrozr`, `NDA_GetFanPercent`, `NDA_GetFanPercent_2` |
| `thunk_FUN_180037890` | `0xa58971a5` | `NvAPI_GPU_ClientFanCoolersSetControl` | `0x105ac` (V1, `0x5ac` B) | `NDA_SetDefaultFanSpeed_3`, `NDA_SetFanSpeedPercent_2` |
| `thunk_FUN_180036b00` | `0xda141340` | `NvAPI_GPU_GetCoolerSettings` (legacy) | `0x40558` (V4) / `0x30508` (V3) | `NDA_GetSensorsV2` (`0x40558`), `NDA_GetFanSpeed` (`0x30508`) |
| `thunk_FUN_180036c10` | `0x891fa0ae` | `NvAPI_GPU_SetCoolerLevels` (legacy) | `0x100a4` (V1, `0xa4` B) | `NDA_SetDefaultFanSpeed`, `NDA_SetDefaultFanSpeed_2`, `NDA_SetFanSpeedPercent` |
| `thunk_FUN_1800365f0` | `0xe3640a56` | `NvAPI_GPU_GetThermalSettings` | `0x20044` (V2, `0x44` B) | `NDA_GetSensorsV2` |
| `thunk_FUN_180035dd0` | `0x6ff81213` | `NvAPI_GPU_GetAllClockFrequencies` | `0x31cf8` (V3, `0x1cf8` B) | `NDA_GetGPUClock`, `NDA_GetMemoryClock` |
| `thunk_FUN_1800357c0` | `0x465f9bcf` | `NvAPI_GPU_GetDynamicPstatesInfoEx` | `0x1004c` (V1, `0x4c` B) | `NDA_GetSensorsV2` (GPU usage) |
| `thunk_FUN_180037e90` | `0xdcb616c3` | `NvAPI_GPU_ClockClientClkDomainsGetStatus` | `0x30108` (V3, `0x108` B) | `NDA_GetSensorsV2` (GPU/Mem clocks, `/ 1000` MHz) |
| `thunk_FUN_1800364f0` | `0x60ded2ed` | Undocumented / Fan or Cooler % query | `0x10048` (V1, `0x48` B) | `NDA_GetSensorsV2` (fills `param_2[10..13]`, `0..100`) |
| `thunk_FUN_18002c700` | `0xa4dfd3f2` | Power topology get info | `0x10018` (V1, `0x18` B) | `NDA_GetSensorsV2` |
| `thunk_FUN_18002c800` | `0xedcf624e` | Power topology get status | `0x10048` (V1, `0x48` B) | `NDA_GetSensorsV2` (mW `/ 1000.0`) |
| `thunk_FUN_18002bca0` | `0xc0599498` | `NvAPI_GPU_GetMemoryInfo` | `0x10050` (V1, `0x50` B) | `NDA_GetSensorsV2` (VRAM used MB) |
| `thunk_FUN_180031260` | `0x283ac65a` | `NvAPI_I2CWriteEx` | `0x30040` (V3, `0x40` B) | `NDA_SetI2C`, `thunk_FUN_180085ea0`, `FUN_180098190`, `FUN_180098690` |
| `thunk_FUN_180031370` | `0x4d7b0709` | `NvAPI_I2CReadEx` | `0x30040` (V3, `0x40` B) | `NDA_GetI2C`, `FUN_180098690` (ready poll) |

### 2.1 Fan Control & Zero Frozr Struct Details
- **Legacy (`NDA_SetDefaultFanSpeed`, `NDA_SetDefaultFanSpeed_2`, `NDA_SetFanSpeedPercent`)**:
  - Calls `0x891fa0ae` (`NvAPI_GPU_SetCoolerLevels`) with `coolerIndex = 7` (`ALL`) and `NV_GPU_SETCOOLER_LEVEL_V1` (`version = 0x100a4`):
    - Default/Auto: `level[0].currentPolicy = 0x20` (`NVAPI_COOLER_POLICY_DEFAULT`).
    - Manual %: `level[0].currentLevel = percent` (`0..100`), `level[0].currentPolicy = 1` (`NVAPI_COOLER_POLICY_MANUAL`).
- **Modern Ampere/RTX 3080 (`NDA_SetDefaultFanSpeed_3`, `NDA_SetFanSpeedPercent_2`, `NDA_GetZeroFrozr`, `NDA_GetFanRPM`, `NDA_GetFanPercent`, `NDA_GetFanPercent_2`)**:
  - Step 1: Call `0xfb85b01e` (`NvAPI_GPU_ClientFanCoolersGetInfo`, `0x1062c`). Check `(info[4] & 1) != 0`. Fan count is at `+0x08` (`bStack_650`); entries start at `+0x0c` with stride `0x30` (48 bytes), first `u32` is `coolerId`.
  - Step 2 (`NDA_GetZeroFrozr`): Call `0x814b209f` (`NvAPI_GPU_ClientFanCoolersGetControl`, `0x105ac`) with `+0x08 = 0`. Reads `*(uint*)(buf + 0x34 + param_2 * 0x2c)` (entry stride `0x2c` = 44 bytes) and returns `~flags & 1`.
  - Step 2 (`NDA_SetDefaultFanSpeed_3`): Zero `0x5ac` buffer, set `+0x00 = 0x105ac`, `+0x04 |= 1`, `+0x08 = info_fanCount` (`uStack_640`), and call `0xa58971a5` (`NvAPI_GPU_ClientFanCoolersSetControl`).
  - Step 2 (`NDA_SetFanSpeedPercent_2(gpu, cooler_idx, pct)`): Map `cooler_idx` `0..3` -> `coolerId` `1..4` (verify present in `GetInfo`). Zero `0x5ac` buffer, set `+0x00 = 0x105ac`, `+0x08 = 1` (1 entry), entry `+0x2c = coolerId`, `+0x30 = pct`, `+0x34 = (pct == 0) ? (flags & ~1) : (flags | 1)`, and call `0xa58971a5`.
  - Step 2 (`NDA_GetFanRPM` / `NDA_GetFanPercent`): Call `0x35aed5e8` (`NvAPI_GPU_ClientFanCoolersGetStatus`, `0x106a8`, `+0x04 = 0`). Entry stride is `0x34` (52 bytes): `+0x28` (`aiStack_cd0[idx*0xd]`) = current %, `+0x2c` (`aiStack_cd0[idx*0xd + 1]`) = current RPM.

---

## 3. NVAPI I2C Protocol for MSI RTX 3080 SUPRIM RGB

**Verified (observed in `NDA_SetI2C`, `NDA_GetI2C`, `thunk_FUN_180085ea0` at `0x1800196eb`/`0x180097b90`, `thunk_FUN_180089190`, `NDA_SetIlluminationParmColor` at `0x180098190`, `NDA_SetIlluminationParmColor_RGB` at `0x180098690`, and `LEDKeeper2\MSI_LED\Class_NDA.cs`):**

### 3.1 `NV_I2C_INFO_V3` (`0x30040`, `0x40` bytes)
Passed to `NvAPI_I2CWriteEx` (`0x283ac65a`) / `NvAPI_I2CReadEx` (`0x4d7b0709`) with 3rd argument `*pUnknown = 1`:

| Offset | Value | Meaning |
|---|---|---|
| `+0x00` | `0x30040` | `NV_I2C_INFO_VER3` |
| `+0x08` | `0x00` | `bIsDDCPort = 0` (`displayMask = 0`) |
| `+0x09` | `0x70` | `i2cDevAddress` (8-bit write address `0x70`, i.e. 7-bit `0x38`) |
| `+0x10` | `&reg` | `pbI2cRegAddress` (1-byte register pointer) |
| `+0x18` | `1` | `regSize = 1` |
| `+0x20` | `&data` | `pbData` (1-byte read/write buffer) |
| `+0x28` | `1` | `cbSize = 1` |
| `+0x2c` | `10` (RGB) / `0xffff` (`NDA_SetI2C`/`GetI2C`) | `i2cSpeed` (`10` = 10 kHz in RGB functions; `0xffff` = deprecated default) |
| `+0x30` | `6` | `portId = 6` |
| `+0x34` | `1` | `bIsPortIdSet = 1` |
| `+0x38` | `1` | Unknown flag = `1` |

### 3.2 Ready-Poll & Register Write Sequence (`NDA_SetIlluminationParmColor_RGB`)
1. **Ready Poll**: Call `NvAPI_I2CReadEx` (`0x4d7b0709`) on slave `0x70`, `portId = 6`, register `0x31` until the returned byte equals `0x01`. Sleep `50 ms` (`Sleep(0x32)`) between retries if the call fails or byte != `0x01`.
2. **Payload Registers (`0x20 .. 0x2a`) & Commit (`0xfa`)**:
   - `0x20` = `cmd` (effect/style ID, e.g. `0x15` = 21 Static, `0x18` = 24 Off/Black, `0x16` = 22 Music, `0x1d` = 29 sync/reset via `thunk_FUN_180089190`)
   - `0x21` = `led1` (zone/LED mask 1, e.g. `7`)
   - `0x22` = `led2` (zone/LED mask 2, e.g. `0`)
   - Remaining registers depend on `cmd`:
     - `cmd == 0x13` or `0x18`: `0x23 = 0xfa` (commit)
     - `cmd == 0x15` (Static) or `0x20`: `0x23 = r`, `0x24 = g`, `0x25 = b`, `0x26 = 0xfa` (commit). (`LEDKeeper2` scales 8-bit RGB via `val / 8 + 1` -> `1..32`).
     - `cmd == 0x1b`: `0x23 = time` (speed), `0x24 = bright`, `0x25 = r`, `0x26 = g`, `0x27 = b`, `0x28 = 0xfa`
     - `cmd == 0x1c`: `0x23 = ontime`, `0x24 = offtime`, `0x25 = bright`, `0x26 = r`, `0x27 = g`, `0x28 = b`, `0x29 = 0xfa`
     - Other `cmd`: `0x23 = ontime`, `0x24 = offtime`, `0x25 = time` (speed), `0x26 = darktime`, `0x27 = r`, `0x28 = g`, `0x29 = b`, `0x2a = 0xfa` *(Note: in `FUN_180098690`, `param_9` (`bright` in C#) is written to `0x26`, `r` to `0x27`, `g` to `0x28`, `b` to `0x29`, and `0xfa` to `0x2a`)*.
   - If `One == true`: `Sleep(20)` then write `0x20 = 0x1d`, `0x21 = led1`, `0x22 = led2`, `0x23 = 0xfa`.

---

## 4. Unknown / Needs Runtime Verification

- Exact NVAPI enum/field names for `0x60ded2ed` (`NDA_GetSensorsV2` `param_2[10..13]`) and `0xa4dfd3f2`/`0xedcf624e` (power topology).
- Complete mapping of all `cmd` (`0x13..0x20`) values to MSI Mystic Light effect names on RTX 3080 SUPRIM MCU (only `0x15` = Static, `0x16` = Music, `0x18` = Off/Black, `0x1d` = One/Sync were directly observed in `LEDKeeper2`).
- Whether `0x31` ready-poll has a timeout in hardware or can hang if MCU is busy (no loop bound in `FUN_180098690`).
- Whether `NDA_SetDefaultFanSpeed_3` works identically on RTX 3080 SUPRIM when Zero Frozr is toggled without `API_Engine`'s software fan curve loop.
