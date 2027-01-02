//! A file as the editor shows it: its lines cut into coloured runs, the
//! previews it declares, the view and element each line is in, and the
//! element tree of its views for the project's tree.
//!
//! The colours come from the compiler's own highlighting
//! ([`byard_compiler::highlight`]), the same walk the language server sends as
//! semantic tokens, so the editor and every LSP client agree on what a piece
//! of source is.

use std::path::Path;
use std::sync::Arc;

use byard_compiler::Token;
use byard_compiler::diagnostics::Span;
use byard_compiler::highlight::{self, Highlight, Kind};
use byard_compiler::parser::ast::{ElementNode, Member};
use byard_compiler::parser::parse;

use crate::languages::{Language, Languages};
use crate::words::{self, Arg, Language as Spoken};

/// The largest file the editor reads. A `.byd` file is a page of views; one
/// past this is generated or not source at all, and colouring it would hold
/// the controller's pool for a noticeable time.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;

/// How many columns a tab stands for.
const TAB: usize = 4;

/// A file read for the editor.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Source {
    /// Its lines, from the first.
    pub lines: Vec<CodeLine>,
    /// The element trees of its views, in the order the Structure window
    /// shows them. Empty for a file that is not byld.
    pub outline: Vec<OutlineRow>,
    /// `LF` or `CRLF`, whichever ends most of its lines.
    #[host(rename = "lineEnding")]
    pub line_ending: String,
    /// `UTF-8`: a file that is not is not read.
    pub encoding: String,
    /// How a level of its indentation is written: `4 spaces`, `2 spaces`,
    /// `Tab`.
    pub indent: String,
    /// The language the editor colours it as: `byld`, `TOML`, `Rust`,
    /// `Markdown` or `Text`.
    pub language: String,
}

/// One line of a file.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct CodeLine {
    /// Its number, from 1.
    pub number: i64,
    /// Its text in runs of one colour each, tabs expanded. A blank line has
    /// none.
    pub runs: Vec<Run>,
    /// The name of the preview declared on this line, or the empty text.
    pub preview: String,
    /// The view this line is inside, or the empty text.
    pub view: String,
    /// The innermost element this line is inside, or the empty text.
    pub element: String,
    /// The lines (from 1) of the blocks this line is inside, outermost
    /// first: what the code view keeps at its top while this line is the
    /// first one shown ([`crate::sticky`]).
    pub sticky: Vec<i64>,
}

/// A piece of a line in one colour.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Run {
    /// The text.
    pub text: String,
    /// What it is, which picks its colour: a [`Kind::name`], or `plain`.
    pub kind: String,
}

/// One row of the structure of a file, which the tree shows under it.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct OutlineRow {
    /// The row's identity: its view's name and its place under each row above
    /// it, `Card/0/2`. It holds while lines are written above it.
    pub id: String,
    /// What it shows: a view's or an element's name, `var count`, `when`.
    pub name: String,
    /// What it is given to show, for an element: `Stock` for a
    /// `Text("Stock")`. Empty when it is given nothing.
    pub says: String,
    /// What it is, which picks its icon: `view`, `element`, `state`, `when`,
    /// `for` or `match`.
    pub kind: String,
    /// How deep it is under its view's row.
    pub depth: i64,
    /// The line it starts on, from 1.
    pub line: i64,
    /// The line it ends on.
    pub last: i64,
    /// The ids of every row above it.
    pub ancestors: Vec<String>,
    /// Whether it has rows under it.
    pub expandable: bool,
}

/// Why a file cannot be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// It could not be read.
    Unreadable(String),
    /// It is larger than [`MAX_BYTES`].
    TooLarge(usize),
    /// It is not UTF-8 text: an image, a font, a binary.
    NotText,
}

