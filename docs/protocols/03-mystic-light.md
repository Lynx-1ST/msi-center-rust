# Mystic Light Protocol Specification

Target Hardware:
- **Motherboard**: `MSI MAG X670E TOMAHAWK WIFI (MS-7E12)` — USB HID `VID_0DB0&PID_0076`, serial `7E1224102103`
- **GPU**: `MSI GeForce RTX 3080 SUPRIM` (`SUBSYS_38971462`, `VEN_10DE&DEV_2206` or `DEV_2208`)
- **DRAM**: `2×16GB A-DATA XPG LANCER DDR5-6000` (`AX5U6000C3616G-SLABRWH`)

---

## 1. Motherboard (`0DB0:0076` / `MS-7E12`)

### 1.1 Device Discovery & Model Identification
**Verified (observed in binary):**
- `LEDKeeper2/MSI_LED/MSI_7B10Led.cs`:
  - `SupportList_CommonID` (`MSI_7B10Led.cs:3567-3575`) includes `MS_7E12 = 32274` (`0x7E12`).
  - `IsDeviceConnect(ushort pid)` (`MSI_7B10Led.cs:26-61`) and `Init(ushort pid)` (`MSI_7B10Led.cs:129-157`) open USB HID `VID = 3504` (`0x0DB0`), `PID = 118` (`0x0076`), `MI = 0`, `COL = 0`, `deviceNum = 1` via `HID_Basic.openMyDevice_Read(3504, 118, 0, 0, 1)`.
  - Model ID is read from the USB HID Serial Number string via `HID_Basic.GetSerialNumberString`: the first 4 hex characters (`SerialNumberString.Substring(0, 4)`) are parsed as `Convert.ToUInt16(..., 16)` (`0x7E12` from `7E1224102103`).
  - `RGBControlClass.DeviceUSB_Arrival_event` (`RGBControlClass.cs:369-389`) matches `VID_0DB0&PID_0076`, checks `Enum.IsDefined(typeof(MSI_7B10Led.SupportList_CommonID), (int)App.mbID)`, and calls `Init_MB_Adv_v1(App.mbID, true)`.
  - `MS_7E12` (`32274`) is also listed in `SupportList_JRGB_2` (`MSI_7B10Led.cs:3974`) and `SupportList_JARGB_V2` (`MSI_7B10Led.cs:4077`).
  - `FindDeviceData(ushort pid)` (`MSI_7B10Led.cs:2432-2489`) does not include `32274` (`0x7E12`) in its `hashSet`, so `DeviceData` remains `new LedDeviceData()`.

### 1.2 HID Transport (`MsiHid.dll`)
**Verified (observed in `MsiHid.dll` PE imports & `MSI_7B10Led.cs`):**
- `LEDKeeper2/MsiHid/HID_Basic.cs` P/Invokes `Lib\MsiHid.dll`:
  - `HID_Basic.SetFeature` -> `HidD_SetFeature` (185-byte Feature Report `0x52`, 242-byte Gen2 Feature Report `0x80 + TargetPort`, 761-byte iCUE Feature Report `0xA0 + TargetPort`).
  - `HID_Basic.GetFeature` -> `HidD_GetFeature` (185-byte Feature Report `0x52`, 242-byte Gen2 Feature Report `0x80 + TargetPort`).
  - `HID_Basic.WriteDeviceOutput` -> `WriteFile` (64-byte Output Report `0x01` for `Set_LEDGlobal`, `Set_Buzzer`, `Gen2Control.Detect`, `Gen2Control.Enable_Gen2`).
  - `HID_Basic.ReadDeviceInput` -> `ReadFile` (64-byte Input Report `0x01` for `Get_LEDGlobal`, `Gen2Control.Detect`, `Gen2Control.Enable_Gen2`).
- `HID_Basic.SetFeature` (`HidD_SetFeature`) is used for all zone style/color/sync/save-to-flash updates (`MSI_7B10Led.Set_AllBoard`, line 1374), NOT `WriteFile`. `WriteFile` (`WriteDeviceOutput`) is used for 64-byte command packets (`Set_LEDGlobal`, `Gen2Control`).

