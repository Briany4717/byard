//! Each rule of the comparison, both ways round.

use super::*;

const INT: Type = Type::Int(Range::FULL);

fn maybe(ty: Type) -> Type {
    Type::Optional(Box::new(ty))
}

fn list(ty: Type) -> Type {
    Type::List(Box::new(ty))
}

fn fields<const N: usize>(fields: [(&'static str, Type); N]) -> Vec<Field> {
    fields
        .into_iter()
        .map(|(name, ty)| Field {
            name: Text::Borrowed(name),
            ty,
        })
        .collect()
}

fn case<const N: usize>(name: &'static str, of: [(&'static str, Type); N]) -> Case {
    Case {
        name: Text::Borrowed(name),
        fields: fields(of),
    }
}

/// A controller `Stock` with the one method `take`, and the type `T` when the
/// method has one.
fn stock(method: Method, shape: Option<Shape>) -> Interface {
    Interface {
        name: Text::Borrowed("Stock"),
        version: 1,
        needs: Vec::new(),
        types: shape
            .map(|shape| (Text::Borrowed("T"), shape))
            .into_iter()
            .collect(),
        methods: vec![method],
    }
}

fn take(params: Vec<Field>, answer: Answer) -> Method {
    Method {
        name: Text::Borrowed("take"),
        doc: Text::Borrowed(""),
        params,
        secret: Vec::new(),
        answer,
        err: None,
        mode: None,
    }
}

/// `take(x: ty)`, with what `T` is.
fn given(ty: Type, shape: Option<Shape>) -> Interface {
    let answer = Answer::Once(Type::Nothing);
    stock(take(fields([("x", ty)]), answer), shape)
}

/// `take() -> ty`, with what `T` is.
fn gives(ty: Type, shape: Option<Shape>) -> Interface {
    stock(take(Vec::new(), Answer::Once(ty)), shape)
}

/// `take()` that fails with `ty`.
fn fails(ty: Option<Type>, shape: Option<Shape>) -> Interface {
    let mut method = take(Vec::new(), Answer::Once(INT));
    method.err = ty;
    stock(method, shape)
}

/// `take()` with a mode.
fn says(answer: Answer, mode: Option<Mode>) -> Interface {
    let mut method = take(Vec::new(), answer);
    method.mode = mode;
    stock(method, None)
}

/// What is told of views written for `need` against `offer`, one line each.
fn told(need: &Interface, offer: &Interface) -> Vec<String> {
    differences(need, offer, ["take"], "F")
        .into_iter()
        .flat_map(|d| d.what)
        .collect()
}

/// Holds one row: what is told going from `a` to `b`, and from `b` to `a`.
#[track_caller]
fn row(a: &Interface, b: &Interface, there: &[&str], back: &[&str]) {
    assert_eq!(told(a, b), there, "from the first to the second");
    assert_eq!(told(b, a), back, "from the second to the first");
    assert_eq!(told(a, a), [""; 0], "the first with itself");
    assert_eq!(told(b, b), [""; 0], "the second with itself");
}

#[test]
fn a_version_that_differs_does_not_fit() {
    let mut new = gives(INT, None);
    new.version = 2;
    row(
        &gives(INT, None),
        &new,
        &["1 in F and 2 in the app"],
        &["2 in F and 1 in the app"],
    );
}

#[test]
fn what_it_needs_and_its_docs_are_not_compared() {
    let mut new = gives(INT, None);
    new.needs = vec![Need::Network];
    new.methods[0].doc = Text::Borrowed("Takes one.");
    row(&gives(INT, None), &new, &[], &[]);
}

#[test]
fn a_method_the_views_call_must_be_there_and_a_new_one_may() {
    let mut without = gives(INT, None);
    without.methods.clear();
    row(
        &gives(INT, None),
        &without,
        &["the app's `Stock` has no `take`"],
        &[],
    );
    // One no view calls may go.
    let need = gives(INT, None);
    assert_eq!(differences(&need, &without, ["list"], "F"), []);
    assert_eq!(differences(&need, &without, [], "F"), []);
}

#[test]
fn a_call_and_a_stream_are_not_each_other() {
    row(
        &says(Answer::Once(INT), None),
        &says(Answer::Each(INT), None),
        &["it is a call in F and a stream in the app"],
        &["it is a stream in F and a call in the app"],
    );
}

