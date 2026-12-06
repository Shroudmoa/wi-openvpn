//! A small column grid, so tabular data reads as a table.
//!
//! Every panel that lists things uses this. The point is not decoration: a
//! column that starts at a different place on every row cannot be scanned
//! vertically, and a column with no name leaves the reader guessing what the
//! number means. Headers are set in the utility face — bold uppercase — so they
//! read as labels rather than as another row of data.
//!
//! Widths are resolved once per draw against the available space. Fixed columns
//! take what they ask for; flexible columns share what is left in proportion to
//! their weight. When space runs short, columns are dropped from the *end* of
//! the optional list rather than every column being squeezed into illegibility.

use std::borrow::Cow;
use std::ops::Range;

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::theme::Theme;

/// Display width of `text` in terminal cells.
///
/// Not the same as the character count, and the difference is not academic: a
/// weather glyph like `☀` or an emoji occupies two cells in most terminals, so
/// counting characters silently shifts every column after it and the values
/// end up under the wrong headers.
pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// [`display_width`] as a `u16`, for arithmetic on `Rect` fields, saturating
/// at `u16::MAX` rather than wrapping or failing.
///
/// The one place the conversion is written. A width that does not fit in a
/// `u16` is wider than any terminal, so the largest one that does is the
/// honest answer: it still loses every comparison against the room on screen.
/// It is not an answer to place text by, and the clock's date line, which
/// centres by its width, writes its own conversion to draw such a date
/// nowhere rather than flush left. [`display_width`] stays a `usize` because
/// it also measures data against budgets that are not terminal widths.
pub fn cell_width(text: &str) -> u16 {
    u16::try_from(display_width(text)).unwrap_or(u16::MAX)
}

/// Cut `text` down to `width` terminal cells, ending in `…` if anything was
/// dropped.
///
/// Measured in cells for the same reason as [`display_width`]: budgeting by
/// `chars().count()` means one CJK glyph or emoji per two cells of overflow,
/// which is enough to push the text through the panel's own border.
///
/// The result never exceeds `width`, but may fall one cell short of it when a
/// double-width character would not fit — there is no half a cell to give
/// back. Callers that need an exact width should pad, as [`fit`] does.
pub fn truncate(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if walked_width(text) <= width {
        return text.to_string();
    }

    // Take glyphs while they fit, keeping one cell back for the ellipsis.
    let mut out = text[..prefix_fitting(text, width - 1)].to_string();
    out.push('…');
    out
}

/// Display width of a single character, treating unprintables as zero-width.
pub fn char_width(c: char) -> usize {
    unicode_width::UnicodeWidthChar::width(c).unwrap_or(0)
}

/// The byte length of the longest prefix of `text` that fits in `cells`
/// terminal cells, walked a glyph at a time (see [`glyphs`]) and stopping at
/// the first that does not fit.
///
/// **The one cell-budget walk in the module.** [`truncate`], [`break_lines`]
/// and [`assemble`] each wrote their own, and the third had drifted: it
/// measured each character as a one-character string, which allocated for
/// every character and disagreed with [`char_width`] about the ones a string
/// measure counts differently — a control character, a cell to the string and
/// none to ratatui, which never draws it.
fn prefix_fitting(text: &str, cells: usize) -> usize {
    let mut used = 0usize;
    for (at, glyph) in glyphs(text) {
        used += glyph_width(glyph);
        if used > cells {
            return at;
        }
    }
    text.len()
}

/// The cells `text` costs measured the way [`prefix_fitting`] walks it, so a
/// span measured with this and cut with that agree about where it ends.
///
/// It is also what ratatui draws, glyph for glyph, which [`display_width`]
/// is not quite: `unicode-width` measures a string as one run, so it counts
/// a control character that ratatui drops and joins a malformed sequence
/// that ratatui draws in two. So every fitting decision in this module —
/// whether a text fits whole, how wide a word is, what a part costs — is
/// made with this, and a text that is said to fit is one that does. Outside
/// the module, [`crate::frame::rule`] sizes its label with it for the same
/// reason.
pub(crate) fn walked_width(text: &str) -> usize {
    glyphs(text).map(|(_, glyph)| glyph_width(glyph)).sum()
}

