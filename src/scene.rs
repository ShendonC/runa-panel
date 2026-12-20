//! Declarative JSON scene engine + 1-click ffmpeg video/image scene importer.
//! Scenes live in <root>/themes/*.json and hot-reload without recompiling Rust.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SceneLayout {
    /// Frameless editorial typography on right 60% (ideal for 16:9 video feathered left into deep water/dark canvas)
    EditorialRight,
    /// Four high-contrast ink-on-pearl baroque frames flanking center 16:9 anime video (frieren4.mp4 style)
    BaroqueFour,
    /// Ultra-clean translucent bottom telemetry ribbon leaving top 75% pure full-bleed cinema
    CinemaStrip,
}

impl Default for SceneLayout {
    fn default() -> Self {
        SceneLayout::EditorialRight
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScenePalette {
    /// Primary hero numerals (e.g. "#FBF9F3" or "#161826")
    pub primary: String,
    /// Headings, rules & celestial stars (e.g. "#E8CC86" or "#946C22")
    pub gold: String,
    /// CPU secondary accent (e.g. "#E0D4A6" or "#384A68")
    pub cpu_accent: String,
    /// GPU secondary accent (e.g. "#9EDEF6" or "#186A98")
    pub gpu_accent: String,
    /// Muted labels (e.g. "#C6D4D2" or "#52586C")
    pub muted: String,
}

impl Default for ScenePalette {
    fn default() -> Self {
        Self {
            primary: "#FBF9F3".into(),
            gold: "#E8CC86".into(),
            cpu_accent: "#E0D4A6".into(),
            gpu_accent: "#9EDEF6".into(),
            muted: "#C6D4D2".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub layout: SceneLayout,
    /// Filename inside assets/themes/ (e.g. "aureole_stream.h264")
    pub video_file: Option<String>,
    /// Preview / static fallback PNG inside assets/themes/
    pub preview_image: Option<String>,
    #[serde(default = "default_fps")]
    pub fps: u8,
    #[serde(default)]
    pub palette: ScenePalette,
    #[serde(default = "default_true")]
    pub show_sparklines: bool,
    #[serde(default = "default_true")]
    pub show_clock: bool,
    #[serde(default = "default_true")]
    pub show_network: bool,
    #[serde(default = "default_true")]
    pub show_disk: bool,
}

fn default_fps() -> u8 {
    30
}
fn default_true() -> bool {
    true
}

pub fn parse_hex_rgba(hex: &str, alpha: u8, fallback: [u8; 4]) -> [u8; 4] {
    let s = hex.trim().trim_start_matches('#');
    if s.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&s[0..2], 16),
            u8::from_str_radix(&s[2..4], 16),
            u8::from_str_radix(&s[4..6], 16),
        ) {
            return [r, g, b, alpha];
        }
    } else if s.len() == 8 {
        if let (Ok(r), Ok(g), Ok(b), Ok(a)) = (
            u8::from_str_radix(&s[0..2], 16),
            u8::from_str_radix(&s[2..4], 16),
            u8::from_str_radix(&s[4..6], 16),
            u8::from_str_radix(&s[6..8], 16),
        ) {
            return [r, g, b, a];
        }
    }
    fallback
}

pub fn themes_dir(root: &Path) -> PathBuf {
    root.join("themes")
}

pub fn assets_themes_dir(root: &Path) -> PathBuf {
    root.join("assets").join("themes")
}

pub fn ensure_default_scenes(root: &Path) {
    let dir = themes_dir(root);
    let _ = fs::create_dir_all(&dir);

    // Built-in royalty-free Obsidian OLED Runa Suite telemetry theme (works out-of-the-box with zero external videos)
    let obsidian = dir.join("runa_obsidian.json");
    if !obsidian.exists() {
        let s = SceneSpec {
            id: "runa_obsidian".into(),
            name: "Runa Obsidian OLED (Telemetry Suite)".into(),
            layout: SceneLayout::EditorialRight,
            video_file: None,
            preview_image: None,
            fps: 30,
            palette: ScenePalette {
                primary: "#F8FAFC".into(),
                gold: "#38BDF8".into(),
                cpu_accent: "#2BEEF6".into(),
                gpu_accent: "#38BDF8".into(),
                muted: "#9AA4BC".into(),
            },
            show_sparklines: true,
            show_clock: true,
            show_network: true,
            show_disk: true,
        };
        let _ = save_scene(root, &s);
    }

    // Preserve local video-backed scenes when their theme JSON or video assets exist
    let assets_dir = assets_themes_dir(root);
    let aureole = dir.join("aureole_stream.json");
    if !aureole.exists() && assets_dir.join("aureole_stream.h264").exists() {
        let s = SceneSpec {
            id: "aureole_stream".into(),
            name: "Riacho de Aureole (Video 30fps Editorial)".into(),
            layout: SceneLayout::EditorialRight,
            video_file: Some("aureole_stream.h264".into()),
            preview_image: Some("aureole_stream_bg.png".into()),
            fps: 30,
            palette: ScenePalette {
                primary: "#FBF9F3".into(),
                gold: "#E8CC86".into(),
                cpu_accent: "#E0D4A6".into(),
                gpu_accent: "#9EDEF6".into(),
                muted: "#C6D4D2".into(),
            },
            show_sparklines: true,
            show_clock: true,
            show_network: true,
            show_disk: true,
        };
        let _ = save_scene(root, &s);
    }

    let clone = dir.join("frieren_clone.json");
    if !clone.exists() && assets_dir.join("frieren_clone.h264").exists() {
        let s = SceneSpec {
            id: "frieren_clone".into(),
            name: "Frieren vs Clone (Video 30fps Alto Contraste)".into(),
            layout: SceneLayout::BaroqueFour,
            video_file: Some("frieren_clone.h264".into()),
            preview_image: Some("frieren_clone_bg.png".into()),
            fps: 30,
            palette: ScenePalette {
                primary: "#FBF9F3".into(),
                gold: "#F0D388".into(),
                cpu_accent: "#E8DDA8".into(),
                gpu_accent: "#9FE2FF".into(),
                muted: "#DCE6EC".into(),
            },
            show_sparklines: false,
            show_clock: true,
            show_network: true,
            show_disk: true,
        };
        let _ = save_scene(root, &s);
    }
}

pub fn list_scenes(root: &Path) -> Vec<SceneSpec> {
    ensure_default_scenes(root);
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(themes_dir(root)) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("json") {
                if let Ok(raw) = fs::read_to_string(&p) {
                    if let Ok(spec) = serde_json::from_str::<SceneSpec>(&raw) {
                        out.push(spec);
                    }
                }
            }
        }
    }
    // Keep built-ins ordered first, then alphabetical
    out.sort_by(|a, b| {
        let rank = |id: &str| match id {
            "aureole_stream" => 0,
            "frieren_clone" => 1,
            "runa_obsidian" => 2,
            _ => 3,
        };
        rank(&a.id).cmp(&rank(&b.id)).then_with(|| a.name.cmp(&b.name))
    });
    out
}

