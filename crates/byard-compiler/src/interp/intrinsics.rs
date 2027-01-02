//! The intrinsic catalog (eleven Phase-2 + `VectorIcon` RFC-0009 + `Overlay`
//! RFC-0017 + `Canvas` RFC-0020) and the RFC-0005 §5 attribute contract, plus
//! the RFC-0020 shape-command contract (`validate_canvas`/`validate_shape`).
//!
//! A closed table maps each reserved intrinsic name to its content arity,
//! accepted property/event vocabulary, focusability, and children policy.
//! [`validate_element`] applies the eight §5 rules in order, each producing a
//! precise span-anchored [`CompileError`], no failure is ever silent (D4).
//! Interactive elements register a hit rect inflated to a 44×44 minimum
//! (RFC-0003 E8), computed by [`inflate_hit_rect`].

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::diagnostics::CompileError;
use crate::interp::anim::Known;
use crate::parser::ast::{Attr, AttrKind, ElementNode, Expr, Member, StrPart};
use crate::util::closest_match;
use byard_core::access::AccessRole;
use byard_core::menu::MenuRole;

/// The closed set of intrinsic names (RFC-0005 §4).
pub const INTRINSIC_NAMES: &[&str] = &[
    "Box",
    "Column",
    "Row",
    "Spacer",
    "Text",
    "Button",
    "TextField",
    "Toggle",
    "Slider",
    "Checkbox",
    "RadioButton",
    "Image",
    "ScrollView",
    "VectorIcon",
    "Overlay",
    "Window",
    "Panel",
    "Canvas",
    "Grid",
    "Clip",
    "ZStack",
    "NavStack",
    "NavHost",
    "MenuBar",
    "Menu",
    "MenuItem",
    "Separator",
    "ContextMenu",
    "CodeEditor",
];

/// Whether `name` is one of the RFC-0026 navigation containers, whose children
/// are `route`/`tab` cases rather than elements.
#[must_use]
pub fn is_nav_container(name: &str) -> bool {
    matches!(name, "NavStack" | "NavHost")
}

/// The scalar type an attribute value must have (RFC-0005 §1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropType {
    /// `Int` (logical pixels, counts).
    Int,
    /// `Float` (opacities, slider values).
    Float,
    /// `Bool`.
    Bool,
    /// `Str`.
    Str,
    /// A hex `Color` (`0xRRGGBB` / `0xAARRGGBB`).
    Color,
    /// A `Len`: scalar, pair, or quad.
    Len,
    /// A typography token (or a themed member like `m3.titleLarge`).
    Typo,
    /// An enum token validated against a fixed set.
    Enum(&'static [&'static str]),
    /// The typographic weight axis (RFC-0034): one of the four historical
    /// keywords, or an integer `100..=900`.
    ///
    /// Its own type rather than `Int`, because `Int` accepts a bare identifier
    /// and would let `weight: chunky` through in silence, and a weight that
    /// is quietly ignored is the exact failure this property is being fixed
    /// for. Rather than an `Enum`, because the axis is genuinely numeric and
    /// a variable font's `wght` takes the number.
    WeightAxis,
    /// A font family declared in `[assets.fonts]` (RFC-0034).
    ///
    /// Written as a bare name (`font: display`) or a string, and checked
    /// against the families the project actually declares, which cannot
    /// happen here, because this check knows nothing of the theme. What this
    /// type rules out is a value that could never be a family name at all;
    /// the "is it declared" half is a separate pass with the theme in hand.
    FontFamily,
    /// Variable-font axis settings (RFC-0054): a tuple of named numbers whose
    /// names are four-character axis tags, `(FILL: 1, wght: 500)`.
    Variations,
    /// A scoped style class reference (`.title`).
    Class,
    /// A `Vec2` `(Float, Float)`.
    Vec2,
    /// An angle (`360deg`/`1.5rad`, RFC-0011 T1), canonicalized to radians
    /// by the lexer.
    Angle,
    /// A function-valued callback prop.
    Fn,
    /// A spring curve literal (`anim.spring(...)`), RFC-0021 `snap_spring`. Shape
    /// is validated at lower time via `resolve_curve`.
    Spring,
    /// A `Screen` record from `screens` (RFC-0068 §4).
    Screen,
    /// `exclusive`: `true`, `false`, `ignore` or a number of pixels
    /// (RFC-0068 §3).
    Exclusive,
    /// A tuple of named colours whose names come from a fixed set, as a
    /// `CodeEditor`'s `syntax: (keyword: 0xCF8E6D, string: 0x6AAB73)`
    /// (RFC-0079). Every name is optional.
    Palette(&'static [&'static str]),
    /// A list of values, the shape a chart's series takes (RFC-0039).
    ///
    /// Checked as far as syntax can check it: a literal of the wrong kind is
    /// rejected here, and everything else, an identifier, a member access, a
    /// `map` over a collection, is a value the lowering evaluates and converts
    /// when it hands the view its props.
    List,
}

/// Which half of the frame an attribute can change (RFC-0032 §R2).
///
/// This is **not** a lookup table bolted on beside the attribute catalogue:
/// it is a required field of every attribute definition, so an attribute
/// added without a class does not compile. RFC-0032 lists an unclassified
/// attribute as one of its named drawbacks, and this is the mitigation it
/// promised, a maintenance surface that the type system maintains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttrClass {
    /// Feeds the layout tree: changing it can move or resize something,
    /// including something that is not this element.
    Layout,
    /// Only changes pixels inside a rect layout has already decided.
    Paint,
}

/// One attribute's definition: the value type it accepts **and** the half of
/// the frame it can change.
#[derive(Debug, Clone, Copy)]
pub struct PropDef {
    /// Accepted value type, used for the lower-time type check.
    pub ty: PropType,
    /// Whether this attribute can move geometry (RFC-0032 §R2).
    pub class: AttrClass,
}

/// A layout-class attribute: it reaches the layout tree.
const fn lay(ty: PropType) -> PropDef {
    PropDef {
        ty,
        class: AttrClass::Layout,
    }
}

/// A paint-class attribute: it changes pixels and nothing else.
const fn pnt(ty: PropType) -> PropDef {
    PropDef {
        ty,
        class: AttrClass::Paint,
    }
}

const ALIGN: &[&str] = &["start", "center", "end", "stretch", "justify"];
const JUSTIFY: &[&str] = &["start", "center", "end", "between", "around", "evenly"];
const WEIGHT: &[&str] = &["thin", "regular", "medium", "bold"];
const FIT: &[&str] = &["fill", "contain", "cover", "none"];
const DIRECTION: &[&str] = &["row", "column"];
const AXIS: &[&str] = &["vertical", "horizontal", "both"];
/// RFC-0021 `ScrollView` `snap`: content snaps to discrete positions after a
/// scroll gesture, `item` to each direct child's boundary, `page` to
/// viewport-sized pages, `none` for free scrolling.
const SNAP: &[&str] = &["none", "item", "page"];
/// RFC-0021 `snap_align`: where a snapped item aligns within the viewport.
const SNAP_ALIGN: &[&str] = &["start", "center", "end"];
/// Overlay child placement within the full-viewport coordinate space
/// (RFC-0017 §"Positioning"). `center` centres; the edge tokens pin the child
/// to that viewport edge, centred on the cross axis. Absolute `(x, y)` and
/// `relative(ref)` anchoring are deferred (RFC-0017 Future possibilities),
/// coordinate-passing covers the gap in the interim.
const ANCHOR: &[&str] = &["center", "top", "bottom", "start", "end"];
/// RFC-0036 `anchor_edge`: which side of the anchor the overlay sits on.
const PANEL_EDGES: &[&str] = &["top", "bottom", "left", "right"];
const PANEL_LAYERS: &[&str] = &["background", "bottom", "top", "overlay", "lock"];
/// What a panel that locks the session has to itself: it covers its screen and
/// takes every key and press.
const LOCK_DECIDES: &[&str] = &[
    "edge",
    "anchor",
    "exclusive",
    "keyboard",
    "input",
    "width",
    "height",
    "m",
    "mt",
    "mr",
    "mb",
    "ml",
    "mx",
    "my",
];
const PANEL_KEYBOARD: &[&str] = &["none", "on_demand", "exclusive"];
const PANEL_INPUT: &[&str] = &["auto", "all", "none"];
const ANCHOR_EDGE: &[&str] = &["above", "below", "before", "after"];
/// RFC-0036 `anchor_align`: how the overlay lines up along the anchor's other
/// axis.
const ANCHOR_ALIGN: &[&str] = &["start", "center", "end"];
/// RFC-0018 `ZStack` `alignment`: how children smaller than the stack are
/// positioned within it. Two-word tokens are `<block>_<inline>`; single-word
/// tokens centre on the other axis.
/// RFC-0026 `transition`: how a navigation container swaps one screen for the
/// next. `slide` is the iOS/Material push, `slide_up` the modal presentation,
/// `fade` a cross-fade, `none` an instant swap (no second live screen).
const TRANSITION: &[&str] = &["slide", "slide_up", "fade", "none"];
const ALIGN2D: &[&str] = &[
    "center",
    "top_start",
    "top_end",
    "bottom_start",
    "bottom_end",
    "top",
    "bottom",
    "start",
    "end",
];

/// The attributes a view call may carry besides its parameters (RFC-0062 §4):
/// the ones a parent reads from its child, applied to the view's root element.
pub(crate) const VIEW_CALL_LAYOUT: &[&str] = &[
    "width",
    "height",
    "min_width",
    "max_width",
    "min_height",
    "max_height",
    "m",
    "mx",
    "my",
    "mt",
    "mr",
    "mb",
    "ml",
    "grow",
    "shrink",
    "basis",
    "align_self",
];

/// Whether `name` is an attribute that takes part in layout, which is computed
/// before states are resolved (RFC-0062 §5).
pub(crate) fn is_layout_attribute(name: &str) -> bool {
    name == "basis" || LAYOUT.iter().any(|(n, _)| *n == name)
}

const LAYOUT: &[(&str, PropDef)] = &[
    ("width", lay(PropType::Int)),
    ("height", lay(PropType::Int)),
    // RFC-0064: bounds on the size layout settles on. Static, like every
    // layout attribute.
    ("min_width", lay(PropType::Int)),
    ("max_width", lay(PropType::Int)),
    ("min_height", lay(PropType::Int)),
    ("max_height", lay(PropType::Int)),
    ("gap", lay(PropType::Int)),
    ("p", lay(PropType::Len)),
    ("m", lay(PropType::Len)),
    ("pt", lay(PropType::Len)),
    ("pr", lay(PropType::Len)),
    ("pb", lay(PropType::Len)),
    ("pl", lay(PropType::Len)),
    ("mx", lay(PropType::Len)),
    ("my", lay(PropType::Len)),
    ("mt", lay(PropType::Len)),
    ("mr", lay(PropType::Len)),
    ("mb", lay(PropType::Len)),
    ("ml", lay(PropType::Len)),
    ("align", lay(PropType::Enum(ALIGN))),
    ("justify", lay(PropType::Enum(JUSTIFY))),
    ("grow", lay(PropType::Float)),
    // How a flex child behaves among its siblings, over what its parent says:
    // `shrink: 0` keeps it from being squeezed, `align_self` places it on the
    // cross axis. Costs nothing on an element that writes neither.
    ("shrink", lay(PropType::Float)),
    ("align_self", lay(PropType::Enum(ALIGN))),
];
/// `basis`, the main-axis size an element has before it grows. Only the
/// elements laid out as containers honour it (taffy's `flex_basis`); a leaf
/// that took it would accept it and ignore it, so they do not list it, and
/// writing it there is an unknown attribute. `Text` is the exception: it is a
/// flex item whose layout reads `basis`.
const BASIS: &[(&str, PropDef)] = &[("basis", lay(PropType::Int))];
const DECORATION: &[(&str, PropDef)] = &[
    ("bg", pnt(PropType::Color)),
    ("radius", pnt(PropType::Len)),
    // RFC-0031 §S1: the corner *profile* `radius` is measured with, `0.0`
    // (the default) is the circular arc every box drew before, `1.0` a
    // pronounced squircle. Paint-class: it changes the shape of the pixels
    // inside a rect layout has already decided, and nothing else, so it
    // animates under `with` like any other paint scalar.
    ("smooth", pnt(PropType::Float)),
    ("opacity", pnt(PropType::Float)),
    ("border", pnt(PropType::Color)),
    ("border_width", pnt(PropType::Int)),
    // RFC-0059: a ring drawn *outside* the shape (it follows `radius`, takes no
    // layout room and animates under `with`), and a colour or gradient drawn
    // over `bg` and under the children, clipped to the shape: a state layer.
    ("outline", pnt(PropType::Color)),
    ("outline_width", pnt(PropType::Int)),
    ("outline_offset", pnt(PropType::Int)),
    ("overlay", pnt(PropType::Color)),
    ("shadow", pnt(PropType::Str)),
    // RFC-0064: a gap in the top edge of the border, `(start, length)` in px
    // from the element's left edge, for a label that sits in the outline.
    ("border_gap", pnt(PropType::Vec2)),
    // RFC-0001 §3.1: the `DecoratedBox` pipeline's declared remit includes
    // gradients. `gradient` is a named tuple (validated at lower time, like
    // `shadow`); `gradient_offset` is an ordinary number, so it animates through
    // the RFC-0010/RFC-0025 chokepoints for free.
    ("gradient", pnt(PropType::Str)),
    ("gradient_offset", pnt(PropType::Float)),
];
/// Paint-time transform props (RFC-0011). `opacity` is deliberately **not**
/// repeated here, it already lives in [`DECORATION`] and is wired end to
/// end (a non-1.0 `opacity` already promotes a box to the `DecoratedBox`
/// pipeline); this group is only the four props that are new with this RFC.
///
/// Attached everywhere [`DECORATION`] is (every intrinsic sharing the
/// generic container/`Box` render path: `Box`/`Column`/`Row`/`Button`/
/// `TextField`/`Toggle`/`Slider`/`ScrollView`) and to `Text`, whose scale
/// and translate are baked into its anchor and font size and whose rotation
/// goes through a rotated group. Not `Image`, whose sampler primitive has no
/// `Transform` field yet (see the RFC-0011 engine-slice decision log).
const TRANSFORM: &[(&str, PropDef)] = &[
    ("translate", pnt(PropType::Vec2)),
    ("scale", pnt(PropType::Vec2)),
    ("rotate", pnt(PropType::Angle)),
    ("origin", pnt(PropType::Vec2)),
];
/// Paint-time visual effects (RFC-0023). Like [`TRANSFORM`], these are
/// paint-only: they never affect layout. `ripple` is the Material ink reveal,
/// setting it (a colour) enables the effect; `ripple_active` is the boolean
/// trigger (typically flipped by an `on pressed { … }` state block);
/// `ripple_radius` overrides the auto max radius (distance from the tap point
/// to the farthest element corner) and `ripple_duration` the 300 ms default
/// fade-out. `blur` is the iOS frosted-glass backdrop blur (logical px,
/// clamped to 40, `0` disables); `backdrop_tint` blends a colour over the
/// blurred sample (with `blur`, the vibrancy pair; alone, a plain translucent
/// wash); `refract` bends what is behind at the edge, as thick glass does (px,
/// with or without `blur`); `blur_saturation` is the vibrancy saturation boost (default 1.8)
/// and `blur_quality` the tier override (`auto`/`high`/`low`). Attached
/// everywhere [`DECORATION`] is on the box render path, effects composite
/// against an element's background, so they follow the same prop surface.
/// `blur_quality` tokens (RFC-0023 resolved question "blur quality tiers").
/// The kernel is always the separable Gaussian; the tiers pick the base
/// resolution: `auto` probes the GPU at startup (0.5× on capable adapters,
/// 0.25× on software ones), `high` forces the finest 0.75×, `low` the
/// cheapest 0.25×.
const BLUR_QUALITY: &[&str] = &["auto", "high", "low"];
/// How a `light` sits on an edge: all of it lit and hottest at the two corners
/// that face the light, or clear glass that shows it at those corners only.
const LIGHT_LOOK: &[&str] = &["lit", "clear"];
const EFFECTS: &[(&str, PropDef)] = &[
    ("ripple", pnt(PropType::Color)),
    ("ripple_active", pnt(PropType::Bool)),
    ("ripple_radius", pnt(PropType::Float)),
    ("ripple_duration", pnt(PropType::Int)),
    ("blur", pnt(PropType::Float)),
    ("refract", pnt(PropType::Float)),
    ("backdrop_tint", pnt(PropType::Color)),
    ("blur_saturation", pnt(PropType::Float)),
    ("blur_quality", pnt(PropType::Enum(BLUR_QUALITY))),
    ("light", pnt(PropType::Color)),
    ("light_halo", pnt(PropType::Color)),
    ("light_look", pnt(PropType::Enum(LIGHT_LOOK))),
    ("light_rest", pnt(PropType::Float)),
    ("light_at", pnt(PropType::Vec2)),
    ("light_reach", pnt(PropType::Vec2)),
    ("hand_light", pnt(PropType::Bool)),
    ("aurora", pnt(PropType::Bool)),
    ("aurora_light", pnt(PropType::Int)),
];
/// Whether the property `name` draws something of the element's own, over or
/// under what is inside it. How opaque or how round it is does not.
pub(crate) fn draws_itself(name: &str) -> bool {
    !matches!(name, "opacity" | "radius")
        && DECORATION
            .iter()
            .chain(EFFECTS)
            .any(|(property, _)| *property == name)
}

/// The text properties that reach nothing but a `Button`'s label. `align` and
/// `wrap` arrange the button's own content as well.
const LABEL_PROPS: &[&str] = &["typo", "color", "size", "weight", "font", "variations"];

const TEXT_PROPS: &[(&str, PropDef)] = &[
    ("typo", lay(PropType::Typo)),
    ("color", pnt(PropType::Color)),
    ("size", lay(PropType::Int)),
    // RFC-0034: the four keywords stay as aliases for 100/400/500/700, and a
    // numeric value addresses the CSS axis directly, which is what a variable
    // font's `wght` takes and how designers already write it.
    // Layout class, not paint: the weight changes the shaped width, so a
    // heading that gets heavier gets wider and its box has to be recomputed.
    // It was paint-class while it did nothing at all, which was harmless then
    // and would now be a lie any relayout gate built on this would believe.
    ("weight", lay(PropType::WeightAxis)),
    // RFC-0034: selects one of the families declared in `[assets.fonts]`.
    // Layout class for the same reason `weight` is: two faces set the same
    // string to different widths, so a heading that changes face changes the
    // box it needs.
    ("font", lay(PropType::FontFamily)),
    // RFC-0054: variable-font axes beyond `wght`. Paint class: the rasteriser
    // draws them and the line is not re-measured, so animating one never
    // touches layout.
    ("variations", pnt(PropType::Variations)),
    ("align", lay(PropType::Enum(ALIGN))),
    ("wrap", lay(PropType::Bool)),
];
/// RFC-0064: the cap on a `Text`'s lines and what the cut looks like.
const OVERFLOW: &[&str] = &["ellipsis", "clip"];