### 1.3 185-Byte Feature Report (`0x52`) — Byte-by-Byte Map
**Verified (observed in `MSI_7B10Led.cs`):**
- **Report ID**: `0x52` (decimal `82`) at byte `0` (`MSI_7B10Led.cs:1367, 1417, 3419`).
- **Packet Length**: `185` bytes (`MaxDataLength = 185`, `MSI_7B10Led.cs:3390`).

#### Zone Offsets (`Enum_LEDArea`, `MSI_7B10Led.cs:4202-4258`)
Each standard zone occupies a 10-byte block starting at `base = (byte)LEDArea` (with 11 bytes for `JRAINBOW1`, `JRAINBOW2`, `JCORSAIR`):

| Byte Offset | Zone (`Enum_LEDArea`) | Notes |
|---|---|---|
| `0` | Report ID | Fixed `0x52` (82) |
| `1..10` | `JRGB1` (`1`) | 12V 4-pin RGB header 1 |
| `11..20` | `JPIPE1` (`11`) | `[20]` = `CycleNum` (area 3) |
| `21..30` | `JPIPE2` (`21`) | `[30]` = `CycleNum` (area 4) |
| `31..41` | `JRAINBOW1` (`31`) | 5V ARGB header 1; `[40]=0`, `[41]` = `CycleNum` / LED count (`<=200`, default `100` in Gen1) |
| `42..52` | `JRAINBOW2` (`42`) | 5V ARGB header 2; `[51]=0`, `[52]` = `CycleNum` / LED count (`<=200`, default `100` in Gen1) |
| `53..63` | `JCORSAIR` (`53`) | `[61]` bits `0`: `StripeOrFan`, bits `1..3`: `FanType`, bit `7`: `ColorSelection`; `[62]` bits `2..7`: `CorsairDeviceQuantity << 2` (`<=63`); `[63]` = `CycleNum` (area 2) |
| `64..73` | `JCORSAIR_OuterLL120` (`64`) / `OnBoardLED6_MixEffect` (`64`) | `[72]` bit `0` = `LL120OuterIndividual` |
| `74..83` | `OnboardLED` (`74`) | `[78]` bit `7` = `CombineJRGB`; `[82]` & `[83]` = Board Sync flags (see below) |
| `84..93` | `OnBoardLED1` (`84`) / `JPIPE3` (`84`) | 10-byte zone block |
| `94..103` | `OnBoardLED2` (`94`) | 10-byte zone block |
| `104..113` | `OnBoardLED3` (`104`) | 10-byte zone block |
| `114..123` | `OnBoardLED4` (`114`) | 10-byte zone block |
| `124..133` | `OnBoardLED5` (`124`) / `JAF1` (`124`) | `[132]` bits `5..6` (`(n & 3) << 5`) and `[133]` bits `2..7` (`n & 0xFC`) = JAF CycleNum |
| `134..143` | `OnBoardLED6` (`134`) / `JRGB2_MixEffect` (`134`) | 10-byte zone block |
| `144..153` | `OnBoardLED7` (`144`) / `MixEffect1` (`144`) | `[153]` = `MixEffect Time1` |
| `154..163` | `OnBoardLED8` (`154`) / `MixEffect2` (`154`) | `[163]` = `MixEffect Time2` |
| `164..173` | `OnBoardLED9` (`164`) / `MixEffect3` (`164`) | `[173]` = `MixEffect Time3` |
| `174..183` | `OnBoardLED10` (`174`) / `JRGB2` (`174`) / `MixEffect4` (`174`) | `[183]` = `MixEffect Time4` |
| `184` | `SaveToFlash` | `0` = apply in RAM only; `1` = save to MCU flash (`Set_SendLedSetting`, line 1233) |

*Note*: `Get_CurrentLedSetting()` (`MSI_7B10Led.cs:1308`) subtracts `4` from `FeatureData[62]` after reading.

