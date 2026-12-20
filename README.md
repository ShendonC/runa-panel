<p align="center">
  <img src="docs/screenshots/runa-panel_header.png" alt="RunaPanel — Native Rust Driver & Scene Studio for TURZX 8.8 inch IPS" width="100%" />
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-38BDF8?style=flat-square" alt="License: MIT" /></a>
  <img src="https://img.shields.io/badge/rust-2021-F97316?style=flat-square&logo=rust&logoColor=white" alt="Rust 2021" />
  <img src="https://img.shields.io/badge/platform-Windows%2011%20x64-0EA5E9?style=flat-square&logo=windows11&logoColor=white" alt="Windows 11 x64" />
  <img src="https://img.shields.io/badge/display-TURZX%208.8%22%201920%C3%97480-2BEEF6?style=flat-square" alt="TURZX 8.8 inch 1920x480" />
  <img src="https://img.shields.io/badge/binary-~1.8%20MB-34D399?style=flat-square" alt="Binary ~1.8 MB" />
</p>

---

**RunaPanel** is an ultra-lightweight, native **Rust** replacement for the legacy `TURZX.exe` software driving **TURZX / Turing Smart Screen 8.8" (`1920×480`, `VID_1CBE&PID_0088`)** USB secondary displays.

It combines a zero-dependency **WinUSB** driver, a hardware-accelerated dual-layer **30 fps H.264 + RGBA PNG HUD** compositor, native kernel-safe telemetry (**PawnIO** + **NVML** + **Win32**), and a built-in loopback **Scene Studio** web UI — all inside a single ~1.8 MB executable with zero Electron, zero WebView2, and zero `libusb.dll`.

<p align="center">
  <img src="docs/screenshots/lcd_obsidian_telemetry.png" alt="RunaPanel Obsidian OLED Telemetry HUD (1920x480)" width="100%" />
</p>

## Why RunaPanel vs. Legacy TURZX.exe

| Capability | Legacy `TURZX.exe` | **RunaPanel (Rust)** |
| :--- | :---: | :---: |
| **Private RAM footprint** | ~340 MB | **~25–45 MB** |
| **Binary / Runtime** | .NET + Electron / bundled DLLs | **Single ~1.8 MB native Rust binary** |
| **USB Driver** | Third-party wrapper | **Native Windows WinUSB (`ZLP`-safe)** |
| **Background Video (30 fps)** | Heavy CPU redraws | **Onboard H.264 decoder (`CMD 121`, 0% CPU encode)** |
| **HUD Overlay Compositing** | Occasional frame hitching | **Off-thread `tiny-skia` + `ab_glyph` RGBA PNG (`CMD 102`)** |
| **Typography & Readability** | Fixed bitmap skins | **True tabular numerals, 1.2 m desk legibility, 3 layouts** |
| **AMD CPU Sensors (Vanguard-safe)** | Legacy WinRing0 | **Signed `PawnIO` + `Global\Access_PCI` mutex guard** |
| **NVIDIA GPU Telemetry** | Periodic CLI polling | **Direct `nvml.dll` FFI (zero `nvidia-smi` spawns)** |
| **Monitor Auto-Sleep** | Unreliable / stays lit | **Native `GUID_CONSOLE_DISPLAY_STATE` dimming (0%)** |
| **Scene Editor & Importer** | Proprietary `.turtheme` | **JSON themes + hot-reload + 1-click drag-and-drop Studio** |
| **CLI / Automation** | None | **Versioned JSON status (`--status --json`) & local HTTP API** |

## Built-in Scene Studio (`http://127.0.0.1:8794`)

Left-click the Windows system tray icon to open the embedded zero-dependency **RunaPanel Studio** in any browser — crafted in the **Runa Suite Obsidian OLED** visual language (`#06070D` / `#0D0F1A` + Electric Azure `#38BDF8` / `#2BEEF6`).

<p align="center">
  <img src="docs/screenshots/studio_overview.png" alt="RunaPanel Studio — Hardware Controls & Scene Library" width="100%" />
</p>

<details>
<summary><strong>View Theme & Layout Customizer Screenshot</strong></summary>
<br />
<p align="center">
  <img src="docs/screenshots/studio_theme_editor.png" alt="RunaPanel Studio — Live Theme & Palette Editor" width="100%" />
</p>
</details>

### Studio Highlights
- **Live Hardware Stage:** Realistic anodized bezel preview (`Obsidian` or `Silver`) with a **1.2 m desk distance simulator**, clear **Paused · 0%** veil, and live driver health pills (`WinUSB`, `PawnIO`, `NVML`).
- **One-Click Media Importer:** Drag and drop any `.mp4`, `.mkv`, `.webm`, `.gif`, `.png`, or `.jpg` (up to 120 MB) — RunaPanel automatically encodes a hardware-ready `480×1920` Annex-B H.264 High@L3.1 30 fps loop via `ffmpeg` and activates it live.
- **3 Built-in Anti-Slop Layouts:**
  - `editorial_right` — Frameless right-side telemetry with sparklines, tabular clock, and 1.2 m desk legibility.
  - `baroque_four` — Four smoked obsidian side panels framing full-screen center media.
  - `cinema_strip` — Translucent bottom telemetry ribbon leaving the upper 66% unobstructed.
- **Built-in Royalty-Free Theme:** Ships with **`runa_obsidian`** (procedural Obsidian OLED telemetry canvas) so it works out of the box with zero external video files required.
- **Live Palette & Widget Editor:** Switch layouts, apply 1-click palette presets (`Runa Azure`, `Aureole`, `Emerald`, `Mono OLED`), customize all 5 colors with hex readouts, and toggle sparklines, clock, disk, and network readouts live.
- **Loopback Security:** Strictly bound to `127.0.0.1` with `Host`, `Origin`, and `Sec-Fetch-Site` CSRF validation on all mutating endpoints.

