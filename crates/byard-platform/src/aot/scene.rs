//! What a compiled view drew, and where each element of it is.
//!
//! The generated visitor streams container, label and control events into a
//! [`Column`], and [`Scene`] lays them out: with the engine's own atlas and
//! text measurer, so an element is where the interpreter puts it. The tree is
//! kept from one visit to the next, and only what changed is measured again.

use std::borrow::Cow;
use std::fmt::{Arguments, Write as _};
use std::ops::Range;

use byard_core::atlas::{
    Align, AtlasError, AtlasNodeId, ContainerStyle, FlexDir, LayoutAtlas, LeafSize, TextBox,
    TextLeaf,
};
use byard_core::controls::overlay::{self, Anchor};
use byard_core::controls::scroll::rows_in_view;
use byard_core::frame::{MotionCurve, Shadow, Viewport};
use byard_core::light::{Glow, Glows};
use byard_core::text::TextMeasurer;

use super::area::{Area, Event, Kept};
use super::effects::{Effects, Motions, Moving, Plays, Start};
use super::layers::Overlay;
use super::screens::{Turned, Turning, Turns};
use super::scroll::{Offsets, Placed, Scroll};
use super::style::{Flow, Style, spacing};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    /// The place of the rows of a list that are not there.
    Gap,
    Container,
    Canvas,
    Vector(usize),
    Spacer,
    Text,
    Button {
        action: usize,
        enabled: bool,
    },
    TextField {
        control: usize,
        lines: [u16; 2],
        interactive: bool,
        enabled: bool,
    },
    Toggle {
        control: usize,
        checked: bool,
        enabled: bool,
    },
    Radio {
        control: usize,
        /// What tells its group from the others of a visit.
        group: usize,
        picked: bool,
        enabled: bool,
    },
    Checkbox {
        control: usize,
        checked: Option<bool>,
        indeterminate: bool,
        enabled: bool,
    },
    Slider {
        control: usize,
        value: f64,
        min: f64,
        max: f64,
        step: Option<f64>,
        enabled: bool,
    },
}

/// A piece of [`Tree::words`].
#[derive(Clone, Copy, Default)]
pub(super) struct Words {
    start: usize,
    end: usize,
}

pub(super) struct Item {
    pub style: Style,
    pub kind: Kind,
    pub label: Words,
    pub placeholder: Words,
    /// What came with it, among the tree's.
    pub area: Option<usize>,
    /// What it draws besides its box, among the tree's.
    pub extra: Option<usize>,
    /// One past the last item inside it.
    pub end: usize,
    /// Its box in the window: x, y, width and height.
    pub rect: [f32; 4],
    /// Whether anything it draws is on its way somewhere.
    pub moves: bool,
    /// What it is in that is on its way out, one past its place among the tree's.
    pub leaves: u32,
}

/// What an element draws besides its box.
#[derive(Default)]
pub(super) struct Extra {
    pub effects: Effects,
    /// Its shadows among the tree's, the first over the rest.
    pub shadows: Range<usize>,
    pub paths: Range<usize>,
    pub glow: Option<Glow>,
    /// Optional clip path mask (command range and even-odd fill rule).
    pub clip_mask: Option<(usize, usize, bool)>,
    /// How it scrolls what is in it.
    pub scroll: Option<Placed>,
    /// How its screens give way to one another.
    pub turned: Option<Turned>,
    /// Whether it is the screen that arrives, or that is there, of a navigation
    /// container, or the one that goes.
    pub screen: Option<bool>,
    /// What it is as a layer over the window.
    pub overlay: Option<Overlay>,
    /// Where in the window it is put, directly in a layer.
    pub anchor: Option<Anchor>,
}

/// One item painted inside a canvas in written order.
pub(super) enum CanvasItem {
    Path(Range<usize>, super::CanvasPaint),
    Text(Words, super::CanvasText),
}

/// The elements of one visit, each container before what is in it.
#[derive(Default)]
pub(super) struct Tree {
    pub fonts: std::sync::Arc<super::FontTable>,
    pub vectors: Vec<(u32, &'static [u8])>,
    pub items: Vec<Item>,
    pub areas: Vec<Kept>,
    /// What the areas answer to, and the action of each.
    pub handlers: Vec<(Event, usize)>,
    pub extras: Vec<Extra>,
    pub shadows: Vec<Shadow>,
    pub paths: Vec<CanvasItem>,
    pub commands: Vec<super::PathCommand>,
    /// The items that are layers over the window, in the order written.
    pub layers: Vec<usize>,
    /// What is on its way out, by the numbers the view gives.
    pub leaving: Vec<usize>,
    words: String,
}

impl Tree {
    pub fn family(&self, text: &super::Lettering) -> Option<&std::sync::Arc<str>> {
        self.fonts.faces().get(text.family?).map(|f| &f.resolved)
    }
    fn clear(&mut self) {
        self.items.clear();
        self.vectors.clear();
        self.areas.clear();
        self.handlers.clear();
        self.extras.clear();
        self.shadows.clear();
        self.paths.clear();
        self.commands.clear();
        self.layers.clear();
        self.leaving.clear();
        self.words.clear();
    }