const POINTER_EVENTS: &[&str] = &[
    "tap",
    "click", // alias of "tap" (RFC-0012 §A)
    "pointer_down",
    "pointer_up",
    "pointer_move",
    "pointer_enter",
    "pointer_exit",
    // RFC-0066 §5: `pointer_leave` is `pointer_exit` by the name that pairs
    // with `pointer_enter`; `focus_in` and `focus_out` are the same crossings
    // for keyboard focus. All four are about the element and what is inside it.
    "pointer_leave",
    "focus_in",
    "focus_out",
    "hover",
    "long_press",
    "double_tap",
    "secondary",
    "wheel",
    // RFC-0073 §3: trackpad gestures, on any element, like the wheel.
    "pinch",
    "rotate",
    "swipe",
    "smart_zoom",
    // RFC-0063: a press that has moved past the tap slop, delivered to the
    // element it began on.
    "drag_start",
    "drag",
    "drag_end",
    // RFC-0073 §2: what a drop does over an element that accepts it.
    "drag_over",
    "drag_leave",
    "drop",
    // `focus =>`/`blur =>` sugar (RFC-0012 S2) makes *any* interactive
    // element focusable on demand (`register_focusable` creates a fresh
    // internal `focused_sig` when `focused:` wasn't given), so, unlike
    // `key_down`/`key_up` below, these aren't gated behind an intrinsic's
    // *default* focusability.
    "focus",
    "blur",
];
const KEY_EVENTS: &[&str] = &["key_down", "key_up", "chord"];

/// The words of a `CodeEditor`'s `caret_shape`.
pub(crate) const CARET_SHAPES: &[&str] = &["bar", "block", "underline", "hollow"];
/// The words of its `whitespace`.
pub(crate) const WHITESPACE: &[&str] = &["none", "selection", "trailing", "boundary", "all"];
/// The words of its `scroll_past`.
pub(crate) const SCROLL_PAST: &[&str] = &["none", "margin", "page"];
/// The words of its `scrollbar_shown`.
pub(crate) const SCROLLBAR_SHOWN: &[&str] = &["always", "auto", "never"];
/// The words of its `wrap_lines`.
pub(crate) const WRAP_LINES: &[&str] = &["none", "edge", "column", "bounded"];
/// The words of its `wrap_indent`.
pub(crate) const WRAP_INDENT: &[&str] = &["none", "same", "more"];
/// The words of its `marks`.
pub(crate) const MARKS: &[&str] = &["none", "error", "warning", "info"];

/// What a person chooses of a `CodeEditor` (RFC-0087): how it looks and how it
/// scrolls, none of which changes the document.
const CODE_CHOICES: &[(&str, PropType)] = &[
    ("relative_numbers", PropType::Bool),
    ("number_digits", PropType::Int),
    ("gutter_line", PropType::Color),
    ("caret_shape", PropType::Enum(CARET_SHAPES)),
    ("caret_blink", PropType::Bool),
    ("caret_glide", PropType::Bool),
    ("guides", PropType::Color),
    ("guide_active", PropType::Color),
    ("guide_width", PropType::Float),
    ("guide_active_width", PropType::Float),
    ("guide_colors", PropType::List),
    ("bracket_colors", PropType::List),
    ("whitespace", PropType::Enum(WHITESPACE)),
    ("whitespace_color", PropType::Color),
    ("space_mark", PropType::Str),
    ("tab_mark", PropType::Str),
    ("rulers", PropType::List),
    ("ruler_color", PropType::Color),
    ("selection_radius", PropType::Float),
    ("same", PropType::Color),
    ("scroll_past", PropType::Enum(SCROLL_PAST)),
    ("margin_lines", PropType::Int),
    ("margin_columns", PropType::Int),
    ("scroll_speed", PropType::Float),
    ("scroll_speed_alt", PropType::Float),
    ("scrollbar_shown", PropType::Enum(SCROLLBAR_SHOWN)),
    ("scrollbar_marks", PropType::List),
    ("wrap_lines", PropType::Enum(WRAP_LINES)),
    ("wrap_column", PropType::Int),
    ("wrap_indent", PropType::Enum(WRAP_INDENT)),
    ("minimap", PropType::Int),
    ("marks", PropType::Enum(MARKS)),
    ("mark_text", PropType::Bool),
    ("drag_text", PropType::Bool),
    ("place_lines", PropType::List),
];

/// The names a `CodeEditor`'s `syntax:` gives colours to: the kinds of
/// [`crate::highlight::Kind`], in its order (RFC-0079).
pub const SYNTAX_KINDS: &[&str] = &[
    "keyword", "type", "function", "variable", "property", "string", "number", "operator",
    "comment", "class", "event",
];

/// The accepted vocabulary of one intrinsic.
#[derive(Clone)]
pub struct Intrinsic<'a> {
    /// Number of positional `(...)` content arguments.
    pub arity: usize,
    /// The content type, when `arity > 0`.
    pub content: Option<PropType>,
    /// Whether the intrinsic accepts a `{ … }` children block.
    pub children: bool,
    /// Whether the intrinsic is focusable by default.
    pub focusable: bool,
    /// Whether attaching a pointer/keyboard listener registers a hit rect.
    pub interactive: bool,
    props: HashMap<&'a str, PropDef>,
    events: HashSet<&'a str>,
}

impl<'a> Intrinsic<'a> {
    /// Returns the type of property `name`, if recognized.
    #[must_use]
    pub fn property_type(&self, name: &str) -> Option<PropType> {
        self.props.get(name).map(|d| d.ty)
    }

    /// Returns which half of the frame property `name` can change
    /// (RFC-0032 §R2), if recognized.
    #[must_use]
    pub fn property_class(&self, name: &str) -> Option<AttrClass> {
        self.props.get(name).map(|d| d.class)
    }

    /// Returns `true` if `name` is a recognized event.
    #[must_use]
    pub fn has_event(&self, name: &str) -> bool {
        self.events.contains(name)
    }

