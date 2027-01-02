//! The owned public reply and the projection into the view's storage.
use super::controller::scalar;
use super::expr::{RecordFieldInfo, ValType};
use super::{Expr, Failure, Kind, Lower, Span};
use crate::parser::ast::Type as Written;
use byard_core::bridge::contract::{Interface, Shape, Type};
use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Write as _;

pub(super) struct Payload {
    pub kind: Kind,
    pub optional: bool,
    pub rust: Cow<'static, str>,
    pub declaration: String,
    /// What makes the view's own of the `_value` that came, or nothing for data,
    /// which an arm reads as a type.
    pub projection: Cow<'static, str>,
}

impl Payload {
    pub const DATA: Self = Self {
        kind: Kind::None,
        optional: false,
        rust: Cow::Borrowed("Data"),
        declaration: String::new(),
        projection: Cow::Borrowed(""),
    };
}

/// Data in a reply that an arm reads as a type before anything else it does.
pub(super) struct Checked {
    /// An untyped reply whose only consumer is a plain interpolation.
    pub display_write: Option<String>,
    pub kind: Kind,
    pub optional: bool,
    /// What makes a value of that type of the data in `_value`, or a `Failure`.
    pub projection: String,
    /// The `as` that says the type.
    pub cast: Span,
    /// The field of the reply it reads, or none for the whole of it.
    pub field: Option<usize>,
    /// The branch it is the first thing of, when only a condition gets there.
    pub branch: Option<Span>,
}

impl<'a> Lower<'a> {
    pub(super) fn payload(
        &mut self,
        api: &'a Interface,
        item: &Type,
        mid: usize,
        span: Span,
    ) -> Result<Payload, Failure> {
        // A map at the reply boundary uses the same ordered pairs and
        // projection as a map nested inside a controller record.
        if matches!(item, Type::Map(..))
            || matches!(item, Type::Optional(inner) if matches!(**inner, Type::Map(..)))
        {
            let (kind, optional) = self.field_kind(api, item, span)?;
            let mut declaration = String::new();
            let rust =
                payload_rust_type(api, item, mid, &mut HashSet::new(), &mut declaration, span)?;
            let projection = self.project_value(api, item, kind, optional, "_value", span)?;
            return Ok(Payload {
                kind,
                optional,
                rust: rust.into(),
                declaration,
                projection: projection.into(),
            });
        }
        let (item, optional) = if let Type::Optional(inner) = item {
            (&**inner, true)
        } else {
            (item, false)
        };
        let ty = element(item);
        let mut declaration = String::new();
        let mut emitted = HashSet::new();
        let (kind, rust, projection): (_, Cow<'static, str>, _) = if let Type::Named(index) = ty {
            let (name, Shape::Record(fields)) = &api.types[*index] else {
                return Err((span, "expected a record reply"));
            };
            let rec = self.resolve_or_synth_record(api, *index, name, fields, span)?;
            let projection = self.project_record(api, fields, rec, "_value", span)?;
            payload_rust_type(api, ty, mid, &mut emitted, &mut declaration, span)?;
            let _ = writeln!(
                declaration,
                "/// Owned controller reply record.\npub type Payload{mid} = Payload{mid}T{index};"
            );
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
            let elem = self
                .expressions
                .list_elem_from_val(kind, false)
                .ok_or((span, "unsupported controller list"))?;
            let projection = format!(
                "std::borrow::Cow::<'static, [{0}]>::Owned(_value.into_iter().map(|_value| {projection}).collect())",
                self.expressions.rust_value_type(kind, false)
            );
            let (rust, projection) = if optional {
                (
                    format!("Option<Vec<{rust}>>").into(),
                    format!("_value.map(|_value| {projection})").into(),
                )
            } else {
                (format!("Vec<{rust}>").into(), projection.into())
            };
            Ok(Payload {
                kind: Kind::List(elem),
                optional,
                rust,
                declaration,
                projection,
            })
        } else {
            let (rust, projection) = if optional {
                (
                    format!("Option<{rust}>").into(),
                    format!("_value.map(|_value| {projection})").into(),
                )
            } else {
                (rust, projection.into())
            };
            Ok(Payload {
                kind,
                optional,
                rust,
                declaration,
                projection,
            })
        }
    }

