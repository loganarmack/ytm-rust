use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioQuality {
    High,
    Medium,
    Low,
}

impl Default for AudioQuality {
    fn default() -> Self {
        Self::High
    }
}

impl AudioQuality {
    pub fn label(self) -> &'static str {
        match self {
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepeatMode {
    Off,
    All,
    One,
}

impl Default for RepeatMode {
    fn default() -> Self {
        Self::Off
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Raw Cookie header copied from music.youtube.com
    pub cookie_header: Option<String>,
    /// Linear UI volume 0.0..=1.0
    pub volume: f32,
    pub muted: bool,
    pub repeat_mode: RepeatMode,
    pub shuffle: bool,
    pub audio_quality: AudioQuality,
    /// Logarithmic / exponential volume curve (matches th-ch/youtube-music plugin)
    pub exponential_volume: bool,
    /// Normalize playback gain using InnerTube loudnessDb
    pub loudness_normalization: bool,
    /// Skip SponsorBlock non-music / sponsor segments automatically
    pub sponsorblock_enabled: bool,
    /// Keep app running in system tray when closing the window
    pub close_to_tray: bool,
    /// Hide window to tray when minimized
    pub minimize_to_tray: bool,
    /// Auto-fetch radio / up-next recommendations when queue finishes
    pub autoplay_radio: bool,
    /// Recent search queries (most recent first)
    pub recent_searches: Vec<String>,
    /// Last active account display name if detected
    pub account_name: Option<String>,
    /// Profile picture URL (cached so it shows before the account re-verifies)
    pub account_photo: Option<String>,
    /// Unix time yt-dlp last self-updated (checked weekly)
    pub ytdlp_checked_at: Option<u64>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            cookie_header: None,
            volume: 0.75,
            muted: false,
            repeat_mode: RepeatMode::Off,
            shuffle: false,
            audio_quality: AudioQuality::High,
            exponential_volume: true,
            loudness_normalization: true,
            sponsorblock_enabled: true,
            close_to_tray: false,
            minimize_to_tray: false,
            autoplay_radio: true,
            recent_searches: Vec::new(),
            account_name: None,
            account_photo: None,
            ytdlp_checked_at: None,
        }
    }
}

impl AppConfig {
    pub fn data_dir() -> Result<PathBuf> {
        let proj = ProjectDirs::from("com", "ytm-rust", "ytm-rust")
            .context("Could not determine OS application data directory")?;
        let dir = proj.config_dir().to_path_buf();
        Self::migrate_from_old_name(&dir);
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// The app was called `ytm-fast` before; move its settings (sign-in,
    /// volume, history of searches…) over the first time the new name runs.
    fn migrate_from_old_name(new_dir: &std::path::Path) {
        if new_dir.exists() {
            return;
        }
        let Some(old) = ProjectDirs::from("com", "ytm-fast", "ytm-fast") else { return };
        let old_dir = old.config_dir();
        if !old_dir.is_dir() {
            return;
        }
        if let Some(parent) = new_dir.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::rename(old_dir, new_dir).is_ok() {
            // Remove the now-empty old folders (`ytm-fast\ytm-fast`, `ytm-fast`).
            let mut d = old_dir.parent();
            while let Some(p) = d {
                if p.file_name().is_some_and(|n| n == "ytm-fast") && fs::remove_dir(p).is_ok() {
                    d = p.parent();
                } else {
                    break;
                }
            }
        }
    }

    pub fn config_path() -> Result<PathBuf> {
        Ok(Self::data_dir()?.join("config.json"))
    }

    pub fn load() -> Self {
        match Self::config_path() {
            Ok(path) if path.exists() => match fs::read_to_string(&path) {
                Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
                Err(e) => {
                    tracing::warn!("Failed reading config at {}: {e}", path.display());
                    Self::default()
                }
            },
            _ => Self::default(),
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::config_path()?;
        let json = serde_json::to_string_pretty(self)?;
        fs::write(&path, json)?;
        Ok(())
    }

    pub fn push_recent_search(&mut self, query: &str) {
        let q = query.trim();
        if q.is_empty() {
            return;
        }
        self.recent_searches.retain(|s| !s.eq_ignore_ascii_case(q));
        self.recent_searches.insert(0, q.to_string());
        self.recent_searches.truncate(12);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_searches_deduplicates_and_caps_at_twelve() {
        let mut cfg = AppConfig::default();
        for i in 0..15 {
            cfg.push_recent_search(&format!("query {i}"));
        }
        assert_eq!(cfg.recent_searches.len(), 12);
        assert_eq!(cfg.recent_searches[0], "query 14");

        cfg.push_recent_search("QUERY 10");
        assert_eq!(cfg.recent_searches.len(), 12);
        assert_eq!(cfg.recent_searches[0], "QUERY 10");
    }
}
