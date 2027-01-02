//! The accessibility tree on the way to a screen reader (RFC-0042 §5).
//!
//! `byard-core` describes the window in its own types; this is the one place
//! they meet AccessKit. Everything here is a pure function of a tree and a
//! window (mapping, diffing, translating a request back), so it is tested
//! without a window, an event loop or an assistive technology. The one piece
//! that is not, [`Bridge`], is the thin shell that owns the AccessKit adapter
//! and moves these values between it and the host.

use std::collections::HashMap;

use accesskit::{
    Action, ActionData, ActionRequest, Affine, Live, Node, NodeId, Rect, Role, TextDirection,
    TextPosition, TextSelection, Toggled, TreeId, TreeInfo, TreeUpdate,
};
use byard_core::access::{
    AccessAction, AccessActions, AccessFlags, AccessId, AccessLive, AccessNode, AccessPosition,
    AccessRequest, AccessRole, AccessSelection, AccessText, AccessTextPoint, AccessTree,
    AccessValue,
};
use byard_core::{PerSurface, PlatformHost, SurfaceId};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::window::Window;

use crate::UserEvent;

/// The window's own node: everything the tree hangs from.
const ROOT: NodeId = NodeId(0);

/// Whether a window must be created hidden for this to work: AccessKit wants
/// its adapter in place before the window is first shown.
pub(crate) const NEEDS_HIDDEN_START: bool = true;

/// The node id of an element: its index plus one, since the window takes `0`.
fn node_id(id: AccessId) -> NodeId {
    NodeId(u64::from(id.0) + 1)
}

/// The element a node id names, or `None` for the window itself and for ids
/// no element can have.
fn access_id(id: NodeId) -> Option<AccessId> {
    id.0.checked_sub(1)
        .and_then(|n| u32::try_from(n).ok())
        .map(AccessId)
}

/// Marks the id of a run of text, which is a node here and no element.
const RUN: u64 = 1 << 63;

/// How many bits of a run's id number it within its field.
const RUN_BITS: u32 = 24;

/// The node id of run `index` of the text of `field`.
fn run_id(field: AccessId, index: usize) -> NodeId {
    let index = index as u64 & ((1 << RUN_BITS) - 1);
    NodeId(RUN | (u64::from(field.0) << RUN_BITS) | index)
}

/// The place in the text of `field` a reader's position names.
fn text_point(field: AccessId, position: &TextPosition) -> Option<AccessTextPoint> {
    let run = usize::try_from(position.node.0 & ((1 << RUN_BITS) - 1)).ok()?;
    (position.node == run_id(field, run)).then_some(AccessTextPoint {
        run,
        character: position.character_index,
    })
}

/// The nodes a field's text is to AccessKit: one for each run, where the field
/// is.
fn runs(field: AccessId, text: &AccessText, bounds: Rect) -> Vec<(NodeId, Node)> {
    text.runs
        .iter()
        .enumerate()
        .map(|(index, run)| {
            let mut out = Node::new(Role::TextRun);
            out.set_bounds(bounds);
            out.set_value(run.text.as_str());
            out.set_character_lengths(run.characters.clone());
            out.set_word_starts(run.words.clone());
            out.set_text_direction(TextDirection::LeftToRight);
            if index > 0 && text.runs[index - 1].continues {
                out.set_previous_on_line(run_id(field, index - 1));
            }
            if run.continues {
                out.set_next_on_line(run_id(field, index + 1));
            }
            (run_id(field, index), out)
        })
        .collect()
}

/// What the window itself says: its title and size (RFC-0042 §5).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WindowInfo {
    /// The title, which is the root node's name.
    pub title: String,
    /// The size in logical pixels.
    pub size: (f32, f32),
    /// Physical pixels per logical pixel.
    pub scale: f64,
}

fn role(role: AccessRole) -> Role {
    match role {
        // RFC-0052. AccessKit has no toggle-button role: it is a button with
        // a `toggled` state, set below.
        AccessRole::Button | AccessRole::ToggleButton => Role::Button,
        AccessRole::TextInput => Role::TextInput,
        AccessRole::Switch => Role::Switch,
        AccessRole::CheckBox => Role::CheckBox,
        AccessRole::RadioButton => Role::RadioButton,
        AccessRole::Slider => Role::Slider,
        AccessRole::Label => Role::Label,
        AccessRole::Image => Role::Image,
        AccessRole::ScrollView => Role::ScrollView,
        AccessRole::TabList => Role::TabList,
        AccessRole::Tab => Role::Tab,
        AccessRole::Dialog => Role::Dialog,
        AccessRole::Group => Role::Group,
        AccessRole::RadioGroup => Role::RadioGroup,
        AccessRole::MenuItem => Role::MenuItem,
        AccessRole::MenuBar => Role::MenuBar,
        AccessRole::Menu => Role::Menu,
        AccessRole::Link => Role::Link,
        AccessRole::ProgressBar => Role::ProgressIndicator,
        AccessRole::List => Role::List,
        AccessRole::ListItem => Role::ListItem,
        AccessRole::Alert => Role::Alert,
        AccessRole::Navigation => Role::Navigation,
        AccessRole::Toolbar => Role::Toolbar,
        AccessRole::Heading => Role::Heading,
        AccessRole::SpinButton => Role::SpinButton,
        AccessRole::Grid => Role::Grid,
        AccessRole::Row => Role::Row,
        AccessRole::GridCell => Role::GridCell,
        AccessRole::Table => Role::Table,
        AccessRole::ColumnHeader => Role::ColumnHeader,
        AccessRole::RowHeader => Role::RowHeader,
        AccessRole::Cell => Role::Cell,
        AccessRole::Tree => Role::Tree,
        AccessRole::TreeItem => Role::TreeItem,
    }
}