#[test]
fn a_new_last_parameter_fits_when_it_may_be_nothing() {
    let answer = || Answer::Once(Type::Nothing);
    let one = stock(take(fields([("sku", Type::Str)]), answer()), None);
    let more = |ty| {
        let params = fields([("sku", Type::Str), ("note", ty)]);
        stock(take(params, answer()), None)
    };
    row(
        &one,
        &more(maybe(Type::Str)),
        &[],
        &["it is `take(sku: Str, note: Str?)` in F and `take(sku: Str)` in the app"],
    );
    row(
        &one,
        &more(Type::Str),
        &["it is `take(sku: Str)` in F and `take(sku: Str, note: Str)` in the app"],
        &["it is `take(sku: Str, note: Str)` in F and `take(sku: Str)` in the app"],
    );
}

#[test]
fn parameters_keep_their_names_and_their_order() {
    let answer = || Answer::Once(Type::Nothing);
    let of = |a, b| stock(take(fields([(a, INT), (b, INT)]), answer()), None);
    row(
        &of("from", "to"),
        &of("to", "from"),
        &["it is `take(from: Int, to: Int)` in F and `take(to: Int, from: Int)` in the app"],
        &["it is `take(to: Int, from: Int)` in F and `take(from: Int, to: Int)` in the app"],
    );
    row(
        &of("from", "to"),
        &of("from", "until"),
        &["it is `take(from: Int, to: Int)` in F and `take(from: Int, until: Int)` in the app"],
        &["it is `take(from: Int, until: Int)` in F and `take(from: Int, to: Int)` in the app"],
    );
    // One new in front moves the others, `T?` or not.
    let front = fields([("note", maybe(INT)), ("from", INT), ("to", INT)]);
    let front = stock(take(front, answer()), None);
    assert_eq!(told(&of("from", "to"), &front).len(), 1);
}

#[test]
fn a_parameter_may_take_more_numbers_and_not_fewer() {
    let of = |min, max| given(Type::Int(Range { min, max }), None);
    row(
        &of(0, 255),
        &of(0, 65_535),
        &[],
        &["parameter 1, `x`, takes 0 to 65535 in F and 0 to 255 in the app"],
    );
    row(
        &of(i64::MIN, i64::MAX),
        &of(0, i64::MAX),
        &["parameter 1, `x`, takes any Int in F and 0 or more in the app"],
        &[],
    );
    // Inside a list too.
    let of = |max| given(list(Type::Int(Range { min: 0, max })), None);
    row(
        &of(9),
        &of(5),
        &["parameter 1, `x`, takes 0 to 9 in F and 0 to 5 in the app"],
        &[],
    );
}

#[test]
fn an_answer_may_have_any_numbers() {
    let of = |min, max| gives(Type::Int(Range { min, max }), None);
    row(&of(0, 255), &of(i64::MIN, i64::MAX), &[], &[]);
}

#[test]
fn a_parameter_may_become_optional_and_an_answer_may_stop_being() {
    row(
        &given(Type::Str, None),
        &given(maybe(Type::Str), None),
        &[],
        &["parameter 1, `x`, is Str? in F and Str in the app"],
    );
    row(
        &gives(Type::Str, None),
        &gives(maybe(Type::Str), None),
        &["what it answers is Str in F and Str? in the app"],
        &[],
    );
    row(
        &gives(list(Type::Str), None),
        &gives(list(maybe(Type::Str)), None),
        &["what it answers is List<Str> in F and List<Str?> in the app"],
        &[],
    );
}

#[test]
fn any_other_change_of_type_does_not_fit() {
    let all = || {
        [
            Type::Nothing,
            Type::Bool,
            INT,
            Type::Float,
            Type::Str,
            Type::Duration,
            Type::Any,
            list(INT),
            Type::Set(Box::new(INT)),
            Type::Map(Box::new(INT), Box::new(INT)),
            Type::Named(0),
        ]
    };
    let shape = || Some(Shape::Record(fields([("a", INT)])));
    for (i, (a, b)) in all().into_iter().zip(all()).enumerate() {
        let (takes, answers) = (given(a, shape()), gives(b, shape()));
        for (j, (a, b)) in all().into_iter().zip(all()).enumerate() {
            let (now_takes, now_answers) = (given(a, shape()), gives(b, shape()));
            let expected = usize::from(i != j);
            assert_eq!(told(&takes, &now_takes).len(), expected, "{i} to {j}");
            assert_eq!(told(&answers, &now_answers).len(), expected, "{i} to {j}");
        }
    }
}