pub fn load_scene(root: &Path, id: &str) -> SceneSpec {
    let scenes = list_scenes(root);
    scenes
        .iter()
        .find(|s| s.id == id)
        .cloned()
        .or_else(|| scenes.into_iter().next())
        .unwrap_or_else(|| SceneSpec {
            id: "runa_obsidian".into(),
            name: "Runa Obsidian OLED (Telemetry Suite)".into(),
            layout: SceneLayout::EditorialRight,
            video_file: None,
            preview_image: None,
            fps: 30,
            palette: ScenePalette {
                primary: "#F8FAFC".into(),
                gold: "#38BDF8".into(),
                cpu_accent: "#2BEEF6".into(),
                gpu_accent: "#38BDF8".into(),
                muted: "#9AA4BC".into(),
            },
            show_sparklines: true,
            show_clock: true,
            show_network: true,
            show_disk: true,
        })
}

pub fn is_protected_scene(id: &str) -> bool {
    matches!(id, "runa_obsidian" | "aureole_stream" | "frieren_clone")
}

fn validate_asset_filename(name: &Option<String>) -> Result<(), String> {
    if let Some(fname) = name {
        if fname.contains('/') || fname.contains('\\') || fname.contains("..") {
            return Err("Nome de arquivo de midia invalido".into());
        }
    }
    Ok(())
}

