//! Resolve SVG handles once at build time. Dynamic choices only select a
//! resident field from the manifest's closed set.
use super::{Bindings, Failure, Kind, Lower, VectorSource, layout::Role};
use crate::{
    Span,
    parser::ast::{ElementNode, Expr, StrPart},
    vector::generate::GRID_SIZE,
};
use byard_core::encoder::vector_msdf::{ATLAS_LAYERS, ATLAS_SIZE};

impl<'a> Lower<'a> {
    fn icon_slot(&mut self, path: &'a str, span: Span) -> Result<usize, Failure> {
        let slot = *self.vector_slots.entry(path).or_insert_with(|| {
            self.vectors.push(VectorSource::Asset(path, span));
            self.vectors.len() - 1
        });
        if slot >= ((ATLAS_SIZE / GRID_SIZE).pow(2) * ATLAS_LAYERS) as usize {
            return Err((span, "too many distinct vector icons for the native atlas"));
        }
        Ok(slot)
    }

    pub(super) fn vector_icon(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let error = (
            el.span,
            "expected a single SVG path without anchors, children or actions",
        );
        let [arg] = el.content.as_slice() else {
            return Err(error);
        };
        if arg.bind
            || arg.name.is_some()
            || el.action.is_some()
            || el.anchor_name.is_some()
            || !el.children.is_empty()
        {
            return Err(error);
        }
        let parts = self.parts_of(el, &el.attrs.iter().collect::<Vec<_>>(), None, env)?;
        let props = self.props_in(&parts.rest, &parts.states, Role::Drawn, el, env)?;
        let node = if let Expr::StrLit(text, _) = &arg.value
            && let [StrPart::Text(path)] = text.as_slice()
        {
            let slot = self.icon_slot(path, el.span)?;
            props.sent(|props|format!("send(Node::Vector {{ slot: {slot}, path: {path:?}, field: VECTOR_{slot}, props: {props} }});"))
        } else {
            if self.includes.is_empty() {
                return Err((
                    el.span,
                    "dynamic VectorIcon requires [assets.vectors] include",
                ));
            }
            if !self.dynamic_vectors {
                for path in self.includes {
                    self.icon_slot(path, el.span)?;
                }
                self.dynamic_vectors = true;
            }
            let value = self.expressions.compile_in(&arg.value, &env.values, None)?;
            if value.optional || value.kind != Kind::Str {
                return Err((arg.value.span(), "expected a string vector handle"));
            }
            let code = self.expressions.code(value);
            props.sent(|props|format!("{{let(slot,path,field)=byld_vector(&({code}));send(Node::Vector{{slot,path,field,props:{props}}});}}"))
        };
        let visit = &mut self.scopes[self.cur_scope].visit_body;
        visit.push_str(&parts.before);
        visit.push_str(&node);
        Ok(())
    }
}
