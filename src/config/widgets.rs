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

/// Packet lab (hex decode) panel settings.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct PacketLabConfig {
    pub keys: crate::keymap::KeysConfig,
}

/// Tunnel state simulation panel settings.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct TunnelStateConfig {
    pub keys: crate::keymap::KeysConfig,
}

/// Config match/checklist panel settings.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ConfigMatchConfig {
    pub keys: crate::keymap::KeysConfig,
}

/// Failure lab panel settings.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct FailureLabConfig {
    pub keys: crate::keymap::KeysConfig,
}
