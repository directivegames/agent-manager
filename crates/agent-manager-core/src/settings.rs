//! The user's settings, saved as JSON in [`crate::data_dir`]. The colour
//! theme is not here: dg-ui keeps it, in `theme.json` beside this file.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use crate::cleanup::MinAge;

/// Where the window was when Agent Manager 0.3 last closed. dg-ui's
/// `window.json` keeps it since; this is read once, to carry it over.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowPlace {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub window: Option<WindowPlace>,
    /// Show a transcript with its newest part at the top.
    pub newest_first: bool,
    /// The age the clean-up dialog used last.
    pub cleanup_age: MinAge,
}

impl Settings {
    /// The default settings file.
    pub fn default_file() -> PathBuf {
        crate::data_dir().join("settings.json")
    }

    /// Reads `file`. A missing or damaged file gives the defaults: settings
    /// must never stop the app from starting.
    pub fn load(file: &Path) -> Self {
        std::fs::read(file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Writes `file` through a temporary file and a rename, so a crash never
    /// leaves half a file.
    pub fn save(&self, file: &Path) -> Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("{}", dir.display()))?;
        }
        let json = serde_json::to_vec_pretty(self)?;
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, json).with_context(|| format!("{}", tmp.display()))?;
        std::fs::rename(&tmp, file).with_context(|| format!("{}", file.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_settings_load_back_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("nested").join("settings.json");
        let settings = Settings {
            window: Some(WindowPlace {
                x: 10.,
                y: 20.,
                width: 800.,
                height: 600.,
            }),
            newest_first: true,
            cleanup_age: MinAge::new(2, crate::cleanup::AgeUnit::Weeks),
        };
        settings.save(&file).unwrap();
        assert_eq!(Settings::load(&file), settings);
    }

    #[test]
    fn a_missing_or_damaged_file_gives_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        assert_eq!(Settings::load(&file), Settings::default());
        std::fs::write(&file, b"{ not json").unwrap();
        assert_eq!(Settings::load(&file), Settings::default());
    }
}
