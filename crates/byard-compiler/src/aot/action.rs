//! Compile event bodies in statement order. All writes target resolved slots.
use super::{Bindings, Failure, Kind, Lower, Value};
use crate::parser::ast::{AssignOp, Expr, PostfixOp};
use std::fmt::Write as _;

impl Lower<'_> {
    pub(super) fn action(
        &mut self,
        expr: &Expr,
        env: &Bindings<'_>,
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
                        let value = self.expressions.compile(value, &local.values)?;
                        let name_code = format!("_local_{}_{}", depth, code.len());
                        let _ = writeln!(code, "let {name_code} = {};", value.owned());
                        local.writable.remove(name);
                        local
                            .values
                            .insert(name.clone(), Value::place(value.kind, name_code));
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
                let test = self.expressions.compile(cond, &env.values)?;
                if test.kind != Kind::Bool {
                    return Err(error);
                }
                let yes = self.action(then, env, depth + 1)?;
                let no = els
                    .as_deref()
                    .map(|e| self.action(e, env, depth + 1))
                    .transpose()?
                    .unwrap_or_default();
                Ok(format!("if {} {{ {yes} }} else {{ {no} }}\n", test.code))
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
                let Expr::Ident(name, _) = &**target else {
                    return Err(error);
                };
                if let Some(id) = env.lists.get(name)
                    && *op == AssignOp::Assign
                {
                    let Expr::Call { callee, args, .. } = &**value else {
                        return Err(error);
                    };
                    let Expr::Member { base, field, .. } = &**callee else {
                        return Err(error);
                    };
                    let [arg] = args.as_slice() else {
                        return Err(error);
                    };
                    if !matches!(&**base,Expr::Ident(receiver,_) if receiver==name)
                        || arg.bind
                        || arg.name.is_some()
                    {
                        return Err(error);
                    }
                    let item = self.expressions.compile(&arg.value, &env.values)?;
                    let code = item.owned();
                    return match (field.as_str(), item.kind) {
                        ("push", Kind::Str) => Ok(format!(
                            "{{ let item = {code}; self.list_{id}.to_mut().push(item); update.changed=true; }}\n"
                        )),
                        ("removeAt", Kind::Int) => Ok(format!(
                            "if let Ok(i) = usize::try_from({code}) && i < self.list_{id}.len() {{ self.list_{id}.to_mut().remove(i); update.changed=true; }}\n"
                        )),
                        _ => Err(error),
                    };
                }
                let rhs = self.expressions.compile(value, &env.values)?;
                self.assign(env, target, *op, &rhs, expr)
            }
            Expr::Postfix { target, op, .. } => {
                let op = if *op == PostfixOp::Inc {
                    AssignOp::Add
                } else {
                    AssignOp::Sub
                };
                self.assign(env, target, op, &Value::new(Kind::Int, "1i64"), expr)
            }
            _ => Err(error),
        }
    }

    fn assign(
        &self,
        env: &Bindings<'_>,
        target: &Expr,
        op: AssignOp,
        rhs: &Value,
        expr: &Expr,
    ) -> Result<String, Failure> {
        let span = expr.span();
        let error = (span, "expected a writable state slot of the same type");
        let Expr::Ident(name, _) = target else {
            return Err(error);
        };
        let slot = env.values.get(name).ok_or(error)?;
        if !env.writable.contains(name) || slot.kind != rhs.kind {
            return Err(error);
        }
        let place = &slot.code;
        if slot.kind == Kind::Str {
            if op != AssignOp::Assign {
                return Err(error);
            }
            // Compare before the move so an unchanged text keeps its storage.
            return Ok(format!(
                "{{ let next={}; if {place}!=next {{ update.changed=true; {place}=next; }} }}\n",
                rhs.owned()
            ));
        }
        let value = &rhs.code;
        let next = if op == AssignOp::Assign {
            format!("let next={value};")
        } else {
            if slot.kind != Kind::Int {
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
