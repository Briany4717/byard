//! Golden parses and targeted parser unit tests (RFC-0002 §"Grammar").

use super::ast::*;
use super::{MAX_NESTING, ParsedFile, parse};
use crate::symbol::Symbol;

fn sym(s: &str) -> Symbol {
    Symbol::intern(s)
}

/// Parses `src`, asserting it produced exactly one view and no diagnostics.
fn one_view(src: &str) -> ViewDecl {
    let parsed = parse(src);
    assert!(
        parsed.errors.is_empty(),
        "unexpected diagnostics: {:#?}",
        parsed.errors
    );
    assert_eq!(parsed.views.len(), 1, "expected exactly one view");
    parsed.views.into_iter().next().unwrap()
}

fn as_element(member: &Member) -> &ElementNode {
    match member {
        Member::Element(e) => e,
        other => panic!("expected element, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Golden parses (the four canonical examples).
// ---------------------------------------------------------------------------

#[test]
fn golden_counter() {
    // RFC-0003 §"Mutating the view".
    let src = r#"
View Counter() {
    var count = 0
    Column #[gap: 8, p: 16] {
        Text("Count: {count}")
        Button("+") => count++
        Button("−") #[tap => count--]
        Button("Reset") #[tap => count = 0]
    }
}
"#;
    let view = one_view(src);
    assert_eq!(view.name, sym("Counter"));
    assert_eq!(view.body.len(), 2);
    assert!(matches!(&view.body[0], Member::Var { name, .. } if *name == sym("count")));

    let column = as_element(&view.body[1]);
    assert_eq!(column.name, sym("Column"));
    assert_eq!(column.attrs.len(), 2);
    assert_eq!(column.children.len(), 4);

    // Text("Count: {count}") → [Text("Count: "), Interp(count)]
    let text = as_element(&column.children[0]);
    let Expr::StrLit(parts, _) = &text.content[0].value else {
        panic!("expected string literal content");
    };
    assert_eq!(parts.len(), 2);
    assert!(matches!(&parts[0], StrPart::Text(t) if t == "Count: "));
    assert!(
        matches!(&parts[1], StrPart::Interp(e, _) if matches!(**e, Expr::Ident(ref s, _) if *s == sym("count")))
    );

    // Button("+") => count++   (action shorthand)
    let plus = as_element(&column.children[1]);
    assert!(matches!(
        &plus.action,
        Some(Expr::Postfix {
            op: PostfixOp::Inc,
            ..
        })
    ));

    // Button("−") #[tap => count--]   (explicit event)
    let minus = as_element(&column.children[2]);
    assert_eq!(minus.attrs.len(), 1);
    assert_eq!(minus.attrs[0].name, sym("tap"));
    assert!(matches!(
        &minus.attrs[0].kind,
        AttrKind::Event {
            payload: None,
            action: Expr::Postfix {
                op: PostfixOp::Dec,
                ..
            }
        }
    ));

    // Button("Reset") #[tap => count = 0]   (assignment action)
    let reset = as_element(&column.children[3]);
    assert!(matches!(
        &reset.attrs[0].kind,
        AttrKind::Event {
            action: Expr::Assign {
                op: AssignOp::Assign,
                ..
            },
            ..
        }
    ));
}

#[test]
fn golden_user_card() {
    // Erratum canonical / RFC-0002 §"at a glance".
    let src = r#"
View UserCard() {
    var clicks = 0
    inject AppEnvironment as env

    Column #[gap: 12, bg: env.theme.surface, radius: 16, p: 20] {
        Text("Clicks: {clicks}") #[typo: m3.titleLarge]
        Button("Action") => clicks++
    }
}
"#;
    let view = one_view(src);
    assert_eq!(view.name, sym("UserCard"));
    assert_eq!(view.body.len(), 3);
    assert!(matches!(&view.body[0], Member::Var { name, .. } if *name == sym("clicks")));
    assert!(matches!(
        &view.body[1],
        Member::Inject { ty: Type::Named { name, .. }, name: bind, .. }
            if *name == sym("AppEnvironment") && *bind == sym("env")
    ));

    let column = as_element(&view.body[2]);
    assert_eq!(column.attrs.len(), 4);
    // bg: env.theme.surface  → nested member access
    let bg = &column.attrs[1];
    assert_eq!(bg.name, sym("bg"));
    assert!(matches!(
        &bg.kind,
        AttrKind::Prop {
            value: Expr::Member { .. }
        }
    ));

    let button = as_element(&column.children[1]);
    assert!(matches!(
        &button.action,
        Some(Expr::Postfix {
            op: PostfixOp::Inc,
            ..
        })
    ));
}

#[test]
fn golden_search() {
    // RFC-0002 §"State, derived values", exercises typed var, let/fn memos,
    // lambdas, for/when, and a scoped style block.
    let src = r#"
View Search() {
    var query = ""
    var items: List<Str> = ["apple", "pear", "plum"]

    let filtered = items.filter(|x| x.starts_with(query))
    fn greeting() -> Str => filtered.is_empty() ? "No matches" : "Results"

    Column #[gap: 8, p: 16] {
        Text(greeting()) #[style: .title]
        TextField #[bind: query, placeholder: "Filter…"]

        for item in filtered {
            Text(item) #[style: .row]
        }
        when filtered.is_empty() {
            Text("Nothing here") #[style: .muted]
        }
    }

    style {
        .title #[size: 20, weight: bold]
        .row   #[p: (4, 8)]
        .muted #[color: 0x888888]
    }
}
"#;
    let view = one_view(src);
    assert_eq!(view.name, sym("Search"));

    // var items: List<Str> = [...]
    let Member::Var {
        ty: Some(Type::Named { name, args, .. }),
        init: Expr::Array(elems, _),
        ..
    } = &view.body[1]
    else {
        panic!("expected typed array var, got {:?}", view.body[1]);
    };
    assert_eq!(*name, sym("List"));
    assert_eq!(args.len(), 1);
    assert_eq!(elems.len(), 3);

    // let filtered = items.filter(|x| ...)
    assert!(matches!(
        &view.body[2],
        Member::Let { init: Expr::Call { .. }, name, .. } if *name == sym("filtered")
    ));

    // fn greeting() -> Str => ... ? ... : ...
    let Member::Fn {
        ret: Some(Type::Named { name: ret, .. }),
        body,
        ..
    } = &view.body[3]
    else {
        panic!("expected fn with return type");
    };
    assert_eq!(*ret, sym("Str"));
    assert!(matches!(body, Expr::Ternary { .. }));

    // The Column has Text, TextField, a `for`, and a `when`.
    let column = as_element(&view.body[4]);
    assert_eq!(column.children.len(), 4);
    assert!(matches!(&column.children[2], Member::For { var, .. } if *var == sym("item")));
    assert!(matches!(
        &column.children[3],
        Member::When { els: None, .. }
    ));

    // #[style: .title] resolves to a class reference value.
    let text = as_element(&column.children[0]);
    assert!(matches!(
        &text.attrs[0].kind,
        AttrKind::Prop { value: Expr::ClassRef(c, _) } if *c == sym("title")
    ));

    // The scoped style block has three rules.
    let Member::Style { rules, .. } = &view.body[5] else {
        panic!("expected style block");
    };
    assert_eq!(rules.len(), 3);
    assert_eq!(rules[0].class, sym("title"));
}

