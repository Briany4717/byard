//! The other half of `equivalence.rs`: this file is part of the program that
//! test writes and builds, beside the compiled views, and is no module of the
//! test itself.
//!
//! It holds one view at a time and does what each line it is sent asks: draw,
//! run an action, let the clock move. What a view draws goes back as the words
//! `picture.rs` reads, and what it says of itself in the words the
//! interpreter's layout record uses. It decides nothing: the test gives the
//! elements to the window's own host, sends that the events a window would, and
//! holds the two to each other.

use std::fmt::{Arguments, Debug, Display, Write as _};
use std::ops::Range;

/// One use of a control or of the clock.
#[derive(Clone, Copy)]
pub enum Act<'a> {
    /// An action, with the numbers and the key its event hands over.
    Act(
        usize,
        [f64; 9],
        &'a str,
        [&'static str; 2],
        [bool; 2],
        [&'a [String]; 2],
        Option<&'a str>,
        Option<&'a [u8]>,
    ),
    Tap(usize),
    Text(usize, &'a str),
    Submit(usize),
    Toggle(usize),
    Slide(usize, f64),
}

/// What a view answers: whether state changed, and where it overflowed.
pub type Answer = Option<(bool, Option<Range<u32>>)>;

/// A mounted view of any compiled module.
pub trait Mounted {
    fn draw(&self, screen: &mut Screen);
    fn surfaces(&mut self) -> String {
        String::new()
    }
    fn select(&mut self, _key: usize) {}
    /// The colours it is painted with where it names none.
    fn look(&self) -> Said;
    fn fonts(&self) -> Said;
    fn act(&mut self, act: Act<'_>) -> Answer;
    fn commands(&mut self) -> String {
        String::new()
    }
    fn has_commands(&self) -> bool {
        false
    }
    fn reply(&mut self, _id: usize, _words: std::str::Split<'_, char>) -> Result<Answer, String> {
        Err("this view has no command handlers".into())
    }
    fn advance(&mut self, now_ms: u64) -> Answer;
    fn next_wake(&self) -> Option<u64>;
    /// Whether the picture is still on its way somewhere.
    fn animates(&self) -> bool;
    /// Tells it what is hovered, pressed and focused, each a control or not and
    /// its number, whether the last one shows it and whether the second is
    /// dragged.
    fn focus_path(&mut self, path: &[(bool, usize)]) -> bool;
    fn touch(&mut self, on: [Option<(bool, usize)>; 4], is: [bool; 2]) -> bool;
    /// Tells it `[width, height]` and `[focused, dark, less motion]`.
    fn window(&mut self, size: [f64; 2], is: [bool; 3], safe_insets: [f64; 4]) -> Answer;
    fn turns(&mut self, moves: bool);
    fn turn(&mut self, id: usize, turn: &str) -> Answer;
    fn leave(&mut self, gone: &[usize]) -> Answer;
    fn state(&self) -> &[i64];
    fn take_init_overflow(&mut self) -> Option<Range<u32>> {
        None
    }
}

/// A line of what was said, a word for each value.
#[derive(Default)]
pub struct Said(pub(crate) String);

impl Said {
    pub fn say(mut self, value: impl Say) -> Self {
        value.say(&mut self.0);
        self
    }

    /// The case of an enum, by its name.
    pub fn case(mut self, value: impl Debug) -> Self {
        let _ = write!(self.0, " {value:?}");
        self
    }

    pub fn text(self, text: impl Display) -> Self {
        self.bytes(text.to_string().as_bytes())
    }
    pub fn bytes(mut self, text: &[u8]) -> Self {
        self.0.push_str(" x");
        for byte in text {
            let _ = write!(self.0, "{byte:02x}");
        }
        self
    }

    /// A word of the language, or none.
    pub fn word(mut self, word: Option<&str>) -> Self {
        let _ = write!(self.0, " {}", word.unwrap_or("-"));
        self
    }

    /// [`text`](Self::text) that may be left unsaid.
    pub fn words(self, text: Option<Arguments<'_>>) -> Self {
        match text {
            Some(text) => self.text(text),
            None => self.word(None),
        }
    }

    pub fn also(mut self, more: Self) -> Self {
        self.0.push_str(&more.0);
        self
    }
}

/// What goes on a line by its value.
pub trait Say {
    fn say(&self, out: &mut String);
}

macro_rules! say {
    ($($kind:ty)*) => {$(
        impl Say for $kind {
            fn say(&self, out: &mut String) {
                let _ = write!(out, " {self:?}");
            }
        }
    )*};
}
say!(f32 f64 bool u16 u32 u64 usize i64);

impl<T: Say> Say for Option<T> {
    fn say(&self, out: &mut String) {
        match self {
            Some(value) => value.say(out),
            None => out.push_str(" -"),
        }
    }
}

impl<T: Say, const N: usize> Say for [T; N] {
    fn say(&self, out: &mut String) {
        self.iter().for_each(|side| side.say(out));
    }
}

/// A control on screen, by what is needed to use it.
struct Control {
    kind: &'static str,
    id: usize,
}

/// What is described together: the page, or a layer over it, which comes after all
/// that was written before it.
#[derive(Default)]
struct Layer {
    lines: String,
    depth: usize,
    controls: Vec<Control>,
}

/// What one visit of a view sent.
#[derive(Default)]
pub struct Screen {
    /// The page first.
    layers: Vec<Layer>,
    /// The layers that are open, the innermost last.
    inside: Vec<usize>,
    /// Whether the container that comes next is one.
    over: bool,
    /// Each element as `picture.rs` reads it.
    picture: String,
    /// How much of that was sent on already.
    sent: usize,
    /// Whether some rows of a list were left out, as they are out of view. They
    /// are not gone, and what is in them is still there to be used.
    partial: bool,
}

impl Screen {
    /// Writes an element down with all it is drawn from.
    pub fn sent(&mut self, kind: &str, said: &Said) {
        let _ = writeln!(self.picture, "{kind}{}", said.0);
    }

    /// Has the window say where `parts`, on their way to what they are, are now.
    /// It is asked in the middle of a draw, as that is when it is known.
    pub fn go<T: Display + std::str::FromStr>(&mut self, how: Said, parts: &mut [T]) {
        self.asks("move", how, parts);
    }

    /// Has the window say which of the rows in `shown` are in view.
    pub fn rows(&mut self, how: Said, shown: &mut Range<usize>) {
        let mut now = [shown.start, shown.end];
        self.asks("rows", how, &mut now);
        self.partial |= now != [shown.start, shown.end];
        *shown = now[0]..now[1];
    }

    /// Has the window say whether the element that comes next is new.
    pub fn enter(&mut self, id: usize, first: &mut bool) {
        let how = Said::default().say(id);
        self.asks("enter", how, std::slice::from_mut(first));
    }

    /// Has the window say how far a collapsing header has folded (`0.0..=1.0`).
    pub fn scroll_fraction(&mut self, id: usize, fraction: &mut f64) {
        let how = Said::default().say(id);
        self.asks("scroll_fraction", how, std::slice::from_mut(fraction));
    }

    /// Asks the window for `parts`, once it has what was drawn before.
    fn asks<T: Display + std::str::FromStr>(&mut self, what: &str, how: Said, parts: &mut [T]) {
        let mut asked = how.0;
        for part in &*parts {
            let _ = write!(asked, " {part}");
        }
        let drawn = &self.picture[self.sent..];
        self.sent = self.picture.len();
        let asked = format!("{}\n{drawn}@{what}{asked}\n", drawn.lines().count() + 1);
        let mut answer = String::new();
        let mut out = std::io::stdout().lock();
        let said = std::io::Write::write_all(&mut out, asked.as_bytes())
            .and_then(|()| std::io::Write::flush(&mut out))
            .and_then(|()| std::io::stdin().read_line(&mut answer));
        assert!(said.is_ok(), "the window went away");
        for (part, word) in parts.iter_mut().zip(answer.trim_end().split(' ')) {
            if let Ok(now) = word.parse() {
                *part = now;
            }
        }
    }

    fn here(&mut self) -> &mut Layer {
        if self.layers.is_empty() {
            self.layers.push(Layer::default());
        }
        let at = self.inside.last().copied().unwrap_or_default();
        &mut self.layers[at]
    }

    fn line(&mut self, text: Arguments<'_>) {
        let here = self.here();
        let _ = writeln!(here.lines, "{:1$}{text}", "", here.depth * 2);
    }

    /// Says that the container that comes next is a layer over the window, which is
    /// no element but what is in it.
    pub fn layer(&mut self) {
        self.over = true;
    }

    pub fn open(&mut self, text: Arguments<'_>) {
        if std::mem::take(&mut self.over) {
            self.here();
            self.inside.push(self.layers.len());
            self.layers.push(Layer::default());
            return;
        }
        self.line(text);
        self.here().depth += 1;
    }

    pub fn close(&mut self) {
        match self.here().depth.checked_sub(1) {
            Some(depth) => self.here().depth = depth,
            None if self.inside.pop().is_some() => {}
            None => self.line(format_args!("a close with nothing open")),
        }
    }

    fn controls(&self) -> impl Iterator<Item = &Control> {
        self.layers.iter().flat_map(|layer| &layer.controls)
    }

    pub fn leaf(&mut self, text: Arguments<'_>) {
        self.line(text);
    }

    /// Keeps an element that a press on does something, which is recorded as
    /// what it is and no more.
    pub fn area(&mut self, tap: Option<usize>) {
        if let Some(id) = tap {
            self.here().controls.push(Control { kind: "tap", id });
        }
    }

    pub fn control(&mut self, kind: &'static str, id: usize, line: Arguments<'_>) {
        self.line(line);
        self.here().controls.push(Control { kind, id });
    }

    /// A button is recorded as the box it is, with its label inside.
    pub fn button(
        &mut self,
        id: usize,
        label: impl Display,
        size: [impl Debug; 2],
        text: impl Debug,
    ) {
        let [w, h] = size;
        self.control("tap", id, format_args!("Button w={w:?} h={h:?}"));
        self.here().depth += 1;
        self.text(label, [&None::<f32>, &None::<f32>], text);
        self.here().depth -= 1;
    }

    pub fn text(&mut self, label: impl Display, extent: [&dyn Debug; 2], size: impl Debug) {
        let [w, h] = extent;
        self.line(format_args!(
            "Text {:?} w={w:?} h={h:?} size={size:?}",
            label.to_string()
        ));
    }
}

/// Answers for one compiled module, whose types are its own.
#[macro_export]
macro_rules! mounted {
    ($module:ident $(, $roots:ident)? $(; $take:ident)?) => {
        impl $crate::host::Mounted for $crate::$module::View {
            $(
            fn has_commands(&self) -> bool { true }
            fn commands(&mut self) -> String {
                use $crate::$module::PlatformProp as Prop;
                use std::fmt::Write as _;
                let mut lines=String::new();
                for command in self.$take() {
                    let mut line=$crate::host::Said::default().text(command.anchor).text(command.name).say(command.native.is_some());
                    if let Some(arms)=command.native {line=line.say(arms);}
                    line=line.say(command.args.len());
                    for arg in command.args {
                        line=match arg {
                            Prop::Int(n)=>line.word(Some("int")).say(n),
                            Prop::Float(n)=>line.word(Some("float")).say(n),
                            Prop::Bool(n)=>line.word(Some("bool")).say(n),
                            Prop::Str(s)=>line.word(Some("str")).text(s),
                            _=>panic!("unexpected command argument"),
                        };
                    }
                    let _=writeln!(lines,"{}",line.0.trim_start());
                }
                lines
            }
            fn reply(&mut self,id:usize,mut words:std::str::Split<'_,char>)->Result<$crate::host::Answer,String>{
                use $crate::$module::{PlatformProp as Prop, Details};
                use $crate::host::{number,unhexed};
                fn read(words:&mut std::str::Split<'_,char>)->Result<Prop,String>{
                    Ok(match words.next() {
                        Some("int")=>Prop::Int(number(words.next())?),
                        Some("float")=>Prop::Float(number(words.next())?),
                        Some("bool")=>Prop::Bool(number(words.next())?),
                        Some("str")=>Prop::Str(unhexed(words.next())?),
                        Some("record")=>{
                            let count:usize=number(words.next())?;
                            let mut fields=Vec::new();
                            for _ in 0..count {
                                fields.push((unhexed(words.next())?,read(words)?));
                            }
                            Prop::Record(fields)
                        }
                        _=>return Err("invalid command reply".into())
                    })
                }
                let reply=if words.clone().next()==Some("unit"){None}else{Some(read(&mut words)?)};
                Ok(self.act(id,&Details{reply:reply.as_ref(),..Details::default()}).map(|u|(u.changed,u.overflow)))
            }
            )?
            $(
            fn surfaces(&mut self) -> String {
                use std::fmt::Write as _;
                let mut result = String::new();
                let _=self.set_screens([("DP-1".into(),String::new(),[0.0,0.0,1280.0,720.0,1.0]),("HDMI-A-1".into(),String::new(),[1280.0,0.0,1600.0,900.0,1.5])]);
                self.$roots(|spec| {
                    let _ = writeln!(result, "{} {} {} {:?} {:?} {:?} {:?} {:?} {:?} {} {} {} {} {} {:?} {:?}",
                        spec.key, spec.size.0, spec.size.1,spec.name.unwrap_or(&spec.title), spec.title, spec.position,
                        spec.min_size, spec.max_size, spec.titlebar_buttons_offset, spec.hidden,
                        spec.resizable, spec.decorations, spec.transparent, spec.handles_close,spec.panel,spec.screen);
                });
                result
            }
            fn select(&mut self, key:usize) { self.select_window(key); }
            )?
            fn fonts(&self)->$crate::host::Said {
                let mut said=$crate::host::Said::default();
                for &(name,family,data) in $crate::$module::FONTS{
                    said=said.text(name).text(family).bytes(data);
                }
                said
            }
            fn look(&self) -> $crate::host::Said {
                let $crate::$module::Look { ground, ink, accent, on_accent, scrim, dark, light, aurora } = Self::look(self);
                let said = $crate::host::Said::default().say(ground).say(ink).say(accent).say(on_accent).say(scrim);
                said.say(dark).say(light).say(aurora)
            }

            fn draw(&self, screen: &mut $crate::host::Screen) {
                use $crate::$module::{Area, Curve, Effects, Event, Glow, Moving, Node, Props, Ramp};
                use $crate::host::Said;
                // Taken apart with no `..`, so a property cannot be left out.
                fn all(props: &Props) -> Said {
                    let &Props {
                        shape, row, rtl, place, wrap, scrolls, width, height, min_width, min_height, max_width,
                        max_height, gap, row_gap, columns: _, rows: _, col_gap, grid_col, grid_row, col_span, row_span, padding, margin, align, justify, align_self,
                        grow, basis, shrink, bg, radius, smooth, border, border_width, opacity,
                        carries, cut, color, size, weight, line, tracking, family,variations,text_wrap, max_lines, clip,
                        text_align, hint, selection, indicator, fit, border_gap, group_mode, group_param,
                    } = props;
                    let said = Said::default().case(shape).say(row).say(rtl).case(place).say(wrap).say(scrolls);
                    let said = said.say(width).say(height).say(min_width).say(min_height);
                    let said = said.say(max_width).say(max_height).say(gap).say(row_gap);
                    let said = said.say(col_gap).say(grid_col).say(grid_row).say(col_span).say(row_span);
                    let said = said.say(padding).say(margin).case(align).case(justify);
                    let said = match align_self {
                        Some(align) => said.case(align),
                        None => said.say(None::<bool>),
                    };
                    let said = said.say(grow).say(basis).say(shrink).say(bg).say(radius);
                    let said = said.say(smooth).say(border).say(border_width).say(opacity);
                    let said = said.say(carries).say(cut).say(color).say(size).say(weight).say(line);
                    let mut said = said.say(tracking).say(family);
                    for (tag, val) in variations {
                        said = said.say(u32::from_be_bytes(tag)).say(val);
                    }
                    let said = said.say(text_wrap).say(max_lines).say(clip);
                    said.case(text_align).say(hint).say(selection).say(indicator).case(fit).say(border_gap).say(usize::from(group_mode)).say(group_param)
                }
                let none = Said::default;
                let curve = |said: Said, curve: Curve| match curve {
                    Curve::Linear(ms) => said.word(Some("Linear")).say([ms, 0.0, 0.0]),
                    Curve::EaseIn(ms) => said.word(Some("EaseIn")).say([ms, 0.0, 0.0]),
                    Curve::EaseOut(ms) => said.word(Some("EaseOut")).say([ms, 0.0, 0.0]),
                    Curve::EaseInOut(ms) => said.word(Some("EaseInOut")).say([ms, 0.0, 0.0]),
                    Curve::Spring { stiffness, damping, velocity } => {
                        said.word(Some("Spring")).say([stiffness, damping, velocity])
                    }
                };
                let moves = |said: Said, moves: Option<(usize, Curve)>| match moves {
                    Some((id, how)) => curve(said.say(id), how),
                    None => said.word(None),
                };
                let ramp = |said: Said, ramp: Option<&Ramp>| {
                    let Some(ramp) = ramp else {
                        return said.word(None);
                    };
                    let &Ramp { kind, angle, center, radius, count, stops, moves: how } = ramp;
                    let mut said = said.case(kind).say(angle).say(center).say(radius).say(count);
                    for (color, at) in &stops[..count] {
                        said = said.say(*color).say(*at);
                    }
                    moves(said, how)
                };
                use $crate::$module::{Plays, Start};
                let start = |how: Said, from: Start<'_>| match from {
                    Start::Before => how.word(None),
                    Start::Numbers(from) => {
                        let how = how.word(Some("numbers")).say(from.len());
                        from.iter().fold(how, |how, part| how.say(*part))
                    }
                    Start::Color(from) => how.word(Some("packed")).say(from),
                };
                let played = |how: Said, plays: Option<&Plays<'_>>| match plays {
                    None => how.word(None),
                    Some(&Plays { times, back, wait, waits_again, again, from, whole }) => {
                        let how = how.word(Some("plays")).say(times).say(back).say(wait);
                        start(how.say(waits_again).say(again).say(whole), from)
                    }
                };
                let ask = |screen: &mut $crate::host::Screen, how: Said, value: Moving<'_>| match value {
                    Moving::Numbers(parts) => screen.go(how, parts),
                    Moving::Color(color) => {
                        screen.go(how.word(Some("color")), std::slice::from_mut(color));
                    }
                };
                self.visit(|node| match node {
                    Node::Turning { id, how, turn, back } => {
                        let turn = turn.map(|(time, back)| format!("{time} {back}"));
                        let said = none().say(id).case(how).word(turn.as_deref()).say(back);
                        screen.sent("turning", &said);
                    }
                    Node::Screen { arrives } => screen.sent("screen", &none().say(arrives)),
                    Node::Overlay { modal, outside, scrim } => {
                        screen.sent("overlay", &none().say(modal).say(outside).say(scrim));
                        screen.layer();
                    }
                    Node::Anchor(anchor) => screen.sent("anchor", &none().case(anchor)),
                    Node::AnchorPoint(x,y)=>screen.sent("anchor_point",&none().say(x).say(y)),
                    Node::AnchorName(id)=>screen.sent("anchor_name",&none().say(id)),
                    Node::AnchorTo {to,edge,align,gap,flip,match_width,dismiss}=>screen.sent("anchor_to",&none().say(to).case(edge).case(align).say(gap).say(flip).say(match_width).say(dismiss)),
                    Node::Enter { id, first } => screen.enter(id, first),
                    Node::Leaving { id } => screen.sent("leaving", &none().say(id)),
                    Node::Left => screen.sent("left", &none()),
                    Node::EndRows => screen.sent("end_rows", &none()),
                    Node::Rows { tall, room, shown } => screen.rows(none().say(tall).say(room), shown),
                    Node::Move { id, laid, curve: how, plays, value } => {
                        let how = played(curve(none().say(id).say(laid), how), plays).word(None);
                        ask(screen, how, value);
                    }
                    Node::Steps { id, laid, over_ms, plays, steps, value } => {
                        let still = $crate::$module::Curve::Linear(0.0);
                        let how = played(curve(none().say(id).say(laid), still), Some(plays));
                        let mut how = how.word(Some("through")).say(over_ms).say(steps.len());
                        for &(at, ease, value) in steps {
                            how = start(curve(how.say(at), ease), value);
                        }
                        ask(screen, how, value);
                    }
                    Node::Platform{id,native,events,name,anchor,values,props:p}=>{
                        use $crate::$module::PlatformProp as Prop;
                        let mut line=none().say(id).say(native).text(name).text(anchor.unwrap_or_default()).say(events.len());
                        for (event,action) in events {line=line.text(event).say(action);}
                        line=line.say(values.len());
                        fn property(line: Said, value: Prop) -> Said {
                            match value {
                                Prop::Int(n) => line.word(Some("int")).say(n),
                                Prop::Float(n) => line.word(Some("float")).say(n),
                                Prop::Bool(v) => line.word(Some("bool")).say(v),
                                Prop::Str(s) => line.word(Some("str")).text(s),
                                Prop::Floats(ns) => { let start = line.word(Some("floats")).say(ns.len()); ns.into_iter().fold(start, |l,n| l.say(n)) },
                                Prop::List(items) => {
                                    let start = line.word(Some("list")).say(items.len());
                                    items.into_iter().fold(start, property)
                                }
                                Prop::Record(fields) => {
                                    let start = line.word(Some("record")).say(fields.len());
                                    fields.into_iter().fold(start, |l,(key,v)| property(l.text(key),v))
                                }
                            }
                        }
                        for (key,v) in values {
                            line = property(line.text(key),v);
                        }
                        screen.sent("platform",&line.also(all(p)));
                    }
                    Node::Canvas {props:p}=>{
                        screen.sent("canvas",&all(p));
                        screen.leaf(format_args!("Canvas w={:?} h={:?}",p.width.unwrap_or_default(),p.height.unwrap_or_default()));
                    }
                    Node::Drawing {primitive,dash,dash_offset,halo,commands,gradient,outline,fill,stroke,width,opacity,cap,join,even_odd}=>{
                        use $crate::$module::Segment as S;
                        use $crate::$module::Primitive as P;
                        let shape=match primitive {
                            Some(P::Arc(c))=>none().word(Some("arc")).say(c),
                            Some(P::Line(c))=>none().word(Some("line")).say(c),
                            Some(P::Rect(c))=>none().word(Some("rect")).say(c),
                            Some(P::Ngon(c))=>none().word(Some("ngon")).say(c),
                            Some(P::Bezier(c))=>none().word(Some("bezier")).say(c),
                            None=>none().word(Some("path")),
                        };
                        let mut said=ramp(ramp(shape.say(dash).say(dash_offset).say(halo),gradient),outline).say(fill).say(stroke).say(width).say(opacity).say(usize::from(cap)).say(usize::from(join)).say(even_odd);
                        for &cmd in commands {
                            said=match cmd {
                                S::Move(p)=>said.word(Some("move")).say(p),
                                S::Line(p)=>said.word(Some("line")).say(p),
                                S::Quad(a,p)=>said.word(Some("quad")).say(a).say(p),
                                S::Cubic(a,b,p)=>said.word(Some("cubic")).say(a).say(b).say(p),
                                S::Close=>said.word(Some("close")),
                            };
                        }
                        screen.sent("path",&said);
                    }
                    Node::ClipMask { commands, even_odd } => {
                        use $crate::$module::Segment as S;
                        let mut said = none().say(even_odd);
                        for &cmd in commands {
                            said = match cmd {
                                S::Move(p) => said.word(Some("move")).say(p),
                                S::Line(p) => said.word(Some("line")).say(p),
                                S::Quad(a, p) => said.word(Some("quad")).say(a).say(p),
                                S::Cubic(a, b, p) => said.word(Some("cubic")).say(a).say(b).say(p),
                                S::Close => said.word(Some("close")),
                            };
                        }
                        screen.sent("clipmask", &said);
                    }
                    Node::CanvasText { text, x, y, align, size, weight, family, tracking, color, opacity } => {
                        let said = none().text(text).say(x).say(y).say(usize::from(align)).say(size).say(weight).say(family).say(tracking).say(color).say(opacity);
                        screen.sent("ctext", &said);
                    }
                    Node::CanvasVector { slot, fill, opacity, .. } => {
                        screen.sent("cvector", &none().say(slot).say(fill).say(opacity));
                    }
                    Node::Shadows { cast, moves: how } => {
                        let mut said = moves(none(), how);
                        for shadow in cast {
                            let &$crate::$module::Shadow { x, y, blur, spread, color } = shadow;
                            said = said.say([x, y, blur, spread]).say(color);
                        }
                        screen.sent("shadows", &said);
                    }
                    Node::Effects(effects) => {
                        let Effects {
                            translate, scale, rotate, origin, gradient, gradient_offset, overlay,
                            veil, outline, outline_width, outline_offset, blur, refract, backdrop_tint, blur_saturation, blur_quality, cursor, ripple, ripple_active, ripple_radius, ripple_duration,
                        } = effects;
                        let said = none().say(*translate).say(*scale).say(*rotate).say(*origin);
                        let said = ramp(said, gradient.as_ref()).say(*gradient_offset);
                        let said = ramp(said.say(*overlay), veil.as_ref());
                        let said = said.say(*outline).say(*outline_width).say(*outline_offset);
                        let said = said.say(*blur).say(*refract).say(*backdrop_tint).say(*blur_saturation).say(*blur_quality);
                        let said = said.word(*cursor).say(*ripple).say(*ripple_active).say(*ripple_radius).say(*ripple_duration);
                        screen.sent("effects", &said);
                    }
                    Node::Light(glow) => {
                        let &Glow {
                            color, halo, rest, clear, at, reach, hand, aurora, first,
                        } = glow;
                        let mut said = none().say(color).say(halo).say(rest).say(clear).say(at).say(reach);
                        for kept in [hand, aurora] {
                            said = said.say(kept.map(|(id, _)| id)).say(kept.map(|(_, on)| on));
                        }
                        screen.sent("light", &said.say(first));
                    }
                    Node::Scroll {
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
                        scroll_fraction,
                    } => {
                        use $crate::$module::{Along, Snap, SnapAlign};
                        let said = along.into_iter().fold(none().say(id), |said, along| match along {
                            Along::Still => said.word(Some("still")),
                            Along::Own => said.word(Some("own")),
                            Along::At(at) => said.word(Some("at")).say(at),
                            Along::Kept(at, control) => said.word(Some("kept")).say(at).say(control),
                        });
                        let said = said.word(Some(match snap {
                            Snap::None => "none",
                            Snap::Page => "page",
                            Snap::Item => "item",
                        }));
                        let said = said.word(Some(match snap_align {
                            SnapAlign::Start => "start",
                            SnapAlign::Center => "center",
                            SnapAlign::End => "end",
                        }));
                        let said = match snap_spring {
                            Some(how) => curve(said.say(true), how),
                            None => said.say(false),
                        };
                        let said = match page {
                            Some((value, control)) => said.say(Some(value)).say(control),
                            None => said.say(Option::<i64>::None),
                        };
                        let said = said
                            .say(page_count)
                            .say(end_threshold)
                            .say(end_reached)
                            .say(pull_refresh)
                            .say(refresh)
                            .say(collapse_header)
                            .say(collapse_min);
                        screen.sent("scroll", &said);
                        if let Some(fraction) = scroll_fraction {
                            screen.scroll_fraction(id, fraction);
                        }
                    }
                    Node::Area(area) => {
                        let &Area {
                            id, on, measured, enabled, focused, autofocus, tracked, drop_accept, drag_region, through, apart, role, hidden, label, description,
                            value, checked, mixed, selected, expanded, disabled, live, range, position,
                        } = area;
                        let said = none().say(id).say(measured).say(enabled).say(tracked).say(through).say(drag_region);
                        let said = drop_accept.into_iter().fold(said, |out, flag| out.say(flag));
                        let said = said.say(apart).say(focused).say(autofocus).word(role);
                        let said = said.say(hidden).words(label).words(description).words(value);
                        let said = said.say(checked).say(mixed).say(selected).say(expanded);
                        let mut said = said.say(disabled).word(live);
                        for end in range {
                            said = said.say(end);
                        }
                        for pos in position {
                            said = said.say(pos);
                        }
                        for &(event, action) in on {
                            said = said.case(event).say(action);
                        }
                        screen.sent("area", &said);
                        let tap = on.iter().find(|(event, _)| *event == Event::Tap);
                        screen.area(tap.map(|(_, action)| *action));
                    }
                    Node::Open { props: p } => {
                        if p.shape == $crate::$module::Shape::Grid {
                            screen.sent("grid", &all(p).text(p.columns).text(p.rows));
                        } else {
                            screen.sent("open", &all(p));
                        }
                        let (mut width, mut grow, mut basis) = (p.width, p.grow, p.basis);
                        // Laid out as the engine is told to: one that scrolls
                        // and grows is a window, and a strip that spans its
                        // column is as wide as that.
                        if p.scrolls != [false; 2] && grow > 0.0 && p.height.is_none() {
                            basis = Some(0.0);
                        }
                        let spans = p.align_self == Some($crate::$module::Align::Stretch);
                        if p.scrolls == [true, false] && width.is_none() && spans {
                            (width, grow, basis) = (Some(0.0), 1.0, None);
                        }
                        if matches!(p.shape, $crate::$module::Shape::Button) {
                            screen.open(format_args!("Button w={:?} h={:?}", width, p.height));
                        } else {
                            screen.open(format_args!(
                                "{:?} row={} w={:?} h={:?} gap={:?} pad={:?} mar={:?} align={:?} justify={:?} grow={:?} basis={:?}",
                                p.shape, p.row, width, p.height, p.gap, p.padding, p.margin,
                                p.align, p.justify, grow, basis
                            ));
                        }
                    }
                    Node::Close => {
                        screen.sent("close", &none());
                        screen.close();
                    }
                    Node::Vector {slot,props:p,..} => {
                        screen.sent("vector",&none().say(slot).also(all(p)));
                    }
                    Node::Image { src, props: p } => {
                        screen.sent("image", &none().text(src).also(all(p)));
                    }
                    Node::Spacer { props: p } => {
                        screen.sent("spacer", &all(p));
                        screen.leaf(format_args!(
                            "Spacer grow={:?} basis={:?}", p.grow, p.basis.unwrap_or(0.0)
                        ));
                    }
                    Node::Text { label, props: p, .. } => {
                        screen.sent("text", &none().text(label).also(all(p)));
                        screen.text(label, [&p.width, &p.height], &p.size);
                    }
                    Node::Button { label, action, enabled, props: p } => {
                        screen.sent("button", &none().text(label).say(action).say(enabled).also(all(p)));
                        screen.button(action, label, [p.width, p.height], &p.size);
                    }
                    Node::TextField { value, placeholder, lines, interactive, enabled, control, props: p } => {
                        let said = none().text(value).text(placeholder).say(lines).say(interactive).say(enabled).say(control);
                        screen.sent("field", &said.also(all(p)));
                        screen.control("text", control, format_args!(
                            "TextField {value:?} placeholder={:?} enabled={enabled} w={:?} h={:?} size={:?}",
                            placeholder.to_string(), p.width, p.height, p.size
                        ));
                    }
                    Node::Toggle { checked, enabled, control, props: p } => {
                        screen.sent("toggle", &none().say(checked).say(enabled).say(control).also(all(p)));
                        screen.control("toggle", control, format_args!(
                            "Toggle on={checked} enabled={enabled} w={:?} h={:?}",
                            p.width, p.height
                        ));
                    }
                    Node::Checkbox { checked, interactive, indeterminate, enabled, control, props: p } => {
                        let on = interactive.then_some(checked);
                        let said = none().say(on).say(indeterminate).say(enabled).say(control);
                        screen.sent("checkbox", &said.also(all(p)));
                        screen.control("toggle", control, format_args!(
                            "Checkbox on={checked} mixed={indeterminate} enabled={enabled} w={:?} h={:?}",
                            p.width, p.height
                        ));
                    }
                    Node::Radio { picked, group, enabled, control, props: p } => {
                        let said = none().say(picked).say(group).say(enabled).say(control);
                        screen.sent("radio", &said.also(all(p)));
                        screen.control("toggle", control, format_args!(
                            "Radio on={picked} enabled={enabled} w={:?} h={:?}",
                            p.width, p.height
                        ));
                    }
                    Node::Slider { value, min, max, step, enabled, control, props: p } => {
                        let said = none().say(value).say(min).say(max).say(step);
                        screen.sent("slider", &said.say(enabled).say(control).also(all(p)));
                        screen.control("slide", control, format_args!(
                            "Slider {value:?} min={min:?} max={max:?} step={step:?} enabled={enabled} w={:?} h={:?}",
                            p.width, p.height
                        ));
                    }
                });
            }

            fn act(&mut self, act: $crate::host::Act<'_>) -> $crate::host::Answer {
                use $crate::host::Act;
                use $crate::$module::Input;
                let update = match act {
                    Act::Act(action, [x, y, width, height, dx, dy, amount, screen_x, screen_y], key, [phase, direction], [precise, outside], [files, urls], text, image) => {
                        use $crate::$module::Details;
                        self.act(action, &Details { reply:None,x, y, width, height, dx, dy, key, precise, phase, direction, amount, files, urls, text, image, screen_x, screen_y, outside })
                    }
                    Act::Tap(action) => self.tap(action),
                    Act::Text(control, value) => self.input(Input::Text { control, value }),
                    Act::Submit(control) => self.input(Input::Submit { control }),
                    Act::Toggle(control) => self.input(Input::Toggle { control }),
                    Act::Slide(control, value) => self.input(Input::Slide { control, value }),
                };
                update.map(|u| (u.changed, u.overflow))
            }

            fn advance(&mut self, now_ms: u64) -> $crate::host::Answer {
                Self::advance(self, now_ms).map(|u| (u.changed, u.overflow))
            }

            fn next_wake(&self) -> Option<u64> {
                Self::next_wake(self)
            }

            fn animates(&self) -> bool {
                Self::animates(self)
            }

            fn focus_path(&mut self, path: &[(bool, usize)]) -> bool {
                use $crate::$module::Target;
                Self::focus_path(self, path.iter().map(|&(control, id)| {
                    if control { Target::Control(id) } else { Target::Action(id) }
                }))
            }

            fn touch(&mut self, on: [Option<(bool, usize)>; 4], is: [bool; 2]) -> bool {
                use $crate::$module::{Target, Touch};
                let [hovered, pressed, focused, drop_target] = on.map(|on| {
                    on.map(|(control, id)| {
                        if control { Target::Control(id) } else { Target::Action(id) }
                    })
                });
                let [focus_visible, dragging] = is;
                let touch = Touch { hovered, pressed, focused, focus_visible, dragging, drop_target };
                Self::touch(self, touch)
            }

            fn window(&mut self, size: [f64; 2], is: [bool; 3], safe_insets: [f64; 4]) -> $crate::host::Answer {
                let ([width, height], [focused, system_dark, reduced_motion]) = (size, is);
                let window = $crate::$module::Window {
                    width,
                    height,
                    focused,
                    system_dark,
                    reduced_motion, safe_insets,
                };
                Self::window(self, window).map(|u| (u.changed, u.overflow))
            }

            fn turns(&mut self, moves: bool) {
                Self::turns(self, moves);
            }

            fn turn(&mut self, id: usize, turn: &str) -> $crate::host::Answer {
                use $crate::$module::Turn;
                let turn = match turn {
                    "Arrived" => Turn::Arrived,
                    "Back" => Turn::Back,
                    "Keep" => Turn::Keep,
                    _ => Turn::Undo,
                };
                Self::turn(self, id, turn).map(|u| (u.changed, u.overflow))
            }

            fn leave(&mut self, gone: &[usize]) -> $crate::host::Answer {
                Self::leave(self, gone).map(|u| (u.changed, u.overflow))
            }

            fn state(&self) -> &[i64] {
                Self::state(self)
            }

            fn take_init_overflow(&mut self) -> Option<std::ops::Range<u32>> {
                Self::take_init_overflow(self)
            }
        }
    };
}