    /// The record the view keeps the controller's own record `index` in: the one
    /// of its name the program declares, or one made of what it holds.
    fn resolve_or_synth_record(
        &mut self,
        api: &'a Interface,
        index: usize,
        name: &str,
        fields: &'a [byard_core::bridge::contract::Field],
        span: Span,
    ) -> Result<usize, Failure> {
        // Contract names are local to their interface. An unrelated view
        // type with the same name must not replace the wire record.
        if super::root_view(&self.program.views).is_some_and(|v| {
            v.records.iter().any(|r| {
                r.name.as_str() == name
                    && r.type_params.is_empty()
                    && r.fields
                        .iter()
                        .all(|local| fields.iter().any(|wire| wire.name == local.name.as_str()))
            })
        }) {
            return self.expressions.resolve_record_name(name, span);
        }
        let key = (std::ptr::from_ref(api), index);
        if let Some(&made) = self.made_records.get(&key) {
            return Ok(made);
        }
        let mut synth = Vec::new();
        for f in fields {
            if f.ty == Type::Any {
                continue;
            }
            let (kind, optional) = self.field_kind(api, &f.ty, span)?;
            synth.push(RecordFieldInfo {
                name: Cow::Borrowed(&*f.name),
                kind,
                optional,
            });
        }
        let made = self.expressions.add_synthetic_record(synth);
        self.made_records.insert(key, made);
        Ok(made)
    }

    fn field_kind(
        &mut self,
        api: &'a Interface,
        ty: &Type,
        span: Span,
    ) -> Result<(Kind, bool), Failure> {
        let (inner, optional) = if let Type::Optional(inner) = ty {
            (&**inner, true)
        } else {
            (ty, false)
        };
        let kind = match inner {
            Type::Map(key, val) => {
                let (kind, optional) = self.field_kind(api, key, span)?;
                let key = ValType { kind, optional };
                let (kind, optional) = self.field_kind(api, val, span)?;
                self.expressions.mark_traits();
                Kind::Map(
                    self.expressions
                        .collections
                        .intern_map(key, ValType { kind, optional }),
                )
            }
            Type::List(elem) => {
                let (ekind, eopt) = self.field_kind(api, elem, span)?;
                let elem_kind = self
                    .expressions
                    .list_elem_from_val(ekind, eopt)
                    .ok_or((span, "unsupported reply list field"))?;
                Kind::List(elem_kind)
            }
            Type::Named(idx) => match &api.types[*idx].1 {
                Shape::Enum(cases) if cases.iter().all(|c| c.fields.is_empty()) => {
                    // The view's own of that name, when it has each of the cases.
                    let own = (self.expressions).try_resolve_enum_name(&api.types[*idx].0, span)?;
                    let holds = |&id: &usize| self.view_enum_holds(id, cases);
                    own.filter(holds).map_or(Kind::Str, Kind::Enum)
                }
                Shape::Record(fields) => {
                    let rec =
                        self.resolve_or_synth_record(api, *idx, &api.types[*idx].0, fields, span)?;
                    Kind::Record(rec)
                }
                _ => return Err((span, "unsupported reply field")),
            },
            other => {
                let (kind, _) = scalar(other).ok_or((span, "unsupported reply field"))?;
                if kind == Kind::None {
                    return Err((span, "unsupported reply field"));
                }
                kind
            }
        };
        Ok((kind, optional))
    }

