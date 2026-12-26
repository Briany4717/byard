//! The other half of `equivalence.rs`: this file is part of the program that
//! test writes and builds, beside the compiled views, and is no module of the
//! test itself.
//!
//! It takes each view through the script the interpreter was taken through,
//! and prints after every step what the native model says of itself, in the
//! words the interpreter's layout record uses. It decides nothing: the test
//! holds the two texts to each other.

use std::fmt::{Arguments, Debug, Display, Write as _};
use std::ops::Range;

/// One use of a control or of the clock.
#[derive(Clone, Copy)]
pub enum Act<'a> {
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
    fn act(&mut self, act: Act<'_>) -> Answer;
    fn advance(&mut self, now_ms: u64) -> Answer;
    fn next_wake(&self) -> Option<u64>;
    /// Whether the picture is still on its way somewhere.
    fn animates(&self) -> bool;
    /// Tells it `[width, height]` and `[focused, dark, less motion]`.
    fn window(&mut self, size: [f64; 2], is: [bool; 3]) -> Answer;
    fn state(&self) -> &[i64];
}

/// A control on screen, by what is needed to use it.
struct Control {
    kind: &'static str,
    id: usize,
    /// What a field holds.
    text: String,
}

/// What one visit of a view sent.
#[derive(Default)]
pub struct Screen {
    lines: String,
    depth: usize,
    controls: Vec<Control>,
}

impl Screen {
    fn line(&mut self, text: Arguments<'_>) {
        let _ = writeln!(self.lines, "{:1$}{text}", "", self.depth * 2);
    }

    pub fn open(&mut self, text: Arguments<'_>) {
        self.line(text);
        self.depth += 1;
    }

    pub fn close(&mut self) {
        match self.depth.checked_sub(1) {
            Some(depth) => self.depth = depth,
            None => self.line(format_args!("a close with nothing open")),
        }
    }

    pub fn leaf(&mut self, text: Arguments<'_>) {
        self.line(text);
    }

    pub fn control(&mut self, kind: &'static str, id: usize, text: &str, line: Arguments<'_>) {
        self.line(line);
        self.controls.push(Control {
            kind,
            id,
            text: text.to_owned(),
        });
    }

    /// A button is recorded as the box it is, with its label inside.
    pub fn button(
        &mut self,
        id: usize,
        label: impl Display,
        size: [impl Debug; 2],
        text: [&dyn Debug; 2],
    ) {
        let [w, h] = size;
        self.control("tap", id, "", format_args!("Button w={w:?} h={h:?}"));
        self.depth += 1;
        self.text(label, [&None::<f32>, &None::<f32>], text);
        self.depth -= 1;
    }

    pub fn text(&mut self, label: impl Display, size: [&dyn Debug; 2], text: [&dyn Debug; 2]) {
        let ([w, h], [size, color]) = (size, text);
        self.line(format_args!(
            "Text {:?} w={w:?} h={h:?} size={size:?} color={color:?}",
            label.to_string()
        ));
    }
}