    /// Returns an iterator over all recognized property names and their types.
    pub fn properties(&self) -> impl Iterator<Item = (&'a str, PropType)> + '_ {
        self.props.iter().map(|(&k, v)| (k, v.ty))
    }

    /// Returns an iterator over all recognized event names.
    pub fn events(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.events.iter().copied()
    }
}

fn props_from(groups: &[&[(&'static str, PropDef)]]) -> HashMap<&'static str, PropDef> {
    let mut m = HashMap::new();
    for g in groups {
        for &(k, v) in *g {
            m.insert(k, v);
        }
    }
    add_universal(&mut m);
    m
}

/// The props every element takes, whatever it is.
///
/// Also called by the intrinsics that build their prop table by hand
/// (`VectorIcon`, `Canvas`, `Overlay`), so none of them can be the one element
/// that lacks a name for a screen reader.
fn add_universal(m: &mut HashMap<&'static str, PropDef>) {
    // A style class can carry anything, so it is classified by its most
    // consequential possibility rather than its most common one.
    m.insert("style", lay(PropType::Class));
    // RFC-0024: `selected`/`invalid` are universal opt-in pseudo-state props,
    // any element can drive the `selected`/`invalid` style states (nav items,
    // tabs, chips, form fields).
    m.insert("selected", pnt(PropType::Bool));
    m.insert("invalid", pnt(PropType::Bool));
    // RFC-0042: what a screen reader calls the element when its own text
    // does not say, and a way to take decoration out of the tree. Paint
    // class: neither moves anything, and the tree is rebuilt from them each
    // frame an assistive technology is listening.
    m.insert("a11y_label", pnt(PropType::Str));
    m.insert("a11y_hidden", pnt(PropType::Bool));
    // RFC-0052: what a control built from a `Box` says it is, and its state.
    // Paint class like the two above. The role is a closed keyword set, so
    // a misspelling is a check error with the closest word.
    m.insert("a11y_role", pnt(PropType::Enum(&AccessRole::KEYWORDS)));
    m.insert("a11y_value", pnt(PropType::Str));
    // RFC-0063: what a reader says after the name, a field's supporting or
    // error text.
    m.insert("a11y_description", pnt(PropType::Str));
    // RFC-0066 §4: whether a change is announced, what describes the element,
    // and the range of a value. Paint class like the rest: nothing here moves
    // anything.
    m.insert("a11y_live", pnt(PropType::Enum(A11Y_LIVE)));
    m.insert("a11y_described_by", pnt(PropType::Str));
    for range in ["a11y_value_min", "a11y_value_max", "a11y_value_step"] {
        m.insert(range, pnt(PropType::Float));
    }
    // RFC-0066 §1 and §5: the element focus goes to when its overlay opens, and
    // an element the pointer passes through.
    m.insert("autofocus", pnt(PropType::Bool));
    m.insert("interactive", pnt(PropType::Bool));
    // RFC-0073 §4: pointer cursor shape for this element and its descendants.
    m.insert(
        "cursor",
        pnt(PropType::Enum(&byard_core::CursorIcon::KEYWORDS)),
    );
    // RFC-0073 §2: what an element takes from a drop, and what it offers to
    // drag out. Paint class: neither moves anything.
    m.insert("drop_accept", pnt(PropType::List));
    m.insert("drag_out", pnt(PropType::Str));
    // RFC-0073 §1: a press that starts here, and is not taken by an element
    // inside it, moves the window.
    m.insert("drag_region", pnt(PropType::Bool));
    for flag in [
        "a11y_checked",
        "a11y_mixed",
        "a11y_selected",
        "a11y_expanded",
        "a11y_disabled",
    ] {
        m.insert(flag, pnt(PropType::Bool));
    }
}

fn events_from(focusable: bool, extra: &[&'static str]) -> HashSet<&'static str> {
    let mut s: HashSet<&'static str> = POINTER_EVENTS.iter().copied().collect();
    if focusable {
        s.extend(KEY_EVENTS.iter().copied());
    }
    s.extend(extra.iter().copied());
    s
}

/// Whether a role puts an element with a `tap` into the Tab order (RFC-0052
/// §2): the roles marked "focus implied".
#[must_use]
pub fn role_implies_focus(role: AccessRole) -> bool {
    matches!(
        role,
        AccessRole::Button
            | AccessRole::ToggleButton
            | AccessRole::Switch
            | AccessRole::CheckBox
            | AccessRole::RadioButton
            | AccessRole::Tab
            | AccessRole::MenuItem
            | AccessRole::Link
            // RFC-0067: a cell of a grid is pressed and reached as a tab is.
            | AccessRole::GridCell
            // A list item you can tap opens something, as a row in a settings
            // list does; one without a `tap` stays out, like the others.
            | AccessRole::ListItem
    )
}

/// The words `a11y_live:` takes (RFC-0066 §4).
const A11Y_LIVE: &[&str] = &["polite", "assertive", "off"];

/// Whether an `a11y_role:` value can be a role that implies focus. A keyword
/// is read as it is; a `?:` counts if either branch can be one; anything the
/// checker cannot read (a `let`, a parameter) is given the benefit of the
/// doubt, as the run-time rule decides it (RFC-0063 §1).
fn role_value_may_take_focus(value: &Expr) -> bool {
    let word = match value {
        Expr::Ident(sym, _) => Some(sym.as_str()),
        Expr::StrLit(parts, _) => match parts.as_slice() {
            [StrPart::Text(s)] => Some(s.as_str()),
            _ => return true,
        },
        Expr::Ternary { then, els, .. } => {
            return role_value_may_take_focus(then) || role_value_may_take_focus(els);
        }
        _ => return true,
    };
    // A bare word that is no role is reported on its own; here it is just not
    // one that takes focus. A name the program binds is a value.
    word.and_then(AccessRole::from_keyword)
        .is_some_and(role_implies_focus)
}

/// Whether an `a11y_role:` value can be a role with a value that has a range:
/// a `slider`, a `spin_button` or a `progress_bar`. As [`role_value_may_take_focus`], a value the
/// checker cannot read is given the benefit of the doubt.
fn role_value_may_have_range(value: &Expr) -> bool {
    let word = match value {
        Expr::Ident(sym, _) => Some(sym.as_str()),
        Expr::StrLit(parts, _) => match parts.as_slice() {
            [StrPart::Text(s)] => Some(s.as_str()),
            _ => return true,
        },
        Expr::Ternary { then, els, .. } => {
            return role_value_may_have_range(then) || role_value_may_have_range(els);
        }
        _ => return true,
    };
    // A word that is no keyword is a name the program binds, or is reported on
    // its own; it is not this check's to refuse.
    word.and_then(AccessRole::from_keyword).is_none_or(|r| {
        matches!(
            r,
            AccessRole::Slider | AccessRole::ProgressBar | AccessRole::SpinButton
        )
    })
}

/// Whether the attributes make the element a stop in the Tab order, so that
/// the keyboard reaches it and `key_down`/`key_up` can ever run (RFC-0063 §1):
/// a `focus` or `blur` handler, a `focused:` binding, or a `tap` with a role
/// that implies focus.
fn focus_reachable(attrs: &[Attr]) -> bool {
    let mut tap = false;
    let mut role_focus = false;
    for a in attrs {
        match &a.kind {
            AttrKind::Event { .. } => match a.name.as_str() {
                "focus" | "blur" => return true,
                "tap" | "click" => tap = true,
                _ => {}
            },
            AttrKind::Prop { value } => match a.name.as_str() {
                "focused" => return true,
                "a11y_role" => role_focus = role_value_may_take_focus(value),
                _ => {}
            },
            AttrKind::Spread { .. } => {}
        }
    }
    tap && role_focus
}

/// Parses a `Grid` `columns:`/`rows:` template string (RFC-0018) into engine
/// grid tracks. Accepted, whitespace-separated: `Nfr` (flexible fraction), a
/// bare number (fixed logical px), `auto`, and `repeat(N, <track>)` (expanded to
/// `N` copies of a single inner track). Returns `None` on any malformed token or
/// an empty template, the caller turns that into a
/// [`CompileError::InvalidGridTemplate`].
///
/// [`CompileError::InvalidGridTemplate`]: crate::diagnostics::CompileError::InvalidGridTemplate
#[must_use]
pub fn parse_grid_template(s: &str) -> Option<Vec<byard_core::atlas::GridTrack>> {
    let mut out = Vec::new();
    let mut rest = s.trim();
    while !rest.is_empty() {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if let Some(after) = rest.strip_prefix("repeat(") {
            let close = after.find(')')?;
            let inner = &after[..close];
            rest = &after[close + 1..];
            let (count_s, track_s) = inner.split_once(',')?;
            let count: usize = count_s.trim().parse().ok()?;
            if count == 0 {
                return None;
            }
            let track = parse_grid_track(track_s.trim())?;
            for _ in 0..count {
                out.push(track);
            }
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let (tok, tail) = rest.split_at(end);
            rest = tail;
            out.push(parse_grid_track(tok)?);
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

/// Parses one grid track token (`1fr`, `100`, `auto`), the leaf of
/// [`parse_grid_template`].
fn parse_grid_track(t: &str) -> Option<byard_core::atlas::GridTrack> {
    use byard_core::atlas::GridTrack;
    if t == "auto" {
        return Some(GridTrack::Auto);
    }
    if let Some(fr) = t.strip_suffix("fr") {
        return fr.trim().parse::<f32>().ok().map(GridTrack::Fr);
    }
    t.parse::<f32>().ok().map(GridTrack::Px)
}

/// The type a native or platform property has in Byld.
pub(crate) fn native_value_type(ty: byard_core::render::NativePropType) -> PropType {
    use byard_core::render::NativePropType as N;
    match ty {
        N::Int => PropType::Int,
        N::Float => PropType::Float,
        N::Bool => PropType::Bool,
        N::Str => PropType::Str,
        N::Color => PropType::Color,
        N::Vec2 => PropType::Vec2,
        N::Floats | N::Strs => PropType::List,
    }
}

/// A contract resolved at lowering. Linked views borrow static metadata,
/// while stand-ins share the manifest entry with their element.
#[derive(Debug)]
pub(crate) enum Contract {
    Linked {
        props: &'static [byard_core::render::NativeProp],
        events: &'static [&'static str],
        commands: &'static [byard_core::render::NativeCommand],
        platform: bool,
    },
    Declared(crate::resolve::ViewDeclaration),
}

pub(crate) struct Property<'a> {
    pub(crate) name: &'a str,
    pub(crate) ty: byard_core::render::NativePropType,
}

impl Contract {
    pub(crate) fn linked(name: &str) -> Option<Self> {
        if let Some(i) = byard_core::render::platform::info(name) {
            return Some(Self::Linked {
                props: i.props,
                events: i.events,
                commands: i.commands,
                platform: true,
            });
        }
        byard_core::render::registry::info(name).map(|i| Self::Linked {
            props: i.props,
            events: i.events,
            commands: i.commands,
            platform: false,
        })
    }

    pub(crate) fn of(el: &ElementNode) -> Option<Self> {
        Self::resolve(el.name.as_str(), el.declaration.as_ref())
    }

    /// The contract of `name`, whose project declares `declaration`. A linked
    /// view wins here too: it may have been registered after the project was
    /// read.
    pub(crate) fn resolve(
        name: &str,
        declaration: Option<&crate::resolve::ViewDeclaration>,
    ) -> Option<Self> {
        Self::linked(name).or_else(|| declaration.map(|d| Self::Declared(std::sync::Arc::clone(d))))
    }

    pub(crate) fn platform(&self) -> bool {
        match self {
            Self::Linked { platform, .. } => *platform,
            Self::Declared(d) => d.platform,
        }
    }

    pub(crate) fn props(&self) -> impl Iterator<Item = Property<'_>> {
        let (linked, declared) = match self {
            Self::Linked { props, .. } => (*props, [].as_slice()),
            Self::Declared(d) => ([].as_slice(), d.props.as_slice()),
        };
        linked
            .iter()
            .map(|p| Property {
                name: p.name,
                ty: p.ty,
            })
            .chain(declared.iter().map(|p| Property {
                name: &p.name,
                ty: p.ty,
            }))
    }

    pub(crate) fn events(&self) -> impl Iterator<Item = &str> {
        let (linked, declared) = match self {
            Self::Linked { events, .. } => (*events, [].as_slice()),
            Self::Declared(d) => ([].as_slice(), d.events.as_slice()),
        };
        linked
            .iter()
            .copied()
            .chain(declared.iter().map(String::as_str))
    }

    pub(crate) fn commands(
        &self,
    ) -> impl Iterator<Item = (&str, &[byard_core::render::NativePropType])> {
        let (linked, declared) = match self {
            Self::Linked { commands, .. } => (*commands, [].as_slice()),
            Self::Declared(d) => ([].as_slice(), d.commands.as_slice()),
        };
        linked.iter().map(|c| (c.name, c.args)).chain(
            declared
                .iter()
                .map(|c| (c.name.as_str(), c.args.as_slice())),
        )
    }
}

fn declared_view<'a>(
    declared: impl Iterator<Item = (&'a str, byard_core::render::NativePropType, bool)>,
    extra: impl Iterator<Item = &'a str>,
) -> Intrinsic<'a> {
    let mut events = events_from(false, &[]);
    events.extend(extra);
    let mut props = props_from(&[LAYOUT, DECORATION, EFFECTS, TRANSFORM]);
    for (name, ty, layout) in declared {
        let ty = native_value_type(ty);
        props.insert(
            name,
            PropDef {
                ty,
                class: if layout {
                    AttrClass::Layout
                } else {
                    AttrClass::Paint
                },
            },
        );
    }
    if props.contains_key("focusable") {
        props.insert("focused", pnt(PropType::Bool));
    }
    Intrinsic {
        arity: 0,
        content: None,
        children: false,
        focusable: false,
        interactive: true,
        props,
        events,
    }
}

impl crate::resolve::NativeViewDecl {
    /// The properties and events offered by this declaration.
    pub fn intrinsic(&self) -> Intrinsic<'_> {
        declared_view(
            self.props.iter().map(|p| (p.name.as_str(), p.ty, p.layout)),
            self.events.iter().map(String::as_str),
        )
    }
}

impl ElementNode {
    /// The element vocabulary in the project where it was parsed.
    pub fn intrinsic(&self) -> Option<Cow<'_, Intrinsic<'_>>> {
        if let Some(declared) = &self.declaration
            && Contract::linked(self.name.as_str()).is_none()
        {
            return Some(Cow::Owned(declared.intrinsic()));
        }
        Some(match lookup_shared(self.name.as_str())? {
            Cow::Borrowed(info) => Cow::Borrowed(info),
            Cow::Owned(info) => Cow::Owned(info),
        })
    }
}

/// Looks up a name in a project, including names still being typed.
pub fn lookup_in<'a>(
    views: &'a [crate::resolve::ViewDeclaration],
    name: &str,
) -> Option<Intrinsic<'a>> {
    crate::resolve::declaration(views, name)
        .map(|d| d.intrinsic())
        .or_else(|| lookup(name))
}

/// Looks up the intrinsic named `name` (RFC-0005 §4 table), or the native or
/// platform view registered under it (RFC-0039, RFC-0069 §2).
#[must_use]
pub fn lookup(name: &str) -> Option<Intrinsic<'static>> {
    lookup_shared(name).map(Cow::into_owned)
}

/// Only built-ins have a fixed definition. Keep one table per used name,
/// while still consulting both live registries first on every lookup.
pub(crate) fn lookup_shared(name: &str) -> Option<Cow<'static, Intrinsic<'static>>> {
    static BUILTINS: [OnceLock<Option<Intrinsic<'static>>>; INTRINSIC_NAMES.len()] =
        [const { OnceLock::new() }; INTRINSIC_NAMES.len()];
    if let Some(Contract::Linked { props, events, .. }) = Contract::linked(name) {
        return Some(Cow::Owned(declared_view(
            props.iter().map(|p| (p.name, p.ty, p.layout)),
            events.iter().copied(),
        )));
    }
    let slot = INTRINSIC_NAMES.iter().position(|&n| n == name)?;
    BUILTINS[slot]
        .get_or_init(|| lookup_intrinsic(name))
        .as_ref()
        .map(Cow::Borrowed)
}

/// The built-in half of [`lookup`].
#[must_use]
fn lookup_intrinsic(name: &str) -> Option<Intrinsic<'static>> {
    let container = |dir_default: bool| {
        let mut props = props_from(&[LAYOUT, BASIS, DECORATION, EFFECTS, TRANSFORM]);
        if dir_default {
            props.insert("direction", lay(PropType::Enum(DIRECTION)));
        }
        props.insert("focused", pnt(PropType::Bool));
        props.insert("disabled", pnt(PropType::Bool));
        // RFC-0084: the fillet radius this container joins its children's
        // backgrounds with. Paint-class, like `radius`: the children are laid
        // out exactly as they would be unfused, and a `fuse` that animates
        // never marks the layout tree.
        props.insert("fuse", pnt(PropType::Float));
        // RFC-0017: a child of an `Overlay` may carry an `anchor` placing it
        // within the viewport. Harmless outside an overlay (no-op in normal
        // flow), so it lives on every container rather than a special case.
        props.insert("anchor", lay(PropType::Enum(ANCHOR)));
        // RFC-0036: element-relative anchoring, the other half of the same
        // placement story. `anchor_to` names an element tagged `as <name>`
        // earlier in the view; the rest say where against it.
        //
        // Spelled `anchor_edge`/`anchor_align`/`anchor_gap` rather than the
        // RFC's bare `edge`/`align`/`gap`, because `align` and `gap` are
        // already layout properties on every container and a second meaning
        // for them would be decided by whether an overlay happened to be the
        // parent: the kind of context-dependence this catalogue exists to
        // prevent.
        props.insert("anchor_to", lay(PropType::Str));
        props.insert("anchor_edge", lay(PropType::Enum(ANCHOR_EDGE)));
        props.insert("anchor_align", lay(PropType::Enum(ANCHOR_ALIGN)));
        props.insert("anchor_gap", lay(PropType::Len));
        props.insert("anchor_flip", lay(PropType::Bool));
        // RFC-0017 §Positioning: an absolute `(x, y)` offset from the
        // viewport's top-left. Spelled `at:` rather than overloading
        // `anchor_to:` with a pair, because `anchor_to` names an element and
        // is compile-checked against `as` tags, and a property whose *type*
        // decides which of two unrelated behaviours you get is a property
        // people get wrong.
        props.insert("at", lay(PropType::Vec2));
        // RFC-0018: grid child-placement props. Valid on any container child of a
        // `Grid`; harmless (no-op) outside a grid, like `anchor`, so they live on
        // every container rather than being special-cased.
        props.insert("col", lay(PropType::Int));
        props.insert("row", lay(PropType::Int));
        props.insert("col_span", lay(PropType::Int));
        props.insert("row_span", lay(PropType::Int));
        Intrinsic {
            arity: 0,
            content: None,
            children: true,
            focusable: false,
            interactive: true,
            props,
            // RFC-0036: an anchored overlay child may carry `dismiss =>`,
            // which fires on a press outside both it and its anchor. Named
            // like RFC-0017's modal dismissal because it is the same intent,
            // and implemented differently because a dropdown must not swallow
            // the events of the page beneath it. Harmless on a container that
            // anchors to nothing, which the checker reports rather than
            // silently ignoring.
            events: events_from(false, &["dismiss"]),
        }
    };
    Some(match name {
        "Box" => container(true),
        "Column" => container(false),
        // RFC-0064: only a row wraps, and `row_gap` is the space between its
        // lines.
        "Row" => {
            let mut row = container(false);
            row.props.insert("wrap", lay(PropType::Bool));
            row.props.insert("row_gap", lay(PropType::Int));
            row
        }
        "Spacer" => Intrinsic {
            arity: 0,
            content: None,
            children: false,
            focusable: false,
            interactive: false,
            props: props_from(&[&[
                ("grow", lay(PropType::Float)),
                ("basis", lay(PropType::Int)),
            ]]),
            events: HashSet::new(),
        },
        "Text" => Intrinsic {
            arity: 1,
            content: Some(PropType::Str),
            children: false,
            focusable: false,
            interactive: true,
            props: props_from(&[
                TEXT_PROPS,
                TRANSFORM,
                // The layout attributes of a leaf in a `Row` or `Column`:
                // size, spacing and flex share. `gap`, `align` and `justify`
                // are about children, which a `Text` has none of.
                &[
                    ("width", lay(PropType::Int)),
                    ("height", lay(PropType::Int)),
                    ("min_width", lay(PropType::Int)),
                    ("max_width", lay(PropType::Int)),
                    ("min_height", lay(PropType::Int)),
                    ("max_height", lay(PropType::Int)),
                    ("max_lines", lay(PropType::Int)),
                    ("overflow", pnt(PropType::Enum(OVERFLOW))),
                    ("opacity", pnt(PropType::Float)),
                    ("basis", lay(PropType::Int)),
                    ("p", lay(PropType::Len)),
                    ("m", lay(PropType::Len)),
                    ("pt", lay(PropType::Len)),
                    ("pr", lay(PropType::Len)),
                    ("pb", lay(PropType::Len)),
                    ("pl", lay(PropType::Len)),
                    ("mx", lay(PropType::Len)),
                    ("my", lay(PropType::Len)),
                    ("mt", lay(PropType::Len)),
                    ("mr", lay(PropType::Len)),
                    ("mb", lay(PropType::Len)),
                    ("ml", lay(PropType::Len)),
                    ("grow", lay(PropType::Float)),
                    ("shrink", lay(PropType::Int)),
                    ("align_self", lay(PropType::Enum(ALIGN))),
                    // A background behind the words, inside the text's box
                    // and its `p`, with rounded corners: a label that sits
                    // over a border needs one.
                    ("bg", pnt(PropType::Color)),
                    ("radius", pnt(PropType::Len)),
                    // Whether it can be selected and copied, and the colour
                    // behind what is.
                    ("selectable", pnt(PropType::Bool)),
                    ("selection", pnt(PropType::Color)),
                ],
            ]),
            events: events_from(false, &[]),
        },
        "Button" => {
            let mut props =
                props_from(&[LAYOUT, BASIS, DECORATION, EFFECTS, TEXT_PROPS, TRANSFORM]);
            props.insert("focused", pnt(PropType::Bool));
            props.insert("disabled", pnt(PropType::Bool));
            Intrinsic {
                // A label, or children in its place (checked by
                // `validate_element_in`).
                arity: 1,
                content: Some(PropType::Str),
                children: true,
                focusable: true,
                interactive: true,
                props,
                events: events_from(true, &[]),
            }
        }
        "TextField" => {
            let mut props = props_from(&[LAYOUT, DECORATION, EFFECTS, TEXT_PROPS, TRANSFORM]);
            props.insert("placeholder", lay(PropType::Str));
            // The words in place of a value; unwritten, `color` fainter.
            props.insert("placeholder_color", pnt(PropType::Color));
            // RFC-0064: more than one line. `lines` is a fixed count; the
            // other two let the field grow with its content between them.
            for k in ["lines", "min_lines", "max_lines"] {
                props.insert(k, lay(PropType::Int));
            }
            props.insert("value", lay(PropType::Str));
            props.insert("bind", lay(PropType::Str));
            props.insert("focused", pnt(PropType::Bool));
            props.insert("disabled", pnt(PropType::Bool));
            // RFC-0041 §6: the colour a selection is painted in, where the
            // theme's `primary` at 30 % is not wanted.
            props.insert("selection", pnt(PropType::Color));
            // The line along the bottom edge while the field has focus:
            // `line` (the default) or `none`, for a field whose design draws
            // its own indicator.
            props.insert("indicator", pnt(PropType::Enum(&["line", "none"])));
            // Draws the value as dots and keeps it from the clipboard, screen
            // readers and the input method.
            props.insert("secret", lay(PropType::Bool));
            // Where the caret is, or where what is selected begins and where
            // the caret is at its end: read from a `var`, and written to it.
            props.insert("caret", pnt(PropType::Vec2));
            // RFC-0067: where the text sits in the content box.
            props.insert(
                "text_align",
                pnt(PropType::Enum(&["start", "center", "end"])),
            );
            Intrinsic {
                arity: 0,
                content: None,
                children: false,
                focusable: true,
                interactive: true,
                props,
                events: events_from(true, &["change", "input", "submit", "text_input"]),
            }
        }
        // RFC-0079: a document of the app's `Documents`, edited as code.
        "CodeEditor" => {
            let mut props = props_from(&[LAYOUT, BASIS, DECORATION, TEXT_PROPS]);
            props.insert("document", pnt(PropType::Str));
            props.insert("syntax", pnt(PropType::Palette(SYNTAX_KINDS)));
            props.insert("line_height", lay(PropType::Float));
            props.insert("line_numbers", pnt(PropType::Bool));
            props.insert("gutter", pnt(PropType::Color));
            props.insert("gutter_active", pnt(PropType::Color));
            props.insert("gutter_space", pnt(PropType::Float));
            props.insert("current_line", pnt(PropType::Color));
            props.insert("selection", pnt(PropType::Color));
            props.insert("caret_color", pnt(PropType::Color));
            props.insert("found", pnt(PropType::Color));
            props.insert("found_current", pnt(PropType::Color));
            props.insert("error_color", pnt(PropType::Color));
            props.insert("warning_color", pnt(PropType::Color));
            props.insert("info_color", pnt(PropType::Color));
            props.insert("scrollbar", pnt(PropType::Color));
            props.insert("sticky_lines", pnt(PropType::Int));
            props.insert("sticky_bg", pnt(PropType::Color));
            props.insert("read_only", pnt(PropType::Bool));
            props.insert("completing", pnt(PropType::Bool));
            props.insert("focused", pnt(PropType::Bool));
            props.insert("disabled", pnt(PropType::Bool));
            // RFC-0087: what a person chooses of an editor.
            props.extend(CODE_CHOICES.iter().map(|(name, ty)| (*name, pnt(*ty))));
            Intrinsic {
                arity: 0,
                content: None,
                children: false,
                focusable: true,
                interactive: true,
                props,
                events: events_from(
                    true,
                    &[
                        "change",
                        "caret",
                        "scroll",
                        "hover_at",
                        "navigate",
                        "gutter_tap",
                        "zoom",
                        "text_input",
                    ],
                ),
            }
        }
        "Toggle" => {
            let mut props = props_from(&[LAYOUT, DECORATION, EFFECTS, TRANSFORM]);
            props.insert("value", lay(PropType::Bool));
            props.insert("bind", lay(PropType::Bool));
            props.insert("focused", pnt(PropType::Bool));
            props.insert("disabled", pnt(PropType::Bool));
            Intrinsic {
                arity: 0,
                content: None,
                children: false,
                focusable: true,
                interactive: true,
                props,
                events: events_from(true, &["change"]),
            }
        }
        "Slider" => {
            let mut props = props_from(&[LAYOUT, DECORATION, EFFECTS, TRANSFORM]);
            for k in ["min", "max", "step"] {
                props.insert(k, pnt(PropType::Float));
            }
            props.insert("value", lay(PropType::Float));
            props.insert("bind", lay(PropType::Float));
            props.insert("focused", pnt(PropType::Bool));
            props.insert("disabled", pnt(PropType::Bool));
            Intrinsic {
                arity: 0,
                content: None,
                children: false,
                focusable: true,
                interactive: true,
                props,
                events: events_from(true, &["change"]),
            }
        }
        // RFC-0018: `Checkbox`, a boolean toggle with a distinct square
        // identity from `Toggle`. Reflected two-way `value: Bool` (or `bind:`);
        // `true` = checked. `indeterminate: Bool` renders the mixed-state dash.
        // Focusable by default (Space toggles). Fires `change` on flip. Owns its
        // visuals (square container + engine-drawn checkmark), so `bg` is the
        // checked accent, not a full-rect slab, mirrors `Toggle`'s model.
        "Checkbox" => {
            let mut props = props_from(&[LAYOUT, DECORATION, EFFECTS, TRANSFORM]);
            props.insert("value", lay(PropType::Bool));
            props.insert("bind", lay(PropType::Bool));
            props.insert("color", pnt(PropType::Color));
            props.insert("indeterminate", lay(PropType::Bool));
            props.insert("focused", pnt(PropType::Bool));
            props.insert("disabled", pnt(PropType::Bool));
            Intrinsic {
                arity: 0,
                content: None,
                children: false,
                focusable: true,
                interactive: true,
                props,
                events: events_from(true, &["change"]),
            }
        }
        // RFC-0018: `RadioButton`, single selection within a group. `value: Str`
        // is this button's own identity within the group; `bind: Str` is the
        // shared group `var`. The button is selected when `bind == value`; tapping
        // it writes its `value` to the group var, so the previously selected
        // sibling deselects reactively (automatic mutual exclusion). Focusable by
        // default; arrow keys move selection within the group (wrapping). Owns its
        // visuals (outer ring + inner dot), so `bg` is the selected accent.
        "RadioButton" => {
            let mut props = props_from(&[LAYOUT, DECORATION, EFFECTS, TRANSFORM]);
            props.insert("value", lay(PropType::Str));
            props.insert("bind", lay(PropType::Str));
            props.insert("focused", pnt(PropType::Bool));
            props.insert("disabled", pnt(PropType::Bool));
            Intrinsic {
                arity: 0,
                content: None,
                children: false,
                focusable: true,
                interactive: true,
                props,
                events: events_from(true, &["change"]),
            }
        }
        "Image" => {
            let mut props = props_from(&[LAYOUT]);
            props.insert("color", pnt(PropType::Color));
            props.insert("radius", pnt(PropType::Len));
            // RFC-0031 §S3: `smooth` goes wherever `radius` goes.
            props.insert("smooth", pnt(PropType::Float));
            props.insert("opacity", pnt(PropType::Float));
            props.insert("fit", lay(PropType::Enum(FIT)));
            Intrinsic {
                arity: 1,
                content: Some(PropType::Str),
                children: false,
                focusable: false,
                interactive: true,
                props,
                events: events_from(false, &[]),
            }
        }
        "ScrollView" => {
            let mut props = props_from(&[LAYOUT, BASIS, DECORATION, EFFECTS, TRANSFORM]);
            props.insert("axis", lay(PropType::Enum(AXIS)));
            props.insert("offset", lay(PropType::Vec2));
            // RFC-0005 windowed layout: opt-in list virtualization. `windowed`
            // materialises only the visible slice of a uniform-height vertical
            // list; `row_height` is that fixed per-row **stride** the window math
            // indexes by. It MUST equal each row's laid-out outer height, because
            // windowing lays the list out gap-free (a flex `gap` can't survive
            // virtualization), so fold any inter-row spacing into the row itself
            // (its `height` or a `mb` margin), not the container's `gap`. A
            // `row_height` that disagrees with the real stride makes the content
            // jump as rows scroll past the edge.
            props.insert("windowed", lay(PropType::Bool));
            props.insert("row_height", lay(PropType::Int));
            // RFC-0021 advanced scroll behaviours (all default to off, a plain
            // `ScrollView` is unchanged).
            props.insert("snap", lay(PropType::Enum(SNAP)));
            props.insert("snap_align", lay(PropType::Enum(SNAP_ALIGN)));
            props.insert("snap_spring", lay(PropType::Spring));
            props.insert("pull_refresh", lay(PropType::Bool));
            props.insert("refreshing", lay(PropType::Bool));
            props.insert("collapse_header", lay(PropType::Bool));
            props.insert("collapse_min", lay(PropType::Int));
            props.insert("collapse_parallax", lay(PropType::Float));
            props.insert("page", lay(PropType::Int));
            props.insert("page_count", lay(PropType::Int));
            props.insert("end_threshold", lay(PropType::Float));
            // Where it takes the pointer: in all of its rectangle, or only
            // where something it holds is.
            props.insert("input", pnt(PropType::Enum(&["all", "content"])));
            Intrinsic {
                arity: 0,
                content: None,
                children: true,
                focusable: false,
                interactive: true,
                props,
                events: events_from(
                    false,
                    &[
                        "scroll",
                        "end_reached",
                        "page_change",
                        "scroll_end",
                        "refresh",
                    ],
                ),
            }
        }
        // The twelfth intrinsic (RFC-0009 §1, RFC-0005 amendment): an MSDF vector
        // glyph. Content arity 1 = an asset handle (a `Str` path resolved against
        // the asset table, like `Image`). Props: `size`, `color`, `m`, `opacity`,
        // universal `style`; pointer events match `Image`. No children. Routes to
        // the `VectorMSDF` pipeline.
        "VectorIcon" => {
            let mut props: HashMap<&'static str, PropDef> = HashMap::new();
            props.insert("size", lay(PropType::Int));
            props.insert("color", pnt(PropType::Color));
            props.insert("m", lay(PropType::Len));
            props.insert("shrink", lay(PropType::Int));
            props.insert("align_self", lay(PropType::Enum(ALIGN)));
            props.insert("opacity", pnt(PropType::Float));
            add_universal(&mut props);
            Intrinsic {
                arity: 1,
                content: Some(PropType::Str),
                children: false,
                focusable: false,
                interactive: true,
                props,
                events: events_from(false, &[]),
            }
        }
        // RFC-0020: a fixed-size programmatic drawing surface. Content: none.
        // Children: shape commands only (`arc`, `circle`, `line`, `rect`,
        // `path`, `bezier`, `text`), validated by [`validate_canvas`], not the
        // generic children rule. Props: `width`/`height` (required, a canvas
        // never sizes to content), `bg` (background fill), `grow`, margins,
        // `opacity`, universal `style`. Events: all pointer events, hit-tested
        // against the canvas rect only (individual shapes are not hit-testable;
        // RFC-0020 resolved question).
        "Canvas" => {
            let mut props: HashMap<&'static str, PropDef> = HashMap::new();
            props.insert("width", lay(PropType::Int));
            props.insert("height", lay(PropType::Int));
            props.insert("bg", pnt(PropType::Color));
            props.insert("grow", lay(PropType::Float));
            props.insert("shrink", lay(PropType::Int));
            props.insert("align_self", lay(PropType::Enum(ALIGN)));
            props.insert("m", lay(PropType::Len));
            props.insert("opacity", pnt(PropType::Float));
            // RFC-0031 §S10: `morph: <scalar>` reinterprets the canvas's shapes
            // as a *sequence* and indexes it. Paint-class, so it animates
            // through the ordinary chokepoint, a morph that relaid out the
            // tree at the display rate is precisely what the paint class
            // forbids.
            props.insert("morph", pnt(PropType::Float));
            // RFC-0031 §S11: how two body paths of different structure
            // morph. `strict`, the default, needs the same commands in the
            // same order; `resample` flattens both outlines and pairs them by
            // arc length. A static setting, read at paint like `morph` is.
            props.insert("morph_mode", pnt(PropType::Enum(&["strict", "resample"])));
            // RFC-0031 §S7: `fuse: <px>` is the smoothing radius, the distance
            // over which two surfaces bridge into one. Paint-class and
            // animatable for the same reason `morph` is: `k` is an ordinary
            // scalar, and an animating fusion is new per-instance data rather
            // than a re-tessellation.
            props.insert("fuse", pnt(PropType::Float));
            add_universal(&mut props);
            Intrinsic {
                arity: 0,
                content: None,
                children: true,
                focusable: false,
                interactive: true,
                props,
                events: events_from(false, &[]),
            }
        }
        // RFC-0068 §2: `Window`, a window of its own. Content: none. Children:
        // the window's content, laid out as the implicit window's content is. It
        // takes no layout or decoration attributes of its own (its background is
        // the theme's `surface`); what it takes is what the platform needs to
        // make the window. `close =>` runs on the platform's close request.
        "Window" => {
            let mut props: HashMap<&'static str, PropDef> = HashMap::new();
            props.insert("title", pnt(PropType::Str));
            props.insert("width", pnt(PropType::Float));
            props.insert("height", pnt(PropType::Float));
            props.insert("position", pnt(PropType::Vec2));
            props.insert("min_width", pnt(PropType::Float));
            props.insert("min_height", pnt(PropType::Float));
            props.insert("max_width", pnt(PropType::Float));
            props.insert("max_height", pnt(PropType::Float));
            props.insert("resizable", pnt(PropType::Bool));
            props.insert("decorations", pnt(PropType::Bool));
            // RFC-0073 §1: draw the content under the title bar while the
            // platform's window buttons stay over it, and where those buttons
            // sit relative to their default.
            props.insert("titlebar", pnt(PropType::Enum(&["visible", "hidden"])));
            props.insert("titlebar_buttons_offset", pnt(PropType::Vec2));
            props.insert("transparent", pnt(PropType::Bool));
            Intrinsic {
                arity: 0,
                content: None,
                children: true,
                focusable: false,
                interactive: false,
                props,
                events: HashSet::from(["close"]),
            }
        }
        // RFC-0068 §3: `Panel`, a layer surface. Children: its content, laid
        // out like a window's; no background of its own.
        "Panel" => {
            let mut props: HashMap<&'static str, PropDef> = HashMap::new();
            props.insert("screen", pnt(PropType::Screen));
            props.insert("edge", pnt(PropType::Enum(PANEL_EDGES)));
            props.insert("anchor", pnt(PropType::Enum(PANEL_EDGES)));
            props.insert("layer", pnt(PropType::Enum(PANEL_LAYERS)));
            props.insert("exclusive", pnt(PropType::Exclusive));
            props.insert("keyboard", pnt(PropType::Enum(PANEL_KEYBOARD)));
            props.insert("namespace", pnt(PropType::Str));
            props.insert("width", pnt(PropType::Float));
            props.insert("height", pnt(PropType::Float));
            for m in ["m", "mt", "mr", "mb", "ml", "mx", "my"] {
                props.insert(m, pnt(PropType::Float));
            }
            props.insert("input", pnt(PropType::Enum(PANEL_INPUT)));
            Intrinsic {
                arity: 0,
                content: None,
                children: true,
                focusable: false,
                interactive: false,
                props,
                // When the compositor refuses to lock the session, or ends it.
                events: HashSet::from(["close"]),
            }
        }
        // RFC-0017: the overlay escape-hatch. Content: none. Children: the
        // overlay's floating subtree, laid out against the viewport rather than
        // the parent's flow. Props: `modal` (default true, captures all input
        // behind a scrim) and `dismiss_on_outside` (default true when modal). It
        // is layout-only itself (occupies zero space in its parent); its children
        // route to their own pipelines. The `dismiss` event fires when a modal
        // overlay's scrim is tapped or `Escape` is pressed.
        "Overlay" => {
            let mut props: HashMap<&'static str, PropDef> = HashMap::new();
            props.insert("modal", lay(PropType::Bool));
            props.insert("dismiss_on_outside", lay(PropType::Bool));
            props.insert("scrim", pnt(PropType::Color));
            // RFC-0071 §4: a popup surface of its own, placed against the
            // anchor its content names.
            props.insert("popup", lay(PropType::Bool));
            add_universal(&mut props);
            Intrinsic {
                arity: 0,
                content: None,
                children: true,
                focusable: false,
                interactive: true,
                props,
                events: events_from(false, &["dismiss"]),
            }
        }
        // RFC-0071 §3: the menu elements. They are drawn by the platform, or
        // by Byard on Linux, rather than laid out as ordinary content, so none
        // of them takes layout, decoration or pointer events of its own. A
        // `Menu` and a `MenuItem` take their title and label as content; every
        // reactive attribute a `MenuItem` has is an ordinary value.
        "MenuBar" => {
            let mut props = HashMap::new();
            add_universal(&mut props);
            Intrinsic {
                arity: 0,
                content: None,
                children: true,
                focusable: false,
                interactive: false,
                props,
                events: HashSet::new(),
            }
        }
        "Menu" => {
            let mut props = HashMap::new();
            props.insert("enabled", pnt(PropType::Bool));
            add_universal(&mut props);
            Intrinsic {
                arity: 1,
                content: Some(PropType::Str),
                children: true,
                focusable: false,
                interactive: false,
                props,
                events: HashSet::new(),
            }
        }
        "MenuItem" => {
            let mut props = HashMap::new();
            props.insert("shortcut", pnt(PropType::Str));
            props.insert("enabled", pnt(PropType::Bool));
            props.insert("checked", pnt(PropType::Bool));
            props.insert("role", pnt(PropType::Enum(&MenuRole::KEYWORDS)));
            props.insert("icon", pnt(PropType::Str));
            add_universal(&mut props);
            Intrinsic {
                arity: 1,
                content: Some(PropType::Str),
                children: false,
                focusable: false,
                interactive: false,
                props,
                events: HashSet::new(),
            }
        }
        "Separator" => {
            let mut props = HashMap::new();
            add_universal(&mut props);
            Intrinsic {
                arity: 0,
                content: None,
                children: false,
                focusable: false,
                interactive: false,
                props,
                events: HashSet::new(),
            }
        }
        "ContextMenu" => {
            let mut props = HashMap::new();
            props.insert("enabled", pnt(PropType::Bool));
            add_universal(&mut props);
            Intrinsic {
                arity: 0,
                content: None,
                children: true,
                focusable: false,
                interactive: false,
                props,
                events: HashSet::new(),
            }
        }
        // RFC-0018: `Grid`, a CSS-grid container. Content: none. Children: any
        // (auto-placed into the tracks left-to-right, top-to-bottom, or placed
        // explicitly via child `col`/`row`/`col_span`/`row_span`). Props: Layout +
        // Decoration + Transform, plus `columns`/`rows` (GridTemplate strings) and
        // per-axis `col_gap`/`row_gap` (override the shared `gap`). Pipeline: the
        // generic `DecoratedBox` background, same as `Box`.
        "Grid" => {
            let mut props = props_from(&[LAYOUT, BASIS, DECORATION, EFFECTS, TRANSFORM]);
            props.insert("focused", pnt(PropType::Bool));
            props.insert("disabled", pnt(PropType::Bool));
            props.insert("anchor", lay(PropType::Enum(ANCHOR)));
            // A Grid can itself be a grid child, so it carries the placement props.
            props.insert("col", lay(PropType::Int));
            props.insert("row", lay(PropType::Int));
            props.insert("col_span", lay(PropType::Int));
            props.insert("row_span", lay(PropType::Int));
            // Grid-container props.
            props.insert("columns", lay(PropType::Str));
            props.insert("rows", lay(PropType::Str));
            props.insert("col_gap", lay(PropType::Int));
            props.insert("row_gap", lay(PropType::Int));
            Intrinsic {
                arity: 0,
                content: None,
                children: true,
                focusable: false,
                interactive: true,
                props,
                events: events_from(false, &[]),
            }
        }
        // RFC-0018: `ZStack`, overlapping children within the layout tree.
        // Content: none. Children: any (all occupy the same rect; last on top).
        // Props: Layout + Decoration + Transform + `alignment: Align2D` (how
        // children smaller than the stack are positioned; default `center`).
        // Pipeline: the generic `DecoratedBox` background, same as `Box`.
        // RFC-0037 clip masks: a container whose subtree is clipped to its own
        // box, optionally with rounded corners. Content: none. Children: any.
        //
        // Spelled as an element rather than the RFC's lowercase `clip(...)`
        // form: the RFC itself cites `Overlay` as the precedent for "a
        // container form, not a style prop", and `Overlay` is an element. That
        // keeps the whole attribute, style and state machinery working on it
        // for free, where a new lexical form would need its own grammar and
        // would still have to grow all of it back.
        "Clip" => {
            let mut props = props_from(&[LAYOUT, BASIS, TRANSFORM]);
            // The corner radius of the mask. Absent (or zero) is a plain
            // rectangular clip, which stays a pure scissor.
            props.insert("rrect", lay(PropType::Len));
            props.insert("col", lay(PropType::Int));
            props.insert("row", lay(PropType::Int));
            props.insert("col_span", lay(PropType::Int));
            props.insert("row_span", lay(PropType::Int));
            Intrinsic {
                arity: 0,
                content: None,
                children: true,
                focusable: false,
                interactive: false,
                props,
                events: events_from(false, &[]),
            }
        }
        "ZStack" => {
            let mut props = props_from(&[LAYOUT, BASIS, DECORATION, EFFECTS, TRANSFORM]);
            props.insert("focused", pnt(PropType::Bool));
            props.insert("disabled", pnt(PropType::Bool));
            // RFC-0084: children that share a place are the ones most likely to
            // be one surface, a drawer over the bar it comes out of.
            props.insert("fuse", pnt(PropType::Float));
            props.insert("anchor", lay(PropType::Enum(ANCHOR)));
            // A ZStack can itself be a grid child.
            props.insert("col", lay(PropType::Int));
            props.insert("row", lay(PropType::Int));
            props.insert("col_span", lay(PropType::Int));
            props.insert("row_span", lay(PropType::Int));
            props.insert("alignment", lay(PropType::Enum(ALIGN2D)));
            Intrinsic {
                arity: 0,
                content: None,
                children: true,
                focusable: false,
                interactive: true,
                props,
                events: events_from(false, &[]),
            }
        }
        // RFC-0026: `NavStack`, a push/pop stack of screens. Content: none.
        // Children: `route` blocks only (enforced by [`validate_nav`], since
        // they are not elements). Props: Layout + Decoration + Transform, plus
        // the reflected `path` (the navigation state, an ordinary `var`, never
        // a controller object), the `transition` family, the Cupertino
        // `swipe_back` edge gesture, `deep_link` (accept OS URL intents) and
        // `max_depth` (the runaway-push guard). Event: `route_change`, fired
        // once a navigation settles. Pipeline: a stack container, during a
        // transition two screens are laid out in the same cell and composited
        // with per-screen transform/opacity.
        "NavStack" => {
            let mut props = props_from(&[LAYOUT, BASIS, DECORATION, EFFECTS, TRANSFORM]);
            props.insert("transition", lay(PropType::Enum(TRANSITION)));
            props.insert("swipe_back", lay(PropType::Bool));
            // RFC-0073 §3: two-finger trackpad swipe as back.
            props.insert("gestures", lay(PropType::Bool));
            props.insert("deep_link", lay(PropType::Bool));
            props.insert("max_depth", lay(PropType::Int));
            props.insert("anchor", lay(PropType::Enum(ANCHOR)));
            props.insert("col", lay(PropType::Int));
            props.insert("row", lay(PropType::Int));
            props.insert("col_span", lay(PropType::Int));
            props.insert("row_span", lay(PropType::Int));
            Intrinsic {
                // The navigation state is the container's content, `NavStack(
                // path: navPath)`. It is *required*: a navigation container with
                // nothing driving it is a container with no navigation.
                arity: 1,
                content: Some(PropType::Str),
                children: true,
                focusable: false,
                interactive: true,
                props,
                events: events_from(false, &["route_change"]),
            }
        }
        // RFC-0026: `NavHost`, the flat tab container. Content: none. Children:
        // `tab` blocks only. Props: as `NavStack` minus the stack-only ones,
        // with the reflected `active` naming the visible tab; `transition`
        // defaults to `fade`, since a tab switch has no push direction.
        "NavHost" => {
            let mut props = props_from(&[LAYOUT, BASIS, DECORATION, EFFECTS, TRANSFORM]);
            props.insert("transition", lay(PropType::Enum(TRANSITION)));
            props.insert("anchor", lay(PropType::Enum(ANCHOR)));
            props.insert("col", lay(PropType::Int));
            props.insert("row", lay(PropType::Int));
            props.insert("col_span", lay(PropType::Int));
            props.insert("row_span", lay(PropType::Int));
            Intrinsic {
                // `NavHost(active: activeTab)`, the visible tab's name.
                arity: 1,
                content: Some(PropType::Str),
                children: true,
                focusable: false,
                interactive: true,
                props,
                events: events_from(false, &[]),
            }
        }
        _ => return None,
    })
}

/// Validates a navigation container's children (RFC-0026): a `NavStack` holds
/// `route` blocks, a `NavHost` holds `tab` blocks, and nothing else, an
/// element, a declaration, or the wrong keyword is a precise diagnostic rather
/// than a silently ignored child. Each accepted case's pattern is compiled here
/// too, so a malformed pattern is caught at check time, not first navigation.
///
/// Call alongside [`validate_element`], which covers the container's own
/// attributes.
#[must_use]
pub fn validate_nav(el: &ElementNode) -> Vec<CompileError> {
    use crate::parser::ast::RouteKind;

    let want = if el.name.as_str() == "NavStack" {
        RouteKind::Route
    } else {
        RouteKind::Tab
    };
    let mut errs = Vec::new();
    for child in &el.children {
        match child {
            Member::Route {
                kind,
                pattern,
                pattern_span,
                ..
            } if *kind == want => {
                if let Err(err) = crate::interp::nav::RoutePattern::compile(pattern, *pattern_span)
                {
                    errs.push(err);
                }
            }
            // The right shape, the wrong container, say so directly.
            Member::Route { kind, span, .. } => errs.push(CompileError::MisplacedNavCase {
                span: *span,
                keyword: kind.as_str().to_string(),
                container: kind.container().to_string(),
            }),
            other => errs.push(CompileError::NavCaseRequired {
                span: member_span(other),
                container: el.name.as_str().to_string(),
                keyword: want.as_str().to_string(),
                found: describe_member(other),
            }),
        }
    }
    errs
}

/// A short description of a non-case member, for [`validate_nav`]'s message.
fn describe_member(m: &Member) -> String {
    match m {
        Member::Element(e) => format!("the element `{}`", e.name.as_str()),
        Member::Var { .. } => "a `var` declaration".to_string(),
        Member::Let { .. } => "a `let` declaration".to_string(),
        Member::Fn { .. } => "a `fn` declaration".to_string(),
        Member::Inject { .. } => "an `inject` declaration".to_string(),
        Member::Provide { .. } => "a `provide` declaration".to_string(),
        Member::For { .. } => "a `for` loop".to_string(),
        Member::When { .. } => "a `when` block".to_string(),
        Member::Match { .. } => "a `match` block".to_string(),
        Member::Style { .. } => "a `style` block".to_string(),
        Member::Route { kind, .. } => format!("a `{}` block", kind.as_str()),
        Member::Timer { every, .. } => {
            format!("an `{}` timer", if *every { "every" } else { "after" })
        }
        Member::Lifecycle { kind, .. } => {
            format!("an `on {}` effect", kind.as_str())
        }
        Member::Measure { .. } => "an `on measure` event".to_string(),
        Member::Change { .. } => "an `on change` effect".to_string(),
        Member::Shortcut { chord, .. } => format!("the shortcut `{chord}`"),
        Member::MemoryPressure { .. } => "an `on memory_pressure` effect".to_string(),
        Member::Expr(_) => "an expression".to_string(),
    }
}

/// The source span of any member (mirrors the private helper in `eval`, kept
/// local so this module stays self-contained).
fn member_span(m: &Member) -> crate::diagnostics::Span {
    match m {
        Member::Var { span, .. }
        | Member::Let { span, .. }
        | Member::Fn { span, .. }
        | Member::Inject { span, .. }
        | Member::Provide { span, .. }
        | Member::For { span, .. }
        | Member::When { span, .. }
        | Member::Match { span, .. }
        | Member::Route { span, .. }
        | Member::Lifecycle { span, .. }
        | Member::Timer { span, .. }
        | Member::Shortcut { span, .. }
        | Member::Measure { span, .. }
        | Member::Change { span, .. }
        | Member::MemoryPressure { span, .. }
        | Member::Style { span, .. } => *span,
        Member::Element(e) => e.span,
        Member::Expr(e) => e.span(),
    }
}

/// Whether lowering hands `Name(…) => action` to the element. A `Text` is
/// drawn and not pressed (a `Button` is the one that is), and an image, a
/// spacer, an overlay and a navigation container have nothing to press either,
/// so the action written after one is dropped; it is refused instead.
fn takes_a_trailing_action(element: &str) -> bool {
    !matches!(
        element,
        "Text"
            | "Spacer"
            | "Image"
            | "VectorIcon"
            | "Overlay"
            | "NavStack"
            | "NavHost"
            | "MenuBar"
            | "Menu"
            | "Separator"
            | "ContextMenu"
    )
}

/// The one name an element's `( … )` argument can be given, for the elements
/// whose argument is named at all: `NavStack(path: stack)`, `NavHost(active: tab)`.
fn content_param_name(element: &str) -> Option<&'static str> {
    match element {
        "NavStack" => Some("path"),
        "NavHost" => Some("active"),
        _ => None,
    }
}

/// Validates `el` against the §5 contract, returning every diagnostic it
/// produces (possibly several). `known_views` are the user `ViewDecl` names in
/// scope, so a non-intrinsic element that resolves to a view is not an error.
#[must_use]
pub fn validate_element(
    el: &ElementNode,
    attrs: &[Attr],
    known_views: &[&str],
) -> Vec<CompileError> {
    validate_element_in(el, attrs, known_views, Known::default())
}

/// [`validate_element`] against a theme, so a motion token in a `with`
/// (`with t.springSpatialFast`, RFC-0053) is checked rather than refused.
#[must_use]
pub fn validate_element_in(
    el: &ElementNode,
    attrs: &[Attr],
    known_views: &[&str],
    known: Known<'_>,
) -> Vec<CompileError> {
    let mut errs = Vec::new();
    let name = el.name.as_str();

    // Rule 1, name resolution.
    let Some(info) = el.intrinsic() else {
        if !known_views.contains(&name) {
            // A shape command reached the ordinary element path, it was
            // written outside a `Canvas` body (RFC-0020 §3). More precise
            // than the generic unknown-view diagnostic.
            if is_shape_command(name) {
                errs.push(CompileError::ShapeOutsideCanvas {
                    span: el.span,
                    name: name.to_string(),
                });
                return errs;
            }
            let hint = closest_match(
                name,
                INTRINSIC_NAMES
                    .iter()
                    .copied()
                    .chain(known_views.iter().copied()),
            )
            .map(str::to_string);
            errs.push(CompileError::UnknownView {
                span: el.span,
                name: name.to_string(),
                hint,
            });
        }
        // A user view: its own body is validated when that view is checked.
        return errs;
    };

    // A named argument the element has no parameter of that name for. It is
    // that one mistake: it is not also one too many.
    let accepted = content_param_name(name);
    let mut unknown_names = 0;
    for arg in &el.content {
        if let Some(given) = &arg.name {
            if accepted != Some(given.as_str()) {
                unknown_names += 1;
                errs.push(CompileError::UnknownParam {
                    function: false,
                    span: arg.value.span(),
                    name: given.as_str().to_string(),
                    callee: name.to_string(),
                    hint: accepted
                        .and_then(|a| closest_match(given.as_str(), std::iter::once(a)))
                        .map(str::to_string),
                });
            }
        }
    }

    // A trailing `=> action` is the element's `tap`; one that is not pressed
    // would never run it.
    if let Some(action) = &el.action {
        if !takes_a_trailing_action(name) {
            errs.push(CompileError::ViewCallAction {
                span: action.span(),
                callee: name.to_string(),
                event: None,
                callback: None,
            });
        }
    }

    // A `Button` shows a label or the children written in it.
    let composed = name == "Button" && !el.children.is_empty();

    // Rule 2, content arity.
    let found = el.content.len() - unknown_names;
    if composed && found > 0 {
        errs.push(CompileError::UnexpectedChildren {
            span: el.span,
            name: name.to_string(),
        });
    } else if found != info.arity && !composed {
        errs.push(CompileError::ArityMismatch {
            span: el.span,
            name: name.to_string(),
            expected: info.arity,
            found,
        });
    } else if let Some(ty) = info.content.filter(|_| unknown_names == 0) {
        // Rule 3, content type.
        for arg in &el.content {
            if let Some(err) = check_value_type(ty, &arg.value) {
                errs.push(err);
            }
        }
    }

    // RFC-0063 §5: a layout container is in the accessibility tree only when
    // it has a role (or a `tap`, which makes it a button), so a label or
    // description written on one that has neither would be read by nothing.
    if matches!(name, "Box" | "Column" | "Row" | "Grid" | "ZStack" | "Clip")
        && el.action.is_none()
        && !attrs.iter().any(|a| {
            matches!(a.kind, AttrKind::Spread { .. })
                || (matches!(a.kind, AttrKind::Event { .. })
                    && matches!(a.name.as_str(), "tap" | "click"))
                || (matches!(a.kind, AttrKind::Prop { .. }) && a.name.as_str() == "a11y_role")
        })
    {
        for attr in attrs {
            if matches!(attr.kind, AttrKind::Prop { .. })
                && matches!(attr.name.as_str(), "a11y_label" | "a11y_description")
            {
                errs.push(CompileError::A11yNeedsRole {
                    span: attr.span,
                    element: name.to_string(),
                    attr: attr.name.as_str().to_string(),
                });
            }
        }
    }

    // RFC-0066 §1: `autofocus` names where focus goes, so it needs somewhere
    // focus can go.
    if let Some(at) = attrs
        .iter()
        .find(|a| a.name.as_str() == "autofocus" && matches!(a.kind, AttrKind::Prop { .. }))
    {
        // A native view that takes the keyboard has a `focusable` of its own.
        let takes_it = info.focusable || info.props.contains_key("focusable");
        if !takes_it && !focus_reachable(attrs) {
            errs.push(CompileError::AutofocusNeedsFocus {
                span: at.span,
                element: name.to_string(),
            });
        }
    }
    // RFC-0066 §4: a range is the range of a value, which a slider and a
    // progress bar have. A role the checker cannot read (a `let`, a parameter)
    // is given the benefit of the doubt, as `focus_reachable` gives it.
    if name != "Slider" {
        let role = attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop { value } if a.name.as_str() == "a11y_role" => Some(value),
            _ => None,
        });
        let has_value = role.is_some_and(role_value_may_have_range);
        if !has_value {
            for attr in attrs.iter().filter(|a| {
                matches!(a.kind, AttrKind::Prop { .. })
                    && matches!(
                        a.name.as_str(),
                        "a11y_value_min" | "a11y_value_max" | "a11y_value_step"
                    )
            }) {
                errs.push(CompileError::AttributeNeedsRole {
                    span: attr.span,
                    attr: attr.name.as_str().to_string(),
                });
            }
        }
    }

    // Rule 8, children on a childless intrinsic.
    if !info.children && !el.children.is_empty() {
        errs.push(CompileError::UnexpectedChildren {
            span: el.span,
            name: name.to_string(),
        });
    }

    // What styles a label styles nothing on a `Button` that has none. A shared
    // style may carry it for the buttons that do, so only what is written here
    // is told.
    if composed && el.content.is_empty() {
        for attr in &el.attrs {
            if matches!(attr.kind, AttrKind::Prop { .. })
                && LABEL_PROPS.contains(&attr.name.as_str())
            {
                errs.push(CompileError::LabelAttributeWithoutLabel {
                    span: attr.span,
                    attr: attr.name.as_str().to_string(),
                });
            }
        }
    }

    // Rules 4–6, per attribute.
    for attr in attrs {
        let an = attr.name.as_str();
        let is_prop = matches!(attr.kind, AttrKind::Prop { .. });
        let prop_def = info.props.get(an).copied();
        let prop_ty = prop_def.map(|d| d.ty);
        let is_event = info.events.contains(an);

        // RFC-0063 §1: a key event is accepted on any element the keyboard
        // can reach, not only on the built-in controls that are focusable by
        // default. On one it cannot, the error says how to make it reachable.
        if !is_event
            && prop_ty.is_none()
            && KEY_EVENTS.contains(&an)
            && matches!(attr.kind, AttrKind::Event { .. })
        {
            if !focus_reachable(attrs) {
                errs.push(CompileError::KeyNeedsFocus {
                    span: attr.span,
                    element: name.to_string(),
                    name: an.to_string(),
                });
            }
            continue;
        }

        if prop_ty.is_none() && !is_event {
            // Rule 4, unknown attribute.
            let hint = closest_match(
                an,
                info.props
                    .keys()
                    .copied()
                    .chain(info.events.iter().copied()),
            )
            .map(str::to_string);
            errs.push(CompileError::UnknownAttribute {
                span: attr.span,
                name: an.to_string(),
                hint,
            });
            continue;
        }

        // Rule 5, separator/kind.
        if is_prop && prop_ty.is_none() && is_event {
            errs.push(CompileError::WrongAttributeSeparator {
                span: attr.span,
                name: an.to_string(),
                expected_property: false,
                written: ":".to_string(),
            });
            continue;
        }
        if !is_prop && prop_ty.is_some() && !is_event {
            errs.push(CompileError::WrongAttributeSeparator {
                span: attr.span,
                name: an.to_string(),
                expected_property: true,
                written: "=>".to_string(),
            });
            continue;
        }

        // Rule 6, attribute value type.
        if let (AttrKind::Prop { value }, Some(def)) = (&attr.kind, prop_def) {
            let ty = def.ty;
            // RFC-0032 §Q8 / RFC-0010 (animation is paint-time only): the class
            // comes from *this* intrinsic's own definition, not from a global
            // name list, so `align` on a `Column` and `align` on a `Text` are
            // answered separately and an attribute cannot be added without an
            // answer.
            let is_layout = def.class == AttrClass::Layout && !layout_motion(an);
            if an == "gradient" {
                check_animated_gradient(value, &mut errs);
            }
            // RFC-0010: `value with anim.*(…)`, reject an animation on a layout
            // property that has no motion (RFC-0061 lists the ones that do, and
            // `layout_motion` is the list), otherwise validate every
            // curve in the (possibly nested) chain and type-check the innermost
            // target value. The chain walk matters: `(x with a) with b` must not
            // let its inner curve or value slip past unchecked.
            // The layout half of that rule is asked of the whole expression, not
            // just its outermost node. `width: (x with anim.linear(200ms)) + 0`
            // animates a layout property exactly as `width: x with …` does, the
            // `with` is simply written one level in, and matching only the top
            // node let it through to be sampled during layout, where it relaid
            // out every frame *and* resolved to a float the integer-valued
            // dimension readers drop, silently collapsing the element to its
            // default size. The rule holds however the animation is written.
            if is_layout && animated_anywhere(value) {
                errs.push(CompileError::LayoutPropNotAnimatable {
                    span: value.span(),
                    prop: an.to_string(),
                });
            } else if let Expr::Animated { .. } = value {
                {
                    let mut target = value;
                    while let Expr::Animated {
                        value: inner, anim, ..
                    } = target
                    {
                        // RFC-0025: the whole motion spec is validated, not just
                        // the curve, a misspelt `revrse:` or an out-of-range
                        // `repeat:` is a diagnostic, never a silently ignored
                        // modifier.
                        if let Err(err) = crate::interp::anim::resolve_motion_in(anim, known) {
                            errs.push(err);
                        }
                        target = inner;
                    }
                    if let Some(err) = check_value_type(ty, target) {
                        errs.push(err);
                    }
                }
            } else if let Some(track) = crate::interp::anim::resolve_keyframes_in(value, known) {
                // Same rule for the keyframe form (RFC-0025 §3).
                // RFC-0025 §3: `anim.keyframes(…)` stands in value position. It
                // is rejected on a layout property for the same reason `with`
                // is (a relayout every frame), handled above, for the
                // nested form too, and each step's value is type-checked
                // against the property like any other value.
                {
                    match track {
                        Ok(track) => errs.extend(
                            track
                                .steps
                                .iter()
                                .filter_map(|step| check_value_type(ty, step.value)),
                        ),
                        Err(err) => errs.push(err),
                    }
                }
            } else if let Some(err) = check_value_type(ty, value) {
                errs.push(err);
            }
        }
    }

    check_combinations(name, attrs, &mut errs);
    // RFC-0079: an editor with nothing to edit is a mistake, not an empty box.
    if name == "CodeEditor"
        && !attrs
            .iter()
            .any(|a| a.name.as_str() == "document" && matches!(a.kind, AttrKind::Prop { .. }))
    {
        errs.push(CompileError::InvalidAttributeCombination {
            span: el.span,
            message: "a `CodeEditor` edits a document of the app's `Documents`: name it with `document: key`"
                .to_string(),
        });
    }
    errs
}

