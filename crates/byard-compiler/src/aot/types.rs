//! Generated record and enum types, and the traits that copy, compare and show
//! them. Every nested shape (optional values, lists, records, enums) is covered
//! by one blanket implementation instead of a helper for each combination.

use super::expr::{Expressions, Kind};
use std::fmt::Write as _;

/// Traits for the scalar, optional and list shapes. Records and enums add
/// their own implementations after it.
const TRAITS: &str = r#"
#[allow(dead_code)]
trait ByldCopy: Sized { fn byld_copy(&self) -> Self; }
impl ByldCopy for i64 { fn byld_copy(&self) -> Self { *self } }
impl ByldCopy for f64 { fn byld_copy(&self) -> Self { *self } }
impl ByldCopy for bool { fn byld_copy(&self) -> Self { *self } }
impl ByldCopy for Str {
    fn byld_copy(&self) -> Self {
        match self {
            Str::Borrowed(t) => Str::Borrowed(t),
            Str::Owned(t) => Str::Owned(String::from(t.as_str())),
        }
    }
}
impl<T: ByldCopy> ByldCopy for Option<T> {
    fn byld_copy(&self) -> Self { self.as_ref().map(ByldCopy::byld_copy) }
}
impl<T: ByldCopy + Clone> ByldCopy for std::borrow::Cow<'static, [T]> {
    fn byld_copy(&self) -> Self {
        match self {
            Self::Borrowed(s) => Self::Borrowed(s),
            Self::Owned(v) => Self::Owned(v.iter().map(ByldCopy::byld_copy).collect()),
        }
    }
}
#[allow(dead_code)]
trait ByldEq { fn byld_eq(&self, other: &Self) -> bool; }
impl ByldEq for i64 { fn byld_eq(&self, other: &Self) -> bool { self == other } }
impl ByldEq for f64 { fn byld_eq(&self, other: &Self) -> bool { (self - other).abs() < f64::EPSILON } }
impl ByldEq for bool { fn byld_eq(&self, other: &Self) -> bool { self == other } }
impl ByldEq for Str { fn byld_eq(&self, other: &Self) -> bool { self == other } }
impl<T: ByldEq> ByldEq for Option<T> {
    fn byld_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Some(a), Some(b)) => a.byld_eq(b),
            (None, None) => true,
            _ => false,
        }
    }
}
impl<T: ByldEq + Clone> ByldEq for std::borrow::Cow<'static, [T]> {
    fn byld_eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().zip(other.iter()).all(|(a, b)| a.byld_eq(b))
    }
}
#[allow(dead_code)]
trait ByldBits { fn byld_bits(&self, other: &Self) -> bool; }
impl ByldBits for i64 { fn byld_bits(&self, other: &Self) -> bool { self == other } }
impl ByldBits for f64 { fn byld_bits(&self, other: &Self) -> bool { self.to_bits() == other.to_bits() } }
impl ByldBits for bool { fn byld_bits(&self, other: &Self) -> bool { self == other } }
impl ByldBits for Str { fn byld_bits(&self, other: &Self) -> bool { self == other } }
impl<T: ByldBits> ByldBits for Option<T> {
    fn byld_bits(&self, other: &Self) -> bool {
        match (self, other) {
            (Some(a), Some(b)) => a.byld_bits(b),
            (None, None) => true,
            _ => false,
        }
    }
}
impl<T: ByldBits + Clone> ByldBits for std::borrow::Cow<'static, [T]> {
    fn byld_bits(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().zip(other.iter()).all(|(a, b)| a.byld_bits(b))
    }
}
#[allow(dead_code)]
trait ByldShow { fn byld_show(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result; }
#[allow(dead_code)]
struct ByldShown<'a, T: ByldShow>(&'a T);
impl<T: ByldShow> std::fmt::Display for ByldShown<'_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { self.0.byld_show(f) }
}
impl ByldShow for i64 { fn byld_show(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { std::fmt::Display::fmt(self, f) } }
impl ByldShow for f64 { fn byld_show(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { std::fmt::Display::fmt(self, f) } }
impl ByldShow for bool { fn byld_show(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { std::fmt::Display::fmt(self, f) } }
impl ByldShow for Str { fn byld_show(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self) } }
impl<T: ByldShow> ByldShow for Option<T> {
    fn byld_show(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Some(v) => v.byld_show(f),
            None => Ok(()),
        }
    }
}
impl<T: ByldShow + Clone> ByldShow for std::borrow::Cow<'static, [T]> {
    fn byld_show(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[")?;
        for (i, item) in self.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            item.byld_show(f)?;
        }
        f.write_str("]")
    }
}
"#;

/// The Rust type of a field: optional fields hold an `Option`.
fn field_type(x: &Expressions<'_>, kind: Kind, optional: bool) -> String {
    x.rust_value_type(kind, optional)
}