/// `text` as the glyphs a terminal draws, each with its byte offset: the
/// extended grapheme clusters of UAX #29, which is exactly how ratatui's
/// `Buffer::set_stringn` splits a string before drawing it.
///
/// A character at a time is not enough, because ratatui draws a grapheme at
/// the width of the whole string, and several sequences are wider together
/// than their characters are apart: `❤` is one cell and the emoji selector
/// after it none, while `❤\u{fe0f}` is drawn as two. Walked by character, a
/// cut through a row of hearts came out a cell wider than asked for per
/// heart.
///
/// The segmentation is `unicode-segmentation`'s, the crate ratatui itself
/// segments with, so the clusters here are ratatui's by construction rather
/// than by a transcription of its rules. The first version joined by hand —
/// anything zero-width, a skin tone, whatever followed a joiner — and that
/// over-joined malformed input: the standard joins across a ZWJ only after a
/// pictograph, so `🏽\u{200d}👩` is two glyphs to ratatui, four cells, and
/// one two-cell run to the hand-rolled walk, which then cut a third-party
/// headline two cells wider than its room.
fn glyphs(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.grapheme_indices(true)
}

/// The cells one glyph from [`glyphs`] takes, measured as
/// `Buffer::set_stringn` measures it: none for a glyph holding a control
/// character, which ratatui drops without drawing; otherwise its width as a
/// string, plus a cell for each halfwidth voiced sound mark, which
/// `unicode-width` calls zero-width and ratatui — like the terminals it
/// cites — draws in a cell of its own.
fn glyph_width(glyph: &str) -> usize {
    if glyph.contains(char::is_control) {
        return 0;
    }
    display_width(glyph)
        + glyph
            .chars()
            .filter(|c| matches!(c, '\u{ff9e}' | '\u{ff9f}'))
            .count()
}