    /// Whether the enum `id` of the view, which carries nothing, has every one
    /// of `cases`.
    fn view_enum_holds(&self, id: usize, cases: &[byard_core::bridge::contract::Case]) -> bool {
        let own = &self.expressions.enums()[id];
        let has = |name: &str| own.variants.iter().any(|variant| *variant.name == *name);
        own.is_plain() && cases.iter().all(|case| has(&case.name))
    }

    fn project_value(
        &mut self,
        api: &'a Interface,
        wire_ty: &Type,
        view_kind: Kind,
        view_optional: bool,
        src: &str,
        span: Span,
    ) -> Result<String, Failure> {
        let (wire_inner, wire_opt) = if let Type::Optional(inner) = wire_ty {
            (&**inner, true)
        } else {
            (wire_ty, false)
        };
        if wire_opt != view_optional {
            return Err((span, "controller record does not supply the view's fields"));
        }
        let body = |this: &mut Self, v: &str| -> Result<String, Failure> {
            match (wire_inner, view_kind) {
                (Type::Str, Kind::Str) => Ok(format!("Str::Owned({v})")),
                (Type::Named(idx), Kind::Str) if is_unit_enum(api, *idx) => {
                    Ok(format!("Str::Owned({v})"))
                }
                (Type::Named(idx), Kind::Enum(eid)) if is_unit_enum(api, *idx) => {
                    let Shape::Enum(cases) = &api.types[*idx].1 else {
                        return Err((span, "controller record does not supply the view's fields"));
                    };
                    if !this.view_enum_holds(eid, cases) {
                        return Err((span, "controller enum does not match the view's enum"));
                    }
                    let mut expr = format!("match ({v}).as_str() {{ ");
                    let variants = &this.expressions.enums()[eid].variants;
                    for (vi, variant) in variants.iter().enumerate().skip(1) {
                        let _ = write!(expr, "{:?} => ByldEnum{eid}::V{vi}, ", variant.name);
                    }
                    // The host has already held what comes to the contract, whose
                    // cases are all in the view's enum: only the first is left.
                    let _ = write!(expr, "_ => ByldEnum{eid}::V0 }}");
                    Ok(expr)
                }
                (Type::Named(idx), Kind::Record(rec)) => {
                    let Shape::Record(fields) = &api.types[*idx].1 else {
                        return Err((span, "controller record does not supply the view's fields"));
                    };
                    this.project_record(api, fields, rec, v, span)
                }
                (Type::Map(key, val), Kind::Map(id)) => {
                    let map = this.expressions.collections.map_type(id);
                    let k =
                        this.project_value(api, key, map.key.kind, map.key.optional, "_key", span)?;
                    let value =
                        this.project_value(api, val, map.val.kind, map.val.optional, "_val", span)?;
                    Ok(format!(
                        "ByldMap::from_pairs(({v}).into_iter().map(|(_key,_val)| ({k},{value})).collect())"
                    ))
                }
                (Type::List(inner), Kind::List(elem)) => {
                    let elem_kind = this.expressions.elem_to_kind(elem);
                    let item_expr =
                        this.project_value(api, inner, elem_kind, elem.optional, "_item", span)?;
                    let rust_ty = this.expressions.rust_value_type(elem_kind, elem.optional);
                    Ok(format!(
                        "std::borrow::Cow::<'static, [{rust_ty}]>::Owned(({v}).into_iter().map(|_item| {item_expr}).collect())"
                    ))
                }
                (other, kind) => {
                    let (k, _) = scalar(other)
                        .ok_or((span, "controller record does not supply the view's fields"))?;
                    if k != kind {
                        return Err((span, "controller record does not supply the view's fields"));
                    }
                    Ok(v.to_owned())
                }
            }
        };
        if wire_opt {
            let inner = body(self, "_opt")?;
            Ok(format!("({src}).map(|_opt| {inner})"))
        } else {
            body(self, src)
        }
    }

