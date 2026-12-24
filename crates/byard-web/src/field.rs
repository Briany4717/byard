//! What a canvas cannot do for itself: take text (RFC-0082 §6).
//!
//! A browser gives an input method, a phone's keyboard and the clipboard only
//! to an element that is edited. So there is one, a `textarea` nobody sees,
//! that has the page's focus while a text field of the program has the
//! program's. It stands where the caret is drawn, which is where the browser
//! puts the candidates of an input method, and it is kept empty: what is
//! typed into it goes to the program, whose text is the only one there is.

use std::sync::{Arc, Mutex, PoisonError};

use byard_core::frame::Rect;
use byard_core::platform::ImeEvent;
use byard_core::{Clipboard, KeyModifiers};
use wasm_bindgen::JsCast;
use web_sys::{Document, HtmlCanvasElement, HtmlElement, HtmlTextAreaElement, InputEvent};

/// The element that is edited while a field of the program is.
pub(crate) struct Field {
    element: HtmlTextAreaElement,
    /// Where it was put last.
    at: std::cell::Cell<Option<Rect>>,
}

/// Something typed, as the program hears it.
pub(crate) enum Typed {
    /// Text at the caret.
    Text(String),
    /// A key, for an edit that no key was reported for: a phone's keyboard,
    /// the browser's Edit menu.
    Key(&'static str, KeyModifiers),
}

impl Field {
    /// Makes the element and puts it after `canvas`, outside the order of Tab.
    pub(crate) fn beside(canvas: &HtmlCanvasElement, document: &Document) -> Option<Self> {
        let element: HtmlTextAreaElement =
            document.create_element("textarea").ok()?.dyn_into().ok()?;
        element.set_tab_index(-1);
        for (name, value) in [
            ("autocapitalize", "off"),
            ("autocomplete", "off"),
            ("autocorrect", "off"),
            ("spellcheck", "false"),
            ("rows", "1"),
        ] {
            let _ = element.set_attribute(name, value);
        }
        let style = element.style();
        for (name, value) in [
            ("position", "absolute"),
            ("width", "1px"),
            ("margin", "0"),
            ("padding", "0"),
            ("border", "0"),
            ("outline", "0"),
            ("resize", "none"),
            ("overflow", "hidden"),
            ("white-space", "pre"),
            ("opacity", "0"),
            ("pointer-events", "none"),
            // Smaller, and a phone zooms into it.
            ("font-size", "16px"),
        ] {
            let _ = style.set_property(name, value);
        }
        let _ = canvas.after_with_node_1(&element);
        Some(Self {
            element,
            at: std::cell::Cell::new(None),
        })
    }

    pub(crate) fn element(&self) -> &HtmlTextAreaElement {
        &self.element
    }

    /// Puts the element where the program draws the caret of `canvas`.
    pub(crate) fn follow(&self, canvas: &HtmlElement, caret: Rect) {
        if self.at.replace(Some(caret)) == Some(caret) {
            return;
        }
        let style = self.element.style();
        for (name, value) in [
            ("left", f64::from(canvas.offset_left()) + f64::from(caret.x)),
            ("top", f64::from(canvas.offset_top()) + f64::from(caret.y)),
            ("height", f64::from(caret.height)),
        ] {
            let _ = style.set_property(name, &format!("{value}px"));
        }
    }

    /// Forgets what was typed: the program has it.
    pub(crate) fn clear(&self) {
        if !self.element.value().is_empty() {
            self.element.set_value("");
        }
    }
}

impl Drop for Field {
    fn drop(&mut self) {
        self.element.remove();
    }
}

/// What the edit a `beforeinput` announces is to the program, or `None` for
/// one of a composition, which has events of its own.
pub(crate) fn typed(dom: &InputEvent) -> Option<Typed> {
    let kind = dom.input_type();
    if dom.is_composing() || kind.contains("Composition") {
        return None;
    }
    let none = KeyModifiers::default();
    let word = KeyModifiers {
        alt: byard_core::keyboard::is_mac(),
        ctrl: !byard_core::keyboard::is_mac(),
        ..none
    };
    let shortcut = KeyModifiers::default_shortcut();
    Some(match kind.as_str() {
        "insertLineBreak" | "insertParagraph" => Typed::Key("Enter", none),
        "deleteContentBackward" => Typed::Key("Backspace", none),
        "deleteContentForward" => Typed::Key("Delete", none),
        "deleteWordBackward" => Typed::Key("Backspace", word),
        "deleteWordForward" => Typed::Key("Delete", word),
        "deleteSoftLineBackward" | "deleteHardLineBackward" => Typed::Key("Backspace", shortcut),
        "historyUndo" => Typed::Key("z", shortcut),
        "historyRedo" => Typed::Key(
            "z",
            KeyModifiers {
                shift: true,
                ..shortcut
            },
        ),
        _ => Typed::Text(
            dom.data()
                .or_else(|| dom.data_transfer()?.get_data("text/plain").ok())
                .filter(|text| !text.is_empty())?,
        ),
    })
}

/// The text being composed, as the engine hears it: the caret at its end,
/// which is where every browser keeps it.
pub(crate) fn preedit(text: String) -> ImeEvent {
    let end = text.len();
    ImeEvent::Preedit {
        cursor: (end > 0).then_some((end, end)),
        text,
    }
}

/// The clipboard the program copies to and pastes from.
///
/// A page may not read the user's clipboard. It is handed what is pasted when
/// it is pasted, so what a paste reads here was put in just before; and what
/// the program copies waits here for the `copy` event that takes it out.
#[derive(Clone, Default)]
pub(crate) struct Held(Arc<Mutex<Slot>>);

#[derive(Default)]
struct Slot {
    text: Option<String>,
    copied: bool,
}

impl Held {
    fn slot(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts in what the user is pasting.
    pub(crate) fn pasted(&self, text: String) {
        *self.slot() = Slot {
            text: Some(text),
            copied: false,
        };
    }

    /// Puts back what [`copied`](Self::copied) took, for whoever asks next.
    pub(crate) fn copy_again(&self, text: &str) {
        *self.slot() = Slot {
            text: Some(String::from(text)),
            copied: true,
        };
    }

    /// What the program copied since this was last asked.
    pub(crate) fn copied(&self) -> Option<String> {
        let mut slot = self.slot();
        if std::mem::take(&mut slot.copied) {
            slot.text.as_deref().map(String::from)
        } else {
            None
        }
    }
}

impl Clipboard for Held {
    fn read_text(&mut self) -> Option<String> {
        self.slot().text.as_deref().map(String::from)
    }

    fn write_text(&mut self, text: &str) {
        self.copy_again(text);
    }
}
