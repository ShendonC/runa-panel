//! Dynamic scene-driven editorial HUD renderer for RunaPanel (1920x480 -> 480x1920 RGBA PNG).
//! Supports 3 clean anti-slop layouts (EditorialRight, BaroqueFour, CinemaStrip), custom palettes
//! from themes/*.json, both landscape orientations, and zero-disk live Studio PNG previews.

use crate::config::Orientation;
use crate::scene::{assets_themes_dir, parse_hex_rgba, SceneLayout, SceneSpec};
use crate::sensors::TelemetrySnapshot;
use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use chrono::{Datelike, Local, Timelike};
use std::path::Path;
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, PathBuilder, Pixmap,
    Point, Rect, SpreadMode, Stroke, Transform,
};

pub const LAND_W: u32 = 1920;
pub const LAND_H: u32 = 480;
pub const PORT_W: u32 = 480;
pub const PORT_H: u32 = 1920;

const SHADOW_SOFT: [u8; 4] = [6, 11, 16, 195];
const BAROQUE_DARK_VEIL: [u8; 4] = [14, 17, 28, 232]; // Deep obsidian-slate glass (zero IPS white-bloom)
const SAGE_SILENT: [u8; 4] = [148, 232, 182, 255];
const AMBER_LIGHT: [u8; 4] = [252, 206, 92, 255];
const ROSE_LIGHT: [u8; 4] = [248, 132, 146, 255];