#[test]
fn golden_profile_card() {
    // RFC-0005 §"Guide-level", params with a type, hex colors, a Len pair,
    // a nested interpolated string, and a `=> follow()` action.
    let src = r#"
View ProfileCard(name: Str) {
    var liked = false

    Column #[gap: 12, p: 16, bg: 0x1E1E1E, radius: 16, width: 280] {
        Row #[gap: 8, align: center] {
            Image("avatar.png") #[width: 40, height: 40, radius: 20, fit: cover]
            Text(name) #[typo: titleMedium]
            Spacer #[grow: 1]
            Toggle #[bind: liked]
        }
        Text("{name} {liked ? \"♥ liked\" : \"\"}") #[color: 0xAAAAAA, lines: 1]
        Button("Follow") #[bg: 0x3B82F6, radius: 8, p: (8, 16)] => follow()
    }
}
"#;
    let view = one_view(src);
    assert_eq!(view.name, sym("ProfileCard"));
    assert_eq!(view.params.len(), 1);
    assert!(matches!(
        &view.params[0],
        Param { name, ty: Some(Type::Named { name: ty, .. }), .. }
            if *name == sym("name") && *ty == sym("Str")
    ));

    let column = as_element(&view.body[1]);
    // bg: 0x1E1E1E lexed as a hex int.
    assert!(matches!(
        &column.attrs[2].kind,
        AttrKind::Prop { value: Expr::IntLit(v, _) } if *v == 0x001E_1E1E
    ));

    let row = as_element(&column.children[0]);
    assert_eq!(row.children.len(), 4);
    // fit: cover → enum token as an identifier.
    let image = as_element(&row.children[0]);
    assert!(matches!(
        &image.attrs[3].kind,
        AttrKind::Prop { value: Expr::Ident(c, _) } if *c == sym("cover")
    ));

    // The interpolated string with nested escaped strings inside the ternary.
    let text = as_element(&column.children[1]);
    let Expr::StrLit(parts, _) = &text.content[0].value else {
        panic!("expected interpolated string");
    };
    // [Interp(name), Text(" "), Interp(ternary)]
    assert!(matches!(&parts[0], StrPart::Interp(_, _)));
    assert!(
        parts
            .iter()
            .any(|p| matches!(p, StrPart::Interp(e, _) if matches!(**e, Expr::Ternary { .. })))
    );

    // Button("Follow") #[... p: (8, 16)] => follow()
    let button = as_element(&column.children[2]);
    assert!(matches!(
        &button.attrs[2].kind,
        AttrKind::Prop { value: Expr::Tuple(items, _) } if items.len() == 2
    ));
    assert!(matches!(&button.action, Some(Expr::Call { .. })));
}

// ---------------------------------------------------------------------------
// Targeted unit tests.
// ---------------------------------------------------------------------------

#[test]
fn prop_vs_event_attributes() {
    let view = one_view("View V() { Box #[gap: 12, tap => x++, move(e) => y = e.pos] }");
    let el = as_element(&view.body[0]);
    assert_eq!(el.attrs.len(), 3);
    assert!(matches!(&el.attrs[0].kind, AttrKind::Prop { .. }));
    assert!(matches!(
        &el.attrs[1].kind,
        AttrKind::Event { payload: None, .. }
    ));
    assert!(matches!(
        &el.attrs[2].kind,
        AttrKind::Event { payload: Some(p), .. } if *p == sym("e")
    ));
}

#[test]
fn sub_property_axis_parses_and_carries_the_base_name_plus_axis() {
    // RFC-0011 `translate.y: 2`, one axis of a two-axis prop, set inline
    // without a tuple.
    let view = one_view("View V() { Box #[translate.y: 2, gap: 12] }");
    let el = as_element(&view.body[0]);
    assert_eq!(el.attrs.len(), 2);
    assert_eq!(el.attrs[0].name, sym("translate"));
    assert_eq!(el.attrs[0].axis, Some(sym("y")));
    assert!(matches!(
        &el.attrs[0].kind,
        AttrKind::Prop {
            value: Expr::IntLit(2, _)
        }
    ));

    // An ordinary attribute (no dot) always has `axis: None`.
    assert_eq!(el.attrs[1].name, sym("gap"));
    assert_eq!(el.attrs[1].axis, None);
}

#[test]
fn angle_literal_parses_as_an_angle_lit_expr() {
    let view = one_view("View V() { Box #[rotate: 90deg] }");
    let el = as_element(&view.body[0]);
    assert!(matches!(
        &el.attrs[0].kind,
        AttrKind::Prop { value: Expr::AngleLit(rad, _) }
            if (*rad - std::f64::consts::FRAC_PI_2).abs() < 1e-9
    ));
}

#[test]
fn negative_numeric_literals_parse() {
    // Byld has no binary arithmetic; a leading `-` is the sign of a numeric
    // literal. `translate: (-8, 4)` must parse, not raise a parse error.
    let view = one_view("View V() { Box #[translate: (-8, 4)] }");
    let el = as_element(&view.body[0]);
    let AttrKind::Prop {
        value: Expr::Tuple(args, _),
    } = &el.attrs[0].kind
    else {
        panic!("expected a tuple value");
    };
    assert!(matches!(&args[0].value, Expr::IntLit(-8, _)));
    assert!(matches!(&args[1].value, Expr::IntLit(4, _)));

    // Negative float and negative angle literals too.
    let view = one_view("View V() { Box #[scale: -1.5, rotate: -90deg] }");
    let el = as_element(&view.body[0]);
    assert!(matches!(
        &el.attrs[0].kind,
        AttrKind::Prop { value: Expr::FloatLit(f, _) } if (*f + 1.5).abs() < 1e-9
    ));
    assert!(matches!(
        &el.attrs[1].kind,
        AttrKind::Prop { value: Expr::AngleLit(rad, _) }
            if (*rad + std::f64::consts::FRAC_PI_2).abs() < 1e-9
    ));
}

