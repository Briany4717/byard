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
use byard_core::controls::scroll::{RowMetrics, RowWindow};
use byard_core::frame::{MotionCurve, Shadow, Viewport};
use byard_core::light::{Glow, Glows};
use byard_core::text::TextMeasurer;
use rustc_hash::FxHashMap;

use super::area::{Area, Event, Kept};
use super::effects::{Effects, Motions, Moving, Plays, Start};
use super::layers::Overlay;
use super::screens::{Turned, Turning, Turns};
use super::scroll::{DEFAULT_COLLAPSE_MIN, Offsets, Placed, Scroll};
use super::style::{Flow, Style, spacing};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    /// The place of the rows of a list that are not there.
    Gap,
    Container,
    Canvas,
    Vector(usize),
    Image,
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

/// Which side of an anchor element an overlay child sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorEdge {
    /// Above the anchor.
    Above,
    /// Below the anchor.
    Below,
    /// Before (to the left of) the anchor.
    Before,
    /// After (to the right of) the anchor.
    After,
}

/// How an anchored overlay child lines up along the anchor's cross axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorAlign {
    /// Near edge alignment.
    Start,
    /// Center alignment.
    Center,
    /// Far edge alignment.
    End,
}

/// Placement of an overlay child relative to a named anchor element.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnchorTo {
    /// Anchor identity declared by `as <name>`.
    pub to: usize,
    /// Side of the anchor to place on.
    pub edge: AnchorEdge,
    /// Cross-axis alignment relative to the anchor.
    pub align: AnchorAlign,
    /// Gap in logical pixels between the anchor and overlay child.
    pub gap: f32,
    /// Whether to flip to the opposite edge when overflowing the viewport.
    pub flip: bool,
    /// Optional anchor id whose width this child matches.
    pub match_width: Option<usize>,
    /// Optional action id run on light dismiss (outside click or Escape).
    pub dismiss: Option<usize>,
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
    /// The anchor identity this element declares with `as <name>`.
    pub anchor_name: Option<usize>,
    /// Anchor-driven placement of this element inside an overlay layer.
    pub anchor_to: Option<AnchorTo>,
    pub anchor_point: Option<[f32; 2]>,
    pub native: Option<usize>,
    pub platform: Option<Box<super::platform::Leaf>>,
    /// Translation of a floating child from its layout position.
    pub anchor_shift: [f32; 2],
}

/// One item painted inside a canvas in written order.
pub(super) enum CanvasItem {
    Path(Range<usize>, super::CanvasPaint),
    Text(Words, super::CanvasText),
    Vector(usize, [f32; 4], f32),
}

