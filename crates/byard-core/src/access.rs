//! # The accessibility tree (RFC-0042)
//!
//! What a screen reader, a switch device or a voice-control tool needs to know
//! about a window: each control the user can read or operate is a node with a
//! role, a name, its bounds and its state, and the assistive technology's
//! actions come back as the events a pointer or a keyboard would have sent.
//!
//! Byard draws every pixel itself, so the operating system sees one opaque
//! surface. The interpreter, which alone knows what is on screen and where,
//! fills an [`AccessTree`] on the [`RenderFrame`](crate::frame::RenderFrame)
//! **only while an assistive technology is listening**
//! ([`Relay::access_active`](crate::relay::Relay::access_active)). With none
//! running there is no tree, no allocation and nothing across the frame: the
//! whole cost is one relaxed atomic load per frame.
//!
//! These are Byard's own types. `byard-core` does not depend on AccessKit
//! (RFC-0042 Q1): the platform crate maps them onto it, and a headless run
//! produces the same tree with no assistive technology, no D-Bus and no
//! window, which is what [`AccessTree::to_text`] and the tests build on.
//!
//! ```text
//! interpreter ── AccessTree ──▶ frame ──▶ platform ── accesskit::TreeUpdate ──▶ AT
//!      ▲                                     │
//!      └────── InputEvent ◀── AccessRequest ◀┘   (press, focus, set value, …)
//! ```

mod declared;
pub mod radios;
pub mod walk;

use std::cell::Cell;
use std::hash::{Hash, Hasher};

pub use crate::frame::Rect;
use crate::platform::{EventKind, InputEvent, InputPayload, KeyModifiers};
pub use declared::{ActivationKeys, Declared};

/// A node's identity: the element's index in the lowered tree, the same index
/// the event router uses to address an element (RFC-0042 §4).
///
/// Stable while the tree's shape does not change. When a list inserts above a
/// node its id changes and the reader re-reads that node, as a browser does
/// when a DOM node is replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AccessId(pub u32);

/// What a node is, in Byard's words; the platform maps each onto the role of
/// the accessibility API it speaks to (RFC-0042 §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessRole {
    /// A `Button`, or any element with a tap handler.
    Button,
    /// A `TextField`.
    TextInput,
    /// A `Toggle`.
    Switch,
    /// A `Checkbox`.
    CheckBox,
    /// A `RadioButton`.
    RadioButton,
    /// A `Slider`.
    Slider,
    /// A `Text`.
    Label,
    /// An `Image`, `VectorIcon` or a named `Canvas`.
    Image,
    /// A `ScrollView`.
    ScrollView,
    /// A `NavHost`.
    TabList,
    /// One tab of a `NavHost`.
    Tab,
    /// A modal `Overlay`.
    Dialog,
    /// A grouping with no meaning of its own; what a native view is unless it
    /// declares otherwise.
    Group,
    /// A button that is on or off (RFC-0052). A button with a `toggled` state
    /// to the platform.
    ToggleButton,
    /// The container of a set of radio buttons (RFC-0052).
    RadioGroup,
    /// One entry of a menu (RFC-0052).
    MenuItem,
    /// A menu (RFC-0052).
    Menu,
    /// A menu bar (RFC-0071 §3).
    MenuBar,
    /// Something that goes elsewhere when pressed (RFC-0052).
    Link,
    /// How far along something is (RFC-0052).
    ProgressBar,
    /// A list (RFC-0052).
    List,
    /// One entry of a list (RFC-0052).
    ListItem,
    /// A message the user must hear at once (RFC-0052).
    Alert,
    /// A set of links that moves around the app (RFC-0052).
    Navigation,
    /// A set of controls grouped as a bar (RFC-0052).
    Toolbar,
    /// A title (RFC-0052).
    Heading,
    /// A number with a range that the control changes in steps: the hour box of
    /// a time picker (RFC-0067).
    SpinButton,
    /// A table of cells the arrow keys move between: a month of days
    /// (RFC-0067).
    Grid,
    /// A row of a [`Grid`](Self::Grid) (RFC-0067).
    Row,
    /// One cell of a [`Grid`](Self::Grid) (RFC-0067).
    GridCell,
    /// A static or virtualized data table.
    Table,
    /// A header cell of a column in a [`Table`](Self::Table) or [`Grid`](Self::Grid).
    ColumnHeader,
    /// A header cell of a row in a [`Table`](Self::Table) or [`Grid`](Self::Grid).
    RowHeader,
    /// One cell of a [`Table`](Self::Table).
    Cell,
    /// A hierarchical tree container.
    Tree,
    /// One item of a [`Tree`](Self::Tree).
    TreeItem,
}

impl AccessRole {
    /// The keywords `a11y_role:` accepts (RFC-0052 §2), each with the role it
    /// names. The one list the checker, [`from_keyword`](Self::from_keyword)
    /// and the tests share.
    pub const KEYWORDS: [&'static str; 34] = [
        "button",
        "toggle_button",
        "switch",
        "checkbox",
        "radio",
        "radio_group",
        "slider",
        "tab",
        "tab_list",
        "menu_item",
        "menu",
        "menu_bar",
        "link",
        "text_field",
        "progress_bar",
        "list",
        "list_item",
        "dialog",
        "alert",
        "navigation",
        "toolbar",
        "group",
        "image",
        "heading",
        "spin_button",
        "grid",
        "row",
        "grid_cell",
        "table",
        "column_header",
        "row_header",
        "cell",
        "tree",
        "tree_item",
    ];

    /// The role a `a11y_role:` keyword names, or `None` for a word outside the
    /// closed set.
    #[must_use]
    pub fn from_keyword(word: &str) -> Option<Self> {
        Some(match word {
            "button" => Self::Button,
            "toggle_button" => Self::ToggleButton,
            "switch" => Self::Switch,
            "checkbox" => Self::CheckBox,
            "radio" => Self::RadioButton,
            "radio_group" => Self::RadioGroup,
            "slider" => Self::Slider,
            "tab" => Self::Tab,
            "tab_list" => Self::TabList,
            "menu_item" => Self::MenuItem,
            "menu" => Self::Menu,
            "menu_bar" => Self::MenuBar,
            "link" => Self::Link,
            "text_field" => Self::TextInput,
            "progress_bar" => Self::ProgressBar,
            "list" => Self::List,
            "list_item" => Self::ListItem,
            "dialog" => Self::Dialog,
            "alert" => Self::Alert,
            "navigation" => Self::Navigation,
            "toolbar" => Self::Toolbar,
            "group" => Self::Group,
            "image" => Self::Image,
            "heading" => Self::Heading,
            "spin_button" => Self::SpinButton,
            "grid" => Self::Grid,
            "row" => Self::Row,
            "grid_cell" => Self::GridCell,
            "table" => Self::Table,
            "column_header" => Self::ColumnHeader,
            "row_header" => Self::RowHeader,
            "cell" => Self::Cell,
            "tree" => Self::Tree,
            "tree_item" => Self::TreeItem,
            _ => return None,
        })
    }