/// Break `text` into rows of at most `width` cells, handing each to `emit`.
///
/// **The single source of the wrapping rules.** [`wrap`] collects what this
/// yields and [`wrapped_height`] counts it without building anything, so the
/// two cannot drift. They used to be two transcriptions of the same rules held
/// equal by a test, and they *had* drifted: `wrapped_height` measured an
/// over-long word by subtracting `width` a row at a time, which assumes the
/// overflow can be split at any cell. A double-width glyph cannot be split, so
/// the two disagreed in both directions the moment a headline was not ASCII —
/// `日本語` at width 3 wraps to three rows and measured two. A panel that sizes
/// itself with one and draws with the other then puts content outside the box
/// it was measured for. The test that was supposed to catch this only ever fed
/// it ASCII.
///
/// Rows are emitted as byte ranges into `text`, so nothing here allocates, and
/// a caller that needs to know where a row came from — [`wrap_line`], mapping
/// it back onto styled spans — is handed the offset rather than left to
/// recover it. Measured in cells rather than characters, per the rule the
/// whole module exists for.
fn break_lines(text: &str, width: usize, mut emit: impl FnMut(Range<usize>)) {
    if width == 0 {
        return;
    }

    let mut any = false;
    // Where the current line starts in `text`. Lines are split the way
    // `str::lines` splits them, which is what this walked before it reported
    // offsets: a `\n` ends a line, and a `\r` directly before it goes with
    // it. A lone `\r` is text, and so is one at the very end with no `\n`.
    let mut offset = 0usize;
    for terminated in text.split_inclusive('\n') {
        let line = terminated
            .strip_suffix('\n')
            .map_or(terminated, |line| line.strip_suffix('\r').unwrap_or(line));
        let base = offset;
        offset += terminated.len();
        let mut emit = |row: Range<usize>| emit(base + row.start..base + row.end);

        // Byte offsets into `line`: where the row being built starts, and how
        // far the words consumed so far reach.
        let mut start = 0usize;
        let mut cursor = 0usize;
        let mut used = 0usize;
        let mut emitted_here = false;

        for word in line.split_inclusive(' ') {
            let w = walked_width(word);
            if used > 0 && used + w > width {
                emit(start..cursor);
                (any, emitted_here) = (true, true);
                start = cursor;
                used = 0;
            }
            // A row a break has just begun does not start with whitespace: it
            // is the break, however much of it there is (see
            // [`taken_by_a_break`]). `split_inclusive` hands the first space
            // of a run over with the word before it and each further one as a
            // word of its own, so two spaces after a full stop, met at a
            // break, stood on a row by themselves or indented the next:
            // `wrap("ab  cdef", 3)` drew a blank row between the words.
            // Whitespace at the start of a line no break began is the
            // author's, and keeps its cells.
            let begins_a_broken_row = emitted_here && start == cursor;
            cursor += word.len();
            used += w;
            if begins_a_broken_row {
                start += taken_by_a_break(&line[start..cursor]);
                used = walked_width(&line[start..cursor]);
            }

            // A single word longer than the row breaks inside itself, rather
            // than running off the edge.
            while used > width {
                let mut cut = start + prefix_fitting(&line[start..cursor], width);
                // Always take at least one character. A glyph wider than the
                // whole row — any CJK character or emoji in a one-cell column —
                // otherwise fits nowhere, so nothing is taken, nothing is
                // consumed, and this loops for ever. That is a hang, not a slow
                // path: the dashboard freezes and has to be killed.
                //
                // The row then exceeds `width` by a cell, which is the honest
                // outcome. A terminal cannot draw half a wide glyph either.
                //
                // A glyph rather than a character, so a heart and its emoji
                // selector stay on one row rather than the selector being
                // carried, alone and invisible, to the start of the next.
                if cut == start {
                    match glyphs(&line[start..cursor]).next() {
                        Some((_, glyph)) => cut += glyph.len(),
                        None => break,
                    }
                }
                emit(start..cut);
                (any, emitted_here) = (true, true);
                // A word exactly as wide as the row leaves only the space
                // after it, and that space is the break. Carried over, it
                // indented the next row by a cell or, when the next word did
                // not fit beside it, stood on a row of its own: `wrap("abcde
                // fghij", 5)` drew a blank row between the two words. A cut
                // can also land just before whitespace that is not a word's
                // last character — an ideographic space in unspaced Japanese,
                // a no-break space — and that is taken too. Any spaces after
                // the word are words of their own, and the check above takes
                // them as they arrive.
                start = cut + taken_by_a_break(&line[cut..cursor]);
                used = walked_width(&line[start..cursor]);
            }
        }

        // The remainder — but only if there is one. Emitting it unconditionally
        // appended a blank row whenever the break above consumed the line
        // exactly, which is what an over-long run of wide glyphs always does:
        // `wrap("🌞🌞", 1)` came out as three rows, the last one empty. A
        // genuinely empty source line still gets its row, hence `emitted_here`.
        if start < cursor || !emitted_here {
            emit(start..cursor);
            any = true;
        }
    }

    // An empty string has no lines at all, and still occupies one row.
    if !any {
        emit(0..0);
    }
}

/// The bytes at the head of `text` that a break takes rather than carrying
/// to the row it begins: whole glyphs of whitespace, so a mark joined to a
/// space stays with it.
///
/// Whitespace means everything `char::is_whitespace` calls it, the no-break
/// and ideographic spaces and the tab included, and not only U+0020. A
/// no-break space forbids a break *at* itself, and [`break_lines`] never
/// chooses one there: it breaks only at U+0020, or inside a word too long for
/// its row. So the rule meets a no-break space only where a row has already
/// ended beside it, and carried over it is the gap the rule exists to remove —
/// `wrap("Done.\u{a0} Next one", 5)` drew a blank row after `Done.`, and
/// `今日は晴れ\u{3000}明日は雨` at ten cells indented its second row by two.
fn taken_by_a_break(text: &str) -> usize {
    glyphs(text)
        .find(|(_, glyph)| !glyph.chars().all(char::is_whitespace))
        .map_or(text.len(), |(at, _)| at)
}