impl SourceError {
    /// Formats this error for a person in `lang`.
    #[must_use]
    pub fn format_in(&self, lang: Spoken) -> String {
        match self {
            Self::Unreadable(reason) => words::say(
                lang,
                "cannot read the file: {reason}",
                &[("reason", Arg::from(reason.as_str()))],
            ),
            Self::TooLarge(bytes) => words::say(
                lang,
                "the file is {size} KiB, more than the {max} KiB the editor shows",
                &[
                    ("size", Arg::from(*bytes / 1024)),
                    ("max", Arg::from(MAX_BYTES / 1024)),
                ],
            ),
            Self::NotText => words::tr(lang, "the file is not UTF-8 text").to_owned(),
        }
    }
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.format_in(Spoken::En))
    }
}

impl std::error::Error for SourceError {}

/// Reads the file at `path` for the editor, coloured as the one of `languages`
/// it is in.
///
/// # Errors
///
/// [`SourceError`] when it cannot be read, is too large or is not text.
pub fn read(path: &std::path::Path, languages: &Languages) -> Result<Source, SourceError> {
    read_in(Spoken::En, path, languages)
}

/// As [`read`], with user-facing labels spoken in `lang`.
///
/// # Errors
///
/// [`SourceError`] when it cannot be read, is too large or is not text.
pub fn read_in(
    lang: Spoken,
    path: &std::path::Path,
    languages: &Languages,
) -> Result<Source, SourceError> {
    let bytes = std::fs::read(path).map_err(|e| SourceError::Unreadable(e.to_string()))?;
    if bytes.len() > MAX_BYTES {
        return Err(SourceError::TooLarge(bytes.len()));
    }
    let text = String::from_utf8(bytes).map_err(|_| SourceError::NotText)?;
    if text.contains('\0') {
        return Err(SourceError::NotText);
    }
    Ok(build_in(lang, &text, &languages.of(path)))
}

/// The editor's form of `text`, coloured as `language`.
///
/// Linear in the size of the file: the line breaks are found once, and the
/// view, the element and the preview of each line are read in one pass in
/// line order.
#[must_use]
pub fn build(text: &str, language: &Arc<Language>) -> Source {
    build_in(Spoken::En, text, language)
}

/// As [`build`], with user-facing labels spoken in `lang`.
#[must_use]
pub fn build_in(lang: Spoken, text: &str, language: &Arc<Language>) -> Source {
    let starts = line_starts(text);
    let (kinds, outline, scopes, previews) = if language.is_byld() {
        let parsed = parse(text);
        let kinds = paint(text, &parsed);
        let (outline, scopes) = structure(text, &starts, &parsed.views);
        (kinds, outline, scopes, previews(text, &starts))
    } else {
        (language.paint(text), Vec::new(), Vec::new(), Vec::new())
    };

    // A file that ends with a line break has no line after it.
    let count_lines = if text.ends_with('\n') {
        starts.len() - 1
    } else {
        starts.len()
    };
    let mut sticky = crate::sticky::sticky_lines(text, &starts, language, count_lines).into_iter();
    let mut previews = previews.into_iter().peekable();
    let mut sweep = Sweep::new(&scopes);
    let mut lines = Vec::with_capacity(count_lines);
    for (index, &start) in starts.iter().take(count_lines).enumerate() {
        let end = starts.get(index + 1).map_or(text.len(), |next| next - 1);
        let raw = &text[start..end];
        let body = raw.strip_suffix('\r').unwrap_or(raw);
        let number = index + 1;
        let at = start + (body.len() - body.trim_start().len());
        let (view, element) = sweep.at(at);
        lines.push(CodeLine {
            number: count(number),
            runs: runs(body, &kinds[start..start + body.len()]),
            preview: previews
                .next_if(|(line, _)| *line == number)
                .map(|(_, name)| name)
                .unwrap_or_default(),
            view: view.to_string(),
            element: element.to_string(),
            sticky: sticky.next().unwrap_or_default(),
        });
    }

    Source {
        lines,
        outline,
        line_ending: line_ending(text).to_owned(),
        encoding: "UTF-8".to_owned(),
        indent: indent(lang, text),
        language: language.name.as_str().to_owned(),
    }
}