#[test]
fn a_record_in_an_answer_may_grow_and_not_shrink() {
    let small = || Some(Shape::Record(fields([("sku", Type::Str)])));
    let large = || {
        Some(Shape::Record(fields([
            ("sku", Type::Str),
            ("qty", Type::Float),
        ])))
    };
    row(
        &gives(list(Type::Named(0)), small()),
        &gives(list(Type::Named(0)), large()),
        &[],
        &["`T`, in what it answers, has no `qty` in the app"],
    );
    let loose = || {
        Some(Shape::Record(fields([
            ("sku", Type::Str),
            ("qty", maybe(Type::Float)),
        ])))
    };
    row(
        &gives(Type::Named(0), large()),
        &gives(Type::Named(0), loose()),
        &["`qty` of `T`, in what it answers, is Float in F and Float? in the app"],
        &[],
    );
}

#[test]
fn a_record_in_a_parameter_may_only_grow_what_may_be_nothing() {
    let of = |more: Option<Type>| {
        let mut of = fields([("sku", Type::Str)]);
        of.extend(more.map(|ty| Field {
            name: Text::Borrowed("note"),
            ty,
        }));
        given(Type::Named(0), Some(Shape::Record(of)))
    };
    row(
        &of(None),
        &of(Some(maybe(Type::Str))),
        &[],
        &["`T`, in parameter 1, `x`, has no `note` in the app"],
    );
    row(
        &of(None),
        &of(Some(Type::Str)),
        &["`T`, in parameter 1, `x`, needs `note` in the app, which is not in F"],
        &["`T`, in parameter 1, `x`, has no `note` in the app"],
    );
}

#[test]
fn an_enum_grows_in_a_parameter_and_shrinks_in_an_answer() {
    let two = || Some(Shape::Enum(vec![case("paid", []), case("late", [])]));
    let three = || {
        Some(Shape::Enum(vec![
            case("paid", []),
            case("late", []),
            case("lost", []),
        ]))
    };
    row(
        &given(Type::Named(0), two()),
        &given(Type::Named(0), three()),
        &[],
        &["`T`, in parameter 1, `x`, has no case `lost` in the app"],
    );
    row(
        &gives(Type::Named(0), two()),
        &gives(Type::Named(0), three()),
        &["`T`, in what it answers, has a case `lost` in the app that is not in F"],
        &[],
    );
}

#[test]
fn the_fields_of_a_case_are_compared_as_those_of_a_record() {
    let late = |of| Some(Shape::Enum(vec![of]));
    row(
        &gives(Type::Named(0), late(case("late", [("days", INT)]))),
        &gives(Type::Named(0), late(case("late", [("days", Type::Str)]))),
        &["`days` of `T.late`, in what it answers, is Int in F and Str in the app"],
        &["`days` of `T.late`, in what it answers, is Str in F and Int in the app"],
    );
    row(
        &gives(Type::Named(0), late(case("late", []))),
        &gives(Type::Named(0), late(case("late", [("days", INT)]))),
        &["`late` of `T`, in what it answers, has no fields in F and some in the app"],
        &["`late` of `T`, in what it answers, has some fields in F and none in the app"],
    );
}

#[test]
fn the_kinds_of_an_error_may_change() {
    let error = |kinds| Some(Shape::Error(kinds));
    let one = || fails(Some(Type::Named(0)), error(vec![case("missing", [])]));
    let other = || {
        fails(
            Some(Type::Named(0)),
            error(vec![case("short", [("left", INT)])]),
        )
    };
    row(&one(), &other(), &[], &[]);
    // One that did not fail now may, and the other way round.
    row(&fails(None, None), &one(), &[], &[]);
}