/// The integer a literal is, or `None` for anything else.
fn int_literal(value: &Expr) -> Option<i64> {
    match value {
        Expr::IntLit(n, _) => Some(*n),
        _ => None,
    }
}

/// Whether `value` is the literal `false`.
fn is_false(value: &Expr) -> bool {
    matches!(value, Expr::Ident(s, _) if s.as_str() == "false")
}

/// RFC-0064: attributes that mean nothing without, or against, another. Each
/// is reported at the attribute that is out of place, with what to write.
fn check_combinations(name: &str, attrs: &[Attr], errs: &mut Vec<CompileError>) {
    let prop = |n: &str| {
        attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop { value } if a.name.as_str() == n && a.axis.is_none() => {
                Some((a, value))
            }
            _ => None,
        })
    };
    let mut bad = |at: &Attr, message: String| {
        errs.push(CompileError::InvalidAttributeCombination {
            span: at.span,
            message,
        });
    };
    // A count below one is meaningless wherever it is written.
    if name == "Panel" {
        if let (Some(_), Some((at, _))) = (prop("edge"), prop("anchor")) {
            bad(
                at,
                "`edge` already anchors the panel (`edge: top` is `anchor: (top, left, right)`): \
                 write one of them"
                    .to_string(),
            );
        }
        let locks = prop("layer")
            .is_some_and(|(_, v)| matches!(v, Expr::Ident(layer, _) if layer.as_str() == "lock"));
        for &name in LOCK_DECIDES {
            if let (true, Some((at, _))) = (locks, prop(name)) {
                bad(
                    at,
                    format!(
                        "a panel in the `lock` layer covers its whole screen and has every key \
                         and press: remove `{name}`"
                    ),
                );
            }
        }
    }
    let counts: &[&str] = match name {
        "Text" => &["max_lines"],
        "TextField" => &["lines", "min_lines", "max_lines"],
        _ => &[],
    };
    for &c in counts {
        if let Some((at, v)) = prop(c) {
            if int_literal(v).is_some_and(|n| n < 1) {
                bad(at, format!("`{c}` counts lines, so it is 1 or more"));
            }
        }
    }
    match name {
        "Row" => {
            if let Some((at, _)) = prop("row_gap") {
                if prop("wrap").is_none_or(|(_, v)| is_false(v)) {
                    bad(
                        at,
                        "`row_gap` is the space between wrapped lines: add `wrap: true` to the row, or drop it"
                            .to_string(),
                    );
                }
            }
        }
        "Text" => {
            if let Some((at, _)) = prop("overflow") {
                if prop("max_lines").is_none() {
                    bad(
                        at,
                        "`overflow` says how a cut looks, and nothing is cut without `max_lines`: add `max_lines: n`"
                            .to_string(),
                    );
                }
            }
            if let (Some((at, _)), Some((_, w))) = (prop("max_lines"), prop("wrap")) {
                if is_false(w) {
                    bad(
                        at,
                        "`max_lines` caps the lines of text that wraps, and `wrap: false` is one line: drop `wrap: false`"
                            .to_string(),
                    );
                }
            }
        }
        "TextField" => {
            if let Some((at, _)) = prop("lines") {
                for other in ["min_lines", "max_lines"] {
                    if prop(other).is_some() {
                        bad(
                            at,
                            format!(
                                "`lines` fixes the height and `{other}` lets it grow: write one or the other"
                            ),
                        );
                        break;
                    }
                }
            }
            if let Some((at, value)) = prop("secret") {
                let lines = ["lines", "min_lines", "max_lines"];
                if !is_false(value)
                    && lines
                        .iter()
                        .any(|n| prop(n).is_some_and(|(_, v)| int_literal(v) != Some(1)))
                {
                    bad(
                        at,
                        "a `secret` is one line: drop `lines`, `min_lines` and `max_lines`"
                            .to_string(),
                    );
                }
            }
            // RFC-0067: the lines of a multiline field are laid out by their
            // own pass, which sets them from the start.
            if let Some((at, value)) = prop("text_align") {
                let from_start = matches!(value, Expr::Ident(s, _) if s.as_str() == "start");
                let one_line = prop("lines").is_none_or(|(_, v)| int_literal(v) == Some(1))
                    && prop("min_lines").is_none_or(|(_, v)| int_literal(v) == Some(1))
                    && prop("max_lines").is_none_or(|(_, v)| int_literal(v) == Some(1));
                if !from_start && !one_line {
                    bad(
                        at,
                        "`text_align` places the text of a one-line field; the lines of a field with `lines`, `min_lines` or `max_lines` start at its left: drop `text_align` or the lines"
                            .to_string(),
                    );
                }
            }
            if let (Some((_, lo)), Some((at, hi))) = (prop("min_lines"), prop("max_lines")) {
                if let (Some(lo), Some(hi)) = (int_literal(lo), int_literal(hi)) {
                    if lo > hi {
                        bad(
                            at,
                            format!("`max_lines` ({hi}) is below `min_lines` ({lo})"),
                        );
                    }
                }
            }
        }
        _ => {}
    }
    if let Some((at, value)) = prop("border_gap") {
        let pair = match value {
            Expr::Tuple(args, _) => args.len() == 2 && args.iter().all(|a| a.name.is_none()),
            Expr::IntLit(..) | Expr::FloatLit(..) | Expr::StrLit(..) => false,
            _ => true,
        };
        if !pair {
            errs.push(CompileError::AttributeTypeMismatch {
                span: value.span(),
                expected: "a pair `(start, length)` of pixels".to_string(),
            });
        } else if prop("border").is_none() {
            bad(
                at,
                "`border_gap` is a gap in the border, and there is no `border`: add `border: <colour>`"
                    .to_string(),
            );
        }
    }
}

