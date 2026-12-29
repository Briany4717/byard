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
