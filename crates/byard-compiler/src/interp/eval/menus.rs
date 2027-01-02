//! Menus in a running program (RFC-0071 §3).
//!
//! The menu elements are ordinary nodes of the render tree, so `when`, `for`
//! and a view call place them as they place anything else, and the structural
//! settle decides when they mount. What is particular is what they *do*:
//!
//! - Each frame that draws a surface builds its `MenuBar` from the mounted
//!   menu nodes and compares it with the one last sent. Only a difference is a
//!   [`MenuChange::SetMenuBar`], so a still menu costs a comparison.
//! - A `MenuItem` with a `shortcut` is a structural effect of the same kind a
//!   `shortcut` member is: mounted, its chord is in the program-wide table;
//!   unmounted, it is not. A press runs its action whether or not the menu is
//!   open.
//! - A `ContextMenu` child of an element gives that element a secondary-press
//!   handler. The press records where it happened; after the event is routed
//!   the menu is built and opened at that point, and while it is open a
//!   change to its labels or flags is an [`MenuChange::UpdateContextMenu`].
//! - A command the platform sends back ([`MenuCommand`]) runs the item's
//!   action, or applies an Edit command to the focused text field, in the
//!   next tick.
//!
//! Nothing here is built for a program that writes no menu: [`Menus`] is
//! `None`, and the walk that would find a menu is not entered.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::LazyLock;

use byard_core::menu::{
    ContextMenuDesc, MenuBarDesc, MenuChange, MenuCommand, MenuDesc, MenuEntry, MenuId,
    MenuItemDesc, MenuItemId, MenuRole,
};
use byard_core::{KeyChord, KeyModifiers, SurfaceId};

use super::animation::AnimSlot;
use super::controller::EffectKind;
use super::layout::{Pools, WhenPool};
use super::{Interpreter, RenderNode};
use crate::interp::env::{Captured, SignalId, Value};
use crate::interp::theme::Role;
use crate::parser::ast::{Attr, AttrKind, Expr, Member};
use crate::symbol::Symbol;

/// The element that is a menu bar.
const MENU_BAR: &str = "MenuBar";
/// The element that is one menu.
const MENU: &str = "Menu";
/// The element that is one item.
const MENU_ITEM: &str = "MenuItem";
/// The element that is a divider.
const SEPARATOR: &str = "Separator";
/// The element that is the menu of a secondary press.
const CONTEXT_MENU: &str = "ContextMenu";

/// The attribute a menu's title or an item's label is carried in, made at
/// lowering from the element's `( … )` content.
const LABEL: &str = "label";

/// The node a drawn menu's model is hidden in: its members lowered once for
/// their effects, never laid out or painted.
const MENU_MODEL: &str = "MenuModel";

/// The mark a drawn item shows while its `checked:` is true.
const CHECK_MARK: &str = "\u{2713}";

/// The opacity a drawn item is shown at while its `enabled:` is false:
/// Material's level for disabled content.
const DISABLED_OPACITY: f64 = 0.38;

/// The environment marker set while a drawn menu's popup branch is lowered:
/// its items are copies of the model's, so they bind no second shortcut.
static POPUP_MARK: LazyLock<Symbol> = LazyLock::new(|| Symbol::intern("$menu_popup"));

thread_local! {
    /// A secondary press on an element with a `ContextMenu`: the menu's uid and
    /// where the press was. Set by the handler the paint walk registered and
    /// read right after the events are routed, when the interpreter can build
    /// the menu.
    static PENDING_CONTEXT: Cell<Option<(u32, (f32, f32))>> = const { Cell::new(None) };
    /// A press on a Byard-drawn `MenuItem`: its uid. Read right after the
    /// events are routed, which runs the item's effect (enabled checked there).
    static PENDING_ACTIVATE: Cell<Option<u32>> = const { Cell::new(None) };
}

/// Records that Byard-drawn menu item `uid` was pressed.
pub(super) fn set_pending_activation(uid: u32) {
    PENDING_ACTIVATE.with(|pending| pending.set(Some(uid)));
}

/// Records that the element owning `context_uid` was secondary-pressed at
/// `pos`, for [`Interpreter::take_pending_context_menu`].
pub(super) fn set_pending_context(context_uid: u32, pos: (f32, f32)) {
    PENDING_CONTEXT.with(|pending| pending.set(Some((context_uid, pos))));
}

/// A context menu that is open.
pub(super) struct OpenContext {
    /// The `ContextMenu` node it was built from.
    pub(super) uid: u32,
    /// The surface it is on.
    pub(super) surface: SurfaceId,
    /// What the platform was last given, to send only a difference.
    pub(super) sent: ContextMenuDesc,
}

/// A title's visibility signal and the current selection in its bar.
#[derive(Clone)]
pub(super) struct DrawnTitle {
    pub(super) open: SignalId,
    pub(super) selected: Rc<Cell<Option<SignalId>>>,
}

/// What a program's menus have done and what the host has been told.
#[derive(Default)]
pub(super) struct Menus {
    /// Changes queued for the host this tick, drained by `take_menu_changes`.
    pub(super) changes: Vec<MenuChange>,
    /// The `MenuItem` effect of each item, by the item's uid.
    pub(super) effects: HashMap<u32, usize>,
    /// The chord each item bound, by uid: what the menu shows, so the label and
    /// the binding cannot disagree.
    pub(super) shortcuts: HashMap<u32, KeyChord>,
    /// The `ContextMenu` uid of each element uid that has one, per surface
    /// (an element uid is unique in the program, the surface says which menu
    /// tree last drew it).
    pub(super) context_parents: HashMap<(SurfaceId, u32), u32>,
    /// The description of each `ContextMenu`, last built, and its surface.
    pub(super) context_nodes: HashMap<u32, (SurfaceId, ContextMenuDesc)>,
    /// The context menu that is open, if any.
    pub(super) open: Option<OpenContext>,
    /// The menu bar last sent for each surface; `None` is "no menu bar", which
    /// a host with a standard one restores.
    pub(super) sent_bars: HashMap<SurfaceId, Option<MenuBarDesc>>,
    /// The signal a Byard-drawn menu title toggles, by the title's uid.
    pub(super) titles: HashMap<u32, DrawnTitle>,
    selected: Rc<Cell<Option<SignalId>>>,
    /// The open, x and y signals of each Byard-drawn `ContextMenu`, by its uid.
    pub(super) context_signals: HashMap<u32, (SignalId, SignalId, SignalId)>,
    /// The uid of each menu element by its source span. A drawn menu lowers its
    /// members twice (the hidden model and the popup's copy), and both copies
    /// must be the same item: the shortcut, the effect and the label are keyed
    /// by it.
    pub(super) menu_uids: HashMap<(u32, u32), u32>,
}

