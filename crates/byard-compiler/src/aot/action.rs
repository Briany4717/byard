//! Compile event bodies in statement order. All writes target resolved slots.
use super::{Bindings, Failure, Kind, Lower, Value};
use crate::parser::ast::{AssignOp, Expr, PostfixOp};
use std::borrow::Cow;
use std::fmt::Write as _;

enum Place {
    Slot(Value),
    Field(String),
}

impl<'a> Lower<'a> {
    pub(super) fn action(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
        depth: usize,
    ) -> Result<String, Failure> {
        let error = (
            expr.span(),
            "expected an assignment or a supported native action",
        );
        if depth >= 64 || self.model.sites.len() > 65536 {
            return Err((expr.span(), "recursive or excessively nested action"));
        }
        self.model.sites.push(("action", expr.span()));
        match expr {
            Expr::Lambda { params, body, .. } if params.is_empty() => {
                self.action(body, env, depth + 1)
            }
            Expr::Block(body, _) => {
                let mut code = String::from("{\n");
                let mut local = env.clone();
                for stmt in body {
                    if let Expr::Let { name, value, .. } = stmt {
                        let value = self.expressions.compile_in(value, &local.values, None)?;
                        let name_code = format!("_local_{}_{}", depth, code.len());
                        let _ =
                            writeln!(code, "let {name_code} = {};", self.expressions.owned(value));
                        local.writable.remove(name);
                        let local_val = if value.optional {
                            self.expressions.place_opt(value.kind, name_code)
                        } else {
                            self.expressions.place(value.kind, name_code)
                        };
                        local.values.insert(Cow::Borrowed(name), local_val);
                    } else {
                        code.push_str(&self.action(stmt, &local, depth + 1)?);
                    }
                }
                code.push_str("}\n");
                Ok(code)
            }
            Expr::If {
                cond, then, els, ..
            } => {
                let test = self.expressions.compile_in(cond, &env.values, None)?;
                if test.kind != Kind::Bool {
                    return Err(error);
                }
                let yes = self.action(then, env, depth + 1)?;
                let no = els
                    .as_deref()
                    .map(|e| self.action(e, env, depth + 1))
                    .transpose()?
                    .unwrap_or_default();
                let test_code = self.expressions.code(test);
                if test.optional {
                    Ok(format!(
                        "if matches!({test_code}, Some(true)) {{ {yes} }} else {{ {no} }}\n"
                    ))
                } else {
                    Ok(format!("if {test_code} {{ {yes} }} else {{ {no} }}\n"))
                }
            }
            Expr::Call { callee, args, .. } if args.is_empty() => {
                let Expr::Ident(name, _) = &**callee else {
                    return Err(error);
                };
                self.action(env.callbacks.get(name).ok_or(error)?, env, depth + 1)
            }
            Expr::Assign {
                target, op, value, ..
            } => {
                if let Expr::Ident(name, _) = &**target
                    && let Some(&slot) = env.values.get(name)
                    && let Kind::List(elem) = slot.kind
                    && env.writable.contains(name)
                    && *op == AssignOp::Assign
                    && let Expr::Call { callee, args, .. } = &**value
                    && let Expr::Member { base, field, .. } = &**callee
                    && matches!(&**base, Expr::Ident(receiver, _) if receiver == name)
                    && matches!(
                        field.as_str(),
                        "push" | "removeAt" | "insertAt" | "updateAt"
                    )
                {
                    let elem_kind = elem.to_kind();
                    if args.iter().any(|a| a.bind || a.name.is_some()) {
                        return Err(error);
                    }
                    return match (field.as_str(), args.as_slice()) {
                        ("push", [arg]) => {
                            let item = self.expressions.compile_in(
                                &arg.value,
                                &env.values,
                                Some(elem_kind),
                            )?;
                            if item.kind != elem_kind || item.optional {
                                return Err(error);
                            }
                            let mut out = String::from("{ let _item = ");
                            out.push_str(&self.expressions.owned(item));
                            let place = self.expressions.code(slot);
                            let _ = writeln!(
                                out,
                                "; {place}.to_mut().push(_item); update.changed=true; }}"
                            );
                            Ok(out)
                        }
                        ("removeAt", [arg]) => {
                            let idx = self.expressions.compile_in(
                                &arg.value,
                                &env.values,
                                Some(Kind::Int),
                            )?;
                            if idx.kind != Kind::Int || idx.optional {
                                return Err(error);
                            }
                            let place = self.expressions.code(slot);
                            let code = self.expressions.code(idx);
                            Ok(format!(
                                "if let Ok(_i) = usize::try_from({code}) && _i < {place}.len() {{ {place}.to_mut().remove(_i); update.changed=true; }}\n"
                            ))
                        }
                        ("insertAt", [idx_arg, item_arg]) => {
                            let idx = self.expressions.compile_in(
                                &idx_arg.value,
                                &env.values,
                                Some(Kind::Int),
                            )?;
                            if idx.kind != Kind::Int || idx.optional {
                                return Err(error);
                            }
                            let item = self.expressions.compile_in(
                                &item_arg.value,
                                &env.values,
                                Some(elem_kind),
                            )?;
                            if item.kind != elem_kind || item.optional {
                                return Err(error);
                            }
                            let mut out =
                                format!("{{ let _i = {}; let _item = ", self.expressions.code(idx));
                            out.push_str(&self.expressions.owned(item));
                            let place = self.expressions.code(slot);
                            let _ = writeln!(
                                out,
                                "; if let Ok(_i) = usize::try_from(_i) && _i <= {place}.len() {{ {place}.to_mut().insert(_i, _item); update.changed=true; }} }}"
                            );
                            Ok(out)
                        }
                        ("updateAt", [idx_arg, item_arg]) => {
                            let idx = self.expressions.compile_in(
                                &idx_arg.value,
                                &env.values,
                                Some(Kind::Int),
                            )?;
                            if idx.kind != Kind::Int || idx.optional {
                                return Err(error);
                            }
                            let item = self.expressions.compile_in(
                                &item_arg.value,
                                &env.values,
                                Some(elem_kind),
                            )?;
                            if item.kind != elem_kind || item.optional {
                                return Err(error);
                            }
                            let mut out =
                                format!("{{ let _i = {}; let _item = ", self.expressions.code(idx));
                            out.push_str(&self.expressions.owned(item));
                            let place = self.expressions.code(slot);
                            let _ = writeln!(
                                out,
                                "; if let Ok(_i) = usize::try_from(_i) && _i < {place}.len() && {place}[_i] != _item {{ update.changed=true; {place}.to_mut()[_i]=_item; }} }}"
                            );
                            Ok(out)
                        }
                        _ => Err(error),
                    };
                }
                let Some((root, index_expr, fields)) = write_target(target) else {
                    return Err(error);
                };
                if let Some(index_expr) = index_expr {
                    return self.assign_list_item(env, root, index_expr, &fields, *op, value, expr);
                }
                let (place, slot_kind) = self.resolve_place(env, root, &fields, expr.span())?;
                let expected = if *op == AssignOp::Assign {
                    Some(slot_kind)
                } else {
                    Some(Kind::Int)
                };
                let rhs = self.expressions.compile_in(value, &env.values, expected)?;
                self.assign_place(&place, slot_kind, *op, rhs, expr)
            }
            Expr::Postfix { target, op, .. } => {
                let op = if *op == PostfixOp::Inc {
                    AssignOp::Add
                } else {
                    AssignOp::Sub
                };
                let Some((root, index_expr, fields)) = write_target(target) else {
                    return Err(error);
                };
                let one = Expr::IntLit(1, expr.span());
                if let Some(index_expr) = index_expr {
                    return self.assign_list_item(env, root, index_expr, &fields, op, &one, expr);
                }
                let (place, slot_kind) = self.resolve_place(env, root, &fields, expr.span())?;
                let one_val = self.expressions.value(Kind::Int, "1i64");
                self.assign_place(&place, slot_kind, op, one_val, expr)
            }
            _ => Err(error),
        }
    }