#### Per-Zone 10-Byte Block Encoding (`Set_StyleSetting` & `Set_ColorSetting`, `MSI_7B10Led.cs:1143-1230`)
For any zone at `base = LEDArea`:
- `base + 0`: `LightingMode` (`0..40`, clamped to `0` if `>= 41`).
- `base + 1`: `Color1_R` (`0..255`).
- `base + 2`: `Color1_G` (`0..255`).
- `base + 3`: `Color1_B` (`0..255`).
- `base + 4`: `(FeatureData[base + 4] & 0x80) | ((Brightness & 0x1F) << 2) | (Speed & 0x03)`
  - `Speed` (`bits 1..0`): `0 = Low`, `1 = Medium`, `2 = High` (`Enum_Speed`, clamped `<= 2`).
  - `Brightness` (`bits 6..2`): `0 = Off`, `1 = Level_10` ... `10 = Level_100` (`Enum_Brightness`, clamped `<= 10`).
- `base + 5`: `Color2_R` (`0..255`).
- `base + 6`: `Color2_G` (`0..255`).
- `base + 7`: `Color2_B` (`0..255`).
- `base + 8`: Bit `7` (`0x80`) = `ColorSelection` (`0 = RainbowColor`, `1 = UserDefined`, `Enum_ColorSelection`).
  - *Warning*: For `JRGB1` (`1+8=9`), `JPIPE1` (`11+8=19`), `JPIPE2` (`21+8=29`), `JRAINBOW1` (`31+8=39`), `JRAINBOW2` (`42+8=50`), `JCORSAIR` (`53+8=61`), `OnboardLED` (`74+8=82`) — note that `74+8=82` overlaps the `BoardSync` byte `[82]`! (`Set_BoardSyncSetting` writes `[82]` bits `0..5`, while `Set_StyleSetting(74, ...)` writes `[82]` bit `7`).
- `base + 9`: Unused/reserved (`0x00` or `CycleNum` for `11`, `21`, `31`, `42`, `53`).

#### Board Sync Bitfields (`Set_BoardSyncSetting`, `MSI_7B10Led.cs:1096-1140`)
- `FeatureData[78]` bit `7`: `CombineJRGB`
- `FeatureData[82]` bit `0`: `OnboardSync`
- `FeatureData[82]` bit `1`: `CombineJRAINBOW1`
- `FeatureData[82]` bit `2`: `CombineJRAINBOW2`
- `FeatureData[82]` bit `3`: `CombineJCORSAIR`
- `FeatureData[82]` bit `4`: `CombineJPIPE1`
- `FeatureData[82]` bit `5`: `CombineJPIPE2`
- `FeatureData[83]` bit `2`: `CombineJPIPE3`
- `FeatureData[83]` bit `6`: `CombineJAF1`

#### Lighting Mode Enum (`Enum_LightingMode`, `MSI_7B10Led.cs:4291-4377`)
| Value | Name | Value | Name |
|---|---|---|---|
| `0` | `Disable` (Off) | `21` | `ColorPulse` |
| `1` | `NoAnimation` (Steady) | `22` | `ColorShift` |
| `2` | `Breathing` | `23` | `ColorWave` |
| `3` | `Flashing` | `24` | `Marquee` |
| `4` | `DoubleFlashing` | `25` | `Rainbow` |
| `5` | `Lighting` | `26` | `RainbowWave` |
| `6` | `MSIMarquee` | `27` | `Visor` |
| `7` | `Meteor` | `28` | `JRainbow` |
| `8` | `WaterDrop` | `29` | `RainbowFlahing` |
| `9` | `MSIRainbow` | `30` | `RainbowDoubleFlashing` |
| `10` | `POP` | `31` | `Random` |
| `11` | `RAP` | `32` | `FANControl` |
| `12` | `JAZZ` | `33` | `Disable2` |
| `13` | `Play` | `34` | `ColorRingFlashing` |
| `14` | `Movie` | `35` | `ColorRingDoubleFlashing` |
| `15` | `ColorRing` | `36` | `Stack` |
| `16` | `Planetary` | `37` | `CorsairiQUE` (software/per-LED sync mode) |
| `17` | `DoubleMeteor` | `38` | `Fire` |
| `18` | `Energy` | `39` | `Lava` |
| `19` | `Blink` | `40` | `MixEffect` |
| `20` | `Clock` | `41` | `End` |

### 1.4 64-Byte Global On/Off & JARGB Gen2 Commands
**Verified (observed in `MSI_7B10Led.cs:718-780, 4877-5001`):**
- **Global LED Switch (`Set_LEDGlobal(bool OnOff)`)**:
  - Output Report (64 bytes via `WriteFile`): `[0] = 0x01`, `[1] = 0xBB` (187), `[6] = OnOff ? 1 : 0`.
  - Input Report read back (64 bytes via `ReadFile`).
