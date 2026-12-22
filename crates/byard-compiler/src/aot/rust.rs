//! Emit platform-independent state and a shared visitor for both targets.
use super::Lower;
use std::fmt::Write as _;

pub(super) const SCHEMA: u32 = 6;

const FORMAT_HELPER: &str = r#"
#[allow(dead_code)]
enum ByldArg<'a> {
    None,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(&'a str),
}
struct ByldSpec {
    group: bool,
    decimals: Option<u8>,
    width: Option<u16>,
    zero: bool,
    align: Option<char>,
    fill: Option<char>,
    percent: bool,
}
#[allow(clippy::cast_precision_loss)]
fn byld_format(value: ByldArg<'_>, spec: ByldSpec) -> String {
    let number = matches!(value, ByldArg::Int(_) | ByldArg::Float(_));
    let mut text = match value {
        ByldArg::None => String::new(),
        ByldArg::Int(n) if spec.percent => {
            let f = n as f64 * 100.0;
            match spec.decimals {
                Some(d) => byld_format_fixed(f, d),
                None => f.to_string(),
            }
        }
        ByldArg::Int(n) => match spec.decimals {
            Some(d) => byld_format_fixed(n as f64, d),
            None => n.to_string(),
        },
        ByldArg::Float(f) if spec.percent => {
            let f = f * 100.0;
            match spec.decimals {
                Some(d) => byld_format_fixed(f, d),
                None => f.to_string(),
            }
        }
        ByldArg::Float(f) => match spec.decimals {
            Some(d) => byld_format_fixed(f, d),
            None => f.to_string(),
        },
        ByldArg::Bool(b) => b.to_string(),
        ByldArg::Str(s) => s.to_string(),
    };
    if spec.group && number {
        text = byld_group_thousands(&text);
    }
    if spec.percent && number {
        text.push('%');
    }
    byld_pad_to_width(text, spec, number)
}
fn byld_format_fixed(f: f64, decimals: u8) -> String {
    let s = format!("{f:.*}", usize::from(decimals));
    match s.strip_prefix('-') {
        Some(abs) if abs.bytes().all(|b| matches!(b, b'0' | b'.')) => abs.to_string(),
        _ => s,
    }
}
fn byld_pad_to_width(text: String, spec: ByldSpec, number: bool) -> String {
    let Some(width) = spec.width.map(usize::from) else {
        return text;
    };
    let len = text.chars().count();
    if len >= width {
        return text;
    }
    let gap = width - len;
    if spec.zero && number && spec.align.is_none() {
        let (sign, digits) = match text.strip_prefix('-') {
            Some(rest) => ("-", rest),
            None => ("", text.as_str()),
        };
        return format!("{sign}{}{digits}", "0".repeat(gap));
    }
    let align = spec.align.unwrap_or(if number { '>' } else { '<' });
    let (left, right) = match align {
        '<' => (0, gap),
        '^' => (gap / 2, gap - gap / 2),
        _ => (gap, 0),
    };
    let fill = spec.fill.unwrap_or(' ').to_string();
    format!("{}{text}{}", fill.repeat(left), fill.repeat(right))
}
fn byld_group_thousands(text: &str) -> String {
    let (sign, unsigned) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let digits = unsigned.bytes().take_while(u8::is_ascii_digit).count();
    if digits < 4 {
        return text.to_string();
    }
    let (whole, fraction) = unsigned.split_at(digits);
    let mut out = String::with_capacity(text.len() + digits / 3);
    out.push_str(sign);
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (digits - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out.push_str(fraction);
    out
}
"#;

const COLOR_HELPER: &str = r"
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss, clippy::cast_sign_loss)]
fn byld_color(hex: i64) -> [f32; 4] {
    fn linear(byte: u32) -> f32 {
        let c = (byte & 0xFF) as f32 / 255.0;
        if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    }
    let v = hex as u32;
    let alpha = hex & (1 << 32) != 0 || (hex as u64 & 0xFFFF_FFFF) > 0x00FF_FFFF;
    [
        linear(v >> 16),
        linear(v >> 8),
        linear(v),
        if alpha { (v >> 24) as f32 / 255.0 } else { 1.0 },
    ]
}
";

