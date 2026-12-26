//! The owned public reply and the projection into the view's storage.
use super::controller::scalar;
use super::expr::RecordFieldInfo;
use super::{ElemKind, Expr, Failure, Kind, Lower, Span};
use crate::parser::ast::Type as Written;
use byard_core::bridge::contract::{Interface, Shape, Type};
use std::borrow::Cow;
use std::fmt::Write as _;

pub(super) struct Payload {
    pub kind: Kind,
    pub rust: Cow<'static, str>,
    pub declaration: String,
    /// What makes the view's own of the `_value` that came, or nothing for data,
    /// which an arm reads as a type.
    pub projection: Cow<'static, str>,
}

impl Payload {
    pub const DATA: Self = Self {
        kind: Kind::None,
        rust: Cow::Borrowed("Data"),
        declaration: String::new(),
        projection: Cow::Borrowed(""),
    };
}

/// Data in a reply that an arm reads as a type before anything else it does.
pub(super) struct Checked {
    pub kind: Kind,
    /// What makes a value of that type of the data in `_value`, or a `Failure`.
    pub projection: String,
    /// The `as` that says the type.
    pub cast: Span,
    /// The field of the reply it reads, or none for the whole of it.
    pub field: Option<usize>,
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
        let (kind, rust, projection): (_, Cow<'static, str>, _) = if let Type::Named(index) = ty {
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
                    .filter(|f| f.ty != Type::Any)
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
                if f.ty == Type::Any {
                    let _ = writeln!(declaration, "/// {:?}\npub f{j}:Data,", f.name);
                    continue;
                }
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
            (
                Kind::Record(rec),
                format!("Payload{mid}").into(),
                projection,
            )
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
                rust: format!("Vec<{rust}>").into(),
                declaration,
                projection: format!(
                    "std::borrow::Cow::<'static, [{0}]>::Owned(_value.into_iter().map(|_value| {projection}).collect())",
                    self.expressions.rust_value_type(kind, false)
                )
                .into(),
            })
        } else {
            Ok(Payload {
                kind,
                rust,
                declaration,
                projection: projection.into(),
            })
        }
    }
}

pub(super) fn element(t: &Type) -> &Type {
    if let Type::List(inner) = t { inner } else { t }
}

/// The fields of a reply that is a record.
pub(super) fn fields_of<'a>(
    api: &'a Interface,
    ty: &Type,
) -> Option<&'a [byard_core::bridge::contract::Field]> {
    let Type::Named(at) = ty else { return None };
    match &api.types[*at].1 {
        Shape::Record(fields) => Some(fields),
        _ => None,
    }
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
            let data = |ty: &Type| *ty == Type::Any && !matches!(t, Type::List(_));
            matches!(&api.types[*i].1,Shape::Record(fields) if fields.iter().all(|f| data(&f.ty) || field_type(&f.ty).is_some()))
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
                } else if f.ty == Type::Any {
                    out.push_str("field.map_or(Data::Unit,data)},");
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
        // An arm for a failure reads the rest of it.
        if f.ty == Type::Any {
            continue;
        }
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
    ///
    /// `fields` are those of a reply that is a record, one of which may be the data.
    pub(super) fn checked_reply(
        &mut self,
        arm: &crate::parser::ast::ResultArm,
        fields: Option<&[byard_core::bridge::contract::Field]>,
    ) -> Option<Checked> {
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
        let field = match (value.as_ref(), fields) {
            (Expr::Ident(name, _), None) if *name == arm.binding => None,
            (Expr::Member { base, field, .. }, Some(fields)) if matches!(base.as_ref(), Expr::Ident(name, _) if *name == arm.binding) => {
                Some(
                    fields
                        .iter()
                        .position(|f| *f.name == *field.as_str() && f.ty == Type::Any)?,
                )
            }
            _ => return None,
        };
        let kind = self.expressions.kind_from_type(ty).ok()?;
        let mut projection = String::from(
            "(|| -> Result<_,Failure> {let path=|rest:&str|rest.to_owned();let v=_value;Ok(",
        );
        self.decode_data(ty, &mut projection)?;
        projection.push_str(")})()");
        Some(Checked {
            kind,
            projection,
            cast: *span,
            field,
        })
    }

    /// Writes what makes a value of type `ty` of the `Data` in `v`, or fails with where
    /// it is not one: `path` says the place of what is in it.
    fn decode_data(&mut self, ty: &Written, out: &mut String) -> Option<()> {
        let kind = self.expressions.kind_from_type(ty).ok()?;
        let Written::Named { name, args, .. } = ty else {
            return None;
        };
        match kind {
            Kind::List(elem) => {
                out.push_str(
                    r#"{let Data::List(items)=v else {return Err(v.mismatch(&path(""),"a list"))};
                    let mut decoded=Vec::with_capacity(items.len());
                    for (index,v) in items.into_iter().enumerate() {
                        let path=|rest:&str| path(&Data::at(format_args!("[{index}]"),rest));
                        decoded.push("#,
                );
                let item = args.first()?;
                if let (true, Written::Optional { inner, .. }) = (elem.optional, item) {
                    out.push_str("if let Data::Unit=v {None} else {Some(");
                    self.decode_data(inner, out)?;
                    out.push_str(")}");
                } else {
                    self.decode_data(item, out)?;
                }
                out.push_str(");}std::borrow::Cow::Owned(decoded)}");
            }
            Kind::Record(rec) => {
                let program = self.program;
                let declared = super::root_view(&program.views)?
                    .records
                    .iter()
                    .find(|record| record.name == *name && record.type_params.is_empty())?;
                let _ = write!(
                    out,
                    "{{let Data::Record(mut fields)=v else {{return Err(v.mismatch(&path(\"\"),{:?}))}};ByldRec{rec}{{",
                    format!("a `{}`", name.as_str())
                );
                for field in &declared.fields {
                    let key = field.name.as_str();
                    let at = self.expressions.records()[rec]
                        .fields
                        .iter()
                        .position(|f| f.name == key)?;
                    let _ = write!(
                        out,
                        "f{at}:{{let field=fields.iter().position(|(name,_)|name=={key:?}).map(|i|fields.swap_remove(i).1);match field {{"
                    );
                    let (some, end) = if field.optional {
                        out.push_str("None|Some(Data::Unit)=>None");
                        ("Some(", ")")
                    } else {
                        let _ = write!(
                            out,
                            "None|Some(Data::Unit)=>return Err(Failure{{kind:\"shape\".into(),message:format!(\"`{{}}` has no `{key}`\",path({key:?}))}})"
                        );
                        ("", "")
                    };
                    let _ = write!(
                        out,
                        ",Some(v)=>{{let path=|rest:&str| path(&Data::at(format_args!({key:?}),rest));{some}"
                    );
                    self.decode_data(&field.ty, out)?;
                    let _ = write!(out, "{end}}}}}}},");
                }
                out.push_str("}}");
            }
            kind => decode_scalar(kind, out)?,
        }
        Some(())
    }
}

fn decode_scalar(kind: Kind, out: &mut String) -> Option<()> {
    let (pattern, wanted) = match kind {
        Kind::Bool => ("Data::Bool(b)=>b", "true or false"),
        Kind::Int => ("Data::Int(n)=>n", "a number"),
        Kind::Float => ("Data::Float(n)=>n,Data::Int(n)=>n as f64", "a number"),
        Kind::Str => ("Data::Str(s)=>Str::Owned(s)", "text"),
        _ => return None,
    };
    let _ = write!(
        out,
        "match v {{{pattern},other=>return Err(other.mismatch(&path(\"\"),{wanted:?}))}}"
    );
    Some(())
}