fn rgba(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

struct ResolvedPalette {
    primary: [u8; 4],
    gold: [u8; 4],
    gold_hair: [u8; 4],
    cpu: [u8; 4],
    gpu: [u8; 4],
    muted: [u8; 4],
}

impl ResolvedPalette {
    fn from_scene(scene: &SceneSpec) -> Self {
        let primary = parse_hex_rgba(&scene.palette.primary, 255, [251, 249, 243, 255]);
        let gold = parse_hex_rgba(&scene.palette.gold, 255, [240, 211, 136, 255]);
        let gold_hair = [gold[0], gold[1], gold[2], 145];
        let cpu = parse_hex_rgba(&scene.palette.cpu_accent, 255, [232, 221, 168, 255]);
        let gpu = parse_hex_rgba(&scene.palette.gpu_accent, 255, [159, 226, 255, 255]);
        let muted = parse_hex_rgba(&scene.palette.muted, 240, [220, 230, 236, 240]);
        Self {
            primary,
            gold,
            gold_hair,
            cpu,
            gpu,
            muted,
        }
    }
}

pub struct HudRenderer {
    font_serif_bold: FontArc,
    font_sans_bold: FontArc,
}

impl HudRenderer {
    pub fn new() -> Result<Self, String> {
        let load = |paths: &[&str]| -> Result<FontArc, String> {
            for p in paths {
                if let Ok(bytes) = std::fs::read(p) {
                    if let Ok(f) = FontArc::try_from_vec(bytes) {
                        return Ok(f);
                    }
                }
            }
            Err(format!("Fonte nao encontrada: {:?}", paths))
        };

        Ok(Self {
            font_serif_bold: load(&[
                r"C:\Windows\Fonts\palab.ttf",
                r"C:\Windows\Fonts\georgiab.ttf",
                r"C:\Windows\Fonts\timesbd.ttf",
            ])?,
            font_sans_bold: load(&[
                r"C:\Windows\Fonts\segoeuib.ttf",
                r"C:\Windows\Fonts\arialbd.ttf",
                r"C:\Windows\Fonts\bahnschrift.ttf",
            ])?,
        })
    }

    /// Render the transparent 1920x480 HUD overlay (or full image if static scene with no video).
    pub fn render_landscape(
        &self,
        root: &Path,
        scene: &SceneSpec,
        snap: &TelemetrySnapshot,
    ) -> Pixmap {
        let mut pix = Pixmap::new(LAND_W, LAND_H).expect("1920x480 pixmap");
        let pal = ResolvedPalette::from_scene(scene);

        // Static image / procedural scene: blit background directly under HUD
        if scene.video_file.is_none() {
            let mut blitted = false;
            if let Some(bg_name) = &scene.preview_image {
                let bg_path = assets_themes_dir(root).join(bg_name);
                if let Ok(im) = image::open(&bg_path) {
                    let rgba_bg = im.to_rgba8();
                    if rgba_bg.width() == LAND_W && rgba_bg.height() == LAND_H {
                        blit_straight_rgba_bg(&mut pix, rgba_bg.as_raw());
                        blitted = true;
                    }
                }
            }
            if !blitted {
                self.draw_obsidian_backdrop(&mut pix, scene, &pal, snap);
            }
        }

        match scene.layout {
            SceneLayout::EditorialRight => self.draw_editorial_right(&mut pix, scene, &pal, snap),
            SceneLayout::BaroqueFour => self.draw_baroque_four(&mut pix, scene, &pal, snap),
            SceneLayout::CinemaStrip => self.draw_cinema_strip(&mut pix, scene, &pal, snap),
        }
        pix
    }

    /// Render composite preview PNG bytes (background + HUD) in memory for Studio web UI or disk QA.
    pub fn render_preview_png_bytes(
        &self,
        root: &Path,
        scene: &SceneSpec,
        snap: &TelemetrySnapshot,
    ) -> Result<Vec<u8>, String> {
        let hud = self.render_landscape(root, scene, snap);
        let mut comp = Pixmap::new(LAND_W, LAND_H).unwrap();
        let mut blitted = false;
        if let Some(bg_name) = &scene.preview_image {
            let bg_path = assets_themes_dir(root).join(bg_name);
            if let Ok(im) = image::open(&bg_path) {
                let rgba_bg = im.to_rgba8();
                if rgba_bg.width() == LAND_W && rgba_bg.height() == LAND_H {
                    blit_straight_rgba_bg(&mut comp, rgba_bg.as_raw());
                    blitted = true;
                }
            }
        }
        if !blitted && scene.video_file.is_some() {
            // Video-backed scene without cached preview PNG: fall back to clean Obsidian OLED canvas
            let pal = ResolvedPalette::from_scene(scene);
            self.draw_obsidian_backdrop(&mut comp, scene, &pal, snap);
        }
        comp.draw_pixmap(
            0,
            0,
            hud.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        comp.encode_png().map_err(|e| e.to_string())
    }

    /// Render a crisp 90/10 Obsidian OLED Runa Suite procedural canvas for built-in vector scenes.
    fn draw_obsidian_backdrop(
        &self,
        pix: &mut Pixmap,
        scene: &SceneSpec,
        pal: &ResolvedPalette,
        snap: &TelemetrySnapshot,
    ) {
        // Base Obsidian OLED #06070D -> subtle deep #0B0E1A horizontal wash
        if let Some(full) = Rect::from_xywh(0.0, 0.0, LAND_W as f32, LAND_H as f32) {
            let mut bg = Paint::default();
            bg.shader = LinearGradient::new(
                Point::from_xy(0.0, 0.0),
                Point::from_xy(LAND_W as f32, LAND_H as f32),
                vec![
                    GradientStop::new(0.0, Color::from_rgba8(9, 12, 22, 255)),
                    GradientStop::new(0.45, Color::from_rgba8(6, 7, 13, 255)),
                    GradientStop::new(1.0, Color::from_rgba8(8, 10, 18, 255)),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            )
            .unwrap();
            pix.fill_rect(full, &bg, Transform::identity(), None);
        }

        // Subtle restrained telemetry grid on left half (only for EditorialRight so BaroqueFour/CinemaStrip stay uncluttered)
        let mut grid_p = Paint::default();
        grid_p.set_color(Color::from_rgba8(56, 189, 248, 16));
        for gx in (64..LAND_W).step_by(64) {
            if let Some(r) = Rect::from_xywh(gx as f32, 0.0, 1.0, LAND_H as f32) {
                pix.fill_rect(r, &grid_p, Transform::identity(), None);
            }
        }
        for gy in (60..LAND_H).step_by(60) {
            if let Some(r) = Rect::from_xywh(0.0, gy as f32, LAND_W as f32, 1.0) {
                pix.fill_rect(r, &grid_p, Transform::identity(), None);
            }
        }

        // Ambient Electric Azure atmospheric wash on left hero zone
        if let Some(glow_r) = Rect::from_xywh(0.0, 0.0, 820.0, LAND_H as f32) {
            let mut gp = Paint::default();
            gp.shader = LinearGradient::new(
                Point::from_xy(0.0, 240.0),
                Point::from_xy(820.0, 240.0),
                vec![
                    GradientStop::new(0.0, Color::from_rgba8(56, 189, 248, 28)),
                    GradientStop::new(0.55, Color::from_rgba8(43, 238, 246, 10)),
                    GradientStop::new(1.0, Color::from_rgba8(6, 7, 13, 0)),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            )
            .unwrap();
            pix.fill_rect(glow_r, &gp, Transform::identity(), None);
        }

        if scene.layout == SceneLayout::EditorialRight {
            // Left architectural telemetry showcase (x: 52..780)
            draw_fade_hline(pix, 52.0, 22.0, 728.0, pal.gold_hair);
            draw_fade_hline(pix, 52.0, 458.0, 728.0, pal.gold_hair);
            draw_fade_vline(pix, 796.0, 44.0, 392.0, pal.gold_hair);
            draw_star4(pix, 796.0, 22.0, 6.5, pal.gold);
            draw_star4(pix, 796.0, 458.0, 6.5, pal.gold);

            // Runa Panel bespoke telemetry emblem (Obsidian squircle + Electric Azure arc gauge + 8.8" bar)
            draw_rounded_box(pix, 64.0, 64.0, 104.0, 104.0, 22.0, [10, 13, 22, 255], pal.gold, 2.5);
            draw_telemetry_arc(pix, 116.0, 112.0, 27.0, pal.gold, pal.cpu);
            draw_rounded_box(pix, 88.0, 138.0, 56.0, 13.0, 5.0, [13, 20, 38, 255], [56, 189, 248, 150], 1.3);
            draw_rounded_box(pix, 93.0, 142.0, 29.0, 5.0, 2.5, pal.cpu, pal.cpu, 0.0);
            draw_rounded_box(pix, 126.0, 142.0, 10.0, 5.0, 2.5, [56, 189, 248, 130], [56, 189, 248, 130], 0.0);

            self.draw_text_shadow(pix, &self.font_sans_bold, 54.0, 192.0, 114.0, "RUNA PANEL", pal.primary);
            self.draw_text_shadow(pix, &self.font_sans_bold, 24.0, 194.0, 152.0, "OBSIDIAN TELEMETRY SUITE", pal.gold);

            // Clean architectural hardware summary cards (single surface layer, no nesting)
            draw_rounded_box(pix, 64.0, 210.0, 692.0, 96.0, 12.0, [13, 15, 26, 230], [56, 189, 248, 72], 1.5);
            self.draw_text(pix, &self.font_sans_bold, 22.0, 88.0, 248.0, "SYSTEM HARDWARE", pal.muted);
            let hw_line = format!(
                "{}  ·  {}  ·  {:.0} GB",
                snap.cpu_name, snap.gpu_name, snap.ram_total_gb
            );
            self.draw_text(pix, &self.font_sans_bold, 32.0, 88.0, 288.0, &hw_line, pal.primary);

            // Live Network + GPU Core Clock strip
            draw_rounded_box(pix, 64.0, 328.0, 692.0, 96.0, 12.0, [13, 15, 26, 230], [56, 189, 248, 72], 1.5);
            if scene.show_network {
                self.draw_text(pix, &self.font_sans_bold, 22.0, 88.0, 364.0, "NETWORK I/O", pal.muted);
                self.draw_text_tabular(
                    pix,
                    &self.font_sans_bold,
                    32.0,
                    88.0,
                    406.0,
                    &format!("↓ {}   ↑ {}", format_rate(snap.net_rx_mb_s), format_rate(snap.net_tx_mb_s)),
                    pal.cpu,
                );
            } else {
                self.draw_text(pix, &self.font_sans_bold, 22.0, 88.0, 364.0, "GPU CORE CLOCK", pal.muted);
                self.draw_text_tabular(
                    pix,
                    &self.font_sans_bold,
                    32.0,
                    88.0,
                    406.0,
                    &format!("{} MHz", snap.gpu_clock_mhz),
                    pal.gpu,
                );
            }
            if snap.gpu_clock_mhz > 0 && scene.show_network {
                self.draw_text_right(pix, &self.font_sans_bold, 22.0, 732.0, 364.0, "GPU CLOCK", pal.muted);
                self.draw_text_right_tabular(
                    pix,
                    &self.font_sans_bold,
                    32.0,
                    732.0,
                    406.0,
                    &format!("{} MHz", snap.gpu_clock_mhz),
                    pal.primary,
                );
            }
        }
    }

    /// Rotate 1920x480 landscape HUD -> 480x1920 RGBA color-type-6 PNG for TURZX CMD 102.
    pub fn encode_panel_png(
        &self,
        landscape: &Pixmap,
        orientation: Orientation,
    ) -> Result<Vec<u8>, String> {
        let src = landscape.data();
        let mut rot = vec![0u8; (PORT_W * PORT_H * 4) as usize];

        for ly in 0..LAND_H as usize {
            let row_off = ly * (LAND_W as usize) * 4;
            for lx in 0..LAND_W as usize {
                let s = row_off + lx * 4;
                let a = src[s + 3];
                if a == 0 {
                    continue;
                }
                let (px_x, px_y) = match orientation {
                    Orientation::Landscape => ((PORT_W as usize - 1) - ly, lx),
                    Orientation::ReverseLandscape => (ly, (PORT_H as usize - 1) - lx),
                };
                let d = (px_y * (PORT_W as usize) + px_x) * 4;
                if a == 255 {
                    rot[d] = src[s];
                    rot[d + 1] = src[s + 1];
                    rot[d + 2] = src[s + 2];
                    rot[d + 3] = 255;
                } else {
                    let af = a as f32 / 255.0;
                    rot[d] = ((src[s] as f32 / af).round().min(255.0)) as u8;
                    rot[d + 1] = ((src[s + 1] as f32 / af).round().min(255.0)) as u8;
                    rot[d + 2] = ((src[s + 2] as f32 / af).round().min(255.0)) as u8;
                    rot[d + 3] = a;
                }
            }
        }

        let mut out = Vec::with_capacity(120_000);
        {
            let mut enc = png::Encoder::new(&mut out, PORT_W, PORT_H);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::Fast);
            enc.set_filter(png::FilterType::Paeth);
            let mut writer = enc.write_header().map_err(|e| e.to_string())?;
            writer.write_image_data(&rot).map_err(|e| e.to_string())?;
        }
        if out.len() > 960_000 {
            out.clear();
            let mut enc = png::Encoder::new(&mut out, PORT_W, PORT_H);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::Default);
            enc.set_filter(png::FilterType::Paeth);
            let mut writer = enc.write_header().map_err(|e| e.to_string())?;
            writer.write_image_data(&rot).map_err(|e| e.to_string())?;
        }
        Ok(out)
    }

    // =========================================================================
    // LAYOUT 1: EDITORIAL RIGHT — Calibrated for effortless 1.2m desk viewing on 8.8" (5.4cm tall)
    // Zero micro-labels (<28px): units (°, %, GHz, W, GB, RPM) carry the meaning cleanly with
    // bold sculpted strokes, generous breathing room, and zero overlap with the Frieren stream.
    // =========================================================================
    fn draw_editorial_right(
        &self,
        pix: &mut Pixmap,
        scene: &SceneSpec,
        pal: &ResolvedPalette,
        snap: &TelemetrySnapshot,
    ) {
        draw_fade_hline(pix, 818.0, 22.0, 1082.0, pal.gold_hair);
        draw_fade_hline(pix, 818.0, 458.0, 1082.0, pal.gold_hair);

        draw_fade_vline(pix, 1184.0, 44.0, 392.0, pal.gold_hair);
        draw_fade_vline(pix, 1552.0, 44.0, 392.0, pal.gold_hair);
        draw_star4(pix, 1184.0, 22.0, 6.5, pal.gold);
        draw_star4(pix, 1552.0, 22.0, 6.5, pal.gold);
        draw_star4(pix, 1184.0, 458.0, 6.5, pal.gold);
        draw_star4(pix, 1552.0, 458.0, 6.5, pal.gold);

        // ---- COL 1: CPU (x: 836..1164) ----
        let c1 = 836.0;
        let c1_r = 1164.0;
        let c1_w = c1_r - c1;

        self.draw_text_shadow(pix, &self.font_serif_bold, 42.0, c1, 82.0, "CPU", pal.gold);
        self.draw_text_right_shadow(pix, &self.font_sans_bold, 30.0, c1_r, 80.0, &snap.cpu_name, pal.muted);

        let (ct_s, ct_c, ct_px) = match snap.cpu_temp_c {
            Some(t) => {
                let px = if t >= 99.5 { 116.0 } else { 136.0 };
                (format!("{:.0}°", t), temp_col_light(t, 75.0, 85.0, pal.primary), px)
            }
            None => ("--°".to_string(), pal.muted, 136.0),
        };
        let ct_w = self.measure_text_tabular(&self.font_sans_bold, ct_px, &ct_s);
        self.draw_text_tabular_shadow(pix, &self.font_sans_bold, ct_px, c1 - 4.0, 214.0, &ct_s, ct_c);
        self.draw_text_shadow(pix, &self.font_serif_bold, 44.0, c1 + ct_w - 4.0, 152.0, "C", pal.gold);

        let cpu_load_px = if snap.cpu_load_pct >= 99.5 { 46.0 } else { 56.0 };
        self.draw_text_right_tabular_shadow(
            pix,
            &self.font_sans_bold,
            cpu_load_px,
            c1_r,
            204.0,
            &format!("{:.0}%", snap.cpu_load_pct),
            pal.cpu,
        );

        draw_hairline_gauge(pix, c1, 244.0, c1_w, snap.cpu_load_pct / 100.0, pal.cpu, pal.gold, pal.primary);

        // Row 1: Boost Clock + Watts (large, crisp, zero squinting!)
        let clk_s = format!("{:.2} GHz", snap.cpu_clock_ghz);
        let cw_s = snap.cpu_power_w.map(|w| format!("{:.0} W", w)).unwrap_or_else(|| "-- W".into());
        self.draw_text_tabular_shadow(pix, &self.font_sans_bold, 42.0, c1, 326.0, &clk_s, pal.primary);
        self.draw_text_right_tabular_shadow(pix, &self.font_sans_bold, 42.0, c1_r, 326.0, &cw_s, pal.gold);

        // Clean bottom waveform (compact, crisp 3px stroke)
        if scene.show_sparklines {
            draw_frameless_wave(
                pix,
                c1,
                356.0,
                c1_w,
                74.0,
                &snap.cpu_temp_history,
                30.0,
                95.0,
                pal.gold,
                [pal.gold[0], pal.gold[1], pal.gold[2], 70],
                pal.primary,
            );
        }

        // ---- COL 2: GPU (x: 1204..1532) ----
        let c2 = 1204.0;
        let c2_r = 1532.0;
        let c2_w = c2_r - c2;

        self.draw_text_shadow(pix, &self.font_serif_bold, 42.0, c2, 82.0, "GPU", pal.gold);
        self.draw_text_right_shadow(pix, &self.font_sans_bold, 30.0, c2_r, 80.0, &snap.gpu_name, pal.gpu);

        let (gt_s, gt_c, gt_px) = match snap.gpu_temp_c {
            Some(t) => {
                let px = if t >= 99.5 { 116.0 } else { 136.0 };
                (format!("{:.0}°", t), temp_col_light(t, 72.0, 82.0, pal.primary), px)
            }
            None => ("--°".to_string(), pal.muted, 136.0),
        };
        let gt_w = self.measure_text_tabular(&self.font_sans_bold, gt_px, &gt_s);
        self.draw_text_tabular_shadow(pix, &self.font_sans_bold, gt_px, c2 - 4.0, 214.0, &gt_s, gt_c);
        self.draw_text_shadow(pix, &self.font_serif_bold, 44.0, c2 + gt_w - 4.0, 152.0, "C", pal.gold);

        let gpu_load_px = if snap.gpu_load_pct >= 99.5 { 46.0 } else { 56.0 };
        self.draw_text_right_tabular_shadow(
            pix,
            &self.font_sans_bold,
            gpu_load_px,
            c2_r,
            204.0,
            &format!("{:.0}%", snap.gpu_load_pct),
            pal.gpu,
        );

        draw_hairline_gauge(pix, c2, 244.0, c2_w, snap.gpu_load_pct / 100.0, pal.gpu, pal.gold, pal.primary);

        // Row 1: VRAM + Watts
        let vram_s = format!("{:.1} GB", snap.gpu_vram_used_gb);
        let gw_s = format!("{:.0} W", snap.gpu_power_w);
        self.draw_text_tabular_shadow(pix, &self.font_sans_bold, 42.0, c2, 326.0, &vram_s, pal.primary);
        self.draw_text_right_tabular_shadow(pix, &self.font_sans_bold, 42.0, c2_r, 326.0, &gw_s, pal.gold);

        // Row 2: Fan / 0 RPM status + waveform
        let fan_lbl = if snap.gpu_fan_pct == 0 {
            "0 RPM".to_string()
        } else {
            format!("FAN {}%", snap.gpu_fan_pct)
        };
        let fan_col = if snap.gpu_fan_pct == 0 { SAGE_SILENT } else { pal.gpu };
        self.draw_text_tabular_shadow(pix, &self.font_sans_bold, 34.0, c2, 412.0, &fan_lbl, fan_col);
        if scene.show_sparklines {
            draw_frameless_wave(
                pix,
                c2 + 138.0,
                362.0,
                c2_w - 138.0,
                68.0,
                &snap.gpu_temp_history,
                25.0,
                85.0,
                pal.gpu,
                [pal.gpu[0], pal.gpu[1], pal.gpu[2], 70],
                pal.primary,
            );
        }

        // ---- COL 3: CLOCK & RAM (x: 1572..1894) ----
        let c3 = 1572.0;
        let c3_r = 1894.0;
        let c3_w = c3_r - c3;

        if scene.show_clock {
            let now = Local::now();
            let hm = format!("{:02}:{:02}", now.hour(), now.minute());
            self.draw_text_tabular_shadow(pix, &self.font_sans_bold, 114.0, c3 - 4.0, 152.0, &hm, pal.primary);
            let date_short = format_pt_date_short(&now);
            self.draw_text_shadow(pix, &self.font_serif_bold, 32.0, c3 + 2.0, 208.0, &date_short, pal.gold);
            draw_fade_hline(pix, c3, 244.0, c3_w, pal.gold_hair);
            draw_star4(pix, c3 + c3_w * 0.5, 244.0, 5.5, pal.gold);
        }

        self.draw_text_shadow(pix, &self.font_serif_bold, 36.0, c3, 326.0, "RAM", pal.gold);
        self.draw_text_right_tabular_shadow(
            pix,
            &self.font_sans_bold,
            64.0,
            c3_r,
            334.0,
            &format!("{:.0}%", snap.ram_pct),
            pal.primary,
        );
        draw_hairline_gauge(pix, c3, 358.0, c3_w, snap.ram_pct / 100.0, pal.gold, pal.gpu, pal.primary);

        self.draw_text_tabular_shadow(
            pix,
            &self.font_sans_bold,
            34.0,
            c3,
            422.0,
            &format!("{:.1}/{:.0} GB", snap.ram_used_gb, snap.ram_total_gb),
            pal.muted,
        );
        if scene.show_disk {
            self.draw_text_right_tabular_shadow(
                pix,
                &self.font_sans_bold,
                30.0,
                c3_r,
                422.0,
                &format!("C:{:.0}%", snap.disk_c_pct),
                pal.gold,
            );
        }
    }

    // =========================================================================
    // LAYOUT 2: BAROQUE FOUR — Smoked Obsidian-Slate Glass + Gold Bevel + 1.2m Bold Typography
    // Zero IPS white-bloom washout; matches frieren4.mp4 gold centerpiece with >14:1 contrast!
    // =========================================================================
    fn draw_baroque_four(
        &self,
        pix: &mut Pixmap,
        scene: &SceneSpec,
        pal: &ResolvedPalette,
        snap: &TelemetrySnapshot,
    ) {
        let lx = 96.0;
        let rx = 1440.0;
        let w = 384.0;
        let h = 196.0;
        let y_top = 26.0;
        let y_bot = 250.0;

        for (px, py) in [(lx, y_top), (lx, y_bot), (rx, y_top), (rx, y_bot)] {
            draw_baroque_dark_plate(pix, px, py, w, h, pal.gold);
        }

        // ---- RIGHT TOP: CPU ----
        self.draw_text(pix, &self.font_serif_bold, 30.0, rx + 20.0, y_top + 40.0, "CPU", pal.gold);
        self.draw_text_right(pix, &self.font_sans_bold, 24.0, rx + w - 20.0, y_top + 38.0, &snap.cpu_name, pal.muted);

        let (ct_s, ct_c) = match snap.cpu_temp_c {
            Some(t) => (format!("{:.0}°C", t), temp_col_light(t, 75.0, 85.0, pal.primary)),
            None => ("--°C".to_string(), pal.muted),
        };
        self.draw_text_tabular(pix, &self.font_sans_bold, 80.0, rx + 18.0, y_top + 122.0, &ct_s, ct_c);
        self.draw_text_right_tabular(
            pix,
            &self.font_sans_bold,
            44.0,
            rx + w - 20.0,
            y_top + 116.0,
            &format!("{:.0}%", snap.cpu_load_pct),
            pal.cpu,
        );
        draw_hairline_gauge(pix, rx + 20.0, y_top + 140.0, w - 40.0, snap.cpu_load_pct / 100.0, pal.cpu, pal.gold, pal.primary);
        let clk_s = format!("{:.2} GHz", snap.cpu_clock_ghz);
        let cw = snap.cpu_power_w.map(|v| format!("{:.0} W", v)).unwrap_or_else(|| "-- W".into());
        self.draw_text_tabular(pix, &self.font_sans_bold, 30.0, rx + 20.0, y_top + 180.0, &clk_s, pal.primary);
        self.draw_text_right_tabular(pix, &self.font_sans_bold, 30.0, rx + w - 20.0, y_top + 180.0, &cw, pal.gold);

        // ---- RIGHT BOTTOM: GPU ----
        self.draw_text(pix, &self.font_serif_bold, 30.0, rx + 20.0, y_bot + 40.0, "GPU", pal.gold);
        let fan_s = if snap.gpu_fan_pct == 0 { "0 RPM".to_string() } else { format!("FAN {}%", snap.gpu_fan_pct) };
        let fan_c = if snap.gpu_fan_pct == 0 { SAGE_SILENT } else { pal.gpu };
        self.draw_text_right_tabular(pix, &self.font_sans_bold, 24.0, rx + w - 20.0, y_bot + 38.0, &fan_s, fan_c);

        let (gt_s, gt_c) = match snap.gpu_temp_c {
            Some(t) => (format!("{:.0}°C", t), temp_col_light(t, 72.0, 82.0, pal.primary)),
            None => ("--°C".to_string(), pal.muted),
        };
        self.draw_text_tabular(pix, &self.font_sans_bold, 80.0, rx + 18.0, y_bot + 122.0, &gt_s, gt_c);
        self.draw_text_right_tabular(
            pix,
            &self.font_sans_bold,
            44.0,
            rx + w - 20.0,
            y_bot + 116.0,
            &format!("{:.0}%", snap.gpu_load_pct),
            pal.gpu,
        );
        draw_hairline_gauge(pix, rx + 20.0, y_bot + 140.0, w - 40.0, snap.gpu_load_pct / 100.0, pal.gpu, pal.gold, pal.primary);
        self.draw_text_tabular(
            pix,
            &self.font_sans_bold,
            30.0,
            rx + 20.0,
            y_bot + 180.0,
            &format!("{:.1} GB", snap.gpu_vram_used_gb),
            pal.primary,
        );
        self.draw_text_right_tabular(
            pix,
            &self.font_sans_bold,
            30.0,
            rx + w - 20.0,
            y_bot + 180.0,
            &format!("{:.0} W", snap.gpu_power_w),
            pal.gold,
        );

        // ---- LEFT TOP: RAM ----
        self.draw_text(pix, &self.font_serif_bold, 30.0, lx + 20.0, y_top + 40.0, "RAM", pal.gold);
        self.draw_text_right_tabular(
            pix,
            &self.font_sans_bold,
            24.0,
            lx + w - 20.0,
            y_top + 38.0,
            &format!("{:.0} GB", snap.ram_total_gb),
            pal.muted,
        );

        self.draw_text_tabular(pix, &self.font_sans_bold, 80.0, lx + 18.0, y_top + 122.0, &format!("{:.0}%", snap.ram_pct), pal.primary);
        self.draw_text_right_tabular(
            pix,
            &self.font_sans_bold,
            32.0,
            lx + w - 20.0,
            y_top + 114.0,
            &format!("{:.1}/{:.0}G", snap.ram_used_gb, snap.ram_total_gb),
            pal.gold,
        );
        draw_hairline_gauge(pix, lx + 20.0, y_top + 140.0, w - 40.0, snap.ram_pct / 100.0, pal.gold, pal.gpu, pal.primary);
        if scene.show_disk {
            self.draw_text_tabular(
                pix,
                &self.font_sans_bold,
                26.0,
                lx + 20.0,
                y_top + 180.0,
                &format!("DISCO C: {:.0}%", snap.disk_c_pct),
                pal.muted,
            );
            self.draw_text_right_tabular(
                pix,
                &self.font_sans_bold,
                24.0,
                lx + w - 20.0,
                y_top + 180.0,
                &format!("{:.0}G LIVRE", snap.disk_c_free_gb),
                pal.cpu,
            );
        }

        // ---- LEFT BOTTOM: CLOCK & NETWORK ----
        if scene.show_clock {
            let now = Local::now();
            let hm = format!("{:02}:{:02}", now.hour(), now.minute());
            self.draw_text_tabular(pix, &self.font_sans_bold, 92.0, lx + 20.0, y_bot + 96.0, &hm, pal.primary);
            self.draw_text(pix, &self.font_serif_bold, 28.0, lx + 22.0, y_bot + 136.0, &format_pt_date_short(&now), pal.gold);
        }
        draw_fade_hline(pix, lx + 18.0, y_bot + 148.0, w - 36.0, pal.gold_hair);
        if scene.show_network {
            self.draw_text_tabular(pix, &self.font_sans_bold, 24.0, lx + 20.0, y_bot + 182.0, &format!("↓ {}", format_rate(snap.net_rx_mb_s)), pal.gpu);
            self.draw_text_right_tabular(pix, &self.font_sans_bold, 24.0, lx + w - 20.0, y_bot + 182.0, &format!("↑ {}", format_rate(snap.net_tx_mb_s)), pal.cpu);
        }
    }

    // =========================================================================
    // LAYOUT 3: CINEMA STRIP — Full-bleed 1920x480 video with 1.2m-legible Obsidian ribbon
    // Top 66% stays unobstructed cinema; bottom ribbon carries crisp tabular telemetry.
    // =========================================================================
    fn draw_cinema_strip(
        &self,
        pix: &mut Pixmap,
        scene: &SceneSpec,
        pal: &ResolvedPalette,
        snap: &TelemetrySnapshot,
    ) {
        if let Some(rect) = Rect::from_xywh(0.0, 276.0, LAND_W as f32, 204.0) {
            let mut p = Paint::default();
            p.shader = LinearGradient::new(
                Point::from_xy(0.0, 276.0),
                Point::from_xy(0.0, 480.0),
                vec![
                    GradientStop::new(0.0, Color::from_rgba8(6, 7, 13, 0)),
                    GradientStop::new(0.38, Color::from_rgba8(6, 7, 13, 198)),
                    GradientStop::new(1.0, Color::from_rgba8(6, 7, 13, 242)),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            )
            .unwrap();
            pix.fill_rect(rect, &p, Transform::identity(), None);
        }

        draw_fade_hline(pix, 44.0, 326.0, 1832.0, pal.gold_hair);
        draw_fade_vline(pix, 566.0, 344.0, 114.0, pal.gold_hair);
        draw_fade_vline(pix, 1110.0, 344.0, 114.0, pal.gold_hair);
        draw_fade_vline(pix, 1528.0, 344.0, 114.0, pal.gold_hair);

        let y_lbl = 368.0;
        let y_val = 446.0;

        // Zone 1: CPU (x: 56..546)
        let (ct_s, ct_c) = match snap.cpu_temp_c {
            Some(t) => (format!("{:.0}°C", t), temp_col_light(t, 75.0, 85.0, pal.primary)),
            None => ("--°C".into(), pal.muted),
        };
        let cw = snap.cpu_power_w.map(|w| format!("{:.0}W", w)).unwrap_or_else(|| "--W".into());
        self.draw_text_shadow(pix, &self.font_serif_bold, 24.0, 56.0, y_lbl, &format!("CPU · {}", snap.cpu_name), pal.gold);
        self.draw_text_right_tabular_shadow(pix, &self.font_sans_bold, 26.0, 546.0, y_lbl, &format!("{:.2} GHz · {}", snap.cpu_clock_ghz, cw), pal.muted);
        self.draw_text_tabular_shadow(pix, &self.font_sans_bold, 66.0, 56.0, y_val, &ct_s, ct_c);
        self.draw_text_right_tabular_shadow(pix, &self.font_sans_bold, 48.0, 546.0, y_val - 4.0, &format!("{:.0}%", snap.cpu_load_pct), pal.cpu);

        // Zone 2: GPU (x: 590..1088)
        let (gt_s, gt_c) = match snap.gpu_temp_c {
            Some(t) => (format!("{:.0}°C", t), temp_col_light(t, 72.0, 82.0, pal.primary)),
            None => ("--°C".into(), pal.muted),
        };
        self.draw_text_shadow(pix, &self.font_serif_bold, 24.0, 590.0, y_lbl, &format!("GPU · {}", snap.gpu_name), pal.gold);
        self.draw_text_right_tabular_shadow(
            pix,
            &self.font_sans_bold,
            26.0,
            1088.0,
            y_lbl,
            &format!("{:.1} GB · {:.0}W", snap.gpu_vram_used_gb, snap.gpu_power_w),
            pal.muted,
        );
        self.draw_text_tabular_shadow(pix, &self.font_sans_bold, 66.0, 590.0, y_val, &gt_s, gt_c);
        self.draw_text_right_tabular_shadow(pix, &self.font_sans_bold, 48.0, 1088.0, y_val - 4.0, &format!("{:.0}%", snap.gpu_load_pct), pal.gpu);

        // Zone 3: RAM + Disk (x: 1134..1504)
        self.draw_text_shadow(pix, &self.font_serif_bold, 24.0, 1134.0, y_lbl, "RAM", pal.gold);
        if scene.show_disk {
            self.draw_text_right_tabular_shadow(pix, &self.font_sans_bold, 24.0, 1504.0, y_lbl, &format!("C:{:.0}%", snap.disk_c_pct), pal.muted);
        }
        self.draw_text_tabular_shadow(pix, &self.font_sans_bold, 66.0, 1134.0, y_val, &format!("{:.0}%", snap.ram_pct), pal.primary);
        self.draw_text_right_tabular_shadow(
            pix,
            &self.font_sans_bold,
            28.0,
            1504.0,
            y_val - 6.0,
            &format!("{:.1}/{:.0}G", snap.ram_used_gb, snap.ram_total_gb),
            pal.gold,
        );

        // Zone 4: Clock far right (x: 1552..1868)
        if scene.show_clock {
            let now = Local::now();
            self.draw_text_right_shadow(
                pix,
                &self.font_serif_bold,
                24.0,
                1868.0,
                y_lbl,
                &format_pt_date_short(&now),
                pal.gold,
            );
            self.draw_text_right_tabular_shadow(
                pix,
                &self.font_sans_bold,
                68.0,
                1868.0,
                y_val,
                &format!("{:02}:{:02}", now.hour(), now.minute()),
                pal.primary,
            );
        }
    }

    // ---- Typography Helpers (including true Tabular Numerals for zero horizontal jitter) ----
    fn tabular_digit_advance(&self, font: &FontArc, px: f32) -> f32 {
        let scaled = font.as_scaled(PxScale::from(px));
        ('0'..='9')
            .map(|d| scaled.h_advance(scaled.glyph_id(d)))
            .fold(0.0f32, f32::max)
    }

    fn measure_text_tabular(&self, font: &FontArc, px: f32, text: &str) -> f32 {
        let scaled = font.as_scaled(PxScale::from(px));
        let digit_adv = self.tabular_digit_advance(font, px);
        let mut x = 0.0f32;
        let mut prev = None;
        for ch in text.chars() {
            let gid = scaled.glyph_id(ch);
            if ch.is_ascii_digit() {
                x += digit_adv;
                prev = None;
            } else {
                if let Some(p) = prev {
                    x += scaled.kern(p, gid);
                }
                x += scaled.h_advance(gid);
                prev = Some(gid);
            }
        }
        x
    }

    fn draw_text_tabular(
        &self,
        pix: &mut Pixmap,
        font: &FontArc,
        px: f32,
        x: f32,
        baseline_y: f32,
        text: &str,
        color: [u8; 4],
    ) {
        let scaled = font.as_scaled(PxScale::from(px));
        let digit_adv = self.tabular_digit_advance(font, px);
        let mut pen_x = x;
        let mut prev = None;
        let w = pix.width() as i32;
        let h = pix.height() as i32;
        let data = pix.data_mut();

        for ch in text.chars() {
            let gid = scaled.glyph_id(ch);
            let adv = scaled.h_advance(gid);
            let draw_x = if ch.is_ascii_digit() {
                prev = None;
                pen_x + (digit_adv - adv) * 0.5
            } else {
                if let Some(p) = prev {
                    pen_x += scaled.kern(p, gid);
                }
                prev = Some(gid);
                pen_x
            };
            let glyph = gid.with_scale_and_position(PxScale::from(px), ab_glyph::point(draw_x, baseline_y));
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bb = outlined.px_bounds();
                let ox = bb.min.x.floor() as i32;
                let oy = bb.min.y.floor() as i32;
                outlined.draw(|gx, gy, cov| {
                    let px_x = ox + gx as i32;
                    let px_y = oy + gy as i32;
                    if px_x < 0 || px_y < 0 || px_x >= w || px_y >= h {
                        return;
                    }
                    let src_a = (cov * (color[3] as f32 / 255.0)).clamp(0.0, 1.0);
                    if src_a <= 0.002 {
                        return;
                    }
                    let idx = ((px_y * w + px_x) * 4) as usize;
                    let inv = 1.0 - src_a;
                    data[idx] = (color[0] as f32 * src_a + data[idx] as f32 * inv).round().min(255.0) as u8;
                    data[idx + 1] = (color[1] as f32 * src_a + data[idx + 1] as f32 * inv).round().min(255.0) as u8;
                    data[idx + 2] = (color[2] as f32 * src_a + data[idx + 2] as f32 * inv).round().min(255.0) as u8;
                    data[idx + 3] = (255.0 * src_a + data[idx + 3] as f32 * inv).round().min(255.0) as u8;
                });
            }
            pen_x += if ch.is_ascii_digit() { digit_adv } else { adv };
        }
    }

    fn draw_text_tabular_shadow(&self, pix: &mut Pixmap, font: &FontArc, px: f32, x: f32, y: f32, text: &str, color: [u8; 4]) {
        self.draw_text_tabular(pix, font, px, x + 1.5, y + 2.0, text, SHADOW_SOFT);
        self.draw_text_tabular(pix, font, px, x, y, text, color);
    }

    fn draw_text_right_tabular(&self, pix: &mut Pixmap, font: &FontArc, px: f32, right_x: f32, y: f32, text: &str, color: [u8; 4]) {
        let tw = self.measure_text_tabular(font, px, text);
        self.draw_text_tabular(pix, font, px, right_x - tw, y, text, color);
    }

    fn draw_text_right_tabular_shadow(&self, pix: &mut Pixmap, font: &FontArc, px: f32, right_x: f32, y: f32, text: &str, color: [u8; 4]) {
        let tw = self.measure_text_tabular(font, px, text);
        self.draw_text_tabular_shadow(pix, font, px, right_x - tw, y, text, color);
    }
    fn measure_text(&self, font: &FontArc, px: f32, text: &str) -> f32 {
        let scaled = font.as_scaled(PxScale::from(px));
        let mut x = 0.0f32;
        let mut prev = None;
        for ch in text.chars() {
            let gid = scaled.glyph_id(ch);
            if let Some(p) = prev {
                x += scaled.kern(p, gid);
            }
            x += scaled.h_advance(gid);
            prev = Some(gid);
        }
        x
    }

    fn draw_text(
        &self,
        pix: &mut Pixmap,
        font: &FontArc,
        px: f32,
        x: f32,
        baseline_y: f32,
        text: &str,
        color: [u8; 4],
    ) {
        let scaled = font.as_scaled(PxScale::from(px));
        let mut pen_x = x;
        let mut prev = None;
        let w = pix.width() as i32;
        let h = pix.height() as i32;
        let data = pix.data_mut();

        for ch in text.chars() {
            let gid = scaled.glyph_id(ch);
            if let Some(p) = prev {
                pen_x += scaled.kern(p, gid);
            }
            let glyph = gid.with_scale_and_position(PxScale::from(px), ab_glyph::point(pen_x, baseline_y));
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bb = outlined.px_bounds();
                let ox = bb.min.x.floor() as i32;
                let oy = bb.min.y.floor() as i32;
                outlined.draw(|gx, gy, cov| {
                    let px_x = ox + gx as i32;
                    let px_y = oy + gy as i32;
                    if px_x < 0 || px_y < 0 || px_x >= w || px_y >= h {
                        return;
                    }
                    let src_a = (cov * (color[3] as f32 / 255.0)).clamp(0.0, 1.0);
                    if src_a <= 0.002 {
                        return;
                    }
                    let idx = ((px_y * w + px_x) * 4) as usize;
                    let inv = 1.0 - src_a;
                    data[idx] = (color[0] as f32 * src_a + data[idx] as f32 * inv).round().min(255.0) as u8;
                    data[idx + 1] = (color[1] as f32 * src_a + data[idx + 1] as f32 * inv).round().min(255.0) as u8;
                    data[idx + 2] = (color[2] as f32 * src_a + data[idx + 2] as f32 * inv).round().min(255.0) as u8;
                    data[idx + 3] = (255.0 * src_a + data[idx + 3] as f32 * inv).round().min(255.0) as u8;
                });
            }
            pen_x += scaled.h_advance(gid);
            prev = Some(gid);
        }
    }

    fn draw_text_shadow(&self, pix: &mut Pixmap, font: &FontArc, px: f32, x: f32, y: f32, text: &str, color: [u8; 4]) {
        self.draw_text(pix, font, px, x + 1.5, y + 2.0, text, SHADOW_SOFT);
        self.draw_text(pix, font, px, x, y, text, color);
    }

    fn draw_text_right(&self, pix: &mut Pixmap, font: &FontArc, px: f32, right_x: f32, y: f32, text: &str, color: [u8; 4]) {
        let tw = self.measure_text(font, px, text);
        self.draw_text(pix, font, px, right_x - tw, y, text, color);
    }

    fn draw_text_right_shadow(&self, pix: &mut Pixmap, font: &FontArc, px: f32, right_x: f32, y: f32, text: &str, color: [u8; 4]) {
        let tw = self.measure_text(font, px, text);
        self.draw_text_shadow(pix, font, px, right_x - tw, y, text, color);
    }
}

fn temp_col_light(t: f32, warn: f32, hot: f32, normal: [u8; 4]) -> [u8; 4] {
    if t >= hot {
        ROSE_LIGHT
    } else if t >= warn {
        AMBER_LIGHT
    } else {
        normal
    }
}

fn draw_baroque_dark_plate(pix: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, gold_col: [u8; 4]) {
    let c = 14.0;
    let mut pb = PathBuilder::new();
    pb.move_to(x + c, y);
    pb.line_to(x + w - c, y);
    pb.line_to(x + w, y + c);
    pb.line_to(x + w, y + h - c);
    pb.line_to(x + w - c, y + h);
    pb.line_to(x + c, y + h);
    pb.line_to(x, y + h - c);
    pb.line_to(x, y + c);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut p = Paint::default();
        p.set_color(rgba(BAROQUE_DARK_VEIL));
        p.anti_alias = true;
        pix.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);

        let mut bp = Paint::default();
        bp.set_color(rgba(gold_col));
        bp.anti_alias = true;
        let mut st = Stroke::default();
        st.width = 2.0;
        pix.stroke_path(&path, &bp, &st, Transform::identity(), None);
    }
}

