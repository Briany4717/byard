//! Read the editor's attributes from the current evaluation scope.
use crate::code::render::properties::{Appearance, Properties, Theme};
use crate::interp::{env::Value, eval::Interpreter, intrinsics::SYNTAX_KINDS};
use crate::parser::ast::{Attr, AttrKind, Expr};

struct Expressions<'a> {
    interp: &'a mut Interpreter,
    attrs: &'a [Attr],
}
impl Interpreter {
    pub(super) fn code_appearance(&mut self, attrs: &[Attr], opacity: f32) -> Appearance {
        let theme = Theme {
            primary: self.theme.primary(),
            on_surface: self.theme.on_surface(),
            surface: self.theme.surface(),
        };
        Expressions {
            interp: self,
            attrs,
        }
        .resolve(theme, opacity)
    }
}
impl Expressions<'_> {
    fn list(&mut self, name: &str) -> Option<Value> {
        let value = self.attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop { value } if a.name.as_str() == name => Some(value),
            _ => None,
        })?;
        Some(self.interp.eval_pure(value))
    }
}
impl Properties for Expressions<'_> {
    fn int(&mut self, name: &str) -> Option<i64> {
        self.interp.eval_int_prop(self.attrs, name)
    }
    fn number(&mut self, name: &str) -> Option<f64> {
        self.interp.eval_float_prop(self.attrs, name)
    }
    fn flag(&mut self, name: &str) -> Option<bool> {
        self.interp.eval_bool_prop(self.attrs, name)
    }
    fn string(&mut self, name: &str) -> Option<String> {
        self.interp.eval_str_prop(self.attrs, name)
    }
    fn color(&mut self, name: &str) -> Option<i64> {
        self.interp.eval_color_prop(self.attrs, name)
    }
    /// The word of the attribute `name`: written as one, or a value that is,
    /// so it can be what a person chose. `None` when there is none, and the
    /// default stands.
    fn word(&mut self, name: &str, words: &[&str]) -> Option<usize> {
        let value = self.attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop { value } if a.name.as_str() == name => Some(value),
            _ => None,
        })?;
        let known = |word: &str| words.iter().position(|w| *w == word);
        if let Some(at) = Interpreter::keyword_token(value).and_then(known) {
            return Some(at);
        }
        if let Expr::Ternary { .. } = value {
            let leaf = self.interp.pick_gradient_leaf(value).to_owned();
            if let Some(at) = Interpreter::keyword_token(&leaf).and_then(known) {
                return Some(at);
            }
        }
        match self.interp.eval_pure(value) {
            Value::Str(word) => known(&word),
            _ => None,
        }
    }

    fn syntax(&mut self) -> [Option<i64>; 11] {
        let mut syntax = [None; 11];
        let tuple = self.attrs.iter().find_map(|a| match &a.kind {
            AttrKind::Prop {
                value: Expr::Tuple(args, _),
            } if a.name.as_str() == "syntax" => Some(args),
            _ => None,
        });
        for arg in tuple.into_iter().flatten() {
            let Some(name) = &arg.name else {
                continue;
            };
            let Some(i) = SYNTAX_KINDS.iter().position(|k| *k == name.as_str()) else {
                continue;
            };
            syntax[i] = self.interp.eval_color_expr(&arg.value);
        }
        syntax
    }
    fn integers<T>(&mut self, name: &str, map: impl Fn(i64) -> T) -> Vec<T> {
        match self.list(name) {
            Some(Value::List(items)) => items.iter().filter_map(Value::as_int).map(map).collect(),
            _ => Vec::new(),
        }
    }
    fn marks(&mut self, mut visit: impl FnMut(&str)) {
        if let Some(Value::List(items)) = self.list("scrollbar_marks") {
            for item in &items {
                if let Value::Str(word) = item {
                    visit(word);
                }
            }
        }
    }
}
