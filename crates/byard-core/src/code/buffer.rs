//! A document being edited: its text, the selection, the history, the
//! colours and the marks, and what every key and press does to them.
//!
//! This is the model. It knows nothing of the router, the frame or fonts: a
//! [`Buffer`] is handed a key, a typed string or a place in the text, and
//! answers with what it did ([`Outcome`]). That is what makes every key of
//! the editor testable with a string, and keeps the interpreter's side down
//! to drawing and wiring.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::{Clipboard, KeyModifiers};

use super::highlight::{Highlighter, Span, Style, runs, style_of};
use super::history::{History, StepKind};
use super::motion::{
    self, col_at_visual, indentation, is_word_char, next_grapheme, prev_grapheme, visual_col,
};
use super::rows::{RowMap, Rows, Wrapping};
use super::snippet::Snippet;
use super::text::{Change, LineEnding, Pos, Text, map_pos, order};
use crate::edit::Keymap;
use crate::syntax::Kind;

/// The selection: where it started (`anchor`) and where the caret is
/// (`head`). The two are equal when nothing is selected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// Where the selection started.
    pub anchor: Pos,
    /// Where the caret is.
    pub head: Pos,
}

impl Selection {
    /// A caret at `pos`, nothing selected.
    #[must_use]
    pub const fn caret(pos: Pos) -> Self {
        Self {
            anchor: pos,
            head: pos,
        }
    }

    /// From `anchor` to `head`.
    #[must_use]
    pub const fn new(anchor: Pos, head: Pos) -> Self {
        Self { anchor, head }
    }

    /// Whether nothing is selected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// The selected range, the earlier place first.
    #[must_use]
    pub fn range(&self) -> (Pos, Pos) {
        order(self.anchor, self.head)
    }

    fn map(self, change: &Change) -> Self {
        Self::new(change.map(self.anchor), change.map(self.head))
    }
}

/// How a level of indentation is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Indent {
    /// This many spaces.
    Spaces(usize),
    /// One tab.
    Tab,
}

impl Indent {
    /// What a person who indents this file writes: a tab when more lines
    /// start with a tab than with spaces, and otherwise the smallest step
    /// between the indentation of two lines, 4 when none is found.
    #[must_use]
    pub fn detect(text: &Text) -> Self {
        let (mut tabs, mut spaced) = (0usize, 0usize);
        let mut step: Option<usize> = None;
        let mut last = 0usize;
        for line in text.lines().take(2000) {
            if line.trim().is_empty() {
                continue;
            }
            let lead = indentation(line);
            if lead.starts_with('\t') {
                tabs += 1;
            } else if !lead.is_empty() {
                spaced += 1;
            }
            let width = lead.len();
            if !lead.contains('\t') && width != last {
                let diff = width.abs_diff(last);
                if diff >= 2 {
                    step = Some(step.map_or(diff, |s| s.min(diff)));
                }
            }
            last = width;
        }
        if tabs > spaced {
            Self::Tab
        } else {
            Self::Spaces(step.unwrap_or(4).clamp(1, 8))
        }
    }

    /// How it is shown in a status bar: `4 spaces`, `Tab`.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::Spaces(1) => "1 space".to_string(),
            Self::Spaces(n) => format!("{n} spaces"),
            Self::Tab => "Tab".to_string(),
        }
    }
}

/// How far in Enter begins the new line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NewLine {
    /// As far as the line it came from, and one level more after a bracket
    /// that opens.
    #[default]
    Code,
    /// As far as the line it came from.
    Same,
    /// At the start.
    Flat,
}

/// How the editor treats what is typed.
// Each is one thing a person chooses, and none needs another.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// How many columns a tab character takes.
    pub tab_width: usize,
    /// What Tab inserts and a level of indentation is.
    pub indent: Indent,
    /// Whether an opening bracket or a quote types its closing one too.
    pub pairs: bool,
    /// Whether one typed over a selection goes round it.
    pub surround: bool,
    /// Whether a closing one typed before the same one steps over it.
    pub step_over: bool,
    /// How far in Enter begins the new line.
    pub new_line: NewLine,
    /// Whether lines pasted go as far in as where they are put.
    pub fit_paste: bool,
    /// Whether Enter in a comment that ends with its line goes on with it.
    pub extend_comment: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            tab_width: 4,
            indent: Indent::Spaces(4),
            pairs: true,
            surround: true,
            step_over: true,
            new_line: NewLine::Code,
            fit_paste: true,
            extend_comment: false,
        }
    }
}

/// How serious a mark is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// An error: a red line under it.
    Error,
    /// A warning: an amber line.
    Warning,
    /// Something worth knowing: a faint line.
    Info,
}

impl Severity {
    /// The word for it: `error`, `warning`, `info`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

/// A range of the text that something has to say about: a diagnostic, drawn
/// as a wavy line under it, its message shown when the pointer rests on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    /// Where it starts.
    pub start: Pos,
    /// Where it ends. A mark of no width is drawn under the character after
    /// it.
    pub end: Pos,
    /// How serious it is.
    pub severity: Severity,
    /// What it says.
    pub message: String,
}

/// What a key, a press or a typed string did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing changed.
    None,
    /// The caret or the selection moved; the text is as it was.
    Moved,
    /// The text changed.
    Edited,
}

impl Outcome {
    fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::Edited, _) | (_, Self::Edited) => Self::Edited,
            (Self::Moved, _) | (_, Self::Moved) => Self::Moved,
            _ => Self::None,
        }
    }
}

/// What a press selects while the pointer is held and dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    Char,
    Word,
    Line,
}

/// What a dragged press keeps: the unit, and the range the press selected.
#[derive(Clone, Copy, Debug)]
struct Drag {
    unit: Unit,
    origin: (Pos, Pos),
}

/// One change in the log, as places: enough to carry a layer worked out on
/// an older version (colours, marks) over to the current one.
#[derive(Clone, Copy, Debug)]
struct Logged {
    /// The version the change made.
    version: u64,
    start: Pos,
    old_end: Pos,
    new_end: Pos,
    /// Whether the change began before the text of its first line, so that
    /// text moved down with it.
    moves_first: bool,
}

/// How many changes the log keeps.
const LOG_LIMIT: usize = 4096;

/// The lexical colours of one line, and the states it was read between.
#[derive(Clone, Debug)]
struct Lexed {
    state_in: u32,
    state_out: u32,
    spans: Box<[Span]>,
}

/// What a line carries besides its text. Spliced with the lines, so a
/// change moves it with its line and drops it for a line it rewrote.
#[derive(Clone, Debug, Default)]
struct LineMeta {
    lexed: Option<Lexed>,
    semantic: Option<Box<[Span]>>,
    /// The lines of the blocks this line is inside, outermost first.
    sticky: Option<Box<[u32]>>,
}

/// A line that something beside the text is fixed to, such as a place where a
/// program stops. It goes where the line goes as the text is edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    /// What tells it from the others, for who put it.
    pub id: u32,
    /// Its line, from 0.
    pub line: usize,
}

impl Pin {
    /// Moves it with the change `c`, which `takes_first` when it reaches the
    /// first letter of the line it starts on. Says whether its line is there
    /// still.
    fn follow(&mut self, c: &Change, takes_first: bool) -> bool {
        let (from, was, is) = (c.start.line, c.old_end.line, c.new_end.line);
        // Lines put in place of as many are those lines, changed.
        if was == is || self.line < from {
            return true;
        }
        if self.line == from {
            if takes_first && was > from {
                return false;
            }
            if takes_first {
                self.line = is;
            }
            return true;
        }
        if self.line < was {
            return false;
        }
        self.line = self.line - was + is;
        true
    }
}

/// The places of a snippet that is being filled in.
#[derive(Clone, Debug)]
struct Filling {
    /// Each place, with every range of the text it is shown at.
    places: Vec<Vec<(Pos, Pos)>>,
    /// The one the caret is in.
    at: usize,
}

impl Filling {
    /// Moves the places with the change `c`. What is typed at the end of the
    /// one the caret is in is in it, and pushes those after.
    fn follow(&mut self, c: &Change) {
        for (i, place) in self.places.iter_mut().enumerate() {
            for (a, z) in place {
                let after = i > self.at && *a == c.start && *z >= c.old_end;
                *a = if after && c.start == c.old_end {
                    c.new_end
                } else if *a > c.start && *a < c.old_end {
                    c.start
                } else {
                    c.map(*a)
                };
                *z = if *z == c.start && c.start == c.old_end && i >= self.at {
                    c.new_end
                } else {
                    c.map(*z)
                };
                *z = (*z).max(*a);
            }
        }
    }
}

/// The brackets that pair.
const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

fn closer_of(open: char) -> Option<char> {
    PAIRS.iter().find(|(o, _)| *o == open).map(|(_, c)| *c)
}

fn opener_of(close: char) -> Option<char> {
    PAIRS.iter().find(|(_, c)| *c == close).map(|(o, _)| *o)
}

