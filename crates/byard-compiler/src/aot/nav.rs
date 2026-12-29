//! Strict lowering for RFC-0026 navigation containers (`NavStack` and `NavHost`),
//! route patterns, `route`/`params` bindings, and navigation actions.

use super::action::write_target;
use super::expr::{Kind, RecordFieldInfo, ValType};
use super::layout::{Role, prop, token};
use super::{Bindings, Failure, Lower, ScopeKind, ScopeNode};
use crate::interp::nav::{NavTransition, RoutePattern, RouteSegment, split_path};
use crate::parser::ast::{Attr, AttrKind, ElementNode, Expr, Member, RouteKind};
use crate::symbol::Symbol;
use std::fmt::Write as _;
use std::sync::LazyLock;

const DEFAULT_MAX_DEPTH: i64 = 10;

fn route_sym() -> &'static Symbol {
    static SYM: LazyLock<Symbol> = LazyLock::new(|| Symbol::intern("route"));
    &SYM
}

pub(super) struct NavCaseMeta {
    pub(super) scope_id: usize,
    pub(super) segments: Vec<String>,
    pub(super) param_count: usize,
    pub(super) route_rec_id: usize,
    pub(super) params_rec_id: usize,
}

pub(super) struct NavContainer {
    pub(super) is_stack: bool,
    pub(super) max_depth: usize,
    /// `(owner_scope, ns_id)` when driven by a writable `var`.
    pub(super) shared: Option<(usize, usize)>,
    /// Whether this stack accepts OS URL intents (`deep_link: true`).
    pub(super) deep_link: bool,
    /// Whether a screen is on its way for a time.
    moves: bool,
    pub(super) cases: Vec<NavCaseMeta>,
}

fn literal_int(expr: &Expr) -> Option<i64> {
    match expr {
        Expr::IntLit(n, _) => Some(*n),
        Expr::Unary {
            op: crate::parser::ast::UnOp::Neg,
            rhs,
            ..
        } => match rhs.as_ref() {
            Expr::IntLit(n, _) => Some(n.wrapping_neg()),
            _ => None,
        },
        _ => None,
    }
}

impl<'a> Lower<'a> {
    /// Whether any navigation container opts into OS URL intents (`deep_link: true`).
    pub(super) fn has_deep_links(&self) -> bool {
        self.navs.iter().any(|n| n.deep_link)
    }
    /// Returns the `(owner_scope, ns_id)` shared navigation slot for a writable
    /// `Str` var identified by `var_code`, allocating one on first use.
    pub(super) fn nav_shared_for(
        &mut self,
        var_code: usize,
        slot_idx: usize,
        owner_scope: usize,
    ) -> (usize, usize) {
        if let Some(&entry) = self.nav_shared_map.get(&var_code) {
            return entry;
        }
        let ns_id = self.next_nav_shared;
        self.next_nav_shared += 1;
        let entry = (owner_scope, ns_id);
        self.nav_shared_map.insert(var_code, entry);
        self.nav_shared_owners.push((owner_scope, ns_id, slot_idx));
        entry
    }

    pub(super) fn nav_shared_for_val(&mut self, val: super::Value) -> Option<(usize, usize)> {
        let &(owner_scope, slot_idx) = self.var_owners.get(&val.code)?;
        Some(self.nav_shared_for(val.code, slot_idx, owner_scope))
    }

