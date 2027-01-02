//! What a compiled view draws, held to what the interpreter draws.
//!
//! The compiled view is a program of its own with nothing but the standard
//! library in it. It answers a line at a time (`native_host.rs`), and here the
//! window's own host drives it: that is sent the events a window sends, and
//! what is compared is the frame it would show.

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Write as _};
use std::ops::Range;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

use byard_core::LogicRuntime;
use byard_core::access::{AccessNode, AccessRole};
use byard_core::frame::{RenderFrame, Transform};
use byard_core::light::Light;
use byard_core::platform::InputEvent;
use byard_platform::aot::{
    Align, Along, Anchor, Area, Column, Details, Effects, Event, Flow, Glow, Gradient,
    GradientKind, ImageFit, Input, Justify, Lettering, Look, MotionCurve, Moving, NavTransition,
    Overlay, Plays, Runtime, Scroll, Shadow, Snap, StackAlign, Start, Stops, Style, Target,
    TextAlign, Touch, Turn, Turning, Update, View, Window,
};

/// The text a word is the bytes of.
fn unhexed(word: &str) -> String {
    String::from_utf8(raw_bytes(word)).unwrap()
}
fn raw_bytes(word: &str) -> Vec<u8> {
    let bytes = word.as_bytes()[1..].chunks(2).map(|pair| {
        let pair = std::str::from_utf8(pair).unwrap();
        u8::from_str_radix(pair, 16).unwrap()
    });
    bytes.collect()
}

/// The words of one line, read one by one.
/// A `Start` that has been read.
enum Where {
    Before,
    Numbers(Vec<f32>),
    Color(i64),
}

