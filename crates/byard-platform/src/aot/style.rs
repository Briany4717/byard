//! What a compiled view says of one element, in the engine's own terms.

use byard_core::atlas::{ContainerStyle, FlexDir, FlexItem, Spacing};
use byard_core::text::{TextFace, TypeSpacing};

pub use byard_core::atlas::{Align, GridItemPlacement, Justify, StackAlign};
pub use byard_core::frame::{ImageFit, TextAlign};

/// How a container places what is in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Flow {
    /// One under the other.
    #[default]
    Column,
    /// Side by side.
    Row,
    /// One over the other, each at this place.
    Stack(StackAlign),
    /// Layout by column and row templates.
    Grid,
}

/// How the text of an element is set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lettering {
    /// Family index in the native view's font table.
    pub family: Option<usize>,
    /// Variable font axes, `[0; 4]`-terminated.
    pub variations: [([u8; 4], f32); 6],
    /// Font size in logical pixels.
    pub size: f32,
    /// The weight, from 100 to 900, or 0 for the one the axes say.
    pub weight: u16,
    /// The height of a line and the space after each letter, as parts of the
    /// size.
    pub line: f32,
    /// See [`line`](Self::line).
    pub tracking: f32,
    /// Its colour in linear RGBA; the theme's when there is none.
    pub color: Option<[f32; 4]>,
    /// Whether it goes on to another line where it does not fit.
    pub wrap: bool,
    /// The most lines it takes, 0 for as many as there are.
    pub max_lines: u16,
    /// Whether what goes past the last line is cut with no ellipsis.
    pub clip: bool,
    /// Where its lines sit in its width.
    pub align: TextAlign,
}

impl Default for Lettering {
    fn default() -> Self {
        let spacing = TypeSpacing::default();
        Self {
            family: None,
            variations: [([0; 4], 0.0); 6],
            size: 16.0,
            weight: 400,
            line: spacing.line,
            tracking: spacing.tracking,
            color: None,
            wrap: true,
            max_lines: 0,
            clip: false,
            align: TextAlign::Start,
        }
    }
}

impl Lettering {
    pub(super) fn face(&self) -> TextFace {
        TextFace {
            spacing: TypeSpacing {
                line: self.line,
                tracking: self.tracking,
            },
            axes: byard_core::text::Axes::of(self.written_axes()),
            weight: self.weight(),
        }
    }

    /// The weight it is set in. One of 0 is that of the `wght` axis.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn weight(&self) -> u16 {
        if self.weight != 0 {
            return self.weight;
        }
        let axis = self.variations.iter().find(|(tag, _)| tag == b"wght");
        axis.map_or(400, |(_, value)| value.round().clamp(100.0, 900.0) as u16)
    }

    fn written_axes(&self) -> Option<&[([u8; 4], f32)]> {
        let mut axes = self.variations.iter();
        let count = axes.position(|(tag, _)| *tag == [0; 4]);
        let axes = &self.variations[..count.unwrap_or(self.variations.len())];
        (!axes.is_empty()).then_some(axes)
    }

    /// The axes of its font, for what draws it.
    pub(super) fn axes(&self) -> Option<byard_core::frame::Variations> {
        self.written_axes().map(std::sync::Arc::from)
    }
}

