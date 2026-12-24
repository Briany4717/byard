//! The syntax tree, as the resolver leaves it: names canonical, types checked,
//! `match` written out as the chain it means.

use std::sync::Arc;

use super::{Reader, Views, Wire, Writer, wire_enum, wire_struct};
use crate::parser::ast::{
    Arg, Arm, AssignOp, Attr, AttrKind, BinOp, Breakpoint, ConstDecl, ElementNode, ElementSpans,
    EnumDecl, Expr, FnDecl, LifecycleKind, Member, NumFormat, Param, Pattern, PostfixOp,
    RecordDecl, RecordField, RemoteState, ResultArm, RouteKind, StateBlock, StrPart, StyleRule,
    StyleStateKind, Type, UnOp, ViewDecl, ViewportAxis, ViewportCond, ViewportOp,
};

/// What every view of a program has a handle to, written once.
struct Shared {
    helpers: Arc<Vec<FnDecl>>,
    records: Arc<Vec<RecordDecl>>,
    consts: Arc<Vec<ConstDecl>>,
    enums: Arc<Vec<EnumDecl>>,
    editions: Arc<crate::edition::EditionMap>,
}

wire_struct! {
    Shared { helpers, records, consts, enums, editions }
}

impl Wire for Views {
    fn write(&self, out: &mut Writer) {
        out.length(self.0.len());
        let Some(first) = self.0.first() else {
            return;
        };
        // The resolver gives every view the same five tables.
        Shared {
            helpers: Arc::clone(&first.helpers),
            records: Arc::clone(&first.records),
            consts: Arc::clone(&first.consts),
            enums: Arc::clone(&first.enums),
            editions: Arc::clone(&first.editions),
        }
        .write(out);
        for view in &self.0 {
            let ViewDecl {
                name,
                params,
                body,
                span,
                private,
                helpers: _,
                records: _,
                consts: _,
                enums: _,
                editions: _,
            } = view;
            name.write(out);
            params.write(out);
            body.write(out);
            span.write(out);
            private.write(out);
        }
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let length = input.length()?;
        if length == 0 {
            return Some(Self(Vec::new()));
        }
        let shared = Shared::read(input)?;
        (0..length)
            .map(|_| {
                Some(ViewDecl {
                    name: Wire::read(input)?,
                    params: Wire::read(input)?,
                    body: Wire::read(input)?,
                    span: Wire::read(input)?,
                    private: Wire::read(input)?,
                    helpers: Arc::clone(&shared.helpers),
                    records: Arc::clone(&shared.records),
                    consts: Arc::clone(&shared.consts),
                    enums: Arc::clone(&shared.enums),
                    editions: Arc::clone(&shared.editions),
                })
            })
            .collect::<Option<_>>()
            .map(Self)
    }
}

impl<B: Wire> Wire for Arm<B> {
    fn write(&self, out: &mut Writer) {
        let Self {
            pattern,
            body,
            span,
        } = self;
        pattern.write(out);
        body.write(out);
        span.write(out);
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some(Self {
            pattern: Wire::read(input)?,
            body: Wire::read(input)?,
            span: Wire::read(input)?,
        })
    }
}

/// Without its declaration: only the element of a native or a platform view
/// has one, and neither is in a program a bundle is made of.
impl Wire for ElementNode {
    fn write(&self, out: &mut Writer) {
        let Self {
            declaration: _,
            name,
            content,
            attrs,
            action,
            children,
            anchor_name,
            spans,
            span,
        } = self;
        name.write(out);
        content.write(out);
        attrs.write(out);
        action.write(out);
        children.write(out);
        anchor_name.write(out);
        spans.write(out);
        span.write(out);
    }

    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some(Self {
            declaration: None,
            name: Wire::read(input)?,
            content: Wire::read(input)?,
            attrs: Wire::read(input)?,
            action: Wire::read(input)?,
            children: Wire::read(input)?,
            anchor_name: Wire::read(input)?,
            spans: Wire::read(input)?,
            span: Wire::read(input)?,
        })
    }
}

