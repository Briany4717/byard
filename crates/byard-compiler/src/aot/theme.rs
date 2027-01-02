//! The design tokens of the project's theme, which a native view has as
//! numbers: the manifest is read when the view is made, not when it runs.

use byard_core::controls::overlay::SCRIM_ALPHA;

use super::expr::{Expressions, Kind, ValType, Value};
use super::{Bindings, Failure, Lower};
use crate::Span;
use crate::interp::theme::{MotionToken, ShapeToken, Theme};
use crate::symbol::Symbol;
use byard_core::light::Shine;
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
    fn pick(&self, _token: usize, light: i64, dark: i64) -> i64 {
        if self.dark { dark } else { light }
    }
    fn color(&self, _token: usize, light: i64, dark: i64) -> i64 {
        self.pick(_token, light, dark)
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
    fn pick(&self, _token: usize, light: i64, dark: i64) -> i64 {
        if self.dark { dark } else { light }
    }
    fn color(&self, _token: usize, light: i64, dark: i64) -> i64 {
        let (now, mix) = (self.pick(_token, light, dark), self.mix());
        if mix >= 1.0 {
            return now;
        }
        byld_mix(self.pick(_token, dark, light), now, mix * mix * (3.0 - 2.0 * mix))
    }
}
";

/// Whether a flip of the scheme takes time.
pub(super) fn fades(theme: &Theme) -> bool {
    theme.transition_ms > 0
}