/// Answers for one compiled module, whose types are its own.
#[macro_export]
macro_rules! mounted {
    ($module:ident) => {
        impl $crate::host::Mounted for $crate::$module::View {
            fn draw(&self, screen: &mut $crate::host::Screen) {
                use $crate::$module::Node;
                self.visit(|node| match node {
                    Node::Open { props: p } => screen.open(format_args!(
                        "{:?} row={} w={:?} h={:?} gap={:?} pad={:?} mar={:?} align={:?} justify={:?} grow={:?} basis={:?} bg={:?} radii={:?}",
                        p.shape, p.row, p.width, p.height, p.gap.unwrap_or(0.0),
                        p.padding.unwrap_or([0.0; 4]), p.margin, p.align, p.justify,
                        p.grow, p.basis, p.bg, p.radius
                    )),
                    Node::Close => screen.close(),
                    Node::Spacer { props: p } => screen.leaf(format_args!(
                        "Spacer grow={:?} basis={:?}", p.grow, p.basis.unwrap_or(0.0)
                    )),
                    Node::Text { label, props: p, .. } => {
                        screen.text(label, [&p.width, &p.height], [&p.size, &p.color]);
                    }
                    Node::Button { label, action, props: p } => {
                        screen.button(action, label, [p.width, p.height], [&p.size, &p.color]);
                    }
                    Node::TextField { value, placeholder, enabled, control, props: p } => {
                        screen.control("text", control, value, format_args!(
                            "TextField {value:?} placeholder={:?} enabled={enabled} w={:?} h={:?} size={:?} color={:?}",
                            placeholder.to_string(), p.width, p.height, p.size, p.color
                        ));
                    }
                    Node::Toggle { checked, enabled, control, props: p } => {
                        screen.control("toggle", control, "", format_args!(
                            "Toggle on={checked} enabled={enabled} w={:?} h={:?} bg={:?}",
                            p.width, p.height, p.bg
                        ));
                    }
                    Node::Checkbox { checked, indeterminate, enabled, control, props: p, .. } => {
                        screen.control("toggle", control, "", format_args!(
                            "Checkbox on={checked} mixed={indeterminate} enabled={enabled} w={:?} h={:?} bg={:?} color={:?}",
                            p.width, p.height, p.bg, p.color
                        ));
                    }
                    Node::Slider { value, min, max, step, enabled, control, props: p } => {
                        screen.control("slide", control, "", format_args!(
                            "Slider {value:?} min={min:?} max={max:?} step={step:?} enabled={enabled} w={:?} h={:?} bg={:?}",
                            p.width, p.height, p.bg
                        ));
                    }
                });
            }

            fn act(&mut self, act: $crate::host::Act<'_>) -> $crate::host::Answer {
                use $crate::host::Act;
                use $crate::$module::Input;
                let update = match act {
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

            fn window(&mut self, size: [f64; 2], is: [bool; 3]) -> $crate::host::Answer {
                let ([width, height], [focused, system_dark, reduced_motion]) = (size, is);
                let window = $crate::$module::Window {
                    width,
                    height,
                    focused,
                    system_dark,
                    reduced_motion,
                };
                Self::window(self, window).map(|u| (u.changed, u.overflow))
            }

            fn state(&self) -> &[i64] {
                Self::state(self)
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

/// Uses every control that has left the screen, and says which one answered.
/// Whatever is no longer shown is no longer there to be used.
fn retired(view: &mut dyn Mounted, seen: &mut Vec<(&'static str, usize)>, screen: &Screen) {
    for control in &screen.controls {
        if !seen.contains(&(control.kind, control.id)) {
            seen.push((control.kind, control.id));
        }
    }
    for &(kind, id) in &*seen {
        if screen.controls.iter().any(|c| (c.kind, c.id) == (kind, id)) {
            continue;
        }
        let act = match kind {
            "tap" => Act::Tap(id),
            "text" => Act::Text(id, "gone"),
            "toggle" => Act::Toggle(id),
            _ => Act::Slide(id, 0.5),
        };
        if view.act(act).is_some() {
            println!("@fault a {kind} control answered after it left the screen");
        }
    }
}

/// Runs one line of a script against what is on screen.
fn step(view: &mut dyn Mounted, screen: &Screen, line: &str) -> Result<Answer, String> {
    let mut words = line.splitn(3, ' ');
    let (verb, at) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let rest = words.next().unwrap_or("");
    if verb == "wait" {
        let now = at.parse().map_err(|e| format!("{line}: {e}"))?;
        return Ok(view.advance(now));
    }
    if verb == "window" {
        let mut said = [0.0; 5];
        for (value, word) in said.iter_mut().zip(line.split(' ').skip(1)) {
            *value = word.parse().map_err(|e| format!("{line}: {e}"))?;
        }
        let [width, height, is @ ..] = said;
        return Ok(view.window([width, height], is.map(|is| is > 0.0)));
    }
    let at: usize = at.parse().map_err(|e| format!("{line}: {e}"))?;
    let control = screen
        .controls
        .get(at)
        .ok_or_else(|| format!("there is no control {at}"))?;
    let id = control.id;
    let act = match (verb, control.kind) {
        ("tap", "tap") => Act::Tap(id),
        ("append", "text") => {
            let typed = format!("{}{rest}", control.text);
            return Ok(view.act(Act::Text(id, &typed)));
        }
        ("clear", "text") => Act::Text(id, ""),
        ("submit", "text") => Act::Submit(id),
        ("toggle", "toggle") => Act::Toggle(id),
        ("slide", "slide") => Act::Slide(id, rest.parse().map_err(|e| format!("{line}: {e}"))?),
        (_, kind) => return Err(format!("control {at} takes a {kind}")),
    };
    Ok(view.act(act))
}

fn report(view: &dyn Mounted) -> Screen {
    let mut screen = Screen::default();
    view.draw(&mut screen);
    if screen.depth != 0 {
        println!("@fault {} containers were never closed", screen.depth);
    }
    match view.next_wake() {
        Some(ms) => println!("@wake {ms}"),
        None => println!("@wake never"),
    }
    let state: Vec<String> = view.state().iter().map(i64::to_string).collect();
    println!("@state {}", state.join(" "));
    print!("{}", screen.lines);
    screen
}

fn play(entry: &Entry, clock: &str, script: &[&str]) -> Result<(), String> {
    let mut view = (entry.mount)(clock)?;
    view.window([800.0, 8000.0], [true, false, false]);
    println!("@step mount");
    let mut screen = report(&*view);
    let mut seen = Vec::new();
    for line in script {
        println!("@step {line}");
        retired(&mut *view, &mut seen, &screen);
        let moving = view.animates();
        let answer = step(&mut *view, &screen, line)?;
        let changed = moving || matches!(answer, Some((true, _)));
        match answer {
            None => println!("@update none"),
            Some((changed, None)) => println!("@update {changed}"),
            Some((changed, Some(at))) => println!("@update {changed} {} {}", at.start, at.end),
        }
        let next = report(&*view);
        if !changed && next.lines != screen.lines {
            println!("@fault the screen moved and the update says nothing changed");
        }
        screen = next;
    }
    Ok(())
}

/// Plays every script of the file named on the command line. Each starts with
/// a line `= name edition clock`, and has a step on each line after it.
pub fn run(entries: &[Entry]) {
    let scripts = std::env::args()
        .nth(1)
        .and_then(|path| std::fs::read_to_string(path).ok());
    let Some(scripts) = scripts else {
        eprintln!("expected the file of scripts");
        std::process::exit(2);
    };
    let mut lines = scripts.lines().peekable();
    while let Some(head) = lines.next() {
        let mut words = head.trim_start_matches("= ").split(' ');
        let (name, edition) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let clock = words.next().unwrap_or("");
        let mut script = Vec::new();
        while let Some(line) = lines.next_if(|line| !line.starts_with("= ")) {
            script.push(line);
        }
        println!("@entry {name}");
        let Some(entry) = entries.iter().find(|entry| entry.name == name) else {
            println!("@fault this program was built without the view");
            continue;
        };
        if entry.edition != edition || entry.schema != crate::SCHEMA {
            println!("@fault schema {} edition {}", entry.schema, entry.edition);
        }
        let played = std::panic::catch_unwind(|| play(entry, clock, &script));
        match played {
            Ok(Ok(())) => {}
            Ok(Err(why)) => println!("@fault {why}"),
            Err(panic) => {
                let why = panic
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| panic.downcast_ref::<&str>().copied());
                println!("@fault panicked: {}", why.unwrap_or("with no message"));
            }
        }
    }
}
