//! `ScrollView`: a column whose content goes past its edge and is scrolled to.
//! The host moves it. What the view says is where it is, or which `var` keeps
//! that.

use std::fmt::Write as _;
use std::sync::LazyLock;

use super::controls::{ControlCode, ControlKind, place_code};
use super::expr::{Kind, ValType};
use super::layout::{prop, token};
use super::{Bindings, Failure, Lower};
use crate::interp::anim::resolve_curve_in;
use crate::parser::ast::{Attr, AttrKind, ElementNode, Expr, Member};
use crate::symbol::Symbol;

/// Interned symbol for the implicit collapsing-header `scroll_fraction` binding.
pub(super) fn scroll_fraction_sym() -> &'static Symbol {
    static SYM: LazyLock<Symbol> = LazyLock::new(|| Symbol::intern("scroll_fraction"));
    &SYM
}

/// What a view says of an axis that scrolls.
pub(super) const ALONG: &str = "
/// Where an element is along one axis, and what moves it.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Along {
    /// It is where it starts, and nothing moves it.
    Still,
    /// The host keeps where the person left it.
    Own,
    /// It is here, and nothing else moves it.
    At(f32),
    /// It is here, and this control keeps that.
    Kept(f32, usize),
}
";

/// How a `ScrollView` settles when scrolling ends.
pub(super) const SNAP: &str = "
/// Where a scroll settles once it stops.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Snap {
    /// Free scrolling: never snaps.
    #[default]
    None,
    /// Settle to the nearest viewport-sized page.
    Page,
    /// Settle to the nearest child boundary.
    Item,
}
";

/// Where a snapped item aligns within the viewport.
pub(super) const SNAP_ALIGN: &str = "
/// Where a snapped item aligns within the viewport.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SnapAlign {
    /// Item's leading edge at the viewport's leading edge (default).
    #[default]
    Start,
    /// Item centred in the viewport.
    Center,
    /// Item's trailing edge at the viewport's trailing edge.
    End,
}
";

/// Which axes a `ScrollView` written with `attrs` scrolls along.
pub(super) fn axes(attrs: &[&Attr]) -> Result<[bool; 2], Failure> {
    let Some(attr) = attrs.iter().find(|attr| attr.name.as_str() == "axis") else {
        return Ok([false, true]);
    };
    match token(prop(attr)?) {
        Some("horizontal") => Ok([true, false]),
        Some("vertical") => Ok([false, true]),
        Some("both") => Ok([true, true]),
        _ => Err((
            attr.span,
            "the `axis` of a ScrollView is one of its words in native views",
        )),
    }
}

/// What `offset` says of the axis `name`, the first or the second: by itself, or
/// in the pair.
fn offset<'a>(attrs: &[&'a Attr], at: usize, name: &str) -> Result<Option<&'a Expr>, Failure> {
    let of = |axis: Option<&str>| {
        attrs.iter().find(|attr| {
            attr.name.as_str() == "offset" && attr.axis.as_ref().map(Symbol::as_str) == axis
        })
    };
    if let Some(own) = of(Some(name)) {
        return match &own.kind {
            AttrKind::Prop { value } => Ok(Some(value)),
            _ => Err((own.span, "expected a plain property")),
        };
    }
    let Some(both) = of(None) else {
        return Ok(None);
    };
    let Expr::Tuple(args, _) = prop(both)? else {
        return prop(both).map(Some);
    };
    let named =
        |arg: &&crate::parser::ast::Arg| arg.name.as_ref().is_some_and(|n| n.as_str() == name);
    Ok(if args.iter().any(|arg| arg.name.is_some()) {
        args.iter().find(named)
    } else {
        args.get(at)
    }
    .map(|arg| &arg.value))
}

/// What is known of the rows of a list before they are visited, when only the ones
/// in view are.
pub(super) struct Rows<'a> {
    groups: Vec<&'a Expr>,
    /// How tall each of them is, or none while all of them are visited.
    tall: String,
    /// How tall the view is, or none for what the window has room for.
    room: String,
}