    /// The role's name as the headless dump writes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Button => "Button",
            Self::TextInput => "TextInput",
            Self::Switch => "Switch",
            Self::CheckBox => "CheckBox",
            Self::RadioButton => "RadioButton",
            Self::Slider => "Slider",
            Self::Label => "Label",
            Self::Image => "Image",
            Self::ScrollView => "ScrollView",
            Self::TabList => "TabList",
            Self::Tab => "Tab",
            Self::Dialog => "Dialog",
            Self::Group => "Group",
            Self::ToggleButton => "ToggleButton",
            Self::RadioGroup => "RadioGroup",
            Self::MenuItem => "MenuItem",
            Self::Menu => "Menu",
            Self::MenuBar => "MenuBar",
            Self::Link => "Link",
            Self::ProgressBar => "ProgressBar",
            Self::List => "List",
            Self::ListItem => "ListItem",
            Self::Alert => "Alert",
            Self::Navigation => "Navigation",
            Self::Toolbar => "Toolbar",
            Self::Heading => "Heading",
            Self::SpinButton => "SpinButton",
            Self::Grid => "Grid",
            Self::Row => "Row",
            Self::GridCell => "GridCell",
            Self::Table => "Table",
            Self::ColumnHeader => "ColumnHeader",
            Self::RowHeader => "RowHeader",
            Self::Cell => "Cell",
            Self::Tree => "Tree",
            Self::TreeItem => "TreeItem",
        }
    }

    /// Whether a node of this role is something the user operates or must be
    /// able to name: without a name a screen reader says only the role.
    /// These are the nodes the dump marks `(unnamed)` when they have none.
    #[must_use]
    pub const fn needs_name(self) -> bool {
        matches!(
            self,
            Self::Button
                | Self::TextInput
                | Self::Switch
                | Self::CheckBox
                | Self::RadioButton
                | Self::Slider
                | Self::Image
                | Self::Tab
                | Self::Dialog
                | Self::ToggleButton
                | Self::MenuItem
                | Self::Link
                | Self::SpinButton
                | Self::Grid
                | Self::GridCell
                | Self::Table
                | Self::ColumnHeader
                | Self::RowHeader
                | Self::Tree
                | Self::TreeItem
        )
    }

    /// Whether a node of this role is named by the text inside it, so a
    /// `Text` within it is part of its name and not a node of its own
    /// (RFC-0042 §3: "`Text` inside a named control is not repeated").
    #[must_use]
    pub const fn names_from_content(self) -> bool {
        matches!(
            self,
            Self::Button
                | Self::ToggleButton
                | Self::Switch
                | Self::CheckBox
                | Self::RadioButton
                | Self::Tab
                | Self::MenuItem
                | Self::Link
                | Self::GridCell
                | Self::ColumnHeader
                | Self::RowHeader
                | Self::Cell
                | Self::TreeItem
        )
    }
}

/// Positional and hierarchical metadata for virtualized lists, tables,
/// grids, and trees.
///
/// Counts (`set_size`, `row_count`, `col_count`) are exact totals (`0` is
/// valid for an empty collection). Indices and depth (`pos_in_set`, `level`,
/// `row_index`, `col_index`) are 1-based, matching WAI-ARIA; platforms that
/// use 0-based indices (such as AccessKit) subtract one at their boundary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct AccessPosition {
    /// Total number of items in the logical set (`a11y_set_size`).
    pub set_size: Option<usize>,
    /// 1-based position within the logical set (`a11y_pos_in_set`).
    pub pos_in_set: Option<usize>,
    /// 1-based depth within a hierarchy (`a11y_level`).
    pub level: Option<usize>,
    /// Total number of rows in a table or grid (`a11y_row_count`).
    pub row_count: Option<usize>,
    /// Total number of columns in a table or grid (`a11y_col_count`).
    pub col_count: Option<usize>,
    /// 1-based row index within a table or grid (`a11y_row_index`).
    pub row_index: Option<usize>,
    /// 1-based column index within a table or grid (`a11y_col_index`).
    pub col_index: Option<usize>,
}

impl AccessPosition {
    /// Whether every field is unset.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.set_size.is_none()
            && self.pos_in_set.is_none()
            && self.level.is_none()
            && self.row_count.is_none()
            && self.col_count.is_none()
            && self.row_index.is_none()
            && self.col_index.is_none()
    }

    /// Builds positional metadata from `[set_size, pos_in_set, level,
    /// row_count, col_count, row_index, col_index]`, discarding `0` for
    /// 1-based positions and indices.
    #[must_use]
    pub fn from_raw(raw: [Option<usize>; 7]) -> Self {
        let [
            set_size,
            pos_in_set,
            level,
            row_count,
            col_count,
            row_index,
            col_index,
        ] = raw;
        Self {
            set_size,
            pos_in_set: pos_in_set.filter(|&n| n >= 1),
            level: level.filter(|&n| n >= 1),
            row_count,
            col_count,
            row_index: row_index.filter(|&n| n >= 1),
            col_index: col_index.filter(|&n| n >= 1),
        }
    }

    /// Builds positional metadata from signed integer attributes, discarding
    /// negative values and `0` for 1-based positions and indices.
    #[must_use]
    pub fn from_i64(raw: [Option<i64>; 7]) -> Self {
        Self::from_raw(raw.map(|value| value.and_then(|v| usize::try_from(v).ok())))
    }

    /// Replaces each field where `other` carries a value.
    pub fn merge(&mut self, other: Self) {
        if other.set_size.is_some() {
            self.set_size = other.set_size;
        }
        if other.pos_in_set.is_some() {
            self.pos_in_set = other.pos_in_set;
        }
        if other.level.is_some() {
            self.level = other.level;
        }
        if other.row_count.is_some() {
            self.row_count = other.row_count;
        }
        if other.col_count.is_some() {
            self.col_count = other.col_count;
        }
        if other.row_index.is_some() {
            self.row_index = other.row_index;
        }
        if other.col_index.is_some() {
            self.col_index = other.col_index;
        }
    }
}

/// A node's value (RFC-0042 §1).
#[derive(Debug, Clone, PartialEq)]
pub enum AccessValue {
    /// A text field's text.
    Text(String),
    /// A number with its range, a slider's position.
    Number {
        /// The current value.
        value: f64,
        /// The smallest value.
        min: f64,
        /// The largest value.
        max: f64,
        /// How far one increment moves it, when the control says.
        step: Option<f64>,
    },
    /// A switch's state.
    Toggled(bool),
    /// A `ScrollView`'s position, in logical pixels, and how far it can go.
    Scroll {
        /// Horizontal offset.
        x: f32,
        /// Vertical offset.
        y: f32,
        /// The largest horizontal offset.
        max_x: f32,
        /// The largest vertical offset.
        max_y: f32,
    },
}

/// The text of an editable field as a reader walks it: in runs, with the
/// caret and the selection among them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct AccessText {
    /// The runs, in order. Joined, they are the field's text. There is at least
    /// one, which is empty in an empty field.
    pub runs: Vec<AccessTextRun>,
    /// The selection, once the field has had a caret.
    pub selection: Option<AccessSelection>,
}

