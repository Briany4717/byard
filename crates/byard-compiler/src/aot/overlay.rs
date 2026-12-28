//! `Overlay`: a layer over the window. The host lays it out apart, paints it last
//! and gives it what the person does there.

use std::fmt::Write as _;

use super::layout::{prop, token};
use super::{Bindings, Failure, Lower};
use crate::parser::ast::{Attr, ElementNode, Member};

/// Where something is put directly in a layer.
pub(super) const ANCHOR: &str = "
/// The side of the window, or the middle of it, something in a layer is put at.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    /// In the middle.
    Center,
    /// In the middle of the top.
    Top,
    /// In the middle of the bottom.
    Bottom,
    /// Halfway down, where a line begins.
    Start,
    /// Halfway down, where a line ends.
    End,
}
";

impl<'a> Lower<'a> {
    /// A layer, and what is in it.
    pub(super) fn overlay(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        if !el.content.is_empty() || el.anchor_name.is_some() || el.action.is_some() {
            return Err((
                el.span,
                "expected an Overlay without content, action or name",
            ));
        }
        if let Some(Member::Measure { span, .. }) =
            (el.children.iter()).find(|child| matches!(child, Member::Measure { .. }))
        {
            return Err((*span, "an Overlay is not measured in native views"));
        }
        let parts = self.parts(el, env)?;
        if !parts.states.is_empty() {
            return Err((el.span, "an Overlay has no states in native views"));
        }
        let (mut modal, mut outside, mut scrim) = ("true".to_owned(), None, "None".to_owned());
        let mut effects = Vec::new();
        for attr in parts.rest {
            match attr.name.as_str() {
                "cursor" => effects.push(("cursor", self.cursor_keyword(prop(attr)?, env)?)),
                "modal" => modal = self.compile_bool_prop(attr, env)?,
                "dismiss_on_outside" => outside = Some(self.compile_bool_prop(attr, env)?),
                "scrim" => {
                    let color = self.packed(prop(attr)?, None, env)?;
                    scrim = format!("Some(byld_color({color}))");
                }
                _ => return Err((attr.span, "native views do not have this of an Overlay yet")),
            }
        }
        let outside = outside.unwrap_or_else(|| "_modal".to_owned());
        let visit = &mut self.scopes[self.cur_scope].visit_body;
        visit.push_str(&parts.before);
        visit.push_str(&super::effects::sent(effects));
        let _ = write!(
            visit,
            "{{ let _modal = {modal};\nsend(Node::Overlay {{ modal: _modal, outside: {outside}, scrim: {scrim} }}); }}\n\
             send(Node::Open {{ props: &Props::DEFAULT }});\n"
        );
        for child in &el.children {
            self.member(child, env)?;
        }
        let visit = &mut self.scopes[self.cur_scope].visit_body;
        visit.push_str("send(Node::Close);\n");
        Ok(())
    }

    /// The node that says where a container written with `attrs` is put in a layer,
    /// which is taken out of them. Anywhere else it says nothing.
    pub(super) fn anchor(attrs: &mut Vec<&'a Attr>) -> Result<String, Failure> {
        let mut node = String::new();
        for attr in attrs.iter().filter(|attr| attr.name.as_str() == "anchor") {
            let side = match token(prop(attr)?) {
                Some("center") => "Center",
                Some("top") => "Top",
                Some("bottom") => "Bottom",
                Some("start") => "Start",
                Some("end") => "End",
                _ => {
                    return Err((
                        attr.span,
                        "native views put something in an Overlay at `center`, `top`, `bottom`, `start` or `end`",
                    ));
                }
            };
            node = format!("send(Node::Anchor(Anchor::{side}));\n");
        }
        attrs.retain(|attr| attr.name.as_str() != "anchor");
        Ok(node)
    }
}