- **Get Global LED Switch (`Get_LEDGlobal(ref bool OnOff)`)**:
  - Output Report (64 bytes, padded with `0xCC`): `[0] = 0x01`, `[1] = 0xBA` (186).
  - Input Report `[11] == 1` -> `OnOff = true`.
- **JARGB_V2 (Gen2) Control** (`MS_7E12` is in `SupportList_JARGB_V2`):
  - `Gen2Control.Detect` (`TargetPort` `0..2`): Output Report `[0]=0x01, [1]=0x82 (130), [6]=TargetPort`; Input Report `[0]=0x01, [1]=0x5A (90), [6]=TargetPort, [7]=Gen2Strip_Num, [8]=ErrorCode`; then `HidD_GetFeature` 242 bytes with Report ID `0x80 + TargetPort`.
  - `Gen2Control.Enable_Gen2(TargetPort, Enable)`: Output Report `[0]=0x01, [1]=0x84 (132), [6]=TargetPort, [7]=Enable ? 1 : 0`.
  - `Gen2Control.Apply(TargetPort, Settings, SaveFlash)`: `HidD_SetFeature` 242 bytes, `[0] = 0x80 + TargetPort`, 16 bytes per strip at `[1 + 16*j .. 16 + 16*j]`, `[241] = SaveFlash ? 1 : 0`.

