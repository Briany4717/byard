//! `window`: what a view reads of the window it is in, which its host tells it.

use super::expr::{Expressions, Kind, Value};
use super::{Bindings, Failure, Lower};
use crate::Span;
use crate::symbol::Symbol;
use std::fmt::Write as _;
use std::sync::LazyLock;

/// The name a program reads it by, unless it has a use of its own for it.
static NAME: LazyLock<Symbol> = LazyLock::new(|| Symbol::intern("window"));

pub(super) const WINDOW: &str = r"/// What the host tells a view of the window it is in, in logical pixels.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    /// How wide it is.
    pub width: f64,
    /// How tall it is.
    pub height: f64,
    /// Whether it has the keyboard.
    pub focused: bool,
    /// Whether the system is dark.
    pub system_dark: bool,
    /// Whether the person asked the system for less motion.
    pub reduced_motion: bool,
    /// Space reserved for system controls, in logical pixels, in the order
    /// top, left, bottom, right. Zero when the controls cover no content.
    pub safe_insets: [f64; 4],
}
impl Default for Window {
    fn default() -> Self {
        Self { width: 0.0, height: 0.0, focused: true, system_dark: false, reduced_motion: false, safe_insets: [0.0; 4] }
    }
}
";

/// Which of a window's fields a view reads.
#[derive(Default)]
pub(super) struct Reads {
    fields: [bool; FIELDS.len()],
    safe_insets: bool,
}

const FIELDS: [(&str, Kind); 5] = [
    ("width", Kind::Float),
    ("height", Kind::Float),
    ("focused", Kind::Bool),
    ("system_dark", Kind::Bool),
    ("reduced_motion", Kind::Bool),
];

impl Reads {
    /// Notes that a view reads the field at `at`.
    pub(super) fn read(&mut self, at: usize) {
        self.fields[at] = true;
    }

    fn any(&self) -> bool {
        self.safe_insets || self.fields.contains(&true)
    }
}

impl Expressions<'_> {
    /// `window.<field>`.
    pub(super) fn window_field(
        &mut self,
        base: Value,
        field: &str,
        span: Span,
    ) -> Result<Value, Failure> {
        if field == "safe_insets" {
            self.window.safe_insets = true;
            let edges = ["top", "left", "bottom", "right"];
            let shape = edges.map(|name| (name, Kind::Float, false));
            let (id, _) = self.record_of(&shape, span)?;
            // A declared record of the same shape may order its fields differently.
            let mut code = format!("ByldRec{id} {{ ");
            for (edge, name) in edges.iter().enumerate() {
                let (slot, _) = self
                    .record_field(id, name)
                    .ok_or((span, "missing inset edge"))?;
                let _ = write!(code, "f{slot}: ({}).safe_insets[{edge}], ", self.code(base));
            }
            code.push('}');
            return Ok(self.value(Kind::Record(id), code));
        }
        let Some(at) = FIELDS.iter().position(|(name, _)| *name == field) else {
            return Err((span, "native views are not told this of their window"));
        };
        self.window.read(at);
        let kind = FIELDS[at].1;
        let code = format!("({}).{field}", self.code(base));
        Ok(self.place(kind, code).with_decimal(kind == Kind::Float))
    }
}

