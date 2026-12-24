//! What the colour tokens read right now: the theme's scheme, the colours the
//! program put over it (RFC-0086), and the cross-fade from one look to the next
//! (RFC-0016).

use std::collections::BTreeMap;

use rustc_hash::FxHashMap;

use super::Interpreter;
use super::animation::mix_hex_oklab;
use crate::interp::collections::MapData;
use crate::interp::env::{SignalId, Value};
use crate::interp::theme::{parse_hex, to_camel};
use crate::parser::ast::Expr;
use crate::symbol::Symbol;

/// A colour token as the theme declares it, in the light scheme and the dark.
pub(super) type Declared = [Option<i64>; 2];

/// What every token reads besides the theme's own colours. The bindings made
/// from tokens share it, so none is made again when a colour changes.
#[derive(Default)]
pub(super) struct Painted {
    /// The maps the program wrote, by scheme, as they were last taken.
    written: [Option<MapData>; 2],
    /// The colours in them, of the tokens the theme declares.
    over: [FxHashMap<Symbol, i64>; 2],
    /// What the tokens looked like when the fade under way began. None while
    /// it goes from one scheme to the other, which is what is read then.
    left: Option<FxHashMap<Symbol, i64>>,
}

impl Painted {
    /// The colour of `token` in the scheme `dark`, `mix` of the way there.
    pub(super) fn color(&self, token: &Symbol, own: Declared, dark: bool, mix: f32) -> Option<i64> {
        let look = |dark: bool| {
            let (scheme, other) = (usize::from(dark), usize::from(!dark));
            let over = self.over[scheme].get(token).copied();
            over.or(own[scheme]).or(own[other])
        };
        let now = look(dark)?;
        // At rest this is exactly the colour, not a blend that happens to land
        // on it, so a theme with no transition is byte-identical to one written
        // before this.
        if mix >= 1.0 {
            return Some(now);
        }
        let before = match &self.left {
            Some(left) => left.get(token).copied(),
            None => look(!dark),
        };
        // Smoothstep, which is symmetric about one half: reversing a flip half
        // way through replaces `mix` with `1 - mix`, and the eased value is
        // continuous across that, so a second tap never jumps.
        let t = mix.clamp(0.0, 1.0);
        let eased = t * t * (3.0 - 2.0 * t);
        Some(mix_hex_oklab(before.unwrap_or(now), now, eased))
    }

    /// Whether what the program wrote is still what was taken.
    fn is_current(&self, written: [Option<&MapData>; 2]) -> bool {
        self.written
            .iter()
            .zip(written)
            .all(|(taken, now)| match (taken, now) {
                (Some(taken), Some(now)) => taken.is(now),
                (None, Some(now)) => now.is_empty(),
                (taken, None) => taken.is_none(),
            })
    }
}

fn as_map(value: &Value) -> Option<&MapData> {
    match value {
        Value::Map(map) => Some(map),
        _ => None,
    }
}

/// The colours of `map`, by token. What is no colour is left out.
fn colors(map: &MapData) -> BTreeMap<String, i64> {
    let pairs = map.pairs().iter();
    pairs
        .filter_map(|(token, color)| {
            let Value::Str(token) = token else {
                return None;
            };
            let color = match color {
                Value::Int(rgb) => Some(*rgb).filter(|rgb| (0..=0x00FF_FFFF).contains(rgb)),
                Value::Str(hex) => parse_hex(hex),
                _ => None,
            };
            Some((to_camel(token), color?))
        })
        .collect()
}

impl Interpreter {
    /// Moves the colour tokens' cross-fade on by the time since it last moved,
    /// and restarts it when the scheme has flipped or the program put other
    /// colours over the theme's (RFC-0016 animated token transitions,
    /// RFC-0086).
    ///
    /// One mix for the whole theme rather than one animation per token, still
    /// less one per element: every token is heading from the same look to the
    /// same look, so a single number describes all of them, and a theme with
    /// forty tokens flips for the price of one.
    ///
    /// A flip half way through a transition does not restart from the far end.
    /// The appearance at `mix` is the same colour as the reverse blend at
    /// `1 - mix`, so the mix is simply replaced by that and the picture
    /// continues from where it was. Other colours begin from the picture too,
    /// which is kept for as long as they fade in.
    pub(super) fn advance_theme_mix(&mut self) {
        let (Some(scheme), Some(mix_sig), Some(colors)) =
            (self.theme_scheme, self.theme_mix, self.theme_colors)
        else {
            return;
        };
        let dark = self.ctx.peek_signal(scheme).as_bool().unwrap_or(false);
        let before = self.theme_mix_dark.replace(dark);
        let flipped = before.is_some_and(|before| before != dark);
        if flipped {
            // What reads the theme and not a token follows the scheme as well.
            self.theme.active_dark = dark;
            self.invalidate_retained_layout();
        }
        let written = colors.map(|sig| as_map(self.ctx.peek_signal_ref(sig)));
        let other_colors = !self.theme_painted.borrow().is_current(written);
        // What changes before anything was drawn is no change to who looks, and
        // with no transition configured, or no clock to run one on, it is a cut.
        let fades = self.theme_shown && self.theme.transition_ms > 0 && self.clock_set;
        let from_picture = flipped && self.theme_painted.borrow().left.is_some();
        if other_colors || from_picture {
            let left = fades.then(|| self.picture(before.unwrap_or(dark)));
            if other_colors {
                self.take_theme_colors(colors);
            }
            self.theme_painted.borrow_mut().left = left;
            self.set_theme_mix(mix_sig, if fades { 0.0 } else { 1.0 });
            return;
        }
        if flipped {
            if fades {
                self.set_theme_mix(mix_sig, 1.0 - self.theme_mix_value);
            }
            return;
        }
        if self.theme_mix_value >= 1.0 || self.theme.transition_ms == 0 {
            return;
        }
        let at = self.theme_mix_at.unwrap_or(self.now_ms);
        #[allow(clippy::cast_precision_loss)]
        let step = self.now_ms.saturating_sub(at) as f32 / self.theme.transition_ms as f32;
        self.theme_mix_at = Some(self.now_ms);
        if step <= 0.0 {
            return;
        }
        let mix = (self.theme_mix_value + step).min(1.0);
        if mix >= 1.0 {
            self.theme_painted.borrow_mut().left = None;
        }
        self.set_theme_mix(mix_sig, mix);
    }