    /// Lower a `NavStack` or `NavHost` container and all its `route`/`tab` cases.
    pub(super) fn lower_nav(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        super::leaving::refuse(self.going().is_some(), el.span, super::leaving::SCREENS)?;
        let is_stack = el.name.as_str() == "NavStack";
        let want_kind = if is_stack {
            RouteKind::Route
        } else {
            RouteKind::Tab
        };
        let want_arg = if is_stack { "path" } else { "active" };

        if el.action.is_some() || el.anchor_name.is_some() {
            return Err((
                el.span,
                "navigation containers do not support actions or anchors in native views; remove them",
            ));
        }
        let [arg] = el.content.as_slice() else {
            return Err((
                el.span,
                if is_stack {
                    "NavStack requires a single `path:` argument"
                } else {
                    "NavHost requires a single `active:` argument"
                },
            ));
        };
        if arg.bind || arg.name.as_ref().is_some_and(|n| n.as_str() != want_arg) {
            return Err((
                el.span,
                if is_stack {
                    "NavStack requires a single `path:` argument"
                } else {
                    "NavHost requires a single `active:` argument"
                },
            ));
        }

        let target_val = self.expressions.compile_in(&arg.value, &env.values, None)?;
        if target_val.kind != Kind::Str || (is_stack && target_val.optional) {
            return Err((
                arg.value.span(),
                if is_stack {
                    "NavStack `path` must be a Str expression"
                } else {
                    "NavHost `active` must be a Str expression"
                },
            ));
        }

        // Partition attributes: nav-specific options vs layout/paint props.
        let mut max_depth = DEFAULT_MAX_DEPTH;
        // A stack that is pushed on has a direction, and changing tabs has none.
        let mut how = if is_stack {
            NavTransition::Slide
        } else {
            NavTransition::Fade
        };
        // From the edge, and with two fingers.
        let mut back = [false; 2];
        let mut deep_link = false;
        let mut layout_attrs: Vec<&'a Attr> = Vec::new();
        for attr in &el.attrs {
            let name = attr.name.as_str();
            match &attr.kind {
                AttrKind::Event { .. } => {
                    return Err((
                        attr.span,
                        if name == "route_change" {
                            "`route_change` is not supported in native views; remove `route_change`"
                        } else {
                            "navigation container events are not supported in native views; remove this event handler"
                        },
                    ));
                }
                AttrKind::Spread { .. } => {
                    return Err((
                        attr.span,
                        "spread attributes on navigation containers are not supported in native views; remove this spread",
                    ));
                }
                AttrKind::Prop { .. } => match name {
                    "transition" => {
                        let named = token(prop(attr)?).and_then(NavTransition::from_token);
                        how = named.ok_or((
                            attr.span,
                            "a native view needs the name of the `transition`: slide, slide_up, fade or none",
                        ))?;
                    }
                    "swipe_back" | "gestures" => {
                        let Expr::Ident(word, _) = prop(attr)? else {
                            return Err((
                                attr.span,
                                "write `true` or `false` here in native views",
                            ));
                        };
                        let allowed = match word.as_str() {
                            "true" => is_stack,
                            "false" => false,
                            _ => {
                                return Err((
                                    attr.span,
                                    "write `true` or `false` here in native views",
                                ));
                            }
                        };
                        back[usize::from(name == "gestures")] = allowed;
                    }
                    "deep_link" => {
                        if !is_stack {
                            return Err((
                                attr.span,
                                "`deep_link` is only supported on `NavStack`; remove `deep_link`",
                            ));
                        }
                        let Expr::Ident(word, _) = prop(attr)? else {
                            return Err((
                                attr.span,
                                "write `true` or `false` here in native views",
                            ));
                        };
                        deep_link = match word.as_str() {
                            "true" => true,
                            "false" => false,
                            _ => {
                                return Err((
                                    attr.span,
                                    "write `true` or `false` here in native views",
                                ));
                            }
                        };
                    }
                    "max_depth" => {
                        if !is_stack {
                            return Err((
                                attr.span,
                                "`max_depth` is only supported on `NavStack`; remove `max_depth`",
                            ));
                        }
                        let expr = prop(attr)?;
                        let Some(limit) = literal_int(expr) else {
                            return Err((
                                attr.span,
                                "`max_depth` must be an integer literal in native views; remove it or write an integer literal",
                            ));
                        };
                        max_depth = limit.max(0);
                    }
                    "anchor" | "col" | "row" | "col_span" | "row_span" => {
                        return Err((
                            attr.span,
                            "positioning property is not supported on native navigation containers; remove it",
                        ));
                    }
                    _ => layout_attrs.push(attr),
                },
            }
        }
        let mut told = super::area::Told::default();
        let mut rest = Vec::with_capacity(layout_attrs.len());
        for attr in layout_attrs {
            if !self.told(attr, env, &mut told)? {
                rest.push(attr);
            }
        }
        // A host is its tabs, and a stack is no more than the screen it shows.
        let role = if is_stack {
            ""
        } else {
            "role: Some(\"tab_list\"), "
        };
        let area = format!("{role}{}", told.fields());
        let props = self.props_from(&rest, Role::Container("Box"), el, env)?;
        let open = props.sent(|props| format!("send(Node::Open {{ props: {props} }});"));

        // Shared cell when driven by a writable `var`.
        let shared = if let Expr::Ident(var_name, _) = &arg.value
            && env.writable.contains(var_name)
            && let Some(&slot) = env.values.get(var_name)
        {
            self.nav_shared_for_val(slot)
        } else {
            None
        };
        if is_stack
            && (max_depth > 0 || back != [false; 2] || deep_link)
            && let Some((_, ns_id)) = shared
        {
            self.nav_reflect_ids.insert(ns_id);
        }

        let nav_id = self.navs.len();
        let max_depth_usize = usize::try_from(max_depth).unwrap_or(usize::MAX);
        self.navs.push(NavContainer {
            is_stack,
            max_depth: max_depth_usize,
            shared,
            deep_link,
            moves: how != NavTransition::None,
            cases: Vec::new(),
        });
        let parent = self.cur_scope;
        self.scopes[parent].navs.push(nav_id);

        for (case_idx, child) in el.children.iter().enumerate() {
            let Member::Route {
                kind,
                pattern,
                params,
                body,
                pattern_span,
                span,
            } = child
            else {
                return Err((
                    el.span,
                    if is_stack {
                        "NavStack accepts only `route` blocks"
                    } else {
                        "NavHost accepts only `tab` blocks"
                    },
                ));
            };
            if *kind != want_kind {
                return Err((
                    *span,
                    if is_stack {
                        "NavStack accepts only `route` blocks; remove `tab`"
                    } else {
                        "NavHost accepts only `tab` blocks; remove `route`"
                    },
                ));
            }
            let compiled = RoutePattern::compile(pattern, *pattern_span).map_err(|_| {
                (
                    *pattern_span,
                    "invalid route pattern; fix the route pattern",
                )
            })?;
            let segments: Vec<String> = compiled
                .segments
                .into_iter()
                .map(|seg| match seg {
                    RouteSegment::Literal(lit) => lit,
                    RouteSegment::Param(name) => format!(":{name}"),
                    RouteSegment::Wildcard => "*".to_owned(),
                })
                .collect();
            let param_names: Vec<&'a str> = split_path(pattern.as_str())
                .filter_map(|part| part.strip_prefix(':'))
                .collect();
            let params_fields: Vec<RecordFieldInfo<'a>> = param_names
                .iter()
                .map(|&name| RecordFieldInfo {
                    name: name.into(),
                    kind: Kind::Str,
                    optional: false,
                })
                .collect();
            let param_count = params_fields.len();
            let params_rec_id = self.expressions.add_synthetic_record(params_fields);
            let route_rec_id = self.expressions.add_synthetic_record(vec![
                RecordFieldInfo {
                    name: "path".into(),
                    kind: Kind::Str,
                    optional: false,
                },
                RecordFieldInfo {
                    name: "params".into(),
                    kind: Kind::Record(params_rec_id),
                    optional: false,
                },
            ]);
            let case_scope = self.scopes.len();
            self.scopes.push(ScopeNode::new(
                Some(parent),
                ScopeKind::NavCase { nav_id, case_idx },
            ));
            self.scopes[parent].children.push(case_scope);

            let mut nested = env.child_live();
            let route_place = self.expressions.place(
                Kind::Record(route_rec_id),
                format!("(*_route_{case_scope})"),
            );
            nested.writable.remove(route_sym());
            nested.values.insert(route_sym(), route_place);
            nested.init_values.insert(route_sym(), route_place);
            if let Some(params_sym) = params {
                let params_place = self.expressions.place(
                    Kind::Record(params_rec_id),
                    format!("(*_route_{case_scope}).f1"),
                );
                nested.writable.remove(params_sym);
                nested.values.insert(params_sym, params_place);
                nested.init_values.insert(params_sym, params_place);
            }

            self.navs[nav_id].cases.push(NavCaseMeta {
                scope_id: case_scope,
                segments,
                param_count,
                route_rec_id,
                params_rec_id,
            });
            self.cur_scope = case_scope;
            self.branch_members(body, &mut nested, None, true)?;
            self.cur_scope = parent;
            self.propagate_effect_flags(case_scope);
        }

        let parent_prefix = self.scope_child_prefix(parent);
        let call_args = self.sync_call_args(parent);
        let target_code = self.expressions.code_by_id(target_val.code);
        // What is not a name shows the first.
        let target = if target_val.optional {
            let first = el.children.iter().find_map(|child| match child {
                Member::Route { pattern, .. } => Some(pattern.as_str()),
                _ => None,
            });
            format!(
                "({target_code}).as_ref().map_or({:?}, |_t| &**_t)",
                first.unwrap_or_default()
            )
        } else {
            format!("&({target_code})")
        };
        let locals = self.sync_bindings(env, &target);
        let _ = writeln!(
            self.scopes[parent].sync_body,
            "{locals}byld_sync_nav_{nav_id}(&mut {parent_prefix}n_{nav_id}, {target}, {call_args});\n}}"
        );

        let visit = &mut self.scopes[parent].visit_body;
        if !area.is_empty() {
            let _ = writeln!(
                visit,
                "send(Node::Area(&Area {{ {area}..Area::DEFAULT }}));"
            );
        }
        let nav = format!("{parent_prefix}n_{nav_id}");
        let id = self.nav_instance(nav_id, parent, false);
        let passage = match how {
            NavTransition::None => "None",
            NavTransition::Slide => "Slide",
            NavTransition::SlideUp => "SlideUp",
            NavTransition::Fade => "Fade",
        };
        let back = back.map(|on| {
            if on {
                format!("{nav}.current > 0")
            } else {
                "false".to_owned()
            }
        });
        let visit = &mut self.scopes[parent].visit_body;
        let _ = writeln!(
            visit,
            "send(Node::Turning {{ id: {id}, how: Passage::{passage}, turn: {nav}.turn.map(|_t| ({nav}.turns, _t.back)), back: [{}, {}] }});",
            back[0], back[1]
        );
        let tab = if is_stack {
            String::new()
        } else {
            format!(
                "send(Node::Area(&Area {{ role: Some(\"tab\"), apart: true, selected: _at_{nav_id} == {nav}.current, label: Some(format_args!(\"{{}}\", _ne_{nav_id}.path)), ..Area::DEFAULT }}));\n"
            )
        };
        let _ = writeln!(
            visit,
            "{open}for _at_{nav_id} in {nav}.on_screen() {{\nlet Some(_ne_{nav_id}) = {nav}.entries.get(_at_{nav_id}) else {{ continue; }};\n{tab}send(Node::Screen {{ arrives: _at_{nav_id} == {nav}.current }});\nsend(Node::Open {{ props: &Props {{ grow: 1.0, ..Props::DEFAULT }} }});\nmatch &_ne_{nav_id}.body {{"
        );
        for (case_idx, case) in self.navs[nav_id].cases.iter().enumerate() {
            let sid = case.scope_id;
            let _ = writeln!(
                self.scopes[parent].visit_body,
                "ByldNavBody{nav_id}::C{case_idx}(_s{sid}, _route_{sid}) => {{"
            );
            if !self.scopes[sid].vars.is_empty() {
                let _ = writeln!(
                    self.scopes[parent].visit_body,
                    "let _v{sid} = &_s{sid}.vars;"
                );
            }
            let body_visit = std::mem::take(&mut self.scopes[sid].visit_body);
            self.scopes[parent].visit_body.push_str(&body_visit);
            self.scopes[parent].visit_body.push_str("}\n");
        }
        if self.navs[nav_id].cases.is_empty() {
            self.scopes[parent].visit_body.push_str("_ => {}\n");
        }
        self.scopes[parent]
            .visit_body
            .push_str("}\nsend(Node::Close);\n}\nsend(Node::Close);\n");

        self.emit_sync_nav(nav_id, parent, &env.lets);
        Ok(())
    }

