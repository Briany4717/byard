//! What an element is besides what it draws: what it answers to, how it looks
//! under the pointer, a press or the keyboard, and what a reader is told.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::LazyLock;

use byard_core::access::AccessRole;

use super::expr::Kind;
use super::layout::{Written, prop};
use super::{Bindings, Failure, Lower, ScopeKind};
use crate::parser::ast::{
    Attr, AttrKind, Breakpoint, ElementNode, Expr, Member, StateBlock, StyleStateKind, ViewDecl,
    ViewportAxis, ViewportCond, ViewportOp,
};
use crate::symbol::Symbol;

/// What `on measure` calls the size.
static IT: LazyLock<Symbol> = LazyLock::new(|| Symbol::intern("it"));

pub(super) const AREA: &str = r#"/// What an element answers to.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A press let go where it began.
    Tap,
    /// Two of them, one right after the other.
    DoubleTap,
    /// A press held where it began.
    LongPress,
    /// A secondary click or a held press on a context menu owner.
    Context,
    /// A secondary pointer press on this element.
    Secondary,
    /// The pointer came over it or over something in it.
    Enter,
    /// The pointer left it and all that is in it.
    Leave,
    /// It was given the keyboard.
    Focus,
    /// The keyboard went elsewhere.
    Blur,
    /// The keyboard came to it or to something in it.
    FocusIn,
    /// The keyboard left it and all that is in it.
    FocusOut,
    /// A press began on it.
    Down,
    /// A press was let go on it.
    Up,
    /// The pointer moved over it.
    Move,
    /// A wheel or trackpad scrolled over it.
    Wheel,
    /// Two fingers changed their separation.
    Pinch,
    /// Two fingers turned.
    Rotate,
    /// Two fingers moved together.
    Swipe,
    /// Two fingers tapped twice.
    SmartZoom,
    /// A press that began on it went far enough to be a drag.
    DragStart,
    /// The pointer moved in one.
    Drag,
    /// One was let go.
    DragEnd,
    /// The active drag crossed the window boundary for the first time.
    DragOut,
    /// A compatible offer moved over the element.
    DragOver,
    /// The offer left or was released.
    DragLeave,
    /// An accepted offer was released.
    Drop,
    /// A key went down while it has the keyboard.
    KeyDown,
    /// A whole key chord went down while it has the keyboard.
    Chord,
    /// One came up.
    KeyUp,
    /// A press beside a layer, or Escape, asks it to go.
    Dismiss,
}
/// What an event hands over. Lengths are logical pixels, in the space the
/// element was laid out in.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Details<'a> {
    /// Value returned by a native command.
    pub reply:Option<&'a PlatformProp>,
    /// Where the pointer is, from the top left corner of the element, or where
    /// one that was measured is in the one it is inside of.
    pub x: f64,
    /// The same down.
    pub y: f64,
    /// How wide the element is.
    pub width: f64,
    /// How tall.
    pub height: f64,
    /// How far the pointer went since the press.
    pub dx: f64,
    /// The same down.
    pub dy: f64,
    /// Whether the wheel deltas are in pixels.
    pub precise: bool,
    /// The gesture phase.
    pub phase: &'static str,
    /// The direction of a swipe.
    pub direction: &'static str,
    /// The pinch scale, rotation in degrees or swipe progress.
    pub amount: f64,
    /// The drag ended outside the window.
    pub outside: bool,
    /// Horizontal release position in logical screen pixels.
    pub screen_x: f64,
    /// Vertical release position in logical screen pixels.
    pub screen_y: f64,
    /// Paths from an incoming drag.
    pub files: &'a [String],
    /// Links from an incoming drag.
    pub urls: &'a [String],
    /// Plain text from an incoming drag.
    pub text: Option<&'a str>,
    /// The image bytes while handling a drag.
    pub image: Option<&'a [u8]>,
    /// The key.
    pub key: &'a str,
}
/// An element, by the number the visit gives it.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// One that runs actions.
    Action(usize),
    /// One that holds a value.
    Control(usize),
}
/// The elements the pointer and the keyboard are on.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Touch {
    /// The one the pointer is over.
    pub hovered: Option<Target>,
    /// The one a press, or the key that presses it, began on.
    pub pressed: Option<Target>,
    /// The one that has the keyboard.
    pub focused: Option<Target>,
    /// Whether that one shows it.
    pub focus_visible: bool,
    /// Whether the press that is held is a drag.
    pub dragging: bool,
    /// The element under a compatible incoming drag.
    pub drop_target: Option<Target>,
}
#[allow(dead_code)]
impl Touch {
    /// Whether an element is hovered, pressed, focused, shows that last one,
    /// is dragged or accepts a drop. One that takes no input is none of these.
    fn on(&self, target: Target, enabled: bool, path: &[Target]) -> [bool; 7] {
        let is = |on: Option<Target>| enabled && on == Some(target);
        let (focused, pressed) = (is(self.focused), is(self.pressed));
        [
            is(self.hovered),
            pressed,
            focused,
            focused && self.focus_visible,
            pressed && self.dragging, is(self.drop_target),
            self.focused == Some(target) || path.contains(&target),
        ]
    }
}
/// What comes with an element, sent right before it. The words of the
/// language stand for themselves, as in `role: Some("tab_list")`.
#[allow(dead_code, clippy::struct_excessive_bools)]
pub struct Area<'a> {
    /// The element from one visit to the next, when it is more than told of.
    pub id: Option<usize>,
    /// What it answers to, and the action of each.
    pub on: &'a [(Event, usize)],
    /// The action to run when it is given another place or size.
    pub measured: Option<usize>,
    /// Whether it takes input.
    pub enabled: bool,
    /// Whether the view asks for this element to have keyboard focus.
    pub focused: Option<bool>,
    /// Whether this element requests initial focus on mount.
    pub autofocus: bool,
    /// Whether it is drawn another way under the pointer or a press.
    pub tracked: bool,
    /// Accepted drop kinds in order of files, URLs, text and image.
    pub drop_accept: [bool; 4],
    /// A press on unoccupied space moves the window.
    pub drag_region: bool,
    /// Whether the pointer goes through it and all that is in it.
    pub through: bool,
    /// Whether what is in it is told on its own, though its role is one that is
    /// named by the text inside: a screen under a tab.
    pub apart: bool,
    /// What a reader calls it.
    pub role: Option<&'static str>,
    /// Whether a reader is told nothing of it or of what is in it.
    pub hidden: bool,
    /// Its name.
    pub label: Option<std::fmt::Arguments<'a>>,
    /// More about it.
    pub description: Option<std::fmt::Arguments<'a>>,
    /// What it holds.
    pub value: Option<std::fmt::Arguments<'a>>,
    /// Whether it is on.
    pub checked: Option<bool>,
    /// Whether it is neither on nor off.
    pub mixed: bool,
    /// Whether it is the chosen one.
    pub selected: bool,
    /// Whether what it opens is open.
    pub expanded: Option<bool>,
    /// Whether a reader is told it takes no input.
    pub disabled: bool,
    /// How soon a change in it is told.
    pub live: Option<&'static str>,
    /// The least and the most it holds, and by how much it moves.
    pub range: [Option<f64>; 3],
    /// Logical set size, 1-based set position, depth, and table counts/indices.
    pub position: [Option<usize>; 7],
}
#[allow(dead_code)]
impl Area<'_> {
    const DEFAULT: Self = Self {
        id: None,
        on: &[],
        measured: None,
        enabled: true,
        focused: None,
        autofocus: false,
        tracked: false, drop_accept: [false; 4], drag_region: false,
        through: false,
        apart: false,
        role: None,
        hidden: false,
        label: None,
        description: None,
        value: None,
        checked: None,
        mixed: false,
        selected: false,
        expanded: None,
        disabled: false,
        live: None,
        range: [None; 3],
        position: [None; 7],
    };
}
"#;

