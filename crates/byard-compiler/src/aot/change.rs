//! `on change(a, b) => …`: run when what it watches differs from what it was
//! when the view last settled.

use super::{Bindings, EffectKind, EffectMeta, Failure, Kind, Lower, VarSlot};
use crate::Span;
use crate::parser::ast::Expr;
use std::fmt::Write as _;

/// What is kept of each `on change` that is mounted.
pub(super) const MOUNTED: &str = r"
#[derive(Clone, Copy)]
struct ByldChange {
    effect: usize,
    token: usize,
    /// It has watched nothing yet, so whatever it finds is where it starts.
    fresh: bool,
}
";

impl<'a> Lower<'a> {
    pub(super) fn lower_change(
        &mut self,
        watched: &'a [Expr],
        action: &'a Expr,
        span: Span,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        self.expressions.mark_traits();
        let cur = self.cur_scope;
        let (mut ty, mut now) = (String::new(), String::new());
        let mut same = String::new();
        for (i, watched) in watched.iter().enumerate() {
            let value = self.expressions.compile_in(watched, &env.values, None)?;
            if matches!(
                value.kind,
                Kind::None
                    | Kind::Theme
                    | Kind::Window
                    | Kind::Details(_)
                    | Kind::Map(_)
                    | Kind::Set(_)
            ) {
                return Err((watched.span(), "expected a value to watch"));
            }
            let code = self.expressions.code(value);
            let _ = write!(same, "ByldBits::byld_bits(&({code}), &_was.{i}) && ");
            let part = self.expressions.rust_value_type(value.kind, value.optional);
            let _ = write!(ty, "{part}, ");
            let owned = self.expressions.owned(value);
            let _ = write!(now, "{owned}, ");
        }
        let ty = format!("Option<({ty})>");
        let place = if cur == 0 {
            let id = self.model.fields.len();
            let field = format!("f{id}");
            self.model.fields.push((field, ty, "None".to_owned()));
            format!("_rvars.f{id}")
        } else {
            let slot = self.scopes[cur].vars.len();
            self.scopes[cur].vars.push(VarSlot {
                field: format!("v{slot}"),
                rust_ty: ty,
                local: "None".to_owned(),
            });
            format!("_v{cur}.v{slot}")
        };
        let run = self.handler(action, env)?;
        let body = format!(
            "if {place}.as_ref().is_some_and(|_was| {same}true) {{ return Some(()); }}\n\
             let _now = ({now});\n{place} = Some(_now);\n\
             if _fresh {{ return Some(()); }}\n_fired = true;\n{run}"
        );
        let (_, action_code) = self.build_action_code(&body, env);
        let effect = self.model.effects.len();
        self.model.sites.push(("effect", span));
        self.model.effects.push(EffectMeta {
            kind: EffectKind::Change,
            action_code,
            dur_setup: String::new(),
            set_timer_code: String::new(),
        });
        self.scopes[cur].effects.push(effect);
        Ok(())
    }

    /// The effects that watch, as a pattern of their ids. `None` when none do.
    pub(super) fn changes(&self) -> Option<String> {
        let mut pattern = String::new();
        for (id, effect) in self.model.effects.iter().enumerate() {
            if matches!(effect.kind, EffectKind::Change) {
                if !pattern.is_empty() {
                    pattern.push_str(" | ");
                }
                let _ = write!(pattern, "{id}");
            }
        }
        (!pattern.is_empty()).then_some(pattern)
    }
}