#[test]
fn an_error_that_is_not_one_of_kinds_is_compared_as_an_answer() {
    let kinds = || {
        let kinds = vec![case("missing", []), case("short", [("left", INT)])];
        fails(Some(Type::Named(0)), Some(Shape::Error(kinds)))
    };
    row(
        &fails(Some(Type::Str), None),
        &kinds(),
        &["its error is Str in F and T in the app"],
        &["its error is T in F and Str in the app"],
    );
    // A record written by hand with what every error has fits what was written
    // for kinds, and kinds fit it when it asks for no more.
    let record = |left| {
        let of = fields([("kind", Type::Str), ("message", Type::Str), ("left", left)]);
        fails(Some(Type::Named(0)), Some(Shape::Record(of)))
    };
    row(&record(maybe(INT)), &kinds(), &[], &[]);
    row(
        &record(INT),
        &kinds(),
        &["`left` of `T`, in its error, is Int in F and Int? in the app"],
        &[],
    );
    let bare = Some(Shape::Record(fields([("code", INT)])));
    row(
        &fails(Some(Type::Named(0)), bare),
        &kinds(),
        &["`T`, in its error, has no `code` in the app"],
        &["its error is T in F and T in the app"],
    );
}

#[test]
fn a_stream_that_drops_items_does_not_stand_for_one_that_does_not() {
    let stream = |mode| says(Answer::Each(INT), mode);
    for (mode, word) in [(Mode::Latest, "latest"), (Mode::State, "state")] {
        let there = format!("its mode is none in F and {word} in the app");
        assert_eq!(told(&stream(None), &stream(Some(mode))), [there]);
    }
    assert_eq!(told(&stream(Some(Mode::Latest)), &stream(None)), [""; 0]);
}

#[test]
fn a_promise_of_complete_or_state_is_kept() {
    let call = |mode| says(Answer::Once(INT), mode);
    let stream = |mode| says(Answer::Each(INT), mode);
    row(
        &call(Some(Mode::Complete)),
        &call(None),
        &["its mode is complete in F and none in the app"],
        &[],
    );
    row(
        &call(Some(Mode::Complete)),
        &call(Some(Mode::Read)),
        &["its mode is complete in F and read in the app"],
        &[],
    );
    row(
        &stream(Some(Mode::State)),
        &stream(Some(Mode::Latest)),
        &["its mode is state in F and latest in the app"],
        &[],
    );
    assert_eq!(
        told(&stream(Some(Mode::State)), &stream(None)),
        ["its mode is state in F and none in the app"]
    );
}

#[test]
fn any_other_change_of_mode_fits() {
    let call = |mode| says(Answer::Once(INT), mode);
    row(&call(None), &call(Some(Mode::Read)), &[], &[]);
}

#[test]
fn a_type_that_holds_itself_is_compared_once() {
    let node = |ty| {
        let of = fields([("name", ty), ("children", list(Type::Named(0)))]);
        gives(Type::Named(0), Some(Shape::Record(of)))
    };
    row(
        &node(Type::Str),
        &node(INT),
        &["`name` of `T`, in what it answers, is Str in F and Int in the app"],
        &["`name` of `T`, in what it answers, is Int in F and Str in the app"],
    );
}

#[test]
fn the_name_of_a_type_is_not_compared() {
    let shape = || Some(Shape::Record(fields([("a", INT)])));
    let mut renamed = gives(Type::Named(0), shape());
    renamed.types[0].0 = Text::Borrowed("U");
    row(&gives(Type::Named(0), shape()), &renamed, &[], &[]);
}

#[test]
fn everything_is_told_at_once_with_where_it_is_called() {
    let need = stock(
        take(
            fields([("sku", Type::Str), ("count", INT)]),
            Answer::Once(INT),
        ),
        None,
    );
    let offer = stock(
        take(
            fields([("sku", INT), ("count", Type::Str)]),
            Answer::Once(INT),
        ),
        None,
    );
    let mut found = differences(&need, &offer, ["take"], "controllers/Stock.json");
    found[0].calls = (10..15).map(|n| format!("src/main.byd:{n}:9")).collect();
    let mut mismatch = Mismatch {
        controller: "Stock".to_owned(),
        file: "controllers/Stock.json".to_owned(),
        package: None,
        differences: found,
    };
    assert_eq!(
        mismatch.to_string(),
        "the controller `Stock` is not the one the views were written for\n  \
         take: parameter 1, `sku`, is Str in controllers/Stock.json and Int in the app\n  \
         take: parameter 2, `count`, is Int in controllers/Stock.json and Str in the app\n        \
         called at src/main.byd:10:9, src/main.byd:11:9, src/main.byd:12:9 and 2 more\n\
         help: run `byard controllers`, then `byard check`"
    );
    mismatch.package = Some("shelf".to_owned());
    let text = mismatch.to_string();
    assert!(
        text.starts_with(
            "the controller `Stock` is not the one the views of `shelf` were written for"
        ),
        "{text}"
    );
    assert!(text.contains("help: `shelf` needs the `Stock`"), "{text}");
}