/// Whether `name` is a menu element.
pub(super) fn is_menu_name(name: &str) -> bool {
    matches!(name, MENU_BAR | MENU | MENU_ITEM | SEPARATOR | CONTEXT_MENU)
}

impl Interpreter {
    /// Whether the host draws this element's menu itself, so Byard neither
    /// lays it out nor paints it.
    pub(super) fn host_draws_menu(&self, name: &str) -> bool {
        name == MENU_MODEL || (self.native_menus && is_menu_name(name))
    }
}

impl Interpreter {
    /// Whether the host draws menu bars and menus itself (macOS, Windows) or
    /// Byard draws them (Linux, and every headless shot). Defaults to the
    /// platform's answer, so a program on Linux gets the drawn bar without
    /// saying anything; `byard shot` sets it to `false` everywhere for layout
    /// checks.
    pub fn set_native_menus(&mut self, native: bool) {
        self.native_menus = native;
    }

    /// Whether menus are drawn by the host rather than by Byard.
    #[must_use]
    pub fn native_menus(&self) -> bool {
        self.native_menus
    }

    /// Takes the menu changes of the last tick, in order: the host installs,
    /// updates or clears its menu bar and opens, updates or closes a context
    /// menu to match (RFC-0071 §3).
    pub fn take_menu_changes(&mut self) -> Vec<MenuChange> {
        self.menus
            .as_mut()
            .map(|m| std::mem::take(&mut m.changes))
            .unwrap_or_default()
    }

    /// The menu bar of `surface` as last built, for tests and the drawn bar.
    #[must_use]
    pub fn menu_bar(&self, surface: SurfaceId) -> Option<&MenuBarDesc> {
        self.menus.as_ref()?.sent_bars.get(&surface)?.as_ref()
    }

    /// Whether a context menu is open, and on which surface.
    #[must_use]
    pub fn context_menu_surface(&self) -> Option<SurfaceId> {
        self.menus.as_ref()?.open.as_ref().map(|o| o.surface)
    }

    /// The menu element state, made on first use. A program with no menu
    /// never calls this.
    fn menus_mut(&mut self) -> &mut Menus {
        self.menus.get_or_insert_with(Default::default)
    }

    /// Runs `f` with `snapshot` pushed onto the environment, as a view
    /// instance's own names, and pops it again.
    fn in_menu_env<T>(&mut self, snapshot: Option<&Captured>, f: impl FnOnce(&mut Self) -> T) -> T {
        let base = self.env.len();
        self.env.restore(snapshot);
        let out = f(self);
        self.env.truncate(base);
        out
    }

    // ── lowering ────────────────────────────────────────────────────────

    /// Lowers one of the menu elements.
    pub(super) fn lower_menu_element(
        &mut self,
        el: &crate::parser::ast::ElementNode,
        mut attrs: Vec<Attr>,
        uid: u32,
        members: &[crate::parser::ast::Member],
        known_views: &[&str],
    ) -> RenderNode {
        // The same menu written once may be lowered twice (a drawn popup is a
        // copy of the menu it opens from); both copies are one item.
        let uid = {
            let key = (el.span.start, el.span.end);
            let menus = self.menus_mut();
            if let Some(id) = menus.menu_uids.get(&key) {
                *id
            } else {
                menus.menu_uids.insert(key, uid);
                uid
            }
        };
        // The title or label is content, kept as an ordinary attribute so the
        // menu builder reads it in the environment it was written in, on the
        // frame it draws (a label that reads a `var` follows it).
        let label = el.content.first().map(|content| content.value.clone());
        if let Some(label) = &label {
            attrs.push(Attr {
                name: Symbol::intern(LABEL),
                axis: None,
                kind: AttrKind::Prop {
                    value: label.clone(),
                },
                span: label.span(),
            });
        }
        if !self.native_menus {
            return self.lower_drawn_menu(el, attrs, label, uid, members, known_views);
        }
        let mut children = self.lower_members(members, known_views);
        if el.name.as_str() == MENU_ITEM {
            if let Some(index) = self.lower_menu_item_effect(uid, &attrs, el.action.as_ref()) {
                children.push(RenderNode::Effect { index });
            }
        }
        RenderNode::Box {
            name: el.name.clone(),
            attrs,
            state_blocks: Vec::new(),
            anchor_name: el.anchor_name.clone(),
            children,
            action: None,
            bound_sig: None,
            env_snapshot: self.capture_env_snapshot(),
            measure: None,
            uid,
            inst: self.cur_inst,
            clip_path: None,
        }
    }

    // ── the drawn menu (Linux, and every shot) ──────────────────────────

    /// A synthetic attribute `name: value`.
    fn menu_attr(name: &str, value: Expr, span: crate::diagnostics::Span) -> Attr {
        Attr {
            name: Symbol::intern(name),
            axis: None,
            kind: AttrKind::Prop { value },
            span,
        }
    }

    /// A synthetic integer attribute, `height: 28`.
    fn menu_int(name: &str, n: i64, span: crate::diagnostics::Span) -> Attr {
        Self::menu_attr(name, Expr::IntLit(n, span), span)
    }

    /// A synthetic keyword attribute, `align: center`.
    fn menu_word(name: &str, word: &str, span: crate::diagnostics::Span) -> Attr {
        Self::menu_attr(name, Expr::Ident(Symbol::intern(word), span), span)
    }