fn rect(b: byard_core::frame::Rect) -> Rect {
    Rect {
        x0: f64::from(b.x),
        y0: f64::from(b.y),
        x1: f64::from(b.x + b.width),
        y1: f64::from(b.y + b.height),
    }
}

/// Says where the caret and the selection are in the runs of a field.
fn select_text(out: &mut Node, n: &AccessNode) {
    let Some(selection) = n.text.as_ref().and_then(|t| t.selection) else {
        return;
    };
    let position = |p: AccessTextPoint| TextPosition {
        node: run_id(n.id, p.run),
        character_index: p.character,
    };
    out.set_text_selection(TextSelection {
        anchor: position(selection.anchor),
        focus: position(selection.focus),
    });
}

/// Applies 1-based positional metadata onto AccessKit's 0-based indices.
fn set_position(out: &mut Node, p: AccessPosition) {
    if let Some(size) = p.set_size {
        out.set_size_of_set(size);
    }
    if let Some(pos) = p.pos_in_set.and_then(|v| v.checked_sub(1)) {
        out.set_position_in_set(pos);
    }
    if let Some(level) = p.level.and_then(|v| v.checked_sub(1)) {
        out.set_level(level);
    }
    if let Some(rows) = p.row_count {
        out.set_row_count(rows);
    }
    if let Some(cols) = p.col_count {
        out.set_column_count(cols);
    }
    if let Some(row) = p.row_index.and_then(|v| v.checked_sub(1)) {
        out.set_row_index(row);
    }
    if let Some(col) = p.col_index.and_then(|v| v.checked_sub(1)) {
        out.set_column_index(col);
    }
}

/// One element as an AccessKit node, with its children as the tree gave them.
fn node(n: &AccessNode, children: Vec<NodeId>) -> Node {
    // AccessKit has a role of its own for a field of several lines (RFC-0064)
    // and for one that holds a password.
    let field = n.role == AccessRole::TextInput;
    let mut out = Node::new(if field && n.flags.contains(AccessFlags::SECRET) {
        Role::PasswordInput
    } else if field && n.flags.contains(AccessFlags::MULTILINE) {
        Role::MultilineTextInput
    } else {
        role(n.role)
    });
    out.set_bounds(rect(n.bounds));
    if let Some(name) = &n.name {
        // A label's text is its value to AccessKit; everything else is named.
        if n.role == AccessRole::Label {
            out.set_value(name.as_str());
        } else {
            out.set_label(name.as_str());
        }
    }
    if let Some(description) = &n.description {
        out.set_description(description.as_str());
    }
    match &n.value {
        Some(AccessValue::Text(text)) => out.set_value(text.as_str()),
        Some(AccessValue::Number {
            value,
            min,
            max,
            step,
        }) => {
            out.set_numeric_value(*value);
            out.set_min_numeric_value(*min);
            out.set_max_numeric_value(*max);
            if let Some(step) = step {
                out.set_numeric_value_step(*step);
            }
        }
        Some(AccessValue::Toggled(on)) => out.set_toggled(Toggled::from(*on)),
        Some(AccessValue::Scroll { x, y, max_x, max_y }) => {
            out.set_scroll_x(f64::from(*x));
            out.set_scroll_x_min(0.0);
            out.set_scroll_x_max(f64::from(*max_x));
            out.set_scroll_y(f64::from(*y));
            out.set_scroll_y_min(0.0);
            out.set_scroll_y_max(f64::from(*max_y));
        }
        None => {}
    }
    let flags = n.flags;
    if flags.contains(AccessFlags::DISABLED) {
        out.set_disabled();
    }
    if flags.contains(AccessFlags::MIXED) {
        out.set_toggled(Toggled::Mixed);
    } else if flags.contains(AccessFlags::CHECKED) {
        out.set_toggled(Toggled::True);
    } else if matches!(
        n.role,
        AccessRole::CheckBox | AccessRole::RadioButton | AccessRole::ToggleButton
    ) {
        out.set_toggled(Toggled::False);
    }
    if flags.contains(AccessFlags::SELECTED) {
        out.set_selected(true);
    }
    if flags.contains(AccessFlags::EXPANDED) {
        out.set_expanded(true);
    } else if flags.contains(AccessFlags::COLLAPSED) {
        out.set_expanded(false);
    }
    if flags.contains(AccessFlags::MODAL) {
        out.set_modal();
    }
    for (ours, theirs) in [
        (AccessActions::PRESS, Action::Click),
        (AccessActions::FOCUS, Action::Focus),
        (AccessActions::SET_VALUE, Action::SetValue),
        (AccessActions::INCREMENT, Action::Increment),
        (AccessActions::DECREMENT, Action::Decrement),
        (AccessActions::SCROLL_INTO_VIEW, Action::ScrollIntoView),
        (AccessActions::SET_SELECTION, Action::SetTextSelection),
    ] {
        if n.actions.contains(ours) {
            out.add_action(theirs);
        }
    }
    // RFC-0066: a live region says what changes in it, and a node can name the
    // one that describes it.
    match n.live {
        AccessLive::Off => {}
        AccessLive::Polite => out.set_live(Live::Polite),
        AccessLive::Assertive => out.set_live(Live::Assertive),
    }
    if let Some(target) = n.described_by {
        out.set_described_by(vec![node_id(target)]);
    }
    set_position(&mut out, n.position);
    select_text(&mut out, n);
    if !children.is_empty() {
        out.set_children(children);
    }
    out
}

