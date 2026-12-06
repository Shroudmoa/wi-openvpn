//! Widget settings.

use serde::Deserialize;

/// OpenVPN flow/examples panel settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OpenvpnConfig {
    /// Seconds between automatic step advance in the demo (0 = manual only).
    pub auto_advance_secs: u64,
    /// The panel's keys.
    pub keys: crate::keymap::KeysConfig,
}

impl Default for OpenvpnConfig {
    fn default() -> Self {
        Self { auto_advance_secs: 0, keys: crate::keymap::KeysConfig::default() }
    }
}

