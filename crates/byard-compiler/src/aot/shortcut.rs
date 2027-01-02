//! `shortcut "mod+s" #[enabled: ..., repeat: ..., keys: ...] => ...`:
//! program-wide keyboard bindings tracked with mount/unmount scope lifecycle.

use byard_core::KeyModifiers;
use std::fmt::Write as _;

use super::expr::Kind;
use super::{Bindings, EffectKind, EffectMeta, Failure, Lower};
use crate::Span;
use crate::parser::ast::{Attr, AttrKind, Expr};

/// Helper emitted into generated views that declare at least one shortcut.
/// Matches `byard_core::KeyModifiers::parse_chord` semantics without adding a
/// runtime crate dependency to standalone generated modules.
pub(super) const HELPERS: &str = r#"
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct ByldShortcut {
    effect: usize,
    token: usize,
}
#[allow(dead_code)]
fn byld_parse_chord(chord: &str) -> Option<(u8, String)> {
    let (head, key) = match chord.rfind('+') {
        Some(i) if i + 1 == chord.len() => (chord[..i].strip_suffix('+').unwrap_or(""), "+"),
        Some(i) => (&chord[..i], &chord[i + 1..]),
        None => ("", chord),
    };
    let mut mods: u8 = 0;
    for part in head.split('+').filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "shift" => mods |= 1,
            "ctrl" | "control" => mods |= 2,
            "alt" | "option" => mods |= 4,
            "meta" | "cmd" | "command" | "super" | "win" => mods |= 8,
            "mod" => {
                if cfg!(target_os = "macos") {
                    mods |= 8;
                } else {
                    mods |= 2;
                }
            }
            _ => return None,
        }
    }
    let name = match key.to_ascii_lowercase().as_str() {
        "left" | "arrowleft" => "ArrowLeft".to_owned(),
        "right" | "arrowright" => "ArrowRight".to_owned(),
        "up" | "arrowup" => "ArrowUp".to_owned(),
        "down" | "arrowdown" => "ArrowDown".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "pageup" | "page_up" => "PageUp".to_owned(),
        "pagedown" | "page_down" => "PageDown".to_owned(),
        "insert" | "ins" => "Insert".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "delete" | "del" => "Delete".to_owned(),
        "enter" | "return" => "Enter".to_owned(),
        "tab" => "Tab".to_owned(),
        "escape" | "esc" => "Escape".to_owned(),
        "space" => " ".to_owned(),
        k if k.len() >= 2
            && k.starts_with('f')
            && k[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) =>
        {
            k.to_ascii_uppercase()
        }
        _ if key.chars().count() == 1 => key.to_owned(),
        _ => return None,
    };
    Some((mods, name))
}
"#;

fn mods_bits(mods: KeyModifiers) -> u8 {
    let mut bits = 0u8;
    if mods.shift {
        bits |= 1;
    }
    if mods.ctrl {
        bits |= 2;
    }
    if mods.alt {
        bits |= 4;
    }
    if mods.meta {
        bits |= 8;
    }
    bits
}

impl<'a> Lower<'a> {
    pub(super) fn lower_shortcut(
        &mut self,
        chord: &'a str,
        chord_span: Span,
        attrs: &'a [Attr],
        action: &'a Expr,
        span: Span,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let parsed = byard_core::KeyChord::parse(chord)
            .map_err(|_| (chord_span, "invalid shortcut chord"))?;
        let mut enabled_code = None;
        let mut repeat_code = None;
        let mut keys_code = None;
        for attr in attrs {
            let AttrKind::Prop { value } = &attr.kind else {
                return Err((attr.span, "unsupported shortcut attribute"));
            };
            match attr.name.as_str() {
                "enabled" => {
                    enabled_code = Some(self.compile_bool_prop(attr, env)?);
                }
                "repeat" => {
                    repeat_code = Some(self.compile_bool_prop(attr, env)?);
                }
                "keys" => {
                    let compiled = self.expressions.compile_in(value, &env.values, None)?;
                    if compiled.kind != Kind::Str || compiled.optional {
                        return Err((value.span(), "expected a string chord"));
                    }
                    keys_code = Some(self.expressions.code(compiled).to_owned());
                }
                _ => {
                    return Err((attr.span, "unsupported shortcut attribute"));
                }
            }
        }
        let written_mods = mods_bits(parsed.mods);
        let written_key = parsed.key;
        let matches = match keys_code {
            Some(keys) => format!(
                "let _raw = &({keys}); let _trimmed = _raw.trim(); if _trimmed.is_empty() {{ return None; }} let (_m,_k)=byld_parse_chord(_trimmed).unwrap_or_else(||({written_mods}u8, String::from({written_key:?}))); if _m!=_mods || _k!=_key {{return None;}}"
            ),
            None => {
                format!("if _mods != {written_mods}u8 || _key != {written_key:?} {{return None;}}")
            }
        };
        let enabled = enabled_code.unwrap_or_else(|| "true".to_owned());
        let repeat = repeat_code.unwrap_or_else(|| "false".to_owned());
        let run = self.handler(action, env)?;
        let body = format!(
            "{matches}
             if !({enabled}) {{ return None; }}\n\
             *_outcome = 1u8;\n\
             if !({repeat}) && _held {{ return Some(()); }}\n\
             *_outcome = 2u8;\n\
             {run}"
        );
        let (_, action_code) = self.build_action_code(&body, env);
        let cur = self.cur_scope;
        let effect = self.model.effects.len();
        self.model.sites.push(("effect", span));
        self.model.effects.push(EffectMeta {
            kind: EffectKind::Shortcut,
            action_code,
            dur_setup: String::new(),
            set_timer_code: String::new(),
        });
        self.scopes[cur].effects.push(effect);
        Ok(())
    }