    fn resolve_place(
        &self,
        env: &Bindings<'_>,
        root: &crate::symbol::Symbol,
        fields: &[&str],
        span: crate::Span,
    ) -> Result<(Place, Kind), Failure> {
        let error = (span, "expected a writable state slot of the same type");
        let &slot = env.values.get(root).ok_or(error)?;
        if !env.writable.contains(root) {
            return Err(error);
        }
        let mut cur = slot.kind;
        if fields.is_empty() {
            return Ok((Place::Slot(slot), cur));
        }
        let slot_code = self.expressions.code(slot);
        let mut place = String::with_capacity(slot_code.len() + fields.len() * 6);
        for _ in 0..fields.len() {
            place.push('(');
        }
        place.push_str(slot_code);
        for segment in fields {
            let Kind::Record(rec_id) = cur else {
                return Err(error);
            };
            let (idx, next) = self
                .expressions
                .record_field(rec_id, segment)
                .ok_or((span, "unknown record field"))?;
            let _ = write!(place, ").f{idx}");
            cur = next;
        }
        Ok((Place::Field(place), cur))
    }

    #[allow(clippy::too_many_arguments)]
    fn assign_list_item(
        &mut self,
        env: &Bindings<'_>,
        root: &crate::symbol::Symbol,
        index_expr: &Expr,
        fields: &[&str],
        op: AssignOp,
        value: &Expr,
        expr: &Expr,
    ) -> Result<String, Failure> {
        let span = expr.span();
        let error = (span, "expected a writable list element of the same type");
        let &slot = env.values.get(root).ok_or(error)?;
        if !env.writable.contains(root) {
            return Err(error);
        }
        let Kind::List(elem) = slot.kind else {
            return Err(error);
        };
        let index = self
            .expressions
            .compile_in(index_expr, &env.values, Some(Kind::Int))?;
        if index.kind != Kind::Int || index.optional {
            return Err((index_expr.span(), "expected an integer list index"));
        }
        let mut cur = elem.to_kind();
        let mut suffix = String::new();
        for segment in fields {
            let Kind::Record(rec_id) = cur else {
                return Err(error);
            };
            let (idx, next) = self
                .expressions
                .record_field(rec_id, segment)
                .ok_or((span, "unknown record field"))?;
            let _ = write!(suffix, ".f{idx}");
            cur = next;
        }
        let expected = if op == AssignOp::Assign {
            Some(cur)
        } else {
            Some(Kind::Int)
        };
        let rhs = self.expressions.compile_in(value, &env.values, expected)?;
        if rhs.optional {
            return Err((
                value.span(),
                "optional value cannot be stored in a non-optional list element",
            ));
        }
        if matches!(cur, Kind::Str | Kind::Record(_) | Kind::List(_)) {
            if op != AssignOp::Assign || cur != rhs.kind {
                return Err(error);
            }
            let mut out = format!(
                "if let Ok(_idx) = usize::try_from({}) && _idx < {}.len() {{ let next=",
                self.expressions.code(index),
                self.expressions.code(slot)
            );
            out.push_str(&self.expressions.owned(rhs));
            let list_place = self.expressions.code(slot);
            let _ = writeln!(
                out,
                "; if {list_place}[_idx]{suffix}!=next {{ update.changed=true; {list_place}.to_mut()[_idx]{suffix}=next; }} }}"
            );
            return Ok(out);
        }
        let list_place = self.expressions.code(slot);
        let idx_code = self.expressions.code(index);
        let target_read = format!("{list_place}[_idx]{suffix}");
        let body = if op == AssignOp::Assign {
            if cur != rhs.kind {
                return Err(error);
            }
            format!(
                "let old={target_read}; let next={}; if old!=next {{ update.changed=true; {list_place}.to_mut()[_idx]{suffix}=next; }}",
                self.expressions.code(rhs)
            )
        } else {
            if cur != Kind::Int || rhs.kind != Kind::Int {
                return Err(error);
            }
            let operation = if op == AssignOp::Add { "add" } else { "sub" };
            let saturate = if self.program.views[0].editions.at(span).saturates() {
                format!("let next=if fault {{old.saturating_{operation}(rhs)}} else {{next}};")
            } else {
                String::new()
            };
            format!(
                "let old={target_read}; let rhs={}; let (next,fault)=old.overflowing_{operation}(rhs); {saturate} if fault && update.overflow.is_none() {{ update.overflow=Some({}..{}); }} if old!=next {{ update.changed=true; {list_place}.to_mut()[_idx]{suffix}=next; }}",
                self.expressions.code(rhs),
                span.start,
                span.end
            )
        };
        Ok(format!(
            "if let Ok(_idx) = usize::try_from({idx_code}) && _idx < {list_place}.len() {{ {body} }}\n"
        ))
    }