/// The layout properties that take `with` (RFC-0061): the sizes, the gap, and the
/// padding and margin families, in every spelling the language accepts.
///
/// A second column to the class table, not a second table: a layout property
/// added to `LAYOUT` is refused by the checker until it is listed here. Each
/// name is a length that layout reads through the evaluator, where a `with` is
/// sampled; the rest (`grow`, the keywords, the text shaping props, the grid
/// placements) have no in-between or no reader that would sample one.
#[must_use]
pub fn layout_motion(name: &str) -> bool {
    matches!(
        name,
        "width"
            | "height"
            | "gap"
            | "p"
            | "pt"
            | "pr"
            | "pb"
            | "pl"
            | "m"
            | "mt"
            | "mr"
            | "mb"
            | "ml"
            | "mx"
            | "my"
    )
}

/// Whether an animation appears **anywhere** inside `value`, a `with` clause or
/// an `anim.keyframes(…)` call, at any depth (RFC-0010 §"Layout properties").
///
/// Only layout properties ask this. Everywhere else an animation is a value like
/// any other and its position in the expression is the author's business; on a
/// layout property it is prohibited outright, and a prohibition that only
/// inspects the outermost node is one that anyone can step around by accident,
/// `(x with anim.linear(200ms)) * 2` is as animated as `x with …`.
fn animated_anywhere(value: &Expr) -> bool {
    fn args(args: &[crate::parser::ast::Arg]) -> bool {
        args.iter().any(|a| animated_anywhere(&a.value))
    }
    if crate::interp::anim::is_keyframes_call(value) {
        return true;
    }
    match value {
        Expr::Animated { .. } => true,
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::AngleLit(..)
        | Expr::DurationLit(..)
        | Expr::StrLit(..)
        | Expr::Ident(..)
        | Expr::ClassRef(..)
        | Expr::StyleValue { .. }
        | Expr::SlotBlock { .. }
        // A controller call is a statement, never a property value, so it can
        // never carry a layout animation.
        | Expr::ControllerCall { .. }
        | Expr::Return(_)
        | Expr::Error(..) => false,
        Expr::Array(items, _) | Expr::Block(items, _) => items.iter().any(animated_anywhere),
        Expr::Tuple(items, _) => args(items),
        Expr::Call {
            callee, args: a, ..
        } => animated_anywhere(callee) || args(a),
        Expr::Member { base, .. }
        | Expr::OptionalMember { base, .. }
        | Expr::Postfix { target: base, .. } => animated_anywhere(base),
        Expr::Lambda { body, .. } | Expr::Unary { rhs: body, .. } => animated_anywhere(body),
        Expr::Assign { target, value, .. } => animated_anywhere(target) || animated_anywhere(value),
        Expr::Index { base, index, .. } => animated_anywhere(base) || animated_anywhere(index),
        Expr::Record { fields, spread, .. } => {
            fields.iter().any(|(_, v)| animated_anywhere(v))
                || spread.as_deref().is_some_and(animated_anywhere)
        }
        Expr::Binary { lhs, rhs, .. }
        | Expr::Merge {
            left: lhs,
            right: rhs,
            ..
        } => animated_anywhere(lhs) || animated_anywhere(rhs),
        Expr::Ternary {
            cond, then, els, ..
        } => animated_anywhere(cond) || animated_anywhere(then) || animated_anywhere(els),
        Expr::Match {
            scrutinee, arms, ..
        } => animated_anywhere(scrutinee) || arms.iter().any(|a| animated_anywhere(&a.body)),
        Expr::ForEach { iter, body, .. } => animated_anywhere(iter) || animated_anywhere(body),
        Expr::MapLit(pairs, _) => pairs
            .iter()
            .any(|(k, v)| animated_anywhere(k) || animated_anywhere(v)),
        Expr::If {
            cond, then, els, ..
        } => {
            animated_anywhere(cond)
                || animated_anywhere(then)
                || els.as_deref().is_some_and(animated_anywhere)
        }
        Expr::KeyframeStep { value, .. }
        | Expr::Let { value, .. }
        | Expr::Cast { value, .. } => animated_anywhere(value),

    }
}

