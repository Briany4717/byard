//! Editable controls (`TextField`, `Toggle`, `Checkbox`, `Slider`) lowered to
//! plain-data nodes and typed `View::input` arms matching the interpreter.

use super::action::{Place, write_target};
use super::area::Held;
use super::expr::{Kind, ValType};
use super::flow::Flow;
use super::layout::{Drawn, Role, prop};
use super::{Bindings, Failure, Lower, ScopeKind};
use crate::parser::ast::{Attr, AttrKind, ElementNode, Expr, StrPart};
use crate::symbol::Symbol;
use std::fmt::Write as _;

#[derive(Clone, Copy)]
pub(super) enum ControlKind {
    // Reserve a unique accessibility id without generating an input arm.
    Display,
    TextField,
    Toggle,
    Slider,
}

pub(super) struct ControlCode {
    pub(super) kind: ControlKind,
    pub(super) dynamic: bool,
    pub(super) code: String,
    pub(super) submit: String,
}

pub(super) fn place_code<'a>(place: &'a Place, x: &'a super::expr::Expressions<'_>) -> &'a str {
    match place {
        Place::Slot(val) => x.code(*val),
        Place::Field(text) => text.as_str(),
    }
}

impl<'a> Lower<'a> {
    pub(super) fn control(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let allow_anchor = el.name.as_str() == "TextField";
        if !el.content.is_empty()
            || el.action.is_some()
            || (el.anchor_name.is_some() && !allow_anchor)
            || !el.children.is_empty()
        {
            return Err((
                el.span,
                "expected a control without content arguments, children, action or anchor",
            ));
        }
        match el.name.as_str() {
            "TextField" => self.lower_text_field(el, env),
            "Toggle" => self.lower_toggle(el, env, false),
            "Checkbox" => self.lower_toggle(el, env, true),
            "RadioButton" => self.lower_radio(el, env),
            "Slider" => self.lower_slider(el, env),
            _ => Err((el.span, "unsupported native control")),
        }
    }

