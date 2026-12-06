//! Config playground: wg-quick vs systemd-networkd, with "must match" checklist.

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

use crate::frame::Binding;
use crate::panel::{KeyOutcome, Panel, RenderContext};

struct Case {
    name: &'static str,
    quick: &'static [&'static str],
    systemd: &'static [&'static str],
    must_match: &'static [&'static str],
    breaks: &'static [&'static str],
}

const CASES: &[Case] = &[
    Case {
        name: "Site-to-site (static peers)",
        quick: &[
            "# /etc/openvpn/wg0.conf (gateway A)",
            "[Interface]",
            "Address = 10.0.0.1/24",
            "ListenPort = 51820",
            "PrivateKey = <A-private-key>",
            "PostUp = sysctl -w net.ipv4.ip_forward=1",
            "PostUp = iptables -A FORWARD -i wg0 -j ACCEPT",
            "",
            "[Peer]",
            "PublicKey = <B-public-key>",
            "AllowedIPs = 10.0.0.2/32, 10.2.0.0/24",
            "Endpoint = 203.0.113.1:51820",
            "PersistentKeepalive = 25",
        ],
        systemd: &[
            "# /etc/systemd/network/20-wg0.netdev",
            "[NetDev]",
            "Name = wg0",
            "Kind = openvpn",
            "",
            "[OpenVPN]",
            "PrivateKey = <A-private-key>",
            "ListenPort = 51820",
            "",
            "[OpenVPNPeer]",
            "PublicKey = <B-public-key>",
            "AllowedIPs = 10.0.0.2/32",
            "AllowedIPs = 10.2.0.0/24",
            "Endpoint = 203.0.113.1:51820",
            "PersistentKeepalive = 25",
            "",
            "# /etc/systemd/network/20-wg0.network",
            "[Match]  Name = wg0",
            "[Network]  Address = 10.0.0.1/24",
        ],
        must_match: &[
            "A's private key matches the public key B has for A",
            "B's private key matches the public key A has for B",
            "Endpoint address and UDP port reachable both ways",
            "AllowedIPs mirror the subnets each side must reach",
            "PresharedKey identical on both peers, if used",
        ],
        breaks: &[
            "Wrong public key -> handshake timeout",
            "Firewall blocks UDP 51820 -> no response",
            "AllowedIPs missing a subnet -> handshake, but no route/traffic",
            "No forwarding/NAT -> tunnel up but LAN unreachable",
        ],
    },
    Case {
        name: "Road-warrior server",
        quick: &[
            "# /etc/openvpn/wg0.conf (server)",
            "[Interface]",
            "Address = 10.10.0.1/24",
            "ListenPort = 51820",
            "PrivateKey = <server-private-key>",
            "PostUp = sysctl -w net.ipv4.ip_forward=1",
            "PostUp = iptables -t nat -A POSTROUTING \\",
            "  -s 10.10.0.0/24 -o eth0 -j MASQUERADE",
            "",
            "[Peer]  # laptop",
            "PublicKey = <laptop-public-key>",
            "AllowedIPs = 10.10.0.2/32",
            "",
            "[Peer]  # phone",
            "PublicKey = <phone-public-key>",
            "AllowedIPs = 10.10.0.3/32",
        ],
        systemd: &[
            "# one [OpenVPNPeer] block per device",
            "[OpenVPNPeer]",
            "PublicKey = <laptop-public-key>",
            "AllowedIPs = 10.10.0.2/32",
            "",
            "[OpenVPNPeer]",
            "PublicKey = <phone-public-key>",
            "AllowedIPs = 10.10.0.3/32",
            "",
            "# client .netdev",
            "[OpenVPNPeer]",
            "PublicKey = <server-public-key>",
            "Endpoint = vpn.example:51820",
            "AllowedIPs = 0.0.0.0/0, ::/0",
            "PersistentKeepalive = 25",
            "",
            "# client DNS via [Network]",
            "DNS = 10.10.0.1",
        ],
        must_match: &[
            "Every client has a unique keypair and tunnel address",
            "Server AllowedIPs use each client's /32, not 0.0.0.0/0",
            "Client AllowedIPs include the server tunnel address/DNS",
            "DNS and routes match the chosen full or split tunnel",
            "Forwarding and NAT exist if clients reach another LAN",
        ],
        breaks: &[
            "Duplicate client address -> one device steals the route",
            "Server AllowedIPs 0.0.0.0/0 on one peer -> other peers unreachable",
            "Missing DNS -> names fail while IP traffic works",
            "Client behind NAT without keepalive -> idle tunnel goes silent",
        ],
    },
    Case {
        name: "Split-tunnel client (behind NAT)",
        quick: &[
            "# /etc/openvpn/wg0.conf (laptop)",
            "[Interface]",
            "Address = 10.10.0.2/32",
            "PrivateKey = <client-private-key>",
            "DNS = 10.10.0.1",
            "",
            "[Peer]",
            "PublicKey = <server-public-key>",
            "Endpoint = vpn.example:51820",
            "AllowedIPs = 10.10.0.0/24, 192.168.50.0/24",
            "PersistentKeepalive = 25",
            "",
            "# Internet traffic stays on the local default route.",
        ],
        systemd: &[
            "# /etc/systemd/network/20-wg0.netdev",
            "[NetDev]",
            "Name = wg0",
            "Kind = openvpn",
            "",
            "[OpenVPN]",
            "PrivateKey = <client-private-key>",
            "",
            "[OpenVPNPeer]",
            "PublicKey = <server-public-key>",
            "Endpoint = vpn.example:51820",
            "AllowedIPs = 10.10.0.0/24",
            "AllowedIPs = 192.168.50.0/24",
            "PersistentKeepalive = 25",
            "",
            "# /etc/systemd/network/20-wg0.network",
            "[Match]  Name = wg0",
            "[Network]  Address = 10.10.0.2/32",
            "[Network]  DNS = 10.10.0.1",
        ],
        must_match: &[
            "Client AllowedIPs equal the prefixes that should enter the VPN",
            "Server AllowedIPs for this client include 10.10.0.2/32",
            "DNS points at a resolver reachable through the tunnel",
            "Keepalive is set on the NATed side",
            "MTU fits the path (often 1420 over IPv4)",
        ],
        breaks: &[
            "Default route captured by 0.0.0.0/0 -> full tunnel surprise",
            "No keepalive -> NAT mapping expires and pings stop",
            "Overlapping local LAN and VPN prefix -> route conflict",
            "MTU too high -> large uploads hang, small pings pass",
        ],
    },
];