/// Write the traits, then every record and enum declaration with its impls.
pub(super) fn emit(x: &Expressions<'_>, out: &mut String) {
    if x.uses_traits() || !x.records().is_empty() || !x.enums().is_empty() {
        out.push_str(TRAITS);
    }
    for (id, rec) in x.records().iter().enumerate() {
        let fields: Vec<(&str, Kind, bool)> = rec
            .fields
            .iter()
            .map(|f| (&*f.name, f.kind, f.optional))
            .collect();
        record(x, id, &fields, out);
    }
    for (id, info) in x.enums().iter().enumerate() {
        enumeration(x, id, info, out);
    }
    super::collections::emit(x, out);
}

fn record(x: &Expressions<'_>, id: usize, fields: &[(&str, Kind, bool)], out: &mut String) {
    let has_float = x.record_has_float(id);
    let derives = if has_float {
        "#[derive(Clone)]"
    } else {
        "#[derive(Clone, PartialEq, Eq)]"
    };
    let _ = writeln!(out, "#[allow(dead_code)]\n{derives}\nstruct ByldRec{id} {{");
    for (idx, (_, kind, optional)) in fields.iter().enumerate() {
        let _ = writeln!(out, "    f{idx}: {},", field_type(x, *kind, *optional));
    }
    out.push_str("}\n");
    if has_float {
        let _ = write!(
            out,
            "impl PartialEq for ByldRec{id} {{ fn eq(&self, other: &Self) -> bool {{ "
        );
        equality(fields, out);
        out.push_str(" } }\n");
    }
    let _ = writeln!(
        out,
        "impl ByldCopy for ByldRec{id} {{\n    fn byld_copy(&self) -> Self {{\n        Self {{"
    );
    for (idx, _) in fields.iter().enumerate() {
        let _ = writeln!(
            out,
            "            f{idx}: ByldCopy::byld_copy(&self.f{idx}),"
        );
    }
    out.push_str("        }\n    }\n}\n");
    let _ = writeln!(
        out,
        "impl ByldEq for ByldRec{id} {{ fn byld_eq(&self, other: &Self) -> bool {{ self == other }} }}"
    );
    let _ = write!(
        out,
        "impl ByldBits for ByldRec{id} {{ fn byld_bits(&self, other: &Self) -> bool {{ "
    );
    if has_float {
        let mut any = false;
        for (idx, _) in fields.iter().enumerate() {
            if any {
                out.push_str(" && ");
            }
            any = true;
            let _ = write!(out, "self.f{idx}.byld_bits(&other.f{idx})");
        }
        if !any {
            out.push_str("true");
        }
    } else {
        out.push_str("self == other");
    }
    out.push_str(" } }\n");
    let _ = writeln!(
        out,
        "impl ByldShow for ByldRec{id} {{\n    fn byld_show(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{"
    );
    if fields.is_empty() {
        out.push_str("        f.write_str(\"{}\")\n");
    } else {
        out.push_str("        f.write_str(\"{ \")?;\n");
        for (idx, (name, _, _)) in fields.iter().enumerate() {
            if idx > 0 {
                out.push_str("        f.write_str(\", \")?;\n");
            }
            let _ = writeln!(
                out,
                "        f.write_str({name:?})?;\n        f.write_str(\": \")?;"
            );
            let _ = writeln!(out, "        self.f{idx}.byld_show(f)?;");
        }
        out.push_str("        f.write_str(\" }\")\n");
    }
    out.push_str("    }\n}\n");
}

/// `a.f0 ~= b.f0 && ...` over every field with the epsilon rule for floats.
fn equality(fields: &[(&str, Kind, bool)], out: &mut String) {
    let mut any = false;
    for (idx, _) in fields.iter().enumerate() {
        if any {
            out.push_str(" && ");
        }
        any = true;
        let _ = write!(out, "self.f{idx}.byld_eq(&other.f{idx})");
    }
    if !any {
        out.push_str("true");
    }
}

