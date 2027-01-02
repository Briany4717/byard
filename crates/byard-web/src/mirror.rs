//! The program as elements a screen reader can find (RFC-0082 §6).
//!
//! A canvas is one picture to a browser. So the accessibility tree the engine
//! already makes for the desktop's screen readers (RFC-0042) is laid over it
//! as elements that nobody sees and no pointer reaches, each where the thing
//! it stands for is drawn, with the role, the name and the state it has.
//!
//! No page can ask whether a screen reader is there, so the elements always
//! are. They are changed one by one as the tree changes, and only when the
//! program is at rest or has moved for a while: an animation costs them
//! nothing.

use std::collections::{HashMap, HashSet};

use byard_core::access::{
    AccessAction, AccessActions, AccessFlags, AccessId, AccessLive, AccessNode, AccessRequest,
    AccessRole, AccessTree, AccessValue,
};
use byard_core::frame::Rect;
use wasm_bindgen::JsCast;
use web_sys::{Document, Element, HtmlCanvasElement, HtmlElement, HtmlInputElement, Node};

/// The attribute that holds a node's number.
const ID: &str = "data-byard-node";

/// The elements that stand for the program's.
pub(crate) struct Mirror {
    document: Document,
    root: HtmlElement,
    /// What the names of the elements of this program begin with.
    prefix: String,
    held: HashMap<AccessId, Held>,
    hash: u64,
}

struct Held {
    element: HtmlElement,
    node: AccessNode,
    /// Whether the name is the element's text, rather than an attribute.
    spelled: bool,
    /// What the node it is in was at when it was placed.
    origin: (f32, f32),
    seen: bool,
}

impl Mirror {
    /// An empty mirror over `canvas`, for program `id` of the page.
    pub(crate) fn over(canvas: &HtmlCanvasElement, document: &Document, id: u32) -> Option<Self> {
        let root: HtmlElement = document.create_element("div").ok()?.dyn_into().ok()?;
        let style = root.style();
        for (name, value) in [
            ("position", "absolute"),
            ("overflow", "hidden"),
            ("opacity", "0"),
            ("pointer-events", "none"),
        ] {
            let _ = style.set_property(name, value);
        }
        let _ = canvas.after_with_node_1(&root);
        Some(Self {
            document: Document::clone(document),
            root,
            prefix: format!("byard-{id}-"),
            held: HashMap::new(),
            hash: 0,
        })
    }

    /// What every element of it is in, for what bubbles up from them.
    pub(crate) fn root(&self) -> &HtmlElement {
        &self.root
    }

    /// Lays it over `canvas` again, wherever the page has put that.
    pub(crate) fn fit(&self, canvas: &HtmlElement) {
        place(
            &self.root,
            (canvas.offset_left(), canvas.offset_top()),
            (canvas.offset_width(), canvas.offset_height()),
        );
    }

    /// The element of the node `id`.
    pub(crate) fn element(&self, id: AccessId) -> Option<&HtmlElement> {
        self.held.get(&id).map(|held| &held.element)
    }

    /// Makes the elements say what `tree` says. Returns whether anything
    /// changed.
    pub(crate) fn update(&mut self, tree: &AccessTree) -> bool {
        let hash = tree.content_hash();
        if hash == self.hash {
            return false;
        }
        self.hash = hash;
        for held in self.held.values_mut() {
            held.seen = false;
        }
        // The last element put under each parent, which the next one follows.
        let mut last: HashMap<Option<AccessId>, Node> = HashMap::new();
        let parents: HashSet<AccessId> = tree.nodes.iter().filter_map(|n| n.parent).collect();
        for node in &tree.nodes {
            self.show(node, parents.contains(&node.id));
            let parent = node
                .parent
                .and_then(|id| self.held.get(&id))
                .map_or(&self.root, |held| &held.element);
            let Some(held) = self.held.get(&node.id) else {
                continue;
            };
            let next = match last.get(&node.parent) {
                Some(before) => before.next_sibling(),
                None => first_element(parent),
            };
            let there = next
                .as_ref()
                .is_some_and(|next| next.is_same_node(Some(&held.element)));
            if !there {
                let _ = parent.insert_before(&held.element, next.as_ref());
            }
            last.insert(node.parent, Node::from(HtmlElement::clone(&held.element)));
        }
        self.held.retain(|_, held| {
            if !held.seen {
                held.element.remove();
            }
            held.seen
        });
        true
    }

