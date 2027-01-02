//! What is drawn of a screen: for each of its lines the letters that go
//! together and the boxes behind and over them, kept until the line changes.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermDamage, TermMode, point_to_viewport};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};
use byard_core::render::{BoxInstance, RenderCtx, SolidBoxPipeline, TextStyle};
use byard_core::text::Installed;

use super::colors::Palette;
use super::session::Listener;
use super::shapes::{Cell as Square, boxed};

/// The widest gap of blank cells a run of letters goes on over. A run costs
/// about what this many letters do.
const GAP: usize = 8;

/// The letters a screen is written in.
pub(super) struct Face {
    pub family: Option<Arc<str>>,
    pub size: f32,
    regular: u16,
    bold: u16,
    /// A cell: how wide a letter is, and how tall a line, in whole pixels.
    pub cell: (f32, f32),
    /// Whether the letters that are not of ASCII are as wide as their cells, by
    /// letter. One that is not goes alone, so what follows stays in place.
    fits: HashMap<char, bool>,
}

impl Face {
    pub fn new(family: Option<Arc<str>>, size: f32, cx: &RenderCtx<'_>) -> Self {
        const SAMPLE: &str = "MMMMMMMMMMMMMMMM";
        // One the computer does not have is a font of the project's own.
        let installed = family.as_deref().and_then(Installed::find);
        let nearest = |weight| installed.as_ref().map_or(weight, |f| f.nearest(weight));
        let (regular, bold) = (nearest(400), nearest(700));
        let style = TextStyle {
            size,
            weight: regular,
            family: family.as_ref(),
            ..TextStyle::default()
        };
        let (width, height) = cx.measure_text(SAMPLE, style);
        Self {
            size,
            regular,
            bold,
            cell: ((width / 16.0).max(1.0), height.ceil().max(1.0)),
            fits: HashMap::new(),
            family,
        }
    }

    fn style(&self, bold: bool, color: [f32; 4]) -> TextStyle<'_> {
        TextStyle {
            size: self.size,
            weight: if bold { self.bold } else { self.regular },
            family: self.family.as_ref(),
            color,
        }
    }

    /// Whether `letter` keeps the ones after it in their cells.
    fn fits(&mut self, letter: char, cx: &RenderCtx<'_>) -> bool {
        if letter.is_ascii() {
            return true;
        }
        if let Some(fits) = self.fits.get(&letter) {
            return *fits;
        }
        let mut bytes = [0; 4];
        let style = self.style(false, [1.0; 4]);
        let (width, _) = cx.measure_text(letter.encode_utf8(&mut bytes), style);
        let fits = (width - self.cell.0).abs() < 0.05;
        self.fits.insert(letter, fits);
        fits
    }
}

/// Letters of one colour and weight, each in its cell.
#[derive(Default)]
struct Run {
    /// The cells they are in, from the first's to the one after the last's.
    cells: Range<usize>,
    text: String,
    color: [f32; 4],
    bold: bool,
    /// Whether nothing can follow it.
    closed: bool,
}

/// What is drawn of one line, from its own top left corner.
#[derive(Default)]
struct Row {
    /// The first `used` are this line's. The others are kept for their room.
    runs: Vec<Run>,
    used: usize,
    /// What is behind the letters, and what is drawn with boxes over them.
    behind: Vec<BoxInstance>,
    over: Vec<BoxInstance>,
}

/// Where the cursor is, and what is in its cell.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cursor {
    shape: CursorShape,
    line: usize,
    column: usize,
    /// How many cells it takes, for a letter that is wide.
    cells: usize,
    /// The letter in it, drawn apart, for a cursor that fills its cell.
    letter: Option<(char, bool)>,
}

/// What is drawn of a screen.
#[derive(Default)]
pub(super) struct Picture {
    rows: Vec<Row>,
    cursor: Option<Cursor>,
    /// What is selected, as boxes, from the corner of the screen.
    selected: Vec<BoxInstance>,
    /// What one frame gives the engine, kept for its room.
    boxes: Vec<BoxInstance>,
}

/// A colour as a cell has it, and how it is painted.
struct Paint<'a> {
    palette: &'a Palette,
    own: &'a alacritty_terminal::term::color::Colors,
    last: (Color, bool, [f32; 4]),
}