#[derive(Debug)]
pub struct ConfigMatchPanel { idx: usize }

impl ConfigMatchPanel {
    pub fn new(_config: crate::config::ConfigMatchConfig) -> Self { Self { idx: 0 } }
}

fn code_line(theme: &crate::theme::Theme, s: &str) -> Line<'static> {
    Line::from(Span::styled(format!("  {s}"), Style::default().fg(theme.text)))
}

impl Panel for ConfigMatchPanel {
    fn title(&self) -> String { "Config Match".to_string() }
    fn counter(&self) -> Option<String> { Some(format!("{}/{}", self.idx + 1, CASES.len())) }
    fn bindings(&self) -> &[Binding] {
        const B: &[Binding] = &[
            Binding::primary("]", "next case"),
            Binding::primary("[", "prev case"),
        ];
        B
    }
    fn handle_key(&mut self, key: KeyEvent) -> KeyOutcome {
        match key.code {
            KeyCode::Char(']') | KeyCode::Char('j') | KeyCode::Down | KeyCode::Right | KeyCode::Char('n') => { self.idx = (self.idx + 1) % CASES.len(); KeyOutcome::Consumed }
            KeyCode::Char('[') | KeyCode::Char('k') | KeyCode::Up | KeyCode::Left | KeyCode::Char('p') => { if self.idx == 0 { self.idx = CASES.len()-1; } else { self.idx -= 1; } KeyOutcome::Consumed }
            _ => KeyOutcome::Ignored,
        }
    }

    fn render(&mut self, frame: &mut ratatui::Frame, area: Rect, ctx: RenderContext<'_>) {
        let c = &CASES[self.idx];
        let cols = Layout::horizontal([Constraint::Percentage(34), Constraint::Percentage(33), Constraint::Percentage(33)]).split(area);

        let mut left: Vec<Line<'static>> = Vec::new();
        left.push(Line::from(Span::styled(c.name, Style::default().fg(ctx.theme.accent).add_modifier(Modifier::BOLD))));
        left.push(Line::from(Span::styled("wg-quick", Style::default().fg(ctx.theme.label).add_modifier(Modifier::BOLD))));
        for l in c.quick { left.push(code_line(ctx.theme, l)); }
        let lw = Paragraph::new(left).wrap(Wrap { trim: false }).block(Block::default().borders(Borders::ALL).title(" wg-quick ").border_style(Style::default().fg(if ctx.focused { ctx.theme.border_focused } else { ctx.theme.border })));
        frame.render_widget(lw, cols[0]);

        let mut mid: Vec<Line<'static>> = Vec::new();
        mid.push(Line::from(Span::styled("Same tunnel, other stack", Style::default().fg(ctx.theme.muted))));
        mid.push(Line::from(Span::styled("systemd-networkd", Style::default().fg(ctx.theme.label).add_modifier(Modifier::BOLD))));
        for l in c.systemd { mid.push(code_line(ctx.theme, l)); }
        let mw = Paragraph::new(mid).wrap(Wrap { trim: false }).block(Block::default().borders(Borders::ALL).title(" systemd-networkd ").border_style(Style::default().fg(if ctx.focused { ctx.theme.border_focused } else { ctx.theme.border })));
        frame.render_widget(mw, cols[1]);

        let mut right: Vec<Line<'static>> = Vec::new();
        right.push(Line::from(Span::styled("Must match", Style::default().fg(ctx.theme.label).add_modifier(Modifier::BOLD))));
        for m in c.must_match { right.push(Line::from(vec![Span::styled("  ✓ ", Style::default().fg(ctx.theme.success)), Span::styled(*m, Style::default().fg(ctx.theme.text))])); }
        right.push(Line::from(""));
        right.push(Line::from(Span::styled("Common breaks / symptoms", Style::default().fg(ctx.theme.label).add_modifier(Modifier::BOLD))));
        for b in c.breaks { right.push(Line::from(vec![Span::styled("  ! ", Style::default().fg(ctx.theme.warning)), Span::styled(*b, Style::default().fg(ctx.theme.text))])); }
        let rw = Paragraph::new(right).wrap(Wrap { trim: false }).block(Block::default().borders(Borders::ALL).title(" Checklist ").border_style(Style::default().fg(if ctx.focused { ctx.theme.border_focused } else { ctx.theme.border })));
        frame.render_widget(rw, cols[2]);
    }
}