    pub fn text(&self, of: Words) -> &str {
        self.words.get(of.start..of.end).unwrap_or_default()
    }

    /// The items directly inside `at`, by their place.
    pub fn children(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        let end = self.items.get(at).map_or(0, |item| item.end);
        self.siblings(at + 1, end)
    }

    /// The items from `at` to `end` that are not inside one another.
    pub fn siblings(&self, at: usize, end: usize) -> impl Iterator<Item = usize> + '_ {
        let next = move |&at: &usize| self.items.get(at).map(|item| item.end);
        std::iter::successors(Some(at), next).take_while(move |&at| at < end)
    }

    /// The items directly inside `at` that take a place in it, as a layer does
    /// not.
    pub fn flow(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        self.children(at).filter(|&child| !self.is_layer(child))
    }

    /// Whether the item at `at` is a layer over the window.
    pub fn is_layer(&self, at: usize) -> bool {
        self.extra(at).is_some_and(|extra| extra.overlay.is_some())
    }

    pub fn extra(&self, at: usize) -> Option<&Extra> {
        self.extras.get(self.items.get(at)?.extra?)
    }

    pub fn say(&mut self, words: Arguments<'_>) -> Words {
        let start = self.words.len();
        let _ = self.words.write_fmt(words);
        let end = self.words.len();
        Words { start, end }
    }
}

/// Collects the node events of one visit into a tree.
pub struct Column<'a> {
    tree: &'a mut Tree,
    /// The containers that are open, the innermost last.
    open: &'a mut Vec<usize>,
    /// The lists whose last rows are not there, and the place those take.
    cut: Vec<(usize, f32)>,
    /// How tall the window is.
    tall: f32,
    motions: &'a mut Motions,
    offsets: &'a mut Offsets,
    turns: &'a mut Turns,
    /// What was said of the element that comes next.
    next: Option<usize>,
    /// What it draws besides its box.
    extra: Option<usize>,
    /// How many are open that are on their way out.
    inside: usize,
}