/// A piece of one visual line of a field's text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct AccessTextRun {
    /// The text, with the line break that ends it when there is one.
    pub text: String,
    /// The length in bytes of each character a caret steps over, which add up
    /// to the length of `text`. At most [`MAX_CHARACTERS`](Self::MAX_CHARACTERS).
    pub characters: Vec<u8>,
    /// The characters a word starts at, in order.
    pub words: Vec<u8>,
    /// Whether the line goes on in the next run.
    pub continues: bool,
}

impl AccessTextRun {
    /// The most characters one run holds, which is as far as the platforms
    /// count the start of a word.
    pub const MAX_CHARACTERS: usize = 255;
}

/// A place in an [`AccessText`]: before a character of a run, or after the last.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct AccessTextPoint {
    /// Which run.
    pub run: usize,
    /// How many characters of that run come before it.
    pub character: usize,
}

/// A selection, or a caret when both ends are the same.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct AccessSelection {
    /// The end that stays as the selection is extended.
    pub anchor: AccessTextPoint,
    /// The end the caret is at.
    pub focus: AccessTextPoint,
}

impl AccessText {
    /// How many bytes of the text come before `point`, or `None` for a place
    /// the text does not have.
    #[must_use]
    pub fn offset(&self, point: AccessTextPoint) -> Option<usize> {
        let run = self.runs.get(point.run)?;
        let within = run.characters.get(..point.character)?;
        let before: usize = self.runs[..point.run].iter().map(|r| r.text.len()).sum();
        Some(before + within.iter().map(|&n| usize::from(n)).sum::<usize>())
    }

    /// The place `offset` bytes into the text: the start of a run rather than
    /// the end of the one before, and the end of the text for anything past it.
    #[must_use]
    pub fn point(&self, offset: usize) -> AccessTextPoint {
        let mut at = 0;
        for (index, run) in self.runs.iter().enumerate() {
            if offset < at + run.text.len() {
                let mut seen = at;
                let character = run
                    .characters
                    .iter()
                    .take_while(|&&n| {
                        seen += usize::from(n);
                        seen <= offset
                    })
                    .count();
                return AccessTextPoint {
                    run: index,
                    character,
                };
            }
            at += run.text.len();
        }
        AccessTextPoint {
            run: self.runs.len().saturating_sub(1),
            character: self.runs.last().map_or(0, |r| r.characters.len()),
        }
    }

    /// How many characters of the whole text come before `point`.
    fn characters_before(&self, point: AccessTextPoint) -> usize {
        self.runs
            .iter()
            .take(point.run)
            .map(|r| r.characters.len())
            .sum::<usize>()
            + point.character
    }
}

/// How a node's changes are announced (RFC-0066 §4): a live region.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AccessLive {
    /// Changes are not announced on their own. The default.
    #[default]
    Off,
    /// A change is said after what the reader is saying now.
    Polite,
    /// A change interrupts what the reader is saying.
    Assertive,
}

impl AccessLive {
    /// The word `a11y_live:` and the dump use; `None` for [`Off`](Self::Off),
    /// which the dump leaves out.
    #[must_use]
    pub const fn name(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Polite => Some("polite"),
            Self::Assertive => Some("assertive"),
        }
    }
}

/// A node's state, as a set of flags (RFC-0042 §1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct AccessFlags(u16);

impl AccessFlags {
    /// Keyboard focus can be moved here.
    pub const FOCUSABLE: Self = Self(1);
    /// Keyboard focus is here.
    pub const FOCUSED: Self = Self(1 << 1);
    /// The control is `disabled:` and does nothing.
    pub const DISABLED: Self = Self(1 << 2);
    /// A checkbox or radio button is checked.
    pub const CHECKED: Self = Self(1 << 3);
    /// The node is selected (the current tab).
    pub const SELECTED: Self = Self(1 << 4);
    /// The node is expanded.
    pub const EXPANDED: Self = Self(1 << 5);
    /// A checkbox is in its mixed (`indeterminate`) state.
    pub const MIXED: Self = Self(1 << 6);
    /// The node blocks everything beneath it (a modal dialog).
    pub const MODAL: Self = Self(1 << 7);
    /// The node can be expanded and is not (RFC-0052). `EXPANDED` and this
    /// are both statements; a node with neither is not expandable.
    pub const COLLAPSED: Self = Self(1 << 8);
    /// A text field of several lines, where Enter is a line break (RFC-0064).
    pub const MULTILINE: Self = Self(1 << 9);
    /// A text field whose value is a secret: the value is told as dots.
    pub const SECRET: Self = Self(1 << 10);

    /// Every flag, in the order the dump writes them.
    const ALL: [(Self, &'static str); 11] = [
        (Self::FOCUSABLE, "focusable"),
        (Self::FOCUSED, "focused"),
        (Self::DISABLED, "disabled"),
        (Self::CHECKED, "checked"),
        (Self::MIXED, "mixed"),
        (Self::SELECTED, "selected"),
        (Self::EXPANDED, "expanded"),
        (Self::COLLAPSED, "collapsed"),
        (Self::MODAL, "modal"),
        (Self::MULTILINE, "multiline"),
        (Self::SECRET, "secret"),
    ];

    /// No flags.
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Whether every flag in `other` is set.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Sets every flag in `other`.
    pub const fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Whether no flag is set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// What an assistive technology may ask a node to do (RFC-0042 §1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct AccessActions(u8);

impl AccessActions {
    /// Press it, as a tap would.
    pub const PRESS: Self = Self(1);
    /// Move keyboard focus to it.
    pub const FOCUS: Self = Self(1 << 1);
    /// Replace its value.
    pub const SET_VALUE: Self = Self(1 << 2);
    /// Move its value one step up.
    pub const INCREMENT: Self = Self(1 << 3);
    /// Move its value one step down.
    pub const DECREMENT: Self = Self(1 << 4);
    /// Scroll it into view.
    pub const SCROLL_INTO_VIEW: Self = Self(1 << 5);
    /// Move a text field's caret and selection.
    pub const SET_SELECTION: Self = Self(1 << 6);

    /// No actions.
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Whether every action in `other` is allowed.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Allows every action in `other`.
    pub const fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Whether no action is allowed.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// The view a node belongs to, when it is not an element of the language
/// (RFC-0069 §8): a native Rust view, or an OS platform view.
///
/// The interpreter writes it on every node a view describes, so an
/// assistive technology's action reaches the view that owns the node rather
/// than the element index the tree borrowed for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessForeign {
    /// A native view, by the slot the interpreter mounted it in.
    Native(u32),
    /// A platform view, by the id its OS view is known by.
    Platform(crate::render::platform::PlatformViewId),
}

/// What a native or platform view says about itself to a screen reader
/// (RFC-0069 §8): a small builder over this crate's [`AccessNode`], so a view
/// describes a role, a name, a value, what a reader may do, and the children
/// it draws, each where it is.
///
/// ```
/// # use byard_core::access::{AccessActions, AccessRole, AccessValue, NativeAccessible};
/// NativeAccessible::new(AccessRole::Image)
///     .with_label("Sales")
///     .with_range(40.0, 0.0, 100.0, None)
///     .with_action(AccessActions::PRESS);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct NativeAccessible {
    role: AccessRole,
    name: Option<String>,
    description: Option<String>,
    value: Option<AccessValue>,
    flags: AccessFlags,
    actions: AccessActions,
    children: Vec<NativeAccessChild>,
}

/// One child of a [`NativeAccessible`], and where it is drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeAccessChild {
    /// The child's rectangle in the frame's logical pixels, the space
    /// [`Layout`](crate::render::Layout) is in.
    pub bounds: Rect,
    /// What the child says.
    pub node: NativeAccessible,
}