/// What a file says beyond its colours, worked out on the text of a document
/// as it is typed (RFC-0079 §7): its structure, the previews,
/// its semantic colours and its sticky lines.
#[derive(Debug, Clone, Default)]
pub struct Analysis {
    /// The rows of its structure.
    pub outline: Vec<OutlineRow>,
    /// The previews it declares, as `(line from 1, name)`.
    pub previews: Vec<(usize, String)>,
    /// What can be run of a Rust file.
    pub runs: Vec<crate::cargo::tests_of::RunMark>,
    /// The semantic colours of each line, from 0.
    pub semantic: Vec<Vec<byard_compiler::code::Span>>,
    /// The lines (from 0) of the blocks each line is inside.
    pub sticky: Vec<Vec<u32>>,
    /// `LF` or `CRLF`.
    pub line_ending: String,
    /// How a level of its indentation is written.
    pub indent: String,
}

/// The [`Analysis`] of `text`, of the file at `path`, in `language`. Linear in
/// the size of the file, like [`build`], with no runs of text made: the editor
/// colours the lines it draws itself.
#[must_use]
pub fn analyse(text: &str, path: &Path, language: &Arc<Language>) -> Analysis {
    analyse_in(Spoken::En, text, path, language)
}

/// As [`analyse`], with user-facing labels spoken in `lang`.
#[must_use]
pub fn analyse_in(lang: Spoken, text: &str, path: &Path, language: &Arc<Language>) -> Analysis {
    let starts = line_starts(text);
    let lines = starts.len();
    let mut out = Analysis {
        line_ending: line_ending(text).to_owned(),
        indent: indent(lang, text),
        ..Analysis::default()
    };
    out.sticky = crate::sticky::sticky_lines(text, &starts, language, lines)
        .into_iter()
        .map(|l| {
            l.into_iter()
                .filter_map(|n| u32::try_from(n - 1).ok())
                .collect()
        })
        .collect();
    if !language.is_byld() {
        if language.name == "Rust" {
            use crate::cargo::tests_of::{marks, module_of};
            out.runs = marks(text, &module_of(path));
        }
        return out;
    }
    let parsed = parse(text);
    (out.outline, _) = structure(text, &starts, &parsed.views);
    out.previews = previews(text, &starts);
    let mut semantic = vec![Vec::new(); lines];
    for h in highlight::semantic(&parsed, text) {
        let (from, to) = bounds(h.span, text.len());
        let (line, column) = line_and_column(&starts, from);
        let mut line = line - 1;
        let mut col = column;
        let mut left = to - from;
        // A name never runs over lines, but a span is cut at line ends all
        // the same.
        while left > 0 && line < lines {
            let end = starts.get(line + 1).map_or(text.len(), |n| n - 1) - starts[line];
            let take = left.min(end.saturating_sub(col));
            if take > 0 {
                semantic[line].push(byard_compiler::code::Span::new(
                    col,
                    col + take,
                    kind_code(&h),
                ));
            }
            left = left.saturating_sub(take + 1);
            line += 1;
            col = 0;
        }
    }
    for spans in &mut semantic {
        spans.sort_by_key(|s| (s.start, s.end));
    }
    out.semantic = semantic;
    out
}

/// The byte each line of `text` starts at, the first line's 0 first.
fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect()
}

/// The line (from 1) and the column (in bytes, from 0) of byte `at`, given
/// the [`line_starts`] of its text.
fn line_and_column(starts: &[usize], at: usize) -> (usize, usize) {
    // `starts[0]` is 0, so at least one start is at or before `at`.
    let line = starts.partition_point(|start| *start <= at).max(1);
    (line, at - starts[line - 1])
}