    /// A synthetic colour attribute from a theme role.
    fn menu_color(&self, name: &str, role: Role, span: crate::diagnostics::Span) -> Attr {
        let hex = self.theme.role_color(role, self.theme_is_dark());
        #[allow(clippy::cast_possible_wrap)]
        Self::menu_attr(name, Expr::IntLit(hex, span), span)
    }

    /// A `Text` node whose content is `value`, with `attrs`.
    fn menu_text(&mut self, value: &Expr, attrs: Vec<Attr>) -> RenderNode {
        RenderNode::Text {
            attrs,
            state_blocks: Vec::new(),
            content: self.bind_value(value),
            env_snapshot: None,
            inst: self.cur_inst,
            uid: None,
        }
    }

    /// Whether what is lowered here goes in a menu that opens.
    pub(super) fn in_menu_popup(&self) -> bool {
        matches!(self.env.lookup(&POPUP_MARK), Some(Value::Bool(true)))
    }

    /// Says that what is lowered from here on goes in a menu that opens.
    pub(super) fn mark_menu_popup(&mut self) {
        self.env.push(Symbol::clone(&POPUP_MARK), Value::Bool(true));
    }

    /// Lowers a menu element for a host that does not draw menus itself: a
    /// real menu bar, real dropdowns and real items, in the window's own tree.
    ///
    /// A `Menu` is its title and a `when` on a signal the title toggles whose
    /// branch is an `Overlay` anchored under the title. That is the ordinary
    /// overlay machinery, so the dropdown is placed, flipped, focused and
    /// dismissed like any other, and on Wayland becomes an `xdg_popup` with
    /// `popup: true` (RFC-0071 §4). Nothing here is special-cased in layout
    /// beyond the element names' default styles.
    fn lower_drawn_menu(
        &mut self,
        el: &crate::parser::ast::ElementNode,
        attrs: Vec<Attr>,
        label: Option<Expr>,
        uid: u32,
        members: &[Member],
        known_views: &[&str],
    ) -> RenderNode {
        let span = el.span;
        let name = el.name.as_str();
        let in_popup = self.in_menu_popup();
        let mut node_attrs = attrs;
        let mut anchor_name = el.anchor_name.clone();
        match name {
            MENU_BAR => {
                let previous = std::mem::take(&mut self.menus_mut().selected);
                let children = self.lower_members(members, known_views);
                self.menus_mut().selected = previous;
                node_attrs.push(self.menu_color("bg", Role::Surface, span));
                node_attrs.push(Self::menu_int("height", 30, span));
                node_attrs.push(Self::menu_int("gap", 2, span));
                node_attrs.push(Self::menu_int("pl", 6, span));
                node_attrs.push(Self::menu_int("pr", 6, span));
                node_attrs.push(Self::menu_word("align", "center", span));
                node_attrs.push(Self::menu_word("a11y_role", "menu_bar", span));
                return Self::menu_box(MENU_BAR, node_attrs, None, children, uid, self.cur_inst);
            }
            MENU if in_popup => {
                // A submenu of an open dropdown is drawn inline under its
                // title, indented: a second popup surface for a menu inside a
                // menu buys little on the platform that draws menus itself.
                // A column: the title on a row of its own, as high as and
                // aligned with an item's, then the items, indented. Only the
                // title's row has a fixed height, so the column is as high as
                // all it holds and the popup is measured to fit it.
                let text = self.menu_title_text(label, span);
                let title_attrs = vec![
                    Self::menu_int("height", 28, span),
                    Self::menu_int("pl", 12, span),
                    Self::menu_int("pr", 12, span),
                    Self::menu_word("align", "center", span),
                ];
                let title_uid = self.fresh_elem_uid();
                let title = Self::menu_box(
                    "Row",
                    title_attrs,
                    None,
                    vec![text],
                    title_uid,
                    self.cur_inst,
                );
                let items = self.lower_members(members, known_views);
                let items_uid = self.fresh_elem_uid();
                let items = Self::menu_box(
                    "Column",
                    vec![Self::menu_int("pl", 12, span)],
                    None,
                    items,
                    items_uid,
                    self.cur_inst,
                );
                let children = vec![title, items];
                node_attrs.push(Self::menu_word("a11y_role", "menu", span));
                return Self::menu_box(MENU, node_attrs, None, children, uid, self.cur_inst);
            }
            MENU => {
                let base = self.env.len();
                // The model: the menu lowered once, for its shortcut effects
                // and for the description the host reads. It is never drawn.
                let model = self.lower_members(members, known_views);
                let title_uid = self.fresh_elem_uid();
                let open = self.ctx.create_signal(Value::Bool(false));
                let open_name = Symbol::intern(&format!("$menu_open_{title_uid}"));
                let anchor = Symbol::intern(&format!("$menu_anchor_{title_uid}"));
                self.env.push(open_name.clone(), Value::Signal(open));
                self.env.push(
                    Symbol::intern(&format!("@{}", anchor.as_str())),
                    Value::Int(i64::from(title_uid)),
                );
                let cond = self.bind_value(&Expr::Ident(open_name.clone(), span));
                self.mark_menu_popup();
                let env_snapshot = Some(self.env.snapshot());
                let popup = self.menu_popup_ast(&anchor, members, Some(open_name), span);
                let pool = self.alloc_when_pool(WhenPool {
                    cond,
                    at: None,
                    branch_spans: (span, crate::diagnostics::Span::new(0, 0)),
                    then_ast: std::rc::Rc::new([Member::Element(popup)]),
                    els_ast: std::rc::Rc::default(),
                    known_views: known_views.iter().map(|s| (*s).to_string()).collect(),
                    env_snapshot,
                    inst: self.cur_inst,
                    slots: self.slot_stack.last().cloned(),
                    ctx: self.ctx_chain.clone(),
                    views: self.views.clone(),
                    then: None,
                    els: None,
                    then_scopes: Vec::new(),
                    els_scopes: Vec::new(),
                    last_take: None,
                    leaving: None,
                });
                let text = self.menu_title_text(label.clone(), span);
                let label = label.unwrap_or_else(|| Expr::StrLit(Vec::new(), span));
                node_attrs.push(Self::menu_int("height", 26, span));
                node_attrs.push(Self::menu_int("pl", 8, span));
                node_attrs.push(Self::menu_int("pr", 8, span));
                node_attrs.push(Self::menu_word("align", "center", span));
                node_attrs.push(Self::menu_word("a11y_role", "menu", span));
                node_attrs.push(Self::menu_attr("a11y_label", label, span));
                anchor_name = Some(anchor);
                let menus = self.menus_mut();
                menus.titles.insert(
                    title_uid,
                    DrawnTitle {
                        open,
                        selected: Rc::clone(&menus.selected),
                    },
                );
                let env_snapshot = self.capture_env_snapshot();
                self.env.truncate(base);
                let children = vec![
                    text,
                    RenderNode::When { cond, pool },
                    Self::menu_model(model),
                ];
                return RenderNode::Box {
                    name: Symbol::intern(MENU),
                    attrs: node_attrs,
                    state_blocks: Vec::new(),
                    anchor_name,
                    children,
                    action: None,
                    bound_sig: None,
                    env_snapshot,
                    measure: None,
                    uid: title_uid,
                    inst: self.cur_inst,
                    clip_path: None,
                };
            }
            MENU_ITEM => {
                let effect = if in_popup {
                    None
                } else {
                    self.lower_menu_item_effect(uid, &node_attrs, el.action.as_ref())
                        .map(|index| RenderNode::Effect { index })
                };
                let label = label.unwrap_or_else(|| Expr::StrLit(Vec::new(), span));
                let color = self.menu_color("color", Role::OnSurface, span);
                let text = self.menu_text(&label, vec![color]);
                let mut children = vec![text];
                let chord = self
                    .menus
                    .as_ref()
                    .and_then(|m| m.shortcuts.get(&uid))
                    .map(KeyChord::label);
                let prop = |name: &str| {
                    node_attrs.iter().find_map(|a| match &a.kind {
                        AttrKind::Prop { value } if a.name.as_str() == name => Some(value.clone()),
                        _ => None,
                    })
                };
                let (enabled, checked) = (prop("enabled"), prop("checked"));
                if chord.is_some() || checked.is_some() {
                    children.push(RenderNode::Spacer {
                        attrs: vec![Self::menu_int("grow", 1, span)],
                        inst: self.cur_inst,
                        // Made here, not written: no inspect entry, so a
                        // tool sees the item that holds it.
                        uid: self.fresh_elem_uid(),
                    });
                }
                if let Some(chord) = chord {
                    let color = self.menu_color("color", Role::OnSurfaceVariant, span);
                    children.push(self.menu_text(
                        &Expr::StrLit(vec![crate::parser::ast::StrPart::Text(chord)], span),
                        vec![color],
                    ));
                }
                // A check mark at the trailing end, where the chord is, so the
                // labels of a menu line up whether or not an item can be
                // checked; it follows `checked:` while the menu is open.
                if let Some(a11y_checked) = prop("checked") {
                    node_attrs.push(Self::menu_attr("a11y_checked", a11y_checked, span));
                }
                if let Some(checked) = checked {
                    let text = |t: &str| {
                        Box::new(Expr::StrLit(
                            vec![crate::parser::ast::StrPart::Text(t.to_string())],
                            span,
                        ))
                    };
                    let mark = Expr::Ternary {
                        cond: Box::new(checked),
                        then: text(CHECK_MARK),
                        els: text(""),
                        span,
                    };
                    let color = self.menu_color("color", Role::OnSurface, span);
                    children.push(self.menu_text(&mark, vec![color]));
                }
                // A disabled item is drawn at Material's disabled opacity.
                if let Some(enabled) = enabled {
                    node_attrs.push(Self::menu_attr(
                        "opacity",
                        Expr::Ternary {
                            cond: Box::new(enabled),
                            then: Box::new(Expr::FloatLit(1.0, span)),
                            els: Box::new(Expr::FloatLit(DISABLED_OPACITY, span)),
                            span,
                        },
                        span,
                    ));
                }
                if let Some(effect) = effect {
                    children.push(effect);
                }
                node_attrs.push(Self::menu_int("height", 28, span));
                node_attrs.push(Self::menu_int("pl", 12, span));
                node_attrs.push(Self::menu_int("pr", 12, span));
                node_attrs.push(Self::menu_int("gap", 16, span));
                node_attrs.push(Self::menu_word("align", "center", span));
                node_attrs.push(Self::menu_word("a11y_role", "menu_item", span));
                node_attrs.push(Self::menu_attr("a11y_label", label, span));
                return Self::menu_box(MENU_ITEM, node_attrs, None, children, uid, self.cur_inst);
            }
            SEPARATOR => {
                node_attrs.push(Self::menu_int("height", 1, span));
                node_attrs.push(Self::menu_int("my", 4, span));
                node_attrs.push(Self::menu_int("mx", 6, span));
                node_attrs.push(self.menu_color("bg", Role::OutlineVariant, span));
                node_attrs.push(Self::menu_word("a11y_hidden", "true", span));
                return Self::menu_box(SEPARATOR, node_attrs, None, Vec::new(), uid, self.cur_inst);
            }
            CONTEXT_MENU => {
                let base = self.env.len();
                let model = self.lower_members(members, known_views);
                let open = self.ctx.create_signal(Value::Bool(false));
                let x = self.ctx.create_signal(Value::Float(0.0));
                let y = self.ctx.create_signal(Value::Float(0.0));
                let open_name = Symbol::intern(&format!("$ctx_open_{uid}"));
                let x_name = Symbol::intern(&format!("$ctx_x_{uid}"));
                let y_name = Symbol::intern(&format!("$ctx_y_{uid}"));
                self.env.push(open_name.clone(), Value::Signal(open));
                self.env.push(x_name.clone(), Value::Signal(x));
                self.env.push(y_name.clone(), Value::Signal(y));
                let cond = self.bind_value(&Expr::Ident(open_name.clone(), span));
                self.mark_menu_popup();
                let env_snapshot = Some(self.env.snapshot());
                let popup = self.context_popup_ast(members, &x_name, &y_name, open_name, span);
                let pool = self.alloc_when_pool(WhenPool {
                    cond,
                    at: None,
                    branch_spans: (span, crate::diagnostics::Span::new(0, 0)),
                    then_ast: std::rc::Rc::new([Member::Element(popup)]),
                    els_ast: std::rc::Rc::default(),
                    known_views: known_views.iter().map(|s| (*s).to_string()).collect(),
                    env_snapshot,
                    inst: self.cur_inst,
                    slots: self.slot_stack.last().cloned(),
                    ctx: self.ctx_chain.clone(),
                    views: self.views.clone(),
                    then: None,
                    els: None,
                    then_scopes: Vec::new(),
                    els_scopes: Vec::new(),
                    last_take: None,
                    leaving: None,
                });
                self.menus_mut().context_signals.insert(uid, (open, x, y));
                let env_snapshot = self.capture_env_snapshot();
                self.env.truncate(base);
                let children = vec![RenderNode::When { cond, pool }, Self::menu_model(model)];
                return RenderNode::Box {
                    name: Symbol::intern(CONTEXT_MENU),
                    attrs: node_attrs,
                    state_blocks: Vec::new(),
                    anchor_name,
                    children,
                    action: None,
                    bound_sig: None,
                    env_snapshot,
                    measure: None,
                    uid,
                    inst: self.cur_inst,
                    clip_path: None,
                };
            }
            _ => {}
        }
        Self::menu_box(
            name,
            node_attrs,
            anchor_name,
            Vec::new(),
            uid,
            self.cur_inst,
        )
    }