impl Column<'_> {
    fn push(&mut self, style: &Style, kind: Kind, label: Words, placeholder: Words) -> usize {
        let id = self.tree.items.len();
        self.tree.items.push(Item {
            style: *style,
            kind,
            label,
            placeholder,
            area: self.next.take(),
            extra: self.extra.take(),
            end: id + 1,
            rect: [0.0; 4],
            moves: self.motions.take_drawn(),
            leaves: self.motions.leaves,
        });
        if self.tree.is_layer(id) {
            self.tree.layers.push(id);
        }
        id
    }

    fn control(&mut self, style: &Style, kind: Kind) {
        self.push(style, kind, Words::default(), Words::default());
    }

    /// Say what the element that comes next is besides what it draws, and the
    /// action of each event `on` it.
    pub fn area(&mut self, area: &Area<'_>, on: impl IntoIterator<Item = (Event, usize)>) {
        self.next = Some(self.tree.keep(area, on));
    }

    fn extra(&mut self) -> &mut Extra {
        let extras = &mut self.tree.extras;
        let at = *self.extra.get_or_insert_with(|| {
            extras.push(Extra::default());
            extras.len() - 1
        });
        &mut extras[at]
    }

    /// Say what the element that comes next draws besides its box.
    pub fn effects(&mut self, effects: Effects) {
        self.extra().effects = effects;
    }

    /// Say how the element that comes next scrolls what is in it.
    pub fn scroll(&mut self, scroll: &Scroll) {
        let at = self.offsets.place(scroll);
        self.extra().scroll = Some(Placed {
            scroll: *scroll,
            at,
            ..Placed::default()
        });
    }

    /// Say that the container that comes next is one of screens, of which there are
    /// two while one gives way to the other.
    pub fn turning(&mut self, turning: &Turning) {
        let turned = self.turns.place(turning);
        self.extra().turned = Some(turned);
    }

    /// Say that the container that comes next is a screen of the one that is open,
    /// and whether it is the one that `arrives` or is there. The other is over the
    /// same place, and does not move what is around it.
    pub fn screen(&mut self, arrives: bool) {
        self.extra().screen = Some(arrives);
    }

    /// Say that the container that comes next is a layer over the window. It takes no
    /// place where it is written, and closes by what its area does on
    /// [`Event::Dismiss`].
    pub fn overlay(&mut self, overlay: Overlay) {
        self.extra().overlay = Some(overlay);
    }

    /// Say where in the window the container that comes next is put, directly in a
    /// layer.
    pub fn anchor(&mut self, anchor: Anchor) {
        self.extra().anchor = Some(anchor);
    }

    /// Whether the element that comes next was not in the last frame, whose values are
    /// others in the first. `id` is the same from one visit to the next.
    pub fn enter(&mut self, id: usize) -> bool {
        self.motions.enter(id)
    }

    /// Say that what comes until the matching [`left`](Self::left) has gone, and is only
    /// drawn until nothing in it moves. `id` is what [`View::leave`](super::View::leave)
    /// is told it by then.
    pub fn leaving(&mut self, id: usize) {
        self.tree.leaving.push(id);
        self.inside += 1;
        if self.inside == 1 {
            // One in another goes with that.
            self.motions.leaves = u32::try_from(self.tree.leaving.len()).unwrap_or(u32::MAX);
        }
    }

    /// Say that this is the end of what has gone.
    pub fn left(&mut self) {
        self.inside = self.inside.saturating_sub(1);
        if self.inside == 0 {
            self.motions.leaves = 0;
        }
    }

    /// Say what the light of the element that comes next is.
    pub fn light(&mut self, glow: Glow) {
        self.extra().glow = Some(glow);
    }

    /// Say which shadows the element that comes next casts, the first over the
    /// rest, and how they get there when they move.
    pub fn shadows(
        &mut self,
        moves: Option<(usize, MotionCurve)>,
        cast: impl IntoIterator<Item = Shadow>,
    ) {
        let from = self.tree.shadows.len();
        self.motions.laid(false);
        self.tree.shadows.extend(cast);
        if let Some((id, curve)) = moves
            && let Some(now) = self.motions.shadows(id, curve, &self.tree.shadows[from..])
        {
            self.tree.shadows.truncate(from);
            self.tree.shadows.extend(now);
        }
        self.extra().shadows = from..self.tree.shadows.len();
    }

    /// Put in `value` what it is now, on its way by `curve` to what it is. `id`
    /// is the same from one visit to the next, and `plays` what there is to it
    /// when it does not only go once. One that is `laid` out by moves on out of
    /// sight too, as what is in sight may be placed after it.
    pub fn go(
        &mut self,
        id: usize,
        laid: bool,
        curve: MotionCurve,
        plays: Option<&Plays<'_>>,
        value: Moving<'_>,
    ) {
        self.motions.laid(laid);
        match plays {
            Some(plays) => self.motions.play(id, curve, plays, value),
            None => self.motions.go(id, curve, value),
        }
    }

    /// Put in `value` what it is now, on its way through `steps`: each a part of
    /// the whole, how the way to it goes and what it is there. `over_ms` is how
    /// long all of them take once, and `laid` is as for [`go`](Self::go).
    pub fn steps(
        &mut self,
        id: usize,
        laid: bool,
        over_ms: u32,
        plays: &Plays<'_>,
        steps: &[(f32, u32, Start<'_>)],
        value: Moving<'_>,
    ) {
        self.motions.laid(laid);
        self.motions.steps(id, over_ms, plays, steps, value);
    }

    /// Start a container; its children follow until [`close`](Self::close).
    pub fn open(&mut self, style: &Style) {
        let none = Words::default();
        let id = self.push(style, Kind::Container, none, none);
        self.open.push(id);
    }

    /// Draw a path relative to the next canvas's top left.
    pub fn drawing(
        &mut self,
        paint: super::CanvasPaint,
        commands: impl IntoIterator<Item = super::PathCommand>,
    ) {
        let start = self.tree.commands.len();
        self.tree.commands.extend(commands);
        let i = self.tree.paths.len();
        self.tree
            .paths
            .push(CanvasItem::Path(start..self.tree.commands.len(), paint));
        let paths = &mut self.extra().paths;
        if paths.start == paths.end {
            paths.start = i;
        }
        paths.end = i + 1;
    }

    /// Attach a clip path mask to the next container.
    pub fn clip_mask(
        &mut self,
        commands: impl IntoIterator<Item = super::PathCommand>,
        even_odd: bool,
    ) {
        let start = self.tree.commands.len();
        self.tree.commands.extend(commands);
        let end = self.tree.commands.len();
        self.extra().clip_mask = Some((start, end, even_odd));
    }

    /// Draw text relative to the next canvas's top left.
    pub fn canvas_text(&mut self, text: Arguments<'_>, style: super::CanvasText) {
        let words = self.tree.say(text);
        let i = self.tree.paths.len();
        self.tree.paths.push(CanvasItem::Text(words, style));
        let paths = &mut self.extra().paths;
        if paths.start == paths.end {
            paths.start = i;
        }
        paths.end = i + 1;
    }

    /// Start a grid. Store templates in the same frame buffer as text.
    pub fn open_grid(&mut self, style: &Style, columns: &str, rows: &str) {
        let cols = self.tree.say(format_args!("{columns}"));
        let rows = self.tree.say(format_args!("{rows}"));
        let grid = Style {
            flow: Flow::Grid,
            ..*style
        };
        let id = self.push(&grid, Kind::Container, cols, rows);
        self.open.push(id);
    }

    /// End the innermost open container.
    pub fn close(&mut self) {
        if let Some(id) = self.open.pop() {
            if let Some((_, height)) = self.cut.pop_if(|(at, _)| *at == id) {
                self.gap(height);
            }
            self.tree.items[id].end = self.tree.items.len();
        }
    }

    fn gap(&mut self, height: f32) {
        let style = Style {
            height: Some(height),
            ..Style::default()
        };
        self.control(&style, Kind::Gap);
    }

    /// Say that the rows of the container that is open come next, all of them
    /// `row` tall, and put in `shown` which of those it has are to come: the ones
    /// in view. `room` is how tall the view is, when it says so. Without a `row`
    /// all of them come.
    pub fn rows(&mut self, row: Option<f32>, room: Option<f32>, shown: &mut Range<usize>) {
        let [.., view, list] = self.open.as_slice() else {
            return;
        };
        let (list, extra) = (*list, self.tree.items[*view].extra);
        let placed = extra.and_then(|extra| self.tree.extras[extra].scroll.as_ref());
        let (Some(placed), Some(row)) = (placed, row) else {
            return;
        };
        let room = room.unwrap_or(self.tall);
        let Some(rows) = rows_in_view(placed.at[1], room, row, shown.len()) else {
            return;
        };
        // The rows are placed by how tall they are, and a gap would put them
        // somewhere else.
        self.tree.items[list].style.gap = 0.0;
        #[allow(clippy::cast_precision_loss)]
        let tall = |rows: usize| rows as f32 * row;
        self.cut.push((list, tall(shown.len() - rows.end)));
        self.gap(tall(rows.start));
        *shown = rows;
    }

    /// Place the paths supplied since the previous element in a drawing surface.
    pub fn canvas(&mut self, style: &Style) {
        self.control(style, Kind::Canvas);
    }

    /// Draw a monochrome icon. Each slot identifies one immutable RGBA field
    /// for the lifetime of this view. An empty field reserves a placeholder.
    pub fn vector(&mut self, slot: u32, field: &'static [u8], style: &Style) {
        let index = self.tree.vectors.len();
        self.tree.vectors.push((slot, field));
        self.control(style, Kind::Vector(index));
    }

    /// Add a flexible gap.
    pub fn spacer(&mut self, style: &Style) {
        self.control(style, Kind::Spacer);
    }

    /// Add a noninteractive label.
    pub fn text(&mut self, label: Arguments<'_>, style: &Style) {
        let label = self.tree.say(label);
        self.push(style, Kind::Text, label, Words::default());
    }

    /// Add a focusable button: a box with its label inside, set as the
    /// button's text is.
    pub fn button(&mut self, label: Arguments<'_>, enabled: bool, action: usize, style: &Style) {
        let label = self.tree.say(label);
        if self.next.is_none() {
            let area = Area {
                id: Some(action),
                enabled,
                ..Area::default()
            };
            self.area(&area, [(Event::Tap, action)]);
        }
        let kind = Kind::Button { action, enabled };
        let id = self.push(style, kind, label, Words::default());
        let inside = Style {
            text: style.text,
            ..Style::default()
        };
        self.push(&inside, Kind::Text, label, Words::default());
        self.tree.items[id].end = self.tree.items.len();
    }

    /// Add a single-line editable text field.
    pub fn text_field(
        &mut self,
        value: &str,
        placeholder: Arguments<'_>,
        enabled: bool,
        control: usize,
        style: &Style,
    ) {
        self.text_field_lines(value, placeholder, [1, 1], enabled, control, style);
    }

    /// Add a single- or multi-line editable text field.
    pub fn text_field_lines(
        &mut self,
        value: &str,
        placeholder: Arguments<'_>,
        lines: [u16; 2],
        enabled: bool,
        control: usize,
        style: &Style,
    ) {
        let value = self.tree.say(format_args!("{value}"));
        let hint = self.tree.say(placeholder);
        self.push(
            style,
            Kind::TextField {
                control,
                lines,
                interactive: true,
                enabled,
            },
            value,
            hint,
        );
    }

    /// Draw a text field without binding, focus or input actions.
    pub fn text_field_sample(
        &mut self,
        placeholder: Arguments<'_>,
        enabled: bool,
        control: usize,
        style: &Style,
    ) {
        self.text_field_sample_lines(placeholder, [1, 1], enabled, control, style);
    }

    /// Draw a single- or multi-line text field without binding, focus or input actions.
    pub fn text_field_sample_lines(
        &mut self,
        placeholder: Arguments<'_>,
        lines: [u16; 2],
        enabled: bool,
        control: usize,
        style: &Style,
    ) {
        let value = self.tree.say(format_args!(""));
        let hint = self.tree.say(placeholder);
        self.push(
            style,
            Kind::TextField {
                control,
                lines,
                interactive: false,
                enabled,
            },
            value,
            hint,
        );
    }

    /// Add a binary toggle switch.
    pub fn toggle(&mut self, checked: bool, enabled: bool, control: usize, style: &Style) {
        let kind = Kind::Toggle {
            control,
            checked,
            enabled,
        };
        self.control(style, kind);
    }

    /// Add a checkbox.
    pub fn checkbox(
        &mut self,
        checked: bool,
        indeterminate: bool,
        enabled: bool,
        control: usize,
        style: &Style,
    ) {
        let kind = Kind::Checkbox {
            control,
            checked: Some(checked),
            indeterminate,
            enabled,
        };
        self.control(style, kind);
    }

    /// Add a radio button. The ones with the same `group` are one group, of which
    /// an arrow picks another.
    pub fn radio(
        &mut self,
        picked: bool,
        group: usize,
        enabled: bool,
        control: usize,
        style: &Style,
    ) {
        let kind = Kind::Radio {
            control,
            group,
            picked,
            enabled,
        };
        self.control(style, kind);
    }

    /// Draw a checkbox without binding, focus or input actions.
    pub fn checkbox_sample(
        &mut self,
        indeterminate: bool,
        enabled: bool,
        control: usize,
        style: &Style,
    ) {
        let kind = Kind::Checkbox {
            control,
            checked: None,
            indeterminate,
            enabled,
        };
        self.control(style, kind);
    }

    /// Add a numeric slider.
    #[allow(clippy::too_many_arguments)]
    pub fn slider(
        &mut self,
        value: f64,
        min: f64,
        max: f64,
        step: Option<f64>,
        enabled: bool,
        control: usize,
        style: &Style,
    ) {
        let kind = Kind::Slider {
            control,
            value,
            min,
            max,
            step,
            enabled,
        };
        self.control(style, kind);
    }
}

/// The last tree drawn, and what places it.
#[derive(Default)]
pub(super) struct Scene {
    pub tree: Tree,
    pub meshes: super::canvas::Meshes,
    pub measurer: Option<TextMeasurer>,
    pub motions: Motions,
    pub offsets: Offsets,
    pub turns: Turns,
    pub glows: Glows,
    pub ripples: super::paint::Ripples,
    pub cursors: super::cursor::Cursors,
    atlas: LayoutAtlas,
    /// The window the atlas was last computed for.
    size: Option<(f32, f32)>,
    /// The node of each item, in the same order.
    nodes: Vec<Option<AtlasNodeId>>,
    // Kept for the room they have.
    open: Vec<usize>,
    pending: Vec<AtlasNodeId>,
    marks: Vec<(usize, usize)>,
    layers: Vec<(usize, AtlasNodeId)>,
}

impl Scene {
    pub fn with_fonts(fonts: super::FontTable) -> Self {
        let mut scene = Self::default();
        if !fonts.faces().is_empty() {
            let measurer = scene.measurer.get_or_insert_with(TextMeasurer::new);
            for font in fonts.faces() {
                measurer.register_family(&font.bytes);
            }
            scene.tree.fonts = std::sync::Arc::new(fonts);
        }
        scene
    }
    /// Visits the view with `draw` and places what it drew in a window of
    /// `size`.
    pub fn update(&mut self, size: (f32, f32), draw: impl FnOnce(&mut Column<'_>)) {
        self.meshes.trim(self.tree.paths.len());
        self.tree.clear();
        self.open.clear();
        self.offsets.begin();
        let mut column = Column {
            tree: &mut self.tree,
            open: &mut self.open,
            motions: &mut self.motions,
            offsets: &mut self.offsets,
            turns: &mut self.turns,
            cut: Vec::new(),
            tall: size.1,
            next: None,
            extra: None,
            inside: 0,
        };
        draw(&mut column);
        while !column.open.is_empty() {
            column.close();
        }
        self.motions.end();
        self.offsets.end();
        // A scene that cannot be laid out is drawn where it was: nowhere.
        if self.place(size).is_err() {
            self.atlas.clear();
            self.size = None;
        }
    }

    fn place(&mut self, size: (f32, f32)) -> Result<(), AtlasError> {
        let viewport = Viewport::new(size.0, size.1);
        // Only what differs from the last tree is laid out again, unless it
        // has another shape.
        let mut kept = self.size == Some(size) && self.atlas.node_count() > 0;
        if kept {
            self.atlas.begin_retained_build();
            let built = self.build(size);
            kept = self.atlas.end_retained_build() && built.is_ok();
        }
        if !kept {
            self.atlas.clear();
            self.build(size)?;
        }
        self.size = Some(size);
        let measurer = self.measurer.get_or_insert_with(TextMeasurer::new);
        if kept {
            self.atlas.recompute_dirty_with_text(viewport, measurer)?;
        } else if self.atlas.root().is_some() {
            self.atlas.compute_with_text(viewport, measurer)?;
        }
        for (item, node) in self.tree.items.iter_mut().zip(&self.nodes) {
            if let Some(node) = node
                && let Some(rect) = self.atlas.resolved_rect(*node)?
            {
                item.rect = [rect.x, rect.y, rect.width, rect.height];
                let extra = item.extra.map(|extra| &mut self.tree.extras[extra]);
                if let Some(placed) = extra.and_then(|extra| extra.scroll.as_mut())
                    && let Some((width, height)) = self.atlas.content_size(*node)?
                {
                    placed.content = [width, height];
                    placed.fit([rect.width, rect.height], &mut self.offsets);
                }
            }
        }
        Ok(())
    }

    /// Where the element at `at` is in the one it is inside of.
    pub fn offset(&self, at: usize) -> Option<(f32, f32)> {
        let node = self.nodes.get(at).copied().flatten()?;
        self.atlas.local_offset(node).ok().flatten()
    }

    fn build(&mut self, size: (f32, f32)) -> Result<(), AtlasError> {
        self.nodes.clear();
        self.nodes.resize(self.tree.items.len(), None);
        self.pending.clear();
        self.marks.clear();
        self.layers.clear();
        Build {
            tree: &self.tree,
            measurer: self.measurer.get_or_insert_with(TextMeasurer::new),
            atlas: &mut self.atlas,
            nodes: &mut self.nodes,
            pending: &mut self.pending,
            marks: &mut self.marks,
            layers: &mut self.layers,
        }
        .run(size)
    }
}

/// A tree on its way into the atlas, children first, as it wants them.
struct Build<'a> {
    tree: &'a Tree,
    measurer: &'a mut TextMeasurer,
    atlas: &'a mut LayoutAtlas,
    nodes: &'a mut Vec<Option<AtlasNodeId>>,
    /// The nodes that have no parent yet.
    pending: &'a mut Vec<AtlasNodeId>,
    /// The containers that are open, with how many were pending before each.
    marks: &'a mut Vec<(usize, usize)>,
    /// The layers over the window, with the place of each in the tree.
    layers: &'a mut Vec<(usize, AtlasNodeId)>,
}

impl Build<'_> {
    fn run(mut self, (width, height): (f32, f32)) -> Result<(), AtlasError> {
        for (at, item) in self.tree.items.iter().enumerate() {
            self.close(at)?;
            if matches!(item.kind, Kind::Container | Kind::Button { .. }) {
                self.marks.push((at, self.pending.len()));
                continue;
            }
            let node = leaf(self.atlas, self.measurer, item, self.tree)?;
            // A text sits where its stack puts it, whatever it says.
            let stacked = self.stacked() && item.kind != Kind::Text;
            self.add(at, node, node, stacked)?;
        }
        self.close(self.tree.items.len())?;
        let window =
            || ContainerStyle::new(Some(width), Some(height)).with_direction(FlexDir::Column);
        let mut root = None;
        if !self.pending.is_empty() {
            root = Some(self.atlas.add_container(window(), self.pending)?);
        }
        if !self.layers.is_empty() {
            // Over the page, each over the ones written before it.
            self.layers.sort_unstable_by_key(|&(at, _)| at);
            self.pending.clear();
            self.pending.extend(root);
            self.pending
                .extend(self.layers.iter().map(|&(_, node)| node));
            root = Some(self.atlas.add_container(window(), self.pending)?);
        }
        root.map_or(Ok(()), |root| self.atlas.set_root(root))
    }

    /// The layer the item at `open` is, as big as the window, with what is in it
    /// from `first` on where it says.
    fn layer(&mut self, open: usize, first: usize) -> Result<(), AtlasError> {
        for (i, child) in (first..self.pending.len()).zip(self.tree.flow(open)) {
            let anchor = self.tree.extra(child).and_then(|extra| extra.anchor);
            let around = overlay::around(anchor);
            self.pending[i] = self.atlas.add_container(around, &[self.pending[i]])?;
        }
        let over = ContainerStyle::default().with_absolute(true);
        let node = self.atlas.add_container(over, &self.pending[first..])?;
        self.pending.truncate(first);
        self.nodes[open] = Some(node);
        self.layers.push((open, node));
        Ok(())
    }

    /// Makes the containers that end at `at`.
    fn close(&mut self, at: usize) -> Result<(), AtlasError> {
        while let Some(&(open, first)) = self.marks.last()
            && self.tree.items[open].end <= at
        {
            self.marks.pop();
            if self.tree.is_layer(open) {
                self.layer(open, first)?;
                continue;
            }
            let style = &self.tree.items[open].style;
            let (mut base, inside) = (style.container(), &self.pending[first..]);
            if style.is_strip() {
                (base.width, base.grow, base.basis) = (Some(0.0), 1.0, None);
            }
            let extra = self.tree.items[open].extra.map(|at| &self.tree.extras[at]);
            base.absolute = extra.is_some_and(|extra| extra.screen == Some(false));
            let node = match style.flow {
                Flow::Grid => {
                    use byard_core::atlas::{GridTrack, layout::parse_grid_template};
                    let item = &self.tree.items[open];
                    let cols = parse_grid_template(self.tree.text(item.label));
                    let rows = parse_grid_template(self.tree.text(item.placeholder));
                    let grid = self.atlas.add_grid_container(
                        base,
                        cols.as_deref().unwrap_or(&[GridTrack::Auto]),
                        rows.as_deref().unwrap_or_default(),
                        style.col_gap.unwrap_or(style.gap),
                        style.row_gap.unwrap_or(style.gap),
                        inside,
                    )?;
                    for (child, &node) in self.tree.flow(open).zip(inside) {
                        self.atlas
                            .place_grid_child(node, self.tree.items[child].style.grid_item)?;
                    }
                    grid
                }
                Flow::Stack(place) => self.atlas.add_stack_container(base, place, inside)?,
                Flow::Row | Flow::Column => self.atlas.add_container(base, inside)?,
            };
            self.pending.truncate(first);
            let outer = if style.is_strip() {
                let around = ContainerStyle::new(None, None)
                    .with_min_size(Some(200.0), None)
                    .with_direction(FlexDir::Row)
                    .with_grow(style.container().grow)
                    .with_basis(style.container().basis);
                self.atlas.add_container(around, &[node])?
            } else {
                node
            };
            let stacked = self.stacked();
            self.add(open, node, outer, stacked)?;
        }
        Ok(())
    }

    /// Whether what comes next is put over what came before.
    fn stacked(&self) -> bool {
        let inside = self.marks.last().map(|&(at, _)| &self.tree.items[at]);
        inside.is_some_and(|item| matches!(item.style.flow, Flow::Stack(_)))
    }

    /// Whether the item keeps the height it has where it does not fit, as it is
    /// scrolled to: one that says how tall it is, or that is no more than that.
    fn is_whole(&self, item: &Item) -> bool {
        let inside = self.marks.last().map(|&(at, _)| &self.tree.items[at]);
        let style = &item.style;
        inside.is_some_and(|around| around.style.scrolls[1])
            && match item.kind {
                Kind::Container | Kind::Button { .. } => {
                    style.height.is_some() || style.basis.is_some()
                }
                Kind::Text if style.text.wrap => style.height.is_some() || style.basis.is_some(),
                _ => true,
            }
    }

    /// Takes `node` for the item `at`, in `outer` if that is not the same, with
    /// what the item says of itself laid over that.
    fn add(
        &mut self,
        at: usize,
        node: AtlasNodeId,
        outer: AtlasNodeId,
        stacked: bool,
    ) -> Result<(), AtlasError> {
        let of = &self.tree.items[at];
        let mut item = of.style.item(stacked);
        if self.is_whole(of) {
            item.shrink = item.shrink.or(Some(0.0));
        }
        if !item.is_default() || self.atlas.has_flex_items() {
            self.atlas.set_flex_item(outer, item)?;
        }
        self.nodes[at] = Some(node);
        self.pending.push(outer);
        Ok(())
    }
}

