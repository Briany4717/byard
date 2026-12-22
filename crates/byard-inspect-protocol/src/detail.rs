//! An element's layout and resolved style, and what picking found (RFC-0077
//! §3, §4). Since 1.1.

use serde::{Deserialize, Serialize};

use crate::tree::Span;

/// The answer to `watch element`: one element's layout and the style it
/// resolved to, sent once and again whenever either changes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ElementInfo {
    /// The `watch` this answers, on the first one sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// The element, by handle.
    pub handle: u32,
    /// What the layout engine was given and worked out.
    pub layout: LayoutInfo,
    /// Each property that applies, in the order the resolve applied them.
    pub style: Vec<StyleValue>,
    /// The interaction states it is in now: `hover`, `pressed`, `focused`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<String>,
}

/// An element's layout. Lengths are logical pixels; sides are `[top, right,
/// bottom, left]`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LayoutInfo {
    /// The inputs that differ from the layout engine's defaults, as `[name,
    /// value]`: `direction`, `grow`, `basis`, `width`, `padding`, `gap`.
    pub inputs: Vec<(String, String)>,
    /// Where it sits in its parent.
    pub location: [f32; 2],
    /// The size it took.
    pub size: [f32; 2],
    /// The size of what it holds.
    pub content: [f32; 2],
    /// Its padding, resolved.
    pub padding: [f32; 4],
    /// Its border, resolved.
    pub border: [f32; 4],
    /// Its margin, resolved.
    pub margin: [f32; 4],
}

/// One property of a resolved style, and where it came from (RFC-0016's
/// tiers).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StyleValue {
    /// The property: `bg`, `p`, `color`.
    pub name: String,
    /// Its value, as text.
    pub value: String,
    /// `theme`, `style` (a spread style), `state` (an active `on` block) or
    /// `inline`.
    pub tier: String,
    /// For `state`, the block's states (`hover`, `focused+hover`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Where the value is written; none for a theme default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
}

/// What picking found under the pointer in the app's window.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Picked {
    /// The topmost element under the pointer, by handle; `0` for none.
    pub handle: u32,
    /// Its rect, `[x, y, width, height]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<[f32; 4]>,
    /// Whether the pointer pressed there, which picks it and ends picking.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub press: bool,
    /// Whether picking ended without a pick (`Escape` in the app's window).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::ServerMessage;

    #[test]
    fn an_element_reads_back_and_leaves_out_what_it_lacks() {
        let info = ElementInfo {
            id: Some(4),
            handle: 17,
            layout: LayoutInfo {
                inputs: vec![("direction".into(), "column".into())],
                size: [120.0, 40.0],
                ..LayoutInfo::default()
            },
            style: vec![StyleValue {
                name: "bg".into(),
                value: "#FFFFFF".into(),
                tier: "state".into(),
                state: Some("hover".into()),
                span: Some(Span {
                    file: 0,
                    start: 10,
                    end: 20,
                }),
            }],
            states: vec!["hover".into()],
        };
        let json = serde_json::to_string(&ServerMessage::Element(info.clone())).unwrap();
        assert!(
            json.starts_with(r#"{"t":"element","id":4,"handle":17,"#),
            "{json}"
        );
        assert!(
            json.contains(r#""inputs":[["direction","column"]]"#),
            "{json}"
        );
        let back: ServerMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ServerMessage::Element(info));
        let picked = Picked {
            handle: 3,
            ..Picked::default()
        };
        assert_eq!(
            serde_json::to_string(&ServerMessage::Picked(picked)).unwrap(),
            r#"{"t":"picked","handle":3}"#
        );
    }
}
