//! Platform leaves retain their instance key across reactive visits.
use super::expr::{Expressions, RecordFieldInfo};
use super::{
    Bindings, Failure, Lower,
    expr::Kind,
    layout::{Role, prop},
};
use crate::{
    parser::ast::{AttrKind, BinOp, ElementNode, Expr, Member, StrPart},
    symbol::Symbol,
};
use byard_core::render::NativePropType;
use std::fmt::Write as _;

/// Linked Rust widgets supply their own contract. Resolution intentionally
/// leaves the manifest declaration empty for those elements.
pub(super) fn linked(el: &ElementNode) -> Option<byard_core::render::NativeViewInfo> {
    byard_core::render::registry::info(el.name.as_str())
}

pub(super) fn has_commands(el: &ElementNode) -> bool {
    el.declaration.as_ref().map_or_else(
        || linked(el).is_some_and(|info| !info.commands.is_empty()),
        |d| !d.commands.is_empty(),
    )
}

impl<'a> Lower<'a> {
    pub(super) fn platform_command(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
    ) -> Result<Option<String>, Failure> {
        let (call, ok, err) = match expr {
            Expr::ControllerCall {
                call,
                ok,
                err,
                each: None,
                done: None,
                latest: false,
                ..
            } => (call.as_ref(), ok.as_ref(), err.as_ref()),
            _ => (expr, None, None),
        };
        let Expr::Call { callee, args, .. } = call else {
            return Ok(None);
        };
        let Expr::Member { base, field, .. } = callee.as_ref() else {
            return Ok(None);
        };
        let Expr::Ident(receiver, _) = base.as_ref() else {
            return Ok(None);
        };
        if !self.model.has_platform_targets || env.values.contains_key(receiver) {
            return Ok(None);
        }
        let Some(root) = super::root_view(&self.program.views) else {
            return Ok(None);
        };
        let found = std::cell::Cell::new(None);
        let matches = |member: &Member| {
            let Member::Element(el) = member else {
                return false;
            };
            if el.anchor_name.as_ref() != Some(receiver) {
                return false;
            }
            let signature = if let Some(d) = el.declaration.as_ref() {
                d.commands
                    .iter()
                    .find(|c| c.name == field.as_str() && c.args.len() == args.len())
                    .map(|c| (d.platform, c.returns))
            } else {
                linked(el).and_then(|info| {
                    info.commands
                        .iter()
                        .find(|c| c.name == field.as_str() && c.args.len() == args.len())
                        .map(|c| (false, c.returns))
                })
            };
            let Some(signature) = signature else {
                return false;
            };
            found.set(Some((signature, el.name.clone())));
            true
        };
        if !super::any_member(
            &root.body,
            &self.program.views,
            &mut std::collections::HashSet::new(),
            &|_| false,
            &matches,
            true,
        ) {
            return Ok(None);
        }
        let Some(((platform, returns), view)) = found.take() else {
            return Ok(None);
        };
        let native = if platform {
            if ok.is_some() || err.is_some() {
                return Ok(None);
            }
            "None".to_owned()
        } else {
            let success = self.command_arm(ok, returns, env)?;
            let failure = if let Some(arm) = err {
                self.command_failure(arm, env, &format!("{view}.{}", field.as_str()))?
            } else {
                "None".into()
            };
            format!("Some([{success},{failure}])")
        };
        let mut values = String::new();
        for arg in args {
            let value = self.expressions.compile_in(&arg.value, &env.values, None)?;
            let code = self.expressions.code(value);
            let error = (arg.value.span(), "unsupported platform command argument");
            if value.optional {
                return Err(error);
            }
            match value.kind {
                Kind::Str => {
                    let _ = write!(values, "PlatformProp::Str(({code}).to_string()),");
                }
                Kind::Int | Kind::Bool | Kind::Float => {
                    let _ = write!(values, "PlatformProp::{:?}({code}),", value.kind);
                }
                _ => return Err(error),
            }
        }
        if !self.model.platform_commands {
            self.model.platform_commands = true;
            self.model.fields.push((
                "platform_commands".into(),
                "Vec<PlatformCommand>".into(),
                "Vec::new()".into(),
            ));
        }
        Ok(Some(format!(
            "_rvars.platform_commands.push(PlatformCommand{{native:{native},anchor:{:?},name:{:?},args:vec![{values}]}});",
            receiver.as_str(),
            field.as_str()
        )))
    }
    fn command_failure(
        &mut self,
        arm: &'a crate::parser::ast::ResultArm,
        env: &Bindings<'a>,
        target: &str,
    ) -> Result<String, Failure> {
        let fields = ["kind", "message"]
            .into_iter()
            .map(|name| RecordFieldInfo {
                name: name.into(),
                kind: Kind::Str,
                optional: false,
            })
            .collect();
        let record = self.expressions.add_synthetic_record(fields);
        let mut local = env.child();
        local.writable.remove(&arm.binding);
        local.values.insert(
            &arm.binding,
            self.expressions.place(Kind::Record(record), "_reply"),
        );
        let missing = format!("\x60{target}()\x60: the element is not mounted");
        let mut body = format!(
            r#"
            let _text=|key:&str| match _with.reply.and_then(|p|p.field(key)) {{
                Some(PlatformProp::Str(s)) => Some(Str::Owned(s.to_string())),
                _ => None,
            }};
            let _kind=_text("kind").unwrap_or_default();
            let _message=_text("message").unwrap_or_else(|| if _kind=="not_mounted" {{ Str::Borrowed({missing:?}) }} else {{Str::default()}});
            let _reply=ByldRec{record}{{f0:_kind,f1:_message}};
        "#
        );
        let outer = std::mem::take(&mut self.flow);
        let result = self.handler(&arm.action, &local);
        self.flow = outer;
        body.push_str(&result?);
        Ok(format!("Some({})", self.run_by(&body, &local)))
    }

