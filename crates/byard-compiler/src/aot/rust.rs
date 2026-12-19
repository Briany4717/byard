//! Emit platform-independent state and a shared visitor for both targets.
use super::Lower;
use super::expr::{ElemKind, Kind};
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
    for (id, rec) in lower.expressions.records().iter().enumerate() {
        let has_float = lower.expressions.record_has_float(id);
        let derives = if has_float {
            "#[derive(Clone)]"
        } else {
            "#[derive(Clone, PartialEq, Eq)]"
        };
        let _ = writeln!(out, "#[allow(dead_code)]\n{derives}\nstruct ByldRec{id} {{");
        for (idx, (_, kind)) in rec.fields.iter().enumerate() {
            let _ = writeln!(out, "    f{idx}: {},", lower.expressions.rust_type(*kind));
        }
        out.push_str("}\n");
        if has_float {
            let _ = writeln!(out, "impl PartialEq for ByldRec{id} {{");
            let _ = writeln!(out, "    fn eq(&self, other: &Self) -> bool {{");
            if rec.fields.is_empty() {
                out.push_str("        true\n");
            } else {
                out.push_str("        ");
                for (idx, (_, kind)) in rec.fields.iter().enumerate() {
                    if idx > 0 {
                        out.push_str(" && ");
                    }
                    match kind {
                        Kind::Float => {
                            let _ = write!(out, "byld_float_eq(self.f{idx}, other.f{idx})");
                        }
                        Kind::List(ElemKind::Float) => {
                            let _ = write!(out, "byld_list_float_eq(&self.f{idx}, &other.f{idx})");
                        }
                        _ => {
                            let _ = write!(out, "self.f{idx} == other.f{idx}");
                        }
                    }
                }
                out.push('\n');
            }
            out.push_str("    }\n}\n");
        }
    }
    for (id, rec) in lower.expressions.records().iter().enumerate() {
        if !lower.expressions.shown_records().contains(&id) {
            continue;
        }
        let _ = writeln!(out, "struct ByldShowRec{id}<'a>(&'a ByldRec{id});");
        let _ = writeln!(out, "impl std::fmt::Display for ByldShowRec{id}<'_> {{");
        let _ = writeln!(
            out,
            "    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{"
        );
        if rec.fields.is_empty() {
            let _ = writeln!(out, "        f.write_str(\"{{}}\")");
        } else {
            let _ = writeln!(out, "        f.write_str(\"{{ \")?;");
            for (idx, (field_name, field_kind)) in rec.fields.iter().enumerate() {
                if idx > 0 {
                    let _ = writeln!(out, "        f.write_str(\", \")?;");
                }
                let _ = writeln!(out, "        f.write_str({field_name:?})?;");
                let _ = writeln!(out, "        f.write_str(\": \")?;");
                match field_kind {
                    Kind::Record(inner) => {
                        let _ = writeln!(
                            out,
                            "        std::fmt::Display::fmt(&ByldShowRec{inner}(&self.0.f{idx}), f)?;"
                        );
                    }
                    Kind::List(elem) => {
                        let show_name = super::expr::list_show_name(*elem);
                        let _ = writeln!(
                            out,
                            "        std::fmt::Display::fmt(&{show_name}(&*self.0.f{idx}), f)?;"
                        );
                    }
                    _ => {
                        let _ =
                            writeln!(out, "        std::fmt::Display::fmt(&self.0.f{idx}, f)?;");
                    }
                }
            }
            let _ = writeln!(out, "        f.write_str(\" }}\")");
        }
        out.push_str("    }\n}\n");
    }
    if lower.expressions.uses_show_opt() {
        out.push_str(
            r"struct ByldShowOpt<T>(Option<T>);
impl<T: std::fmt::Display> std::fmt::Display for ByldShowOpt<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some(v) => std::fmt::Display::fmt(v, f),
            None => Ok(()),
        }
    }
}
",
        );
    }
    let mut shown_lists: Vec<ElemKind> = lower.expressions.shown_lists().iter().copied().collect();
    shown_lists.sort_by_key(|k| match k {
        ElemKind::Str => (0, 0),
        ElemKind::Int => (1, 0),
        ElemKind::Float => (2, 0),
        ElemKind::Bool => (3, 0),
        ElemKind::Record(id) => (4, *id),
    });
    for elem in shown_lists {
        let show_name = super::expr::list_show_name(elem);
        let elem_ty = lower.expressions.rust_elem_type(elem);
        let _ = writeln!(out, "struct {show_name}<'a>(&'a [{elem_ty}]);");
        let _ = writeln!(out, "impl std::fmt::Display for {show_name}<'_> {{");
        let _ = writeln!(
            out,
            "    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{"
        );
        let _ = writeln!(out, "        f.write_str(\"[\")?;");
        let _ = writeln!(out, "        for (i, item) in self.0.iter().enumerate() {{");
        let _ = writeln!(out, "            if i > 0 {{ f.write_str(\", \")?; }}");
        match elem {
            ElemKind::Record(id) => {
                let _ = writeln!(
                    out,
                    "            std::fmt::Display::fmt(&ByldShowRec{id}(item), f)?;"
                );
            }
            _ => {
                let _ = writeln!(out, "            std::fmt::Display::fmt(item, f)?;");
            }
        }
        let _ = writeln!(out, "        }}");
        let _ = writeln!(out, "        f.write_str(\"]\")");
        out.push_str("    }\n}\n");
    }
    if lower.expressions.uses_copy_str() {
        out.push_str(
            r"fn byld_copy_str(s: &Str) -> Str {
    match s {
        Str::Borrowed(t) => Str::Borrowed(t),
        Str::Owned(t) => Str::Owned(String::from(t.as_str())),
    }
}
",
        );
    }
    let mut copied_records: Vec<usize> =
        lower.expressions.copied_records().iter().copied().collect();
    copied_records.sort_unstable();
    for id in copied_records {
        let rec = &lower.expressions.records()[id];
        if rec.fields.is_empty() {
            let _ = writeln!(
                out,
                "fn byld_copy_rec{id}(_: &ByldRec{id}) -> ByldRec{id} {{ ByldRec{id} {{}} }}"
            );
        } else {
            let _ = writeln!(
                out,
                "fn byld_copy_rec{id}(r: &ByldRec{id}) -> ByldRec{id} {{"
            );
            let _ = writeln!(out, "    ByldRec{id} {{");
            for (idx, (_, field_kind)) in rec.fields.iter().enumerate() {
                match field_kind {
                    Kind::Str => {
                        let _ = writeln!(out, "        f{idx}: byld_copy_str(&r.f{idx}),");
                    }
                    Kind::Record(inner) => {
                        let _ = writeln!(out, "        f{idx}: byld_copy_rec{inner}(&r.f{idx}),");
                    }
                    Kind::List(elem) => {
                        let helper = super::expr::list_copy_name(*elem);
                        let _ = writeln!(out, "        f{idx}: {helper}(&r.f{idx}),");
                    }
                    Kind::Int | Kind::Float | Kind::Bool => {
                        let _ = writeln!(out, "        f{idx}: r.f{idx},");
                    }
                }
            }
            out.push_str("    }\n}\n");
        }
    }
    let mut copied_lists: Vec<ElemKind> =
        lower.expressions.copied_lists().iter().copied().collect();
    copied_lists.sort_by_key(|k| match k {
        ElemKind::Str => (0, 0),
        ElemKind::Int => (1, 0),
        ElemKind::Float => (2, 0),
        ElemKind::Bool => (3, 0),
        ElemKind::Record(id) => (4, *id),
    });
    for elem in copied_lists {
        let helper = super::expr::list_copy_name(elem);
        let elem_ty = lower.expressions.rust_elem_type(elem);
        let copy_vec = match elem {
            ElemKind::Int | ElemKind::Float | ElemKind::Bool => "v.to_vec()".to_owned(),
            ElemKind::Str => "v.iter().map(byld_copy_str).collect()".to_owned(),
            ElemKind::Record(id) => format!("v.iter().map(byld_copy_rec{id}).collect()"),
        };
        let _ = writeln!(
            out,
            "fn {helper}(xs: &std::borrow::Cow<'static, [{elem_ty}]>) -> std::borrow::Cow<'static, [{elem_ty}]> {{"
        );
        let _ = writeln!(out, "    match xs {{");
        let _ = writeln!(
            out,
            "        std::borrow::Cow::Borrowed(s) => std::borrow::Cow::Borrowed(s),"
        );
        let _ = writeln!(
            out,
            "        std::borrow::Cow::Owned(v) => std::borrow::Cow::Owned({copy_vec}),"
        );
        out.push_str("    }\n}\n");
    }
    out.extend(lower.expressions.statics().iter().map(String::as_str));
    if lower.expressions.uses_float_eq() {
        out.push_str("fn byld_float_eq(a: f64, b: f64) -> bool { (a - b).abs() < f64::EPSILON }\n");
    }
    if lower.expressions.uses_list_float_eq() {
        out.push_str("fn byld_list_float_eq(a: &[f64], b: &[f64]) -> bool { a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| byld_float_eq(x, y)) }\n");
    }
    if lower.expressions.uses_list_float_same_bits() {
        out.push_str("fn byld_list_float_same_bits(a: &[f64], b: &[f64]) -> bool { a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| x.to_bits() == y.to_bits()) }\n");
    }
    let mut same_bits_recs: Vec<usize> = lower
        .expressions
        .same_bits_records()
        .iter()
        .copied()
        .collect();
    same_bits_recs.sort_unstable();
    for id in same_bits_recs {
        let rec = &lower.expressions.records()[id];
        let _ = writeln!(
            out,
            "fn byld_same_bits_rec{id}(a: &ByldRec{id}, b: &ByldRec{id}) -> bool {{"
        );
        if rec.fields.is_empty() {
            out.push_str("    true\n");
        } else {
            out.push_str("    ");
            for (idx, (_, kind)) in rec.fields.iter().enumerate() {
                if idx > 0 {
                    out.push_str(" && ");
                }
                match kind {
                    Kind::Float => {
                        let _ = write!(out, "a.f{idx}.to_bits() == b.f{idx}.to_bits()");
                    }
                    Kind::List(ElemKind::Float) => {
                        let _ = write!(out, "byld_list_float_same_bits(&a.f{idx}, &b.f{idx})");
                    }
                    Kind::Record(inner) if lower.expressions.record_has_float(*inner) => {
                        let _ = write!(out, "byld_same_bits_rec{inner}(&a.f{idx}, &b.f{idx})");
                    }
                    Kind::List(ElemKind::Record(inner))
                        if lower.expressions.record_has_float(*inner) =>
                    {
                        let _ = write!(
                            out,
                            "(a.f{idx}.len() == b.f{idx}.len() && a.f{idx}.iter().zip(b.f{idx}.iter()).all(|(_x, _y)| byld_same_bits_rec{inner}(_x, _y)))"
                        );
                    }
                    _ => {
                        let _ = write!(out, "a.f{idx} == b.f{idx}");
                    }
                }
            }
            out.push('\n');
        }
        out.push_str("}\n");
    }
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