/// Writes the type a view keeps its scheme in.
pub(super) fn emit(x: &Expressions<'_>, out: &mut String) {
    let theme = x.theme;
    if x.has_palette() {
        let _ = writeln!(out, "const BYLD_FADE_MS:f32={}.0;", theme.transition_ms);
        out.push_str("const BYLD_TOKENS: &[(&str,[i64;2])] = &[");
        for &token in x.color_names() {
            let colors = pair(theme, token).unwrap_or_default();
            let _ = writeln!(out, "({token:?},{colors:?}),");
        }
        out.push_str("];\n");
        let [light, dark] = x.palette_types.map(|id| match id {
            Some(id) if x.collections.map_type(id).val.kind == Kind::Str => "Str",
            _ => "i64",
        });
        out.push_str(
            &include_str!("palette.in")
                .replace("BYLD_LIGHT_TYPE", light)
                .replace("BYLD_DARK_TYPE", dark),
        );
        return;
    }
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

/// A colour as it is written in Rust.
fn hex(color: i64) -> String {
    match u32::try_from(color) {
        Ok(color) => format!("0x{:04x}_{:04x}", color >> 16, color & 0xffff),
        Err(_) => format!("{color}"),
    }
}

/// Writes what a host asks of a view besides what it draws.
pub(super) fn methods(lower: &Lower<'_>, out: &mut String) {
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
    let code = |token: &str, [light, dark]: Pair, read: &str| {
        if let Some(id) = state {
            let index = lower.expressions.color_names().binary_search(&token).ok();
            if light != dark || (index.is_some() && lower.expressions.has_palette()) {
                let index = index.map_or_else(|| "usize::MAX".to_owned(), |i| i.to_string());
                return format!(
                    "byld_color(self.vars.f{id}.{read}({index},{},{}))",
                    hex(light),
                    hex(dark)
                );
            }
        }
        format!(
            "byld_color({})",
            hex(if theme.active_dark { dark } else { light })
        )
    };
    let background = if pair(theme, "background").is_some() {
        "background"
    } else {
        "surface"
    };
    for (name, token, colors, read) in [
        ("ground", background, ground, "color"),
        ("ink", "onSurface", named("onSurface"), "pick"),
        ("accent", "primary", named("primary"), "pick"),
    ] {
        let color = code(token, colors.unwrap_or_default(), read);
        let _ = writeln!(out, "            {name}: {color},");
    }
    let mark = pair(theme, "onPrimary").map_or_else(
        || "None".to_owned(),
        |colors| format!("Some({})", code("onPrimary", colors, "pick")),
    );
    let _ = writeln!(out, "            on_accent: {mark},");
    let scrim = code("scrim", named("scrim").unwrap_or_default(), "pick");
    let _ = writeln!(
        out,
        "            scrim: {{ let [r, g, b, _] = {scrim}; [r, g, b, {SCRIM_ALPHA:?}] }},"
    );
    let dark = match state {
        Some(id) => format!("self.vars.f{id}.dark"),
        None => theme.active_dark.to_string(),
    };
    let _ = writeln!(out, "            dark: {dark},");
    for (name, shine) in [("light", Shine::Hand), ("aurora", Shine::Aurora)] {
        if !lower.shines.contains(&shine) {
            let _ = writeln!(out, "            {name}: [[0.0; 4]; 5],");
            continue;
        }
        let _ = writeln!(out, "            {name}: [");
        for (i, token) in shine.tokens().into_iter().enumerate() {
            let pair = [false, true].map(|dark| {
                theme
                    .own_color(token, dark)
                    .unwrap_or(shine.colors(dark)[i])
            });
            let _ = writeln!(out, "                {},", code(token, pair, "pick"));
        }
        out.push_str("            ],\n");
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
"
    );
}

impl<'a> Lower<'a> {
    pub(super) fn write_palette(
        &mut self,
        slot: Value,
        dark: bool,
        expr: &'a crate::parser::ast::Expr,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let scheme = usize::from(dark);
        let previous = self.expressions.palette_types[scheme];
        let mut expected = previous;
        if expected.is_none()
            && matches!(expr,crate::parser::ast::Expr::MapLit(items,_) if items.is_empty())
        {
            expected = Some(
                self.expressions
                    .collections
                    .intern_map(ValType::plain(Kind::Str), ValType::plain(Kind::Int)),
            );
        }
        let rhs = self.expressions.compile_in(
            expr,
            &env.values,
            expected.map(|i| ValType::plain(Kind::Map(i))),
        )?;
        let bad = (
            expr.span(),
            "expected a map from token names to colours or text",
        );
        let Kind::Map(id) = rhs.kind else {
            return Err(bad);
        };
        let ty = self.expressions.collections.map_type(id);
        if rhs.optional
            || ty.key != ValType::plain(Kind::Str)
            || ty.val.optional
            || !matches!(ty.val.kind, Kind::Int | Kind::Str)
            || previous.is_some_and(|i| i != id)
        {
            return Err(bad);
        }
        self.expressions.palette_types[scheme] = Some(id);
        let mut code = self.refresh_for(rhs, env, expr.span())?;
        let member = if dark { "dark_colors" } else { "light_colors" };
        code.push_str("{let next=");
        code.push_str(&self.expressions.owned(rhs));
        let place = self.expressions.code(slot);
        let _ = writeln!(
            code,
            "; let theme=&mut {place}; if !theme.{member}.byld_bits(&next) {{theme.{member}=next;theme.revision=theme.revision.wrapping_add(1);update.changed=true;}} }}"
        );
        Ok(code)
    }

    /// `inject Theme as alias`.
    pub(super) fn bind_theme(&mut self, alias: &'a Symbol, env: &mut Bindings<'a>) {
        let state = self.theme_state();
        env.writable.insert(alias);
        self.see(alias, state, env);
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
    pub(super) fn has_palette(&self) -> bool {
        self.palette_types.iter().any(Option::is_some)
    }

    fn color_names(&self) -> &[&str] {
        self.tokens.get_or_init(|| {
            let mut names = self.theme.declared_colors().collect::<Vec<_>>();
            names.sort_unstable();
            names.dedup();
            names
        })
    }

    pub(super) fn token(&mut self, base: Value, token: &str, span: Span) -> Result<Value, Failure> {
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
                let index = usize::from(token == "darkColors");
                let id = self.palette_types[index].ok_or((
                    span,
                    "a native theme map needs a typed write before it is read",
                ))?;
                let field = ["light_colors", "dark_colors"][index];
                return Ok(self.place(Kind::Map(id), format!("({place}).{field}")));
            }
            _ => {}
        }
        if let Some([light, dark]) = pair(theme, token) {
            let index = self
                .color_names()
                .binary_search(&token)
                .map_err(|_| (span, "unknown theme colour"))?;
            let text = format!("({place}).color({index},{light}i64, {dark}i64)");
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