    fn command_arm(
        &mut self,
        arm: Option<&'a crate::parser::ast::ResultArm>,
        returns: Option<NativePropType>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let Some(arm) = arm else {
            return Ok("None".into());
        };
        let mut local = env.child();
        local.writable.remove(&arm.binding);
        local
            .values
            .insert(&arm.binding, self.expressions.place(Kind::None, "()"));
        let mut before = String::new();
        if let Some(ty) = returns {
            let (kind, variant, expr) = match ty {
                NativePropType::Int | NativePropType::Color => (Kind::Int, "Int", "*_value"),
                NativePropType::Float => (Kind::Float, "Float", "*_value"),
                NativePropType::Bool => (Kind::Bool, "Bool", "*_value"),
                NativePropType::Str => (Kind::Str, "Str", "Str::Owned(_value.to_string())"),
                _ => return Err((arm.span, "unsupported command reply type")),
            };
            let value = self.expressions.place(kind, "_reply");
            local.values.insert(&arm.binding, value);
            before = format!(
                "let Some(PlatformProp::{variant}(_value))=_with.reply else {{return None;}};let _reply={expr};"
            );
        }
        let outer = std::mem::take(&mut self.flow);
        let body = self.handler(&arm.action, &local);
        self.flow = outer;
        before.push_str(&body?);
        let id = self.run_by(&before, &local);
        Ok(format!("Some({id})"))
    }
    pub(super) fn platform_view(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let registered;
        let decl = if let Some(decl) = el.declaration.as_deref() {
            decl
        } else {
            let info = linked(el).ok_or((el.span, "missing platform view declaration"))?;
            registered = crate::resolve::NativeViewDecl {
                platform: false,
                name: info.name.into(),
                props: info
                    .props
                    .iter()
                    .map(|p| byard_core::render::registry::DeclaredProp {
                        name: p.name.into(),
                        ty: p.ty,
                        layout: p.layout,
                    })
                    .collect(),
                events: Vec::new(),
                commands: Vec::new(),
            };
            &registered
        };
        if !el.children.is_empty() || !el.content.is_empty() || el.action.is_some() {
            return Err((el.span, "expected a platform view leaf"));
        }
        let mut attrs: Vec<_> = el.attrs.iter().collect();
        let mut values = String::new();
        for property in &decl.props {
            let Some(i) = attrs.iter().position(|a| a.name.as_str() == property.name) else {
                continue;
            };
            let attr = attrs.remove(i);
            let expr = prop(attr)?;
            let code = if property.ty == NativePropType::Color {
                format!("PlatformProp::Int({})", self.packed(expr, None, env)?)
            } else {
                let v = self.expressions.compile_in(expr, &env.values, None)?;
                let code = self.expressions.code(v);
                if v.optional {
                    return Err((attr.span, "optional platform property"));
                }
                match (property.ty, v.kind) {
                    (NativePropType::Str, Kind::Str) => {
                        format!("PlatformProp::Str(({code}).to_string())")
                    }
                    (NativePropType::Int, Kind::Int) => format!("PlatformProp::Int({code})"),
                    (NativePropType::Float, Kind::Float | Kind::Int) => {
                        format!("PlatformProp::Float(({code}) as f64)")
                    }
                    (NativePropType::Floats, Kind::List(super::expr::ElemKind::FLOAT)) => {
                        format!("PlatformProp::Floats(({code}).to_vec())")
                    }
                    (NativePropType::Bool, Kind::Bool) => format!("PlatformProp::Bool({code})"),
                    _ => return Err((attr.span, "unsupported platform property type")),
                }
            };
            let _ = write!(values, "({:?},{code}),", property.name);
        }
        let mut events = String::new();
        if decl.platform {
            for event in &decl.events {
                let Some(index) = attrs.iter().position(|a| {
                    a.name.as_str() == event && matches!(a.kind, AttrKind::Event { .. })
                }) else {
                    continue;
                };
                let attr = attrs.remove(index);
                let AttrKind::Event { payload, action } = &attr.kind else {
                    continue;
                };
                let id = self.platform_handler(payload.as_ref(), action, env, None)?;
                let _ = write!(events, "({event:?}.into(),{id}),");
                self.model.platform_events = true;
            }
        }
        let parts = self.parts_of(el, &attrs, None, env)?;
        let id = parts.id.ok_or((el.span, "missing platform identity"))?;
        let props = self.props_in(&parts.rest, &parts.states, Role::Drawn, el, env)?;
        let name = &decl.name;
        let native = !decl.platform;
        let anchor = el.anchor_name.as_ref().map(Symbol::as_str);
        let node=props.sent(|p|format!("send(Node::Platform{{id:{id},native:{native},events:vec![{events}],name:{name:?},anchor:{anchor:?},values:vec![{values}],props:{p}}});"));
        let visit = &mut self.scopes[self.cur_scope].visit_body;
        visit.push_str(&parts.before);
        visit.push_str(&node);
        Ok(())
    }
}