/// The kind of every byte of `text`, as `0` for plain or a [`Kind`]'s index
/// plus one: the lexical layer first, then the semantic layer over it, where
/// the smaller of two overlapping spans wins (a name inside an
/// interpolation is a name, not part of the string around it).
fn paint(text: &str, parsed: &byard_compiler::parser::ParsedFile) -> Vec<u8> {
    let mut kinds = vec![0_u8; text.len()];
    let mut widths = vec![u32::MAX; text.len()];
    let lexical = highlight::lexical(text);
    let semantic = highlight::semantic(parsed, text);
    for h in lexical.iter().chain(&semantic) {
        let (start, end) = bounds(h.span, text.len());
        let width = h.span.end.saturating_sub(h.span.start);
        for at in start..end {
            if width <= widths[at] {
                widths[at] = width;
                kinds[at] = kind_code(h);
            }
        }
    }
    kinds
}

/// A highlight's kind as [`paint`] stores it.
fn kind_code(h: &Highlight) -> u8 {
    u8::try_from(h.kind.index() + 1).unwrap_or(0)
}

/// A span as byte bounds inside a text of `len` bytes.
fn bounds(span: Span, len: usize) -> (usize, usize) {
    let start = usize::try_from(span.start).unwrap_or(len).min(len);
    let end = usize::try_from(span.end).unwrap_or(len).clamp(start, len);
    (start, end)
}

/// The runs of one line, from its text and the kind of each of its bytes.
fn runs(line: &str, kinds: &[u8]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut current = "";
    let mut column = 0;
    for (at, c) in line.char_indices() {
        let blank = c == ' ' || c == '\t';
        // A space takes the colour of the run it is in, so a line is a few
        // runs and not one per word.
        let name = if blank && !out.is_empty() {
            current
        } else if blank {
            "plain"
        } else {
            kind_name(kinds.get(at).copied().unwrap_or(0))
        };
        if out.is_empty() || name != current {
            current = name;
            out.push(Run {
                text: String::new(),
                kind: name.to_string(),
            });
        }
        let Some(run) = out.last_mut() else {
            continue;
        };
        if c == '\t' {
            let width = TAB - column % TAB;
            column += width;
            run.text.extend(std::iter::repeat_n(' ', width));
        } else {
            column += 1;
            run.text.push(c);
        }
    }
    out
}

/// The name of a stored kind.
fn kind_name(code: u8) -> &'static str {
    match code.checked_sub(1) {
        Some(index) => Kind::ALL
            .get(usize::from(index))
            .map_or("plain", |k| k.name()),
        None => "plain",
    }
}

/// The previews `text` declares, as `(line, name)` in line order: a
/// `preview "Name"` at the start of a line, outside any view (RFC-0077 §7).
/// Read from the lexer's tokens, so a `preview` inside a string or a comment
/// is not one.
fn previews(text: &str, starts: &[usize]) -> Vec<(usize, String)> {
    let file = byard_compiler::lexer::lex_with_trivia(text);
    let mut tokens = file.pieces.iter().filter_map(|(piece, span)| match piece {
        byard_compiler::lexer::Piece::Token(t) => Some((t, *span)),
        byard_compiler::lexer::Piece::Trivia(_) => None,
    });
    let mut out = Vec::new();
    let Some(mut first) = tokens.next() else {
        return out;
    };
    for second in tokens {
        let (word, span) = first;
        let (name_token, name_span) = second;
        first = second;
        if !matches!(word, Token::Ident(w) if w.as_str() == "preview")
            || !matches!(name_token, Token::StrLit)
        {
            continue;
        }
        let (start, _) = bounds(span, text.len());
        let (line, column) = line_and_column(starts, start);
        if column == 0 {
            let (from, to) = bounds(name_span, text.len());
            let name = text.get(from..to).unwrap_or_default().trim_matches('"');
            out.push((line, name.to_string()));
        }
    }
    out
}

/// A view or an element and the bytes it covers, for [`Sweep`].
struct Scope {
    start: usize,
    end: usize,
    name: String,
    view: bool,
}

impl Scope {
    /// Whether byte `at` is inside it. An empty scope holds its first byte.
    fn holds(&self, at: usize) -> bool {
        self.start <= at && at < self.end.max(self.start + 1)
    }
}

