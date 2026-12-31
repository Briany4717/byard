//! Lower the editor as a typed document leaf with the usual layout and focus target.
use super::{
    Bindings, Failure, Lower,
    expr::{ElemKind, Kind, ValType},
    layout::{Role, prop, token},
};
use crate::parser::ast::{AttrKind, ElementNode, Expr};
use byard_core::syntax::{
    CARET_SHAPES, MARKS, SCROLL_PAST, SCROLLBAR_SHOWN, WHITESPACE, WRAP_INDENT, WRAP_LINES,
};
use std::fmt::Write as _;

fn keywords(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "caret_shape" => CARET_SHAPES,
        "marks" => MARKS,
        "scroll_past" => SCROLL_PAST,
        "scrollbar_shown" => SCROLLBAR_SHOWN,
        "whitespace" => WHITESPACE,
        "wrap_indent" => WRAP_INDENT,
        "wrap_lines" => WRAP_LINES,
        _ => return None,
    })
}

fn event_fields(event: &str) -> Option<&'static [(&'static str, Kind)]> {
    use Kind::{Bool, Float, Int, Str};
    Some(match event {
        "caret" => &[
            ("line", Int),
            ("column", Int),
            ("offset", Int),
            ("selected", Int),
            ("word", Str),
            ("before", Str),
            ("x", Float),
            ("y", Float),
            ("height", Float),
        ],
        "change" => &[("version", Int), ("modified", Bool)],
        "scroll" => &[
            ("x", Float),
            ("y", Float),
            ("line", Int),
            ("gutter", Float),
            ("tops", Kind::List(ElemKind::FLOAT)),
        ],
        "hover_at" => &[
            ("line", Int),
            ("column", Int),
            ("offset", Int),
            ("x", Float),
            ("y", Float),
            ("message", Str),
            ("severity", Str),
        ],
        "navigate" => &[("line", Int), ("column", Int), ("offset", Int)],
        "gutter_tap" => &[("line", Int)],
        "zoom" => &[("", Int)],
        "key_down" | "text_input" => &[("", Str)],
        _ => return None,
    })
}

impl<'a> Lower<'a> {
    fn editor_string(&mut self, expr: &'a Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        let v = self
            .expressions
            .compile_in(expr, &env.values, Some(ValType::plain(Kind::Str)))?;
        if v.kind != Kind::Str || v.optional {
            return Err((expr.span(), "expected an editor string"));
        }
        Ok(format!("({}).to_string()", self.expressions.code(v)))
    }

