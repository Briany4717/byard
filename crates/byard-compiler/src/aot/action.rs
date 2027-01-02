//! Compile event bodies in statement order. All writes target resolved slots.
use super::expr::ValType;
use super::flow::Flow;
use super::{Bindings, Failure, Kind, Lower, Value};
use crate::parser::ast::{AssignOp, Expr, PostfixOp};
use std::fmt::Write as _;

pub(super) enum Place {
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
        // An if-let and its enclosing block have the same span. Reserve
        // the decode before descending into the conditional and its body.
        let prefix = self.begins.take_if(|(at, _)| *at == expr.span());
        let was_in_action = self.expressions.set_in_action(true);
        let result = self
            .assign_called(expr, env, depth)
            .unwrap_or_else(|| self.written(expr, env, depth));
        self.expressions.set_in_action(was_in_action);
        let mut code = result?;
        if let Some((_, first)) = prefix {
            code.insert_str(0, &first);
        }
        // A `return` stops the whole action, from whatever callback it is in.
        if depth == 0 && code.contains(STOP) {
            Ok(format!("'byld_act: {{\n{code}}}\n"))
        } else {
            Ok(code)
        }
    }

    fn written(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
        depth: usize,
    ) -> Result<String, Failure> {
        let code = self.action_inner(expr, env, depth)?;
        if let Expr::Assign { target, .. } | Expr::Postfix { target, .. } = expr {
            let target = write_target(target);
            let slot = target.as_ref().and_then(|(root, ..)| env.values.get(root));
            if let Some((_, None, fields)) = target
                && let Some(Value {
                    kind: Kind::Record(record),
                    code: slot,
                    ..
                }) = slot
                && let Some(name) = fields.first()
                && let Some((field, _)) = self.expressions.record_field(*record, name)
            {
                let out = self.write_statement(code, None, env, expr.span())?;
                self.flow.write_field(*slot, field);
                return Ok(out);
            }
            return self.write_statement(code, slot, env, expr.span());
        }
        Ok(code)
    }

    /// Statements in order, among the names of `local`, where the `let`s of
    /// each go for those after it.
    pub(super) fn statements(
        &mut self,
        body: &'a [Expr],
        local: &mut Bindings<'a>,
        depth: usize,
        code: &mut String,
    ) -> Result<(), Failure> {
        for stmt in body {
            let Expr::Let {
                name, value, ty, ..
            } = stmt
            else {
                code.push_str(&self.action(stmt, local, depth + 1)?);
                continue;
            };
            let expected = ty
                .as_ref()
                .filter(|t| super::expr::bare_list_optional(t).is_none())
                .map(|ty| self.expressions.val_type_from_type(ty))
                .transpose()?;
            if let Some(back_code) = self.try_nav_back_expr(value, local) {
                if expected.is_some_and(|e| e.kind != Kind::Bool || e.optional) {
                    return Err((stmt.span(), "expected a Boolean binding for `back`"));
                }
                let name_code = format!("_local_{}_{}", depth, code.len());
                let _ = writeln!(code, "let {name_code} = {back_code};");
                let local_val = self.expressions.place(Kind::Bool, name_code);
                local.writable.remove(name);
                local.values.push_local(name, local_val);
                continue;
            }
            let (read, value) = self.kept_value(value, local, depth, expected)?;
            self.expressions.check_val_type(value, ty.as_ref(), false)?;
            if value.kind == Kind::None {
                return Err((stmt.span(), "none binding requires an optional type"));
            }
            code.push_str(&read);
            let name_code = format!("_local_{}_{}", depth, code.len());
            let _ = writeln!(code, "let {name_code} = {};", self.expressions.owned(value));
            let local_val = if value.optional {
                self.expressions.place_opt(value.kind, name_code)
            } else {
                self.expressions.place(value.kind, name_code)
            };
            local.writable.remove(name);
            local.values.push_local(name, local_val);
        }
        Ok(())
    }

    /// The handler of an event, which runs on its own.
    pub(super) fn handler(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        self.flow = Flow::default();
        self.action(expr, env, 0)
    }

    /// `code`, which writes `slot`, after the `let`s it reads are up to date.
    pub(super) fn write_statement(
        &mut self,
        code: String,
        slot: Option<&Value>,
        env: &Bindings<'a>,
        span: crate::Span,
    ) -> Result<String, Failure> {
        let mut out = self
            .flow
            .refresh(&code, span, &env.lets, &self.lets, &self.expressions)?;
        if let Some(slot) = slot {
            self.flow.write(slot.code);
        }
        if out.is_empty() {
            return Ok(code);
        }
        out.push_str(&code);
        Ok(out)
    }

    /// The two branches of a choice. Only one runs, so neither reads after
    /// what the other writes.
    fn branches(
        &mut self,
        yes: impl FnOnce(&mut Self) -> Result<String, Failure>,
        no: impl FnOnce(&mut Self) -> Result<String, Failure>,
    ) -> Result<(String, String), Failure> {
        let start = self.flow.open();
        let yes = yes(self)?;
        let written = self.flow.other_branch(start);
        let no = no(self)?;
        self.flow.close(start);
        self.flow.join(written);
        Ok((yes, no))
    }

    fn action_inner(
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
        if let Some(code) = self.platform_command(expr, env)? {
            return Ok(code);
        }
        if let Some(code) = self.controller_action(expr, env)? {
            return self.write_statement(code, None, env, expr.span());
        }
        match expr {
            // The braces of a handler. Those of a statement are a block already.
            Expr::Lambda { params, body, .. } if params.is_empty() && depth == 0 => {
                self.action(body, env, depth + 1)
            }
            Expr::Block(body, _) => {
                let mut code = String::from("{\n");
                let mut local = env.child();
                let block = self.flow.open();
                self.statements(body, &mut local, depth, &mut code)?;
                self.flow.close(block);
                code.push_str("}\n");
                Ok(code)
            }
            Expr::Ternary {
                cond,
                then,
                els,
                span,
            } if self
                .program
                .desugared
                .matches
                .contains(&(span.start, span.end)) =>
            {
                let test = self.expressions.compile_in(cond, &env.values, None)?;
                if test.kind != Kind::Bool || test.optional {
                    return Err(error);
                }
                let read = self.refresh_for(test, env, cond.span())?;
                let (yes, no) = self.branches(
                    |s| s.action(then, env, depth + 1),
                    |s| {
                        if matches!(els.as_ref(), Expr::Ident(name, at) if name.as_str() == "none" && at == span)
                        {
                            Ok(String::new())
                        } else {
                            s.action(els, env, depth + 1)
                        }
                    },
                )?;
                Ok(format!(
                    "{read}if {} {{ {yes} }} else {{ {no} }}\n",
                    self.expressions.code(test)
                ))
            }
            Expr::If {
                cond, then, els, ..
            } => {
                if let Some(back_cond) = self.try_nav_back_expr(cond, env) {
                    let (yes, no) = self.branches(
                        |s| s.action(then, env, depth + 1),
                        |s| s.else_action(els.as_deref(), env, depth + 1),
                    )?;
                    return Ok(format!("if {back_cond} {{ {yes} }} else {{ {no} }}\n"));
                }
                let test = self.expressions.compile_in(cond, &env.values, None)?;
                if test.kind != Kind::Bool {
                    return Err(error);
                }
                // Whether a callback was given is known here.
                match self.expressions.known(test) {
                    Some(true) => return self.action(then, env, depth + 1),
                    Some(false) => return self.else_action(els.as_deref(), env, depth + 1),
                    None => {}
                }
                let read = self.refresh_for(test, env, cond.span())?;
                let mut narrowed = None;
                let mut narrowed_first = None;
                // An immutable local stays present throughout the true branch.
                // Only the leading conjunct is guaranteed to run unconditionally.
                let mut guard = cond.as_ref();
                while let Expr::Binary {
                    op: crate::parser::ast::BinOp::And,
                    lhs,
                    ..
                } = guard
                {
                    guard = lhs.as_ref();
                }
                let mut suffix = String::new();
                if let Expr::Binary {
                    op: crate::parser::ast::BinOp::Ne,
                    lhs,
                    rhs,
                    span,
                } = guard
                    && let (Expr::Ident(name, left), Expr::Ident(none, right)) =
                        (lhs.as_ref(), rhs.as_ref())
                    && ((left == span && right == span) || !env.writable.contains(name))
                    && none.as_str() == "none"
                    && let Some(&value) = env.values.get(name)
                    && value.optional
                {
                    if !std::ptr::eq(guard, cond.as_ref()) {
                        let code = self.expressions.code(test);
                        suffix = if test.optional {
                            format!(" && matches!({code}, Some(true))")
                        } else {
                            format!(" && ({code})")
                        };
                    }
                    let binding = format!("_present_{}", value.code);
                    let code = format!("(*{binding})");
                    let mut local = env.child();
                    local
                        .values
                        .push_local(name, self.expressions.place(value.kind, code));
                    narrowed = Some((value, local, binding));
                }
                if narrowed.is_none()
                    && let Some(list_name) = non_empty_list_guard(cond)
                    && !env.writable.contains(list_name)
                    && let Some(&value) = env.values.get(list_name)
                    && !value.optional
                    && let Kind::List(elem) = value.kind
                    && !elem.optional
                {
                    let binding = format!("_first_{}", value.code);
                    let mut local = env.child();
                    let elem_k = self.expressions.elem_to_kind(elem);
                    local.values.push_first(
                        list_name,
                        self.expressions.place(elem_k, format!("(*{binding})")),
                    );
                    narrowed_first = Some((value, local, binding));
                }
                let inner = narrowed
                    .as_ref()
                    .or(narrowed_first.as_ref())
                    .map_or(env, |(_, local, _)| local);
                let (yes, no) = self.branches(
                    |s| s.action(then, inner, depth + 1),
                    |s| s.else_action(els.as_deref(), env, depth + 1),
                )?;
                if let Some((value, _, binding)) = narrowed {
                    return Ok(format!(
                        "{read}if let Some({binding}) = &({}){suffix} {{ {yes} }} else {{ {no} }}\n",
                        self.expressions.code(value)
                    ));
                }
                if let Some((value, _, binding)) = narrowed_first {
                    return Ok(format!(
                        "{read}if let Some({binding}) = ({}).first() {{ {yes} }} else {{ {no} }}\n",
                        self.expressions.code(value)
                    ));
                }
                let test_code = self.expressions.code(test);
                if test.optional {
                    Ok(format!(
                        "{read}if matches!({test_code}, Some(true)) {{ {yes} }} else {{ {no} }}\n"
                    ))
                } else {
                    Ok(format!(
                        "{read}if {test_code} {{ {yes} }} else {{ {no} }}\n"
                    ))
                }
            }
            Expr::Return(_) => Ok(STOP.to_owned()),
            Expr::ForEach {
                var,
                index,
                iter,
                body,
                ..
            } => {
                let iter_val = self.expressions.compile_in(iter, &env.values, None)?;
                if iter_val.optional {
                    return Err((iter.span(), "expected a present list to loop over"));
                }
                let tmp = self.expressions.next_code();
                let iter_code = self.expressions.owned(iter_val).into_owned();
                // Map loops arrive as an entry followed by synthetic key/value
                // lets. Bind the pair directly without constructing a record.
                let mut map_body = None;
                let (var, index) = if matches!(iter_val.kind, Kind::Map(_)) {
                    let Expr::Block(stmts, _) = body.as_ref() else {
                        return Err((iter.span(), "expected a map loop body"));
                    };
                    let binding = |stmt: &'a Expr, wanted: &str| {
                        if let Expr::Let { name, value, .. } = stmt
                            && let Expr::Member { base, field, .. } = value.as_ref()
                            && matches!(base.as_ref(), Expr::Ident(entry, _) if entry == var)
                            && field.as_str() == wanted
                        {
                            Some(name)
                        } else {
                            None
                        }
                    };
                    let key = stmts.first().and_then(|s| binding(s, "key"));
                    let rest = &stmts[usize::from(key.is_some())..];
                    let value = rest
                        .first()
                        .and_then(|s| binding(s, "value"))
                        .ok_or((iter.span(), "expected a map entry binding"))?;
                    map_body = Some(&rest[1..]);
                    (value, key)
                } else {
                    (var, index.as_ref())
                };
                let mut local = env.child();
                local.writable.remove(var);
                let header = match iter_val.kind {
                    Kind::List(elem) => {
                        let item_val = if elem.optional {
                            self.expressions.place_opt(
                                self.expressions.elem_to_kind(elem),
                                format!("(*_item_{tmp})"),
                            )
                        } else {
                            self.expressions.place(
                                self.expressions.elem_to_kind(elem),
                                format!("(*_item_{tmp})"),
                            )
                        };
                        local.values.push_local(var, item_val);
                        if let Some(idx) = index {
                            local.writable.remove(idx);
                            local.values.push_local(
                                idx,
                                self.expressions
                                    .value(Kind::Int, format!("(_idx_{tmp} as i64)")),
                            );
                        }
                        format!("for (_idx_{tmp}, _item_{tmp}) in ({iter_code}).iter().enumerate()")
                    }
                    Kind::Set(set_id) => {
                        let item_ty = self.expressions.collections.set_type(set_id).item;
                        let item_val = if item_ty.optional {
                            self.expressions
                                .place_opt(item_ty.kind, format!("(*_item_{tmp})"))
                        } else {
                            self.expressions
                                .place(item_ty.kind, format!("(*_item_{tmp})"))
                        };
                        local.values.push_local(var, item_val);
                        if let Some(idx) = index {
                            local.writable.remove(idx);
                            local.values.push_local(
                                idx,
                                self.expressions
                                    .value(Kind::Int, format!("(_idx_{tmp} as i64)")),
                            );
                        }
                        format!(
                            "for (_idx_{tmp}, _item_{tmp}) in ({iter_code}).items().iter().enumerate()"
                        )
                    }
                    Kind::Map(map_id) => {
                        let map_ty = self.expressions.collections.map_type(map_id);
                        let val_binding = if map_ty.val.optional {
                            self.expressions
                                .place_opt(map_ty.val.kind, format!("(*_entry_{tmp}).1"))
                        } else {
                            self.expressions
                                .place(map_ty.val.kind, format!("(*_entry_{tmp}).1"))
                        };
                        local.values.push_local(var, val_binding);
                        if let Some(key_sym) = index {
                            local.writable.remove(key_sym);
                            let key_binding = if map_ty.key.optional {
                                self.expressions
                                    .place_opt(map_ty.key.kind, format!("(*_entry_{tmp}).0"))
                            } else {
                                self.expressions
                                    .place(map_ty.key.kind, format!("(*_entry_{tmp}).0"))
                            };
                            local.values.push_local(key_sym, key_binding);
                        }
                        format!(
                            "for (_idx_{tmp}, _entry_{tmp}) in ({iter_code}).pairs().iter().enumerate()"
                        )
                    }
                    _ => return Err((iter.span(), "expected a list to loop over")),
                };
                let read = self.refresh_for(iter_val, env, iter.span())?;
                // Each time round reads after what the time before wrote.
                let start = self.flow.open();
                let ahead = self.writes_ahead(body, env);
                let known = ahead.len();
                for slot in ahead {
                    self.flow.write(slot);
                }
                let inner = if let Some(stmts) = map_body {
                    let mut code = String::new();
                    let block = self.flow.open();
                    self.statements(stmts, &mut local, depth + 1, &mut code)?;
                    self.flow.close(block);
                    code
                } else {
                    self.action(body, &local, depth + 1)?
                };
                let mut written = self.flow.other_branch(start);
                self.flow.join(written.split_off(known));
                Ok(format!("{read}{header} {{ {inner} }}\n"))
            }
            Expr::Call { callee, args, .. } => {
                if let Some(code) = self.try_nav_action(callee, args, env)? {
                    return Ok(code);
                }
                match self.run_callback(expr, env, depth) {
                    Some(code) => code,
                    // A persistent list operation used as a statement still
                    // evaluates its arguments, but never writes the receiver.
                    None if matches!(callee.as_ref(), Expr::Member { field, .. } if field.as_str() == "push") =>
                    {
                        let value = self.expressions.compile_in(expr, &env.values, None)?;
                        if !matches!(value.kind, Kind::List(_)) {
                            return Err(error);
                        }
                        let read = self.refresh_for(value, env, expr.span())?;
                        Ok(format!("{read}let _ = {};\n", self.expressions.code(value)))
                    }
                    None if self.in_callback => self.dropped_value(expr, env),
                    None => Err(error),
                }
            }
            Expr::Assign {
                target, op, value, ..
            } => {
                if let Expr::Ident(name, _) = &**target
                    && let Some(&slot) = env.values.get(name)
                    && !slot.optional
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
                    let elem_val = self.expressions.elem_to_val(elem);
                    let elem_kind = elem_val.kind;
                    if args.iter().any(|a| a.bind || a.name.is_some()) {
                        return Err(error);
                    }
                    return match (field.as_str(), args.as_slice()) {
                        ("push", [arg]) => {
                            let item = self.expressions.compile_in(
                                &arg.value,
                                &env.values,
                                Some(elem_val),
                            )?;
                            let item = self.expressions.coerce(item, Some(elem_val));
                            if item.kind != elem_kind || item.optional != elem.optional {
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
                                Some(ValType::plain(Kind::Int)),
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
                                Some(ValType::plain(Kind::Int)),
                            )?;
                            if idx.kind != Kind::Int || idx.optional {
                                return Err(error);
                            }
                            let item = self.expressions.compile_in(
                                &item_arg.value,
                                &env.values,
                                Some(elem_val),
                            )?;
                            let item = self.expressions.coerce(item, Some(elem_val));
                            if item.kind != elem_kind || item.optional != elem.optional {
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
                                Some(ValType::plain(Kind::Int)),
                            )?;
                            if idx.kind != Kind::Int || idx.optional {
                                return Err(error);
                            }
                            let item = self.expressions.compile_in(
                                &item_arg.value,
                                &env.values,
                                Some(elem_val),
                            )?;
                            let item = self.expressions.coerce(item, Some(elem_val));
                            if item.kind != elem_kind || item.optional != elem.optional {
                                return Err(error);
                            }
                            let mut out =
                                format!("{{ let _i = {}; let _item = ", self.expressions.code(idx));
                            out.push_str(&self.expressions.owned(item));
                            let elem_expr = format!("{}[_i]", self.expressions.code(slot));
                            self.expressions.mark_traits();
                            let changed_cond =
                                format!("!ByldBits::byld_bits(&({elem_expr}), &_item)");
                            let place = self.expressions.code(slot);
                            let _ = writeln!(
                                out,
                                "; if let Ok(_i) = usize::try_from(_i) && _i < {place}.len() && {changed_cond} {{ update.changed=true; {place}.to_mut()[_i]=_item; }} }}"
                            );
                            Ok(out)
                        }
                        _ => Err(error),
                    };
                }
                if let Expr::Ident(name, _) = &**target
                    && let Some(&slot) = env.values.get(name)
                    && !slot.optional
                    && matches!(slot.kind, Kind::Map(_) | Kind::Set(_))
                    && env.writable.contains(name)
                    && *op == AssignOp::Assign
                    && let Expr::Call { callee, args, .. } = &**value
                    && let Expr::Member { base, field, .. } = &**callee
                    && matches!(&**base, Expr::Ident(receiver, _) if receiver == name)
                    && !args.iter().any(|a| a.bind || a.name.is_some())
                {
                    match (slot.kind, field.as_str(), args.as_slice()) {
                        (Kind::Map(id), "set", [k_arg, v_arg]) => {
                            let ty = self.expressions.collections.map_type(id);
                            let k_raw = self.expressions.compile_in(
                                &k_arg.value,
                                &env.values,
                                Some(ty.key),
                            )?;
                            let k = self.expressions.coerce(k_raw, Some(ty.key));
                            let v_raw = self.expressions.compile_in(
                                &v_arg.value,
                                &env.values,
                                Some(ty.val),
                            )?;
                            let v = self.expressions.coerce(v_raw, Some(ty.val));
                            if k.kind == ty.key.kind
                                && k.optional == ty.key.optional
                                && v.kind == ty.val.kind
                                && v.optional == ty.val.optional
                            {
                                self.expressions.mark_traits();
                                let k_code = self.expressions.owned(k).into_owned();
                                let v_code = self.expressions.owned(v).into_owned();
                                let place = self.expressions.code(slot);
                                return Ok(format!(
                                    "{{ let _k = {k_code}; let _v = {v_code}; if {place}.set_in_place(_k, _v) {{ update.changed = true; }} }}\n"
                                ));
                            }
                        }
                        (Kind::Map(id), "remove", [k_arg]) => {
                            let ty = self.expressions.collections.map_type(id);
                            let k_raw = self.expressions.compile_in(
                                &k_arg.value,
                                &env.values,
                                Some(ty.key),
                            )?;
                            let k = self.expressions.coerce(k_raw, Some(ty.key));
                            if k.kind == ty.key.kind && k.optional == ty.key.optional {
                                self.expressions.mark_traits();
                                let k_code = self.expressions.owned(k).into_owned();
                                let place = self.expressions.code(slot);
                                return Ok(format!(
                                    "{{ let _k = {k_code}; if {place}.remove_in_place(&_k) {{ update.changed = true; }} }}\n"
                                ));
                            }
                        }
                        (Kind::Set(id), "add", [item_arg]) => {
                            let ty = self.expressions.collections.set_type(id);
                            let i_raw = self.expressions.compile_in(
                                &item_arg.value,
                                &env.values,
                                Some(ty.item),
                            )?;
                            let i = self.expressions.coerce(i_raw, Some(ty.item));
                            if i.kind == ty.item.kind && i.optional == ty.item.optional {
                                self.expressions.mark_traits();
                                let i_code = self.expressions.owned(i).into_owned();
                                let place = self.expressions.code(slot);
                                return Ok(format!(
                                    "{{ let _i = {i_code}; if {place}.add_in_place(_i) {{ update.changed = true; }} }}\n"
                                ));
                            }
                        }
                        (Kind::Set(id), "remove", [item_arg]) => {
                            let ty = self.expressions.collections.set_type(id);
                            let i_raw = self.expressions.compile_in(
                                &item_arg.value,
                                &env.values,
                                Some(ty.item),
                            )?;
                            let i = self.expressions.coerce(i_raw, Some(ty.item));
                            if i.kind == ty.item.kind && i.optional == ty.item.optional {
                                self.expressions.mark_traits();
                                let i_code = self.expressions.owned(i).into_owned();
                                let place = self.expressions.code(slot);
                                return Ok(format!(
                                    "{{ let _i = {i_code}; if {place}.remove_in_place(&_i) {{ update.changed = true; }} }}\n"
                                ));
                            }
                        }
                        _ => {}
                    }
                }
                let Some((root, index_expr, fields)) = write_target(target) else {
                    return Err(error);
                };
                if let Some(index_expr) = index_expr {
                    return self.assign_list_item(env, root, index_expr, &fields, *op, value, expr);
                }
                if let [field @ ("lightColors" | "darkColors")] = fields.as_slice()
                    && let Some(&slot) = env.values.get(root)
                    && slot.kind == Kind::Theme
                    && env.writable.contains(root)
                    && *op == AssignOp::Assign
                {
                    return self.write_palette(slot, *field == "darkColors", value, env);
                }
                let (place, slot_kind) = self.resolve_place(env, root, &fields, expr.span())?;
                let expected = if *op == AssignOp::Assign {
                    Some(slot_kind)
                } else if slot_kind.kind == Kind::Float {
                    Some(ValType::plain(Kind::Float))
                } else {
                    Some(ValType::plain(Kind::Int))
                };
                let rhs = self.expressions.compile_in(value, &env.values, expected)?;
                let rhs = self.expressions.coerce(rhs, expected);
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
            expr if super::callback::lookup_callback(expr, &env.values).is_some() => Err((
                expr.span(),
                "an action or a callback runs when it is called: write `()` after its name",
            )),
            _ if self.in_callback => self.dropped_value(expr, env),
            _ => Err(error),
        }
    }

    /// The value a callback ends in, run for what it does: it is checked as any
    /// other, and leaves no code.
    fn dropped_value(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        self.expressions.compile_in(expr, &env.values, None)?;
        Ok(String::new())
    }

    fn else_action(
        &mut self,
        els: Option<&'a Expr>,
        env: &Bindings<'a>,
        depth: usize,
    ) -> Result<String, Failure> {
        els.map_or_else(|| Ok(String::new()), |e| self.action(e, env, depth))
    }

    /// The slots that `body`, which runs more than once, may write.
    fn writes_ahead(&self, body: &Expr, env: &Bindings<'a>) -> Vec<usize> {
        let mut names = Vec::new();
        if written_names(body, &mut names) {
            let slots = names.iter().filter_map(|name| env.values.get(name));
            slots.map(|slot| slot.code).collect()
        } else {
            self.slots.keys().copied().collect()
        }
    }

    /// The `let`s to bring up to date before `value` is read.
    pub(super) fn refresh_for(
        &mut self,
        value: Value,
        env: &Bindings<'a>,
        span: crate::Span,
    ) -> Result<String, Failure> {
        let code = self.expressions.code(value);
        self.flow
            .refresh(code, span, &env.lets, &self.lets, &self.expressions)
    }

    pub(super) fn resolve_place(
        &self,
        env: &Bindings<'_>,
        root: &crate::symbol::Symbol,
        fields: &[&str],
        span: crate::Span,
    ) -> Result<(Place, ValType), Failure> {
        let error = (span, "expected a writable state slot of the same type");
        let &slot = env.values.get(root).ok_or(error)?;
        if slot.kind == Kind::None {
            return Err((
                span,
                "writing a state initialized to none requires an optional type",
            ));
        }
        if !env.writable.contains(root) {
            return Err(error);
        }
        let mut cur = ValType {
            kind: slot.kind,
            optional: slot.optional,
        };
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
            if cur == ValType::plain(Kind::Theme) && *segment == "dark" {
                place.push_str(").dark");
                cur = ValType::plain(Kind::Bool);
                continue;
            }
            let ValType {
                kind: Kind::Record(rec_id),
                optional: false,
            } = cur
            else {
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
        if slot.optional || !env.writable.contains(root) {
            return Err(error);
        }
        if let Kind::Map(id) = slot.kind {
            if !fields.is_empty() || op != AssignOp::Assign {
                return Err(error);
            }
            let ty = self.expressions.collections.map_type(id);
            let mut operand = |arg: &Expr, expected: ValType| {
                let raw = self
                    .expressions
                    .compile_in(arg, &env.values, Some(expected))?;
                let val = self.expressions.coerce(raw, Some(expected));
                if val.kind != expected.kind || val.optional != expected.optional {
                    return Err((arg.span(), "map key or value type does not match"));
                }
                Ok(self.expressions.owned(val).into_owned())
            };
            let key = operand(index_expr, ty.key)?;
            let val = operand(value, ty.val)?;
            self.expressions.mark_traits();
            let place = self.expressions.code(slot);
            return Ok(format!(
                "{{ let _k = {key}; let _v = {val}; if {place}.set_in_place(_k, _v) {{ update.changed = true; }} }}\n"
            ));
        }
        let Kind::List(elem) = slot.kind else {
            return Err(error);
        };
        let index = self.expressions.compile_in(
            index_expr,
            &env.values,
            Some(ValType::plain(Kind::Int)),
        )?;
        if index.kind != Kind::Int || index.optional {
            return Err((index_expr.span(), "expected an integer list index"));
        }
        let mut cur = self.expressions.elem_to_val(elem);
        let mut suffix = String::new();
        for segment in fields {
            let ValType {
                kind: Kind::Record(rec_id),
                optional: false,
            } = cur
            else {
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
        } else if cur.kind == Kind::Float {
            Some(ValType::plain(Kind::Float))
        } else {
            Some(ValType::plain(Kind::Int))
        };
        let rhs = self.expressions.compile_in(value, &env.values, expected)?;
        let rhs = self.expressions.coerce(rhs, expected);
        if rhs.optional != cur.optional {
            return Err((
                value.span(),
                "optional value cannot be stored in a non-optional list element",
            ));
        }
        if matches!(
            cur.kind,
            Kind::Str | Kind::Record(_) | Kind::List(_) | Kind::Enum(_)
        ) || cur.optional
        {
            if op != AssignOp::Assign || cur.kind != rhs.kind {
                return Err(error);
            }
            let mut out = format!(
                "if let Ok(_idx) = usize::try_from({}) && _idx < {}.len() {{ let next=",
                self.expressions.code(index),
                self.expressions.code(slot)
            );
            out.push_str(&self.expressions.owned(rhs));
            let target_expr = format!("{}[_idx]{suffix}", self.expressions.code(slot));
            self.expressions.mark_traits();
            let changed = format!("!ByldBits::byld_bits(&({target_expr}), &next)");
            let list_place = self.expressions.code(slot);
            let _ = writeln!(
                out,
                "; if {changed} {{ update.changed=true; {list_place}.to_mut()[_idx]{suffix}=next; }} }}"
            );
            return Ok(out);
        }
        let list_place = self.expressions.code(slot);
        let idx_code = self.expressions.code(index);
        let target_read = format!("{list_place}[_idx]{suffix}");
        let body = if op == AssignOp::Assign {
            if cur.kind != rhs.kind {
                return Err(error);
            }
            let changed = if cur.kind == Kind::Float {
                "old.to_bits()!=next.to_bits()"
            } else {
                "old!=next"
            };
            format!(
                "let old={target_read}; let next={}; if {changed} {{ update.changed=true; {list_place}.to_mut()[_idx]{suffix}=next; }}",
                self.expressions.code(rhs)
            )
        } else if cur.kind == Kind::Float {
            if rhs.kind != Kind::Float {
                return Err(error);
            }
            let op_sym = if op == AssignOp::Add { "+" } else { "-" };
            format!(
                "let old={target_read}; let rhs={}; let next=old {op_sym} rhs; if old.to_bits()!=next.to_bits() {{ update.changed=true; {list_place}.to_mut()[_idx]{suffix}=next; }}",
                self.expressions.code(rhs)
            )
        } else {
            if cur.kind != Kind::Int || rhs.kind != Kind::Int {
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

    // A callback in older source can change a local's type. Only keep its
    // displayed form if no expression can observe the original value. Run
    // this proof on a type mismatch only, never on the normal lowering path.
    pub(super) fn display_only(
        &self,
        slot: Value,
        target: &Expr,
        allow_text: bool,
        single_write: bool,
    ) -> bool {
        use crate::parser::ast::{Member, StrPart};
        let Expr::Ident(name, _) = target else {
            return false;
        };
        let Some(init) = self.slots.get(&slot.code) else {
            return false;
        };
        let Some(view) = self.program.views.iter().find(|v| v.body.iter().any(|m| {
            matches!(m, Member::Var { name: n, init: e, ty: None, .. } if n == name && e.span() == *init)
        })) else { return false };
        let write_at = target.span();
        let names_slot = |e: &Expr| matches!(e, Expr::Ident(n, _) if n == name);
        view.body.iter().all(|member| {
            let mut uses = 0;
            let mut safe = 0;
            crate::resolve::walk::member_exprs(&mut member.clone(), &mut |e| match e {
                Expr::Assign {
                    target,
                    op: AssignOp::Assign,
                    ..
                } if names_slot(target) && (!single_write || target.span() == write_at) => {
                    safe += 1;
                }
                Expr::StrLit(parts, _) if allow_text => {
                    safe += parts
                        .iter()
                        .filter(|p| matches!(p, StrPart::Interp(x, None) if names_slot(x)))
                        .count();
                }
                _ if names_slot(e) => uses += 1,
                _ => {}
            });
            uses == safe
        })
    }

    pub(super) fn assign_place(
        &mut self,
        place: &Place,
        slot_kind: ValType,
        op: AssignOp,
        rhs: Value,
        expr: &Expr,
    ) -> Result<String, Failure> {
        let span = expr.span();
        let error = (span, "expected a writable state slot of the same type");
        if slot_kind.optional
            && op != AssignOp::Assign
            && slot_kind.kind.is_numeric()
            && slot_kind.kind == rhs.kind
            && !rhs.optional
        {
            // The guard was checked before this action. Read the current slot
            // again so earlier statements in the block remain visible.
            let inner = self.assign_place(
                &Place::Field("_present_number".into()),
                ValType::plain(slot_kind.kind),
                op,
                rhs,
                expr,
            )?;
            let target = match place {
                Place::Slot(value) => self.expressions.code(*value),
                Place::Field(text) => text.as_str(),
            };
            return Ok(format!(
                "if let Some(mut _present_number) = {target} {{ {inner} {target} = Some(_present_number); }}\n"
            ));
        }
        if slot_kind.kind == rhs.kind
            && rhs.optional
            && !slot_kind.optional
            && let Place::Slot(slot) = place
        {
            self.emptied = self.slots.get(&slot.code).copied();
        }
        let mut rhs = rhs;
        if slot_kind == ValType::plain(Kind::Str)
            && !rhs.optional
            && matches!(
                rhs.kind,
                Kind::Int | Kind::Bool | Kind::Float | Kind::Record(_)
            )
            && let Place::Slot(slot) = place
            && let Expr::Assign {
                target,
                op: AssignOp::Assign,
                ..
            } = expr
            && self.display_only(*slot, target, !matches!(rhs.kind, Kind::Record(_)), false)
        {
            let code = self.expressions.code(rhs);
            if matches!(rhs.kind, Kind::Record(_)) {
                // Unread error payload. Still evaluate the right hand side.
                return Ok(format!("let _ = &({code});\n"));
            }
            rhs = self
                .expressions
                .value(Kind::Str, format!("Str::Owned(({code}).to_string())"));
        }
        if slot_kind.kind != rhs.kind || slot_kind.optional != rhs.optional {
            let src_ty = ValType {
                kind: rhs.kind,
                optional: rhs.optional,
            };
            let src_code = self.expressions.code(rhs).to_owned();
            let Some(projected) = self
                .expressions
                .project_compat(src_ty, slot_kind, &src_code)
            else {
                return Err(error);
            };
            rhs = if slot_kind.optional {
                self.expressions.value_opt(slot_kind.kind, projected)
            } else {
                self.expressions.value(slot_kind.kind, projected)
            };
        }
        if slot_kind.optional
            || matches!(
                slot_kind.kind,
                Kind::Str
                    | Kind::Record(_)
                    | Kind::List(_)
                    | Kind::Map(_)
                    | Kind::Set(_)
                    | Kind::Enum(_)
            )
        {
            if op != AssignOp::Assign {
                return Err(error);
            }
            let mut out = String::from("{ let next=");
            out.push_str(&self.expressions.owned(rhs));
            self.expressions.mark_traits();
            let place = match place {
                Place::Slot(val) => self.expressions.code(*val),
                Place::Field(text) => text.as_str(),
            };
            // Compare before the move so an unchanged value keeps its storage.
            out.push_str("; if ");
            let _ = write!(out, "!ByldBits::byld_bits(&({place}), &next)");
            let _ = writeln!(out, " {{ update.changed=true; {place}=next; }} }}");
            return Ok(out);
        }
        let place = match place {
            Place::Slot(val) => self.expressions.code(*val),
            Place::Field(text) => text.as_str(),
        };
        let value = self.expressions.code(rhs);
        if slot_kind.kind == Kind::Float {
            let next = match op {
                AssignOp::Assign => format!("let next={value};"),
                AssignOp::Add => format!("let next=old + ({value});"),
                AssignOp::Sub => format!("let next=old - ({value});"),
            };
            return Ok(format!(
                "{{ let old={place}; {next} update.changed |= old.to_bits()!=next.to_bits(); {place}=next; }}\n"
            ));
        }
        let next = if op == AssignOp::Assign {
            format!("let next={value};")
        } else {
            if slot_kind.kind != Kind::Int {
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

/// What a `return` becomes: it leaves the block that holds the whole action.
const STOP: &str = "break 'byld_act;\n";

/// Adds to `out` the names `expr` writes. `false` when it does something else
/// that may write, such as calling a callback.
fn written_names<'e>(expr: &'e Expr, out: &mut Vec<&'e crate::symbol::Symbol>) -> bool {
    match expr {
        Expr::Assign { target, .. } | Expr::Postfix { target, .. } => write_target(target)
            .is_some_and(|(root, ..)| {
                out.push(root);
                true
            }),
        Expr::Block(stmts, _) => stmts.iter().all(|stmt| written_names(stmt, out)),
        Expr::If { then, els, .. } => {
            written_names(then, out) && els.as_deref().is_none_or(|els| written_names(els, out))
        }
        Expr::Ternary { then, els, .. } => written_names(then, out) && written_names(els, out),
        Expr::ForEach { body, .. } => written_names(body, out),
        Expr::Let { .. } | Expr::Return(_) | Expr::Ident(..) => true,
        _ => false,
    }
}

/// The name `xs` of an `xs.len`.
fn counted(expr: &Expr) -> Option<&crate::symbol::Symbol> {
    match expr {
        Expr::Member { base, field, .. } if field.as_str() == "len" => match base.as_ref() {
            Expr::Ident(name, _) => Some(name),
            _ => None,
        },
        _ => None,
    }
}

/// The name of the list that `cond` says is not empty.
fn non_empty_list_guard(cond: &Expr) -> Option<&crate::symbol::Symbol> {
    use crate::parser::ast::BinOp;
    let Expr::Binary { op, lhs, rhs, .. } = cond else {
        return None;
    };
    match (op, lhs.as_ref(), rhs.as_ref()) {
        (BinOp::Gt, l, Expr::IntLit(0, _)) | (BinOp::Ge, l, Expr::IntLit(1, _)) => counted(l),
        (BinOp::Lt, Expr::IntLit(0, _), r) | (BinOp::Le, Expr::IntLit(1, _), r) => counted(r),
        _ => None,
    }
}

pub(super) fn write_target(
    mut expr: &Expr,
) -> Option<(&crate::symbol::Symbol, Option<&Expr>, Vec<&str>)> {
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
