//! `[a, b, c][i]`: one of a few values written out, taken without making the
//! list, and surely one of them when `i` is known to stay among them.

use std::fmt::Write as _;

use super::{Expressions, Kind, Scope, ValType, Value};
use crate::aot::Failure;
use crate::parser::ast::{BinOp, Expr, UnOp};

/// The least and the greatest an integer can be.
pub(in crate::aot) type Bounds = (i64, i64);

impl Expressions<'_> {
    /// Keeps what is known of the integer `expr`, now that `names` stand for it.
    pub(in crate::aot) fn keep_bounds(&mut self, expr: &Expr, scope: &Scope<'_>, names: &[Value]) {
        if let Some(bounds) = self.bounds(expr, scope) {
            for name in names {
                self.bounds.insert(name.code, bounds);
            }
        }
    }

    /// A fixed integer parameter, never a state slot or an optional value.
    pub(in crate::aot) fn fixed_int(&self, value: Value) -> Option<i64> {
        if value.kind != Kind::Int || value.optional || value.place {
            return None;
        }
        let &(low, high) = self.bounds.get(&value.code)?;
        (low == high).then_some(low)
    }

    /// Fold simple guards without discarding evaluation of arbitrary expressions.
    pub(in crate::aot) fn fixed_guard(&self, expr: &Expr, scope: &Scope<'_>) -> Option<bool> {
        let Expr::Binary { op, lhs, rhs, .. } = expr else {
            return None;
        };
        let operand = |expr: &Expr| match expr {
            Expr::IntLit(n, _) => Some(*n),
            Expr::Ident(name, _) => self.fixed_int(*scope.get(name)?),
            _ => None,
        };
        let (a, b) = (operand(lhs)?, operand(rhs)?);
        Some(match op {
            BinOp::Gt => a > b,
            BinOp::Ge => a >= b,
            BinOp::Lt => a < b,
            BinOp::Le => a <= b,
            BinOp::Eq => a == b,
            BinOp::Ne => a != b,
            _ => return None,
        })
    }

    /// The bounds of `expr`, if it is an integer that has any besides those of
    /// every integer. Arithmetic that may overflow has none.
    fn bounds(&self, expr: &Expr, scope: &Scope<'_>) -> Option<Bounds> {
        match expr {
            Expr::IntLit(n, _) => Some((*n, *n)),
            Expr::Ident(name, _) => {
                let value = scope.get(name)?;
                self.bounds.get(&value.code).copied()
            }
            Expr::Unary {
                op: UnOp::Neg, rhs, ..
            } => {
                let (lo, hi) = self.bounds(rhs, scope)?;
                Some((hi.checked_neg()?, lo.checked_neg()?))
            }
            Expr::Ternary { then, els, .. } => {
                let (a, b) = (self.bounds(then, scope)?, self.bounds(els, scope)?);
                Some((a.0.min(b.0), a.1.max(b.1)))
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let (a, b) = (self.bounds(lhs, scope), self.bounds(rhs, scope)?);
                match op {
                    BinOp::Add => {
                        let a = a?;
                        Some((a.0.checked_add(b.0)?, a.1.checked_add(b.1)?))
                    }
                    BinOp::Sub => {
                        let a = a?;
                        Some((a.0.checked_sub(b.1)?, a.1.checked_sub(b.0)?))
                    }
                    // What is left has the sign of what was divided.
                    BinOp::Rem if b.0 > 0 => {
                        let most = b.1 - 1;
                        let positive = a.is_some_and(|a| a.0 >= 0);
                        Some((if positive { 0 } else { -most }, most))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// `None` when the values are not all there and of one kind, which the list
    /// they make then deals with.
    pub(super) fn compile_pick(
        &mut self,
        items: &[Expr],
        index: &Expr,
        scope: &Scope<'_>,
    ) -> Result<Option<Value>, Failure> {
        let mut values = Vec::with_capacity(items.len());
        for item in items {
            values.push(self.compile_token(item, scope, None)?);
        }
        let Some((&last, others)) = values.split_last() else {
            return Ok(None);
        };
        let kind = last.kind;
        if matches!(
            kind,
            Kind::None
                | Kind::Theme
                | Kind::Window
                | Kind::Details(_)
                | Kind::Map(_)
                | Kind::Set(_)
        ) || values.iter().any(|v| v.kind != kind || v.optional)
        {
            return Ok(None);
        }
        let at = self.compile_in(index, scope, Some(ValType::plain(Kind::Int)))?;
        if at.kind != Kind::Int || at.optional {
            return Err((index.span(), "expected an integer list index"));
        }
        let within = |n: i64| usize::try_from(n).ok().filter(|n| *n < values.len());
        let bounds = self.bounds(index, scope);
        let bounds = bounds.and_then(|(lo, hi)| Some((within(lo)?, within(hi)?)));
        if let Some((lo, hi)) = bounds
            && lo == hi
        {
            return Ok(Some(values[lo]));
        }
        let mut text = format!("(match {} {{ ", self.code(at));
        for (i, &value) in others.iter().enumerate() {
            let value = self.owned(value);
            let _ = match bounds {
                Some(_) => write!(text, "{i} => {value}, "),
                None => write!(text, "{i} => Some({value}), "),
            };
        }
        let value = self.owned(last);
        let _ = match bounds {
            Some(_) => write!(text, "_ => {value} }})"),
            None => write!(text, "{} => Some({value}), _ => None }})", others.len()),
        };
        let decimal = values.iter().all(|v| v.decimal);
        let picked = if bounds.is_some() {
            self.value(kind, text)
        } else {
            self.value_opt(kind, text)
        };
        Ok(Some(picked.with_decimal(decimal)))
    }
}