/// A view the program was built with: its name in the scripts, the edition it
/// says it is of, and how to mount it at a time of day.
pub struct Entry {
    pub name: &'static str,
    pub edition: &'static str,
    pub schema: u32,
    pub mount: fn(&str) -> Result<Box<dyn Mounted>, String>,
}

/// The view that is open, and what it last drew.
struct Open {
    view: Box<dyn Mounted>,
    screen: Screen,
    /// Every control that was on screen.
    seen: Vec<(&'static str, usize)>,
}

impl Open {
    /// Uses every control that has left the screen, and says which one
    /// answered. Whatever is no longer shown is no longer there to be used.
    fn retired(&mut self, out: &mut String) {
        for control in self.screen.controls() {
            if !self.seen.contains(&(control.kind, control.id)) {
                self.seen.push((control.kind, control.id));
            }
        }
        if self.screen.partial {
            return;
        }
        for &(kind, id) in &self.seen {
            let mut here = self.screen.controls();
            if here.any(|c| (c.kind, c.id) == (kind, id)) {
                continue;
            }
            let act = match kind {
                "tap" => Act::Tap(id),
                "text" => Act::Text(id, "gone"),
                "toggle" => Act::Toggle(id),
                _ => Act::Slide(id, 0.5),
            };
            if self.view.act(act).is_some() {
                let _ = writeln!(
                    out,
                    "@fault a {kind} control answered after it left the screen"
                );
            }
        }
    }

