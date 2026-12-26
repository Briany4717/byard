//! The owned public reply and the projection into the view's storage.
use super::controller::scalar;
use super::expr::RecordFieldInfo;
use super::{ElemKind, Expr, Failure, Kind, Lower, Span};
use byard_core::bridge::contract::{Interface, Shape, Type};
use std::borrow::Cow;
use std::fmt::Write as _;

pub(super) struct Payload {
    pub kind: Kind,
    pub rust: String,
    pub declaration: String,
    pub projection: String,
}

impl<'a> Lower<'a> {
    pub(super) fn payload(
        &mut self,
        api: &'a Interface,
        item: &Type,
        mid: usize,
        span: Span,
    ) -> Result<Payload, Failure> {
        let ty = element(item);
        let mut declaration = String::new();
        let (kind, rust, projection) = if let Type::Named(index) = ty {
            let (name, Shape::Record(fields)) = &api.types[*index] else {
                return Err((span, "expected a record reply"));
            };
            let rec = if super::root_view(&self.program.views)
                .is_some_and(|v| v.records.iter().any(|r| r.name.as_str() == name))
            {
                self.expressions.resolve_record_name(name, span)?
            } else {
                let fields = fields
                    .iter()
                    .map(|f| {
                        let (kind, _, optional) =
                            field_type(&f.ty).ok_or((span, "unsupported reply field"))?;
                        Ok(RecordFieldInfo {
                            name: Cow::Borrowed(&*f.name),
                            kind,
                            optional,
                        })
                    })
                    .collect::<Result<_, Failure>>()?;
                self.expressions.add_synthetic_record(fields)
            };
            let mut projection = format!("ByldRec{rec} {{");
            for (i, field) in self.expressions.records()[rec].fields.iter().enumerate() {
                let Some((j, _)) = fields.iter().enumerate().find(|(_, f)| {
                    f.name == field.name
                        && field_type(&f.ty).is_some_and(|(k, _, optional)| {
                            k == field.kind && optional == field.optional
                        })
                }) else {
                    return Err((span, "controller record does not supply the view's fields"));
                };
                let convert = match (field.kind, field.optional) {
                    (Kind::Str, true) => ".map(Str::Owned)",
                    (Kind::Str, false) => ".into()",
                    _ => "",
                };
                let _ = write!(projection, "f{i}:_value.f{j}{convert},");
            }
            projection.push('}');
            let _ = write!(
                declaration,
                "/// Owned controller reply record.\npub struct Payload{mid} {{"
            );
            for (j, f) in fields.iter().enumerate() {
                let (_, rust, optional) =
                    field_type(&f.ty).ok_or((span, "unsupported controller record field"))?;
                let rust = if optional {
                    format!("Option<{rust}>")
                } else {
                    rust.into()
                };
                let _ = writeln!(declaration, "/// {:?}\npub f{j}:{rust},", f.name);
            }
            declaration.push_str("}\n");
            (Kind::Record(rec), format!("Payload{mid}"), projection)
        } else {
            let (kind, rust) = scalar(ty).ok_or((span, "unsupported controller answer"))?;
            let projection = if kind == Kind::Str {
                "Str::Owned(_value)"
            } else {
                "_value"
            };
            (kind, rust.into(), projection.into())
        };
        if matches!(item, Type::List(_)) {
            let elem =
                ElemKind::from_val(kind, false).ok_or((span, "unsupported controller list"))?;
            Ok(Payload {
                kind: Kind::List(elem),
                rust: format!("Vec<{rust}>"),
                declaration,
                projection: format!(
                    "std::borrow::Cow::<'static, [{0}]>::Owned(_value.into_iter().map(|_value| {projection}).collect())",
                    self.expressions.rust_value_type(kind, false)
                ),
            })
        } else {
            Ok(Payload {
                kind,
                rust,
                declaration,
                projection,
            })
        }
    }
}

pub(super) fn element(t: &Type) -> &Type {
    if let Type::List(inner) = t { inner } else { t }
}

fn field_type(ty: &Type) -> Option<(Kind, &'static str, bool)> {
    let (ty, optional) = if let Type::Optional(inner) = ty {
        (&**inner, true)
    } else {
        (ty, false)
    };
    let (kind, rust) = scalar(ty)?;
    (kind != Kind::None).then_some((kind, rust, optional))
}

pub(super) fn supported(api: &Interface, t: &Type) -> bool {
    match element(t) {
        Type::Named(i) => {
            matches!(&api.types[*i].1,Shape::Record(fields) if fields.iter().all(|f| field_type(&f.ty).is_some()))
        }
        _ => scalar(element(t)).is_some(),
    }
}

pub(super) fn decode(api: &Interface, t: &Type, mid: usize, out: &mut String) {
    match t {
        Type::List(inner) => {
            out.push_str("let HostValue::List(items)=v else {return None}; let v=items.into_iter().map(|v| {");
            decode(api, inner, mid, out);
            out.push_str("Some(v)}).collect::<Option<Vec<_>>>()?;");
        }
        Type::Named(i) => {
            let Shape::Record(fields) = &api.types[*i].1 else {
                unreachable!()
            };
            out.push_str("let HostValue::Record(mut fields)=v else {return None};");
            let _ = write!(out, "let v=Payload{mid} {{");
            for (j, f) in fields.iter().enumerate() {
                let _ = write!(
                    out,
                    "f{j}:{{let field=fields.iter().position(|(k,_)| k=={:?}).map(|pos|fields.swap_remove(pos).1);",
                    f.name
                );
                if let Type::Optional(inner) = &f.ty {
                    out.push_str("match field {None|Some(HostValue::Unit)=>None,Some(v)=>{");
                    decode(api, inner, mid, out);
                    out.push_str("Some(v)}}},");
                } else {
                    out.push_str("let v=field?;");
                    decode(api, &f.ty, mid, out);
                    out.push_str("v},");
                }
            }
            out.push_str("};");
        }
        Type::Any => out.push_str("let v=data(v);"),
        Type::Nothing => out.push_str("let HostValue::Unit=v else {return None}; let v=();"),
        _ => {
            let _ = write!(
                out,
                "let HostValue::{}(v)=v else {{return None}};",
                super::controller::host_kind(t)
            );
        }
    }
}

