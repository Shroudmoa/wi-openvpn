//! OpenVPN process visualizer panel.
//!
//! Shows curated example OpenVPN handshakes and transport-data flows (no live
//! capture, no interface monitoring).

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Wrap};

use crate::frame::Binding;
use crate::panel::{KeyOutcome, Panel, RenderContext};

const EXAMPLES_TOML: &str = include_str!("../../assets/openvpn_examples.toml");

#[derive(Debug, Clone, serde::Deserialize)]
struct ExampleDb {
    #[serde(default)]
    scenarios: Vec<Scenario>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct Scenario {
    name: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    steps: Vec<Step>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct Step {
    title: String,
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
    #[serde(default)]
    protocol: String,
    #[serde(default)]
    details: Vec<String>,
    #[serde(default)]
    result: String,
}

pub struct OpenvpnPanel {
    scenarios: Vec<Scenario>,
    scenario_idx: usize,
    step_idx: usize,
    auto_advance_secs: u64,
    last_advance: Instant,
}

impl std::fmt::Debug for OpenvpnPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenvpnPanel")
            .field("scenarios", &self.scenarios.len())
            .field("scenario_idx", &self.scenario_idx)
            .field("step_idx", &self.step_idx)
            .finish()
    }
}

impl OpenvpnPanel {
    pub fn new(config: crate::config::OpenvpnConfig) -> Self {
        let db: ExampleDb = toml::from_str(EXAMPLES_TOML).unwrap_or(ExampleDb { scenarios: Vec::new() });
        Self {
            scenarios: db.scenarios,
            scenario_idx: 0,
            step_idx: 0,
            auto_advance_secs: config.auto_advance_secs,
            last_advance: Instant::now(),
        }
    }

    fn current(&self) -> Option<(&Scenario, &Step)> {
        let s = self.scenarios.get(self.scenario_idx)?;
        let step = s.steps.get(self.step_idx)?;
        Some((s, step))
    }

    fn next_step(&mut self) {
        let Some(s) = self.scenarios.get(self.scenario_idx) else { return; };
        if s.steps.is_empty() { return; }
        if self.step_idx + 1 < s.steps.len() {
            self.step_idx += 1;
        } else {
            // move to next scenario, loop
            self.scenario_idx = (self.scenario_idx + 1) % self.scenarios.len();
            self.step_idx = 0;
        }
    }

    fn prev_step(&mut self) {
        if let Some(sc) = self.scenarios.get(self.scenario_idx) {
            if self.step_idx > 0 {
                self.step_idx -= 1;
                return;
            }
            let _ = sc;
        }
        if self.scenarios.is_empty() { return; }
        if self.scenario_idx == 0 {
            self.scenario_idx = self.scenarios.len() - 1;
        } else {
            self.scenario_idx -= 1;
        }
        self.step_idx = self.scenarios.get(self.scenario_idx).map(|s| s.steps.len().saturating_sub(1)).unwrap_or(0);
    }

    fn next_scenario(&mut self) {
        if self.scenarios.is_empty() { return; }
        self.scenario_idx = (self.scenario_idx + 1) % self.scenarios.len();
        self.step_idx = 0;
    }

    fn prev_scenario(&mut self) {
        if self.scenarios.is_empty() { return; }
        if self.scenario_idx == 0 { self.scenario_idx = self.scenarios.len() - 1; } else { self.scenario_idx -= 1; }
        self.step_idx = 0;
    }
}

impl Panel for OpenvpnPanel {
    fn title(&self) -> String {
        "OpenVPN".to_string()
    }

    fn counter(&self) -> Option<String> {
        let s = self.scenarios.get(self.scenario_idx)?;
        Some(format!("{}/{}  step {}/{}", self.scenario_idx + 1, self.scenarios.len(), self.step_idx + 1, s.steps.len().max(1)))
    }

    fn bindings(&self) -> &[Binding] {
        const B: &[Binding] = &[
            Binding::primary("n", "next step"),
            Binding::primary("p", "prev step"),
            Binding::primary("]", "next scenario"),
            Binding::primary("[", "prev scenario"),
        ];
        B
    }

    fn refresh_interval(&self) -> Duration {
        if self.auto_advance_secs == 0 { Duration::from_millis(500) } else { Duration::from_secs(self.auto_advance_secs) }
    }

    fn tick(&mut self) -> bool {
        if self.auto_advance_secs == 0 || self.scenarios.is_empty() {
            return false;
        }
        if self.last_advance.elapsed() >= Duration::from_secs(self.auto_advance_secs) {
            self.last_advance = Instant::now();
            self.next_step();
            return true;
        }
        false
    }

    fn handle_key(&mut self, key: KeyEvent) -> KeyOutcome {
        match key.code {
            KeyCode::Char('n') | KeyCode::Right | KeyCode::Char('l') => { self.next_step(); KeyOutcome::Consumed }
            KeyCode::Char('p') | KeyCode::Left | KeyCode::Char('h') => { self.prev_step(); KeyOutcome::Consumed }
            KeyCode::Char(']') | KeyCode::Char('j') | KeyCode::Down => { self.next_scenario(); KeyOutcome::Consumed }
            KeyCode::Char('[') | KeyCode::Char('k') | KeyCode::Up => { self.prev_scenario(); KeyOutcome::Consumed }
            _ => KeyOutcome::Ignored,
        }
    }

