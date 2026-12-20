//! Zero-dependency loopback HTTP Scene Studio (http://127.0.0.1:8794).
//! Operate-mode hardware control UI aligned with the Runa Suite Obsidian OLED
//! visual language (#06070D/#0D0F1A/#131626 + Electric Azure #38BDF8/#2BEEF6).

use crate::config::{AppConfig, Orientation};
use crate::render::HudRenderer;
use crate::scene::{
    assets_themes_dir, delete_scene, import_media_as_scene, is_protected_scene, list_scenes,
    load_scene, sanitize_slug, save_scene, SceneLayout, SceneSpec,
};
use crate::sensors::TelemetrySnapshot;
use crate::tray::TrayCommand;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeStatus {
    pub connected: bool,
    pub firmware: String,
    pub pawnio: bool,
    pub nvml: bool,
    pub active_scene: String,
    pub brightness: u8,
    pub orientation: Orientation,
    pub refresh_ms: u64,
    pub sleep_with_display: bool,
    pub cycle_minutes: u32,
    pub paused: bool,
    pub cpu_name: String,
    pub cpu_temp: Option<f32>,
    pub cpu_load: f32,
    pub cpu_clock: f32,
    pub cpu_watts: Option<f32>,
    pub gpu_name: String,
    pub gpu_temp: Option<f32>,
    pub gpu_load: f32,
    pub gpu_vram: f32,
    pub gpu_vram_total: f32,
    pub gpu_watts: f32,
    pub gpu_fan: u32,
    pub gpu_clock_mhz: u32,
    pub ram_pct: f32,
    pub ram_used: f32,
    pub ram_total: f32,
    pub disk_c_pct: f32,
    pub disk_c_free_gb: f32,
    pub net_rx_mb_s: f32,
    pub net_tx_mb_s: f32,
}

pub struct SharedStudioState {
    pub cfg: Mutex<AppConfig>,
    pub last_snap: Mutex<TelemetrySnapshot>,
    pub connected: Mutex<bool>,
    pub firmware: Mutex<String>,
    pub pawnio: Mutex<bool>,
    pub nvml: Mutex<bool>,
    pub read_only_config: bool,
}

#[derive(Deserialize)]
struct ConfigPatch {
    active_scene: Option<String>,
    brightness: Option<u8>,
    orientation: Option<Orientation>,
    refresh_ms: Option<u64>,
    sleep_with_display: Option<bool>,
    cycle_minutes: Option<u32>,
    paused: Option<bool>,
}

#[derive(Deserialize)]
struct ImportReq {
    source_path: String,
    name: String,
    layout: SceneLayout,
    fit_mode: String,
    max_seconds: Option<u32>,
}

pub fn spawn_studio_server(
    root: PathBuf,
    port: u16,
    shared: Arc<SharedStudioState>,
    tx: Sender<TrayCommand>,
) {
    thread::spawn(move || {
        let addr = format!("127.0.0.1:{}", port);
        let listener = match TcpListener::bind(&addr) {
            Ok(l) => l,
            Err(_) => return,
        };
        let renderer = match HudRenderer::new() {
            Ok(r) => Arc::new(r),
            Err(_) => return,
        };
        for stream in listener.incoming().flatten() {
            let root_c = root.clone();
            let shared_c = Arc::clone(&shared);
            let tx_c = tx.clone();
            let rend_c = Arc::clone(&renderer);
            thread::spawn(move || {
                let _ = handle_client(stream, &root_c, &shared_c, &tx_c, &rend_c);
            });
        }
    });
}

struct HttpRequest {
    method: String,
    path: String,
    query: String,
    host: Option<String>,
    origin: Option<String>,
    sec_fetch_site: Option<String>,
    body: Vec<u8>,
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    let without_port = if let Some(rest) = h.strip_prefix("[::1]") {
        if rest.is_empty() || rest.starts_with(':') {
            return true;
        }
        return false;
    } else {
        h.split(':').next().unwrap_or("")
    };
    matches!(without_port, "127.0.0.1" | "localhost")
}

fn is_allowed_loopback_request(req: &HttpRequest) -> bool {
    if let Some(ref host) = req.host {
        if !is_loopback_host(host) {
            return false;
        }
    }
    if req.method != "GET" && req.method != "HEAD" {
        if let Some(ref sfs) = req.sec_fetch_site {
            let v = sfs.trim().to_ascii_lowercase();
            if v != "same-origin" && v != "same-site" && v != "none" {
                return false;
            }
        }
        if let Some(ref origin) = req.origin {
            let stripped = origin
                .trim()
                .trim_start_matches("http://")
                .trim_start_matches("https://");
            if !is_loopback_host(stripped) {
                return false;
            }
        }
    }
    true
}