impl Paint<'_> {
    /// Most cells are of the colour of the one before.
    fn of(&mut self, color: Color, dim: bool) -> [f32; 4] {
        if (color, dim) != (self.last.0, self.last.1) {
            self.last = (color, dim, self.palette.paint(color, self.own, dim));
        }
        self.last.2
    }
}

impl Picture {
    /// Looks at `term` again: at the lines that changed, or at `all` of them.
    /// `focused` is whether the keyboard is the program's.
    pub fn look(
        &mut self,
        term: &mut Term<Listener>,
        face: &mut Face,
        palette: &Palette,
        selection: u32,
        (all, focused): (bool, bool),
        cx: &RenderCtx<'_>,
    ) {
        let lines = term.screen_lines();
        let cursor = Self::cursor(term, focused);
        let all = all || self.rows.len() != lines;
        self.rows.resize_with(lines, Row::default);
        let changed: Vec<usize> = match term.damage() {
            _ if all => (0..lines).collect(),
            TermDamage::Full => (0..lines).collect(),
            TermDamage::Partial(damaged) => damaged.map(|line| line.line).collect(),
        };
        term.reset_damage();
        for line in changed {
            if let Some(row) = self.rows.get_mut(line) {
                let hole = cursor
                    .filter(|c| c.line == line && c.letter.is_some())
                    .map(|c| c.column);
                row.read(term, line, hole, face, palette, cx);
            }
        }
        self.cursor = cursor;
        self.select(term, face, selection);
    }

    fn cursor(term: &Term<Listener>, focused: bool) -> Option<Cursor> {
        let content = term.renderable_content();
        let at = point_to_viewport(content.display_offset, content.cursor.point)?;
        if at.line >= term.screen_lines() || content.cursor.shape == CursorShape::Hidden {
            return None;
        }
        let shape = if focused {
            content.cursor.shape
        } else {
            CursorShape::HollowBlock
        };
        let cell = &term.grid()[content.cursor.point];
        let cells = if cell.flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            1
        };
        let filled = shape == CursorShape::Block;
        Some(Cursor {
            shape,
            line: at.line,
            column: at.column.0,
            cells,
            letter: filled.then_some((cell.c, cell.flags.contains(Flags::BOLD))),
        })
    }

    /// Works out the boxes of what is selected.
    fn select(&mut self, term: &Term<Listener>, face: &Face, color: u32) {
        self.selected.clear();
        let content = term.renderable_content();
        let Some(selection) = content.selection else {
            return;
        };
        let (width, height) = face.cell;
        let color = byard_core::render::rgba(color);
        let last = term.columns().saturating_sub(1);
        for line in 0..term.screen_lines() {
            let at = in_history(line, content.display_offset);
            if at < selection.start.line || at > selection.end.line {
                continue;
            }
            let from = if selection.is_block || at == selection.start.line {
                selection.start.column.0
            } else {
                0
            };
            let to = if selection.is_block || at == selection.end.line {
                selection.end.column.0
            } else {
                last
            };
            let (from, to) = (across(from, width), across(to.min(last) + 1, width));
            let top = down(line, height);
            self.selected
                .push(boxed([from, top, to - from, height], color));
        }
    }

    /// Draws it from `corner`, which is in whole pixels.
    pub fn draw(
        &mut self,
        corner: [f32; 2],
        face: &Face,
        palette: &Palette,
        cx: &mut RenderCtx<'_>,
    ) {
        let (width, height) = face.cell;
        self.boxes.clear();
        let moved = |from: &BoxInstance, line: usize| {
            let [x, y, w, h] = from.rect;
            boxed(
                [corner[0] + x, corner[1] + down(line, height) + y, w, h],
                from.color,
            )
        };
        for (line, row) in self.rows.iter().enumerate() {
            let behind = row.behind.iter().map(|b| moved(b, line));
            self.boxes.extend(behind);
        }
        self.boxes.extend(self.selected.iter().map(|b| moved(b, 0)));
        let cursor = byard_core::render::rgba(palette.cursor);
        if let Some(at) = self.cursor {
            let left = across(at.column, width);
            let size = [across(at.column + at.cells, width) - left, height];
            let corner = [corner[0] + left, corner[1] + down(at.line, height)];
            outline(at.shape, corner, size, cursor, &mut self.boxes);
        }
        for (line, row) in self.rows.iter().enumerate() {
            let over = row.over.iter().map(|b| moved(b, line));
            self.boxes.extend(over);
        }
        let pipeline = cx.pipeline::<SolidBoxPipeline>();
        cx.emit(pipeline, &self.boxes);

        let place = |column: usize, line: usize| {
            #[allow(clippy::cast_precision_loss)]
            let x = corner[0] + column as f32 * width;
            [x, corner[1] + down(line, height)]
        };
        for (line, row) in self.rows.iter().enumerate() {
            for run in &row.runs[..row.used] {
                let style = face.style(run.bold, run.color);
                cx.text(place(run.cells.start, line), &run.text, style);
            }
        }
        if let Some(at) = self.cursor
            && let Some((letter, bold)) = at.letter
            && !letter.is_whitespace()
        {
            let mut bytes = [0; 4];
            let style = face.style(bold, palette.against(cursor));
            cx.text(
                place(at.column, at.line),
                letter.encode_utf8(&mut bytes),
                style,
            );
        }
    }

    /// Draws what an input method is writing over the screen, from `at`.
    pub fn compose(
        text: &str,
        at: [f32; 2],
        face: &Face,
        palette: &Palette,
        cx: &mut RenderCtx<'_>,
    ) {
        let (_, height) = face.cell;
        let ink = byard_core::render::rgba(palette.text);
        let style = face.style(false, ink);
        let (width, _) = cx.measure_text(text, style);
        let pipeline = cx.pipeline::<SolidBoxPipeline>();
        cx.emit(
            pipeline,
            &[boxed([at[0], at[1] + height - 1.0, width, 1.0], ink)],
        );
        cx.text(at, text, style);
    }

    /// Where the cursor is, from the corner of the screen, for the window of an
    /// input method.
    pub fn caret(&self, face: &Face) -> Option<[f32; 4]> {
        let at = self.cursor?;
        let (width, height) = face.cell;
        Some([
            across(at.column, width),
            down(at.line, height),
            width,
            height,
        ])
    }
}