impl Where {
    fn start(&self) -> Start<'_> {
        match self {
            Self::Before => Start::Before,
            Self::Numbers(parts) => Start::Numbers(parts),
            Self::Color(color) => Start::Color(*color),
        }
    }
}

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
        unhexed(self.word())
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

    /// Decode a relative anchor.
    fn anchor_to(&mut self, column: &mut Column<'_>) {
        use byard_platform::aot::{AnchorAlign, AnchorEdge, AnchorTo};
        let to = self.read();
        let edge = match self.word() {
            "Above" => AnchorEdge::Above,
            "Below" => AnchorEdge::Below,
            "Before" => AnchorEdge::Before,
            "After" => AnchorEdge::After,
            word => panic!("unknown anchor edge {word}"),
        };
        let align = match self.word() {
            "Start" => AnchorAlign::Start,
            "Center" => AnchorAlign::Center,
            "End" => AnchorAlign::End,
            word => panic!("unknown anchor alignment {word}"),
        };
        column.anchor_to(AnchorTo {
            to,
            edge,
            align,
            gap: self.read(),
            flip: self.read(),
            match_width: self.maybe(),
            dismiss: self.maybe(),
        });
    }

    /// What the element of the next line is besides what it draws.
    fn area(&mut self, column: &mut Column<'_>) {
        let (id, measured) = (self.maybe(), self.maybe());
        let (enabled, tracked, through) = (self.read(), self.read(), self.read());
        let drag_region = self.read();
        let drop_accept = [(); 4].map(|()| self.read());
        let apart = self.read();
        let focused = self.maybe();
        let autofocus = self.read();
        let role = self.word();
        let role = AccessRole::KEYWORDS.into_iter().find(|word| *word == role);
        let hidden = self.read();
        let said = [(); 3].map(|()| {
            let word = self.word();
            (word != "-").then(|| unhexed(word))
        });
        // Beside each other, so what is said of one outlives the call.
        let [label, description, value] = said.each_ref().map(Option::as_deref);
        let [l, d, v] = [label, description, value].map(Option::unwrap_or_default);
        let (checked, mixed, selected) = (self.maybe(), self.read(), self.read());
        let (expanded, disabled) = (self.maybe(), self.read());
        let live = self.word();
        let live = ["polite", "assertive", "off"]
            .into_iter()
            .find(|word| *word == live);
        let range = [(); 3].map(|()| self.maybe());
        let position = [(); 7].map(|()| self.maybe());
        let mut on = Vec::new();
        while let Some(event) = self.0.next() {
            let event = match event {
                "Tap" => Event::Tap,
                "DoubleTap" => Event::DoubleTap,
                "LongPress" => Event::LongPress,
                "Context" => Event::Context,
                "Secondary" => Event::Secondary,
                "Enter" => Event::Enter,
                "Leave" => Event::Leave,
                "Focus" => Event::Focus,
                "Blur" => Event::Blur,
                "FocusIn" => Event::FocusIn,
                "FocusOut" => Event::FocusOut,
                "Down" => Event::Down,
                "Up" => Event::Up,
                "Move" => Event::Move,
                "Wheel" => Event::Wheel,
                "Pinch" => Event::Pinch,
                "Rotate" => Event::Rotate,
                "Swipe" => Event::Swipe,
                "SmartZoom" => Event::SmartZoom,
                "DragStart" => Event::DragStart,
                "Drag" => Event::Drag,
                "DragEnd" => Event::DragEnd,
                "DragOut" => Event::DragOut,
                "Drop" => Event::Drop,
                "DragLeave" => Event::DragLeave,
                "DragOver" => Event::DragOver,
                "KeyDown" => Event::KeyDown,
                "Chord" => Event::Chord,
                "KeyUp" => Event::KeyUp,
                "Dismiss" => Event::Dismiss,
                other => panic!("{other} is no event"),
            };
            on.push((event, self.read()));
        }
        column.area(
            &Area {
                id,
                measured,
                enabled,
                tracked,
                drop_accept,
                drag_region,
                through,
                apart,
                focused,
                autofocus,
                role,
                hidden,
                label: label.is_some().then_some(format_args!("{l}")),
                description: description.is_some().then_some(format_args!("{d}")),
                value: value.is_some().then_some(format_args!("{v}")),
                checked,
                mixed,
                selected,
                expanded,
                disabled,
                live,
                range,
                position,
            },
            on,
        );
    }

    fn curve(&mut self) -> MotionCurve {
        let kind = match self.word() {
            "Linear" => MotionCurve::LINEAR,
            "EaseIn" => MotionCurve::EASE_IN,
            "EaseOut" => MotionCurve::EASE_OUT,
            "EaseInOut" => MotionCurve::EASE_IN_OUT,
            "Spring" => MotionCurve::SPRING,
            other => panic!("{other} is no curve"),
        };
        let params = std::array::from_fn(|_| self.read());
        MotionCurve { kind, params }
    }

    fn moves(&mut self) -> Option<(usize, MotionCurve)> {
        let id = self.maybe()?;
        Some((id, self.curve()))
    }

    /// The colours of an element, moved on their way.
    fn ramp(&mut self, column: &mut Column<'_>) -> Option<Gradient> {
        let kind = match self.word() {
            "Linear" => GradientKind::Linear,
            "Radial" => GradientKind::Radial,
            "Conic" => GradientKind::Conic,
            _ => return None,
        };
        let angle = self.read();
        let center = [self.read(), self.read()];
        let radius = self.read();
        let count = self.read();
        let stops: Vec<_> = (0..count).map(|_| (self.four(), self.read())).collect();
        let mut ramp = Gradient {
            kind,
            angle,
            center,
            radius,
            stops: Stops::new(&stops),
            offset: 0.0,
        };
        if let Some((id, curve)) = self.moves() {
            column.go(id, false, curve, None, Moving::Gradient(&mut ramp, count));
        }
        Some(ramp)
    }

    /// What the element of the next line draws besides its box.
    fn effects(&mut self, column: &mut Column<'_>) {
        let translate = [self.read(), self.read()];
        let scale = [self.read(), self.read()];
        let rotate = self.read();
        let origin = [self.read(), self.read()];
        let mut gradient = self.ramp(column);
        let offset = self.read();
        if let Some(gradient) = &mut gradient {
            gradient.offset = offset;
        }
        let overlay = self.color();
        let veil = self.ramp(column);
        column.effects(Effects {
            translate,
            scale,
            rotate,
            origin,
            gradient,
            overlay,
            veil,
            outline: self.color(),
            outline_width: self.read(),
            outline_offset: self.read(),
            blur: self.read(),
            refract: self.read(),
            backdrop_tint: self.color(),
            blur_saturation: self.read(),
            blur_quality: self.read(),
            cursor: byard_core::CursorIcon::from_keyword(self.word()),
            ripple: self.color(),
            ripple_active: self.read(),
            ripple_radius: self.maybe(),
            ripple_duration: self.read(),
        });
    }

    /// What the light of the element of the next line is.
    fn turning(&mut self, column: &mut Column<'_>) {
        let id = self.read();
        let how = match self.word() {
            "None" => NavTransition::None,
            "Slide" => NavTransition::Slide,
            "SlideUp" => NavTransition::SlideUp,
            "Fade" => NavTransition::Fade,
            other => panic!("{other} is no way to give way"),
        };
        let turn = self.maybe().map(|time| (time, self.read()));
        let back = [self.read(), self.read()];
        column.turning(&Turning {
            id,
            how,
            turn,
            back,
        });
    }

    fn scroll(&mut self, column: &mut Column<'_>) {
        use byard_platform::aot::SnapAlign;
        let id = self.read();
        let along = [(); 2].map(|()| match self.word() {
            "still" => Along::Still,
            "own" => Along::Own,
            "at" => Along::At(self.read()),
            "kept" => Along::Kept(self.read(), self.read()),
            other => panic!("{other} is no way to be scrolled"),
        });
        let snap = match self.word() {
            "none" => Snap::None,
            "page" => Snap::Page,
            "item" => Snap::Item,
            other => panic!("{other} is no way to snap a scroll"),
        };
        let snap_align = match self.word() {
            "start" => SnapAlign::Start,
            "center" => SnapAlign::Center,
            "end" => SnapAlign::End,
            other => panic!("{other} is no way to align a snap"),
        };
        let snap_spring = self.read::<bool>().then(|| self.curve());
        let page = self.maybe().map(|value| (value, self.read()));
        let page_count = self.maybe();
        let end_threshold = self.maybe();
        let end_reached = self.maybe();
        let pull_refresh = self.read();
        let refresh = self.maybe();
        let collapse_header = self.read();
        let collapse_min = self.maybe();
        column.scroll(&Scroll {
            id,
            along,
            snap,
            snap_align,
            snap_spring,
            page,
            page_count,
            end_threshold,
            end_reached,
            pull_refresh,
            refresh,
            collapse_header,
            collapse_min,
        });
    }

    fn light(&mut self, column: &mut Column<'_>) {
        column.light(Glow {
            color: self.color(),
            halo: self.color(),
            rest: self.read(),
            clear: self.read(),
            at: self.maybe().map(|x| [x, self.read()]),
            reach: [self.read(), self.read()],
            hand: self.maybe().zip(self.maybe()),
            aurora: self.maybe().zip(self.maybe()),
            first: self.read(),
        });
    }

    fn clipmask(&mut self, column: &mut Column<'_>) {
        use byard_platform::aot::PathCommand as P;
        let even_odd = self.read();
        let mut cmds = Vec::new();
        while let Some(word) = self.0.next() {
            cmds.push(match word {
                "move" => P::Move([self.read(), self.read()]),
                "line" => P::Line([self.read(), self.read()]),
                "quad" => P::Quad([self.read(), self.read()], [self.read(), self.read()]),
                "cubic" => P::Cubic(
                    [self.read(), self.read()],
                    [self.read(), self.read()],
                    [self.read(), self.read()],
                ),
                "close" => P::Close,
                other => panic!("{other} is no clip mask command"),
            });
        }
        column.clip_mask(cmds, even_odd);
    }

    fn path(&mut self, column: &mut Column<'_>) {
        use byard_platform::aot::Primitive;
        use byard_platform::aot::{CanvasPaint, PathCommand as P};
        let primitive = match self.word() {
            "arc" => Some(Primitive::Arc(std::array::from_fn(|_| self.read()))),
            "line" => Some(Primitive::Line(self.four())),
            "rect" => Some(Primitive::Rect(std::array::from_fn(|_| self.read()))),
            "ngon" => Some(Primitive::Ngon(std::array::from_fn(|_| self.read()))),
            "bezier" => Some(Primitive::Bezier(std::array::from_fn(|_| self.read()))),
            "path" => None,
            other => panic!("unexpected geometry {other}"),
        };
        let paint = CanvasPaint {
            primitive,
            dash: [self.read(), self.read()],
            dash_offset: self.read(),
            halo: self.read(),
            gradient: self.ramp(column),
            outline: self.ramp(column),
            fill: self.four(),
            stroke: self.four(),
            width: self.read(),
            opacity: self.read(),
            cap: self.read(),
            join: self.read(),
            even_odd: self.read(),
        };
        let mut commands = Vec::new();
        while let Some(word) = self.0.next() {
            let mut coords = || [self.read(), self.read()];
            commands.push(match word {
                "move" => P::Move(coords()),
                "line" => P::Line(coords()),
                "quad" => P::Quad(coords(), coords()),
                "cubic" => P::Cubic(coords(), coords(), coords()),
                "close" => P::Close,
                _ => panic!("unexpected command {word}"),
            });
        }
        column.drawing(paint, commands);
    }

    fn cvector(&mut self, column: &mut Column<'_>) {
        let slot = self.read();
        let fill = self.four();
        let opacity = self.read();
        column.canvas_vector(slot, &[0; 32 * 32 * 4], fill, opacity);
    }

    fn ctext(&mut self, column: &mut Column<'_>) {
        let label = self.text();
        let x = self.read();
        let y = self.read();
        let align = self.read();
        let size = self.read();
        let weight = self.read();
        let family = self.maybe();
        let tracking = self.read();
        let color = self.four();
        let opacity = self.read();
        column.canvas_text(
            format_args!("{label}"),
            byard_platform::aot::CanvasText {
                x,
                y,
                align,
                size,
                weight,
                family,
                tracking,
                color,
                opacity,
            },
        );
    }

    fn shadows(&mut self, column: &mut Column<'_>) {
        let moves = self.moves();
        let mut cast = Vec::new();
        while let Some(dx) = self.0.next() {
            cast.push(Shadow {
                dx: dx.parse().unwrap(),
                dy: self.read(),
                blur: self.read(),
                spread: self.read(),
                color: self.four(),
            });
        }
        column.shadows(moves, cast);
    }

    fn start(&mut self) -> Where {
        match self.word() {
            "numbers" => {
                let count: usize = self.read();
                Where::Numbers((0..count).map(|_| self.read()).collect())
            }
            "packed" => Where::Color(self.read()),
            _ => Where::Before,
        }
    }

    /// Where what is asked about in the middle of a draw is now, as an answer.
    fn go(&mut self, column: &mut Column<'_>) -> String {
        let (id, laid, curve) = (self.read(), self.read(), self.curve());
        let mut from = Where::Before;
        let plays = (self.word() == "plays").then(|| {
            let (times, back, wait) = (self.maybe(), self.read(), self.read());
            let (waits_again, again, whole) = (self.read(), self.maybe(), self.read());
            from = self.start();
            Plays {
                times,
                back,
                wait,
                waits_again,
                again,
                from: from.start(),
                whole,
            }
        });
        let mut through = None;
        if self.word() == "through" {
            let (over, count): (u32, usize) = (self.read(), self.read());
            let mut step = || (self.read(), self.curve().kind, self.start());
            let steps: Vec<(f32, u32, Where)> = (0..count).map(|_| step()).collect();
            through = Some((over, steps));
        }
        let mut go = |value: Moving<'_>| match (&through, &plays) {
            (Some((over, steps)), Some(plays)) => {
                let steps = steps
                    .iter()
                    .map(|(at, ease, value)| (*at, *ease, value.start()));
                column.steps(id, laid, *over, plays, &steps.collect::<Vec<_>>(), value);
            }
            _ => column.go(id, laid, curve, plays.as_ref(), value),
        };
        let mut parts = Vec::new();
        while let Some(word) = self.0.next() {
            if word == "color" {
                let mut color = self.read();
                go(Moving::Color(&mut color));
                return color.to_string();
            }
            parts.push(word.parse().unwrap());
        }
        go(Moving::Numbers(&mut parts));
        let words: Vec<String> = parts.iter().map(|part: &f32| part.to_string()).collect();
        words.join(" ")
    }

    fn lettering(&mut self) -> Lettering {
        Lettering {
            color: self.color(),
            size: self.read(),
            weight: self.read(),
            line: self.read(),
            tracking: self.read(),
            family: self.maybe(),
            variations: std::array::from_fn(|_| {
                let tag: u32 = self.read();
                let val: f32 = self.read();
                (tag.to_be_bytes(), val)
            }),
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
        }
    }

    /// In the order `native_host.rs` writes them.
    fn style(&mut self) -> Style {
        let shape = self.word();
        let stack = shape == "ZStack";
        let labels = shape == "Row";
        let row = self.read();
        let rtl: Option<bool> = self.maybe();
        let place = self.place();
        let flow = match (stack, row) {
            (true, _) => Flow::Stack(place),
            (false, true) => Flow::Row,
            (false, false) => Flow::Column,
        };
        let wrap = self.read();
        let scrolls = [self.read(), self.read()];
        let (width, height) = (self.maybe(), self.maybe());
        let min = [self.maybe(), self.maybe()];
        let max = [self.maybe(), self.maybe()];
        Style {
            flow,
            labels,
            rtl: rtl.unwrap_or(false),
            layout_dir: rtl.map(|dir| {
                if dir {
                    byard_platform::aot::LayoutDirection::Rtl
                } else {
                    byard_platform::aot::LayoutDirection::Ltr
                }
            }),
            wrap,
            scrolls,
            width,
            height,
            min,
            max,
            gap: self.read(),
            row_gap: self.maybe(),
            col_gap: self.maybe(),
            grid_item: byard_core::atlas::GridItemPlacement::from_byld(
                self.maybe(),
                self.maybe(),
                self.maybe(),
                self.maybe(),
            ),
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
            text: self.lettering(),
            hint: self.color(),
            selection: self.color(),
            indicator: self.read(),
            fit: match self.word() {
                "Fill" => ImageFit::Fill,
                "Contain" => ImageFit::Contain,
                "Cover" => ImageFit::Cover,
                "None" => ImageFit::None,
                other => panic!("{other} is no way to fit an image"),
            },
            border_gap: [self.read(), self.read()],
            group_mode: u8::try_from(self.read::<usize>()).unwrap_or(0),
            group_param: self.read(),
        }
    }
}