    fn render(&mut self, frame: &mut ratatui::Frame, area: Rect, ctx: RenderContext<'_>) {
        if area.width < 20 || area.height < 6 {
            frame.render_widget(Paragraph::new("Too small"), area);
            return;
        }

        let chunks = Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)]).split(area);

        // Left: scenarios + steps
        let mut items: Vec<ListItem> = Vec::new();
        for (si, sc) in self.scenarios.iter().enumerate() {
            let selected_s = si == self.scenario_idx;
            let marker = if selected_s { "▸" } else { " " };
            let style = if selected_s {
                Style::default().fg(ctx.theme.accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(ctx.theme.muted)
            };
            items.push(ListItem::new(Line::from(vec![
                Span::styled(format!("{marker} "), style),
                Span::styled(sc.name.clone(), style),
            ])));
            if selected_s {
                for (ti, st) in sc.steps.iter().enumerate() {
                    let sel = ti == self.step_idx;
                    let prefix = if sel { "  ● " } else { "  ○ " };
                    let st_style = if sel {
                        Style::default().fg(ctx.theme.title).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(ctx.theme.text)
                    };
                    items.push(ListItem::new(Line::from(Span::styled(format!("{prefix}{}", st.title), st_style))));
                }
                if !sc.summary.is_empty() {
                    items.push(ListItem::new(Line::from(Span::styled(
                        format!("    {}", sc.summary),
                        Style::default().fg(ctx.theme.muted),
                    ))));
                }
            }
        }
        let left = List::new(items).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(if ctx.focused { ctx.theme.border_focused } else { ctx.theme.border }))
                .title(" Flow ")
        );
        frame.render_widget(left, chunks[0]);

        // Right: details
        let right_block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(if ctx.focused { ctx.theme.border_focused } else { ctx.theme.border }))
            .title(" Details ");
        let inner = right_block.inner(chunks[1]);
        frame.render_widget(right_block, chunks[1]);

        let mut lines: Vec<Line> = Vec::new();
        if let Some((sc, step)) = self.current() {
            lines.push(Line::from(vec![
                Span::styled("Scenario: ", Style::default().fg(ctx.theme.muted)),
                Span::styled(sc.name.clone(), Style::default().fg(ctx.theme.accent).add_modifier(Modifier::BOLD)),
            ]));
            if !sc.summary.is_empty() {
                lines.push(Line::from(vec![
                    Span::styled("Summary: ", Style::default().fg(ctx.theme.muted)),
                    Span::styled(sc.summary.clone(), Style::default().fg(ctx.theme.text)),
                ]));
            }
            lines.push(Line::from(vec![
                Span::styled("Step: ", Style::default().fg(ctx.theme.muted)),
                Span::styled(step.title.clone(), Style::default().fg(ctx.theme.title).add_modifier(Modifier::BOLD)),
            ]));
            lines.push(Line::from(vec![
                Span::styled("Direction: ", Style::default().fg(ctx.theme.muted)),
                Span::styled(format!("{} -> {}", step.from, step.to), Style::default().fg(ctx.theme.text)),
            ]));
            lines.push(Line::from(vec![
                Span::styled("Protocol: ", Style::default().fg(ctx.theme.muted)),
                Span::styled(step.protocol.clone(), Style::default().fg(ctx.theme.success)),
            ]));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled("What happens:", Style::default().fg(ctx.theme.label).add_modifier(Modifier::BOLD))));
            for d in &step.details {
                if let Some(code) = d.strip_prefix("| ") {
                    lines.push(Line::from(Span::styled(format!("    {code}"), Style::default().fg(ctx.theme.text))));
                } else if let Some(code) = d.strip_prefix("|") {
                    lines.push(Line::from(Span::styled(format!("    {code}"), Style::default().fg(ctx.theme.text))));
                } else if d.starts_with("# ") {
                    lines.push(Line::from(Span::styled(format!("  {d}"), Style::default().fg(ctx.theme.muted))));
                } else {
                    lines.push(Line::from(vec![
                        Span::styled("  • ", Style::default().fg(ctx.theme.accent)),
                        Span::styled(d.clone(), Style::default().fg(ctx.theme.text)),
                    ]));
                }
            }
            if !step.result.is_empty() {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled("Result:", Style::default().fg(ctx.theme.label).add_modifier(Modifier::BOLD))));
                lines.push(Line::from(vec![
                    Span::styled("  → ", Style::default().fg(ctx.theme.success)),
                    Span::styled(step.result.clone(), Style::default().fg(ctx.theme.text)),
                ]));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Keys: n/p step  [/] scenario  (example data, no live capture)",
                Style::default().fg(ctx.theme.muted),
            )));
        } else {
            lines.push(Line::from(Span::styled("No example data loaded.", Style::default().fg(ctx.theme.warning))));
        }

        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }
}