    /// A menu element node with no extra lowering.
    fn menu_box(
        name: &str,
        attrs: Vec<Attr>,
        anchor_name: Option<Symbol>,
        children: Vec<RenderNode>,
        uid: u32,
        inst: u32,
    ) -> RenderNode {
        RenderNode::Box {
            name: Symbol::intern(name),
            attrs,
            state_blocks: Vec::new(),
            anchor_name,
            children,
            action: None,
            bound_sig: None,
            env_snapshot: None,
            measure: None,
            uid,
            inst,
            clip_path: None,
        }
    }

    /// The model of a drawn menu: the menu's members lowered once for their
    /// effects and their description, wrapped in a node the walk never draws.
    fn menu_model(children: Vec<RenderNode>) -> RenderNode {
        Self::menu_box(MENU_MODEL, Vec::new(), None, children, 0, 0)
    }

    /// The `Text` of a menu title.
    fn menu_title_text(
        &mut self,
        label: Option<Expr>,
        span: crate::diagnostics::Span,
    ) -> RenderNode {
        let label = label.unwrap_or_else(|| Expr::StrLit(Vec::new(), span));
        let color = self.menu_color("color", Role::OnSurface, span);
        self.menu_text(&label, vec![color])
    }

    /// The `Overlay` AST a drawn menu opens into: an anchored column of the
    /// menu's own members, dismissed by writing `open` back to false.
    fn menu_popup_ast(
        &mut self,
        anchor: &Symbol,
        members: &[crate::parser::ast::Member],
        open: Option<Symbol>,
        span: crate::diagnostics::Span,
    ) -> crate::parser::ast::ElementNode {
        let mut column_attrs = vec![
            Self::menu_attr("anchor_to", Expr::Ident(anchor.clone(), span), span),
            Self::menu_word("anchor_edge", "below", span),
            Self::menu_word("anchor_align", "start", span),
            Self::menu_int("min_width", 180, span),
            Self::menu_int("p", 4, span),
            self.menu_color("bg", Role::SurfaceContainer, span),
            Self::menu_int("radius", 8, span),
            Self::menu_word("a11y_role", "menu", span),
        ];
        // A menu of the window is not a popup surface; a menu of a panel is
        // (RFC-0068 §7), and `popup: true` would make it one anywhere (it is
        // only written when the anchor is a child's, which the checker wants).
        column_attrs.push(Self::menu_word("anchor_flip", "true", span));
        let dismiss = open.map(|open| Attr {
            name: Symbol::intern("dismiss"),
            axis: None,
            kind: AttrKind::Event {
                payload: None,
                action: Expr::Assign {
                    target: Box::new(Expr::Ident(open, span)),
                    op: crate::parser::ast::AssignOp::Assign,
                    value: Box::new(Expr::Ident(Symbol::intern("false"), span)),
                    span,
                },
            },
            span,
        });
        let mut overlay_attrs = vec![
            Self::menu_word("modal", "false", span),
            Self::menu_word("dismiss_on_outside", "true", span),
        ];
        // A program with surfaces can carry the menu in a popup of its own
        // (RFC-0071 §4); the one implicit window draws it inside.
        if self.surfaces.is_some() {
            overlay_attrs.push(Self::menu_word("popup", "true", span));
        }
        if let Some(dismiss) = dismiss {
            overlay_attrs.push(dismiss);
        }
        crate::parser::ast::ElementNode {
            declaration: None,
            name: Symbol::intern("Overlay"),
            content: Vec::new(),
            attrs: overlay_attrs,
            action: None,
            children: vec![Member::Element(crate::parser::ast::ElementNode {
                declaration: None,
                name: Symbol::intern("Column"),
                content: Vec::new(),
                attrs: column_attrs,
                action: None,
                children: members.to_vec(),
                anchor_name: None,
                spans: crate::parser::ast::ElementSpans::bare(span),
                span,
            })],
            anchor_name: None,
            spans: crate::parser::ast::ElementSpans::bare(span),
            span,
        }
    }

