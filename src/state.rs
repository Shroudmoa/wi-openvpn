//! Preferences changed from the UI, remembered across restarts.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// The persisted preferences, all optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    /// Selected theme name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
}

impl UiState {
    /// The preferences a config expresses, used as the baseline to compare against.
    pub fn from_config(config: &crate::config::Config) -> Self {
        Self {
            theme: config.theme.name.clone(),
        }
    }

    /// Drop every field that matches `baseline`, keeping only real changes.
    #[must_use]
    pub fn only_changes_from(mut self, baseline: &Self) -> Self {
        if self.theme == baseline.theme {
            self.theme = None;
        }
        self
    }

    /// Read the state file, treating a missing one as no preferences.
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        toml::from_str(&raw).unwrap_or_default()
    }

    /// Write atomically.
    pub fn save(&self, path: &Path) -> Result<()> {
        let body = toml::to_string_pretty(self).context("serialising ui state")?;
        let contents = format!(
            "# wi-openvpn remembers UI preferences here.\n# Safe to delete: defaults come from config.\n\n{body}"
        );
        crate::store::write_atomic(path, &contents)
    }
}

/// Where the state file lives.
pub fn default_path(data_dir: &Path) -> PathBuf {
    data_dir.join("state.toml")
}

/// Put the remembered preferences aside.
pub fn clear(path: &Path) -> Result<Option<PathBuf>> {
    crate::store::move_aside(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::TempDir;

    #[test]
    fn clearing_moves_the_file_aside_rather_than_destroying_it() {
        let dir = TempDir::new("clear");
        let path = default_path(&dir);
        let state = UiState {
            theme: Some("nord".into()),
        };
        state.save(&path).expect("saves");
        let moved = clear(&path).expect("clears").expect("there was a file");
        assert!(!path.exists());
        assert!(moved.exists());
        assert_eq!(UiState::load(&path), UiState::default());
    }

    #[test]
    fn clearing_nothing_is_not_a_failure() {
        let dir = TempDir::new("clear-none");
        assert!(clear(&default_path(&dir)).expect("no error").is_none());
    }
}