/// The shape a gradient tuple literal has for blending (RFC-0057 §3): its kind
/// (an absent `kind:` is `linear`) and how many colour stops it writes. `None`
/// when the program has to run to know.
fn gradient_shape(leaf: &Expr) -> Option<(&str, u8)> {
    let Expr::Tuple(args, _) = leaf else {
        return None;
    };
    let kind = args
        .iter()
        .find(|a| a.name.as_ref().is_some_and(|n| n.as_str() == "kind"))
        .map_or(Some("linear"), |a| match &a.value {
            Expr::Ident(sym, _) => Some(sym.as_str()),
            _ => None,
        })?;
    match super::eval::gradient_stop_count(leaf) {
        0 => None,
        stops => Some((kind, stops)),
    }
}

/// Collects the tuple leaves of a gradient conditional (`c ? a : b`, nested).
fn gradient_leaves<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::Ternary { then, els, .. } => {
            gradient_leaves(then, out);
            gradient_leaves(els, out);
        }
        other => out.push(other),
    }
}

/// RFC-0057 §4: a `with` after a gradient. Every curve is validated, the
/// modifiers that need two endpoints of their own (`repeat`, `delay`, `from`,
/// `restart`, `reverse`) are refused because a gradient animates between its
/// goals and not on a timeline (a looping ramp is `gradient_offset`), and when
/// the conditional's gradients are all written out, ones that differ in kind or
/// in number of stops are `GradientShapeMismatch`.
fn check_animated_gradient(value: &Expr, errs: &mut Vec<CompileError>) {
    let Expr::Animated { span, .. } = value else {
        return;
    };
    let mut target = value;
    while let Expr::Animated {
        value: inner, anim, ..
    } = target
    {
        if let Ok(spec) = crate::interp::anim::resolve_motion(anim) {
            if !spec.is_plain() {
                errs.push(CompileError::AttributeTypeMismatch {
                    span: anim.span(),
                    expected: "a gradient animated by a curve alone: `repeat`, `delay`, \
                               `from`, `restart` and `reverse` do not apply to a whole \
                               gradient (a looping ramp is `gradient_offset with …`)"
                        .to_string(),
                });
            }
        }
        target = inner;
    }
    let mut leaves = Vec::new();
    gradient_leaves(target, &mut leaves);
    // A `with` inside the gradient moves its goal every frame, which would
    // restart the whole-gradient animation every frame.
    for leaf in &leaves {
        if let Expr::Tuple(args, _) = leaf {
            if let Some(inner) = args.iter().find(|a| animated_anywhere(&a.value)) {
                errs.push(CompileError::AttributeTypeMismatch {
                    span: inner.value.span(),
                    expected: "a gradient animated as a whole or by its own fields, not both: \
                               animate the gradient, or its stops (`from: x with ..`), not both"
                        .to_string(),
                });
                break;
            }
        }
    }
    let describe = |(kind, stops): (&str, u8)| format!("{kind}, {stops} stops");
    let mut shapes = leaves.iter().filter_map(|leaf| gradient_shape(leaf));
    let Some(first) = shapes.next() else {
        return;
    };
    if let Some(other) = shapes.find(|shape| *shape != first) {
        errs.push(CompileError::GradientShapeMismatch {
            span: *span,
            first: describe(first),
            other: describe(other),
        });
    }
}

/// Light, false-positive-averse type check: only clear scalar-literal
/// mismatches and unknown enum tokens are flagged; identifiers/members (which
/// may resolve to a reactive `var`) are accepted.
pub(crate) fn check_value_type(ty: PropType, value: &Expr) -> Option<CompileError> {
    let span = value.span();
    let mismatch = |what: &str| {
        Some(CompileError::AttributeTypeMismatch {
            span,
            expected: what.to_string(),
        })
    };
    match (ty, value) {
        (PropType::Color, Expr::StrLit(..) | Expr::FloatLit(..)) => mismatch("a color (0xRRGGBB)"),
        (PropType::Int | PropType::Len, Expr::StrLit(..)) => mismatch("an integer length"),
        (PropType::Float, Expr::StrLit(..)) => mismatch("a number"),
        // A single number is a pair too (`scale: 1.2` is both axes).
        (PropType::Vec2, Expr::StrLit(..)) => mismatch("a pair (x, y) or a number"),
        (PropType::Angle, Expr::StrLit(..) | Expr::IntLit(..) | Expr::FloatLit(..)) => {
            mismatch("an angle (e.g. 90deg, 1.5rad)")
        }
        (PropType::Angle, Expr::Tuple(args, _)) => {
            // Verbose `rotate: (angle: <expr>)`, recurse into the field so a
            // bare number can't slip past the terse-form rejection by hiding in
            // the tuple wrapper (which is otherwise not type-checked).
            match args.as_slice() {
                [arg] if arg.name.as_ref().is_some_and(|n| n.as_str() == "angle") => {
                    check_value_type(PropType::Angle, &arg.value)
                }
                _ => mismatch("an angle (e.g. 90deg) or the verbose form `(angle: 90deg)`"),
            }
        }
        (PropType::Str, Expr::IntLit(..) | Expr::FloatLit(..)) => mismatch("a string"),
        (
            PropType::Screen,
            Expr::IntLit(..) | Expr::FloatLit(..) | Expr::StrLit(..) | Expr::Tuple(..),
        ) => mismatch("a `Screen` from `screens`"),
        (PropType::Exclusive, Expr::StrLit(..)) => {
            mismatch("`true`, `false`, `ignore` or a number of pixels")
        }
        (
            PropType::List,
            Expr::IntLit(..) | Expr::FloatLit(..) | Expr::StrLit(..) | Expr::ClassRef(..),
        ) => mismatch("a list"),
        (PropType::Bool, Expr::IntLit(..) | Expr::StrLit(..) | Expr::FloatLit(..)) => {
            mismatch("a boolean")
        }
        (PropType::Class, e) if !matches!(e, Expr::ClassRef(..)) => {
            mismatch("a style class (.name)")
        }
        (PropType::WeightAxis, Expr::IntLit(n, _)) => {
            if (100..=900).contains(n) {
                None
            } else {
                Some(CompileError::AttributeTypeMismatch {
                    span,
                    expected: "a weight on the 100..=900 axis".to_string(),
                })
            }
        }
        (PropType::WeightAxis, Expr::Ident(sym, _)) => {
            let tok = sym.as_str();
            if WEIGHT.contains(&tok) {
                None
            } else {
                let hint = closest_match(tok, WEIGHT.iter().copied()).map(str::to_string);
                Some(CompileError::AttributeTypeMismatch {
                    span,
                    expected: hint.map_or_else(
                        || format!("one of {WEIGHT:?}, or a number 100..=900"),
                        |h| {
                            format!(
                                "one of {WEIGHT:?} (did you mean `{h}`?), or a number 100..=900"
                            )
                        },
                    ),
                })
            }
        }
        (PropType::WeightAxis, Expr::StrLit(..) | Expr::FloatLit(..)) => {
            mismatch("one of the weight keywords, or a whole number 100..=900")
        }
        (PropType::Variations, Expr::Tuple(args, _)) => args.iter().find_map(|a| match &a.name {
            Some(n) if n.as_str().len() == 4 && n.as_str().is_ascii() => None,
            Some(n) => Some(CompileError::AttributeTypeMismatch {
                span: a.value.span(),
                expected: format!(
                    "an axis tag of four letters, like `FILL` or `wght` (got `{}`)",
                    n.as_str()
                ),
            }),
            None => Some(CompileError::AttributeTypeMismatch {
                span: a.value.span(),
                expected: "a named axis, like `FILL: 1`".to_string(),
            }),
        }),
        (PropType::Variations, _) => mismatch("axis settings, like `(FILL: 1, wght: 500)`"),
        (PropType::Palette(names), Expr::Tuple(args, _)) => args.iter().find_map(|a| {
            let Some(n) = &a.name else {
                return Some(CompileError::AttributeTypeMismatch {
                    span: a.value.span(),
                    expected: format!("a named colour, like `{}: 0xCF8E6D`", names[0]),
                });
            };
            if names.contains(&n.as_str()) {
                return check_value_type(PropType::Color, &a.value);
            }
            let hint = closest_match(n.as_str(), names.iter().copied())
                .map(|h| format!(" (did you mean `{h}`?)"))
                .unwrap_or_default();
            Some(CompileError::AttributeTypeMismatch {
                span: a.value.span(),
                expected: format!("one of {names:?}{hint}, but the name is `{}`", n.as_str()),
            })
        }),
        (PropType::Palette(names), Expr::IntLit(..) | Expr::FloatLit(..) | Expr::StrLit(..)) => {
            mismatch(&format!("named colours, like `({}: 0xCF8E6D)`", names[0]))
        }
        (PropType::FontFamily, Expr::IntLit(..) | Expr::FloatLit(..) | Expr::ClassRef(..)) => {
            mismatch("a font family declared in [assets.fonts]")
        }
        (PropType::Enum(set), Expr::StrLit(parts, _)) => {
            // A keyword may be written as a plain string (`fit: "cover"`); one
            // outside the set is as much a mistake as a bare word outside it.
            // An interpolated string is not a token and is left alone.
            let [StrPart::Text(tok)] = parts.as_slice() else {
                return None;
            };
            if set.contains(&tok.as_str()) {
                None
            } else {
                let hint = closest_match(tok, set.iter().copied()).map(str::to_string);
                Some(CompileError::AttributeTypeMismatch {
                    span,
                    expected: hint.map_or_else(
                        || format!("one of {set:?}"),
                        |h| format!("one of {set:?} (did you mean `{h}`?)"),
                    ),
                })
            }
        }
        // A keyword is written bare (`hidden`) or with its leading dot
        // (`.hidden`), which the parser reads as a class reference.
        (PropType::Enum(set), Expr::Ident(sym, _) | Expr::ClassRef(sym, _)) => {
            let tok = sym.as_str();
            if tok == "true" || tok == "false" || set.contains(&tok) {
                None
            } else {
                let hint = closest_match(tok, set.iter().copied()).map(str::to_string);
                Some(CompileError::AttributeTypeMismatch {
                    span,
                    expected: hint.map_or_else(
                        || format!("one of {set:?}"),
                        |h| format!("one of {set:?} (did you mean `{h}`?)"),
                    ),
                })
            }
        }
        // A conditional of keywords (`a11y_role: on ? toggle_button : button`):
        // each branch is a keyword of its own, so each is held to the set.
        (PropType::Enum(_), Expr::Ternary { then, els, .. }) => {
            check_value_type(ty, then).or_else(|| {
                // A `match` that covers every case is a chain of these, and ends
                // in a `none` in its own place that nothing reaches.
                let unreached = matches!(els.as_ref(), Expr::Ident(word, at)
                    if word.as_str() == "none" && *at == span);
                (!unreached).then(|| check_value_type(ty, els)).flatten()
            })
        }
        _ => None,
    }
}

// ── Canvas shape commands (RFC-0020) ─────────────────────────────────────────

/// The closed set of shape-command names valid inside a `Canvas` body
/// (RFC-0020 §"Shape commands").
pub const SHAPE_COMMAND_NAMES: &[&str] = &[
    "arc", "circle", "line", "rect", "ngon", "path", "bezier", "text",
];

/// The commands a `path { … }` body may contain (RFC-0037 Tier-2).
///
/// A closed set, like the shape commands: a path is built from moves, lines
/// and curves, and a name outside this list is a typo rather than an
/// extension point.
pub const PATH_COMMAND_NAMES: &[&str] = &["move", "line", "cubic", "quad", "close"];

/// Whether `name` is one of the RFC-0037 path commands.
#[must_use]
pub fn is_path_command(name: &str) -> bool {
    PATH_COMMAND_NAMES.contains(&name)
}

