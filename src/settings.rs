//! Application-wide defaults and remembered backup locations.

use crate::model::Compression;
use crate::util;
use serde::{Deserialize, Serialize};

/// Colour scheme of the user interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    /// Follow the Windows "app mode" setting.
    System,
    Light,
    Dark,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];
    pub fn label(self) -> &'static str {
        match self {
            Theme::System => "Use Windows setting",
            Theme::Light => "Light",
            Theme::Dark => "Dark",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    pub default_destination: String,
    pub compression: Compression,
    pub verify_after: bool,
    pub use_vss: bool,
    /// Folders searched for backups on the Existing Backups tab.
    pub locations: Vec<String>,
    /// Kept so settings files written by 0.1.0 still load; superseded by `theme`.
    #[serde(default)]
    pub dark_mode: bool,
    #[serde(default)]
    pub theme: Option<Theme>,
    pub confirm_before_overwrite: bool,
    /// Look for a newer release on GitHub at most once a day.
    #[serde(default = "yes")]
    pub check_updates: bool,
    #[serde(default)]
    pub last_update_check: i64,
    /// Release tag the user chose to skip (no banner for it).
    #[serde(default)]
    pub skipped_version: Option<String>,
}

fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            default_destination: String::new(),
            compression: Compression::Medium,
            verify_after: true,
            use_vss: true,
            locations: vec![],
            dark_mode: false,
            theme: Some(Theme::System),
            confirm_before_overwrite: true,
            check_updates: true,
            last_update_check: 0,
            skipped_version: None,
        }
    }
}

fn path() -> std::path::PathBuf {
    util::app_data_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Settings {
        std::fs::read(path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(j) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(path(), j);
        }
    }

    pub fn theme(&self) -> Theme {
        self.theme.unwrap_or(if self.dark_mode { Theme::Dark } else { Theme::Light })
    }

    pub fn set_theme(&mut self, t: Theme) {
        self.theme = Some(t);
        self.dark_mode = t == Theme::Dark;
    }

    pub fn add_location(&mut self, dir: &str) {
        let d = dir.trim().trim_end_matches('\\').to_string();
        if !d.is_empty() && !self.locations.iter().any(|l| l.eq_ignore_ascii_case(&d)) {
            self.locations.push(d);
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_files_keep_their_theme() {
        let old = r#"{"default_destination":"","compression":"Medium","verify_after":true,"use_vss":true,
                      "locations":[],"dark_mode":true,"confirm_before_overwrite":true}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(s.theme(), Theme::Dark);
        assert!(s.check_updates, "update checks default to on for older settings files");
        let mut s = Settings::default();
        assert_eq!(s.theme(), Theme::System);
        s.set_theme(Theme::Light);
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.theme(), Theme::Light);
    }
}
