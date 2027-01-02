//! A record of what the layout walk evaluated, for a test that holds another
//! implementation of the language to this one.
//!
//! Nothing here runs until [`Interpreter::record_layout`] asks for it. From
//! then on every walk leaves one line per element, with the text, the style
//! and the control values the frame was built from, and the program's `var`s
//! are watched, so a caller can ask whether a write changed one.

use super::Interpreter;
use crate::interp::env::{SignalId, Value};
use crate::interp::reactive::ScopeId;
use crate::parser::ast::Attr;
use byard_core::atlas::layout::{ContainerStyle, FlexDir};

/// One element of the last layout walk.
#[derive(Debug)]
pub struct Recorded {
    /// How many recorded elements it is inside of.
    pub depth: usize,
    /// Its name, its text and its evaluated attributes.
    pub line: String,
    /// What a test needs to use it, when it is a control.
    pub control: Option<RecordedControl>,
}

/// A control of the last layout walk.
#[derive(Debug)]
pub struct RecordedControl {
    /// Its element's name.
    pub name: &'static str,
    /// The number its handlers are registered under, as in
    /// [`handler_rects`](crate::interp::events::EventRouter::handler_rects).
    pub elem: u32,
    /// Whether it takes input.
    pub enabled: bool,
    /// The lowest and the highest value of a slider.
    pub range: (f64, f64),
}

/// The lines of the walk so far.
#[derive(Default)]
pub(super) struct Log {
    lines: Vec<Recorded>,
    depth: usize,
}

impl Log {
    /// Starts the walk again.
    pub(super) fn restart(&mut self) {
        self.lines.clear();
        self.depth = 0;
    }

    fn push(&mut self, line: String, control: Option<RecordedControl>) {
        self.lines.push(Recorded {
            depth: self.depth,
            line,
            control,
        });
    }
}

impl Interpreter {
    /// Starts or stops recording what each layout walk evaluates. A walk
    /// replaces the record of the one before. Turned on before a view is
    /// lowered, it also watches the program's `var`s
    /// ([`take_state_changed`](Self::take_state_changed)).
    pub fn record_layout(&mut self, on: bool) {
        self.layout_records = on.then(Log::default);
        self.ctx.watch_changes(on);
        // A program writes the scheme and both palettes as it writes a `var`.
        if let Some(scheme) = self.theme_scheme {
            self.ctx.watch_store_signal(scheme);
        }
        if let Some(colors) = self.theme_colors {
            for signal in colors {
                self.ctx.watch_store_signal(signal);
            }
        }
    }

    /// The elements of the last layout walk in source order, each container
    /// before what is in it, or nothing when not recording.
    pub fn take_layout_records(&mut self) -> Vec<Recorded> {
        self.layout_records
            .as_mut()
            .map(|log| std::mem::take(&mut log.lines))
            .unwrap_or_default()
    }

    /// Whether a write since the last call gave a `var` a different value
    /// than it had, while recording.
    pub fn take_state_changed(&mut self) -> bool {
        self.ctx.take_changed()
    }

    /// What each `var` made while recording holds, in the order they were made.
    #[must_use]
    pub fn recorded_state(&self) -> Vec<Value> {
        self.ctx
            .watched()
            .iter()
            .map(|&sig| self.ctx.peek_signal(sig))
            .collect()
    }

    /// Leaves room for a container's line before its children are walked.
    pub(super) fn record_open(&mut self) -> Option<usize> {
        let log = self.layout_records.as_mut()?;
        let at = log.lines.len();
        log.push(String::new(), None);
        log.depth += 1;
        Some(at)
    }

    /// Fills the line [`record_open`](Self::record_open) left, once the
    /// children are walked and the container's own style is known. `elem` is
    /// its place in the build order, which the router knows it by.
    pub(super) fn record_close(
        &mut self,
        at: Option<usize>,
        name: &str,
        attrs: &[Attr],
        style: &ContainerStyle,
        elem: u32,
    ) {
        let Some(at) = at else {
            return;
        };
        let (line, control) = if name == "Button" {
            let line = format!(
                "Button w={:?} h={:?}",
                self.eval_px_prop(attrs, "width"),
                self.eval_px_prop(attrs, "height"),
            );
            let control = RecordedControl {
                name: "Button",
                elem,
                enabled: self.eval_bool_prop(attrs, "disabled") != Some(true),
                range: (0.0, 0.0),
            };
            (line, Some(control))
        } else {
            let (pad, mar) = (style.padding, style.margin);
            let line = format!(
                "{name} row={} w={:?} h={:?} gap={:?} pad={:?} mar={:?} align={:?} justify={:?} grow={:?} basis={:?}",
                style.direction == FlexDir::Row,
                style.width,
                style.height,
                style.gap,
                [pad.top, pad.right, pad.bottom, pad.left],
                [mar.top, mar.right, mar.bottom, mar.left],
                style.align,
                style.justify,
                style.grow,
                style.basis,
            );
            (line, None)
        };
        if let Some(log) = &mut self.layout_records {
            log.depth = log.lines[at].depth;
            log.lines[at].line = line;
            log.lines[at].control = control;
        }
    }