/// Which characters a prefix of text about to be wrapped can leave out, for
/// a panel that shows only its first few rows and must not read the rest.
///
/// A prefix measured by a budget of cells assumes that what it reads, rows
/// draw. Whitespace a break takes draws nothing, so a run of it would spend
/// the budget on padding, and the value after the padding would be lost with
/// rows to spare: a plugin's `Battery`, a hundred spaces and `80%` would draw
/// `Battery` alone in a panel with a row left. A run wider than the row
/// always holds a break, and the break takes everything in the run after it
/// (see [`taken_by_a_break`]), so a run kept only to just past the row's
/// width wraps as the whole run does.
pub(crate) struct WrapSource {
    width: usize,
    run: usize,
}

impl WrapSource {
    /// For rows `width` cells wide.
    pub(crate) fn new(width: usize) -> Self {
        Self { width, run: 0 }
    }

    /// Whether the wrap needs `c`, the text's next character: every one but
    /// the whitespace past the first `width + 1` cells of a run. A line break
    /// ends a run, and is always needed.
    pub(crate) fn needs(&mut self, c: char) -> bool {
        if c == '\n' || !c.is_whitespace() {
            self.run = 0;
            return true;
        }
        if self.run > self.width {
            return false;
        }
        self.run += char_width(c);
        true
    }

    /// The cells of what [`Self::needs`] keeps that one row can use up: the
    /// row's own `width`, and as much again and two more for the run a break
    /// after it takes. A budget of this many a row fills them all.
    pub(crate) fn row_cells(width: usize) -> usize {
        width.saturating_mul(2).saturating_add(2)
    }
}

/// Break `text` into lines no wider than `width` display cells.
///
/// The companion to [`wrapped_height`], which counts the same rows without
/// producing them. Both are [`break_lines`] with a different consumer, so
/// `wrap(t, w).len()` and `wrapped_height(t, w)` agree by construction rather
/// than by a test that has to remember to try a wide glyph.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    break_lines(text, width, |row| out.push(text[row].to_string()));
    out
}

/// Wrap one already-styled logical line without handing untrusted text to
/// ratatui's wrapper.
///
/// Span styles follow their source bytes across row boundaries. The final
/// width check deliberately sums the spans the way ratatui does: a joined
/// emoji sequence can occupy fewer cells as one string than it does when a
/// style boundary splits it. In that exceptional case the row is collapsed
/// and truncated as one span so it still cannot cross the requested edge.
/// Embedded `\n` and `\r\n` are accepted as hard line boundaries. Their bytes
/// are skipped because [`break_lines`] hands back each row as its range in the
/// joined text, so a delimiter can never drift the styled-byte cursor or
/// become a slice panic.
///
/// The line's own style goes on every row, the collapsed one included.
pub fn wrap_line(line: &Line<'_>, width: u16) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let width = usize::from(width);
    let text: String = line
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect();
    let mut output = Vec::new();
    break_lines(&text, width, |range| {
        let row = &text[range.clone()];
        let spans = styled_byte_range(&line.spans, range.start, range.end);
        let style = spans
            .as_ref()
            .and_then(|spans| spans.first())
            .map_or(line.style, |span| span.style);
        let spans = spans.unwrap_or_else(|| vec![Span::styled(row.to_string(), style)]);
        let rendered_width: usize = spans.iter().map(|span| walked_width(&span.content)).sum();
        let row = if rendered_width > width {
            Line::from(Span::styled(truncate(row, width), style))
        } else {
            Line::from(spans)
        };
        output.push(row.style(line.style));
    });
    output
}

