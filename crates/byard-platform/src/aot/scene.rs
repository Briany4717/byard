//! Tree builder and flex layout for compiled views.
//!
//! The generated visitor streams container, label and spacer events into a
//! [`Column`]; [`Scene`] then places every node. Text is not measured: a
//! label without an explicit width is sized from its character count, which
//! is enough to keep a row of buttons readable and deterministic.

use std::fmt::{Arguments, Write as _};

/// Cross-axis alignment of a container's children.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    /// Pack against the start of the cross axis.
    Start,
    /// Center on the cross axis.
    Center,
    /// Pack against the end of the cross axis.
    End,
    /// Fill the cross axis.
    #[default]
    Stretch,
}

/// Main-axis distribution of a container's children.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Justify {
    /// Pack against the start.
    #[default]
    Start,
    /// Center.
    Center,
    /// Pack against the end.
    End,
    /// Even space between children.
    Between,
    /// Even space around children.
    Around,
    /// Even space including both ends.
    Evenly,
}

/// Layout and paint data of one node, as the generated view wrote it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    /// Whether children flow horizontally.
    pub row: bool,
    /// Explicit width in logical pixels.
    pub width: Option<f32>,
    /// Explicit height in logical pixels.
    pub height: Option<f32>,
    /// Space between children.
    pub gap: Option<f32>,
    /// Padding as top, right, bottom, left.
    pub padding: Option<[f32; 4]>,
    /// Margin as top, right, bottom, left.
    pub margin: [f32; 4],
    /// Cross-axis alignment of children.
    pub align: Align,
    /// Main-axis distribution of children.
    pub justify: Justify,
    /// Share of the parent's free main-axis space.
    pub grow: f32,
    /// Size along the parent's main axis before growing.
    pub basis: Option<f32>,
    /// Background fill in linear RGBA.
    pub bg: Option<[f32; 4]>,
    /// Corner radii of the background.
    pub radius: [f32; 4],
    /// Text color in linear RGBA.
    pub color: Option<[f32; 4]>,
    /// Font size.
    pub size: Option<f32>,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            row: false,
            width: None,
            height: None,
            gap: None,
            padding: None,
            margin: [0.0; 4],
            align: Align::Stretch,
            justify: Justify::Start,
            grow: 0.0,
            basis: None,
            bg: None,
            radius: [0.0; 4],
            color: None,
            size: None,
        }
    }
}

const PAGE_PADDING: f32 = 20.0;
const PAGE_GAP: f32 = 8.0;
/// Height of a label row without an explicit height.
pub(super) const ROW_HEIGHT: f32 = 44.0;
/// Horizontal text inset inside a button.
pub(super) const BUTTON_INSET: f32 = 12.0;
/// Horizontal text inset inside a text field.
pub(super) const FIELD_INSET: f32 = 10.0;
/// Default size of a toggle control.
const TOGGLE_SIZE: (f32, f32) = (50.0, 30.0);
/// Default size of a checkbox control.
const CHECKBOX_SIZE: (f32, f32) = (18.0, 18.0);
/// Default size of a slider control.
const SLIDER_SIZE: (f32, f32) = (200.0, 24.0);
/// Default size of a text field control.
const FIELD_SIZE: (f32, f32) = (200.0, 36.0);
/// Approximate glyph advance ratio for unsized labels and text field carets.
pub(super) const GLYPH: f32 = 0.55;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Container,
    Spacer,
    Text,
    Button(usize),
    TextField {
        control: usize,
        enabled: bool,
    },
    Toggle {
        control: usize,
        checked: bool,
        enabled: bool,
    },
    Checkbox {
        control: usize,
        checked: Option<bool>,
        indeterminate: bool,
        enabled: bool,
    },
    Slider {
        control: usize,
        value: f64,
        min: f64,
        max: f64,
        step: Option<f64>,
        enabled: bool,
    },
}

pub(super) struct Item {
    pub style: Style,
    pub kind: Kind,
    pub label: String,
    pub placeholder: String,
    pub children: Vec<usize>,
}

/// Collects the node events of one visit into a tree.
pub struct Column<'a> {
    items: &'a mut Vec<Item>,
    stack: Vec<usize>,
    roots: Vec<usize>,
}

