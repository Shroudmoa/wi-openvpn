//! Failure lab: common OpenVPN breakages, symptoms, and fixes.

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Wrap};

use crate::frame::Binding;
use crate::panel::{KeyOutcome, Panel, RenderContext};

struct Case {
    name: &'static str,
    symptom: &'static str,
    cause: &'static str,
    must_match: &'static [&'static str],
    wg: &'static [&'static str],
    system: &'static [&'static str],
    fix: &'static [&'static str],
}

const CASES: &[Case] = &[
    Case {
        name: "Handshake did not complete",
        symptom: "`wg show` lists the peer but `latest handshake` stays empty; no traffic flows.",
        cause: "Endpoint unreachable, UDP blocked, wrong peer public key, or no packet ever routed into wg0.",
        must_match: &["Endpoint IP/hostname and UDP port", "Public key on each side belongs to the other's private key", "Firewall allows inbound UDP 51820", "A route sends traffic into wg0 to trigger the handshake"],
        wg: &["peer: <key>", "  endpoint: 203.0.113.1:51820", "  latest handshake: (none)", "  transfer: 0 B received, 0 B sent"],
        system: &["journalctl -u wg-quick@wg0", "dmesg | grep -i openvpn", "tcpdump -ni any udp port 51820"],
        fix: &["Ping the endpoint and confirm UDP 51820 in both directions.", "Re-check that each PublicKey line matches the other side's private key.", "Start a handshake deliberately: ping the peer's tunnel address or run wg-quick up."],
    },
    Case {
        name: "Handshake works, no traffic",
        symptom: "A recent handshake and rising packets on one side, but pings or TCP to the remote subnet fail.",
        cause: "AllowedIPs disagree with the routes, forwarding is off, or a firewall drops forwarded packets.",
        must_match: &["Peer AllowedIPs include the destination prefix", "Local route table points that prefix at wg0", "net.ipv4.ip_forward = 1 on routers", "Forward chain accepts wg0 traffic"],
        wg: &["allowed ips: 10.0.0.2/32, 10.2.0.0/24", "latest handshake: 3 seconds ago", "transfer: 1.2 KiB received, 1.1 KiB sent"],
        system: &["ip route get 10.2.0.10", "sysctl net.ipv4.ip_forward", "nft list ruleset | grep -i wg0"],
        fix: &["Add the missing prefix to the peer's AllowedIPs on both ends.", "Confirm `ip route get <dst>` selects wg0.", "Enable forwarding and allow wg0 in the firewall."],
    },
    Case {
        name: "One direction only",
        symptom: "A can reach B, but B cannot reach A; or replies never arrive.",
        cause: "Asymmetric AllowedIPs, a missing return route, or a NAT/firewall rule that only matches one side.",
        must_match: &["Both peers list the other's source prefix", "Return route exists on the far side", "NAT covers the tunnel subnet, not just one host", "No overlapping LAN prefix steals the route"],
        wg: &["A: allowed ips: 10.0.0.2/32, 10.2.0.0/24", "B: allowed ips: 10.0.0.1/32  (missing 10.1.0.0/24)", "transfer: A sent 9 KiB, received 0 B"],
        system: &["ip route", "conntrack -L | grep 10.0.0", "tcpdump -ni wg0 icmp"],
        fix: &["Make the AllowedIPs mirror image of the traffic each side must send.", "Add the return route on the remote host.", "Check overlapping subnets and policy routing."],
    },
    Case {
        name: "DNS leak / no DNS after connect",
        symptom: "IP addresses work but names fail, or queries go to the local ISP resolver instead of the VPN.",
        cause: "DNS was not set by the client, resolvconf/systemd-resolved was not updated, or the resolver is unreachable through the tunnel.",
        must_match: &["DNS server reachable through AllowedIPs", "Client applies DNS on connect", "Split tunnel includes the DNS resolver", "No competing default-route DNS policy"],
        wg: &["# wg-quick did not apply DNS", "DNS line missing from [Interface]", "resolv.conf still points at 192.168.1.1"],
        system: &["resolvectl status wg0", "resolvectl query vpn.example", "journalctl -u systemd-resolved"],
        fix: &["Set `DNS = 10.10.0.1` in the client's [Interface].", "Install resolvconf or let systemd-resolved manage wg0.", "Make sure the DNS server's address is inside the client's AllowedIPs."],
    },
    Case {
        name: "MTU / large packets hang",
        symptom: "Small pings work, but SSH, HTTPS uploads or large downloads stall.",
        cause: "The tunnel MTU is larger than the path can carry, and ICMP fragmentation-needed is filtered.",
        must_match: &["Tunnel MTU fits the outer path", "PMTUD ICMP is not blocked", "TCP MSS is clamped where needed", "IPv6 path MTU is considered too"],
        wg: &["interface: wg0", "  mtu: 1500  (too high over a 1500-byte path)", "ping -M do -s 1400 10.0.0.2  -> fails"],
        system: &["ip link show wg0", "tracepath 10.0.0.2", "nft list ruleset | grep icmp"],
        fix: &["Set `MTU = 1420` (IPv4) or `1380` (IPv6) in [Interface].", "Clamp TCP MSS on the router.", "Allow ICMP fragmentation-needed so PMTUD can work."],
    },
    Case {
        name: "NAT mapping expires",
        symptom: "The tunnel works, then goes silent after an idle period until the client sends something.",
        cause: "A peer behind NAT has no PersistentKeepalive, so the UDP mapping times out.",
        must_match: &["PersistentKeepalive on the NATed side", "Interval below the NAT timeout", "Endpoint learned from authenticated packets", "Firewall state does not expire first"],
        wg: &["peer: <client-key>", "  endpoint: 198.51.100.44:49712", "  latest handshake: 6 minutes ago", "transfer: 4 KiB received, 0 B sent"],
        system: &["conntrack -L | grep 51820", "tcpdump -ni any udp port 51820", "watch -n5 wg show wg0 latest-handshakes"],
        fix: &["Add `PersistentKeepalive = 25` to the client's [Peer].", "Do not put it on every peer unless needed.", "Confirm the firewall's UDP timeout is longer than the keepalive interval."],
    },
    Case {
        name: "Key mismatch / unauthorized peer",
        symptom: "The peer is configured but never answers; the other side may log an invalid MAC or unknown key.",
        cause: "The PublicKey does not correspond to the remote PrivateKey, or a PresharedKey is set on only one side.",
        must_match: &["PublicKey == remote PrivateKey's public half", "PresharedKey identical on both ends (or absent on both)", "The right peer block received the packet", "No typo or clipboard truncation in the key"],
        wg: &["peer: <wrong-key>", "  latest handshake: (none)", "  transfer: 0 B received, 0 B sent"],
        system: &["dmesg | grep -i 'invalid mac'", "wg show wg0 public-key", "wg pubkey < remote-private.key"],
        fix: &["Regenerate the keypair or copy the exact public key again.", "Derive the public key from the private key with `wg pubkey`.", "Remove PresharedKey from both sides to test, then add the same value back."],
    },
    Case {
        name: "Roaming endpoint stuck",
        symptom: "A laptop or phone moved networks and the tunnel stays dead until the interface is restarted.",
        cause: "No authenticated packet reaches the server from the new address, or a stale endpoint is pinned in config.",
        must_match: &["Client sends a handshake or keepalive after roaming", "Server accepts authenticated packets from a new source", "Endpoint is not hard-pinned only on the server", "NAT/firewall allows the new source"],
        wg: &["peer: <phone-key>", "  endpoint: 198.51.100.44:49712  (stale)", "  latest handshake: 12 minutes ago"],
        system: &["wg show wg0 endpoints", "journalctl -u wg-quick@wg0", "tcpdump -ni any udp port 51820"],
        fix: &["Set PersistentKeepalive on the roaming client.", "Let the server learn the endpoint instead of pinning it.", "Force a new handshake by restarting the client interface."],
    },
];