    /// Makes or changes the element of `node`. `holds` says whether other
    /// nodes are inside it.
    fn show(&mut self, node: &AccessNode, holds: bool) {
        let origin = node
            .parent
            .and_then(|id| self.held.get(&id))
            .map_or((0.0, 0.0), |held| (held.node.bounds.x, held.node.bounds.y));
        // A name nothing is inside of can be read letter by letter, and a
        // change to it is announced, which an attribute's is not.
        let spelled = !holds
            && matches!(
                node.role,
                AccessRole::Label | AccessRole::Heading | AccessRole::Alert | AccessRole::ListItem
            );
        let same_kind = |held: &Held| held.node.role == node.role && held.spelled == spelled;
        if !self.held.get(&node.id).is_some_and(same_kind) {
            let Some(element) = self.make(node) else {
                return;
            };
            if let Some(old) = self.held.remove(&node.id) {
                // What it holds is put into the new one as the tree is walked.
                old.element.remove();
            }
            self.describe(&element, node, None, spelled);
            set_bounds(&element, node.bounds, origin);
            self.held.insert(
                node.id,
                Held {
                    element,
                    node: AccessNode::clone(node),
                    spelled,
                    origin,
                    seen: true,
                },
            );
            return;
        }
        let Some(mut held) = self.held.remove(&node.id) else {
            return;
        };
        if held.node != *node {
            self.describe(&held.element, node, Some(&held.node), spelled);
        }
        #[allow(clippy::float_cmp, reason = "the same place, not a close one")]
        if held.node.bounds != node.bounds || held.origin != origin {
            set_bounds(&held.element, node.bounds, origin);
            held.origin = origin;
        }
        held.node = AccessNode::clone(node);
        held.seen = true;
        self.held.insert(node.id, held);
    }

    /// The element for a node of this role.
    fn make(&self, node: &AccessNode) -> Option<HtmlElement> {
        // The one role a phone's screen reader changes the value of by a
        // gesture of its own, which it does only to the browser's own slider.
        let slider = node.role == AccessRole::Slider;
        let element: HtmlElement = self
            .document
            .create_element(if slider { "input" } else { "div" })
            .ok()?
            .dyn_into()
            .ok()?;
        if slider {
            let _ = element.set_attribute("type", "range");
        } else if let Some(role) = role(node.role) {
            let _ = element.set_attribute("role", role);
        }
        let _ = element.set_attribute(ID, &node.id.0.to_string());
        element.set_id(&format!("{}{}", self.prefix, node.id.0));
        let style = element.style();
        let _ = style.set_property("position", "absolute");
        let _ = style.set_property("margin", "0");
        element.set_tab_index(-1);
        Some(element)
    }

    /// Writes what differs between `node` and what `was` said.
    fn describe(
        &self,
        element: &HtmlElement,
        node: &AccessNode,
        was: Option<&AccessNode>,
        spelled: bool,
    ) {
        let new = |changed: fn(&AccessNode, &AccessNode) -> bool| {
            was.is_none_or(|was| changed(was, node))
        };
        let set = |name: &str, value: Option<&str>| {
            let _ = match value {
                Some(value) => element.set_attribute(name, value),
                None => element.remove_attribute(name),
            };
        };
        if new(|a, b| a.name != b.name || a.value != b.value || a.text != b.text) {
            let name = named(node);
            if spelled {
                element.set_text_content(name.as_deref());
            } else {
                set("aria-label", name.as_deref());
            }
            number(element, node, &set);
        }
        if new(|a, b| a.description != b.description) {
            set("aria-description", node.description.as_deref());
        }
        if new(|a, b| a.described_by != b.described_by) {
            let target = node
                .described_by
                .map(|id| format!("{}{}", self.prefix, id.0));
            set("aria-describedby", target.as_deref());
        }
        if new(|a, b| a.live != b.live) {
            set("aria-live", node.live.name());
        }
        if node.live != AccessLive::Off && was.is_none() {
            set("aria-atomic", Some("true"));
        }
        if new(|a, b| a.position != b.position) {
            position(node, &set);
        }
        if new(|a, b| a.flags != b.flags || a.value != b.value) {
            state(node, &set);
        }
    }

    /// What a screen reader asked of the node an event of `kind` was on.
    pub(crate) fn asked(&self, target: &Element, kind: &str) -> Option<AccessRequest> {
        let id = node_of(target)?;
        let node = &self.held.get(&id)?.node;
        let action = match kind {
            "click" if node.actions.contains(AccessActions::PRESS) => AccessAction::Press,
            "input" => {
                let range: &HtmlInputElement = target.dyn_ref()?;
                AccessAction::SetNumber(range.value_as_number())
            }
            "focusin" if node.actions.contains(AccessActions::FOCUS) => AccessAction::Focus,
            _ => return None,
        };
        Some(AccessRequest { target: id, action })
    }
}

impl Drop for Mirror {
    fn drop(&mut self) {
        self.root.remove();
    }
}

/// The node an event on `target` happened on.
fn node_of(target: &Element) -> Option<AccessId> {
    let element = target.closest(&format!("[{ID}]")).ok()??;
    element.get_attribute(ID)?.parse().ok().map(AccessId)
}

/// The first element in `parent`: its text, if it has any, stays before them.
fn first_element(parent: &HtmlElement) -> Option<Node> {
    parent.first_element_child().map(Node::from)
}

/// The name of `node`, and for an edited field what is written in it, which
/// has no attribute of its own.
fn named(node: &AccessNode) -> Option<String> {
    let name = node.name.as_deref();
    let written = match &node.value {
        Some(AccessValue::Text(text)) if !text.is_empty() => text.as_str(),
        _ => return name.map(String::from),
    };
    Some(match name {
        Some(name) => format!("{name}: {written}"),
        None => String::from(written),
    })
}

