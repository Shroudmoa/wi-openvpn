//! A one-line question a panel can ask.
//!
//! Most of what the dashboard lets you change is a toggle — units, IO graphs —
//! and a toggle needs no interface beyond the key that flips it. A free-text
//! setting needs somewhere to type, and this is that somewhere: a panel opens it
//! with a label and the value as it stands, reads [`Outcome`] back out of
//! `handle_key`, and decides for itself whether the answer is any good. The
//! prompt has no idea what the value means. A rejected answer comes back with
//! [`Prompt::reject`] and the dialog stays open with the text still in it,
//! because retyping a long path to fix one character is the kind of thing that
//! stops people using a feature at all.

use ratatui::layout::Rect;
use ratatui::style::{Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use ratatui::crossterm::event::{KeyCode, KeyEvent};

use crate::textfield::TextField;
use crate::theme::Theme;

/// What `Tab` offers to finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    /// Nothing; `Tab` does nothing.
    None,
    /// Filesystem paths.
    Paths,
}

/// What a keypress did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Still typing.
    Editing,
    /// Backed out; the panel should close the prompt and change nothing.
    Cancelled,
    /// Enter: whatever was typed. The panel decides whether to accept it.
    Submitted(String),
}

/// The rows drawn under the field: a blank and the help line.
const TRAILER: usize = 2;

/// An open prompt.
#[derive(Debug)]
pub struct Prompt {
    label: &'static str,
    help: &'static str,
    field: TextField,
    error: Option<String>,
    completion: Completion,
}

impl Prompt {
    /// Ask `label`, starting from `value`.
    pub fn new(
        label: &'static str,
        help: &'static str,
        value: &str,
        completion: Completion,
    ) -> Self {
        Self {
            label,
            help,
            field: TextField::with_value(value),
            error: None,
            completion,
        }
    }

    /// Refuse the answer and say why, leaving the text in place to be fixed.
    pub fn reject(&mut self, why: impl Into<String>) {
        self.error = Some(why.into());
    }

    /// The text as it stands. Exposed for tests.
    #[cfg(test)]
    pub fn value(&self) -> &str {
        self.field.value()
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        // A keystroke means the user is dealing with the complaint, so the
        // complaint goes.
        self.error = None;

        match key.code {
            KeyCode::Esc => Outcome::Cancelled,
            KeyCode::Enter => Outcome::Submitted(self.field.trimmed().to_string()),
            _ => self.edit(key),
        }
    }

    /// A key for the text.
    fn edit(&mut self, key: KeyEvent) -> Outcome {
        if key.code == KeyCode::Tab {
            self.complete();
        } else {
            self.field.handle_key(key);
        }
        Outcome::Editing
    }

    /// Extend the text as far as every candidate agrees.
    ///
    /// Completing only to the common prefix is what a shell does, and it is the
    /// behaviour that never surprises: it either finishes the job or stops at
    /// the point where a choice genuinely has to be made. Completing to the
    /// first match instead would silently pick one of several.
    fn complete(&mut self) {
        let typed = self.field.value().to_string();
        let (fixed, stem) = match self.completion {
            Completion::None => return,
            Completion::Paths => match typed.rfind('/') {
                Some(cut) => (typed[..=cut].to_string(), typed[cut + 1..].to_string()),
                None => (String::new(), typed.clone()),
            },
        };

        let candidates = self.candidates(&fixed, &stem);
        let Some(shared) = common_prefix(&candidates) else {
            return;
        };
        if shared.len() <= stem.len() {
            return;
        }

        self.field = TextField::with_value(format!("{fixed}{shared}"));
        self.field.end();
    }

    fn candidates(&self, fixed: &str, stem: &str) -> Vec<String> {
        match self.completion {
            Completion::None => Vec::new(),
            Completion::Paths => {
                let directory = expand_tilde(if fixed.is_empty() { "./" } else { fixed });
                let Ok(entries) = std::fs::read_dir(&directory) else {
                    return Vec::new();
                };
                entries
                    .flatten()
                    .filter_map(|entry| {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if !name.starts_with(stem) {
                            return None;
                        }
                        // A trailing slash on a directory means one Tab gets you
                        // into it rather than up to its edge.
                        let directory = entry.file_type().is_ok_and(|kind| kind.is_dir());
                        Some(if directory { format!("{name}/") } else { name })
                    })
                    .collect()
            }
        }
    }

