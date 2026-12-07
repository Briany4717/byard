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

use byard_core::menu::{
    ContextMenuDesc, MenuBarDesc, MenuChange, MenuCommand, MenuDesc, MenuEntry, MenuId,
    MenuItemDesc, MenuItemId, MenuRole,
};
use byard_core::{KeyChord, KeyModifiers, SurfaceId};

use super::animation::AnimSlot;
use super::controller::EffectKind;
use super::layout::Pools;
use super::{Interpreter, RenderNode};
use crate::interp::env::Value;
use crate::parser::ast::{Attr, AttrKind, Expr};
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

thread_local! {
    /// A secondary press on an element with a `ContextMenu`: the menu's uid and
    /// where the press was. Set by the handler the paint walk registered and
    /// read right after the events are routed, when the interpreter can build
    /// the menu.
    static PENDING_CONTEXT: Cell<Option<(u32, (f32, f32))>> = const { Cell::new(None) };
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
    /// The menu bar last sent for each surface.
    pub(super) sent_bars: HashMap<SurfaceId, MenuBarDesc>,
}

/// Whether `name` is a menu element.
pub(super) fn is_menu_name(name: &str) -> bool {
    matches!(name, MENU_BAR | MENU | MENU_ITEM | SEPARATOR | CONTEXT_MENU)
}

impl Interpreter {
    /// Whether the host draws this element's menu itself, so Byard neither
    /// lays it out nor paints it.
    pub(super) fn host_draws_menu(&self, name: &str) -> bool {
        self.native_menus && is_menu_name(name)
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
        self.menus.as_ref()?.sent_bars.get(&surface)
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
    fn in_menu_env<T>(
        &mut self,
        snapshot: &[(Symbol, Value)],
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let base = self.env.len();
        for (name, value) in snapshot {
            self.env.push(name.clone(), value.clone());
        }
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
        // The title or label is content, kept as an ordinary attribute so the
        // menu builder reads it in the environment it was written in, on the
        // frame it draws (a label that reads a `var` follows it).
        if let Some(content) = el.content.first() {
            attrs.push(Attr {
                name: Symbol::intern(LABEL),
                axis: None,
                kind: AttrKind::Prop {
                    value: content.value.clone(),
                },
                span: content.value.span(),
            });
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
    fn menu_label(&mut self, attrs: &[Attr], env: &[(Symbol, Value)]) -> String {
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
        let title = self.menu_label(attrs, env_snapshot);
        let enabled = self
            .in_menu_env(env_snapshot, |it| it.eval_bool_prop(attrs, "enabled"))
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
                children: _,
                env_snapshot,
                uid,
                ..
            } = concrete.node
            else {
                continue;
            };
            match name.as_str() {
                MENU_ITEM => {
                    let label = self.menu_label(attrs, env_snapshot);
                    let enabled = self
                        .in_menu_env(env_snapshot, |it| it.eval_bool_prop(attrs, "enabled"))
                        .unwrap_or(true);
                    let checked = attrs.iter().any(|a| a.name.as_str() == "checked").then(|| {
                        self.in_menu_env(env_snapshot, |it| it.eval_bool_prop(attrs, "checked"))
                            .unwrap_or(false)
                    });
                    let role = Self::enum_prop(attrs, "role")
                        .and_then(MenuRole::from_keyword)
                        .or_else(|| {
                            self.in_menu_env(env_snapshot, |it| it.eval_str_prop(attrs, "role"))
                                .and_then(|word| MenuRole::from_keyword(&word))
                        });
                    let icon = self.in_menu_env(env_snapshot, |it| it.eval_str_prop(attrs, "icon"));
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
        env: &[(Symbol, Value)],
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
        if let Some((_, bar)) = bars.into_iter().next() {
            let changed = self.menus.as_ref().and_then(|m| m.sent_bars.get(&surface)) != Some(&bar);
            if changed {
                self.menus_mut().sent_bars.insert(surface, bar.clone());
                self.menus_mut().changes.push(MenuChange::SetMenuBar {
                    surface,
                    bar: Some(bar),
                });
            }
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
                            env_snapshot,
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
