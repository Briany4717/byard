//! Input shared by editor views. The host owns focus, callbacks and blinking.
use super::{Geom, content_size, look::Feel};
use crate::code::{Buffer, Document, Keymap, Outcome};
use byard_core::{Clipboard, KeyModifiers};

impl Feel {
    fn popup_key(self, key: &str) -> bool {
        self.completing
            && matches!(
                key,
                "ArrowUp" | "ArrowDown" | "PageUp" | "PageDown" | "Enter" | "Tab" | "Escape"
            )
    }

    #[must_use]
    pub fn claims(self, key: &str, mods: KeyModifiers) -> bool {
        !self.popup_key(key) && Buffer::claims(key, mods, Keymap::here())
    }

    /// Only accepted text is forwarded to the application's text handler.
    pub fn text_input(
        self,
        doc: &Document,
        text: &str,
        mods: KeyModifiers,
        now: u64,
    ) -> Option<Outcome> {
        if self.read_only || Keymap::here().is_shortcut(mods) || text.chars().any(char::is_control)
        {
            return None;
        }
        Some(doc.update_in_view(|b| b.type_text(text, now)))
    }

    /// The host still forwards key presses to the application's key handler.
    pub fn key_down(
        self,
        doc: &Document,
        key: &str,
        mods: KeyModifiers,
        clipboard: &mut dyn Clipboard,
        now: u64,
        page: usize,
    ) -> Outcome {
        let map = Keymap::here();
        if self.popup_key(key) || (self.read_only && !read_only_key(key, map.is_shortcut(mods))) {
            return Outcome::None;
        }
        doc.update_in_view(|b| b.key(key, mods, map, clipboard, now, page))
    }
}

// New editing commands must never become available in read-only views by default.
fn read_only_key(key: &str, shortcut: bool) -> bool {
    matches!(
        key,
        "ArrowLeft"
            | "ArrowRight"
            | "ArrowUp"
            | "ArrowDown"
            | "Home"
            | "End"
            | "PageUp"
            | "PageDown"
    ) || (shortcut && matches!(key, "a" | "A" | "c" | "C"))
}

impl Geom {
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn page_lines(&self) -> usize {
        (self.view_h / self.line_h).floor().max(1.0) as usize
    }

    /// Return whether the document consumed this wheel motion.
    pub fn scroll_by(&self, doc: &Document, (dx, dy): (f32, f32), alt: bool) -> bool {
        let speed = if alt {
            self.feel.speed_alt
        } else {
            self.feel.speed
        };
        doc.update_in_view(|b| {
            let content = content_size(b, self);
            let before = b.scroll();
            let x = (before.0 - dx * speed).clamp(0.0, (content.0 - self.view_w).max(0.0));
            let y = (before.1 - dy * speed).clamp(0.0, (content.1 - self.view_h).max(0.0));
            b.set_scroll((x, y));
            (x - before.0).abs() > f32::EPSILON || (y - before.1).abs() > f32::EPSILON
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::Documents;
    use byard_core::MemoryClipboard;

    #[test]
    fn read_only_allows_navigation_and_copy_but_blocks_comment_and_history() {
        let doc = Documents::new().open("source", "alpha", None);
        doc.update(|b| b.set_language(None, Some("//".into())));
        let mac = Keymap::here().mac;
        let shortcut = KeyModifiers {
            meta: mac,
            ctrl: !mac,
            ..KeyModifiers::default()
        };
        let mut clip = MemoryClipboard::new();
        let plain = KeyModifiers::default();
        let view = Feel {
            read_only: true,
            ..Feel::default()
        };
        assert_eq!(view.text_input(&doc, "x", plain, 1), None);
        assert_eq!(
            view.key_down(&doc, "End", plain, &mut clip, 1, 5),
            Outcome::Moved
        );
        view.key_down(&doc, "A", shortcut, &mut clip, 2, 5);
        view.key_down(&doc, "c", shortcut, &mut clip, 3, 5);
        assert_eq!(clip.read_text().as_deref(), Some("alpha"));
        for key in ["/", "X", "v", "backspace", "delete"] {
            assert_eq!(
                view.key_down(&doc, key, shortcut, &mut clip, 4, 5),
                Outcome::None
            );
        }
        assert_eq!(doc.read(Buffer::to_text), "alpha");
        assert_eq!(
            Feel::default().key_down(&doc, "/", shortcut, &mut clip, 5, 5),
            Outcome::Edited
        );
        assert_eq!(
            view.key_down(&doc, "z", shortcut, &mut clip, 6, 5),
            Outcome::None
        );
        assert_eq!(doc.read(Buffer::to_text), "// alpha");
    }

    #[test]
    fn completion_leaves_popup_keys_to_the_app_and_accepts_committed_text() {
        let doc = Documents::new().open("source", "", None);
        let mut clip = MemoryClipboard::new();
        let mods = KeyModifiers::default();
        let view = Feel {
            completing: true,
            ..Feel::default()
        };
        for key in [
            "ArrowUp",
            "ArrowDown",
            "PageUp",
            "PageDown",
            "Tab",
            "Enter",
            "Escape",
        ] {
            assert!(!view.claims(key, mods));
            assert_eq!(
                view.key_down(&doc, key, mods, &mut clip, 1, 5),
                Outcome::None
            );
        }
        assert!(view.claims("ArrowLeft", mods));
        assert_eq!(view.text_input(&doc, "\t", mods, 2), None);
        assert_eq!(
            view.text_input(&doc, "東京", mods, 3),
            Some(Outcome::Edited)
        );
        assert_eq!(doc.read(Buffer::to_text), "東京");
    }
}