/// The elements of one visit, each container before what is in it.
#[derive(Default)]
pub(super) struct Tree {
    pub fonts: std::sync::Arc<super::FontTable>,
    pub vectors: Vec<(u32, &'static [u8])>,
    pub items: Vec<Item>,
    pub areas: Vec<Kept>,
    pub has_drag_regions: bool,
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
    /// Inherited layout direction from the active translation table.
    pub default_dir: byard_core::i18n::LayoutDirection,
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
        self.has_drag_regions = false;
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

struct Cut {
    list: usize,
    // First sibling after the last completed group.
    next: usize,
    // Number of `rows` groups already emitted inside this list.
    groups: usize,
    // Cumulative height of headers and prior groups before `next`.
    prior_height: f32,
    // Total height of the group currently being emitted.
    group_height: f32,
    trailing: Option<f32>,
}

struct MeasuredGroup {
    scroll_id: usize,
    group_idx: usize,
    scroll_at: usize,
    first_header_item: usize,
    header_end: usize,
    used_headers: f32,
    first_row_item: usize,
    start: usize,
    end: usize,
    local_offset: f32,
    offset_y: f32,
}

/// Collects the node events of one visit into a tree.
pub struct Column<'a> {
    native: &'a mut super::native::Views,
    tree: &'a mut Tree,
    /// The containers that are open, the innermost last.
    open: &'a mut Vec<usize>,
    /// The lists whose last rows are not there, and the place those take.
    cut: &'a mut Vec<Cut>,
    row_metrics: &'a mut FxHashMap<(usize, usize), (RowMetrics, u64)>,
    header_heights: &'a mut FxHashMap<(usize, usize), (f32, u64)>,
    row_groups: &'a mut Vec<MeasuredGroup>,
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

    /// Current collapse fraction (`0.0..=1.0`) for the collapsing header `id`,
    /// computed from the previous layout pass.
    pub fn scroll_fraction(&mut self, id: usize) -> f32 {
        self.offsets.fraction(id)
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

    /// Tag the element that comes next with its anchor identity (`as <name>`).
    pub fn anchor_name(&mut self, id: usize) {
        self.extra().anchor_name = Some(id);
    }

    /// Place the overlay child that comes next relative to an anchor element.
    pub fn anchor_to(&mut self, spec: AnchorTo) {
        self.extra().anchor_to = Some(spec);
    }

    /// Place the next anchored overlay child at a surface-local pointer position.
    pub fn anchor_point(&mut self, x: f32, y: f32) {
        self.extra().anchor_point = Some([x, y]);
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

    /// Draw a baked MSDF vector path filling the next canvas.
    pub fn canvas_vector(&mut self, slot: u32, field: &'static [u8], fill: [f32; 4], opacity: f32) {
        let index = self.tree.vectors.len();
        self.tree.vectors.push((slot, field));
        let i = self.tree.paths.len();
        self.tree
            .paths
            .push(CanvasItem::Vector(index, fill, opacity));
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
        self.end_rows();
        if let Some(id) = self.open.pop() {
            self.cut.pop_if(|cut| cut.list == id);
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
        let (scroll_at, list, extra) = (*view, *list, self.tree.items[*view].extra);
        let placed = extra.and_then(|extra| self.tree.extras[extra].scroll.as_ref());
        let (Some(placed), Some(row)) = (placed, row) else {
            return;
        };
        let room = room.unwrap_or(self.tall);
        let (prior_groups, prior_height, header_start) = self
            .cut
            .last()
            .filter(|cut| cut.list == list)
            .map_or((0, 0.0, list + 1), |cut| {
                (cut.groups, cut.prior_height, cut.next)
            });
        let header_end = self.tree.items.len();
        let (scroll_id, offset_y) = (placed.scroll.id, placed.at[1]);
        let group_idx = prior_groups;
        let visit = self.offsets.visit();
        // Count preceding siblings (headers or footers between groups), using
        // previously measured layout heights when available so auto-sized
        // headers are not miscounted as a single row.
        let headers = if header_end > header_start {
            if let Some(entry) = self.header_heights.get_mut(&(scroll_id, group_idx)) {
                entry.1 = visit;
                entry.0
            } else {
                let mut sum = 0.0_f32;
                let mut idx = header_start;
                while idx < header_end {
                    let Some(item) = self.tree.items.get(idx) else {
                        break;
                    };
                    sum += item.style.height.unwrap_or(row)
                        + item.style.margin[0]
                        + item.style.margin[2];
                    idx = item.end.max(idx + 1);
                }
                sum
            }
        } else {
            0.0
        };
        let group_start_y = prior_height + headers;
        let count = shown.len();
        let entry = self
            .row_metrics
            .entry((scroll_id, group_idx))
            .or_insert_with(|| (RowMetrics::new(row, count), visit));
        entry.1 = visit;
        entry.0.sync(row, count);
        let local_offset = offset_y - group_start_y;
        let total = entry.0.total_height();
        let win = if count == 0 {
            RowWindow {
                range: 0..0,
                top_spacer: 0.0,
                bottom_spacer: 0.0,
            }
        } else if local_offset + room <= 0.0 {
            RowWindow {
                range: 0..0,
                top_spacer: 0.0,
                bottom_spacer: total,
            }
        } else if prior_groups > 0 && local_offset >= total {
            RowWindow {
                range: count..count,
                top_spacer: total,
                bottom_spacer: 0.0,
            }
        } else {
            let Some(win) = entry.0.window(local_offset, room) else {
                return;
            };
            win
        };
        // The rows are placed by how tall they are, and a gap would put them
        // somewhere else.
        self.tree.items[list].style.gap = 0.0;
        self.cut.pop_if(|cut| cut.list == list);
        self.cut.push(Cut {
            list,
            next: header_end,
            groups: group_idx + 1,
            prior_height: group_start_y,
            group_height: total,
            trailing: Some(win.bottom_spacer),
        });
        self.gap(win.top_spacer);
        let first_row_item = self.tree.items.len();
        self.row_groups.push(MeasuredGroup {
            scroll_id,
            group_idx,
            scroll_at,
            first_header_item: header_start,
            header_end,
            used_headers: headers,
            first_row_item,
            start: win.range.start,
            end: win.range.end,
            local_offset,
            offset_y,
        });
        *shown = win.range;
    }

    /// Finish a group before any footer or following group is drawn.
    pub fn end_rows(&mut self) {
        if let Some(cut) = self.cut.last_mut()
            && self.open.last() == Some(&cut.list)
            && let Some(height) = cut.trailing.take()
        {
            cut.prior_height += cut.group_height;
            cut.group_height = 0.0;
            cut.next = self.tree.items.len() + 1;
            self.gap(height);
        }
    }

    /// Place the paths supplied since the previous element in a drawing surface.
    pub fn canvas(&mut self, style: &Style) {
        self.control(style, Kind::Canvas);
    }

    /// Measure and place a registered Rust view.
    pub fn native_view(
        &mut self,
        key: usize,
        name: &str,
        anchor: Option<&str>,
        values: Vec<(String, byard_core::bridge::HostValue)>,
        style: &Style,
    ) {
        let style = self.native.measure(key, name, anchor, values, *style);
        self.native_leaf(key, &style);
    }

    /// Place a code editor backed by the app's shared documents.
    #[cfg(feature = "code-editor")]
    pub fn code_editor(&mut self, key: usize, editor: super::CodeEditor, style: &Style) {
        self.native
            .editors
            .mount(key, editor, &self.native.shared, self.native.hub.as_ref());
        self.native_leaf(key, style);
    }

    fn native_leaf(&mut self, key: usize, style: &Style) {
        if self.native.focusable(key) {
            if let Some(area) = self.next {
                self.tree.areas[area].id.get_or_insert(key);
            } else {
                self.area(
                    &Area {
                        id: Some(key),
                        ..Area::default()
                    },
                    [],
                );
            }
        }
        self.extra().native = Some(key);
        self.control(style, Kind::Canvas);
    }
    /// Place a platform leaf at this position in the view tree.
    pub fn platform_view(
        &mut self,
        key: usize,
        name: &str,
        anchor: Option<&str>,
        values: Vec<(String, byard_core::bridge::HostValue)>,
        style: &Style,
    ) {
        self.platform_view_with_events(key, name, anchor, values, Vec::new(), style);
    }
    /// Place a platform view with instance-local event actions.
    pub fn platform_view_with_events(
        &mut self,
        key: usize,
        name: &str,
        anchor: Option<&str>,
        values: Vec<(String, byard_core::bridge::HostValue)>,
        events: Vec<(String, usize)>,
        style: &Style,
    ) {
        self.extra().platform = Some(Box::new(super::platform::Leaf {
            events,
            key,
            name: name.to_owned(),
            anchor: anchor.map(str::to_owned),
            values,
        }));
        self.control(style, Kind::Canvas);
    }

    /// Draw a monochrome icon. Each slot identifies one immutable RGBA field
    /// for the lifetime of this view. An empty field reserves a placeholder.
    pub fn vector(&mut self, slot: u32, field: &'static [u8], style: &Style) {
        let index = self.tree.vectors.len();
        self.tree.vectors.push((slot, field));
        self.control(style, Kind::Vector(index));
    }

    /// Draw a raster image or icon handle.
    pub fn image(&mut self, src: Arguments<'_>, style: &Style) {
        let src = self.tree.say(src);
        self.push(style, Kind::Image, src, Words::default());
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
    pub native: super::native::Views,
    pub tree: Tree,
    pub meshes: super::canvas::Meshes,
    pub measurer: Option<TextMeasurer>,
    pub motions: Motions,
    pub offsets: Offsets,
    pub turns: Turns,
    pub glows: Glows,
    pub ripples: super::paint::Ripples,
    pub cursors: super::cursor::Cursors,
    row_metrics: FxHashMap<(usize, usize), (RowMetrics, u64)>,
    header_heights: FxHashMap<(usize, usize), (f32, u64)>,
    row_groups: Vec<MeasuredGroup>,
    row_heights: Vec<f32>,
    cut: Vec<Cut>,
    anchors: Vec<(usize, [f32; 4])>,
    pub row_metrics_changed: bool,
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
    /// `size`, measuring windowed rows after layout.
    #[cfg(test)]
    pub fn update(&mut self, size: (f32, f32), draw: impl FnOnce(&mut Column<'_>)) {
        self.update_measured(size, true, draw);
    }

    /// Visits and lays out the view, optionally skipping row metric updates
    /// during intermediate `visit(None)` refreshes before paint.
    pub fn update_measured(
        &mut self,
        size: (f32, f32),
        measure_rows: bool,
        draw: impl FnOnce(&mut Column<'_>),
    ) {
        self.collect(size.1, draw);
        if self.place(size, measure_rows).is_err() {
            self.atlas.clear();
            self.size = None;
        }
    }

    /// Measure a panel without disturbing the retained atlas used for painting.
    pub(super) fn measure(
        &mut self,
        known: (Option<f32>, Option<f32>),
        draw: impl FnOnce(&mut Column<'_>),
    ) -> Result<(f32, f32), AtlasError> {
        let viewport = Viewport::new(known.0.unwrap_or(100_000.0), known.1.unwrap_or(100_000.0));
        self.collect(known.1.unwrap_or(100_000.0), draw);
        self.build(known)?;
        if let Some(root) = self.atlas.root() {
            self.atlas.compute_with_text(
                viewport,
                self.measurer.get_or_insert_with(TextMeasurer::new),
            )?;
            if let Some(r) = self.atlas.resolved_rect(root)? {
                return Ok((r.width.ceil(), r.height.ceil()));
            }
        }
        Ok((0.0, 0.0))
    }

    fn collect(&mut self, tall: f32, draw: impl FnOnce(&mut Column<'_>)) {
        self.meshes.trim(self.tree.paths.len());
        self.tree.clear();
        self.tree.default_dir = super::words::current_direction();
        self.open.clear();
        self.offsets.begin();
        self.row_groups.clear();
        self.cut.clear();
        self.native.begin();
        let mut column = Column {
            native: &mut self.native,
            tree: &mut self.tree,
            open: &mut self.open,
            motions: &mut self.motions,
            offsets: &mut self.offsets,
            turns: &mut self.turns,
            cut: &mut self.cut,
            row_metrics: &mut self.row_metrics,
            header_heights: &mut self.header_heights,
            row_groups: &mut self.row_groups,
            tall,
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
        let visit = self.offsets.visit();
        if !self.row_metrics.is_empty() {
            self.row_metrics.retain(|_, (_, seen)| *seen == visit);
        }
        if !self.header_heights.is_empty() {
            self.header_heights.retain(|_, (_, seen)| *seen == visit);
        }
    }

    fn place(&mut self, size: (f32, f32), measure_rows: bool) -> Result<(), AtlasError> {
        if measure_rows {
            self.row_metrics_changed = false;
        }
        let viewport = Viewport::new(size.0, size.1);
        // Only what differs from the last tree is laid out again, unless it
        // has another shape.
        let mut kept = self.size == Some(size) && self.atlas.node_count() > 0;
        if kept {
            self.atlas.begin_retained_build();
            let built = self.build((Some(size.0), Some(size.1)));
            kept = self.atlas.end_retained_build() && built.is_ok();
        }
        if !kept {
            self.atlas.clear();
            self.build((Some(size.0), Some(size.1)))?;
        }
        self.size = Some(size);
        let measurer = self.measurer.get_or_insert_with(TextMeasurer::new);
        if kept {
            self.atlas.recompute_dirty_with_text(viewport, measurer)?;
        } else if self.atlas.root().is_some() {
            self.atlas.compute_with_text(viewport, measurer)?;
        }
        let mut has_headers = false;
        for (item, node) in self.tree.items.iter_mut().zip(&self.nodes) {
            if let Some(node) = node
                && let Some(rect) = self.atlas.resolved_rect(*node)?
            {
                item.rect = [rect.x, rect.y, rect.width, rect.height];
                let extra = item.extra.map(|extra| &mut self.tree.extras[extra]);
                if let Some(placed) = extra.and_then(|extra| extra.scroll.as_mut())
                    && let Some((width, height)) = self.atlas.content_size(*node)?
                {
                    has_headers |= placed.scroll.collapse_header;
                    placed.content = [width, height];
                    placed.fit([rect.width, rect.height], &mut self.offsets);
                }
            }
        }
        if measure_rows {
            self.measure_windowed_rows();
        }
        self.apply_anchors(size, viewport)?;
        if has_headers {
            self.update_collapse_fractions();
        }
        Ok(())
    }

    fn measure_windowed_rows(&mut self) {
        use super::scroll::Along;
        if self.row_groups.is_empty() {
            return;
        }
        let visit = self.offsets.visit();
        for group in &self.row_groups {
            if group.header_end > group.first_header_item {
                let mut measured_headers = 0.0_f32;
                let mut idx = group.first_header_item;
                while idx < group.header_end {
                    let Some(item) = self.tree.items.get(idx) else {
                        break;
                    };
                    let outer = self
                        .nodes
                        .get(idx)
                        .copied()
                        .flatten()
                        .and_then(|node| self.atlas.unrounded_outer_height(node))
                        .unwrap_or(item.rect[3] + item.style.margin[0] + item.style.margin[2]);
                    measured_headers += outer;
                    idx = item.end.max(idx + 1);
                }
                if (measured_headers - group.used_headers).abs() > 0.5 {
                    self.header_heights.insert(
                        (group.scroll_id, group.group_idx),
                        (measured_headers, visit),
                    );
                    self.row_metrics_changed = true;
                }
            }
            let count = group.end.saturating_sub(group.start);
            if count == 0 {
                continue;
            }
            self.row_heights.clear();
            let mut idx = group.first_row_item;
            for _ in 0..count {
                let Some(item) = self.tree.items.get(idx) else {
                    break;
                };
                let outer = self
                    .nodes
                    .get(idx)
                    .copied()
                    .flatten()
                    .and_then(|node| self.atlas.unrounded_outer_height(node))
                    .unwrap_or(item.rect[3] + item.style.margin[0] + item.style.margin[2]);
                self.row_heights.push(outer);
                idx = item.end.max(idx + 1);
            }
            let Some((metrics, _)) = self
                .row_metrics
                .get_mut(&(group.scroll_id, group.group_idx))
            else {
                continue;
            };
            let (changed, anchor_shift) =
                metrics.record_batch(group.start, group.local_offset, &self.row_heights);
            if !changed {
                continue;
            }
            self.row_metrics_changed = true;
            if anchor_shift.abs() > 0.5
                && let Some(placed) = self
                    .tree
                    .extra(group.scroll_at)
                    .and_then(|extra| extra.scroll.as_ref())
            {
                let target = (group.offset_y + anchor_shift).max(0.0);
                match placed.scroll.along[1] {
                    Along::Own => self.offsets.push_adjust(group.scroll_id, 1, target),
                    Along::Kept(_, control) => self.offsets.push_control_adjust(control, target),
                    Along::Still | Along::At(_) => {}
                }
            }
        }
    }

    /// Computes `scroll_fraction` (`0.0..=1.0`) for every `ScrollView` with
    /// `collapse_header` enabled from its first child's resolved height and
    /// clamped vertical scroll offset.
    fn update_collapse_fractions(&mut self) {
        for at in 0..self.tree.items.len() {
            let Some(placed) = self.tree.items[at]
                .extra
                .and_then(|extra| self.tree.extras[extra].scroll)
                .filter(|placed| placed.scroll.collapse_header)
            else {
                continue;
            };
            let h_max = self
                .tree
                .flow(at)
                .next()
                .map_or(0.0, |first| self.tree.items[first].rect[3]);
            let c_min = placed.scroll.collapse_min.unwrap_or(DEFAULT_COLLAPSE_MIN);
            let dist = (h_max - c_min).max(1.0);
            let frac = (placed.at[1] / dist).clamp(0.0, 1.0);
            self.offsets.record_fraction(placed.scroll.id, frac);
        }
    }

    fn apply_anchors(&mut self, size: (f32, f32), viewport: Viewport) -> Result<(), AtlasError> {
        if !self
            .tree
            .extras
            .iter()
            .any(|e| e.anchor_to.is_some() || e.anchor_point.is_some())
        {
            return Ok(());
        }
        let mut anchors = std::mem::take(&mut self.anchors);
        anchors.clear();
        for item in &self.tree.items {
            if let Some(id) = item
                .extra
                .and_then(|idx| self.tree.extras.get(idx))
                .and_then(|extra| extra.anchor_name)
            {
                anchors.push((id, item.rect));
            }
        }

        // Two-pass width matching (`width: match(anchor)`).
        let mut width_changed = false;
        for (at, item) in self.tree.items.iter().enumerate() {
            let Some(spec) = item
                .extra
                .and_then(|idx| self.tree.extras.get(idx))
                .and_then(|extra| extra.anchor_to)
            else {
                continue;
            };
            let Some(match_id) = spec.match_width else {
                continue;
            };
            let Some((_, anchor_rect)) = anchors.iter().rev().find(|(id, _)| *id == match_id)
            else {
                continue;
            };
            let Some(node) = self.nodes.get(at).copied().flatten() else {
                continue;
            };
            if self.atlas.set_fixed_width(node, anchor_rect[2])? {
                width_changed = true;
            }
        }
        if width_changed {
            let measurer = self.measurer.get_or_insert_with(TextMeasurer::new);
            if let Err(err) = self.atlas.recompute_dirty_with_text(viewport, measurer) {
                self.anchors = anchors;
                return Err(err);
            }
            for (item, node) in self.tree.items.iter_mut().zip(&self.nodes) {
                if let Some(node) = node {
                    let rect = match self.atlas.resolved_rect(*node) {
                        Ok(Some(rect)) => rect,
                        Ok(None) => continue,
                        Err(err) => {
                            self.anchors = anchors;
                            return Err(err);
                        }
                    };
                    item.rect = [rect.x, rect.y, rect.width, rect.height];
                    let extra = item.extra.map(|extra| &mut self.tree.extras[extra]);
                    if let Some(placed) = extra.and_then(|extra| extra.scroll.as_mut()) {
                        let content = match self.atlas.content_size(*node) {
                            Ok(Some(content)) => content,
                            Ok(None) => continue,
                            Err(err) => {
                                self.anchors = anchors;
                                return Err(err);
                            }
                        };
                        placed.content = [content.0, content.1];
                        placed.fit([rect.width, rect.height], &mut self.offsets);
                    }
                }
            }
            anchors.clear();
            for item in &self.tree.items {
                if let Some(id) = item
                    .extra
                    .and_then(|idx| self.tree.extras.get(idx))
                    .and_then(|extra| extra.anchor_name)
                {
                    anchors.push((id, item.rect));
                }
            }
        }

        self.shift_anchors(size, &mut anchors);
        self.anchors = anchors;
        Ok(())
    }

    fn shift_anchors(&mut self, size: (f32, f32), anchors: &mut [(usize, [f32; 4])]) {
        // Shift anchored overlay children in tree order so nested overlays see
        // the shifted positions of anchors inside their parent overlay.
        for at in 0..self.tree.items.len() {
            let Some(extra) = self.tree.extra(at) else {
                continue;
            };
            let own = self.tree.items[at].rect;
            let (tx, ty) = if let Some(spec) = extra.anchor_to {
                let Some(anchor_rect) =
                    extra.anchor_point.map(|[x, y]| [x, y, 0., 0.]).or_else(|| {
                        anchors
                            .iter()
                            .rev()
                            .find(|(id, _)| *id == spec.to)
                            .map(|(_, r)| *r)
                    })
                else {
                    continue;
                };
                anchor_placement_flipped(
                    anchor_rect,
                    (own[2], own[3]),
                    spec.edge,
                    spec.align,
                    spec.gap,
                    spec.flip,
                    size,
                )
            } else if let Some([x, y]) = extra.anchor_point {
                // An explicit viewport position is neither clamped nor flipped.
                (x, y)
            } else {
                continue;
            };
            let (dx, dy) = (tx - own[0], ty - own[1]);
            if dx == 0.0 && dy == 0.0 {
                continue;
            }
            if let Some(extra) = self.tree.items[at].extra {
                self.tree.extras[extra].anchor_shift = [dx, dy];
            }
            let end = self.tree.items[at].end;
            let mut idx = at;
            while idx < end {
                if idx != at && self.tree.is_layer(idx) {
                    idx = self.tree.items[idx].end;
                    continue;
                }
                let item = &self.tree.items[idx];
                if let Some(id) = item
                    .extra
                    .and_then(|e| self.tree.extras.get(e))
                    .and_then(|e| e.anchor_name)
                {
                    let mut shifted = item.rect;
                    shifted[0] += dx;
                    shifted[1] += dy;
                    if let Some((_, rect)) = anchors.iter_mut().rev().find(|(k, _)| *k == id) {
                        *rect = shifted;
                    }
                }
                idx += 1;
            }
        }
    }

    /// Where the element at `at` is in the one it is inside of.
    pub fn offset(&self, at: usize) -> Option<(f32, f32)> {
        let node = self.nodes.get(at).copied().flatten()?;
        self.atlas.local_offset(node).ok().flatten()
    }

    fn build(&mut self, size: (Option<f32>, Option<f32>)) -> Result<(), AtlasError> {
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
    fn run(mut self, (width, height): (Option<f32>, Option<f32>)) -> Result<(), AtlasError> {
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
        let window = || ContainerStyle::new(width, height).with_direction(FlexDir::Column);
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
            let extra = self.tree.extra(child);
            let around = if extra
                .is_some_and(|extra| extra.anchor_to.is_some() || extra.anchor_point.is_some())
            {
                overlay::loose()
            } else {
                overlay::around(extra.and_then(|extra| extra.anchor))
            };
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
            let (mut base, inside) = (
                style.container_with_default(self.tree.default_dir),
                &self.pending[first..],
            );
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
        Kind::Image => atlas.add_leaf(sized(100.0, 100.0)),
        Kind::Canvas
            if item.extra.is_some_and(|i| {
                tree.extras[i].platform.is_some() || tree.extras[i].native.is_some()
            }) && (style.width.is_none() || style.height.is_none()) =>
        {
            atlas.add_filling_leaf(
                style.width,
                style.height,
                if style.grow == 0. { 1. } else { style.grow },
            )
        }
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

fn anchor_placement(
    anchor: [f32; 4],
    size: (f32, f32),
    edge: AnchorEdge,
    align: AnchorAlign,
    gap: f32,
) -> (f32, f32) {
    let [ax, ay, aw, ah] = anchor;
    let (w, h) = size;
    let across = |start: f32, anchor_len: f32, own_len: f32| match align {
        AnchorAlign::End => start + anchor_len - own_len,
        AnchorAlign::Center => start + (anchor_len - own_len) / 2.0,
        AnchorAlign::Start => start,
    };
    match edge {
        AnchorEdge::Above => (across(ax, aw, w), ay - gap - h),
        AnchorEdge::Before => (ax - gap - w, across(ay, ah, h)),
        AnchorEdge::After => (ax + aw + gap, across(ay, ah, h)),
        AnchorEdge::Below => (across(ax, aw, w), ay + ah + gap),
    }
}

fn flipped_edge(edge: AnchorEdge) -> AnchorEdge {
    match edge {
        AnchorEdge::Above => AnchorEdge::Below,
        AnchorEdge::Before => AnchorEdge::After,
        AnchorEdge::After => AnchorEdge::Before,
        AnchorEdge::Below => AnchorEdge::Above,
    }
}

fn clamp_into(pos: (f32, f32), size: (f32, f32), viewport: (f32, f32)) -> (f32, f32) {
    let (w, h) = size;
    let (vw, vh) = viewport;
    (pos.0.min(vw - w).max(0.0), pos.1.min(vh - h).max(0.0))
}

fn anchor_placement_flipped(
    anchor: [f32; 4],
    size: (f32, f32),
    edge: AnchorEdge,
    align: AnchorAlign,
    gap: f32,
    flip: bool,
    viewport: (f32, f32),
) -> (f32, f32) {
    let (w, h) = size;
    let (vw, vh) = viewport;
    let fits = |(x, y): (f32, f32)| x >= 0.0 && y >= 0.0 && x + w <= vw && y + h <= vh;
    let first = anchor_placement(anchor, size, edge, align, gap);
    if !flip || fits(first) {
        return clamp_into(first, size, viewport);
    }
    let other = anchor_placement(anchor, size, flipped_edge(edge), align, gap);
    if fits(other) {
        return other;
    }
    let visible = |(x, y): (f32, f32)| {
        let vx = (x + w).min(vw) - x.max(0.0);
        let vy = (y + h).min(vh) - y.max(0.0);
        vx.max(0.0) * vy.max(0.0)
    };
    let best = if visible(other) > visible(first) {
        other
    } else {
        first
    };
    clamp_into(best, size, viewport)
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

    #[test]
    fn anchor_placement_positions_below_above_and_flips() {
        let below = anchor_placement_flipped(
            [40.0, 20.0, 100.0, 30.0],
            (80.0, 25.0),
            AnchorEdge::Below,
            AnchorAlign::Start,
            6.0,
            true,
            (400.0, 300.0),
        );
        assert_eq!(below, (40.0, 56.0));

        // Near bottom of viewport: flips above the anchor.
        let flipped = anchor_placement_flipped(
            [40.0, 260.0, 100.0, 30.0],
            (80.0, 40.0),
            AnchorEdge::Below,
            AnchorAlign::Center,
            6.0,
            true,
            (400.0, 300.0),
        );
        assert_eq!(flipped, (50.0, 214.0));
    }

    #[test]
    fn viewport_position_is_literal_even_when_the_panel_crosses_the_edge() {
        let mut scene = Scene::default();
        scene.update((400., 300.), |column| {
            column.overlay(Overlay {
                modal: true,
                outside: true,
                scrim: None,
            });
            column.open(&Style::default());
            column.anchor_point(-12., 285.);
            column.open(&Style {
                width: Some(90.),
                height: Some(72.),
                ..Style::default()
            });
            column.close();
            column.close();
        });
        let [x, y, _, _] = scene.tree.items[1].rect;
        let [dx, dy] = scene.tree.extra(1).unwrap().anchor_shift;
        assert!((x + dx + 12.).abs() < 0.01);
        assert!((y + dy - 285.).abs() < 0.01);
    }
    #[test]
    fn scene_places_anchored_overlay_and_matches_width() {
        let mut scene = Scene::default();
        scene.update((400.0, 300.0), |column| {
            column.anchor_name(7);
            column.open(&Style {
                width: Some(180.0),
                height: Some(36.0),
                ..Style::default()
            });
            column.close();

            column.overlay(Overlay {
                modal: false,
                outside: false,
                scrim: None,
            });
            column.open(&Style::default());
            column.anchor_to(AnchorTo {
                to: 7,
                edge: AnchorEdge::Below,
                align: AnchorAlign::Start,
                gap: 8.0,
                flip: true,
                match_width: Some(7),
                dismiss: None,
            });
            column.open(&Style {
                height: Some(50.0),
                ..Style::default()
            });
            column.close();
            column.close();
        });
        let mut panel = scene.tree.items[2].rect;
        let delta = scene.tree.extra(2).unwrap().anchor_shift;
        panel[0] += delta[0];
        panel[1] += delta[1];
        assert!((panel[0] - 0.0).abs() < 0.01, "{panel:?}");
        assert!((panel[1] - 44.0).abs() < 0.01, "{panel:?}");
        assert!((panel[2] - 180.0).abs() < 0.01, "{panel:?}");
        assert!((panel[3] - 50.0).abs() < 0.01, "{panel:?}");
    }

    #[test]
    fn scene_shifts_nested_overlay_relative_to_shifted_anchor() {
        let mut scene = Scene::default();
        scene.update((400.0, 300.0), |column| {
            column.anchor_name(1);
            column.open(&Style {
                width: Some(100.0),
                height: Some(30.0),
                ..Style::default()
            });
            column.close();

            column.overlay(Overlay {
                modal: false,
                outside: false,
                scrim: None,
            });
            column.open(&Style::default());
            column.anchor_to(AnchorTo {
                to: 1,
                edge: AnchorEdge::Below,
                align: AnchorAlign::Start,
                gap: 10.0,
                flip: true,
                match_width: None,
                dismiss: None,
            });
            column.open(&Style {
                width: Some(120.0),
                height: Some(60.0),
                ..Style::default()
            });
            column.anchor_name(2);
            column.open(&Style {
                width: Some(120.0),
                height: Some(24.0),
                ..Style::default()
            });
            column.close();
            column.overlay(Overlay {
                modal: false,
                outside: false,
                scrim: None,
            });
            column.open(&Style::default());
            column.anchor_to(AnchorTo {
                to: 2,
                edge: AnchorEdge::After,
                align: AnchorAlign::Start,
                gap: 6.0,
                flip: true,
                match_width: None,
                dismiss: None,
            });
            column.open(&Style {
                width: Some(80.0),
                height: Some(40.0),
                ..Style::default()
            });
            column.close();
            column.close();
            column.close();
            column.close();
        });
        let mut menu = scene.tree.items[2].rect;
        let delta = scene.tree.extra(2).unwrap().anchor_shift;
        menu[0] += delta[0];
        menu[1] += delta[1];
        let mut submenu = scene.tree.items[5].rect;
        let delta = scene.tree.extra(5).unwrap().anchor_shift;
        submenu[0] += delta[0];
        submenu[1] += delta[1];
        assert!((menu[1] - 40.0).abs() < 0.01, "{menu:?}");
        assert!((submenu[0] - 126.0).abs() < 0.01, "{submenu:?}");
        assert!((submenu[1] - 40.0).abs() < 0.01, "{submenu:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::super::scroll::Along;
    use super::*;

    #[test]
    fn groups_share_one_scroll_offset_and_place_the_footer_last() {
        for (offset, expected) in [(0.0, 0..0), (2214.0, 8..16)] {
            Scene::default().collect(60.0, |column| {
                column.scroll(&Scroll {
                    id: 1,
                    along: [Along::Still, Along::At(offset)],
                    ..Scroll::default()
                });
                column.open(&Style {
                    scrolls: [false, true],
                    ..Style::default()
                });
                column.open(&Style::default());
                let mut first = 0..100;
                column.rows(Some(20.0), None, &mut first);
                for _ in first {
                    column.gap(20.0);
                }
                column.end_rows();
                column.open(&Style {
                    height: Some(14.0),
                    ..Style::default()
                });
                column.gap(20.0);
                column.close();
                let mut second = 0..100;
                column.rows(Some(20.0), None, &mut second);
                assert_eq!(second, expected);
                for _ in second {
                    column.gap(20.0);
                }
                column.end_rows();
                column.gap(12.0);
                let footer = column.tree.items.len() - 1;
                column.close();
                assert_eq!(column.tree.items.len(), footer + 1);
                column.close();
            });
        }
    }

    #[test]
    fn variable_height_windowed_rows_measure_exact_spacers_and_adjust_anchor() {
        let mut scene = Scene::default();
        let draw_list = |scene: &mut Scene, offset: f32, tall_prefix: bool| {
            scene.update((200.0, 100.0), |column| {
                column.scroll(&Scroll {
                    id: 7,
                    along: [Along::Still, Along::At(offset)],
                    ..Scroll::default()
                });
                column.open(&Style {
                    width: Some(200.0),
                    height: Some(100.0),
                    scrolls: [false, true],
                    ..Style::default()
                });
                column.open(&Style::default());
                let mut shown = 0..100;
                column.rows(Some(20.0), Some(100.0), &mut shown);
                for i in shown {
                    let h = if tall_prefix && i < 15 {
                        50.0
                    } else if i % 3 == 0 {
                        60.0
                    } else {
                        20.0
                    };
                    column.open(&Style {
                        width: Some(200.0),
                        height: Some(h),
                        ..Style::default()
                    });
                    column.close();
                }
                column.end_rows();
                column.close();
                column.close();
            });
        };

        // Pass 1 measures visible variable rows and marks metrics changed.
        draw_list(&mut scene, 0.0, false);
        assert!(scene.row_metrics_changed);
        // Pass 2 uses refined Fenwick spacers and settles without changes.
        draw_list(&mut scene, 0.0, false);
        assert!(!scene.row_metrics_changed);
        let top_spacer = scene.tree.items[2].rect[3];
        let bottom_spacer = scene.tree.items[scene.tree.items.len() - 1].rect[3];
        assert!((top_spacer - 0.0).abs() < 0.01);
        let metrics = &scene
            .row_metrics
            .get(&(7, 0))
            .unwrap_or_else(|| panic!("row metrics"))
            .0;
        assert!(metrics.is_variable());
        assert!((metrics.offset_of(1) - 60.0).abs() < 0.01);
        assert!((metrics.offset_of(2) - 80.0).abs() < 0.01);
        assert!(bottom_spacer > 0.0);

        // Fresh scene scrolled to 300px: growing rows above the viewport shifts the anchor.
        let mut anchored = Scene::default();
        let draw_own = |scene: &mut Scene, offset: f32, grow_above: bool| {
            scene.update((200.0, 100.0), |column| {
                column.scroll(&Scroll {
                    id: 9,
                    along: [Along::Still, Along::Own],
                    ..Scroll::default()
                });
                column.offsets.set(9, 1, offset);
                column.open(&Style {
                    width: Some(200.0),
                    height: Some(100.0),
                    scrolls: [false, true],
                    ..Style::default()
                });
                column.open(&Style::default());
                let mut shown = 0..100;
                column.rows(Some(20.0), Some(100.0), &mut shown);
                for i in shown {
                    let h = if grow_above && i < 15 { 50.0 } else { 20.0 };
                    column.open(&Style {
                        width: Some(200.0),
                        height: Some(h),
                        ..Style::default()
                    });
                    column.close();
                }
                column.end_rows();
                column.close();
                column.close();
            });
        };
        draw_own(&mut anchored, 300.0, false);
        assert!(!anchored.row_metrics_changed);
        draw_own(&mut anchored, 300.0, true);
        assert!(anchored.row_metrics_changed);
        // Overscan exposes rows 13 and 14 strictly above anchor row 15 (+30 each = +60).
        let pending_target = anchored.offsets.pending_for(9, 1);
        assert_eq!(pending_target, Some(360.0));
    }

    fn boxed_row(column: &mut Column<'_>, h: Option<f32>, inner: Option<f32>) {
        column.open(&Style {
            width: Some(200.0),
            height: h,
            ..Style::default()
        });
        if let Some(inner) = inner {
            column.open(&Style {
                width: Some(200.0),
                height: Some(inner),
                ..Style::default()
            });
            column.close();
        }
        column.close();
    }

    fn run_list(scene: &mut Scene, offset: f32, draw: impl FnOnce(&mut Column<'_>)) {
        scene.update((200.0, 200.0), |column| {
            column.scroll(&Scroll {
                id: 9,
                along: [Along::Still, Along::Own],
                ..Scroll::default()
            });
            column.offsets.set(9, 1, offset);
            column.open(&Style {
                width: Some(200.0),
                height: Some(200.0),
                scrolls: [false, true],
                ..Style::default()
            });
            column.open(&Style::default());
            draw(column);
            column.close();
            column.close();
        });
    }

    fn emit_group(column: &mut Column<'_>, n: usize, h: f32) -> Range<usize> {
        let mut shown = 0..n;
        column.rows(Some(30.0), Some(200.0), &mut shown);
        for _ in shown.start..shown.end {
            boxed_row(column, Some(h), None);
        }
        column.end_rows();
        shown
    }

    #[test]
    fn empty_first_group_settles_without_infinite_redraw() {
        let mut scene = Scene::default();
        let mut changed_late = 0;
        for step in 0..50 {
            run_list(&mut scene, 0.0, |c| {
                emit_group(c, 0, 50.0);
                emit_group(c, 100, 50.0);
            });
            if step >= 4 && scene.row_metrics_changed {
                changed_late += 1;
            }
        }
        assert_eq!(changed_late, 0, "empty first group must settle");
    }

    #[test]
    fn auto_height_header_keeps_visible_rows() {
        for fixed in [true, false] {
            let mut scene = Scene::default();
            let mut shown = 0..0;
            for _ in 0..4 {
                run_list(&mut scene, 300.0, |c| {
                    boxed_row(c, fixed.then_some(400.0), Some(400.0));
                    shown = emit_group(c, 100, 30.0);
                });
            }
            assert!(
                shown.contains(&0),
                "fixed={fixed}: row 0 should be visible at offset 300, got {shown:?}"
            );
        }
    }

    #[test]
    fn append_preserves_measured_heights_in_scene() {
        let mut scene = Scene::default();
        let mut off = 0.0;
        while off < 4500.0 {
            run_list(&mut scene, off, |c| {
                emit_group(c, 200, 90.0);
            });
            off += 100.0;
        }
        let mut before = 0..0;
        run_list(&mut scene, 4500.0, |c| {
            before = emit_group(c, 200, 90.0);
        });
        assert!(before.contains(&50), "before={before:?}");
        let mut after = 0..0;
        for _ in 0..3 {
            run_list(&mut scene, 4500.0, |c| {
                after = emit_group(c, 201, 90.0);
            });
            assert!(
                after.contains(&50),
                "append jumped away from row 50: {after:?}"
            );
        }
    }

    #[test]
    fn active_rtl_table_mirrors_row_unless_overridden_to_ltr() {
        use byard_core::i18n::{LayoutDirection, Locale};
        let ar = Locale::parse("ar-SA").unwrap();
        let table = std::sync::Arc::new(super::super::words::Table::default().with_locale(ar));
        let _guard = super::super::words::enter(Some(table));

        let mut scene = Scene::default();
        scene.update((200.0, 100.0), |c| {
            c.open(&Style {
                flow: super::super::style::Flow::Row,
                width: Some(200.0),
                height: Some(40.0),
                ..Style::default()
            });
            c.open(&Style {
                width: Some(40.0),
                height: Some(40.0),
                ..Style::default()
            });
            c.close();
            c.open(&Style {
                width: Some(60.0),
                height: Some(40.0),
                ..Style::default()
            });
            c.close();
            c.close();

            c.open(&Style {
                flow: super::super::style::Flow::Row,
                layout_dir: Some(LayoutDirection::Ltr),
                width: Some(200.0),
                height: Some(40.0),
                ..Style::default()
            });
            c.open(&Style {
                width: Some(40.0),
                height: Some(40.0),
                ..Style::default()
            });
            c.close();
            c.open(&Style {
                width: Some(60.0),
                height: Some(40.0),
                ..Style::default()
            });
            c.close();
            c.close();
        });
        // Inherited RTL row puts first child (w=40) at x=160, second (w=60) at x=100.
        assert!((scene.tree.items[1].rect[0] - 160.0).abs() < 0.5);
        assert!((scene.tree.items[2].rect[0] - 100.0).abs() < 0.5);
        // Explicit LTR override keeps first child at x=0, second at x=40.
        assert!((scene.tree.items[4].rect[0] - 0.0).abs() < 0.5);
        assert!((scene.tree.items[5].rect[0] - 40.0).abs() < 0.5);
    }
}