/// The node of an item with nothing inside it.
fn leaf(
    atlas: &mut LayoutAtlas,
    measurer: &mut TextMeasurer,
    item: &Item,
    tree: &Tree,
) -> Result<AtlasNodeId, AtlasError> {
    let style = &item.style;
    let sized = |w: f32, h: f32| LeafSize::new(style.width.unwrap_or(w), style.height.unwrap_or(h));
    let spans = style.width.is_none() && style.align_self == Some(Align::Stretch);
    match item.kind {
        Kind::Vector(_) => atlas.add_leaf(LeafSize::new(style.text.size, style.text.size)),
        Kind::Canvas | Kind::Gap => atlas.add_leaf(sized(0.0, 0.0)),
        Kind::Spacer => atlas.add_flex_leaf(style.grow, style.basis.unwrap_or(0.0)),
        Kind::Toggle { .. } => atlas.add_leaf(sized(50.0, 30.0)),
        Kind::Checkbox { .. } => atlas.add_leaf(sized(18.0, 18.0)),
        Kind::Radio { .. } => atlas.add_leaf(sized(20.0, 20.0)),
        Kind::Slider { .. } if spans && style.grow <= 0.0 => {
            atlas.add_stretched_leaf(sized(200.0, 24.0))
        }
        Kind::Slider { .. } => atlas.add_growing_leaf(sized(200.0, 24.0), style.grow),
        // One that grows and says no width has none of its own, so it cannot
        // squeeze what is beside it.
        Kind::TextField { lines, .. } => {
            let [min_l, max_l] = lines;
            let multi = min_l > 1 || max_l != 1;
            let mut face = style.text.face();
            face.spacing.line = byard_core::text::TypeSpacing::default().line;
            let line_h = style.text.size * face.spacing.line;
            let [pad_top, _, pad_bottom, _] = style.padding;
            if multi && style.height.is_none() && min_l != max_l {
                let fill = style.width.is_none() && (style.grow > 0.0 || spans);
                let w = style.width.unwrap_or(200.0);
                let boxed = TextBox {
                    height: None,
                    grow: style.grow,
                    basis: (fill && style.grow > 0.0).then_some(0.0),
                    padding: spacing(style.padding),
                    margin: spacing(style.margin),
                    min_height: Some(f32::from(min_l) * line_h + pad_top + pad_bottom),
                    max_height: (max_l != 0)
                        .then_some(f32::from(max_l) * line_h + pad_top + pad_bottom),
                };
                atlas.add_text_leaf_boxed(
                    byard_core::atlas::TextLeaf {
                        content: tree.text(item.label).to_owned(),
                        font_size: style.text.size,
                        weight: face.weight,
                        spacing: face.spacing,
                        axes: face.axes.to_keep(),
                        family: tree.family(&style.text).map(std::sync::Arc::clone),
                        width: (!fill).then_some(w),
                        fallback: (w, line_h + pad_top + pad_bottom),
                        max_lines: None,
                    },
                    boxed,
                )
            } else {
                let h = style.height.unwrap_or_else(|| {
                    if multi {
                        f32::from(min_l) * line_h + pad_top + pad_bottom
                    } else {
                        36.0
                    }
                });
                if style.width.is_none() && style.grow > 0.0 {
                    atlas.add_fill_leaf(h, style.grow)
                } else if spans {
                    atlas.add_stretched_leaf(sized(200.0, h))
                } else {
                    atlas.add_growing_leaf(sized(200.0, h), style.grow)
                }
            }
        }
        Kind::Text | Kind::Container | Kind::Button { .. } => text_leaf(
            atlas,
            measurer,
            style,
            tree.text(item.label),
            tree.family(&style.text),
        ),
    }
}