#[derive(Debug)]
pub struct FailureLabPanel { idx: usize }

impl FailureLabPanel {
    pub fn new(_config: crate::config::FailureLabConfig) -> Self { Self { idx: 0 } }
}

fn section(theme: &crate::theme::Theme, title: &str) -> Line<'static> {
    Line::from(Span::styled(title.to_string(), Style::default().fg(theme.label).add_modifier(Modifier::BOLD)))
}
fn bullet(theme: &crate::theme::Theme, sym: &str, color: ratatui::style::Color, text: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("  {sym} "), Style::default().fg(color)),
        Span::styled(text.to_string(), Style::default().fg(theme.text)),
    ])
}
fn code(theme: &crate::theme::Theme, text: &str) -> Line<'static> {
    Line::from(Span::styled(format!("    {text}"), Style::default().fg(theme.text)))
}

impl Panel for FailureLabPanel {
    fn title(&self) -> String { "Failure Lab".to_string() }
    fn counter(&self) -> Option<String> { Some(format!("{}/{}", self.idx + 1, CASES.len())) }
    fn bindings(&self) -> &[Binding] {
        const B: &[Binding] = &[
            Binding::primary("j/]", "next case"),
            Binding::primary("k/[", "prev case"),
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
        let cols = Layout::horizontal([Constraint::Percentage(30), Constraint::Percentage(70)]).split(area);

        let items: Vec<ListItem> = CASES.iter().enumerate().map(|(i, case)| {
            let sel = i == self.idx;
            let style = if sel { Style::default().fg(ctx.theme.accent).add_modifier(Modifier::BOLD) } else { Style::default().fg(ctx.theme.text) };
            let mark = if sel { "▸ " } else { "  " };
            ListItem::new(Line::from(Span::styled(format!("{mark}{}", case.name), style)))
        }).collect();
        let list = List::new(items).block(Block::default().borders(Borders::ALL).title(" Cases ").border_style(Style::default().fg(if ctx.focused { ctx.theme.border_focused } else { ctx.theme.border })));
        frame.render_widget(list, cols[0]);

        let mut lines: Vec<Line<'static>> = Vec::new();
        lines.push(Line::from(Span::styled(c.name, Style::default().fg(ctx.theme.error).add_modifier(Modifier::BOLD))));
        lines.push(Line::from(vec![Span::styled("Symptom: ", Style::default().fg(ctx.theme.muted)), Span::styled(c.symptom, Style::default().fg(ctx.theme.text))]));
        lines.push(Line::from(vec![Span::styled("Cause:   ", Style::default().fg(ctx.theme.muted)), Span::styled(c.cause, Style::default().fg(ctx.theme.text))]));
        lines.push(Line::from(""));
        lines.push(section(ctx.theme, "Must match"));
        for m in c.must_match { lines.push(bullet(ctx.theme, "✓", ctx.theme.success, m)); }
        lines.push(Line::from(""));
        lines.push(section(ctx.theme, "Log clues (wg)"));
        for l in c.wg { lines.push(code(ctx.theme, l)); }
        lines.push(Line::from(""));
        lines.push(section(ctx.theme, "Log clues (journal / dmesg)"));
        for l in c.system { lines.push(code(ctx.theme, l)); }
        lines.push(Line::from(""));
        lines.push(section(ctx.theme, "Fix"));
        for f in c.fix { lines.push(bullet(ctx.theme, "→", ctx.theme.accent, f)); }

        let detail = Paragraph::new(lines).wrap(Wrap { trim: false }).block(Block::default().borders(Borders::ALL).title(" Diagnosis ").border_style(Style::default().fg(if ctx.focused { ctx.theme.border_focused } else { ctx.theme.border })));
        frame.render_widget(detail, cols[1]);
    }
}