// Event declarations give names only. Infer the fields a handler consumes from
// its typed assignments, conditions and call arguments. Check the wire data
// before running any of the handler's writes.
#[derive(Default)]
struct Payload<'a> {
    parts: Vec<(&'a str, Kind)>,
}
impl<'a> Payload<'a> {
    fn infer(
        &mut self,
        x: &Expressions<'a>,
        env: &Bindings<'a>,
        name: &Symbol,
        e: &'a Expr,
        expected: Option<Kind>,
    ) -> Result<(), Failure> {
        let known = |expr: &Expr| match expr {
            Expr::Ident(n, _) if n != name => env.values.get(n).map(|v| v.kind),
            Expr::StrLit(..) => Some(Kind::Str),
            Expr::FloatLit(..) => Some(Kind::Float),
            Expr::IntLit(..) => Some(Kind::Int),
            _ => None,
        };
        let field = match e {
            Expr::Ident(n, _) if n == name => Some(""),
            Expr::Member { base, field, .. } if matches!(base.as_ref(),Expr::Ident(n,_) if n==name) => {
                Some(field.as_str())
            }
            _ => None,
        };
        if let Some(key) = field {
            if let Some(kind) = expected.filter(|k| k.is_scalar()) {
                if let Some((_, old)) = self.parts.iter().find(|(f, _)| *f == key) {
                    if *old != kind {
                        return Err((e.span(), "conflicting platform event types"));
                    }
                } else {
                    self.parts.push((key, kind));
                }
            }
            return Ok(());
        }
        let mut walk = |expr, ty| self.infer(x, env, name, expr, ty);
        match e {
            Expr::Lambda { params, body, .. } if params.is_empty() => walk(body, expected)?,
            Expr::Block(items, _) => {
                for item in items {
                    walk(item, None)?;
                }
            }
            Expr::Assign { target, value, .. } => walk(value, known(target))?,
            Expr::If {
                cond, then, els, ..
            } => {
                walk(cond, Some(Kind::Bool))?;
                walk(then, None)?;
                if let Some(els) = els {
                    walk(els, None)?;
                }
            }
            Expr::Ternary {
                cond, then, els, ..
            } => {
                walk(cond, Some(Kind::Bool))?;
                walk(then, expected)?;
                walk(els, expected)?;
            }
            Expr::Call { callee, args, .. } => {
                for (i, arg) in args.iter().enumerate() {
                    walk(&arg.value, x.callback_argument(callee, &env.values, i))?;
                }
            }
            Expr::StrLit(parts, _) => {
                for part in parts {
                    if let StrPart::Interp(value, _) = part {
                        walk(value, Some(Kind::Str))?;
                    }
                }
            }
            Expr::Binary { lhs, rhs, op, .. } => {
                let numeric = matches!(op, BinOp::Mul | BinOp::Div | BinOp::Sub);
                let hint = |other: &Expr| {
                    if numeric {
                        Some(expected.filter(|k| k.is_numeric()).unwrap_or(Kind::Float))
                    } else {
                        known(other)
                    }
                };
                walk(lhs, hint(rhs))?;
                walk(rhs, hint(lhs))?;
            }
            _ => {}
        }
        Ok(())
    }
}
impl<'a> Lower<'a> {
    pub(super) fn platform_handler(
        &mut self,
        payload: Option<&'a Symbol>,
        action: &'a Expr,
        env: &Bindings<'a>,
        declared: Option<&[(&'a str, Kind)]>,
    ) -> Result<String, Failure> {
        let mut local = env.child();
        let mut body = String::new();
        if let Some(name) = payload {
            let mut shape = Payload::default();
            if let Some(parts) = declared {
                shape.parts.extend_from_slice(parts);
            } else {
                shape.infer(&self.expressions, env, name, action, None)?;
            }
            let mut fields = Vec::new();
            let mut init = String::new();
            let mut scalar = None;
            for (i, (key, ty)) in shape.parts.into_iter().enumerate() {
                let src = if key.is_empty() {
                    scalar = Some(ty);
                    "_with.reply".to_owned()
                } else {
                    fields.push(RecordFieldInfo {
                        name: key.into(),
                        kind: ty,
                        optional: false,
                    });
                    format!("_with.reply.and_then(|p|p.field({key:?}))")
                };
                let expr = match ty {
                    Kind::Int => "Some(PlatformProp::Int(n))=>*n",
                    Kind::Float => {
                        "Some(PlatformProp::Float(n))=>*n,Some(PlatformProp::Int(n))=>*n as f64"
                    }
                    Kind::Str => "Some(PlatformProp::Str(s))=>Str::Owned(s.to_string())",
                    Kind::Bool => "Some(PlatformProp::Bool(v))=>*v",
                    Kind::List(super::expr::ElemKind::FLOAT) => {
                        "Some(PlatformProp::Floats(v))=>std::borrow::Cow::Owned(v.to_vec())"
                    }
                    _ => return Err((action.span(), "unsupported platform payload")),
                };
                let _ = write!(body, "let _part{i}=match {src}{{{expr},_=>return None}};");
                let _ = write!(init, "f{i}:_part{i},");
            }
            let kind = match scalar {
                Some(k) if fields.is_empty() => {
                    body.push_str("let _payload=_part0;");
                    k
                }
                None if !fields.is_empty() => {
                    let id = self.expressions.add_synthetic_record(fields);
                    let _ = write!(body, "let _payload=ByldRec{id}{{{init}}};");
                    Kind::Record(id)
                }
                _ => return Err((action.span(), "cannot infer platform event payload")),
            };
            local.writable.remove(name);
            local
                .values
                .insert(name, self.expressions.place(kind, "_payload"));
        }
        body.push_str(&self.handler(action, &local)?);
        Ok(self.run_by(&body, &local))
    }
}