    fn project_record(
        &mut self,
        api: &'a Interface,
        fields: &'a [byard_core::bridge::contract::Field],
        rec: usize,
        src: &str,
        span: Span,
    ) -> Result<String, Failure> {
        let mut projection = format!("ByldRec{rec} {{");
        let rec_fields: Vec<(String, Kind, bool)> = self.expressions.records()[rec]
            .fields
            .iter()
            .map(|f| (f.name.as_ref().to_owned(), f.kind, f.optional))
            .collect();
        for (i, (fname, fkind, fopt)) in rec_fields.into_iter().enumerate() {
            let Some((j, f)) = fields.iter().enumerate().find(|(_, f)| *f.name == *fname) else {
                return Err((span, "controller record does not supply the view's fields"));
            };
            let expr = self.project_value(api, &f.ty, fkind, fopt, &format!("{src}.f{j}"), span)?;
            let _ = write!(projection, "f{i}:{expr},");
        }
        projection.push('}');
        Ok(projection)
    }
}

/// The Rust type a reply's `ty` comes in, whose records are put in `declaration`
/// the first time.
fn payload_rust_type(
    api: &Interface,
    ty: &Type,
    mid: usize,
    emitted: &mut HashSet<usize>,
    declaration: &mut String,
    span: Span,
) -> Result<String, Failure> {
    match ty {
        Type::Optional(inner) => Ok(format!(
            "Option<{}>",
            payload_rust_type(api, inner, mid, emitted, declaration, span)?
        )),
        Type::Map(key, val) => Ok(format!(
            "Vec<({}, {})>",
            payload_rust_type(api, key, mid, emitted, declaration, span)?,
            payload_rust_type(api, val, mid, emitted, declaration, span)?
        )),
        Type::List(inner) => Ok(format!(
            "Vec<{}>",
            payload_rust_type(api, inner, mid, emitted, declaration, span)?
        )),
        Type::Named(idx) => match &api.types[*idx].1 {
            Shape::Enum(cases) if cases.iter().all(|c| c.fields.is_empty()) => {
                Ok("String".to_owned())
            }
            Shape::Record(fields) => {
                if emitted.insert(*idx) {
                    let mut body = format!(
                        "/// Owned controller reply record.\npub struct Payload{mid}T{idx} {{"
                    );
                    for (j, f) in fields.iter().enumerate() {
                        let rust = if f.ty == Type::Any {
                            "Data".to_owned()
                        } else {
                            payload_rust_type(api, &f.ty, mid, emitted, declaration, span)?
                        };
                        let _ = writeln!(body, "/// {:?}\npub f{j}:{rust},", f.name);
                    }
                    body.push_str("}\n");
                    declaration.push_str(&body);
                }
                Ok(format!("Payload{mid}T{idx}"))
            }
            _ => Err((span, "unsupported controller record field")),
        },
        other => scalar(other)
            .map(|(_, rust)| rust.to_owned())
            .ok_or((span, "unsupported controller record field")),
    }
}