    /// Emit `ByldNavBody`, `ByldNavEntry`, `ByldNav` structs.
    pub(super) fn emit_nav_structs(&mut self) {
        for nav_id in 0..self.navs.len() {
            let has_cases = !self.navs[nav_id].cases.is_empty();
            let _ = writeln!(
                self.model.structs,
                "#[allow(dead_code)]\nenum ByldNavBody{nav_id} {{"
            );
            for (case_idx, case) in self.navs[nav_id].cases.iter().enumerate() {
                let _ = writeln!(
                    self.model.structs,
                    "    C{case_idx}(ByldBranch{}, ByldRec{}),",
                    case.scope_id, case.route_rec_id
                );
            }
            if !has_cases {
                self.model.structs.push_str("    Empty,\n");
            }
            self.model.structs.push_str("}\n");
            let _ = writeln!(
                self.model.structs,
                "type ByldNav{nav_id} = ByldNav<ByldNavBody{nav_id}>;"
            );
        }
    }

    /// The number a container has from one visit to the next, in the code of a visit
    /// or in that which brings its screens up to date.
    fn nav_instance(&self, nav_id: usize, scope: usize, sync: bool) -> String {
        match self.scopes[scope].kind {
            ScopeKind::Root => format!("{nav_id}"),
            ScopeKind::Row { .. } => format!("{nav_id} + _tok_{scope} * NAV_COUNT"),
            _ if sync => format!("{nav_id} + _tok_{scope} * NAV_COUNT"),
            _ => format!("{nav_id} + _s{scope}.token * NAV_COUNT"),
        }
    }

