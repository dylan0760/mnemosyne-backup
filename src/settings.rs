//! Application-wide defaults and remembered backup locations.

use crate::model::Compression;
use crate::util;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    pub default_destination: String,
    pub compression: Compression,
    pub verify_after: bool,
    pub use_vss: bool,
    /// Folders searched for backups on the Existing Backups tab.
    pub locations: Vec<String>,
    pub dark_mode: bool,
    pub confirm_before_overwrite: bool,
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
            confirm_before_overwrite: true,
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

    pub fn add_location(&mut self, dir: &str) {
        let d = dir.trim().trim_end_matches('\\').to_string();
        if !d.is_empty() && !self.locations.iter().any(|l| l.eq_ignore_ascii_case(&d)) {
            self.locations.push(d);
            self.save();
        }
    }
}
