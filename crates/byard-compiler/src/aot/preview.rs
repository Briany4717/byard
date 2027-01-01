//! Standalone preview clauses. The generated model matches real orders, never
//! the text the reference interpreter happened to draw.
use super::{Failure, Kind, controller::Calls};
use crate::parser::ast::{AnswerPattern, AnswerResult, Expr, StrPart};
use crate::preview::Preview;
use byard_core::bridge::contract::{Answer, Type};
use std::fmt::Write as _;

fn literal(value: &Expr, ty: &Type) -> Result<String, Failure> {
    match (value, ty) {
        (Expr::IntLit(n, _), Type::Int(range)) if (range.min..=range.max).contains(n) => {
            Ok(format!("{n}i64"))
        }
        (Expr::FloatLit(n, _), Type::Float) if n.is_finite() => Ok(format!("{n:?}f64")),
        (Expr::Ident(name, _), Type::Bool) if matches!(name.as_str(), "true" | "false") => {
            Ok(name.to_string())
        }
        (Expr::StrLit(parts, _), Type::Str) => {
            let mut text = String::new();
            for part in parts {
                let StrPart::Text(s) = part else {
                    return Err((value.span(), "preview requires a literal string"));
                };
                text.push_str(s);
            }
            Ok(format!("String::from({text:?})"))
        }
        _ => Err((
            value.span(),
            "expected a scalar preview literal matching the controller descriptor",
        )),
    }
}

/// A fresh preview store has no preexisting data. An uncast read is safe
/// only when its fallback and every reachable write have the same scalar type.
#[derive(Default)]
pub(super) struct StoreTypes {
    writes: std::collections::HashSet<Kind>,
    reads: std::collections::HashSet<Kind>,
}

type Scalar = (Kind, &'static str, &'static str);

fn scalar(expr: &Expr) -> Option<Scalar> {
    match expr {
        Expr::StrLit(..) => Some((Kind::Str, "Str", "Str::Owned(_held)")),
        Expr::IntLit(..) => Some((Kind::Int, "Int", "_held")),
        Expr::FloatLit(..) => Some((Kind::Float, "Float", "_held")),
        Expr::Ident(name, _) if matches!(name.as_str(), "true" | "false") => {
            Some((Kind::Bool, "Bool", "_held"))
        }
        _ => None,
    }
}

impl StoreTypes {
    pub(super) fn write(&mut self, expr: &Expr) {
        self.writes.insert(scalar(expr).map_or(Kind::None, |s| s.0));
    }

    pub(super) fn read(&mut self, expr: &Expr) -> Result<Scalar, Failure> {
        let scalar = scalar(expr).ok_or((
            expr.span(),
            "preview Store.get requires a scalar fallback or a checked cast",
        ))?;
        self.reads.insert(scalar.0);
        Ok(scalar)
    }
}

impl Calls<'_> {
    pub(super) fn has_preview_store(&self) -> bool {
        self.script.is_some() && self.methods.iter().any(|(api, _)| api.name == "Store")
    }

    pub(super) fn prepare_preview(&mut self, preview: &Preview) -> Result<(), Failure> {
        let store = &self.preview_store;
        if store
            .reads
            .iter()
            .any(|read| store.writes.iter().any(|write| write != read))
        {
            return Err((
                preview.span,
                "mixed preview Store values require a checked cast",
            ));
        }
        let mut code = String::from(
            "#[derive(Default)] struct Bridge { next:u64, waiting:Vec<Waiting>, orders:Vec<Order>, now:u64, due:Vec<(u64,u64,Answer)>,",
        );
        if self.has_preview_store() {
            code.push_str("store:std::collections::BTreeMap<String,Data>,");
        }
        code.push_str(
            r"}
impl Bridge {
    #[allow(unreachable_patterns, unused_variables)]
    fn dispatch(&mut self, id:u64, call:Call) {
        match call {
",
        );
        for clause in &preview.answers {
            let Some((mid, (_, method))) =
                self.methods.iter().enumerate().find(|(_, (api, method))| {
                    api.name == clause.controller.as_str() && method.name == clause.method.as_str()
                })
            else {
                // A preview can declare answers for methods this view never calls.
                continue;
            };
            if clause.patterns.len() != method.params.len() {
                continue;
            }
            let _ = write!(code, "Call::M{mid} {{");
            let mut tests = Vec::new();
            for (i, (pattern, param)) in clause.patterns.iter().zip(&method.params).enumerate() {
                if let AnswerPattern::Value(value) = pattern {
                    let want = literal(value, &param.ty)?;
                    let _ = write!(code, "p{i},");
                    tests.push(format!("p{i} == {want}"));
                }
            }
            code.push_str("..}");
            if !tests.is_empty() {
                let _ = write!(code, " if {}", tests.join(" && "));
            }
            code.push_str(" => {\n");
            let delay = u64::from(clause.after_ms.unwrap_or(0));
            match (&clause.result, &method.answer) {
                (AnswerResult::Ok(value), Answer::Once(ty)) => {
                    let value = literal(value, ty)?;
                    let _ = writeln!(code, "self.queue({delay},id,Answer::M{mid}(Ok({value})));");
                }
                (AnswerResult::Err(value), _) if method.err == Some(Type::Str) => {
                    let message = literal(value, &Type::Str)?;
                    let _ = writeln!(
                        code,
                        "self.queue({delay},id,Answer::Failed(Failure{{kind:String::from(\"preview\"),message:{message}}}));"
                    );
                }
                (
                    AnswerResult::Items {
                        list: Expr::Array(items, _),
                        every_ms,
                    },
                    Answer::Each(ty),
                ) => {
                    let mut at = delay;
                    for item in items {
                        let value = literal(item, ty)?;
                        let _ = writeln!(
                            code,
                            "self.queue({at},id,Answer::M{mid}(Step::Item({value})));"
                        );
                        at = at.saturating_add(u64::from(every_ms.unwrap_or(0)));
                    }
                }
                _ => {
                    return Err((
                        clause.span,
                        "unsupported native preview reply for this method",
                    ));
                }
            }
            code.push_str("}\n");
        }
        // Script clauses take precedence over the per-instance memory store.
        for (mid, (api, method)) in self.methods.iter().enumerate() {
            if api.name != "Store" {
                continue;
            }
            let (fields, result) = match method.name.as_ref() {
                "get" => ("p0,p1", "self.store.get(&p0).cloned().unwrap_or(p1)"),
                "set" => ("p0,p1", "{self.store.insert(p0,p1);}"),
                "remove" => ("p0", "{self.store.remove(&p0);}"),
                "keys" => ("", "self.store.keys().cloned().collect()"),
                _ => return Err((preview.span, "unsupported preview Store operation")),
            };
            let _ = writeln!(
                code,
                "Call::M{mid}{{{fields}}} => {{ let value={result};self.queue(0,id,Answer::M{mid}(Ok(value))); }}"
            );
        }
        code.push_str("_ => {} } } }\n");
        self.script = Some(code);
        Ok(())
    }
}