/// The parameters one path command takes, in order (RFC-0037).
///
/// Coordinate pairs rather than the RFC sketch's `Vec2` arguments, because
/// every other canvas command spells a point as two numbers and one command
/// spelling it differently is a rule nobody can remember.
#[must_use]
pub fn path_command_params(name: &str) -> ShapeParams {
    match name {
        "move" | "line" => &[("x", PropType::Float), ("y", PropType::Float)],
        "quad" => &[
            ("cx", PropType::Float),
            ("cy", PropType::Float),
            ("x", PropType::Float),
            ("y", PropType::Float),
        ],
        "cubic" => &[
            ("c1x", PropType::Float),
            ("c1y", PropType::Float),
            ("c2x", PropType::Float),
            ("c2y", PropType::Float),
            ("x", PropType::Float),
            ("y", PropType::Float),
        ],
        _ => &[],
    }
}

/// The type of the named argument `param` of the canvas shape or path
/// command `command`, if it takes one by that name.
#[must_use]
pub fn shape_argument_type(command: &str, param: &str) -> Option<PropType> {
    let find = |params: ShapeParams| {
        params
            .iter()
            .find(|(name, _)| *name == param)
            .map(|(_, ty)| *ty)
    };
    if is_path_command(command) {
        return find(path_command_params(command));
    }
    if !is_shape_command(command) {
        return None;
    }
    let (required, optional) = shape_geometry(command);
    find(required)
        .or_else(|| find(optional))
        .or_else(|| find(SHAPE_PAINT_PARAMS))
}

/// Whether `name` is one of the RFC-0020 shape commands.
#[must_use]
pub fn is_shape_command(name: &str) -> bool {
    SHAPE_COMMAND_NAMES.contains(&name)
}

/// Fill-rule tokens (RFC-0037): which points a self-intersecting path
/// encloses. `nonzero` is the default everywhere that has one.
const WINDING: &[&str] = &["nonzero", "even_odd"];

/// Line-cap tokens (RFC-0020 §"Stroke and fill").
const CAP: &[&str] = &["butt", "round", "square"];
/// Line-join tokens. Accepted for forward-compatibility; v1's shape set has
/// no polyline joints (`rect` corners are exact SDF, `bezier` flattens to
/// round-capped segments), so the value does not yet change rendering.
const JOIN: &[&str] = &["miter", "round", "bevel"];

/// The stroke/fill/paint parameters every geometric shape accepts
/// (RFC-0020 §"Stroke and fill").
const SHAPE_PAINT_PARAMS: &[(&str, PropType)] = &[
    ("stroke", PropType::Color),
    // RFC-0035 §"Canvas arc strokes": a gradient along the *stroke*, spelled
    // apart from `path`'s `gradient:` because they paint different things. One
    // name meaning the fill's ramp on one command and the stroke's on another
    // would be a rule to remember rather than a name to read. Typed loosely
    // here for the same reason `path`'s is: the value is a named tuple that
    // the lowering parses and reports on.
    ("stroke_gradient", PropType::Str),
    // The fill's, as on a `path`. An instance holds one ramp, so a shape takes
    // one or the other.
    ("gradient", PropType::Str),
    // The shape's own light round it, as the blur of a shadow.
    ("halo", PropType::Float),
    ("stroke_width", PropType::Float),
    ("cap", PropType::Enum(CAP)),
    ("join", PropType::Enum(JOIN)),
    ("fill", PropType::Color),
    ("dash", PropType::Vec2),
    ("dash_offset", PropType::Float),
    ("opacity", PropType::Float),
];

/// A static table of shape-parameter `(name, type)` pairs.
pub type ShapeParams = &'static [(&'static str, PropType)];

/// Geometry parameters per shape command: `(required, optional)` name/type
/// pairs, not counting the shared [`SHAPE_PAINT_PARAMS`].
fn shape_geometry(name: &str) -> (ShapeParams, ShapeParams) {
    match name {
        "arc" => (
            &[
                ("cx", PropType::Float),
                ("cy", PropType::Float),
                ("r", PropType::Float),
            ],
            // `start`/`sweep` default to 0°/360°, an unswept arc is a circle.
            &[("start", PropType::Float), ("sweep", PropType::Float)],
        ),
        "circle" => (
            &[
                ("cx", PropType::Float),
                ("cy", PropType::Float),
                ("r", PropType::Float),
            ],
            &[],
        ),
        "line" => (
            &[
                ("x1", PropType::Float),
                ("y1", PropType::Float),
                ("x2", PropType::Float),
                ("y2", PropType::Float),
            ],
            &[],
        ),
        "rect" => (
            &[
                ("x", PropType::Float),
                ("y", PropType::Float),
                ("w", PropType::Float),
                ("h", PropType::Float),
            ],
            // `smooth` (RFC-0031 §S3): the `rect` kind's corner profile, the
            // same 0..1 scalar the box intrinsics take.
            &[("radius", PropType::Float), ("smooth", PropType::Float)],
        ),
        // RFC-0031 §"`ngon`": one parametric kind covering the great majority
        // of the Material 3 Expressive vocabulary. `n` is an integer literal
        // and is *not* animatable (§Q10), `morph` is what changes shape over
        // time.
        "ngon" => (
            &[
                ("cx", PropType::Float),
                ("cy", PropType::Float),
                ("r", PropType::Float),
                ("n", PropType::Int),
            ],
            &[
                ("corner", PropType::Float),
                ("inner", PropType::Float),
                ("notch", PropType::Float),
                ("rotate", PropType::Angle),
            ],
        ),
        // Tier-1 (`d:`, rasterised through the MSDF atlas) and Tier-2 (a
        // command body, tessellated) are the same command with two spellings,
        // because they are the same shape drawn by whichever pipeline suits
        // it: static art amortises a bake, dynamic geometry does not
        // (RFC-0037's dividing line).
        "path" => (
            &[],
            &[
                ("d", PropType::Str),
                ("gradient", PropType::Str),
                ("winding", PropType::Enum(WINDING)),
            ],
        ),
        "bezier" => (
            &[
                ("x1", PropType::Float),
                ("y1", PropType::Float),
                ("cx1", PropType::Float),
                ("cy1", PropType::Float),
                ("cx2", PropType::Float),
                ("cy2", PropType::Float),
                ("x2", PropType::Float),
                ("y2", PropType::Float),
            ],
            &[],
        ),
        // Canvas `text`: positional content (the string) is handled by the
        // caller; these are its named parameters.
        "text" => (
            &[("x", PropType::Float), ("y", PropType::Float)],
            &[
                ("color", PropType::Color),
                ("size", PropType::Float),
                ("align", PropType::Enum(&["start", "center", "end"])),
                // RFC-0067: a theme text style, as on a `Text`.
                ("typo", PropType::Typo),
            ],
        ),
        _ => (&[], &[]),
    }
}

/// Validates a `path { … }` body (RFC-0037): path commands only, each with the
/// parameters it takes, and a first command that establishes where the path
/// starts. A `for` or a `when` in the body writes commands from data, and the
/// commands inside it are checked exactly as written ones are.
pub fn validate_path_body(el: &ElementNode) -> Vec<CompileError> {
    let mut errs = Vec::new();
    // A path that starts with a `line` has no start point to draw from, and
    // picking one silently (the origin, the last path's end) is how a chart
    // ends up with a stray triangle nobody can explain. The first command is
    // the first one written, looking into a `for` or `when` that leads.
    if let Some(first) = first_path_command(&el.children) {
        if first.name.as_str() != "move" && is_path_command(first.name.as_str()) {
            errs.push(CompileError::PathMustStartWithMove { span: first.span });
        }
    }
    validate_path_members(&el.children, &mut errs);
    errs
}

/// The first command a path body writes, in source order.
fn first_path_command(members: &[Member]) -> Option<&ElementNode> {
    members.iter().find_map(|member| match member {
        Member::Element(cmd) => Some(cmd),
        Member::For { body, .. } => first_path_command(body),
        Member::When { then, els, .. } => {
            first_path_command(then).or_else(|| els.as_deref().and_then(first_path_command))
        }
        Member::Match { arms, .. } => arms.iter().find_map(|a| first_path_command(&a.body)),
        _ => None,
    })
}

/// A `key` on a `for` that draws shapes (RFC-0068 §4b) changes nothing.
fn push_key_in_canvas(key: Option<&Expr>, errs: &mut Vec<CompileError>) {
    if let Some(key) = key {
        errs.push(CompileError::KeyInCanvasFor { span: key.span() });
    }
}

fn validate_path_members(members: &[Member], errs: &mut Vec<CompileError>) {
    for member in members {
        let cmd = match member {
            Member::Element(cmd) => cmd,
            Member::For { key, body, .. } => {
                push_key_in_canvas(key.as_ref(), errs);
                validate_path_members(body, errs);
                continue;
            }
            Member::Match { arms, .. } => {
                for arm in arms {
                    validate_path_members(&arm.body, errs);
                }
                continue;
            }
            Member::When { then, els, .. } => {
                validate_path_members(then, errs);
                if let Some(els) = els {
                    validate_path_members(els, errs);
                }
                continue;
            }
            _ => continue,
        };
        let name = cmd.name.as_str();
        if !is_path_command(name) {
            errs.push(CompileError::UnknownShapeCommand {
                span: cmd.span,
                name: name.to_string(),
                hint: closest_match(name, PATH_COMMAND_NAMES.iter().copied()).map(str::to_string),
            });
            continue;
        }

        let params = path_command_params(name);
        let positional = cmd.content.iter().filter(|a| a.name.is_none()).count();
        let named = cmd.content.len() - positional;
        if positional > 0 && positional != params.len() {
            errs.push(CompileError::ArityMismatch {
                span: cmd.span,
                name: name.to_string(),
                expected: params.len(),
                found: positional,
            });
        }
        for arg in &cmd.content {
            let Some(argname) = &arg.name else { continue };
            let known = params.iter().find(|(k, _)| *k == argname.as_str());
            match known {
                Some((_, ty)) => {
                    if let Some(err) = check_value_type(*ty, &arg.value) {
                        errs.push(err);
                    }
                }
                None => errs.push(CompileError::UnknownShapeParam {
                    span: arg.value.span(),
                    shape: name.to_string(),
                    name: argname.as_str().to_string(),
                    hint: closest_match(argname.as_str(), params.iter().map(|(k, _)| *k))
                        .map(str::to_string),
                }),
            }
        }
        if positional == 0 && named < params.len() {
            errs.push(CompileError::ArityMismatch {
                span: cmd.span,
                name: name.to_string(),
                expected: params.len(),
                found: named,
            });
        }
    }
}

/// Validates a `Canvas` element (RFC-0020 §1): required `width`/`height`
/// props, and a body of shape commands only, each checked against its
/// geometry/paint parameter contract with the same precision as RFC-0005 §5's
/// attribute rules. Call alongside [`validate_element`] (which covers the
/// canvas's own attrs/events through the ordinary intrinsic contract).
#[must_use]
pub fn validate_canvas(el: &ElementNode, attrs: &[Attr]) -> Vec<CompileError> {
    validate_canvas_in(el, attrs, Known::default())
}

/// [`validate_canvas`] against a theme (motion tokens in a shape's `with`).
#[must_use]
pub fn validate_canvas_in(el: &ElementNode, attrs: &[Attr], known: Known<'_>) -> Vec<CompileError> {
    let mut errs = Vec::new();

    // A canvas is a fixed-size surface: it never sizes to content, so both
    // dimensions are required up front.
    let has_prop = |name: &str| {
        attrs
            .iter()
            .any(|a| a.name.as_str() == name && matches!(a.kind, AttrKind::Prop { .. }))
    };
    if !has_prop("width") || !has_prop("height") {
        errs.push(CompileError::CanvasMissingSize { span: el.span });
    }

    validate_canvas_body(&el.children, &mut errs, known);
    validate_group_cap(el, attrs, &mut errs);
    validate_group_mode(el, attrs, &mut errs);
    errs
}

/// RFC-0031 §Q4/§Q5/§Q6: the rules a *combine mode* imposes on a `Canvas`.
///
/// - `fuse` and `morph` are mutually exclusive ([`ConflictingGroupMode`]). Not a
///   preference: morphing between fused sub-groups needs a member to itself be
///   a group head, which turns a flat contiguous range into a tree and the
///   unrolled fragment loop into recursion.
/// - A fused group has **one** outline, the fused boundary, and it is drawn
///   with the first shape's stroke properties, since that is the only place
///   they can come from. A stroke on any *later* member is therefore inert
///   ([`StrokeInFusionGroup`], a *warning*, since the shape still renders
///   correctly and only the property is ignored).
/// - A fused stroke cannot be dashed ([`DashOnFusedStroke`], an error, since
///   there is no arc length to dash along and an approximation would crawl).
///
/// [`ConflictingGroupMode`]: CompileError::ConflictingGroupMode
/// [`StrokeInFusionGroup`]: CompileError::StrokeInFusionGroup
/// [`DashOnFusedStroke`]: CompileError::DashOnFusedStroke
/// Walks a fused `Canvas` body reporting the stroke properties a member
/// cannot own (RFC-0031 §Q5/§Q6). `seen` counts the shapes walked so far: the
/// first shape's paint *is* the group's, so only a later shape's stroke is
/// genuinely inert.
fn walk_fused_members(members: &[Member], seen: &mut usize, errs: &mut Vec<CompileError>) {
    for member in members {
        match member {
            Member::Element(child) if is_shape_command(child.name.as_str()) => {
                let first = *seen == 0;
                *seen += 1;
                for arg in &child.content {
                    let Some(name) = arg.name.as_ref().map(crate::symbol::Symbol::as_str) else {
                        continue;
                    };
                    // A dash is refused on any member, first included:
                    // there is no arc length along a fused boundary to dash
                    // along, whichever shape asked for it.
                    if name == "dash" || name == "dash_offset" {
                        errs.push(CompileError::DashOnFusedStroke {
                            span: arg.value.span(),
                        });
                    } else if !first && matches!(name, "stroke" | "stroke_width" | "cap" | "join") {
                        errs.push(CompileError::StrokeInFusionGroup {
                            span: arg.value.span(),
                            param: name.to_string(),
                        });
                    }
                }
            }
            Member::For { body, .. } => walk_fused_members(body, seen, errs),
            Member::Match { arms, .. } => {
                for arm in arms {
                    walk_fused_members(&arm.body, seen, errs);
                }
            }
            Member::When { then, els, .. } => {
                walk_fused_members(then, seen, errs);
                if let Some(els) = els {
                    walk_fused_members(els, seen, errs);
                }
            }
            _ => {}
        }
    }
}

fn validate_group_mode(el: &ElementNode, attrs: &[Attr], errs: &mut Vec<CompileError>) {
    let mode_attr = |name: &str| {
        attrs
            .iter()
            .find(|a| a.name.as_str() == name && matches!(a.kind, AttrKind::Prop { .. }))
    };
    let fuse = mode_attr("fuse");
    if let (Some(_), Some(morph)) = (fuse, mode_attr("morph")) {
        errs.push(CompileError::ConflictingGroupMode { span: morph.span });
    }
    if fuse.is_none() && mode_attr("morph").is_some() {
        // Read the way the renderer reads a keyword: a bare word, or a
        // plain string holding one.
        let resample = mode_attr("morph_mode").is_some_and(|a| match &a.kind {
            AttrKind::Prop {
                value: Expr::Ident(word, _),
            } => word.as_str() == "resample",
            AttrKind::Prop {
                value: Expr::StrLit(parts, _),
            } => matches!(parts.as_slice(), [crate::parser::ast::StrPart::Text(s)] if s == "resample"),
            _ => false,
        });
        validate_morph_paths(&el.children, resample, errs);
    }
    let Some(_) = fuse else { return };

    // Per-member stroke properties inside a fusion group. `seen` counts the
    // shapes walked so far: the first one's paint *is* the group's, so only a
    // later shape's stroke is genuinely inert.
    walk_fused_members(&el.children, &mut 0, errs);
}

/// RFC-0031 §S11: the rules a `morph:` sequence of body paths must meet.
///
/// Body paths morph command by command, which needs every path to have the
/// same commands in the same order as the one it blends into, and that
/// includes the last path blending back into the first, because the sequence
/// wraps (§S10). The first command that disagrees is named, with the path it
/// belongs to. A sequence that mixes body paths with any other shape, or holds
/// a `path(d: …)`, is refused too: those morph as distance fields on the GPU
/// and a sequence cannot be both.
///
/// The structure check needs the sequence's order, which only a body of
/// literal shapes fixes. When the body chooses its members with `when` or
/// generates them with `for`, the render pass checks the two paths it is about
/// to blend instead, against the same rule.
///
/// Under `morph_mode: resample` the commands may differ, and what has to
/// agree is the number of subpaths: resampling pairs outline with outline.
fn validate_morph_paths(members: &[Member], resample: bool, errs: &mut Vec<CompileError>) {
    let mut shapes = Vec::new();
    collect_morph_members(members, &mut shapes);
    let is_body_path = |e: &ElementNode| e.name.as_str() == "path" && !e.children.is_empty();
    if !shapes.iter().any(|e| is_body_path(e)) {
        for e in shapes.iter().filter(|e| e.name.as_str() == "path") {
            errs.push(CompileError::MorphMemberKind {
                span: e.span,
                reason: "`path(d: …)` cannot morph: write the path with a body of \
                         `move`/`line`/`quad`/`cubic`/`close` commands, which morph \
                         command by command"
                    .to_string(),
            });
        }
        return;
    }
    for e in shapes.iter().filter(|e| !is_body_path(e)) {
        errs.push(CompileError::MorphMemberKind {
            span: e.span,
            reason: format!(
                "`{}` cannot share a morph with body paths: paths morph command by \
                 command and other shapes as distance fields; give each its own `Canvas`",
                if e.name.as_str() == "path" {
                    "path(d: …)"
                } else {
                    e.name.as_str()
                }
            ),
        });
    }
    let literal = members.iter().all(|m| matches!(m, Member::Element(_)));
    if !literal {
        return;
    }
    let paths: Vec<&ElementNode> = shapes.into_iter().filter(|e| is_body_path(e)).collect();
    let n = paths.len();
    if n < 2 {
        return;
    }
    // Every neighbouring pair, and the wrap from the last back to the first
    // (for two paths that is the same pair, so it is not checked twice).
    let pairs = (1..n)
        .map(|k| (k - 1, k))
        .chain((n > 2).then_some((n - 1, 0)));
    for (from, to) in pairs {
        let err = if resample {
            subpath_mismatch(paths[from], paths[to], to)
        } else {
            morph_mismatch(paths[from], paths[to], to)
        };
        if let Some(err) = err {
            errs.push(err);
        }
    }
}