/// The line of `term` that is `line` lines from the top of what is shown.
fn in_history(line: usize, offset: usize) -> Line {
    let count = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
    Line(count(line) - count(offset))
}

/// Where the cell in `column` begins, in whole pixels.
#[allow(clippy::cast_precision_loss)]
fn across(column: usize, width: f32) -> f32 {
    (column as f32 * width).round()
}

#[allow(clippy::cast_precision_loss)]
fn down(line: usize, height: f32) -> f32 {
    line as f32 * height
}

/// Draws a cursor of `shape`.
fn outline(
    shape: CursorShape,
    [x, y]: [f32; 2],
    [w, h]: [f32; 2],
    color: [f32; 4],
    out: &mut Vec<BoxInstance>,
) {
    let mut draw = |rect| out.push(boxed(rect, color));
    match shape {
        CursorShape::Block => draw([x, y, w, h]),
        CursorShape::Underline => draw([x, y + h - 2.0, w, 2.0]),
        CursorShape::Beam => draw([x, y, 2.0, h]),
        CursorShape::HollowBlock => {
            draw([x, y, w, 1.0]);
            draw([x, y + h - 1.0, w, 1.0]);
            draw([x, y + 1.0, 1.0, h - 2.0]);
            draw([x + w - 1.0, y + 1.0, 1.0, h - 2.0]);
        }
        CursorShape::Hidden => {}
    }
}