/// The value of a slider, a spin button or a progress bar.
fn number(element: &HtmlElement, node: &AccessNode, set: &impl Fn(&str, Option<&str>)) {
    let Some(AccessValue::Number {
        value,
        min,
        max,
        step,
    }) = &node.value
    else {
        return;
    };
    if let Some(range) = element.dyn_ref::<HtmlInputElement>() {
        range.set_min(&min.to_string());
        range.set_max(&max.to_string());
        range.set_step(&step.map_or_else(|| String::from("any"), |step| step.to_string()));
        range.set_value_as_number(*value);
        return;
    }
    set("aria-valuemin", Some(&min.to_string()));
    set("aria-valuemax", Some(&max.to_string()));
    set("aria-valuenow", Some(&value.to_string()));
}

/// Positional and hierarchical metadata as 1-based ARIA attributes.
fn position(node: &AccessNode, set: &impl Fn(&str, Option<&str>)) {
    let p = node.position;
    for (name, value) in [
        ("aria-setsize", p.set_size),
        ("aria-posinset", p.pos_in_set),
        ("aria-level", p.level),
        ("aria-rowcount", p.row_count),
        ("aria-colcount", p.col_count),
        ("aria-rowindex", p.row_index),
        ("aria-colindex", p.col_index),
    ] {
        let text = value.map(|n| n.to_string());
        set(name, text.as_deref());
    }
}

/// What a control is in: on, chosen, open, not to be used.
fn state(node: &AccessNode, set: &impl Fn(&str, Option<&str>)) {
    const fn word(on: bool) -> &'static str {
        if on { "true" } else { "false" }
    }
    let has = |flag| node.flags.contains(flag);
    let on = has(AccessFlags::CHECKED) || node.value == Some(AccessValue::Toggled(true));
    let toggled = if has(AccessFlags::MIXED) {
        "mixed"
    } else {
        word(on)
    };
    match node.role {
        AccessRole::Switch | AccessRole::CheckBox | AccessRole::RadioButton => {
            set("aria-checked", Some(toggled));
        }
        AccessRole::ToggleButton => set("aria-pressed", Some(toggled)),
        AccessRole::Tab => set("aria-selected", Some(word(has(AccessFlags::SELECTED)))),
        _ => set(
            "aria-selected",
            has(AccessFlags::SELECTED).then_some("true"),
        ),
    }
    let open = has(AccessFlags::EXPANDED);
    set(
        "aria-expanded",
        (open || has(AccessFlags::COLLAPSED)).then_some(word(open)),
    );
    for (flag, name) in [
        (AccessFlags::DISABLED, "aria-disabled"),
        (AccessFlags::MODAL, "aria-modal"),
        (AccessFlags::MULTILINE, "aria-multiline"),
    ] {
        set(name, has(flag).then_some("true"));
    }
}

/// The ARIA role, or `None` for plain text, which needs none.
const fn role(role: AccessRole) -> Option<&'static str> {
    Some(match role {
        AccessRole::Label => return None,
        AccessRole::Button | AccessRole::ToggleButton => "button",
        AccessRole::TextInput => "textbox",
        AccessRole::Switch => "switch",
        AccessRole::CheckBox => "checkbox",
        AccessRole::RadioButton => "radio",
        AccessRole::Slider => "slider",
        AccessRole::Image => "img",
        AccessRole::ScrollView | AccessRole::Group => "group",
        AccessRole::TabList => "tablist",
        AccessRole::Tab => "tab",
        AccessRole::Dialog => "dialog",
        AccessRole::RadioGroup => "radiogroup",
        AccessRole::MenuItem => "menuitem",
        AccessRole::Menu => "menu",
        AccessRole::MenuBar => "menubar",
        AccessRole::Link => "link",
        AccessRole::ProgressBar => "progressbar",
        AccessRole::List => "list",
        AccessRole::ListItem => "listitem",
        AccessRole::Alert => "alert",
        AccessRole::Navigation => "navigation",
        AccessRole::Toolbar => "toolbar",
        AccessRole::Heading => "heading",
        AccessRole::SpinButton => "spinbutton",
        AccessRole::Grid => "grid",
        AccessRole::Row => "row",
        AccessRole::GridCell => "gridcell",
        AccessRole::Table => "table",
        AccessRole::ColumnHeader => "columnheader",
        AccessRole::RowHeader => "rowheader",
        AccessRole::Cell => "cell",
        AccessRole::Tree => "tree",
        AccessRole::TreeItem => "treeitem",
    })
}

/// Puts `element` where `bounds` is, in what is at `origin`.
fn set_bounds(element: &HtmlElement, bounds: Rect, origin: (f32, f32)) {
    place(
        element,
        (bounds.x - origin.0, bounds.y - origin.1),
        (bounds.width, bounds.height),
    );
}

fn place<T: std::fmt::Display>(element: &HtmlElement, at: (T, T), size: (T, T)) {
    let style = element.style();
    for (name, value) in [
        ("left", at.0),
        ("top", at.1),
        ("width", size.0),
        ("height", size.1),
    ] {
        let _ = style.set_property(name, &format!("{value}px"));
    }
}
