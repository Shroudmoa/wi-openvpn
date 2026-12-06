//! Session/state simulator - see what exists at each OpenVPN phase.

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

use crate::frame::Binding;
use crate::panel::{KeyOutcome, Panel, RenderContext};

struct Phase {
    name: &'static str,
    handshake: &'static str,
    session: &'static str,
    encrypted: &'static str,
    keys: &'static [&'static str],
    has: &'static [&'static str],
    notes: &'static [&'static str],
}

const PHASES: &[Phase] = &[
    Phase {
        name: "0. Idle / no interface",
        handshake: "none",
        session: "none",
        encrypted: "nothing (no peer traffic yet)",
        keys: &["(no interface keys loaded)", "(no session keys)"],
        has: &["No wg interface, or the interface is down", "No listen port bound", "No peer public key or AllowedIPs installed"],
        notes: &["Why: OpenVPN is silent until a route and a peer config exist.", "Praxis: `wg show` lists nothing when the interface is not up."],
    },
    Phase {
        name: "1. Interface up / peer configured",
        handshake: "ready (no handshake yet)",
        session: "none",
        encrypted: "nothing yet; the first packet triggers a handshake",
        keys: &["local static private/public keypair loaded", "peer static public key known", "listen port bound (51820 or an ephemeral port)", "PresharedKey if configured"],
        has: &["wg0 exists with its addresses", "AllowedIPs installed as routes and crypto-routing", "No sender/receiver indexes or transport keys"],
        notes: &["AllowedIPs already decides which packets wake the peer.", "Praxis: a missing route means no packet ever triggers a handshake."],
    },
    Phase {
        name: "2. Handshake initiation sent",
        handshake: "INITIATION in progress",
        session: "none",
        encrypted: "static key and timestamp are encrypted inside the initiation",
        keys: &["ephemeral private/public keypair generated", "chaining key seeded from static and ephemeral DH", "encrypted_static + encrypted_timestamp", "mac1 keyed by the peer's public key"],
        has: &["sender index chosen", "receiver index not known yet", "data packets queued while the handshake runs"],
        notes: &["The initiator must already know the responder's public key.", "No response usually means endpoint, firewall or public-key mismatch."],
    },
    Phase {
        name: "3. Handshake response / keys derived",
        handshake: "RESPONSE received, session ready",
        session: "transport keys derived",
        encrypted: "next data packets use ChaCha20-Poly1305",
        keys: &["both ephemeral keys mixed into the transcript", "two directional transport keys", "send/receive counters initialized", "local sender index + peer receiver index"],
        has: &["Latest handshake timestamp set", "Transport session selected by receiver index", "Old session kept briefly during rekey"],
        notes: &["OpenVPN has no separate child-SA exchange; the session is the keys.", "Praxis: `wg show latest-handshakes` now has a timestamp."],
    },
    Phase {
        name: "4. Established (transport data)",
        handshake: "ESTABLISHED",
        session: "type 4 data flowing",
        encrypted: "YES (ChaCha20-Poly1305, one key per direction)",
        keys: &["transport keys active", "64-bit counters per direction", "keepalive timer if PersistentKeepalive is set", "rekey timer running"],
        has: &["Packets routed into wg0 are encrypted", "Incoming packets are authenticated then routed", "Byte counters increase in `wg show transfer`"],
        notes: &["The UDP header is visible; the inner IP packet is not.", "A packet authenticated from a new address updates the endpoint."],
    },
    Phase {
        name: "5. Keepalive / rekey / roaming",
        handshake: "ESTABLISHED (or rekeying)",
        session: "session refreshed as needed",
        encrypted: "all transport packets remain encrypted",
        keys: &["fresh ephemeral handshake before expiry", "new transport keys and counters", "old keys retained briefly for in-flight packets"],
        has: &["Keepalive every PersistentKeepalive seconds", "New handshake about every 2 minutes", "Endpoint updated when a peer changes network"],
        notes: &["A keepalive is an empty type 4 packet, not ICMP.", "Praxis: watch handshake age and transfer counters together."],
    },
];

#[derive(Debug)]
pub struct TunnelStatePanel {
    idx: usize,
}

impl TunnelStatePanel {
    pub fn new(_config: crate::config::TunnelStateConfig) -> Self { Self { idx: 0 } }
}

fn line_kv(theme: &crate::theme::Theme, k: &str, v: &str, val_style: Style) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{k}: "), Style::default().fg(theme.muted)),
        Span::styled(v.to_string(), val_style),
    ])
}

