//! `ScrollView`: a column whose content goes past its edge and is scrolled to.
//! The host moves it. What the view says is where it is, or which `var` keeps
//! that.

use std::fmt::Write as _;

use super::controls::{ControlCode, ControlKind, place_code};
use super::effects::curve_code;
use super::expr::{Kind, ValType};
use super::layout::{prop, token};
use super::{Bindings, Failure, Lower};
use crate::interp::anim::resolve_curve_in;
use crate::parser::ast::{Attr, AttrKind, ElementNode, Expr, Member};
use crate::symbol::Symbol;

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
pub(super) struct Rows {
    /// How tall each of them is, or none while all of them are visited.
    tall: String,
    /// How tall the view is, or none for what the window has room for.
    room: String,
}

impl Rows {
    /// Asks the host which of `count` rows are in view, into `_shown_{id}`.
    pub(super) fn ask(&self, id: usize, count: &str) -> String {
        let Self { tall, room } = self;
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
    ) -> Result<Option<Rows>, Failure> {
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
        let [Some(windowed), Some(tall)] = said else {
            return Ok(None);
        };
        let span = windowed.span;
        let windowed = self.compile_bool_prop(windowed, env)?;
        let tall = self.number(prop(tall)?, env)?;
        if axes(attrs)? != [false, true] {
            return Ok(None);
        }
        let drawn = |member: &&Member| !matches!(member, Member::Measure { .. });
        let mut inside = el.children.iter().filter(drawn);
        let (Some(Member::Element(list)), None) = (inside.next(), inside.next()) else {
            return Ok(None);
        };
        let one = match list.children.as_slice() {
            [Member::For { body, .. }] => body
                .iter()
                .filter(|member| !matches!(member, Member::Let { .. } | Member::Inject { .. }))
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        if !matches!(list.name.as_str(), "Column" | "Box")
            || !matches!(one[..], [Member::Element(_)])
        {
            return Err((
                span,
                "a windowed ScrollView has a Column of one `for`, with one element in it, in native views",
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
    fn snap_spring(&self, attrs: &[&'a Attr]) -> Result<String, Failure> {
        let Some(attr) = attrs
            .iter()
            .find(|attr| attr.name.as_str() == "snap_spring")
        else {
            return Ok("None".to_owned());
        };
        let value = prop(attr)?;
        let theme = self.expressions.theme;
        let curve = resolve_curve_in(value, Some(theme))
            .map_err(|_| (attr.span, "this animation is not one of the language's"))?;
        Ok(format!("Some({})", curve_code(curve)))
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

    /// The node that says how an element written with `attrs` scrolls. What it
    /// says is taken out of them.
    pub(super) fn scroll(
        &mut self,
        attrs: &mut Vec<&'a Attr>,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let scrolls = axes(attrs)?;
        let snap = self.snap(attrs, env)?;
        let snap_align = self.snap_align(attrs, env)?;
        let snap_spring = self.snap_spring(attrs)?;
        let page = self.page_binding(attrs, env)?;
        let page_count = self.page_count(attrs, env)?;
        let mut along = [const { String::new() }; 2];
        for (i, name) in ["x", "y"].into_iter().enumerate() {
            along[i] = match offset(attrs, i, name)? {
                Some(at) => self.along(at, env)?,
                None if scrolls[i] => "Along::Own".to_owned(),
                None => "Along::Still".to_owned(),
            };
        }
        attrs.retain(|attr| {
            !matches!(
                attr.name.as_str(),
                "offset" | "snap" | "snap_align" | "snap_spring" | "page" | "page_count"
            )
        });
        let id = self.motion_id();
        Ok(format!(
            "send(Node::Scroll {{ id: {id}, along: [{}], snap: {snap}, snap_align: {snap_align}, snap_spring: {snap_spring}, page: {page}, page_count: {page_count} }});\n",
            along.join(", ")
        ))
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
