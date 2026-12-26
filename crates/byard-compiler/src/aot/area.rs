//! What an element is besides what it draws: what it answers to, how it looks
//! under the pointer, a press or the keyboard, and what a reader is told.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::LazyLock;

use byard_core::access::AccessRole;

use super::layout::{Written, prop};
use super::{Bindings, Failure, Lower, ScopeKind};
use crate::parser::ast::{
    Attr, AttrKind, Breakpoint, ElementNode, Expr, Member, StateBlock, StyleStateKind, ViewDecl,
    ViewportAxis, ViewportCond, ViewportOp,
};
use crate::symbol::Symbol;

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
    /// The pointer came over it or over something in it.
    Enter,
    /// The pointer left it and all that is in it.
    Leave,
    /// It was given the keyboard.
    Focus,
    /// The keyboard went elsewhere.
    Blur,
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
}
#[allow(dead_code)]
impl Touch {
    /// Whether the element `id` is hovered, pressed, focused, and shows that
    /// last one. One that takes no input is none of these.
    fn on(&self, id: usize, enabled: bool) -> [bool; 4] {
        let is = |on: Option<Target>| enabled && on == Some(Target::Action(id));
        let focused = is(self.focused);
        [is(self.hovered), is(self.pressed), focused, focused && self.focus_visible]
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
    /// Whether it takes input.
    pub enabled: bool,
    /// Whether it is drawn another way under the pointer or a press.
    pub tracked: bool,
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
}
#[allow(dead_code)]
impl Area<'_> {
    const DEFAULT: Self = Self {
        id: None,
        on: &[],
        enabled: true,
        tracked: false,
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
    };
}
"#;

/// The words `a11y_role` takes, as the generated module writes them.
static ROLES: LazyLock<Vec<(&'static str, String)>> = LazyLock::new(|| {
    // These make a group the arrow keys move in, or are a stop in one.
    let grouped = |word: &str| {
        matches!(
            AccessRole::from_keyword(word),
            Some(
                AccessRole::TabList
                    | AccessRole::Tab
                    | AccessRole::RadioGroup
                    | AccessRole::RadioButton
                    | AccessRole::Menu
                    | AccessRole::MenuItem
                    | AccessRole::Grid
                    | AccessRole::GridCell
                    | AccessRole::Row
            )
        )
    };
    let words = AccessRole::KEYWORDS.into_iter();
    words
        .filter(|word| !grouped(word))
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
    /// The attributes it is laid out and drawn by.
    pub rest: Vec<&'a Attr>,
    /// What those are while something is so, the last that is so winning.
    pub states: Vec<State<'a>>,
    /// The number of it, when it has one.
    pub id: Option<String>,
    /// Whether it takes input.
    pub enabled: String,
}