impl Column<'_> {
    fn push(&mut self, style: &Style, kind: Kind, label: String, placeholder: String) -> usize {
        let id = self.items.len();
        self.items.push(Item {
            style: *style,
            kind,
            label,
            placeholder,
            children: Vec::new(),
        });
        match self.stack.last() {
            Some(&parent) => self.items[parent].children.push(id),
            None => self.roots.push(id),
        }
        id
    }

    /// Start a container; its children follow until [`close`](Self::close).
    pub fn open(&mut self, style: &Style) {
        let id = self.push(style, Kind::Container, String::new(), String::new());
        self.stack.push(id);
    }

    /// End the innermost open container.
    pub fn close(&mut self) {
        self.stack.pop();
    }

    /// Add a flexible gap.
    pub fn spacer(&mut self, style: &Style) {
        self.push(style, Kind::Spacer, String::new(), String::new());
    }

    /// Add a noninteractive label.
    pub fn text(&mut self, label: Arguments<'_>, style: &Style) {
        let mut text = String::new();
        let _ = text.write_fmt(label);
        self.push(style, Kind::Text, text, String::new());
    }

    /// Add a focusable button.
    pub fn button(&mut self, label: Arguments<'_>, action: usize, style: &Style) {
        let mut text = String::new();
        let _ = text.write_fmt(label);
        self.push(style, Kind::Button(action), text, String::new());
    }

    /// Add a single-line editable text field.
    pub fn text_field(
        &mut self,
        value: &str,
        placeholder: Arguments<'_>,
        enabled: bool,
        control: usize,
        style: &Style,
    ) {
        let mut hint = String::new();
        let _ = hint.write_fmt(placeholder);
        self.push(
            style,
            Kind::TextField { control, enabled },
            value.to_owned(),
            hint,
        );
    }

    /// Add a binary toggle switch.
    pub fn toggle(&mut self, checked: bool, enabled: bool, control: usize, style: &Style) {
        self.push(
            style,
            Kind::Toggle {
                control,
                checked,
                enabled,
            },
            String::new(),
            String::new(),
        );
    }

    /// Add a checkbox.
    pub fn checkbox(
        &mut self,
        checked: bool,
        indeterminate: bool,
        enabled: bool,
        control: usize,
        style: &Style,
    ) {
        self.push(
            style,
            Kind::Checkbox {
                control,
                checked: Some(checked),
                indeterminate,
                enabled,
            },
            String::new(),
            String::new(),
        );
    }

    /// Draw a checkbox without binding, focus or input actions.
    pub fn checkbox_sample(
        &mut self,
        indeterminate: bool,
        enabled: bool,
        control: usize,
        style: &Style,
    ) {
        self.push(
            style,
            Kind::Checkbox {
                control,
                checked: None,
                indeterminate,
                enabled,
            },
            String::new(),
            String::new(),
        );
    }

    /// Add a numeric slider.
    #[allow(clippy::too_many_arguments)]
    pub fn slider(
        &mut self,
        value: f64,
        min: f64,
        max: f64,
        step: Option<f64>,
        enabled: bool,
        control: usize,
        style: &Style,
    ) {
        self.push(
            style,
            Kind::Slider {
                control,
                value,
                min,
                max,
                step,
                enabled,
            },
            String::new(),
            String::new(),
        );
    }
}

/// A placed tree: `rects` holds `[x, y, width, height]` per item in content
/// coordinates.
pub(super) struct Scene {
    pub items: Vec<Item>,
    pub rects: Vec<[f32; 4]>,
    pub root: usize,
}

