//! The program-wide shortcut table (RFC-0071 §2).
//!
//! Mounted `shortcut` members are kept in one table keyed by chord, so a key
//! press costs one hash lookup rather than a walk of the view tree. Each entry
//! is an effect index; the stack for a chord is in mount order, so the last
//! mounted (innermost) entry that is still enabled is the one that runs.
//!
//! Mounting *is* registering: a shortcut has no mount action of its own, and
//! [`Interpreter::shortcut_mounted`] / [`Interpreter::shortcut_unmounted`] are
//! called from the structural effect settle that already decides liveness for
//! timers and lifecycle effects. Nothing is built until the first one mounts,
//! so a program that declares none pays one `Option` test per key press.

use std::collections::{HashMap, HashSet};

use byard_core::{KeyChord, KeyModifiers};

use super::Interpreter;
use super::controller::EffectKind;
use crate::interp::env::Value;
use crate::interp::reactive::ScopeId;

/// One program's mounted shortcuts, by chord.
#[derive(Default)]
pub(super) struct ShortcutTable {
    /// Modifiers, then key, to the effect indices in mount order.
    by_mods: HashMap<KeyModifiers, HashMap<String, Vec<usize>>>,
    /// The keys held since their last key up, so a `repeat: false` shortcut
    /// fires once however many repeats the platform sends. By key alone, not
    /// by chord: a modifier released before the key would otherwise leave the
    /// chord held forever.
    held: HashSet<String>,
    /// The mounted ones whose chord the app says (`keys:`), each with the one it
    /// is under now: none when it was given up.
    chosen: Vec<(usize, Option<KeyChord>)>,
}

impl ShortcutTable {
    /// Whether no shortcut is mounted, so the table can be dropped again.
    fn is_empty(&self) -> bool {
        self.by_mods.is_empty() && self.chosen.is_empty()
    }

    fn insert(&mut self, index: usize, chord: &KeyChord) {
        self.by_mods
            .entry(chord.mods)
            .or_default()
            .entry(chord.key.clone())
            .or_default()
            .push(index);
    }

    fn remove(&mut self, index: usize, chord: &KeyChord) {
        let Some(keys) = self.by_mods.get_mut(&chord.mods) else {
            return;
        };
        if let Some(stack) = keys.get_mut(&chord.key) {
            stack.retain(|&i| i != index);
            if stack.is_empty() {
                keys.remove(&chord.key);
            }
        }
        if keys.is_empty() {
            self.by_mods.remove(&chord.mods);
        }
    }

    /// The entries for a press, outermost first.
    fn stack(&self, mods: KeyModifiers, key: &str) -> Option<&[usize]> {
        self.by_mods
            .get(&mods)
            .and_then(|keys| keys.get(key))
            .map(Vec::as_slice)
    }

    fn is_held(&self, key: &str) -> bool {
        self.held.contains(key)
    }

    fn mark_held(&mut self, key: &str) {
        self.held.insert(key.to_string());
    }

    fn release(&mut self, key: &str) {
        self.held.remove(key);
    }

    fn clear_held(&mut self) {
        self.held.clear();
    }
}

impl Interpreter {
    /// Whether any shortcut is mounted. False, and nothing allocated, for a
    /// program that declares none.
    #[must_use]
    pub fn has_shortcut_table(&self) -> bool {
        self.shortcuts.is_some()
    }

    /// The chords of the mounted shortcuts, each once, sorted as a menu lists
    /// them. This is what a menu bar reads to show an item's chord, and it is
    /// the same [`KeyChord`] a press is looked up by, so the two cannot
    /// disagree.
    #[must_use]
    pub fn active_shortcuts(&self) -> Vec<KeyChord> {
        let Some(table) = &self.shortcuts else {
            return Vec::new();
        };
        let mut chords: Vec<KeyChord> = table
            .by_mods
            .iter()
            .flat_map(|(mods, keys)| {
                keys.keys().map(|key| KeyChord {
                    mods: *mods,
                    key: key.clone(),
                })
            })
            .collect();
        chords.sort_by_key(KeyChord::label);
        chords
    }

    /// The chord of effect `index` when it is a shortcut, or a menu item that
    /// also binds one (RFC-0071 §3: a `MenuItem`'s `shortcut` is the same
    /// binding, so it fires with the menu closed), and the memo of its `keys:`.
    fn shortcut_chord(&self, index: usize) -> Option<(&KeyChord, Option<ScopeId>)> {
        match self.bridge.effects.get(index).map(|slot| &slot.kind) {
            Some(EffectKind::Shortcut { chord, keys, .. }) => Some((chord, *keys)),
            Some(EffectKind::MenuCommand {
                chord: Some(chord), ..
            }) => Some((chord, None)),
            _ => None,
        }
    }

