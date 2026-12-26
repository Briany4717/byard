//! The design tokens of the project's theme, which a native view has as
//! numbers: the manifest is read when the view is made, not when it runs.

use super::expr::{Expressions, Kind, Value};
use super::{Bindings, Failure, Lower};
use crate::Span;
use crate::interp::theme::{MotionToken, ShapeToken, Theme};
use crate::symbol::Symbol;
use std::fmt::Write as _;

/// A colour in the light scheme and in the dark one.
type Pair = [i64; 2];

/// What a view keeps of its theme while it runs, when a flip is a cut.
const CUT: &str = r"
/// The scheme that is on.
struct ByldTheme {
    dark: bool,
}
#[allow(dead_code)]
impl ByldTheme {
    fn new(dark: bool) -> Self {
        Self { dark }
    }
    fn pick(&self, light: i64, dark: i64) -> i64 {
        if self.dark { dark } else { light }
    }
    fn color(&self, light: i64, dark: i64) -> i64 {
        self.pick(light, dark)
    }
}
";

/// The same when a flip cross-fades every colour, as one picture.
const FADE: &str = r"
/// The scheme that is on, and how far the colours are on the way to it.
struct ByldTheme {
    dark: bool,
    /// The scheme last drawn, with the time and the mix it was drawn at.
    drawn: std::cell::Cell<Option<(bool, u64, f32)>>,
}
#[allow(dead_code)]
impl ByldTheme {
    fn new(dark: bool) -> Self {
        Self { dark, drawn: std::cell::Cell::new(None) }
    }
    fn mix(&self) -> f32 {
        self.drawn.get().map_or(1.0, |(_, _, mix)| mix)
    }
    /// Moves the fade on to `now`. What flips before anything was drawn is a
    /// cut, and a flip half way through goes back from where it was.
    #[allow(clippy::cast_precision_loss)]
    fn draw(&self, now: u64) {
        let mix = match self.drawn.get() {
            None => 1.0,
            Some((dark, _, mix)) if dark != self.dark => 1.0 - mix,
            Some((_, at, mix)) if mix < 1.0 => {
                (mix + now.saturating_sub(at) as f32 / BYLD_FADE_MS).min(1.0)
            }
            Some((_, _, mix)) => mix,
        };
        self.drawn.set(Some((self.dark, now, mix)));
    }
    fn pick(&self, light: i64, dark: i64) -> i64 {
        if self.dark { dark } else { light }
    }
    fn color(&self, light: i64, dark: i64) -> i64 {
        let (now, mix) = (self.pick(light, dark), self.mix());
        if mix >= 1.0 {
            return now;
        }
        byld_mix(self.pick(dark, light), now, mix * mix * (3.0 - 2.0 * mix))
    }
}
";

/// Whether a flip of the scheme takes time.
pub(super) fn fades(theme: &Theme) -> bool {
    theme.transition_ms > 0
}

/// Writes the type a view keeps its scheme in.
pub(super) fn emit(theme: &Theme, out: &mut String) {
    if fades(theme) {
        let _ = writeln!(out, "const BYLD_FADE_MS: f32 = {}.0;", theme.transition_ms);
        out.push_str(FADE);
    } else {
        out.push_str(CUT);
    }
}

/// `token` in each scheme, one standing in for the other where only it has it.
fn pair(theme: &Theme, token: &str) -> Option<Pair> {
    let [light, dark] = [false, true].map(|dark| theme.own_color(token, dark));
    Some([light.or(dark)?, dark.or(light)?])
}

