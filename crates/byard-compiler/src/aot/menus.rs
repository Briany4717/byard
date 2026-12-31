//! Lower menu declarations to the same actions used by the rest of a view.
use super::{
    Bindings, Failure, Lower,
    expr::Kind,
    layout::{prop, token},
};
use crate::interp::theme::Role;
use crate::parser::ast::{ElementNode, Member};
use std::fmt::Write as _;

impl<'a> Lower<'a> {
    fn menu_entries(
        &mut self,
        children: &'a [Member],
        env: &Bindings<'a>,
        owner: Option<usize>,
    ) -> Result<String, Failure> {
        let mut entries = String::from("vec![");
        for child in children {
            let Member::Element(el) = child else {
                return Err((child.span(), "expected a menu element"));
            };
            let name = el.name.as_str();
            if owner.is_none() && name != "Menu" {
                return Err((el.span, "expected a menu title"));
            }
            if name == "Separator" {
                entries.push_str("MenuEntry::Separator,");
                continue;
            }
            let [label] = el.content.as_slice() else {
                return Err((el.span, "expected a menu label"));
            };
            let text = self
                .expressions
                .compile_in(&label.value, &env.values, None)?;
            if text.kind != Kind::Str || text.optional {
                return Err((el.span, "expected a text menu label"));
            }
            let title = format!("({}).to_string()", self.expressions.code(text));
            let mut enabled = "true".to_owned();
            let mut checked = "None".to_owned();
            let mut shortcut_label = None;
            let mut shortcut = "None".to_owned();
            let mut role = "None".to_owned();
            for attr in &el.attrs {
                match attr.name.as_str() {
                    "enabled" => enabled = self.compile_bool_prop(attr, env)?,
                    "checked" if name == "MenuItem" => {
                        checked = format!("Some({})", self.compile_bool_prop(attr, env)?);
                    }
                    "role" if name == "MenuItem" => {
                        let word = token(prop(attr)?)
                            .filter(|s| byard_core::menu::MenuRole::from_keyword(s).is_some())
                            .ok_or((attr.span, "expected a menu role"))?;
                        role = format!("Some({word:?})");
                    }
                    "shortcut" if name == "MenuItem" => {
                        let chord = token(prop(attr)?)
                            .filter(|s| byard_core::KeyChord::parse(s).is_ok())
                            .ok_or((attr.span, "expected a constant menu shortcut"))?;
                        shortcut_label = byard_core::KeyChord::parse(chord)
                            .ok()
                            .map(|key| key.label());
                        shortcut = format!("Some({chord:?})");
                    }
                    _ => return Err((attr.span, "unsupported native menu attribute")),
                }
            }
            let gate = if enabled == "true" {
                String::new()
            } else {
                format!("if !{enabled} {{ return None; }}\n")
            };
            let (id, tap, children) = match name {
                "Menu" => {
                    // A dropdown is private presentation state. Only a Byld
                    // assignment contributes to Update::changed.
                    let title = self.model.actions.len();
                    let id = self.run_by(
                        &format!("{gate}let open = &mut _rvars.menu_open; *open = (*open != Some(action)).then_some(action);"),
                        env,
                    );
                    // Each dropdown needs its own focus scope when switching titles.
                    let dismiss = self.run_by("_rvars.menu_open = None;", env);
                    (
                        id,
                        dismiss,
                        self.menu_entries(&el.children, env, owner.or(Some(title)))?,
                    )
                }
                "MenuItem" => {
                    let mut body = format!("{gate}_rvars.menu_open = None;\n");
                    if let Some(action) = &el.action {
                        body.push_str(&self.handler(action, env)?);
                    }
                    // Native commands and shortcuts remain available while the
                    // popup is closed. Pointer actions belong to its title.
                    let id = self.run_by(&body, env);
                    let title = owner.ok_or((el.span, "expected a menu title"))?;
                    let offset = self.model.actions.len() - title;
                    let tap = self.run_by(&format!("if _rvars.menu_open != action.checked_sub({offset}) {{ return None; }}\n{body}"), env);
                    (id, tap, "Vec::new()".to_owned())
                }
                _ => return Err((el.span, "expected a menu entry")),
            };
            let _ = writeln!(
                entries,
                "MenuEntry::{}(MenuPart{{id:{id},tap:{tap},label:{title},enabled:{enabled},checked:{checked},shortcut:{shortcut},shortcut_label:{shortcut_label:?},role:{role},children:{children}}}),",
                if name == "Menu" { "Menu" } else { "Item" }
            );
        }
        entries.push(']');
        Ok(entries)
    }