    /// The `Overlay` AST a drawn `ContextMenu` opens into, at the pointer.
    fn context_popup_ast(
        &mut self,
        members: &[crate::parser::ast::Member],
        x: &Symbol,
        y: &Symbol,
        open: Symbol,
        span: crate::diagnostics::Span,
    ) -> crate::parser::ast::ElementNode {
        let at = Expr::Tuple(
            vec![
                crate::parser::ast::Arg {
                    name: None,
                    value: Expr::Ident(x.clone(), span),
                    bind: false,
                    span,
                },
                crate::parser::ast::Arg {
                    name: None,
                    value: Expr::Ident(y.clone(), span),
                    bind: false,
                    span,
                },
            ],
            span,
        );
        let dismiss = Attr {
            name: Symbol::intern("dismiss"),
            axis: None,
            kind: AttrKind::Event {
                payload: None,
                action: Expr::Assign {
                    target: Box::new(Expr::Ident(open, span)),
                    op: crate::parser::ast::AssignOp::Assign,
                    value: Box::new(Expr::Ident(Symbol::intern("false"), span)),
                    span,
                },
            },
            span,
        };
        let column = crate::parser::ast::ElementNode {
            declaration: None,
            name: Symbol::intern("Column"),
            content: Vec::new(),
            attrs: vec![
                Self::menu_attr("at", at, span),
                Self::menu_int("min_width", 180, span),
                Self::menu_int("p", 4, span),
                self.menu_color("bg", Role::SurfaceContainer, span),
                Self::menu_int("radius", 8, span),
                Self::menu_word("a11y_role", "menu", span),
                dismiss.clone(),
            ],
            action: None,
            children: members.to_vec(),
            anchor_name: None,
            spans: crate::parser::ast::ElementSpans::bare(span),
            span,
        };
        let mut overlay_attrs = vec![
            Self::menu_word("modal", "false", span),
            Self::menu_word("dismiss_on_outside", "true", span),
        ];
        if self.surfaces.is_some() {
            overlay_attrs.push(Self::menu_word("popup", "true", span));
        }
        overlay_attrs.push(dismiss);
        crate::parser::ast::ElementNode {
            declaration: None,
            name: Symbol::intern("Overlay"),
            content: Vec::new(),
            attrs: overlay_attrs,
            action: None,
            children: vec![Member::Element(column)],
            anchor_name: None,
            spans: crate::parser::ast::ElementSpans::bare(span),
            span,
        }
    }