impl<'a> Lower<'a> {
    /// Gives a component `window` by its name, which one of its own hides.
    pub(super) fn bind_window(&mut self, env: &mut Bindings<'a>) {
        let own = |name: &Symbol| {
            let name = name.as_str();
            name.strip_prefix(NAME.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        };
        let consts = self.expressions.consts();
        if consts.iter().any(|c| own(&c.name)) {
            return;
        }
        let live = self.expressions.place(Kind::Window, "_rvars.window");
        let init = self.expressions.place(Kind::Window, "_if_window");
        self.see(&NAME, (live, init), env);
    }

    /// Whether a view keeps what it was last told.
    pub(super) fn keeps_window(&self) -> bool {
        self.expressions.window.any() || self.follows_system().is_some()
    }

    /// The state of a theme that follows the system.
    fn follows_system(&self) -> Option<usize> {
        self.model
            .theme
            .filter(|_| self.expressions.theme.follows_system)
    }

    /// Writes the method the host tells of its window with.
    pub(super) fn window_method(&self, unhandled: &str, out: &mut String) {
        out.push_str(
            "    /// Take what is so of the window now. `None` when nothing the view draws or keeps is by it.
    #[allow(unused_mut)]
    pub fn window(&mut self, window: Window) -> Option<Update> {\n",
        );
        if !self.keeps_window() {
            out.push_str("let _ = window;\nNone\n}\n");
            return;
        }
        out.push_str(
            "let was = std::mem::replace(&mut self.vars.window, window);\nlet mut moved = false;\n",
        );
        if self.expressions.window.safe_insets {
            out.push_str("moved |= was.safe_insets != window.safe_insets;\n");
        }
        for ((field, kind), _) in FIELDS
            .iter()
            .zip(self.expressions.window.fields)
            .filter(|(_, read)| *read)
        {
            let bits = if *kind == Kind::Float {
                ".to_bits()"
            } else {
                ""
            };
            let _ = writeln!(out, "moved |= was.{field}{bits} != window.{field}{bits};");
        }
        if let Some(id) = self.follows_system() {
            let _ = writeln!(
                out,
                "if was.system_dark != window.system_dark && self.vars.f{id}.dark != window.system_dark {{ self.vars.f{id}.dark = window.system_dark; moved = true; }}"
            );
        }
        let _ = writeln!(
            out,
            "if !moved {{ return None; }}\nlet mut update = Update {{ changed: true, overflow: None{unhandled} }};"
        );
        if self.has_effects {
            out.push_str("self.settle(&mut update);\n");
        } else if self.model.has_dynamic() {
            out.push_str("self.sync_rows();\n");
        }
        out.push_str("Some(update)\n}\n");
    }
}
use crate::parser::ast::{AttrKind, ElementNode, Expr};

/// A window is an addressable root. Its action id includes the enclosing
/// branch or keyed row token, so titles can change without remounting it.
impl<'a> Lower<'a> {
    pub(super) fn native_window(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        use super::layout::{prop, token};
        if !el.content.is_empty() || el.action.is_some() {
            return Err((el.span, "Window expects attributes and a body"));
        }
        self.model.windows = true;
        let mut setup = String::new();
        let mut close = None;
        for attr in &el.attrs {
            let name = attr.name.as_str();
            match name {
                "title" => {
                    let title = self
                        .expressions
                        .compile_in(prop(attr)?, &env.values, None)?;
                    if title.kind != Kind::Str {
                        return Err((attr.span, "expected a window title"));
                    }
                    let code = self.expressions.code(title);
                    if title.optional {
                        let _ = writeln!(
                            setup,
                            "if let Some(title) = ({code}).as_deref() {{ _spec.title = title.to_owned(); _spec.explicit_title = true; }}"
                        );
                    } else {
                        let _ = writeln!(
                            setup,
                            "_spec.title = ({code}).to_string(); _spec.explicit_title = true;"
                        );
                    }
                }
                "width" | "height" | "min_width" | "min_height" | "max_width" | "max_height" => {
                    let value = self.number(prop(attr)?, env)?;
                    let axis = usize::from(name.ends_with("height"));
                    let (target, value) = if name.starts_with("min_") {
                        ("min_size", format!("Some({value})"))
                    } else if name.starts_with("max_") {
                        ("max_size", format!("Some({value})"))
                    } else {
                        ("size", value)
                    };
                    let _ = writeln!(setup, "_spec.{target}.{axis} = {value};");
                }
                "resizable" | "transparent" | "decorations" => {
                    let value = self.compile_bool_prop(attr, env)?;
                    let _ = writeln!(setup, "_spec.{name} = {value};");
                }
                "titlebar" => {
                    let hidden = self.choose(prop(attr)?, env, &mut |_, e| match token(e) {
                        Some("visible") => Ok("false".into()),
                        Some("hidden") => Ok("true".into()),
                        _ => Err((e.span(), "expected a visible or hidden title bar")),
                    })?;
                    let _ = writeln!(setup, "_spec.hidden = {hidden};");
                }
                "position" | "titlebar_buttons_offset" => {
                    let Expr::Tuple(pair, _) = prop(attr)? else {
                        return Err((attr.span, "expected a pair of coordinates"));
                    };
                    let [x, y] = pair.as_slice() else {
                        return Err((attr.span, "expected two coordinates"));
                    };
                    let x = self.number(&x.value, env)?;
                    let y = self.number(&y.value, env)?;
                    let wrap = if name == "position" { "Some" } else { "" };
                    let _ = writeln!(setup, "_spec.{name} = {wrap}(({x},{y}));");
                }
                "close" => {
                    let AttrKind::Event {
                        action,
                        payload: None,
                    } = &attr.kind
                    else {
                        return Err((attr.span, "close takes an action"));
                    };
                    close = Some(self.handler(action, env)?);
                }
                _ => return Err((attr.span, "unsupported native Window attribute")),
            }
        }
        let id = self.run_by(close.as_deref().unwrap_or(""), env);
        let name = el
            .anchor_name
            .as_ref()
            .map_or_else(|| "None".to_owned(), |n| format!("Some({:?})", n.as_str()));
        let code = &mut self.scopes[self.cur_scope].visit_body;
        let _ = writeln!(
            code,
            "if _active.is_none() {{ let mut _spec = NativeWindow::new({id}, {name}, {}); {setup} _found(_spec); }} else if _active == Some({id}) {{",
            close.is_some()
        );
        self.branch_members(&el.children, &mut env.child(), None, false)?;
        self.scopes[self.cur_scope].visit_body.push_str("}\n");
        Ok(())
    }
}

pub(super) const SPEC: &str = r#"
/// One mounted window. Its key also routes its close action.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeWindow {
    pub key: usize,
    pub name: Option<&'static str>,
    pub title: String,
    pub explicit_title: bool,
    pub size: (f32, f32),
    pub min_size: (Option<f32>,Option<f32>),
    pub max_size: (Option<f32>,Option<f32>),
    pub position: Option<(f32,f32)>,
    pub titlebar_buttons_offset: (f32,f32),
    pub hidden: bool,
    pub resizable: bool,
    pub decorations: bool,
    pub transparent: bool,
    pub handles_close: bool,
}
impl NativeWindow {
    fn new(key: usize, name: Option<&'static str>, handles_close: bool) -> Self {
        Self { key, name, handles_close, title: String::new(), explicit_title:false, size:(1280.0,720.0),
            min_size:(None,None), max_size:(None,None), position:None,
            titlebar_buttons_offset:(0.0,0.0),hidden:false,resizable:true,decorations:true,transparent:false }
    }
}
"#;
