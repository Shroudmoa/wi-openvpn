//! The application shell: layout, focus, the event loop and global bindings.
//!
//! The shell knows nothing about what any panel displays. It owns the grid, the
//! focus ring, the frames and the tick schedule, and forwards everything else
//! through the [`Panel`] trait.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};

use crate::config::Config;
use crate::frame::{Binding, FrameSpec};
use crate::keymap::Action;
use crate::panel::{KeyOutcome, Panel, RenderContext};
use crate::state::UiState;
use crate::theme::Gradients;

/// The gap between two hints on the status bar and the arrange legend.
///
/// Three spaces once, which is what a hint list wants when it is not competing
/// for the row — but this row is the one place on the dashboard where width is
/// always short, and six of them were being spent to separate seven hints. Two
/// is still twice the single space inside a hint, so `q quit` still reads as
/// one thing rather than two.
///
/// Named rather than repeated, because the test that proves the bar never
/// draws half a hint rebuilds the bar from this same table and would otherwise
/// hold its own private copy of the gap.
const HINT_GAP: &str = "  ";

/// How long a run of resize keystrokes must be quiet before the layout is
/// written back.
///
/// Long enough to sit out key auto-repeat, short enough that closing the window
/// a moment later still keeps the change.
const RESIZE_SETTLE: Duration = Duration::from_millis(750);

/// Smallest weight a panel or row may be squeezed to.
const MIN_WEIGHT: u16 = 1;

/// Split `total` cells across `weights`, giving no slot more than its maximum
/// and handing what it declines to the slots that can still use it.
///
/// `maxima` pairs with `weights` index for index, so the two must be the same
/// length; both callers build them from the same rows, or from the same row's
/// entries, so they always match.
///
/// A clock cannot use a hundred columns; a calendar cannot use more than its
/// months need. Pure proportional layout gives them the space anyway and they
/// sit in it, while the task list next door runs out of room. So a panel may
/// declare the point past which more space does nothing for it, and the surplus
/// moves sideways to a neighbour that will actually fill it.
///
/// When *every* slot is bounded there is nobody left who can use the surplus,
/// and it is spread back across the whole row rather than left unallocated:
/// panels draw their own frames, so a gap would show as a hole in the middle of
/// the dashboard. Better every panel slightly over its maximum than a seam.
///
/// The emphasis on *spread* is the fix for a real bug. The surplus used to be
/// handed to the slots that could still grow without re-capping them, so on the
/// next pass they were over their own maxima, nobody could absorb it, and the
/// loop broke leaving the whole overshoot on one panel. On the shipped default
/// layout at 400 columns that gave the clock 302 of them — and the clock's
/// numerals stop growing at 158, so about 145 columns were literally blank
/// while the weather panel beside it sat at 51 and the task list below ran out
/// of room. It only appeared once the terminal was wider than the row's maxima
/// summed, which is why nothing caught it until someone opened a 4K terminal.
fn distribute(total: u16, weights: &[u16], maxima: &[Option<u16>]) -> Vec<u16> {
    debug_assert_eq!(weights.len(), maxima.len(), "one maximum per weight");
    let count = weights.len();
    if count == 0 || total == 0 {
        return vec![0; count];
    }

    let mut sizes = proportional(total, weights);

    // Each pass caps whoever is over and re-splits what they gave up. Bounded
    // by the slot count: every pass either caps at least one more slot or ends,
    // because a slot only receives surplus while it is still under its maximum.
    for _ in 0..count {
        let mut surplus: u32 = 0;
        for i in 0..count {
            if let Some(max) = maxima[i]
                && sizes[i] > max
            {
                surplus += u32::from(sizes[i] - max);
                sizes[i] = max;
            }
        }
        if surplus == 0 {
            break;
        }
        // `surplus` was summed out of `sizes`, which sums to `total`.
        let surplus = u16::try_from(surplus).unwrap_or(u16::MAX);

        let takers: Vec<usize> = (0..count)
            .filter(|&i| maxima[i].is_none_or(|max| sizes[i] < max))
            .collect();

        if takers.is_empty() {
            // Every slot is at its declared maximum and there are still cells
            // to place. Spread them across the row in proportion, so the
            // overshoot is shared rather than landing entirely on whichever
            // slot happened to be uncapped last.
            for (i, extra) in proportional(surplus, weights).into_iter().enumerate() {
                sizes[i] = sizes[i].saturating_add(extra);
            }
            break;
        }

        let taker_weights: Vec<u16> = takers.iter().map(|&i| weights[i].max(1)).collect();
        for (slot, extra) in takers.iter().zip(proportional(surplus, &taker_weights)) {
            sizes[*slot] = sizes[*slot].saturating_add(extra);
        }
        // A taker may now be over its own maximum; the next pass caps it.
    }

    sizes
}

/// Split `total` in proportion to `weights`, losing no cells to rounding.
///
/// Largest-remainder rather than plain division: dividing and truncating leaves
/// up to one cell per slot unallocated, which shows up as a ragged right edge.
fn proportional(total: u16, weights: &[u16]) -> Vec<u16> {
    let count = weights.len();
    if count == 0 {
        return Vec::new();
    }
    let sum: u32 = weights.iter().map(|w| u32::from((*w).max(1))).sum();
    if sum == 0 {
        return vec![0; count];
    }

    let mut sizes = Vec::with_capacity(count);
    let mut remainders: Vec<(u32, usize)> = Vec::with_capacity(count);
    let mut used: u32 = 0;

    for (index, weight) in weights.iter().enumerate() {
        let exact = u32::from(total) * u32::from((*weight).max(1));
        let whole = exact / sum;
        remainders.push((exact % sum, index));
        used += whole;
        sizes.push(u16::try_from(whole).unwrap_or(u16::MAX));
    }

    // Hand the leftover cells to the largest remainders, ties by position so
    // the result is stable frame to frame.
    remainders.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut leftover = u32::from(total).saturating_sub(used);
    for (_, index) in remainders {
        if leftover == 0 {
            break;
        }
        sizes[index] = sizes[index].saturating_add(1);
        leftover -= 1;
    }

    sizes
}

/// The index to trade space with: the next one along, or the previous one when
/// `index` is last. `None` when there is nobody to trade with.
fn neighbour_of(index: usize, len: usize) -> Option<usize> {
    if len < 2 {
        return None;
    }
    if index + 1 < len {
        Some(index + 1)
    } else {
        index.checked_sub(1)
    }
}

/// What leads an alert on the status bar.
const ALERT_MARKER: &str = " ⚠ ";

/// The status bar's alert, fitted to a bar `width` cells wide.
///
/// One part for [`crate::grid::assemble`], marker and text together, so the
/// whole thing is measured in cells and abridged as one value. The text used
/// to be cut to the room left beside the marker, counted in characters: right
/// for `⚠`, a cell over for a wide sign such as `🚨`, which the terminal would
/// have taken off the alert's end with no `…`. And a bar narrower than the
/// marker drew the marker over nothing, where now it ends in `…` like any
/// other cut.
fn alert_line(text: &str, width: u16, theme: &crate::theme::Theme) -> Line<'static> {
    crate::grid::assemble(
        vec![vec![
            Span::styled(
                ALERT_MARKER,
                Style::default()
                    .fg(theme.error)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(text.to_string(), Style::default().fg(theme.error)),
        ]],
        width,
    )
}

/// The keys of the shell's four modes, read from the config together, each
/// named for the `[<mode>.keys]` table it comes from.
///
/// Both ways in — the start and a reload or reset from the key map — take
/// their keys from [`ModeKeys::read`] and unpack every field by name, so a
/// fifth mode added here does not compile until both have been told about
/// it. They used to be written out twice, once through the named
/// constructors and once by spelling each scope's name, action table and
/// config field again by hand.
struct ModeKeys {
    arrange: crate::keymap::PanelKeymap<crate::keymap::ArrangeAction>,
    panel_picker: crate::keymap::PanelKeymap<crate::picker::PickerAction>,
    theme_picker: crate::keymap::PanelKeymap<crate::theme_picker::ThemePickerAction>,
    help_overlay: crate::keymap::PanelKeymap<crate::keymap::HelpAction>,
}

impl ModeKeys {
    /// Each mode's `[<mode>.keys]` laid over its defaults, or why one of
    /// them cannot be.
    fn read(config: &Config) -> std::result::Result<Self, String> {
        Ok(Self {
            arrange: crate::keymap::arrange_keymap(&config.arrange.keys)?,
            panel_picker: crate::picker::keymap(&config.panel_picker.keys)?,
            theme_picker: crate::theme_picker::keymap(&config.theme_picker.keys)?,
            help_overlay: crate::keymap::help_keymap(&config.help_overlay.keys)?,
        })
    }
}

/// A panel plus its tick bookkeeping.
struct Slot {
    /// Which widget this is, so a layout change can carry the panel across
    /// rather than rebuilding it. Kept on the slot because the config's
    /// `[layout]` has already been mutated by the time a rebuild runs, so it
    /// no longer says what the *current* panels are.
    widget: String,
    panel: Box<dyn Panel>,
    /// `(row, column)` in `config.layout` of the entry this panel was built
    /// for, so a resize knows which weights the focused panel is made of and
    /// `geometry` which box it draws in. Kept on the slot rather than in a
    /// list beside `slots`, which every builder had to push in step: a widget
    /// that builds nothing leaves a hole in the layout, and an index into one
    /// list read against the other then names some other panel.
    position: (usize, usize),
    /// When this panel last ticked. `None` until it has, which is what makes
    /// the first tick fire immediately.
    ///
    /// Deliberately not "now minus a day": `Instant` on Windows is a duration
    /// since boot, so `checked_sub` there returns `None` on a machine up for
    /// less than that and the `unwrap` was a hard panic before the terminal
    /// was even initialised. `network.rs` already solved the same "the first
    /// sample is not meaningful" problem this way.
    last_tick: Option<Instant>,
    /// Interior rectangle the panel was last drawn into, used to route mouse
    /// events. `None` until the first draw, and while the panel is too small
    /// to render at all — in both cases there is nothing to click.
    area: Option<Rect>,
}