/// The event an attribute names, of those that give no value.
fn event(name: &str) -> Option<&'static str> {
    Some(match name {
        "tap" | "click" => "Tap",
        "double_tap" => "DoubleTap",
        "long_press" => "LongPress",
        "pointer_enter" => "Enter",
        "pointer_exit" | "pointer_leave" => "Leave",
        "focus" => "Focus",
        "blur" => "Blur",
        _ => return None,
    })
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
            "checked" | "expanded" => format!("Some({})", self.compile_bool_prop(attr, env)?),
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

    /// The condition of a state block, or none when it is never so.
    fn condition(
        &mut self,
        block: &StateBlock,
        states: &States,
    ) -> Result<Option<String>, Failure> {
        if !block.remote.is_empty() {
            return Err((
                block.span,
                "states of another element are not supported in native views",
            ));
        }
        let mut all = Vec::with_capacity(block.states.len() + 1);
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
                StyleStateKind::Checked | StyleStateKind::Indeterminate => return Ok(None),
                StyleStateKind::FocusWithin
                | StyleStateKind::Dragging
                | StyleStateKind::DropTarget
                | StyleStateKind::Enter
                | StyleStateKind::Leave => {
                    return Err((
                        block.span,
                        "this state of an element is not supported in native views",
                    ));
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
        let Written { attrs, blocks } = self.attributes(&el.attrs, env)?;
        let button = el.name.as_str() == "Button";
        let (mut told, mut through) = (Told::default(), None);
        let mut on: Vec<(&'static str, &'a Expr)> = Vec::new();
        let mut rest = Vec::with_capacity(attrs.len());
        let mut states = States::default();
        for attr in attrs {
            if self.told(attr, env, &mut told)? {
                continue;
            }
            match (&attr.kind, attr.name.as_str()) {
                (AttrKind::Event { action, payload }, name) => {
                    let Some(what) = event(name) else {
                        return Err((attr.span, "unsupported native event"));
                    };
                    if payload.is_some() {
                        return Err((
                            attr.span,
                            "events that give a value are not supported in native views",
                        ));
                    }
                    on.push((what, action));
                }
                (_, "disabled") => states.disabled = Some(self.compile_bool_prop(attr, env)?),
                (_, "selected") => states.selected = Some(self.compile_bool_prop(attr, env)?),
                (_, "invalid") => states.invalid = Some(self.compile_bool_prop(attr, env)?),
                (_, "interactive") => through = Some(self.compile_bool_prop(attr, env)?),
                _ => rest.push(attr),
            }
        }
        let mut area = told.fields();
        // What the element itself does comes after what its attributes say.
        on.extend(el.action.iter().map(|action| ("Tap", action)));
        let mut last = HashSet::new();
        on.reverse();
        on.retain(|(what, _)| last.insert(*what));
        on.reverse();

        let has = |wanted: &[StyleStateKind]| {
            let mut all = blocks.iter().flat_map(|block| &block.states);
            all.any(|state| wanted.contains(state))
        };
        // A text is not looked for under the pointer unless it answers to
        // something, as it is what it says.
        let tracked =
            el.name.as_str() != "Text" && has(&[StyleStateKind::Hover, StyleStateKind::Pressed]);
        let touched = tracked
            || has(&[
                StyleStateKind::Hover,
                StyleStateKind::Pressed,
                StyleStateKind::Focused,
                StyleStateKind::FocusVisible,
            ]);
        let numbered = button || touched || !on.is_empty() || states.disabled.is_some();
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
        for (what, action) in &on {
            let mut body = self.handler(action, env)?;
            if let Some(guard) = &guard {
                body.insert_str(0, guard);
            }
            let code = self.build_action_code(&body, env);
            let number = self.action_id_expr(self.model.actions.len());
            self.model.actions.push(code);
            let _ = write!(answers, "(Event::{what}, {number}), ");
            id.get_or_insert(number);
        }
        if numbered && id.is_none() {
            // One that runs nothing is numbered among the actions all the same.
            id = Some(self.action_id_expr(self.model.actions.len()));
            self.model.actions.push((false, String::new()));
        }

        let plain = button
            && area.is_empty()
            && !tracked
            && through.is_none()
            && matches!(on.as_slice(), [("Tap", _)]);
        let mut before = String::new();
        if let Some(id) = id.as_deref().filter(|_| touched) {
            self.touched = true;
            states.on = format!("_on_{}", self.model.actions.len());
            let _ = writeln!(
                before,
                "let {} = _rvars.touch.on({id}, {enabled});",
                states.on
            );
        }
        if !plain && (numbered || !area.is_empty() || through.is_some()) {
            if let Some(id) = &id {
                let _ = write!(area, "id: Some({id}), on: &[{answers}], ");
            }
            if states.disabled.is_some() {
                let _ = write!(area, "enabled: {enabled}, ");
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

        let mut ranked = Vec::with_capacity(blocks.len());
        for block in blocks {
            if let Some(cond) = self.condition(block, &states)? {
                let rank = block.states.len() + usize::from(block.viewport.is_some());
                let attrs = block.attrs.as_slice();
                ranked.push((rank, State { cond, attrs }));
            }
        }
        // The one that asks for more goes over the one that asks for less.
        ranked.sort_by_key(|(rank, _)| *rank);
        Ok(Parts {
            before,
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
}

/// Whether what these attributes say is one element's and not that of the
/// others written in the same place, as in the rows of a list: what it answers
/// to, what state it is in and where it is on its way. `styles` are the names
/// of the styles that say something of the kind.
pub(super) fn is_own(attrs: &[Attr], styles: &HashSet<&Symbol>) -> bool {
    attrs.iter().any(|attr| match &attr.kind {
        AttrKind::Event { .. } => true,
        AttrKind::Prop { value } => attr.name.as_str() == "disabled" || moves(value),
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
        _ => false,
    }
}

/// The names of the styles in `views` that [`is_own`] says so of. One name may
/// be of two styles, in two views, and is here for either.
pub(super) fn own_styles(views: &[ViewDecl]) -> HashSet<&Symbol> {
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
            .filter(|(name, style)| !found.contains(name) && is_own_style(style, &found))
            .map(|(name, _)| name)
            .collect();
        if more.is_empty() {
            return found;
        }
        found.extend(more);
    }
}