impl NativeAccessible {
    /// A description of `role` with nothing said yet.
    #[must_use]
    pub const fn new(role: AccessRole) -> Self {
        Self {
            role,
            name: None,
            description: None,
            value: None,
            flags: AccessFlags::empty(),
            actions: AccessActions::empty(),
            children: Vec::new(),
        }
    }

    /// Sets the name a screen reader calls it.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.name = Some(label.into());
        self
    }

    /// Sets what a reader says after the name.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Sets its value.
    #[must_use]
    pub fn with_value(mut self, value: AccessValue) -> Self {
        self.value = Some(value);
        self
    }

    /// Sets a numeric value with its range, the shape a slider, a gauge or a
    /// progress bar reports.
    #[must_use]
    pub fn with_range(mut self, value: f64, min: f64, max: f64, step: Option<f64>) -> Self {
        self.value = Some(AccessValue::Number {
            value,
            min,
            max,
            step,
        });
        self
    }

    /// Adds one state flag.
    #[must_use]
    pub fn with_flag(mut self, flag: AccessFlags) -> Self {
        self.flags.insert(flag);
        self
    }

    /// Allows one action.
    #[must_use]
    pub fn with_action(mut self, action: AccessActions) -> Self {
        self.actions.insert(action);
        self
    }

    /// Adds a child drawn at `bounds`.
    #[must_use]
    pub fn with_child(mut self, bounds: Rect, child: Self) -> Self {
        self.children.push(NativeAccessChild {
            bounds,
            node: child,
        });
        self
    }

    /// What the node is.
    #[must_use]
    pub const fn role(&self) -> AccessRole {
        self.role
    }

    /// What a screen reader calls it, if anything.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// What a reader says after the name, if anything.
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// Its value, if it has one.
    #[must_use]
    pub const fn value(&self) -> Option<&AccessValue> {
        self.value.as_ref()
    }

    /// Its state.
    #[must_use]
    pub const fn flags(&self) -> AccessFlags {
        self.flags
    }

    /// What a reader may ask of it.
    #[must_use]
    pub const fn actions(&self) -> AccessActions {
        self.actions
    }

    /// Its children, in reading order.
    #[must_use]
    pub fn children(&self) -> &[NativeAccessChild] {
        &self.children
    }
}

/// One control, or one piece of content, in the accessibility tree.
#[derive(Debug, Clone, PartialEq)]
pub struct AccessNode {
    /// The node's identity (§4).
    pub id: AccessId,
    /// The nearest ancestor with a role; `None` for a node at the top. Layout
    /// containers are flattened away, so this is not the element's parent.
    pub parent: Option<AccessId>,
    /// What the node is.
    pub role: AccessRole,
    /// What a screen reader calls it (§3), or `None` when nothing names it.
    pub name: Option<String>,
    /// More to say about it: a text field's placeholder, when the name is
    /// something else.
    pub description: Option<String>,
    /// Its value, for the controls that have one.
    pub value: Option<AccessValue>,
    /// The text of an editable field, with its caret and selection.
    pub text: Option<AccessText>,
    /// Where it is, in viewport space, after transforms and scroll.
    pub bounds: Rect,
    /// Its state.
    pub flags: AccessFlags,
    /// What an assistive technology may ask of it.
    pub actions: AccessActions,
    /// Whether a change to it is announced (RFC-0066 §4, `a11y_live`).
    pub live: AccessLive,
    /// The node that describes this one (RFC-0066 §5, `a11y_described_by`):
    /// a tooltip's text, say. A reader says its name after this node's own.
    pub described_by: Option<AccessId>,
    /// Positional and hierarchical metadata for virtualized collections.
    pub position: AccessPosition,
    /// The view this node belongs to, when a native or platform view
    /// described it rather than the language (RFC-0069 §8). `None` for an
    /// ordinary element.
    pub foreign: Option<AccessForeign>,
}

/// The accessibility tree of one frame (RFC-0042 §1): the controls and the
/// content of the window, parents before children.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccessTree {
    /// The nodes, parents before children, in reading order.
    pub nodes: Vec<AccessNode>,
    /// The node that has keyboard focus, when it is in the tree.
    pub focus: Option<AccessId>,
}

thread_local! {
    /// How many [`AccessTree`] builds this thread has started.
    ///
    /// The counter the "flag off builds no tree" assertion reads: it is bumped
    /// by [`AccessTree::begin_build`], the one door the interpreter goes
    /// through, so a frame that never asked for a tree leaves it where it
    /// was. Per thread, because the tree is built on the logic thread and
    /// tests run side by side: a process-wide count would also count their
    /// neighbours.
    static BUILDS: Cell<u64> = const { Cell::new(0) };
}

/// The number of accessibility-tree builds the calling thread has started
/// (RFC-0042 "Cost"). Stays put for as long as no assistive technology is
/// listening.
#[must_use]
pub fn builds() -> u64 {
    BUILDS.with(Cell::get)
}

impl AccessTree {
    /// Marks the start of a build, counting it for [`builds`], and empties the
    /// tree (keeping its capacity) for the nodes about to be pushed.
    pub fn begin_build(&mut self) {
        BUILDS.with(|b| b.set(b.get() + 1));
        self.nodes.clear();
        self.focus = None;
    }

    /// The node with this id.
    #[must_use]
    pub fn node(&self, id: AccessId) -> Option<&AccessNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// A hash of everything the tree says, to tell whether it differs from the
    /// one last sent (RFC-0042 §5: "an unchanged tree sends nothing").
    #[must_use]
    pub fn content_hash(&self) -> u64 {
        let mut h = rustc_hash::FxHasher::default();
        self.nodes.len().hash(&mut h);
        self.focus.hash(&mut h);
        for n in &self.nodes {
            n.id.hash(&mut h);
            n.parent.hash(&mut h);
            n.role.hash(&mut h);
            n.name.hash(&mut h);
            n.description.hash(&mut h);
            hash_value(n.value.as_ref(), &mut h);
            n.text.hash(&mut h);
            for v in [n.bounds.x, n.bounds.y, n.bounds.width, n.bounds.height] {
                v.to_bits().hash(&mut h);
            }
            n.flags.hash(&mut h);
            n.actions.hash(&mut h);
            n.live.hash(&mut h);
            n.described_by.hash(&mut h);
            n.position.hash(&mut h);
            n.foreign.hash(&mut h);
        }
        h.finish()
    }