/// The running dashboard.
///
/// The flags are genuinely independent — an overlay being open says nothing
/// about whether the layout needs writing — so grouping them into a struct to
/// satisfy the lint would add a name without adding a meaning.
#[allow(clippy::struct_excessive_bools)]
pub struct App {
    config: Config,
    /// The shell's keys: the defaults with the config's `[keys]` over them.
    keymap: crate::keymap::Keymap,
    /// Arrange mode's keys, from `[arrange.keys]`.
    arrange_keys: crate::keymap::PanelKeymap<crate::keymap::ArrangeAction>,
    /// The `w` picker's keys, from `[panel_picker.keys]`, handed to it as it
    /// opens.
    panel_picker_keys: crate::keymap::PanelKeymap<crate::picker::PickerAction>,
    /// The `t` picker's keys, from `[theme_picker.keys]`.
    theme_picker_keys: crate::keymap::PanelKeymap<crate::theme_picker::ThemePickerAction>,
    /// The help overlay's scroll keys, from `[help_overlay.keys]`.
    help_keys: crate::keymap::PanelKeymap<crate::keymap::HelpAction>,
    gradients: Gradients,
    slots: Vec<Slot>,
    focus: usize,
    show_help: bool,
    /// First visible line of the help overlay.
    help_scroll: u16,
    /// How far the help overlay can scroll, and how tall its viewport is — both
    /// measured during the render that laid it out, because both depend on the
    /// terminal width the text wrapped at. Zero overflow is also what tells the
    /// key handler to leave the arrow keys alone and close on anything.
    help_overflow: u16,
    help_viewport: u16,
    should_quit: bool,
    /// A newer version, if the opt-in check found one. Empty otherwise, and
    /// empty always when the check is off — `App` never starts it, so no test
    /// and no `--print-config` run can reach the network.
    update: crate::update::Found,
    /// Whether the update notice is still on screen. Retired by the first key,
    /// paste or click: a dashboard you leave open all day must not nag, and a
    /// notice that will not go away is a nag.
    show_update_hint: bool,
    /// What has happened since avam started.
    ///
    /// Lives here rather than in the watch log panel because the panel may not
    /// be placed, may be toggled off and on, and is rebuilt whenever the layout
    /// changes. Events would be lost every time, and a log that forgets when
    /// you rearrange the dashboard is not a log.
    watch: crate::watch::WatchLog,
    /// The day the watch log last saw.
    ///
    /// Held here rather than in a panel because the day turning is not any
    /// panel's business — the todo panel happens to notice it too, but a
    /// dashboard whose day-divider disappears when you switch off the task
    /// list would be a strange thing.
    today: jiff::civil::Date,
    /// The watch log, while it is open.
    picker: Option<crate::picker::Picker>,
    /// The shell's outgoing side of the command sheet: commands the user picks
    /// are typed into the live shell. Held here so the sheet and the shell do
    /// not have to know about each other — the shell is the receiver's owner.
    shell_tx: std::sync::mpsc::Sender<String>,
    /// The shell's incoming side: what the command sheet has asked the live
    /// shell to run. Drained by the run loop and typed into the shell panel.
    shell_rx: std::sync::mpsc::Receiver<String>,
    /// The theme picker, while it is open, and the theme to put back if it is
    /// cancelled. Previewing means the live theme is not the committed one, so
    /// the dialog cannot be closed without knowing what it replaced.
    theme_picker: Option<(crate::theme_picker::ThemePicker, crate::theme::Theme)>,
    /// The key map, opened by pressing the help key while help is open.
    keymap_dialog: Option<crate::keymap_dialog::KeymapDialog>,
    /// The layout as it stood when arrange mode opened, kept so that `Esc` can
    /// put it back. Moving panels is a bigger, more spatial change than
    /// toggling one on, and being able to try an arrangement and back out of it
    /// is most of what makes it safe to try at all.
    arranging: Option<Arrangement>,
    /// The config file, so layout changes can be written back to it. `None` in
    /// tests, which is what keeps them off a real user's config.
    config_path: Option<PathBuf>,
    /// When the last `Ctrl+arrow` landed, if one is still unwritten.
    last_resize: Option<Instant>,
    /// Whether the layout has been changed since it was last written.
    layout_dirty: bool,
    /// Why the last layout write failed, if it did. Shown in the picker and
    /// on the bar: a change you made that silently did not persist is the
    /// worst outcome here. Set by [`App::write_layout`] and by nothing else,
    /// so the alert that reads it is true whenever it is lit.
    layout_error: Option<String>,
    /// Why the last layout change was refused, if it was — the last panel,
    /// or a layout the panels would not build from, already put back.
    /// Nothing changed and nothing is unsaved, so it is said in the picker
    /// and not on the bar, and it goes when the picker closes. It used to
    /// share `layout_error`, which put "The layout could not be saved" on
    /// the bar for a save nobody attempted, until some later layout change
    /// happened to succeed.
    layout_notice: Option<String>,
    /// Where to write remembered preferences, once someone asks for that.
    /// `None` in tests, which is what keeps them off a real user's file.
    state_path: Option<PathBuf>,
    /// The last state written, so a keypress that changed nothing writes
    /// nothing.
    saved_state: UiState,
    /// What the config file itself says. Preferences are recorded as the
    /// difference from this, which is what lets one be un-set.
    baseline: UiState,
}

/// What arrange mode has to put back if the user changes their mind.
struct Arrangement {
    layout: crate::config::Layout,
    /// Whether the layout was already unwritten when the mode opened — a resize
    /// a moment earlier, say. Cancelling restores the layout, and must not also
    /// throw away a change that was never part of this arrangement.
    was_dirty: bool,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("panels", &self.slots.len())
            .field("focus", &self.focus)
            .finish_non_exhaustive()
    }
}

impl App {
    /// Build every panel named in the layout, in row-major order.
    pub fn new(config: Config) -> Result<Self> {
        let (shell_tx, shell_rx) = std::sync::mpsc::channel();
        let slots = Self::build_slots(&config, Some(shell_tx.clone()))?;
        Self::around(config, slots, shell_tx, shell_rx)
    }

    /// The shell around panels already built: key tables, gradients and a
    /// dashboard in its opening state.
    fn around(
        config: Config,
        slots: Vec<Slot>,
        shell_tx: std::sync::mpsc::Sender<String>,
        shell_rx: std::sync::mpsc::Receiver<String>,
    ) -> Result<Self> {
        let (keymap, _) = crate::keymap::KeyTables::from_config(&config)
            .check()
            .map_err(anyhow::Error::msg)?;
        // Checked with the rest just above, so this cannot fail.
        let ModeKeys {
            arrange: arrange_keys,
            panel_picker: panel_picker_keys,
            theme_picker: theme_picker_keys,
            help_overlay: help_keys,
        } = ModeKeys::read(&config).map_err(anyhow::Error::msg)?;

        let gradients = config.theme.gradients();
        Ok(Self {
            config,
            keymap,
            arrange_keys,
            panel_picker_keys,
            theme_picker_keys,
            help_keys,
            gradients,
            slots,
            focus: 0,
            show_help: false,
            help_scroll: 0,
            help_overflow: 0,
            help_viewport: 0,
            should_quit: false,
            update: crate::update::Found::default(),
            show_update_hint: true,
            watch: crate::watch::WatchLog::default(),
            today: jiff::ZonedDateTime::now().date(),
            picker: None,
            shell_tx,
            shell_rx,
            theme_picker: None,
            keymap_dialog: None,
            arranging: None,
            config_path: None,
            last_resize: None,
            layout_dirty: false,
            layout_error: None,
            layout_notice: None,
            state_path: None,
            saved_state: UiState::default(),
            baseline: UiState::default(),
        })
    }

    /// Build one panel per entry in the layout, in row-major order.
    fn build_slots(
        config: &Config,
        shell: Option<std::sync::mpsc::Sender<String>>,
    ) -> Result<Vec<Slot>> {
        let mut slots = Vec::new();
        for (row_index, row) in config.layout.rows.iter().enumerate() {
            for (column_index, entry) in row.panels.iter().enumerate() {
                let panel = crate::widgets::build_with(&entry.widget, config, shell.clone())
                    .with_context(|| format!("building the `{}` panel", entry.widget))?;
                if let Some(panel) = panel {
                    slots.push(Slot {
                        widget: entry.widget.clone(),
                        panel,
                        position: (row_index, column_index),
                        last_tick: None,
                        area: None,
                    });
                }
            }
        }

        anyhow::ensure!(
            !slots.is_empty(),
            "no panels were built; check the `[layout]` table in your config"
        );
        Ok(slots)
    }

    /// Reconcile the panels with a changed layout, carrying across every panel
    /// that is still placed.
    ///
    /// This used to throw every panel away and remake them all, on the grounds
    /// that a beat of re-fetching reads as the dashboard responding. That was
    /// wrong, and the demo recording is what showed it: **start the pomodoro,
    /// toggle an unrelated panel, and the timer resets to 25:00.** A running
    /// timer is not a cache that can be refilled — it is the user's state, and
    /// nothing about switching the network panel off says to discard it. The
    /// weather and stocks panels lost their readings the same way and spent a
    /// fetch cycle showing "loading" after any toggle.
    ///
    /// A panel is matched to a layout entry by widget name. Nothing stops a
    /// hand-written config placing the same widget twice — `validate` checks
    /// that names are *known*, not that they are unique — so the surviving
    /// panels are consumed from a pool rather than looked up, and a second
    /// `clocks` entry gets a second panel rather than the same one twice.
    ///
    /// Two orderings matter here:
    ///
    /// 1. Every genuinely new panel is built **before** any existing one is
    ///    disturbed, so a layout that will not build leaves the running
    ///    dashboard exactly as it was. That was already true and is preserved.
    /// 2. Panels are shut down only once the new arrangement is settled, and
    ///    only the ones actually leaving. Dropping them without `shutdown`
    ///    discards the task store's save-on-shutdown and leaks the fetch
    ///    threads.
    ///
    /// This is only ever called after a `[layout]` edit, so no panel's *own*
    /// config can have changed underneath it. A caller that changes, say,
    /// `[weather].units` cannot use this — the carried-over panel would keep
    /// the old setting.
    fn rebuild_panels(&mut self) -> Result<()> {
        use std::collections::{HashMap, VecDeque};

        let desired: Vec<(usize, usize, String)> = self
            .config
            .layout
            .rows
            .iter()
            .enumerate()
            .flat_map(|(row, entry)| {
                entry
                    .panels
                    .iter()
                    .enumerate()
                    .map(move |(column, panel)| (row, column, panel.widget.clone()))
            })
            .collect();

        // What the live panels can supply, by name.
        let mut spare: HashMap<&str, usize> = HashMap::new();
        for slot in &self.slots {
            *spare.entry(slot.widget.as_str()).or_default() += 1;
        }

        // Build only what cannot be carried across. Any failure returns here,
        // with `self` untouched.
        let mut fresh: HashMap<String, VecDeque<Box<dyn Panel>>> = HashMap::new();
        let mut placed = 0usize;
        for (_, _, widget) in &desired {
            if let Some(count) = spare.get_mut(widget.as_str())
                && *count > 0
            {
                *count -= 1;
                placed += 1;
                continue;
            }
            let panel = crate::widgets::build_with(widget, &self.config, Some(self.shell_tx.clone()))
                .with_context(|| format!("building the `{widget}` panel"))?;
            if let Some(panel) = panel {
                fresh.entry(widget.clone()).or_default().push_back(panel);
                placed += 1;
            }
        }

        // Checked before anything is taken apart, so a layout that would leave
        // nothing on screen is refused rather than applied.
        anyhow::ensure!(
            placed > 0,
            "no panels were built; check the `[layout]` table in your config"
        );

        let focused = self.slots.get(self.focus).map(|slot| slot.widget.clone());

        let mut pool: HashMap<String, VecDeque<Slot>> = HashMap::new();
        for slot in std::mem::take(&mut self.slots) {
            pool.entry(slot.widget.clone()).or_default().push_back(slot);
        }

        let mut slots = Vec::with_capacity(placed);
        for (row, column, widget) in desired {
            let carried = pool.get_mut(&widget).and_then(VecDeque::pop_front);
            let slot = carried.or_else(|| {
                fresh
                    .get_mut(&widget)
                    .and_then(VecDeque::pop_front)
                    .map(|panel| Slot {
                        widget: widget.clone(),
                        panel,
                        position: (row, column),
                        last_tick: None,
                        area: None,
                    })
            });
            if let Some(mut slot) = slot {
                // A carried panel is almost certainly somewhere else in the
                // layout now, and on screen. Its place is the entry it was
                // just matched to; its `area`, which mouse events are matched
                // against, is cleared rather than trusted until the next draw
                // sets it.
                slot.position = (row, column);
                slot.area = None;
                slots.push(slot);
            }
        }

        // Whatever is left was removed from the layout.
        for (_, leaving) in pool {
            for mut slot in leaving {
                slot.panel.shutdown();
            }
        }

        // Follow the focused panel to wherever it ended up, rather than leaving
        // the highlight on whatever now occupies its old index.
        self.focus = focused
            .and_then(|widget| slots.iter().position(|slot| slot.widget == widget))
            .unwrap_or_else(|| self.focus.min(slots.len().saturating_sub(1)));
        self.slots = slots;
        Ok(())
    }