/// The words `a11y_role` takes, as the generated module writes them.
static ROLES: LazyLock<Vec<(&'static str, String)>> = LazyLock::new(|| {
    AccessRole::KEYWORDS
        .into_iter()
        .map(|word| (word, format!("{word:?}")))
        .collect()
});

static LIVE: LazyLock<Vec<(&'static str, String)>> = LazyLock::new(|| {
    ["polite", "assertive", "off"]
        .map(|word| (word, format!("{word:?}")))
        .into()
});

/// What is written of an element for a reader.
#[derive(Default)]
pub(super) struct Told {
    /// The fields of an [`Area`](AREA).
    fields: String,
    range: [Option<String>; 3],
    position: [Option<String>; 7],
}

impl Told {
    /// Every field that is written.
    pub(super) fn fields(self) -> String {
        let mut fields = self.fields;
        if self.range.iter().any(Option::is_some) {
            let ends = self.range.map(|end| match end {
                Some(end) => format!("Some({end})"),
                None => "None".to_owned(),
            });
            let _ = write!(fields, "range: [{}], ", ends.join(", "));
        }
        if self.position.iter().any(Option::is_some) {
            let entries = self
                .position
                .map(|entry| entry.unwrap_or_else(|| "None".to_owned()));
            let _ = write!(fields, "position: [{}], ", entries.join(", "));
        }
        fields
    }
}

/// The attributes of an `on …` block, and the condition they are for.
pub(super) struct State<'a> {
    pub cond: String,
    pub attrs: &'a [Attr],
}

/// An element taken apart.
pub(super) struct Parts<'a> {
    /// The statements that go before it.
    pub before: String,
    pub context: Option<String>,
    /// The attributes it is laid out and drawn by.
    pub rest: Vec<&'a Attr>,
    /// What those are while something is so, the last that is so winning.
    pub states: Vec<State<'a>>,
    /// The number of it, when it has one.
    pub id: Option<String>,
    /// Whether it takes input.
    pub enabled: String,
}