fn read_http_request(stream: &mut TcpStream) -> std::io::Result<Option<HttpRequest>> {
    let mut raw = Vec::with_capacity(8192);
    let mut tmp = [0u8; 8192];
    let header_end;
    loop {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Ok(None);
        }
        raw.extend_from_slice(&tmp[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if raw.len() > 65536 {
            return Ok(None);
        }
    }

    let hdr_str = String::from_utf8_lossy(&raw[..header_end]);
    let first_line = hdr_str.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (raw_target.to_string(), String::new()),
    };

    let mut host = None;
    let mut origin = None;
    let mut sec_fetch_site = None;
    let mut content_len = 0usize;

    for line in hdr_str.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let val = v.trim();
            if k.eq_ignore_ascii_case("content-length") {
                content_len = val.parse::<usize>().unwrap_or(0).min(120 * 1024 * 1024);
            } else if k.eq_ignore_ascii_case("host") {
                host = Some(val.to_string());
            } else if k.eq_ignore_ascii_case("origin") {
                origin = Some(val.to_string());
            } else if k.eq_ignore_ascii_case("sec-fetch-site") {
                sec_fetch_site = Some(val.to_string());
            }
        }
    }

    let mut body = Vec::with_capacity(content_len);
    body.extend_from_slice(&raw[header_end..]);
    while body.len() < content_len {
        let need = (content_len - body.len()).min(65536);
        let mut chunk = vec![0u8; need];
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_len);

    Ok(Some(HttpRequest {
        method,
        path,
        query,
        host,
        origin,
        sec_fetch_site,
        body,
    }))
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(url_decode(v));
            }
        }
    }
    None
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn handle_client(
    mut stream: TcpStream,
    root: &Path,
    shared: &SharedStudioState,
    tx: &Sender<TrayCommand>,
    renderer: &HudRenderer,
) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(30)));
    let req = match read_http_request(&mut stream)? {
        Some(r) => r,
        None => return Ok(()),
    };

    if !is_allowed_loopback_request(&req) {
        return write_response(&mut stream, "403 Forbidden", "text/plain", b"Forbidden");
    }

    let body_str = String::from_utf8_lossy(&req.body);

    // Scene thumbnail route: GET /api/thumb/<scene_id>
    if req.method == "GET" && req.path.starts_with("/api/thumb/") {
        let id = sanitize_slug(req.path.trim_start_matches("/api/thumb/").trim_end_matches(".png"));
        let sc = load_scene(root, &id);
        if let Some(img_name) = &sc.preview_image {
            let p = assets_themes_dir(root).join(img_name);
            if let Ok(bytes) = std::fs::read(&p) {
                return write_response(&mut stream, "200 OK", "image/png", &bytes);
            }
        }
        // Procedural / vector scenes without static PNG generate a crisp live thumbnail
        let snap = shared.last_snap.lock().unwrap().clone();
        if let Ok(bytes) = renderer.render_preview_png_bytes(root, &sc, &snap) {
            return write_response(&mut stream, "200 OK", "image/png", &bytes);
        }
        return write_response(&mut stream, "404 Not Found", "text/plain", b"No thumb");
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => {
            write_response(&mut stream, "200 OK", "text/html; charset=utf-8", STUDIO_HTML.as_bytes())
        }
        ("GET", "/api/icon.svg") => {
            write_response(&mut stream, "200 OK", "image/svg+xml", BRAND_ICON_SVG.as_bytes())
        }
        ("GET", "/api/state") => {
            let cfg = shared.cfg.lock().unwrap().clone();
            let snap = shared.last_snap.lock().unwrap().clone();
            let st = RuntimeStatus {
                connected: *shared.connected.lock().unwrap(),
                firmware: shared.firmware.lock().unwrap().clone(),
                pawnio: *shared.pawnio.lock().unwrap(),
                nvml: *shared.nvml.lock().unwrap(),
                active_scene: cfg.active_scene,
                brightness: cfg.brightness,
                orientation: cfg.orientation,
                refresh_ms: cfg.refresh_ms,
                sleep_with_display: cfg.sleep_with_display,
                cycle_minutes: cfg.cycle_minutes,
                paused: cfg.paused,
                cpu_name: snap.cpu_name,
                cpu_temp: snap.cpu_temp_c,
                cpu_load: snap.cpu_load_pct,
                cpu_clock: snap.cpu_clock_ghz,
                cpu_watts: snap.cpu_power_w,
                gpu_name: snap.gpu_name,
                gpu_temp: snap.gpu_temp_c,
                gpu_load: snap.gpu_load_pct,
                gpu_vram: snap.gpu_vram_used_gb,
                gpu_vram_total: snap.gpu_vram_total_gb,
                gpu_watts: snap.gpu_power_w,
                gpu_fan: snap.gpu_fan_pct,
                gpu_clock_mhz: snap.gpu_clock_mhz,
                ram_pct: snap.ram_pct,
                ram_used: snap.ram_used_gb,
                ram_total: snap.ram_total_gb,
                disk_c_pct: snap.disk_c_pct,
                disk_c_free_gb: snap.disk_c_free_gb,
                net_rx_mb_s: snap.net_rx_mb_s,
                net_tx_mb_s: snap.net_tx_mb_s,
            };
            let scenes = list_scenes(root);
            let protected: Vec<String> = scenes
                .iter()
                .filter(|s| is_protected_scene(&s.id))
                .map(|s| s.id.clone())
                .collect();
            let payload = serde_json::json!({
                "schema": "runa.panel.status.v1",
                "version": env!("CARGO_PKG_VERSION"),
                "status": st,
                "scenes": scenes,
                "protected_scenes": protected
            });
            let bytes = serde_json::to_vec(&payload).unwrap_or_default();
            write_response(&mut stream, "200 OK", "application/json", &bytes)
        }
        ("GET", "/api/preview.png") => {
            let cfg = shared.cfg.lock().unwrap().clone();
            let snap = shared.last_snap.lock().unwrap().clone();
            let target_id = query_param(&req.query, "scene")
                .map(|s| sanitize_slug(&s))
                .filter(|s| !s.is_empty())
                .unwrap_or(cfg.active_scene);
            let scene = load_scene(root, &target_id);
            match renderer.render_preview_png_bytes(root, &scene, &snap) {
                Ok(png) => write_response(&mut stream, "200 OK", "image/png", &png),
                Err(e) => write_response(&mut stream, "500 Internal Server Error", "text/plain", e.as_bytes()),
            }
        }
        ("POST", "/api/config") => match serde_json::from_str::<ConfigPatch>(&body_str) {
            Ok(patch) => {
                let mut cfg = shared.cfg.lock().unwrap();
                let mut scene_changed = false;
                let mut settings_changed = false;
                if let Some(sc) = patch.active_scene {
                    let clean_id = sanitize_slug(&sc);
                    if !clean_id.is_empty() && cfg.active_scene != clean_id {
                        cfg.active_scene = clean_id;
                        scene_changed = true;
                    }
                }
                if let Some(b) = patch.brightness {
                    cfg.brightness = b.min(100);
                    settings_changed = true;
                }
                if let Some(o) = patch.orientation {
                    cfg.orientation = o;
                    settings_changed = true;
                }
                if let Some(r) = patch.refresh_ms {
                    cfg.refresh_ms = r.clamp(500, 5000);
                    settings_changed = true;
                }
                if let Some(s) = patch.sleep_with_display {
                    cfg.sleep_with_display = s;
                }
                if let Some(c) = patch.cycle_minutes {
                    cfg.cycle_minutes = c.min(120);
                }
                if let Some(p) = patch.paused {
                    cfg.paused = p;
                    settings_changed = true;
                }
                if !shared.read_only_config {
                    let _ = cfg.save(root);
                }
                drop(cfg);
                if scene_changed {
                    let _ = tx.send(TrayCommand::ReloadScene);
                } else if settings_changed {
                    let _ = tx.send(TrayCommand::ApplySettings);
                }
                write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#)
            }
            Err(e) => write_response(&mut stream, "400 Bad Request", "text/plain", e.to_string().as_bytes()),
        },
        ("POST", "/api/scene") => match serde_json::from_str::<SceneSpec>(&body_str) {
            Ok(spec) => match save_scene(root, &spec) {
                Ok(()) => {
                    let _ = tx.send(TrayCommand::ReloadScene);
                    write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#)
                }
                Err(e) => write_response(&mut stream, "400 Bad Request", "text/plain", e.as_bytes()),
            },
            Err(e) => write_response(&mut stream, "400 Bad Request", "text/plain", e.to_string().as_bytes()),
        },
        ("POST", "/api/delete-scene") => {
            #[derive(Deserialize)]
            struct DelReq {
                id: String,
            }
            match serde_json::from_str::<DelReq>(&body_str) {
                Ok(del) => match delete_scene(root, &del.id) {
                    Ok(()) => {
                        let _ = tx.send(TrayCommand::ReloadScene);
                        write_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#)
                    }
                    Err(e) => write_response(&mut stream, "400 Bad Request", "text/plain", e.as_bytes()),
                },
                Err(e) => write_response(&mut stream, "400 Bad Request", "text/plain", e.to_string().as_bytes()),
            }
        }
        // Drag-and-drop direct media upload from browser: POST /api/upload?name=...&layout=...&fit=...&ext=mp4&max_sec=35
        ("POST", "/api/upload") => {
            if req.body.is_empty() {
                return write_response(&mut stream, "400 Bad Request", "text/plain", b"Arquivo vazio");
            }
            let name = query_param(&req.query, "name").unwrap_or_else(|| "Nova Cena".into());
            let ext = query_param(&req.query, "ext")
                .map(|s| sanitize_slug(&s))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "mp4".into());
            let fit = query_param(&req.query, "fit").unwrap_or_else(|| "crop_full".into());
            let max_sec = query_param(&req.query, "max_sec")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(35)
                .clamp(5, 60);
            let layout = match query_param(&req.query, "layout").as_deref() {
                Some("baroque_four") => SceneLayout::BaroqueFour,
                Some("cinema_strip") => SceneLayout::CinemaStrip,
                _ => SceneLayout::EditorialRight,
            };

            let tmp_dir = root.join("local").join("uploads");
            let _ = std::fs::create_dir_all(&tmp_dir);
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let tmp_path = tmp_dir.join(format!(
                "upload_{}_{}_{}.{}",
                sanitize_slug(&name),
                std::process::id(),
                ts,
                ext
            ));
            if let Err(e) = std::fs::write(&tmp_path, &req.body) {
                return write_response(&mut stream, "500 Internal Server Error", "text/plain", e.to_string().as_bytes());
            }
            let res = import_media_as_scene(root, &tmp_path, &name, layout, &fit, max_sec);
            let _ = std::fs::remove_file(&tmp_path);
            match res {
                Ok(spec) => {
                    {
                        let mut cfg = shared.cfg.lock().unwrap();
                        cfg.active_scene = spec.id.clone();
                        if !shared.read_only_config {
                            let _ = cfg.save(root);
                        }
                    }
                    let _ = tx.send(TrayCommand::ReloadScene);
                    let resp = serde_json::to_vec(&spec).unwrap_or_default();
                    write_response(&mut stream, "200 OK", "application/json", &resp)
                }
                Err(e) => write_response(&mut stream, "400 Bad Request", "text/plain", e.as_bytes()),
            }
        }
        ("POST", "/api/import") => match serde_json::from_str::<ImportReq>(&body_str) {
            Ok(imp) => match import_media_as_scene(
                root,
                Path::new(imp.source_path.trim().trim_matches('"')),
                &imp.name,
                imp.layout,
                &imp.fit_mode,
                imp.max_seconds.unwrap_or(35),
            ) {
                Ok(spec) => {
                    {
                        let mut cfg = shared.cfg.lock().unwrap();
                        cfg.active_scene = spec.id.clone();
                        if !shared.read_only_config {
                            let _ = cfg.save(root);
                        }
                    }
                    let _ = tx.send(TrayCommand::ReloadScene);
                    let resp = serde_json::to_vec(&spec).unwrap_or_default();
                    write_response(&mut stream, "200 OK", "application/json", &resp)
                }
                Err(e) => write_response(&mut stream, "400 Bad Request", "text/plain", e.as_bytes()),
            },
            Err(e) => write_response(&mut stream, "400 Bad Request", "text/plain", e.to_string().as_bytes()),
        },
        _ => write_response(&mut stream, "404 Not Found", "text/plain", b"Not Found"),
    }
}