    /// Run until the user quits.
    pub fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        let tick_rate = Duration::from_millis(self.config.general.tick_rate_ms.clamp(16, 5_000));

        // Redraw only when something actually changed. Mouse reporting makes
        // this matter: the terminal sends an event for every cell the pointer
        // crosses, and drawing on each one would have a dashboard left open all
        // day burning CPU whenever the mouse passes over it.
        let mut dirty = true;

        while !self.should_quit {
            if dirty {
                terminal.draw(|frame| self.render(frame))?;
                dirty = false;
            }

            if event::poll(self.poll_wait(tick_rate))? {
                match event::read()? {
                    // Only react to presses; on Windows every key also emits a
                    // release event, which would otherwise double every action.
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        self.handle_key(key);
                        // Only keys can move a preference, and only after one
                        // has been handled can it have moved. Cheap because it
                        // compares before writing: an arrow key costs a struct
                        // comparison, not a file.
                        self.persist_preferences();
                        dirty = true;
                    }
                    Event::Paste(text) => dirty |= self.handle_paste(&text),
                    Event::Mouse(mouse) => dirty |= self.handle_mouse(mouse),
                    // Resize re-runs layout against the new frame size, which
                    // is the next draw's job — but that draw has to happen.
                    Event::Resize(_, _) => dirty = true,
                    // The closest thing to "the reader is looking" that a
                    // terminal will tell us. Not every terminal sends it and
                    // tmux forwards it only with `focus-events on`, so it is
                    // an improvement where available rather than the mechanism
                    // — the keypress below carries it everywhere else.
                    //
                    // **Losing focus only.** This used to mark on both, on the
                    // reasoning that gaining focus means they are here now and
                    // losing it means they were here until this moment — each
                    // true in isolation, and together they made the rule line
                    // impossible to see. Returning to the dashboard set "last
                    // looked" to *now*, so everything that arrived while the
                    // reader was away landed on the old side of the line and the
                    // line vanished in the instant they came back to read it.
                    // A terminal that reported focus *correctly* therefore made
                    // the feature less visible than one that did not (#132).
                    //
                    // Leaving is the half that can be recorded without
                    // destroying what it describes: they were present with those
                    // entries on screen, so marking them seen is honest. Coming
                    // back is precisely when the line has to still be there.
                    Event::FocusLost => self.watch.mark_seen(),
                    _ => {}
                }
            }

            dirty |= self.tick_panels();
            dirty |= self.collect_events();
            self.write_settled_resize();