/// Cases share a field when its name and type agree. At a use in an
/// error arm only the fields of the selected case have a value.
pub(super) fn error_fields<'a>(
    api: &'a Interface,
    ty: &Type,
) -> Option<Vec<&'a byard_core::bridge::contract::Field>> {
    let Type::Named(i) = ty else { return None };
    let Shape::Error(cases) = &api.types[*i].1 else {
        return None;
    };
    let mut fields: Vec<&byard_core::bridge::contract::Field> = Vec::new();
    for f in cases.iter().flat_map(|case| &case.fields) {
        if scalar(&f.ty)?.0 == Kind::None {
            return None;
        }
        if let Some(old) = fields.iter().find(|old| old.name == f.name) {
            if old.ty != f.ty {
                return None;
            }
        } else {
            fields.push(f);
        }
    }
    Some(fields)
}

impl Lower<'_> {
    /// Decode before the first statement only. A later cast might have
    /// writes before it that must survive a failure.
    pub(super) fn checked_reply(
        &mut self,
        arm: &crate::parser::ast::ResultArm,
    ) -> Option<(Payload, Span)> {
        let body = match arm.action.as_ref() {
            Expr::Lambda { body, .. } => body.as_ref(),
            body => body,
        };
        let first = match body {
            Expr::Block(stmts, _) => stmts.first()?,
            stmt => stmt,
        };
        let (Expr::Assign { value, .. } | Expr::Let { value, .. }) = first else {
            return None;
        };
        let Expr::Cast { value, ty, span } = value.as_ref() else {
            return None;
        };
        if !matches!(value.as_ref(),Expr::Ident(name,_) if name==&arm.binding) {
            return None;
        }
        let kind = self.expressions.kind_from_type(ty).ok()?;
        let mut projection = String::from("(|| -> Result<_,Failure> {");
        let (item, item_ty) = if let Kind::List(elem) = kind {
            let crate::parser::ast::Type::Named { args, .. } = ty else {
                return None;
            };
            if elem.optional {
                return None;
            }
            projection.push_str(r#"let Data::List(items)=_value else {return Err(_value.mismatch("","a list"))};
                let mut decoded=Vec::with_capacity(items.len());
                for (index,_value) in items.into_iter().enumerate() {
                    let path=|field:&str| if field.is_empty() {format!("[{index}]")} else {format!("[{index}].{field}")};
                    decoded.push({"#);
            (elem.to_kind(), args.first()?)
        } else {
            projection.push_str("let path=|field:&str|field.to_owned(); Ok({");
            (kind, ty)
        };
        if let Kind::Record(rec) = item {
            let crate::parser::ast::Type::Named { name, .. } = item_ty else {
                return None;
            };
            let wanted = format!("a `{name}`");
            let _ = write!(
                projection,
                "let Data::Record(mut fields)=_value else {{return Err(_value.mismatch(&path(\"\"),{wanted:?}))}}; ByldRec{rec}{{"
            );
            for (j, f) in self.expressions.records()[rec].fields.iter().enumerate() {
                let key = &*f.name;
                let _ = write!(
                    projection,
                    "f{j}:{{let field=fields.iter().position(|(name,_)|name=={key:?}).map(|i|fields.swap_remove(i).1);match field {{"
                );
                if f.optional {
                    projection.push_str("None|Some(Data::Unit)=>None,Some(v)=>Some(");
                } else {
                    let _ = write!(
                        projection,
                        "None|Some(Data::Unit)=>return Err(Failure{{kind:\"shape\".into(),message:format!(\"`{{}}` has no `{key}`\",path({key:?}))}}),Some(v)=>("
                    );
                }
                decode_scalar(f.kind, key, &mut projection)?;
                projection.push_str(")}},");
            }
            projection.push('}');
        } else {
            projection.push_str("let v=_value;");
            decode_scalar(item, "", &mut projection)?;
        }
        projection.push_str("})");
        if matches!(kind, Kind::List(_)) {
            projection.push_str(";} Ok(std::borrow::Cow::Owned(decoded))");
        }
        projection.push_str("})()");
        Some((
            Payload {
                kind,
                rust: "Data".into(),
                declaration: String::new(),
                projection,
            },
            *span,
        ))
    }
}

fn decode_scalar(kind: Kind, path: &str, out: &mut String) -> Option<()> {
    let (pattern, wanted) = match kind {
        Kind::Bool => ("Data::Bool(b)=>b", "true or false"),
        Kind::Int => ("Data::Int(n)=>n", "a number"),
        Kind::Float => ("Data::Float(n)=>n,Data::Int(n)=>n as f64", "a number"),
        Kind::Str => ("Data::Str(s)=>Str::Owned(s)", "text"),
        _ => return None,
    };
    let _ = write!(
        out,
        "match v {{{pattern},other=>return Err(other.mismatch(&path({path:?}),{wanted:?}))}}"
    );
    Some(())
}
