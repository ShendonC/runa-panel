# Technical Architecture — RunaPanel

## 1. Native WinUSB Protocol (`src/usb.rs`)
- **Device:** `USB\VID_1CBE&PID_0088` (TURZX / Turing Smart Screen 8.8", native `480×1920` portrait framebuffer rotated `90° CW` / `transpose=1` for `1920×480` landscape).
- **Driver:** Native Windows WinUSB (`MS_COMP_WINUSB`), enumerated via `SetupDiGetClassDevsW` + `CreateFileW` + `WinUsb_Initialize` (Bulk OUT `0x01`, Bulk IN `0x81`).
- **Packet Framing & Encryption:** 500-byte command payload (`[0]=cmd`, `[2..4]=0x1A 0x6D`, `[4..8]=ms_since_midnight LE`, `[8..]=args`), padded to 504 bytes, encrypted with **DES-CBC** (`key = IV = "slv3tuzx"`), terminated with trailer `0xA1 0x1A` at bytes `510..512`, followed immediately by any binary payload in the same bulk transfer.
- **ZLP Safety:** Firmware replies are exactly 512 bytes (`wMaxPacketSize`), so every Bulk IN read uses a `1024`-byte buffer to drain trailing Zero-Length Packets without stalling the pipe.
- **Flash-Safe Video Initialization Sequence (zero flash writes):**
  `10 (sync)` → `110 (RAM clear)` → `111 (stop local)` → `112 (status)` → `14 (brightness)` → `102 (transparent PNG)` → `15 (fps = target + 3)` → `17 (negotiate H.264 chunk size, default 202,752 B)`.
- **H.264 Streaming (`CMD 121`) + Flow Control (`CMD 122`):**
  Annex-B `.h264` files (`High@L3.1`, `yuv420p`, `slices=1`, `bf=0`, `repeat-headers=1`) are split into Access Units (`SPS+PPS+IDR` or non-IDR slice). Every 2 blocks, `CMD 122` verifies onboard queue depth (`<= 2`) to prevent ring-buffer overflow. If 12 consecutive blocks exceed `250 ms`, the watchdog issues `CMD 11` (soft restart) and reconnects cleanly.

## 2. Zero-Conflict Hardware Telemetry (`src/sensors.rs`)
- **Dynamic Hardware Detection:**
  - CPU model badge & base clock (`~MHz`) read automatically from `HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0`.
  - NVIDIA GPU model badge read via `nvmlDeviceGetName`.
- **AMD Ryzen CPU Temp & Power (Optional, Vanguard-Safe):** `PawnIOLib.dll` + signed `assets/AMDFamily17.bin`:
  - Tctl/Tdie temperature via `ioctl_read_smn(0x00059800)` strictly guarded by the named mutex `Global\Access_PCI` (shared with `FanControl.Service`, `LibreHardwareMonitor`, and `HWiNFO`). If the mutex cannot be acquired within 40 ms, the SMN read is skipped safely and the last known good value is retained.
  - Package power via `ioctl_read_msr(0xC0010299)` (`PWR_UNIT`) and delta of `ioctl_read_msr(0xC001029B)` (`PKG_ENERGY_STAT`).
  - Effective boost clock via PDH `\Processor Information(_Total)\% Processor Performance × detected base GHz`.
- **NVIDIA GPU:** Direct FFI into `C:\Windows\System32\nvml.dll` (temperature, utilization, VRAM, watts, fan %, core clock — zero `nvidia-smi` subprocess overhead).
- **System Metrics:** Win32 `GetSystemTimes`, `GlobalMemoryStatusEx`, `GetDiskFreeSpaceExW`, and `GetIfTable2` (physical adapters only).

## 3. Dual-Thread Render Pipeline & Studio (`src/render.rs`, `src/scene.rs`, `src/studio.rs`)
- **Zero Video Stutter:** A dedicated HUD builder thread samples sensors, renders the anti-aliased `tiny-skia` + `ab_glyph` overlay, and compresses the rotated `480×1920` RGBA PNG completely off the USB H.264 streamer thread. Before uploading a new `CMD 102` overlay, the streamer tops up the panel's onboard H.264 buffer so 30 fps playback stays smooth.
- **True Tabular Numerals:** All numeric readouts render with uniform digit advance (`max(0..9)`) so values never jitter horizontally when digits change.
- **PNG Size Budget:** Encoded with `ColorType::Rgba` + `FilterType::Paeth` (`Compression::Fast`, automatic fallback to `Compression::Default` if `> 960 KB`), always staying safely below the USB `1 MiB` frame ceiling.
- **Declarative Scenes & Hot-Reload:** Themes live in `themes/<id>.json` and reload automatically on `mtime` change. Built-in `runa_obsidian` renders a procedural 90/10 Obsidian OLED canvas with zero external media requirements.
- **Loopback Studio Server (`127.0.0.1:8794`):** Zero-dependency HTTP/1.1 server with `Host` loopback verification, `Origin`/`Sec-Fetch-Site` CSRF protection on `POST` routes, DOM-safe rendering (zero untrusted `innerHTML`), live previews (`GET /api/preview.png?scene=<id>`), and drag-and-drop `ffmpeg` scene encoding (`POST /api/upload`).

## 4. Runa Suite Integration (`runa-core`)
- Standalone-first Rust desktop peripheral with zero dependency on external runtimes.
- Exposes `runa.panel.status.v1` JSON via `runa-panel.exe --status --json` and `GET http://127.0.0.1:8794/api/state` for consumption by `runa-core` or dashboard surfaces.
- Supervised natively by Windows Task Scheduler (`LogonType: Interactive`, `RunLevel: Highest`) rather than a headless daemon so both the Win32 system tray icon and `GUID_CONSOLE_DISPLAY_STATE` monitor-sleep hooks remain active.