/// What an event hands over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Hands {
    Nothing,
    /// Where the pointer is.
    Pointer,
    /// That, and how far it went since the press.
    Drag,
    DragEnd,
    Screen,
    Wheel,
    Pinch,
    Rotate,
    Swipe,
    SmartZoom,
    Drop,
    Point,
    Key,
    /// Where an element is, and its size.
    Size,
}

impl Hands {
    /// The field of a [`Details`](AREA) that `name` reads.
    pub(super) fn field(self, name: &str) -> Option<&'static str> {
        Some(match (self, name) {
            (Self::DragEnd, "outside") => "outside",
            (Self::DragEnd, "screen") => "screen",
            (Self::DragEnd, _) => return Self::Drag.field(name),
            (Self::Screen, "x") => "screen_x",
            (Self::Screen, "y") => "screen_y",
            (Self::Pointer | Self::Drag | Self::Size | Self::Point, "x") => "x",
            (Self::Pointer | Self::Drag | Self::Size | Self::Point, "y") => "y",
            (Self::Pointer | Self::Drag, "width") | (Self::Size, "w") => "width",
            (Self::Pointer | Self::Drag, "height") | (Self::Size, "h") => "height",
            (Self::Drag | Self::Wheel, "dx") => "dx",
            (Self::Drag | Self::Wheel, "dy") => "dy",
            (Self::Wheel, "precise") => "precise",
            (Self::Wheel | Self::Pinch | Self::Rotate | Self::Swipe, "phase") => "phase",
            (Self::Swipe, "direction") => "direction",
            (Self::Pinch, "scale") | (Self::Rotate, "angle") | (Self::Swipe, "progress") => {
                "amount"
            }
            (Self::SmartZoom | Self::Drop, "at") => "at",
            (Self::Drop, "files") => "files",
            (Self::Drop, "urls") => "urls",
            (Self::Drop, "text") => "text",
            (Self::Drop, "image") => "image",
            _ => return None,
        })
    }
}

/// The event an attribute names, and what it hands over.
fn event(name: &str) -> Option<(&'static str, Hands)> {
    Some(match name {
        "tap" | "click" => ("Tap", Hands::Nothing),
        "double_tap" => ("DoubleTap", Hands::Nothing),
        "secondary" => ("Secondary", Hands::Nothing),
        "long_press" => ("LongPress", Hands::Nothing),
        "pointer_enter" => ("Enter", Hands::Pointer),
        "pointer_exit" | "pointer_leave" => ("Leave", Hands::Pointer),
        "focus" => ("Focus", Hands::Nothing),
        "blur" => ("Blur", Hands::Nothing),
        "focus_in" => ("FocusIn", Hands::Nothing),
        "focus_out" => ("FocusOut", Hands::Nothing),
        "pointer_down" => ("Down", Hands::Pointer),
        "pointer_up" => ("Up", Hands::Pointer),
        "wheel" => ("Wheel", Hands::Wheel),
        "pinch" => ("Pinch", Hands::Pinch),
        "rotate" => ("Rotate", Hands::Rotate),
        "swipe" => ("Swipe", Hands::Swipe),
        "smart_zoom" => ("SmartZoom", Hands::SmartZoom),
        "pointer_move" => ("Move", Hands::Pointer),
        "drag_over" => ("DragOver", Hands::Drop),
        "drag_leave" => ("DragLeave", Hands::Nothing),
        "drop" => ("Drop", Hands::Drop),
        "drag_start" => ("DragStart", Hands::Drag),
        "drag" => ("Drag", Hands::Drag),
        "drag_end" => ("DragEnd", Hands::DragEnd),
        "key_down" => ("KeyDown", Hands::Key),
        "chord" => ("Chord", Hands::Key),
        "key_up" => ("KeyUp", Hands::Key),
        "dismiss" => ("Dismiss", Hands::Nothing),
        _ => return None,
    })
}

/// An event an element answers to.
struct Answer<'a> {
    what: &'static str,
    hands: Hands,
    /// The name its action gives to what is handed over.
    payload: Option<&'a Symbol>,
    action: &'a Expr,
}

/// What a value control says of itself, as code.
#[derive(Clone, Copy)]
pub(super) struct Held<'h> {
    /// Its number.
    pub number: &'h str,
    pub disabled: Option<&'h str>,
    pub checked: Option<&'h str>,
    pub mixed: Option<&'h str>,
    /// Whether it is the one picked of its group.
    pub picked: Option<&'h str>,
}

impl<'a> Lower<'a> {
    /// The number of the action `id` in the scope it is written in.
    pub(super) fn action_id_expr(&self, id: usize) -> String {
        let cur = self.cur_scope;
        match self.scopes[cur].kind {
            ScopeKind::Root => format!("{id}"),
            ScopeKind::Row { .. } => format!("{id} + _tok_{cur} * ACTION_COUNT"),
            ScopeKind::Branch | ScopeKind::NavCase { .. } => {
                format!("{id} + _s{cur}.token * ACTION_COUNT")
            }
        }
    }

