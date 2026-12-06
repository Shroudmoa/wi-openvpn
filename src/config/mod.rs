//! Configuration loading.
//!
//! Avam-style config loading, slimmed down for wi-openvpn.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::theme::Theme;

/// The default config written on first run.
pub const DEFAULT_CONFIG: &str = include_str!("../../assets/default_config.toml");

mod layout;
mod plugins;
mod widgets;

pub use layout::{Layout, LayoutPanel, LayoutRow};
pub use plugins::PluginConfig;
pub use widgets::{ConfigMatchConfig, FailureLabConfig, PacketLabConfig, TunnelStateConfig, OpenvpnConfig};

/// Top-level configuration.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub general: General,
    /// External panels are opt-in and named explicitly.
    pub plugins: Vec<PluginConfig>,
    /// The resolved theme.
    #[serde(deserialize_with = "crate::theme::de_theme")]
    pub theme: Theme,
    pub layout: Layout,
    pub openvpn: OpenvpnConfig,
    pub packet_lab: PacketLabConfig,
    pub tunnel_state: TunnelStateConfig,
    pub config_match: ConfigMatchConfig,
    pub failure_lab: FailureLabConfig,
    /// The shell's keys, where the reader has moved them.
    pub keys: crate::keymap::KeysConfig,
    /// Arrange mode, whose only settings are its keys.
    pub arrange: KeysSection,
    /// The `w` picker, whose only settings are its keys.
    pub panel_picker: KeysSection,
    /// The `t` picker, whose only settings are its keys.
    pub theme_picker: KeysSection,
    /// The help overlay (`?`), whose only settings are its scroll keys.
    pub help_overlay: KeysSection,
}

/// A shell mode with nothing to set but its keys.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeysSection {
    pub keys: crate::keymap::KeysConfig,
}

/// Global behaviour.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)]
pub struct General {
    /// How long to wait for an event before looking around again, in milliseconds.
    pub tick_rate_ms: u64,
    /// Draw a border around each panel.
    pub show_borders: bool,
    /// Show the key-hint line at the bottom of the screen.
    pub show_status_bar: bool,
    /// Report mouse clicks and scrolling to the dashboard.
    pub mouse: bool,
    /// Ask crates.io for updates (kept for skeleton compatibility, default off).
    pub check_for_updates: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            tick_rate_ms: 250,
            check_for_updates: false,
            show_borders: true,
            show_status_bar: true,
            mouse: false,
        }
    }
}

impl Config {
    /// Built-in and explicitly declared widget ids, in picker order.
    pub fn widget_names(&self) -> Vec<String> {
        crate::widgets::WIDGET_NAMES
            .iter()
            .map(|name| (*name).to_string())
            .chain(self.plugins.iter().map(|plugin| plugin.id.clone()))
            .collect()
    }

    /// The declaration for an external widget, if one was explicitly named.
    pub fn plugin(&self, id: &str) -> Option<&PluginConfig> {
        self.plugins.iter().find(|plugin| plugin.id == id)
    }

    /// Whether a layout name resolves to a built-in or declared plugin.
    pub fn knows_widget(&self, id: &str) -> bool {
        crate::widgets::is_known_widget(id) || self.plugin(id).is_some()
    }

