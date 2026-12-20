#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod render;
mod scene;
mod sensors;
mod studio;
mod tray;
mod usb;

use config::{app_root_dir, AppConfig, Orientation};
use render::HudRenderer;
use scene::{
    assets_themes_dir, ensure_default_scenes, import_media_as_scene, list_scenes, load_scene,
    themes_dir, SceneLayout, SceneSpec,
};
use sensors::{TelemetryCollector, TelemetrySnapshot};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use studio::{spawn_studio_server, SharedStudioState};
use tray::TrayCommand;
use usb::{find_turzx_device_path, split_h264_access_units, TurzxPanel};
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Threading::CreateMutexW;

fn log_line(root: &Path, msg: &str) {
    let log_dir = root.join("local");
    let _ = std::fs::create_dir_all(&log_dir);
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join("runa-panel.log"))
    {
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(f, "[{}] {}", ts, msg);
    }
}

fn acquire_single_instance() -> bool {
    let name: Vec<u16> = "Local\\RunaPanelFrierenMutex\0".encode_utf16().collect();
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        if h.is_null() {
            return true;
        }
        GetLastError() != ERROR_ALREADY_EXISTS
    }
}

fn run_render_preview(root: &Path, out_dir: &Path) -> Result<(), String> {
    ensure_default_scenes(root);
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let renderer = HudRenderer::new()?;
    let mut collector = TelemetryCollector::new(root);
    thread::sleep(Duration::from_millis(250));
    let mut snap = collector.sample();

    snap.cpu_temp_history = (0..60)
        .map(|i| {
            let base = snap.cpu_temp_c.unwrap_or(48.0);
            base - 3.0 + ((i as f32 * 0.22).sin() * 4.0) + ((i as f32 * 0.07).cos() * 2.0)
        })
        .collect();
    snap.cpu_peak_temp = snap.cpu_temp_history.iter().copied().reduce(f32::max);
    if snap.cpu_temp_c.is_none() {
        snap.cpu_temp_c = Some(48.0);
        snap.cpu_power_w = Some(46.0);
    }
    snap.gpu_temp_history = (0..60)
        .map(|i| {
            let base = snap.gpu_temp_c.unwrap_or(45.0);
            base - 2.0 + ((i as f32 * 0.16).cos() * 3.0) + ((i as f32 * 0.05).sin() * 2.0)
        })
        .collect();

    for sc in list_scenes(root) {
        let out_file = out_dir.join(format!("preview_{}.png", sc.id));
        let prev_bytes = renderer.render_preview_png_bytes(root, &sc, &snap)?;
        std::fs::write(&out_file, prev_bytes).map_err(|e| e.to_string())?;

        let t0 = Instant::now();
        let land = renderer.render_landscape(root, &sc, &snap);
        let png_bytes = renderer.encode_panel_png(&land, Orientation::Landscape)?;
        println!(
            "PREVIEW OK: {} | panel PNG: {:.1} KB in {} ms (nvml={}, pawnio={})",
            out_file.display(),
            png_bytes.len() as f64 / 1024.0,
            t0.elapsed().as_millis(),
            collector.has_nvml(),
            collector.has_pawnio()
        );
    }
    Ok(())
}

fn run_probe(root: &Path) {
    let path = find_turzx_device_path();
    println!("WinUSB device path: {:?}", path);
    let mut collector = TelemetryCollector::new(root);
    thread::sleep(Duration::from_millis(350));
    let snap = collector.sample();
    println!("NVML active: {}", collector.has_nvml());
    println!("PawnIO active: {}", collector.has_pawnio());
    println!("Telemetry: {:#?}", snap);
}

fn load_video_blocks(root: &Path, scene: &SceneSpec, max_block: usize) -> Option<Vec<Vec<u8>>> {
    let fname = scene.video_file.as_ref()?;
    let path = assets_themes_dir(root).join(fname);
    let raw = std::fs::read(&path).ok()?;
    let blocks = split_h264_access_units(&raw, max_block);
    if blocks.is_empty() {
        None
    } else {
        Some(blocks)
    }
}