const ROWS: &str = r"
enum OwnedKey {
    Str(Box<str>),
    Int(i64),
}
impl OwnedKey {
    fn borrowed(&self) -> Key<'_> {
        match self {
            Self::Str(key) => Key::Str(key),
            Self::Int(key) => Key::Int(*key),
        }
    }
}
#[allow(dead_code)]
struct WhenState<T> {
    mounted: bool,
    state: Option<T>,
}
#[allow(dead_code)]
impl<T> WhenState<T> {
    fn new() -> Self {
        Self { mounted: false, state: None }
    }
}
struct Rows<T> {
    keys: Vec<OwnedKey>,
    visible: Vec<(usize, usize)>,
    state: Vec<T>,
}
impl<T> Rows<T> {
    fn new() -> Self {
        Self { keys: Vec::new(), visible: Vec::new(), state: Vec::new() }
    }

    fn sync<I>(
        &mut self,
        next_token: &mut usize,
        items: &[I],
        key: impl Fn(&I) -> Key<'_>,
        mut init: impl FnMut(usize, &I) -> T,
    ) {
        if self.keys.len() == items.len()
            && self.keys.iter().zip(items).all(|(old, item)| old.borrowed() == key(item))
        {
            return;
        }
        // Move retained state into the new list order and discard retired keys.
        let mut previous: std::collections::HashMap<_, _> = self.visible.drain(..)
            .zip(self.state.drain(..))
            .map(|((item_index, token), state)| (self.keys[item_index].borrowed(), (token, state)))
            .collect();
        let mut seen = std::collections::HashSet::new();
        let mut keys = Vec::with_capacity(items.len());
        for (item_index, item) in items.iter().enumerate() {
            let key = key(item);
            if seen.insert(key) {
                let (token, state) = previous.remove(&key).unwrap_or_else(|| {
                    let token = *next_token;
                    *next_token += 1;
                    let row_index = self.visible.len();
                    (token, init(row_index, item))
                });
                self.visible.push((item_index, token));
                self.state.push(state);
            }
            keys.push(match key {
                Key::Int(value) => OwnedKey::Int(value),
                Key::Str(value) => OwnedKey::Str(value.into()),
            });
        }
        self.keys = keys;
    }
}
";