// ── From a descriptor ───────────────────────────────────────────────────────

const NODE: TypeRef = TypeRef::Named {
    name: "Node",
    args: &[],
    key: false,
    shape: node,
};

fn node() -> &'static ShapeRef {
    const {
        &ShapeRef::Record(&[
            FieldRef {
                name: "name",
                ty: TypeRef::Str,
            },
            FieldRef {
                name: "children",
                ty: TypeRef::List(&NODE),
            },
        ])
    }
}

const fn answers(ty: TypeRef) -> MethodRef {
    MethodRef {
        name: "take",
        doc: "",
        params: &[],
        secret: &[],
        answer: AnswerRef::Once(ty),
        err: None,
        mode: None,
    }
}

const fn descriptor(methods: &'static [MethodRef]) -> Descriptor {
    Descriptor {
        name: "Stock",
        version: 1,
        needs: &[],
        methods,
    }
}

#[test]
fn a_descriptor_becomes_types_by_their_place() {
    let page = TypeRef::Named {
        name: "Page",
        args: &[NODE],
        key: false,
        shape: || {
            const {
                &ShapeRef::Record(&[FieldRef {
                    name: "items",
                    ty: TypeRef::List(&NODE),
                }])
            }
        },
    };
    let of = descriptor(Box::leak(Box::new([answers(page), answers(NODE)])));
    let Ok(interface) = Interface::of(&of) else {
        panic!("it is described");
    };
    let names: Vec<_> = interface.types.iter().map(|(name, _)| &**name).collect();
    assert_eq!(names, ["Node", "Page<Node>"]);
    let answers: Vec<_> = interface
        .methods
        .iter()
        .map(|m| match &m.answer {
            Answer::Once(ty) | Answer::Each(ty) => interface.text(ty),
        })
        .collect();
    assert_eq!(answers, ["Page<Node>", "Node"]);
}

#[test]
fn two_types_of_one_name_are_told_apart() {
    const fn other(name: &'static str) -> TypeRef {
        TypeRef::Named {
            name,
            args: &[],
            key: false,
            shape: || const { &ShapeRef::Record(&[]) },
        }
    }
    let two = descriptor(const { &[answers(NODE), answers(other("Node"))] });
    let told = Interface::of(&two).map_err(|e| e.to_string());
    assert_eq!(
        told,
        Err(
            "two types the controller `Stock` uses are called `Node`, and they are not the same: \
             give one of them another name"
                .to_owned()
        )
    );
    let built_in = descriptor(const { &[answers(other("Color"))] });
    let told = Interface::of(&built_in).map_err(|e| e.to_string());
    assert!(
        told.as_ref().is_err_and(|e| e.contains("called `Color`")),
        "{told:?}"
    );
}

#[test]
#[should_panic(expected = "`Option<Option<T>>` (`T??`) does not cross to a view")]
fn nested_optional_is_rejected() {
    let _ = TypeRef::optional(&TypeRef::Optional(&TypeRef::Str));
}