    /// Writes the field of an [`Area`](AREA) an `a11y_*` attribute is.
    pub(super) fn told(
        &mut self,
        attr: &'a Attr,
        env: &Bindings<'a>,
        told: &mut Told,
    ) -> Result<bool, Failure> {
        let Some(name) = attr.name.as_str().strip_prefix("a11y_") else {
            return Ok(false);
        };
        let code = match name {
            "label" | "description" | "value" => {
                format!("Some({})", self.compile_placeholder(attr, env)?)
            }
            "hidden" | "mixed" | "selected" | "disabled" => self.compile_bool_prop(attr, env)?,
            "checked" | "expanded" => {
                let val = self
                    .expressions
                    .compile_in(prop(attr)?, &env.values, None)?;
                match (val.kind, val.optional) {
                    (Kind::None, _) => "None".to_owned(),
                    (Kind::Bool, true) => self.expressions.code(val).to_owned(),
                    (Kind::Bool, false) => format!("Some({})", self.expressions.code(val)),
                    _ => return Err((attr.span, "expected an optional boolean property")),
                }
            }
            "role" => {
                const REASON: &str = "expected a role that native views have";
                format!("Some({})", self.word_of(attr, &ROLES, REASON, env)?)
            }
            "live" => {
                const REASON: &str = "expected `polite`, `assertive` or `off`";
                format!("Some({})", self.word_of(attr, &LIVE, REASON, env)?)
            }
            "value_min" | "value_max" | "value_step" => {
                let at = match name {
                    "value_min" => 0,
                    "value_max" => 1,
                    _ => 2,
                };
                told.range[at] = Some(self.compile_f64_prop(attr, env)?);
                return Ok(true);
            }
            "set_size" | "pos_in_set" | "level" | "row_count" | "col_count" | "row_index"
            | "col_index" => {
                let (at, one_based) = match name {
                    "set_size" => (0, false),
                    "pos_in_set" => (1, true),
                    "level" => (2, true),
                    "row_count" => (3, false),
                    "col_count" => (4, false),
                    "row_index" => (5, true),
                    _ => (6, true),
                };
                let code = self.compile_int_prop(attr, env)?;
                let expr = if one_based {
                    format!("usize::try_from({code}).ok().filter(|&n| n > 0)")
                } else {
                    format!("usize::try_from({code}).ok()")
                };
                told.position[at] = Some(expr);
                return Ok(true);
            }
            _ => return Err((attr.span, "native views do not tell a reader this")),
        };
        let _ = write!(told.fields, "{name}: {code}, ");
        Ok(true)
    }

    /// A word of `words`, or one of two by a `?:`.
    fn word_of(
        &mut self,
        attr: &'a Attr,
        words: &[(&'static str, String)],
        reason: &'static str,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        self.choose(prop(attr)?, env, &mut |_, expr| {
            let said = super::layout::token(expr);
            let found = words.iter().find(|(word, _)| said == Some(*word));
            let (_, meant) = found.ok_or((attr.span, reason))?;
            Ok(meant.to_owned())
        })
    }

    /// Whether the window is as an `on width >= …` asks.
    fn viewport(&mut self, cond: &ViewportCond) -> Result<String, Failure> {
        let least = match &cond.breakpoint {
            Breakpoint::Px(px) => *px,
            Breakpoint::Named(name, span) => self
                .expressions
                .theme
                .breakpoint(name.as_str())
                .ok_or((*span, "the theme has no breakpoint of this name"))?,
        };
        let (at, axis) = match cond.axis {
            ViewportAxis::Width => (0, "width"),
            ViewportAxis::Height => (1, "height"),
        };
        self.expressions.window.read(at);
        let op = match cond.op {
            ViewportOp::AtLeast => ">=",
            ViewportOp::Below => "<",
        };
        Ok(format!("_rvars.window.{axis} {op} {least:?}f64"))
    }

    /// The code of what `answer` does.
    fn answer(&mut self, answer: &Answer<'a>, env: &Bindings<'a>) -> Result<String, Failure> {
        let Some(name) = answer.payload else {
            return self.handler(answer.action, env);
        };
        let mut local = env.child();
        local.writable.remove(name);
        let (handed, before) = match answer.hands {
            Hands::Key => (
                self.expressions.place(Kind::Str, "_key"),
                "let _key: Str = Str::Owned(String::from(_with.key));\n",
            ),
            hands => (self.expressions.place(Kind::Details(hands), "_with"), ""),
        };
        local.values.insert(name, handed);
        let mut code = self.handler(answer.action, &local)?;
        code.insert_str(0, before);
        Ok(code)
    }