    /// The chord effect `index` answers to now: the one its `keys:` says, none
    /// when that is empty, and the one it is written with when it has no `keys:`
    /// or they are no chord, as in a file a person got wrong.
    fn chord_now(&mut self, index: usize) -> Option<KeyChord> {
        let (written, keys) = self.shortcut_chord(index)?;
        let written = written.to_owned();
        let Some(Value::Str(said)) = keys.map(|memo| self.ctx.read_memo(memo)) else {
            return Some(written);
        };
        let said = said.trim();
        (!said.is_empty()).then(|| KeyChord::parse(said).unwrap_or(written))
    }

    /// A shortcut's scope mounted: its chord becomes active.
    pub(super) fn shortcut_mounted(&mut self, index: usize) {
        let Some((_, keys)) = self.shortcut_chord(index) else {
            return;
        };
        let chord = self.chord_now(index);
        let table = self.shortcuts.get_or_insert_with(ShortcutTable::default);
        if let Some(chord) = &chord {
            table.insert(index, chord);
        }
        if keys.is_some() {
            table.chosen.push((index, chord));
        }
    }

    /// A shortcut's scope unmounted (or its node was retired): its chord stops
    /// being active, and the table goes away again with the last one.
    pub(super) fn shortcut_unmounted(&mut self, index: usize) {
        let Some((written, _)) = self.shortcut_chord(index) else {
            return;
        };
        let written = written.to_owned();
        let Some(table) = self.shortcuts.as_mut() else {
            return;
        };
        let chosen = table.chosen.iter().position(|(i, _)| *i == index);
        let under = match chosen {
            Some(at) => table.chosen.swap_remove(at).1,
            None => Some(written),
        };
        if let Some(chord) = under {
            table.remove(index, &chord);
        }
        if table.is_empty() {
            self.shortcuts = None;
        }
    }

    /// Puts each shortcut whose `keys:` changed under the chord they say now.
    /// Looked at when a key is pressed: until then nobody can tell.
    fn follow_chosen_keys(&mut self) {
        let Some(table) = self.shortcuts.as_mut() else {
            return;
        };
        let mut chosen = std::mem::take(&mut table.chosen);
        for (index, under) in &mut chosen {
            let now = self.chord_now(*index);
            if now == *under {
                continue;
            }
            let was = std::mem::replace(under, now);
            if let Some(table) = self.shortcuts.as_mut() {
                if let Some(was) = &was {
                    table.remove(*index, was);
                }
                if let Some(now) = under.as_ref() {
                    table.insert(*index, now);
                }
            }
        }
        if let Some(table) = self.shortcuts.as_mut() {
            table.chosen = chosen;
        }
    }

    /// A key the focused element did not handle: runs the innermost mounted,
    /// enabled shortcut for it. Returns whether one took the key.
    pub(super) fn fire_shortcut(&mut self, mods: KeyModifiers, key: &str) -> bool {
        self.follow_chosen_keys();
        let Some(candidates) = self
            .shortcuts
            .as_ref()
            .and_then(|table| table.stack(mods, key))
            .map(|stack| stack.iter().rev().copied().collect::<Vec<usize>>())
        else {
            return false;
        };
        for index in candidates {
            let Some((mounted, enabled, repeat)) =
                self.bridge
                    .effects
                    .get(index)
                    .and_then(|slot| match &slot.kind {
                        EffectKind::Shortcut {
                            enabled, repeat, ..
                        } => Some((slot.mounted, *enabled, *repeat)),
                        // A menu item's chord is a shortcut too, never
                        // repeating: a held menu command fires once.
                        EffectKind::MenuCommand { enabled, .. } => {
                            Some((slot.mounted, *enabled, false))
                        }
                        _ => None,
                    })
            else {
                continue;
            };
            if !mounted {
                continue;
            }
            let on =
                enabled.is_none_or(|memo| matches!(self.ctx.read_memo(memo), Value::Bool(true)));
            if !on {
                continue;
            }
            if !repeat && self.shortcuts.as_ref().is_some_and(|t| t.is_held(key)) {
                // The repeats of a press that already fired: swallowed, not
                // handed to an outer shortcut of the same chord.
                return true;
            }
            let action = std::rc::Rc::clone(&self.bridge.effects[index].action);
            self.bridge.running_effect.set(Some(index));
            if let Some(run) = action.borrow_mut().ok.as_mut() {
                run(&mut self.ctx, None);
            }
            self.bridge.running_effect.set(None);
            if let Some(table) = self.shortcuts.as_mut() {
                table.mark_held(key);
            }
            return true;
        }
        false
    }

    /// The key was let go: a held chord is fresh again on the next press.
    pub(super) fn shortcut_key_up(&mut self, key: &str) {
        if let Some(table) = self.shortcuts.as_mut() {
            table.release(key);
        }
    }

    /// The window lost the keyboard while a key was held: no key up will come,
    /// so nothing may stay held.
    pub(super) fn clear_shortcut_held(&mut self) {
        if let Some(table) = self.shortcuts.as_mut() {
            table.clear_held();
        }
    }
}