    /// Writes the mix, which every colour made from a token follows.
    fn set_theme_mix(&mut self, sig: SignalId, mix: f32) {
        self.theme_mix_value = mix;
        self.theme_mix_at = Some(self.now_ms);
        self.ctx.write_signal(sig, Value::Float(f64::from(mix)));
    }

    /// What every token looks like now, in the scheme `dark`.
    fn picture(&self, dark: bool) -> FxHashMap<Symbol, i64> {
        let painted = self.theme_painted.borrow();
        let tokens = self.theme.declared_colors().map(Symbol::intern);
        tokens
            .filter_map(|token| {
                let own = self.declared_color(token.as_str());
                let color = painted.color(&token, own, dark, self.theme_mix_value)?;
                Some((token, color))
            })
            .collect()
    }

    /// Takes the colours the program wrote as what is over the theme's own.
    fn take_theme_colors(&mut self, sigs: [SignalId; 2]) {
        let written = sigs.map(|sig| as_map(self.ctx.peek_signal_ref(sig)).cloned());
        let [light, dark] = [0, 1].map(|i| written[i].as_ref().map(colors).unwrap_or_default());
        let known = |over: &BTreeMap<String, i64>| {
            // Only what the theme declares can be read by its name, and what is
            // interned stays for good.
            let declared = self.theme.declared_colors();
            declared
                .filter_map(|token| Some((Symbol::intern(token), *over.get(token)?)))
                .collect()
        };
        let over = [known(&light), known(&dark)];
        let mut painted = self.theme_painted.borrow_mut();
        (painted.written, painted.over) = (written, over);
        drop(painted);
        self.theme.put_over(light, dark);
        self.invalidate_retained_layout();
    }

    /// `token` as the theme declares it in each scheme.
    pub(super) fn declared_color(&self, token: &str) -> Declared {
        [false, true].map(|dark| self.theme.own_color(token, dark))
    }

    /// Takes the colours the views wrote as they appeared, before the first
    /// window is drawn, which then opens in them.
    pub(super) fn begin_look(&mut self) {
        if !self.theme_shown {
            self.advance_theme_mix();
        }
    }

    /// The colour behind what the window being drawn holds: the theme's
    /// `background`, or its `surface`, so text that names no colour reads on
    /// it. Nothing behind a panel, a popup or a `transparent` window, which
    /// show what is under them.
    pub(super) fn window_ground(&mut self) -> Option<[f32; 3]> {
        let surfaces = self.surfaces.as_ref();
        let live = surfaces.and_then(|s| s.live.iter().find(|l| l.id == self.current_surface));
        if live.is_some_and(|l| l.spec.transparent || l.panel.is_some() || l.popup.is_some()) {
            return None;
        }
        self.theme_shown = true;
        // Read, not peeked: a flip has to draw this window again even when
        // nothing in it asks for a colour.
        let dark = match self.theme_scheme.map(|sig| self.ctx.read_signal(sig)) {
            Some(value) => value.as_bool().unwrap_or(false),
            None => self.theme.active_dark,
        };
        let mix = match self.theme_mix.map(|sig| self.ctx.read_signal(sig)) {
            #[allow(clippy::cast_possible_truncation)]
            Some(Value::Float(mix)) => mix as f32,
            _ => 1.0,
        };
        let painted = self.theme_painted.borrow();
        let color = ["background", "surface"].into_iter().find_map(|token| {
            let own = self.declared_color(token);
            painted.color(&Symbol::intern(token), own, dark, mix)
        })?;
        let channel = |shift: u32| f32::from(u8::try_from((color >> shift) & 0xFF).unwrap_or(0));
        Some([16, 8, 0].map(|shift| channel(shift) / 255.0))
    }

    /// Whether the colour tokens are part way from one look to the next.
    ///
    /// Asked of the signal's existence first: the fields default to zero, and
    /// an interpreter with no theme reading "zero of the way through" would
    /// keep the runner awake for ever.
    pub(super) fn theme_transitioning(&self) -> bool {
        self.theme_mix.is_some() && self.theme_mix_value < 1.0
    }

    /// The signal behind what a program writes on its theme, or `None` if
    /// `target` is none of it: `theme.dark`, the scheme (RFC-0022 §1), and
    /// `theme.lightColors` and `theme.darkColors`, what is put over each
    /// (RFC-0086).
    pub(super) fn resolve_theme_target(&self, target: &Expr) -> Option<SignalId> {
        let Expr::Member { base, field, .. } = target else {
            return None;
        };
        let Expr::Ident(base_name, _) = base.as_ref() else {
            return None;
        };
        let Some(Value::Theme(scheme)) = self.env.lookup(base_name) else {
            return None;
        };
        match field.as_str() {
            "dark" => Some(*scheme),
            "lightColors" => self.theme_colors.map(|[light, _]| light),
            "darkColors" => self.theme_colors.map(|[_, dark]| dark),
            _ => None,
        }
    }
}
