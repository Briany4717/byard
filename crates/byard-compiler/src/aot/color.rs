//! The methods of a colour, which is a number to everything else.

use super::expr::{Expressions, Kind, Scope, ValType, Value};
use super::{Failure, theme};
use crate::Span;
use crate::parser::ast::Arg;

/// A mix of two colours in premultiplied OKLab, as every fade is.
const MIX: &str = r"
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss, clippy::cast_sign_loss, clippy::many_single_char_names)]
fn byld_mix(from: i64, to: i64, t: f32) -> i64 {
    fn channels(hex: i64) -> [f32; 4] {
        let byte = |shift: u32| ((hex >> shift) & 0xFF) as f32 / 255.0;
        let linear = |c: f32| if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        let (r, g, b) = (linear(byte(16)), linear(byte(8)), linear(byte(0)));
        let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        let has_alpha = hex & (1 << 32) != 0 || (hex as u64 & 0xFFFF_FFFF) > 0x00FF_FFFF;
        let alpha = if has_alpha { byte(24) } else { 1.0 };
        [
            (0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s) * alpha,
            (1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s) * alpha,
            (0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s) * alpha,
            alpha,
        ]
    }
    let (from, to) = (channels(from), channels(to));
    let mixed: [f32; 4] = std::array::from_fn(|i| from[i] + (to[i] - from[i]) * t);
    let alpha = (mixed[3].clamp(0.0, 1.0) * 255.0).round() as u8;
    let tag = (1 << 32) | (i64::from(alpha) << 24);
    if alpha == 0 {
        return tag;
    }
    let [light, a, b] = [mixed[0] / mixed[3], mixed[1] / mixed[3], mixed[2] / mixed[3]];
    let l = light + 0.396_337_78 * a + 0.215_803_76 * b;
    let m = light - 0.105_561_346 * a - 0.063_854_17 * b;
    let s = light - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l, m, s) = (l * l * l, m * m * m, s * s * s);
    let byte = |c: f32| {
        let c = if c <= 0.003_130_8 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
        (c.clamp(0.0, 1.0) * 255.0).round() as i64
    };
    tag | (byte(4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s) << 16)
        | (byte(-1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s) << 8)
        | byte(-0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s)
}
";

/// What `mix`, `lighten` and `darken` give: an opaque mix is written as an
/// opaque colour is.
const TOWARDS: &str = r"
#[allow(clippy::cast_possible_truncation)]
fn byld_towards(from: i64, to: i64, amount: f64) -> i64 {
    let mixed = byld_mix(from, to, amount.clamp(0.0, 1.0) as f32);
    if (mixed >> 24) & 0xFF == 0xFF { mixed & 0x00FF_FFFF } else { mixed }
}
";

const ALPHA: &str = r"
#[allow(clippy::cast_possible_truncation)]
fn byld_alpha(color: i64, amount: f64) -> i64 {
    (color & 0x00FF_FFFF) | (((amount.clamp(0.0, 1.0) * 255.0).round() as i64) << 24) | (1 << 32)
}
";

/// Which of the helpers a view calls.
#[derive(Default)]
pub(super) struct Used {
    towards: bool,
    pub(super) alpha: bool,
}

impl Expressions<'_> {
    /// Writes the helpers the view calls. Its theme mixes when a flip fades.
    pub(super) fn emit_colors(&self, themed: bool, out: &mut String) {
        if self.colors.towards || (themed && (theme::fades(self.theme) || self.has_palette())) {
            out.push_str(MIX);
        }
        if self.colors.towards {
            out.push_str(TOWARDS);
        }
        if self.colors.alpha {
            out.push_str(ALPHA);
        }
    }

    /// `color.alpha(0.6)`, `color.mix(other, 0.3)`, `color.lighten(0.2)` and
    /// `color.darken(0.2)`.
    pub(super) fn color_method(
        &mut self,
        base: Value,
        method: &str,
        args: &[Arg],
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Value, Failure> {
        let wrong = (span, "expected a colour and how much of it");
        let (towards, amount) = match (method, args) {
            ("mix", [to, amount]) => {
                let to = self.compile_in(&to.value, scope, Some(ValType::plain(Kind::Int)))?;
                (Some(to), amount)
            }
            ("alpha" | "lighten" | "darken", [amount]) => (None, amount),
            _ => return Err(wrong),
        };
        let float = Some(ValType::plain(Kind::Float));
        let amount = self.compile_in(&amount.value, scope, float)?;
        let amount = self.widen(amount, Some(Kind::Float));
        let is = |value: Value, kind| value.kind == kind && !value.optional;
        if !is(base, Kind::Int)
            || !is(amount, Kind::Float)
            || towards.is_some_and(|to| !is(to, Kind::Int))
        {
            return Err(wrong);
        }
        let (from, amount) = (self.code(base), self.code(amount));
        let text = if method == "alpha" {
            format!("byld_alpha({from}, {amount})")
        } else {
            let to = match towards {
                Some(to) => self.code(to),
                None if method == "lighten" => "0xFF_FFFF",
                None => "0",
            };
            format!("byld_towards({from}, {to}, {amount})")
        };
        if method == "alpha" {
            self.colors.alpha = true;
        } else {
            self.colors.towards = true;
        }
        Ok(self.value(Kind::Int, text))
    }
}