impl<'a> Rows<'a> {
    // Only immediate row producers share a viewport. A loop inside a row
    // belongs to that row, even when both loops read the same collection.
    fn collect(children: &'a [Member], groups: &mut Vec<&'a Expr>) -> bool {
        children.iter().all(|child| match child {
            Member::For { iter, body, .. } => {
                groups.push(iter);
                let mut drawn = body
                    .iter()
                    .filter(|m| !matches!(m, Member::Let { .. } | Member::Inject { .. }));
                matches!(
                    (drawn.next(), drawn.next()),
                    (Some(Member::Element(_)), None)
                )
            }
            Member::When { then, els, .. } => {
                Self::collect(then, groups)
                    && els
                        .as_ref()
                        .is_none_or(|other| Self::collect(other, groups))
            }
            Member::Element(_) | Member::Let { .. } | Member::Inject { .. } => true,
            _ => false,
        })
    }

    pub(super) fn contains(&self, iter: &Expr) -> bool {
        self.groups.iter().any(|group| std::ptr::eq(*group, iter))
    }

    /// Asks the host which of `count` rows are in view, into `_shown_{id}`.
    pub(super) fn ask(&self, id: usize, count: &str) -> String {
        let Self { tall, room, .. } = self;
        format!(
            "let _rows_{id} = {count};\nlet mut _shown_{id} = 0.._rows_{id};\nsend(Node::Rows {{ tall: {tall}, room: {room}, shown: &mut _shown_{id} }});\n"
        )
    }
}