/// The window node, parent of everything at the top of the tree.
fn root(window: &WindowInfo, children: Vec<NodeId>) -> Node {
    let mut out = Node::new(Role::Window);
    out.set_bounds(Rect {
        x0: 0.0,
        y0: 0.0,
        x1: f64::from(window.size.0),
        y1: f64::from(window.size.1),
    });
    // Bounds are logical pixels, the platform's are physical.
    out.set_transform(Affine::scale(window.scale));
    out.set_label(window.title.as_str());
    out.set_children(children);
    out
}

/// What has been sent to the assistive technology, so the next tree can be
/// sent as the difference (RFC-0042 §5: "an unchanged tree sends nothing").
#[derive(Default)]
pub(crate) struct TreeSender {
    /// The nodes of the last update, as AccessKit holds them. `None` until a
    /// first, full tree has gone out.
    sent: Option<HashMap<NodeId, Node>>,
    /// The tree and window of the last update, for the cheap "same again"
    /// answer.
    last: Option<(u64, WindowInfo)>,
    /// The focus of the last update.
    focus: Option<NodeId>,
}

impl TreeSender {
    /// Forgets everything sent, so the next update is a whole tree: what a
    /// newly connected assistive technology needs.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// The update that takes the assistive technology from the last tree
    /// sent to `tree`, or `None` when they say the same thing.
    ///
    /// The first update after a [`reset`](Self::reset) carries the whole tree
    /// and the window's [`TreeInfo`]; later ones only the nodes that are new or
    /// changed (a node whose children changed with them, so a parent is
    /// always sent with the child it gained or lost).
    pub(crate) fn update(&mut self, tree: &AccessTree, window: &WindowInfo) -> Option<TreeUpdate> {
        let hash = tree.content_hash();
        if self
            .last
            .as_ref()
            .is_some_and(|(h, w)| *h == hash && w == window)
        {
            return None;
        }

        // Children, in the order the tree lists them.
        let mut children: HashMap<Option<AccessId>, Vec<NodeId>> = HashMap::new();
        for n in &tree.nodes {
            children.entry(n.parent).or_default().push(node_id(n.id));
        }
        let top = children.remove(&None).unwrap_or_default();

        let mut nodes = vec![(ROOT, root(window, top))];
        for n in &tree.nodes {
            let mut under = children.remove(&Some(n.id)).unwrap_or_default();
            let text = n
                .text
                .as_ref()
                .map_or_else(Vec::new, |t| runs(n.id, t, rect(n.bounds)));
            under.extend(text.iter().map(|(id, _)| *id));
            nodes.push((node_id(n.id), node(n, under)));
            nodes.extend(text);
        }

        let first = self.sent.is_none();
        let previous = self.sent.take().unwrap_or_default();
        let now: HashMap<NodeId, Node> = nodes.iter().cloned().collect();
        if !first {
            nodes.retain(|(id, n)| previous.get(id) != Some(n));
        }
        let focus = tree.focus.map_or(ROOT, node_id);
        let unchanged = !first && nodes.is_empty() && self.focus == Some(focus);
        self.sent = Some(now);
        self.last = Some((hash, window.clone()));
        self.focus = Some(focus);
        if unchanged {
            return None;
        }
        Some(TreeUpdate {
            nodes,
            tree: first.then(|| TreeInfo::new(ROOT)),
            tree_id: TreeId::ROOT,
            focus,
        })
    }
}