fn text_leaf(
    atlas: &mut LayoutAtlas,
    measurer: &mut TextMeasurer,
    style: &Style,
    label: &str,
    family: Option<&std::sync::Arc<str>>,
) -> Result<AtlasNodeId, AtlasError> {
    let text = &style.text;
    let face = text.face();
    let boxed = TextBox {
        height: style.height,
        grow: style.grow,
        basis: style.basis,
        padding: spacing(style.padding),
        margin: spacing(style.margin),
        min_height: None,
        max_height: None,
    };
    let (w, h) = if text.wrap && style.width.is_none() {
        measurer.measure_intrinsic(label, text.size, face, family.map(AsRef::as_ref))
    } else {
        measurer.measure(label, text.size, face, family.map(AsRef::as_ref))
    };
    let [top, right, bottom, left] = style.padding;
    let natural = (w + left + right, h + top + bottom);
    if !text.wrap {
        let size = LeafSize::new(
            style.width.unwrap_or(natural.0),
            style.height.unwrap_or(natural.1),
        );
        return if boxed == TextBox::default() {
            atlas.add_leaf(size)
        } else {
            atlas.add_fixed_text_leaf(size, boxed)
        };
    }
    let leaf = TextLeaf {
        content: Cow::Borrowed(label),
        font_size: text.size,
        weight: face.weight,
        spacing: face.spacing,
        axes: face.axes.to_keep(),
        family: family.map(std::sync::Arc::clone),
        width: style.width,
        fallback: natural,
        max_lines: (text.max_lines > 0).then_some(u32::from(text.max_lines)),
    };
    atlas.add_text_leaf_cow(leaf, boxed)
}

#[cfg(test)]
mod grid_tests {
    use super::*;
    use byard_core::atlas::GridItemPlacement;

    #[test]
    fn retained_grid_returns_a_child_to_auto_placement() {
        let mut scene = Scene::default();
        for (col, x) in [(Some(2), 110.0), (None, 0.0), (Some(2), 110.0)] {
            scene.update((210.0, 40.0), |column| {
                column.open_grid(
                    &Style {
                        width: Some(210.0),
                        height: Some(40.0),
                        col_gap: Some(10.0),
                        ..Style::default()
                    },
                    "repeat(2, 1fr)",
                    "auto",
                );
                column.open(&Style {
                    grid_item: GridItemPlacement::from_byld(col, None, None, None),
                    ..Style::default()
                });
                column.close();
                column.close();
            });
            let rect = scene.tree.items[1].rect;
            assert!((rect[0] - x).abs() < 0.01, "{rect:?}");
            assert!((rect[2] - 100.0).abs() < 0.01, "{rect:?}");
        }
    }
}