fn format_rate(mb_s: f32) -> String {
    if mb_s >= 10.0 {
        format!("{:.1} MB/s", mb_s)
    } else if mb_s >= 0.1 {
        format!("{:.2} MB/s", mb_s)
    } else {
        format!("{:.0} KB/s", (mb_s * 1024.0).max(0.0))
    }
}

fn format_pt_date_short(now: &chrono::DateTime<Local>) -> String {
    let dow = match now.weekday() {
        chrono::Weekday::Mon => "SEG",
        chrono::Weekday::Tue => "TER",
        chrono::Weekday::Wed => "QUA",
        chrono::Weekday::Thu => "QUI",
        chrono::Weekday::Fri => "SEX",
        chrono::Weekday::Sat => "SÁB",
        chrono::Weekday::Sun => "DOM",
    };
    let mon = match now.month() {
        1 => "JAN",
        2 => "FEV",
        3 => "MAR",
        4 => "ABR",
        5 => "MAI",
        6 => "JUN",
        7 => "JUL",
        8 => "AGO",
        9 => "SET",
        10 => "OUT",
        11 => "NOV",
        _ => "DEZ",
    };
    format!("{} · {:02} {}", dow, now.day(), mon)
}

fn blit_straight_rgba_bg(dst: &mut Pixmap, straight_rgba: &[u8]) {
    let out = dst.data_mut();
    if out.len() != straight_rgba.len() {
        return;
    }
    for (o, s) in out.chunks_exact_mut(4).zip(straight_rgba.chunks_exact(4)) {
        let a = s[3];
        if a == 255 {
            o.copy_from_slice(s);
        } else {
            let af = a as f32 / 255.0;
            o[0] = (s[0] as f32 * af).round() as u8;
            o[1] = (s[1] as f32 * af).round() as u8;
            o[2] = (s[2] as f32 * af).round() as u8;
            o[3] = a;
        }
    }
}

