//! Built-in widgets and the registry that turns a config name into a panel.
//!
//! wi-openvpn keeps avam's panel-management skeleton, but only OpenVPN-focused widgets.

pub mod config_match;
pub mod failure_lab;
pub mod packet_lab;
pub mod tunnel_state;
pub mod openvpn_panel;

use anyhow::Result;

use crate::config::Config;
use crate::panel::Panel;

/// Every widget id accepted in the `[layout]` table.
pub const WIDGET_NAMES: &[&str] = &["openvpn", "packet_lab", "tunnel_state", "config_match", "failure_lab"];

pub struct KeyScope {
    pub widget: &'static str,
    pub keys: fn(&Config) -> &crate::keymap::KeysConfig,
    pub keys_mut: fn(&mut Config) -> &mut crate::keymap::KeysConfig,
    pub listing: fn(&crate::keymap::KeysConfig) -> Result<Vec<crate::keymap::Listed>, String>,
}

pub const KEY_SCOPES: &[KeyScope] = &[];

pub fn is_known_widget(name: &str) -> bool {
    WIDGET_NAMES.contains(&name)
}

pub fn build(name: &str, config: &Config) -> Result<Option<Box<dyn Panel>>> {
    build_with(name, config, None)
}

pub fn build_with(
    name: &str,
    config: &Config,
    _shell: Option<std::sync::mpsc::Sender<String>>,
) -> Result<Option<Box<dyn Panel>>> {
    let mut panel: Box<dyn Panel> = match name {
        "openvpn" => Box::new(openvpn_panel::OpenvpnPanel::new(config.openvpn.clone())),
        "packet_lab" => Box::new(packet_lab::PacketLabPanel::new(config.packet_lab.clone())),
        "tunnel_state" => Box::new(tunnel_state::TunnelStatePanel::new(config.tunnel_state.clone())),
        "config_match" => Box::new(config_match::ConfigMatchPanel::new(config.config_match.clone())),
        "failure_lab" => Box::new(failure_lab::FailureLabPanel::new(config.failure_lab.clone())),
        _ => {
            let Some(plugin) = config.plugin(name) else {
                return Ok(None);
            };
            Box::new(crate::plugin::PluginPanel::new(plugin.clone()))
        }
    };
    panel.set_keys(config);
    Ok(Some(panel))
}

#[cfg(test)]
pub(crate) mod testing {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    use crate::panel::{Panel, RenderContext};
    use crate::theme::Theme;

    pub(crate) fn rows(buffer: &Buffer) -> Vec<String> {
        let area = buffer.area;
        (area.top()..area.bottom())
            .map(|y| {
                (area.left()..area.right())
                    .map(|x| buffer[(x, y)].symbol())
                    .collect()
            })
            .collect()
    }

    pub(crate) fn render_in(
        panel: &mut dyn Panel,
        width: u16,
        height: u16,
        theme: &Theme,
        focused: bool,
    ) -> Buffer {
        let gradients = theme.gradients();
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("a test backend");
        terminal
            .draw(|frame| {
                panel.render(
                    frame,
                    frame.area(),
                    RenderContext {
                        theme,
                        gradients: &gradients,
                        focused,
                        watch: &crate::watch::WatchLog::default(),
                    },
                );
            })
            .expect("draws");
        terminal.backend().buffer().clone()
    }

    pub(crate) fn rendered(panel: &mut dyn Panel, width: u16, height: u16) -> Buffer {
        render_in(panel, width, height, &Theme::default(), true)
    }

    pub(crate) fn screen(panel: &mut dyn Panel, width: u16, height: u16) -> Vec<String> {
        rows(&rendered(panel, width, height))
            .into_iter()
            .map(|row| row.trim_end().to_string())
            .collect()
    }
}