/// Layout and paint data of one node, as the generated view wrote it. Lengths
/// are logical pixels, colours are linear RGBA, and four sides go from the top
/// round to the left.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Style {
    /// How it places its children.
    pub flow: Flow,
    /// Whether a text in it names the switch beside it.
    pub labels: bool,
    /// Whether horizontal flow and spacing mirror right-to-left.
    pub rtl: bool,
    /// Explicit `layout_dir` override; `None` inherits the active catalog direction.
    pub layout_dir: Option<byard_core::i18n::LayoutDirection>,
    /// Whether the children of a row go on to another line.
    pub wrap: bool,
    /// Whether what is in it goes past its edge and is scrolled to, sideways
    /// and down.
    pub scrolls: [bool; 2],
    /// How wide it is, when it says so.
    pub width: Option<f32>,
    /// How tall it is, when it says so.
    pub height: Option<f32>,
    /// The least width and height.
    pub min: [Option<f32>; 2],
    /// The most width and height.
    pub max: [Option<f32>; 2],
    /// Space between children.
    pub gap: f32,
    /// Space between the lines of a row that wraps, when it is not the gap.
    pub row_gap: Option<f32>,
    /// Column gap overriding the common gap in a grid.
    pub col_gap: Option<f32>,
    /// Placement if the immediate parent is a grid.
    pub grid_item: Option<GridItemPlacement>,
    /// Space inside its edges.
    pub padding: [f32; 4],
    /// Space around it.
    pub margin: [f32; 4],
    /// Cross-axis alignment of children.
    pub align: Align,
    /// Main-axis distribution of children.
    pub justify: Justify,
    /// Its own cross-axis alignment, over its parent's.
    pub align_self: Option<Align>,
    /// Share of the parent's free main-axis space.
    pub grow: f32,
    /// Size along the parent's main axis before growing.
    pub basis: Option<f32>,
    /// Share of what does not fit that it gives up.
    pub shrink: Option<f32>,
    /// Background fill.
    pub bg: Option<[f32; 4]>,
    /// Corner radii, from the top left one round.
    pub radius: [f32; 4],
    /// How far its corners are from circular to continuous.
    pub smooth: f32,
    /// The line along its edge.
    pub border: Option<[f32; 4]>,
    /// How thick that line is.
    pub border_width: f32,
    /// Gap in the top edge of the border (`[start, length]`).
    pub border_gap: [f32; 2],
    /// Shape combine mode (0 none, 1 canvas fuse, 2 canvas morph, 3 fused element backgrounds).
    pub group_mode: u8,
    /// Canvas shape combine scalar (radius for fuse, phase for morph).
    pub group_param: f32,
    /// What the alpha of all it draws is multiplied by.
    pub opacity: f32,
    /// Whether it draws nothing but the one element in it.
    pub carries: bool,
    /// The corners of the edge what is in it is cut at, when it is.
    pub cut: Option<[f32; 4]>,
    /// Its text.
    pub text: Lettering,
    /// The colour of a field's placeholder, when it is not its text's, fainter.
    pub hint: Option<[f32; 4]>,
    /// The colour behind what is selected in a field, when it is not the
    /// accent, fainter.
    pub selection: Option<[f32; 4]>,
    /// Whether a field that has the keyboard has a line under it.
    pub indicator: bool,
    /// How an image is scaled within its rect.
    pub fit: ImageFit,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            flow: Flow::Column,
            labels: false,
            rtl: false,
            layout_dir: None,
            wrap: false,
            scrolls: [false; 2],
            width: None,
            height: None,
            min: [None; 2],
            max: [None; 2],
            gap: 0.0,
            row_gap: None,
            col_gap: None,
            grid_item: None,
            padding: [0.0; 4],
            margin: [0.0; 4],
            align: Align::Stretch,
            justify: Justify::Start,
            align_self: None,
            grow: 0.0,
            basis: None,
            shrink: None,
            bg: None,
            radius: [0.0; 4],
            smooth: 0.0,
            border: None,
            border_width: 2.0,
            border_gap: [0.0; 2],
            group_mode: 0,
            group_param: 0.0,
            opacity: 1.0,
            carries: false,
            cut: None,
            text: Lettering::default(),
            hint: None,
            selection: None,
            indicator: true,
            fit: ImageFit::Fill,
        }
    }
}

pub(super) const fn spacing([top, right, bottom, left]: [f32; 4]) -> Spacing {
    Spacing {
        top,
        right,
        bottom,
        left,
    }
}

impl Style {
    pub(super) fn container(&self) -> ContainerStyle {
        self.container_with_default(byard_core::i18n::LayoutDirection::Ltr)
    }

    pub(super) fn container_with_default(
        &self,
        default_dir: byard_core::i18n::LayoutDirection,
    ) -> ContainerStyle {
        let row = self.flow == Flow::Row;
        let [scroll_x, scroll_y] = self.scrolls;
        // One that scrolls and grows is a window onto what is in it, and asks
        // for no room by how much of that there is.
        let window = (scroll_x || scroll_y) && self.grow > 0.0 && self.height.is_none();
        let direction = self.layout_dir.unwrap_or(if self.rtl {
            byard_core::i18n::LayoutDirection::Rtl
        } else {
            default_dir
        });
        ContainerStyle::new(self.width, self.height)
            .with_direction(if row { FlexDir::Row } else { FlexDir::Column })
            .with_layout_direction(direction)
            .with_gap(self.gap)
            .with_wrap(self.wrap, self.row_gap)
            .with_padding(spacing(self.padding))
            .with_margin(spacing(self.margin))
            .with_align(self.align)
            .with_justify(self.justify)
            .with_grow(self.grow.max(0.0))
            .with_basis(if window { Some(0.0) } else { self.basis })
            .with_scroll_axes(scroll_x, scroll_y)
    }

    /// Whether it scrolls sideways and spans the column it is in. It asks for no
    /// more width than a control does, or what is in it would make the window
    /// as wide as that.
    pub(super) fn is_strip(&self) -> bool {
        self.scrolls == [true, false]
            && self.width.is_none()
            && self.align_self == Some(Align::Stretch)
    }

    /// What it says of itself over what its parent decides. In a stack there
    /// is one cell for all, and filling it is filling both ways, along each
    /// axis the element has no size of its own.
    pub(super) fn item(&self, stacked: bool) -> FlexItem {
        let fills = stacked && (self.grow > 0.0 || self.align_self == Some(Align::Stretch));
        let [min_width, min_height] = self.min;
        let [max_width, max_height] = self.max;
        let fill = |sized: Option<f32>| sized.is_none().then_some(Align::Stretch);
        FlexItem {
            shrink: self.shrink,
            align_self: if fills {
                fill(self.height)
            } else {
                self.align_self
            },
            justify_self: if fills { fill(self.width) } else { None },
            min_width,
            min_height,
            max_width,
            max_height,
        }
    }
}
