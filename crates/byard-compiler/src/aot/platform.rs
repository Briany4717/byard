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
        let Expr::Call { callee, args, .. } = expr else {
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
        let matches = |member: &Member| {
            let Member::Element(el) = member else {
                return false;
            };
            el.anchor_name.as_ref() == Some(receiver)
                && el.declaration.as_ref().is_some_and(|d| {
                    d.platform
                        && d.commands
                            .iter()
                            .any(|c| c.name == field.as_str() && c.args.len() == args.len())
                })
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
            "_rvars.platform_commands.push(PlatformCommand{{anchor:{:?},name:{:?},args:vec![{values}]}});",
            receiver.as_str(),
            field.as_str()
        )))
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