/// What an assistive technology asked, as an engine request (RFC-0042 §5), or
/// `None` for an action Byard has no use for or a node that is not an element.
pub(crate) fn request(r: &ActionRequest) -> Option<AccessRequest> {
    if r.target_tree != TreeId::ROOT {
        return None;
    }
    let target = access_id(r.target_node)?;
    let action = match (r.action, r.data.as_ref()) {
        (Action::Click, _) => AccessAction::Press,
        (Action::Focus, _) => AccessAction::Focus,
        (Action::Increment, _) => AccessAction::Increment,
        (Action::Decrement, _) => AccessAction::Decrement,
        (Action::ScrollIntoView, _) => AccessAction::ScrollIntoView,
        (Action::SetValue, Some(ActionData::Value(text))) => {
            AccessAction::SetText(text.to_string())
        }
        (Action::SetValue, Some(ActionData::NumericValue(v))) => AccessAction::SetNumber(*v),
        (Action::SetTextSelection, Some(ActionData::SetTextSelection(s))) => {
            AccessAction::SetSelection(AccessSelection {
                anchor: text_point(target, &s.anchor)?,
                focus: text_point(target, &s.focus)?,
            })
        }
        _ => return None,
    };
    Some(AccessRequest { target, action })
}

/// The AccessKit adapter of one window, and what it has been told.
pub(crate) struct Bridge {
    /// The surface whose tree this adapter carries (RFC-0068 §5).
    surface: SurfaceId,
    adapter: accesskit_winit::Adapter,
    sender: TreeSender,
    /// Whether an assistive technology is connected.
    active: bool,
}

impl Bridge {
    /// Creates the adapter. The window must not have been shown yet.
    pub(crate) fn new(
        event_loop: &ActiveEventLoop,
        window: &Window,
        proxy: EventLoopProxy<UserEvent>,
        surface: SurfaceId,
    ) -> Self {
        Self {
            surface,
            adapter: accesskit_winit::Adapter::with_event_loop_proxy(event_loop, window, proxy),
            sender: TreeSender::default(),
            active: false,
        }
    }

    /// Lets the adapter see a window event before the host does, as AccessKit
    /// requires.
    pub(crate) fn process_event(&mut self, window: &Window, event: &winit::event::WindowEvent) {
        self.adapter.process_event(window, event);
    }

    /// Whether an assistive technology is connected to this adapter.
    pub(crate) const fn is_active(&self) -> bool {
        self.active
    }

    /// Handles what the adapter reported: a screen reader connecting or
    /// leaving, or asking a node to act.
    ///
    /// `others_active` says whether another surface's adapter is still
    /// connected: the program is only told the reader left when the last one
    /// has.
    pub(crate) fn handle<H: PlatformHost>(
        &mut self,
        host: &mut H,
        event: accesskit_winit::WindowEvent,
        others_active: bool,
    ) {
        match event {
            accesskit_winit::WindowEvent::InitialTreeRequested => {
                self.sender.reset();
                self.active = true;
                host.on_access_active(true);
            }
            accesskit_winit::WindowEvent::ActionRequested(r) => {
                if let Some(request) = request(&r) {
                    host.on_access_request(self.surface, request);
                }
            }
            accesskit_winit::WindowEvent::AccessibilityDeactivated => {
                self.active = false;
                self.sender.reset();
                if !others_active {
                    host.on_access_active(false);
                }
            }
        }
    }

    /// Sends the host's latest tree if it differs from the last one sent.
    /// Costs nothing while no assistive technology is connected.
    pub(crate) fn sync<H: PlatformHost>(&mut self, host: &H, window: &Window) {
        if !self.active {
            return;
        }
        let Some(frame) = host.access_frame(self.surface) else {
            return;
        };
        let Some(tree) = frame.access() else {
            return;
        };
        let scale = window.scale_factor();
        let size = window.inner_size().to_logical::<f32>(scale);
        let info = WindowInfo {
            title: window.title(),
            size: (size.width, size.height),
            scale,
        };
        if let Some(update) = self.sender.update(tree, &info) {
            self.adapter.update_if_active(|| update);
        }
    }
}

/// One adapter per surface, keyed by the surface it carries the tree of.
pub(crate) type Bridges = PerSurface<Bridge>;