/// A document being edited.
pub struct Buffer {
    text: Text,
    meta: Vec<LineMeta>,
    sel: Selection,
    /// The visual column Up and Down keep, set by the first of them.
    goal: Option<usize>,
    history: History,
    version: u64,
    settings: Settings,
    highlighter: Option<Arc<dyn Highlighter>>,
    /// What begins a comment that ends with its line, in its language.
    comment: Option<Arc<str>>,
    /// How many lines from the top have lexical colours read with the right
    /// state.
    lexed_to: usize,
    log: VecDeque<Logged>,
    marks: Vec<Mark>,
    /// The lines something beside the text is fixed to.
    pins: Vec<Pin>,
    /// Whether the caret should be scrolled into view at the next paint.
    reveal: bool,
    /// Whether it should be in the middle of it then.
    middle: bool,
    /// Where the view of it was scrolled, kept while another document is in
    /// front.
    scroll: (f32, f32),
    drag: Option<Drag>,
    /// The matches of a search, drawn behind the text, and which of them is
    /// the current one.
    found: Vec<(Pos, Pos)>,
    found_current: Option<usize>,
    /// The rows its lines are cut in, when its editor cuts them.
    rows: Option<Rows>,
    /// How many brackets are open where each line begins, for the lines worked
    /// out so far.
    opened: Vec<u32>,
    /// The length in bytes of the longest line, once worked out.
    widest: std::cell::Cell<Option<usize>>,
    /// The line copied with no selection, so its paste goes above the caret's
    /// line as in every IDE.
    line_copy: Option<String>,
    /// The snippet that is being filled in.
    filling: Option<Filling>,
}

impl std::fmt::Debug for Buffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buffer")
            .field("lines", &self.text.len_lines())
            .field("version", &self.version)
            .field("selection", &self.sel)
            .finish_non_exhaustive()
    }
}

impl Buffer {
    /// A buffer holding `source`, coloured by `highlighter` when there is one,
    /// indented as `source` already is.
    #[must_use]
    pub fn new(source: &str, highlighter: Option<Arc<dyn Highlighter>>) -> Self {
        let text = Text::new(source);
        let settings = Settings {
            indent: Indent::detect(&text),
            ..Settings::default()
        };
        let meta = vec![LineMeta::default(); text.len_lines()];
        Self {
            text,
            meta,
            sel: Selection::default(),
            goal: None,
            history: History::default(),
            version: 0,
            settings,
            highlighter,
            comment: None,
            lexed_to: 0,
            log: VecDeque::new(),
            marks: Vec::new(),
            pins: Vec::new(),
            reveal: false,
            middle: false,
            scroll: (0.0, 0.0),
            drag: None,
            found: Vec::new(),
            found_current: None,
            rows: None,
            opened: Vec::new(),
            widest: std::cell::Cell::new(None),
            line_copy: None,
            filling: None,
        }
    }

    // ── Reading ─────────────────────────────────────────────────────────

    /// The text.
    #[must_use]
    pub const fn text(&self) -> &Text {
        &self.text
    }

    /// The whole text as it would be saved.
    #[must_use]
    pub fn to_text(&self) -> String {
        self.text.to_text()
    }

    /// The selection.
    #[must_use]
    pub const fn selection(&self) -> Selection {
        self.sel
    }

    /// Counts up with every change of the text.
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// Whether the text differs from what was last saved.
    #[must_use]
    pub fn modified(&self) -> bool {
        self.history.modified()
    }

    /// How it treats what is typed.
    #[must_use]
    pub const fn settings(&self) -> Settings {
        self.settings
    }

    /// Changes how it treats what is typed.
    pub fn set_settings(&mut self, settings: Settings) {
        let tab = std::mem::replace(&mut self.settings, settings).tab_width;
        if let Some(rows) = self.rows.as_mut().filter(|_| tab != settings.tab_width) {
            *rows = Rows::new(&self.text, rows.wrapping, settings.tab_width);
        }
    }

    /// Has it written in another language: coloured by `highlighter`, with
    /// `comment` beginning a comment that ends with its line.
    pub fn set_language(
        &mut self,
        highlighter: Option<Arc<dyn Highlighter>>,
        comment: Option<Arc<str>>,
    ) {
        self.highlighter = highlighter;
        self.comment = comment;
        self.lexed_to = 0;
        for line in &mut self.meta {
            line.lexed = None;
        }
    }

    /// How its lines end when it is saved.
    #[must_use]
    pub const fn line_ending(&self) -> LineEnding {
        self.text.line_ending()
    }

    /// Whether there is something to undo, and something to redo.
    #[must_use]
    pub fn can_undo_redo(&self) -> (bool, bool) {
        self.history.can_undo_redo()
    }

    /// The step undo would take back, in the order of
    /// [`next_step`](super::history::next_step), and what made it.
    #[must_use]
    pub fn undo_step(&self) -> Option<(u64, StepKind)> {
        self.history.undo_step()
    }

    /// The step redo would make again, as [`undo_step`](Self::undo_step)
    /// gives it.
    #[must_use]
    pub fn redo_step(&self) -> Option<(u64, StepKind)> {
        self.history.redo_step()
    }

    /// The marks, in the order they were given.
    #[must_use]
    pub fn marks(&self) -> &[Mark] {
        &self.marks
    }

    /// How many columns the longest line takes, about: its length in bytes,
    /// which is its columns for ASCII and more for anything else. Worked out
    /// once and kept while no change shortens the longest line.
    #[must_use]
    pub fn widest_columns(&self) -> usize {
        if let Some(w) = self.widest.get() {
            return w;
        }
        let w = self.text.lines().map(str::len).max().unwrap_or(0);
        self.widest.set(Some(w));
        w
    }

    /// Cuts the lines that are too long for `wrapping`, or none of them.
    pub fn set_wrapping(&mut self, wrapping: Option<Wrapping>) {
        if self.wrapping() != wrapping {
            let tab = self.settings.tab_width;
            self.rows = wrapping.map(|w| Rows::new(&self.text, w, tab));
        }
    }

    /// Where its lines are cut, if they are.
    #[must_use]
    pub fn wrapping(&self) -> Option<Wrapping> {
        self.rows.as_ref().map(|r| r.wrapping)
    }

    /// Whether its lines are cut.
    #[must_use]
    pub const fn wrapped(&self) -> bool {
        self.rows.is_some()
    }

