//! Packet Lab: decode embedded OpenVPN message samples.
//!
//! OpenVPN has only four message types and a fixed cleartext header. This
//! panel parses those headers locally so the bytes under the cursor are easy to
//! relate to the handshake and transport panels.

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

use crate::frame::Binding;
use crate::panel::{KeyOutcome, Panel, RenderContext};

struct Sample {
    name: &'static str,
    note: &'static str,
    hex: &'static str,
}

const SAMPLES: &[Sample] = &[
    Sample {
        name: "Handshake Initiation (synthetic)",
        note: "Type 1. The sender index, ephemeral public key and MACs are cleartext; static identity and timestamp are encrypted.",
        hex: "01 00 00 00 78 56 34 12 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f 10 11 12 13 14 15 16 17 18 19 1a 1b 1c 1d 1e 1f 20 aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb bb 11 11 11 11 11 11 11 11 11 11 11 11 11 11 11 11 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
    },
    Sample {
        name: "Handshake Response (synthetic)",
        note: "Type 2. Replies to the initiation's sender index and adds the responder's ephemeral key.",
        hex: "02 00 00 00 21 43 65 87 78 56 34 12 21 22 23 24 25 26 27 28 29 2a 2b 2c 2d 2e 2f 30 31 32 33 34 35 36 37 38 39 3a 3b 3c 3d 3e 3f 40 cc cc cc cc cc cc cc cc cc cc cc cc cc cc cc cc 22 22 22 22 22 22 22 22 22 22 22 22 22 22 22 22 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
    },
    Sample {
        name: "Cookie Reply (synthetic)",
        note: "Type 3. Sent under load so the initiator must prove it can receive at its claimed address before trying again.",
        hex: "03 00 00 00 78 56 34 12 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f 10 11 12 13 14 15 16 17 18 dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd dd",
    },
    Sample {
        name: "Transport Data (synthetic)",
        note: "Type 4. The receiver index selects a session; the counter adds replay protection; the inner packet is encrypted.",
        hex: "04 00 00 00 21 43 65 87 01 00 00 00 00 00 00 00 45 00 00 1c 00 00 00 00 40 11 00 00 0a 00 00 01 0a 00 00 02 04 d2 04 d2 00 08 00 00 ee ee ee ee ee ee ee ee ee ee ee ee ee ee ee ee ee ee ee ee 33 33 33 33 33 33 33 33 33 33 33 33 33 33 33 33",
    },
    Sample {
        name: "Transport Data keepalive (synthetic)",
        note: "Type 4 with an empty payload. PersistentKeepalive sends one of these to hold a NAT mapping open.",
        hex: "04 00 00 00 21 43 65 87 02 00 00 00 00 00 00 00 44 44 44 44 44 44 44 44 44 44 44 44 44 44 44 44",
    },
];

#[derive(Debug)]
pub struct PacketLabPanel {
    idx: usize,
}

impl PacketLabPanel {
    pub fn new(_config: crate::config::PacketLabConfig) -> Self {
        Self { idx: 0 }
    }

    fn bytes(&self) -> Vec<u8> {
        let hex: String = SAMPLES[self.idx].hex.chars().filter(|c| !c.is_whitespace()).collect();
        let mut out = Vec::new();
        let mut i = 0;
        let b = hex.as_bytes();
        while i + 1 < b.len() {
            if let (Some(h), Some(l)) = (val(b[i]), val(b[i + 1])) {
                out.push((h << 4) | l);
            }
            i += 2;
        }
        out
    }
}

fn val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn push_kv(lines: &mut Vec<Line<'static>>, k: &str, v: String, theme: &crate::theme::Theme) {
    lines.push(Line::from(vec![
        Span::styled(format!("{k}: "), Style::default().fg(theme.muted)),
        Span::styled(v, Style::default().fg(theme.text)),
    ]));
}

fn code(lines: &mut Vec<Line<'static>>, s: impl Into<String>, theme: &crate::theme::Theme) {
    lines.push(Line::from(Span::styled(format!("    {}", s.into()), Style::default().fg(theme.text))));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn short_hex(bytes: &[u8]) -> String {
    const HEAD: usize = 8;
    if bytes.len() <= HEAD {
        return hex(bytes);
    }
    format!("{}… ({} bytes)", hex(&bytes[..HEAD]), bytes.len())
}

fn u32_le(bytes: &[u8], at: usize) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(raw))
}

fn u64_le(bytes: &[u8], at: usize) -> Option<u64> {
    let raw: [u8; 8] = bytes.get(at..at + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(raw))
}

fn message_type(bytes: &[u8]) -> Option<u8> {
    bytes.first().copied().filter(|t| (1..=4).contains(t))
}

fn section(lines: &mut Vec<Line<'static>>, title: &str, theme: &crate::theme::Theme) {
    lines.push(Line::from(Span::styled(title.to_string(), Style::default().fg(theme.label).add_modifier(Modifier::BOLD))));
}

