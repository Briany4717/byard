//! What a compiled view draws, held to what the interpreter draws.
//!
//! The compiled view is a program of its own with nothing but the standard
//! library in it. It writes down each element it sends (`native_host.rs`),
//! and here the window's own host is given the same elements, so what is
//! compared is the frame a window would show.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use byard_core::LogicRuntime;
use byard_core::frame::{RenderFrame, Transform};
use byard_core::platform::{EventKind, InputEvent};
use byard_platform::aot::{
    Align, Column, Flow, Justify, Lettering, Look, Runtime, StackAlign, Style, TextAlign, View,
};

/// The words of one line, read one by one.
struct Words<'a>(std::str::Split<'a, char>);

impl Words<'_> {
    fn word(&mut self) -> &str {
        self.0.next().unwrap_or_else(|| panic!("a line ends early"))
    }

    fn read<T: std::str::FromStr>(&mut self) -> T {
        let word = self.word();
        word.parse()
            .unwrap_or_else(|_| panic!("{word:?} is out of place"))
    }

    fn maybe<T: std::str::FromStr>(&mut self) -> Option<T> {
        let word = self.word();
        (word != "-").then(|| {
            word.parse()
                .unwrap_or_else(|_| panic!("{word:?} is out of place"))
        })
    }

    fn four(&mut self) -> [f32; 4] {
        std::array::from_fn(|_| self.read())
    }

    fn color(&mut self) -> Option<[f32; 4]> {
        let first = self.maybe()?;
        Some([first, self.read(), self.read(), self.read()])
    }

    /// Text goes by its bytes, so nothing in it ends a word or a line.
    fn text(&mut self) -> String {
        let word = self.word();
        let bytes = word.as_bytes()[1..].chunks(2).map(|pair| {
            let pair = std::str::from_utf8(pair).unwrap();
            u8::from_str_radix(pair, 16).unwrap()
        });
        String::from_utf8(bytes.collect()).unwrap()
    }

    fn align(&mut self) -> Option<Align> {
        Some(match self.word() {
            "Start" => Align::Start,
            "Center" => Align::Center,
            "End" => Align::End,
            "Stretch" => Align::Stretch,
            _ => return None,
        })
    }

    fn place(&mut self) -> StackAlign {
        match self.word() {
            "Center" => StackAlign::Center,
            "TopStart" => StackAlign::TopStart,
            "TopEnd" => StackAlign::TopEnd,
            "BottomStart" => StackAlign::BottomStart,
            "BottomEnd" => StackAlign::BottomEnd,
            "Top" => StackAlign::Top,
            "Bottom" => StackAlign::Bottom,
            "Start" => StackAlign::Start,
            "End" => StackAlign::End,
            other => panic!("{other} is no place"),
        }
    }

    /// In the order `native_host.rs` writes them.
    fn style(&mut self) -> Style {
        let stack = self.word() == "ZStack";
        let row = self.read();
        let place = self.place();
        let flow = match (stack, row) {
            (true, _) => Flow::Stack(place),
            (false, true) => Flow::Row,
            (false, false) => Flow::Column,
        };
        let wrap = self.read();
        let (width, height) = (self.maybe(), self.maybe());
        let min = [self.maybe(), self.maybe()];
        let max = [self.maybe(), self.maybe()];
        Style {
            flow,
            wrap,
            width,
            height,
            min,
            max,
            gap: self.read(),
            row_gap: self.maybe(),
            padding: self.four(),
            margin: self.four(),
            align: self.align().unwrap(),
            justify: match self.word() {
                "Start" => Justify::Start,
                "Center" => Justify::Center,
                "End" => Justify::End,
                "Between" => Justify::Between,
                "Around" => Justify::Around,
                "Evenly" => Justify::Evenly,
                other => panic!("{other} is no way to justify"),
            },
            align_self: self.align(),
            grow: self.read(),
            basis: self.maybe(),
            shrink: self.maybe(),
            bg: self.color(),
            radius: self.four(),
            smooth: self.read(),
            border: self.color(),
            border_width: self.read(),
            opacity: self.read(),
            carries: self.read(),
            cut: self.color(),
            text: Lettering {
                color: self.color(),
                size: self.read(),
                weight: self.read(),
                line: self.read(),
                tracking: self.read(),
                wrap: self.read(),
                max_lines: self.read(),
                clip: self.read(),
                align: match self.word() {
                    "Start" => TextAlign::Start,
                    "Center" => TextAlign::Center,
                    "End" => TextAlign::End,
                    "Justify" => TextAlign::Justify,
                    other => panic!("{other} is no way to align text"),
                },
            },
            hint: self.color(),
            selection: self.color(),
            indicator: self.read(),
        }
    }
}