    /// Load the config at `path`, creating a commented default if none exists.
    pub fn load(path: PathBuf) -> Result<(Self, PathBuf)> {
        if !path.exists() {
            crate::store::write_atomic(&path, DEFAULT_CONFIG)
                .with_context(|| format!("writing default config to {}", path.display()))?;
        }

        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("reading config {}", path.display()))?;
        let mut config: Self = toml::from_str(&raw).map_err(|e| stale_config_hint(&e, &path))?;
        config.resolve_theme(&path)?;
        config.validate()?;
        Ok((config, path))
    }

    /// Turn `theme = "name"` into the colours it stands for.
    fn resolve_theme(&mut self, config_path: &Path) -> Result<()> {
        let Some(name) = self.theme.name.clone() else {
            return Ok(());
        };
        let dir = crate::themes::user_dir(config_path);
        self.theme = crate::themes::resolve(&name, dir.as_deref())?;
        Ok(())
    }

    /// The config `--config` named, else `WI_OPENVPN_CONFIG`, else the platform's.
    pub fn path_or_default(explicit: Option<PathBuf>) -> Result<PathBuf> {
        explicit.map_or_else(Self::default_path, Ok)
    }

    /// Platform-appropriate config location.
    pub fn default_path() -> Result<PathBuf> {
        if let Ok(from_env) = std::env::var("WI_OPENVPN_CONFIG") {
            return Ok(PathBuf::from(from_env));
        }
        let dir = dirs::config_dir()
            .context("could not determine a config directory for this platform")?;
        Ok(dir.join("wi-openvpn").join("config.toml"))
    }

    /// Replace the config at `path` with the shipped defaults, keeping the old one.
    pub fn reset(path: &Path) -> Result<Option<PathBuf>> {
        if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
            let to = crate::store::move_aside(path)?;
            crate::store::write_atomic(path, DEFAULT_CONFIG)
                .with_context(|| format!("writing default config to {}", path.display()))?;
            return Ok(to);
        }
        let backup = match path.try_exists() {
            Ok(true) => {
                let to = crate::store::free_backup_path(path);
                std::fs::copy(path, &to).with_context(|| {
                    format!("backing up {} to {}", path.display(), to.display())
                })?;
                Some(to)
            }
            Ok(false) => None,
            Err(e) => anyhow::bail!("could not check whether {} exists: {e}", path.display()),
        };

        crate::store::write_atomic(path, DEFAULT_CONFIG)
            .with_context(|| format!("writing default config to {}", path.display()))?;
        Ok(backup)
    }

    #[cfg(not(test))]
    fn default_data_dir() -> Result<PathBuf> {
        let dir =
            dirs::data_dir().context("could not determine a data directory for this platform")?;
        Ok(dir.join("wi-openvpn"))
    }

    #[cfg(test)]
    #[allow(clippy::unnecessary_wraps)]
    fn default_data_dir() -> Result<PathBuf> {
        static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        let dir = DIR.get_or_init(|| {
            let dir = std::env::temp_dir().join(format!("wi-openvpn-test-data-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            if let Err(err) = std::fs::create_dir(&dir) {
                panic!("this test run's data directory {}: {err}", dir.display());
            }
            dir
        });
        Ok(dir.clone())
    }

    /// Reject configs that would produce an unusable dashboard.
    pub(crate) fn validate(&self) -> Result<()> {
        crate::keymap::KeyTables::from_config(self)
            .check()
            .map_err(anyhow::Error::msg)?;

        let mut plugin_ids = std::collections::HashSet::new();
        for plugin in &self.plugins {
            plugin.validate()?;
            if crate::widgets::is_known_widget(&plugin.id) {
                anyhow::bail!(
                    "plugin id `{}` conflicts with a built-in widget.",
                    plugin.id
                );
            }
            if !plugin_ids.insert(plugin.id.as_str()) {
                anyhow::bail!("plugin id `{}` is declared more than once.", plugin.id);
            }
        }

        if self.layout.rows.is_empty() {
            anyhow::bail!(
                "`[layout]` has no rows, so there is nothing to draw. Add at least one row."
            );
        }
        for row in &self.layout.rows {
            if row.panels.is_empty() {
                anyhow::bail!("a layout row has an empty `panels` list. Remove the row or give it a panel.");
            }
            for panel in &row.panels {
                if !self.knows_widget(&panel.widget) {
                    anyhow::bail!(
                        "unknown widget `{}`. Available widgets: {}.",
                        panel.widget,
                        self.widget_names().join(", ")
                    );
                }
            }
        }
        Ok(())
    }

    /// Resolve the command sheet path, expanding a leading `~`.
    pub fn commands_path(&self) -> Result<PathBuf> {
        Ok(Self::default_data_dir()?.join("commands.toml"))
    }

    /// Where the update check caches its answer, beside the state file.
    pub fn update_cache_path() -> Result<PathBuf> {
        Ok(crate::update::default_path(&Self::default_data_dir()?))
    }

    /// Every file avam writes into its own data directory.
    pub fn owned_data_files() -> Result<Vec<PathBuf>> {
        let dir = Self::default_data_dir()?;
        Ok(vec![
            Self::state_path()?,
            dir.join("commands.toml"),
            Self::update_cache_path()?,
        ])
    }

    /// Where remembered UI preferences live.
    pub fn state_path() -> Result<PathBuf> {
        Ok(crate::state::default_path(&Self::default_data_dir()?))
    }

    /// Apply remembered preferences over the config.
    pub fn apply_state(&mut self, _state: &crate::state::UiState) {}

    /// Apply a remembered theme name, if there is one and it still loads.
    pub fn apply_state_theme(&mut self, state: &crate::state::UiState, config_path: &Path) {
        let Some(name) = state.theme.as_deref() else {
            return;
        };
        let dir = crate::themes::user_dir(config_path);
        if let Ok(theme) = crate::themes::resolve(name, dir.as_deref()) {
            self.theme = theme;
        }
    }
}

fn stale_config_hint(error: &toml::de::Error, path: &Path) -> anyhow::Error {
    anyhow::anyhow!(
        "{error}\n\nin {}. Run `wi-openvpn --print-config` to see the current format.",
        path.display()
    )
}

/// Expand a leading `~` to the user's home directory.
pub fn expand_tilde(path: &Path) -> PathBuf {
    let Ok(stripped) = path.strip_prefix("~") else {
        return path.to_path_buf();
    };
    dirs::home_dir().map_or_else(|| path.to_path_buf(), |home| home.join(stripped))
}