fn styled_byte_range(source: &[Span<'_>], start: usize, end: usize) -> Option<Vec<Span<'static>>> {
    let expected = end.checked_sub(start)?;
    let mut output = Vec::new();
    let mut offset = 0usize;
    let mut copied = 0usize;
    for span in source {
        let span_end = offset.checked_add(span.content.len())?;
        if start < span_end && end > offset {
            let local_start = start.saturating_sub(offset);
            let local_end = end.min(span_end).checked_sub(offset)?;
            let content = span.content.get(local_start..local_end)?;
            if !content.is_empty() {
                copied = copied.checked_add(content.len())?;
                output.push(Span::styled(content.to_string(), span.style));
            }
        }
        offset = span_end;
        if offset >= end {
            break;
        }
    }
    (copied == expected).then_some(output)
}

/// `text` wrapped to `width` and rejoined, ready for a `Paragraph` that must
/// **not** be given `Wrap`.
///
/// This exists because ratatui's own word wrapper panics on text avam did
/// not write. `Paragraph::new("a🌞b").wrap(…)` rendered two cells wide indexes
/// past the end of the buffer and brings the whole dashboard down, and a
/// leading combining mark — a grapheme with no base character — does the same
/// at any width. Both are reachable from a note, a task's notes, or a fetch
/// error: emoji in prose is ordinary, and the panic is a crash rather than a
/// misdraw.
///
/// So the rule is that ratatui never wraps anything a user or a server wrote.
/// Wrapping here first means its wrapper never runs, and the wrapping is the
/// one in this module, which is measured in cells and tested against a corpus
/// of wide glyphs and combining marks.
///
/// The rows are exactly [`wrap`]'s, joined by `\n`. A separator goes before
/// every row but the first, counted rather than inferred from what has been
/// written so far: an empty first row writes nothing, and asking whether
/// anything had been written dropped a blank line the text began with.
pub fn wrapped(text: &str, width: u16) -> String {
    let width = usize::from(width);
    let mut out = String::with_capacity(text.len());
    let mut first = true;
    break_lines(text, width, |row| {
        if !first {
            out.push('\n');
        }
        first = false;
        out.push_str(&text[row]);
    });
    out
}

/// `text` wrapped into `area`, keeping the rows that fit and ending the last
/// of them in `…` when anything did not — or when the caller already cut the
/// text short (`abridged`), since rows that fill the pane look finished
/// either way (invariant 19). Ready for a `Paragraph` given no `Wrap`; see
/// [`wrapped`].
///
/// This is the mechanism for prose in a region of several rows. [`truncate`]
/// is for a region of one: handed a taller one, it keeps the first row and
/// leaves the rest blank, so a sentence that had the room is cut anyway. It
/// lived in the task panel, for the note preview and the form's message,
/// until the empty states of several panels were found cut by the terminal
/// and needed the same thing.
pub fn fitted_rows(text: &str, area: Rect, abridged: bool) -> String {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let mut lines = wrap(text, width);
    if lines.len() > height || abridged {
        lines.truncate(height);
        if let Some(last) = lines.last_mut() {
            *last = truncate(&format!("{}…", last.trim_end()), width);
        }
    }
    lines.join("\n")
}

/// Rows that `text` occupies once word-wrapped to `width` cells.
///
/// Needed wherever something is sized to fit its own contents — a scroll
/// clamp, or a dialog that must not be shorter than the text inside it. The
/// unwrapped line count is not a substitute: it is right until a line is
/// longer than the box, and then it is short by exactly the amount that
/// matters.
///
/// Counts the rows [`wrap`] would produce, without producing them — the whole
/// point, since a scroll clamp runs against a note's entire body and must not
/// allocate in proportion to it. An empty line still occupies a row.
///
/// This used to be documented as matching `Paragraph::wrap`, whose own
/// `line_count` is private. It no longer needs to: nothing is handed to
/// ratatui's wrapper any more (see [`wrapped`]), so the thing worth agreeing
/// with is avam's own wrapping, which is what gets drawn.
pub fn wrapped_height(text: &str, width: u16) -> u16 {
    if width == 0 {
        return 0;
    }
    let mut rows: usize = 0;
    break_lines(text, usize::from(width), |_| rows += 1);
    u16::try_from(rows.max(1)).unwrap_or(u16::MAX)
}

/// How a column is sized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Width {
    /// Exactly this many columns.
    Fixed(u16),
    /// A share of the leftover space, proportional to this weight.
    Flex(u16),
}

/// Which edge a cell's content is aligned to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
}

/// One column of a grid.
#[derive(Debug, Clone, Copy)]
pub struct Column {
    /// Header text. Rendered uppercased and bold.
    pub label: &'static str,
    pub width: Width,
    pub align: Align,
    /// The narrowest total grid width at which this column is worth showing.
    /// Zero means it is never dropped.
    pub min_total: u16,
}

