use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Landscape,
    ReverseLandscape,
}

impl Default for Orientation {
    fn default() -> Self {
        Orientation::Landscape
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// Active scene id (matches themes/<id>.json)
    pub active_scene: String,
    /// Panel brightness percentage (0..=100)
    pub brightness: u8,
    /// Display orientation (Landscape = 90 CW, ReverseLandscape = 270 CW)
    #[serde(default)]
    pub orientation: Orientation,
    /// HUD overlay update interval in ms (recommended 1000 ms for silky 30fps video)
    #[serde(default = "default_refresh")]
    pub refresh_ms: u64,
    /// Automatically dim screen to 0% when Windows turns off monitors
    #[serde(default = "default_true")]
    pub sleep_with_display: bool,
    /// Auto-cycle between scenes every N minutes (0 = disabled)
    #[serde(default)]
    pub cycle_minutes: u32,
    /// Local Studio web UI port (loopback 127.0.0.1 only)
    #[serde(default = "default_studio_port")]
    pub studio_port: u16,
    #[serde(default)]
    pub paused: bool,
}

fn default_refresh() -> u64 {
    1500
}
fn default_true() -> bool {
    true
}
fn default_studio_port() -> u16 {
    8794
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            active_scene: "runa_obsidian".to_string(),
            brightness: 82,
            orientation: Orientation::Landscape,
            refresh_ms: default_refresh(),
            sleep_with_display: true,
            cycle_minutes: 0,
            studio_port: default_studio_port(),
            paused: false,
        }
    }
}

pub fn app_root_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent();
        for _ in 0..4 {
            if let Some(dir) = cur {
                if dir.join("themes").exists() || dir.join("assets").exists() {
                    return dir.to_path_buf();
                }
                cur = dir.parent();
            } else {
                break;
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("themes").exists() || cwd.join("assets").exists() {
            return cwd;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn config_path(root: &Path) -> PathBuf {
    root.join("local").join("config.json")
}

impl AppConfig {
    pub fn load(root: &Path) -> Self {
        let p = config_path(root);
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(cfg) = serde_json::from_str::<AppConfig>(&raw) {
                return cfg;
            }
        }
        let cfg = Self::default();
        let _ = cfg.save(root);
        cfg
    }

    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        let p = config_path(root);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(std::io::Error::other)?;
        let tmp = p.with_extension("json.tmp");
        fs::write(&tmp, &json)?;
        if fs::rename(&tmp, &p).is_err() {
            fs::write(&p, json)?;
            let _ = fs::remove_file(&tmp);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_refresh_matches_serde_default() {
        let def = AppConfig::default();
        assert_eq!(def.refresh_ms, default_refresh());
        assert_eq!(def.studio_port, 8794);
    }

    #[test]
    fn config_json_roundtrip() {
        let cfg = AppConfig {
            active_scene: "runa_obsidian".into(),
            brightness: 75,
            orientation: Orientation::ReverseLandscape,
            refresh_ms: 2000,
            sleep_with_display: false,
            cycle_minutes: 10,
            studio_port: 8794,
            paused: true,
        };
        let raw = serde_json::to_string(&cfg).unwrap();
        let parsed: AppConfig = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed.active_scene, "runa_obsidian");
        assert_eq!(parsed.brightness, 75);
        assert_eq!(parsed.orientation, Orientation::ReverseLandscape);
        assert_eq!(parsed.refresh_ms, 2000);
        assert!(!parsed.sleep_with_display);
        assert_eq!(parsed.cycle_minutes, 10);
        assert!(parsed.paused);
    }
}