    pub(super) fn context_menu(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<(String, String), Failure> {
        if !el.attrs.is_empty() || !el.content.is_empty() {
            return Err((el.span, "unsupported context menu attribute"));
        }
        self.model.menus = true;
        let owner = self.model.actions.len();
        let open = self.run_by("_rvars.menu_open = Some(action); _rvars.menu_position = (_with.x as f32, _with.y as f32);",env);
        let dismiss = self.run_by("_rvars.menu_open=None;", env);
        let entries = self.menu_entries(&el.children, env, Some(owner))?;
        let colors = Role::ALL
            .map(|role| [false, true].map(|dark| self.expressions.theme.role_color(role, dark)));
        let popup=format!("if _collect && _context == Some({open}) {{_bar({entries});}} else if !_collect && !NATIVE_MENUS {{
            send(Node::Open {{props:&Props{{shape:Shape::ContextMenu,..Props::DEFAULT}}}});
            if _rvars.menu_open == Some({open}) {{
            draw_popup(&{entries},usize::MAX-({open}),Some(_rvars.menu_position),{dismiss},{colors:?}.map(|pair|byld_color(pair[usize::from(self.look().dark)])),&mut send);
            }}
            send(Node::Close);
        }}");
        Ok((open, popup))
    }

    pub(super) fn menu_bar(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        if !el.attrs.is_empty() {
            return Err((el.span, "unsupported native menu bar attribute"));
        }
        self.model.menus = true;
        let entries = self.menu_entries(&el.children, env, None)?;
        let colors = Role::ALL
            .map(|role| [false, true].map(|dark| self.expressions.theme.role_color(role, dark)));
        let _ = writeln!(
            self.scopes[self.cur_scope].visit_body,
            "{{let entries={entries}; if _collect {{if _context.is_none() {{_bar(entries);}}}} else if !NATIVE_MENUS {{draw_bar(&entries,_rvars.menu_open,{colors:?}.map(|pair|byld_color(pair[usize::from(self.look().dark)])),&mut send);}}}}"
        );
        Ok(())
    }
}

pub(super) const PORTABLE: &str = include_str!("menus.in");
pub(super) const DESCRIPTORS: &str = r"
fn menu_entries_for_host(entries: Vec<MenuEntry>)->Option<Vec<byard_platform::aot::menu::MenuEntry>>{
    use byard_platform::aot::menu::{MenuDesc,MenuId,MenuItemDesc,MenuItemId,MenuRole,MenuEntry as Entry};
    entries.into_iter().map(|entry|Some(match entry {
        MenuEntry::Separator=>Entry::Separator,
        MenuEntry::Menu(m)=>{
            let mut menu=MenuDesc::new(MenuId(u32::try_from(m.id).ok()?),m.label);
            menu.enabled=m.enabled;
            menu.entries=menu_entries_for_host(m.children)?;
            Entry::Submenu(menu)
        }
        MenuEntry::Item(i)=>{
            let mut item=MenuItemDesc::new(MenuItemId(u32::try_from(i.id).ok()?),i.label);
            item.enabled=i.enabled;
            item.checked=i.checked;
            item.shortcut=i.shortcut.and_then(|s|byard_platform::aot::KeyChord::parse(s).ok());
            item.role=i.role.and_then(MenuRole::from_keyword);
            Entry::Item(item)
        }
    })).collect()
}
";
pub(super) const HOST: &str = r"
fn menu_bar(&self)->Option<byard_platform::aot::menu::MenuBarDesc>{
    use byard_platform::aot::menu::{MenuBarDesc,MenuEntry as Entry};
    let menus=menu_entries_for_host(self.menu_entries())?.into_iter().filter_map(|entry|if let Entry::Submenu(m)=entry {Some(m)}else{None}).collect();
    Some(MenuBarDesc{menus})
}
fn context_menu(&self,owner:usize)->Option<byard_platform::aot::menu::ContextMenuDesc>{
    if !NATIVE_MENUS {return None;}
    let entries=menu_entries_for_host(self.collect_menu(Some(owner)))?;
    (!entries.is_empty()).then_some(byard_platform::aot::menu::ContextMenuDesc{enabled:true,entries})
}
";