#[test]
fn record_as_error_with_optional_field() {
    let err_kind = Shape::Error(vec![case("Bad", [("detail", maybe(Type::Str))])]);
    let matching_record = Shape::Record(vec![
        Field {
            name: Text::Borrowed("kind"),
            ty: Type::Str,
        },
        Field {
            name: Text::Borrowed("message"),
            ty: Type::Str,
        },
        Field {
            name: Text::Borrowed("detail"),
            ty: maybe(Type::Str),
        },
    ]);
    let mismatching_record = Shape::Record(vec![
        Field {
            name: Text::Borrowed("kind"),
            ty: Type::Str,
        },
        Field {
            name: Text::Borrowed("message"),
            ty: Type::Str,
        },
        Field {
            name: Text::Borrowed("detail"),
            ty: Type::Str,
        },
    ]);
    let offer = fails(Some(Type::Named(0)), Some(err_kind));
    assert_eq!(
        told(&fails(Some(Type::Named(0)), Some(matching_record)), &offer),
        [""; 0]
    );
    assert_eq!(
        told(
            &fails(Some(Type::Named(0)), Some(mismatching_record)),
            &offer
        ),
        ["`detail` of `T`, in its error, is Str in F and Str? in the app"]
    );
}

#[test]
fn map_variance_in_params_and_results() {
    let map = |k: Type, v: Type| Type::Map(Box::new(k), Box::new(v));
    let narrow = || Type::Int(Range { min: 0, max: 10 });
    let wide = || Type::Int(Range { min: -10, max: 100 });

    // Int keys and values in params: wider offer fits narrower need, not vice versa.
    row(
        &given(map(narrow(), narrow()), None),
        &given(map(wide(), wide()), None),
        &[],
        &["parameter 1, `x`, takes -10 to 100 in F and 0 to 10 in the app"],
    );
    // Int keys and values in results: any Int fits any Int.
    row(
        &gives(map(narrow(), narrow()), None),
        &gives(map(wide(), wide()), None),
        &[],
        &[],
    );
    // Value optionality: params accept T where T? is given; results accept T where T? is expected.
    row(
        &given(map(Type::Str, Type::Str), None),
        &given(map(Type::Str, maybe(Type::Str)), None),
        &[],
        &["parameter 1, `x`, is Map<Str, Str?> in F and Map<Str, Str> in the app"],
    );
    row(
        &gives(map(Type::Str, Type::Str), None),
        &gives(map(Type::Str, maybe(Type::Str)), None),
        &["what it answers is Map<Str, Str> in F and Map<Str, Str?> in the app"],
        &[],
    );
}

#[test]
fn registration_error_mismatch_display() {
    let one = Mismatch {
        controller: "Stock".to_owned(),
        file: "controllers/Stock.json".to_owned(),
        package: None,
        differences: vec![Difference {
            method: None,
            what: vec!["1 in controllers/Stock.json and 2 in the app".to_owned()],
            calls: Vec::new(),
        }],
    };
    let single = crate::RegistrationError::Mismatch(vec![one]);
    assert_eq!(
        format!("{single}"),
        "the controller `Stock` is not the one the views were written for\n  \
         version: 1 in controllers/Stock.json and 2 in the app\n\
         help: run `byard controllers`, then `byard check`"
    );

    let first = Mismatch {
        controller: "Alpha".to_owned(),
        file: "controllers/Alpha.json".to_owned(),
        package: None,
        differences: vec![Difference {
            method: None,
            what: vec!["1 in controllers/Alpha.json and 2 in the app".to_owned()],
            calls: Vec::new(),
        }],
    };
    let second = Mismatch {
        controller: "Beta".to_owned(),
        file: "controllers/Beta.json".to_owned(),
        package: None,
        differences: vec![Difference {
            method: None,
            what: vec!["3 in controllers/Beta.json and 4 in the app".to_owned()],
            calls: Vec::new(),
        }],
    };
    let first_text = format!("{first}");
    let second_text = format!("{second}");
    let multi = crate::RegistrationError::Mismatch(vec![first, second]);
    assert_eq!(format!("{multi}"), format!("{first_text}\n\n{second_text}"));
}

#[test]
fn interface_of_sorts_and_deduplicates_needs() {
    let desc = Descriptor {
        name: "Stock",
        version: 1,
        needs: &[
            Need::Processes,
            Need::Files,
            Need::Network,
            Need::Files,
            Need::Devices,
            Need::Processes,
        ],
        methods: &[],
    };
    let Ok(interface) = Interface::of(&desc) else {
        panic!("descriptor is valid");
    };
    assert_eq!(
        interface.needs,
        [Need::Devices, Need::Files, Need::Network, Need::Processes]
    );
}