    /// The rows its lines are drawn in.
    #[must_use]
    pub const fn rows(&self) -> RowMap<'_> {
        RowMap {
            rows: self.rows.as_ref(),
            text: &self.text,
            tab: self.settings.tab_width,
        }
    }

    /// The brackets of line `i`, each where it is and how many are open round
    /// it, onto `out`. Those of a text or a comment are not brackets.
    pub fn brackets_on(&mut self, i: usize, out: &mut Vec<(usize, u32)>) {
        self.lex_upto(i + 1);
        for line in self.opened.len()..=i {
            let open = if line == 0 {
                0
            } else {
                out.clear();
                self.brackets_of(line - 1, self.opened[line - 1], out)
            };
            self.opened.push(open);
        }
        out.clear();
        self.brackets_of(i, self.opened[i], out);
    }

    /// The brackets of line `i`, with `open` before it, and how many are open
    /// after it.
    fn brackets_of(&self, i: usize, mut open: u32, out: &mut Vec<(usize, u32)>) -> u32 {
        let spans = self.meta[i]
            .lexed
            .as_ref()
            .map_or(&[][..], |l| &l.spans[..]);
        let written = |at: usize| {
            let after = spans.partition_point(|s| (s.end as usize) <= at);
            spans.get(after).is_some_and(|s| {
                s.start as usize <= at
                    && [style_of(Kind::String), style_of(Kind::Comment)].contains(&s.style)
            })
        };
        for (at, c) in self.text.line(i).char_indices() {
            if closer_of(c).is_some() && !written(at) {
                out.push((at, open));
                open += 1;
            } else if opener_of(c).is_some() && !written(at) {
                open = open.saturating_sub(1);
                out.push((at, open));
            }
        }
        open
    }

    /// The matches a search drew, and which is the current one.
    #[must_use]
    pub fn found(&self) -> &[(Pos, Pos)] {
        &self.found
    }

    /// Which of [`found`](Self::found) is the current match.
    #[must_use]
    pub const fn found_current(&self) -> Option<usize> {
        self.found_current
    }

    /// Draws `ranges` as the matches of a search, `current` as the one the
    /// caret is on. They move with the text until the next search.
    pub fn set_found(&mut self, ranges: Vec<(Pos, Pos)>, current: Option<usize>) {
        self.found_current = current.filter(|c| *c < ranges.len());
        self.found = ranges;
    }

    /// The selected text, or the empty text.
    #[must_use]
    pub fn selected_text(&self) -> String {
        let (a, b) = self.sel.range();
        self.text.slice(a, b)
    }

    /// Takes whether the caret should be scrolled into view.
    pub fn take_reveal(&mut self) -> bool {
        std::mem::take(&mut self.reveal)
    }

    /// Asks the view to scroll the caret into view.
    pub const fn reveal(&mut self) {
        self.reveal = true;
    }

    /// Asks the view to scroll the caret to its middle.
    pub const fn reveal_in_the_middle(&mut self) {
        self.reveal = true;
        self.middle = true;
    }

    /// Takes whether the caret should be in the middle of the view.
    pub(crate) fn take_middle(&mut self) -> bool {
        std::mem::take(&mut self.middle)
    }

    /// Where the view was scrolled.
    #[must_use]
    pub const fn scroll(&self) -> (f32, f32) {
        self.scroll
    }

    /// Keeps where the view is scrolled.
    pub const fn set_scroll(&mut self, scroll: (f32, f32)) {
        self.scroll = scroll;
    }

    // ── Saving ──────────────────────────────────────────────────────────

    /// Marks the text as saved.
    pub fn mark_saved(&mut self) {
        self.history.mark_saved();
    }

    // ── Colours and marks ───────────────────────────────────────────────

    /// Reads the lexical colours of every line above `upto`, each with the
    /// state the line before it left, re-reading only lines whose text or
    /// incoming state changed.
    fn lex_upto(&mut self, upto: usize) {
        let Some(h) = self.highlighter.as_ref().map(Arc::clone) else {
            return;
        };
        let upto = upto.min(self.meta.len());
        let mut spans = Vec::new();
        while self.lexed_to < upto {
            let i = self.lexed_to;
            let state_in = if i == 0 {
                0
            } else {
                self.meta[i - 1].lexed.as_ref().map_or(0, |l| l.state_out)
            };
            if self.meta[i]
                .lexed
                .as_ref()
                .is_none_or(|l| l.state_in != state_in)
            {
                spans.clear();
                let state_out = h.line(state_in, self.text.line(i), &mut spans);
                self.meta[i].lexed = Some(Lexed {
                    state_in,
                    state_out,
                    spans: spans.as_slice().into(),
                });
            }
            self.lexed_to += 1;
        }
    }

    /// The runs line `i` is drawn in: `(start, end, style)` covering the
    /// line, the semantic colours over the lexical ones.
    pub fn line_runs(&mut self, i: usize, out: &mut Vec<(usize, usize, Style)>) {
        self.lex_upto(i + 1);
        let len = self.text.line(i).len();
        let Some(meta) = self.meta.get(i) else {
            out.clear();
            return;
        };
        let lexical = meta.lexed.as_ref().map_or(&[][..], |l| &l.spans[..]);
        let semantic = meta.semantic.as_deref().unwrap_or(&[]);
        runs(len, lexical, semantic, out);
    }

    /// Changes from `version` on, oldest first, or `None` when the log no
    /// longer reaches back that far.
    fn since(&self, version: u64) -> Option<impl Iterator<Item = &Logged>> {
        if version > self.version {
            return None;
        }
        if version < self.version {
            let oldest = self.log.front()?;
            if oldest.version > version + 1 {
                return None;
            }
        }
        Some(self.log.iter().filter(move |l| l.version > version))
    }

    /// Takes the semantic colours of every line, worked out on the text of
    /// `version`. Lines changed since keep their lexical colours. Says
    /// whether they were taken: not when `lines` does not match that text,
    /// or the changes since are no longer known.
    pub fn set_semantic(&mut self, version: u64, lines: Vec<Vec<Span>>) -> bool {
        let mut layer: Vec<Option<Box<[Span]>>> =
            lines.into_iter().map(|l| Some(l.into())).collect();
        let Some(changes) = self.since(version) else {
            return false;
        };
        for c in changes {
            let fresh = c.new_end.line - c.start.line + 1;
            let end = (c.old_end.line + 1).min(layer.len());
            if c.start.line > end {
                return false;
            }
            layer.splice(c.start.line..end, std::iter::repeat_n(None, fresh));
        }
        if layer.len() != self.meta.len() {
            return false;
        }
        for (meta, spans) in self.meta.iter_mut().zip(layer) {
            meta.semantic = spans;
        }
        true
    }

    /// Takes, for every line of the text of `version`, the lines (from 0) of
    /// the blocks it is inside, outermost first: what the editor keeps at its
    /// top while that line is the first one shown. Carried over the changes
    /// made since, as the semantic colours are. Says whether they were taken.
    pub fn set_sticky(&mut self, version: u64, lines: Vec<Vec<u32>>) -> bool {
        let mut layer: Vec<Option<Box<[u32]>>> =
            lines.into_iter().map(|l| Some(l.into())).collect();
        let Some(changes) = self.since(version) else {
            return false;
        };
        let changes: Vec<Logged> = changes.copied().collect();
        for c in &changes {
            let fresh = c.new_end.line - c.start.line + 1;
            let end = (c.old_end.line + 1).min(layer.len());
            if c.start.line > end {
                return false;
            }
            layer.splice(c.start.line..end, std::iter::repeat_n(None, fresh));
            shift_headers(layer.iter_mut(), c);
        }
        if layer.len() != self.meta.len() {
            return false;
        }
        for (meta, s) in self.meta.iter_mut().zip(layer) {
            meta.sticky = s;
        }
        true
    }

    /// The lines of the blocks line `line` is inside, outermost first, as
    /// last given.
    #[must_use]
    pub fn sticky_of(&self, line: usize) -> &[u32] {
        self.meta
            .get(line)
            .and_then(|m| m.sticky.as_deref())
            .unwrap_or(&[])
    }

    /// Takes the marks found on the text of `version`, carried over the
    /// changes made since. Says whether they were taken.
    pub fn set_marks(&mut self, version: u64, mut marks: Vec<Mark>) -> bool {
        let Some(changes) = self.since(version) else {
            return false;
        };
        let changes: Vec<Logged> = changes.copied().collect();
        for m in &mut marks {
            for c in &changes {
                m.start = map_pos(m.start, c.start, c.old_end, c.new_end);
                m.end = map_pos(m.end, c.start, c.old_end, c.new_end);
            }
            m.start = self.text.clamp(m.start);
            m.end = self.text.clamp(m.end).max(m.start);
        }
        self.marks = marks;
        true
    }

    /// Fixes `pins` to their lines, in place of those that were. The ones past
    /// the end of the text are left out.
    pub fn set_pins(&mut self, pins: impl IntoIterator<Item = Pin>) {
        let lines = self.text.len_lines();
        self.pins.clear();
        self.pins
            .extend(pins.into_iter().filter(|p| p.line < lines));
    }

    /// The pins, each on the line it is on by now. One goes when its line is
    /// deleted, and the first of two that end on one line stays.
    #[must_use]
    pub fn pins(&self) -> &[Pin] {
        &self.pins
    }

    /// The marks that cover line `line`.
    pub fn marks_on(&self, line: usize) -> impl Iterator<Item = &Mark> {
        self.marks
            .iter()
            .filter(move |m| m.start.line <= line && m.end.line >= line)
    }

    /// The most serious mark under `pos`, if any.
    #[must_use]
    pub fn mark_at(&self, pos: Pos) -> Option<&Mark> {
        self.marks
            .iter()
            .filter(|m| {
                let end = if m.end == m.start {
                    Pos::new(
                        m.end.line,
                        next_grapheme(self.text.line(m.end.line), m.end.col),
                    )
                } else {
                    m.end
                };
                m.start <= pos && pos <= end
            })
            .min_by_key(|m| m.severity)
    }

    // ── Changing the text ───────────────────────────────────────────────

    /// Replaces `a..b` with `text`, keeping the lines' colours, the log and
    /// the marks in step. Every change goes through here.
    fn change(&mut self, a: Pos, b: Pos, text: &str) -> Change {
        if let Some(w) = self.widest.get() {
            let (lo, hi) = order(a, b);
            let shortens = (lo.line..=hi.line.min(self.text.len_lines() - 1))
                .any(|i| self.text.line(i).len() == w);
            if shortens {
                self.widest.set(None);
            }
        }
        let first = order(a, b).0;
        let moves_first = first.col <= motion::first_non_blank(self.text.line(first.line));
        let c = self.text.replace(a, b, text);
        if let Some(w) = self.widest.get() {
            let longest = (c.start.line..=c.new_end.line)
                .map(|i| self.text.line(i).len())
                .max()
                .unwrap_or(0);
            self.widest.set(Some(w.max(longest)));
        }
        let fresh = c.new_end.line - c.start.line + 1;
        // A line that is rewritten keeps the blocks it was inside until the
        // owner works them out again: a line typed into is still in them.
        let kept = self.meta[c.start.line].sticky.take();
        self.meta.splice(
            c.start.line..=c.old_end.line,
            std::iter::repeat_n(LineMeta::default(), fresh),
        );
        for meta in &mut self.meta[c.start.line..=c.new_end.line] {
            meta.sticky.clone_from(&kept);
        }
        self.lexed_to = self.lexed_to.min(c.start.line);
        self.version += 1;
        self.log.push_back(Logged {
            version: self.version,
            start: c.start,
            old_end: c.old_end,
            new_end: c.new_end,
            moves_first,
        });
        if self.log.len() > LOG_LIMIT {
            self.log.pop_front();
        }
        if c.new_end.line != c.old_end.line {
            let logged = *self.log.back().unwrap_or(&Logged {
                version: self.version,
                start: c.start,
                old_end: c.old_end,
                new_end: c.new_end,
                moves_first,
            });
            shift_headers(self.meta.iter_mut().map(|m| &mut m.sticky), &logged);
        }
        if let Some(rows) = &mut self.rows {
            let (from, was, to) = (c.start.line, c.old_end.line, c.new_end.line);
            rows.changed(&self.text, from, was, to, self.settings.tab_width);
        }
        self.opened.truncate(c.start.line + 1);
        for m in &mut self.marks {
            m.start = c.map(m.start);
            m.end = c.map(m.end);
        }
        if c.new_end.line != c.old_end.line {
            self.pins.retain_mut(|p| p.follow(&c, moves_first));
            self.pins.dedup_by_key(|p| p.line);
        }
        for (a, z) in &mut self.found {
            *a = c.map(*a);
            *z = c.map(*z);
        }
        if let Some(filling) = &mut self.filling {
            filling.follow(&c);
        }
        c
    }

    // ── Snippets ────────────────────────────────────────────────────────

    /// Puts `snippet` in place of `a..b`, its lines as far in as the one it
    /// begins on, with what its first place holds selected. Tab goes on to the
    /// next one and Shift+Tab back, for as long as the caret is in one.
    pub fn insert_snippet(&mut self, a: Pos, b: Pos, snippet: &Snippet) -> Outcome {
        let (a, b) = order(self.text.clamp(a), self.text.clamp(b));
        let lead = indentation(self.text.line(a.line)).to_owned();
        let snippet = snippet.indented(&lead, &self.unit());
        // The places of another are over once this one goes in.
        self.filling = None;
        let outcome = self.edit(&[(a, b, snippet.text())], None);
        let place = |at: usize| {
            let before = &snippet.text()[..at];
            match before.rfind('\n') {
                Some(n) => Pos::new(a.line + before.matches('\n').count(), at - n - 1),
                None => Pos::new(a.line, a.col + at),
            }
        };
        let filling = Filling {
            places: snippet
                .places()
                .iter()
                .map(|p| p.iter().map(|r| (place(r.start), place(r.end))).collect())
                .collect(),
            at: 0,
        };
        self.fill(filling);
        // What is typed next is a step of its own.
        self.history.seal();
        outcome.or(Outcome::Moved)
    }

    /// Whether the caret is in a place of a snippet that is being filled in.
    #[must_use]
    pub fn is_filling(&self) -> bool {
        self.filling.as_ref().is_some_and(|f| {
            let (lo, hi) = self.sel.range();
            f.places[f.at].iter().any(|(a, z)| *a <= lo && hi <= *z)
        })
    }

    /// Selects what the place `filling` is at holds. The last is where the caret
    /// ends, and with it the snippet is filled in.
    fn fill(&mut self, filling: Filling) {
        let (a, z) = filling.places[filling.at][0];
        self.sel = Selection::new(a, z);
        self.goal = None;
        self.reveal = true;
        self.filling = (filling.at + 1 < filling.places.len()).then_some(filling);
    }

    /// Goes to the next place of the snippet that is being filled in, or to the
    /// one before. `None` when the caret is in none.
    fn next_place(&mut self, forward: bool) -> Option<Outcome> {
        if !self.is_filling() {
            self.filling = None;
            return None;
        }
        // What was written in it goes where its number is again.
        let place = self.filling.as_ref().map(|f| f.places[f.at].as_slice())?;
        let ((a, z), rest) = place.split_first()?;
        let written = self.text.slice(*a, *z);
        let again: Vec<(Pos, Pos, &str)> = rest
            .iter()
            .map(|(a, z)| (*a, *z, written.as_str()))
            .collect();
        let outcome = self.edit(&again, None);
        let mut filling = self.filling.take()?;
        filling.at = if forward {
            filling.at + 1
        } else {
            filling.at.saturating_sub(1)
        };
        self.fill(filling);
        self.history.seal();
        Some(outcome.or(Outcome::Moved))
    }

    /// Makes `edits`, each a range of the text as it is now and what goes
    /// there, as one step of the history, and selects `after` when given
    /// (mapped through the edits otherwise). The ranges must not overlap.
    /// What every edit from outside the editor goes through: a canvas, a
    /// formatter, a replace of every match.
    pub fn edit<S: AsRef<str>>(
        &mut self,
        edits: &[(Pos, Pos, S)],
        after: Option<Selection>,
    ) -> Outcome {
        let before = self.sel;
        let changes = self.make(edits, after);
        if changes.is_empty() {
            return Outcome::None;
        }
        self.history
            .record(changes, before, self.sel, StepKind::Other, 0, true);
        Outcome::Edited
    }

    /// Makes `edits` as [`edit`](Self::edit) does and keeps no step of them:
    /// they are the undo or the redo of a step that is kept somewhere else,
    /// made when this document had none newer.
    pub fn replay<S: AsRef<str>>(&mut self, edits: &[(Pos, Pos, S)]) -> Outcome {
        if self.make(edits, None).is_empty() {
            return Outcome::None;
        }
        self.history.mark_unsaved();
        Outcome::Edited
    }

    /// Changes the text by `edits` and gives the changes made, last first.
    fn make<S: AsRef<str>>(
        &mut self,
        edits: &[(Pos, Pos, S)],
        after: Option<Selection>,
    ) -> Vec<Change> {
        let mut sorted: Vec<&(Pos, Pos, S)> = edits.iter().collect();
        sorted.sort_by_key(|(a, b, _)| std::cmp::Reverse(order(*a, *b).0));
        let mut sel = self.sel;
        let mut changes = Vec::with_capacity(sorted.len());
        for (a, b, text) in sorted {
            let (a, b) = (self.text.clamp(*a), self.text.clamp(*b));
            let text = text.as_ref();
            if self.text.slice(a, b) == text {
                continue;
            }
            let c = self.change(a, b, text);
            sel = sel.map(&c);
            changes.push(c);
        }
        if !changes.is_empty() {
            self.sel = after.map_or(sel, |s| {
                Selection::new(self.text.clamp(s.anchor), self.text.clamp(s.head))
            });
            self.goal = None;
        }
        changes
    }

    /// Makes the whole text `source`, as one step that undo can take back:
    /// what reloading a file changed on disk does. Only the lines from the
    /// first to the last that differ are replaced, and the caret stays on its
    /// line, or on the place in the text it had among the new ones.
    pub fn replace_all(&mut self, source: &str) -> Outcome {
        let ending = Text::new(source).line_ending();
        let normal = source.replace("\r\n", "\n");
        let new: Vec<&str> = normal.split('\n').collect();
        let (was, is) = (self.text.len_lines(), new.len());
        let most = was.min(is);
        let mut top = (0..most)
            .take_while(|&i| self.text.line(i) == new[i])
            .count();
        let mut bottom = (1..=most - top)
            .take_while(|&i| self.text.line(was - i) == new[is - i])
            .count();
        // Lines that only came or went are replaced with one beside them, so
        // that there is a line on both sides.
        if top + bottom == most {
            if top > 0 {
                top -= 1;
            } else {
                bottom -= 1;
            }
        }
        let last = was - bottom - 1;
        let place = |at: Pos| {
            let line = if at.line > last {
                at.line + is - was
            } else {
                at.line
            };
            Pos::new(line, at.col)
        };
        let sel = Selection::new(place(self.sel.anchor), place(self.sel.head));
        let (from, to) = (Pos::new(top, 0), Pos::new(last, self.text.line(last).len()));
        let put = new[top..is - bottom].join("\n");
        let outcome = self.edit(&[(from, to, put)], Some(sel));
        self.text.set_line_ending(ending);
        outcome
    }

    /// Ends its lines as `ending` says when it is saved.
    pub const fn set_line_ending(&mut self, ending: LineEnding) {
        self.text.set_line_ending(ending);
    }

    /// Selects `sel`, brought onto the text, and asks for it to be shown.
    pub fn set_selection(&mut self, sel: Selection) {
        self.sel = Selection::new(self.text.clamp(sel.anchor), self.text.clamp(sel.head));
        self.goal = None;
        self.history.seal();
        self.reveal = true;
    }

    /// Replaces the selection with `text` as a step of `kind`, and leaves the
    /// caret after it.
    fn put(&mut self, text: &str, kind: StepKind, now: u64, fresh: bool) -> Outcome {
        let before = self.sel;
        let (a, b) = self.sel.range();
        if a == b && text.is_empty() {
            return Outcome::None;
        }
        let c = self.change(a, b, text);
        self.sel = Selection::caret(c.new_end);
        self.goal = None;
        self.reveal = true;
        self.history
            .record(vec![c], before, self.sel, kind, now, fresh || a != b);
        Outcome::Edited
    }

    fn char_before(&self, pos: Pos) -> Option<char> {
        self.text.line(pos.line)[..pos.col].chars().next_back()
    }

    fn char_after(&self, pos: Pos) -> Option<char> {
        self.text.line(pos.line)[pos.col..].chars().next()
    }

    /// Types `typed`: what a key or an input method's commit gives. One
    /// character may pair, wrap the selection or step over a closer.
    pub fn type_text(&mut self, typed: &str, now: u64) -> Outcome {
        if typed.is_empty() {
            return Outcome::None;
        }
        let mut chars = typed.chars();
        let single = match (chars.next(), chars.next()) {
            (Some(c), None) => Some(c),
            _ => None,
        };
        if let Some(c) = single {
            if let Some(outcome) = self.type_paired(c, now) {
                return outcome;
            }
        }
        if let Some(c) = single.filter(|c| opener_of(*c).is_some()) {
            self.outdent_closer(c);
        }
        let head = self.sel.range().0;
        let fresh = typed.chars().next().is_some_and(is_word_char)
            && self.char_before(head).is_none_or(|c| !is_word_char(c));
        self.put(typed, StepKind::Typing, now, fresh)
    }

    /// What a bracket or a quote does besides going in, or `None` when it
    /// only goes in.
    fn type_paired(&mut self, c: char, now: u64) -> Option<Outcome> {
        let quote = c == '"' || c == '\'' || c == '`';
        let closer = closer_of(c).or(quote.then_some(c));
        let (lo, hi) = self.sel.range();
        // A selection is wrapped.
        if lo != hi {
            let close = closer.filter(|_| self.settings.surround)?;
            let before = self.sel;
            let c2 = self.change(hi, hi, &close.to_string());
            let c1 = self.change(lo, lo, &c.to_string());
            let inner_end = if hi.line == lo.line {
                Pos::new(hi.line, hi.col + c.len_utf8())
            } else {
                hi
            };
            self.sel = Selection::new(Pos::new(lo.line, lo.col + c.len_utf8()), inner_end);
            self.reveal = true;
            self.history
                .record(vec![c2, c1], before, self.sel, StepKind::Other, now, true);
            return Some(Outcome::Edited);
        }
        let next = self.char_after(hi);
        let prev = self.char_before(hi);
        // A closer typed before the same closer steps over it.
        if self.settings.step_over && (opener_of(c).is_some() || quote) && next == Some(c) {
            self.sel = Selection::caret(Pos::new(hi.line, hi.col + c.len_utf8()));
            self.history.seal();
            self.reveal = true;
            return Some(Outcome::Moved);
        }
        let close = closer.filter(|_| self.settings.pairs)?;
        let free_after =
            next.is_none_or(|n| n.is_whitespace() || opener_of(n).is_some() || ",;:".contains(n));
        let pair = if quote {
            free_after && prev.is_none_or(|p| !is_word_char(p) && p != '\\' && p != c)
        } else {
            free_after
        };
        if !pair {
            return None;
        }
        let mut both = String::with_capacity(c.len_utf8() * 2);
        both.push(c);
        both.push(close);
        let outcome = self.put(&both, StepKind::Typing, now, true);
        self.sel = Selection::caret(Pos::new(hi.line, hi.col + c.len_utf8()));
        if let Some(top) = self.history.top_after_mut() {
            *top = self.sel;
        }
        Some(outcome)
    }

    /// A closer typed on a line that is only indentation goes to the
    /// indentation of the line that opened its block.
    fn outdent_closer(&mut self, close: char) {
        let (lo, hi) = self.sel.range();
        if lo != hi {
            return;
        }
        let line = self.text.line(lo.line);
        if !line[..lo.col].trim().is_empty() || lo.col == 0 {
            return;
        }
        let Some(open) = opener_of(close) else {
            return;
        };
        let Some(at) = self.matching_open(lo, open, close) else {
            return;
        };
        let want = indentation(self.text.line(at.line)).to_string();
        if want.len() >= lo.col || line[..lo.col] == *want {
            return;
        }
        let before = self.sel;
        let c = self.change(Pos::new(lo.line, 0), lo, &want);
        self.sel = Selection::caret(c.new_end);
        self.history
            .record(vec![c], before, self.sel, StepKind::Other, 0, true);
    }

    /// The unmatched `open` before `pos`, looking back at most 5000 lines.
    fn matching_open(&self, pos: Pos, open: char, close: char) -> Option<Pos> {
        let mut depth = 0usize;
        let first = pos.line.saturating_sub(5000);
        for line_no in (first..=pos.line).rev() {
            let line = self.text.line(line_no);
            let upto = if line_no == pos.line {
                pos.col
            } else {
                line.len()
            };
            for (i, ch) in line[..upto].char_indices().rev() {
                if ch == close {
                    depth += 1;
                } else if ch == open {
                    if depth == 0 {
                        return Some(Pos::new(line_no, i));
                    }
                    depth -= 1;
                }
            }
        }
        None
    }

    /// One level of indentation as written.
    fn unit(&self) -> String {
        match self.settings.indent {
            Indent::Spaces(n) => " ".repeat(n),
            Indent::Tab => "\t".to_string(),
        }
    }

    /// Enter: a line break, the new line indented as the line it came from,
    /// one level more after an opening bracket, and a closing bracket right
    /// after the caret put on a line of its own.
    pub fn newline(&mut self, now: u64) -> Outcome {
        let (lo, hi) = self.sel.range();
        if let Some(outcome) = self.newline_in_comment(now) {
            return outcome;
        }
        let line = self.text.line(lo.line);
        let kept = line[..lo.col].trim_end_matches([' ', '\t']);
        let lead = match self.settings.new_line {
            NewLine::Flat => "",
            NewLine::Code | NewLine::Same => indentation(line),
        };
        let indent = lead[..lead.len().min(lo.col)].to_string();
        let after_line = self.text.line(hi.line);
        let after = &after_line[hi.col..];
        let skip = after.len() - after.trim_start_matches([' ', '\t']).len();
        let opens = kept.chars().next_back().and_then(closer_of);
        let opens = opens.filter(|_| self.settings.new_line == NewLine::Code);
        let closes = after.trim_start().chars().next();
        let unit = self.unit();
        let (text, caret_line, caret_col) = match opens {
            Some(close) if closes == Some(close) => {
                let inner = format!("{indent}{unit}");
                (format!("\n{inner}\n{indent}"), lo.line + 1, inner.len())
            }
            Some(_) => {
                let inner = format!("{indent}{unit}");
                let col = inner.len();
                (format!("\n{inner}"), lo.line + 1, col)
            }
            None => (format!("\n{indent}"), lo.line + 1, indent.len()),
        };
        let start = Pos::new(lo.line, kept.len());
        let end = Pos::new(hi.line, hi.col + skip);
        let before_sel = self.sel;
        let c = self.change(start, end, &text);
        self.sel = Selection::caret(Pos::new(caret_line, caret_col));
        self.goal = None;
        self.reveal = true;
        self.history
            .record(vec![c], before_sel, self.sel, StepKind::Other, now, true);
        Outcome::Edited
    }

    /// Enter in a comment that ends with its line: the new line begins as one
    /// too. In one with nothing in it, the comment is over, and its mark goes.
    fn newline_in_comment(&mut self, now: u64) -> Option<Outcome> {
        let mark = self.comment.as_deref()?;
        let (lo, hi) = self.sel.range();
        let line = self.text.line(lo.line);
        let lead = indentation(line);
        let rest = line[lead.len()..]
            .strip_prefix(mark)
            .filter(|_| self.settings.extend_comment)?;
        // `///` and `//!` say what a comment is for, and go on as they are.
        let more = rest.len() - rest.trim_start_matches(['/', '!']).len();
        let gap = usize::from(rest[more..].starts_with(' '));
        let begins = lead.len() + mark.len() + more + gap;
        if lo.col < begins {
            return None;
        }
        if lo == hi && line[begins..].trim().is_empty() {
            let len = line.len();
            self.sel = Selection::new(Pos::new(lo.line, lead.len()), Pos::new(lo.line, len));
            return Some(self.put("", StepKind::Other, now, true));
        }
        let text = format!("\n{}", &line[..begins]);
        Some(self.put(&text, StepKind::Other, now, true))
    }

    /// Makes comments of the lines the selection touches, or code again when
    /// they all are comments, as one step of its undo.
    pub fn toggle_comment(&mut self, now: u64) -> Outcome {
        let Some(mark) = self.comment.as_ref().map(Arc::clone) else {
            return Outcome::None;
        };
        let (first, last) = self.touched_lines();
        // An empty line is neither, unless there is nothing else.
        let mut written: Vec<usize> = (first..=last)
            .filter(|i| !self.text.line(*i).trim().is_empty())
            .collect();
        if written.is_empty() {
            written.push(first);
        }
        let lead = |i: &usize| indentation(self.text.line(*i)).len();
        let is_one = |i: &usize| self.text.line(*i)[lead(i)..].starts_with(&*mark);
        let opens = !written.iter().all(is_one);
        // All of them at the column of the one that is least far in.
        let col = written.iter().map(lead).min().unwrap_or(0);
        let before = self.sel;
        let mut sel = self.sel;
        let mut changes = Vec::with_capacity(written.len());
        for i in written.into_iter().rev() {
            let c = if opens {
                let at = Pos::new(i, col);
                self.change(at, at, &format!("{mark} "))
            } else {
                let line = self.text.line(i);
                let from = indentation(line).len();
                let to = from + mark.len();
                let to = to + usize::from(line[to..].starts_with(' '));
                self.change(Pos::new(i, from), Pos::new(i, to), "")
            };
            sel = sel.map(&c);
            changes.push(c);
        }
        self.sel = sel;
        self.goal = None;
        self.reveal = true;
        self.history
            .record(changes, before, self.sel, StepKind::Other, now, true);
        Outcome::Edited
    }

    /// The lines a selection touches: a selection that ends at the start of a
    /// line does not take that line.
    fn touched_lines(&self) -> (usize, usize) {
        let (lo, hi) = self.sel.range();
        let last = if hi.line > lo.line && hi.col == 0 {
            hi.line - 1
        } else {
            hi.line
        };
        (lo.line, last)
    }

    /// Tab: in a snippet that is being filled in, its next place. Else with
    /// nothing selected, indentation up to the next stop at the caret; with a
    /// selection, one level more on every line it touches.
    pub fn indent(&mut self, now: u64) -> Outcome {
        if let Some(outcome) = self.next_place(true) {
            return outcome;
        }
        if self.sel.is_empty() {
            let at = self.sel.head;
            let text = match self.settings.indent {
                Indent::Tab => "\t".to_string(),
                Indent::Spaces(n) => {
                    let v = visual_col(self.text.line(at.line), at.col, self.settings.tab_width);
                    " ".repeat(n - v % n.max(1))
                }
            };
            return self.put(&text, StepKind::Other, now, true);
        }
        let (first, last) = self.touched_lines();
        let unit = self.unit();
        let before = self.sel;
        let mut sel = self.sel;
        let mut changes = Vec::new();
        for line in (first..=last).rev() {
            if self.text.line(line).is_empty() {
                continue;
            }
            let at = Pos::new(line, 0);
            let c = self.change(at, at, &unit);
            changes.push(c);
        }
        // An anchor or caret at the start of a line stays there; the rest
        // move with their text.
        for c in &changes {
            if sel.anchor.col > 0 || sel.anchor.line != c.start.line {
                sel.anchor = c.map(sel.anchor);
            }
            if sel.head.col > 0 || sel.head.line != c.start.line {
                sel.head = c.map(sel.head);
            }
        }
        if changes.is_empty() {
            return Outcome::None;
        }
        self.sel = sel;
        self.history
            .record(changes, before, self.sel, StepKind::Other, now, true);
        Outcome::Edited
    }

    /// Shift+Tab: the place before, in a snippet that is being filled in. Else
    /// one level less on every line the selection touches, or on the caret's
    /// line.
    pub fn outdent(&mut self, now: u64) -> Outcome {
        if let Some(outcome) = self.next_place(false) {
            return outcome;
        }
        let (first, last) = self.touched_lines();
        let before = self.sel;
        let mut changes = Vec::new();
        let width = match self.settings.indent {
            Indent::Spaces(n) => n,
            Indent::Tab => self.settings.tab_width,
        };
        for line in (first..=last).rev() {
            let text = self.text.line(line);
            let lead = indentation(text);
            let cut = if lead.starts_with('\t') {
                1
            } else {
                lead.bytes().take_while(|b| *b == b' ').take(width).count()
            };
            if cut == 0 {
                continue;
            }
            changes.push(self.change(Pos::new(line, 0), Pos::new(line, cut), ""));
        }
        if changes.is_empty() {
            return Outcome::None;
        }
        let mut sel = self.sel;
        for c in &changes {
            sel = sel.map(c);
        }
        self.sel = sel;
        self.history
            .record(changes, before, self.sel, StepKind::Other, now, true);
        Outcome::Edited
    }

    /// Deletes the selection, or from the caret to `to`.
    fn delete_to(&mut self, to: Pos, now: u64) -> Outcome {
        if !self.sel.is_empty() {
            return self.put("", StepKind::Other, now, true);
        }
        let at = self.sel.head;
        if to == at {
            return Outcome::None;
        }
        let before = self.sel;
        let c = self.change(at, to, "");
        self.sel = Selection::caret(c.start);
        self.goal = None;
        self.reveal = true;
        self.history
            .record(vec![c], before, self.sel, StepKind::Deleting, now, false);
        Outcome::Edited
    }

    /// Backspace: the selection, or the grapheme before the caret; both of
    /// an empty pair; back to the previous indentation stop inside the
    /// indentation; to the start of the word with the word modifier.
    pub fn backspace(&mut self, word: bool, now: u64) -> Outcome {
        if !self.sel.is_empty() {
            return self.delete_to(self.sel.head, now);
        }
        let at = self.sel.head;
        if at.col == 0 {
            if at.line == 0 {
                return Outcome::None;
            }
            let prev = Pos::new(at.line - 1, self.text.line(at.line - 1).len());
            return self.delete_to(prev, now);
        }
        let line = self.text.line(at.line);
        if word {
            return self.delete_to(Pos::new(at.line, motion::word_left(line, at.col)), now);
        }
        let prev = self.char_before(at);
        let next = self.char_after(at);
        if let (Some(p), Some(n)) = (prev, next) {
            let pair = closer_of(p) == Some(n) || (p == n && matches!(p, '"' | '\'' | '`'));
            if pair && self.settings.pairs {
                let before = self.sel;
                let c = self.change(
                    Pos::new(at.line, at.col - p.len_utf8()),
                    Pos::new(at.line, at.col + n.len_utf8()),
                    "",
                );
                self.sel = Selection::caret(c.start);
                self.reveal = true;
                self.history
                    .record(vec![c], before, self.sel, StepKind::Deleting, now, false);
                return Outcome::Edited;
            }
        }
        if let Indent::Spaces(n) = self.settings.indent {
            if line[..at.col].bytes().all(|b| b == b' ') {
                let stop = (at.col - 1) / n.max(1) * n.max(1);
                return self.delete_to(Pos::new(at.line, stop), now);
            }
        }
        self.delete_to(Pos::new(at.line, prev_grapheme(line, at.col)), now)
    }

    /// Delete: the selection, or the grapheme after the caret; to the end of
    /// the word with the word modifier; the line break at a line's end.
    pub fn delete(&mut self, word: bool, now: u64) -> Outcome {
        if !self.sel.is_empty() {
            return self.delete_to(self.sel.head, now);
        }
        let at = self.sel.head;
        let line = self.text.line(at.line);
        if at.col >= line.len() {
            if at.line + 1 >= self.text.len_lines() {
                return Outcome::None;
            }
            return self.delete_to(Pos::new(at.line + 1, 0), now);
        }
        let to = if word {
            motion::word_right(line, at.col)
        } else {
            next_grapheme(line, at.col)
        };
        self.delete_to(Pos::new(at.line, to), now)
    }

    /// Takes back the last step.
    pub fn undo(&mut self) -> Outcome {
        let Some(step) = self.history.undo() else {
            return Outcome::None;
        };
        let changes: Vec<Change> = step.changes.iter().rev().map(Change::inverse).collect();
        let sel = step.before;
        self.filling = None;
        for c in changes {
            self.change(c.start, c.old_end, &c.new_text);
        }
        self.sel = Selection::new(self.text.clamp(sel.anchor), self.text.clamp(sel.head));
        self.goal = None;
        self.reveal = true;
        Outcome::Edited
    }

    /// Makes the last undone step again.
    pub fn redo(&mut self) -> Outcome {
        let Some(step) = self.history.redo() else {
            return Outcome::None;
        };
        let changes = step.changes.clone();
        let sel = step.after;
        self.filling = None;
        for c in changes {
            self.change(c.start, c.old_end, &c.new_text);
        }
        self.sel = Selection::new(self.text.clamp(sel.anchor), self.text.clamp(sel.head));
        self.goal = None;
        self.reveal = true;
        Outcome::Edited
    }

    /// The selected text for the clipboard, or the caret's whole line with
    /// its line break when nothing is selected.
    fn clip_text(&mut self) -> String {
        if self.sel.is_empty() {
            let line = format!("{}\n", self.text.line(self.sel.head.line));
            self.line_copy = Some(line.clone());
            line
        } else {
            self.line_copy = None;
            self.selected_text()
        }
    }

    /// Copies the selection, or the caret's line.
    pub fn copy(&mut self, clipboard: &mut dyn Clipboard) -> Outcome {
        let text = self.clip_text();
        clipboard.write_text(&text);
        Outcome::None
    }

    /// Cuts the selection, or the caret's whole line.
    pub fn cut(&mut self, clipboard: &mut dyn Clipboard, now: u64) -> Outcome {
        let text = self.clip_text();
        clipboard.write_text(&text);
        if self.sel.is_empty() {
            let line = self.sel.head.line;
            let (a, b) = if line + 1 < self.text.len_lines() {
                (Pos::new(line, 0), Pos::new(line + 1, 0))
            } else if line > 0 {
                (
                    Pos::new(line - 1, self.text.line(line - 1).len()),
                    Pos::new(line, self.text.line(line).len()),
                )
            } else {
                (Pos::new(0, 0), Pos::new(0, self.text.line(0).len()))
            };
            self.sel = Selection::new(a, b);
        }
        self.put("", StepKind::Other, now, true)
    }

    /// Pastes `text` over the selection. A whole line copied with nothing
    /// selected goes in above the caret's line.
    pub fn paste(&mut self, text: &str, now: u64) -> Outcome {
        let text = text.replace("\r\n", "\n");
        if text.is_empty() {
            return Outcome::None;
        }
        if self.sel.is_empty() && self.line_copy.as_deref() == Some(text.as_str()) {
            let at = self.sel.head;
            let before = self.sel;
            let c = self.change(Pos::new(at.line, 0), Pos::new(at.line, 0), &text);
            self.sel = Selection::caret(c.map(at));
            self.reveal = true;
            self.history
                .record(vec![c], before, self.sel, StepKind::Other, now, true);
            return Outcome::Edited;
        }
        let text = self.fitted(&text).unwrap_or(text);
        self.put(&text, StepKind::Other, now, true)
    }

    /// `text`, of several lines, as far in as where it is pasted, or `None`
    /// when it is to go in as it is.
    fn fitted(&self, text: &str) -> Option<String> {
        if !self.settings.fit_paste || !text.contains('\n') {
            return None;
        }
        let at = self.sel.range().0;
        let line = self.text.line(at.line);
        let lead = indentation(line);
        let lead = &lead[..lead.len().min(at.col)];
        let (first, rest) = text.split_once('\n')?;
        let blank = |line: &&str| !line.trim().is_empty();
        // What was copied from the middle of its first line says how far in it
        // was by its other lines.
        let from = if first.starts_with([' ', '\t']) {
            indentation(first).len()
        } else {
            rest.split('\n')
                .filter(blank)
                .map(|l| indentation(l).len())
                .min()?
        };
        let mut out = String::with_capacity(text.len());
        // On a line with code before it, the first goes on from there.
        out.push_str(&first[from.min(indentation(first).len())..]);
        for line in rest.split('\n') {
            out.push('\n');
            if blank(&line) {
                out.push_str(lead);
                out.push_str(&line[from.min(indentation(line).len())..]);
            }
        }
        Some(out)
    }

    /// Takes the selected text to `to`, or a copy of it with `copy`, and leaves
    /// it selected there. Nothing happens inside of the selection.
    pub fn move_selected(&mut self, to: Pos, copy: bool, now: u64) -> Outcome {
        let (lo, hi) = self.sel.range();
        let to = self.text.clamp(to);
        if lo == hi || (lo <= to && to <= hi) {
            return Outcome::None;
        }
        let before = self.sel;
        let text = self.text.slice(lo, hi);
        let put = self.change(to, to, &text);
        let mut there = (put.start, put.new_end);
        let mut changes = vec![put];
        if !copy {
            let (lo, hi) = (changes[0].map(lo), changes[0].map(hi));
            let cut = self.change(lo, hi, "");
            there = (cut.map(there.0), cut.map(there.1));
            changes.push(cut);
        }
        self.sel = Selection::new(there.0, there.1);
        self.goal = None;
        self.reveal = true;
        self.history
            .record(changes, before, self.sel, StepKind::Other, now, true);
        Outcome::Edited
    }

    // ── Moving ──────────────────────────────────────────────────────────

    /// Moves the caret to `to`, extending the selection when `extend`.
    fn go(&mut self, to: Pos, extend: bool) -> Outcome {
        let to = self.text.clamp(to);
        let sel = if extend {
            Selection::new(self.sel.anchor, to)
        } else {
            Selection::caret(to)
        };
        self.history.seal();
        self.reveal = true;
        if sel == self.sel {
            return Outcome::None;
        }
        self.sel = sel;
        Outcome::Moved
    }

    fn left_of(&self, p: Pos, word: bool) -> Pos {
        if p.col == 0 {
            return if p.line == 0 {
                p
            } else {
                Pos::new(p.line - 1, self.text.line(p.line - 1).len())
            };
        }
        let line = self.text.line(p.line);
        Pos::new(
            p.line,
            if word {
                motion::word_left(line, p.col)
            } else {
                prev_grapheme(line, p.col)
            },
        )
    }

    fn right_of(&self, p: Pos, word: bool) -> Pos {
        let line = self.text.line(p.line);
        if p.col >= line.len() {
            return if p.line + 1 < self.text.len_lines() {
                Pos::new(p.line + 1, 0)
            } else {
                p
            };
        }
        Pos::new(
            p.line,
            if word {
                motion::word_right(line, p.col)
            } else {
                next_grapheme(line, p.col)
            },
        )
    }

    /// The caret `lines` lines down (up when negative), at the goal column.
    fn vertical(&mut self, lines: isize, extend: bool) -> Outcome {
        if self.rows.is_some() {
            return self.vertical_in_rows(lines, extend);
        }
        let head = self.sel.head;
        let tab = self.settings.tab_width;
        let goal = *self
            .goal
            .get_or_insert_with(|| visual_col(self.text.line(head.line), head.col, tab));
        let last = self.text.len_lines() - 1;
        let target = head.line.saturating_add_signed(lines).min(last);
        let to = if lines < 0 && head.line == 0 {
            Pos::new(0, 0)
        } else if lines > 0 && head.line == last {
            self.text.end()
        } else {
            Pos::new(target, col_at_visual(self.text.line(target), goal, tab))
        };
        let goal = self.goal;
        let outcome = self.go(to, extend);
        self.goal = goal;
        outcome
    }

    /// [`vertical`](Self::vertical) where lines are cut: a row is what is above
    /// and below.
    fn vertical_in_rows(&mut self, by: isize, extend: bool) -> Outcome {
        let head = self.sel.head;
        let tab = self.settings.tab_width;
        let map = self.rows();
        let row = map.row_of(head);
        let sub = row - map.first_of(head.line);
        let start = map.span(head.line, sub).0;
        let line = self.text.line(head.line);
        let goal = self.goal.unwrap_or_else(|| {
            map.hang(head.line, sub) + visual_col(line, head.col, tab)
                - visual_col(line, start, tab)
        });
        let last = map.len() - 1;
        let to = if by < 0 && row == 0 {
            Pos::new(0, 0)
        } else if by > 0 && row == last {
            self.text.end()
        } else {
            let (at, sub) = map.line_at(row.saturating_add_signed(by).min(last));
            let line = self.text.line(at);
            let start = visual_col(line, map.span(at, sub).0, tab);
            let col = col_at_visual(line, start + goal.saturating_sub(map.hang(at, sub)), tab);
            Pos::new(at, map.within(at, sub, col))
        };
        let outcome = self.go(to, extend);
        self.goal = Some(goal);
        outcome
    }

    /// What a key does, with `mods` held, read through `keymap`. `page` is
    /// how many lines Page Up and Page Down move. Keys that are not the
    /// editor's give [`Outcome::None`]; [`Buffer::claims`] says which are.
    pub fn key(
        &mut self,
        key: &str,
        mods: KeyModifiers,
        keymap: Keymap,
        clipboard: &mut dyn Clipboard,
        now: u64,
        page: usize,
    ) -> Outcome {
        let shift = mods.shift;
        let word = keymap.word(mods);
        let short = keymap.is_shortcut(mods);
        if short
            && !matches!(
                key,
                "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End"
            )
        {
            return match key.to_ascii_lowercase().as_str() {
                "a" => {
                    let end = self.text.end();
                    let outcome = self.go(end, false);
                    self.sel = Selection::new(Pos::default(), end);
                    outcome.or(Outcome::Moved)
                }
                "c" => self.copy(clipboard),
                "x" => self.cut(clipboard, now),
                "v" => match clipboard.read_text() {
                    Some(text) => self.paste(&text, now),
                    None => Outcome::None,
                },
                "z" if shift => self.redo(),
                "z" => self.undo(),
                "y" => self.redo(),
                "/" => self.toggle_comment(now),
                "backspace" => self.backspace(true, now),
                "delete" => self.delete(true, now),
                _ => Outcome::None,
            };
        }
        let page = isize::try_from(page.max(1)).unwrap_or(isize::MAX);
        if !matches!(key, "ArrowUp" | "ArrowDown" | "PageUp" | "PageDown") {
            self.goal = None;
        }
        let head = self.sel.head;
        let (lo, hi) = self.sel.range();
        let collapse = !shift && !self.sel.is_empty();
        match key {
            "ArrowLeft" if keymap.mac && mods.meta => {
                let line = self.text.line(head.line);
                self.go(
                    Pos::new(head.line, motion::smart_home(line, head.col)),
                    shift,
                )
            }
            "ArrowRight" if keymap.mac && mods.meta => {
                self.go(Pos::new(head.line, self.text.line(head.line).len()), shift)
            }
            "ArrowUp" if keymap.mac && mods.meta => self.go(Pos::default(), shift),
            "ArrowDown" if keymap.mac && mods.meta => self.go(self.text.end(), shift),
            "ArrowLeft" if collapse && !word => self.go(lo, false),
            "ArrowRight" if collapse && !word => self.go(hi, false),
            "ArrowLeft" => self.go(self.left_of(head, word), shift),
            "ArrowRight" => self.go(self.right_of(head, word), shift),
            "ArrowUp" => self.vertical(-1, shift),
            "ArrowDown" => self.vertical(1, shift),
            "PageUp" => self.vertical(-page, shift),
            "PageDown" => self.vertical(page, shift),
            "Home" if short => self.go(Pos::default(), shift),
            "End" if short => self.go(self.text.end(), shift),
            "Home" => {
                let line = self.text.line(head.line);
                self.go(
                    Pos::new(head.line, motion::smart_home(line, head.col)),
                    shift,
                )
            }
            "End" => self.go(Pos::new(head.line, self.text.line(head.line).len()), shift),
            "Backspace" => self.backspace(word, now),
            "Delete" => self.delete(word, now),
            "Enter" if !short => self.newline(now),
            "Tab" if shift => self.outdent(now),
            "Tab" => self.indent(now),
            _ => Outcome::None,
        }
    }

    /// Whether `key` with `mods` is one of the editor's keys, so it is not
    /// handed on to a shortcut: movement, deletion, Enter, Tab, typing, and
    /// the clipboard, undo and comment chords.
    #[must_use]
    pub fn claims(key: &str, mods: KeyModifiers, keymap: Keymap) -> bool {
        match key {
            "Tab" => !(mods.ctrl || mods.alt || mods.meta),
            "Enter" => !keymap.is_shortcut(mods),
            "/" if keymap.is_shortcut(mods) => true,
            _ => keymap.editing_key(key, mods).is_some(),
        }
    }

    // ── The pointer ─────────────────────────────────────────────────────

    /// A press at `pos`: `clicks` 1 places the caret (Shift extends the
    /// selection to it), 2 selects the word under it, 3 the line.
    pub fn press(&mut self, pos: Pos, extend: bool, clicks: u8) -> Outcome {
        let pos = self.text.clamp(pos);
        self.goal = None;
        self.history.seal();
        let range = match clicks {
            0 | 1 => {
                let sel = if extend {
                    Selection::new(self.sel.anchor, pos)
                } else {
                    Selection::caret(pos)
                };
                self.drag = Some(Drag {
                    unit: Unit::Char,
                    origin: (sel.anchor, sel.anchor),
                });
                return self.place(sel);
            }
            2 => self.word_range(pos),
            _ => self.line_range(pos.line),
        };
        self.drag = Some(Drag {
            unit: if clicks == 2 { Unit::Word } else { Unit::Line },
            origin: range,
        });
        self.place(Selection::new(range.0, range.1))
    }

    fn place(&mut self, sel: Selection) -> Outcome {
        if sel == self.sel {
            return Outcome::None;
        }
        self.sel = sel;
        Outcome::Moved
    }

    fn word_range(&self, pos: Pos) -> (Pos, Pos) {
        let (a, b) = motion::word_at(self.text.line(pos.line), pos.col);
        (Pos::new(pos.line, a), Pos::new(pos.line, b))
    }

    fn line_range(&self, line: usize) -> (Pos, Pos) {
        let end = if line + 1 < self.text.len_lines() {
            Pos::new(line + 1, 0)
        } else {
            Pos::new(line, self.text.line(line).len())
        };
        (Pos::new(line, 0), end)
    }

    /// The pointer, held since a press, moved to `pos`: the selection grows
    /// by the unit the press chose.
    pub fn drag_to(&mut self, pos: Pos) -> Outcome {
        let Some(drag) = self.drag else {
            return Outcome::None;
        };
        let pos = self.text.clamp(pos);
        let (o0, o1) = drag.origin;
        let sel = match drag.unit {
            Unit::Char => Selection::new(o0, pos),
            Unit::Word | Unit::Line => {
                let (a, b) = if drag.unit == Unit::Word {
                    self.word_range(pos)
                } else {
                    self.line_range(pos.line)
                };
                if pos < o0 {
                    Selection::new(o1, a)
                } else {
                    Selection::new(o0, b.max(o1))
                }
            }
        };
        self.place(sel)
    }

    /// The press is over.
    pub const fn release(&mut self) {
        self.drag = None;
    }

    /// Whether a press is being dragged.
    #[must_use]
    pub const fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    // ── Search ──────────────────────────────────────────────────────────

    /// Every match of `query` on one line, in order, at most `limit`:
    /// matching case only with `case`, and whole words only with `words`.
    #[must_use]
    pub fn find(&self, query: &str, case: bool, words: bool, limit: usize) -> Vec<(Pos, Pos)> {
        let mut out = Vec::new();
        if query.is_empty() || query.contains('\n') {
            return out;
        }
        let needle = if case {
            query.to_string()
        } else {
            query.to_lowercase()
        };
        for (n, line) in self.text.lines().enumerate() {
            let (hay, map) = if case {
                (std::borrow::Cow::Borrowed(line), None)
            } else {
                let (lower, map) = lowered(line);
                (std::borrow::Cow::Owned(lower), Some(map))
            };
            let mut from = 0;
            while let Some(i) = hay[from..].find(&needle) {
                let s = from + i;
                let e = s + needle.len();
                from = e.max(s + 1);
                while from < hay.len() && !hay.is_char_boundary(from) {
                    from += 1;
                }
                let (os, oe) = match &map {
                    Some(m) => (m[s], m[e]),
                    None => (s, e),
                };
                if words {
                    let before = line[..os].chars().next_back();
                    let after = line[oe..].chars().next();
                    if before.is_some_and(is_word_char) || after.is_some_and(is_word_char) {
                        continue;
                    }
                }
                out.push((Pos::new(n, os), Pos::new(n, oe)));
                if out.len() >= limit {
                    return out;
                }
                if from >= hay.len() {
                    break;
                }
            }
        }
        out
    }
}