/// Hands what the adapter of `surface` reported to its bridge, telling it
/// whether any other surface's adapter is still connected.
pub(crate) fn handle_event<H: PlatformHost>(
    bridges: &mut Bridges,
    surface: SurfaceId,
    host: &mut H,
    event: accesskit_winit::WindowEvent,
) {
    let others_active = bridges.iter().any(|(id, b)| id != surface && b.is_active());
    if let Some(bridge) = bridges.get_mut(surface) {
        bridge.handle(host, event, others_active);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_core::access::{AccessActions, AccessTextRun};
    use byard_core::frame::Rect as FrameRect;

    fn window() -> WindowInfo {
        WindowInfo {
            title: "Demo".into(),
            size: (400.0, 300.0),
            scale: 2.0,
        }
    }

    fn element(id: u32, parent: Option<u32>, role: AccessRole, name: &str) -> AccessNode {
        AccessNode {
            id: AccessId(id),
            parent: parent.map(AccessId),
            role,
            name: Some(name.into()),
            description: None,
            value: None,
            text: None,
            bounds: FrameRect::new(10.0, 20.0, 30.0, 40.0),
            flags: AccessFlags::empty(),
            actions: AccessActions::empty(),
            live: AccessLive::Off,
            described_by: None,
            position: AccessPosition::default(),
            foreign: None,
        }
    }

    fn tree(nodes: Vec<AccessNode>) -> AccessTree {
        AccessTree { nodes, focus: None }
    }

    fn find(update: &TreeUpdate, id: u32) -> &Node {
        &update
            .nodes
            .iter()
            .find(|(n, _)| *n == node_id(AccessId(id)))
            .unwrap_or_else(|| panic!("node {id} was not sent"))
            .1
    }

    #[test]
    fn element_ids_leave_room_for_the_window_and_round_trip() {
        assert_eq!(node_id(AccessId(0)), NodeId(1));
        assert_eq!(access_id(NodeId(1)), Some(AccessId(0)));
        assert_eq!(access_id(ROOT), None, "the window is not an element");
        assert_eq!(access_id(NodeId(u64::MAX)), None);
    }

    #[test]
    fn every_role_maps_to_an_accesskit_role() {
        use AccessRole as R;
        let pairs = [
            (R::Button, Role::Button),
            (R::TextInput, Role::TextInput),
            (R::Switch, Role::Switch),
            (R::CheckBox, Role::CheckBox),
            (R::RadioButton, Role::RadioButton),
            (R::Slider, Role::Slider),
            (R::Label, Role::Label),
            (R::Image, Role::Image),
            (R::ScrollView, Role::ScrollView),
            (R::TabList, Role::TabList),
            (R::Tab, Role::Tab),
            (R::Dialog, Role::Dialog),
            (R::Group, Role::Group),
            (R::ToggleButton, Role::Button),
            (R::RadioGroup, Role::RadioGroup),
            (R::MenuItem, Role::MenuItem),
            (R::MenuBar, Role::MenuBar),
            (R::Menu, Role::Menu),
            (R::Link, Role::Link),
            (R::ProgressBar, Role::ProgressIndicator),
            (R::List, Role::List),
            (R::ListItem, Role::ListItem),
            (R::Alert, Role::Alert),
            (R::Navigation, Role::Navigation),
            (R::Toolbar, Role::Toolbar),
            (R::Heading, Role::Heading),
            (R::SpinButton, Role::SpinButton),
            (R::Grid, Role::Grid),
            (R::Row, Role::Row),
            (R::GridCell, Role::GridCell),
            (R::Table, Role::Table),
            (R::ColumnHeader, Role::ColumnHeader),
            (R::RowHeader, Role::RowHeader),
            (R::Cell, Role::Cell),
            (R::Tree, Role::Tree),
            (R::TreeItem, Role::TreeItem),
        ];
        for (ours, theirs) in pairs {
            assert_eq!(role(ours), theirs);
        }
    }

    #[test]
    fn table_and_tree_position_metadata_maps_to_zero_based_accesskit() {
        let mut table = element(1, None, AccessRole::Table, "Inventory");
        table.position.row_count = Some(1000);
        table.position.col_count = Some(3);
        let mut col_hdr = element(2, Some(1), AccessRole::ColumnHeader, "SKU");
        col_hdr.position.col_index = Some(1);
        let mut row = element(3, Some(1), AccessRole::Row, "Row 50");
        row.position.row_index = Some(50);
        let mut row_hdr = element(4, Some(3), AccessRole::RowHeader, "A-50");
        row_hdr.position.col_index = Some(1);
        let mut cell = element(5, Some(3), AccessRole::Cell, "12");
        cell.position.col_index = Some(2);
        let mut tree_node = element(6, None, AccessRole::Tree, "Files");
        tree_node.position.set_size = Some(12);
        let mut item = element(7, Some(6), AccessRole::TreeItem, "src");
        item.position.level = Some(2);
        item.position.set_size = Some(4);
        item.position.pos_in_set = Some(3);
        item.flags.insert(AccessFlags::EXPANDED);
        item.flags.insert(AccessFlags::SELECTED);

        let mut sender = TreeSender::default();
        let initial = tree(vec![table, col_hdr, row, row_hdr, cell, tree_node, item]);
        let Some(update) = sender.update(&initial, &window()) else {
            panic!("a first tree is always sent");
        };
        let sent_table = find(&update, 1);
        assert_eq!(sent_table.role(), Role::Table);
        assert_eq!(sent_table.row_count(), Some(1000));
        assert_eq!(sent_table.column_count(), Some(3));
        assert_eq!(find(&update, 2).column_index(), Some(0));
        assert_eq!(find(&update, 3).row_index(), Some(49));
        assert_eq!(find(&update, 4).column_index(), Some(0));
        assert_eq!(find(&update, 5).column_index(), Some(1));
        assert_eq!(find(&update, 6).size_of_set(), Some(12));
        let sent_item = find(&update, 7);
        assert_eq!(sent_item.role(), Role::TreeItem);
        assert_eq!(sent_item.level(), Some(1));
        assert_eq!(sent_item.size_of_set(), Some(4));
        assert_eq!(sent_item.position_in_set(), Some(2));
        assert_eq!(sent_item.is_expanded(), Some(true));
        assert_eq!(sent_item.is_selected(), Some(true));

        let mut moved = initial;
        moved.nodes[2].position.row_index = Some(51);
        let Some(diff) = sender.update(&moved, &window()) else {
            panic!("changing row_index emits an update");
        };
        assert_eq!(diff.nodes.len(), 1);
        assert_eq!(find(&diff, 3).row_index(), Some(50));
    }

    #[test]
    fn a_live_region_and_a_description_reach_accesskit() {
        let mut said = element(1, None, AccessRole::Label, "Saved");
        said.live = AccessLive::Assertive;
        let mut field = element(2, None, AccessRole::Group, "Field");
        field.described_by = Some(AccessId(1));
        let update = TreeSender::default()
            .update(&tree(vec![said, field]), &window())
            .expect("a first tree is always sent");
        assert_eq!(find(&update, 1).live(), Some(Live::Assertive));
        assert_eq!(find(&update, 2).described_by(), &[node_id(AccessId(1))]);
    }

    #[test]
    fn a_first_update_is_the_whole_tree_under_the_window() {
        let mut button = element(0, None, AccessRole::Button, "Save");
        button.actions.insert(AccessActions::PRESS);
        button.flags.insert(AccessFlags::DISABLED);
        let label = element(1, Some(0), AccessRole::Label, "inside");
        let mut sender = TreeSender::default();
        let update = sender
            .update(&tree(vec![button, label]), &window())
            .expect("a first tree is always sent");

        assert_eq!(update.tree, Some(TreeInfo::new(ROOT)));
        assert_eq!(update.focus, ROOT, "no element is focused");
        assert_eq!(update.nodes.len(), 3);
        let window_node = &update.nodes.iter().find(|(n, _)| *n == ROOT).unwrap().1;
        assert_eq!(window_node.role(), Role::Window);
        assert_eq!(window_node.label(), Some("Demo"));
        assert_eq!(window_node.children(), [node_id(AccessId(0))]);
        assert_eq!(window_node.transform(), Some(&Affine::scale(2.0)));

        let button = find(&update, 0);
        assert_eq!(button.role(), Role::Button);
        assert_eq!(button.label(), Some("Save"));
        assert!(button.supports_action(Action::Click));
        assert!(!button.supports_action(Action::Focus));
        assert!(button.is_disabled());
        assert_eq!(button.children(), [node_id(AccessId(1))]);
        assert_eq!(
            button.bounds(),
            Some(Rect {
                x0: 10.0,
                y0: 20.0,
                x1: 40.0,
                y1: 60.0
            })
        );
        // A label's text is its value, not its name.
        assert_eq!(find(&update, 1).value(), Some("inside"));
    }

    #[test]
    fn values_and_state_reach_accesskit() {
        let mut slider = element(0, None, AccessRole::Slider, "Volume");
        slider.value = Some(AccessValue::Number {
            value: 0.5,
            min: 0.0,
            max: 1.0,
            step: Some(0.25),
        });
        slider.actions.insert(AccessActions::INCREMENT);
        slider.actions.insert(AccessActions::DECREMENT);
        slider.actions.insert(AccessActions::SET_VALUE);
        let mut field = element(1, None, AccessRole::TextInput, "Search");
        field.value = Some(AccessValue::Text("shoes".into()));
        field.description = Some("Type to filter".into());
        let mut switch = element(2, None, AccessRole::Switch, "Wi-Fi");
        switch.value = Some(AccessValue::Toggled(true));
        let mut mixed = element(3, None, AccessRole::CheckBox, "All");
        mixed.flags.insert(AccessFlags::MIXED);
        let mut checked = element(4, None, AccessRole::CheckBox, "One");
        checked.flags.insert(AccessFlags::CHECKED);
        let unchecked = element(5, None, AccessRole::RadioButton, "Two");
        let mut tab = element(6, None, AccessRole::Tab, "home");
        tab.flags.insert(AccessFlags::SELECTED);
        let mut dialog = element(7, None, AccessRole::Dialog, "Confirm");
        dialog.flags.insert(AccessFlags::MODAL);
        let mut scroll = element(8, None, AccessRole::ScrollView, "");
        scroll.name = None;
        scroll.value = Some(AccessValue::Scroll {
            x: 0.0,
            y: 30.0,
            max_x: 0.0,
            max_y: 300.0,
        });

        let mut toggle = element(9, None, AccessRole::ToggleButton, "Bold");
        toggle.flags.insert(AccessFlags::CHECKED);
        let mut collapsed = element(10, None, AccessRole::MenuItem, "More");
        collapsed.flags.insert(AccessFlags::COLLAPSED);
        let mut expanded = element(11, None, AccessRole::MenuItem, "Less");
        expanded.flags.insert(AccessFlags::EXPANDED);

        let update = TreeSender::default()
            .update(
                &tree(vec![
                    slider, field, switch, mixed, checked, unchecked, tab, dialog, scroll, toggle,
                    collapsed, expanded,
                ]),
                &window(),
            )
            .unwrap();

        let slider = find(&update, 0);
        assert_eq!(slider.numeric_value(), Some(0.5));
        assert_eq!(slider.min_numeric_value(), Some(0.0));
        assert_eq!(slider.max_numeric_value(), Some(1.0));
        assert_eq!(slider.numeric_value_step(), Some(0.25));
        for action in [Action::Increment, Action::Decrement, Action::SetValue] {
            assert!(slider.supports_action(action));
        }
        let field = find(&update, 1);
        assert_eq!(field.value(), Some("shoes"));
        assert_eq!(field.description(), Some("Type to filter"));
        assert_eq!(find(&update, 2).toggled(), Some(Toggled::True));
        assert_eq!(find(&update, 3).toggled(), Some(Toggled::Mixed));
        assert_eq!(find(&update, 4).toggled(), Some(Toggled::True));
        assert_eq!(find(&update, 5).toggled(), Some(Toggled::False));
        assert_eq!(find(&update, 6).is_selected(), Some(true));
        assert!(find(&update, 7).is_modal());
        // A toggle button is a button that is on (RFC-0052).
        let toggle = find(&update, 9);
        assert_eq!(toggle.role(), Role::Button);
        assert_eq!(toggle.toggled(), Some(Toggled::True));
        assert_eq!(find(&update, 10).is_expanded(), Some(false));
        assert_eq!(find(&update, 11).is_expanded(), Some(true));
        let scroll = find(&update, 8);
        assert_eq!(scroll.scroll_y(), Some(30.0));
        assert_eq!(scroll.scroll_y_max(), Some(300.0));
    }

    #[test]
    fn an_unchanged_tree_sends_nothing() {
        let t = tree(vec![element(0, None, AccessRole::Button, "Save")]);
        let mut sender = TreeSender::default();
        assert!(sender.update(&t, &window()).is_some());
        assert!(sender.update(&t, &window()).is_none());
        assert!(sender.update(&t.clone(), &window()).is_none());
    }

    #[test]
    fn a_change_sends_only_what_changed_and_the_parent_of_what_came_and_went() {
        let before = tree(vec![
            element(0, None, AccessRole::Button, "Save"),
            element(1, None, AccessRole::Label, "Stays"),
        ]);
        let mut sender = TreeSender::default();
        sender.update(&before, &window()).unwrap();

        // One node's name changes: that node alone is sent.
        let renamed = tree(vec![
            element(0, None, AccessRole::Button, "Saved"),
            element(1, None, AccessRole::Label, "Stays"),
        ]);
        let update = sender.update(&renamed, &window()).unwrap();
        assert_eq!(update.tree, None);
        assert_eq!(update.nodes.len(), 1);
        assert_eq!(find(&update, 0).label(), Some("Saved"));

        // A node arrives: it is sent with the window it now hangs from.
        let grown = tree(vec![
            element(0, None, AccessRole::Button, "Saved"),
            element(1, None, AccessRole::Label, "Stays"),
            element(2, None, AccessRole::Label, "New"),
        ]);
        let update = sender.update(&grown, &window()).unwrap();
        let ids: Vec<NodeId> = update.nodes.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, [ROOT, node_id(AccessId(2))]);

        // And one goes: the window is sent without it.
        let update = sender.update(&renamed, &window()).unwrap();
        let (id, window_node) = &update.nodes[0];
        assert_eq!(*id, ROOT);
        assert_eq!(window_node.children().len(), 2);
        assert_eq!(update.nodes.len(), 1);
    }

    #[test]
    fn a_multiline_field_is_a_multiline_text_input_to_accesskit() {
        let single = element(0, None, AccessRole::TextInput, "Notes");
        let mut multi = element(1, None, AccessRole::TextInput, "Notes");
        multi.flags.insert(AccessFlags::MULTILINE);
        assert_eq!(node(&single, Vec::new()).role(), Role::TextInput);
        assert_eq!(node(&multi, Vec::new()).role(), Role::MultilineTextInput);
    }

    #[test]
    fn a_new_focus_alone_is_an_update_with_no_nodes() {
        let mut field = element(0, None, AccessRole::TextInput, "Search");
        field.flags.insert(AccessFlags::FOCUSABLE);
        let mut t = tree(vec![field]);
        let mut sender = TreeSender::default();
        sender.update(&t, &window()).unwrap();
        t.focus = Some(AccessId(0));
        let update = sender.update(&t, &window()).unwrap();
        assert_eq!(update.nodes.len(), 0);
        assert_eq!(update.focus, node_id(AccessId(0)));
    }

    #[test]
    fn a_resized_window_resends_the_window_node_and_a_reset_resends_everything() {
        let t = tree(vec![element(0, None, AccessRole::Button, "Save")]);
        let mut sender = TreeSender::default();
        sender.update(&t, &window()).unwrap();
        let bigger = WindowInfo {
            size: (800.0, 600.0),
            ..window()
        };
        let update = sender.update(&t, &bigger).unwrap();
        assert_eq!(update.nodes.len(), 1);
        assert_eq!(update.nodes[0].0, ROOT);

        // A reader that connects afterwards knows nothing yet.
        sender.reset();
        let update = sender.update(&t, &bigger).unwrap();
        assert_eq!(update.nodes.len(), 2);
        assert!(update.tree.is_some());
    }

    #[test]
    fn requests_become_engine_requests_and_foreign_ones_are_dropped() {
        let ask = |action, data: Option<ActionData>, node: NodeId| ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node: node,
            data,
        };
        let target = node_id(AccessId(4));
        let to = |action, data| request(&ask(action, data, target));
        let expect = |action| {
            Some(AccessRequest {
                target: AccessId(4),
                action,
            })
        };
        assert_eq!(to(Action::Click, None), expect(AccessAction::Press));
        assert_eq!(to(Action::Focus, None), expect(AccessAction::Focus));
        assert_eq!(to(Action::Increment, None), expect(AccessAction::Increment));
        assert_eq!(to(Action::Decrement, None), expect(AccessAction::Decrement));
        assert_eq!(
            to(Action::ScrollIntoView, None),
            expect(AccessAction::ScrollIntoView)
        );
        assert_eq!(
            to(Action::SetValue, Some(ActionData::Value("hi".into()))),
            expect(AccessAction::SetText("hi".into()))
        );
        assert_eq!(
            to(Action::SetValue, Some(ActionData::NumericValue(0.25))),
            expect(AccessAction::SetNumber(0.25))
        );
        // No value to set, an action Byard has no use for, and the window
        // itself.
        assert_eq!(to(Action::SetValue, None), None);
        assert_eq!(to(Action::Blur, None), None);
        assert_eq!(request(&ask(Action::Click, None, ROOT)), None);
    }

    #[test]
    fn a_fields_text_is_read_and_selected_through_accesskit() {
        let run = |text: &str, continues| AccessTextRun {
            text: text.into(),
            characters: vec![1; text.len()],
            words: vec![0],
            continues,
        };
        let point = |run, character| AccessTextPoint { run, character };
        let mut field = element(3, None, AccessRole::TextInput, "Search");
        field.text = Some(AccessText {
            runs: vec![run("one ", true), run("two\n", false), run("three", false)],
            selection: Some(AccessSelection {
                anchor: point(0, 1),
                focus: point(2, 2),
            }),
        });
        field.actions.insert(AccessActions::SET_SELECTION);
        let update = TreeSender::default()
            .update(&tree(vec![field]), &window())
            .expect("a first tree");

        // What a reader's side makes of it.
        let consumer = accesskit_consumer::Tree::new(update, false);
        let read = consumer
            .state()
            .root()
            .children()
            .next()
            .expect("the field");
        assert!(read.supports_text_ranges());
        assert_eq!(read.document_range().text(), "one two\nthree");
        assert_eq!(
            read.text_selection().expect("a selection").text(),
            "ne two\nth"
        );

        // And what it asks comes back as the same places.
        let asked = ActionRequest {
            action: Action::SetTextSelection,
            target_tree: TreeId::ROOT,
            target_node: node_id(AccessId(3)),
            data: Some(ActionData::SetTextSelection(TextSelection {
                anchor: TextPosition {
                    node: run_id(AccessId(3), 1),
                    character_index: 0,
                },
                focus: TextPosition {
                    node: run_id(AccessId(3), 2),
                    character_index: 5,
                },
            })),
        };
        assert_eq!(
            request(&asked),
            Some(AccessRequest {
                target: AccessId(3),
                action: AccessAction::SetSelection(AccessSelection {
                    anchor: point(1, 0),
                    focus: point(2, 5),
                }),
            })
        );
        // A place in another field's text is not this one's.
        let mut stray = asked;
        stray.target_node = node_id(AccessId(4));
        assert_eq!(request(&stray), None);
    }
}