    /// The tree as indented text: one node a line, children under their
    /// parent, with its role, name, value, state and bounds. A node a screen
    /// reader could not name is marked `(unnamed)`.
    ///
    /// ```text
    /// Button "Save" [focusable focused] @ 24,120 88x36
    /// Switch "Wi-Fi" = on [focusable] @ 24,170 52x32
    /// Slider (unnamed) = 0.5 in 0..1 [focusable] @ 24,220 200x24
    /// ```
    ///
    /// This is what `byard shot --a11y` writes, and what a test or a person
    /// checks without a screen reader.
    #[must_use]
    pub fn to_text(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        // Parents precede children, so a node's depth is its parent's plus one.
        let mut depths: Vec<(AccessId, usize)> = Vec::with_capacity(self.nodes.len());
        for n in &self.nodes {
            let depth = n
                .parent
                .and_then(|p| depths.iter().find(|(id, _)| *id == p))
                .map_or(0, |(_, d)| d + 1);
            depths.push((n.id, depth));
            let _ = write!(out, "{:indent$}", "", indent = depth * 2);
            if matches!(n.foreign, Some(AccessForeign::Platform(_))) {
                out.push_str("platform view ");
            }
            out.push_str(n.role.name());
            match &n.name {
                Some(name) => {
                    let _ = write!(out, " {name:?}");
                }
                None if n.role.needs_name() => out.push_str(" (unnamed)"),
                None => {}
            }
            if let Some(description) = &n.description {
                let _ = write!(out, " description {description:?}");
            }
            if let Some(value) = &n.value {
                out.push_str(" = ");
                write_value(&mut out, value);
            }
            if let Some((text, selection)) =
                n.text.as_ref().and_then(|t| t.selection.map(|s| (t, s)))
            {
                let anchor = text.characters_before(selection.anchor);
                let focus = text.characters_before(selection.focus);
                let _ = if anchor == focus {
                    write!(out, " caret {focus}")
                } else {
                    write!(out, " selection {anchor}..{focus}")
                };
            }
            if let Some(live) = n.live.name() {
                let _ = write!(out, " live {live}");
            }
            if let Some(target) = n.described_by {
                // By its name when it has one, so the dump reads as the reader
                // would, and by its id when the target is gone or has none.
                match self.node(target) {
                    Some(AccessNode {
                        name: Some(name), ..
                    }) => {
                        let _ = write!(out, " described_by {name:?}");
                    }
                    _ => {
                        let _ = write!(out, " described_by #{}", target.0);
                    }
                }
            }
            write_position(&mut out, n.position);
            if !n.flags.is_empty() {
                out.push_str(" [");
                let mut first = true;
                for (flag, label) in AccessFlags::ALL {
                    if n.flags.contains(flag) {
                        if !first {
                            out.push(' ');
                        }
                        out.push_str(label);
                        first = false;
                    }
                }
                out.push(']');
            }
            let b = n.bounds;
            let _ = writeln!(
                out,
                " @ {},{} {}x{}",
                num(b.x),
                num(b.y),
                num(b.width),
                num(b.height)
            );
        }
        out
    }
}

/// Feeds a value into a hasher; floats by their bits, since they are not
/// [`Hash`].
fn hash_value(value: Option<&AccessValue>, h: &mut impl Hasher) {
    match value {
        None => 0_u8.hash(h),
        Some(AccessValue::Text(t)) => {
            1_u8.hash(h);
            t.hash(h);
        }
        Some(AccessValue::Number {
            value,
            min,
            max,
            step,
        }) => {
            2_u8.hash(h);
            for v in [*value, *min, *max] {
                v.to_bits().hash(h);
            }
            step.map(f64::to_bits).hash(h);
        }
        Some(AccessValue::Toggled(on)) => {
            3_u8.hash(h);
            on.hash(h);
        }
        Some(AccessValue::Scroll { x, y, max_x, max_y }) => {
            4_u8.hash(h);
            for v in [*x, *y, *max_x, *max_y] {
                v.to_bits().hash(h);
            }
        }
    }
}

/// A number as the dump writes it: a tenth of a pixel at most, no trailing
/// zero, so the same layout always reads the same.
fn num(v: f32) -> String {
    let s = format!("{v:.1}");
    let s = s.strip_suffix(".0").unwrap_or(&s);
    if s == "-0" { "0".into() } else { s.into() }
}

/// A float as the dump writes it: as short as it can be written.
fn float(v: f64) -> String {
    if (v - v.trunc()).abs() < f64::EPSILON && v.abs() < 1e15 {
        format!("{v:.0}")
    } else {
        format!("{v}")
    }
}

fn write_position(out: &mut String, p: AccessPosition) {
    use std::fmt::Write as _;
    if p.is_empty() {
        return;
    }
    if let Some(level) = p.level {
        let _ = write!(out, " level {level}");
    }
    match (p.pos_in_set, p.set_size) {
        (Some(pos), Some(size)) => {
            let _ = write!(out, " {pos}/{size}");
        }
        (Some(pos), None) => {
            let _ = write!(out, " pos {pos}");
        }
        (None, Some(size)) => {
            let _ = write!(out, " size {size}");
        }
        (None, None) => {}
    }
    if let Some(rows) = p.row_count {
        let _ = write!(out, " rows {rows}");
    }
    if let Some(cols) = p.col_count {
        let _ = write!(out, " cols {cols}");
    }
    if let Some(row) = p.row_index {
        let _ = write!(out, " row {row}");
    }
    if let Some(col) = p.col_index {
        let _ = write!(out, " col {col}");
    }
}

fn write_value(out: &mut String, value: &AccessValue) {
    use std::fmt::Write as _;
    match value {
        AccessValue::Text(t) => {
            let _ = write!(out, "{t:?}");
        }
        AccessValue::Number {
            value,
            min,
            max,
            step,
        } => {
            let _ = write!(out, "{} in {}..{}", float(*value), float(*min), float(*max));
            if let Some(step) = step {
                let _ = write!(out, " step {}", float(*step));
            }
        }
        AccessValue::Toggled(on) => out.push_str(if *on { "on" } else { "off" }),
        AccessValue::Scroll { x, y, max_x, max_y } => {
            let _ = write!(
                out,
                "scroll {},{} of {},{}",
                num(*x),
                num(*y),
                num(*max_x),
                num(*max_y)
            );
        }
    }
}

/// What an assistive technology asked a node to do (RFC-0042 §5).
#[derive(Debug, Clone, PartialEq)]
pub enum AccessAction {
    /// Press it: a [`Tap`](EventKind::Tap) at the node's centre, so every
    /// existing handler runs unchanged (Q3).
    Press,
    /// Move keyboard focus to it, through the router.
    Focus,
    /// Replace a text field's text: a [`Change`](EventKind::Change) at the
    /// node's centre, which is where the router looks for a value handler.
    SetText(String),
    /// Set a slider's value, the same way.
    SetNumber(f64),
    /// Move a slider one step up.
    Increment,
    /// Move a slider one step down.
    Decrement,
    /// Scroll its `ScrollView` so it shows.
    ScrollIntoView,
    /// Put a text field's caret and selection somewhere: focus moves to the
    /// field, as it must for either to show.
    SetSelection(AccessSelection),
}

/// An action and the node it is aimed at.
#[derive(Debug, Clone, PartialEq)]
pub struct AccessRequest {
    /// The node the assistive technology addressed.
    pub target: AccessId,
    /// What it asked.
    pub action: AccessAction,
}