impl Panel for TunnelStatePanel {
    fn title(&self) -> String { "Session / State".to_string() }
    fn counter(&self) -> Option<String> { Some(format!("{}/{}", self.idx + 1, PHASES.len())) }
    fn bindings(&self) -> &[Binding] {
        const B: &[Binding] = &[
            Binding::primary("n", "next phase"),
            Binding::primary("p", "prev phase"),
        ];
        B
    }
    fn handle_key(&mut self, key: KeyEvent) -> KeyOutcome {
        match key.code {
            KeyCode::Char('n') | KeyCode::Right | KeyCode::Down | KeyCode::Char('j') | KeyCode::Char(']') => {
                self.idx = (self.idx + 1) % PHASES.len();
                KeyOutcome::Consumed
            }
            KeyCode::Char('p') | KeyCode::Left | KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('[') => {
                if self.idx == 0 { self.idx = PHASES.len() - 1; } else { self.idx -= 1; }
                KeyOutcome::Consumed
            }
            _ => KeyOutcome::Ignored,
        }
    }

    fn render(&mut self, frame: &mut ratatui::Frame, area: Rect, ctx: RenderContext<'_>) {
        let p = &PHASES[self.idx];
        let chunks = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).split(area);

        let mut left: Vec<Line<'static>> = Vec::new();
        left.push(Line::from(Span::styled("OpenVPN lifecycle", Style::default().fg(ctx.theme.label).add_modifier(Modifier::BOLD))));
        for (i, ph) in PHASES.iter().enumerate() {
            let active = i == self.idx;
            let marker = if active { "●" } else { "○" };
            let style = if active { Style::default().fg(ctx.theme.accent).add_modifier(Modifier::BOLD) } else { Style::default().fg(ctx.theme.muted) };
            left.push(Line::from(Span::styled(format!(" {marker} {}", ph.name), style)));
        }
        left.push(Line::from(""));
        left.push(Line::from(Span::styled("Mental model", Style::default().fg(ctx.theme.label).add_modifier(Modifier::BOLD))));
        left.push(Line::from(Span::styled("  Noise = control plane (authenticates peers, derives keys)", Style::default().fg(ctx.theme.text))));
        left.push(Line::from(Span::styled("  Transport = data plane (encrypts IP packets)", Style::default().fg(ctx.theme.text))));
        left.push(Line::from(Span::styled("  Session = indexes + keys + counters", Style::default().fg(ctx.theme.text))));

        let leftw = Paragraph::new(left).wrap(Wrap { trim: false }).block(
            Block::default().borders(Borders::ALL).title(" Phases ").border_style(Style::default().fg(if ctx.focused { ctx.theme.border_focused } else { ctx.theme.border }))
        );
        frame.render_widget(leftw, chunks[0]);

        let mut right: Vec<Line<'static>> = Vec::new();
        right.push(Line::from(Span::styled(p.name, Style::default().fg(ctx.theme.accent).add_modifier(Modifier::BOLD))));
        right.push(line_kv(ctx.theme, "Handshake", p.handshake, Style::default().fg(ctx.theme.title)));
        right.push(line_kv(ctx.theme, "Transport", p.session, Style::default().fg(ctx.theme.title)));
        right.push(line_kv(ctx.theme, "Encrypted", p.encrypted, Style::default().fg(ctx.theme.success)));
        right.push(Line::from(""));
        right.push(Line::from(Span::styled("Keys / material present", Style::default().fg(ctx.theme.label).add_modifier(Modifier::BOLD))));
        for k in p.keys { right.push(Line::from(vec![Span::styled("  • ", Style::default().fg(ctx.theme.accent)), Span::styled(*k, Style::default().fg(ctx.theme.text))])); }
        right.push(Line::from(""));
        right.push(Line::from(Span::styled("What exists now", Style::default().fg(ctx.theme.label).add_modifier(Modifier::BOLD))));
        for h in p.has { right.push(Line::from(vec![Span::styled("  • ", Style::default().fg(ctx.theme.accent)), Span::styled(*h, Style::default().fg(ctx.theme.text))])); }
        right.push(Line::from(""));
        right.push(Line::from(Span::styled("Why / praxis", Style::default().fg(ctx.theme.label).add_modifier(Modifier::BOLD))));
        for n in p.notes { right.push(Line::from(vec![Span::styled("  → ", Style::default().fg(ctx.theme.success)), Span::styled(*n, Style::default().fg(ctx.theme.text))])); }

        let rightw = Paragraph::new(right).wrap(Wrap { trim: false }).block(
            Block::default().borders(Borders::ALL).title(" State ").border_style(Style::default().fg(if ctx.focused { ctx.theme.border_focused } else { ctx.theme.border }))
        );
        frame.render_widget(rightw, chunks[1]);
    }
}
