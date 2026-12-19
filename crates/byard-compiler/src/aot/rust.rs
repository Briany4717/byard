//! Emit platform-independent state and a shared visitor for both targets.
use super::Lower;
use std::fmt::Write as _;

pub(super) const SCHEMA: u32 = 4;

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
/// One row of the compiled view.
pub enum Node<'a> {
    /// A noninteractive label.
    Text {
        /// Formatted during the visit.
        label: std::fmt::Arguments<'a>,
        /// Loop site and key for repeated rows.
        row: Option<(usize, Key<'a>)>,
    },
    /// A tappable row.
    Button {
        /// Formatted during the visit.
        label: std::fmt::Arguments<'a>,
        /// Identifier passed to the tap handler.
        action: usize,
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
type Style = (Option<f32>, Option<f32>, Option<f32>, Option<[f32; 4]>);
",
    );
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
    let _ = writeln!(
        out,
        "/// State for one mounted application.\n#[allow(dead_code)]\npub struct View {{ state: [i64; {}],",
        model.integers.len()
    );
    for (name, ty, _) in &model.fields {
        let _ = writeln!(out, "{name}: {ty},");
    }
    out.push_str("}\n#[allow(unused_parens,clippy::derivable_impls)]\nimpl Default for View { fn default() -> Self { Self { state: [");
    for (i, &id) in model.integers.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(lower.expressions.code_by_id(id));
    }
    out.push_str("],");
    for (name, _, id) in &model.fields {
        let code = lower.expressions.code_by_id(*id);
        let _ = writeln!(out, "{name}: {code},");
    }
    out.push_str(
        r"}
}}
#[allow(unused_parens)]
impl View {
    /// Integer slots in mount order.
    #[must_use]
    pub fn state(&self) -> &[i64] { &self.state }
    /// Visit visible nodes in source order.
    pub fn visit(&self, mut send: impl FnMut(Node<'_>)) {
        self.walk(|node, _, _| send(node));
    }
    // Preserve the exact round-trip representation of computed color channels.
    #[allow(unused_mut,unused_variables,clippy::unreadable_literal)]
    fn walk(&self, mut send: impl FnMut(Node<'_>, Style, (u16,u16,f32))) {
",
    );
    out.push_str(&model.visit);
    out.push_str("}\n");
    out.push_str(&model.methods);
    out.push_str(
        r"
    /// Apply a button action, returning None for an unknown ID.
    #[allow(unused_mut)]
    pub fn tap(&mut self, action: usize) -> Option<Update> {
",
    );
    if model.actions.is_empty() {
        out.push_str("let _ = action; None\n");
    } else {
        out.push_str("let mut update=Update { changed:false, overflow:None }; match action {\n");
        for (id, code) in model.actions.iter().enumerate() {
            let _ = writeln!(out, "{id} => {{ {code} }}");
        }
        out.push_str("_=>return None, } Some(update)\n");
    }
    out.push_str("}\n}\n");
    if window {
        out.push_str("impl byard_platform::aot::View for View {\nfn draw(&self,column:&mut byard_platform::aot::Column<'_>) {\n");
        if let Some((pad, gap)) = model.layout {
            let _ = writeln!(out, "column.layout({pad:?},{gap:?});");
        }
        out.push_str(
            r#"
        self.walk(|node, (width,height,size,color), (index,count,gap)| {
            column.cell(index,count,gap);
            column.style(width,height,size,color);
            match node {
                Node::Text { label, .. } => column.text(label),
                Node::Button { label, action } => column.button(label, action),
            }
        });
    }

    fn activate(&mut self, action: usize) -> Option<std::ops::Range<u32>> {
        self.tap(action).and_then(|update| update.overflow)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    byard_platform::aot::run("Byard", 480, 360, View::default())?;
    Ok(())
}
"#,
        );
    }
    out
}