    /// What the view says of itself, with every line the interpreter has one
    /// for.
    fn report(&mut self) -> String {
        let mut out = String::new();
        self.retired(&mut out);
        let depths = self.screen.layers.iter().map(|layer| layer.depth);
        let open = depths.sum::<usize>() + self.screen.inside.len();
        if open != 0 {
            let _ = writeln!(out, "@fault {open} containers were never closed");
        }
        if let Some(ms) = self.view.next_wake() {
            let _ = writeln!(out, "@wake {ms}");
        }
        if let Some(span) = self.view.take_init_overflow() {
            let _ = writeln!(out, "@overflow {} {}", span.start, span.end);
        }
        out.push_str("@state");
        for value in self.view.state() {
            let _ = write!(out, " {value}");
        }
        out.push('\n');
        for layer in &self.screen.layers {
            out.push_str(&layer.lines);
        }
        out
    }

    fn draw(&mut self) -> String {
        let mut screen = Screen::default();
        self.view.draw(&mut screen);
        let last = std::mem::replace(&mut self.screen, screen);
        // What did not move is not written again.
        if self.screen.sent == 0 && last.picture == self.screen.picture {
            return "@still".to_owned();
        }
        String::from(&self.screen.picture[self.screen.sent..])
    }
}

fn answered(answer: Answer) -> String {
    match answer {
        None => "none".to_owned(),
        Some((changed, None)) => changed.to_string(),
        Some((changed, Some(at))) => format!("{changed} {} {}", at.start, at.end),
    }
}

pub(crate) fn number<T: std::str::FromStr>(word: Option<&str>) -> Result<T, String> {
    word.and_then(|word| word.parse().ok())
        .ok_or_else(|| "a number is missing".to_owned())
}

/// Text, which goes by its bytes, as what a view draws goes back.
pub(crate) fn unhexed(word: Option<&str>) -> Result<String, String> {
    let mut bytes = Vec::new();
    let word = word.unwrap_or("x");
    for at in (1..word.len()).step_by(2) {
        let byte = u8::from_str_radix(&word[at..at + 2], 16);
        bytes.push(byte.map_err(|e| e.to_string())?);
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

/// Opens the view a line names: `open name edition clock`.
fn open(entries: &[Entry], mut words: std::str::Split<'_, char>) -> Result<Open, String> {
    let name = words.next().unwrap_or("");
    let entry = entries.iter().find(|entry| entry.name == name);
    let entry = entry.ok_or("this program was built without the view")?;
    if Some(entry.edition) != words.next() || entry.schema != crate::SCHEMA {
        return Err(format!("schema {} edition {}", entry.schema, entry.edition));
    }
    Ok(Open {
        view: (entry.mount)(words.next().unwrap_or(""))?,
        screen: Screen::default(),
        seen: Vec::new(),
    })
}

/// Does what `line` asks.
fn asked(entries: &[Entry], open_view: &mut Option<Open>, line: &str) -> Result<String, String> {
    let mut words = line.split(' ');
    let verb = words.next().unwrap_or("");
    if verb == "open" {
        let opened = open(entries, words)?;
        let commands = opened.view.has_commands();
        *open_view = Some(opened);
        return Ok(if commands {
            "commands".into()
        } else {
            String::new()
        });
    }
    let open = open_view.as_mut().ok_or("no view is open")?;
    let view = &mut open.view;
    Ok(match verb {
        "commands" => view.commands(),
        "reply" => answered(view.reply(number(words.next())?, words)?),
        "draw" => open.draw(),
        "surfaces" => view.surfaces(),
        "select" => {
            view.select(number(words.next())?);
            // Each attachment starts with an empty picture cache. Controls on
            // another surface remain live and must not receive retirement probes.
            open.screen = Screen::default();
            open.seen.clear();
            String::new()
        }
        "report" => open.report(),
        "look" => view.look().0,
        "fonts" => view.fonts().0,
        "animates" => view.animates().to_string(),
        "focus_path" => {
            let mut path = Vec::new();
            for word in words {
                path.push((word.starts_with('c'), number(word.get(1..))?));
            }
            view.focus_path(&path).to_string()
        }
        "touch" => {
            let on = [(); 4].map(|()| {
                let word = words.next()?;
                let id = word.get(1..)?.parse().ok()?;
                Some((word.starts_with('c'), id))
            });
            let mut is = || words.next() == Some("true");
            view.touch(on, [is(), is()]).to_string()
        }
        "turns" => {
            view.turns(words.next() == Some("true"));
            String::new()
        }
        "turn" => {
            let id = number(words.next())?;
            answered(view.turn(id, words.next().unwrap_or("")))
        }
        "leave" => {
            let gone: Vec<usize> = words.map(|id| number(Some(id))).collect::<Result<_, _>>()?;
            answered(view.leave(&gone))
        }
        "wake" => view
            .next_wake()
            .map_or_else(String::new, |ms| ms.to_string()),
        "advance" => answered(view.advance(number(words.next())?)),
        "window" => {
            let size = [number(words.next())?, number(words.next())?];
            let mut is = || words.next() == Some("true");
            let flags = [is(), is(), is()];
            let mut edges = [0.0; 4];
            for edge in &mut edges {
                *edge = number(words.next())?;
            }
            answered(view.window(size, flags, edges))
        }
        _ => {
            let id = number(words.next())?;
            let text;
            let (files, urls, dropped, image);
            let act = match verb {
                "act" => {
                    let mut with = [0.0; 9];
                    for part in &mut with {
                        *part = number(words.next())?;
                    }
                    text = unhexed(words.next())?;
                    let flags = [number(words.next())?, number(words.next())?];
                    let mut word = || {
                        let word = words.next().unwrap_or("-");
                        [
                            "-",
                            "began",
                            "changed",
                            "ended",
                            "cancelled",
                            "momentum",
                            "left",
                            "right",
                            "up",
                            "down",
                        ]
                        .into_iter()
                        .find(|&known| known == word)
                        .filter(|&w| w != "-")
                        .unwrap_or_default()
                    };
                    let gesture = [word(), word()];
                    let mut list = || -> Result<Vec<String>, String> {
                        let count: usize = number(words.next())?;
                        (0..count).map(|_| unhexed(words.next())).collect()
                    };
                    files = list()?;
                    urls = list()?;
                    image = match words.next() {
                        Some("-") => None,
                        count => {
                            let count: usize = number(count)?;
                            Some(
                                (0..count)
                                    .map(|_| number::<u8>(words.next()))
                                    .collect::<Result<Vec<_>, _>>()?,
                            )
                        }
                    };
                    dropped = words.next().map(|s| unhexed(Some(s))).transpose()?;
                    Act::Act(
                        id,
                        with,
                        &text,
                        gesture,
                        flags,
                        [&files, &urls],
                        dropped.as_deref(),
                        image.as_deref(),
                    )
                }
                "tap" => Act::Tap(id),
                "submit" => Act::Submit(id),
                "toggle" => Act::Toggle(id),
                "slide" => Act::Slide(id, number(words.next())?),
                "text" => {
                    text = unhexed(words.next())?;
                    Act::Text(id, &text)
                }
                _ => return Err(format!("{verb} is nothing a view does")),
            };
            answered(view.act(act))
        }
    })
}

/// Answers each line read with a line that says how many follow, and those.
pub fn run(entries: &[Entry]) {
    use std::io::Write as _;
    let mut view = None;
    // Read line by line, as a view that is drawn reads some of them.
    let mut line = String::new();
    while std::io::stdin()
        .read_line(&mut line)
        .is_ok_and(|read| read > 0)
    {
        let asks = std::mem::take(&mut line);
        let asks = asks.trim_end_matches(['\n', '\r']);
        let does = std::panic::AssertUnwindSafe(|| asked(entries, &mut view, asks));
        let said = match std::panic::catch_unwind(does) {
            Ok(Ok(said)) => said,
            Ok(Err(why)) => format!("@fault {why}"),
            Err(panic) => {
                let why = panic
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| panic.downcast_ref::<&str>().copied());
                format!("@fault panicked: {}", why.unwrap_or("with no message"))
            }
        };
        let said = said.trim_end_matches('\n');
        let mut out = std::io::stdout().lock();
        let sent = writeln!(out, "{}", said.lines().count())
            .and_then(|()| said.lines().try_for_each(|line| writeln!(out, "{line}")))
            .and_then(|()| out.flush());
        if sent.is_err() {
            return;
        }
    }
}