impl Column {
    /// A left-aligned column that flexes to fill space.
    pub const fn flex(label: &'static str, weight: u16) -> Self {
        Self {
            label,
            width: Width::Flex(weight),
            align: Align::Left,
            min_total: 0,
        }
    }

    /// A fixed-width, left-aligned column.
    pub const fn fixed(label: &'static str, width: u16) -> Self {
        Self {
            label,
            width: Width::Fixed(width),
            align: Align::Left,
            min_total: 0,
        }
    }

    /// Right-align this column. Numbers and dates belong on the right so their
    /// last digits line up.
    pub const fn right(mut self) -> Self {
        self.align = Align::Right;
        self
    }

    /// Drop this column when the grid is narrower than `total`.
    pub const fn drops_below(mut self, total: u16) -> Self {
        self.min_total = total;
        self
    }
}

/// Columns resolved against a concrete width.
#[derive(Debug, Clone)]
pub struct Grid {
    /// The columns that survived the width budget, each with its resolved
    /// width and the index it held in the caller's declaration.
    ///
    /// The declared index is what keeps a row's cells under the right headers.
    /// Indexing the caller's cells by *surviving* position instead means that
    /// dropping one column slides every value after it one header to the left
    /// — a task's tags appearing under DUE, a forecast's feels-like under RAIN.
    resolved: Vec<(Column, u16, usize)>,
}

/// Space between adjacent columns.
pub(crate) const GUTTER: u16 = 1;