    /// How a control is drawn by `attrs`, after what comes before it is sent,
    /// and whether it takes input.
    fn held_props(
        &mut self,
        el: &'a ElementNode,
        attrs: &[&'a Attr],
        held: Held<'_>,
        role: Role,
        env: &Bindings<'a>,
    ) -> Result<(Drawn, String), Failure> {
        let parts = self.parts_of(el, attrs, Some(held), env)?;
        let props = self.props_in(&parts.rest, &parts.states, role, el, env)?;
        self.scopes[self.cur_scope]
            .visit_body
            .push_str(&parts.before);
        Ok((props, parts.enabled))
    }

    pub(super) fn resolve_bind(
        &self,
        attr: &'a Attr,
        env: &Bindings<'a>,
    ) -> Result<(Place, ValType), Failure> {
        let expr = prop(attr)?;
        let Some((root, None, fields)) = write_target(expr) else {
            return Err((
                expr.span(),
                "bind target must be writable state or a record field",
            ));
        };
        let (place, ty) = self.resolve_place(env, root, &fields, expr.span())?;
        if ty.optional {
            return Err((expr.span(), "bind target cannot be optional"));
        }
        Ok((place, ty))
    }

    pub(super) fn compile_bool_prop(
        &mut self,
        attr: &'a Attr,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let expr = prop(attr)?;
        let val = self.expressions.compile_in(expr, &env.values, None)?;
        if val.optional || val.kind != Kind::Bool {
            return Err((attr.span, "expected a boolean property"));
        }
        Ok(format!("({})", self.expressions.code(val)))
    }

    pub(super) fn compile_f64_prop(
        &mut self,
        attr: &'a Attr,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let expr = prop(attr)?;
        let val =
            self.expressions
                .compile_in(expr, &env.values, Some(ValType::plain(Kind::Float)))?;
        let val = self
            .expressions
            .coerce(val, Some(ValType::plain(Kind::Float)));
        if val.optional || val.kind != Kind::Float {
            return Err((attr.span, "expected a numeric property"));
        }
        Ok(format!("({})", self.expressions.code(val)))
    }

    pub(super) fn compile_int_prop(
        &mut self,
        attr: &'a Attr,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let expr = prop(attr)?;
        let val =
            self.expressions
                .compile_in(expr, &env.values, Some(ValType::plain(Kind::Int)))?;
        if val.optional || val.kind != Kind::Int {
            return Err((attr.span, "expected an integer property"));
        }
        Ok(format!("({})", self.expressions.code(val)))
    }

    pub(super) fn compile_placeholder(
        &mut self,
        attr: &'a Attr,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let expr = prop(attr)?;
        let mut args = String::new();
        let mut count = 0usize;
        if let Expr::StrLit(items, span) = expr {
            if self.expressions.source_text_literal(*span).is_some() {
                let value = self.expressions.text(items, *span, &env.values)?;
                return Ok(format!(
                    "format_args!(\"{{}}\", {})",
                    self.expressions.code(value)
                ));
            }
            for item in items {
                if count > 0 {
                    args.push_str(", ");
                }
                match item {
                    StrPart::Text(text) => {
                        let _ = write!(args, "{text:?}");
                    }
                    StrPart::Interp(inner, spec) => {
                        self.expressions
                            .compile_interp(inner, *spec, &env.values, &mut args)?;
                    }
                }
                count += 1;
            }
        } else {
            let value = self.expressions.compile_in(expr, &env.values, None)?;
            if value.kind != Kind::Str || value.optional {
                return Err((attr.span, "expected a string placeholder"));
            }
            args.push_str(self.expressions.code(value));
            count = 1;
        }
        Ok(format!("format_args!({:?}, {args})", "{}".repeat(count)))
    }

    pub(super) fn control_id_expr(&self, id: usize) -> String {
        let cur = self.cur_scope;
        if cur == 0 {
            format!("{id}")
        } else {
            match self.scopes[cur].kind {
                ScopeKind::Row { .. } => format!("{id} + _tok_{cur} * CONTROL_COUNT"),
                ScopeKind::Branch | ScopeKind::NavCase { .. } => {
                    format!("{id} + _s{cur}.token * CONTROL_COUNT")
                }
                ScopeKind::Root => unreachable!(),
            }
        }
    }

    fn compile_text_handler(
        &mut self,
        payload: Option<&'a Symbol>,
        action: &'a Expr,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let mut local = env.child();
        let val = self.expressions.place(Kind::Str, "_payload");
        if let Some(name) = payload {
            local.writable.remove(name);
            local.values.push_local(name, val);
        } else {
            // Explicit payload name is required to reference the payload value.
        }
        self.action(action, &local, 0)
    }

    fn lower_text_field(&mut self, el: &'a ElementNode, env: &Bindings<'a>) -> Result<(), Failure> {
        let mut bind_attr: Option<&'a Attr> = None;
        let mut placeholder: Option<String> = None;
        let mut disabled: Option<String> = None;
        let mut rest: Vec<&'a Attr> = Vec::new();
        let mut edited_handlers: Vec<(Option<&'a Symbol>, &'a Expr)> = Vec::new();
        let mut submit_handlers: Vec<(Option<&'a Symbol>, &'a Expr)> = Vec::new();
        let mut lines_expr: Option<String> = None;
        let mut min_lines_expr: Option<String> = None;
        let mut max_lines_expr: Option<String> = None;

        for attr in &el.attrs {
            let name = attr.name.as_str();
            match (&attr.kind, name) {
                (AttrKind::Prop { .. }, "bind" | "value") => {
                    if bind_attr.is_some() {
                        return Err((attr.span, "duplicate bind/value attribute"));
                    }
                    bind_attr = Some(attr);
                }
                (AttrKind::Prop { .. }, "placeholder") => {
                    placeholder = Some(self.compile_placeholder(attr, env)?);
                }
                (AttrKind::Prop { .. }, "disabled") => {
                    disabled = Some(self.compile_bool_prop(attr, env)?);
                }
                (AttrKind::Event { payload, action }, "input" | "change") => {
                    edited_handlers.push((payload.as_ref(), action));
                }
                (AttrKind::Event { payload, action }, "submit") => {
                    submit_handlers.push((payload.as_ref(), action));
                }
                (AttrKind::Prop { .. }, name @ ("lines" | "min_lines" | "max_lines")) => {
                    let expr = prop(attr)?;
                    let val = self.expressions.compile_in(expr, &env.values, None)?;
                    if val.optional || val.kind != Kind::Int {
                        return Err((attr.span, "expected an integer line count"));
                    }
                    let code =
                        format!("(({}).clamp(1, 65_535) as u16)", self.expressions.code(val));
                    match name {
                        "lines" => lines_expr = Some(code),
                        "min_lines" => min_lines_expr = Some(code),
                        _ => max_lines_expr = Some(code),
                    }
                }
                _ => rest.push(attr),
            }
        }

        let lines_code = if let Some(n) = lines_expr {
            format!("[{n}, {n}]")
        } else if min_lines_expr.is_some() || max_lines_expr.is_some() {
            let min = min_lines_expr.unwrap_or_else(|| "1u16".to_owned());
            let max = max_lines_expr.unwrap_or_else(|| "0u16".to_owned());
            format!("[{min}, {max}]")
        } else {
            "[1u16, 1u16]".to_owned()
        };
        let placeholder_code = placeholder.unwrap_or_else(|| "format_args!(\"\")".to_owned());
        let id = self.model.controls.len();
        let control_expr = self.control_id_expr(id);
        let held = Held {
            number: &control_expr,
            disabled: disabled.as_deref(),
            checked: None,
            mixed: None,
            picked: None,
        };
        let Some(bind_attr) = bind_attr else {
            let (props, enabled_expr) = self.held_props(el, &rest, held, Role::TextField, env)?;
            if el.anchor_name.is_some() || !self.anchor_aliases(el).is_empty() {
                let target = format!("Target::Control({control_expr})");
                self.register_anchor(el, Some(&target), &enabled_expr);
            }
            let node = props.sent(|props| format!("send(Node::TextField {{ value: \"\", placeholder: {placeholder_code}, lines: {lines_code}, interactive: false, enabled: {enabled_expr}, control: {control_expr}, props: {props} }});"));
            self.scopes[self.cur_scope].visit_body.push_str(&node);
            self.model.controls.push(ControlCode {
                kind: ControlKind::Display,
                dynamic: self.cur_scope != 0,
                code: String::new(),
                submit: String::new(),
            });
            self.site += 1;
            return Ok(());
        };
        let (place, ty) = self.resolve_bind(bind_attr, env)?;
        if ty.kind != Kind::Str {
            return Err((bind_attr.span, "TextField bind must have type Str"));
        }

        let (props, enabled_expr) = self.held_props(el, &rest, held, Role::TextField, env)?;
        if el.anchor_name.is_some() || !self.anchor_aliases(el).is_empty() {
            let target = format!("Target::Control({control_expr})");
            self.register_anchor(el, Some(&target), &enabled_expr);
        }

        let target = place_code(&place, &self.expressions);
        let node = props.sent(|props| format!("send(Node::TextField {{ value: (&({target})).as_ref(), placeholder: {placeholder_code}, lines: {lines_code}, interactive: true, enabled: {enabled_expr}, control: {control_expr}, props: {props} }});"));
        self.scopes[self.cur_scope].visit_body.push_str(&node);

        let mut text_body = String::new();
        if let Some(d) = &disabled {
            let _ = writeln!(text_body, "if {d} {{ return None; }}");
        }
        let _ = writeln!(
            text_body,
            "if (&({target})).as_ref() != _text {{\nupdate.changed = true;\n{target} = Str::Owned(String::from(_text));"
        );
        if !edited_handlers.is_empty() {
            let _ = writeln!(
                text_body,
                "let _payload = ByldCopy::byld_copy(&({target}));"
            );
        }
        let mut submit_body = String::new();
        if let Some(d) = &disabled {
            let _ = writeln!(submit_body, "if {d} {{ return None; }}");
        }
        if !submit_handlers.is_empty() {
            let _ = writeln!(
                submit_body,
                "let _payload = ByldCopy::byld_copy(&({target}));"
            );
        }
        // Release the borrow on `self.expressions` before compiling handlers.
        let _ = target;
        if !edited_handlers.is_empty() {
            // The field has written what was typed by the time these run.
            let bound = write_target(prop(bind_attr)?).and_then(|(root, ..)| env.values.get(root));
            self.flow = Flow::after(bound);
            self.expressions.mark_traits();
            for (payload, action) in edited_handlers {
                text_body.push_str(&self.compile_text_handler(payload, action, env)?);
            }
        }
        text_body.push_str("}\n");

        if !submit_handlers.is_empty() {
            self.flow = Flow::default();
            self.expressions.mark_traits();
            for (payload, action) in submit_handlers {
                submit_body.push_str(&self.compile_text_handler(payload, action, env)?);
            }
        }

        let (dynamic, code) = self.build_action_code(&text_body, env);
        let (_, submit) = self.build_action_code(&submit_body, env);
        self.model.controls.push(ControlCode {
            kind: ControlKind::TextField,
            dynamic,
            code,
            submit,
        });
        self.site += 1;
        Ok(())
    }

    fn change_handlers(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
        kind: Kind,
    ) -> Result<String, Failure> {
        let mut code = String::new();
        for attr in &el.attrs {
            if let AttrKind::Event { payload, action } = &attr.kind
                && attr.name.as_str() == "change"
            {
                let mut local = env.child();
                if let Some(name) = payload {
                    local.writable.remove(name);
                    local
                        .values
                        .insert(name, self.expressions.place(kind, "_payload"));
                }
                code.push_str(&self.action(action, &local, 0)?);
            }
        }
        Ok(code)
    }

    fn control_value(
        &mut self,
        el: &ElementNode,
        attr: &'a Attr,
        env: &Bindings<'a>,
    ) -> Result<(Place, Kind, bool), Failure> {
        if el.controlled(self.program.views[0].editions.at(el.span)) {
            let value = self
                .expressions
                .compile_in(prop(attr)?, &env.values, None)?;
            if value.optional {
                return Err((attr.span, "control value cannot be optional"));
            }
            Ok((Place::Slot(value), value.kind, true))
        } else {
            let (place, ty) = self.resolve_bind(attr, env)?;
            Ok((place, ty.kind, false))
        }
    }
    fn lower_toggle(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
        checkbox: bool,
    ) -> Result<(), Failure> {
        let mut bind_attr: Option<&'a Attr> = None;
        let mut disabled: Option<String> = None;
        let mut indeterminate: Option<String> = None;
        let mut rest: Vec<&'a Attr> = Vec::new();

        for attr in &el.attrs {
            let name = attr.name.as_str();
            match (&attr.kind, name) {
                (AttrKind::Event { .. }, "change") => {}
                (AttrKind::Prop { .. }, "bind" | "value") => {
                    if bind_attr.is_some() {
                        return Err((attr.span, "duplicate bind/value attribute"));
                    }
                    bind_attr = Some(attr);
                }
                (AttrKind::Prop { .. }, "disabled") => {
                    disabled = Some(self.compile_bool_prop(attr, env)?);
                }
                (AttrKind::Prop { .. }, "indeterminate") if checkbox => {
                    indeterminate = Some(self.compile_bool_prop(attr, env)?);
                }
                _ => rest.push(attr),
            }
        }

        let id = self.model.controls.len();
        let control_expr = self.control_id_expr(id);
        let mut held = Held {
            number: &control_expr,
            disabled: disabled.as_deref(),
            checked: None,
            mixed: indeterminate.as_deref(),
            picked: None,
        };
        let Some(bind_attr) = bind_attr else {
            if !checkbox {
                return Err((el.span, "Toggle requires a bind or value attribute"));
            }
            if let Some(attr) = el.attrs.iter().find(|a| a.name.as_str() == "change") {
                return Err((
                    attr.span,
                    "Checkbox change requires a bind or value attribute",
                ));
            }
            let ind = indeterminate.as_deref().unwrap_or("false");
            let (props, enabled_expr) = self.held_props(el, &rest, held, Role::Drawn, env)?;
            let node = props.sent(|props| format!("send(Node::Checkbox {{ checked: false, interactive: false, indeterminate: {ind}, enabled: {enabled_expr}, control: {control_expr}, props: {props} }});"));
            self.scopes[self.cur_scope].visit_body.push_str(&node);
            self.model.controls.push(ControlCode {
                kind: ControlKind::Display,
                dynamic: self.cur_scope != 0,
                code: String::new(),
                submit: String::new(),
            });
            self.site += 1;
            return Ok(());
        };
        let (place, kind, controlled) = self.control_value(el, bind_attr, env)?;
        let handlers = self.change_handlers(el, env, kind)?;
        if kind != Kind::Bool {
            return Err((
                bind_attr.span,
                if checkbox {
                    "Checkbox bind must have type Bool"
                } else {
                    "Toggle bind must have type Bool"
                },
            ));
        }

        let checked = format!("({})", place_code(&place, &self.expressions));
        held.checked = Some(&checked);
        let (props, enabled_expr) = self.held_props(el, &rest, held, Role::Drawn, env)?;
        let target = place_code(&place, &self.expressions);

        if checkbox {
            let ind = indeterminate.as_deref().unwrap_or("false");
            let node = props.sent(|props| format!("send(Node::Checkbox {{ checked: {target}, interactive: true, indeterminate: {ind}, enabled: {enabled_expr}, control: {control_expr}, props: {props} }});"));
            self.scopes[self.cur_scope].visit_body.push_str(&node);
        } else {
            let node = props.sent(|props| format!("send(Node::Toggle {{ checked: {target}, enabled: {enabled_expr}, control: {control_expr}, props: {props} }});"));
            self.scopes[self.cur_scope].visit_body.push_str(&node);
        }

        let mut body = String::new();
        if let Some(d) = &disabled {
            let _ = writeln!(body, "if {d} {{ return None; }}");
        }
        let _ = writeln!(body, "let _payload = !({target});\n{handlers}");
        if !controlled {
            let _ = writeln!(body, "{target} = _payload;\nupdate.changed = true;");
        }

        let (dynamic, code) = self.build_action_code(&body, env);
        self.model.controls.push(ControlCode {
            kind: ControlKind::Toggle,
            dynamic,
            code,
            submit: String::new(),
        });
        self.site += 1;
        Ok(())
    }

    /// One of a group of radio buttons, which are the ones that bind one `var`.
    fn lower_radio(&mut self, el: &'a ElementNode, env: &Bindings<'a>) -> Result<(), Failure> {
        let (mut bind, mut mine, mut disabled) = (None, None, None);
        let mut rest: Vec<&'a Attr> = Vec::new();
        for attr in &el.attrs {
            match (&attr.kind, attr.name.as_str()) {
                (AttrKind::Event { .. }, "change") => {}
                (AttrKind::Prop { .. }, "bind") => bind = Some(attr),
                (AttrKind::Prop { value }, "value") => mine = Some(value),
                (AttrKind::Prop { .. }, "disabled") => {
                    disabled = Some(self.compile_bool_prop(attr, env)?);
                }
                _ => rest.push(attr),
            }
        }
        let (Some(bind), Some(mine)) = (bind, mine) else {
            return Err((el.span, "RadioButton requires a bind and a value attribute"));
        };
        let (place, ty) = self.resolve_bind(bind, env)?;
        let value = self.expressions.compile_in(mine, &env.values, None)?;
        if ty.kind != Kind::Str || value.optional || value.kind != Kind::Str {
            return Err((
                bind.span,
                "a RadioButton binds a Str and has one for its value",
            ));
        }
        let handlers = self.change_handlers(el, env, Kind::Str)?;
        let target = place_code(&place, &self.expressions).to_owned();
        let mine = self.expressions.code(value).to_owned();
        let taken = self.expressions.owned(value).into_owned();
        let picked = format!("(AsRef::<str>::as_ref(&{target}) == AsRef::<str>::as_ref(&{mine}))");

        let control = self.control_id_expr(self.model.controls.len());
        let held = Held {
            number: &control,
            disabled: disabled.as_deref(),
            checked: None,
            mixed: None,
            picked: Some(&picked),
        };
        let (props, enabled) = self.held_props(el, &rest, held, Role::Drawn, env)?;
        // The ones of a group are the ones that bind the same place.
        let node = props.sent(|props| format!("send(Node::Radio {{ picked: {picked}, group: std::ptr::from_ref(&{target}).addr(), enabled: {enabled}, control: {control}, props: {props} }});"));
        self.scopes[self.cur_scope].visit_body.push_str(&node);

        let mut body = String::new();
        if let Some(disabled) = &disabled {
            let _ = writeln!(body, "if {disabled} {{ return None; }}");
        }
        let _ = writeln!(
            body,
            "if {picked} {{ return None; }}\nlet _payload = {taken};\n{handlers}{target} = _payload;\nupdate.changed = true;"
        );
        let (dynamic, code) = self.build_action_code(&body, env);
        self.model.controls.push(ControlCode {
            kind: ControlKind::Toggle,
            dynamic,
            code,
            submit: String::new(),
        });
        self.site += 1;
        Ok(())
    }

    fn lower_slider(&mut self, el: &'a ElementNode, env: &Bindings<'a>) -> Result<(), Failure> {
        let mut bind_attr: Option<&'a Attr> = None;
        let mut disabled: Option<String> = None;
        let mut min_expr: Option<String> = None;
        let mut max_expr: Option<String> = None;
        let mut step_expr: Option<String> = None;
        let mut rest: Vec<&'a Attr> = Vec::new();

        for attr in &el.attrs {
            let name = attr.name.as_str();
            match (&attr.kind, name) {
                (AttrKind::Event { .. }, "change") => {}
                (AttrKind::Prop { .. }, "bind" | "value") => {
                    if bind_attr.is_some() {
                        return Err((attr.span, "duplicate bind/value attribute"));
                    }
                    bind_attr = Some(attr);
                }
                (AttrKind::Prop { .. }, "disabled") => {
                    disabled = Some(self.compile_bool_prop(attr, env)?);
                }
                (AttrKind::Prop { .. }, "min") => {
                    min_expr = Some(self.compile_f64_prop(attr, env)?);
                }
                (AttrKind::Prop { .. }, "max") => {
                    max_expr = Some(self.compile_f64_prop(attr, env)?);
                }
                (AttrKind::Prop { .. }, "step") => {
                    step_expr = Some(self.compile_f64_prop(attr, env)?);
                }
                _ => rest.push(attr),
            }
        }

        let Some(bind_attr) = bind_attr else {
            return Err((el.span, "Slider requires a bind or value attribute"));
        };
        let (place, kind, controlled) = self.control_value(el, bind_attr, env)?;
        let handlers = self.change_handlers(el, env, kind)?;
        let is_int = match kind {
            Kind::Int => true,
            Kind::Float => false,
            _ => return Err((bind_attr.span, "Slider bind must have type Int or Float")),
        };

        let min_code = min_expr.unwrap_or_else(|| "0.0f64".to_owned());
        let max_code = max_expr.unwrap_or_else(|| "1.0f64".to_owned());
        // A step on an `Int` is a whole one at least.
        let step_code = match step_expr {
            Some(step) if is_int => format!("Some(f64::max({step}, 1.0))"),
            Some(step) => format!("Some({step})"),
            None if is_int => "Some(1.0f64)".to_owned(),
            None => "None".to_owned(),
        };
        let id = self.model.controls.len();
        let control_expr = self.control_id_expr(id);
        let held = Held {
            number: &control_expr,
            disabled: disabled.as_deref(),
            checked: None,
            mixed: None,
            picked: None,
        };
        let (props, enabled_expr) = self.held_props(el, &rest, held, Role::Drawn, env)?;
        let target = place_code(&place, &self.expressions);
        let owner = self.scope_child_prefix(self.cur_scope);
        if controlled {
            self.model.has_controlled_sliders = true;
            self.scopes[self.cur_scope].controlled_sliders.push(id);
            let node = props.sent(|props| format!("send(Node::Slider {{ value: _shown, min: {min_code}, max: {max_code}, step: {step_code}, enabled: {enabled_expr}, control: {control_expr}, props: {props} }});"));
            let _ = writeln!(self.scopes[self.cur_scope].visit_body,
                "let _source = ({target}) as f64;
                 let _shown = match {owner}slider_{id}.get() {{
                    Some((old, shown)) if self.pressed_slider == Some({control_expr}) || old == _source => shown,
                    _ => _source,
                 }};
                 {owner}slider_{id}.set(Some((_source, _shown)));
                 {node}");
        } else if is_int {
            let node = props.sent(|props| format!("send(Node::Slider {{ value: ({target}) as f64, min: {min_code}, max: {max_code}, step: {step_code}, enabled: {enabled_expr}, control: {control_expr}, props: {props} }});"));
            self.scopes[self.cur_scope].visit_body.push_str(&node);
        } else {
            let node = props.sent(|props| format!("send(Node::Slider {{ value: {target}, min: {min_code}, max: {max_code}, step: {step_code}, enabled: {enabled_expr}, control: {control_expr}, props: {props} }});"));
            self.scopes[self.cur_scope].visit_body.push_str(&node);
        }

        let mut body = String::new();
        if let Some(d) = &disabled {
            let _ = writeln!(body, "if {d} {{ return None; }}");
        }
        let _ = writeln!(
            body,
            "let _min = {min_code}; let _max = {max_code};
            let _next_f = if _exact {{ _raw.clamp(_min.min(_max), _min.max(_max)) }} else {{ byld_slider_value(_raw, _min, _max, {step_code}) }};"
        );
        body.push_str(if is_int {
            "let _payload = _next_f.round() as i64;\n"
        } else {
            "let _payload = _next_f;\n"
        });
        if controlled {
            let _ = writeln!(
                body,
                "{owner}slider_{id}.set(Some((({target}) as f64, _payload as f64))); update.changed = true;"
            );
        }
        body.push_str(&handlers);
        if !controlled {
            let compare = if is_int {
                "_old != _payload"
            } else {
                "_old.to_bits() != _payload.to_bits()"
            };
            let _ = writeln!(
                body,
                "let _old = {target};\nif {compare} {{ {target} = _payload; update.changed = true; }}"
            );
        }

        let (dynamic, code) = self.build_action_code(&body, env);
        self.model.controls.push(ControlCode {
            kind: ControlKind::Slider,
            dynamic,
            code,
            submit: String::new(),
        });
        self.site += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::aot::compile;
    use crate::edition::Edition;
    use crate::interp::theme::Theme;
    use crate::resolve::{PackageProvider, SourceFile, resolve_program_in};

    fn compile_module(source: &str) -> String {
        struct NoPackages;
        impl PackageProvider for NoPackages {
            fn package_files(
                &mut self,
                _dependent: &str,
                _package: &str,
            ) -> Result<Vec<SourceFile>, String> {
                Ok(Vec::new())
            }
        }
        let program = resolve_program_in(
            vec![SourceFile {
                name: "main.byd".to_owned(),
                source: source.to_owned(),
            }],
            &mut NoPackages,
            Edition::BASELINE,
        );
        match compile(&program, &Theme::byard_base()) {
            Ok(view) => view.module(),
            Err(err) => panic!("aot::compile failed: {err}"),
        }
    }

    #[test]
    fn slider_int_defaults_step_to_one() {
        let code = compile_module("View Main() {\n    var n = 0\n    Slider #[bind: n]\n}\n");
        assert!(code.contains("step: Some(1.0f64),"), "{code}");
    }

    #[test]
    fn slider_int_clamps_step_to_at_least_one() {
        let code =
            compile_module("View Main() {\n    var n = 0\n    Slider #[bind: n, step: 0.25]\n}\n");
        assert!(
            code.contains("step: Some(f64::max(((0.25_f64)), 1.0)),"),
            "{code}"
        );
    }

    #[test]
    fn slider_float_preserves_optional_step() {
        let none_code =
            compile_module("View Main() {\n    var x = 0.0\n    Slider #[bind: x]\n}\n");
        assert!(none_code.contains("step: None,"), "{none_code}");

        let step_code =
            compile_module("View Main() {\n    var x = 0.0\n    Slider #[bind: x, step: 0.4]\n}\n");
        assert!(
            step_code.contains("step: Some(((0.4_f64))),"),
            "{step_code}"
        );
    }
}
