# AGENTS.md — RunaPanel

Operational map and strict invariants for AI agents and engineers working on `runa-panel` (`v0.2.0`).

## Scope & Architecture
- **Project**: `runa-panel` — Runa Suite hardware peripheral (native Rust WinUSB driver, tabular-numeral `tiny-skia` HUD renderer, and built-in loopback HTTP Scene Studio for TURZX 8.8" `1920×480` `VID_1CBE&PID_0088`).
- **Execution model**: Runs as a single interactive Windows Task Scheduler task (`RunaPanel`, `LogonType: Interactive`, `RunLevel: Highest`) because it requires both a Win32 desktop tray icon (`WM_POWERBROADCAST` display-off hook) and `PawnIO` kernel sensor access (`AMDFamily17.bin` protected by `Global\Access_PCI`).
- **Runa Suite / `runa-core` relationship**: Standalone-first resident peripheral (intentionally NOT supervised by headless `runa-core` because of interactive tray/display-state requirements), exposing versioned `runa.panel.status.v1` JSON observability via `runa-panel.exe --status --json` and `GET http://127.0.0.1:8794/api/state`.
- **Icons & Resources**: `build.rs` compiles a zero-dependency Win32 `.rc` resource via Windows Kits `rc.exe` embedding `assets/icons/runa-panel.ico` (resource `#1`) and `VS_VERSION_INFO`. `src/tray.rs` loads resource `#1` at native DPI (`GetSystemMetrics(SM_CXSMICON)`) with fallback to embedded `assets/icons/runa-panel_tray_{16,32}.png`. `src/studio.rs` embeds `assets/icons/runa-panel.svg` directly.

## Rules & Invariants
1. **Never send flash-writing commands (`CMD 13`, `CMD 40`, `CMD 42`, `CMD 125`) or `CMD 12` (halt)** to the TURZX panel during normal operation.
2. **Always read 1024 bytes on Bulk IN (`0x81`)** to consume USB Zero-Length Packets (ZLPs) cleanly after 512-byte firmware replies.
3. **Never touch `PawnIO` SMN registers without acquiring `Global\Access_PCI`**: if `WaitForSingleObject` times out, skip the SMN read and retain `last_good_cpu_temp` so `runa-panel` never collides with `FanControl.Service` or HWiNFO.
4. **Loopback CSRF discipline**: `src/studio.rs` binds exclusively to `127.0.0.1` and enforces `Host` loopback checks plus `Origin` / `Sec-Fetch-Site` guards on mutating `POST` routes. Never introduce `innerHTML` with untrusted scene data.
5. **Encoding**: `.rs`, `.toml`, `.json`, `.svg`, `.gitignore`, `LICENSE` = UTF-8 **without** BOM; `.py`, `.ps1`, `.md` = UTF-8 **with** BOM.
6. **Rebuild when live**: `target/release/runa-panel.exe` is locked while the elevated daemon runs — build into `target_stage` via `cargo build --release --target-dir target_stage` and swap cleanly via elevated `scripts/update_live.ps1`.
7. **Preview without USB contention**: use `runa-panel.exe --studio-only --port 18794 --scene runa_obsidian --unpaused` to inspect/screenshot the Studio UI with `read_only_config = true` without touching the live daemon or `local/config.json`.
8. **Verification gate**: `$env:RUSTFLAGS = '-D warnings'; cargo test --target-dir target_stage` and `cargo build --release --target-dir target_stage` must pass with 0 warnings before handoff.
9. **Clean public repo**: Never commit `local/`, `target/`, `target_stage/`, personal paths, emails, or copyrighted third-party media. Keep root limited to `README.md`, `AGENTS.md`, `LICENSE`, `Cargo.toml`, `Cargo.lock`, `build.rs`, `.gitignore`, `.graphifyignore`, and structured subfolders (`src/`, `themes/`, `assets/`, `scripts/`, `docs/`).