    fn emit_sync_nav(&mut self, nav_id: usize, parent_scope: usize, parent_lets: &[usize]) {
        let params = self.sync_fn_params(parent_scope);
        let is_stack = self.navs[nav_id].is_stack;
        let max_depth = self.navs[nav_id].max_depth;
        let deep_link = self.navs[nav_id].deep_link;
        let shared = self.navs[nav_id].shared;
        let _ = writeln!(
            self.model.sync_fns,
            "#[allow(dead_code, unused_variables, unused_mut, unused_parens, unreachable_code, clippy::too_many_arguments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]\nfn byld_sync_nav_{nav_id}(_nav: &mut ByldNav{nav_id}, _target: &str, {params}) {{"
        );
        for &lid in parent_lets {
            self.lets[lid].write_stmt(
                &mut self.model.sync_fns,
                &self.expressions,
                "unreachable!()",
            );
        }
        let shared_key = shared.map(|(owner, ns_id)| {
            let tok = if owner == 0 {
                "0usize".to_owned()
            } else {
                format!("_tok_{owner}")
            };
            format!("({ns_id}usize, {tok})")
        });
        let moves = if self.navs[nav_id].moves {
            "_rns.moves"
        } else {
            "false"
        };
        let id = self.nav_instance(nav_id, parent_scope, true);
        let share = shared_key.as_ref().map_or_else(String::new, |key| {
            format!("_nav.share(_rns.shared.entry({key}).or_default());\n")
        });
        let out = &mut self.model.sync_fns;
        let _ = writeln!(
            out,
            "'nav: {{\nif let Some((_, _turn)) = _rns.asked.take_if(|(_id, _)| *_id == {id}) {{\nlet _back = _nav.told(_turn);"
        );
        if let Some(key) = shared_key.as_ref().filter(|_| is_stack) {
            let _ = writeln!(
                out,
                "if _back && let Some(_path) = _nav.entries.get(_nav.current).map(|_e| String::from(_e.path.as_str())) {{\n_nav.last_path = Some(String::from(_path.as_str()));\n_rns.shared.entry({key}).or_default().reflected = Some(_path);\n}}"
            );
        }
        out.push_str(&share);
        // What is asked for is still the path from before that.
        out.push_str("if _back { break 'nav; }\n}\n");
        if deep_link
            && !self.navs[nav_id].cases.is_empty()
            && let Some(key) = &shared_key
        {
            out.push_str("if let Some(_dl_path) = _rns.deep_link.as_deref() {\n");
            out.push_str("let _dl_matched = ");
            for (case_idx, case) in self.navs[nav_id].cases.iter().enumerate() {
                if case_idx > 0 {
                    out.push_str(" || ");
                }
                out.push_str("byld_match_route(_dl_path, &[");
                for (si, seg) in case.segments.iter().enumerate() {
                    if si > 0 {
                        out.push_str(", ");
                    }
                    let _ = write!(out, "{seg:?}");
                }
                out.push_str("]).is_some()");
            }
            let _ = writeln!(
                out,
                ";\nif _dl_matched {{\n_rns.shared.entry({key}).or_default().reflected = Some(String::from(_dl_path));\n_rns.deep_link_accepted = true;\nbreak 'nav;\n}}\n}}"
            );
        }
        self.model
            .sync_fns
            .push_str("if _nav.last_path.as_deref() == Some(_target) { break 'nav; }\n");
        self.model
            .sync_fns
            .push_str("_nav.last_path = Some(String::from(_target));\n_nav.arrive();\n");
        if is_stack && let Some(key) = &shared_key {
            let _ = writeln!(
                self.model.sync_fns,
                "let _replacing = std::mem::take(&mut _rns.shared.entry({key}).or_default().replace_next);"
            );
        } else {
            self.model.sync_fns.push_str("let _replacing = false;\n");
        }
        self.model.sync_fns.push_str(
            "if !_replacing && _nav.entries.get(_nav.current).is_some_and(|e| e.path == _target) {\n",
        );
        self.model.sync_fns.push_str(&share);
        self.model.sync_fns.push_str("break 'nav;\n}\n");
        self.model.sync_fns.push_str(
            "if !_replacing && let Some(_to) = _nav.entries.iter().position(|e| e.path == _target) {\n",
        );
        let _ = writeln!(
            self.model.sync_fns,
            "let _back = {is_stack} && _to < _nav.current;\n_nav.go(_to, _back, {moves});"
        );
        self.model.sync_fns.push_str(&share);
        self.model.sync_fns.push_str("break 'nav;\n}\n");

        // Pattern match in declaration order (first match wins).
        if self.navs[nav_id].cases.is_empty() {
            self.model.sync_fns.push_str("break 'nav;\n");
        } else {
            self.model
                .sync_fns
                .push_str("let _matched: Option<(usize, Vec<&str>)> = ");
            for (case_idx, case) in self.navs[nav_id].cases.iter().enumerate() {
                if case_idx > 0 {
                    self.model.sync_fns.push_str(" else ");
                }
                self.model
                    .sync_fns
                    .push_str("if let Some(_m) = byld_match_route(_target, &[");
                for (si, seg) in case.segments.iter().enumerate() {
                    if si > 0 {
                        self.model.sync_fns.push_str(", ");
                    }
                    let _ = write!(self.model.sync_fns, "{seg:?}");
                }
                let _ = write!(self.model.sync_fns, "]) {{ Some(({case_idx}usize, _m)) }}");
            }
            self.model.sync_fns.push_str(" else { None };\n");
            self.model
                .sync_fns
                .push_str("let Some((_case, _m)) = _matched else { break 'nav; };\n");
        }

        if is_stack && max_depth > 0 {
            let _ = writeln!(
                self.model.sync_fns,
                "if !_replacing && _nav.entries.len() >= {max_depth}usize {{"
            );
            if let Some(key) = &shared_key {
                let _ = writeln!(
                    self.model.sync_fns,
                    "if let Some(_cur_path) = _nav.entries.get(_nav.current).map(|e| e.path.as_str()) {{\n_nav.last_path = Some(String::from(_cur_path));\n_rns.shared.entry({key}).or_default().reflected = Some(String::from(_cur_path));\n}}"
                );
            }
            self.model.sync_fns.push_str("break 'nav;\n}\n");
        }

        if is_stack {
            self.model.sync_fns.push_str(
                "if _replacing {\n_nav.drop_from(_nav.current);\n_nav.current = _nav.current.saturating_sub(1);\n} else {\n_nav.drop_from(_nav.current + 1);\n}\n",
            );
        }

        if !self.navs[nav_id].cases.is_empty() {
            self.model.sync_fns.push_str(
                "let _tok = *_next_token;\n*_next_token += 1;\nlet _body = match _case {\n",
            );
            let case_count = self.navs[nav_id].cases.len();
            for case_idx in 0..case_count {
                let sid = self.navs[nav_id].cases[case_idx].scope_id;
                let route_rec = self.navs[nav_id].cases[case_idx].route_rec_id;
                let params_rec = self.navs[nav_id].cases[case_idx].params_rec_id;
                let param_count = self.navs[nav_id].cases[case_idx].param_count;
                let _ = writeln!(self.model.sync_fns, "{case_idx}usize => {{");
                let _ = write!(
                    self.model.sync_fns,
                    "let _route_val = ByldRec{route_rec} {{ f0: Str::Owned(String::from(_target)), f1: ByldRec{params_rec} {{"
                );
                for pi in 0..param_count {
                    let _ = write!(
                        self.model.sync_fns,
                        " f{pi}: Str::Owned(String::from(_m[{pi}])),"
                    );
                }
                let _ = writeln!(
                    self.model.sync_fns,
                    " }} }};\nlet _route_{sid} = &_route_val;"
                );
                let init_stmts = std::mem::take(&mut self.scopes[sid].init_stmts);
                self.model.sync_fns.push_str(&init_stmts);
                self.scopes[sid].init_stmts = init_stmts;
                let struct_init = self.scope_struct_init(sid, true);
                let _ = writeln!(
                    self.model.sync_fns,
                    "ByldNavBody{nav_id}::C{case_idx}({struct_init}, _route_val)\n}}"
                );
            }
            self.model.sync_fns.push_str("_ => unreachable!(),\n};\n");
            let _ = writeln!(
                self.model.sync_fns,
                "_nav.entries.push(ByldNavEntry {{ path: String::from(_target), body: _body }});\n_nav.go(_nav.entries.len() - 1, false, {moves});"
            );
            self.model.sync_fns.push_str(&share);
        }
        self.model.sync_fns.push_str("}\n");

        // Descend into the screens that show so nested `when`/`for`/`Nav` reconcile.
        let any_descend = self.navs[nav_id].cases.iter().any(|c| {
            let s = &self.scopes[c.scope_id];
            !s.children.is_empty() || !s.navs.is_empty()
        });
        if any_descend {
            self.model.sync_fns.push_str(
                "for _at in _nav.on_screen() {\nlet Some(_ne) = _nav.entries.get_mut(_at) else { continue; };\nmatch &mut _ne.body {\n",
            );
            for case_idx in 0..self.navs[nav_id].cases.len() {
                let sid = self.navs[nav_id].cases[case_idx].scope_id;
                let has_vars = !self.scopes[sid].vars.is_empty();
                let has_sub =
                    !self.scopes[sid].children.is_empty() || !self.scopes[sid].navs.is_empty();
                if !has_sub {
                    let _ = writeln!(
                        self.model.sync_fns,
                        "ByldNavBody{nav_id}::C{case_idx}(_, _) => {{}}"
                    );
                    continue;
                }
                let _ = writeln!(
                    self.model.sync_fns,
                    "ByldNavBody{nav_id}::C{case_idx}(_s{sid}, _r{sid}) => {{\nlet _route_{sid} = &*_r{sid};\nlet _tok_{sid} = _s{sid}.token;"
                );
                if has_vars {
                    let _ = writeln!(self.model.sync_fns, "let _v{sid} = &_s{sid}.vars;");
                }
                let own_lets = std::mem::take(&mut self.scopes[sid].own_lets);
                for &lid in &own_lets {
                    self.lets[lid].write_stmt(
                        &mut self.model.sync_fns,
                        &self.expressions,
                        "unreachable!()",
                    );
                }
                self.scopes[sid].own_lets = own_lets;
                let sync_body = std::mem::take(&mut self.scopes[sid].sync_body);
                self.model.sync_fns.push_str(&sync_body);
                self.scopes[sid].sync_body = sync_body;
                self.model.sync_fns.push_str("}\n");
            }
            self.model.sync_fns.push_str("}\n}\n");
        }
        self.model.sync_fns.push_str("}\n");
    }