impl Scene {
    pub fn build(size: (f32, f32), draw: impl FnOnce(&mut Column<'_>)) -> Self {
        let mut items = Vec::new();
        let roots = {
            let mut column = Column {
                items: &mut items,
                stack: Vec::new(),
                roots: Vec::new(),
            };
            draw(&mut column);
            column.roots
        };
        let root = match roots.as_slice() {
            [only] if items[*only].kind == Kind::Container => *only,
            _ => {
                items.push(Item {
                    style: Style::default(),
                    kind: Kind::Container,
                    label: String::new(),
                    placeholder: String::new(),
                    children: roots,
                });
                items.len() - 1
            }
        };
        let style = &mut items[root].style;
        style.padding.get_or_insert([PAGE_PADDING; 4]);
        style.gap.get_or_insert(PAGE_GAP);
        let mut scene = Self {
            rects: vec![[0.0; 4]; items.len()],
            items,
            root,
        };
        // Column appends parents before children, except for a synthetic root
        // appended last. Measure that root separately. Each rectangle holds
        // its natural size until the parent places it, so no scratch tree or
        // per-container allocation is needed.
        for id in (0..scene.items.len()).rev() {
            if id != root {
                let (w, h) = scene.natural(id);
                scene.rects[id] = [0.0, 0.0, w, h];
            }
        }
        let style = scene.items[root].style;
        let width = style.width.unwrap_or(size.0).max(0.0);
        let height = style
            .height
            .unwrap_or_else(|| scene.natural(root).1.max(size.1))
            .max(0.0);
        scene.place(root, [0.0, 0.0, width, height]);
        scene
    }

    fn natural(&self, id: usize) -> (f32, f32) {
        let item = &self.items[id];
        let style = &item.style;
        match item.kind {
            Kind::Spacer => (0.0, 0.0),
            Kind::TextField { .. } => (
                style.width.unwrap_or(FIELD_SIZE.0).max(0.0),
                style.height.unwrap_or(FIELD_SIZE.1).max(0.0),
            ),
            Kind::Toggle { .. } => (
                style.width.unwrap_or(TOGGLE_SIZE.0).max(0.0),
                style.height.unwrap_or(TOGGLE_SIZE.1).max(0.0),
            ),
            Kind::Checkbox { .. } => (
                style.width.unwrap_or(CHECKBOX_SIZE.0).max(0.0),
                style.height.unwrap_or(CHECKBOX_SIZE.1).max(0.0),
            ),
            Kind::Slider { .. } => (
                style.width.unwrap_or(SLIDER_SIZE.0).max(0.0),
                style.height.unwrap_or(SLIDER_SIZE.1).max(0.0),
            ),
            Kind::Text | Kind::Button(_) => {
                let inset = if matches!(item.kind, Kind::Button(_)) {
                    BUTTON_INSET
                } else {
                    0.0
                };
                let size = style.size.unwrap_or(17.0).max(0.0);
                #[allow(clippy::cast_precision_loss)]
                let estimate = item.label.chars().count() as f32 * size * GLYPH + 2.0 * inset;
                (
                    style.width.unwrap_or(estimate).max(0.0),
                    style.height.unwrap_or(ROW_HEIGHT).max(0.0),
                )
            }
            Kind::Container => {
                let pad = style.padding.unwrap_or([0.0; 4]).map(|v| v.max(0.0));
                let gap = style.gap.unwrap_or(0.0).max(0.0);
                let (mut main, mut cross) = (0.0_f32, 0.0_f32);
                for (n, &child) in item.children.iter().enumerate() {
                    let [_, _, nat_w, nat_h] = self.rects[child];
                    let margin = self.items[child].style.margin.map(|v| v.max(0.0));
                    let (w, h) = (nat_w + margin[1] + margin[3], nat_h + margin[0] + margin[2]);
                    let (m, c) = if style.row { (w, h) } else { (h, w) };
                    main += m + if n > 0 { gap } else { 0.0 };
                    cross = cross.max(c);
                }
                let (w, h) = if style.row {
                    (main, cross)
                } else {
                    (cross, main)
                };
                (
                    style.width.unwrap_or(w + pad[1] + pad[3]).max(0.0),
                    style.height.unwrap_or(h + pad[0] + pad[2]).max(0.0),
                )
            }
        }
    }

    fn child_main(item: &Item, (nat_w, nat_h): (f32, f32), row: bool) -> (f32, f32, [f32; 4]) {
        let natural = if row { nat_w } else { nat_h };
        let base = if item.kind == Kind::Spacer {
            item.style.basis.unwrap_or(0.0)
        } else {
            item.style.basis.unwrap_or(natural)
        }
        .max(0.0);
        let margin = item.style.margin.map(|v| v.max(0.0));
        let margin_main = if row {
            margin[1] + margin[3]
        } else {
            margin[0] + margin[2]
        };
        (base, margin_main, margin)
    }

    #[allow(clippy::too_many_lines)]
    fn place(&mut self, id: usize, rect: [f32; 4]) {
        self.rects[id] = rect;
        if self.items[id].kind != Kind::Container {
            return;
        }
        let style = self.items[id].style;
        let children = std::mem::take(&mut self.items[id].children);
        let pad = style.padding.unwrap_or([0.0; 4]).map(|v| v.max(0.0));
        let gap = style.gap.unwrap_or(0.0).max(0.0);
        let inner = [
            rect[0] + pad[3],
            rect[1] + pad[0],
            (rect[2] - pad[1] - pad[3]).max(0.0),
            (rect[3] - pad[0] - pad[2]).max(0.0),
        ];
        let (inner_main, inner_cross) = if style.row {
            (inner[2], inner[3])
        } else {
            (inner[3], inner[2])
        };
        let mut total = 0.0_f32;
        let mut weights = 0.0_f32;
        for (n, &child) in children.iter().enumerate() {
            let item = &self.items[child];
            let (base, margin_main, _) = Self::child_main(
                item,
                (self.rects[child][2], self.rects[child][3]),
                style.row,
            );
            total += base + margin_main + if n > 0 { gap } else { 0.0 };
            weights += item.style.grow.max(0.0);
        }
        let free = (inner_main - total).max(0.0);
        let (lead, between) = if weights > 0.0 {
            (0.0, 0.0)
        } else {
            let n = children.len();
            #[allow(clippy::cast_precision_loss)]
            let count = n as f32;
            match style.justify {
                Justify::Center => (free / 2.0, 0.0),
                Justify::End => (free, 0.0),
                Justify::Between if n > 1 => (0.0, free / (count - 1.0)),
                Justify::Around if n > 0 => (free / count / 2.0, free / count),
                Justify::Start | Justify::Between | Justify::Around => (0.0, 0.0),
                Justify::Evenly => (free / (count + 1.0), free / (count + 1.0)),
            }
        };
        let mut cursor = (if style.row { inner[0] } else { inner[1] }) + lead;
        for &child in &children {
            let item = &self.items[child];
            let c = item.style;
            let [_, _, nat_w, nat_h] = self.rects[child];
            let (base, margin_main, m) = Self::child_main(item, (nat_w, nat_h), style.row);
            let extra = if weights > 0.0 {
                free * c.grow.max(0.0) / weights
            } else {
                0.0
            };
            let main = base + extra;
            let (nat_cross, explicit, margin_lead, margin_cross) = if style.row {
                (nat_h, c.height, m[0], m[0] + m[2])
            } else {
                (nat_w, c.width, m[3], m[1] + m[3])
            };
            let is_spacer = item.kind == Kind::Spacer;
            let cross = if is_spacer || (explicit.is_none() && style.align == Align::Stretch) {
                (inner_cross - margin_cross).max(0.0)
            } else {
                nat_cross
            };
            let slack = (inner_cross - margin_cross - cross).max(0.0);
            let offset = match style.align {
                Align::Start | Align::Stretch => 0.0,
                Align::Center => slack / 2.0,
                Align::End => slack,
            };
            let lead_margin = if style.row { m[3] } else { m[0] };
            let main_pos = cursor + lead_margin;
            let cross_pos = (if style.row { inner[1] } else { inner[0] }) + margin_lead + offset;
            let child_rect = if style.row {
                [main_pos, cross_pos, main, cross]
            } else {
                [cross_pos, main_pos, cross, main]
            };
            self.place(child, child_rect);
            cursor += base + margin_main + gap + between + extra;
        }
        self.items[id].children = children;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_synthetic_root_measures_nested_rows_before_placing_them() {
        let scene = Scene::build((200.0, 0.0), |column| {
            column.open(&Style {
                row: true,
                gap: Some(4.0),
                ..Style::default()
            });
            column.open(&Style {
                padding: Some([2.0; 4]),
                margin: [1.0; 4],
                ..Style::default()
            });
            column.toggle(
                false,
                true,
                0,
                &Style {
                    width: Some(60.0),
                    height: Some(20.0),
                    ..Style::default()
                },
            );
            column.close();
            column.spacer(&Style {
                grow: 1.0,
                ..Style::default()
            });
            column.close();
            column.spacer(&Style::default());
        });
        let pad = PAGE_PADDING;
        assert_eq!(scene.rects[0], [pad, pad, 200.0 - 2.0 * pad, 26.0]);
        assert_eq!(scene.rects[2], [pad + 3.0, pad + 3.0, 60.0, 20.0]);
        assert_eq!(scene.rects[3], [pad + 70.0, pad, 130.0 - 2.0 * pad, 26.0]);
        assert_eq!(scene.rects[scene.root][3], 2.0 * pad + 26.0 + PAGE_GAP);
    }
}