    pub(super) fn record_canvas(&mut self, w: f32, h: f32) {
        if let Some(log) = &mut self.layout_records {
            log.push(format!("Canvas w={w:?} h={h:?}"), None);
        }
    }

    /// Records a `Spacer` by the share and the size layout gave it.
    pub(super) fn record_spacer(&mut self, grow: f32, basis: f32) {
        if let Some(log) = &mut self.layout_records {
            log.push(format!("Spacer grow={grow:?} basis={basis:?}"), None);
        }
    }

    /// Records a `Text` that shows `content`, measured at `size`.
    pub(super) fn record_text(&mut self, attrs: &[Attr], content: ScopeId, size: f32) {
        if self.layout_records.is_none() {
            return;
        }
        let text = self
            .ctx
            .binding_value(content)
            .map_or_else(String::new, |shown| shown.to_text());
        let line = format!(
            "Text {text:?} w={:?} h={:?} size={:?}",
            self.eval_px_prop(attrs, "width"),
            self.eval_px_prop(attrs, "height"),
            size,
        );
        if let Some(log) = &mut self.layout_records {
            log.push(line, None);
        }
    }

    /// Records a control that is a leaf of the layout, before it is added.
    pub(super) fn record_control(&mut self, name: &str, attrs: &[Attr], bound: Option<SignalId>) {
        if self.layout_records.is_none() {
            return;
        }
        let elem = self.atlas.next_build_slot();
        let enabled = self.eval_bool_prop(attrs, "disabled") != Some(true);
        let value = bound.map_or(Value::Unit, |sig| self.ctx.peek_signal(sig));
        let (w, h) = (
            self.eval_px_prop(attrs, "width"),
            self.eval_px_prop(attrs, "height"),
        );
        let on = matches!(value, Value::Bool(true));
        let mut range = (0.0, 0.0);
        let (name, line) = match name {
            "TextField" => {
                let typed = match &value {
                    Value::Str(text) => text.as_str(),
                    _ => "",
                };
                let size = self.field_font_size(attrs);
                let placeholder = self.eval_str_prop(attrs, "placeholder").unwrap_or_default();
                let typed = if self.is_secret(attrs) {
                    super::text_field::dots_for(typed)
                } else {
                    typed.into()
                };
                let line = format!(
                    "TextField {typed:?} placeholder={placeholder:?} enabled={enabled} w={w:?} h={h:?} size={size:?}"
                );
                ("TextField", line)
            }
            "Toggle" => (
                "Toggle",
                format!("Toggle on={on} enabled={enabled} w={w:?} h={h:?}"),
            ),
            "Checkbox" => {
                let mixed = self.eval_bool_prop(attrs, "indeterminate") == Some(true);
                let line =
                    format!("Checkbox on={on} mixed={mixed} enabled={enabled} w={w:?} h={h:?}");
                ("Checkbox", line)
            }
            "RadioButton" => {
                let mine = self.eval_str_prop(attrs, "value").unwrap_or_default();
                let on = matches!(&value, Value::Str(picked) if *picked == mine);
                let line = format!("Radio on={on} enabled={enabled} w={w:?} h={h:?}");
                ("RadioButton", line)
            }
            "Slider" => {
                range = (
                    self.eval_float_prop(attrs, "min").unwrap_or(0.0),
                    self.eval_float_prop(attrs, "max").unwrap_or(1.0),
                );
                let step = self.slider_step(attrs, bound);
                #[allow(clippy::cast_precision_loss)]
                let at = match value {
                    Value::Float(f) => f,
                    Value::Int(n) => n as f64,
                    _ => range.0,
                };
                let line = format!(
                    "Slider {at:?} min={:?} max={:?} step={step:?} enabled={enabled} w={w:?} h={h:?}",
                    range.0, range.1,
                );
                ("Slider", line)
            }
            _ => return,
        };
        if let Some(log) = &mut self.layout_records {
            let control = RecordedControl {
                name,
                elem,
                // A sample checkbox has normal paint but no tap handler.
                enabled: enabled && (name != "Checkbox" || bound.is_some()),
                range,
            };
            log.push(line, Some(control));
        }
    }
}