    /// The help row: the ` · `-separated parts, fitted to `width` by dropping
    /// whole parts.
    ///
    /// The help was ellipsised as prose, and the part that fell off was the
    /// last — `Esc cancels`, the way out, cut to `Esc can…`. Parts are keys and
    /// values, not prose, so they drop whole; and the last part is the way out,
    /// so it is the last to go: the parts before it drop first, from the right.
    fn help_line(&self, width: u16, style: Style) -> Line<'static> {
        let parts = self.help.split(" · ").map(str::to_string).collect();
        crate::grid::assemble(way_out_last(parts, " · ", width, style), width)
    }

    /// Draw the prompt over the middle of `screen`.
    pub fn render(&self, frame: &mut ratatui::Frame, screen: Rect, theme: &Theme) {
        let width = screen.width.clamp(20, 64);
        let height = 1u16
            .saturating_add(TRAILER as u16)
            .saturating_add(crate::frame::FRAME_HEIGHT);
        let popup = crate::frame::centred(screen, width, height);

        // Room for the text, inside the border and its padding — of the popup
        // as drawn. `centred` clamps it to the screen, and measured from the
        // twenty columns asked for, a screen narrower than that cut the help
        // row's way out to `Esc can` with no mark.
        let inner = usize::from(popup.width).saturating_sub(usize::from(crate::frame::FRAME_WIDTH));
        let (visible, cursor) = self.field.visible(inner);

        let mut lines = vec![Line::from(Span::styled(
            visible,
            Style::default().fg(theme.text),
        ))];

        lines.push(Line::from(""));
        lines.push(match &self.error {
            Some(error) => Line::from(Span::styled(
                crate::grid::truncate(error, inner),
                Style::default().fg(theme.error),
            )),
            None => self.help_line(
                u16::try_from(inner).unwrap_or(u16::MAX),
                Style::default().fg(theme.muted),
            ),
        });

        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new(lines).block(crate::frame::dialog_block(theme, self.label, popup.width)),
            popup,
        );

        // A visible cursor, because a text field without one reads as a label.
        //
        // Every step of this is saturating, and that is not defensive habit.
        // `centred` clamps the popup to the screen, so on a terminal one column
        // wide `popup.width` is 1 and the old `popup.x + popup.width - 2`
        // underflowed — a panic in a debug build and a wrap to 65535 in a
        // release one. Reachable by resizing the terminal while a prompt is
        // open, which is exactly when somebody would.
        let right = popup.x.saturating_add(popup.width.saturating_sub(3));
        let x = popup
            .x
            .saturating_add(2)
            .saturating_add(u16::try_from(cursor).unwrap_or(u16::MAX));
        frame.set_cursor_position((x.min(right), popup.y.saturating_add(1)));
    }
}

/// Key hints ending in the way out, as `grid::assemble` parts that fit
/// `width`: whole parts drop, and the last part is the last to go.
///
/// The plain-text form of [`crate::grid::way_out_last`], every part and its
/// `separator` in one `style`.
pub(crate) fn way_out_last(
    parts: Vec<String>,
    separator: &str,
    width: u16,
    style: Style,
) -> Vec<Vec<Span<'static>>> {
    crate::grid::way_out_last(
        parts
            .into_iter()
            .map(|part| vec![Span::styled(part, style)])
            .collect(),
        &Span::styled(separator.to_string(), style),
        width,
    )
}

/// Replace a leading `~` with the user's home directory.
pub fn expand_tilde(path: &str) -> std::path::PathBuf {
    let Some(rest) = path.strip_prefix('~') else {
        return std::path::PathBuf::from(path);
    };
    let Some(home) = dirs::home_dir() else {
        return std::path::PathBuf::from(path);
    };
    home.join(rest.trim_start_matches('/'))
}