wire_struct! {
    Param { name, ty, default, bind, optional, span }
    RecordDecl { name, type_params, fields, private, context, store, persist, span }
    RecordField { name, ty, optional, default }
    ConstDecl { name, ty, init, private, span }
    EnumDecl { name, cases, fields, private, span }
    FnDecl { name, type_params, params, ret, body, private, span }
    ResultArm { binding, action, span }
    ElementSpans { name, content, attrs, children }
    Attr { name, axis, kind, span }
    StateBlock { states, remote, attrs, viewport, span }
    RemoteState { name, kind, span, target }
    ViewportCond { axis, op, breakpoint }
    StyleRule { class, attrs, span }
    Arg { name, value, bind, span }
    NumFormat { group, decimals, width, zero, align, fill, percent }
}

wire_enum! {
    Type {
        Named { name, args, span },
        Optional { inner, span },
        Function { params, ret, span },
    }
    Pattern {
        Case { enum_name, name, binds, span },
        Literal(value),
        Else(span),
    }
    Member {
        Var { name, ty, init, span },
        Let { name, ty, init, span },
        Fn { name, type_params, params, ret, body, span },
        Inject { ty, name, span },
        Provide { ty, fields, span },
        Element(node),
        Match { scrutinee, arms, span },
        For { var, index, iter, key, body, span },
        When { binding, cond, then, els, span },
        Route { kind, pattern, params, body, pattern_span, span },
        Lifecycle { kind, binding, action, span },
        Timer { every, dur, action, span },
        Shortcut { chord, chord_span, attrs, action, span },
        Measure { action, span },
        Change { watched, action, span },
        MemoryPressure { param, param_span, action, span },
        Style { rules, span },
        Expr(value),
    }
    LifecycleKind { Mount, Unmount, Open, NotificationClick }
    RouteKind { Route, Tab }
    AttrKind {
        Prop { value },
        Event { payload, action },
        Spread { value },
    }
    StyleStateKind {
        Hover, Pressed, Focused, Disabled, Checked, Selected, Invalid, Indeterminate, Dragging,
        FocusVisible, FocusWithin, Enter, Leave, DropTarget,
    }
    ViewportAxis { Width, Height }
    ViewportOp { AtLeast, Below }
    Breakpoint { Named(name, span), Px(px) }
    BinOp { Add, Sub, Mul, Div, Rem, Eq, Ne, Lt, Le, Gt, Ge, And, Or, Otherwise, Range }
    UnOp { Not, Neg }
    AssignOp { Assign, Add, Sub }
    PostfixOp { Inc, Dec }
    StrPart { Text(text), Interp(value, format) }
    Expr {
        IntLit(value, span),
        FloatLit(value, span),
        AngleLit(value, span),
        StrLit(parts, span),
        Ident(name, span),
        Array(items, span),
        Tuple(items, span),
        ClassRef(name, span),
        Member { base, field, span },
        Match { scrutinee, arms, span },
        OptionalMember { base, field, span },
        Call { callee, args, span },
        ControllerCall { call, each, done, ok, err, latest, span },
        Lambda { params, types, body, slot, span },
        Block(steps, span),
        SlotBlock { members, span },
        Assign { target, op, value, span },
        Postfix { target, op, span },
        Unary { op, rhs, span },
        Index { base, index, span },
        Record { fields, spread, span },
        Binary { op, lhs, rhs, span },
        Ternary { cond, then, els, span },
        If { cond, then, els, span },
        Cast { value, ty, span },
        DurationLit(ms, span),
        MapLit(entries, span),
        ForEach { var, index, iter, body, span },
        Return(span),
        Let { name, ty, value, span },
        Animated { value, anim, span },
        KeyframeStep { percent, value, easing, span },
        StyleValue { attrs, states, span },
        Merge { left, right, span },
        Error(span),
    }
}