    /// Registers the structural effect behind a `MenuItem`: its action, the
    /// chord it also answers to, and the memo of `enabled:`. Returns the
    /// effect's index, or `None` when the item has no action and no shortcut.
    fn lower_menu_item_effect(
        &mut self,
        uid: u32,
        attrs: &[Attr],
        action: Option<&Expr>,
    ) -> Option<usize> {
        let chord = self.eval_str_prop(attrs, "shortcut").and_then(|written| {
            if let Ok(chord) = KeyChord::parse(&written) {
                return Some(chord);
            }
            let span = attrs
                .iter()
                .find(|a| a.name.as_str() == "shortcut")
                .map_or(crate::diagnostics::Span::new(0, 0), |a| a.span);
            self.errors
                .push(crate::diagnostics::CompileError::UnknownShortcutKey {
                    span,
                    chord: written.clone(),
                    word: crate::util::unknown_chord_part(&written),
                    hint: crate::util::chord_hint(&written),
                });
            None
        });
        let action = action.and_then(|action| self.lower_action(action, None).ok());
        if action.is_none() && chord.is_none() {
            return None;
        }
        let enabled = attrs
            .iter()
            .find_map(|attr| match (&attr.kind, attr.name.as_str()) {
                (AttrKind::Prop { value }, "enabled") => {
                    let compute = self.lower_expr(value, None);
                    Some(self.ctx.open_memo(compute))
                }
                _ => None,
            });
        let index = self.register_effect(
            EffectKind::MenuCommand {
                chord: chord.clone(),
                enabled,
            },
            action.unwrap_or_else(|| Box::new(|_, _| {})),
        );
        let menus = self.menus_mut();
        menus.effects.insert(uid, index);
        if let Some(chord) = chord {
            menus.shortcuts.insert(uid, chord);
        }
        Some(index)
    }

    // ── building a description ─────────────────────────────────────────

    /// The text of a menu's title or an item's label, in the environment it
    /// was written in.
    fn menu_label(&mut self, attrs: &[Attr], env: Option<&Captured>) -> String {
        self.in_menu_env(env, |it| it.eval_str_prop(attrs, LABEL))
            .unwrap_or_default()
    }

    /// One menu, from a `Menu` node.
    fn build_menu_desc(
        &mut self,
        node: &RenderNode,
        pools: Pools<'_>,
        slot: AnimSlot,
    ) -> Option<MenuDesc> {
        let RenderNode::Box {
            name,
            attrs,
            children,
            env_snapshot,
            uid,
            ..
        } = node
        else {
            return None;
        };
        if name.as_str() != MENU {
            return None;
        }
        let title = self.menu_label(attrs, env_snapshot.as_ref());
        let enabled = self
            .in_menu_env(env_snapshot.as_ref(), |it| {
                it.eval_bool_prop(attrs, "enabled")
            })
            .unwrap_or(true);
        Some(MenuDesc {
            id: MenuId(*uid),
            title,
            enabled,
            entries: self.build_menu_entries(children, pools, slot),
        })
    }