/// The elements a compiled view last sent, a line each.
#[derive(Default)]
struct Sent {
    look: Look,
    lines: Vec<String>,
}

struct Replay(Arc<Mutex<Sent>>);

impl View for Replay {
    fn draw(&self, column: &mut Column<'_>) {
        let sent = self.0.lock().unwrap();
        for line in &sent.lines {
            let mut words = Words(line.split(' '));
            match words.word() {
                "open" => column.open(&words.style()),
                "close" => column.close(),
                "spacer" => column.spacer(&words.style()),
                "text" => {
                    let label = words.text();
                    column.text(format_args!("{label}"), &words.style());
                }
                "button" => {
                    let (label, action, enabled) = (words.text(), words.read(), words.read());
                    column.button(format_args!("{label}"), enabled, action, &words.style());
                }
                "field" => {
                    let (value, hint) = (words.text(), words.text());
                    let (enabled, control) = (words.read(), words.read());
                    let hint = format_args!("{hint}");
                    column.text_field(&value, hint, enabled, control, &words.style());
                }
                "toggle" => {
                    let (checked, enabled, control) = (words.read(), words.read(), words.read());
                    column.toggle(checked, enabled, control, &words.style());
                }
                "checkbox" => {
                    let checked: Option<bool> = words.maybe();
                    let (mixed, enabled, control) = (words.read(), words.read(), words.read());
                    let style = words.style();
                    match checked {
                        Some(on) => column.checkbox(on, mixed, enabled, control, &style),
                        None => column.checkbox_sample(mixed, enabled, control, &style),
                    }
                }
                "slider" => {
                    let (value, min, max) = (words.read(), words.read(), words.read());
                    let step = words.maybe();
                    let (enabled, control) = (words.read(), words.read());
                    column.slider(value, min, max, step, enabled, control, &words.style());
                }
                other => panic!("{other} is no element"),
            }
        }
    }

    fn look(&self) -> Look {
        self.0.lock().unwrap().look
    }

    // What it sends is changed from outside, so each frame is drawn anew.
    fn animates(&self) -> bool {
        true
    }

    fn activate(&mut self, _: usize) -> Option<std::ops::Range<u32>> {
        None
    }
}

/// The host of a window that shows what a compiled view sends. One is kept
/// through a script, as a window is, so what it keeps from one frame to the
/// next is held to the interpreter too.
pub(super) struct Host {
    sent: Arc<Mutex<Sent>>,
    runtime: Runtime<Replay>,
}

impl Host {
    pub(super) fn new(size: (f32, f32)) -> Self {
        let sent = Arc::default();
        let runtime = Runtime::new(Replay(Arc::clone(&sent)), size);
        Self { sent, runtime }
    }

    /// Draws what a view sent in a window of `size`, by the lines it wrote.
    pub(super) fn draw(&mut self, look: &str, lines: &[&str], size: (f32, f32)) -> Vec<String> {
        {
            let mut words = Words(look.split(' '));
            let mut sent = self.sent.lock().unwrap();
            sent.look = Look {
                ground: words.four(),
                ink: words.four(),
                accent: words.four(),
                on_accent: words.color(),
            };
            sent.lines = lines.iter().map(|&line| line.to_owned()).collect();
        }
        let resized = InputEvent {
            kind: EventKind::SurfaceResized,
            pos: size,
            ..InputEvent::default()
        };
        let mut frame = RenderFrame::new();
        self.runtime.evaluate_tick(&mut frame, &[resized], &[]);
        described(&frame)
    }
}