    /// Lower `navigate(var, path)`, `replace(var, path)`, or `back(var)` in an action.
    /// Returns `Ok(None)` when the call is not a navigation action.
    pub(super) fn try_nav_action(
        &mut self,
        callee: &'a Expr,
        args: &'a [crate::parser::ast::Arg],
        env: &Bindings<'a>,
    ) -> Result<Option<String>, Failure> {
        let Expr::Ident(name, _) = callee else {
            return Ok(None);
        };
        let action = name.as_str();
        if !matches!(action, "navigate" | "back" | "replace") || env.values.callback(name).is_some()
        {
            return Ok(None);
        }
        let Some(first) = args.first() else {
            return Ok(None);
        };
        if first.bind || first.name.is_some() {
            return Ok(None);
        }
        let Expr::Ident(var_name, _) = &first.value else {
            return Ok(None);
        };
        let Some(&slot) = env.values.get(var_name) else {
            return Ok(None);
        };
        if !env.writable.contains(var_name) || slot.kind != Kind::Str || slot.optional {
            return Ok(None);
        }
        let Some((owner_scope, ns_id)) = self.nav_shared_for_val(slot) else {
            return Err((
                first.value.span(),
                "navigation target must be a writable Str state variable",
            ));
        };
        let owner_tok = if owner_scope == 0 {
            "0usize".to_owned()
        } else {
            format!("_s{owner_scope}.token")
        };
        let place_code = self.expressions.code(slot);
        let key = format!("({ns_id}usize, {owner_tok})");

        if action == "back" {
            if args.len() != 1 {
                return Err((callee.span(), "`back` takes a single navigation var"));
            }
            self.flow.write(slot.code);
            return Ok(Some(format!(
                "if let Some(_ns) = _rns.shared.get(&{key}) && _ns.current > 0 && let Some(_prev) = _ns.paths.get(_ns.current - 1) {{ let _new = Str::Owned(String::from(_prev.as_str())); if _new != {place_code} {{ {place_code} = _new; update.changed = true; }} }}\n"
            )));
        }

        let [_, path_arg] = args else {
            return Err((
                callee.span(),
                "navigation action expects a var and a path string",
            ));
        };
        if path_arg.bind || path_arg.name.is_some() {
            return Err((
                path_arg.value.span(),
                "navigation action expects a plain path expression",
            ));
        }
        let Some((root, None, fields)) = write_target(&first.value) else {
            return Err((first.value.span(), "expected a writable navigation var"));
        };
        let (place, slot_ty) = self.resolve_place(env, root, &fields, first.value.span())?;
        let rhs = self.expressions.compile_in(
            &path_arg.value,
            &env.values,
            Some(ValType::plain(Kind::Str)),
        )?;
        let rhs = self
            .expressions
            .coerce(rhs, Some(ValType::plain(Kind::Str)));
        if rhs.kind != Kind::Str || rhs.optional {
            return Err((path_arg.value.span(), "navigation path must be a Str"));
        }
        let assign_code = self.assign_place(
            &place,
            slot_ty,
            crate::parser::ast::AssignOp::Assign,
            rhs,
            &path_arg.value,
        )?;
        let code = if action == "replace" {
            format!(
                "{{ _rns.shared.entry({key}).or_default().replace_next = true; {assign_code} }}\n"
            )
        } else {
            assign_code
        };
        self.write_statement(code, Some(&slot), env, path_arg.value.span())
            .map(Some)
    }