pub(super) fn emit(lower: &Lower<'_>, window: bool) -> String {
    let model = &lower.model;
    let mut out = format!(
        "/// Native interface version.\npub const SCHEMA: u32 = {SCHEMA};\n/// Byld edition.\npub const EDITION: &str = {:?};\n",
        lower.edition()
    );
    out.push_str(
        r"
/// Key identifying a repeated row.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key<'a> {
    /// A string key borrowed from the view.
    Str(&'a str),
    /// An integer key.
    Int(i64),
}
/// The kind of a layout container.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A vertical stack by default.
    Column,
    /// A horizontal stack.
    Row,
    /// A general container; vertical unless its direction says otherwise.
    Box,
}
/// Cross-axis alignment of a container's children.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    /// Pack against the start of the cross axis.
    Start,
    /// Center on the cross axis.
    Center,
    /// Pack against the end of the cross axis.
    End,
    /// Fill the cross axis.
    Stretch,
}
/// Main-axis distribution of a container's children.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    /// Pack against the start.
    Start,
    /// Center.
    Center,
    /// Pack against the end.
    End,
    /// Even space between children.
    Between,
    /// Even space around children.
    Around,
    /// Even space including both ends.
    Evenly,
}
/// Layout and paint data of one node, as written; `None` means unwritten.
/// Lengths are logical pixels, colors are linear RGBA.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Props {
    /// Container kind; meaningless on leaves.
    pub shape: Shape,
    /// Whether children flow horizontally.
    pub row: bool,
    /// Explicit width.
    pub width: Option<f32>,
    /// Explicit height.
    pub height: Option<f32>,
    /// Space between children.
    pub gap: Option<f32>,
    /// Padding as top, right, bottom, left.
    pub padding: Option<[f32; 4]>,
    /// Margin as top, right, bottom, left.
    pub margin: [f32; 4],
    /// Cross-axis alignment of children.
    pub align: Align,
    /// Main-axis distribution of children.
    pub justify: Justify,
    /// Share of the parent's free main-axis space.
    pub grow: f32,
    /// Size along the parent's main axis before growing.
    pub basis: Option<f32>,
    /// Background fill of a container.
    pub bg: Option<[f32; 4]>,
    /// Corner radii of the background.
    pub radius: [f32; 4],
    /// Text color.
    pub color: Option<[f32; 4]>,
    /// Font size.
    pub size: Option<f32>,
}
#[allow(dead_code)]
impl Props {
    const DEFAULT: Self = Self {
        shape: Shape::Column,
        row: false,
        width: None,
        height: None,
        gap: None,
        padding: None,
        margin: [0.0; 4],
        align: Align::Stretch,
        justify: Justify::Start,
        grow: 0.0,
        basis: None,
        bg: None,
        radius: [0.0; 4],
        color: None,
        size: None,
    };
}
/// One event of the compiled view tree, in source order.
#[allow(dead_code)]
pub enum Node<'a> {
    /// Start of a container; its children follow until the matching close.
    Open {
        /// Layout and paint data.
        props: &'a Props,
    },
    /// End of the innermost open container.
    Close,
    /// A flexible gap.
    Spacer {
        /// Grow and basis.
        props: &'a Props,
    },
    /// A noninteractive label.
    Text {
        /// Formatted during the visit.
        label: std::fmt::Arguments<'a>,
        /// Loop site and key for repeated rows.
        row: Option<(usize, Key<'a>)>,
        /// Layout and paint data.
        props: &'a Props,
    },
    /// A tappable label.
    Button {
        /// Formatted during the visit.
        label: std::fmt::Arguments<'a>,
        /// Identifier passed to the tap handler.
        action: usize,
        /// Layout and paint data.
        props: &'a Props,
    },
}
/// Result of an action.
pub struct Update {
    /// Whether state changed.
    pub changed: bool,
    /// Source byte range of an overflowing assignment.
    pub overflow: Option<std::ops::Range<u32>>,
}
/// Text that borrows literals and owns computed strings.
#[allow(dead_code)]
pub type Str = std::borrow::Cow<'static, str>;
",
    );
    if model.has_dynamic() {
        out.push_str(ROWS);
    }
    if !model.actions.is_empty() {
        let _ = writeln!(out, "const ACTION_COUNT: usize = {};", model.actions.len());
    }
    if model.colors {
        out.push_str(COLOR_HELPER);
    }
    if lower.expressions.uses_float_eq() {
        out.push_str("fn byld_float_eq(a: f64, b: f64) -> bool { (a - b).abs() < f64::EPSILON }\n");
    }
    super::types::emit(&lower.expressions, &mut out);
    out.extend(lower.expressions.statics().iter().map(String::as_str));
    if lower.expressions.uses_float_to_int() {
        out.push_str(
            r"#[allow(clippy::cast_possible_truncation)]
fn byld_float_to_int(f: f64) -> Option<i64> {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if (-LIMIT..LIMIT).contains(&f) { Some(f as i64) } else { None }
}
",
        );
    }
    if lower.expressions.uses_text_to_int() {
        out.push_str(
            "fn byld_text_to_int(s: &str) -> Option<i64> { s.trim().parse::<i64>().ok() }\n",
        );
    }
    if lower.expressions.uses_text_to_float() {
        out.push_str(
            r"fn byld_text_to_float(s: &str) -> Option<f64> {
    let s = s.trim();
    if !s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-')) {
        return None;
    }
    s.parse::<f64>().ok().filter(|f| f.is_finite())
}
",
        );
    }
    if lower.expressions.uses_format() {
        out.push_str(FORMAT_HELPER);
    }
    out.push_str(&lower.expressions.functions());
    out.push_str(&model.structs);
    out.push_str(&model.sync_fns);
    let _ = writeln!(
        out,
        "/// State for one mounted application.\n#[allow(dead_code)]\npub struct View {{ state: [i64; {}],",
        model.integers.len()
    );
    if !model.fields.is_empty() {
        out.push_str("vars: ByldVars0,\n");
    }
    if model.has_dynamic() {
        out.push_str("next_token: usize,\n");
    }
    for (field, ty) in &model.root_children {
        let _ = writeln!(out, "{field}: {ty},");
    }
    out.push_str("}\n#[allow(unused_parens,unused_variables,clippy::derivable_impls,clippy::double_parens,clippy::unreadable_literal,clippy::cast_precision_loss,clippy::cast_possible_truncation,clippy::needless_borrow,clippy::redundant_closure_call,clippy::used_underscore_binding,clippy::no_effect_underscore_binding)]\nimpl Default for View { fn default() -> Self {");
    out.push_str(&model.root_init);
    if model.has_dynamic() {
        out.push_str("let mut view = ");
    }
    out.push_str("Self { state: [");
    for (i, local) in model.integers.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(local);
    }
    out.push_str("],");
    if !model.fields.is_empty() {
        out.push_str("vars: ByldVars0 {");
        for (name, _, local) in &model.fields {
            let _ = write!(out, " {name}: {local},");
        }
        out.push_str(" },");
    }
    if model.has_dynamic() {
        out.push_str("next_token: 1,");
    }
    for (field, init) in &model.root_child_inits {
        let _ = writeln!(out, "{field}: {init},");
    }
    out.push('}');
    if model.has_dynamic() {
        out.push_str("; view.sync_rows(); view");
    }
    out.push_str(
        r"
}}
#[allow(unused_parens)]
impl View {
    /// Fixed integer slots in mount order. Repeated component state is private.
    #[must_use]
    pub fn state(&self) -> &[i64] { &self.state }
    /// Visit the view tree in source order.
    // Preserve the exact round-trip representation of computed color channels.
    #[allow(unused_mut,unused_variables,unused_assignments,clippy::double_parens,clippy::unreadable_literal,clippy::cast_precision_loss,clippy::cast_possible_truncation,clippy::needless_borrow,clippy::redundant_closure_call,clippy::used_underscore_binding,clippy::no_effect_underscore_binding)]
    pub fn visit(&self, mut send: impl FnMut(Node<'_>)) {
",
    );
    if !model.integers.is_empty() {
        out.push_str("let _rstate = &self.state;\n");
    }
    if !model.fields.is_empty() {
        out.push_str("let _rvars = &self.vars;\n");
    }
    out.push_str(&model.visit);
    out.push_str("}\n");
    if model.has_dynamic() {
        let _ = writeln!(out, "fn sync_rows(&mut self) {{ {} }}", model.sync_root);
    }
    out.push_str(
        r"
    /// Apply a button action, returning None for an unknown ID.
    #[allow(unused_mut, unused_variables, unused_assignments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]
    pub fn tap(&mut self, action: usize) -> Option<Update> {
",
    );
    if model.actions.is_empty() {
        out.push_str("let _ = action; None\n");
    } else {
        out.push_str("let mut update=Update { changed:false, overflow:None }; match action % ACTION_COUNT {\n");
        for (id, (dynamic, code)) in model.actions.iter().enumerate() {
            if *dynamic {
                let _ = writeln!(
                    out,
                    "{id} => {{ let _token = action / ACTION_COUNT; {code} }}"
                );
            } else {
                let _ = writeln!(out, "{id} if action / ACTION_COUNT == 0 => {{ {code} }}");
            }
        }
        out.push_str("_=>return None, }");
        if model.has_dynamic() {
            out.push_str("if update.changed { self.sync_rows(); }");
        }
        out.push_str("Some(update)\n");
    }
    out.push_str("}\n}\n");
    if window {
        out.push_str(WINDOW);
        out.push_str(MAIN);
    }
    out
}

const WINDOW: &str = r"impl byard_platform::aot::View for View {
    fn draw(&self, column: &mut byard_platform::aot::Column<'_>) {
        use byard_platform::aot as host;
        fn style(props: &Props) -> host::Style {
            host::Style {
                row: props.row,
                width: props.width,
                height: props.height,
                gap: props.gap,
                padding: props.padding,
                margin: props.margin,
                align: match props.align {
                    Align::Start => host::Align::Start,
                    Align::Center => host::Align::Center,
                    Align::End => host::Align::End,
                    Align::Stretch => host::Align::Stretch,
                },
                justify: match props.justify {
                    Justify::Start => host::Justify::Start,
                    Justify::Center => host::Justify::Center,
                    Justify::End => host::Justify::End,
                    Justify::Between => host::Justify::Between,
                    Justify::Around => host::Justify::Around,
                    Justify::Evenly => host::Justify::Evenly,
                },
                grow: props.grow,
                basis: props.basis,
                bg: props.bg,
                radius: props.radius,
                color: props.color,
                size: props.size,
            }
        }
        self.visit(|node| match node {
            Node::Open { props } => column.open(&style(props)),
            Node::Close => column.close(),
            Node::Spacer { props } => column.spacer(&style(props)),
            Node::Text { label, props, .. } => column.text(label, &style(props)),
            Node::Button { label, action, props } => column.button(label, action, &style(props)),
        });
    }

    fn activate(&mut self, action: usize) -> Option<std::ops::Range<u32>> {
        self.tap(action).and_then(|update| update.overflow)
    }
}

";
const MAIN: &str = r#"fn main() -> Result<(), Box<dyn std::error::Error>> {
    byard_platform::aot::run("Byard", 480, 360, View::default())?;
    Ok(())
}
"#;