/// A program with compiled views in it, which answers a line at a time.
struct Program {
    child: Child,
    /// Taken when the test is done, which is what ends the program.
    ask: Option<ChildStdin>,
    said: BufReader<ChildStdout>,
}

impl Program {
    /// Asks for something, and gives back the lines of the answer.
    fn ask(&mut self, what: &str) -> Vec<String> {
        let ask = self.ask.as_mut().unwrap();
        writeln!(ask, "{what}").unwrap();
        ask.flush().unwrap();
        let mut line = String::new();
        self.said.read_line(&mut line).unwrap();
        let count = line.trim_end().parse();
        let count: usize = count.unwrap_or_else(|_| panic!("`{what}` was answered {line:?}"));
        let next = |_| {
            let mut line = String::new();
            self.said.read_line(&mut line).unwrap();
            line.truncate(line.trim_end_matches(['\n', '\r']).len());
            line
        };
        (0..count).map(next).collect()
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.ask = None;
        // A failed draw can leave the writer blocked on a full reply pipe.
        if std::thread::panicking() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

/// What a compiled view did since it was last asked.
#[derive(Default)]
pub(super) struct Did {
    pub(super) changed: bool,
    pub(super) overflow: Option<(u32, u32)>,
    pub(super) fault: Option<String>,
}

struct Shared {
    commands: bool,
    program: Arc<Mutex<Program>>,
    did: Did,
    /// What it last drew, a line for each element.
    lines: Vec<String>,
}

impl Shared {
    /// The first line of an answer that has but one.
    fn word(&mut self, what: &str) -> String {
        let said = self.program.lock().unwrap().ask(what).pop();
        self.heard(said.unwrap_or_default())
    }

    fn heard(&mut self, said: String) -> String {
        if let Some(why) = said.strip_prefix("@fault ") {
            self.did.fault.get_or_insert_with(|| why.to_owned());
        } else if let Some(rest) = said.strip_prefix("@overflow ") {
            let mut at = rest.split(' ').map_while(|w| w.parse::<u32>().ok());
            if let Some(span) = at.next().zip(at.next()) {
                self.did.overflow = self.did.overflow.or(Some(span));
            }
        }
        said
    }

    /// Has it do something, and keeps what came of it.
    fn act(&mut self, what: &str) -> Option<Update> {
        let said = self.word(what);
        let mut words = said.split(' ');
        let changed = words.next()?.parse().ok()?;
        let mut at = words.map_while(|w| w.parse().ok());
        let overflow = at.next().zip(at.next());
        self.did.changed |= changed;
        self.did.overflow = self.did.overflow.or(overflow);
        Some(Update {
            changed,
            overflow: overflow.map(|(start, end)| start..end),
        })
    }
}

/// A compiled view, as the window's host sees one.
struct Remote(Arc<Mutex<Shared>>);

impl Remote {
    fn act(&self, what: &str) -> Option<Update> {
        self.0.lock().unwrap().act(what)
    }
}

fn platform_property(words: &mut Words<'_>) -> byard_core::bridge::HostValue {
    use byard_core::bridge::HostValue;
    match words.word() {
        "int" => HostValue::Int(words.read()),
        "float" => HostValue::Float(words.read()),
        "floats" => HostValue::List(
            (0..words.read::<usize>())
                .map(|_| HostValue::Float(words.read()))
                .collect(),
        ),
        "list" => HostValue::List(
            (0..words.read::<usize>())
                .map(|_| platform_property(words))
                .collect(),
        ),
        "record" => HostValue::Record(
            (0..words.read::<usize>())
                .map(|_| (words.text(), platform_property(words)))
                .collect(),
        ),
        "bool" => HostValue::Bool(words.read()),
        "str" => HostValue::Str(words.text()),
        other => panic!("unknown platform property {other}"),
    }
}

#[test]
fn nested_platform_properties_preserve_order_and_boundaries() {
    use byard_core::bridge::HostValue;
    let mut words =
        Words("list 2 record 2 x61 bool true x62 list 0 floats 2 1.5 2.5 int 42".split(' '));
    assert_eq!(
        platform_property(&mut words),
        HostValue::List(vec![
            HostValue::Record(vec![
                ("a".into(), HostValue::Bool(true)),
                ("b".into(), HostValue::List(vec![]))
            ]),
            HostValue::List(vec![HostValue::Float(1.5), HostValue::Float(2.5)])
        ])
    );
    assert_eq!(platform_property(&mut words), HostValue::Int(42));
}

fn platform_element(words: &mut Words<'_>, column: &mut Column<'_>) {
    let id = words.read();
    let native: bool = words.read();
    let name = words.text();
    let anchor = words.text();
    let events = (0..words.read::<usize>())
        .map(|_| (words.text(), words.read::<usize>()))
        .collect();
    let values = (0..words.read::<usize>())
        .map(|_| {
            let key = words.text();
            let value = platform_property(words);
            (key, value)
        })
        .collect();
    if native {
        column.native_view(
            id,
            &name,
            (!anchor.is_empty()).then_some(anchor.as_str()),
            values,
            &words.style(),
        );
    } else {
        column.platform_view_with_events(
            id,
            &name,
            (!anchor.is_empty()).then_some(anchor.as_str()),
            values,
            events,
            &words.style(),
        );
    }
}

/// Puts an element, or what is said of the next one, in `column`: a line of what a
/// view drew.
fn element(line: &str, column: &mut Column<'_>) {
    let mut words = Words(line.split(' '));
    match words.word() {
        "area" => words.area(column),
        "effects" => words.effects(column),
        "light" => words.light(column),
        "scroll" => words.scroll(column),
        "turning" => words.turning(column),
        "screen" => column.screen(words.read()),
        "leaving" => column.leaving(words.read()),
        "left" => column.left(),
        "overlay" => column.overlay(Overlay {
            modal: words.read(),
            outside: words.read(),
            scrim: words.color(),
        }),
        "anchor_point" => column.anchor_point(words.read(), words.read()),
        "anchor_name" => column.anchor_name(words.read()),
        "anchor_to" => words.anchor_to(column),
        "anchor" => column.anchor(match words.word() {
            "Center" => Anchor::Center,
            "Top" => Anchor::Top,
            "Bottom" => Anchor::Bottom,
            "Start" => Anchor::Start,
            "End" => Anchor::End,
            other => panic!("{other} is no side of a window"),
        }),
        "clipmask" => words.clipmask(column),
        "path" => words.path(column),
        "ctext" => words.ctext(column),
        "cvector" => words.cvector(column),
        "shadows" => words.shadows(column),
        "grid" => {
            let style = words.style();
            column.open_grid(&style, &words.text(), &words.text());
        }
        "open" => column.open(&words.style()),
        "end_rows" => column.end_rows(),
        "close" => column.close(),
        "platform" => platform_element(&mut words, column),
        "canvas" => column.canvas(&words.style()),
        "vector" => column.vector(words.read(), &[0; 32 * 32 * 4], &words.style()),
        "image" => {
            let src = words.text();
            column.image(format_args!("{src}"), &words.style());
        }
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
            let lines = [words.read(), words.read()];
            let (interactive, enabled, control) = (words.read(), words.read(), words.read());
            let hint = format_args!("{hint}");
            let style = words.style();
            if interactive {
                column.text_field_lines(&value, hint, lines, enabled, control, &style);
            } else {
                column.text_field_sample_lines(hint, lines, enabled, control, &style);
            }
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
        "radio" => {
            let (picked, group) = (words.read(), words.read());
            let (enabled, control) = (words.read(), words.read());
            column.radio(picked, group, enabled, control, &words.style());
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

/// Generated modules use static names. Intern only those names, never data
/// supplied by the script or returned by a widget.
fn command_symbol(name: String) -> &'static str {
    use std::collections::HashSet;
    use std::sync::LazyLock;
    static NAMES: LazyLock<Mutex<HashSet<&'static str>>> = LazyLock::new(Mutex::default);
    let mut names = NAMES.lock().unwrap();
    if let Some(&held) = names.get(name.as_str()) {
        return held;
    }
    let held: &'static str = name.leak();
    names.insert(held);
    held
}

fn command_reply(out: &mut String, value: byard_core::bridge::HostValue) {
    use byard_core::bridge::HostValue;
    fn text(out: &mut String, s: &str) {
        out.push_str(" x");
        for byte in s.bytes() {
            let _ = write!(out, "{byte:02x}");
        }
    }
    match value {
        HostValue::Unit => out.push_str(" unit"),
        HostValue::Str(s) => {
            out.push_str(" str");
            text(out, &s);
        }
        HostValue::Int(n) => {
            let _ = write!(out, " int {n}");
        }
        HostValue::Float(n) => {
            let _ = write!(out, " float {n}");
        }
        HostValue::Bool(v) => {
            let _ = write!(out, " bool {v}");
        }
        HostValue::Record(fields) => {
            let _ = write!(out, " record {}", fields.len());
            for (key, v) in fields {
                text(out, &key);
                command_reply(out, v);
            }
        }
        other => panic!("unsupported command reply {other:?}"),
    }
}

impl View for Remote {
    fn take_platform_commands(&mut self) -> Vec<byard_platform::aot::PlatformCommand> {
        let shared = self.0.lock().unwrap();
        if !shared.commands {
            return Vec::new();
        }
        let lines = shared.program.lock().unwrap().ask("commands");
        lines
            .iter()
            .map(|line| {
                let mut words = Words(line.split(' '));
                let anchor = command_symbol(words.text());
                let name = command_symbol(words.text());
                let native = words.read::<bool>().then(|| [words.maybe(), words.maybe()]);
                let args = (0..words.read::<usize>())
                    .map(|_| platform_property(&mut words))
                    .collect();
                byard_platform::aot::PlatformCommand {
                    anchor,
                    name,
                    native,
                    args,
                }
            })
            .collect()
    }

    fn native_result(
        &mut self,
        action: usize,
        value: byard_core::bridge::HostValue,
    ) -> Option<Update> {
        let mut request = format!("reply {action}");
        command_reply(&mut request, value);
        self.act(&request)
    }

    fn draw(&self, column: &mut Column<'_>) {
        let mut shared = self.0.lock().unwrap();
        let mut said = shared.program.lock().unwrap().ask("draw");
        let mut drawn = Vec::new();
        // It asks for something in the middle, once it has said what comes
        // before.
        let asks = |line: &mut String| {
            ["@move ", "@rows ", "@enter ", "@scroll_fraction "]
                .iter()
                .any(|what| line.starts_with(what))
        };
        while let Some(asked) = said.pop_if(asks) {
            for line in &said {
                element(line, column);
            }
            drawn.append(&mut said);
            let mut words = Words(asked.split(' '));
            let now = match words.word() {
                "@move" => words.go(column),
                "@enter" => column.enter(words.read()).to_string(),
                "@scroll_fraction" => f64::from(column.scroll_fraction(words.read())).to_string(),
                _ => {
                    let (row, room) = (words.maybe(), words.maybe());
                    let mut shown = words.read()..words.read();
                    column.rows(row, room, &mut shown);
                    format!("{} {}", shown.start, shown.end)
                }
            };
            said = shared.program.lock().unwrap().ask(&now);
        }
        if let [line] = said.as_mut_slice()
            && line.starts_with('@')
        {
            let line = shared.heard(std::mem::take(line));
            if line == "@still" {
                for line in &shared.lines {
                    element(line, column);
                }
            }
            return;
        }
        for line in &said {
            element(line, column);
        }
        drawn.append(&mut said);
        shared.lines = drawn;
    }

    fn fonts(&self) -> byard_platform::aot::FontTable {
        let said = self.0.lock().unwrap().word("fonts");
        let mut table = byard_platform::aot::FontTable::default();
        let mut words = said.split_whitespace();
        while let Some(name) = words.next() {
            table.push(byard_platform::aot::FontFace {
                declared: unhexed(name),
                resolved: unhexed(words.next().unwrap()).into(),
                bytes: raw_bytes(words.next().unwrap()).into(),
            });
        }
        table
    }

    fn look(&self) -> Look {
        let said = self.0.lock().unwrap().word("look");
        let mut words = Words(said.trim_start().split(' '));
        Look {
            ground: words.four(),
            ink: words.four(),
            accent: words.four(),
            on_accent: words.color(),
            scrim: words.four(),
            dark: words.read(),
            light: std::array::from_fn(|_| words.four()),
            aurora: std::array::from_fn(|_| words.four()),
        }
    }

    fn animates(&self) -> bool {
        self.0.lock().unwrap().word("animates") == "true"
    }

    fn focus_path(&mut self, path: &mut dyn Iterator<Item = Target>) -> bool {
        let mut what = String::from("focus_path");
        for target in path {
            match target {
                Target::Action(id) => write!(what, " a{id}"),
                Target::Control(id) => write!(what, " c{id}"),
            }
            .unwrap();
        }
        self.0.lock().unwrap().word(&what) == "true"
    }

    fn touched(&mut self, touch: Touch) -> bool {
        let mut what = String::from("touch");
        for on in [
            touch.hovered,
            touch.pressed,
            touch.focused,
            touch.drop_target,
        ] {
            let _ = match on {
                Some(Target::Action(id)) => write!(what, " a{id}"),
                Some(Target::Control(id)) => write!(what, " c{id}"),
                None => write!(what, " -"),
            };
        }
        let _ = write!(what, " {} {}", touch.focus_visible, touch.dragging);
        self.0.lock().unwrap().word(&what) == "true"
    }

    fn window(&mut self, window: Window) -> Option<Update> {
        let Window {
            width,
            height,
            focused,
            system_dark,
            reduced_motion,
            safe_insets: [top, left, bottom, right],
        } = window;
        self.act(&format!(
            "window {width} {height} {focused} {system_dark} {reduced_motion} {top} {left} {bottom} {right}"
        ))
    }

    fn activate(&mut self, action: usize, with: &Details<'_>) -> Option<Range<u32>> {
        fn word(s: &str) -> &str {
            if s.is_empty() { "-" } else { s }
        }
        let mut what = format!("act {action}");
        let Details {
            x,
            y,
            width,
            height,
            dx,
            dy,
            key,
            amount,
            phase,
            precise,
            direction,
            files,
            urls,
            text,
            image,
            screen_x,
            screen_y,
            outside,
        } = with;
        for part in [x, y, width, height, dx, dy, amount, screen_x, screen_y] {
            let _ = write!(what, " {part:?}");
        }
        what.push_str(" x");
        for byte in key.bytes() {
            let _ = write!(what, "{byte:02x}");
        }
        let _ = write!(
            what,
            " {precise} {outside} {} {}",
            word(phase),
            word(direction)
        );
        for list in [*files, *urls] {
            let _ = write!(what, " {}", list.len());
            for value in list {
                what.push_str(" x");
                for byte in value.bytes() {
                    let _ = write!(what, "{byte:02x}");
                }
            }
        }
        if let Some(bytes) = image {
            let _ = write!(what, " {}", bytes.len());
            for byte in *bytes {
                let _ = write!(what, " {byte}");
            }
        } else {
            what.push_str(" -");
        }
        if let Some(value) = text {
            what.push_str(" x");
            for byte in value.bytes() {
                let _ = write!(what, "{byte:02x}");
            }
        }
        self.act(&what)?.overflow
    }

    fn input(&mut self, event: Input<'_>) -> Option<Range<u32>> {
        let what = match event {
            Input::Text { control, value } => {
                let mut what = format!("text {control} x");
                for byte in value.bytes() {
                    let _ = write!(what, "{byte:02x}");
                }
                what
            }
            Input::Submit { control } => format!("submit {control}"),
            Input::Toggle { control } => format!("toggle {control}"),
            Input::Slide { control, value } => format!("slide {control} {value:?}"),
        };
        self.act(&what)?.overflow
    }

    fn next_wake(&self) -> Option<u64> {
        self.0.lock().unwrap().word("wake").parse().ok()
    }

    fn turns(&mut self, moves: bool) {
        let _ = self.0.lock().unwrap().word(&format!("turns {moves}"));
    }

    fn turn(&mut self, id: usize, turn: Turn) -> Option<Update> {
        self.act(&format!("turn {id} {turn:?}"))
    }

    fn leave(&mut self, gone: &[usize]) -> Option<Update> {
        let mut what = String::from("leave");
        for id in gone {
            let _ = write!(what, " {id}");
        }
        self.act(&what)
    }

    fn advance(&mut self, now_ms: u64) -> Option<Update> {
        self.act(&format!("advance {now_ms}"))
    }
}

/// The compiled views of one program, running.
pub(super) struct Views(Arc<Mutex<Program>>);

impl Views {
    pub(super) fn start(exe: &Path) -> Self {
        let mut child = Command::new(exe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let ask = child.stdin.take();
        let said = BufReader::new(child.stdout.take().unwrap());
        Self(Arc::new(Mutex::new(Program { child, ask, said })))
    }

    /// Opens the view `named`, by its name, its edition and the time of day,
    /// in a window of `size`.
    pub(super) fn surfaces(&self, named: &str) -> Vec<String> {
        let mut program = self.0.lock().unwrap();
        program.ask(&format!("open {named}"));
        program.ask("surfaces")
    }

    pub(super) fn open(&self, named: &str, size: (f32, f32)) -> Host {
        self.attach(&format!("open {named}"), size)
    }

    pub(super) fn attach(&self, command: &str, size: (f32, f32)) -> Host {
        let mut shared = Shared {
            commands: false,
            program: Arc::clone(&self.0),
            did: Did::default(),
            lines: Vec::new(),
        };
        shared.commands = shared.word(command) == "commands";
        let shared = Arc::new(Mutex::new(shared));
        let mut runtime = Runtime::new(Remote(Arc::clone(&shared)), size);
        runtime.set_now_ms(0);
        Host { shared, runtime }
    }
}

/// The host of a window that shows a compiled view. One is kept through a
/// script, as a window is, so what it keeps from one frame to the next is
/// held to the interpreter too.
pub(super) struct Host {
    shared: Arc<Mutex<Shared>>,
    runtime: Runtime<Remote>,
}

impl Host {
    pub(super) fn configure(
        &mut self,
        transparent: bool,
        asked: (f32, f32),
        stretch: Option<(bool, bool)>,
    ) -> (f32, f32) {
        self.runtime.set_transparent(transparent);
        stretch.map_or(asked, |axes| self.runtime.panel_request(asked, axes))
    }

    /// Takes the view to `now_ms` and through `events`, and draws it so many
    /// times.
    pub(super) fn draw(&mut self, events: &[InputEvent], now_ms: u64, times: usize) -> Vec<String> {
        self.runtime.set_now_ms(now_ms);
        // A new frame is filled whatever the host thinks changed.
        let new = || {
            let mut frame = RenderFrame::new();
            frame.set_access_wanted(true);
            frame
        };
        let mut frame = new();
        self.runtime.evaluate_tick(&mut frame, events, &[]);
        for _ in 1..times {
            frame = new();
            self.runtime.evaluate_tick(&mut frame, &[], &[]);
        }
        let mut shown = described(&frame);
        shown.push(asks(self.runtime.wants_another_frame()));
        shown
    }

    /// What it did since this was last asked, and what it says of itself.
    pub(super) fn report(&self) -> (Did, Vec<String>) {
        let mut shared = self.shared.lock().unwrap();
        let said = shared.program.lock().unwrap().ask("report");
        (std::mem::take(&mut shared.did), said)
    }
}

fn round<const N: usize>(values: [f32; N], places: i32) -> [f32; N] {
    let unit = 10f32.powi(places);
    // Adding nothing makes a negative zero a plain one.
    values.map(|v| (v * unit).round() / unit + 0.0)
}

/// What a light is made of, positions to a hundredth of a pixel.
fn lit(light: &Light) -> String {
    let color = |v| round(v, 4);
    format!(
        " light={:?} dark={} {:?} {:?} {:?} edge={:?} rest={:?} at={:?} hand={:?} run={:?} colours={:?}",
        light.look,
        light.dark,
        color(light.color),
        color(light.halo),
        color(light.hot),
        light.edge,
        round([light.rest], 3),
        round(
            [light.at[0], light.at[1], light.reach[0], light.reach[1]],
            2
        ),
        round([light.hand[0], light.hand[1], light.heat, light.ring], 2),
        round(
            [light.press[0], light.press[1], light.run, light.press_alpha],
            2
        ),
        light.hand_colors.map(color),
    )
}

/// Where a transform puts the corner of the window, how much larger it draws
/// and how far it turns. Which point it turns round says nothing when it does
/// not turn.
fn turn(t: Transform) -> [f32; 5] {
    let [x, y] = round(t.apply_point([0.0, 0.0]), 2);
    let [sx, sy, by] = round([t.scale[0], t.scale[1], t.rotate], 3);
    [x, y, sx, sy, by]
}

/// Whether what draws is to draw again though nothing happens.
pub(super) fn asks(again: bool) -> String {
    format!("asks for another frame: {again}")
}

/// Compare each solid box, pane and press at its depth relative to fills and text.
fn surface_effects(
    frame: &RenderFrame,
    pieces: &mut Vec<(f32, String)>,
    clip: impl Fn(Option<u16>) -> Option<([f32; 4], [f32; 4])>,
) {
    let place = |v| round(v, 2);
    let color = |v| round(v, 4);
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
    for (ink, &at) in frame.ripples().iter().zip(frame.ripple_clips()) {
        let line = format!(
            "ripple {:?} {:?} {:?} radii={:?} smooth={:?} translate={:?} scale={:?} rotate={:?} origin={:?} clip={:?}",
            place(ink.rect),
            color(ink.color),
            round(ink.params, 4),
            place(ink.radii),
            ink.smooth,
            ink.t_translate,
            ink.t_scale,
            ink.t_rotate,
            ink.t_origin,
            clip(at)
        );
        pieces.push((ink.depth, line));
    }
    for (pane, &at) in frame.backdrops().iter().zip(frame.backdrop_clips()) {
        let line = format!(
            "backdrop {:?} {:?} radii={:?} smooth={:?} turn={:?} clip={:?} opacity={:?} blur={:?} saturation={:?} quality={}",
            place(pane.rect),
            color(pane.tint),
            place(pane.radii),
            pane.smooth,
            turn(pane.transform),
            clip(at),
            round([pane.opacity], 4),
            round([pane.blur], 4),
            round([pane.saturation], 4),
            pane.quality
        );
        pieces.push((pane.depth, line));
    }
}

/// What a frame shows, back to front, a line for each piece. Places are told
/// to a hundredth of a pixel, which two ways to add the same lengths up share.
pub(super) fn described(frame: &RenderFrame) -> Vec<String> {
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
    let mut pieces: Vec<(f32, String)> = Vec::new();
    surface_effects(frame, &mut pieces, clip);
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
        if let Some(ramp) = &edge.gradient {
            let _ = write!(line, " ramp={:?}", ramp.kind);
            let axis = round([ramp.angle, ramp.radius, ramp.offset], 3);
            let _ = write!(
                line,
                " {axis:?} {:?} {:?}",
                round(ramp.center, 3),
                ramp.stops
            );
        }
        line.extend(
            edge.light
                .map(|light| lit(&frame.lights()[light.index as usize])),
        );
        pieces.push((depth, line));
    }
    let texts = frame.texts().iter().zip(frame.text_depths());
    let texts = texts.zip(frame.text_clips()).zip(frame.text_wraps());
    for (((text, &depth), &at), wrap) in texts {
        let line = format!(
            "text {:?} at={:?} size={:?} weight={} line={:?} tracking={:?} {:?} {:?} lines={} cut={} family={:?} axes={:?} wrap={:?} clip={:?}",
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
            text.variations,
            wrap.map(|w| round([w], 2)),
            clip(at)
        );
        pieces.push((depth, line));
    }
    drawing_pieces(frame, &mut pieces, clip);
    pieces.extend(groups(frame));
    // The greater the depth, the further back.
    pieces.sort_by(|(a, _), (b, _)| b.total_cmp(a));
    let ground = std::iter::once(format!("ground {:?}", round(frame.ground(), 3)));
    ground
        .chain(std::iter::once(format!(
            "cursor {:?}",
            frame.pointer_cursor()
        )))
        .chain(pieces.into_iter().map(|(_, line)| line))
        .chain(counted(frame))
        .chain(told(frame))
        .collect()
}

fn drawing_pieces<T: std::fmt::Debug>(
    frame: &RenderFrame,
    pieces: &mut Vec<(f32, String)>,
    clip: impl Fn(Option<u16>) -> T,
) {
    let color = |v| round(v, 4);
    for (icon, &at) in frame.vector_instances().iter().zip(frame.vector_clips()) {
        pieces.push((
            icon.depth,
            format!(
                "vector {:?} {:?} range={} clip={:?}",
                round(icon.screen_rect, 2),
                color(icon.color),
                icon.px_range,
                clip(at)
            ),
        ));
    }
    for tex in frame.textures() {
        pieces.push((
            0.0,
            format!(
                "texture {:?} {:?} fit={:?} r={:?} smooth={} opacity={}",
                tex.src,
                round(tex.rect, 2),
                tex.fit,
                round(tex.radii, 2),
                (tex.smooth * 100.0).round() / 100.0,
                (tex.opacity * 100.0).round() / 100.0,
            ),
        ));
    }
    for ((shape, &depth), &at) in frame
        .canvas_shapes()
        .iter()
        .zip(frame.canvas_depths())
        .zip(frame.canvas_clips())
    {
        pieces.push((depth, format!("shape {} {:?} stroke={:?} {:?} fill={:?} {:?} halo={} width={} cap={} dash={:?} offset={} opacity={} turn={:?} clip={:?}",shape.kind,round(shape.params,3),color(shape.stroke_color),shape.stroke_gradient,color(shape.fill_color),shape.fill_gradient,shape.halo,shape.stroke_width,shape.cap,shape.dash,shape.dash_offset,shape.opacity,turn(shape.transform),clip(at))));
    }
    for ((fill, &depth), &at) in frame
        .fills()
        .iter()
        .zip(frame.fill_depths())
        .zip(frame.fill_clips())
    {
        let mesh = &fill.mesh;
        pieces.push((
            depth,
            format!(
                "path {:?} {:?} {:?} line={} opacity={} turn={:?} clip={:?} gradient={:?}",
                mesh.vertices,
                mesh.indices,
                color(fill.color),
                mesh.line,
                fill.opacity,
                turn(fill.transform),
                clip(at),
                fill.gradient
            ),
        ));
    }
}

/// What is painted apart and put in its place whole.
fn groups(frame: &RenderFrame) -> impl Iterator<Item = (f32, String)> {
    frame.groups().iter().map(|group| {
        let mut line = format!("group opacity={:?}", round([group.opacity], 4));
        if group.rotate.abs() > 0.0 {
            let [x, y] = group.pivot;
            let _ = write!(line, " turn={:?}", round([group.rotate, x, y], 3));
        }
        (group.depth, line)
    })
}

/// How much there is of what is not told piece by piece.
fn counted(frame: &RenderFrame) -> impl Iterator<Item = String> {
    let all = [
        ("picture", frame.texture_depths().len()),
        ("shape", frame.canvas_depths().len()),
        ("layer", frame.layer_marks().len()),
    ];
    let some = all.into_iter().filter(|(_, count)| *count > 0);
    some.map(|(what, count)| format!("{count} of {what}"))
}

/// What an assistive technology is told, a line for each node in reading
/// order. A node is known by its place: what numbers them is the host's own.
fn told(frame: &RenderFrame) -> Vec<String> {
    let Some(tree) = frame.access() else {
        return Vec::new();
    };
    let place = |id| tree.nodes.iter().position(|node| node.id == id);
    let line = |(at, node): (usize, &AccessNode)| {
        let r = node.bounds;
        let bounds = [r.x, r.y, r.width, r.height].map(|v| (v * 10.0).round() / 10.0 + 0.0);
        let mut line = format!("node {at} {:?} {:?}", node.role, node.name);
        if let Some(inside) = node.parent.and_then(place) {
            let _ = write!(line, " in {inside}");
        }
        for (what, said) in [
            ("about", node.description.as_ref().map(|d| format!("{d:?}"))),
            ("value", node.value.as_ref().map(|v| format!("{v:?}"))),
            ("text", node.text.as_ref().map(|t| format!("{t:?}"))),
        ] {
            if let Some(said) = said {
                let _ = write!(line, " {what}={said}");
            }
        }
        if !node.position.is_empty() {
            let _ = write!(line, " pos={:?}", node.position);
        }
        let _ = write!(
            line,
            " {:?} {:?} {:?} {bounds:?}",
            node.flags, node.actions, node.live
        );
        line
    };
    let focus = tree.focus.and_then(place);
    let focus = focus.map(|at| format!("the keyboard is on node {at}"));
    tree.nodes
        .iter()
        .enumerate()
        .map(line)
        .chain(focus)
        .collect()
}