// (legacy draw_pearl_parchment_veil & draw_hairline_gauge_light removed)

fn draw_star4(pix: &mut Pixmap, cx: f32, cy: f32, r: f32, col: [u8; 4]) {
    let ir = r * 0.25;
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - r);
    pb.line_to(cx + ir, cy - ir);
    pb.line_to(cx + r, cy);
    pb.line_to(cx + ir, cy + ir);
    pb.line_to(cx, cy + r);
    pb.line_to(cx - ir, cy + ir);
    pb.line_to(cx - r, cy);
    pb.line_to(cx - ir, cy - ir);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut p = Paint::default();
        p.set_color(rgba(col));
        p.anti_alias = true;
        pix.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_fade_hline(pix: &mut Pixmap, x: f32, y: f32, w: f32, col: [u8; 4]) {
    if let Some(r) = Rect::from_xywh(x, y, w, 1.2) {
        let mut p = Paint::default();
        p.shader = LinearGradient::new(
            Point::from_xy(x, y),
            Point::from_xy(x + w, y),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(col[0], col[1], col[2], 0)),
                GradientStop::new(0.12, rgba(col)),
                GradientStop::new(0.88, rgba(col)),
                GradientStop::new(1.0, Color::from_rgba8(col[0], col[1], col[2], 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        pix.fill_rect(r, &p, Transform::identity(), None);
    }
}

fn draw_fade_vline(pix: &mut Pixmap, x: f32, y: f32, h: f32, col: [u8; 4]) {
    if let Some(r) = Rect::from_xywh(x, y, 1.2, h) {
        let mut p = Paint::default();
        p.shader = LinearGradient::new(
            Point::from_xy(x, y),
            Point::from_xy(x, y + h),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(col[0], col[1], col[2], 0)),
                GradientStop::new(0.15, rgba(col)),
                GradientStop::new(0.85, rgba(col)),
                GradientStop::new(1.0, Color::from_rgba8(col[0], col[1], col[2], 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        pix.fill_rect(r, &p, Transform::identity(), None);
    }
}

fn draw_hairline_gauge(
    pix: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    frac: f32,
    c0: [u8; 4],
    c1: [u8; 4],
    star: [u8; 4],
) {
    if let Some(track) = Rect::from_xywh(x, y, w, 4.0) {
        let mut tp = Paint::default();
        tp.set_color(Color::from_rgba8(255, 255, 255, 58));
        pix.fill_rect(track, &tp, Transform::identity(), None);
    }
    let fw = (w * frac.clamp(0.0, 1.0)).max(6.0);
    if let Some(fill) = Rect::from_xywh(x, y - 1.0, fw, 6.0) {
        let mut fp = Paint::default();
        fp.shader = LinearGradient::new(
            Point::from_xy(x, y),
            Point::from_xy(x + w, y),
            vec![GradientStop::new(0.0, rgba(c0)), GradientStop::new(1.0, rgba(c1))],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        pix.fill_rect(fill, &fp, Transform::identity(), None);
    }
    draw_star4(pix, x + fw, y + 1.0, 4.0, star);
}

// (draw_hairline_gauge_light removed)

fn draw_frameless_wave(
    pix: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    samples: &[f32],
    min_v: f32,
    max_v: f32,
    line_col: [u8; 4],
    fill_col: [u8; 4],
    star_col: [u8; 4],
) {
    if samples.len() < 2 {
        return;
    }
    let denom = (max_v - min_v).max(1.0);
    let n = samples.len();
    let pt = |i: usize, v: f32| -> (f32, f32) {
        let fx = i as f32 / (n - 1) as f32;
        let fy = ((v - min_v) / denom).clamp(0.0, 1.0);
        (x + fx * w, y + (1.0 - fy) * h)
    };

    draw_fade_hline(pix, x, y + h, w, [255, 255, 255, 36]);

    let mut area = PathBuilder::new();
    let (x0, y0) = pt(0, samples[0]);
    area.move_to(x0, y + h);
    area.line_to(x0, y0);
    for (i, &v) in samples.iter().enumerate().skip(1) {
        let (px, py) = pt(i, v);
        area.line_to(px, py);
    }
    let (xl, yl) = pt(n - 1, samples[n - 1]);
    area.line_to(xl, y + h);
    area.close();
    if let Some(ap) = area.finish() {
        let mut p = Paint::default();
        p.anti_alias = true;
        p.shader = LinearGradient::new(
            Point::from_xy(x, y),
            Point::from_xy(x, y + h),
            vec![
                GradientStop::new(0.0, rgba(fill_col)),
                GradientStop::new(1.0, Color::from_rgba8(fill_col[0], fill_col[1], fill_col[2], 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        pix.fill_path(&ap, &p, FillRule::Winding, Transform::identity(), None);
    }

    let mut line = PathBuilder::new();
    line.move_to(x0, y0);
    for (i, &v) in samples.iter().enumerate().skip(1) {
        let (px, py) = pt(i, v);
        line.line_to(px, py);
    }
    if let Some(lp) = line.finish() {
        let mut p = Paint::default();
        p.set_color(rgba(line_col));
        p.anti_alias = true;
        let mut st = Stroke::default();
        st.width = 3.4;
        st.line_cap = LineCap::Round;
        st.line_join = LineJoin::Round;
        pix.stroke_path(&lp, &p, &st, Transform::identity(), None);
    }
    draw_star4(pix, xl, yl, 5.5, star_col);
}

fn draw_rounded_box(
    pix: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    fill_col: [u8; 4],
    stroke_col: [u8; 4],
    stroke_w: f32,
) {
    let r = r.min(w * 0.5).min(h * 0.5);
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut fp = Paint::default();
        fp.set_color(rgba(fill_col));
        fp.anti_alias = true;
        pix.fill_path(&path, &fp, FillRule::Winding, Transform::identity(), None);

        let mut sp = Paint::default();
        sp.set_color(rgba(stroke_col));
        sp.anti_alias = true;
        let mut st = Stroke::default();
        st.width = stroke_w;
        pix.stroke_path(&path, &sp, &st, Transform::identity(), None);
    }
}

fn draw_telemetry_arc(
    pix: &mut Pixmap,
    cx: f32,
    cy: f32,
    radius: f32,
    c0: [u8; 4],
    c1: [u8; 4],
) {
    // Draw a crisp 240-degree precision telemetry gauge arc + needle
    let start_deg: f32 = 150.0;
    let end_deg: f32 = 390.0;
    let steps = 42;
    let mut pb = PathBuilder::new();
    for i in 0..=steps {
        let ang = (start_deg + (end_deg - start_deg) * (i as f32 / steps as f32)).to_radians();
        let px = cx + radius * ang.cos();
        let py = cy + radius * ang.sin();
        if i == 0 {
            pb.move_to(px, py);
        } else {
            pb.line_to(px, py);
        }
    }
    if let Some(path) = pb.finish() {
        let mut p = Paint::default();
        p.anti_alias = true;
        p.shader = LinearGradient::new(
            Point::from_xy(cx - radius, cy),
            Point::from_xy(cx + radius, cy - radius),
            vec![GradientStop::new(0.0, rgba(c0)), GradientStop::new(1.0, rgba(c1))],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        let mut st = Stroke::default();
        st.width = 6.5;
        st.line_cap = LineCap::Round;
        pix.stroke_path(&path, &p, &st, Transform::identity(), None);
    }

    // Precision needle pointing to ~70%
    let needle_ang = 322.0_f32.to_radians();
    let mut npb = PathBuilder::new();
    npb.move_to(cx, cy);
    npb.line_to(cx + (radius * 0.72) * needle_ang.cos(), cy + (radius * 0.72) * needle_ang.sin());
    if let Some(npath) = npb.finish() {
        let mut np = Paint::default();
        np.set_color(rgba([248, 250, 252, 255]));
        np.anti_alias = true;
        let mut st = Stroke::default();
        st.width = 4.0;
        st.line_cap = LineCap::Round;
        pix.stroke_path(&npath, &np, &st, Transform::identity(), None);
    }
    draw_star4(pix, cx, cy, 6.0, c1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::ScenePalette;

    #[test]
    fn renders_all_layouts_under_usb_png_limit() {
        let renderer = HudRenderer::new().expect("Windows system fonts available");
        let snap = TelemetrySnapshot::default();
        let root = std::env::temp_dir();

        for layout in [
            SceneLayout::EditorialRight,
            SceneLayout::BaroqueFour,
            SceneLayout::CinemaStrip,
        ] {
            let sc = SceneSpec {
                id: "test_obsidian".into(),
                name: "Test".into(),
                layout,
                video_file: None,
                preview_image: None,
                fps: 30,
                palette: ScenePalette::default(),
                show_sparklines: true,
                show_clock: true,
                show_network: true,
                show_disk: true,
            };
            let land = renderer.render_landscape(&root, &sc, &snap);
            assert_eq!(land.width(), LAND_W);
            assert_eq!(land.height(), LAND_H);
            let encoded = renderer
                .encode_panel_png(&land, Orientation::Landscape)
                .expect("encode PNG");
            assert_eq!(&encoded[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
            assert!(
                encoded.len() < 960_000,
                "panel PNG {:?} exceeded 960KB: {}",
                layout,
                encoded.len()
            );
        }
    }
}