/// Fingerprint of displayed telemetry values so we skip redundant CMD 102 PNG uploads when idle.
fn telemetry_fingerprint(scene: &SceneSpec, snap: &TelemetrySnapshot, orientation: Orientation) -> String {
    use chrono::{Local, Timelike};
    let now = Local::now();
    let net_rx = if scene.show_network {
        (snap.net_rx_mb_s * 10.0).round() as i32
    } else {
        0
    };
    let net_tx = if scene.show_network {
        (snap.net_tx_mb_s * 10.0).round() as i32
    } else {
        0
    };
    format!(
        "{}|{:?}|{:?}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{:02}:{:02}",
        scene.id,
        scene.layout,
        orientation,
        snap.cpu_temp_c.map(|v| v.round() as i32).unwrap_or(-1),
        snap.cpu_load_pct.round() as i32,
        (snap.cpu_clock_ghz * 10.0).round() as i32,
        snap.cpu_power_w.map(|v| v.round() as i32).unwrap_or(-1),
        snap.gpu_temp_c.map(|v| v.round() as i32).unwrap_or(-1),
        snap.gpu_load_pct.round() as i32,
        (snap.gpu_vram_used_gb * 10.0).round() as i32,
        snap.gpu_power_w.round() as i32,
        snap.gpu_fan_pct,
        snap.ram_pct.round() as i32,
        (snap.ram_used_gb * 10.0).round() as i32,
        snap.disk_c_pct.round() as i32,
        net_rx,
        net_tx,
        now.hour(),
        now.minute(),
    )
}

struct HudSlot {
    ready_png: Mutex<Option<Vec<u8>>>,
    force_refresh: AtomicBool,
    stop: AtomicBool,
}

/// Dedicated background thread: polls sensors, renders tiny-skia HUD, and encodes RGBA PNG
/// completely off the USB H.264 video streamer thread so video playback NEVER stalls during render!
fn spawn_hud_builder_thread(
    root: PathBuf,
    shared: Arc<SharedStudioState>,
    slot: Arc<HudSlot>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let renderer = match HudRenderer::new() {
            Ok(r) => r,
            Err(e) => {
                log_line(&root, &format!("FATAL HudRenderer init: {}", e));
                return;
            }
        };
        let mut collector = TelemetryCollector::new(&root);
        *shared.nvml.lock().unwrap() = collector.has_nvml();
        *shared.pawnio.lock().unwrap() = collector.has_pawnio();
        log_line(
            &root,
            &format!(
                "RunaPanel v1.1 started (nvml={}, pawnio={})",
                collector.has_nvml(),
                collector.has_pawnio()
            ),
        );

        let mut last_fp = String::new();
        let mut last_mtime: Option<std::time::SystemTime> = None;

        while !slot.stop.load(Ordering::Relaxed) {
            let cfg = shared.cfg.lock().unwrap().clone();
            let scene = load_scene(&root, &cfg.active_scene);
            let cur_mtime = std::fs::metadata(themes_dir(&root).join(format!("{}.json", scene.id)))
                .and_then(|m| m.modified())
                .ok();
            let file_changed = cur_mtime.is_some() && cur_mtime != last_mtime;
            if file_changed {
                last_mtime = cur_mtime;
            }

            let snap = collector.sample();
            *shared.last_snap.lock().unwrap() = snap.clone();

            let forced = slot.force_refresh.swap(false, Ordering::AcqRel) || file_changed;
            let fp = telemetry_fingerprint(&scene, &snap, cfg.orientation);

            if forced || fp != last_fp {
                let land = renderer.render_landscape(&root, &scene, &snap);
                if let Ok(png_bytes) = renderer.encode_panel_png(&land, cfg.orientation) {
                    *slot.ready_png.lock().unwrap() = Some(png_bytes);
                    last_fp = fp;
                }
            }

            // Sleep in small slices so theme switches / shutdown respond in <50ms
            let wait_ms = cfg.refresh_ms.clamp(500, 5000);
            let deadline = Instant::now() + Duration::from_millis(wait_ms);
            while Instant::now() < deadline && !slot.stop.load(Ordering::Relaxed) {
                if slot.force_refresh.load(Ordering::Acquire) {
                    break;
                }
                thread::sleep(Duration::from_millis(45));
            }
        }
    })
}