pub fn save_scene(root: &Path, spec: &SceneSpec) -> Result<(), String> {
    validate_asset_filename(&spec.video_file)?;
    validate_asset_filename(&spec.preview_image)?;
    let dir = themes_dir(root);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let slug = sanitize_slug(&spec.id);
    if slug.is_empty() {
        return Err("ID de cena invalido".into());
    }
    let path = dir.join(format!("{}.json", slug));
    let json = serde_json::to_string_pretty(spec).map_err(|e| e.to_string())?;
    fs::write(path, json).map_err(|e| e.to_string())
}

pub fn delete_scene(root: &Path, id: &str) -> Result<(), String> {
    if is_protected_scene(id) {
        return Err("Cenas nativas nao podem ser removidas".into());
    }
    let slug = sanitize_slug(id);
    if slug.is_empty() {
        return Err("ID de cena invalido".into());
    }
    let path = themes_dir(root).join(format!("{}.json", slug));
    if path.exists() {
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(spec) = serde_json::from_str::<SceneSpec>(&raw) {
                let assets = assets_themes_dir(root);
                if let Some(vf) = spec.video_file {
                    if !vf.contains('/') && !vf.contains('\\') && !vf.contains("..") {
                        let _ = fs::remove_file(assets.join(vf));
                    }
                }
                if let Some(pf) = spec.preview_image {
                    if !pf.contains('/') && !pf.contains('\\') && !pf.contains("..") {
                        let _ = fs::remove_file(assets.join(pf));
                    }
                }
            }
        }
        fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn sanitize_slug(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('_')
        .to_string()
}

/// Convert any user video (.mp4/.mkv/.webm/.gif) or image (.png/.jpg) into a ready-to-stream
/// RunaPanel scene (480x1920 30fps single-slice H.264 + preview PNG + themes/<slug>.json).
pub fn import_media_as_scene(
    root: &Path,
    source_path: &Path,
    display_name: &str,
    layout: SceneLayout,
    fit_mode: &str, // "crop_full" | "left_feather"
    max_seconds: u32,
) -> Result<SceneSpec, String> {
    if !source_path.exists() {
        return Err(format!("Arquivo nao encontrado: {}", source_path.display()));
    }
    let slug = sanitize_slug(display_name);
    if slug.is_empty() {
        return Err("Nome da cena precisa conter letras ou numeros".into());
    }

    let out_dir = assets_themes_dir(root);
    fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;

    let ext = source_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp");

    let preview_name = format!("{}_bg.png", slug);
    let preview_path = out_dir.join(&preview_name);

    let video_file = if is_image {
        // Static image resized cleanly to 1920x480
        let status = Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-i",
                &source_path.to_string_lossy(),
                "-vf",
                "scale=1920:480:force_original_aspect_ratio=increase,crop=1920:480",
                "-frames:v",
                "1",
                &preview_path.to_string_lossy(),
            ])
            .status()
            .map_err(|e| format!("Erro executando ffmpeg: {}", e))?;
        if !status.success() {
            return Err("ffmpeg falhou ao converter a imagem".into());
        }
        None
    } else {
        let h264_name = format!("{}.h264", slug);
        let h264_path = out_dir.join(&h264_name);
        let dur_cap = max_seconds.clamp(5, 60).to_string();

        let vf_land = if fit_mode == "left_feather" {
            // Left 960x480 video seamlessly faded into deep midnight-slate canvas on right
            "fps=30,scale=960:480:force_original_aspect_ratio=increase,crop=960:480,pad=1920:480:0:0:color=#0B131A"
        } else {
            // Full-bleed 1920x480 cinema crop
            "fps=30,scale=1920:480:force_original_aspect_ratio=increase,crop=1920:480"
        };

        // Preview frame
        let st_prev = Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-ss",
                "1",
                "-i",
                &source_path.to_string_lossy(),
                "-vf",
                vf_land,
                "-frames:v",
                "1",
                &preview_path.to_string_lossy(),
            ])
            .status()
            .map_err(|e| format!("Erro executando ffmpeg preview: {}", e))?;
        if !st_prev.success() {
            // Retry at t=0 for short GIFs/clips
            let _ = Command::new("ffmpeg")
                .args([
                    "-y",
                    "-v",
                    "error",
                    "-i",
                    &source_path.to_string_lossy(),
                    "-vf",
                    vf_land,
                    "-frames:v",
                    "1",
                    &preview_path.to_string_lossy(),
                ])
                .status();
        }

        // Encode 480x1920 hardware-ready Annex-B H.264 High@L3.1 single-slice
        let vf_full = format!("{},transpose=1,format=yuv420p", vf_land);
        let st_vid = Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-t",
                &dur_cap,
                "-i",
                &source_path.to_string_lossy(),
                "-vf",
                &vf_full,
                "-c:v",
                "libx264",
                "-profile:v",
                "high",
                "-level:v",
                "3.1",
                "-preset",
                "fast",
                "-crf",
                "20",
                "-maxrate",
                "2500k",
                "-bufsize",
                "5000k",
                "-bf",
                "0",
                "-g",
                "90",
                "-keyint_min",
                "90",
                "-sc_threshold",
                "0",
                "-x264-params",
                "sliced-threads=0:slices=1:repeat-headers=1",
                "-colorspace",
                "smpte170m",
                "-color_primaries",
                "smpte170m",
                "-color_trc",
                "smpte170m",
                "-an",
                "-f",
                "h264",
                &h264_path.to_string_lossy(),
            ])
            .status()
            .map_err(|e| format!("Erro executando ffmpeg video: {}", e))?;
        if !st_vid.success() {
            return Err("ffmpeg falhou ao codificar H.264".into());
        }
        Some(h264_name)
    };

    let spec = SceneSpec {
        id: slug,
        name: display_name.trim().to_string(),
        layout,
        video_file,
        preview_image: Some(preview_name),
        fps: 30,
        palette: if layout == SceneLayout::BaroqueFour {
            ScenePalette {
                primary: "#161826".into(),
                gold: "#946C22".into(),
                cpu_accent: "#384A68".into(),
                gpu_accent: "#186A98".into(),
                muted: "#52586C".into(),
            }
        } else {
            ScenePalette::default()
        },
        show_sparklines: layout == SceneLayout::EditorialRight,
        show_clock: true,
        show_network: true,
        show_disk: true,
    };
    save_scene(root, &spec)?;
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_slug_strips_unsafe_chars() {
        assert_eq!(sanitize_slug("My Cool Scene! (30fps)"), "my_cool_scene___30fps");
        assert_eq!(sanitize_slug("../etc/passwd"), "etc_passwd");
        assert_eq!(sanitize_slug("!!!"), "");
    }

    #[test]
    fn parse_hex_rgba_handles_6_and_8_digits() {
        assert_eq!(parse_hex_rgba("#38BDF8", 255, [0, 0, 0, 0]), [0x38, 0xBD, 0xF8, 255]);
        assert_eq!(parse_hex_rgba("2BEEF680", 255, [0, 0, 0, 0]), [0x2B, 0xEE, 0xF6, 0x80]);
        assert_eq!(parse_hex_rgba("invalid", 255, [1, 2, 3, 4]), [1, 2, 3, 4]);
    }

    #[test]
    fn protected_scenes_cannot_be_deleted() {
        let tmp = std::env::temp_dir().join("runa_panel_scene_test");
        assert!(delete_scene(&tmp, "runa_obsidian").is_err());
        assert!(delete_scene(&tmp, "aureole_stream").is_err());
        assert!(delete_scene(&tmp, "frieren_clone").is_err());
    }
}