/// One input event an accessibility request stands for: at `pos`, on
/// `surface`, with no keyboard modifiers (an assistive technology has none).
fn access_event(
    surface: crate::SurfaceId,
    kind: EventKind,
    pos: (f32, f32),
    payload: Option<InputPayload>,
    time_ms: u64,
) -> InputEvent {
    InputEvent::new(
        surface,
        kind,
        pos,
        (0.0, 0.0),
        payload,
        time_ms,
        KeyModifiers::default(),
    )
}

impl AccessRequest {
    /// The input events this request stands for, read against the `tree` the
    /// assistive technology was looking at (RFC-0042 §5).
    ///
    /// Empty when the node is gone from the tree or does not allow the action,
    /// which is the answer to a request for something that changed under the
    /// reader: nothing happens, rather than something unintended.
    #[must_use]
    pub fn to_events(&self, tree: &AccessTree, time_ms: u64) -> Vec<InputEvent> {
        self.to_events_on(crate::SurfaceId::MAIN, tree, time_ms)
    }

    /// [`to_events`](Self::to_events) for a request made of the tree of
    /// `surface`: the events it becomes belong to that surface (RFC-0068 §6).
    #[must_use]
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per action, each a few lines; splitting them would scatter the mapping"
    )]
    pub fn to_events_on(
        &self,
        surface: crate::SurfaceId,
        tree: &AccessTree,
        time_ms: u64,
    ) -> Vec<InputEvent> {
        let Some(node) = tree.node(self.target) else {
            return Vec::new();
        };
        let event = |kind, pos, payload| access_event(surface, kind, pos, payload, time_ms);
        // A node a native or platform view described is that view's to act
        // on (RFC-0069 §8): the action goes back to it whole, rather than
        // being turned into the pointer or keyboard event it resembles.
        if node.foreign.is_some() {
            return vec![event(
                EventKind::AccessAction,
                (0.0, 0.0),
                Some(InputPayload::Access {
                    element: self.target.0,
                    action: self.action.clone(),
                }),
            )];
        }
        let allowed = |a: AccessActions| node.actions.contains(a);
        let b = node.bounds;
        // What acts at a point is aimed at an element a scroll view may have out
        // of sight: it is asked into view first, and by name.
        let in_view = |mut events: Vec<InputEvent>| {
            if allowed(AccessActions::SCROLL_INTO_VIEW)
                && events
                    .iter()
                    .any(|e| matches!(e.kind, EventKind::Tap | EventKind::Change))
            {
                let first = InputEvent {
                    delta: (b.width, b.height),
                    ..event(
                        EventKind::AccessScrollIntoView,
                        (b.x, b.y),
                        Some(InputPayload::Element(self.target.0)),
                    )
                };
                events.insert(0, first);
            }
            events
        };
        // Where the router looks for a handler: a press, and a value change,
        // both go to whatever is under the node's centre.
        let centre = (b.x + b.width / 2.0, b.y + b.height / 2.0);
        let change = |payload| vec![event(EventKind::Change, centre, Some(payload))];
        let number = |v: Option<f64>| v.map_or_else(Vec::new, |v| change(InputPayload::Number(v)));
        let events = match &self.action {
            AccessAction::Press if allowed(AccessActions::PRESS) => {
                vec![event(EventKind::Tap, centre, None)]
            }
            AccessAction::Focus if allowed(AccessActions::FOCUS) => vec![event(
                EventKind::AccessFocus,
                (0.0, 0.0),
                Some(InputPayload::Element(self.target.0)),
            )],
            AccessAction::SetSelection(selection) if allowed(AccessActions::SET_SELECTION) => {
                selected(node, *selection, &event)
            }
            AccessAction::SetText(text) if allowed(AccessActions::SET_VALUE) => {
                change(InputPayload::Str(text.clone()))
            }
            AccessAction::SetNumber(v) if allowed(AccessActions::SET_VALUE) => {
                number(clamped(node, *v))
            }
            // A spin button the control steps itself (RFC-0067) has no `change`
            // to write a number to: the reader's Increment and Decrement are
            // the Up and Down key it already handles, on the node.
            AccessAction::Increment | AccessAction::Decrement
                if node.role == AccessRole::SpinButton && !allowed(AccessActions::SET_VALUE) =>
            {
                let up = self.action == AccessAction::Increment;
                let allowed_here = if up {
                    AccessActions::INCREMENT
                } else {
                    AccessActions::DECREMENT
                };
                if !allowed(allowed_here) {
                    return Vec::new();
                }
                let key = || {
                    Some(InputPayload::Key(
                        if up { "ArrowUp" } else { "ArrowDown" }.into(),
                    ))
                };
                vec![
                    event(
                        EventKind::AccessFocus,
                        (0.0, 0.0),
                        Some(InputPayload::Element(self.target.0)),
                    ),
                    event(EventKind::KeyDown, centre, key()),
                    event(EventKind::KeyUp, centre, key()),
                ]
            }
            AccessAction::Increment if allowed(AccessActions::INCREMENT) => {
                number(stepped(node, 1.0))
            }
            AccessAction::Decrement if allowed(AccessActions::DECREMENT) => {
                number(stepped(node, -1.0))
            }
            AccessAction::ScrollIntoView if allowed(AccessActions::SCROLL_INTO_VIEW) => {
                vec![InputEvent {
                    delta: (b.width, b.height),
                    ..event(
                        EventKind::AccessScrollIntoView,
                        (b.x, b.y),
                        Some(InputPayload::Element(self.target.0)),
                    )
                }]
            }
            _ => Vec::new(),
        };
        in_view(events)
    }
}

/// The events that put a field's caret and selection where `selection` says, or
/// none for places its text does not have.
fn selected(
    node: &AccessNode,
    selection: AccessSelection,
    event: &impl Fn(EventKind, (f32, f32), Option<InputPayload>) -> InputEvent,
) -> Vec<InputEvent> {
    let ends = node.text.as_ref().and_then(|text| {
        Some((
            text.offset(selection.anchor)?,
            text.offset(selection.focus)?,
        ))
    });
    let Some((anchor, focus)) = ends else {
        return Vec::new();
    };
    let element = node.id.0;
    vec![
        event(
            EventKind::AccessFocus,
            (0.0, 0.0),
            Some(InputPayload::Element(element)),
        ),
        event(
            EventKind::AccessSelect,
            (0.0, 0.0),
            Some(InputPayload::Selection {
                element,
                anchor,
                focus,
            }),
        ),
    ]
}

/// `v` kept inside the range of a node's numeric value, or `None` for a node
/// that has none.
fn clamped(node: &AccessNode, v: f64) -> Option<f64> {
    let Some(AccessValue::Number { min, max, .. }) = node.value else {
        return None;
    };
    Some(if min <= max { v.clamp(min, max) } else { v })
}