    /// Lower `back(var)` (or `!back(var)`) when used as a boolean condition/value inside an action.
    pub(super) fn try_nav_back_expr(
        &mut self,
        expr: &'a Expr,
        env: &Bindings<'a>,
    ) -> Option<String> {
        let (negated, inner) = match expr {
            Expr::Unary {
                op: crate::parser::ast::UnOp::Not,
                rhs,
                ..
            } => (true, rhs.as_ref()),
            _ => (false, expr),
        };
        let Expr::Call { callee, args, .. } = inner else {
            return None;
        };
        let Expr::Ident(name, _) = callee.as_ref() else {
            return None;
        };
        if name.as_str() != "back" || env.values.callback(name).is_some() || args.len() != 1 {
            return None;
        }
        let first = &args[0];
        if first.bind || first.name.is_some() {
            return None;
        }
        let Expr::Ident(var_name, _) = &first.value else {
            return None;
        };
        let &slot = env.values.get(var_name)?;
        if !env.writable.contains(var_name) || slot.kind != Kind::Str || slot.optional {
            return None;
        }
        let (owner_scope, ns_id) = self.nav_shared_for_val(slot)?;
        let owner_tok = if owner_scope == 0 {
            "0usize".to_owned()
        } else {
            format!("_s{owner_scope}.token")
        };
        let place_code = self.expressions.code(slot);
        let key = format!("({ns_id}usize, {owner_tok})");
        let block = format!(
            "if let Some(_ns) = _rns.shared.get(&{key}) && _ns.current > 0 && let Some(_prev) = _ns.paths.get(_ns.current - 1) {{ let _new = Str::Owned(String::from(_prev.as_str())); if _new != {place_code} {{ {place_code} = _new; update.changed = true; }} true }} else {{ false }}"
        );
        self.flow.write(slot.code);
        if negated {
            Some(format!("!({block})"))
        } else {
            Some(block)
        }
    }
}