impl<'a> Lower<'a> {
    /// What `el`, a `ScrollView` written with `attrs`, says of the rows of its
    /// list, when it shows only the ones in view. What it says is taken out of
    /// them. All of what scrolls sideways is there, and so is all of what is not
    /// one list.
    pub(super) fn rows(
        &mut self,
        el: &'a ElementNode,
        attrs: &mut Vec<&'a Attr>,
        env: &Bindings<'a>,
    ) -> Result<Option<Rows<'a>>, Failure> {
        let mut said = [None; 2];
        attrs.retain(|attr| {
            let at = match attr.name.as_str() {
                "windowed" => 0,
                "row_height" => 1,
                _ => return true,
            };
            said[at] = Some(*attr);
            false
        });
        let [Some(windowed), tall_attr] = said else {
            return Ok(None);
        };
        let span = windowed.span;
        let windowed = self.compile_bool_prop(windowed, env)?;
        let tall = match tall_attr {
            Some(tall) => self.number(prop(tall)?, env)?,
            None => format!(
                "{:.1}_f32",
                byard_core::controls::scroll::DEFAULT_ROW_HEIGHT
            ),
        };
        if axes(attrs)? != [false, true] {
            return Ok(None);
        }
        let drawn = |member: &&Member| !matches!(member, Member::Measure { .. });
        let mut inside = el.children.iter().filter(drawn);
        let (Some(Member::Element(list)), None) = (inside.next(), inside.next()) else {
            return Ok(None);
        };
        let mut groups = Vec::new();
        if !matches!(list.name.as_str(), "Column" | "Box")
            || !Rows::collect(&list.children, &mut groups)
            || groups.is_empty()
        {
            return Err((
                span,
                "a windowed ScrollView needs a Column or Box with one element per loop iteration in native views",
            ));
        }
        let given = self.given_layout(el);
        let height = |attr: &Attr| attr.name.as_str() == "height";
        let room = if let Some((attr, caller)) = given.iter().find(|(attr, _)| height(attr)) {
            Some(self.number(prop(attr)?, caller)?)
        } else if let Some(attr) = attrs.iter().find(|attr| height(attr)) {
            Some(self.number(prop(attr)?, env)?)
        } else {
            None
        };
        Ok(Some(Rows {
            groups,
            tall: format!("{windowed}.then_some({tall})"),
            room: room.map_or_else(|| "None".to_owned(), |room| format!("Some({room})")),
        }))
    }

    /// What `snap` says of a `ScrollView`: free scrolling, pages, or items.
    fn snap(&mut self, attrs: &[&'a Attr], env: &Bindings<'a>) -> Result<String, Failure> {
        const SNAP_WORDS: &[(&str, &str)] = &[
            ("none", "Snap::None"),
            ("page", "Snap::Page"),
            ("item", "Snap::Item"),
        ];
        let Some(attr) = attrs.iter().find(|attr| attr.name.as_str() == "snap") else {
            return Ok("Snap::None".to_owned());
        };
        self.word(attr, SNAP_WORDS, env)
    }

    /// What `snap_align` says of a `ScrollView`: start, center, or end.
    fn snap_align(&mut self, attrs: &[&'a Attr], env: &Bindings<'a>) -> Result<String, Failure> {
        const ALIGN_WORDS: &[(&str, &str)] = &[
            ("start", "SnapAlign::Start"),
            ("center", "SnapAlign::Center"),
            ("end", "SnapAlign::End"),
        ];
        let Some(attr) = attrs.iter().find(|attr| attr.name.as_str() == "snap_align") else {
            return Ok("SnapAlign::Start".to_owned());
        };
        self.word(attr, ALIGN_WORDS, env)
    }

    /// What `snap_spring` says of a `ScrollView`: an optional spring curve override.
    fn snap_spring(&mut self, attrs: &[&'a Attr], env: &Bindings<'a>) -> Result<String, Failure> {
        let Some(attr) = attrs
            .iter()
            .find(|attr| attr.name.as_str() == "snap_spring")
        else {
            return Ok("None".to_owned());
        };
        let value = prop(attr)?;
        let theme = self.expressions.theme;
        let curve = resolve_curve_in(
            value,
            crate::interp::anim::Known {
                theme: Some(theme),
                ..Default::default()
            },
        )
        .map_err(|_| (attr.span, "this animation is not one of the language's"))?;
        Ok(format!("Some({})", self.live_curve(value, curve, env)?))
    }

    /// What `page` says of a `ScrollView`: an optional reflected `Int` var.
    fn page_binding(&mut self, attrs: &[&'a Attr], env: &Bindings<'a>) -> Result<String, Failure> {
        let Some(attr) = attrs.iter().find(|attr| attr.name.as_str() == "page") else {
            return Ok("None".to_owned());
        };
        let expr = prop(attr)?;
        let place = match expr {
            Expr::Ident(name, span) => self.resolve_place(env, name, &[], *span).ok(),
            _ => None,
        };
        let Some((place, _)) = place.filter(|(_, ty)| !ty.optional && ty.kind == Kind::Int) else {
            let _ = self.number(expr, env)?;
            return Ok("None".to_owned());
        };
        let target = place_code(&place, &self.expressions);
        let value = format!("({target}) as i64");
        let control = self.kept_control(target.to_owned(), true, env);
        Ok(format!("Some(({value}, {control}))"))
    }

    /// What `page_count` says of a `ScrollView`: an optional page count.
    fn page_count(&mut self, attrs: &[&'a Attr], env: &Bindings<'a>) -> Result<String, Failure> {
        let Some(attr) = attrs.iter().find(|attr| attr.name.as_str() == "page_count") else {
            return Ok("None".to_owned());
        };
        let expr = prop(attr)?;
        let value =
            self.expressions
                .compile_in(expr, &env.values, Some(ValType::plain(Kind::Int)))?;
        if value.optional || value.kind != Kind::Int {
            return Err((attr.span, "expected an Int expression for `page_count`"));
        }
        Ok(format!("Some(({}) as i64)", self.expressions.code(value)))
    }

    /// What `end_threshold` says of a `ScrollView`: the fraction of scrollable
    /// extent at which `end_reached` fires (default `0.8`).
    fn end_threshold(
        &mut self,
        attrs: &[&'a Attr],
        has_end: bool,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let value = match attrs
            .iter()
            .find(|attr| attr.name.as_str() == "end_threshold")
        {
            Some(attr) => Some(self.number(prop(attr)?, env)?),
            None => None,
        };
        if !has_end {
            return Ok("None".to_owned());
        }
        Ok(format!("Some({})", value.as_deref().unwrap_or("0.8_f32")))
    }

    /// What `pull_refresh` says of a `ScrollView`: whether downward over-drag
    /// at the top drives pull-to-refresh.
    fn pull_refresh(&mut self, attrs: &[&'a Attr], env: &Bindings<'a>) -> Result<String, Failure> {
        let Some(attr) = attrs
            .iter()
            .find(|attr| attr.name.as_str() == "pull_refresh")
        else {
            return Ok("false".to_owned());
        };
        self.compile_bool_prop(attr, env)
    }

    /// Compiles a no-payload `ScrollView` event handler (`end_reached` or
    /// `refresh`) into an action index.
    fn scroll_action(
        &mut self,
        attrs: &[&'a Attr],
        name: &str,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let Some(attr) = attrs
            .iter()
            .find(|attr| attr.name.as_str() == name && matches!(attr.kind, AttrKind::Event { .. }))
        else {
            return Ok("None".to_owned());
        };
        let AttrKind::Event { action, payload } = &attr.kind else {
            return Ok("None".to_owned());
        };
        if payload.is_some() {
            return Err((attr.span, "this event gives no value"));
        }
        let body = self.action(action, env, 0)?;
        let code = self.build_action_code(&body, env);
        let number = self.action_id_expr(self.model.actions.len());
        self.model.actions.push(code);
        Ok(format!("Some({number})"))
    }

    /// What `collapse_header` and `collapse_min` say of a `ScrollView`.
    /// Returns `(collapse_header_expr, collapse_min_expr, binds_fraction)`.
    fn collapse(
        &mut self,
        attrs: &[&'a Attr],
        env: &Bindings<'a>,
    ) -> Result<(String, String, bool), Failure> {
        let header_attr = attrs
            .iter()
            .find(|attr| attr.name.as_str() == "collapse_header")
            .copied();
        let min_attr = attrs
            .iter()
            .find(|attr| attr.name.as_str() == "collapse_min")
            .copied();
        let collapse_min = match min_attr {
            Some(attr) => format!("Some({})", self.number(prop(attr)?, env)?),
            None => "None".to_owned(),
        };
        let Some(attr) = header_attr else {
            return Ok(("false".to_owned(), collapse_min, false));
        };
        let expr = prop(attr)?;
        match token(expr) {
            Some("false") => return Ok(("false".to_owned(), collapse_min, false)),
            Some("true") => return Ok(("true".to_owned(), collapse_min, true)),
            _ => {}
        }
        let on = self.compile_bool_prop(attr, env)?;
        Ok((on, collapse_min, true))
    }

    /// The node that says how an element written with `attrs` scrolls. What it
    /// says is taken out of them. Returns the generated code and, when
    /// `collapse_header` binds `scroll_fraction`, the scroll id.
    pub(super) fn scroll(
        &mut self,
        attrs: &mut Vec<&'a Attr>,
        env: &Bindings<'a>,
    ) -> Result<(String, Option<usize>), Failure> {
        let scrolls = axes(attrs)?;
        let snap = self.snap(attrs, env)?;
        let snap_align = self.snap_align(attrs, env)?;
        let snap_spring = self.snap_spring(attrs, env)?;
        let page = self.page_binding(attrs, env)?;
        let page_count = self.page_count(attrs, env)?;
        let end_reached = self.scroll_action(attrs, "end_reached", env)?;
        let end_threshold = self.end_threshold(attrs, end_reached != "None", env)?;
        let pull_refresh = self.pull_refresh(attrs, env)?;
        let refresh = self.scroll_action(attrs, "refresh", env)?;
        let (collapse_header, collapse_min, binds_fraction) = self.collapse(attrs, env)?;
        let mut along = [const { String::new() }; 2];
        for (i, name) in ["x", "y"].into_iter().enumerate() {
            along[i] = match offset(attrs, i, name)? {
                Some(at) => self.along(at, env)?,
                None if scrolls[i] => "Along::Own".to_owned(),
                None => "Along::Still".to_owned(),
            };
        }
        attrs.retain(|attr| {
            let name = attr.name.as_str();
            !(matches!(
                name,
                "offset"
                    | "snap"
                    | "snap_align"
                    | "snap_spring"
                    | "page"
                    | "page_count"
                    | "end_threshold"
                    | "pull_refresh"
                    | "collapse_header"
                    | "collapse_min"
            ) || (matches!(name, "end_reached" | "refresh")
                && matches!(attr.kind, AttrKind::Event { .. })))
        });
        let slot = self.motions;
        let id = self.motion_id();
        // Handlers run after the visit. Keep the value on this mounted
        // instance so a different row or route cannot overwrite it.
        let (before, fraction, after) = if binds_fraction {
            self.scopes[self.cur_scope].header_fractions.push(slot);
            let owner = self.scope_child_prefix(self.cur_scope);
            (
                "let mut _fraction = 0.0_f64;\n",
                "Some(&mut _fraction)",
                format!("{owner}fraction_{slot}.set(_fraction);\n"),
            )
        } else {
            ("", "None", String::new())
        };
        let code = format!(
            "{before}send(Node::Scroll {{ id: {id}, along: [{}], snap: {snap}, snap_align: {snap_align}, snap_spring: {snap_spring}, page: {page}, page_count: {page_count}, end_threshold: {end_threshold}, end_reached: {end_reached}, pull_refresh: {pull_refresh}, refresh: {refresh}, collapse_header: {collapse_header}, collapse_min: {collapse_min}, scroll_fraction: {fraction} }});\n{after}",
            along.join(", ")
        );
        Ok((code, binds_fraction.then_some(slot)))
    }

    /// Registers or reuses a slider write-back control for a scroll/page var.
    fn kept_control(&mut self, target: String, is_int: bool, env: &Bindings<'a>) -> String {
        let (payload, differs) = if is_int {
            ("_raw.round() as i64", "_old != _payload")
        } else {
            ("_raw", "_old.to_bits() != _payload.to_bits()")
        };
        let mut body = String::new();
        let _ = writeln!(
            body,
            "let _payload = {payload};\nlet _old = {target};\nif {differs} {{ {target} = _payload; update.changed = true; }}"
        );
        let id = self.model.controls.len();
        let shared = *self
            .model
            .scroll_controls
            .entry((self.cur_scope, target))
            .or_insert(id);
        let control = self.control_id_expr(shared);
        if shared == id {
            let (dynamic, code) = self.build_action_code(&body, env);
            self.model.controls.push(ControlCode {
                kind: ControlKind::Slider,
                dynamic,
                code,
                submit: String::new(),
            });
        }
        self.site += 1;
        control
    }

    /// Where one axis is: in a `var`, which is written as it moves, or where a
    /// value says.
    fn along(&mut self, at: &'a Expr, env: &Bindings<'a>) -> Result<String, Failure> {
        let place = match at {
            Expr::Ident(name, span) => self.resolve_place(env, name, &[], *span).ok(),
            _ => None,
        };
        let numeric = |ty: ValType| !ty.optional && matches!(ty.kind, Kind::Int | Kind::Float);
        let Some((place, ty)) = place.filter(|(_, ty)| numeric(*ty)) else {
            return Ok(format!("Along::At({})", self.number(at, env)?));
        };
        let target = place_code(&place, &self.expressions);
        let value = format!("({target}) as f32");
        let control = self.kept_control(target.to_owned(), ty.kind == Kind::Int, env);
        Ok(format!("Along::Kept({value}, {control})"))
    }
}