    /// The entries of a menu or context menu, expanding `when`, `for` and
    /// `match` the way the rest of the frame expands them.
    fn build_menu_entries(
        &mut self,
        children: &[RenderNode],
        pools: Pools<'_>,
        slot: AnimSlot,
    ) -> Vec<MenuEntry> {
        let mut out = Vec::new();
        for concrete in self.expand_concrete_in(children, pools, slot) {
            let RenderNode::Box {
                name,
                attrs,
                children: entries,
                env_snapshot,
                uid,
                ..
            } = concrete.node
            else {
                continue;
            };
            match name.as_str() {
                MENU_ITEM => {
                    let label = self.menu_label(attrs, env_snapshot.as_ref());
                    let enabled = self
                        .in_menu_env(env_snapshot.as_ref(), |it| {
                            it.eval_bool_prop(attrs, "enabled")
                        })
                        .unwrap_or(true);
                    let checked = attrs.iter().any(|a| a.name.as_str() == "checked").then(|| {
                        self.in_menu_env(env_snapshot.as_ref(), |it| {
                            it.eval_bool_prop(attrs, "checked")
                        })
                        .unwrap_or(false)
                    });
                    let role = Self::enum_prop(attrs, "role")
                        .and_then(MenuRole::from_keyword)
                        .or_else(|| {
                            self.in_menu_env(env_snapshot.as_ref(), |it| {
                                it.eval_str_prop(attrs, "role")
                            })
                            .and_then(|word| MenuRole::from_keyword(&word))
                        });
                    let icon = self
                        .in_menu_env(env_snapshot.as_ref(), |it| it.eval_str_prop(attrs, "icon"));
                    let shortcut = self
                        .menus
                        .as_ref()
                        .and_then(|m| m.shortcuts.get(uid).cloned());
                    out.push(MenuEntry::Item(MenuItemDesc {
                        id: MenuItemId(*uid),
                        label,
                        shortcut,
                        enabled,
                        checked,
                        role,
                        icon,
                    }));
                }
                MENU => {
                    if let Some(desc) = self.build_menu_desc(concrete.node, pools, concrete.slot) {
                        out.push(MenuEntry::Submenu(desc));
                    }
                }
                SEPARATOR => out.push(MenuEntry::Separator),
                // A drawn menu keeps its members lowered once in a hidden
                // model; the description is of those, not of the popup's copy.
                MENU_MODEL => out.extend(self.build_menu_entries(entries, pools, concrete.slot)),
                _ => {}
            }
        }
        out
    }

    /// One `MenuBar`, from its node.
    fn build_menu_bar(
        &mut self,
        children: &[RenderNode],
        pools: Pools<'_>,
        slot: AnimSlot,
    ) -> MenuBarDesc {
        let mut menus = Vec::new();
        for concrete in self.expand_concrete_in(children, pools, slot) {
            if let Some(menu) = self.build_menu_desc(concrete.node, pools, concrete.slot) {
                menus.push(menu);
            }
        }
        MenuBarDesc { menus }
    }

    /// One `ContextMenu`, from its node.
    fn build_context_menu(
        &mut self,
        children: &[RenderNode],
        pools: Pools<'_>,
        slot: AnimSlot,
        attrs: &[Attr],
        env: Option<&Captured>,
    ) -> ContextMenuDesc {
        let enabled = self
            .in_menu_env(env, |it| it.eval_bool_prop(attrs, "enabled"))
            .unwrap_or(true);
        ContextMenuDesc {
            enabled,
            entries: self.build_menu_entries(children, pools, slot),
        }
    }

    // ── one pass over the frame's tree ──────────────────────────────────

    /// Builds every mounted menu bar and context menu, sends what changed, and
    /// keeps an open context menu's description up to date.
    pub(super) fn sync_menus(&mut self, tree: &[RenderNode], pools: Pools<'_>) {
        if self.menus.is_none() {
            return;
        }
        let surface = self.current_surface;
        let slot = self.anim_slot;
        let mut bars: Vec<(u32, MenuBarDesc)> = Vec::new();
        let mut contexts: Vec<(u32, u32, ContextMenuDesc)> = Vec::new();
        self.walk_menu_nodes(tree, pools, slot, None, &mut bars, &mut contexts);
        // The first MenuBar of a surface is its bar; the checker refused a
        // second, so there is at most one.
        let bar = bars.into_iter().next().map(|(_, bar)| bar);
        let previous = self
            .menus
            .as_ref()
            .and_then(|m| m.sent_bars.get(&surface))
            .cloned();
        if previous.as_ref() != Some(&bar) {
            self.menus_mut().sent_bars.insert(surface, bar.clone());
            self.menus_mut()
                .changes
                .push(MenuChange::SetMenuBar { surface, bar });
        }
        if let Some(menus) = self.menus.as_mut() {
            // What this surface drew last time is replaced; other surfaces'
            // menus are theirs and stay.
            menus.context_parents.retain(|(s, _), _| *s != surface);
            menus.context_nodes.retain(|_, (s, _)| *s != surface);
            for (uid, parent, desc) in contexts {
                menus.context_parents.insert((surface, parent), uid);
                menus.context_nodes.insert(uid, (surface, desc));
            }
            // An open menu whose element is gone closes, and one still there
            // that changed is sent again.
            let still = menus
                .open
                .as_ref()
                .and_then(|o| menus.context_nodes.get(&o.uid).map(|(_, d)| d.clone()));
            match (menus.open.take(), still) {
                (Some(open), Some(desc)) => {
                    if open.sent != desc {
                        menus.changes.push(MenuChange::UpdateContextMenu {
                            surface: open.surface,
                            menu: desc.clone(),
                        });
                    }
                    menus.open = Some(OpenContext { sent: desc, ..open });
                }
                (Some(open), None) => menus.changes.push(MenuChange::CloseContextMenu {
                    surface: open.surface,
                }),
                (None, _) => {}
            }
        }
    }

    /// Finds the menu nodes under `nodes`, through `when`, `for`, `match` and
    /// every container, remembering which element each `ContextMenu` belongs
    /// to.
    #[allow(clippy::too_many_arguments)]
    fn walk_menu_nodes(
        &mut self,
        nodes: &[RenderNode],
        pools: Pools<'_>,
        slot: AnimSlot,
        parent: Option<u32>,
        bars: &mut Vec<(u32, MenuBarDesc)>,
        contexts: &mut Vec<(u32, u32, ContextMenuDesc)>,
    ) {
        for concrete in self.expand_concrete_in(nodes, pools, slot) {
            match concrete.node {
                RenderNode::Box {
                    name,
                    children,
                    attrs,
                    env_snapshot,
                    uid,
                    ..
                } if name.as_str() == MENU_BAR => {
                    let bar = self.build_menu_bar(children, pools, concrete.slot);
                    bars.push((*uid, bar));
                }
                RenderNode::Box {
                    name,
                    children,
                    attrs,
                    env_snapshot,
                    uid,
                    ..
                } if name.as_str() == CONTEXT_MENU => {
                    if let Some(parent) = parent {
                        let desc = self.build_context_menu(
                            children,
                            pools,
                            concrete.slot,
                            attrs,
                            env_snapshot.as_ref(),
                        );
                        contexts.push((*uid, parent, desc));
                    }
                }
                RenderNode::Box { children, uid, .. } => {
                    self.walk_menu_nodes(
                        children,
                        pools,
                        concrete.slot,
                        Some(*uid),
                        bars,
                        contexts,
                    );
                }
                RenderNode::Overlay { children, .. } => {
                    self.walk_menu_nodes(children, pools, concrete.slot, parent, bars, contexts);
                }
                _ => {}
            }
        }
    }