    /// Evaluate the value on the first crossing instead of making a String
    /// for every draggable item on every frame.
    fn drag_offer(&mut self, expr: &Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        let error = (expr.span(), "drag_out requires a kind and a text value");
        let Expr::Record {
            fields,
            spread: None,
            ..
        } = expr
        else {
            return Err(error);
        };
        let field = |key: &str| {
            fields
                .iter()
                .find(|(k, _)| k.as_str() == key)
                .map(|(_, v)| v)
        };
        let kind = field("kind")
            .and_then(super::layout::token)
            .filter(|word| matches!(*word, "text" | "file" | "url"))
            .ok_or(error)?;
        let value = self
            .expressions
            .compile_in(field("value").ok_or(error)?, &env.values, None)?;
        if value.kind != Kind::Str || value.optional {
            return Err(error);
        }
        if !self.model.has_drag_out {
            self.model.has_drag_out = true;
            self.model.fields.push((
                "drag_out".into(),
                "Option<(&'static str, String)>".into(),
                "None".into(),
            ));
        }
        let code = self.expressions.code(value);
        Ok(format!(
            "_rvars.drag_out = Some(({kind:?}, ({code}).to_string()));\n"
        ))
    }

    /// Keeps an action that does `body`, and gives its number.
    pub(super) fn run_by(&mut self, body: &str, env: &Bindings<'a>) -> String {
        let code = self.build_action_code(body, env);
        let number = self.action_id_expr(self.model.actions.len());
        self.model.actions.push(code);
        number
    }

    /// The condition of a state block, or none when it is never so.
    fn condition(
        &mut self,
        block: &StateBlock,
        states: &States,
    ) -> Result<Option<String>, Failure> {
        let mut all = Vec::with_capacity(block.states.len() + block.remote.len() + 1);
        for remote in &block.remote {
            let index = match remote.kind {
                StyleStateKind::Hover => 0,
                StyleStateKind::Pressed => 1,
                StyleStateKind::Focused => 2,
                StyleStateKind::FocusVisible => 3,
                StyleStateKind::Dragging => 4,
                StyleStateKind::DropTarget => 5,
                StyleStateKind::FocusWithin => {
                    self.focus_within = true;
                    6
                }
                _ => return Err((remote.span, "unsupported state selector of another element")),
            };
            if let Some(anchor) = self.lookup_anchor(&remote.name) {
                let on = anchor.on_var.as_ref().ok_or((
                    remote.span,
                    "state target must be mounted in the same view scope",
                ))?;
                all.push(format!("{on}[{index}]"));
                continue;
            }
            let reads = self
                .anchor_reads
                .last_mut()
                .ok_or((remote.span, "state target requires a view"))?;
            let id = if let Some((_, _, id)) = reads
                .pending
                .iter()
                .find(|(name, _, _)| name == &remote.name)
            {
                *id
            } else {
                let id = self.model.anchor_count;
                self.model.anchor_count += 1;
                reads
                    .pending
                    .push((Symbol::intern(remote.name.as_str()), remote.span, id));
                id
            };
            all.push(format!("_anchor_on_{id}[{index}]"));
        }
        for state in &block.states {
            all.push(match state {
                StyleStateKind::Hover => format!("{}[0]", states.on),
                StyleStateKind::Pressed => format!("{}[1]", states.on),
                StyleStateKind::Focused => format!("{}[2]", states.on),
                StyleStateKind::FocusVisible => format!("{}[3]", states.on),
                StyleStateKind::Disabled => match &states.disabled {
                    Some(code) => code.to_owned(),
                    None => return Ok(None),
                },
                StyleStateKind::Selected => match &states.selected {
                    Some(code) => code.to_owned(),
                    None => return Ok(None),
                },
                StyleStateKind::Invalid => match &states.invalid {
                    Some(code) => code.to_owned(),
                    None => return Ok(None),
                },
                // Only a value control is one of these.
                StyleStateKind::Checked => match &states.checked {
                    Some(code) => code.to_owned(),
                    None => return Ok(None),
                },
                StyleStateKind::Indeterminate => match &states.mixed {
                    Some(code) => code.to_owned(),
                    None => return Ok(None),
                },
                StyleStateKind::Dragging => format!("{}[4]", states.on),
                StyleStateKind::Enter => match &states.enters {
                    Some(code) => code.to_owned(),
                    None => return Ok(None),
                },
                // One that is in nothing that goes does not go.
                StyleStateKind::Leave => match self.going() {
                    Some(code) => code,
                    None => return Ok(None),
                },
                StyleStateKind::DropTarget => format!("{}[5]", states.on),
                StyleStateKind::FocusWithin => {
                    self.focus_within = true;
                    format!("{}[6]", states.on)
                }
            });
        }
        if let Some(cond) = &block.viewport {
            all.push(self.viewport(cond)?);
        }
        Ok(Some(all.join(" && ")))
    }

    /// Takes an element with no value of its own apart.
    pub(super) fn parts(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<Parts<'a>, Failure> {
        self.parts_of(el, &el.attrs.iter().collect::<Vec<_>>(), None, env)
    }