#[test]
fn bare_minus_without_a_number_is_a_targeted_error() {
    // `-` not followed by a number must report the specific diagnostic, not a
    // silent drop or a generic "expected an expression".
    let parsed = parse("View V() { Box #[translate: (-, 4)] }");
    assert!(!parsed.errors.is_empty(), "{:?}", parsed.errors);
}

#[test]
fn with_animation_binds_the_whole_ternary_as_the_value() {
    // RFC-0010: `a ? b : c with k` groups as `(a ? b : c) with k`, the whole
    // conditional is the animated value, not just the else-branch.
    let view = one_view("View V() { Box #[radius: pressed ? 3 : 10 with anim.spring()] }");
    let el = as_element(&view.body[0]);
    let AttrKind::Prop {
        value: Expr::Animated { value, anim, .. },
    } = &el.attrs[0].kind
    else {
        panic!("expected an Animated value, got {:?}", el.attrs[0].kind);
    };
    assert!(
        matches!(value.as_ref(), Expr::Ternary { .. }),
        "the ternary must be the animated value"
    );
    assert!(
        matches!(anim.as_ref(), Expr::Call { .. }),
        "the anim side must be the `anim.spring()` call"
    );
}

#[test]
fn with_animation_optional_parens_and_named_args_parse() {
    // Bare call, named-arg call, and a `200ms` duration literal all parse.
    one_view("View V() { Box #[scale: hovered ? 1.05 : 1.0 with anim.spring()] }");
    one_view(
        "View V() { Box #[scale: hovered ? 1.05 : 1.0 with anim.spring(stiffness: 210, damping: 20)] }",
    );
    one_view("View V() { Box #[opacity: shown ? 1.0 : 0.0 with anim.linear(200ms)] }");
}

#[test]
fn a_for_loop_may_bind_an_index_before_its_item() {
    // RFC-0025 §"Stagger" reads the item's position: `for i, item in items`.
    let view = one_view("View V() { Column { for i, item in [1, 2] { Text(item) } } }");
    let column = as_element(&view.body[0]);
    let Member::For { var, index, .. } = &column.children[0] else {
        panic!("expected a for loop, got {:?}", column.children[0]);
    };
    assert_eq!(*var, sym("item"));
    assert_eq!(index.as_ref(), Some(&sym("i")));
    // The one-name form still binds only the item.
    let view = one_view("View V() { Column { for item in [1, 2] { Text(item) } } }");
    let column = as_element(&view.body[0]);
    assert!(matches!(
        &column.children[0],
        Member::For { var, index: None, .. } if *var == sym("item")
    ));
}

#[test]
fn a_for_loop_may_be_keyed_and_key_is_not_reserved() {
    // RFC-0068 §4b: `key` is read after the list, and only there.
    let view = one_view("View V() { Column { for i, t in ts key t.id { Text(t.name) } } }");
    let column = as_element(&view.body[0]);
    let Member::For {
        var, index, key, ..
    } = &column.children[0]
    else {
        panic!("expected a for loop, got {:?}", column.children[0]);
    };
    assert_eq!(*var, sym("t"));
    assert_eq!(index.as_ref(), Some(&sym("i")));
    assert!(matches!(key, Some(Expr::Member { .. })), "{key:?}");
    // Without it there is none.
    let view = one_view("View V() { Column { for t in ts { Text(t) } } }");
    let column = as_element(&view.body[0]);
    assert!(matches!(&column.children[0], Member::For { key: None, .. }));
    // A binding called `key` keeps working: as the list, as the loop variable,
    // as the key itself, and as a plain name.
    one_view("View V() { var key = 1\n Column { for k in key { Text(k) } } }");
    one_view("View V() { Column { for key in ks { Text(key) } } }");
    one_view("View V() { Column { for key in ks key key { Text(key) } } }");
    one_view("View V() { Column { for k in key key key { Text(k) } } }");
    one_view("View V() { let key = 2\n Text(key) }");
}

#[test]
fn animation_modifiers_and_second_durations_parse() {
    // RFC-0025 §4: repeat/reverse/delay/loop modifiers ride along as ordinary
    // named arguments, and a duration may be written in seconds.
    one_view("View V() { Box #[scale: 1.3 with anim.spring(repeat: infinite, reverse: true)] }");
    one_view("View V() { Box #[rotate: 360deg with anim.linear(1.5s, repeat: 3)] }");
    one_view("View V() { Box #[opacity: 1.0 with anim.spring(delay: i * 50ms)] }");
}

#[test]
fn a_seconds_duration_canonicalizes_to_milliseconds() {
    // `1.5s` and `1500ms` are the same literal after lexing (the `deg → rad`
    // precedent: units normalize at lex time).
    let view = one_view("View V() { Box #[opacity: 1.0 with anim.linear(1.5s)] }");
    let el = as_element(&view.body[0]);
    let AttrKind::Prop {
        value: Expr::Animated { anim, .. },
    } = &el.attrs[0].kind
    else {
        panic!("expected an Animated value");
    };
    let Expr::Call { args, .. } = anim.as_ref() else {
        panic!("expected the curve call");
    };
    assert!(matches!(args[0].value, Expr::IntLit(1500, _)));
}