fn decode(bytes: &[u8], lines: &mut Vec<Line<'static>>, theme: &crate::theme::Theme) -> Result<&'static str, String> {
    let kind = message_type(bytes).ok_or("not a OpenVPN message: the first byte must be 1, 2, 3 or 4")?;
    match kind {
        1 => {
            if bytes.len() != 148 {
                return Err(format!("Handshake Initiation must be 148 bytes, got {}", bytes.len()));
            }
            section(lines, "Handshake Initiation (type 1)", theme);
            push_kv(lines, "  length", bytes.len().to_string(), theme);
            push_kv(lines, "  sender_index", format!("0x{:08x}", u32_le(bytes, 4).unwrap_or_default()), theme);
            push_kv(lines, "  ephemeral", short_hex(&bytes[8..40]), theme);
            push_kv(lines, "  encrypted_static", format!("{} bytes (32 key + 16 tag)", 48), theme);
            push_kv(lines, "  encrypted_timestamp", format!("{} bytes (12 timestamp + 16 tag)", 28), theme);
            push_kv(lines, "  mac1", hex(&bytes[116..132]), theme);
            push_kv(lines, "  mac2", hex(&bytes[132..148]), theme);
            code(lines, "mac1 proves knowledge of the responder public key.", theme);
            code(lines, "mac2 is zero until a cookie reply has been received.", theme);
            Ok("Handshake Initiation")
        }
        2 => {
            if bytes.len() != 92 {
                return Err(format!("Handshake Response must be 92 bytes, got {}", bytes.len()));
            }
            section(lines, "Handshake Response (type 2)", theme);
            push_kv(lines, "  length", bytes.len().to_string(), theme);
            push_kv(lines, "  sender_index", format!("0x{:08x}", u32_le(bytes, 4).unwrap_or_default()), theme);
            push_kv(lines, "  receiver_index", format!("0x{:08x}", u32_le(bytes, 8).unwrap_or_default()), theme);
            push_kv(lines, "  ephemeral", short_hex(&bytes[12..44]), theme);
            push_kv(lines, "  encrypted_nothing", format!("{} bytes (empty payload + 16 tag)", 16), theme);
            push_kv(lines, "  mac1", hex(&bytes[60..76]), theme);
            push_kv(lines, "  mac2", hex(&bytes[76..92]), theme);
            code(lines, "receiver_index echoes the initiation's sender_index.", theme);
            code(lines, "after this response both sides derive transport keys.", theme);
            Ok("Handshake Response")
        }
        3 => {
            if bytes.len() != 64 {
                return Err(format!("Cookie Reply must be 64 bytes, got {}", bytes.len()));
            }
            section(lines, "Cookie Reply (type 3)", theme);
            push_kv(lines, "  length", bytes.len().to_string(), theme);
            push_kv(lines, "  receiver_index", format!("0x{:08x}", u32_le(bytes, 4).unwrap_or_default()), theme);
            push_kv(lines, "  nonce", hex(&bytes[8..32]), theme);
            push_kv(lines, "  encrypted_cookie", hex(&bytes[32..64]), theme);
            code(lines, "the cookie is encrypted to the peer under load.", theme);
            code(lines, "the initiator retries with a fresh mac2 derived from it.", theme);
            Ok("Cookie Reply")
        }
        4 => {
            if bytes.len() < 32 {
                return Err(format!("Transport Data needs at least 32 bytes, got {}", bytes.len()));
            }
            let payload = &bytes[16..bytes.len() - 16];
            section(lines, "Transport Data (type 4)", theme);
            push_kv(lines, "  length", bytes.len().to_string(), theme);
            push_kv(lines, "  receiver_index", format!("0x{:08x}", u32_le(bytes, 4).unwrap_or_default()), theme);
            push_kv(lines, "  counter", u64_le(bytes, 8).unwrap_or_default().to_string(), theme);
            push_kv(lines, "  encrypted_packet", format!("{} bytes", payload.len()), theme);
            push_kv(lines, "  auth_tag", hex(&bytes[bytes.len() - 16..]), theme);
            if payload.is_empty() {
                code(lines, "empty payload: this is a keepalive.", theme);
            } else {
                code(lines, "inner IP packet is encrypted; decrypting needs the session keys.", theme);
            }
            Ok("Transport Data")
        }
        _ => Err("unknown message type".into()),
    }
}

impl Panel for PacketLabPanel {
    fn title(&self) -> String { "Packet Lab".to_string() }
    fn counter(&self) -> Option<String> { Some(format!("{}/{}", self.idx + 1, SAMPLES.len())) }
    fn bindings(&self) -> &[Binding] {
        const B: &[Binding] = &[
            Binding::primary("]", "next sample"),
            Binding::primary("[", "prev sample"),
        ];
        B
    }
    fn handle_key(&mut self, key: KeyEvent) -> KeyOutcome {
        match key.code {
            KeyCode::Char(']') | KeyCode::Char('j') | KeyCode::Down | KeyCode::Right | KeyCode::Char('n') => {
                self.idx = (self.idx + 1) % SAMPLES.len();
                KeyOutcome::Consumed
            }
            KeyCode::Char('[') | KeyCode::Char('k') | KeyCode::Up | KeyCode::Left | KeyCode::Char('p') => {
                if self.idx == 0 { self.idx = SAMPLES.len() - 1; } else { self.idx -= 1; }
                KeyOutcome::Consumed
            }
            _ => KeyOutcome::Ignored,
        }
    }

    fn render(&mut self, frame: &mut ratatui::Frame, area: Rect, ctx: RenderContext<'_>) {
        let sample = &SAMPLES[self.idx];
        let bytes = self.bytes();
        let chunks = Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)]).split(area);

        // Left: decoded
        let mut lines: Vec<Line<'static>> = Vec::new();
        lines.push(Line::from(vec![
            Span::styled("Sample: ", Style::default().fg(ctx.theme.muted)),
            Span::styled(sample.name, Style::default().fg(ctx.theme.accent).add_modifier(Modifier::BOLD)),
        ]));
        lines.push(Line::from(Span::styled(sample.note, Style::default().fg(ctx.theme.muted))));
        lines.push(Line::from(""));

        match decode(&bytes, &mut lines, ctx.theme) {
            Ok(_) => {}
            Err(e) => {
                lines.push(Line::from(Span::styled(format!("Parse error: {e}"), Style::default().fg(ctx.theme.error))));
                lines.push(Line::from(Span::styled("Raw bytes are still shown on the right.", Style::default().fg(ctx.theme.muted))));
            }
        }

        let left = Paragraph::new(lines).wrap(Wrap { trim: false }).block(
            Block::default().borders(Borders::ALL).title(" Decoded ").border_style(Style::default().fg(if ctx.focused { ctx.theme.border_focused } else { ctx.theme.border }))
        );
        frame.render_widget(left, chunks[0]);

        // Right: hex + packet map
        let mut right: Vec<Line<'static>> = Vec::new();
        section(&mut right, "Packet map", ctx.theme);
        match message_type(&bytes) {
            Some(1) => {
                code(&mut right, "+------------- Handshake Initiation (148B) -------------+", ctx.theme);
                code(&mut right, "| type | sender idx | ephemeral(32) | enc static(48)    |", ctx.theme);
                code(&mut right, "| enc timestamp(28) | mac1(16) | mac2(16)              |", ctx.theme);
                code(&mut right, "+-------------------------------------------------------+", ctx.theme);
            }
            Some(2) => {
                code(&mut right, "+------------- Handshake Response (92B) ---------------+", ctx.theme);
                code(&mut right, "| type | sender idx | receiver idx | ephemeral(32)     |", ctx.theme);
                code(&mut right, "| enc nothing(16) | mac1(16) | mac2(16)                |", ctx.theme);
                code(&mut right, "+-------------------------------------------------------+", ctx.theme);
            }
            Some(3) => {
                code(&mut right, "+---------------- Cookie Reply (64B) ------------------+", ctx.theme);
                code(&mut right, "| type | receiver idx | nonce(24) | enc cookie(32)     |", ctx.theme);
                code(&mut right, "+-------------------------------------------------------+", ctx.theme);
            }
            Some(4) => {
                code(&mut right, "+---------------- Transport Data -----------------------+", ctx.theme);
                code(&mut right, "| type | receiver idx | counter(8)                    |", ctx.theme);
                code(&mut right, "| encrypted packet ... | Poly1305 tag(16)              |", ctx.theme);
                code(&mut right, "+-------------------------------------------------------+", ctx.theme);
            }
            _ => {
                code(&mut right, "unknown frame; raw bytes below", ctx.theme);
            }
        }
        right.push(Line::from(""));
        section(&mut right, "Raw hex (embedded sample)", ctx.theme);
        for (row, chunk) in bytes.chunks(16).enumerate() {
            let hexs: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
            let ascii: String = chunk.iter().map(|b| { let c = *b as char; if c.is_ascii_graphic() || c == ' ' { c } else { '.' } }).collect();
            code(&mut right, format!("{:04x}: {:48}  {}", row * 16, hexs.join(" "), ascii), ctx.theme);
        }
        right.push(Line::from(""));
        right.push(Line::from(Span::styled("The parser reads cleartext headers only; decryption needs session keys.", Style::default().fg(ctx.theme.muted))));

        let rightw = Paragraph::new(right).wrap(Wrap { trim: false }).block(
            Block::default().borders(Borders::ALL).title(" Hex / Map ").border_style(Style::default().fg(if ctx.focused { ctx.theme.border_focused } else { ctx.theme.border }))
        );
        frame.render_widget(rightw, chunks[1]);
    }
}
