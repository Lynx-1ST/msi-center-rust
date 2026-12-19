# MSI Center — System Diagnosis & SSD Doctor Protocol Specification

> **Scope**: Reverse-engineered specification for MSI Center's **System Diagnosis** module (`System Checker`, `Clean Up Disk`, `Free Up Memory`, and `SSD Doctor` / NVMe SMART + PCIe telemetry) for the Rust rewrite on Windows.
> **Target Hardware**:
> - `HFS512GEJ9X125N` (SK Hynix 512 GB NVMe PCIe 4.0 x4)
> - `KXG70ZNV1T02 NVME KIOXIA 1024GB` (Kioxia 1 TB NVMe PCIe 4.0 x4)

---

## 1. Analyzed Artifacts (Verified)

| Artifact | Path | Architecture / Runtime | Role |
| :--- | :--- | :--- | :--- |
| `API_System Diagnosis.dll` | `C:\Program Files (x86)\MSI\MSI Center\System Diagnosis\API_System Diagnosis.dll` (decompiled in `d:\Test\.re_work\sys_diag\`) | .NET Framework (managed) | Plugin backend (`IPlugin_SDK`), System Checker PerfCounters, `FreeMemory()`, P/Invoke wrapper for `API_SSD Doctor.dll` |
| `UC_System Diagnosis.dll` | `C:\Program Files\WindowsApps\9426MICRO-STARINTERNATION.MSICenter_2.0.77.0_x64__kzh8wxbdkxb8p\DCv2\UC_System Diagnosis.dll` (SHA-256: `7ace5a462138a4dfdb98cfd6f7eb158124e382d354cf3b2c347eadba5fe2bed8`) | .NET Framework 4.8 (`AnyCPU`) | WPF UI frontend, `Clean Up Disk`, SSD UI formatting & health thresholds |
| `API_SSD Doctor.dll` | `C:\Program Files (x86)\MSI\MSI Center\System Diagnosis\X64\API_SSD Doctor.dll` (SHA-256: `80b1514e6a02d2eec1214c986ae67eeb6e9bdd6e0979687a155e325c54523cb4`) | Native PE32 **x86 (32-bit)**, ImageBase `0x10000000` (despite `\X64\` folder) | Embedded CrystalDiskInfo `CAtaSmart` engine + WMI/SetupAPI PCIe link & volume space queries |
| `API_Engine.dll` | `d:\Test\.re_work\api_engine\API_Engine\C_Common_Engine.cs` | .NET Framework (managed) | Shares identical `EmptyWorkingSet` `FreeMemory()` implementation |

---

## 2. System Checker (`Disk %` and `Memory %`)

**Verified in `API_System_Diagnosis.D_R` (`d:\Test\.re_work\sys_diag\API_System Diagnosis\API_System_Diagnosis\D_R.cs`) and `UC_SystemDiagnosis.xaml.cs`:**

1. **Initialization (`CMD_GetPerformance_Init = { 0x00, 0x06 }`)**:
   - `C_Feedback.DataResponse` (`C_Feedback.cs:214-220`) gets the system drive root letter (e.g. `C:`) via `Path.GetPathRoot(Environment.SystemDirectory).Remove(2)`.
   - `D_R.Get_Disk_Driver("C:")` (`D_R.cs:12-29`) queries WMI:
     ```sql
     SELECT Name FROM Win32_PerfFormattedData_PerfDisk_PhysicalDisk
     ```
     and returns the first `Name` containing `"C:"` (e.g., `"0 C:"`).
   - `D_R.RAM_Init()` (`D_R.cs:32-45`) queries WMI:
     ```sql
     SELECT TotalPhysicalMemory FROM Win32_ComputerSystem
     ```
     and computes:
     $$\text{RAM\_total\_KB} = \frac{\text{TotalPhysicalMemory (bytes)}}{1024.0}$$
   - `D_R.PerfCT_Start(instanceName)` (`D_R.cs:48-53`) opens two Windows Performance Counters:
     - `PerformanceCounter("PhysicalDisk", "% Idle Time", instanceName)`
     - `PerformanceCounter("Memory", "Available KBytes")`

2. **Polling (`CMD_GetPerformance_Data = { 0x00, 0x07 }`, polled every 1000 ms by UI)**:
   - `D_R.Get_Data()` (`D_R.cs:56-112`):
     $$\text{Disk \%} = \text{round}\Big(\min\big(100,\ \max(0,\ 100 - \text{PhysicalDisk(\% Idle Time).NextValue()})\big),\ 0\Big)$$
     $$\text{RAM\_free\_KB} = \text{round}\big(\text{Memory(Available KBytes).NextValue()},\ 0\big)$$
     $$\text{Memory \%} = \text{round}\left(\frac{\text{RAM\_total\_KB} - \text{RAM\_free\_KB}}{\text{RAM\_total\_KB}} \times 100.0,\ 0\right)$$
   - Returns UTF-8 string: `"Disk Usage:<disk_usage>|RAM Usage:<RAM_usage>"`.

---

## 3. Clean Up Disk

**Verified in `UC_SystemDiagnosis.xaml.cs:1214-1240` (`Btn_Clean_Disk_Click`):**

- `API_System Diagnosis.dll` does **not** implement disk cleanup.
- Clicking **Clean Up Disk** in the UI directly launches the built-in Windows Disk Cleanup utility with **no arguments**:
  ```text
  c:\windows\SYSTEM32\cleanmgr.exe
  ```
  via `Process.Start(new ProcessStartInfo { FileName = "c:\\windows\\SYSTEM32\\cleanmgr.exe" })`.
- No custom temp paths, browser caches, prefetch directories, or Recycle Bin APIs are touched by MSI Center itself.

---

## 4. Free Up Memory

**Verified in `API_System_Diagnosis.C_Feedback.FreeMemory()` (`C_Feedback.cs:698-731`) and `Define_Dll.cs:92-93`:**

- Triggered by `CMD_FreeUpMemory = { 0x00, 0x22 }` (or `CMD_CommonEngine_FreeMemory = { 0x05, 0x03, 0x01, 0x08, 0x03, 0x00, 0x00, 0x01 }` in `API_Engine`).
- Exact sequence:
  1. Forces .NET GC: `GC.Collect(); GC.WaitForFullGCComplete();`
  2. Enumerates all running processes via `Process.GetProcesses()`:
     - Sums `process.WorkingSet64` into `before_bytes`.
     - Calls `psapi.dll!EmptyWorkingSet(process.Handle)` (`[DllImport("psapi.dll")]`).
     - Silently catches and ignores access-denied exceptions on protected/system processes.
  3. Enumerates `Process.GetProcesses()` a second time and sums `process2.WorkingSet64` into `after_bytes`.
  4. Computes freed memory in decimal MB:
     $$\text{freed\_MB} = \max\left(0.0,\ \frac{\text{before\_bytes} - \text{after\_bytes}}{1000.0 \times 1000.0}\right)$$
  5. Returns `freed_MB.ToString()` as UTF-8; UI displays `"Free up:<freed_MB:0> MB"` for 2 seconds.
- **Not used**: `NtSetSystemInformation` (standby/modified page list purge), `SeProfileSingleProcessPrivilege`, and `SeIncreaseQuotaPrivilege` are **not** called or adjusted by either `API_System Diagnosis.dll` or `API_Engine.dll`.

---

## 5. SSD Doctor (`API_SSD Doctor.dll`) — NVMe & Storage Telemetry

`API_System Diagnosis.dll` calls `API_SSD Doctor.dll` (`InitDLL` -> `FUN_10003e80` -> `CAtaSmart::Init` at `0x1000f380`, `GetDiskInfo` at `0x1001cc60`, `AddDiskNVMe` at `0x100190a0`), then formats the semicolon-delimited response in `C_Feedback.Get_SSD_Status()` (`C_Feedback.cs:483-587`):
```text
DiskCount={0};Model={1};IsSSD={2};Temperature={3};LifeCycle={4};TotalDiskSize={5};FreeDiskSize={6};PowerOnHours={7};SizeUsage={8};UseSize={9};FreeSizePercent={10};SerialNumber={11};FirmwareRev={12};TransferMode={13};MaxTransferMode={14};
```

### 5.1. NVMe Identify Controller (`Model`, `FirmwareRev`, `SerialNumber`)

**Verified in `DoIdentifyDeviceNVMeStorageQuery` (`0x100227f0`) and `AddDiskNVMe` (`0x100190a0`, `CMD_TYPE_NVME_STORAGE_QUERY = 0x11`):**

1. Opens physical drive handle:
   - Path: `\\.\PhysicalDrive%d`
   - `CreateFileW(path, GENERIC_READ | GENERIC_WRITE /*0xC0000000*/, FILE_SHARE_READ | FILE_SHARE_WRITE /*3*/, NULL, OPEN_EXISTING /*3*/, FILE_ATTRIBUTE_NORMAL /*0x80*/, NULL)`
2. Sends `DeviceIoControl` with:
   - **IOCTL**: `0x2D1400` (`IOCTL_STORAGE_QUERY_PROPERTY`)
   - **Buffer size**: `0x1030` bytes (48-byte header + 4096-byte data payload)
   - **Request header fields** (`STORAGE_PROPERTY_QUERY` + `STORAGE_PROTOCOL_SPECIFIC_DATA`):
     - `PropertyId = 0x31` (`49` = `StorageAdapterProtocolSpecificProperty`)
     - `QueryType = 0` (`PropertyStandardQuery`)
     - `ProtocolType = 3` (`ProtocolTypeNvme`)
     - `DataType = 1` (`NVMeDataTypeIdentify`)
     - `ProtocolDataRequestValue = 1` (Identify Controller, CNS `0x01`)
     - `ProtocolDataRequestSubValue = 0`
     - `ProtocolDataOffset = 0x28` (`40`)
     - `ProtocolDataLength = 0x1000` (`4096`)
3. Copies 512 bytes (`0x80` DWORDs) from offset `0x30` (`local_1024`) and parses standard NVMe Identify Controller ASCII fields (trimmed):
   - **Serial Number**: bytes `4..23` (20 bytes, `local_adc`)
   - **Model**: bytes `24..63` (40 bytes, `uStack_ac8`)
   - **Firmware Revision**: bytes `64..71` (8 bytes, `local_aa0`)

### 5.2. NVMe Temperature (°C) & SMART LifeCycle %

**Verified in `GetSmartAttributeNVMeStorageQuery` (`0x100229e0`) and `AddDiskNVMe` (`0x100190a0:737-795`):**

1. Opens `\\.\PhysicalDrive%d` with `CreateFileW` (`0xC0000000`, `3`, `OPEN_EXISTING`, `0x80`).
2. Sends `DeviceIoControl` with:
   - **IOCTL**: `0x2D1400` (`IOCTL_STORAGE_QUERY_PROPERTY`)
   - **Buffer size**: `0x1030` bytes
   - **Request header fields**:
     - `PropertyId = 0x31` (`49` = `StorageAdapterProtocolSpecificProperty`)
     - `QueryType = 0` (`PropertyStandardQuery`)
     - `ProtocolType = 3` (`ProtocolTypeNvme`)
     - `DataType = 2` (`NVMeDataTypeLogPage`)
     - `ProtocolDataRequestValue = 2` (Log Page ID `0x02` = SMART / Health Information)
     - `ProtocolDataRequestSubValue = 0` (if `DeviceIoControl` fails, retries with `0xFFFFFFFF` = `NVME_NAMESPACE_ALL`)
     - `ProtocolDataOffset = 0x28` (`40`)
     - `ProtocolDataLength = 0x1000` (`4096`)
3. Parses the 512-byte NVMe SMART / Health Information Log (`local_8e0`):
   - **Temperature (°C)** (`local_12c`): reads `uint16` Composite Temperature (Kelvin) at log offset `1..2` (`local_8df`):
     $$\text{Temp\_C} = \begin{cases} \text{CompositeTemp\_K} - 273 & \text{if } \text{CompositeTemp\_K} \neq 0 \\ -1000 & \text{otherwise} \end{cases}$$
     (UI converts to Fahrenheit via `Temp_C * 9 / 5 + 32`.)
   - **LifeCycle (%)** (`local_100`): reads `uint8` Percentage Used at log offset `5` (`local_8db`):
     $$\text{LifeCycle \%} = \max(0,\ 100 - \text{PercentageUsed})$$
   - **Power On Hours** (`local_140`): `uint32` at log offset `112..115` (`local_860..local_85d`).
   - **Host Reads / Writes (GB)**: 128-bit `Data Units Read` (offset `32..47`) and `Data Units Written` (offset `48..63`) multiplied by `512 * 1000` (`0x7D000`) and right-shifted by `30` (`/ 1024^3`).

4. **SMART Healthy Status (UI thresholds in `UC_New_SSD.xaml.cs:90-122`)**:
   - Controlled by registry/flag `DataCenter.OverOneYear`. When `false`, UI always shows **Healthy**.
   - When `OverOneYear == true`:
     - `LifeCycle >= 51`: **Healthy**
     - `21 <= LifeCycle <= 50`: **Good**
     - `11 <= LifeCycle <= 20`: **Warning**
     - `LifeCycle <= 10`: **Bad** icon + **Warning** text

### 5.3. Current / Max PCIe Transfer Mode (`PCIe 4.0 x4`)

**Verified in `AddDiskNVMe` (`0x100190a0:796-828`), `0x1002bdb0`, and `0x1002c0a0`:**

1. Resolves the storage controller's PnP `DeviceInstanceId` via WMI (`\\.\root\cimv2`):
   - `ASSOCIATORS OF {Win32_DiskDrive.DeviceID='\\.\PhysicalDrive%d'} WHERE ResultClass=Win32_PnPEntity`
   - `ASSOCIATORS OF {Win32_PnPEntity.DeviceID='%s'} WHERE AssocClass=Win32_SCSIControllerDevice`
2. Enumerates present SCSI adapter devices via **SetupAPI** (`0x1002bdb0`):
   - `SetupDiGetClassDevsW(&GUID_DEVCLASS_SCSIADAPTER, NULL, NULL, DIGCF_PRESENT /*2*/)` where `GUID_DEVCLASS_SCSIADAPTER = {4d36e97b-e325-11ce-bfc1-08002be10318}`.
   - Loops `SetupDiEnumDeviceInfo`, calls `CM_Get_Device_IDW(devInfo.DevInst, ...)` and matches the controller `DeviceInstanceId`.
3. Dynamically resolves `Setupapi.dll!SetupDiGetDevicePropertyW` and queries 4 `DEVPKEY_PciDevice_*` properties (`GUID = {3ab22e31-8264-4b4e-9af5-a8d2d8e33e62}`):
   - `PID = 11` (`0x101CEFA4`): `DEVPKEY_PciDevice_CurrentLinkSpeed` -> current PCIe Gen (`byte`)
   - `PID = 12` (`0x101CED74`): `DEVPKEY_PciDevice_CurrentLinkWidth` -> current lane width (`byte`)
   - `PID = 9` (`0x101CEFB8`): `DEVPKEY_PciDevice_MaxLinkSpeed` -> max PCIe Gen (`byte`)
   - `PID = 10` (`0x101CED60`): `DEVPKEY_PciDevice_MaxLinkWidth` -> max lane width (`byte`)
4. Formats both in `FUN_1002c0a0` (`0x1002c0a0`) using UTF-16 format string `"PCIe %d.0 x%d"` (e.g., `"PCIe 4.0 x4"`). If either speed or width is `0`, returns empty string.

### 5.4. Total / Used / Free GB per Physical Drive

**Verified in `FUN_100057f0` (`0x100057f0:88-260`) and `UC_New_SSD.xaml.cs:39-74`:**

1. `FUN_100057f0` iterates drive letters `'A'` (`0x41`) through `'Z'` (`0x5A`):
   - Checks `GetDriveTypeW(L"X:\\") == 3` (`DRIVE_FIXED`).
   - Opens `\\.\X:` via `CreateFileW(L"\\\\.\\X:", 0xC0000000, 3, NULL, 3, 0x80, NULL)`.
   - Calls `DeviceIoControl(hVolume, 0x560000 /*IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS*/, NULL, 0, buf, 0x68, &bytesReturned, NULL)` to map the logical volume to its physical `DiskNumber`.
   - Calls `GetDiskFreeSpaceExW(L"X:\\", &freeBytesAvailable, &totalBytes, &totalFreeBytes)` and accumulates free MB per physical disk (`local_2bc`).
2. `API_SSD Doctor.dll` outputs `TotalDiskSize` and `FreeDiskSize` in **MiB** (`MB`), `SizeUsage` (%) = `(Total - Free) / Total * 100`, `FreeSizePercent` (%) = `Free / Total * 100`.
3. `UC_New_SSD.xaml.cs` converts to **GiB** (`GB` label in UI):
   - `Total GB = Math.Round(TotalDiskSize_MB / 1024m, 2)`
   - `Free GB = Math.Round(FreeDiskSize_MB / 1024m, 2)`
   - `Used MB = TotalDiskSize_MB - FreeDiskSize_MB`
   - `Used GB = Math.Round(Used_MB / 1024m, 2)`
   - `Used % = (Used_MB * 100) / TotalDiskSize_MB` (integer division)

---

## 6. Unknown / Needs Runtime Verification

1. **x86/x64 Process Hosting of `API_SSD Doctor.dll`**: `C:\Program Files (x86)\MSI\MSI Center\System Diagnosis\X64\API_SSD Doctor.dll` is a 32-bit PE32 binary (`0x014C`). It is invoked via P/Invoke from `API_System Diagnosis.dll` (`AnyCPU`). On 64-bit Windows, this requires either a 32-bit host process or WOW64; `API_System Diagnosis.dll` loads `"System Diagnosis\\API_SSD Doctor.dll"` (which in `C:\Program Files (x86)\MSI\MSI Center\System Diagnosis\` is also 32-bit, identical size `2,221,672` bytes).
2. **Exact `TotalDiskSize` Raw Source in `CAtaSmart`**: In `FUN_10003e80:835-847`, `TotalDiskSize` reads `ATA_SMART_INFO` offsets `0x948` / `0x94C` / `0x980` (`DAT_101FAA78` sum). Whether `CAtaSmart` populates `0x948` from `IOCTL_DISK_GET_LENGTH_INFO` (`0x0007405C`) or `Win32_DiskDrive.Size` for NVMe drives was not traced into `CAtaSmart::AddDiskNVMe` lines 870-961.
3. **RAID / AMD StoreMI (`Stordiag_Init`)**: For `R11_`/`R12_` RAID arrays, `API_SSD Doctor.dll` (`0x1000ab20`) invokes PowerShell (`Get-PhysicalDisk`, `Get-Partition`, `Get-Volume` -> `Stordiag1.txt`..`Stordiag6.txt`) and `API_System Diagnosis.dll` runs `stordiag.exe -out C:\MSI\SystemDiagnosis`. Not applicable to standalone NVMe drives (`HFS512GEJ9X125N`, `KXG70ZNV1T02`).
4. **Runtime Verification on Target Drives**: Confirm on the live machine that `DEVPKEY_PciDevice_CurrentLinkSpeed` / `MaxLinkSpeed` return `4` (`PCIe 4.0`) and `Width` returns `4` (`x4`) on the `storport` / `stornvme` SCSI adapter `DevInst` for both the SK Hynix and Kioxia NVMe drives.