/// What a host is told of screens, and what it tells the view of them.
pub(super) const TURN: &str = r"/// How a screen gives way to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Passage {
    /// It is there at once.
    None,
    /// It comes in from the side, and goes out by it.
    Slide,
    /// It comes up from below.
    SlideUp,
    /// One fades into the other.
    Fade,
}
/// What the host tells a view of the screens of a navigation container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Turn {
    /// The screen that was on its way is there, and the other is out of sight.
    Arrived,
    /// A person begins to go back.
    Back,
    /// They did, and it stays so.
    Keep,
    /// They did not go far enough, and what was there comes again.
    Undo,
}
";

/// The methods by which a host says how the screens go.
pub(super) fn methods(lower: &Lower<'_>, unhandled: &str, out: &mut String) {
    out.push_str(
        r"
    /// Say whether a screen goes over another on its way in, or is there at once, as
    /// it is until this is called: who says so keeps the clock of a [`Node::Turning`].
    #[allow(clippy::needless_pass_by_ref_mut)]
    pub fn turns(&mut self, moves: bool) {
",
    );
    out.push_str(if lower.has_nav {
        "self.navs.moves = moves;\n}\n"
    } else {
        "let _ = (self, moves);\n}\n"
    });
    super::leaving::methods(lower, unhandled, out);
    out.push_str(
        r"    /// Take what became of the screens of the navigation container by that number.
    /// `None` when none that shows has it.
    #[allow(clippy::needless_pass_by_ref_mut)]
    pub fn turn(&mut self, id: usize, turn: Turn) -> Option<Update> {
",
    );
    if !lower.has_nav {
        out.push_str("let _ = (self, id, turn); None\n}\n");
        return;
    }
    let after = if lower.has_effects {
        "self.settle(&mut update);"
    } else {
        "self.sync_rows();"
    };
    let _ = writeln!(
        out,
        "self.navs.asked = Some((id, turn));\n#[allow(unused_mut)]\nlet mut update = Update {{ changed: turn == Turn::Keep, overflow: None{unhandled} }};\n{after}\nself.navs.asked.take().is_none().then_some(update)\n}}"
    );
    out.push_str(
        r"    /// Whether any navigation stack in this view accepts OS URL intents (`deep_link: true`).
    #[must_use]
    pub fn accepts_deep_links(&self) -> bool {
",
    );
    if lower.has_deep_links() {
        out.push_str("let _ = self; true\n}\n");
    } else {
        out.push_str("let _ = self; false\n}\n");
    }
    out.push_str(
        r"    /// Deliver an OS URL intent to mounted `deep_link: true` navigation stacks.
    /// Returns `Some(update)` when at least one mounted stack accepted the link.
    #[allow(clippy::needless_pass_by_ref_mut)]
    pub fn deep_link(&mut self, url: &str) -> Option<Update> {
",
    );
    if !lower.has_deep_links() {
        out.push_str("let _ = (self, url); None\n}\n");
        return;
    }
    let settle = if lower.has_effects {
        "self.settle(&mut update);\n"
    } else {
        ""
    };
    let _ = writeln!(
        out,
        "self.navs.deep_link = Some(byld_deep_link_path(url));\nself.navs.deep_link_accepted = false;\n#[allow(unused_mut)]\nlet mut update = Update {{ changed: false, overflow: None{unhandled} }};\nself.sync_rows();\nself.navs.deep_link = None;\nif !self.navs.deep_link_accepted {{ return None; }}\nupdate.changed = true;\n{settle}Some(update)\n}}"
    );
}