/// A node's numeric value moved one step the way `direction` says: the step
/// it declares, else a tenth of its range.
fn stepped(node: &AccessNode, direction: f64) -> Option<f64> {
    let Some(AccessValue::Number {
        value,
        min,
        max,
        step,
    }) = node.value
    else {
        return None;
    };
    let by = step.filter(|s| *s > 0.0).unwrap_or((max - min) / 10.0);
    clamped(node, value + direction * by)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: u32, parent: Option<u32>, role: AccessRole) -> AccessNode {
        AccessNode {
            id: AccessId(id),
            parent: parent.map(AccessId),
            role,
            name: None,
            description: None,
            value: None,
            text: None,
            bounds: Rect::new(10.0, 20.0, 30.0, 40.0),
            flags: AccessFlags::empty(),
            actions: AccessActions::empty(),
            live: AccessLive::Off,
            described_by: None,
            position: AccessPosition::default(),
            foreign: None,
        }
    }

    fn slider(value: f64) -> AccessNode {
        AccessNode {
            value: Some(AccessValue::Number {
                value,
                min: 0.0,
                max: 1.0,
                step: Some(0.25),
            }),
            actions: {
                let mut a = AccessActions::FOCUS;
                a.insert(AccessActions::SET_VALUE);
                a.insert(AccessActions::INCREMENT);
                a.insert(AccessActions::DECREMENT);
                a
            },
            ..node(3, None, AccessRole::Slider)
        }
    }

    #[test]
    fn the_dump_indents_children_and_marks_what_cannot_be_named() {
        let mut button = node(1, None, AccessRole::Button);
        button.name = Some("Save".into());
        button.flags.insert(AccessFlags::FOCUSABLE);
        button.flags.insert(AccessFlags::FOCUSED);
        let mut tabs = node(2, None, AccessRole::TabList);
        tabs.bounds = Rect::new(0.0, 0.0, 100.5, 50.0);
        let tab = node(4, Some(2), AccessRole::Tab);
        let tree = AccessTree {
            nodes: vec![button, tabs, tab, slider(0.5)],
            focus: Some(AccessId(1)),
        };
        assert_eq!(
            tree.to_text(),
            "Button \"Save\" [focusable focused] @ 10,20 30x40\n\
             TabList @ 0,0 100.5x50\n  \
             Tab (unnamed) @ 10,20 30x40\n\
             Slider (unnamed) = 0.5 in 0..1 step 0.25 @ 10,20 30x40\n"
        );
    }

    #[test]
    fn table_and_tree_positions_validate_format_and_hash() {
        let pos = AccessPosition::from_i64([
            Some(0),
            Some(0),
            Some(-1),
            Some(0),
            Some(3),
            Some(12),
            Some(2),
        ]);
        assert_eq!(pos.set_size, Some(0));
        assert_eq!(pos.pos_in_set, None);
        assert_eq!(pos.level, None);
        assert_eq!(pos.row_count, Some(0));
        assert_eq!(pos.col_count, Some(3));
        assert_eq!(pos.row_index, Some(12));
        assert_eq!(pos.col_index, Some(2));

        let mut table = node(1, None, AccessRole::Table);
        table.name = Some("Inventory".into());
        table.position = AccessPosition {
            row_count: Some(500),
            col_count: Some(3),
            ..AccessPosition::default()
        };
        let mut row = node(2, Some(1), AccessRole::Row);
        row.position.row_index = Some(42);
        let mut cell = node(3, Some(2), AccessRole::Cell);
        cell.name = Some("Bolts".into());
        cell.position.col_index = Some(1);
        let mut tree_item = node(4, None, AccessRole::TreeItem);
        tree_item.name = Some("src".into());
        tree_item.position = AccessPosition {
            level: Some(2),
            pos_in_set: Some(3),
            set_size: Some(7),
            ..AccessPosition::default()
        };
        let tree = AccessTree {
            nodes: vec![table, row, cell, tree_item],
            focus: None,
        };
        let before_hash = tree.content_hash();
        let text = tree.to_text();
        assert_eq!(
            text,
            "Table \"Inventory\" rows 500 cols 3 @ 10,20 30x40\n  \
             Row row 42 @ 10,20 30x40\n    \
             Cell \"Bolts\" col 1 @ 10,20 30x40\n\
             TreeItem \"src\" level 2 3/7 @ 10,20 30x40\n"
        );
        let mut shifted = tree;
        shifted.nodes[1].position.row_index = Some(43);
        assert_ne!(before_hash, shifted.content_hash());
    }

    #[test]
    fn a_tree_that_says_the_same_hashes_the_same_and_any_change_does_not() {
        let tree = AccessTree {
            nodes: vec![slider(0.5)],
            focus: None,
        };
        assert_eq!(tree.content_hash(), tree.clone().content_hash());
        let mut moved = tree.clone();
        moved.nodes[0].bounds.x += 1.0;
        let mut valued = tree.clone();
        valued.nodes[0].value = slider(0.75).value;
        let mut focused = tree.clone();
        focused.focus = Some(AccessId(3));
        for changed in [moved, valued, focused] {
            assert_ne!(tree.content_hash(), changed.content_hash());
        }
    }

    #[test]
    fn begin_build_counts_and_empties() {
        let mut tree = AccessTree {
            nodes: vec![node(1, None, AccessRole::Label)],
            focus: Some(AccessId(1)),
        };
        let before = builds();
        tree.begin_build();
        assert!(tree.nodes.is_empty() && tree.focus.is_none());
        assert!(builds() > before);
    }

    #[test]
    fn a_press_is_a_tap_at_the_centre_and_only_where_pressing_is_allowed() {
        let mut button = node(1, None, AccessRole::Button);
        button.actions.insert(AccessActions::PRESS);
        let label = node(2, None, AccessRole::Label);
        let tree = AccessTree {
            nodes: vec![button, label],
            focus: None,
        };
        let press = |id| {
            AccessRequest {
                target: AccessId(id),
                action: AccessAction::Press,
            }
            .to_events(&tree, 7)
        };
        let events = press(1);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::Tap);
        assert_eq!(events[0].pos, (25.0, 40.0));
        assert_eq!(events[0].time_ms, 7);
        assert!(press(2).is_empty(), "a label does not allow a press");
        assert!(press(9).is_empty(), "a node that is gone does nothing");
    }

    #[test]
    fn a_request_made_of_a_surfaces_tree_becomes_events_of_that_surface() {
        let mut button = node(1, None, AccessRole::Button);
        button.actions.insert(AccessActions::PRESS);
        let tree = AccessTree {
            nodes: vec![button],
            focus: None,
        };
        let request = AccessRequest {
            target: AccessId(1),
            action: AccessAction::Press,
        };
        let on_main = request.to_events(&tree, 7);
        assert_eq!(on_main.len(), 1);
        assert!(on_main.iter().all(|e| e.surface == crate::SurfaceId::MAIN));
        let second = crate::SurfaceId::new(2);
        let on_second = request.to_events_on(second, &tree, 7);
        assert_eq!(on_second.len(), on_main.len());
        assert!(on_second.iter().all(|e| e.surface == second));
    }

    #[test]
    fn setting_a_number_changes_the_slider_at_its_centre_inside_its_range() {
        let tree = AccessTree {
            nodes: vec![slider(0.5)],
            focus: None,
        };
        let set = |v| {
            AccessRequest {
                target: AccessId(3),
                action: AccessAction::SetNumber(v),
            }
            .to_events(&tree, 0)
        };
        let events = set(0.8);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::Change);
        assert_eq!(events[0].pos, (25.0, 40.0), "where the router looks");
        assert_eq!(events[0].payload, Some(InputPayload::Number(0.8)));
        assert_eq!(set(7.0)[0].payload, Some(InputPayload::Number(1.0)));
        assert_eq!(set(-1.0)[0].payload, Some(InputPayload::Number(0.0)));
    }

    #[test]
    fn increment_and_decrement_move_one_declared_step_and_stop_at_the_ends() {
        let tree = AccessTree {
            nodes: vec![slider(0.9)],
            focus: None,
        };
        let go = |action| {
            AccessRequest {
                target: AccessId(3),
                action,
            }
            .to_events(&tree, 0)
        };
        assert_eq!(
            go(AccessAction::Increment)[0].payload,
            Some(InputPayload::Number(1.0))
        );
        assert_eq!(
            go(AccessAction::Decrement)[0].payload,
            Some(InputPayload::Number(0.65))
        );
    }

    #[test]
    fn a_focus_request_names_its_element_and_needs_a_focusable_node() {
        let field = node(5, None, AccessRole::TextInput);
        let tree = |actions: AccessActions| {
            let mut n = field.clone();
            n.actions = actions;
            AccessTree {
                nodes: vec![n],
                focus: None,
            }
        };
        let request = AccessRequest {
            target: AccessId(5),
            action: AccessAction::Focus,
        };
        let events = request.to_events(&tree(AccessActions::FOCUS), 0);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::AccessFocus);
        assert_eq!(events[0].payload, Some(InputPayload::Element(5)));
        assert_eq!(
            request.to_events(&tree(AccessActions::empty()), 0),
            Vec::new()
        );
    }

    #[test]
    fn setting_text_changes_the_field_at_its_centre() {
        let mut field = node(5, None, AccessRole::TextInput);
        field.actions.insert(AccessActions::FOCUS);
        field.actions.insert(AccessActions::SET_VALUE);
        let tree = AccessTree {
            nodes: vec![field],
            focus: None,
        };
        let events = AccessRequest {
            target: AccessId(5),
            action: AccessAction::SetText("hi".into()),
        }
        .to_events(&tree, 0);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::Change);
        assert_eq!(events[0].payload, Some(InputPayload::Str("hi".into())));
    }

    #[test]
    fn scrolling_into_view_carries_the_node_and_where_it_is() {
        let mut item = node(6, None, AccessRole::Label);
        item.actions.insert(AccessActions::SCROLL_INTO_VIEW);
        let tree = AccessTree {
            nodes: vec![item],
            focus: None,
        };
        let events = AccessRequest {
            target: AccessId(6),
            action: AccessAction::ScrollIntoView,
        }
        .to_events(&tree, 0);
        assert_eq!(events[0].kind, EventKind::AccessScrollIntoView);
        assert_eq!(events[0].pos, (10.0, 20.0));
        assert_eq!(events[0].delta, (30.0, 40.0));
        assert_eq!(events[0].payload, Some(InputPayload::Element(6)));
    }

    /// A frame that never asked for a tree holds none and has allocated none;
    /// one that did reuses the storage on the frame after it.
    #[test]
    fn a_frame_holds_a_tree_only_when_one_was_built_and_keeps_its_storage() {
        let mut frame = crate::frame::RenderFrame::new();
        assert!(!frame.access_wanted());
        assert!(frame.access().is_none());
        assert_eq!(frame.access_capacity(), 0);

        frame.set_access_wanted(true);
        frame
            .begin_access()
            .nodes
            .push(node(1, None, AccessRole::Label));
        assert_eq!(frame.access().map(|t| t.nodes.len()), Some(1));
        let capacity = frame.access_capacity();
        assert!(capacity >= 1);

        frame.clear();
        assert!(!frame.access_wanted() && frame.access().is_none());
        assert_eq!(frame.access_capacity(), capacity, "kept for the next build");
        assert_eq!(frame.begin_access().nodes.len(), 0);
    }

    #[test]
    fn flags_and_actions_are_sets() {
        let mut flags = AccessFlags::empty();
        assert!(flags.is_empty());
        flags.insert(AccessFlags::CHECKED);
        flags.insert(AccessFlags::DISABLED);
        assert!(flags.contains(AccessFlags::CHECKED));
        assert!(!flags.contains(AccessFlags::FOCUSED));
        let mut both = AccessActions::empty();
        both.insert(AccessActions::PRESS);
        both.insert(AccessActions::FOCUS);
        assert!(both.contains(AccessActions::PRESS));
        assert!(!both.contains(AccessActions::SET_VALUE));
    }

    #[test]
    #[allow(
        clippy::float_cmp,
        reason = "the numbers were written into the builder and read back unchanged"
    )]
    fn a_native_description_builds_up_what_a_reader_is_told() {
        let bar = NativeAccessible::new(AccessRole::Image).with_label("bar 1");
        let chart = NativeAccessible::new(AccessRole::Image)
            .with_label("Sales")
            .with_description("this week")
            .with_range(40.0, 0.0, 100.0, Some(5.0))
            .with_flag(AccessFlags::FOCUSABLE)
            .with_action(AccessActions::PRESS)
            .with_child(Rect::new(0.0, 0.0, 10.0, 20.0), bar);
        assert_eq!(chart.role(), AccessRole::Image);
        assert_eq!(chart.name(), Some("Sales"));
        assert_eq!(chart.description(), Some("this week"));
        assert!(matches!(
            chart.value(),
            Some(AccessValue::Number { value, min, max, step })
                if *value == 40.0 && *min == 0.0 && *max == 100.0 && *step == Some(5.0)
        ));
        assert!(chart.flags().contains(AccessFlags::FOCUSABLE));
        assert!(chart.actions().contains(AccessActions::PRESS));
        assert_eq!(chart.children().len(), 1);
        assert_eq!(chart.children()[0].node.name(), Some("bar 1"));
        assert_eq!(chart.children()[0].bounds, Rect::new(0.0, 0.0, 10.0, 20.0));
    }

    #[test]
    fn an_action_on_a_foreign_node_goes_back_to_its_view_whole() {
        let mut described = node(1, None, AccessRole::Image);
        described.foreign = Some(AccessForeign::Native(3));
        let tree = AccessTree {
            nodes: vec![described],
            focus: None,
        };
        let events = AccessRequest {
            target: AccessId(1),
            action: AccessAction::Press,
        }
        .to_events(&tree, 5);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::AccessAction);
        assert_eq!(events[0].time_ms, 5);
        assert_eq!(
            events[0].payload,
            Some(InputPayload::Access {
                element: 1,
                action: AccessAction::Press,
            })
        );
    }

    #[test]
    fn the_dump_says_which_node_is_a_platform_view() {
        let mut platform = node(2, None, AccessRole::Group);
        platform.name = Some("page".into());
        platform.foreign = Some(AccessForeign::Platform(
            crate::render::platform::PlatformViewId::new(7),
        ));
        let tree = AccessTree {
            nodes: vec![platform],
            focus: None,
        };
        assert_eq!(
            tree.to_text(),
            "platform view Group \"page\" @ 10,20 30x40\n"
        );
    }
}