fn enumeration(x: &Expressions<'_>, id: usize, info: &super::expr::EnumInfo<'_>, out: &mut String) {
    let plain = info.is_plain();
    let has_float = x.enum_has_float(id);
    let derives = if plain {
        "#[derive(Clone, Copy, PartialEq, Eq)]"
    } else if has_float {
        "#[derive(Clone)]"
    } else {
        "#[derive(Clone, PartialEq, Eq)]"
    };
    let _ = writeln!(out, "#[allow(dead_code)]\n{derives}\nenum ByldEnum{id} {{");
    for (k, variant) in info.variants.iter().enumerate() {
        if variant.fields.is_empty() {
            let _ = writeln!(out, "    V{k},");
        } else {
            let _ = write!(out, "    V{k} {{");
            for (fi, f) in variant.fields.iter().enumerate() {
                let _ = write!(out, " f{fi}: {},", field_type(x, f.kind, f.optional));
            }
            out.push_str(" },\n");
        }
    }
    out.push_str("}\n");
    let _ = writeln!(
        out,
        "#[allow(dead_code)]\nimpl ByldEnum{id} {{\n    fn byld_text(&self) -> &'static str {{\n        match self {{"
    );
    for (k, variant) in info.variants.iter().enumerate() {
        if variant.fields.is_empty() {
            let _ = writeln!(out, "            ByldEnum{id}::V{k} => {:?},", variant.name);
        } else {
            let _ = writeln!(out, "            ByldEnum{id}::V{k} {{ .. }} => \"\",");
        }
    }
    out.push_str("        }\n    }\n}\n");
    // The pattern naming every field of variant `k` with a prefix.
    let pattern = |k: usize, prefix: &str| -> String {
        let variant = &info.variants[k];
        if variant.fields.is_empty() {
            return format!("ByldEnum{id}::V{k}");
        }
        let mut text = format!("ByldEnum{id}::V{k} {{");
        for fi in 0..variant.fields.len() {
            let _ = write!(text, " f{fi}: {prefix}{fi},");
        }
        text.push_str(" }");
        text
    };
    if has_float && !plain {
        let _ = writeln!(
            out,
            "impl PartialEq for ByldEnum{id} {{\n    fn eq(&self, other: &Self) -> bool {{\n        match (self, other) {{"
        );
        for (k, variant) in info.variants.iter().enumerate() {
            let _ = write!(
                out,
                "            ({}, {}) => ",
                pattern(k, "a"),
                pattern(k, "b")
            );
            if variant.fields.is_empty() {
                out.push_str("true,\n");
            } else {
                let joined: Vec<String> = (0..variant.fields.len())
                    .map(|fi| format!("a{fi}.byld_eq(b{fi})"))
                    .collect();
                let _ = writeln!(out, "{},", joined.join(" && "));
            }
        }
        if info.variants.len() > 1 {
            out.push_str("            _ => false,\n");
        }
        out.push_str("        }\n    }\n}\n");
    }
    let _ = writeln!(
        out,
        "impl ByldCopy for ByldEnum{id} {{\n    fn byld_copy(&self) -> Self {{\n        match self {{"
    );
    for (k, variant) in info.variants.iter().enumerate() {
        let _ = write!(out, "            {} => ", pattern(k, "a"));
        if variant.fields.is_empty() {
            let _ = writeln!(out, "ByldEnum{id}::V{k},");
        } else {
            let _ = write!(out, "ByldEnum{id}::V{k} {{");
            for fi in 0..variant.fields.len() {
                let _ = write!(out, " f{fi}: ByldCopy::byld_copy(a{fi}),");
            }
            out.push_str(" },\n");
        }
    }
    out.push_str("        }\n    }\n}\n");
    let _ = writeln!(
        out,
        "impl ByldEq for ByldEnum{id} {{ fn byld_eq(&self, other: &Self) -> bool {{ self == other }} }}"
    );
    let _ = writeln!(
        out,
        "impl ByldBits for ByldEnum{id} {{\n    fn byld_bits(&self, other: &Self) -> bool {{"
    );
    if has_float && !plain {
        out.push_str("        match (self, other) {\n");
        for (k, variant) in info.variants.iter().enumerate() {
            let _ = write!(
                out,
                "            ({}, {}) => ",
                pattern(k, "a"),
                pattern(k, "b")
            );
            if variant.fields.is_empty() {
                out.push_str("true,\n");
            } else {
                let joined: Vec<String> = (0..variant.fields.len())
                    .map(|fi| format!("a{fi}.byld_bits(b{fi})"))
                    .collect();
                let _ = writeln!(out, "{},", joined.join(" && "));
            }
        }
        if info.variants.len() > 1 {
            out.push_str("            _ => false,\n");
        }
        out.push_str("        }\n");
    } else {
        out.push_str("        self == other\n");
    }
    out.push_str("    }\n}\n");
    let _ = writeln!(
        out,
        "impl ByldShow for ByldEnum{id} {{\n    fn byld_show(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{\n        match self {{"
    );
    for (k, variant) in info.variants.iter().enumerate() {
        let _ = write!(out, "            {} => ", pattern(k, "a"));
        if variant.fields.is_empty() {
            let _ = writeln!(out, "f.write_str({:?}),", variant.name);
        } else {
            let _ = writeln!(
                out,
                "{{\n                f.write_str(\"{{ case: \")?;\n                f.write_str({:?})?;",
                variant.name
            );
            for (fi, field) in variant.fields.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "                f.write_str({:?})?;\n                a{fi}.byld_show(f)?;",
                    format!(", {}: ", field.name)
                );
            }
            out.push_str("                f.write_str(\" }\")\n            }\n");
        }
    }
    out.push_str("        }\n    }\n}\n");
}