#[test]
fn keyframe_steps_parse_with_percentages_and_per_segment_easing() {
    // RFC-0025 §4: `50%: 200 easeOut` is one step; the trailing identifier is
    // the segment's easing, and it must not be mistaken for the next argument.
    let view = one_view(
        "View V() { Box #[translate: anim.keyframes(0%: 0, 50%: 200 easeOut, 100%: 0, \
         duration: 2s, loop: true)] }",
    );
    let el = as_element(&view.body[0]);
    let AttrKind::Prop {
        value: Expr::Call { args, .. },
    } = &el.attrs[0].kind
    else {
        panic!("expected the keyframes call, got {:?}", el.attrs[0].kind);
    };
    let steps: Vec<_> = args
        .iter()
        .filter_map(|a| match &a.value {
            Expr::KeyframeStep {
                percent, easing, ..
            } => Some((
                *percent,
                easing.as_ref().map(|(n, _)| n.as_str().to_string()),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        steps,
        vec![(0.0, None), (0.5, Some("easeOut".to_string())), (1.0, None)]
    );
    // The modifiers after the steps stay ordinary named arguments.
    let named: Vec<_> = args
        .iter()
        .filter_map(|a| a.name.as_ref().map(|n| n.as_str().to_string()))
        .collect();
    assert_eq!(named, vec!["duration", "loop"]);
}

#[test]
fn a_keyframe_step_value_may_be_a_coordinate_pair() {
    // The step's value is a full expression, so a `translate` pair works.
    let view =
        one_view("View V() { Box #[translate: anim.keyframes(0%: (-100, 0), 100%: (300, 0))] }");
    let el = as_element(&view.body[0]);
    let AttrKind::Prop {
        value: Expr::Call { args, .. },
    } = &el.attrs[0].kind
    else {
        panic!("expected the keyframes call");
    };
    let Expr::KeyframeStep { value, .. } = &args[0].value else {
        panic!("expected a keyframe step");
    };
    assert!(matches!(value.as_ref(), Expr::Tuple(..)));
}

#[test]
fn style_value_and_spread_parse() {
    // RFC-0016: `let s = style { … }` binds a style value; `#[..s]` spreads it.
    let view = one_view(
        "View V() { let s = style { bg: 0x111111, radius: 4 } Box #[..s, color: 0xFFFFFF] }",
    );
    let Member::Let {
        init: Expr::StyleValue { attrs, .. },
        ..
    } = &view.body[0]
    else {
        panic!("expected `let = style {{}}`, got {:?}", view.body[0]);
    };
    assert_eq!(attrs.len(), 2, "the style holds two attributes");

    let el = as_element(&view.body[1]);
    assert!(
        matches!(&el.attrs[0].kind, AttrKind::Spread { .. }),
        "the first element attribute is a `..` spread"
    );
    assert!(
        matches!(&el.attrs[1].kind, AttrKind::Prop { .. }),
        "the inline attribute follows the spread"
    );
}

#[test]
fn function_types_parse() {
    let view = one_view("View V(onPick: Fn(ChangeEvent<Str>), test: Fn(Int) -> Bool) {}");
    let Type::Function { params, ret, .. } = view.params[0].ty.as_ref().unwrap() else {
        panic!("expected Fn type for onPick");
    };
    assert_eq!(params.len(), 1);
    assert!(ret.is_none());

    let Type::Function { params, ret, .. } = view.params[1].ty.as_ref().unwrap() else {
        panic!("expected Fn type for test");
    };
    assert_eq!(params.len(), 1);
    assert!(matches!(ret.as_deref(), Some(Type::Named { name, .. }) if *name == sym("Bool")));
}

#[test]
fn multiple_views_per_file() {
    let parsed = parse("View A() {}\nView B() {}");
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    assert_eq!(parsed.views.len(), 2);
    assert_eq!(parsed.views[0].name, sym("A"));
    assert_eq!(parsed.views[1].name, sym("B"));
}

#[test]
fn error_recovery_collects_multiple_diagnostics() {
    // Two independent malformed bindings must each be reported, and the view is
    // still returned (single-pass multi-diagnostic recovery).
    let parsed = parse("View Bad() {\n    var = 1\n    let = 2\n}");
    assert!(
        parsed.errors.len() >= 2,
        "expected ≥2 diagnostics, got {:#?}",
        parsed.errors
    );
    assert_eq!(parsed.views.len(), 1);
    assert_eq!(parsed.views[0].body.len(), 2);
}

#[test]
fn callback_param_type_is_a_function() {
    // RFC-0019: `on_tap: Fn()` declares a callback parameter; `Fn(Str)` carries
    // its argument types.
    let view = one_view("View W(on_tap: Fn(), on_change: Fn(Str)) { Text(\"x\") }");
    assert_eq!(view.params.len(), 2);
    assert!(matches!(
        view.params[0].ty,
        Some(Type::Function { ref params, .. }) if params.is_empty()
    ));
    let Some(Type::Function { params, .. }) = &view.params[1].ty else {
        panic!("expected Fn(Str), got {:?}", view.params[1].ty);
    };
    assert_eq!(params.len(), 1);
}

#[test]
fn callback_block_parses_as_lambda_over_block() {
    // RFC-0019: a `{ … }` action block in expression position parses as a
    // parameterless lambda whose body is an `Expr::Block` of statements.
    let view = one_view("View V() { Card(on_tap: { count++ x = 0 }) }");
    let card = as_element(&view.body[0]);
    let value = &card.content[0].value;
    let Expr::Lambda { params, body, .. } = value else {
        panic!("expected a Lambda, got {value:?}");
    };
    assert!(params.is_empty(), "no-arg callback");
    let Expr::Block(stmts, _) = body.as_ref() else {
        panic!("expected a Block body, got {body:?}");
    };
    assert_eq!(stmts.len(), 2, "two statements run in order");
}

#[test]
fn callback_block_with_params_and_empty_default() {
    // A `{|text| … }` header names the callback's arguments; `{}` is the empty
    // no-op default.
    let view = one_view("View V(on_change: Fn(Str) = {}) { Field(on_change: {|text| q = text}) }");
    // The default `{}` is a Lambda over an empty Block.
    let Some(Expr::Lambda { params, body, .. }) = &view.params[0].default else {
        panic!(
            "expected a Lambda default, got {:?}",
            view.params[0].default
        );
    };
    assert!(params.is_empty(), "{:?}", params);
    assert!(matches!(body.as_ref(), Expr::Block(s, _) if s.is_empty()));
    // The call-site block names its parameter.
    let field = as_element(&view.body[0]);
    let value = &field.content[0].value;
    let Expr::Lambda { params, .. } = value else {
        panic!("expected a Lambda, got {value:?}");
    };
    assert_eq!(params, &[sym("text")]);
}

#[test]
fn style_value_captures_base_attrs_and_state_blocks() {
    // RFC-0016: `style { … on <state> { … } }` collects base attributes and
    // interaction-state blocks into `Expr::StyleValue`.
    let view = one_view(
        "View V() {\n let b = style { bg: 1 on hover { bg: 2 } on pressed { scale: 0.97 } }\n}",
    );
    let Member::Let { init, .. } = &view.body[0] else {
        panic!("expected a let binding, got {:?}", view.body[0]);
    };
    let Expr::StyleValue { attrs, states, .. } = init else {
        panic!("expected a StyleValue, got {init:?}");
    };
    assert_eq!(attrs.len(), 1, "one base attribute");
    assert_eq!(states.len(), 2, "two state blocks");
    assert_eq!(states[0].states, vec![StyleStateKind::Hover]);
    assert_eq!(states[1].states, vec![StyleStateKind::Pressed]);
}

#[test]
fn style_value_parses_a_combined_state_selector() {
    // RFC-0024: `on focused+hover { … }` parses into a two-state block.
    let view = one_view(
        "View V() {\n let b = style { bg: 1 on focused+hover { bg: 2 } on checked { bg: 3 } }\n}",
    );
    let Member::Let { init, .. } = &view.body[0] else {
        panic!("expected a let binding, got {:?}", view.body[0]);
    };
    let Expr::StyleValue { states, .. } = init else {
        panic!("expected a StyleValue, got {init:?}");
    };
    assert_eq!(states.len(), 2);
    assert_eq!(
        states[0].states,
        vec![StyleStateKind::Focused, StyleStateKind::Hover]
    );
    assert_eq!(states[1].states, vec![StyleStateKind::Checked]);
}

// ---------------------------------------------------------------------------
// Binary arithmetic (`+ - * /`), the minimal surface RFC-0020's reactive
// shape parameters need (`sweep: percent * 3.6`).
// ---------------------------------------------------------------------------

/// Parses `View V() { let x = <src> }` and returns the initializer.
fn init_expr(src: &str) -> Expr {
    let view = one_view(&format!("View V() {{ let x = {src} }}"));
    let Member::Let { init, .. } = &view.body[0] else {
        panic!("expected a let binding, got {:?}", view.body[0]);
    };
    init.clone()
}

#[test]
fn multiplication_binds_tighter_than_addition() {
    // `a + b * c` groups as `a + (b * c)`.
    let e = init_expr("a + b * c");
    let Expr::Binary {
        op: BinOp::Add,
        rhs,
        ..
    } = &e
    else {
        panic!("expected top-level Add, got {e:?}");
    };
    assert!(
        matches!(rhs.as_ref(), Expr::Binary { op: BinOp::Mul, .. }),
        "rhs must be the product, got {rhs:?}"
    );
}

#[test]
fn same_precedence_is_left_associative() {
    // `a - b + c` groups as `(a - b) + c`; `a / b * c` as `(a / b) * c`.
    let e = init_expr("a - b + c");
    let Expr::Binary {
        op: BinOp::Add,
        lhs,
        ..
    } = &e
    else {
        panic!("expected top-level Add, got {e:?}");
    };
    assert!(matches!(lhs.as_ref(), Expr::Binary { op: BinOp::Sub, .. }));

    let e = init_expr("a / b * c");
    let Expr::Binary {
        op: BinOp::Mul,
        lhs,
        ..
    } = &e
    else {
        panic!("expected top-level Mul, got {e:?}");
    };
    assert!(matches!(lhs.as_ref(), Expr::Binary { op: BinOp::Div, .. }));
}

#[test]
fn arithmetic_groups_below_with_and_inside_ternary() {
    // `p * 360 with anim.spring()` animates the whole product (RFC-0010).
    let e = init_expr("p * 360 with anim.spring()");
    let Expr::Animated { value, .. } = &e else {
        panic!("expected Animated, got {e:?}");
    };
    assert!(matches!(
        value.as_ref(),
        Expr::Binary { op: BinOp::Mul, .. }
    ));

    // Arithmetic is available inside ternary branches.
    let e = init_expr("cond ? a + 1 : b * 2");
    let Expr::Ternary { then, els, .. } = &e else {
        panic!("expected Ternary, got {e:?}");
    };
    assert!(matches!(then.as_ref(), Expr::Binary { op: BinOp::Add, .. }));
    assert!(matches!(els.as_ref(), Expr::Binary { op: BinOp::Mul, .. }));
}

#[test]
fn unary_minus_still_parses_and_binary_minus_needs_a_left_operand() {
    // The numeric-sign form is untouched: `(-8, 0)` is a tuple of literals.
    let view = one_view("View V() { Box #[translate: (-8, 0)] {} }");
    let el = as_element(&view.body[0]);
    let AttrKind::Prop { value } = &el.attrs[0].kind else {
        panic!("expected a prop");
    };
    let Expr::Tuple(items, _) = value else {
        panic!("expected a tuple, got {value:?}");
    };
    assert!(matches!(items[0].value, Expr::IntLit(-8, _)));

    // With a left operand the same token is subtraction.
    let e = init_expr("a - 8");
    assert!(matches!(e, Expr::Binary { op: BinOp::Sub, .. }));
}

#[test]
fn shape_command_args_accept_arithmetic() {
    // The RFC-0020 headline: a reactive sweep expression inside a shape
    // command's argument list parses as ordinary named args.
    let view = one_view(
        "View V() { Canvas #[width: 48, height: 48] { \
           arc(cx: 24, cy: 24, r: 20, sweep: percent * 3.6, stroke: 0xFFFFFF) } }",
    );
    let canvas = as_element(&view.body[0]);
    let arc = as_element(&canvas.children[0]);
    let sweep = arc
        .content
        .iter()
        .find(|a| a.name.as_ref().is_some_and(|n| n.as_str() == "sweep"))
        .expect("sweep arg");
    assert!(matches!(sweep.value, Expr::Binary { op: BinOp::Mul, .. }));
}

// ── RFC-0027 comparison / logic / collections precedence ─────────

#[test]
fn comparison_binds_looser_than_arithmetic() {
    // `a + b == c` groups as `(a + b) == c`.
    let e = init_expr("a + b == c");
    let Expr::Binary {
        op: BinOp::Eq, lhs, ..
    } = &e
    else {
        panic!("expected top-level ==, got {e:?}");
    };
    assert!(matches!(lhs.as_ref(), Expr::Binary { op: BinOp::Add, .. }));
}

#[test]
fn logic_binds_looser_than_comparison() {
    // `a < b && c > d` groups as `(a < b) && (c > d)`.
    let e = init_expr("a < b && c > d");
    let Expr::Binary {
        op: BinOp::And,
        lhs,
        rhs,
        ..
    } = &e
    else {
        panic!("expected top-level &&, got {e:?}");
    };
    assert!(matches!(lhs.as_ref(), Expr::Binary { op: BinOp::Lt, .. }));
    assert!(matches!(rhs.as_ref(), Expr::Binary { op: BinOp::Gt, .. }));
}

#[test]
fn or_binds_looser_than_and() {
    // `a || b && c` groups as `a || (b && c)`.
    let e = init_expr("a || b && c");
    let Expr::Binary {
        op: BinOp::Or, rhs, ..
    } = &e
    else {
        panic!("expected top-level ||, got {e:?}");
    };
    assert!(matches!(rhs.as_ref(), Expr::Binary { op: BinOp::And, .. }));
}

#[test]
fn ternary_binds_tighter_than_or() {
    // RFC-0027 §1 note: `a || b ? c : d` groups as `a || (b ? c : d)`.
    let e = init_expr("a || b ? c : d");
    let Expr::Binary {
        op: BinOp::Or, rhs, ..
    } = &e
    else {
        panic!("expected top-level ||, got {e:?}");
    };
    assert!(matches!(rhs.as_ref(), Expr::Ternary { .. }));
}

#[test]
fn bang_binds_tighter_than_and() {
    // `!a && b` groups as `(!a) && b`.
    let e = init_expr("!a && b");
    let Expr::Binary {
        op: BinOp::And,
        lhs,
        ..
    } = &e
    else {
        panic!("expected top-level &&, got {e:?}");
    };
    assert!(matches!(lhs.as_ref(), Expr::Unary { op: UnOp::Not, .. }));
}

#[test]
fn index_and_method_call_parse() {
    let e = init_expr("xs[0]");
    assert!(matches!(e, Expr::Index { .. }));
    let e = init_expr("xs.push(v)");
    let Expr::Call { callee, .. } = &e else {
        panic!("expected a call, got {e:?}");
    };
    assert!(matches!(callee.as_ref(), Expr::Member { .. }));
}

#[test]
fn bare_single_param_lambda_parses() {
    // `t => !t.done`, the map/filter predicate form.
    let e = init_expr("xs.filter(t => !t.done)");
    let Expr::Call { args, .. } = &e else {
        panic!("expected a call, got {e:?}");
    };
    assert!(matches!(args[0].value, Expr::Lambda { .. }));
}

#[test]
fn record_literal_parses_with_spread() {
    let e = init_expr("{ ..r, done: true }");
    let Expr::Record { fields, spread, .. } = &e else {
        panic!("expected a record, got {e:?}");
    };
    assert!(spread.is_some());
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].0.as_str(), "done");
}

#[test]
fn empty_braces_stay_a_callback_block_not_a_record() {
    // `{}` must remain the no-op callback default, never an empty record.
    let e = init_expr("{}");
    assert!(matches!(e, Expr::Lambda { .. }));
}

// ---------------------------------------------------------------------------
// RFC-0026, navigation cases (`route` / `tab`)
// ---------------------------------------------------------------------------

/// The nav cases of the first element in `src`'s single view.
fn nav_cases(src: &str) -> Vec<Member> {
    as_element(&one_view(src).body[1]).children.clone()
}

const NAV_SRC: &str = r#"
View App() {
    var navPath = "/"
    NavStack(path: navPath) #[transition: slide] {
        route "/" { Text("home") }
        route "/detail/:id" {|params| Text("detail") }
    }
}
"#;