    fn assign_place(
        &mut self,
        place: &Place,
        slot_kind: Kind,
        op: AssignOp,
        rhs: Value,
        expr: &Expr,
    ) -> Result<String, Failure> {
        let span = expr.span();
        let error = (span, "expected a writable state slot of the same type");
        if slot_kind != rhs.kind || rhs.optional {
            return Err(error);
        }
        if matches!(slot_kind, Kind::Str | Kind::Record(_) | Kind::List(_)) {
            if op != AssignOp::Assign {
                return Err(error);
            }
            let mut out = String::from("{ let next=");
            out.push_str(&self.expressions.owned(rhs));
            let place = match place {
                Place::Slot(val) => self.expressions.code(*val),
                Place::Field(text) => text.as_str(),
            };
            // Compare before the move so an unchanged value keeps its storage.
            let _ = writeln!(
                out,
                "; if {place}!=next {{ update.changed=true; {place}=next; }} }}"
            );
            return Ok(out);
        }
        let place = match place {
            Place::Slot(val) => self.expressions.code(*val),
            Place::Field(text) => text.as_str(),
        };
        let value = self.expressions.code(rhs);
        let next = if op == AssignOp::Assign {
            format!("let next={value};")
        } else {
            if slot_kind != Kind::Int {
                return Err(error);
            }
            let operation = if op == AssignOp::Add { "add" } else { "sub" };
            let saturate = if self.program.views[0].editions.at(span).saturates() {
                format!("let next=if fault {{old.saturating_{operation}(rhs)}} else {{next}};")
            } else {
                String::new()
            };
            format!(
                "let rhs={value}; let (next,fault)=old.overflowing_{operation}(rhs); {saturate}
            if fault && update.overflow.is_none() {{ update.overflow=Some({}..{}); }}",
                span.start, span.end
            )
        };
        Ok(format!(
            "{{ let old={place}; {next} update.changed |= old!=next; {place}=next; }}\n"
        ))
    }
}

fn write_target(mut expr: &Expr) -> Option<(&crate::symbol::Symbol, Option<&Expr>, Vec<&str>)> {
    let mut fields = Vec::new();
    while let Expr::Member { base, field, .. } = expr {
        fields.push(field.as_str());
        expr = base;
    }
    fields.reverse();
    let index = match expr {
        Expr::Index { base, index, .. } => {
            expr = base;
            Some(&**index)
        }
        _ => None,
    };
    let Expr::Ident(root, _) = expr else {
        return None;
    };
    Some((root, index, fields))
}
