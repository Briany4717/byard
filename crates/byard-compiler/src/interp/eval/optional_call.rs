//! `x?.method(args)`: a method called through optional chaining (RFC-0065).
//!
//! It means what it reads as: nothing when `x` is nothing, and `x.method(args)`
//! otherwise. The base is run once. When it is nothing neither the method nor
//! its arguments run, so `x?.slice(0, 1 / zero)` faults nothing for a `none`
//! `x`. When it holds a value, the call takes exactly the path a plain
//! `x.method(args)` takes (text, list, map and set methods), with the base
//! read from the stack slot the value was put in, so the two forms cannot
//! drift apart.
//!
//! A controller handle and an element's `as` name are never nothing, so `?.`
//! on one is [`CompileError::NeverNone`] rather than a call that quietly
//! behaves like the plain one.

use crate::diagnostics::{CompileError, Span};
use crate::interp::env::Value;
use crate::parser::ast::{Arg, Expr};
use crate::symbol::Symbol;

use super::{Interpreter, LAMBDA_ARGS, Lowered};

impl Interpreter {
    /// Lowers `base?.field(args)`. `span` is the callee's, from `base` to the
    /// end of `field`.
    pub(super) fn lower_optional_method(
        &mut self,
        base: &Expr,
        field: &Symbol,
        span: Span,
        args: &[Arg],
        payload_name: Option<&Symbol>,
    ) -> Lowered {
        if let Some(kind) = self.never_none(base, payload_name) {
            if let Expr::Ident(name, _) = base {
                self.errors.push(CompileError::NeverNone {
                    span,
                    name: name.as_str().to_string(),
                    kind: kind.to_string(),
                    method: field.as_str().to_string(),
                });
            }
            return Box::new(|_| Value::Unit);
        }
        // Nothing is expected of the base, so a read of nothing there is no
        // fault, as for `base?.field`.
        let mut held = self.probing(|s| s.lower_expr(base, payload_name));
        // The value is put on the stack under a name no program can write,
        // and the call is lowered against that name, as a lambda's body is
        // against its parameter.
        let slot = Symbol::intern(&format!("$held{}.{}", span.start, span.end));
        let receiver = Expr::Ident(slot.clone(), base.span());
        let callee = Expr::Member {
            base: Box::new(receiver),
            field: field.clone(),
            span,
        };
        self.lambda_params.push(slot.clone());
        let mut call = self.lower_call(&callee, args, payload_name);
        self.lambda_params.pop();
        Box::new(move |ctx| match held(ctx) {
            Value::Unit => Value::Unit,
            value => {
                let depth = LAMBDA_ARGS.with(|stack| {
                    let mut stack = stack.borrow_mut();
                    let depth = stack.len();
                    stack.push((slot.clone(), value));
                    depth
                });
                let out = call(ctx);
                LAMBDA_ARGS.with(|stack| stack.borrow_mut().truncate(depth));
                out
            }
        })
    }

    /// What `base` is when it can never be nothing and `?.` on it is a
    /// mistake: a controller handle, or an element's `as` name. `None` for
    /// anything a value may be.
    pub(super) fn never_none(
        &self,
        base: &Expr,
        payload_name: Option<&Symbol>,
    ) -> Option<&'static str> {
        let Expr::Ident(name, _) = base else {
            return None;
        };
        if payload_name == Some(name) || self.is_local_param(name) {
            return None;
        }
        match self.env.lookup(name) {
            Some(Value::Controller(_)) => Some("a controller"),
            Some(_) => None,
            None => {
                let anchor = Symbol::intern(&format!("@{}", name.as_str()));
                self.env
                    .lookup(&anchor)
                    .is_some()
                    .then_some("an element's name")
            }
        }
    }
}
