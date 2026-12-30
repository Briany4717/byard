//! Platform leaves retain their instance key across reactive visits.
use super::{
    Bindings, Failure, Lower,
    expr::Kind,
    layout::{Role, prop},
};
use crate::parser::ast::{ElementNode, Expr, Member};
use byard_core::render::NativePropType;
use std::fmt::Write as _;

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
        if !self.model.has_platform_targets {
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
            let Some(d) = el.declaration.as_ref() else {
                return false;
            };
            let Some(command) = d
                .commands
                .iter()
                .find(|c| c.name == field.as_str() && c.args.len() == args.len())
            else {
                return false;
            };
            found.set(Some((d.platform, command.returns)));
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
        let Some((platform, returns)) = found.get() else {
            return Ok(None);
        };
        let native = if platform {
            if ok.is_some() || err.is_some() {
                return Ok(None);
            }
            "None".to_owned()
        } else {
            let success = self.command_arm(ok, returns, env)?;
            let failure = self.command_arm(err, None, env)?;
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
        let decl = el
            .declaration
            .as_deref()
            .ok_or((el.span, "missing platform view declaration"))?;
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
        let parts = self.parts_of(el, &attrs, None, env)?;
        let id = parts.id.ok_or((el.span, "missing platform identity"))?;
        let props = self.props_in(&parts.rest, &parts.states, Role::Drawn, el, env)?;
        let name = &decl.name;
        let native = !decl.platform;
        let anchor = el.anchor_name.as_ref().map(|a| a.as_str());
        let node=props.sent(|p|format!("send(Node::Platform{{id:{id},native:{native},name:{name:?},anchor:{anchor:?},values:vec![{values}],props:{p}}});"));
        let visit = &mut self.scopes[self.cur_scope].visit_body;
        visit.push_str(&parts.before);
        visit.push_str(&node);
        Ok(())
    }
}