    /// Takes an element apart that is written with `attrs`, or a control that
    /// says `held` of itself.
    pub(super) fn parts_of(
        &mut self,
        el: &'a ElementNode,
        attrs: &[&'a Attr],
        held: Option<Held<'_>>,
        env: &Bindings<'a>,
    ) -> Result<Parts<'a>, Failure> {
        let mut written = Written::default();
        written.all(attrs, env, &mut HashSet::new())?;
        let Written { attrs, blocks } = written;
        let button = el.name.as_str() == "Button";
        let child_button = button && el.content.is_empty() && !el.children.is_empty();
        let layer = el.name.as_str() == "Overlay";
        let (mut told, mut through) = (Told::default(), None);
        let mut on: Vec<Answer<'a>> = Vec::new();
        let mut rest = Vec::with_capacity(attrs.len());
        let mut states = States::default();
        let mut control = None;
        let mut focused = None;
        let mut autofocus = None;
        let mut focus_attr = None;
        let mut drag_out = None;
        let mut drop_accept = [false; 4];
        let mut drag_region = None;
        if let Some(held) = held {
            control = Some(held.number);
            states.disabled = held.disabled.map(str::to_owned);
            states.checked = held.checked.map(str::to_owned);
            states.mixed = held.mixed.map(str::to_owned);
            states.selected = held.picked.map(str::to_owned);
        }
        for attr in attrs {
            if self.told(attr, env, &mut told)? {
                continue;
            }
            match (&attr.kind, attr.name.as_str()) {
                (AttrKind::Event { action, payload }, name) => {
                    if name == "dismiss"
                        && !layer
                        && el.attrs.iter().any(|a| a.name.as_str() == "anchor_to")
                    {
                        rest.push(attr);
                        continue;
                    }
                    if matches!(name, "end_reached" | "refresh") && el.name.as_str() == "ScrollView"
                    {
                        rest.push(attr);
                        continue;
                    }
                    let Some((what, hands)) = event(name) else {
                        return Err((attr.span, "unsupported native event"));
                    };
                    if layer != (what == "Dismiss") {
                        return Err((attr.span, "unsupported native event"));
                    }
                    if control.is_some()
                        && !matches!(
                            what,
                            "Focus"
                                | "Blur"
                                | "FocusIn"
                                | "FocusOut"
                                | "Enter"
                                | "Leave"
                                | "KeyDown"
                                | "KeyUp"
                        )
                    {
                        return Err((attr.span, "a control has no such event in native views"));
                    }
                    if payload.is_some() && hands == Hands::Nothing {
                        return Err((attr.span, "this event gives no value"));
                    }
                    on.push(Answer {
                        what,
                        hands,
                        payload: payload.as_ref(),
                        action,
                    });
                }
                (_, "disabled") if control.is_some() => {
                    return Err((
                        attr.span,
                        "a control is disabled by an attribute of its own in native views",
                    ));
                }
                (AttrKind::Prop { value }, "drop_accept") if control.is_none() && !layer => {
                    use byard_core::DropKind;
                    let Expr::Array(items, _) = value else {
                        return Err((value.span(), "drop_accept takes a list of drop kinds"));
                    };
                    for item in items {
                        let index =
                            match super::layout::token(item).and_then(DropKind::from_keyword) {
                                Some(DropKind::Files) => 0,
                                Some(DropKind::Urls) => 1,
                                Some(DropKind::Text) => 2,
                                Some(DropKind::Image) => 3,
                                None => return Err((item.span(), "unknown drop kind")),
                            };
                        drop_accept[index] = true;
                    }
                }
                (AttrKind::Prop { value }, "drag_out") if control.is_none() && !layer => {
                    drag_out = Some(value);
                }
                (_, "disabled") => states.disabled = Some(self.compile_bool_prop(attr, env)?),
                (_, "autofocus") => {
                    autofocus = Some(self.compile_bool_prop(attr, env)?);
                }
                (_, "focused") => {
                    focused = Some(self.compile_bool_prop(attr, env)?);
                    focus_attr = Some(attr);
                }
                (_, "selected") => states.selected = Some(self.compile_bool_prop(attr, env)?),
                (_, "invalid") => states.invalid = Some(self.compile_bool_prop(attr, env)?),
                (AttrKind::Prop { .. }, "drag_region") if !layer && control.is_none() => {
                    drag_region = Some(self.compile_bool_prop(attr, env)?);
                }
                (_, "interactive") => through = Some(self.compile_bool_prop(attr, env)?),
                _ => rest.push(attr),
            }
        }
        if child_button && !told.fields.contains("role:") {
            told.fields.push_str("role: Some(\"button\"), ");
        }
        let mut area = told.fields();
        if let Some(request) = &autofocus {
            let _ = write!(area, "autofocus: {request}, ");
        }
        // What the element itself does comes after what its attributes say.
        on.extend(el.action.iter().map(|action| Answer {
            what: "Tap",
            hands: Hands::Nothing,
            payload: None,
            action,
        }));
        let mut last = HashSet::new();
        on.reverse();
        on.retain(|answer| last.insert(answer.what));
        on.reverse();

        let has = |wanted: &[StyleStateKind]| {
            let mut all = blocks.iter().flat_map(|block| &block.states);
            all.any(|state| wanted.contains(state))
        };
        // A text is not looked for under the pointer unless it answers to
        // something, as it is what it says.
        let tracked = el.name.as_str() != "Text"
            && has(&[
                StyleStateKind::Hover,
                StyleStateKind::Pressed,
                StyleStateKind::Dragging,
            ]);
        let touched = has(&[
            StyleStateKind::Hover,
            StyleStateKind::Pressed,
            StyleStateKind::Focused,
            StyleStateKind::FocusVisible,
            StyleStateKind::FocusWithin,
            StyleStateKind::Dragging,
            StyleStateKind::DropTarget,
        ]);
        // A remote state selector needs a stable target even on a passive container.
        let anchored_container = el.anchor_name.is_some() || !self.anchor_aliases(el).is_empty();
        let numbered = control.is_none()
            && (button
                || el.name.as_str() == "CodeEditor"
                || el.declaration.is_some()
                || super::platform::linked(el).is_some()
                || layer
                || drag_region.is_some()
                || drag_out.is_some()
                || drop_accept.contains(&true)
                || anchored_container
                || touched
                || !on.is_empty()
                || states.disabled.is_some()
                || autofocus.is_some()
                || focused.is_some());
        let enabled = states
            .disabled
            .as_deref()
            .map_or_else(|| "true".to_owned(), |disabled| format!("!{disabled}"));

        let mut id = None;
        let mut answers = String::new();
        let guard = states
            .disabled
            .as_deref()
            .map(|disabled| format!("if {disabled} {{ return None; }}\n"));
        // A focus transition writes the bound variable before the user's
        // handler reads it. Keep both in one action to settle the view once.
        if let Some(attr) = focus_attr {
            let (place, ty) = self.resolve_bind(attr, env)?;
            let AttrKind::Prop { value } = &attr.kind else {
                return Err((attr.span, "expected a focus binding"));
            };
            for (what, lit) in [("Focus", "true"), ("Blur", "false")] {
                let next = self.expressions.value(super::expr::Kind::Bool, lit);
                let mut body = self.assign_place(
                    &place,
                    ty,
                    crate::parser::ast::AssignOp::Assign,
                    next,
                    value,
                )?;
                if let Some(answer) = on.iter().find(|a| a.what == what) {
                    body.push_str(&self.answer(answer, env)?);
                }
                let number = self.run_by(&body, env);
                let _ = write!(answers, "(Event::{what}, {number}), ");
                id.get_or_insert(number);
            }
            on.retain(|answer| !matches!(answer.what, "Focus" | "Blur"));
        }
        for answer in &on {
            let mut body = self.answer(answer, env)?;
            if let Some(guard) = &guard {
                body.insert_str(0, guard);
            }
            let number = self.run_by(&body, env);
            let _ = write!(answers, "(Event::{}, {number}), ", answer.what);
            id.get_or_insert(number);
        }
        if let Some(value) = drag_out {
            let mut body = self.drag_offer(value, env)?;
            if let Some(guard) = &guard {
                body.insert_str(0, guard);
            }
            let number = self.run_by(&body, env);
            let _ = write!(answers, "(Event::DragOut, {number}), ");
            id.get_or_insert(number);
        }
        let mut context = None;
        for member in &el.children {
            if let Member::Element(menu) = member
                && menu.name.as_str() == "ContextMenu"
            {
                if context.is_some() {
                    return Err((menu.span, "only one context menu per element"));
                }
                let (number, popup) = self.context_menu(menu, env)?;
                let _ = write!(answers, "(Event::Context, {number}), ");
                id.get_or_insert(number);
                context = Some(popup);
            }
        }
        let mut measured = None;
        for member in &el.children {
            let Member::Measure { action, span } = member else {
                continue;
            };
            if measured.is_some() {
                return Err((*span, "an element is measured once"));
            }
            let answer = Answer {
                what: "Measure",
                hands: Hands::Size,
                payload: Some(&IT),
                action,
            };
            let body = self.answer(&answer, env)?;
            measured = Some(self.run_by(&body, env));
        }
        if numbered && id.is_none() {
            // One that runs nothing is numbered among the actions all the same.
            id = Some(self.action_id_expr(self.model.actions.len()));
            self.model.actions.push((false, String::new()));
        }

        let plain = context.is_none()
            && drag_region.is_none()
            && drag_out.is_none()
            && !drop_accept.contains(&true)
            && button
            && !child_button
            && area.is_empty()
            && !tracked
            && through.is_none()
            && measured.is_none()
            && matches!(on.as_slice(), [only] if only.what == "Tap");
        let mut before = String::new();
        if touched {
            let target = match (&control, &id) {
                (Some(control), _) => format!("Target::Control({control})"),
                (None, Some(id)) => format!("Target::Action({id})"),
                (None, None) => return Err((el.span, "this element has no states")),
            };
            self.touched = true;
            let (actions, controls) = (self.model.actions.len(), self.model.controls.len());
            states.on = format!("_on_{actions}_{controls}");
            let _ = writeln!(
                before,
                "let {} = _rvars.touch.on({target}, {enabled}, &_rvars.focus_path);",
                states.on
            );
        }
        let numbered =
            numbered || context.is_some() || tracked || !on.is_empty() || focused.is_some();
        if !plain && (numbered || !area.is_empty() || through.is_some() || measured.is_some()) {
            // A control is known by its own number.
            if let Some(id) = id.as_ref().filter(|_| control.is_none()) {
                let _ = write!(area, "id: Some({id}), ");
            }
            if !answers.is_empty() {
                let _ = write!(area, "on: &[{answers}], ");
            }
            if let Some(measured) = &measured {
                let _ = write!(area, "measured: Some({measured}), ");
            }
            if states.disabled.is_some() {
                let _ = write!(area, "enabled: {enabled}, ");
            }
            if let Some(focused) = &focused {
                let _ = write!(area, "focused: Some({focused}), ");
            }
            if let Some(drag) = drag_region {
                let _ = write!(area, "drag_region: {drag}, ");
            }
            if drop_accept.contains(&true) {
                let _ = write!(area, "drop_accept: {drop_accept:?}, ");
            }
            if tracked {
                area.push_str("tracked: true, ");
            }
            if let Some(through) = through {
                let _ = write!(area, "through: !{through}, ");
            }
            let _ = writeln!(
                before,
                "send(Node::Area(&Area {{ {area}..Area::DEFAULT }}));"
            );
        }

        // What a canvas draws has no first frame of its own.
        if has(&[StyleStateKind::Enter]) && el.name.as_str() != "Canvas" {
            states.enters = Some(self.arrival(&mut before));
        }
        let mut ranked = Vec::with_capacity(blocks.len());
        for block in blocks {
            if let Some(cond) = self.condition(block, &states)? {
                let rank =
                    block.states.len() + block.remote.len() + usize::from(block.viewport.is_some());
                let attrs = block.attrs.as_slice();
                ranked.push((rank, State { cond, attrs }));
            }
        }
        // The one that asks for more goes over the one that asks for less.
        ranked.sort_by_key(|(rank, _)| *rank);
        Ok(Parts {
            before,
            context,
            rest,
            states: ranked.into_iter().map(|(_, state)| state).collect(),
            id,
            enabled,
        })
    }
}