fn is_unit_enum(api: &Interface, idx: usize) -> bool {
    matches!(&api.types[idx].1, Shape::Enum(cases) if cases.iter().all(|c| c.fields.is_empty()))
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

// Projection and decoding expand each field at each occurrence. Bound the
// expanded work as well as recursion so nested lists of records fit without
// permitting a branching descriptor to generate exponential output.
fn supported_field(
    api: &Interface,
    ty: &Type,
    depth: u8,
    allow_any: bool,
    remaining: &mut usize,
) -> bool {
    if depth > 16 || *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    match ty {
        Type::Any => allow_any,
        Type::Optional(inner) => {
            !matches!(**inner, Type::Optional(_))
                && supported_field(api, inner, depth, false, remaining)
        }
        Type::Map(key, val) => {
            supported_field(api, key, depth + 1, false, remaining)
                && supported_field(api, val, depth + 1, false, remaining)
        }
        Type::List(inner) => supported_field(api, inner, depth + 1, false, remaining),
        Type::Named(idx) => match &api.types[*idx].1 {
            Shape::Enum(cases) => cases.iter().all(|c| c.fields.is_empty()),
            Shape::Record(fields) => fields
                .iter()
                .all(|f| supported_field(api, &f.ty, depth + 1, false, remaining)),
            Shape::Error(_) => false,
        },
        other => scalar(other).is_some_and(|(kind, _)| kind != Kind::None),
    }
}

pub(super) fn supported(api: &Interface, t: &Type) -> bool {
    let t = if let Type::Optional(inner) = t {
        &**inner
    } else {
        t
    };
    let mut remaining = 4096;
    if matches!(t, Type::Map(..)) {
        return supported_field(api, t, 0, false, &mut remaining);
    }
    let allow_any = !matches!(t, Type::List(_));
    match element(t) {
        Type::Named(i) => {
            matches!(&api.types[*i].1, Shape::Record(fields) if fields.iter().all(|f| supported_field(api, &f.ty, 0, allow_any, &mut remaining)))
        }
        _ => scalar(element(t)).is_some(),
    }
}

pub(super) fn decode(api: &Interface, t: &Type, mid: usize, out: &mut String) {
    match t {
        Type::Optional(inner) => {
            out.push_str("let v = match v { HostValue::Unit => None, v => { ");
            decode(api, inner, mid, out);
            out.push_str("Some(v) } };");
        }
        Type::Map(key, val) => {
            // Maps cross the bridge as ordered records. Resolve fields by name
            // so the controller can send the two members in either order.
            out.push_str(r#"let HostValue::List(items)=v else {return None}; let v=items.into_iter().map(|entry| {
                let HostValue::Record(mut pair)=entry else {return None};
                let v=byld_take_field(&mut pair,"key")?;"#);
            decode(api, key, mid, out);
            out.push_str(
                r#"let key=v;
                let v=byld_take_field(&mut pair,"value")?;"#,
            );
            decode(api, val, mid, out);
            out.push_str("Some((key,v))}).collect::<Option<Vec<_>>>()?;");
        }
        Type::List(inner) => {
            out.push_str("let HostValue::List(items)=v else {return None}; let v=items.into_iter().map(|v| {");
            decode(api, inner, mid, out);
            out.push_str("Some(v)}).collect::<Option<Vec<_>>>()?;");
        }
        Type::Named(i) => match &api.types[*i].1 {
            Shape::Enum(cases) if cases.iter().all(|c| c.fields.is_empty()) => {
                out.push_str("let HostValue::Str(v)=v else {return None};");
            }
            Shape::Record(fields) => {
                out.push_str("let HostValue::Record(mut fields)=v else {return None};");
                let _ = write!(out, "let v=Payload{mid}T{i} {{");
                for (j, f) in fields.iter().enumerate() {
                    let _ = write!(
                        out,
                        "f{j}:{{let field=byld_take_field(&mut fields,{:?});",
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
            _ => unreachable!(),
        },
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
    /// Preserve untyped scalar display without pretending there was a cast.
    pub(super) fn display_reply(
        &mut self,
        arm: &crate::parser::ast::ResultArm,
        fields: Option<&[byard_core::bridge::contract::Field]>,
        env: &super::Bindings<'_>,
    ) -> Option<Checked> {
        use crate::parser::ast::AssignOp;
        let body = match arm.action.as_ref() {
            Expr::Lambda { body, .. } => body.as_ref(),
            body => body,
        };
        let statement = match body {
            Expr::Block(stmts, _) if stmts.len() == 1 => &stmts[0],
            other => other,
        };
        let Expr::Assign {
            target,
            value,
            op: AssignOp::Assign,
            ..
        } = statement
        else {
            return None;
        };
        let Expr::Ident(name, _) = target.as_ref() else {
            return None;
        };
        let slot = *env.values.get(name)?;
        if self.cur_scope != 0
            || slot.kind != Kind::Int
            || slot.optional
            || !env.writable.contains(name)
            || name == &arm.binding
            || self.program.views[0]
                .editions
                .at(statement.span())
                .saturates()
        {
            return None;
        }
        let bound = |e: &Expr| matches!(e, Expr::Ident(n, _) if *n == arm.binding);
        let (field, member) = match value.as_ref() {
            Expr::Member { base, field, .. } if fields.is_none() && bound(base) => {
                (None, Some(field))
            }
            Expr::Member { base, field, .. } => {
                let Expr::Member {
                    base, field: key, ..
                } = base.as_ref()
                else {
                    return None;
                };
                if !bound(base) {
                    return None;
                }
                let at = fields?
                    .iter()
                    .position(|f| f.name == key.as_str() && f.ty == Type::Any)?;
                (Some(at), Some(field))
            }
            // An identity function forwards its argument without a runtime cast.
            Expr::Call { callee, args, .. } if fields.is_none() => {
                let Expr::Ident(func, _) = callee.as_ref() else {
                    return None;
                };
                let [arg] = args.as_slice() else { return None };
                if !bound(&arg.value)
                    || !self
                        .expressions
                        .forwards_argument(env.values.callback(func)?)
                {
                    return None;
                }
                (None, None)
            }
            other if fields.is_none() && bound(other) => (None, None),
            _ => return None,
        };
        if !self.display_only(slot, target, true, true) {
            return None;
        }
        let Some(id) = self.expressions.display_fields.get(&slot.code) else {
            self.display_needed = self.slots.get(&slot.code).copied();
            return None;
        };
        let projection = match member {
            Some(key) => format!(
                "Ok::<_,Failure>(match _value {{ Data::Record(fields) => fields.into_iter().find(|(key,_)| key == {:?}).map_or(Data::Unit,|(_,v)|v), _ => Data::Unit }})",
                key.as_str()
            ),
            None => "Ok::<_,Failure>(_value)".into(),
        };
        let place = self.expressions.code(slot);
        // A missing field is nothing, not a failed cast. Collections were
        // blank in plain interpolations before edition 2027.
        let code = format!(
            r"let text = match _read {{
            Data::Int(n) => {{ if {place} != n {{ update.changed=true; {place}=n; }} None }},
            Data::Bool(b) => Some(b.to_string()),
            Data::Float(n) => Some(n.to_string()),
            Data::Str(s) => Some(s),
            _ => Some(String::new()),
        }};
        if _rvars.f{id} != text {{ _rvars.f{id}=text; update.changed=true; }}"
        );
        Some(Checked {
            display_write: Some(code),
            kind: Kind::None,
            optional: false,
            projection,
            cast: value.span(),
            field,
            branch: None,
        })
    }

    /// Decode a leading cast immediately and defer a guarded or later cast.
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
        let statements = match body {
            Expr::Block(stmts, _) => stmts.as_slice(),
            stmt => std::slice::from_ref(stmt),
        };
        let ((cast, field, member), branch) =
            statements.iter().enumerate().find_map(|(i, stmt)| {
                let (candidate, branch) = match stmt {
                    // An if-let is a block with a leading let. Decode at the
                    // block boundary so earlier writes survive a failed cast.
                    Expr::Block(inner, _) => (inner.first()?, Some(stmt.span())),
                    Expr::If {
                        then, els: None, ..
                    } => {
                        let first = match then.as_ref() {
                            Expr::Block(inner, _) => inner.first()?,
                            inner => inner,
                        };
                        (first, Some(then.span()))
                    }
                    Expr::Assign { .. } => (stmt, (i > 0).then(|| stmt.span())),
                    Expr::Let { .. } if i == 0 => (stmt, None),
                    _ => return None,
                };
                Some((reply_cast(candidate, &arm.binding, fields)?, branch))
            })?;
        let Expr::Cast { ty, span, .. } = cast else {
            return None;
        };
        let vt = self.expressions.val_type_from_type(ty).ok()?;
        let mut projection = String::from(
            "(|| -> Result<_,Failure> {let path=|rest:&str|rest.to_owned();let v=_value;Ok(",
        );
        if let Some(key) = member {
            projection.push_str(
                "{let Data::Record(mut fields)=v else {return Err(v.mismatch(&path(\"\"),\"a record\"))};",
            );
            self.decode_member(key, ty, vt.optional, &mut projection)?;
            projection.push('}');
        } else {
            self.decode_data(ty, &mut projection)?;
        }
        projection.push_str(")})()");
        Some(Checked {
            display_write: None,
            kind: vt.kind,
            optional: vt.optional,
            projection,
            cast: *span,
            field,
            branch,
        })
    }

    /// Writes what makes a value of type `ty` of the `Data` in `v`, or fails with where
    /// it is not one: `path` says the place of what is in it.
    fn decode_data(&mut self, ty: &Written, out: &mut String) -> Option<()> {
        if let Written::Optional { inner, .. } = ty {
            out.push_str("if let Data::Unit = v { None } else { Some(");
            self.decode_data(inner, out)?;
            out.push_str(") }");
            return Some(());
        }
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
                // The decoder currently expands each field inline. A self-list
                // is finite in storage but has no finite inline decoder.
                if self.expressions.records()[rec]
                    .fields
                    .iter()
                    .any(|f| super::expr::Expressions::child_list(f.kind, rec))
                {
                    return None;
                }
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
                    let _ = write!(out, "f{at}:");
                    self.decode_member(key, &field.ty, field.optional, out)?;
                    out.push(',');
                }
                out.push_str("}}");
            }
            kind => decode_scalar(kind, out)?,
        }
        Some(())
    }

    fn decode_member(
        &mut self,
        key: &str,
        ty: &Written,
        optional: bool,
        out: &mut String,
    ) -> Option<()> {
        let _ = write!(
            out,
            "{{let field=fields.iter().position(|(name,_)|name=={key:?}).map(|i|fields.swap_remove(i).1);match field {{"
        );
        let (some, end) = if optional {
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
        let inner = match (optional, ty) {
            (true, Written::Optional { inner, .. }) => inner.as_ref(),
            _ => ty,
        };
        self.decode_data(inner, out)?;
        let _ = write!(out, "{end}}}}}}}");
        Some(())
    }
}

/// Locate the cast of this reply or one of its dynamic fields.
fn reply_cast<'a>(
    candidate: &'a Expr,
    binding: &crate::symbol::Symbol,
    fields: Option<&[byard_core::bridge::contract::Field]>,
) -> Option<(&'a Expr, Option<usize>, Option<&'a str>)> {
    let (Expr::Assign { value, .. } | Expr::Let { value, .. }) = candidate else {
        return None;
    };
    let cast_expr = match value.as_ref() {
        Expr::Cast { .. } => value.as_ref(),
        Expr::Member { base, .. } if matches!(base.as_ref(), Expr::Cast { .. }) => base.as_ref(),
        _ => return None,
    };
    let Expr::Cast { value, .. } = cast_expr else {
        return None;
    };
    let (field, member) = match (value.as_ref(), fields) {
        (Expr::Ident(name, _), None) if name == binding => (None, None),
        (Expr::Member { base, field, .. }, None) if matches!(base.as_ref(), Expr::Ident(name, _) if name == binding) => {
            (None, Some(field.as_str()))
        }
        (Expr::Member { base, field, .. }, Some(fields)) if matches!(base.as_ref(), Expr::Ident(name, _) if name == binding) => {
            (
                Some(
                    fields
                        .iter()
                        .position(|f| *f.name == *field.as_str() && f.ty == Type::Any)?,
                ),
                None,
            )
        }
        _ => return None,
    };
    Some((cast_expr, field, member))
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
