//! What an author writes about an element for a reader (RFC-0052 §1,
//! RFC-0066), laid over what the element says by itself.

use super::{AccessFlags, AccessLive, AccessNode, AccessPosition, AccessRole, AccessValue};

/// Which of Space and Enter presses a focused element (RFC-0052 §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivationKeys {
    /// Both: a button.
    Both,
    /// Space only: a checkbox, a radio button.
    Space,
    /// Enter only: a link.
    Enter,
}

impl ActivationKeys {
    /// The keys that press an element of `role`.
    #[must_use]
    pub const fn of(role: Option<AccessRole>) -> Self {
        match role {
            Some(AccessRole::Link) => Self::Enter,
            Some(AccessRole::CheckBox | AccessRole::RadioButton) => Self::Space,
            _ => Self::Both,
        }
    }

    /// Whether `key` is one of them: "Space" or "Enter", however the platform
    /// spells them.
    #[must_use]
    pub fn has(self, key: &str) -> bool {
        match self {
            Self::Both => true,
            Self::Space => key != "Enter",
            Self::Enter => key == "Enter",
        }
    }
}

impl AccessRole {
    /// Whether a role puts an element with a `tap` into the Tab order
    /// (RFC-0052 §2).
    #[must_use]
    pub const fn takes_focus(self) -> bool {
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
                // RFC-0067: a cell of a grid is pressed and reached as a tab is.
                | Self::GridCell
                | Self::ColumnHeader
                | Self::RowHeader
                | Self::Cell
                | Self::TreeItem
                // A list item you can tap opens something, as a row in a
                // settings list does; one without a `tap` stays out, like the
                // others.
                | Self::ListItem
        )
    }
}

/// The `a11y_*` attributes of an element, each only when it is written.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Declared {
    /// `a11y_description`.
    pub description: Option<String>,
    /// `a11y_value`.
    pub value: Option<String>,
    /// `a11y_checked`.
    pub checked: Option<bool>,
    /// `a11y_mixed`.
    pub mixed: bool,
    /// `a11y_selected`.
    pub selected: bool,
    /// `a11y_expanded`.
    pub expanded: Option<bool>,
    /// `a11y_disabled`.
    pub disabled: bool,
    /// `a11y_live`.
    pub live: Option<AccessLive>,
    /// `a11y_value_min`, `a11y_value_max` and `a11y_value_step`.
    pub range: [Option<f64>; 3],
    /// `a11y_set_size`, `a11y_pos_in_set`, `a11y_level`, `a11y_row_count`,
    /// `a11y_col_count`, `a11y_row_index` and `a11y_col_index`.
    pub position: AccessPosition,
}

impl AccessNode {
    /// Lays what an author wrote over what the element's own kind already
    /// said.
    ///
    /// `built_in` is whether the element is a control that reports its own
    /// state; a switch it names has no state of its own to default to, so an
    /// author's switch with no `a11y_checked` is off.
    pub fn declare(&mut self, said: Declared, built_in: bool) {
        if let Some(text) = said.description.filter(|text| !text.is_empty()) {
            self.description = Some(text);
        }
        // One that is only called a slider or a field reports what an empty one
        // does until it says more.
        if !built_in && self.value.is_none() {
            self.value = match self.role {
                AccessRole::Slider => Some(AccessValue::Number {
                    value: 0.0,
                    min: 0.0,
                    max: 1.0,
                    step: None,
                }),
                AccessRole::TextInput => Some(AccessValue::Text(String::new())),
                _ => None,
            };
        }
        if let Some(text) = said.value {
            self.value = Some(AccessValue::Text(text));
        }
        // A built-in switch called something else is a state, not a value.
        if self.role != AccessRole::Switch
            && let Some(AccessValue::Toggled(on)) = self.value
        {
            self.value = None;
            if on {
                self.flags.insert(AccessFlags::CHECKED);
            }
        }
        match (self.role, said.checked) {
            (AccessRole::Switch, Some(on)) => self.value = Some(AccessValue::Toggled(on)),
            (AccessRole::Switch, None) if !built_in && self.value.is_none() => {
                self.value = Some(AccessValue::Toggled(false));
            }
            (_, Some(true)) => self.flags.insert(AccessFlags::CHECKED),
            _ => {}
        }
        for (flag, is) in [
            (AccessFlags::MIXED, said.mixed),
            (AccessFlags::SELECTED, said.selected),
            (AccessFlags::EXPANDED, said.expanded == Some(true)),
            (AccessFlags::COLLAPSED, said.expanded == Some(false)),
            (AccessFlags::DISABLED, said.disabled),
        ] {
            if is {
                self.flags.insert(flag);
            }
        }
        if let Some(live) = said.live {
            self.live = live;
        }
        self.position.merge(said.position);
        self.declare_range(said.range);
    }

    /// The range of a value (RFC-0066 §4).
    fn declare_range(&mut self, [min, max, step]: [Option<f64>; 3]) {
        let ranged = matches!(
            self.role,
            AccessRole::Slider | AccessRole::ProgressBar | AccessRole::SpinButton
        );
        if !ranged || (min.is_none() && max.is_none() && step.is_none()) {
            return;
        }
        // The number the element reports: its own, when a built-in control
        // reported one; else the text of `a11y_value`.
        let (value, was_min, was_max, was_step) = match &self.value {
            Some(AccessValue::Number {
                value,
                min,
                max,
                step,
            }) => (Some(*value), Some(*min), Some(*max), *step),
            Some(AccessValue::Text(text)) => (text.trim().parse::<f64>().ok(), None, None, None),
            _ => (None, None, None, None),
        };
        let min = min.or(was_min).unwrap_or(0.0);
        let max = max.or(was_max).unwrap_or(1.0);
        self.value = Some(AccessValue::Number {
            value: value.unwrap_or(min),
            min,
            max,
            step: step.or(was_step),
        });
    }
}