#[test]
fn route_cases_parse_with_their_pattern_and_body() {
    let cases = nav_cases(NAV_SRC);
    assert_eq!(cases.len(), 2);
    let Member::Route {
        kind,
        pattern,
        params,
        body,
        ..
    } = &cases[0]
    else {
        panic!("expected a route, got {:?}", cases[0]);
    };
    assert_eq!(*kind, RouteKind::Route);
    assert_eq!(pattern, "/");
    assert_eq!(*params, None);
    assert_eq!(body.len(), 1);
}

#[test]
fn a_route_binds_its_params_with_a_lambda_style_header() {
    let cases = nav_cases(NAV_SRC);
    let Member::Route {
        pattern, params, ..
    } = &cases[1]
    else {
        panic!("expected a route");
    };
    assert_eq!(pattern, "/detail/:id");
    assert_eq!(*params, Some(sym("params")));
}

#[test]
fn tab_cases_parse_as_routes_tagged_with_their_keyword() {
    let src = r#"
View App() {
    var active = "home"
    NavHost(active: active) {
        tab "home" { Text("home") }
        tab "search" { Text("search") }
    }
}
"#;
    let cases = nav_cases(src);
    assert_eq!(cases.len(), 2);
    for (case, name) in cases.iter().zip(["home", "search"]) {
        let Member::Route { kind, pattern, .. } = case else {
            panic!("expected a tab");
        };
        assert_eq!(*kind, RouteKind::Tab);
        assert_eq!(pattern, name);
    }
}