    // ── what a press and a command do ───────────────────────────────────

    /// The element with a `ContextMenu` was secondary-pressed at `pos`: opens
    /// its menu there (RFC-0071 §3).
    pub(super) fn open_context_menu(&mut self, owner: u32, pos: (f32, f32)) {
        let surface = self.current_surface;
        let Some(uid) = self
            .menus
            .as_ref()
            .and_then(|m| m.context_parents.get(&(surface, owner)).copied())
        else {
            return;
        };
        // A Byard-drawn menu is opened by moving its own signals, not by the
        // host: the popup is part of this surface's tree.
        if !self.native_menus {
            let signals = self
                .menus
                .as_ref()
                .and_then(|m| m.context_signals.get(&uid))
                .copied();
            if let Some((open, x, y)) = signals {
                self.ctx.write_signal(open, Value::Bool(true));
                self.ctx.write_signal(x, Value::Float(f64::from(pos.0)));
                self.ctx.write_signal(y, Value::Float(f64::from(pos.1)));
            }
            return;
        }
        let Some(desc) = self
            .menus
            .as_ref()
            .and_then(|m| m.context_nodes.get(&uid).map(|(_, d)| d.clone()))
        else {
            return;
        };
        if !desc.enabled || desc.is_empty() {
            return;
        }
        let menus = self.menus_mut();
        // Replacing an open menu closes the old one first, so the host is
        // never asked to open one over another.
        if let Some(old) = menus.open.take() {
            if old.uid != uid {
                menus.changes.push(MenuChange::CloseContextMenu {
                    surface: old.surface,
                });
            }
        }
        menus.changes.push(MenuChange::OpenContextMenu {
            surface,
            pos,
            menu: desc.clone(),
        });
        menus.open = Some(OpenContext {
            uid,
            surface,
            sent: desc,
        });
    }

    /// A Byard-drawn menu item was pressed: runs its effect (which checks
    /// `enabled:`) and closes every open drawn menu.
    pub(super) fn take_pending_menu_activation(&mut self) {
        let Some(uid) = PENDING_ACTIVATE.with(Cell::take) else {
            return;
        };
        let close = if self
            .menus
            .as_ref()
            .is_some_and(|m| m.effects.contains_key(&uid))
        {
            self.run_menu_item(MenuItemId(uid))
        } else {
            // An enabled item with no action or shortcut still dismisses its
            // drawn menu; a disabled item is blocked by its tap handler.
            true
        };
        if close {
            let titles: Vec<SignalId> = self
                .menus
                .as_ref()
                .map(|m| {
                    m.titles
                        .values()
                        .map(|title| title.open)
                        .chain(m.context_signals.values().map(|(open, _, _)| *open))
                        .collect()
                })
                .unwrap_or_default();
            for signal in titles {
                if matches!(self.ctx.peek_signal(signal), Value::Bool(true)) {
                    self.ctx.write_signal(signal, Value::Bool(false));
                }
            }
        }
    }

    /// A secondary press was recorded while the events were routed: open the
    /// menu it belongs to, now that the interpreter can build it.
    pub(super) fn take_pending_context_menu(&mut self) {
        let Some((owner, pos)) = PENDING_CONTEXT.with(Cell::take) else {
            return;
        };
        self.open_context_menu(owner, pos);
    }

    /// The platform's menu sent `command` (RFC-0071 §3): an item's action runs,
    /// or an Edit command goes to the focused text field's editing.
    pub(super) fn apply_menu_command(&mut self, command: &MenuCommand) -> bool {
        match command {
            MenuCommand::Activate(id) => {
                let ran = self.run_menu_item(*id);
                // Choosing an item closes the menu it was in.
                if let Some(open) = self.menus.as_mut().and_then(|m| m.open.take()) {
                    self.menus_mut().changes.push(MenuChange::CloseContextMenu {
                        surface: open.surface,
                    });
                }
                ran
            }
            MenuCommand::Edit(edit) => {
                let (key, mods) = edit.key();
                self.apply_edit_key(key, mods)
            }
        }
    }

    /// Applies an Edit command to the focused text field, if one has focus.
    fn apply_edit_key(&mut self, key: &str, mods: KeyModifiers) -> bool {
        self.router.apply_edit_key(&mut self.ctx, key, mods)
    }

    /// Runs the effect of menu item `id` if it is mounted and enabled.
    fn run_menu_item(&mut self, id: MenuItemId) -> bool {
        let Some(index) = self
            .menus
            .as_ref()
            .and_then(|m| m.effects.get(&id.0).copied())
        else {
            return false;
        };
        let Some(slot) = self.bridge.effects.get(index) else {
            return false;
        };
        if !slot.mounted {
            return false;
        }
        let enabled = match &slot.kind {
            EffectKind::MenuCommand { enabled, .. } => {
                enabled.is_none_or(|memo| matches!(self.ctx.read_memo(memo), Value::Bool(true)))
            }
            _ => true,
        };
        if !enabled {
            return false;
        }
        let action = Rc::clone(&slot.action);
        self.bridge.running_effect.set(Some(index));
        if let Some(run) = action.borrow_mut().ok.as_mut() {
            run(&mut self.ctx, None);
        }
        self.bridge.running_effect.set(None);
        true
    }
}