## Architecture Overview

```text
+-----------------------------------------------------------------------------+
|  runa-panel.exe (Single Native Rust Binary — Windows x64)                   |
|                                                                             |
|  +-----------------------+     +-----------------------------------------+  |
|  | Win32 System Tray     |     | Loopback HTTP Scene Studio (:8794)      |  |
|  | - DPI-aware icon      |     | - Live preview, brightness, orientation |  |
|  | - WM_POWERBROADCAST   |     | - Drag-and-drop ffmpeg H.264 importer   |  |
|  | - Quick scene/dim menu|     | - JSON state API (runa.panel.status.v1) |  |
|  +-----------+-----------+     +--------------------+--------------------+  |
|              |                                      |                       |
|              +------------------+-------------------+                       |
|                                 v                                           |
|  +-----------------------------------------------------------------------+  |
|  | Dual-Thread Pipeline (Zero Video Stutter)                             |  |
|  |  [HUD Builder Thread]  PawnIO + NVML + Win32 -> tiny-skia RGBA PNG    |  |
|  |  [USB Streamer Thread] CMD 121 H.264 AUs (30fps) + CMD 102 PNG overlay|  |
|  +----------------------------------+------------------------------------+  |
|                                     v                                       |
|                   Native WinUSB (VID_1CBE & PID_0088)                       |
+-----------------------------------------------------------------------------+
```

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the complete DES-CBC wire protocol, ZLP handling, PawnIO `Global\Access_PCI` synchronization, and render budget details.

## Quickstart

### Prerequisites
- Windows 10/11 x64 with a **TURZX / Turing Smart Screen 8.8"** (`VID_1CBE&PID_0088`) using the standard Windows **WinUSB** driver.
- **Rust** toolchain (`stable-x86_64-pc-windows-msvc`) + Windows 10/11 SDK (`rc.exe` for exe icon & version resources).
- *(Optional)* **[PawnIO](https://pawnio.eu/)** + signed `AMDFamily17.bin` in `assets/` for AMD Ryzen Tctl/Tdie temperature & package watts (safe with Riot Vanguard and synchronized with FanControl/HWiNFO via `Global\Access_PCI`).
- *(Optional)* **`ffmpeg`** on `PATH` for 1-click video/image scene imports.

### Build & Run

```powershell
# Run unit tests
cargo test

# Build optimized release binary
cargo build --release

# Launch (starts tray icon + Scene Studio at http://127.0.0.1:8794)
.\target\release\runa-panel.exe
```

### CLI Commands

```powershell
# Query live runtime status & telemetry as JSON (Runa Suite Schema v1)
.\target\release\runa-panel.exe --status --json

# Probe WinUSB device and hardware sensors (NVML / PawnIO / Win32)
.\target\release\runa-panel.exe --probe

# Render offline 1920x480 PNG previews of all scenes into local/previews/
.\target\release\runa-panel.exe --render-preview

# Launch Studio UI in standalone preview mode (no USB lock, read-only config)
.\target\release\runa-panel.exe --studio-only --port 18794

# Import any video or image as a 30fps hardware scene from CLI
.\target\release\runa-panel.exe --import-video "path\to\clip.mp4" --name "My Scene" --layout editorial_right
```

### Auto-Start on Windows Logon (Optional, Elevated)

Because Windows kernel sensor reading (`PawnIO`) requires elevated privileges while the tray icon and monitor sleep hooks (`WM_POWERBROADCAST`) require an interactive desktop session, RunaPanel includes an elevated Task Scheduler installer (zero UAC prompts on logon):

```powershell
# Run from an elevated PowerShell prompt:
.\scripts\install_autostart.ps1

# Atomic hot-swap update after rebuilding to target_stage/:
.\scripts\update_live.ps1
```

## Integration with Runa Suite (`runa-core`)

RunaPanel operates **standalone-first** and integrates cleanly with **[runa-core](https://github.com/ShendonC/runa-core)** and Runa Suite observability surfaces:
- Exposes versioned `runa.panel.status.v1` JSON via both `runa-panel.exe --status --json` and `GET http://127.0.0.1:8794/api/state`.
- Intentionally runs as an interactive desktop logon task (rather than a headless background service) to preserve the Win32 tray icon and `GUID_CONSOLE_DISPLAY_STATE` monitor-off detection.

## Project Structure

```text
runa-panel/
├── README.md              # Overview, screenshots & quickstart
├── AGENTS.md              # Engineering invariants for contributors & AI agents
├── LICENSE                # MIT License
├── Cargo.toml / build.rs  # Crate manifest & zero-dep Win32 icon/version resource builder
├── src/                   # Rust source (main, usb, sensors, render, scene, studio, tray, config)
├── themes/                # Declarative JSON scene definitions (hot-reloaded on edit)
├── assets/
│   └── icons/             # Bespoke multi-size .ico, optically snapped tray PNGs & SVG mark
├── scripts/               # Autostart installer, atomic live updater, rollback & asset builder
├── docs/
│   ├── ARCHITECTURE.md    # WinUSB protocol, dual-thread pipeline & telemetry internals
│   └── screenshots/       # Studio & LCD showcase captures
└── local/                 # Gitignored runtime state (config.json, logs, previews)
```

## License

Licensed under the [MIT License](LICENSE).