fn write_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) -> std::io::Result<()> {
    let hdr = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    stream.write_all(hdr.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

const BRAND_ICON_SVG: &str = include_str!("../assets/icons/runa-panel.svg");

// Runa Suite Obsidian OLED Operate UI (#06070D/#0D0F1A/#131626 + Electric Azure #38BDF8/#2BEEF6)
const STUDIO_HTML: &str = r##"<!doctype html>
<html lang="pt-BR">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>RunaPanel Studio</title>
<link rel="icon" type="image/svg+xml" href="/api/icon.svg" />
<style>
  :root {
    --bg: #06070d;
    --rail: #0d0f1a;
    --panel: #101322;
    --panel-elev: #131626;
    --panel-hover: #191e34;
    --line: rgba(148, 163, 184, 0.14);
    --line-strong: rgba(148, 163, 184, 0.28);
    --ink: #f8fafc;
    --ink-2: #b8c2d9;
    --ink-3: #9aa4bc;
    --accent: #38bdf8;
    --accent-bright: #2beef6;
    --accent-dim: rgba(56, 189, 248, 0.12);
    --accent-border: rgba(56, 189, 248, 0.52);
    --ink-on-accent: #06070d;
    --ok: #34d399;
    --warn: #f59e0b;
    --err: #f43f5e;
    --focus: 0 0 0 2px #06070d, 0 0 0 4px #fab6fa;
    --radius: 10px;
  }
  * { box-sizing: border-box; }
  ::selection { background: var(--accent); color: var(--ink-on-accent); }
  html { color-scheme: dark; }
  body {
    margin: 0;
    font-family: "Segoe UI", system-ui, -apple-system, sans-serif;
    font-size: 13.5px;
    background: var(--bg);
    color: var(--ink);
    line-height: 1.45;
    font-variant-numeric: tabular-nums;
    -webkit-font-smoothing: antialiased;
  }
  button, input, select { font: inherit; color: inherit; }
  button:focus-visible, input:focus-visible, select:focus-visible { outline: none; box-shadow: var(--focus); }
  @media (prefers-reduced-motion: reduce) {
    *, *::before, *::after { transition-duration: 0.01ms !important; animation-duration: 0.01ms !important; }
  }

  /* Topbar */
  .topbar {
    height: 56px;
    padding: 0 24px;
    background: var(--rail);
    border-bottom: 1px solid var(--line);
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    position: sticky;
    top: 0;
    z-index: 20;
  }
  .brand { display: flex; align-items: center; gap: 11px; }
  .brand img { width: 28px; height: 28px; display: block; flex-shrink: 0; }
  .brand-name { font-weight: 600; font-size: 15px; letter-spacing: -0.01em; color: var(--ink); }
  .brand-ver {
    font-size: 11px; font-weight: 600; color: var(--accent);
    background: var(--accent-dim); border: 1px solid rgba(56,189,248,0.28);
    padding: 2px 7px; border-radius: 99px;
  }
  .status-strip { display: flex; align-items: center; gap: 18px; font-size: 12.5px; color: var(--ink-3); }
  .telem-inline { display: flex; gap: 14px; align-items: center; }
  .telem-chip {
    display: inline-flex; align-items: center; gap: 6px;
    padding: 4px 10px; border-radius: 6px; background: var(--panel); border: 1px solid var(--line);
  }
  .telem-chip b { color: var(--ink); font-weight: 600; }
  .status-pill {
    display: inline-flex; align-items: center; gap: 8px;
    padding: 5px 11px; border-radius: 99px;
    background: var(--panel-elev); border: 1px solid var(--line);
    color: var(--ink); font-weight: 500; font-size: 12.5px;
  }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--ok); flex-shrink: 0; }
  .dot.paused { background: var(--warn); }
  .dot.off { background: var(--err); }

  /* Hardware preview stage */
  .stage-wrap {
    padding: 20px 24px 22px;
    border-bottom: 1px solid var(--line);
    background: radial-gradient(ellipse 65% 110% at 50% 0%, rgba(56,189,248,0.06) 0%, rgba(6,7,13,0) 70%), var(--bg);
  }
  .stage-inner { max-width: 1240px; margin: 0 auto; }
  .stage-bar {
    margin-bottom: 12px;
    display: flex;
    justify-content: space-between;
    align-items: center;
    flex-wrap: wrap;
    gap: 12px;
  }
  .stage-meta { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
  .stage-meta strong { color: var(--ink); font-size: 14px; font-weight: 600; }
  .hw-pills { display: inline-flex; gap: 6px; flex-wrap: wrap; }
  .hw-pill {
    display: inline-flex; align-items: center; gap: 5px;
    padding: 3px 8px; border-radius: 5px; font-size: 11.5px; color: var(--ink-2);
    background: var(--rail); border: 1px solid var(--line);
  }
  .hw-pill i { width: 6px; height: 6px; border-radius: 50%; background: var(--ok); display: inline-block; }
  .hw-pill.off i { background: var(--ink-3); opacity: 0.45; }
  .stage-controls { display: flex; align-items: center; gap: 8px; }
  .seg {
    display: inline-flex; background: var(--rail); border: 1px solid var(--line);
    border-radius: 7px; padding: 2px; gap: 2px;
  }
  .seg button {
    background: transparent; border: 0; border-radius: 5px;
    padding: 4px 10px; font-size: 12px; color: var(--ink-3);
    cursor: pointer; transition: background 160ms ease, color 160ms ease;
  }
  .seg button:hover { color: var(--ink); }
  .seg button.active { background: var(--panel-hover); color: var(--accent-bright); font-weight: 600; }

  .bezel-outer {
    display: flex;
    justify-content: center;
    transition: all 220ms cubic-bezier(.22,1,.36,1);
  }
  .bezel {
    position: relative;
    width: 100%;
    background: linear-gradient(180deg, #1b2030 0%, #10131e 100%);
    padding: 10px 12px;
    border-radius: 12px;
    border: 1px solid rgba(255,255,255,0.12);
    box-shadow: 0 22px 48px rgba(0,0,0,0.68), inset 0 1px 0 rgba(255,255,255,0.14);
    transition: width 220ms cubic-bezier(.22,1,.36,1), background 180ms ease;
  }
  .bezel.silver {
    background: linear-gradient(180deg, #eef1f6 0%, #d9dfe8 100%);
    border-color: rgba(255,255,255,0.75);
    box-shadow: 0 20px 44px rgba(0,0,0,0.58), inset 0 1px 0 rgba(255,255,255,0.95);
  }
  .bezel.desk-sim { width: 470px; }
  .screen-frame {
    position: relative;
    border-radius: 3px;
    overflow: hidden;
    background: #06070d;
    border: 1px solid rgba(0,0,0,0.55);
  }
  .screen-frame img {
    width: 100%;
    height: auto;
    display: block;
    aspect-ratio: 4/1;
    transition: opacity 200ms ease, filter 200ms ease;
  }
  .screen-frame.is-paused img { opacity: 0.24; filter: grayscale(0.45); }
  .pause-veil {
    display: none;
    position: absolute;
    inset: 0;
    align-items: center;
    justify-content: center;
    gap: 14px;
    background: rgba(6, 7, 13, 0.42);
  }
  .screen-frame.is-paused .pause-veil { display: flex; }
  .pause-tag {
    display: inline-flex; align-items: center; gap: 8px;
    padding: 7px 14px; border-radius: 99px;
    background: rgba(13, 15, 26, 0.92); border: 1px solid rgba(245, 158, 11, 0.5);
    color: var(--ink); font-size: 13px; font-weight: 600;
  }
  .pause-tag i { width: 8px; height: 8px; border-radius: 50%; background: var(--warn); }
  .pause-resume-btn {
    padding: 7px 14px; border-radius: 7px; border: 0;
    background: var(--accent); color: var(--ink-on-accent);
    font-weight: 600; font-size: 12.5px; cursor: pointer;
    transition: filter 150ms ease;
  }
  .pause-resume-btn:hover { filter: brightness(1.08); }

  /* Main 2-column Operate workspace */
  .workspace {
    max-width: 1288px;
    margin: 0 auto;
    padding: 22px 24px 32px;
    display: grid;
    grid-template-columns: 1.2fr 0.95fr;
    gap: 24px;
    align-items: start;
  }
  @media (max-width: 980px) {
    .workspace { grid-template-columns: 1fr; }
    .telem-inline { display: none; }
  }

  .pane-head {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    margin-bottom: 12px;
  }
  .pane-head h2 { margin: 0; font-size: 14.5px; font-weight: 600; color: var(--ink); letter-spacing: -0.01em; }
  .pane-head span { font-size: 12px; color: var(--ink-3); }

  /* Scene thumbnail gallery */
  .gallery { display: grid; grid-template-columns: 1fr; gap: 10px; margin-bottom: 22px; }
  .scene-item {
    display: grid;
    grid-template-columns: 196px 1fr auto;
    gap: 14px;
    align-items: center;
    padding: 9px 12px 9px 9px;
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: var(--radius);
    cursor: pointer;
    transition: border-color 160ms ease, background 160ms ease;
  }
  .scene-item:hover { background: var(--panel-hover); border-color: var(--line-strong); }
  .scene-item.active { border-color: var(--accent-border); background: var(--accent-dim); }
  .scene-thumb {
    width: 196px; height: 49px; border-radius: 5px; object-fit: cover;
    background: #06070d; border: 1px solid var(--line); display: block;
  }
  .scene-info { min-width: 0; }
  .scene-info b {
    display: block; font-size: 13.5px; font-weight: 600; color: var(--ink);
    margin-bottom: 3px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }
  .scene-meta { display: flex; gap: 6px; align-items: center; font-size: 11.5px; color: var(--ink-3); }
  .scene-tag {
    padding: 1px 6px; border-radius: 4px; background: var(--rail);
    border: 1px solid var(--line); color: var(--ink-2); font-size: 11px;
  }
  .badge-on {
    font-size: 11px; font-weight: 600; color: var(--accent-bright); padding: 3px 9px;
    background: rgba(56, 189, 248, 0.14); border: 1px solid var(--accent-border); border-radius: 99px;
  }

  /* Drag-and-drop importer */
  .dropzone {
    border: 1.5px dashed var(--line-strong);
    border-radius: var(--radius);
    padding: 16px;
    background: var(--panel);
    transition: border-color 160ms ease, background 160ms ease;
  }
  .dropzone.dragover { border-color: var(--accent); background: var(--accent-dim); }
  .drop-prompt {
    display: flex; align-items: center; gap: 13px; cursor: pointer;
    padding-bottom: 13px; margin-bottom: 13px; border-bottom: 1px solid var(--line);
  }
  .drop-icon {
    width: 38px; height: 38px; border-radius: 8px;
    background: var(--accent-dim); border: 1px solid rgba(56,189,248,0.28);
    display: flex; align-items: center; justify-content: center; color: var(--accent); flex-shrink: 0;
  }
  .drop-prompt b { display: block; font-size: 13.5px; color: var(--ink); }
  .drop-prompt small { color: var(--ink-3); font-size: 12px; }

  /* Right inspector */
  .inspector {
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: var(--radius);
    overflow: hidden;
  }
  .tabs { display: flex; border-bottom: 1px solid var(--line); background: var(--rail); }
  .tabs button {
    flex: 1; background: transparent; border: 0; border-bottom: 2px solid transparent;
    padding: 12px 14px; font-size: 13px; font-weight: 500; color: var(--ink-3);
    cursor: pointer; transition: color 160ms ease, border-color 160ms ease;
  }
  .tabs button:hover { color: var(--ink); }
  .tabs button.active { color: var(--ink); border-bottom-color: var(--accent); font-weight: 600; }
  .tab-body { padding: 18px; }
  .tab-body.hidden { display: none; }

  .field { margin-bottom: 15px; }
  .field > label { display: flex; justify-content: space-between; font-size: 12px; color: var(--ink-2); margin-bottom: 6px; }
  .field > label strong { color: var(--accent-bright); font-weight: 600; }
  input[type=text], input[type=number], select {
    width: 100%; height: 36px; padding: 0 10px;
    background: var(--bg); border: 1px solid var(--line); border-radius: 7px; font-size: 13px;
    color: var(--ink);
  }
  input[type=text]:hover, input[type=number]:hover, select:hover { border-color: var(--line-strong); }
  input[type=range] { width: 100%; accent-color: var(--accent); cursor: pointer; margin: 4px 0; }
  .row2 { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
  .row3 { display: grid; grid-template-columns: 1fr 1fr 90px; gap: 10px; }

  .presets { display: grid; grid-template-columns: repeat(5, 1fr); gap: 6px; margin-top: 7px; }
  .presets button {
    background: var(--bg); border: 1px solid var(--line); border-radius: 6px;
    padding: 5px 0; font-size: 12px; color: var(--ink-3); cursor: pointer;
    transition: border-color 150ms ease, color 150ms ease, background 150ms ease;
  }
  .presets button:hover { border-color: var(--line-strong); color: var(--ink); }
  .presets button.active { border-color: var(--accent-border); background: var(--accent-dim); color: var(--accent-bright); font-weight: 600; }

  .seg-full { display: grid; grid-auto-flow: column; grid-auto-columns: 1fr; width: 100%; }
  .seg-full button { padding: 6px 8px; text-align: center; }

  /* Custom switches */
  .switch-row {
    display: flex; align-items: center; justify-content: space-between;
    padding: 9px 11px; border-radius: 7px; background: var(--rail); border: 1px solid var(--line);
    cursor: pointer; font-size: 12.5px; color: var(--ink-2);
  }
  .switch-row:hover { border-color: var(--line-strong); color: var(--ink); }
  .switch-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; margin-bottom: 16px; }
  .switch {
    position: relative; width: 34px; height: 19px; flex-shrink: 0;
  }
  .switch input { opacity: 0; width: 0; height: 0; position: absolute; }
  .switch span {
    position: absolute; inset: 0; background: var(--panel-hover); border: 1px solid var(--line-strong);
    border-radius: 99px; transition: background 160ms ease, border-color 160ms ease;
  }
  .switch span::after {
    content: ""; position: absolute; top: 2px; left: 2px; width: 13px; height: 13px;
    border-radius: 50%; background: var(--ink-2); transition: transform 160ms ease, background 160ms ease;
  }
  .switch input:checked + span { background: var(--accent); border-color: var(--accent); }
  .switch input:checked + span::after { transform: translateX(15px); background: var(--ink-on-accent); }
  .switch input:focus-visible + span { box-shadow: var(--focus); }

  /* Telemetry summary inside inspector */
  .sensor-divider { height: 1px; background: var(--line); margin: 18px 0 14px; }
  .sensor-title { font-size: 12px; font-weight: 600; color: var(--ink-2); margin-bottom: 10px; display: flex; justify-content: space-between; }
  .sensor-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
  .sensor-row {
    padding: 8px 10px; border-radius: 7px; background: var(--rail); border: 1px solid var(--line);
    display: flex; flex-direction: column; gap: 2px;
  }
  .sensor-row small { font-size: 11px; color: var(--ink-3); }
  .sensor-row b { font-size: 13.5px; color: var(--ink); font-weight: 600; }
  .sensor-row span { font-size: 11.5px; color: var(--ink-2); }

  /* Layout visual cards & palette presets */
  .layout-cards { display: grid; grid-template-columns: repeat(3, 1fr); gap: 8px; }
  .lcard {
    background: var(--bg); border: 1px solid var(--line); border-radius: 7px;
    padding: 8px 6px; cursor: pointer; text-align: center;
    transition: border-color 150ms ease, background 150ms ease;
  }
  .lcard:hover { border-color: var(--line-strong); }
  .lcard.active { border-color: var(--accent-border); background: var(--accent-dim); }
  .lcard svg { width: 100%; height: 28px; display: block; margin-bottom: 5px; }
  .lcard span { font-size: 11.5px; color: var(--ink-2); display: block; }
  .lcard.active span { color: var(--accent-bright); font-weight: 600; }

  .pal-presets { display: grid; grid-template-columns: repeat(4, 1fr); gap: 6px; margin-bottom: 10px; }
  .pal-presets button {
    background: var(--bg); border: 1px solid var(--line); border-radius: 6px;
    padding: 5px 4px; font-size: 11.5px; color: var(--ink-2); cursor: pointer;
  }
  .pal-presets button:hover { border-color: var(--line-strong); color: var(--ink); }

  .swatches { display: grid; grid-template-columns: repeat(5, 1fr); gap: 8px; }
  .sw { display: flex; flex-direction: column; align-items: center; gap: 4px; font-size: 11px; color: var(--ink-3); }
  .sw input[type=color] {
    width: 100%; height: 32px; border: 1px solid var(--line); border-radius: 6px;
    background: var(--bg); padding: 2px; cursor: pointer;
  }
  .sw code { font-size: 10px; color: var(--ink-3); font-family: ui-monospace, Consolas, monospace; }

  /* Buttons */
  .btn-pri {
    width: 100%; height: 38px; border: 0; border-radius: 7px;
    background: linear-gradient(90deg, var(--accent) 0%, var(--accent-bright) 100%);
    color: var(--ink-on-accent); font-weight: 600; font-size: 13px;
    cursor: pointer; transition: filter 150ms ease, transform 100ms ease;
  }
  .btn-pri:hover { filter: brightness(1.07); }
  .btn-pri:active { transform: translateY(1px); }
  .btn-pri:disabled {
    background: var(--panel-elev);
    color: var(--ink-3);
    border: 1px solid var(--line);
    opacity: 1;
    cursor: not-allowed;
    filter: none;
  }
  .btn-sec {
    width: 100%; height: 37px; border: 1px solid var(--line-strong); border-radius: 7px;
    background: var(--rail); color: var(--ink); font-weight: 500; font-size: 13px; cursor: pointer;
    transition: background 150ms ease, border-color 150ms ease;
  }
  .btn-sec:hover { background: var(--panel-hover); border-color: var(--accent-border); }
  .btn-sec.resume {
    border-color: rgba(245, 158, 11, 0.55); background: rgba(245, 158, 11, 0.12); color: #fcd34d;
  }
  .btn-del {
    background: transparent; border: 1px solid rgba(244,63,94,.38); color: var(--err);
    border-radius: 6px; padding: 4px 9px; font-size: 11.5px; cursor: pointer;
  }
  .btn-del:hover { background: rgba(244,63,94,.14); }
  .feedback { margin-top: 9px; font-size: 12px; min-height: 17px; color: var(--ok); }
  .feedback.err { color: var(--err); }
</style>
</head>
<body>
  <header class="topbar">
    <div class="brand">
      <img src="/api/icon.svg" alt="RunaPanel" />
      <span class="brand-name">RunaPanel Studio</span>
      <span class="brand-ver" id="h-ver">v0.2</span>
    </div>
    <div class="status-strip">
      <div class="telem-inline">
        <span class="telem-chip"><span>CPU</span><b id="h-cpu">--</b></span>
        <span class="telem-chip"><span>GPU</span><b id="h-gpu">--</b></span>
        <span class="telem-chip"><span>RAM</span><b id="h-ram">--</b></span>
      </div>
      <div class="status-pill">
        <span class="dot" id="h-dot"></span>
        <span id="h-conn">Conectando...</span>
      </div>
    </div>
  </header>

  <section class="stage-wrap" aria-label="Preview da tela 8.8 polegadas">
    <div class="stage-inner">
      <div class="stage-bar">
        <div class="stage-meta">
          <strong id="st-scene">Carregando cena...</strong>
          <div class="hw-pills">
            <span class="hw-pill" id="p-usb"><i></i>WinUSB</span>
            <span class="hw-pill" id="p-pawn"><i></i>PawnIO</span>
            <span class="hw-pill" id="p-nvml"><i></i>NVML</span>
          </div>
        </div>
        <div class="stage-controls">
          <div class="seg" role="group" aria-label="Acabamento da moldura">
            <button id="bz-dark" class="active" onclick="setBezel(false)">Obsidian</button>
            <button id="bz-silver" onclick="setBezel(true)">Prata</button>
          </div>
          <div class="seg" role="group" aria-label="Escala do preview">
            <button id="sc-full" class="active" onclick="setScale(false)">Tela cheia</button>
            <button id="sc-desk" onclick="setScale(true)">Simular 1,2 m</button>
          </div>
        </div>
      </div>
      <div class="bezel-outer">
        <div class="bezel" id="bezel">
          <div class="screen-frame" id="screen-frame">
            <img id="preview" src="/api/preview.png" alt="Preview ao vivo da tela 8.8 polegadas" />
            <div class="pause-veil">
              <span class="pause-tag"><i></i>Tela pausada · Brilho 0%</span>
              <button class="pause-resume-btn" onclick="togglePause()">Retomar agora</button>
            </div>
          </div>
        </div>
      </div>
    </div>
  </section>

  <main class="workspace">
    <div>
      <div class="pane-head">
        <h2>Biblioteca de Cenas</h2>
        <span id="sc-count">0 cenas</span>
      </div>
      <div class="gallery" id="gallery"></div>

      <div class="pane-head">
        <h2>Importar Nova Cena</h2>
        <span>H.264 30fps automático via ffmpeg</span>
      </div>
      <div class="dropzone" id="dropzone">
        <input type="file" id="file-in" accept=".mp4,.mkv,.webm,.gif,.png,.jpg,.jpeg,.webp" hidden />
        <div class="drop-prompt" onclick="document.getElementById('file-in').click()">
          <div class="drop-icon">
            <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" y1="3" x2="12" y2="15"/></svg>
          </div>
          <div>
            <b id="file-lbl">Arraste um vídeo ou imagem aqui, ou clique para escolher</b>
            <small>Suporta .mp4, .mkv, .webm, .gif, .png e .jpg (até 120 MB)</small>
          </div>
        </div>
        <div class="field">
          <label for="imp-name">Nome da cena</label>
          <input id="imp-name" type="text" placeholder="Ex: Cyberpunk Neon Loop" />
        </div>
        <div class="row3">
          <div class="field">
            <label for="imp-layout">Estilo de HUD</label>
            <select id="imp-layout">
              <option value="editorial_right">Editorial Direita</option>
              <option value="cinema_strip">Faixa Cinema</option>
              <option value="baroque_four">4 Painéis</option>
            </select>
          </div>
          <div class="field">
            <label for="imp-fit">Enquadramento</label>
            <select id="imp-fit">
              <option value="crop_full">Tela cheia (1920×480)</option>
              <option value="left_feather">Vídeo esquerda + direita escura</option>
            </select>
          </div>
          <div class="field">
            <label for="imp-sec">Loop (s)</label>
            <input id="imp-sec" type="number" min="5" max="60" value="35" />
          </div>
        </div>
        <button class="btn-pri" id="btn-imp" onclick="uploadScene()" disabled>Converter H.264 e Ativar Cena</button>
        <div id="imp-msg" class="feedback"></div>
      </div>
    </div>

    <aside class="inspector">
      <div class="tabs" role="tablist">
        <button id="tb-hw" class="active" role="tab" onclick="showTab('hw')">Painel e Hardware</button>
        <button id="tb-ed" role="tab" onclick="showTab('ed')">Personalizar Cena</button>
      </div>

      <div class="tab-body" id="pane-hw">
        <div class="field">
          <label for="bri"><span>Brilho do painel</span><strong id="bri-val">82%</strong></label>
          <input id="bri" type="range" min="0" max="100" value="82" oninput="onBriInput(this.value)" onchange="patchCfg({brightness:Number(this.value)})" />
          <div class="presets" id="bri-presets">
            <button data-v="25" onclick="setBri(25)">25%</button>
            <button data-v="50" onclick="setBri(50)">50%</button>
            <button data-v="75" onclick="setBri(75)">75%</button>
            <button data-v="85" onclick="setBri(85)">85%</button>
            <button data-v="100" onclick="setBri(100)">100%</button>
          </div>
        </div>

        <div class="row2">
          <div class="field">
            <label>Orientação</label>
            <div class="seg seg-full" id="ori-seg">
              <button data-v="landscape" onclick="patchCfg({orientation:'landscape'})">0° Normal</button>
              <button data-v="reverse_landscape" onclick="patchCfg({orientation:'reverse_landscape'})">180° Inv.</button>
            </div>
          </div>
          <div class="field">
            <label>Taxa da HUD</label>
            <div class="seg seg-full" id="ref-seg">
              <button data-v="1000" onclick="patchCfg({refresh_ms:1000})">1s</button>
              <button data-v="1500" onclick="patchCfg({refresh_ms:1500})">1,5s</button>
              <button data-v="2000" onclick="patchCfg({refresh_ms:2000})">2s</button>
              <button data-v="3000" onclick="patchCfg({refresh_ms:3000})">3s</button>
            </div>
          </div>
        </div>

        <div class="row2">
          <div class="field">
            <label for="cyc"><span>Auto-cycle (min)</span><span>0 = fixo</span></label>
            <input id="cyc" type="number" min="0" max="120" value="0" onchange="patchCfg({cycle_minutes:Number(this.value)})" />
          </div>
          <div class="field">
            <label>Energia</label>
            <label class="switch-row" style="height:36px;padding:0 10px;">
              <span>Apagar c/ monitor</span>
              <span class="switch"><input id="slp" type="checkbox" onchange="patchCfg({sleep_with_display:this.checked})" /><span></span></span>
            </label>
          </div>
        </div>

        <button class="btn-sec" id="btn-pause" onclick="togglePause()">Pausar e escurecer tela</button>

        <div class="sensor-divider"></div>
        <div class="sensor-title"><span>Telemetria em Tempo Real</span><span id="s-fw">TURZX 8.8"</span></div>
        <div class="sensor-grid">
          <div class="sensor-row">
            <small id="s-cpu-lbl">CPU</small>
            <b id="s-cpu-main">--</b>
            <span id="s-cpu-sub">--</span>
          </div>
          <div class="sensor-row">
            <small id="s-gpu-lbl">GPU</small>
            <b id="s-gpu-main">--</b>
            <span id="s-gpu-sub">--</span>
          </div>
          <div class="sensor-row">
            <small>Memória e Disco</small>
            <b id="s-ram-main">--</b>
            <span id="s-ram-sub">--</span>
          </div>
          <div class="sensor-row">
            <small>Rede (Física)</small>
            <b id="s-net-main">--</b>
            <span id="s-net-sub">Atualizado ao vivo</span>
          </div>
        </div>
      </div>

      <div class="tab-body hidden" id="pane-ed">
        <div class="field">
          <label>Layout da cena ativa</label>
          <div class="layout-cards" id="ed-layouts">
            <button type="button" class="lcard" data-v="editorial_right" onclick="pickLayout('editorial_right')">
              <svg viewBox="0 0 96 28" fill="none"><rect x="1" y="1" width="94" height="26" rx="3" stroke="#334155"/><rect x="4" y="4" width="38" height="20" rx="2" fill="#1e293b"/><line x1="48" y1="7" x2="90" y2="7" stroke="#38bdf8" stroke-width="2"/><line x1="48" y1="14" x2="84" y2="14" stroke="#94a3b8" stroke-width="1.5"/><line x1="48" y1="20" x2="76" y2="20" stroke="#64748b" stroke-width="1.5"/></svg>
              <span>Editorial Direita</span>
            </button>
            <button type="button" class="lcard" data-v="baroque_four" onclick="pickLayout('baroque_four')">
              <svg viewBox="0 0 96 28" fill="none"><rect x="1" y="1" width="94" height="26" rx="3" stroke="#334155"/><rect x="4" y="4" width="20" height="9" rx="1.5" stroke="#38bdf8"/><rect x="4" y="15" width="20" height="9" rx="1.5" stroke="#38bdf8"/><rect x="28" y="4" width="40" height="20" rx="2" fill="#1e293b"/><rect x="72" y="4" width="20" height="9" rx="1.5" stroke="#38bdf8"/><rect x="72" y="15" width="20" height="9" rx="1.5" stroke="#38bdf8"/></svg>
              <span>4 Painéis</span>
            </button>
            <button type="button" class="lcard" data-v="cinema_strip" onclick="pickLayout('cinema_strip')">
              <svg viewBox="0 0 96 28" fill="none"><rect x="1" y="1" width="94" height="26" rx="3" stroke="#334155"/><rect x="4" y="4" width="88" height="12" rx="1.5" fill="#1e293b"/><rect x="4" y="18" width="88" height="6" rx="1.5" fill="#0f172a" stroke="#38bdf8"/></svg>
              <span>Faixa Cinema</span>
            </button>
          </div>
        </div>

        <div class="field">
          <label>Predefinições de paleta</label>
          <div class="pal-presets">
            <button type="button" onclick="applyPreset('azure')">Runa Azure</button>
            <button type="button" onclick="applyPreset('aureole')">Aureole</button>
            <button type="button" onclick="applyPreset('emerald')">Emerald</button>
            <button type="button" onclick="applyPreset('mono')">Mono OLED</button>
          </div>
          <div class="swatches">
            <div class="sw"><input id="c-pri" type="color" oninput="syncHex()" /><span>Texto</span><code id="hx-pri"></code></div>
            <div class="sw"><input id="c-gld" type="color" oninput="syncHex()" /><span>Acento</span><code id="hx-gld"></code></div>
            <div class="sw"><input id="c-cpu" type="color" oninput="syncHex()" /><span>CPU</span><code id="hx-cpu"></code></div>
            <div class="sw"><input id="c-gpu" type="color" oninput="syncHex()" /><span>GPU</span><code id="hx-gpu"></code></div>
            <div class="sw"><input id="c-mut" type="color" oninput="syncHex()" /><span>Aux</span><code id="hx-mut"></code></div>
          </div>
        </div>

        <div class="switch-grid">
          <label class="switch-row"><span>Sparklines</span><span class="switch"><input id="t-spk" type="checkbox" /><span></span></span></label>
          <label class="switch-row"><span>Relógio</span><span class="switch"><input id="t-clk" type="checkbox" /><span></span></span></label>
          <label class="switch-row"><span>Disco C:</span><span class="switch"><input id="t-dsk" type="checkbox" /><span></span></span></label>
          <label class="switch-row"><span>Rede</span><span class="switch"><input id="t-net" type="checkbox" /><span></span></span></label>
        </div>

        <button class="btn-pri" onclick="saveActiveScene()">Salvar e aplicar ao vivo</button>
        <div id="ed-msg" class="feedback"></div>
      </div>
    </aside>
  </main>

<script>
let state = null, currentScene = null, pickedFile = null, edLayout = 'editorial_right';

const PAL_PRESETS = {
  azure:   { primary:'#F8FAFC', gold:'#38BDF8', cpu_accent:'#2BEEF6', gpu_accent:'#38BDF8', muted:'#9AA4BC' },
  aureole: { primary:'#FBF9F3', gold:'#F0D388', cpu_accent:'#E8DDA8', gpu_accent:'#A6E4FF', muted:'#DCE6EC' },
  emerald: { primary:'#F8FAFC', gold:'#34D399', cpu_accent:'#6EE7B7', gpu_accent:'#38BDF8', muted:'#9AA4BC' },
  mono:    { primary:'#F8FAFC', gold:'#CBD5E1', cpu_accent:'#E2E8F0', gpu_accent:'#94A3B8', muted:'#64748B' }
};

function setScale(desk) {
  document.getElementById('bezel').classList.toggle('desk-sim', desk);
  document.getElementById('sc-desk').classList.toggle('active', desk);
  document.getElementById('sc-full').classList.toggle('active', !desk);
}
function setBezel(silver) {
  document.getElementById('bezel').classList.toggle('silver', silver);
  document.getElementById('bz-silver').classList.toggle('active', silver);
  document.getElementById('bz-dark').classList.toggle('active', !silver);
}
function showTab(t) {
  document.getElementById('pane-hw').classList.toggle('hidden', t !== 'hw');
  document.getElementById('pane-ed').classList.toggle('hidden', t !== 'ed');
  document.getElementById('tb-hw').classList.toggle('active', t === 'hw');
  document.getElementById('tb-ed').classList.toggle('active', t === 'ed');
}
function updateBriPresets(val) {
  const n = Number(val);
  document.querySelectorAll('#bri-presets button').forEach(b => {
    b.classList.toggle('active', Number(b.dataset.v) === n);
  });
}
function onBriInput(v) {
  document.getElementById('bri-val').textContent = v + '%';
  updateBriPresets(v);
}
function setBri(v) {
  document.getElementById('bri').value = v;
  onBriInput(v);
  patchCfg({brightness: v});
}
function pickLayout(v) {
  edLayout = v;
  document.querySelectorAll('#ed-layouts .lcard').forEach(c => {
    c.classList.toggle('active', c.dataset.v === v);
  });
}
function syncHex() {
  [['c-pri','hx-pri'],['c-gld','hx-gld'],['c-cpu','hx-cpu'],['c-gpu','hx-gpu'],['c-mut','hx-mut']].forEach(([i,h]) => {
    document.getElementById(h).textContent = document.getElementById(i).value.toUpperCase();
  });
}
function applyPreset(key) {
  const p = PAL_PRESETS[key];
  if (!p) return;
  document.getElementById('c-pri').value = p.primary;
  document.getElementById('c-gld').value = p.gold;
  document.getElementById('c-cpu').value = p.cpu_accent;
  document.getElementById('c-gpu').value = p.gpu_accent;
  document.getElementById('c-mut').value = p.muted;
  syncHex();
}
function fmtRate(mb) {
  if (mb >= 10) return mb.toFixed(1) + ' MB/s';
  if (mb >= 0.1) return mb.toFixed(2) + ' MB/s';
  return Math.max(0, Math.round(mb * 1024)) + ' KB/s';
}
function layoutLabel(k) {
  if (k === 'editorial_right') return 'Editorial Direita';
  if (k === 'baroque_four') return '4 Painéis';
  return 'Faixa Cinema';
}

async function loadState(fillEditor = false) {
  try {
    const r = await fetch('/api/state');
    state = await r.json();
  } catch (_) {
    return;
  }
  const s = state.status;
  if (state.version) document.getElementById('h-ver').textContent = 'v' + state.version;

  const dot = document.getElementById('h-dot');
  const conn = document.getElementById('h-conn');
  if (!s.connected) {
    dot.className = 'dot off';
    conn.textContent = 'Desconectada';
  } else if (s.paused) {
    dot.className = 'dot paused';
    conn.textContent = 'Pausada · 0%';
  } else {
    dot.className = 'dot';
    conn.textContent = `TURZX 8.8" · ${s.brightness}%`;
  }

  document.getElementById('p-usb').className = 'hw-pill' + (s.connected ? '' : ' off');
  document.getElementById('p-pawn').className = 'hw-pill' + (s.pawnio ? '' : ' off');
  document.getElementById('p-nvml').className = 'hw-pill' + (s.nvml ? '' : ' off');
  document.getElementById('screen-frame').classList.toggle('is-paused', !!s.paused);

  const cpuT = s.cpu_temp != null ? Math.round(s.cpu_temp) + '°C' : '--';
  const cpuW = s.cpu_watts != null ? Math.round(s.cpu_watts) + 'W' : '--';
  const gpuT = s.gpu_temp != null ? Math.round(s.gpu_temp) + '°C' : '--';
  const gpuFan = s.gpu_fan === 0 ? '0 RPM' : s.gpu_fan + '%';

  document.getElementById('h-cpu').textContent = `${cpuT} · ${cpuW}`;
  document.getElementById('h-gpu').textContent = `${gpuT} · ${gpuFan}`;
  document.getElementById('h-ram').textContent = `${Math.round(s.ram_pct)}%`;

  document.getElementById('s-fw').textContent = s.firmware || 'TURZX 8.8"';
  document.getElementById('s-cpu-lbl').textContent = `CPU · ${s.cpu_name || 'CPU'}`;
  document.getElementById('s-cpu-main').textContent = `${cpuT} · ${Math.round(s.cpu_load)}%`;
  document.getElementById('s-cpu-sub').textContent = `${s.cpu_clock.toFixed(2)} GHz · ${cpuW}`;
  document.getElementById('s-gpu-lbl').textContent = `GPU · ${s.gpu_name || 'GPU'}`;
  document.getElementById('s-gpu-main').textContent = `${gpuT} · ${Math.round(s.gpu_load)}%`;
  document.getElementById('s-gpu-sub').textContent = `${s.gpu_vram.toFixed(1)} GB · ${Math.round(s.gpu_watts)}W · ${gpuFan}`;
  document.getElementById('s-ram-main').textContent = `${Math.round(s.ram_pct)}% (${s.ram_used.toFixed(1)}/${Math.round(s.ram_total)} GB)`;
  document.getElementById('s-ram-sub').textContent = `Disco C: ${Math.round(s.disk_c_pct)}% · ${Math.round(s.disk_c_free_gb)} GB livres`;
  document.getElementById('s-net-main').textContent = `↓ ${fmtRate(s.net_rx_mb_s)} · ↑ ${fmtRate(s.net_tx_mb_s)}`;

  document.getElementById('bri').value = s.brightness;
  onBriInput(s.brightness);
  document.querySelectorAll('#ori-seg button').forEach(b => b.classList.toggle('active', b.dataset.v === s.orientation));
  document.querySelectorAll('#ref-seg button').forEach(b => b.classList.toggle('active', Number(b.dataset.v) === s.refresh_ms));
  document.getElementById('cyc').value = s.cycle_minutes;
  document.getElementById('slp').checked = s.sleep_with_display;

  const pBtn = document.getElementById('btn-pause');
  pBtn.textContent = s.paused ? 'Retomar exibição da tela' : 'Pausar e escurecer tela';
  pBtn.classList.toggle('resume', !!s.paused);

  const protectedSet = new Set(state.protected_scenes || ['runa_obsidian', 'aureole_stream', 'frieren_clone']);
  const gal = document.getElementById('gallery');
  document.getElementById('sc-count').textContent = `${state.scenes.length} ${state.scenes.length===1?'cena':'cenas'}`;
  gal.textContent = '';

  for (const sc of state.scenes) {
    const active = sc.id === s.active_scene;
    if (active) {
      currentScene = sc;
      document.getElementById('st-scene').textContent = sc.name;
    }
    const row = document.createElement('div');
    row.className = 'scene-item' + (active ? ' active' : '');
    row.onclick = () => patchCfg({active_scene: sc.id}).then(() => loadState(true));

    const img = document.createElement('img');
    img.className = 'scene-thumb';
    img.src = '/api/thumb/' + encodeURIComponent(sc.id);
    img.alt = sc.name;
    row.appendChild(img);

    const info = document.createElement('div');
    info.className = 'scene-info';
    const title = document.createElement('b');
    title.textContent = sc.name;
    const meta = document.createElement('div');
    meta.className = 'scene-meta';
    const tagL = document.createElement('span');
    tagL.className = 'scene-tag';
    tagL.textContent = layoutLabel(sc.layout);
    const tagT = document.createElement('span');
    tagT.textContent = sc.video_file ? `H.264 ${sc.fps}fps` : 'OLED Vetorial';
    meta.append(tagL, tagT);
    info.append(title, meta);
    row.appendChild(info);

    if (active) {
      const badge = document.createElement('span');
      badge.className = 'badge-on';
      badge.textContent = 'Ativa';
      row.appendChild(badge);
    } else if (!protectedSet.has(sc.id)) {
      const del = document.createElement('button');
      del.className = 'btn-del';
      del.textContent = 'Excluir';
      del.onclick = (ev) => { ev.stopPropagation(); delScene(sc.id); };
      row.appendChild(del);
    }
    gal.appendChild(row);
  }

  if (fillEditor && currentScene) {
    pickLayout(currentScene.layout);
    document.getElementById('c-pri').value = currentScene.palette.primary.slice(0,7);
    document.getElementById('c-gld').value = currentScene.palette.gold.slice(0,7);
    document.getElementById('c-cpu').value = currentScene.palette.cpu_accent.slice(0,7);
    document.getElementById('c-gpu').value = currentScene.palette.gpu_accent.slice(0,7);
    document.getElementById('c-mut').value = currentScene.palette.muted.slice(0,7);
    syncHex();
    document.getElementById('t-spk').checked = currentScene.show_sparklines;
    document.getElementById('t-clk').checked = currentScene.show_clock;
    document.getElementById('t-dsk').checked = currentScene.show_disk;
    document.getElementById('t-net').checked = currentScene.show_network;
  }
  document.getElementById('preview').src = '/api/preview.png?t=' + Date.now();
}

async function patchCfg(obj) {
  await fetch('/api/config', {method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify(obj)});
  setTimeout(() => loadState(false), 220);
}
function togglePause() { if (state) patchCfg({paused: !state.status.paused}); }

async function saveActiveScene() {
  if (!currentScene) return;
  const msg = document.getElementById('ed-msg');
  msg.className = 'feedback';
  const updated = {...currentScene,
    layout: edLayout,
    palette: {
      primary: document.getElementById('c-pri').value,
      gold: document.getElementById('c-gld').value,
      cpu_accent: document.getElementById('c-cpu').value,
      gpu_accent: document.getElementById('c-gpu').value,
      muted: document.getElementById('c-mut').value,
    },
    show_sparklines: document.getElementById('t-spk').checked,
    show_clock: document.getElementById('t-clk').checked,
    show_disk: document.getElementById('t-dsk').checked,
    show_network: document.getElementById('t-net').checked,
  };
  const r = await fetch('/api/scene', {method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify(updated)});
  if (r.ok) {
    msg.textContent = 'Cena salva e aplicada ao vivo.';
    setTimeout(() => loadState(true), 220);
  } else {
    msg.className = 'feedback err';
    msg.textContent = 'Falha ao salvar: ' + await r.text();
  }
}

function handleFile(f) {
  if (!f) return;
  pickedFile = f;
  document.getElementById('file-lbl').textContent = `${f.name} (${(f.size/1024/1024).toFixed(1)} MB)`;
  const nameIn = document.getElementById('imp-name');
  if (!nameIn.value.trim()) nameIn.value = f.name.replace(/\.[^.]+$/, '').replace(/[_-]+/g, ' ');
  document.getElementById('btn-imp').disabled = false;
}
document.getElementById('file-in').addEventListener('change', e => handleFile(e.target.files[0]));
const dz = document.getElementById('dropzone');
dz.addEventListener('dragover', e => { e.preventDefault(); dz.classList.add('dragover'); });
dz.addEventListener('dragleave', () => dz.classList.remove('dragover'));
dz.addEventListener('drop', e => { e.preventDefault(); dz.classList.remove('dragover'); handleFile(e.dataTransfer.files[0]); });

async function uploadScene() {
  if (!pickedFile) return;
  const btn = document.getElementById('btn-imp');
  const msg = document.getElementById('imp-msg');
  btn.disabled = true;
  msg.className = 'feedback';
  msg.textContent = 'Convertendo vídeo H.264 30fps via ffmpeg...';
  const ext = (pickedFile.name.split('.').pop() || 'mp4').toLowerCase();
  const qs = new URLSearchParams({
    name: document.getElementById('imp-name').value.trim() || 'Nova Cena',
    layout: document.getElementById('imp-layout').value,
    fit: document.getElementById('imp-fit').value,
    max_sec: document.getElementById('imp-sec').value || '35',
    ext
  });
  try {
    const r = await fetch('/api/upload?' + qs.toString(), { method:'POST', body: pickedFile });
    if (r.ok) {
      msg.textContent = 'Cena convertida e ativada na tela!';
      pickedFile = null;
      document.getElementById('file-lbl').textContent = 'Arraste um vídeo ou imagem aqui, ou clique para escolher';
      document.getElementById('imp-name').value = '';
      loadState(true);
    } else {
      msg.className = 'feedback err';
      msg.textContent = 'Erro na conversão: ' + await r.text();
      btn.disabled = false;
    }
  } catch (e) {
    msg.className = 'feedback err';
    msg.textContent = 'Falha no envio: ' + e;
    btn.disabled = false;
  }
}

async function delScene(id) {
  await fetch('/api/delete-scene', {method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({id})});
  loadState(true);
}

loadState(true);
setInterval(() => loadState(false), 2500);
</script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_host_and_csrf_guards_work() {
        assert!(is_loopback_host("127.0.0.1:8794"));
        assert!(is_loopback_host("localhost:8794"));
        assert!(is_loopback_host("[::1]:8794"));
        assert!(!is_loopback_host("evil.example.com:8794"));

        let bad_post = HttpRequest {
            method: "POST".into(),
            path: "/api/config".into(),
            query: String::new(),
            host: Some("127.0.0.1:8794".into()),
            origin: Some("https://evil.example.com".into()),
            sec_fetch_site: Some("cross-site".into()),
            body: Vec::new(),
        };
        assert!(!is_allowed_loopback_request(&bad_post));

        let good_post = HttpRequest {
            method: "POST".into(),
            path: "/api/config".into(),
            query: String::new(),
            host: Some("127.0.0.1:8794".into()),
            origin: Some("http://127.0.0.1:8794".into()),
            sec_fetch_site: Some("same-origin".into()),
            body: Vec::new(),
        };
        assert!(is_allowed_loopback_request(&good_post));
    }

    #[test]
    fn url_decode_handles_percent_and_plus() {
        assert_eq!(url_decode("Cyber+Neon%20Loop%21"), "Cyber Neon Loop!");
    }
}