/// Moves the header lines held in `layer` past a change that added or
/// removed lines, and drops a header the change removed.
fn shift_headers<'a>(layer: impl Iterator<Item = &'a mut Option<Box<[u32]>>>, c: &Logged) {
    let (removed_from, removed_to) = (c.start.line + 1, c.old_end.line);
    if c.new_end.line == c.old_end.line {
        return;
    }
    let moves = |h: usize| h > c.old_end.line || (c.moves_first && h == c.start.line);
    for s in layer.flatten() {
        if !s.iter().any(|h| *h as usize >= c.start.line) {
            continue;
        }
        let shifted: Vec<u32> = s
            .iter()
            .filter(|h| !(removed_from..=removed_to).contains(&(**h as usize)))
            .map(|h| {
                if moves(*h as usize) {
                    let to = (*h as usize + c.new_end.line).saturating_sub(c.old_end.line);
                    u32::try_from(to).unwrap_or(u32::MAX)
                } else {
                    *h
                }
            })
            .collect();
        *s = shifted.into();
    }
}

/// `line` in lower case, and for every byte of it the byte of `line` it came
/// from (one past the end too).
fn lowered(line: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(line.len());
    let mut map = Vec::with_capacity(line.len() + 1);
    for (i, c) in line.char_indices() {
        for l in c.to_lowercase() {
            let before = out.len();
            out.push(l);
            map.extend(std::iter::repeat_n(i, out.len() - before));
        }
    }
    map.push(line.len());
    (out, map)
}

impl Outcome {
    /// A press always shows the caret again, even one that left it in place.
    #[doc(hidden)]
    #[must_use]
    pub const fn or_moved(self) -> Self {
        match self {
            Self::None => Self::Moved,
            other => other,
        }
    }
}

#[cfg(test)]
mod tests;