/// What an element is in now, each as code.
#[derive(Default)]
struct States {
    /// The array of what the pointer and the keyboard say.
    on: String,
    disabled: Option<String>,
    selected: Option<String>,
    invalid: Option<String>,
    checked: Option<String>,
    mixed: Option<String>,
    /// Whether it is drawn for the first time.
    enters: Option<String>,
}

/// Whether what these attributes say is one element's and not that of the
/// others written in the same place, as in the rows of a list: what it answers
/// to, what state it is in and where it is on its way. `styles` are the names
/// of the styles that say something of the kind.
pub(super) fn is_own(attrs: &[Attr], styles: &HashSet<&Symbol>) -> bool {
    attrs.iter().any(|attr| match &attr.kind {
        AttrKind::Event { .. } => true,
        AttrKind::Prop { value } => {
            let name = attr.name.as_str();
            name == "disabled" || super::light::is_kept(name) || moves(value)
        }
        AttrKind::Spread { value } => is_own_style(value, styles),
    })
}

fn is_own_style(style: &Expr, styles: &HashSet<&Symbol>) -> bool {
    match style {
        Expr::StyleValue { attrs, states, .. } => !states.is_empty() || is_own(attrs, styles),
        Expr::Merge { left, right, .. } => {
            is_own_style(left, styles) || is_own_style(right, styles)
        }
        Expr::Ident(name, _) => styles.contains(name),
        _ => false,
    }
}