/// The diagnostic for two paths of a resampled morph whose subpath counts
/// differ; `None` when they agree.
fn subpath_mismatch(from: &ElementNode, to: &ElementNode, member: usize) -> Option<CompileError> {
    let count = |p: &ElementNode| {
        path_command_names(p)
            .iter()
            .filter(|(name, _)| *name == "move")
            .count()
    };
    let (expected, found) = (count(from), count(to));
    (expected != found).then_some(CompileError::MorphSubpathMismatch {
        span: to.span,
        member,
        expected,
        found,
    })
}

/// The literal shape commands of a morph body, `when` branches included, in
/// order. `for` bodies are skipped: what they generate is data.
fn collect_morph_members<'a>(members: &'a [Member], out: &mut Vec<&'a ElementNode>) {
    for member in members {
        match member {
            Member::Element(child) if is_shape_command(child.name.as_str()) => out.push(child),
            Member::When { then, els, .. } => {
                collect_morph_members(then, out);
                if let Some(els) = els {
                    collect_morph_members(els, out);
                }
            }
            Member::Match { arms, .. } => {
                for arm in arms {
                    collect_morph_members(&arm.body, out);
                }
            }
            _ => {}
        }
    }
}

/// The command names of a path body, in order, with their spans.
fn path_command_names(path: &ElementNode) -> Vec<(&str, crate::diagnostics::Span)> {
    path.children
        .iter()
        .filter_map(|m| match m {
            Member::Element(cmd) => Some((cmd.name.as_str(), cmd.span)),
            _ => None,
        })
        .collect()
}

/// The first command at which `to` stops matching `from`, as the diagnostic
/// that names it; `None` when the two have the same structure.
fn morph_mismatch(from: &ElementNode, to: &ElementNode, member: usize) -> Option<CompileError> {
    let a = path_command_names(from);
    let b = path_command_names(to);
    let index =
        (0..a.len().max(b.len())).find(|&i| a.get(i).map(|c| c.0) != b.get(i).map(|c| c.0))?;
    let name = |c: Option<&(&str, crate::diagnostics::Span)>| {
        c.map_or_else(|| "the end of the path".to_string(), |c| c.0.to_string())
    };
    Some(CompileError::MorphPathMismatch {
        span: b.get(index).map_or(to.span, |c| c.1),
        member,
        index,
        expected: name(a.get(index)),
        found: name(b.get(index)),
    })
}

/// RFC-0031 §S5/§Q3: a `Canvas` that declares a combine mode turns its shapes
/// into one group's members, and a group holds at most
/// [`MAX_GROUP_MEMBERS`](byard_core::frame::MAX_GROUP_MEMBERS) of them.
///
/// Counted over the *written* shape commands. A `for` inside the body can
/// generate members from data, and how many is not knowable here, that case is
/// caught where it becomes knowable, at lowering, against the same cap. This
/// check is the one that names a source position, which is what makes it the
/// useful half.
fn validate_group_cap(el: &ElementNode, attrs: &[Attr], errs: &mut Vec<CompileError>) {
    let grouped = attrs.iter().any(|a| {
        GROUP_MODE_PROPS.contains(&a.name.as_str()) && matches!(a.kind, AttrKind::Prop { .. })
    });
    if !grouped {
        return;
    }
    let mut shapes = Vec::new();
    collect_group_members(&el.children, &mut shapes);
    if shapes.len() > byard_core::frame::MAX_GROUP_MEMBERS {
        errs.push(CompileError::TooManyGroupMembers {
            // The shape that broke the cap, not the canvas: the author needs to
            // know *which* one to move.
            span: shapes[byard_core::frame::MAX_GROUP_MEMBERS],
            max: byard_core::frame::MAX_GROUP_MEMBERS,
            found: shapes.len(),
        });
    }
}

/// The `Canvas` attributes that declare a combine mode (RFC-0031 §S4).
const GROUP_MODE_PROPS: &[&str] = &["fuse", "morph"];

/// Collects the spans of the shape commands a grouped `Canvas` body writes
/// literally, in order. `when` branches are both walked, either can be the one
/// that is taken, and `for` bodies are skipped, since their count is data.
fn collect_group_members(members: &[Member], out: &mut Vec<crate::diagnostics::Span>) {
    for member in members {
        match member {
            Member::Element(child) if is_shape_command(child.name.as_str()) => {
                out.push(child.span);
            }
            Member::When { then, els, .. } => {
                collect_group_members(then, out);
                if let Some(els) = els {
                    collect_group_members(els, out);
                }
            }
            Member::Match { arms, .. } => {
                for arm in arms {
                    collect_group_members(&arm.body, out);
                }
            }
            _ => {}
        }
    }
}

/// Validates a `Canvas` body: shape commands, and the `for`/`when` that
/// generate them (RFC-0020 §1).
///
/// `for` and `when` are admitted because a drawing surface whose shape count
/// cannot come from data cannot draw a chart, which is the thing a drawing
/// surface is for. Everything else stays rejected: a `var` or a `style` block
/// inside a canvas has no meaning to give it, and silently ignoring one is how
/// a developer spends an afternoon on a shape that was never going to appear.
fn validate_canvas_body(members: &[Member], errs: &mut Vec<CompileError>, known: Known<'_>) {
    for member in members {
        match member {
            Member::Element(child) if is_shape_command(child.name.as_str()) => {
                errs.extend(validate_shape(child, known));
            }
            Member::Element(child) => {
                let name = child.name.as_str();
                errs.push(CompileError::UnknownShapeCommand {
                    span: child.span,
                    name: name.to_string(),
                    hint: closest_match(name, SHAPE_COMMAND_NAMES.iter().copied())
                        .map(str::to_string),
                });
            }
            Member::For { key, body, .. } => {
                push_key_in_canvas(key.as_ref(), errs);
                validate_canvas_body(body, errs, known);
            }
            Member::Match { arms, .. } => {
                for arm in arms {
                    validate_canvas_body(&arm.body, errs, known);
                }
            }
            Member::When { then, els, .. } => {
                validate_canvas_body(then, errs, known);
                if let Some(els) = els {
                    validate_canvas_body(els, errs, known);
                }
            }
            // Declarations and style blocks are not shape commands. Reported
            // with the member keyword so the message reads naturally.
            Member::Var { span, .. } => push_non_shape(errs, *span, "var"),
            Member::Let { span, .. } => push_non_shape(errs, *span, "let"),
            Member::Fn { span, .. } => push_non_shape(errs, *span, "fn"),
            Member::Inject { span, .. } => push_non_shape(errs, *span, "inject"),
            Member::Provide { span, .. } => push_non_shape(errs, *span, "provide"),
            Member::Style { span, .. } => push_non_shape(errs, *span, "style"),
            Member::Route { kind, span, .. } => push_non_shape(errs, *span, kind.as_str()),
            Member::Lifecycle { kind, span, .. } => {
                push_non_shape(errs, *span, &format!("on {}", kind.as_str()));
            }
            Member::Timer { span, .. } => push_non_shape(errs, *span, "a timer"),
            Member::Measure { span, .. } => push_non_shape(errs, *span, "on measure"),
            Member::Change { span, .. } => push_non_shape(errs, *span, "on change"),
            Member::Shortcut { span, .. } => push_non_shape(errs, *span, "a shortcut"),
            Member::MemoryPressure { span, .. } => {
                push_non_shape(errs, *span, "on memory_pressure");
            }
            Member::Expr(e) => push_non_shape(errs, e.span(), "an expression"),
        }
    }
}

/// Helper for [`validate_canvas`]: a non-element member inside a `Canvas`.
fn push_non_shape(errs: &mut Vec<CompileError>, span: crate::diagnostics::Span, what: &str) {
    errs.push(CompileError::UnknownShapeCommand {
        span,
        name: what.to_string(),
        hint: None,
    });
}

/// Validates one shape command against its parameter contract (RFC-0020):
/// unknown parameters (with a Levenshtein hint), missing required geometry,
/// scalar-literal type mismatches, no attribute block, no children, and the
/// `path`-is-fill-only rule ([`CompileError::PathStrokeUnsupported`]).
#[must_use]
pub fn validate_shape(el: &ElementNode, known: Known<'_>) -> Vec<CompileError> {
    let mut errs = Vec::new();
    let shape = el.name.as_str();
    let (required, optional) = shape_geometry(shape);

    // Shape commands carry everything in their `(...)` argument list: an
    // attribute block or a children block has no meaning on one.
    for attr in &el.attrs {
        errs.push(CompileError::UnknownShapeParam {
            span: attr.span,
            shape: shape.to_string(),
            name: attr.name.as_str().to_string(),
            hint: None,
        });
    }
    if !el.children.is_empty() {
        // RFC-0037: except a `path`, whose body *is* its geometry.
        if shape == "path" {
            errs.extend(validate_path_body(el));
        } else {
            errs.push(CompileError::UnexpectedChildren {
                span: el.span,
                name: shape.to_string(),
            });
        }
    }

    let param_type = |name: &str| -> Option<PropType> {
        required
            .iter()
            .chain(optional)
            .chain(SHAPE_PAINT_PARAMS)
            .find(|(k, _)| *k == name)
            .map(|(_, t)| *t)
    };
    // `text` is fill-rendered glyphs, not a stroked path: it takes only its
    // own geometry/typography params, never the paint set.
    let paint_allowed = shape != "text";

    // `bezier` accepts the terse positional form (8 numbers, RFC-0020 table)
    // as well as the named form; `text` takes its content string positionally.
    let positional_budget = match shape {
        "bezier" => required.len(),
        "text" => 1,
        _ => 0,
    };
    let mut positional_seen = 0usize;

    for arg in &el.content {
        // A positional arg only spends the shape's positional budget
        // (`bezier`'s 8 coordinates, canvas `text`'s content string).
        let Some(name) = &arg.name else {
            positional_seen += 1;
            if positional_seen > positional_budget {
                errs.push(CompileError::UnknownShapeParam {
                    span: arg.value.span(),
                    shape: shape.to_string(),
                    name: "<positional>".to_string(),
                    hint: None,
                });
            }
            continue;
        };
        let pname = name.as_str();
        let takes = param_type(pname)
            .is_some_and(|_| paint_allowed || !SHAPE_PAINT_PARAMS.iter().any(|(k, _)| *k == pname))
            // A mesh and an MSDF have no distance for a halo to follow, and a
            // curve is many short lines whose halos would add up.
            && !(pname == "halo" && matches!(shape, "path" | "bezier"));
        if !takes {
            let candidates = required
                .iter()
                .chain(optional)
                .map(|(k, _)| *k)
                .chain(if paint_allowed {
                    SHAPE_PAINT_PARAMS
                        .iter()
                        .map(|(k, _)| *k)
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                })
                // A name the shape refuses is no advice about itself.
                .filter(|k| *k != pname);
            errs.push(CompileError::UnknownShapeParam {
                span: arg.value.span(),
                shape: shape.to_string(),
                name: pname.to_string(),
                hint: closest_match(pname, candidates).map(str::to_string),
            });
        } else if let Some(ty) = param_type(pname) {
            // RFC-0031 §Q10: `ngon`'s `n` is paint-class, it moves no
            // geometry, and still cannot animate, because there is no shape
            // between a pentagon and a hexagon. A fractional `n` leaves a
            // partial sector whose seam sweeps the shape *while animating*,
            // which is the only time the feature would be used. The diagnostic
            // names `morph`, so it teaches the right construct rather than
            // only refusing; it is deliberately *not* `LayoutPropNotAnimatable`,
            // whose reason (and whose remedy) are different ones.
            if shape == "ngon" && pname == "n" {
                if let Expr::Animated { span, .. } = &arg.value {
                    errs.push(CompileError::NotAnimatable {
                        span: *span,
                        prop: "n".to_string(),
                        use_instead: "morph".to_string(),
                    });
                }
            }
            if matches!(pname, "gradient" | "stroke_gradient") {
                check_animated_gradient(&arg.value, &mut errs);
            }
            // Same literal-level check as attribute values, including the
            // RFC-0010 `with` animation chain walk.
            let mut target = &arg.value;
            while let Expr::Animated { value, anim, .. } = target {
                if let Err(err) = crate::interp::anim::resolve_curve_in(anim, known) {
                    errs.push(err);
                }
                target = value;
            }
            if let Some(err) = check_value_type(ty, target) {
                errs.push(err);
            }
        }
    }

    // Required geometry. A fully-positional `bezier` (all 8 coordinates in
    // order) satisfies its required set; canvas `text`'s positional content
    // string is checked separately below.
    let named_has = |name: &str| {
        el.content
            .iter()
            .any(|a| a.name.as_ref().is_some_and(|n| n.as_str() == name))
    };
    let bezier_positional = shape == "bezier" && positional_seen == required.len();
    if !bezier_positional {
        for (name, _) in required {
            if !named_has(name) {
                errs.push(CompileError::MissingShapeParam {
                    span: el.span,
                    shape: shape.to_string(),
                    name: (*name).to_string(),
                });
            }
        }
    }
    if shape == "text" && positional_seen == 0 {
        errs.push(CompileError::MissingShapeParam {
            span: el.span,
            shape: shape.to_string(),
            name: "content".to_string(),
        });
    }

    // A shape's instance carries one ramp. A `path` is a mesh for its fill and
    // another for its outline, so it may have both.
    if shape != "path" && named_has("stroke_gradient") {
        let fill_ramp = el
            .content
            .iter()
            .find(|a| a.name.as_ref().is_some_and(|n| n.as_str() == "gradient"));
        if let Some(arg) = fill_ramp {
            errs.push(CompileError::ConflictingGradients {
                span: arg.value.span(),
            });
        }
    }

    // RFC-0020 §2 Tier 2 is fill-only in v1: stroking a `path` is rejected
    // rather than silently ignored (never-silent, RFC-0002 D4 spirit).
    if shape == "path" {
        // A path with a body is stroked as a mesh (`stroke`, `stroke_width`,
        // `cap`, `join`); a dash is not, and neither is a `d:` path, which is
        // baked as a fill.
        let strokes: &[&str] = if el.children.is_empty() {
            &[
                "stroke",
                "stroke_width",
                "cap",
                "join",
                "dash",
                "dash_offset",
            ]
        } else {
            &["dash", "dash_offset"]
        };
        if el.content.iter().any(|a| {
            a.name
                .as_ref()
                .is_some_and(|n| strokes.contains(&n.as_str()))
        }) {
            errs.push(CompileError::PathStrokeUnsupported { span: el.span });
        }
    }

    errs
}

/// An axis-aligned rectangle in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

impl Rect {
    /// Creates a rectangle.
    #[must_use]
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
}

/// Minimum hit-target size in logical pixels (RFC-0003 E8).
pub const HIT_MIN: f32 = 44.0;

/// Default MSDF distance range in atlas texels for a `VectorIcon` (RFC-0009
/// §2-E), used by the placeholder lowering until the generator bakes a
/// per-glyph value. Ties to the generation grid (a 32² grid with a 4-texel
/// range gives a clean edge under heavy magnification).
pub const VECTOR_DEFAULT_PX_RANGE: f32 = 4.0;

/// Inflates an interactive element's collision rect to at least 44×44, centered
/// on the original rect and clamped to `parent` (RFC-0003 E8).
#[must_use]
pub fn inflate_hit_rect(rect: Rect, parent: Rect) -> Rect {
    let w = rect.w.max(HIT_MIN);
    let h = rect.h.max(HIT_MIN);
    let cx = rect.x + rect.w / 2.0;
    let cy = rect.y + rect.h / 2.0;
    let x = (cx - w / 2.0).clamp(parent.x, (parent.x + parent.w - w).max(parent.x));
    let y = (cy - h / 2.0).clamp(parent.y, (parent.y + parent.h - h).max(parent.y));
    Rect { x, y, w, h }
}

/// Whether a colour value carries an alpha byte: the lexer's >6-digit-hex
/// tag ([`crate::lexer::COLOR_HAS_ALPHA_TAG`], which is what distinguishes
/// `0x00FFFFFF` from `0xFFFFFF`), or, for computed/theme values that never
/// went through a literal, the RFC-0011 magnitude heuristic (above
/// `0xFFFFFF` is alpha-first `0xAARRGGBB`).
#[must_use]
pub fn color_has_alpha(hex: i64) -> bool {
    #[allow(clippy::cast_sign_loss)]
    let magnitude = (hex as u64) & 0xFFFF_FFFF;
    hex & crate::lexer::COLOR_HAS_ALPHA_TAG != 0 || magnitude > 0x00FF_FFFF
}

/// [`color_to_rgba`] with the alpha byte auto-detected via
/// [`color_has_alpha`], the one resolver every alpha-aware colour consumer
/// (ripple ink, `backdrop_tint`, shape colours) funnels through.
#[must_use]
pub fn color_rgba_auto(hex: i64) -> [f32; 4] {
    color_to_rgba(hex, color_has_alpha(hex))
}

/// Parses a `Color` integer into **linear-space** RGBA `[f32; 4]` (6-digit ⇒
/// opaque, 8-digit ⇒ alpha-first `0xAARRGGBB`), RFC-0005 §1.
///
/// # Why the transfer function is here
///
/// A colour is *written* the way a designer reads it, `0x5B8DEF` is the number
/// out of the design tool, which is an sRGB-encoded triple. Everything
/// downstream of this function is linear: `RenderFrame`'s colours are
/// documented as linear, the shaders blend in linear, and the surface is an
/// sRGB format precisely so the GPU encodes once on write.
///
/// Handing the encoded bytes straight through skipped the decode, so every
/// colour in the engine was encoded twice and displayed lighter and flatter
/// than it was written: `0x808080` reached the screen as `0xBC`. Blends were
/// wrong in the same direction, because a mix of two encoded values is not the
/// encoding of their mix, which is why gradients and shadows washed out worst.
///
/// Alpha is **not** transferred: it is a coverage fraction, not a colour, and
/// has never been gamma-encoded.
///
/// The transfer itself lives in [`byard_core::color`], because a package's
/// native view writes colours too and one engine has one colour space
/// (RFC-0039).
#[must_use]
pub fn color_to_rgba(hex: i64, alpha_byte: bool) -> [f32; 4] {
    byard_core::color::to_rgba(hex, alpha_byte)
}

pub use byard_core::color::srgb_to_linear;

#[cfg(test)]
mod tests;