/// What a frame shows, back to front, a line for each piece. Places are told
/// to a hundredth of a pixel, which two ways to add the same lengths up share.
pub(super) fn described(frame: &RenderFrame) -> Vec<String> {
    fn round<const N: usize>(values: [f32; N], places: i32) -> [f32; N] {
        let unit = 10f32.powi(places);
        // Adding nothing makes a negative zero a plain one.
        values.map(|v| (v * unit).round() / unit + 0.0)
    }
    let place = |v| round(v, 2);
    let color = |v| round(v, 4);
    let clip = |at: Option<u16>| {
        at.and_then(|at| frame.clips().get(usize::from(at)))
            .map(|c| {
                let r = c.rect;
                let rect = place([r.x, r.y, r.width, r.height]);
                (rect, place(c.corner_radii()))
            })
    };
    // Which point it turns round says nothing when it does not turn.
    let turn = |t: Transform| {
        let [x, y] = t.apply_point([0.0, 0.0]);
        let [sx, sy] = t.scale;
        round([x, y, sx, sy, t.rotate], 3)
    };
    let mut pieces: Vec<(f32, String)> = Vec::new();
    let boxes = frame.instances().iter().zip(frame.solid_depths());
    for ((base, &depth), &at) in boxes.zip(frame.solid_clips()) {
        let line = format!(
            "box {:?} {:?} radii={:?} smooth={:?} turn={:?} clip={:?}",
            place(base.rect),
            color(base.color),
            place(base.radii),
            base.smooth,
            turn(base.transform),
            clip(at)
        );
        pieces.push((depth, line));
    }
    let boxes = frame.decorated().iter().zip(frame.decorated_depths());
    for ((edge, &depth), &at) in boxes.zip(frame.decorated_clips()) {
        let base = &edge.base;
        let mut line = format!(
            "seen-through box {:?} {:?} radii={:?} smooth={:?} turn={:?} clip={:?} opacity={:?}",
            place(base.rect),
            color(base.color),
            place(base.radii),
            base.smooth,
            turn(base.transform),
            clip(at),
            round([edge.opacity], 4),
        );
        let _ = write!(
            line,
            " border={:?} {:?} shadow={:?} {:?}",
            edge.border_width,
            color(edge.border_color),
            place([
                edge.shadow_dx,
                edge.shadow_dy,
                edge.shadow_blur,
                edge.shadow_spread
            ]),
            color(edge.shadow_color),
        );
        pieces.push((depth, line));
    }
    let texts = frame.texts().iter().zip(frame.text_depths());
    let texts = texts.zip(frame.text_clips()).zip(frame.text_wraps());
    for (((text, &depth), &at), wrap) in texts {
        let line = format!(
            "text {:?} at={:?} size={:?} weight={} line={:?} tracking={:?} {:?} {:?} lines={} cut={} family={:?} wrap={:?} clip={:?}",
            text.text,
            round([text.x, text.y], 2),
            text.font_size,
            text.weight,
            text.spacing.line,
            text.spacing.tracking,
            color(text.color),
            text.align,
            text.max_lines,
            text.ellipsis,
            text.family,
            wrap.map(|w| round([w], 2)),
            clip(at)
        );
        pieces.push((depth, line));
    }
    for group in frame.groups() {
        let line = format!("group opacity={:?}", round([group.opacity], 4));
        pieces.push((group.depth, line));
    }
    // The greater the depth, the further back.
    pieces.sort_by(|(a, _), (b, _)| b.total_cmp(a));
    let others = [
        ("picture", frame.texture_depths().len()),
        ("glyph", frame.vector_count()),
        ("shape", frame.canvas_depths().len()),
        ("layer", frame.layer_marks().len()),
    ];
    let others = others.into_iter().filter(|(_, count)| *count > 0);
    let others = others.map(|(what, count)| format!("{count} of {what}"));
    let ground = std::iter::once(format!("ground {:?}", round(frame.ground(), 3)));
    ground
        .chain(pieces.into_iter().map(|(_, line)| line))
        .chain(others)
        .collect()
}