fn panel_worker_loop(
    root: PathBuf,
    shared: Arc<SharedStudioState>,
    rx: Receiver<TrayCommand>,
) {
    ensure_default_scenes(&root);

    let hud_slot = Arc::new(HudSlot {
        ready_png: Mutex::new(None),
        force_refresh: AtomicBool::new(true),
        stop: AtomicBool::new(false),
    });
    let hud_thread = spawn_hud_builder_thread(root.clone(), Arc::clone(&shared), Arc::clone(&hud_slot));

    let mut panel: Option<TurzxPanel> = None;
    let mut active_scene = load_scene(&root, &shared.cfg.lock().unwrap().active_scene);
    let mut video_blocks: Option<Vec<Vec<u8>>> = None;
    let mut block_idx: usize = 0;
    let mut blocks_sent_since_poll: u32 = 0;
    let mut slow_block_streak: u32 = 0;
    let mut mode_initialized = false;
    let mut suspended = false;
    let mut display_off = false;
    let mut last_cycle_at = Instant::now();
    let mut next_frame_at = Instant::now();

    loop {
        // 1. Drain tray / Studio commands
        let mut need_reinit = false;
        let mut need_brightness = false;
        loop {
            match rx.try_recv() {
                Ok(TrayCommand::Quit) => {
                    hud_slot.stop.store(true, Ordering::Release);
                    if let Some(mut p) = panel.take() {
                        if video_blocks.is_some() {
                            p.stop_stream_cleanly();
                        }
                    }
                    let _ = hud_thread.join();
                    log_line(&root, "Clean shutdown via tray");
                    return;
                }
                Ok(TrayCommand::SelectScene(scene_id)) => {
                    let mut c = shared.cfg.lock().unwrap();
                    if c.active_scene != scene_id {
                        c.active_scene = scene_id.clone();
                        let _ = c.save(&root);
                        need_reinit = true;
                        last_cycle_at = Instant::now();
                        hud_slot.force_refresh.store(true, Ordering::Release);
                        log_line(&root, &format!("Scene switched -> {}", scene_id));
                    }
                }
                Ok(TrayCommand::ReloadScene) => {
                    need_reinit = true;
                    hud_slot.force_refresh.store(true, Ordering::Release);
                }
                Ok(TrayCommand::ApplySettings) => {
                    need_brightness = true;
                    hud_slot.force_refresh.store(true, Ordering::Release);
                }
                Ok(TrayCommand::SetBrightness(b)) => {
                    let mut c = shared.cfg.lock().unwrap();
                    c.brightness = b;
                    let _ = c.save(&root);
                    need_brightness = true;
                }
                Ok(TrayCommand::TogglePause) => {
                    let mut c = shared.cfg.lock().unwrap();
                    c.paused = !c.paused;
                    let _ = c.save(&root);
                    need_brightness = true;
                    hud_slot.force_refresh.store(true, Ordering::Release);
                }
                Ok(TrayCommand::DisplayOff) => {
                    if shared.cfg.lock().unwrap().sleep_with_display {
                        display_off = true;
                        if let Some(p) = &mut panel {
                            let _ = p.set_brightness(0);
                        }
                        log_line(&root, "Monitor off -> panel dimmed to 0%");
                    }
                }
                Ok(TrayCommand::DisplayOn) => {
                    if display_off {
                        display_off = false;
                        need_brightness = true;
                        hud_slot.force_refresh.store(true, Ordering::Release);
                        log_line(&root, "Monitor woke -> restoring panel brightness");
                    }
                }
                Ok(TrayCommand::Suspend) => {
                    suspended = true;
                    if let Some(p) = &mut panel {
                        let _ = p.set_brightness(0);
                    }
                }
                Ok(TrayCommand::Resume) => {
                    suspended = false;
                    display_off = false;
                    panel = None;
                    mode_initialized = false;
                    *shared.connected.lock().unwrap() = false;
                    hud_slot.force_refresh.store(true, Ordering::Release);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    hud_slot.stop.store(true, Ordering::Release);
                    let _ = hud_thread.join();
                    return;
                }
            }
        }

        // Auto-cycle playlist if configured
        let cfg = shared.cfg.lock().unwrap().clone();
        if cfg.cycle_minutes > 0
            && !cfg.paused
            && !suspended
            && !display_off
            && last_cycle_at.elapsed() >= Duration::from_secs(cfg.cycle_minutes as u64 * 60)
        {
            let all = list_scenes(&root);
            if all.len() > 1 {
                let cur_idx = all.iter().position(|s| s.id == cfg.active_scene).unwrap_or(0);
                let next_id = all[(cur_idx + 1) % all.len()].id.clone();
                {
                    let mut c = shared.cfg.lock().unwrap();
                    c.active_scene = next_id.clone();
                    let _ = c.save(&root);
                }
                need_reinit = true;
                last_cycle_at = Instant::now();
                hud_slot.force_refresh.store(true, Ordering::Release);
                log_line(&root, &format!("Auto-cycle -> {}", next_id));
            }
        }

        if suspended || display_off || cfg.paused {
            if need_brightness {
                if let Some(p) = &mut panel {
                    let _ = p.set_brightness(0);
                }
            }
            thread::sleep(Duration::from_millis(120));
            continue;
        }

        // 2. Ensure WinUSB panel is connected
        if panel.is_none() {
            match TurzxPanel::open() {
                Ok(p) => {
                    *shared.connected.lock().unwrap() = true;
                    *shared.firmware.lock().unwrap() = p.firmware_name.clone();
                    log_line(
                        &root,
                        &format!(
                            "Connected TURZX 8.8 ({}) chunk={}",
                            p.firmware_name, p.h264_chunk_size
                        ),
                    );
                    panel = Some(p);
                    mode_initialized = false;
                    need_reinit = true;
                    hud_slot.force_refresh.store(true, Ordering::Release);
                }
                Err(e) => {
                    *shared.connected.lock().unwrap() = false;
                    log_line(&root, &format!("Waiting for panel: {}", e));
                    thread::sleep(Duration::from_secs(3));
                    continue;
                }
            }
        }

        let p = panel.as_mut().unwrap();

        // 3. Apply scene / mode initialization
        if !mode_initialized || need_reinit {
            if mode_initialized && video_blocks.is_some() {
                p.stop_stream_cleanly();
            }
            let cur_id = shared.cfg.lock().unwrap().active_scene.clone();
            active_scene = load_scene(&root, &cur_id);
            video_blocks = load_video_blocks(&root, &active_scene, p.h264_chunk_size);
            block_idx = 0;
            blocks_sent_since_poll = 0;
            slow_block_streak = 0;

            let report_fps = active_scene.fps.saturating_add(3).clamp(25, 60);
            let init_res = if video_blocks.is_some() {
                p.prepare_video_mode(cfg.brightness, report_fps)
            } else {
                p.set_brightness(cfg.brightness).and_then(|_| p.clear_overlay())
            };

            if let Err(e) = init_res {
                log_line(&root, &format!("Panel init error (reconnecting): {}", e));
                panel = None;
                *shared.connected.lock().unwrap() = false;
                thread::sleep(Duration::from_secs(2));
                continue;
            }
            mode_initialized = true;
            hud_slot.force_refresh.store(true, Ordering::Release);
            next_frame_at = Instant::now();
        } else if need_brightness {
            if let Err(e) = p.set_brightness(cfg.brightness) {
                log_line(&root, &format!("Brightness error: {}", e));
                panel = None;
                *shared.connected.lock().unwrap() = false;
                continue;
            }
        }

        // 4. Push pre-encoded RGBA PNG overlay (ZERO render pause! Pre-fills 2 H.264 frames first
        //    so the panel's onboard 5-frame ring buffer keeps playing smoothly during CMD 102!)
        let pending_png = hud_slot.ready_png.lock().unwrap().take();
        if let Some(png_bytes) = pending_png {
            if let Some(blocks) = &video_blocks {
                // Top up the panel's onboard H.264 queue by up to 2 frames so decoder never starves during CMD 102
                if let Ok(depth) = p.query_queue_depth() {
                    let prefill = 3u8.saturating_sub(depth).min(2);
                    for _ in 0..prefill {
                        let is_last = block_idx + 1 >= blocks.len();
                        if p.send_h264_block(&blocks[block_idx], is_last).is_err() {
                            break;
                        }
                        block_idx = if is_last { 0 } else { block_idx + 1 };
                    }
                }
            }
            if let Err(e) = p.send_png_overlay(&png_bytes) {
                log_line(&root, &format!("PNG overlay send failed: {}", e));
                panel = None;
                *shared.connected.lock().unwrap() = false;
                thread::sleep(Duration::from_secs(2));
                continue;
            }
            // Resume video immediately after overlay upload without extra sleep
            next_frame_at = Instant::now();
        }

        // 5. Stream next pre-encoded H.264 video picture + hung-decoder watchdog
        if let Some(blocks) = &video_blocks {
            let now = Instant::now();
            if now < next_frame_at {
                let wait = next_frame_at - now;
                thread::sleep(wait.min(Duration::from_millis(8)));
                continue;
            }
            let is_last = block_idx + 1 >= blocks.len();
            let t_send = Instant::now();
            if let Err(e) = p.send_h264_block(&blocks[block_idx], is_last) {
                log_line(&root, &format!("H264 block send failed: {}", e));
                panel = None;
                *shared.connected.lock().unwrap() = false;
                thread::sleep(Duration::from_secs(2));
                continue;
            }
            if t_send.elapsed() > Duration::from_millis(250) {
                slow_block_streak += 1;
                if slow_block_streak >= 12 {
                    log_line(&root, "Hung H.264 decoder detected -> issuing CMD 11 recovery restart");
                    p.restart_panel();
                    panel = None;
                    *shared.connected.lock().unwrap() = false;
                    thread::sleep(Duration::from_secs(6));
                    continue;
                }
            } else {
                slow_block_streak = 0;
            }

            block_idx = if is_last { 0 } else { block_idx + 1 };
            blocks_sent_since_poll += 1;

            if blocks_sent_since_poll >= 2 {
                blocks_sent_since_poll = 0;
                if let Err(e) = p.wait_for_queue_room(2) {
                    log_line(&root, &format!("Queue poll failed: {}", e));
                    panel = None;
                    *shared.connected.lock().unwrap() = false;
                    thread::sleep(Duration::from_secs(2));
                    continue;
                }
            }

            let frame_ms = (1000 / active_scene.fps.clamp(15, 60) as u64).saturating_sub(2);
            next_frame_at = Instant::now() + Duration::from_millis(frame_ms);
        } else {
            thread::sleep(Duration::from_millis(40));
        }
    }
}