impl Row {
    /// Reads the line of `term` that is `line` lines from the top of what is
    /// shown. What is in the cell `hole` is drawn with the cursor.
    fn read(
        &mut self,
        term: &Term<Listener>,
        line: usize,
        hole: Option<usize>,
        face: &mut Face,
        palette: &Palette,
        cx: &RenderCtx<'_>,
    ) {
        self.used = 0;
        self.behind.clear();
        self.over.clear();
        let (width, height) = face.cell;
        let grid = term.grid();
        let cells = &grid[in_history(line, grid.display_offset())];
        let paint = |color| Paint {
            palette,
            own: term.colors(),
            last: (color, false, palette.paint(color, term.colors(), false)),
        };
        let mut front = paint(Color::Named(NamedColor::Foreground));
        let mut back = paint(Color::Named(NamedColor::Background));
        // The box behind that goes on, by the cell it began in.
        let mut going: Option<(usize, [f32; 4])> = None;
        let columns = term.columns();
        for column in 0..columns {
            let cell = &cells[Column(column)];
            let flags = cell.flags;
            let inverse = flags.contains(Flags::INVERSE);
            let dim = flags.contains(Flags::DIM) && !flags.contains(Flags::BOLD);
            let mut ink = front.of(cell.fg, dim);
            let mut paper = back.of(cell.bg, false);
            if inverse {
                let plain = paper[3] < 1.0;
                (ink, paper) = (if plain { palette.against(ink) } else { paper }, ink);
            }
            if going.is_none_or(|(_, color)| !same(color, paper)) {
                self.fill(going, column, width, height);
                going = (paper[3] > 0.0).then_some((column, paper));
            }
            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let wide = flags.contains(Flags::WIDE_CHAR);
            let cells = column..(column + if wide { 2 } else { 1 });
            let left = across(cells.start, width);
            let size = across(cells.end, width) - left;
            if flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT) {
                let line = cell.underline_color().map(|c| front.of(c, false));
                let mut draw = |y: f32, color| self.over.push(boxed([left, y, size, 1.0], color));
                if flags.intersects(Flags::ALL_UNDERLINES) {
                    draw(height - 2.0, line.unwrap_or(ink));
                }
                if flags.contains(Flags::DOUBLE_UNDERLINE) {
                    draw(height - 4.0, line.unwrap_or(ink));
                }
                if flags.contains(Flags::STRIKEOUT) {
                    draw((height / 2.0).round(), ink);
                }
            }
            let blank = cell.c == ' ' || cell.c == '\t' || flags.contains(Flags::HIDDEN);
            if blank || hole == Some(column) {
                continue;
            }
            let square = Square {
                x: left,
                y: 0.0,
                width: size,
                height,
                line: (face.size / 14.0).round().max(1.0),
            };
            if square.draw(cell.c, ink, &mut self.over) {
                continue;
            }
            let alone = wide || cell.zerowidth().is_some() || !face.fits(cell.c, cx);
            let bold = flags.contains(Flags::BOLD);
            let run = self.run(cells, ink, bold, alone);
            run.text.push(cell.c);
            run.text.extend(cell.zerowidth().into_iter().flatten());
        }
        self.fill(going, columns, width, height);
    }

    /// Ends the box behind that began at the cell of `going`.
    fn fill(&mut self, going: Option<(usize, [f32; 4])>, to: usize, width: f32, height: f32) {
        if let Some((from, color)) = going {
            let from = across(from, width);
            let rect = [from, 0.0, across(to, width) - from, height];
            self.behind.push(boxed(rect, color));
        }
    }

    /// The run a letter in `cells` goes in: one of its colour that ends near
    /// enough, with the gap filled, or a new one. One that is `alone` shares it
    /// with no other.
    fn run(&mut self, cells: Range<usize>, color: [f32; 4], bold: bool, alone: bool) -> &mut Run {
        let near = self.runs[..self.used].iter().rposition(|run| {
            !run.closed
                && !alone
                && same(run.color, color)
                && run.bold == bold
                && cells.start - run.cells.end <= GAP
        });
        let at = near.unwrap_or_else(|| {
            if self.used == self.runs.len() {
                self.runs.push(Run::default());
            }
            let run = &mut self.runs[self.used];
            run.text.clear();
            run.cells = cells.start..cells.start;
            (run.color, run.bold, run.closed) = (color, bold, alone);
            self.used += 1;
            self.used - 1
        });
        let run = &mut self.runs[at];
        let gap = cells.start - run.cells.end;
        run.text.extend(std::iter::repeat_n(' ', gap));
        run.cells.end = cells.end;
        run
    }
}

fn same(one: [f32; 4], other: [f32; 4]) -> bool {
    one.map(f32::to_bits) == other.map(f32::to_bits)
}

/// Whether what the pointer does is the program's in this mode.
pub(super) fn follows_pointer(mode: TermMode) -> bool {
    mode.intersects(TermMode::MOUSE_MODE)
}

/// The place in `term` of the cell in `column` and `line` of what is shown.
pub(super) fn point(term: &Term<Listener>, (column, line): (usize, usize)) -> Point {
    Point::new(
        in_history(line, term.grid().display_offset()),
        Column(column),
    )
}