/// The structure of `views`, and the scope of every view and element in
/// the order they start.
fn structure(
    text: &str,
    starts: &[usize],
    views: &[byard_compiler::parser::ast::ViewDecl],
) -> (Vec<OutlineRow>, Vec<Scope>) {
    let mut walk = Outline {
        text,
        starts,
        rows: Vec::new(),
        path: Vec::new(),
        scopes: Vec::new(),
    };
    for view in views {
        let (start, end) = bounds(view.span, text.len());
        walk.scopes.push(Scope {
            start,
            end,
            name: view.name.as_str().to_string(),
            view: true,
        });
        let id = walk.push(
            view.span,
            view.name.as_str().to_string(),
            String::new(),
            "view",
            &[],
        );
        walk.members(&view.body, &[id]);
    }
    // The walk visits a parent before its children, which is start order
    // except where a recovered parse gives spans out of order.
    walk.scopes
        .sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    (walk.rows, walk.scopes)
}

/// The walk that builds the rows of the structure.
struct Outline<'a> {
    text: &'a str,
    starts: &'a [usize],
    rows: Vec<OutlineRow>,
    /// The last row at each depth, down to the one last added, and how many
    /// rows it has under it: the rows a new row can be under.
    path: Vec<(usize, usize)>,
    scopes: Vec<Scope>,
}

impl Outline<'_> {
    /// Adds a row under the rows `above` and gives back its id. Rows are
    /// added parent first, so its parent is the last row one level up.
    fn push(
        &mut self,
        span: Span,
        name: String,
        says: String,
        kind: &str,
        above: &[String],
    ) -> String {
        let (start, end) = bounds(span, self.text.len());
        let (line, _) = line_and_column(self.starts, start);
        let (last, _) = line_and_column(self.starts, end.saturating_sub(1).max(start));
        self.path.truncate(above.len());
        let id = match (above.last(), self.path.last_mut()) {
            (Some(parent), Some((at, under))) => {
                let id = format!("{parent}/{under}");
                *under += 1;
                if let Some(row) = self.rows.get_mut(*at) {
                    row.expandable = true;
                }
                id
            }
            _ => name.as_str().to_string(),
        };
        self.path.push((self.rows.len(), 0));
        self.rows.push(OutlineRow {
            id: id.as_str().to_string(),
            name,
            says,
            kind: kind.to_string(),
            depth: count(above.len()),
            line: count(line),
            last: count(last),
            ancestors: above.to_vec(),
            expandable: false,
        });
        id
    }

    /// What is written at `span`, for a row to say: its first line, without
    /// the quotes of a text, and cut where a row would not show more.
    fn written(&self, span: Span) -> String {
        const LONGEST: usize = 60;
        let (start, end) = bounds(span, self.text.len());
        let written = self.text.get(start..end).unwrap_or_default();
        let line = written.lines().next().unwrap_or_default().trim();
        line.trim_matches('"').chars().take(LONGEST).collect()
    }

    fn members(&mut self, members: &[Member], above: &[String]) {
        for member in members {
            match member {
                Member::Element(element) => self.element(element, above),
                Member::Var { name, span, .. } => {
                    self.push(
                        *span,
                        name.as_str().to_string(),
                        String::new(),
                        "state",
                        above,
                    );
                }
                Member::When {
                    cond,
                    then,
                    els,
                    span,
                    ..
                } => {
                    let id = self.push(
                        *span,
                        "when".to_string(),
                        self.written(cond.span()),
                        "when",
                        above,
                    );
                    let inner = with(above, id);
                    self.members(then, &inner);
                    if let Some(els) = els {
                        self.members(els, &inner);
                    }
                }
                Member::For {
                    var,
                    iter,
                    body,
                    span,
                    ..
                } => {
                    let id = self.push(
                        *span,
                        format!("for {}", var.as_str()),
                        self.written(iter.span()),
                        "for",
                        above,
                    );
                    self.members(body, &with(above, id));
                }
                Member::Match { arms, span, .. } => {
                    let id = self.push(*span, "match".to_string(), String::new(), "match", above);
                    let inner = with(above, id);
                    for arm in arms {
                        self.members(&arm.body, &inner);
                    }
                }
                Member::Route { body, .. } => self.members(body, above),
                _ => {}
            }
        }
    }

    fn element(&mut self, element: &ElementNode, above: &[String]) {
        let (start, end) = bounds(element.span, self.text.len());
        self.scopes.push(Scope {
            start,
            end,
            name: element.name.as_str().to_string(),
            view: false,
        });
        let id = self.push(
            element.span,
            element.name.as_str().to_string(),
            element
                .content
                .first()
                .map(|first| self.written(first.value.span()))
                .unwrap_or_default(),
            "element",
            above,
        );
        self.members(&element.children, &with(above, id));
    }
}

