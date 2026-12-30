//! `Overlay`: a layer over the window. The host lays it out apart, paints it last
//! and gives it what the person does there.

use std::fmt::Write as _;

use super::layout::{prop, token};
use super::{AnchorEntry, Bindings, Failure, Lower, ScopeKind};
use crate::parser::ast::{Attr, AttrKind, ElementNode, Expr, Member, StrPart};
use crate::symbol::Symbol;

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
/// Side of an anchor element an overlay child sits on.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorEdge {
    /// Above the anchor.
    Above,
    /// Below the anchor.
    Below,
    /// Before (left of) the anchor.
    Before,
    /// After (right of) the anchor.
    After,
}
/// Cross-axis alignment relative to an anchor element.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorAlign {
    /// Near edge alignment.
    Start,
    /// Center alignment.
    Center,
    /// Far edge alignment.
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
                // In single-window native apps, `popup: true` overlays remain drawn
                // inside the window against their anchor.
                "popup" => {
                    let _ = self.compile_bool_prop(attr, env)?;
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

    fn anchor_scope(&self) -> usize {
        // A sibling overlay can refer to a conditionally mounted anchor.
        // Branch tokens are local to their block. The enclosing row or
        // navigation case still separates repeated instances.
        let mut cur = self.cur_scope;
        while matches!(self.scopes[cur].kind, ScopeKind::Branch) {
            cur = self.scopes[cur].parent.unwrap_or(0);
        }
        cur
    }

    fn anchor_id_expr(&self, id: usize) -> String {
        let cur = self.anchor_scope();
        match self.scopes[cur].kind {
            ScopeKind::Root => format!("{id}"),
            ScopeKind::Row { .. } => format!("{id} + _tok_{cur} * ANCHOR_COUNT"),
            ScopeKind::Branch | ScopeKind::NavCase { .. } => {
                format!("{id} + _s{cur}.token * ANCHOR_COUNT")
            }
        }
    }

    pub(super) fn register_anchor(
        &mut self,
        el: &'a ElementNode,
        target: Option<&str>,
        enabled: &str,
    ) {
        // The component and its caller may name the same physical node.
        // Use a single layout ID, but resolve state reads in each lexical scope.
        let mut aliases = self.anchor_aliases(el).to_vec();
        if let Some(name) = el.anchor_name.as_ref() {
            aliases.push((self.stack.len(), name));
        }
        let scope = self.anchor_scope();
        let mut shared = aliases.iter().find_map(|&(depth, name)| {
            let reads = self.anchor_reads.get_mut(depth - 1)?;
            let i = reads
                .layout
                .iter()
                .position(|(key, _, owner, _)| key == name && *owner == scope)?;
            Some(reads.layout.swap_remove(i).3)
        });
        for (at, (depth, name)) in aliases.into_iter().enumerate() {
            let forward = self
                .anchor_reads
                .get_mut(depth - 1)
                .filter(|reads| reads.scope == self.cur_scope)
                .and_then(|reads| {
                    let i = reads.pending.iter().position(|(key, _, _)| key == name)?;
                    Some((reads.pending.swap_remove(i).2, reads.start))
                });
            let id = forward.map_or_else(
                || {
                    let next = self.model.anchor_count;
                    self.model.anchor_count += 1;
                    next
                },
                |(id, _)| id,
            );
            let id_expr = self.anchor_id_expr(*shared.get_or_insert(id));
            let on_var = format!("_anchor_on_{id}");
            let visit = &mut self.scopes[self.cur_scope].visit_body;
            let sample = if let Some(target) = target {
                self.touched = true;
                format!(
                    "let {on_var} = _rvars.touch.on({target}, {enabled}, &_rvars.focus_path);\n"
                )
            } else {
                format!("let {on_var} = [false; 7];\n")
            };
            if let Some((_, start)) = forward {
                visit.insert_str(start, &sample);
            } else {
                visit.push_str(&sample);
            }
            if at == 0 {
                let _ = writeln!(visit, "send(Node::AnchorName({id_expr}));");
            }
            self.anchors.push(AnchorEntry {
                depth,
                name,
                id_expr,
                on_var: Some(on_var),
            });
        }
    }

    pub(super) fn end_anchor_branch(&mut self, start: usize) {
        // Only the layout ID survives. The sampled interaction states
        // are local variables in the generated branch.
        for entry in &mut self.anchors[start..] {
            entry.on_var = None;
        }
    }

    pub(super) fn lookup_anchor(&self, name: &Symbol) -> Option<&AnchorEntry<'a>> {
        let depth = self.stack.len();
        self.anchors
            .iter()
            .rev()
            .find(|entry| entry.depth == depth && entry.name == name)
    }

    fn layout_anchor(&mut self, name: &Symbol, span: crate::Span) -> Result<String, Failure> {
        if let Some(entry) = self.lookup_anchor(name) {
            return Ok(entry.id_expr.clone());
        }
        let scope = self.anchor_scope();
        let reads = self
            .anchor_reads
            .last_mut()
            .ok_or((span, "anchor requires a view"))?;
        let id = if let Some((_, _, _, id)) = reads
            .layout
            .iter()
            .find(|(key, _, owner, _)| key == name && *owner == scope)
        {
            *id
        } else {
            let id = self.model.anchor_count;
            self.model.anchor_count += 1;
            reads
                .layout
                .push((Symbol::intern(name.as_str()), span, scope, id));
            id
        };
        Ok(self.anchor_id_expr(id))
    }

    fn resolve_anchor_expr(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        match expr {
            Expr::Ident(name, span) => self.layout_anchor(name, *span),
            Expr::StrLit(parts, span) => match parts.as_slice() {
                [StrPart::Text(text)] => {
                    let sym = Symbol::intern(text);
                    self.layout_anchor(&sym, *span)
                }
                _ => Err((*span, "expected a literal anchor name in anchor_to")),
            },
            Expr::Ternary {
                cond, then, els, ..
            } => {
                let test = self.expressions.compile_in(cond, &env.values, None)?;
                if test.kind != super::expr::Kind::Bool || test.optional {
                    return Err((cond.span(), "expected a Boolean condition in anchor_to"));
                }
                let test_code = self.expressions.code(test).to_owned();
                let then_id = self.resolve_anchor_expr(then, env)?;
                let els_id = self.resolve_anchor_expr(els, env)?;
                Ok(format!(
                    "(if {test_code} {{ {then_id} }} else {{ {els_id} }})"
                ))
            }
            _ => Err((
                expr.span(),
                "expected an anchor name or conditional anchor in anchor_to",
            )),
        }
    }

    fn match_width_anchor(expr: &'a Expr) -> Option<Symbol> {
        let Expr::Call { callee, args, .. } = expr else {
            return None;
        };
        let Expr::Ident(name, _) = callee.as_ref() else {
            return None;
        };
        if name.as_str() != "match" {
            return None;
        }
        match args.as_slice() {
            [arg] => match &arg.value {
                Expr::Ident(target, _) => Some(target.clone()),
                Expr::StrLit(parts, _) => match parts.as_slice() {
                    [StrPart::Text(text)] => Some(Symbol::intern(text)),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    /// Lowers `anchor_to` and its companion attributes on a container inside an
    /// `Overlay`, removing them from `attrs`.
    pub(super) fn anchor_to(
        &mut self,
        _el: &'a ElementNode,
        attrs: &mut Vec<&'a Attr>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        if let Some(i) = attrs.iter().position(|attr| attr.name.as_str() == "at") {
            let attr = attrs.remove(i);
            if attrs.iter().any(|a| a.name.as_str() == "anchor_to") {
                return Err((attr.span, "at and anchor_to cannot be combined"));
            }
            let Expr::Tuple(pair, _) = prop(attr)? else {
                return Err((attr.span, "expected viewport coordinates"));
            };
            let [x, y] = pair.as_slice() else {
                return Err((attr.span, "expected viewport coordinates"));
            };
            let x = self.number(&x.value, env)?;
            let y = self.number(&y.value, env)?;
            return Ok(format!("send(Node::AnchorPoint({x},{y}));\n"));
        }
        let Some(to_attr) = attrs
            .iter()
            .find(|attr| attr.name.as_str() == "anchor_to")
            .copied()
        else {
            return Ok(String::new());
        };
        let to_expr = self.resolve_anchor_expr(prop(to_attr)?, env)?;
        let mut edge = "Below";
        let mut align = "Start";
        let mut gap = "0.0_f32".to_owned();
        let mut flip = "true".to_owned();
        let mut match_width = "None".to_owned();
        let mut dismiss = "None".to_owned();
        let mut strip_width = false;

        for attr in attrs.iter().copied() {
            match (&attr.kind, attr.name.as_str()) {
                (AttrKind::Prop { .. }, "anchor_edge") => {
                    edge = match token(prop(attr)?) {
                        Some("above") => "Above",
                        Some("below") => "Below",
                        Some("before") => "Before",
                        Some("after") => "After",
                        _ => {
                            return Err((
                                attr.span,
                                "anchor_edge must be `above`, `below`, `before` or `after`",
                            ));
                        }
                    };
                }
                (AttrKind::Prop { .. }, "anchor_align") => {
                    align = match token(prop(attr)?) {
                        Some("start") => "Start",
                        Some("center") => "Center",
                        Some("end") => "End",
                        _ => {
                            return Err((
                                attr.span,
                                "anchor_align must be `start`, `center` or `end`",
                            ));
                        }
                    };
                }
                (AttrKind::Prop { .. }, "anchor_gap") => {
                    let val = self.compile_f64_prop(attr, env)?;
                    gap = format!("(({val}) as f32)");
                }
                (AttrKind::Prop { .. }, "anchor_flip") => {
                    flip = self.compile_bool_prop(attr, env)?;
                }
                (AttrKind::Prop { value }, "width") => {
                    if let Some(target_name) = Self::match_width_anchor(value) {
                        let id = self.layout_anchor(&target_name, attr.span)?;
                        match_width = format!("Some({id})");
                        strip_width = true;
                    }
                }
                (AttrKind::Event { action, payload }, "dismiss") => {
                    if payload.is_some() {
                        return Err((attr.span, "dismiss event gives no value"));
                    }
                    let body = self.action(action, env, 0)?;
                    let code = self.build_action_code(&body, env);
                    let number = self.action_id_expr(self.model.actions.len());
                    self.model.actions.push(code);
                    dismiss = format!("Some({number})");
                }
                _ => {}
            }
        }

        attrs.retain(|attr| {
            let name = attr.name.as_str();
            if matches!(
                name,
                "anchor_to" | "anchor_edge" | "anchor_align" | "anchor_gap" | "anchor_flip"
            ) {
                return false;
            }
            if name == "dismiss" && matches!(attr.kind, AttrKind::Event { .. }) {
                return false;
            }
            if name == "width" && strip_width {
                return false;
            }
            true
        });

        Ok(format!(
            "send(Node::AnchorTo {{ to: {to_expr}, edge: AnchorEdge::{edge}, align: AnchorAlign::{align}, gap: {gap}, flip: {flip}, match_width: {match_width}, dismiss: {dismiss} }});\n"
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::aot::compile;
    use crate::edition::Edition;
    use crate::interp::theme::Theme;
    use crate::resolve::{PackageProvider, SourceFile, resolve_program_in};

    fn compile_result(source: &str) -> Result<String, String> {
        struct NoPackages;
        impl PackageProvider for NoPackages {
            fn package_files(
                &mut self,
                _dependent: &str,
                _package: &str,
            ) -> Result<Vec<SourceFile>, String> {
                Ok(Vec::new())
            }
        }
        let program = resolve_program_in(
            vec![SourceFile {
                name: "main.byd".to_owned(),
                source: source.to_owned(),
            }],
            &mut NoPackages,
            Edition::BASELINE,
        );
        compile(&program, &Theme::byard_base()).map(|view| view.module())
    }

    #[test]
    fn textfield_anchor_and_remote_focused_selector_compile() {
        let code = compile_result(
            r#"
View Main() {
    var text = ""
    ZStack #[height: 60] {
        TextField #[bind: text, width: 200] as field
        Text("Label") #[color: 0xAAAAAA] {
            on field.focused { color: 0xFFFFFF }
        }
    }
}
"#,
        )
        .expect("should compile");
        assert!(code.contains("const ANCHOR_COUNT: usize = 1;"), "{code}");
        assert!(code.contains("send(Node::AnchorName(0));"), "{code}");
        assert!(
            code.contains("let _anchor_on_0 = _rvars.touch.on(Target::Control(0),"),
            "{code}"
        );
        assert!(code.contains("_anchor_on_0[2]"), "{code}");
    }

    #[test]
    fn anchored_box_with_match_width_and_dismiss_compiles() {
        let code = compile_result(
            r#"
View Main() {
    var query = "bu"
    Column #[gap: 16] {
        TextField #[bind: query, width: 240] as searchField
    }
    when query != "" {
        Overlay #[modal: false] {
            Box #[
                anchor_to: searchField,
                anchor_edge: below,
                anchor_align: start,
                anchor_gap: 6,
                width: match(searchField),
                dismiss => query = "",
            ] {
                Text("Budapest")
            }
        }
    }
}
"#,
        )
        .expect("should compile");
        assert!(code.contains("send(Node::AnchorName(0));"), "{code}");
        assert!(code.contains("send(Node::AnchorTo { to: 0, edge: AnchorEdge::Below, align: AnchorAlign::Start, gap: ") && code.contains("6_i64") && code.contains("flip: true, match_width: Some(0), dismiss: Some("), "{code}");
    }

    #[test]
    fn popup_overlay_on_column_anchor_compiles() {
        let code = compile_result(
            r#"
View Main() {
    Column #[width: 200, height: 40] as field { Text("field") }
    Overlay #[popup: true] {
        Column #[anchor_to: field, anchor_edge: below, width: 200] {
            Text("suggestion")
        }
    }
}
"#,
        )
        .expect("should compile");
        assert!(code.contains("send(Node::AnchorName(0));"), "{code}");
        assert!(
            code.contains(
                "send(Node::AnchorTo { to: 0, edge: AnchorEdge::Below, align: AnchorAlign::Start,"
            ),
            "{code}"
        );
    }

    #[test]
    fn nested_overlay_keeps_caller_slot_anchor() {
        let code = compile_result(
            r#"
View Sheet(content) {
    Column #[p: 6] { content }
}
View Main() {
    var open = true
    var more = true
    Box as file { Text("File") }
    when open {
        Overlay #[modal: false] {
            Column #[anchor_to: file, anchor_edge: below] {
                Sheet {
                    Box as share { Text("Share") }
                }
                when more {
                    Overlay #[modal: false] {
                        Column #[anchor_to: share, anchor_edge: after, anchor_gap: 10] {
                            Text("Mail")
                        }
                    }
                }
            }
        }
    }
}
"#,
        )
        .expect("should compile");
        assert!(code.contains("AnchorEdge::After"), "{code}");
    }

    #[test]
    fn dynamic_negative_anchor_gap_on_column_compiles() {
        let code = compile_result(
            r#"
View Main() {
    var page_h: Float = 100.0
    Column #[width: 200, height: 100] as page { Text("page") }
    Overlay #[modal: false] {
        Box #[
            anchor_to: page,
            anchor_edge: below,
            anchor_align: center,
            anchor_gap: -page_h - 22.0,
        ] {
            Text("dialog")
        }
    }
}
"#,
        )
        .expect("should compile");
        assert!(code.contains("AnchorAlign::Center"), "{code}");
        assert!(code.contains("gap: (("), "{code}");
    }

    #[test]
    fn remote_hover_compiles_and_unknown_targets_are_rejected() {
        let unknown = compile_result(
            r#"
View Main() {
    Overlay #[modal: false] {
        Box #[anchor_to: missing] { Text("x") }
    }
}
"#,
        );
        assert!(unknown.is_err());

        let remote_hover = compile_result(
            r#"
View Main() {
    var text = ""
    TextField #[bind: text] as field
    Text("Label") {
        on field.hover { color: 0xFFFFFF }
    }
}
"#,
        );
        assert!(remote_hover.is_ok(), "{remote_hover:?}");
        let unknown_state = compile_result(
            r#"View Main() { Text("Label") { on missing.hover { color: 0xFFFFFF } } }"#,
        );
        assert!(unknown_state.is_err());
    }
}