/// Whether a value, or a part of it, is on its way to another.
fn moves(value: &Expr) -> bool {
    match value {
        Expr::Animated { .. } => true,
        Expr::Tuple(args, _) => args.iter().any(|arg| moves(&arg.value)),
        Expr::Array(items, _) => items.iter().any(moves),
        Expr::Ternary { then, els, .. } => moves(then) || moves(els),
        Expr::Call { .. } => super::effects::fading(value).is_some(),
        _ => false,
    }
}

/// The names of the styles in `views` that [`is_own`] says so of.
pub(super) fn own_styles(views: &[ViewDecl]) -> HashSet<&Symbol> {
    named_styles(views, is_own_style)
}

/// The names of the styles in `views` that something `is` so of. One name may be of
/// two styles, in two views, and is here for either.
pub(super) fn named_styles(
    views: &[ViewDecl],
    is: fn(&Expr, &HashSet<&Symbol>) -> bool,
) -> HashSet<&Symbol> {
    let mut found = HashSet::new();
    let styles = || {
        let members = views.iter().flat_map(|view| &view.body);
        members.filter_map(|member| match member {
            Member::Let { name, init, .. } => Some((name, init)),
            _ => None,
        })
    };
    // A style may be made of another that is written after it.
    loop {
        let more: Vec<&Symbol> = styles()
            .filter(|(name, style)| !found.contains(name) && is(style, &found))
            .map(|(name, _)| name)
            .collect();
        if more.is_empty() {
            return found;
        }
        found.extend(more);
    }
}