    fn editor_value(
        &mut self,
        name: &str,
        expr: &'a Expr,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        if let Some(words) = keywords(name) {
            let word = self.choose(expr, env, &mut |this, e| {
                if let Some(literal) = token(e).filter(|word| words.contains(word)) {
                    return Ok(format!("{literal:?}.to_owned()"));
                }
                this.editor_string(e, env)
            })?;
            return Ok(format!("PlatformProp::Str({word})"));
        }
        match name {
            "syntax" => {
                let Expr::Tuple(args, _) = expr else {
                    return Err((expr.span(), "expected named syntax colours"));
                };
                let mut fields = String::new();
                for arg in args {
                    let Some(key) = &arg.name else {
                        return Err((arg.span, "expected a syntax name"));
                    };
                    let value = self.packed(&arg.value, None, env)?;
                    let _ = write!(
                        fields,
                        "({:?}.into(),PlatformProp::Int({value})),",
                        key.as_str()
                    );
                }
                return Ok(format!("PlatformProp::Record(vec![{fields}])"));
            }
            "color" | "gutter" | "gutter_active" | "gutter_line" | "current_line" | "guides"
            | "guide_active" | "whitespace_color" | "ruler_color" | "same" | "selection"
            | "caret_color" | "found" | "found_current" | "error_color" | "warning_color"
            | "info_color" | "sticky_bg" | "scrollbar" => {
                return Ok(format!(
                    "PlatformProp::Int({})",
                    self.packed(expr, None, env)?
                ));
            }
            _ => (),
        }
        let expected = match name {
            "guide_colors" | "bracket_colors" | "rulers" | "place_lines" => Some(ElemKind::INT),
            "scrollbar_marks" => Some(ElemKind::STR),
            _ => None,
        };
        let v = self.expressions.compile_in(
            expr,
            &env.values,
            expected.map(|k| ValType::plain(Kind::List(k))),
        )?;
        let code = self.expressions.code(v);
        if v.optional {
            return Err((expr.span(), "optional editor preference"));
        }
        Ok(match v.kind {
            Kind::Bool => format!("PlatformProp::Bool({code})"),
            Kind::Str => format!("PlatformProp::Str(({code}).to_string())"),
            Kind::Int => format!("PlatformProp::Int({code})"),
            Kind::Float => format!("PlatformProp::Float({code})"),
            Kind::List(ElemKind::INT) => format!(
                "PlatformProp::List(({code}).iter().copied().map(PlatformProp::Int).collect())"
            ),
            Kind::List(ElemKind::STR) => format!(
                "PlatformProp::List(({code}).iter().map(|s| PlatformProp::Str(s.to_string())).collect())"
            ),
            _ => return Err((expr.span(), "unsupported editor preference type")),
        })
    }

    pub(super) fn code_editor(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        if !el.children.is_empty() || !el.content.is_empty() || el.action.is_some() {
            return Err((el.span, "expected a code editor leaf"));
        }
        let mut attrs = Vec::new();
        let mut events = String::new();
        let mut values = String::new();
        let mut document = None;
        let mut height = "None".to_owned();
        let mut font = "None".to_owned();
        for attr in &el.attrs {
            let name = attr.name.as_str();
            if let AttrKind::Event { payload, action } = &attr.kind
                && let Some(fields) = event_fields(name)
            {
                let id = self.platform_handler(payload.as_ref(), action, env, Some(fields))?;
                let _ = write!(events, "({name:?},{id}),");
                self.model.platform_events = true;
                continue;
            }
            if !matches!(attr.kind, AttrKind::Prop { .. }) {
                attrs.push(attr);
                continue;
            }
            match name {
                "document" => document = Some(self.editor_string(prop(attr)?, env)?),
                "line_height" => height = format!("Some({})", self.number(prop(attr)?, env)?),
                "font" => {
                    let expr = prop(attr)?;
                    if token(expr).is_some_and(|n| self.font_slot(n).is_some()) {
                        attrs.push(attr);
                    } else {
                        font = format!("Some({})", self.editor_string(expr, env)?);
                    }
                }
                "color" | "syntax" | "gutter" | "gutter_active" | "gutter_line"
                | "current_line" | "guides" | "guide_active" | "whitespace_color"
                | "ruler_color" | "same" | "selection" | "caret_color" | "found"
                | "found_current" | "error_color" | "warning_color" | "info_color"
                | "sticky_bg" | "scrollbar" | "read_only" | "line_numbers" | "relative_numbers"
                | "number_digits" | "gutter_space" | "caret_blink" | "caret_glide"
                | "guide_width" | "guide_active_width" | "guide_colors" | "bracket_colors"
                | "space_mark" | "tab_mark" | "rulers" | "selection_radius" | "minimap"
                | "mark_text" | "drag_text" | "margin_lines" | "margin_columns"
                | "scroll_speed" | "scroll_speed_alt" | "scrollbar_marks" | "wrap_column"
                | "place_lines" | "sticky_lines" | "completing" => {
                    let value = self.editor_value(name, prop(attr)?, env)?;
                    let _ = write!(values, "({name:?},{value}),");
                }
                _ if keywords(name).is_some() => {
                    let value = self.editor_value(name, prop(attr)?, env)?;
                    let _ = write!(values, "({name:?},{value}),");
                }
                _ => attrs.push(attr),
            }
        }
        let document = document.ok_or((el.span, "missing editor document"))?;
        let parts = self.parts_of(el, &attrs, None, env)?;
        let id = parts.id.ok_or((el.span, "missing editor identity"))?;
        let props = self.props_in(&parts.rest, &parts.states, Role::Drawn, el, env)?;
        let node = props.sent(|p|format!("send(Node::CodeEditor {{ id: {id}, document: {document}, font: {font}, events: vec![{events}], line_height: {height}, values: vec![{values}], props: {p} }});"));
        let visit = &mut self.scopes[self.cur_scope].visit_body;
        visit.push_str(&parts.before);
        visit.push_str(&node);
        self.model.code_editor = true;
        Ok(())
    }
}