**Unknown / Needs runtime verification:**
- Exact physical zone subset active on `MS-7E12` (which `OnBoardLED1..10` / `JRGB1` / `JRGB2` / `JRAINBOW1..2` headers exist in `MS-7E12`'s `Mystic Light Support List Data.dat` entry, as `SyncData.dll` did not contain `7E12` in plaintext).

---

## 2. GPU (`SUBSYS_38971462` — MSI GeForce RTX 3080 SUPRIM)

### 2.1 GPU Identification (`Class_Fun_VGA.cs` & `Support.cfg`)
**Verified (observed in `Class_Fun_VGA.cs:13-173` & `Support.cfg:140, 156`):**
- `Class_Fun_VGA.GetWMI()` queries WMI `root\CIMV2` (`SELECT * FROM Win32_VideoController`), reads `PNPDeviceID`, and parses `VEN_`, `DEV_`, and `SUBSYS_` (`SSID` + `SVID`).
- `Compare_Support_VGA` matches `VID|DID|SSID|SVID` against `Support.cfg`:
  - Line 140: `10DE|2206|3897|1462|GTX series|13|0|-12|X|3|59|26|60|26|95|100|0|1|0|0|0|0|1`
  - Line 156: `10DE|2208|3897|1462|GTX series|13|0|-12|X|3|59|26|60|26|95|100|0|1|0|0|0|0|1`
  - Field `[17] == 1` enables RGB LED control (`bControlLED = true`, `iControlColorLED = 1`).
- `SyncData.dll` (`#US` device database) maps `10DE220638971462` (and `10DE221638971462`, `10DE220A38971462`) as:
  `V01|10DE220638971462|10DE220638971462|RTX TRIO,71,4D,13434B6061451D44414F63646562151B1C1E01,1,FF0000,3+2,5+4,+134B43614501;+134B43614501`
  (Chipset `0x4D` = `77`, default color `FF0000`, speed `3+2`, brightness `5+4`, style list `13,43,4B,60,61,45,1D,44,41,4F,63,64,65,62,15,1B,1C,1E,01`).

### 2.2 `NDA_SetIlluminationParmColor_RGB` vs `NDA_SetI2C` (`NDA.dll`)
**Verified (observed in `Class_NDA.cs`, `SyncStyleControl.cs`, `CRazer_SyncHandle.cs`, `CControl.cs`):**
- `NDA_SetIlluminationParmColor_RGB(iAdapterIndex, cmd, led1, led2, ontime, offtime, time, darktime, bright, r, g, b, One)` is ONLY used for `EnumChipest.ENE2` (legacy Pascal/Turing cards) with `r/8+1, g/8+1, b/8+1` (e.g., `SyncStyleControl.cs:2138-2142`).
- Modern MSI Ampere/Ada/Blackwell cards (`EnumChipest.ITE9` / `EnumChipest.ITE10`, i.e., `NV4000` / `NV5000` controller) bypass `NDA_SetIlluminationParmColor_RGB` and use **`NDA_SetI2C` / `NDA_SetI2C_Block`** directly at:
  - **I2C 8-bit Device Address (`DAddress`)**: `208` (`0xD0`, 7-bit `0x68`).
  - **Adapter Index**: `((List<int>)CLEDParser.List_PartItem[num].ExtendParameter1)[1]`.
  - **Color byte order in `NDA_SetI2C_Block`**: `[B, G, R]` (3 bytes, BGR order!).

### 2.3 `NV5000_Preview` (`EnumChipest.ITE10`) I2C Register Map (`CControl.cs:67273-67975`)
**Verified (observed in `CControl.cs:67273-67975`):**
Before applying an effect, `NV5000_Preview` writes `Set_I2C(adapter, 0xD0, 0x06, 0x01)`.

- **Register `0x22` (34) — Style / Mode**:
  - `1`: `Off`
  - `2`: `Flashing`
  - `3`: `Doubleflashing`
  - `4`: `Breath`
  - `5`: `Patrolling`
  - `6`: `Streaming`
  - `7`: `ColorCycle`
  - `8`: `Wave`
  - `9`: `Flowing` (User color) / `10`: `Flowing` (`RGBMode = true`)
  - `11`: `Rhythm` (User color) / `12`: `Rhythm` (`RGBMode = true`)
  - `13`: `Stack` (User color) / `14`: `Stack` (`RGBMode = true`)
  - `15`: `Whirling` (User color) / `16`: `Whirling` (`RGBMode = true`)
  - `17`: `Twisting` (User color) / `18`: `Twisting` (`RGBMode = true`)
  - `19`: `Steady` / `NoAnimation`
  - `20`: `FadeIn`
  - `21`: `Lightning`
  - `22`: `Meteor` (User color) / `23`: `Meteor` (`RGBMode = true`)
  - `24`: `Marquee` (User color) / `25`: `Marquee` (`RGBMode = true`)
  - `28`: `Default` (Rainbow Wave when `NV5000_FW != 145`; `29`/`30` when `FW == 145`)
  - `33`: `Arrow`
- **Register `0x27` (39), `0x28` (40), `0x29` (41) — Color 1/2/3 (`NDA_SetI2C_Block`, 3 bytes `[B, G, R]`)**:
  - Single-color modes write `[B, G, R]` to reg `0x27` (39).
  - Multi-color modes (`Breath`, `FadeIn`, `Arrow`) write Color 0 to `0x27` (39) and Color 1 to `0x28` (40).
  - `Wave` / `ColorCycle` write 3 colors across `0x27`, `0x28`, `0x29`.
- **Register `0x36` (54) — Brightness**:
  - If `Brightness` in `1..5`: `Brightness * 20` (`20, 40, 60, 80, 100`), else `100`.
- **Register `0x38` (56) — Speed**:
  - If `Speed` in `2..3`: `4 - Speed` (`2` or `1`), else `4`.
- **Register `0x46` (70) — Color Mode / Direction**:
  - `0` = Rainbow / RGBMode (or Direction 0), `1` = User Color (or Direction 1), `2`/`3` = Direction variants depending on `NV5000_FW` (`193`/`209`).
- **Register `0x3F` (63) — Save/Commit** (`Class_ML_Control.cs:756, 768`): `Set_I2C(adapter, 0xD0, 63, 0)`.

**Unknown / Needs runtime verification:**
- Exact `EnumChipest` (`ITE9` vs `ITE10`) and `NV5000_FW` byte reported by `NDA_ITE_GetFWVerInfo` on the live `10DE:2206/2208 SUBSYS_38971462` GPU (both use `DAddress = 0xD0` and `NDA_SetI2C_Block` at reg `0x27`..`0x29`, `0x36`, `0x38`, `0x22`).

---

## 3. DRAM (`2×16GB A-DATA XPG LANCER DDR5-6000`)

### 3.1 Detection & SPD/SMBus Scan
**Verified (observed in `App.xaml.cs`, `GSkill_TirdentZ.cs`, and `MBAPI_x86.dll:GSKDDR_Initial` `0x1001f2a0`):**
- `LEDKeeper2` (`App.xaml.cs:2925-3195`) and `MysticLight_AllDevice` (`GSkill_TirdentZ.cs:18-57`) scan SMBus SPD addresses `160..166` (`0xA0, 0xA2, 0xA4, 0xA6` 8-bit; `0x50..0x53` 7-bit) via `MB.GetDRAMInfo3`.
- Manufacturer string matching `"A-DATA"` sets `App.bGSKILLDRAM = true`.
- `MB.Check_IsDDR5()` (`0x10020cd0`) confirms DDR5, registering the device as `"DRAM MSI"` with registry `LED\App.DRAM_Support = "ENE_DRAM_DDR5"`.
- `MB.GSKDDR_Initial()` (`MBAPI_x86.dll` `0x1001f2a0`) scans all 8 DIMM slots (`uVar4 = 0..7`):
  - Reads SPD byte 0 at 8-bit address `0xA0 + 2*uVar4` (`0xA0..0xAE`, 7-bit `0x50..0x57`).
  - For DDR5, verifies SPD byte `0 == 0x12` (18).
  - Probes the ENE RGB controller at 8-bit address `0xE0 + 2*uVar4` (`0xE0..0xEE`, 7-bit `0x70..0x77`) by writing `0x00` and reading a 16-bit word, checking for chip ID `0x0268` or `0x0053` (`DAT_1023f600[slot] = 1`).
  - Reads 5 identification bytes from `0xE0 + 2*slot` (`CtmID`, `ChipID`, `LedID`, `PrjID`, `FtID`), exposed to `LEDKeeper2` via `MB.GetAURAInfo(...)` (`0x10020ce0`).

### 3.2 SMBus Mutexes
**Verified (observed in `MBAPI_x86.dll`, `SMBus_Engine.dll`, `RGBControlClass.cs`):**
- **SMBus hardware mutex**: `Global\Access_SMBUS.HTP.Method` (opened with `OpenMutexA(0x1f0001, 0, "Global\\Access_SMBUS.HTP.Method")` and `WaitForSingleObject(..., 1000)` inside `MBAPI_x86.dll!GSKDDR_Initial`, and also used in `SMBus_Engine.dll` and `LEDKeeper2` `App.IntPtr_MCU`).
- **Renesas SMBus mutex**: `Global\Access_SMBUS.Renesas.HTP.Method` (in `MBAPI_x86.dll`) / `Global\Access_SMBUS.HTP.Renesas.Method` (in `SMBus_Engine.dll`).
- **Application-level DRAM mutex**: `Global\Access_RGB_DRAM` (`RGBControlClass.cs:26`).

### 3.3 ENE DDR5 SMBus Protocol (`GSKDDR_MSI_Style` `0x10020d80` & `GSKDDR_Change` `0x100240e0`)
**Verified (observed in `CControl.cs`, `GSkill_TirdentZ.cs`, and Ghidra decompilation of `MBAPI_x86.dll`):**
- `LEDKeeper2` drives `"DRAM MSI"` (`ENE_DRAM_DDR5`) via `MB.GSKDDR_Change(iStyle, r, g, b, iInterval)` (`0x100240e0`) and `MB.GSKDDR_MSI_Style(iStyle, r1, g1, b1, r2, g2, b2, volume)` (`0x10020d80`):
  - `GSKDDR_Change(1, r, g, b, 0)` = Static (and Off with `0, 0, 0`).
  - `GSKDDR_Change(7, 0, 0, 0, 0)` = Rainbow (`GSKDDR_ONOFF(21)` called before `7` in `CControl.cs:65653`).
  - `GSKDDR_MSI_Style(2, r, g, b, r, g, b, 30)` = Breathing (DDR5).
  - `GSKDDR_MSI_Style(3, r, g, b, r, g, b, 30)` = Flashing (DDR5).
  - `GSKDDR_MSI_Style(17/18, ...)` = ColorSwitch (`CControl.cs:57457, 57479`).
  - `GSKDDR_MSI_Style(15/16, ...)` + `GSKDDR_MSI_Style(21, ..., volume)` = MusicMovie (`CControl.cs:64241-64247`).
- **Low-level SMBus sequence in `GSKDDR_MSI_Style` (`0x10020d80`)**:
  - Acquires `Global\Access_SMBUS.HTP.Method` (`WaitForSingleObject(..., 1000)`).
  - Targets each detected ENE DDR5 DIMM at 8-bit SMBus address `0xE0 + 2*slot` (7-bit `0x70..0x77`).
  - Uses the SMBus vtable (`DAT_1023f54c`): `+0x4c` (set register/command `0`), `+0x3c` (write byte), `+0x54` (write 3-byte RGB block), `+0x38` (read byte), `+0x48` (read word).
  - For styles other than `0` (Sync) and `0x15` (`21`, Music volume):
    1. Writes `0x00` (prepare/reset), then `param_1` (style ID), then `0x00`.
    2. Writes 3 pairs of 3-byte `[R, G, B]` blocks (`Color1` then `Color2`), plus a 4th pair if `LedID == 0x20` (`' '`).
    3. Writes `0x01` to commit/apply across all active DIMM slots, then releases mutex.
  - For `param_1 == 0x15` (`21`): writes `param_8` (music volume) to each active DIMM slot.
- **Low-level SMBus sequence in `GSKDDR_Change` (`0x100240e0`)**:
  - Uses 16-bit ENE indirect registers (`0x8010`, `0x8013`, `0x8016`, `0x8019`, `0x801C` for Aura/DDR4; `0xF380`/`0xF3E0`/`0xF480`/`0xF4E0` for DDR5).

**Unknown / Needs runtime verification:**
- Exact `LedID`/`ChipID`/`PrjID` values returned by `GetAURAInfo` on the live `A-DATA XPG LANCER DDR5-6000` (`AX5U6000C3616G-SLABRWH`) DIMMs (determines 3-LED vs 4-LED `0x20` block count and `0xF380`/`0xF480` branch).

---

## 4. Master Toggle, Profile 1..3 Storage, and Sync All

**Verified (observed in `App.xaml.cs`, `ProfileFunction.cs`, `CAllSync_Handler.cs`, `Class_ML_Control.cs`):**
- **Master Toggle On/Off**:
  - For MB (`NUC126_7B10`), `App.xaml.cs:14088, 14166` calls `App.Device_7B10.Set_LEDGlobal(true/false)` (64-byte Output Report `0x01`, cmd `0xBB`).
  - For GPU/DRAM/other devices, `CControl` stops sync/effect threads and sets `Off` (`Style = 1` on GPU `0xD0:0x22`, `GSKDDR_Change(1, 0, 0, 0, 0)` on DRAM).
- **Profile 1..3 Storage**:
  - Active profile index (`1..3`) is stored in `ProfileInfo.cfg` (`[CurrentProfileIndex] Index=1..3`) and registry `HKLM\...\LED\ML_DATA_CurrentProfileIndex`.
  - Profile data is serialized as JSON (`ProfileClass` containing `ProfileData[0..2]` for Profiles 1..3 and 8 `FavoriteColor` entries) to `<SystemDrive>\MSI\MSI Center\Mystic Light\Profile\Profile_v2.txt` (`ProfileFunction.cs:80-85, 1601-1604`).
- **Sync All Behavior**:
  - Managed by `CAllSync_Handler` (`ML3.cfg`, registry `LED\AllSyncChan`, and `LED_bAllSync`).
  - `SyncStyleControl.SetDeviceRGB` / `CAllSync_Handler.SetAllSync()` drives all participating devices in a software sync loop (160ms/320ms/120ms intervals):
    - MB `7B10` (`SyncStyleControl.cs:2457-2462`): calls `NUC126_7B10_Set_LED_Data` for areas `31`, `42`, `53`, `124`, `74` (with `bAllBoard = true` on `74`) and commits via `Set_SendLedSetting(false)` (RAM only, `byte[184] = 0`).
    - GPU `ITE10` (`SyncStyleControl.cs:2386-2402`): writes `[B, G, R]` to `0xD0` reg `0x27` (39), brightness `100` to reg `0x36` (54), mode `19` (Steady) to reg `0x22` (34).
    - DRAM (`DRAM MSI`): updates static/color state under `App.locker_ene_dram`.