/// The longest start every candidate shares, or `None` if there are none.
fn common_prefix(candidates: &[String]) -> Option<String> {
    let first = candidates.first()?;
    let mut shared = first.len();
    for other in &candidates[1..] {
        shared = shared.min(
            first
                .char_indices()
                .zip(other.char_indices())
                .take_while(|((_, a), (_, b))| a == b)
                .map(|((index, a), _)| index + a.len_utf8())
                .last()
                .unwrap_or(0),
        );
    }
    Some(first[..shared].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::TempDir;

    fn press(prompt: &mut Prompt, code: KeyCode) -> Outcome {
        prompt.handle_key(KeyEvent::from(code))
    }

    #[test]
    fn esc_abandons_it() {
        let mut p = Prompt::new("FILE", "help", "x", Completion::None);
        assert_eq!(press(&mut p, KeyCode::Esc), Outcome::Cancelled);
    }

    #[test]
    fn enter_submits_what_was_typed_trimmed() {
        let mut p = Prompt::new("FILE", "help", "  /tmp/x  ", Completion::None);
        assert_eq!(
            press(&mut p, KeyCode::Enter),
            Outcome::Submitted("/tmp/x".into())
        );
    }

    /// Path completion, against a real directory: Tab extends what was typed
    /// to the longest start every match shares, a directory completes with
    /// its slash so the next Tab goes into it, and no match leaves the text
    /// alone.
    #[test]
    fn tab_completes_a_path_to_the_shared_prefix_and_marks_directories() {
        let dir = TempDir::new("complete");
        std::fs::create_dir_all(dir.join("alps")).unwrap();
        std::fs::write(dir.join("alpha.ics"), "").unwrap();
        std::fs::write(dir.join("alphabet.ics"), "").unwrap();
        let base = format!("{}/", dir.display());

        let mut p = Prompt::new("FILE", "help", &format!("{base}al"), Completion::Paths);
        press(&mut p, KeyCode::Tab);
        assert_eq!(
            p.value(),
            format!("{base}alp"),
            "the three matches share `alp`"
        );

        let mut p = Prompt::new("FILE", "help", &format!("{base}alph"), Completion::Paths);
        press(&mut p, KeyCode::Tab);
        assert_eq!(p.value(), format!("{base}alpha"), "two files share `alpha`");

        let mut p = Prompt::new("FILE", "help", &format!("{base}alps"), Completion::Paths);
        press(&mut p, KeyCode::Tab);
        assert_eq!(
            p.value(),
            format!("{base}alps/"),
            "a directory completes into itself"
        );

        let mut p = Prompt::new("FILE", "help", &format!("{base}zzz"), Completion::Paths);
        press(&mut p, KeyCode::Tab);
        assert_eq!(
            p.value(),
            format!("{base}zzz"),
            "nothing matching changes nothing"
        );
    }

    #[test]
    fn a_tilde_means_home_and_nothing_else_is_touched() {
        let home = dirs::home_dir().expect("a home directory");
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/cal.ics"), home.join("cal.ics"));
        assert_eq!(
            expand_tilde("/abs/cal.ics"),
            std::path::PathBuf::from("/abs/cal.ics")
        );
        assert_eq!(
            expand_tilde("rel/cal.ics"),
            std::path::PathBuf::from("rel/cal.ics")
        );
        assert_eq!(expand_tilde(""), std::path::PathBuf::from(""));
    }

    #[test]
    fn the_common_prefix_is_measured_in_characters_not_bytes() {
        let s = |items: &[&str]| items.iter().map(|i| (*i).to_string()).collect::<Vec<_>>();
        assert_eq!(common_prefix(&s(&[])), None);
        assert_eq!(common_prefix(&s(&["alpha"])).as_deref(), Some("alpha"));
        assert_eq!(
            common_prefix(&s(&["alpha", "alphabet"])).as_deref(),
            Some("alpha")
        );
        assert_eq!(common_prefix(&s(&["a", "b"])).as_deref(), Some(""));
        // A cut inside `ü` would be a byte offset that is not a char boundary,
        // and slicing there panics.
        assert_eq!(common_prefix(&s(&["über", "übel"])).as_deref(), Some("übe"));
    }

    /// The whole reason a rejection keeps the text: a path is long, and being
    /// sent back to an empty box to fix one character is how a feature stops
    /// getting used.
    #[test]
    fn a_rejected_answer_keeps_what_was_typed_and_the_next_key_clears_the_complaint() {
        let mut p = Prompt::new("FILE", "help", "Europe/Lundon", Completion::None);
        p.reject("no such file");
        assert!(p.error.is_some());

        press(&mut p, KeyCode::Backspace);
        assert!(p.error.is_none(), "typing dismisses the complaint");
        assert_eq!(p.value(), "Europe/Lundo", "and the text is still there");
    }

    /// `centred` clamps the popup to the screen, so a terminal narrower than
    /// the dialog produced a popup narrower than the arithmetic assumed:
    /// `popup.x + popup.width - 2` underflowed at width 1. A panic in a debug
    /// build, a wrap to 65535 in a release one, and reachable by resizing the
    /// terminal while the prompt is open.
    #[test]
    fn a_terminal_too_small_for_the_dialog_does_not_bring_the_dashboard_down() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        for width in 1..8u16 {
            for height in 1..8u16 {
                let mut terminal =
                    Terminal::new(TestBackend::new(width, height)).expect("terminal");
                let p = Prompt::new("FILE", "help", "some/long/path.ics", Completion::Paths);
                terminal
                    .draw(|f| p.render(f, f.area(), &Theme::default()))
                    .unwrap_or_else(|e| panic!("{width}x{height} failed to draw: {e}"));
            }
        }
    }

    /// The caret sits in the cell after the text, and stays there once the
    /// text is longer than the field.
    #[test]
    fn the_caret_follows_the_text_past_the_width_of_the_field() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let (width, height) = (64u16, 10u16);
        // Either side of the field's sixty cells, and well past them.
        for typed in 50..=75 {
            let mut p = Prompt::new("FILE", "Enter keeps · Esc cancels", "", Completion::None);
            for _ in 0..typed {
                press(&mut p, KeyCode::Char('x'));
            }
            let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            terminal
                .draw(|f| p.render(f, f.area(), &Theme::default()))
                .expect("draw");
            let caret = terminal.get_cursor_position().expect("a caret");
            let buffer = terminal.backend().buffer();
            let last = (0..width)
                .rev()
                .find(|&x| buffer[(x, caret.y)].symbol() == "x")
                .unwrap_or_else(|| panic!("nothing typed on the caret's row at {typed}"));
            assert_eq!(
                caret.x,
                last + 1,
                "with {typed} typed the caret is not in the cell after the last one drawn"
            );
        }
    }
}