            // Commands the sheet asked the shell to run. Drained here rather
            // than from the sheet, which cannot see the shell's keys: this is
            // the shell's own input path, through the panel like a keystroke.
            while let Ok(command) = self.shell_rx.try_recv() {
                self.run_shell_command(&command);
            }
        }

        self.finish();
        Ok(())
    }

    /// Write a resize once the key has stopped repeating.
    ///
    /// Resizes are batched rather than written per keystroke — `Ctrl+arrow`
    /// auto-repeats, and rewriting the config on every repeat would be absurd
    /// — but they are not batched all the way to exit any more. Closing the
    /// terminal window is a normal way to stop a dashboard you leave open all
    /// day, and it never reaches [`App::finish`]: the process is signalled and
    /// the pending resize is gone. This settles once the repeats stop, which
    /// is the earliest moment the write is not wasted.
    ///
    /// Deliberately not a signal handler. The only thing at risk is this one
    /// write, `SIGKILL` cannot be caught anyway, and the terminal does not
    /// need restoring when the terminal is what went away.
    ///
    /// Not while arrange mode is open. A resize made inside the mode is part
    /// of the arrangement, which Keep (or Ctrl+C, see `finish`) writes and Esc
    /// puts back. Settling it
    /// anyway wrote the file behind the mode's back, so Esc restored the
    /// screen and left the config resized for the next launch. A resize made
    /// before the mode opened is still dirty after Esc and settles here once
    /// the mode has closed.
    fn write_settled_resize(&mut self) {
        if self.arranging.is_none()
            && self.layout_dirty
            && self
                .last_resize
                .is_some_and(|at| at.elapsed() >= RESIZE_SETTLE)
        {
            self.write_layout();
            self.last_resize = None;
        }
    }

    /// Shut the panels down and write whatever is still unwritten.
    ///
    /// That includes an arrangement still open in arrange mode: Ctrl+C keeps
    /// it, as Keep would, and only Esc discards one. Decided by the owner on
    /// 2026-10-07 — Ctrl+C is the way out that always works, and leaving
    /// should not throw away work that is on screen.
    fn finish(&mut self) {
        for slot in &mut self.slots {
            slot.panel.shutdown();
        }
        // Once more on the way out, in case the last thing changed was not a
        // key — and because Ctrl+C reaches here too.
        self.persist_preferences();
        self.write_layout();
    }

    /// Remember preferences to `path` from now on.
    ///
    /// Separate from [`App::new`] so that tests, which build apps constantly,
    /// cannot write to a real user's state file by forgetting to opt out. An
    /// app with no path set simply never persists.
    ///
    /// `loaded` is what was read from that file, so startup does not rewrite a
    /// file it has just read. `baseline` is what the *config* says, taken before
    /// the loaded values were folded in — every write is the difference between
    /// the panels and that.
    pub fn remember_preferences_at(&mut self, path: PathBuf, loaded: UiState, baseline: UiState) {
        self.saved_state = loaded;
        self.baseline = baseline;
        self.state_path = Some(path);
    }

    /// The preferences that differ from the config, which is all that is worth
    /// recording.
    ///
    /// Panels report their current values unconditionally; the comparison is
    /// here, once, so a value set back to what the config says drops out of the
    /// file instead of leaving the earlier change asserted for ever.
    fn collect_preferences(&self) -> UiState {
        let mut current = UiState::default();
        for slot in &self.slots {
            slot.panel.remember(&mut current);
        }
        // The theme is the shell's, not any panel's, so it is reported here —
        // but reported the same way, unconditionally, so invariant 17 holds for
        // it too and picking your config's own theme back retracts the entry.
        //
        // While the theme picker is open the live theme is only a preview, so
        // the one reported is the theme it opened on. Otherwise every arrow
        // key wrote the file, and a dashboard closed mid-browse came back in
        // a theme nobody chose.
        let committed = self
            .theme_picker
            .as_ref()
            .map_or(&self.config.theme, |(_, original)| original);
        current.theme.clone_from(&committed.name);
        current.only_changes_from(&self.baseline)
    }

    /// Write preferences if any of them moved.
    ///
    /// A failed write is deliberately not surfaced. There is no panel that owns
    /// this to show an error in, and the failure costs a sort order that one
    /// keystroke restores — putting a warning on a dashboard designed to be
    /// left open, over that, would be the wrong trade. Task and note saves,
    /// which can lose something you cannot retype, do surface theirs.
    fn persist_preferences(&mut self) {
        let Some(path) = self.state_path.clone() else {
            return;
        };
        let current = self.collect_preferences();
        if current == self.saved_state {
            return;
        }
        if current.save(&path).is_ok() {
            self.saved_state = current;
        }
    }

    /// Drain what the panels have noticed into the log.
    ///
    /// Returns whether anything was recorded, so the dashboard redraws: a new
    /// entry is a visible change if the watch log is on screen, and cheaper to
    /// report unconditionally than to ask whether it is placed.
    fn collect_events(&mut self) -> bool {
        let mut recorded = false;

        // The day turning is the one thing in here that always happens, which
        // matters more than it sounds: with a calendar unconfigured and no task
        // falling due, every other source can go quiet for days and leave the
        // panel looking broken. It is also the most useful divider a log of
        // "what changed while I was away" can have.
        let today = jiff::ZonedDateTime::now().date();
        if today != self.today {
            self.today = today;
            self.watch.push(crate::watch::Event::new(
                "clock",
                format!("{} began", today.strftime("%A %-d %B")),
            ));
            recorded = true;
        }

        for slot in &mut self.slots {
            for event in slot.panel.events() {
                self.watch.push(event);
                recorded = true;
            }
        }
        recorded
    }

    /// Tick every panel whose interval has elapsed, and report whether any of
    /// them said something a viewer could see had changed.
    ///
    /// The distinction is the whole point, and getting it wrong is invisible in
    /// a screenshot and enormous in a profile. This used to return "some
    /// panel's timer fired", which the run loop OR'd straight into `dirty`.
    /// Measured on the shipped nine-panel default at 400x100: **243 redraws a
    /// minute**, and the same 243 whether `show_seconds` was on or off — so
    /// with seconds off the dashboard repainted 243 times to show content that
    /// changed once.
    fn tick_panels(&mut self) -> bool {
        let now = Instant::now();
        let mut changed = false;
        for slot in &mut self.slots {
            let due = slot
                .last_tick
                .is_none_or(|last| now.duration_since(last) >= slot.panel.refresh_interval());
            if due {
                // Not `changed = changed || slot.panel.tick()`: `||`
                // short-circuits once the accumulator is true, and a panel that
                // stops being ticked stops updating. The call goes on the left
                // so the order is visibly load-bearing; `|=` on a `bool` is
                // eager and would be as safe, which is what `run` relies on.
                changed = slot.panel.tick() || changed;
                slot.last_tick = Some(now);
            }
        }
        changed
    }

    /// True when the focused panel is in a text-entry or modal state and global
    /// bindings must not fire.
    fn focus_captures_input(&self) -> bool {
        self.slots
            .get(self.focus)
            .is_some_and(|slot| slot.panel.captures_input())
    }

    /// Send a shell command/script to the live terminal panel.
    fn run_shell_command(&mut self, command: &str) {
        let Some(index) = self.slots.iter().position(|slot| slot.widget == "terminal") else {
            return;
        };
        let mut text = command.replace("\r\n", "\n").replace('\n', "\r");
        if !text.ends_with('\r') {
            text.push('\r');
        }
        if let Some(slot) = self.slots.get_mut(index) {
            slot.panel.inject_input(&text);
        }
    }

    /// Let a focused interactive panel request responsive asynchronous echo
    /// without changing the dashboard-wide polling budget. The floor prevents
    /// an external process from turning the shell into a busy loop.
    fn poll_wait(&self, configured: Duration) -> Duration {
        self.slots
            .get(self.focus)
            .filter(|slot| slot.panel.captures_input() || slot.panel.intercepts_interrupt())
            .map_or(configured, |slot| {
                configured.min(slot.panel.refresh_interval().max(Duration::from_millis(16)))
            })
    }

    fn handle_key(&mut self, key: KeyEvent) {
        // Any key at all retires the update notice. It has been read or it has
        // been ignored; either way it has had its turn.
        self.show_update_hint = false;
        // A keypress is weaker evidence than a focus event — the moments this
        // most wants to be right are the glances that touch nothing — but it is
        // the only evidence available on a terminal that does not report focus.
        self.watch.mark_seen();

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        // Editors get first refusal only for a real selection. No modal panel,
        // child process or external protocol can veto the escape hatch: after
        // the selection collapses, Ctrl+C exits from every state.
        if ctrl && matches!(key.code, KeyCode::Char('c')) {
            // A live shell is a child process, and the interrupt belongs to it:
            // the shell opts in through [`crate::panel::Panel::intercepts_interrupt`],
            // and the interrupt is then offered to it like any other key.
            let shell_wants_it = self
                .slots
                .get(self.focus)
                .is_some_and(|slot| slot.panel.intercepts_interrupt());
            if !shell_wants_it {
                let consumed = self.slots.get_mut(self.focus).is_some_and(|slot| {
                    slot.panel.copy_selection() == crate::panel::KeyOutcome::Consumed
                });
                if consumed {
                    return;
                }
                self.should_quit = true;
                return;
            }
        }

        // The help overlay swallows the next key, whatever it is — except the
        // ones that scroll it, because on an 80x24 terminal the focused panel's
        // own bindings do not fit and a key that cannot be reached is a key
        // that does not exist. Scrolling only binds when there is something
        // below the fold, so on a tall terminal any key still closes it.
        if self.show_help {
            // The help key a second time goes one level deeper, to the full
            // key map. Reached through help rather than on a key of its own:
            // every free letter is some panel's already, and the overlay is
            // where someone wondering about keys has just arrived.
            if self.keymap.action(key) == Some(Action::Help) {
                self.show_help = false;
                self.keymap_dialog = Some(crate::keymap_dialog::KeymapDialog::new());
                return;
            }
            // The scroll keys are `[help_overlay.keys]`, and bind only when
            // there is something below the fold; every other key closes.
            if self.help_overflow > 0 {
                use crate::keymap::HelpAction;
                let page = self.help_viewport.max(1);
                let moved = self.help_keys.action(key).map(|action| match action {
                    HelpAction::Down => self.help_scroll.saturating_add(1),
                    HelpAction::Up => self.help_scroll.saturating_sub(1),
                    HelpAction::PageDown => self.help_scroll.saturating_add(page),
                    HelpAction::PageUp => self.help_scroll.saturating_sub(page),
                    HelpAction::First => 0,
                    HelpAction::Last => self.help_overflow,
                });
                if let Some(to) = moved {
                    self.help_scroll = to.min(self.help_overflow);
                    return;
                }
            }
            self.show_help = false;
            return;
        }

        if let Some(dialog) = self.keymap_dialog.as_mut() {
            match dialog.handle_key(key) {
                crate::keymap_dialog::Request::None => {}
                crate::keymap_dialog::Request::Close => self.keymap_dialog = None,
                crate::keymap_dialog::Request::Reload => self.reload_keys(),
                crate::keymap_dialog::Request::Reset => self.reset_keys(),
            }
            return;
        }

        // The picker is a real dialog rather than a notice, so it reads keys
        // instead of dismissing on any of them.
        if self.theme_picker.is_some() {
            self.handle_theme_picker_key(key);
            return;
        }
        if self.picker.is_some() {
            self.handle_picker_key(key);
            return;
        }

        let resize = self.keymap.action(key).filter(|action| action.is_resize());

        // Arrange mode claims the bare arrows, which is the whole point of it
        // being a mode: no modifier to discover, and no terminal that declines
        // to deliver the chord. The resize keys fall through wherever they
        // have been moved to, so resizing keeps working while you are
        // rearranging — which is when you are most likely to want it — and a
        // key in `[arrange.keys]` that is also a resize key is refused at load
        // for that reason. Any other Ctrl key falls through too, unless
        // `[arrange.keys]` binds it.
        if self.arranging.is_some()
            && resize.is_none()
            && (!ctrl || self.arrange_keys.action(key).is_some())
        {
            self.handle_arrange_key(key);
            return;
        }

        // Resizing is a shell-level concern, the way it is in tmux, so it is
        // claimed before panels get a look. It has to be: the calendar binds
        // the bare arrow keys and does not inspect modifiers, so offering the
        // key onward first would have Ctrl+Left scroll the month instead.
        //
        // A panel in a text-entry state still vetoes it, under the same rule
        // that stops `q` quitting mid-form.
        if let Some(action) = resize
            && !self.focus_captures_input()
        {
            let resized = match action {
                Action::ResizeWider => self.resize_width(true),
                Action::ResizeNarrower => self.resize_width(false),
                Action::ResizeTaller => self.resize_height(true),
                _ => self.resize_height(false),
            };
            // Only a resize that actually moved something needs writing. Held
            // against a minimum, the key repeats without changing anything, and
            // marking those dirty would write the config on shutdown after a
            // session that changed nothing.
            self.layout_dirty |= resized;
            if resized {
                self.last_resize = Some(Instant::now());
            }
            // Swallowed either way: a resize that hit the minimum is still a
            // resize key, and must not fall through to a panel binding.
            return;
        }

        self.dispatch_key(key);
    }

    /// Route a terminal bracketed paste to the focused editor.
    ///
    /// A panel can consume the whole block so a multiline editor preserves
    /// hard lines and literal tabs. Older form fields still receive the same
    /// printable key stream they did before bracketed paste was enabled; it is
    /// dispatched straight to the capturing panel so pasted `q` cannot become
    /// a global quit command.
    ///
    /// The veto is asked again before every key, and the paste ends when it
    /// lapses. A newline is Enter, and Enter commits a one-line form: what
    /// follows it would otherwise reach the panel as commands, which in the
    /// task list means a second line beginning `a` opens another task and
    /// one beginning `dy` deletes the first. The rest is dropped instead.
    ///
    /// A delete confirmation captures input too, and nothing here can tell
    /// it from a form, so the panels that ask one claim a paste themselves
    /// and drop it: typed in, a paste beginning with `y` was the answer.
    fn handle_paste(&mut self, text: &str) -> bool {
        // A paste is the reader acting, as a key is: it retires the update
        // notice and marks the watch log seen. Both change what is on screen,
        // and `run` redraws after a paste only when asked — so every way out
        // of here asks when either did, as `handle_mouse` does with the
        // notice. Without it a paste no panel took left both standing.
        let had_hint = std::mem::take(&mut self.show_update_hint);
        let line_before = self.watch.unseen();
        self.watch.mark_seen();
        let retired = had_hint || self.watch.unseen() != line_before;

        if self.show_help {
            self.show_help = false;
            return true;
        }
        if self.theme_picker.is_some()
            || self.picker.is_some()
            || self.arranging.is_some()
            || self.keymap_dialog.is_some()
        {
            return retired;
        }

        let Some(slot) = self.slots.get_mut(self.focus) else {
            return retired;
        };
        if slot.panel.handle_paste(text) == crate::panel::KeyOutcome::Consumed {
            return true;
        }
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut used = false;
        for character in text.chars() {
            if !slot.panel.captures_input() {
                break;
            }
            let code = match character {
                '\n' => KeyCode::Enter,
                '\t' => KeyCode::Tab,
                c if !c.is_control() => KeyCode::Char(c),
                _ => continue,
            };
            used = slot
                .panel
                .handle_key(KeyEvent::new(code, KeyModifiers::NONE))
                == crate::panel::KeyOutcome::Consumed
                || used;
        }
        used || retired
    }

    /// Read every key table from the config again, for the key map's `r`.
    ///
    /// A keymap that does not check out is reported and not applied: the keys
    /// in force stay in force, so a half-finished edit cannot take away the
    /// key the reader would use to fix it.
    fn reload_keys(&mut self) {
        let result = match self.config_path.as_deref() {
            Some(path) => crate::keymap::read_keys(path),
            None => Err("there is no config file to read keys from".into()),
        };
        let outcome = match result {
            Ok((tables, keymap)) => {
                tables.apply(&mut self.config);
                self.keymap = keymap;
                self.rebind_panels();
                Ok(match self.keys_changed() {
                    0 => "Loaded. Every key is its default.".to_string(),
                    1 => "Loaded. One key differs from its default.".to_string(),
                    n => format!("Loaded. {n} keys differ from their defaults."),
                })
            }
            Err(error) => Err(format!("Kept the keys you had. {error}")),
        };
        self.report_to_key_map(outcome);
    }

    /// Say in the key map how a reload or a reset went: what it did, or why
    /// it did nothing, shown as a failure.
    fn report_to_key_map(&mut self, outcome: std::result::Result<String, String>) {
        let (text, failed) = match outcome {
            Ok(text) => (text, false),
            Err(text) => (text, true),
        };
        if let Some(dialog) = self.keymap_dialog.as_mut() {
            dialog.report(text, failed);
        }
    }

    /// How many actions, the shell's and every panel's, are not on their
    /// default keys.
    fn keys_changed(&self) -> usize {
        let shell = Action::LISTED
            .iter()
            .filter(|action| !self.keymap.is_default(**action))
            .count();
        let panels = self
            .panel_keys()
            .iter()
            .flat_map(|(_, listing)| listing)
            .filter(|listed| !listed.is_default())
            .count();
        shell + panels
    }

    /// Every panel scope's keys as the key map lists them.
    fn panel_keys(&self) -> crate::keymap::PanelListing {
        crate::keymap::KeyTables::from_config(&self.config)
            .check()
            .map(|(_, panels)| panels)
            .unwrap_or_default()
    }

    /// Hand the shell's modes and every live panel their keys from the
    /// config again.
    ///
    /// Both callers apply tables that have just been checked — a reload's,
    /// or the defaults — so the modes' keys always build. Were one somehow
    /// not to, the keys in force stay in force, which is what a reload that
    /// does not check out does too.
    fn rebind_panels(&mut self) {
        if let Ok(ModeKeys {
            arrange,
            panel_picker,
            theme_picker,
            help_overlay,
        }) = ModeKeys::read(&self.config)
        {
            self.arrange_keys = arrange;
            self.panel_picker_keys = panel_picker;
            self.theme_picker_keys = theme_picker;
            self.help_keys = help_overlay;
        }
        for slot in &mut self.slots {
            slot.panel.set_keys(&self.config);
        }
    }

    /// Comment out every key table in the config and go back to the
    /// defaults, for the key map's `d` once the reader has said yes.
    fn reset_keys(&mut self) {
        let result = match self.config_path.as_deref() {
            Some(path) => crate::keymap::reset_file(path),
            None => Err("there is no config file to reset".into()),
        };
        let outcome = match result {
            Ok(edited) => {
                self.keymap = crate::keymap::Keymap::default();
                crate::keymap::KeyTables::default().apply(&mut self.config);
                self.rebind_panels();
                let text = if edited {
                    "Every key is back to its default. Your old key lines are \
                     still in the config, commented out."
                } else {
                    "The config sets no keys, so every key is its default."
                };
                Ok(text.to_string())
            }
            Err(error) => Err(format!("Nothing was changed. {error}")),
        };
        self.report_to_key_map(outcome);
    }

    /// Open arrange mode, remembering what to go back to.
    fn enter_arrange(&mut self) {
        self.arranging = Some(Arrangement {
            layout: self.config.layout.clone(),
            was_dirty: self.layout_dirty,
        });
    }

    /// Move the focused panel, or leave the mode.
    fn handle_arrange_key(&mut self, key: KeyEvent) {
        use crate::arrange::Direction;
        use crate::keymap::ArrangeAction;

        // Esc backs out of it, which is what Esc means everywhere else in
        // avam, and so it is in no table. The picker commits on Esc instead,
        // and that is defensible there because each of its changes is one
        // keystroke to undo; an arrangement is not.
        if key.code == KeyCode::Esc {
            if let Some(before) = self.arranging.take() {
                self.config.layout = before.layout;
                // Rebuilding from a layout that was live a moment ago
                // cannot fail, and if it somehow did there is nothing
                // better to fall back to.
                let _ = self.rebuild_panels();
                self.layout_dirty = before.was_dirty;
            }
            return;
        }
        // The digits pick a panel here as they do outside the mode, and are
        // in no table for the same reason.
        if self.jump_to_slot(key) {
            return;
        }

        let Some(action) = self.arrange_keys.action(key) else {
            return;
        };
        match action {
            // The shifted keys move the whole row rather than the panel,
            // which is the same escalation the clock panel uses: the bare key
            // moves the small thing, the shifted key the thing it sits in.
            //
            // Not `Ctrl+←→↑↓`, which #100 proposed: those resize inside this
            // mode, advertised in the legend and pinned by
            // `ctrl_arrows_still_resize_inside_arrange_mode`.
            ArrangeAction::RowUp => self.move_focused_row(false),
            ArrangeAction::RowDown => self.move_focused_row(true),
            ArrangeAction::MoveLeft => self.move_focused(Direction::Left),
            ArrangeAction::MoveRight => self.move_focused(Direction::Right),
            ArrangeAction::MoveUp => self.move_focused(Direction::Up),
            ArrangeAction::MoveDown => self.move_focused(Direction::Down),
            // Pick a different panel to move without leaving the mode.
            // Rearranging a dashboard means moving several things, and having
            // to commit and re-enter between each one would make a two-panel
            // swap a six-keystroke job.
            ArrangeAction::FocusNext => self.cycle_focus(true),
            ArrangeAction::FocusPrevious => self.cycle_focus(false),
            // Keeping it is the ordinary way out, so it gets the ordinary keys.
            // Written here rather than on every arrow: trying four arrangements
            // should cost one write, and the mode is a natural commit point —
            // the same reasoning as the picker.
            ArrangeAction::Keep => {
                self.arranging = None;
                self.write_layout();
            }
        }
    }

    /// Move the focused panel one step, putting the layout back if the result
    /// will not build.
    fn move_focused(&mut self, direction: crate::arrange::Direction) {
        let Some((row, column)) = self.focused_position() else {
            return;
        };
        let before = self.config.layout.clone();
        if crate::arrange::move_panel(&mut self.config.layout, row, column, direction).is_none() {
            return;
        }

        // Focus follows the panel by name, so the moved panel keeps the
        // highlight wherever it lands and nothing here has to chase it.
        // A move builds no new panel, and only building one can fail, so a
        // refusal is a guard rather than a path, and arrange mode, which
        // draws no picker, has nowhere to say more.
        let _ = self.commit_layout(before);
    }

    /// Move the row the focused panel sits in, up or down, putting the layout
    /// back if the result will not build — silently, for the reason a panel
    /// move gives.
    fn move_focused_row(&mut self, down: bool) {
        let Some((row, _)) = self.focused_position() else {
            return;
        };
        let before = self.config.layout.clone();
        if crate::arrange::move_row(&mut self.config.layout, row, down).is_none() {
            return;
        }

        // Focus follows the panel by name, as it does for a panel move, so the
        // highlight stays on whatever the reader was moving even though every
        // panel in the row changed its flat index.
        let _ = self.commit_layout(before);
    }

    /// Rebuild the panels around the layout now in the config, or put
    /// `before` back and say why not.
    ///
    /// Every change to which panels there are, or where they sit, comes
    /// through here — a panel moved, a row moved, a panel switched on or off.
    /// Two layout changes go around it. A resize only moves weights, which the
    /// next draw reads from the config with no panel rebuilt. Esc in arrange
    /// mode rebuilds the panels itself, from a layout that was live a moment
    /// ago, so there is nothing to undo, and it puts back whether that layout
    /// was already waiting to be written rather than marking it.
    ///
    /// A layout the panels cannot be built from is undone rather than left
    /// half-applied, so the dashboard is always one the config can describe,
    /// and only a change that took is marked as needing to be written. What to
    /// say about a refusal is the caller's: the picker shows it, arrange mode
    /// has nowhere to.
    fn commit_layout(&mut self, before: crate::config::Layout) -> Result<()> {
        if let Err(error) = self.rebuild_panels() {
            // Rebuilding from a layout that was live a moment ago cannot
            // fail, and if it somehow did there is nothing better to fall
            // back to.
            self.config.layout = before;
            let _ = self.rebuild_panels();
            return Err(error);
        }
        self.layout_dirty = true;
        Ok(())
    }

    /// Act on whatever the picker made of a keypress.
    fn handle_picker_key(&mut self, key: KeyEvent) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        match picker.handle_key(key) {
            crate::picker::Action::None => {}
            crate::picker::Action::Toggle(name) => self.toggle_widget(&name),
            crate::picker::Action::Close => {
                self.picker = None;
                self.layout_notice = None;
                // Written on close rather than on every toggle: someone trying
                // three arrangements should cost one write, not three, and the
                // dialog is a natural commit point.
                self.write_layout();
            }
        }
    }

    /// Open the theme picker, remembering the theme to put back on `Esc`.
    ///
    /// The themes directory sits beside the config, so a `--config` somewhere
    /// unusual looks for themes beside *it*. With no config path — which is
    /// only ever the tests — the bundled set is the whole list.
    fn open_theme_picker(&mut self) {
        let dir = self
            .config_path
            .as_deref()
            .and_then(crate::themes::user_dir);
        let picker = crate::theme_picker::ThemePicker::new(
            self.config.theme.name.as_deref(),
            dir.as_deref(),
        )
        .with_keys(self.theme_picker_keys.clone());
        self.theme_picker = Some((picker, self.config.theme.clone()));
    }

    /// Act on whatever the theme picker made of a keypress.
    fn handle_theme_picker_key(&mut self, key: KeyEvent) {
        let Some((picker, original)) = self.theme_picker.as_mut() else {
            return;
        };
        match picker.handle_key(key) {
            crate::theme_picker::Action::None => {}
            crate::theme_picker::Action::Preview(name) => {
                let dir = self
                    .config_path
                    .as_deref()
                    .and_then(crate::themes::user_dir);
                // A theme that will not load is left as a dead row rather than
                // reported: the file is the user's own, they have just watched
                // every other name repaint the screen, and the one that does
                // nothing is legible enough. Anything louder would put an error
                // dialog on top of a colour picker.
                if let Ok(theme) = crate::themes::resolve(&name, dir.as_deref()) {
                    self.apply_theme(theme);
                }
            }
            crate::theme_picker::Action::Accept => {
                self.theme_picker = None;
                // The live theme is already the chosen one, so there is nothing
                // to apply — only to record. Written here rather than on every
                // cursor move, so browsing the list costs no writes: while the
                // dialog is open, `collect_preferences` reports the theme it
                // opened on, and closing it is what lets this one through.
                self.persist_preferences();
            }
            crate::theme_picker::Action::Cancel => {
                let restore = original.clone();
                self.theme_picker = None;
                self.apply_theme(restore);
            }
        }
    }

    /// Swap the live theme, including the colours derived from it.
    ///
    /// `gradients` is the one thing that does not read `config.theme` at draw
    /// time — it is a baked 101-entry ramp, computed once. Forgetting it here
    /// would leave the cpu and network graphs painted in the previous theme
    /// while everything around them changed, which looks like a rendering bug
    /// rather than a missing line.
    fn apply_theme(&mut self, theme: crate::theme::Theme) {
        self.config.theme = theme;
        self.gradients = self.config.theme.gradients();
    }

    /// Turn a widget on or off, rebuilding the dashboard around it.
    fn toggle_widget(&mut self, widget: &str) {
        let before = self.config.layout.clone();

        if self.config.layout.places(widget) {
            if !self.config.layout.remove_widget(widget) {
                // The last panel. An empty layout is rejected at startup, so
                // allowing this would write a config that cannot be opened.
                self.layout_notice = Some("at least one panel has to stay".into());
                return;
            }
        } else {
            self.config.layout.add_widget(widget);
        }

        // A layout that will not build is a reason to refuse the toggle, not
        // to leave the dashboard in pieces, and the picker says why.
        self.layout_notice = self.commit_layout(before).err().map(|e| format!("{e:#}"));
    }

    /// Write the layout back into the config file, if it changed.
    ///
    /// Textual, so comments and formatting survive; see [`crate::layout_edit`].
    /// A failure is kept and shown rather than swallowed — a panel you switched
    /// on that quietly fails to persist is worse than one that never appeared,
    /// because you will not find out until the next start.
    fn write_layout(&mut self) {
        if !self.layout_dirty {
            return;
        }
        let Some(path) = self.config_path.clone() else {
            return;
        };

        // Atomic, like every other file avam writes. This used to be a bare
        // `fs::write`, which is the one place it mattered most: the target is
        // the user's own config, complete with the comments they may have edited
        // and the ones avam wrote to explain itself, and a crash or a full
        // disk part-way through a plain overwrite leaves them a truncated file
        // and nothing to recover from.
        let result = std::fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|source| crate::layout_edit::apply(&source, &self.config.layout))
            .and_then(|updated| crate::store::write_atomic(&path, &updated));

        match result {
            Ok(()) => {
                self.layout_dirty = false;
                self.layout_error = None;
            }
            Err(e) => self.layout_error = Some(format!("{e:#}")),
        }
    }

    /// Why the layout could not be written, if the last attempt failed.
    ///
    /// For `main`, after [`App::run`] has returned and the terminal is back.
    /// The write on the way out is the last chance to keep a resize made a
    /// moment before quitting, and when it fails there is no status bar left
    /// to say so. Dropping it there was the one place [`App::write_layout`]'s
    /// promise not to swallow a failure did not hold.
    pub fn unsaved_layout(&self) -> Option<&str> {
        self.layout_error.as_deref()
    }

    /// The line `main` prints after restoring the terminal, if a layout change
    /// was lost on the way out. Built here so its wording is tested; `main`
    /// only prints it.
    pub fn exit_report(&self) -> Option<String> {
        self.unsaved_layout()
            .map(|why| format!("wi-openvpn: the layout could not be saved — {why}"))
    }

    /// Write layout changes to `path` from now on.
    ///
    /// Separate from [`App::new`] for the same reason the state path is: tests
    /// build apps constantly and must not be able to touch a real config.
    pub fn write_layout_to(&mut self, path: PathBuf) {
        self.config_path = Some(path);
    }

    /// Offer a key to the focused panel, then to the global bindings.
    fn dispatch_key(&mut self, key: KeyEvent) {
        // Offer the key to the focused panel first. `Released` is a consumed
        // key with one extra request: the panel has the keyboard and wants the
        // shell to move focus on, which is how the live shell's Ctrl+G works.
        let released = match self.slots.get_mut(self.focus) {
            Some(slot) => match slot.panel.handle_key(key) {
                KeyOutcome::Consumed => return,
                KeyOutcome::Released => true,
                KeyOutcome::Ignored => false,
            },
            None => false,
        };
        if released {
            self.cycle_focus(true);
            return;
        }

        // A panel in a modal state gets an absolute veto on global bindings, so
        // typing "q" into a task title cannot quit the dashboard.
        if self.focus_captures_input() {
            return;
        }

        match self.keymap.action(key) {
            // The configured quit key and Ctrl+C only. Esc used to quit here,
            // undocumented — while the task panel prints "Nothing matches this
            // filter. Esc to clear." A panel consumes Esc only while its filter
            // is non-empty, so the same key in the same panel one keystroke
            // apart either cleared the filter or killed the dashboard, and
            // nothing on screen said which. Esc means "back out of something"
            // everywhere else, which is why the keymap will not take it.
            Some(Action::Quit) => self.should_quit = true,
            Some(Action::FocusNext) => self.cycle_focus(true),
            Some(Action::FocusPrevious) => self.cycle_focus(false),
            Some(Action::Help) => {
                self.show_help = true;
                // Opening it always starts at the top; the bindings for the
                // panel you just focused are the reason you pressed `?`.
                self.help_scroll = 0;
            }
            Some(Action::Panels) => {
                self.picker = Some(
                    crate::picker::Picker::new(self.config.widget_names())
                        .with_keys(self.panel_picker_keys.clone()),
                );
            }
            Some(Action::Theme) => self.open_theme_picker(),
            Some(Action::Arrange) => self.enter_arrange(),
            // Reached only while a panel captures input, which vetoes resizing
            // along with every other global key; see `handle_key`.
            Some(
                Action::ResizeWider
                | Action::ResizeNarrower
                | Action::ResizeTaller
                | Action::ResizeShorter,
            )
            | None => {
                self.jump_to_slot(key);
            }
        }
    }

    /// Focus the panel a digit names, `1` for the first, and say whether the
    /// key was a digit at all.
    ///
    /// A digit with no panel behind it is still a digit: it moves nothing,
    /// and it is not offered anywhere else. One place for both the dashboard
    /// and arrange mode, because `1`–`9` are the keys no table may take and
    /// the two must not come to disagree about what they do.
    fn jump_to_slot(&mut self, key: KeyEvent) -> bool {
        let KeyCode::Char(c @ '1'..='9') = key.code else {
            return false;
        };
        let index = c as usize - '1' as usize;
        if index < self.slots.len() {
            self.focus = index;
        }
        true
    }

    /// Move `step` weight from `donor` to `taker` within a set of weights,
    /// leaving the total untouched.
    ///
    /// Keeping the total fixed is what makes this feel like tmux: widening one
    /// panel narrows its neighbour and nothing else on screen moves. Scaling a
    /// single weight instead would silently reflow every other panel in the row.
    fn transfer(weights: &mut [u16], taker: usize, donor: usize) -> bool {
        let total: u32 = weights.iter().map(|w| u32::from(*w)).sum();
        // Step with the scale of the config rather than a fixed number of
        // units: weights are relative, so `width = 60` and `width = 3` are both
        // legitimate ways to write the same layout.
        let step = u16::try_from(total / 50).unwrap_or(1).max(1);

        let (Some(&grows), Some(&shrinks)) = (weights.get(taker), weights.get(donor)) else {
            return false;
        };
        // Never squeeze a panel out of existence — a panel that vanished could
        // not be focused, and so could not be given its space back.
        let step = step.min(shrinks.saturating_sub(MIN_WEIGHT));
        if step == 0 {
            return false;
        }
        weights[taker] = grows.saturating_add(step);
        weights[donor] = shrinks - step;
        true
    }

    /// Widen or narrow the focused panel against its neighbour in the row.
    fn resize_width(&mut self, grow: bool) -> bool {
        let Some((row, column)) = self.focused_position() else {
            return false;
        };
        let Some(entry) = self.config.layout.rows.get_mut(row) else {
            return false;
        };
        // Borrow from the panel to the right, or from the left when the focused
        // panel is last in its row.
        let Some(neighbour) = neighbour_of(column, entry.panels.len()) else {
            return false;
        };

        let mut weights: Vec<u16> = entry.panels.iter().map(|p| p.width).collect();
        let (taker, donor) = if grow {
            (column, neighbour)
        } else {
            (neighbour, column)
        };
        if !Self::transfer(&mut weights, taker, donor) {
            return false;
        }
        for (panel, weight) in entry.panels.iter_mut().zip(weights) {
            panel.width = weight;
        }
        true
    }

    /// Grow or shrink the focused panel's row against the neighbouring row.
    fn resize_height(&mut self, grow: bool) -> bool {
        let Some((row, _)) = self.focused_position() else {
            return false;
        };
        let rows = &mut self.config.layout.rows;
        let Some(neighbour) = neighbour_of(row, rows.len()) else {
            return false;
        };

        let mut weights: Vec<u16> = rows.iter().map(|r| r.height).collect();
        let (taker, donor) = if grow {
            (row, neighbour)
        } else {
            (neighbour, row)
        };
        if !Self::transfer(&mut weights, taker, donor) {
            return false;
        }
        for (entry, weight) in rows.iter_mut().zip(weights) {
            entry.height = weight;
        }
        true
    }

    /// The panel whose interior contains this point, if any.
    fn panel_at(&self, column: u16, row: u16) -> Option<usize> {
        self.slots.iter().position(|slot| {
            slot.area
                .is_some_and(|area| area.contains(Position::new(column, row)))
        })
    }

    /// Route a mouse event, returning whether the screen needs redrawing.
    ///
    /// Click focuses the panel under the pointer and is then offered to it;
    /// scroll is offered to the panel under the pointer *without* moving focus,
    /// so running the wheel over a list does not yank the keyboard away from
    /// whatever the user was working in.
    fn handle_mouse(&mut self, event: MouseEvent) -> bool {
        let interesting = matches!(
            event.kind,
            MouseEventKind::Down(_) | MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        );
        if !interesting {
            // Motion and button-release arrive constantly and mean nothing
            // here. Returning false is what keeps the redraw loop quiet.
            return false;
        }

        // A deliberate click or scroll retires the update notice, as a key
        // does. Pointer motion deliberately does not: the mouse crossing the
        // window on its way somewhere else is not the user reading anything.
        let had_hint = std::mem::take(&mut self.show_update_hint);

        // The help overlay swallows the next input, whatever it is — the same
        // rule keys follow.
        if self.show_help {
            self.show_help = false;
            return true;
        }

        // A shell dialog owns the keyboard while it is open, and the mouse
        // with it. None of them reads the pointer, so the event goes nowhere:
        // offered to the panels it fell through the dialog, and a click moved
        // focus to a panel beneath and selected a row nobody could see.
        if self.picker.is_some() || self.theme_picker.is_some() || self.keymap_dialog.is_some() {
            return had_hint;
        }

        // A panel in a text-entry or modal state gets the same absolute veto
        // over the mouse that it has over global keys: a stray click must not
        // pull focus out of a half-typed task and strand the form.
        if self.focus_captures_input() {
            let focus = self.focus;
            let Some(area) = self.slots.get(focus).and_then(|slot| slot.area) else {
                return had_hint;
            };
            if !area.contains(Position::new(event.column, event.row)) {
                return had_hint;
            }
            let consumed = self
                .slots
                .get_mut(focus)
                .is_some_and(|slot| slot.panel.handle_mouse(event, area) == KeyOutcome::Consumed);
            return consumed || had_hint;
        }

        let Some(index) = self.panel_at(event.column, event.row) else {
            return had_hint;
        };

        let focus_moved = if matches!(event.kind, MouseEventKind::Down(_)) {
            let moved = self.focus != index;
            self.focus = index;
            moved
        } else {
            false
        };

        let Some(slot) = self.slots.get_mut(index) else {
            return focus_moved || had_hint;
        };
        let Some(area) = slot.area else {
            return focus_moved || had_hint;
        };
        let consumed = slot.panel.handle_mouse(event, area) == KeyOutcome::Consumed;
        consumed || focus_moved || had_hint
    }

    /// Move focus one panel forward or backward, wrapping at both ends.
    fn cycle_focus(&mut self, forward: bool) {
        let len = self.slots.len();
        if len == 0 {
            return;
        }
        self.focus = if forward {
            (self.focus + 1) % len
        } else {
            (self.focus + len - 1) % len
        };
    }

    /// Where the focused panel sits in `config.layout`, as `(row, column)`.
    fn focused_position(&self) -> Option<(usize, usize)> {
        self.slots.get(self.focus).map(|slot| slot.position)
    }

    /// Compute one rectangle per panel, in the same row-major order as
    /// `self.slots`.
    ///
    /// Two passes of [`distribute`]: heights down the rows, then widths across
    /// each row. Both honour the panels' declared maxima, so a panel that
    /// cannot use more space passes it to one that can.
    fn geometry(&self, area: Rect) -> Vec<Rect> {
        let rows = &self.config.layout.rows;

        // The slot each layout entry built, from one walk of the slots. An
        // entry that built no panel stays `None`: a hole, which the rows and
        // columns below leave empty rather than closing up.
        let mut built: Vec<Vec<Option<usize>>> = rows
            .iter()
            .map(|row| vec![None; row.panels.len()])
            .collect();
        for (index, slot) in self.slots.iter().enumerate() {
            let (row, column) = slot.position;
            if let Some(entry) = built.get_mut(row).and_then(|row| row.get_mut(column)) {
                *entry = Some(index);
            }
        }

        let row_weights: Vec<u16> = rows.iter().map(|row| row.height.max(1)).collect();
        // A row is only bounded when every panel in it is: they share the
        // height, so one unbounded panel keeps the whole row unbounded.
        let row_maxima: Vec<Option<u16>> = built
            .iter()
            .map(|row| {
                let mut tallest = 0u16;
                for slot in row {
                    let max = slot.and_then(|slot| self.slots[slot].panel.max_height())?;
                    tallest = tallest.max(max);
                }
                (tallest > 0).then_some(tallest)
            })
            .collect();

        let heights = distribute(area.height, &row_weights, &row_maxima);

        // Indexed by slot, not by layout column. Pushing one rect per column
        // assumes every layout entry produced a panel; a single entry that did
        // not shifts every later slot onto the previous entry's rectangle,
        // which is what `slot.area` hit-tests, so clicks land on the wrong
        // panel. A slot that gets no rectangle keeps the zero one and is
        // skipped by the caller's size check.
        let mut rects = vec![Rect::default(); self.slots.len()];
        let mut y = area.y;
        for (row_index, (row, slots)) in rows.iter().zip(&built).enumerate() {
            let height = heights.get(row_index).copied().unwrap_or(0);

            let widths: Vec<u16> = row.panels.iter().map(|p| p.width.max(1)).collect();
            let maxima: Vec<Option<u16>> = slots
                .iter()
                .map(|slot| slot.and_then(|slot| self.slots[slot].panel.max_width()))
                .collect();
            let columns = distribute(area.width, &widths, &maxima);

            let mut x = area.x;
            for (slot, width) in slots.iter().zip(columns) {
                if let Some(slot) = *slot {
                    rects[slot] = Rect::new(x, y, width, height);
                }
                x = x.saturating_add(width);
            }
            y = y.saturating_add(height);
        }
        rects
    }

    /// Which row the open picker is on, for tests that drive it by keystroke.
    #[cfg(test)]
    fn picker_row(&self) -> Option<usize> {
        self.picker.as_ref().map(crate::picker::Picker::selected)
    }

    /// The dashboard `config` lays out, from panels already built rather than
    /// through `widgets::build` — which, under test, refuses the weather,
    /// markets and news panels, because each starts a fetch thread that goes
    /// straight to the network. A test wanting the whole default dashboard
    /// hands over the offline panels instead.
    ///
    /// Each layout entry takes the first unused panel of its widget, in the
    /// row-major order `new` builds in. An entry with none to take is an
    /// error, as a panel that will not build is to `new`, and panels nothing
    /// in the layout takes are dropped.
    #[cfg(test)]
    pub fn with_panels(config: Config, mut panels: Vec<(&str, Box<dyn Panel>)>) -> Result<Self> {
        let mut slots = Vec::new();
        for (row_index, row) in config.layout.rows.iter().enumerate() {
            for (column_index, entry) in row.panels.iter().enumerate() {
                let index = panels
                    .iter()
                    .position(|(widget, _)| *widget == entry.widget)
                    .with_context(|| format!("no `{}` panel was supplied", entry.widget))?;
                let (_, panel) = panels.remove(index);
                slots.push(Slot {
                    widget: entry.widget.clone(),
                    panel,
                    position: (row_index, column_index),
                    last_tick: None,
                    area: None,
                });
            }
        }
        let (shell_tx, shell_rx) = std::sync::mpsc::channel();
        Self::around(config, slots, shell_tx, shell_rx)
    }

    /// Test-only access to the private render pass.
    #[cfg(test)]
    pub fn render_for_test(&mut self, frame: &mut ratatui::Frame) {
        self.render(frame);
    }

    fn render(&mut self, frame: &mut ratatui::Frame) {
        let area = frame.area();

        let body = if self.config.general.show_status_bar && area.height > 1 {
            let parts = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(area);
            self.render_status_bar(frame, parts[1]);
            parts[0]
        } else {
            area
        };

        let rects = self.geometry(body);
        let theme = &self.config.theme;
        let focus = self.focus;

        for (index, slot) in self.slots.iter_mut().enumerate() {
            // Cleared first so a panel that fails to draw this pass cannot keep
            // catching clicks at the place it used to be.
            slot.area = None;

            let Some(rect) = rects.get(index).copied() else {
                continue;
            };
            if rect.width == 0 || rect.height == 0 {
                continue;
            }

            let focused = index == focus;
            let title = slot.panel.title();
            let spec = FrameSpec {
                title: &title,
                counter: slot.panel.counter(),
                focused,
                bindings: slot.panel.bindings(),
                index: index + 1,
            };
            let inner = crate::frame::draw(frame, rect, theme, &spec);

            if inner.width == 0 || inner.height == 0 {
                continue;
            }
            slot.area = Some(inner);

            slot.panel.render(
                frame,
                inner,
                RenderContext {
                    theme,
                    gradients: &self.gradients,
                    focused,
                    watch: &self.watch,
                },
            );
        }

        // Panel dialogs, before the shell's own overlays and after every
        // panel: drawn any earlier and the panels following the one that owns
        // the dialog paint straight over it.
        for slot in &self.slots {
            if let Some(prompt) = slot.panel.overlay() {
                prompt.render(frame, area, &self.config.theme);
            }
        }

        if self.show_help {
            self.render_help(frame, area);
        }
        // Listed only while the key map is open; the draw pays for nothing
        // otherwise.
        let panel_keys = if self.keymap_dialog.is_some() {
            self.panel_keys()
        } else {
            Vec::new()
        };
        if let Some(dialog) = self.keymap_dialog.as_mut() {
            dialog.render(
                frame,
                area,
                &self.keymap,
                &panel_keys,
                self.config_path.as_deref(),
                &self.config.theme,
            );
        }
        if let Some((picker, _)) = &self.theme_picker {
            picker.render(frame, area, &self.config.theme);
        }
        if let Some(picker) = &self.picker {
            picker.render(
                frame,
                area,
                &self.config.theme,
                |name| self.config.layout.places(name),
                // What was just refused, or else why the last write failed.
                self.layout_notice
                    .as_deref()
                    .or(self.layout_error.as_deref()),
            );
        }
    }

    /// The status bar carries *global* bindings only.
    ///
    /// Panel bindings live in the focused panel's own border, which keeps the
    /// two scopes visually separate. A flat list of both teaches users to press
    /// panel keys while the wrong panel is focused.
    fn render_status_bar(&self, frame: &mut ratatui::Frame, area: Rect) {
        let theme = &self.config.theme;
        let key_style = Style::default().fg(theme.key).add_modifier(Modifier::BOLD);
        let muted = Style::default().fg(theme.muted);

        // In arrange mode the bar belongs to the mode. The global keys are not
        // reachable anyway — the arrows have been claimed — so listing them
        // would be listing keys that do nothing.
        //
        // This also hides an alert for as long as the mode is open, which is a
        // decision rather than an oversight. Arrange mode is a gesture measured
        // in seconds and the legend is what makes it usable; an alert that
        // waits until `Enter` or `Esc` has lost nothing, because the thing it
        // names has already happened either way.
        if self.arranging.is_some() {
            let spans = vec![Span::styled(
                " ARRANGE",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            )];
            // Which arrow moves along the row and which moves between rows is
            // self-evident the moment you press one, because the panels move.
            // What is *not* evident is that there is a row past the last one,
            // so the width saved by collapsing the first two entries into
            // "move" is spent saying so. Someone had to ask.
            //
            // Ordered so that the two that matter most survive a narrow
            // terminal: knowing how to get out of a mode beats knowing every
            // trick inside it.
            let mut parts = vec![spans];
            // Both vertical hints were shortened when `Shift+↑↓` was added in
            // #100: a sixth entry does not fit beside the old wording at an
            // ordinary 110 columns, and dropping one was not an option —
            // the help overlay carries only the *global* keys, so this legend
            // is the only place any of these are documented. A key that ships
            // undiscoverable is the mistake the resize keys already made once.
            //
            // Derived from `[arrange.keys]` and the shell's resize keys, so a
            // key moved in either is shown where it went.
            let legend =
                crate::keymap::arrange_legend(&self.arrange_keys, self.keymap.resize_bindings());
            for binding in legend {
                // Dropped whole rather than clipped: half a hint reads as a
                // rendering fault, where a missing one just reads as a narrow
                // terminal. The gap leads the hint it introduces, so a dropped
                // hint takes its gap with it.
                parts.push(vec![
                    Span::styled(HINT_GAP, muted),
                    Span::styled(binding.key, key_style),
                    Span::styled(format!(" {}", binding.action), muted),
                ]);
            }
            frame.render_widget(
                Paragraph::new(crate::grid::assemble(parts, area.width)),
                area,
            );
            return;
        }

        let spans = vec![Span::styled(
            " wi-openvpn",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )];

        // Dropped whole rather than clipped, exactly as the arrange legend
        // above does it: half a hint reads as a rendering fault, a missing one
        // reads as a narrow terminal. This bar had no such guard and did not
        // need one while every primary was a single character — `t theme` was
        // the widest thing in it. Promoting the resize keys made it need one:
        // at 80 columns the bar ended `Ctrl+←`.
        let mut parts = vec![spans];
        for binding in self.keymap.bindings().iter().filter(|b| b.primary) {
            parts.push(vec![
                Span::styled(HINT_GAP, muted),
                Span::styled(binding.key.clone(), key_style),
                Span::styled(format!(" {}", binding.action), muted),
            ]);
        }

        // An alert takes the whole bar rather than sharing it. It outranks the
        // update notice, which does not get worse while you read the alert,
        // and it outranks the key list too, because the *reason* is the
        // actionable part and squeezing it in beside `Tab focus` truncated it
        // to "read-only file syste…". The keys are behind `?`, and an alert is
        // gone as soon as the thing it names is.
        if let Some(alert) = self.alert() {
            frame.render_widget(
                Paragraph::new(alert_line(&alert.text, area.width, theme)),
                area,
            );
            return;
        }

        // The hint rides on the right of the bar it shares with the global
        // keys, and gives way to them when the terminal is too narrow: knowing
        // how to quit matters more than knowing what you are not using.
        let mut line = crate::grid::assemble(parts, area.width);
        if let Some(hint) = self.update_hint() {
            let used: usize = line
                .spans
                .iter()
                .map(|s| crate::grid::display_width(&s.content))
                .sum();
            let hint_width = crate::grid::display_width(&hint);
            let total = usize::from(area.width);
            // One space of breathing room on each side of the gap.
            if used + hint_width + 3 <= total {
                line.spans.push(Span::styled(
                    " ".repeat(total - used - hint_width - 1),
                    muted,
                ));
                line.spans
                    .push(Span::styled(hint, Style::default().fg(theme.label)));
            }
        }

        frame.render_widget(Paragraph::new(line), area);
    }

    /// The single most pressing thing, if anything is pressing.
    ///
    /// Absent almost always, which is the point — see [`crate::panel::Alert`].
    /// There is no all-clear: an indicator that says everything is fine is a
    /// light you have to read in order to learn nothing, and reading it is work
    /// a dashboard should not ask for.
    fn alert(&self) -> Option<crate::panel::Alert> {
        // The layout write is the one genuine silent failure in the program.
        // It is reported inside the `w` picker and nowhere else, so a
        // rearrangement that fails to persist says nothing at all once the
        // picker closes — and the change is gone at the next launch.
        let own = self.layout_error.as_ref().map(|why| {
            crate::panel::Alert::failing(format!("The layout could not be saved — {why}"))
        });

        self.slots
            .iter()
            .filter_map(|slot| slot.panel.alert())
            .chain(own)
            // Most severe wins, and the newest of equals — with two levels and
            // both near-never, which one shows barely matters; that it is only
            // ever *one* does.
            .max_by_key(|alert| alert.severity)
    }

    /// Watch `found` for a newer version from now on.
    ///
    /// Separate from [`App::new`] for the same reason the state path is: tests
    /// build apps constantly, and none of them should be able to start a
    /// network request by accident.
    pub fn watch_for_updates(&mut self, found: crate::update::Found) {
        self.update = found;
    }

    /// The update notice, if there is one and it has not been dismissed.
    ///
    /// Rare, actionable now, and it stops being true the moment you act on it —
    /// which is what earned it a place on the bar when the unused-widget hint,
    /// the same every launch until you changed your layout, lost its own.
    fn update_hint(&self) -> Option<String> {
        if !self.show_update_hint {
            return None;
        }
        let latest = self
            .update
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        Some(format!("wi-openvpn {latest} is out   wi-openvpn --update "))
    }

    /// The overlay's text: the global keys, then the focused panel's own.
    ///
    /// Split out from `render_help` because that function reached clippy's
    /// hundred-line limit — the same wall `run()` hit when #177 and #182 landed
    /// together. The seam is a real one either way: this half decides what the
    /// overlay *says*, the other half where it sits.
    fn help_lines(
        global: &[Binding],
        panel: Option<(&str, &[Binding])>,
        theme: &crate::theme::Theme,
    ) -> Vec<Line<'static>> {
        let key_style = Style::default().fg(theme.key).add_modifier(Modifier::BOLD);
        let muted = Style::default().fg(theme.muted);

        let section = |title: &str| {
            Line::from(Span::styled(
                crate::glyphs::utility(title),
                Style::default()
                    .fg(theme.label)
                    .add_modifier(Modifier::BOLD),
            ))
        };

        let panel_keys: &[Binding] = panel.map_or(&[], |(_, keys)| keys);
        // Sized to the widest key on show rather than to a constant. The
        // constant was 12, the width of the longest key the program has, so
        // `q` was followed by eleven spaces in every overlay ever drawn and the
        // actions began a third of the way across a 46-cell popup. Still capped
        // at 12: a plugin names its own keys, and one long enough to push the
        // actions off the edge would be a plugin deciding how this dialog is
        // laid out.
        let key_column = global
            .iter()
            .chain(panel_keys)
            .map(|binding| crate::grid::display_width(&binding.key).min(12))
            .max()
            .unwrap_or(1);
        let entry = |binding: &Binding| {
            let key = crate::grid::truncate(&binding.key, key_column);
            let padding = " ".repeat(key_column.saturating_sub(crate::grid::display_width(&key)));
            Line::from(vec![
                Span::styled(format!("  {key}{padding}  "), key_style),
                Span::styled(binding.action.to_string(), muted),
            ])
        };

        let mut lines = vec![section("global")];
        lines.extend(global.iter().map(entry));

        // Bindings are grouped by the panel they belong to, so it is always
        // clear which panel a key acts on.
        if let Some((title, keys)) = panel.filter(|(_, keys)| !keys.is_empty()) {
            lines.push(Line::from(""));
            lines.push(section(title));
            lines.extend(keys.iter().map(entry));
        }
        lines
    }

    fn render_help(&mut self, frame: &mut ratatui::Frame, area: Rect) {
        let theme = &self.config.theme;

        let panel_title = self.slots.get(self.focus).map(|slot| slot.panel.title());
        let lines = Self::help_lines(
            self.keymap.bindings(),
            self.slots
                .get(self.focus)
                .zip(panel_title.as_deref())
                .map(|(slot, title)| (title, slot.panel.bindings())),
            theme,
        );

        // The footer is rendered separately and pinned to the last row, rather
        // than being the last line of the scrolling text. A hint saying how to
        // close the overlay is no use once it has scrolled out of the overlay.
        //
        // The overlay is 46 cells wide, frame included. The key column's
        // comment in `help_lines` and the doc of the test that sizes it both
        // quote that figure, so they move with it.
        let width = 46.min(area.width);
        let text_width = width.saturating_sub(crate::frame::FRAME_WIDTH).max(1);
        // Pre-wrap with Avam's cell-aware rules. The focused panel may be an
        // external process, so handing its binding text to ratatui's wrapper
        // would give plugin-controlled emoji and combining marks a known panic
        // path in the host renderer.
        let lines: Vec<Line<'static>> = lines
            .iter()
            .flat_map(|line| crate::grid::wrap_line(line, text_width))
            .collect();
        let text_height = u16::try_from(lines.len()).unwrap_or(u16::MAX);
        let body = Paragraph::new(lines);

        // Borders, the blank line, and the footer.
        let chrome = 4;
        let height = text_height.saturating_add(chrome).min(area.height);
        let popup = crate::frame::centred(area, width, height);

        frame.render_widget(Clear, popup);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(theme.border_focused))
            .padding(Padding::horizontal(1))
            .title_top(Line::from(vec![
                Span::styled("┤", Style::default().fg(theme.border_focused)),
                Span::styled(
                    "Keys",
                    Style::default()
                        .fg(theme.title)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled("├", Style::default().fg(theme.border_focused)),
            ]))
            // Right-aligned in the border, the way every panel shows its
            // counter — `?` is where someone goes to find out what the thing
            // does, so it is also where they will look for what version it is,
            // and the border costs no rows to say so.
            .title_top(
                Line::from(vec![
                    Span::styled("┤", Style::default().fg(theme.border_focused)),
                    Span::styled(
                        concat!("v", env!("CARGO_PKG_VERSION")),
                        Style::default().fg(theme.muted),
                    ),
                    Span::styled("├", Style::default().fg(theme.border_focused)),
                ])
                .right_aligned(),
            );
        let inner = block.inner(popup);
        frame.render_widget(block, popup);

        if inner.height == 0 {
            self.help_overflow = 0;
            self.help_viewport = 0;
            return;
        }

        // Give the footer the last row and the blank line the one above it,
        // but never at the cost of showing no text at all.
        let footer_rows = 2.min(inner.height.saturating_sub(1));
        let viewport = Rect {
            height: inner.height - footer_rows,
            ..inner
        };

        self.help_viewport = viewport.height;
        self.help_overflow = text_height.saturating_sub(viewport.height);
        // The terminal may have shrunk since the last frame, or the focused
        // panel changed to one with fewer bindings.
        self.help_scroll = self.help_scroll.min(self.help_overflow);

        frame.render_widget(body.scroll((self.help_scroll, 0)), viewport);

        if footer_rows > 0 {
            let footer = Rect {
                y: inner.y + inner.height - 1,
                height: 1,
                ..inner
            };
            frame.render_widget(
                Paragraph::new(self.help_footer(theme, footer.width)),
                footer,
            );
        }
    }

    /// The pinned last row of the help overlay.
    ///
    /// It says how to close the overlay, and when there is more text than fits,
    /// that scrolling is possible and where in the list you are. Without the
    /// position there is no way to tell a full list from a truncated one — so
    /// when there is a position it comes first, ahead of the way to the key
    /// map, and the close hint is short enough that all three fit the
    /// overlay's fixed width, three-digit counts included.
    ///
    /// Each separator leads the part it introduces, so a part dropped for
    /// want of width takes its `·` with it. The first version put the
    /// separator after `? key map`, and was two cells too wide besides: an
    /// overlay that scrolled showed `? key map ·` and nothing else, the
    /// position and the way out both gone.
    /// `the_help_footer_keeps_its_position_and_ends_on_no_separator` pins it.
    fn help_footer(&self, theme: &crate::theme::Theme, width: u16) -> Line<'static> {
        let italic = Style::default()
            .fg(theme.muted)
            .add_modifier(Modifier::ITALIC);
        let key_style = Style::default().fg(theme.key).add_modifier(Modifier::BOLD);

        let mut parts: Vec<Vec<Span<'static>>> = Vec::new();
        let mut push = |mut part: Vec<Span<'static>>| {
            if !parts.is_empty() {
                part.insert(0, Span::styled(" · ", italic));
            }
            parts.push(part);
        };

        if self.help_overflow > 0 {
            let more_above = self.help_scroll > 0;
            let more_below = self.help_scroll < self.help_overflow;
            // The keys that scroll, from `[help_overlay.keys]`: `↑↓` at the
            // defaults, and whatever the reader moved them to otherwise.
            let arrows = crate::keymap::help_scroll_hint(&self.help_keys, more_above, more_below);
            // The count is spaced from the keys, and needs no space when
            // there are none to be spaced from.
            let gap = if arrows.is_some() { " " } else { "" };
            push(vec![
                Span::styled(arrows.unwrap_or_default(), key_style),
                Span::styled(
                    format!(
                        "{gap}{}/{}",
                        self.help_scroll + self.help_viewport,
                        self.help_overflow + self.help_viewport,
                    ),
                    italic,
                ),
            ]);
        }
        // The way to the key map, and the only place it is advertised.
        if let Some(help) = self.keymap.keys(Action::Help).first() {
            push(vec![
                Span::styled(help.to_string(), key_style),
                Span::styled(" key map", italic),
            ]);
        }
        push(vec![Span::styled(
            if self.help_overflow > 0 {
                "other keys close"
            } else {
                "any key to close"
            },
            italic,
        )]);
        crate::grid::assemble(parts, width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Layout, LayoutPanel, LayoutRow};
    use crate::panel::{KeyOutcome, Panel, RenderContext};

    /// A panel that owns the keyboard the way the live shell does: it consumes
    /// the key and asks the shell to move focus on.
    struct Releasing;

    impl Panel for Releasing {
        fn title(&self) -> String {
            "releasing".to_string()
        }

        fn render(&mut self, _frame: &mut ratatui::Frame, _area: Rect, _ctx: RenderContext<'_>) {}

        fn handle_key(&mut self, key: KeyEvent) -> KeyOutcome {
            if key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('g' | 'G'))
            {
                return KeyOutcome::Released;
            }
            KeyOutcome::Ignored
        }
    }

    #[test]
    fn a_released_key_moves_focus_on() {
        let row = LayoutRow {
            height: 1,
            panels: vec![
                LayoutPanel {
                    widget: "releasing".into(),
                    width: 1,
                },
                LayoutPanel {
                    widget: "releasing".into(),
                    width: 1,
                },
            ],
        };
        let config = Config {
            layout: Layout { rows: vec![row] },
            ..Config::default()
        };
        let mut app = App::with_panels(
            config,
            vec![
                ("releasing", Box::new(Releasing)),
                ("releasing", Box::new(Releasing)),
            ],
        )
        .expect("the test layout builds");

        assert_eq!(app.focus, 0);
        app.dispatch_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
        assert_eq!(app.focus, 1, "Released is consumed and moves focus");
    }
}
