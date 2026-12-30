//! Menu commands are dispatched on the logic thread, on their original surface.
use super::{Details, KeyModifiers, Runtime, Target, Use, View};
use byard_core::menu::ContextMenuDesc;
use byard_core::menu::{
    MenuBarDesc, MenuChange, MenuCommand, MenuDesc, MenuEntry, MenuItemDesc, MenuItemId,
};
use std::collections::HashSet;

pub(super) struct Context {
    owner: usize,
    shown: ContextMenuDesc,
    pending: Option<(f32, f32)>,
}

pub(super) struct Bar {
    shown: MenuBarDesc,
    pub(super) held: HashSet<String>,
}

fn find(menu: &MenuDesc, matches: &impl Fn(&MenuItemDesc) -> bool) -> Option<MenuItemId> {
    if !menu.enabled {
        return None;
    }
    find_entry(&menu.entries, matches)
}
fn find_entry(
    entries: &[MenuEntry],
    matches: &impl Fn(&MenuItemDesc) -> bool,
) -> Option<MenuItemId> {
    entries.iter().find_map(|e| match e {
        MenuEntry::Item(item) if item.enabled && matches(item) => Some(item.id),
        MenuEntry::Submenu(child) => find(child, matches),
        _ => None,
    })
}

impl<V: View> Runtime<V> {
    pub(super) fn open_context(&mut self, owner: usize, pos: (f32, f32)) -> bool {
        let Some(shown) = self.view.context_menu(owner) else {
            return false;
        };
        if shown.enabled && !shown.is_empty() {
            self.context = Some(Box::new(Context {
                owner,
                shown,
                pending: Some(pos),
            }));
            self.dirty = true;
        }
        true
    }

    fn context_change(&mut self) -> Option<MenuChange> {
        let context = self.context.as_mut()?;
        if !self.menu_dirty && context.pending.is_none() {
            return None;
        }
        let surface = self.surface;
        let Some(menu) = self
            .view
            .context_menu(context.owner)
            .filter(|m| m.enabled && !m.is_empty())
        else {
            self.context = None;
            return Some(MenuChange::CloseContextMenu { surface });
        };
        let change = if let Some(pos) = context.pending.take() {
            MenuChange::OpenContextMenu {
                surface,
                pos,
                menu: menu.clone(),
            }
        } else if context.shown != menu {
            MenuChange::UpdateContextMenu {
                surface,
                menu: menu.clone(),
            }
        } else {
            return None;
        };
        context.shown = menu;
        Some(change)
    }

    pub(super) fn menu_changes(&mut self) -> impl Iterator<Item = MenuChange> + use<V> {
        let context = self.context_change();
        self.menu_change().into_iter().chain(context)
    }

    fn menu_change(&mut self) -> Option<MenuChange> {
        if !std::mem::take(&mut self.menu_dirty) {
            return None;
        }
        let bar = self.view.menu_bar().filter(|m| !m.is_empty());
        if self.menu.as_ref().map(|m| &m.shown) == bar.as_ref() {
            return None;
        }
        let held = self.menu.take().map(|m| m.held).unwrap_or_default();
        self.menu = bar.as_ref().map(|desc| {
            Box::new(Bar {
                shown: desc.clone(),
                held,
            })
        });
        Some(MenuChange::SetMenuBar {
            surface: self.surface,
            bar,
        })
    }

    fn menu_action(&mut self, id: MenuItemId) {
        Self::report_overflow(self.view.activate(id.0 as usize, &Details::default()));
        self.dirty = true;
        self.refresh_rows();
    }

    pub(super) fn menu_command(&mut self, command: &MenuCommand) {
        match command {
            MenuCommand::Activate(id) => {
                // An earlier command in this batch may already have disabled
                // or removed the item, before the next description is sent.
                if self
                    .context
                    .as_ref()
                    .and_then(|ctx| self.view.context_menu(ctx.owner))
                    .is_some_and(|menu| {
                        menu.enabled && find_entry(&menu.entries, &|item| item.id == *id).is_some()
                    })
                {
                    self.context = None;
                    self.menu_action(*id);
                } else if self.view.menu_bar().is_some_and(|bar| {
                    bar.menus
                        .iter()
                        .any(|m| find(m, &|item| item.id == *id).is_some())
                }) {
                    self.menu_action(*id);
                }
            }
            MenuCommand::Edit(edit) => {
                if let Some(Target::Control(control)) = self.focus
                    && let Some(index) = self.find(Target::Control(control))
                    && matches!(self.items[index].kind, Use::TextField { .. })
                {
                    let (key, mods) = edit.key();
                    self.field_key(control, key, mods);
                }
            }
        }
    }

    pub(super) fn menu_shortcut(&mut self, mods: KeyModifiers, key: &str) -> bool {
        let Some(bar) = &mut self.menu else {
            return false;
        };
        if bar.held.contains(key) {
            return true;
        }
        let bound =
            |item: &MenuItemDesc| item.shortcut.as_ref().is_some_and(|c| c.matches(mods, key));
        if !bar.shown.menus.iter().any(|m| find(m, &bound).is_some()) {
            return false;
        }
        let Some(id) = self
            .view
            .menu_bar()
            .and_then(|b| b.menus.iter().find_map(|m| find(m, &bound)))
        else {
            return false;
        };
        bar.held.insert(key.to_owned());
        self.menu_action(id);
        true
    }
}