fn main() {
    let root = app_root_dir();
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--render-preview") {
        let out_dir = root.join("local").join("previews");
        if let Err(e) = run_render_preview(&root, &out_dir) {
            eprintln!("Preview error: {}", e);
            std::process::exit(1);
        }
        return;
    }

    if args.iter().any(|a| a == "--probe") {
        run_probe(&root);
        return;
    }

    if args.iter().any(|a| a == "--status") {
        let cfg = AppConfig::load(&root);
        let addr = format!("127.0.0.1:{}", cfg.studio_port);
        if let Ok(mut stream) = std::net::TcpStream::connect(&addr) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = std::io::Write::write_all(
                &mut stream,
                b"GET /api/state HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            );
            let mut resp = String::new();
            let _ = std::io::Read::read_to_string(&mut stream, &mut resp);
            if let Some(body) = resp.split("\r\n\r\n").nth(1) {
                if let Ok(mut val) = serde_json::from_str::<serde_json::Value>(body) {
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("schema".into(), serde_json::json!("runa.panel.status.v1"));
                        obj.insert("app".into(), serde_json::json!("runa-panel"));
                        obj.insert("version".into(), serde_json::json!(env!("CARGO_PKG_VERSION")));
                        obj.insert("running".into(), serde_json::json!(true));
                    }
                    println!("{}", serde_json::to_string_pretty(&val).unwrap_or_else(|_| body.to_string()));
                    return;
                }
                println!("{}", body);
                return;
            }
        }
        let offline = serde_json::json!({
            "schema": "runa.panel.status.v1",
            "app": "runa-panel",
            "version": env!("CARGO_PKG_VERSION"),
            "running": false,
            "studio_port": cfg.studio_port,
        });
        println!("{}", serde_json::to_string_pretty(&offline).unwrap_or_default());
        return;
    }

    if args.iter().any(|a| a == "--studio-only") {
        let port = args
            .iter()
            .position(|a| a == "--port")
            .and_then(|i| args.get(i + 1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(18794);
        ensure_default_scenes(&root);
        let mut cfg = AppConfig::load(&root);
        if let Some(pos) = args.iter().position(|a| a == "--scene") {
            if let Some(sc) = args.get(pos + 1) {
                cfg.active_scene = sc.clone();
            }
        }
        if args.iter().any(|a| a == "--unpaused") {
            cfg.paused = false;
        }
        let mut collector = TelemetryCollector::new(&root);
        thread::sleep(Duration::from_millis(250));
        let mut snap = collector.sample();
        snap.cpu_temp_history = (0..60)
            .map(|i| {
                let base = snap.cpu_temp_c.unwrap_or(52.0);
                base - 2.5 + ((i as f32 * 0.22).sin() * 3.8) + ((i as f32 * 0.08).cos() * 1.6)
            })
            .collect();
        if snap.cpu_temp_c.is_none() {
            snap.cpu_temp_c = Some(52.0);
            snap.cpu_power_w = Some(58.0);
        }
        snap.gpu_temp_history = (0..60)
            .map(|i| {
                let base = snap.gpu_temp_c.unwrap_or(44.0);
                base - 1.5 + ((i as f32 * 0.16).cos() * 2.5) + ((i as f32 * 0.06).sin() * 1.4)
            })
            .collect();
        let shared = Arc::new(SharedStudioState {
            cfg: Mutex::new(cfg),
            last_snap: Mutex::new(snap),
            connected: Mutex::new(true),
            firmware: Mutex::new("turzx_0001_0008".into()),
            pawnio: Mutex::new(collector.has_pawnio()),
            nvml: Mutex::new(collector.has_nvml()),
            read_only_config: true,
        });
        let (tx, _rx) = mpsc::channel::<TrayCommand>();
        spawn_studio_server(root.clone(), port, Arc::clone(&shared), tx);
        println!("STUDIO_PREVIEW_READY http://127.0.0.1:{}", port);
        let _ = std::io::stdout().flush();
        loop {
            thread::sleep(Duration::from_secs(60));
        }
    }

    if let Some(pos) = args.iter().position(|a| a == "--import-video") {
        let src = args.get(pos + 1).map(PathBuf::from).unwrap_or_default();
        let name = args
            .iter()
            .position(|a| a == "--name")
            .and_then(|i| args.get(i + 1))
            .cloned()
            .unwrap_or_else(|| "Custom Scene".into());
        let layout = args
            .iter()
            .position(|a| a == "--layout")
            .and_then(|i| args.get(i + 1))
            .map(|s| match s.as_str() {
                "baroque_four" => SceneLayout::BaroqueFour,
                "cinema_strip" => SceneLayout::CinemaStrip,
                _ => SceneLayout::EditorialRight,
            })
            .unwrap_or(SceneLayout::EditorialRight);
        match import_media_as_scene(&root, &src, &name, layout, "crop_full", 30) {
            Ok(spec) => println!("IMPORT OK: id={} ({})", spec.id, spec.name),
            Err(e) => {
                eprintln!("IMPORT ERROR: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    if !acquire_single_instance() {
        return;
    }

    let cfg = AppConfig::load(&root);
    let studio_port = cfg.studio_port;
    let shared = Arc::new(SharedStudioState {
        cfg: Mutex::new(cfg),
        last_snap: Mutex::new(TelemetrySnapshot::default()),
        connected: Mutex::new(false),
        firmware: Mutex::new(String::new()),
        pawnio: Mutex::new(false),
        nvml: Mutex::new(false),
        read_only_config: false,
    });

    let (tx, rx) = mpsc::channel::<TrayCommand>();
    spawn_studio_server(root.clone(), studio_port, Arc::clone(&shared), tx.clone());

    let worker_root = root.clone();
    let worker_shared = Arc::clone(&shared);
    let worker = thread::spawn(move || {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            panel_worker_loop(worker_root, worker_shared, rx);
        }));
    });

    tray::run_tray_loop(root, tx, shared);
    let _ = worker.join();
}