/// `above` with `id` after it.
fn with(above: &[String], id: String) -> Vec<String> {
    let mut out = above.to_vec();
    out.push(id);
    out
}

/// The view and the innermost element at each of a run of rising byte
/// offsets: the scopes that hold the offset, kept as a stack while the offset
/// moves forward, so a whole file is read in one pass. Scopes come from the
/// parser's tree, so each one lies inside the one below it on the stack.
struct Sweep<'a> {
    scopes: &'a [Scope],
    next: usize,
    open: Vec<&'a Scope>,
}

impl<'a> Sweep<'a> {
    fn new(scopes: &'a [Scope]) -> Self {
        Self {
            scopes,
            next: 0,
            open: Vec::new(),
        }
    }

    /// The names of the view and of the innermost element that hold byte
    /// `at`, each the empty text when none does. `at` never goes back.
    fn at(&mut self, at: usize) -> (&'a str, &'a str) {
        while let Some(scope) = self.scopes.get(self.next).filter(|s| s.start <= at) {
            self.next += 1;
            while self.open.last().is_some_and(|top| !top.holds(scope.start)) {
                self.open.pop();
            }
            self.open.push(scope);
        }
        while self.open.last().is_some_and(|top| !top.holds(at)) {
            self.open.pop();
        }
        let view = self
            .open
            .iter()
            .rev()
            .find(|s| s.view && s.holds(at))
            .map_or("", |s| s.name.as_str());
        let element = self
            .open
            .iter()
            .rev()
            .find(|s| !s.view && s.holds(at))
            .map_or("", |s| s.name.as_str());
        (view, element)
    }
}

/// `CRLF` when most line breaks of `text` are, `LF` otherwise.
fn line_ending(text: &str) -> &'static str {
    let breaks = text.matches('\n').count();
    let crlf = text.matches("\r\n").count();
    if breaks > 0 && crlf * 2 > breaks {
        "CRLF"
    } else {
        "LF"
    }
}

/// How one level of indentation is written in `text`: the indentation that
/// most lines step in by, as the status bar names it.
fn indent(lang: Spoken, text: &str) -> String {
    let mut tabs = 0_usize;
    let mut steps = [0_usize; 9];
    let mut last = 0_usize;
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with('\t') {
            tabs += 1;
            continue;
        }
        let spaces = line.len() - line.trim_start_matches(' ').len();
        if spaces > last {
            if let Some(n) = steps.get_mut(spaces - last) {
                *n += 1;
            }
        }
        last = spaces;
    }
    let (step, used) = steps
        .iter()
        .enumerate()
        .skip(1)
        .max_by_key(|(width, n)| (**n, std::cmp::Reverse(*width)))
        .map_or((4, 0), |(width, n)| (width, *n));
    if tabs > used {
        words::label(lang, "indent|Tab").to_owned()
    } else if used == 0 {
        words::tr(lang, "4 spaces").to_owned()
    } else if step == 1 {
        words::tr(lang, "1 space").to_owned()
    } else {
        words::say(lang, "{step} spaces", &[("step", Arg::from(step))])
    }
}

/// A count as the view's `Int`.
fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests;