    /// The effects that declare shortcuts, as a match pattern of their ids.
    /// `None` when the view declares no shortcuts.
    pub(super) fn shortcuts(&self) -> Option<String> {
        let mut pattern = String::new();
        for (id, effect) in self.model.effects.iter().enumerate() {
            if matches!(effect.kind, EffectKind::Shortcut) {
                if !pattern.is_empty() {
                    pattern.push_str(" | ");
                }
                let _ = write!(pattern, "{id}");
            }
        }
        (!pattern.is_empty()).then_some(pattern)
    }
}

#[cfg(test)]
mod tests {
    use crate::aot::compile;
    use crate::edition::Edition;
    use crate::interp::theme::Theme;
    use crate::resolve::{PackageProvider, SourceFile, resolve_program_in};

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

    fn compile_src(source: &str) -> Result<String, String> {
        let program = resolve_program_in(
            vec![SourceFile {
                name: "main.byd".to_owned(),
                source: source.to_owned(),
            }],
            &mut NoPackages,
            Edition::BASELINE,
        );
        compile(&program, &Theme::byard_base()).map(|view| view.module())
    }

    #[test]
    fn compiles_basic_shortcut_declarations() {
        let code = compile_src(
            r#"
View Main() {
    var count = 0

    shortcut "mod+t" => count++
    shortcut "mod+shift+t" => count = 0

    Column #[p: 24, gap: 12, grow: 1] {
        Text("count {count}")
    }
}
"#,
        )
        .expect("basic shortcuts should compile");
        assert!(code.contains("pub fn shortcut(&mut self, mods: u8, key: &str)"));
        assert!(code.contains("pub fn shortcut_key_up(&mut self, key: &str)"));
        assert!(code.contains("pub fn clear_shortcut_held(&mut self)"));
    }

    #[test]
    fn compiles_shortcut_with_enabled_repeat_and_keys() {
        let code = compile_src(
            r#"
View Main() {
    var zoom = 0
    var busy = false
    var findKeys = "mod+j"
    var finding = false
    shortcut "mod+=" #[enabled: !busy] => zoom++
    shortcut "mod+-" #[repeat: true] => zoom--
    shortcut "mod+f" #[keys: findKeys] => finding = true
    Text(finding ? "Finding" : "{zoom}")
}
"#,
        )
        .expect("attributed shortcuts should compile");
        assert!(code.contains("byld_parse_chord"));
        assert!(code.contains("pub fn shortcut(&mut self, mods: u8, key: &str)"));
    }

    #[test]
    fn compiles_shortcut_with_focused_and_chord_capture() {
        let code = compile_src(
            r#"
View Main() {
    var saveKeys = "mod+s"
    var choosing = false
    var saved = 0

    shortcut "mod+s" #[keys: saveKeys] => saved++

    Column #[p: 24, gap: 12] {
        Text("Saved {saved} times with {saveKeys}")
        Box #[
            a11y_role: group, a11y_label: "Keys of Save", p: 8, bg: 0x262634, radius: 8,
            focused: choosing,
            pointer_down => choosing = true,
            chord(c) => { saveKeys = c  choosing = false },
        ] {
            Text(choosing ? "Press the keys" : "Change them") #[color: 0xFFFFFF]
        }
    }
}
"#,
        )
        .expect("chord capture shortcut snippet should compile");
        assert!(code.contains("Event::Chord"));
        assert!(code.contains("focused: Some("));
    }
}