impl Grid {
    /// Resolve `columns` against a total width.
    pub fn new(columns: &[Column], total: u16) -> Self {
        // Drop optional columns that this width cannot justify, narrowest
        // threshold last, so the most valuable columns survive.
        let kept: Vec<(usize, Column)> = columns
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, c)| c.min_total == 0 || total >= c.min_total)
            .collect();

        if kept.is_empty() {
            return Self {
                resolved: Vec::new(),
            };
        }

        let gutters = GUTTER * u16::try_from(kept.len().saturating_sub(1)).unwrap_or(0);
        let fixed: u16 = kept
            .iter()
            .filter_map(|(_, c)| match c.width {
                Width::Fixed(w) => Some(w),
                Width::Flex(_) => None,
            })
            .sum();

        let flexible: u16 = kept
            .iter()
            .filter_map(|(_, c)| match c.width {
                Width::Flex(w) => Some(w.max(1)),
                Width::Fixed(_) => None,
            })
            .sum();

        let spare = total.saturating_sub(fixed).saturating_sub(gutters);

        let mut resolved = Vec::with_capacity(kept.len());
        let mut handed_out = 0u16;
        let flex_count = kept
            .iter()
            .filter(|(_, c)| matches!(c.width, Width::Flex(_)))
            .count();
        let mut flex_seen = 0usize;

        for (declared, column) in kept {
            let width = match column.width {
                Width::Fixed(w) => w,
                Width::Flex(weight) => {
                    flex_seen += 1;
                    if flex_seen == flex_count {
                        // The last flexible column absorbs the rounding
                        // remainder, so the grid always fills its width exactly.
                        spare.saturating_sub(handed_out)
                    } else {
                        let portion = spare
                            .checked_mul(weight.max(1))
                            .and_then(|scaled| scaled.checked_div(flexible))
                            .unwrap_or(0);
                        handed_out += portion;
                        portion
                    }
                }
            };
            resolved.push((column, width, declared));
        }

        // No column may take space the grid has not got.
        //
        // `drops_below` is how a grid *chooses* what to lose, and it is the
        // mechanism panels should reach for — a threshold names the width at
        // which a column stops being worth its room. This is the floor
        // underneath it, for the widths no threshold anticipated: a fixed
        // width is declared without reference to the total, so three fixed
        // columns in a pane narrower than their sum built a row wider than the
        // pane it was resolved for. What the reader then saw was decided by
        // the terminal, which cannot tell a value from a fragment and cuts
        // wherever the edge falls.
        //
        // Clamping hands the short column whatever is left, and `fit`
        // ellipsises it. That is the same bargain the rest of the module
        // makes: degrade visibly rather than silently.
        let mut left = total;
        let mut emitted = false;
        for (_, width, _) in &mut resolved {
            if *width == 0 {
                continue;
            }
            let gutter = if emitted { GUTTER } else { 0 };
            if left <= gutter {
                *width = 0;
                continue;
            }
            *width = (*width).min(left - gutter);
            if *width > 0 {
                left -= gutter + *width;
                emitted = true;
            }
        }

        Self { resolved }
    }

    /// Whether any column survived.
    pub fn is_empty(&self) -> bool {
        self.resolved.is_empty()
    }

    /// Whether the column with this label is being drawn.
    #[cfg(test)]
    pub fn has(&self, label: &str) -> bool {
        self.resolved
            .iter()
            .any(|(c, w, _)| c.label == label && *w > 0)
    }

    /// The resolved width of a column, or zero if it was dropped.
    ///
    /// For panels that draw something sized to a column — a sparkline, a bar —
    /// and would otherwise have to re-derive the width the grid already
    /// computed. Two copies of that arithmetic drift, and the symptom is a
    /// column that silently renders empty.
    pub fn column_width(&self, label: &str) -> u16 {
        self.resolved
            .iter()
            .find(|(c, _, _)| c.label == label)
            .map_or(0, |(_, w, _)| *w)
    }

    /// The header row.
    ///
    /// Every column gets the same treatment, which used to require deciding
    /// tracking once for the whole row: per column it produced `DONE PRI
    /// T A S K`, where the mixed treatment reads as an accident. Now that the
    /// utility face is bold rather than letterspaced it costs no extra width,
    /// so there is no longer a fit to fail and nothing to decide.
    pub fn header(&self, theme: &Theme) -> Line<'static> {
        let style = Style::default()
            .fg(theme.label)
            .add_modifier(Modifier::BOLD);
        self.line(|column, _| (Cow::Owned(crate::glyphs::utility(column.label)), style))
    }

    /// A data row. Extra cells are ignored; missing cells render blank.
    pub fn row(&self, cells: &[Span<'_>]) -> Line<'static> {
        // Indexed by the column's declared position, not its surviving one,
        // so a dropped column takes its own value with it rather than shifting
        // every later value under the wrong header.
        self.line(|_, declared| match cells.get(declared) {
            Some(span) => (Cow::Borrowed(span.content.as_ref()), span.style),
            None => (Cow::Borrowed(""), Style::default()),
        })
    }

    /// One line of the grid, with `cell` saying what goes in each surviving
    /// column — given the column and its declared position — and in what
    /// style.
    ///
    /// The header and the rows were this loop written out twice, and the
    /// sweep over every grid records that only one of them was wrong the first
    /// time. The gutter, the dropped columns and the fit to each width are
    /// decided here, once, for both.
    fn line<'a>(&self, cell: impl Fn(&Column, usize) -> (Cow<'a, str>, Style)) -> Line<'static> {
        let mut spans = Vec::new();
        for (column, width, declared) in &self.resolved {
            if *width == 0 {
                continue;
            }
            if !spans.is_empty() {
                spans.push(Span::raw(" ".repeat(GUTTER as usize)));
            }
            let (content, style) = cell(column, *declared);
            spans.push(Span::styled(fit(&content, *width, column.align), style));
        }
        Line::from(spans)
    }
}