/// Writes what a host asks of a view besides what it draws.
pub(super) fn methods(lower: &Lower<'_>, unhandled: &str, out: &mut String) {
    let theme = lower.expressions.theme;
    let state = lower.model.theme;
    // A theme that names one of these colours nowhere has the engine's own.
    let base = Theme::byard_base();
    let named = |token: &str| pair(theme, token).or_else(|| pair(&base, token));
    let ground = pair(theme, "background").or_else(|| named("surface"));
    out.push_str(
        "    /// What a host paints with where the program names no colour.\n    #[must_use]\n    \
         pub fn look(&self) -> Look {\n        Look {\n",
    );
    for (name, colors, read) in [
        ("ground", ground, "color"),
        ("ink", named("onSurface"), "pick"),
        ("accent", named("primary"), "pick"),
    ] {
        let [light, dark] = colors.unwrap_or_default();
        let code = match state {
            Some(id) if light != dark => {
                format!("self.vars.f{id}.{read}({light}i64, {dark}i64)")
            }
            _ => format!("{}i64", if theme.active_dark { dark } else { light }),
        };
        let _ = writeln!(out, "            {name}: byld_color({code}),");
    }
    out.push_str("        }\n    }\n");
    let moving = match state.filter(|_| fades(theme)) {
        Some(id) => format!("self.vars.f{id}.mix() < 1.0"),
        None => "false".to_owned(),
    };
    let _ = write!(
        out,
        "    /// Whether what was last drawn is on its way somewhere: draw it again at the next frame.
    #[must_use]
    pub fn animates(&self) -> bool {{ {moving} }}
    /// Take whether the system is dark, which a theme that follows it takes over.
    #[allow(unused_mut)]
    pub fn system_scheme(&mut self, dark: bool) -> Option<Update> {{
"
    );
    match state.filter(|_| theme.follows_system) {
        Some(id) => {
            let _ = writeln!(
                out,
                "if self.vars.f{id}.dark == dark {{ return None; }}\nself.vars.f{id}.dark = dark;\nlet mut update = Update {{ changed: true, overflow: None{unhandled} }};"
            );
            if lower.has_effects {
                out.push_str("self.settle(&mut update);\n");
            } else if lower.model.has_dynamic() {
                out.push_str("self.sync_rows();\n");
            }
            out.push_str("Some(update)\n");
        }
        None => out.push_str("let _ = dark;\nNone\n"),
    }
    out.push_str("}\n");
}

impl<'a> Lower<'a> {
    /// `inject Theme as alias`.
    pub(super) fn bind_theme(&mut self, alias: &'a Symbol, env: &mut Bindings<'a>) {
        let (live, init) = self.theme_state();
        env.writable.insert(alias);
        env.values.insert(alias, live);
        env.init_values.insert(alias, init);
    }

    /// Where the view keeps its scheme, and where while it mounts.
    pub(super) fn theme_state(&mut self) -> (Value, Value) {
        if let Some(state) = self.theme {
            return state;
        }
        let id = self.model.fields.len();
        let local = format!("_if_{id}");
        let dark = self.expressions.theme.active_dark;
        let _ = writeln!(
            self.scopes[0].init_stmts,
            "let {local} = ByldTheme::new({dark});"
        );
        let ty = self.expressions.rust_type(Kind::Theme);
        self.model.fields.push((format!("f{id}"), ty, local));
        self.model.theme = Some(id);
        let live = self.expressions.place(Kind::Theme, format!("_rvars.f{id}"));
        let init = self.expressions.place(Kind::Theme, format!("_if_{id}"));
        *self.theme.insert((live, init))
    }
}

impl Expressions<'_> {
    /// `t.token`, for the theme at `base`.
    pub(super) fn token(
        &mut self,
        base: Value,
        token: &str,
        span: Span,
    ) -> Result<Value, Failure> {
        let theme = self.theme;
        let place = self.code(base).to_owned();
        match token {
            "dark" => return Ok(self.place(Kind::Bool, format!("({place}).dark"))),
            "mode" => {
                let text =
                    format!("Str::Borrowed(if ({place}).dark {{ \"dark\" }} else {{ \"light\" }})");
                return Ok(self.value(Kind::Str, text));
            }
            "lightColors" | "darkColors" => {
                return Err((
                    span,
                    "colours a program puts over its theme are not supported in native views",
                ));
            }
            _ => {}
        }
        if let Some([light, dark]) = pair(theme, token) {
            let text = if light == dark {
                format!("{light}i64")
            } else {
                format!("({place}).color({light}i64, {dark}i64)")
            };
            return Ok(self.value(Kind::Int, text));
        }
        #[allow(clippy::cast_possible_truncation)]
        let number = if let Some(size) = theme.typo_size(token) {
            size as i64
        } else if let Some(shape) = theme.shape(token) {
            match shape {
                ShapeToken::Uniform(radius) => radius.round() as i64,
                ShapeToken::Corners(_) => {
                    return Err((
                        span,
                        "a shape with a radius for each corner goes in a `radius` by itself",
                    ));
                }
            }
        } else {
            match theme.motion(token) {
                Some(MotionToken::Duration(ms)) => i64::from(ms),
                Some(MotionToken::Spring { .. }) => {
                    return Err((span, "a curve goes after `with`"));
                }
                None => {
                    self.reason = Some(format!("the theme has no token `{token}`"));
                    return Err((span, "the theme has no such token"));
                }
            }
        };
        Ok(self.value(Kind::Int, format!("{number}i64")))
    }
}