#[test]
fn route_and_tab_stay_ordinary_identifiers_elsewhere() {
    // Contextual keywords: only `route`/`tab` *followed by a string literal*
    // open a case, so nothing else that spells them breaks.
    let view = one_view(r#"View App() { var route = 1 let tab = route + 1 Text("{tab}") }"#);
    assert!(matches!(view.body[0], Member::Var { .. }));
    assert!(matches!(view.body[1], Member::Let { .. }));
}

#[test]
fn a_case_pattern_may_not_interpolate() {
    // A route table is fixed at mount time, so a computed pattern is an error.
    let parsed = parse(r#"View App() { NavStack(path: p) { route "/x/{p}" { Text("x") } } }"#);
    assert!(!parsed.errors.is_empty(), "{:?}", parsed.errors);
}

#[test]
fn a_misplaced_case_still_parses_so_the_checker_can_explain_it() {
    // Placement is a checker rule, not a parse rule, the case parses cleanly
    // and gets a precise diagnostic later instead of a parse cascade.
    let parsed = parse(r#"View App() { Column { route "/" { Text("x") } } }"#);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let column = as_element(&parsed.views[0].body[0]);
    assert!(matches!(column.children[0], Member::Route { .. }));
}

// ---------------------------------------------------------------------------
// Interpolation spans are file spans
// ---------------------------------------------------------------------------

/// The one interpolated string in `src`'s single `Text(...)` element.
fn text_parts(src: &str) -> Vec<StrPart> {
    let view = one_view(src);
    let text = as_element(&view.body[0]);
    let Expr::StrLit(parts, _) = &text.content[0].value else {
        panic!("expected string literal content");
    };
    parts.clone()
}

/// The expression of the `n`th interpolation in `parts`.
fn interp(parts: &[StrPart], n: usize) -> &Expr {
    parts
        .iter()
        .filter_map(|p| match p {
            StrPart::Interp(e, _) => Some(&**e),
            StrPart::Text(_) => None,
        })
        .nth(n)
        .expect("interpolation")
}

#[test]
fn lex_error_inside_an_interpolation_points_at_the_character() {
    // Braces start an interpolation, so `path { … }` is lexed as code and the
    // ellipsis is rejected; the diagnostic must land on it, not on whatever
    // happens to sit at the same offset from the start of the file.
    let src = "// a first-line comment\nView Main() {\n    Column {\n        \
               Text(\"Clip { path { … } }\")\n    }\n}\n";
    let parsed = parse(src);
    let err = parsed
        .errors
        .iter()
        .find(|e| matches!(e, crate::diagnostics::CompileError::UnexpectedChar { .. }))
        .expect("an UnexpectedChar diagnostic");
    let span = err.span();
    assert_eq!(&src[span.start as usize..span.end as usize], "…");
    let (line, col) = crate::resolve::line_col(src, span.start as usize);
    assert_eq!((line, col), (4, 29), "{err:?}");
}

#[test]
fn parse_error_inside_an_interpolation_points_into_the_string() {
    let src = "View Main() {\n    Text(\"sum: {1 + }\")\n}\n";
    let parsed = parse(src);
    let err = parsed.errors.first().expect("a diagnostic");
    let (line, col) = crate::resolve::line_col(src, err.span().start as usize);
    // The expression is cut short at the closing `}`, column 21.
    assert_eq!((line, col), (2, 21), "{err:?}");
}

#[test]
fn interpolation_node_spans_cover_their_source() {
    let at = |src: &str, e: &Expr| {
        let s = e.span();
        src[s.start as usize..s.end as usize].to_string()
    };

    let src = "View Main() {\n    Text(\"n: {count}\")\n}\n";
    assert_eq!(at(src, interp(&text_parts(src), 0)), "count");

    // A nested string's quotes arrive escaped, so the fragment is shorter than
    // the source it came from; spans after the escape must not drift.
    let src = "View Main() {\n    Text(\"{f(\\\"ab\\\") + x}\")\n}\n";
    let parts = text_parts(src);
    let Expr::Binary { lhs, rhs, .. } = interp(&parts, 0) else {
        panic!("expected a binary expression");
    };
    assert_eq!(at(src, rhs), "x");
    let Expr::Call { args, .. } = &**lhs else {
        panic!("expected a call");
    };
    assert_eq!(at(src, &args[0].value), "\\\"ab\\\"");

    // An interpolation inside a nested string, two re-lexes deep.
    let src = "View Main() {\n    Text(\"{g(\\\"v{yy}\\\")}\")\n}\n";
    let parts = text_parts(src);
    let Expr::Call { args, .. } = interp(&parts, 0) else {
        panic!("expected a call");
    };
    let Expr::StrLit(nested, _) = &args[0].value else {
        panic!("expected a nested string");
    };
    assert_eq!(at(src, interp(nested, 0)), "yy");

    // A decimals spec is not part of the expression: the span stops at the
    // colon, and the spec is kept on the part.
    let src = "View Main() {\n    Text(\"{temp + 1:.0}\u{b0}\")\n}\n";
    let parts = text_parts(src);
    assert_eq!(at(src, interp(&parts, 0)), "temp + 1");
    let decimals = |group, decimals| {
        Some(NumFormat {
            group,
            decimals,
            ..NumFormat::default()
        })
    };
    assert!(
        matches!(&parts[0], StrPart::Interp(_, f) if *f == decimals(false, Some(0))),
        "{parts:?}"
    );

    // Grouping (RFC-0048): the expression still ends at the colon.
    for (spec, want) in [
        (":,", decimals(true, None)),
        (":,.2", decimals(true, Some(2))),
        (":.2", decimals(false, Some(2))),
    ] {
        let src = format!("View Main() {{\n    Text(\"{{a + 1{spec}}}\")\n}}\n");
        let parts = text_parts(&src);
        assert_eq!(at(&src, interp(&parts, 0)), "a + 1", "{spec}");
        assert!(
            matches!(&parts[0], StrPart::Interp(_, f) if *f == want),
            "{spec}: {parts:?}"
        );
    }
    // Not specs: a ternary's colon is never one.
    let src = "View Main() {\n    Text(\"{a ? 1 : 2}\")\n}\n";
    assert!(matches!(&text_parts(src)[0], StrPart::Interp(_, None)));
    // `.2,` and `,x` are no spec either, and what follows `a` is junk the
    // parser says so about, instead of dropping it.
    for junk in ["{a:.2,}", "{a:,x}"] {
        let src = format!("View Main() {{\n    Text(\"{junk}\")\n}}\n");
        let parsed = parse(&src);
        assert_eq!(parsed.errors.len(), 1, "{src}: {:?}", parsed.errors);
    }
}

#[test]
fn escaped_braces_are_literal_text_not_an_interpolation() {
    let src = "View Main() {\n    Text(\"Clip \\{ path \\{ … \\} \\}\")\n}\n";
    let parts = text_parts(src);
    assert!(
        matches!(&parts[..], [StrPart::Text(t)] if t == "Clip { path { … } }"),
        "{parts:?}"
    );
}

#[test]
fn a_binding_parameter_and_a_binding_argument_are_parsed() {
    // RFC-0051.
    let src = "View Sw(bind on: Bool, label: Str = \"\", bind: Int) {\n\
               Toggle #[bind: on]\n}\n\
               View Main() {\n\
               Sw(bind: a, bind on: b, label: \"x\")\n}\n";
    let parsed = parse(src);
    let sw = &parsed.views[0];
    assert!(sw.params[0].bind && sw.params[0].name == sym("on"));
    assert!(!sw.params[1].bind && sw.params[1].default.is_some());
    // `bind` before `:` is a plain name, here a parameter called `bind`.
    assert!(!sw.params[2].bind && sw.params[2].name == sym("bind"));
    let call = as_element(&parsed.views[1].body[0]);
    assert_eq!(call.content.len(), 3);
    // The short form is an argument named `bind`, not a binding flag.
    assert!(!call.content[0].bind && call.content[0].name == Some(sym("bind")));
    assert!(call.content[1].bind && call.content[1].name == Some(sym("on")));
    assert!(!call.content[2].bind);
}

/// Parses `src` on a thread of its own and fails, instead of hanging the
/// suite, if that takes more than ten seconds.
fn parse_within_ten_seconds(src: String, what: &str) -> ParsedFile {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(parse(&src));
    });
    rx.recv_timeout(std::time::Duration::from_secs(10))
        .unwrap_or_else(|_| panic!("{what} did not parse within 10 seconds"))
}

/// A `{` argument outside actions is read twice, as actions and as elements,
/// and each reading reads the blocks nested in it. A nesting that neither
/// reading accepted was read `2^depth` times, and a nesting both accepted
/// kept both readings at every level, so its tree was `2^depth` nodes: the
/// fuzzer's 1.4 KB inputs took seconds. Inside actions, a block is only ever
/// actions, so each block is read as many times as it has enclosing blocks
/// outside actions, and the tree grows with the depth, not its power.
#[test]
fn a_nesting_of_block_arguments_is_read_once_per_block() {
    for open in ["({ b(", "b({ ", "f(x: { "] {
        let close: String = open
            .chars()
            .rev()
            .filter_map(|c| match c {
                '(' => Some(')'),
                '{' => Some('}'),
                _ => None,
            })
            .collect();
        let depth = MAX_NESTING / 4;
        let left_open = format!("View Main() {{\n    Text({}\n}}\n", open.repeat(depth));
        parse_within_ten_seconds(left_open, &format!("`{open}` nested and left open"));
        let closed = format!(
            "View Main() {{\n    Text({}{})\n}}\n",
            open.repeat(depth),
            close.repeat(depth)
        );
        let file = parse_within_ten_seconds(closed, &format!("`{open}` nested and closed"));
        assert!(file.errors.is_empty(), "{open}: {:?}", file.errors);
    }
}

/// Of the two readings of a block argument, only the elements reading reads
/// the blocks inside it both ways: ten blocks nested in each other have ten
/// elements readings, one per level, and not the `2^10 - 1` of a tree that
/// kept both readings inside actions too.
#[test]
fn a_block_inside_actions_is_only_actions() {
    let src = format!(
        "View Main() {{\n    Text({}{})\n}}\n",
        "b({ ".repeat(10),
        "})".repeat(10)
    );
    let file = parse(&src);
    assert!(file.errors.is_empty(), "{:?}", file.errors);
    let tree = format!("{:?}", file.views);
    assert_eq!(tree.matches("slot: Some(").count(), 10, "{tree}");
}

/// Past [`MAX_NESTING`] levels the file has one error, however much deeper
/// it goes, and the parse does not overflow its stack. It runs on the 8 MB
/// stack of a main thread: the limit keeps every pass inside 1 MB in a release
/// build, and a debug build's frames are several times larger.
#[test]
fn nesting_past_the_limit_is_one_error() {
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(nesting_past_the_limit_is_one_error_here)
        .expect("a thread")
        .join()
        .expect("the parse kept inside its stack");
}

fn nesting_past_the_limit_is_one_error_here() {
    for depth in [MAX_NESTING + 1, 4 * MAX_NESTING, 40 * MAX_NESTING] {
        for (open, inner, close) in [("Text(", "1", ")"), ("Box { ", "", "}"), ("b({ ", "", "})")] {
            let src = format!(
                "View Main() {{\n    {}{inner}{}\n}}\n",
                open.repeat(depth),
                close.repeat(depth)
            );
            let file = parse(&src);
            let deep: Vec<_> = file.errors.iter().filter(|e| e.is_too_deep()).collect();
            assert_eq!(deep.len(), 1, "{open} x {depth}: {:?}", file.errors);
        }
    }
    let src = format!(
        "View Main() {{\n    Text({}1{})\n}}\n",
        "(".repeat(MAX_NESTING - 8),
        ")".repeat(MAX_NESTING - 8)
    );
    let errors = parse(&src).errors;
    assert!(errors.is_empty(), "{errors:?}");
}

// ---------------------------------------------------------------------------
// Spans of the places an editor writes into (RFC-0078 point 10).
// ---------------------------------------------------------------------------

/// The text a span covers.
fn text_of(src: &str, span: crate::Span) -> &str {
    &src[span.start as usize..span.end as usize]
}

#[test]
fn an_element_records_its_name_and_each_bracketed_part() {
    let src = "View Main() {\n    m.Card(\"a\", b: 2) #[p: 8, ..card] as top {\n        Text(\"x\")\n        on hover { bg: 1 }\n    } => go()\n}\n";
    let view = one_view(src);
    let card = as_element(&view.body[0]);
    assert_eq!(text_of(src, card.spans.name), "m.Card");
    assert_eq!(
        card.spans.content.map(|s| text_of(src, s)),
        Some("(\"a\", b: 2)")
    );
    assert_eq!(
        card.spans.attrs.map(|s| text_of(src, s)),
        Some("#[p: 8, ..card]")
    );
    let children = card.spans.children.map(|s| text_of(src, s)).unwrap();
    assert!(
        children.starts_with('{') && children.ends_with('}'),
        "{children}"
    );
    assert!(
        children.contains("on hover"),
        "the state block is inside it"
    );
    // The state block's attributes ride in `attrs`, outside the written list.
    let written = card.spans.attrs.unwrap();
    let outside = card
        .attrs
        .iter()
        .filter(|a| a.span.start < written.start || a.span.end > written.end)
        .count();
    assert_eq!((card.attrs.len(), outside), (3, 1));
}

#[test]
fn a_part_that_is_not_written_has_no_span() {
    let src = "View Main() {\n    Divider\n    Text(\"x\")\n}\n";
    let view = one_view(src);
    let divider = as_element(&view.body[0]);
    assert_eq!(text_of(src, divider.spans.name), "Divider");
    assert_eq!(
        (
            divider.spans.content,
            divider.spans.attrs,
            divider.spans.children
        ),
        (None, None, None)
    );
    let text = as_element(&view.body[1]);
    assert!(text.spans.content.is_some() && text.spans.attrs.is_none());
}

#[test]
fn each_argument_spans_its_label_and_value() {
    let src = "View Main() {\n    Card(\"a\" , title: t.x, bind on: flag, 50%: 3 easeOut)\n}\n";
    let view = one_view(src);
    let card = as_element(&view.body[0]);
    let args: Vec<&str> = card.content.iter().map(|a| text_of(src, a.span)).collect();
    assert_eq!(
        args,
        ["\"a\"", "title: t.x", "bind on: flag", "50%: 3 easeOut"]
    );
}

#[test]
fn a_member_span_covers_the_member() {
    let src = "View Main() {\n    var n = 1\n    when n > 0 { Text(\"y\") }\n    go(1)\n}\n";
    let view = one_view(src);
    let spans: Vec<&str> = view.body.iter().map(|m| text_of(src, m.span())).collect();
    assert_eq!(spans, ["var n = 1", "when n > 0 { Text(\"y\") }", "go(1)"]);
}