/// Assemble `parts` into a line that fits `width`, dropping whole parts from
/// the end rather than letting the terminal cut one in half.
///
/// **A line assembled from parts must lose whole parts, never half a value.**
/// This is the same rule [`Grid`] applies to columns, for the many lines in
/// this program that are not tables: a readout, a summary, a settings line.
/// Those were all built at their natural width and handed to a `Paragraph`,
/// which draws what fits and drops the rest on the floor. The terminal has no
/// idea what a value is, so it cuts wherever the edge falls — and a fragment
/// of a value is not a smaller truth, it is a different one. `↑ 6.4 KB` is a
/// total where a rate was meant, `+52.0` is a number nobody holds, and `13 1`
/// under a calendar's THU is a date. All three were on screen at ordinary
/// terminal widths.
///
/// A part is a group of spans that means nothing on its own — a value and its
/// unit, an arrow and the figure it points at, a separator and what follows
/// it. Put the separator at the *front* of the part it introduces, so dropping
/// the part takes the separator with it and no line ends in a dangling `·`.
///
/// When not even the first part fits it is truncated rather than dropped. A
/// blank where a number belongs reads as a broken panel — invariant 11, one
/// scale up — and the ellipsis is what keeps that honest: something was cut,
/// and the reader can see that it was.
pub fn assemble(parts: Vec<Vec<Span<'static>>>, width: u16) -> Line<'static> {
    let width = usize::from(width);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;

    for part in parts {
        let part_width: usize = part.iter().map(|s| walked_width(&s.content)).sum();
        if used + part_width > width {
            // Nothing has been placed and this part is too wide for the line:
            // show as much of it as fits, ellipsised, rather than nothing.
            //
            // Abridged as one value, not span by span. The first version
            // truncated each span into the room left and stopped when the room
            // ran out — so when a span fitted *exactly*, the spans after it
            // were dropped and nothing said so: ` 38` where ` 38%` was meant,
            // the `%` gone without an ellipsis, at three columns. The memory
            // panel's readout sweep found it. The whole part is truncated as
            // one string and then handed back to its spans in order, so the
            // `…` lands wherever the cut falls, boundary or not.
            if spans.is_empty() {
                let whole: String = part.iter().map(|s| s.content.as_ref()).collect();
                let mut abridged = truncate(&whole, width);
                for span in part {
                    if abridged.is_empty() {
                        break;
                    }
                    // This span's share is its own width, or whatever is left
                    // of the abridged text — the ellipsis included — if the cut
                    // fell inside or at the end of it. The width is the walk's
                    // own measure: measured as a plain string it disagrees
                    // with the walk over a control character, and the walk
                    // then ran into the next span.
                    let own = walked_width(&span.content);
                    let rest = abridged.split_off(prefix_fitting(&abridged, own));
                    spans.push(Span::styled(
                        std::mem::replace(&mut abridged, rest),
                        span.style,
                    ));
                }
            }
            break;
        }
        used += part_width;
        spans.extend(part);
    }

    Line::from(spans)
}

/// Parts for [`assemble`] that end in a way out, fitted to `width` so the
/// way out is the last to go: whole parts drop, the ones before it first and
/// from the right, and a narrow row still says how to leave.
///
/// `separator` goes at the front of each part after the first that is kept,
/// so a dropped part takes its separator with it. The way out alone and
/// still too wide is left to `assemble`, which ellipsises it. A prompt's
/// help, a dialog's key row and the task and note forms' keys all fit this
/// way; see `prompt::way_out_last` for the plain-text form.
pub fn way_out_last(
    mut parts: Vec<Vec<Span<'static>>>,
    separator: &Span<'static>,
    width: u16,
) -> Vec<Vec<Span<'static>>> {
    let width = usize::from(width);
    let gap = display_width(&separator.content);
    let row = |parts: &[Vec<Span<'static>>]| {
        parts
            .iter()
            .flatten()
            .map(|span| display_width(&span.content))
            .sum::<usize>()
            + gap * parts.len().saturating_sub(1)
    };
    while parts.len() > 1 && row(&parts) > width {
        parts.remove(parts.len() - 2);
    }
    for part in parts.iter_mut().skip(1) {
        part.insert(0, separator.clone());
    }
    parts
}

/// Pad or truncate `text` to exactly `width` terminal cells.
///
/// Measured in display width rather than characters, so a cell containing a
/// double-width glyph still occupies exactly its column. Truncation appends an
/// ellipsis, so a long value degrades visibly instead of silently pushing its
/// neighbours sideways.
fn fit(text: &str, width: u16, align: Align) -> String {
    let width = usize::from(width);
    if width == 0 {
        return String::new();
    }

    let actual = walked_width(text);
    if actual > width {
        let mut out = truncate(text, width);
        // A double-width character can leave the result a cell short.
        out.push_str(&" ".repeat(width.saturating_sub(walked_width(&out))));
        return out;
    }

    let pad = " ".repeat(width - actual);
    match align {
        Align::Left => format!("{text}{pad}"),
        Align::Right => format!("{pad}{text}"),
    }
}

