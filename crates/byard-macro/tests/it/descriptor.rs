//! What `#[byard_controller]` and the derives say of a controller (RFC-0080 §2),
//! compiled against the real façade: that the descriptor says what the Rust
//! says.
#![deny(warnings)]
// The methods are here to be described, in every shape a signature can have, and
// most are never called.
#![allow(
    clippy::many_single_char_names,
    clippy::needless_lifetimes,
    clippy::needless_pass_by_value,
    clippy::too_many_arguments,
    clippy::unnecessary_wraps,
    clippy::unused_async,
    clippy::unused_self
)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;

use byard::bridge::contract::{Answer, Interface, Mode, Need, Range, Shape, Type};
use byard::bridge::{Controller, FromHostValue, HostValue, IntoHostValue};

/// The interface of `controller`.
fn described(controller: &impl Controller) -> Interface {
    let Some(descriptor) = controller.descriptor() else {
        panic!("the macro writes a descriptor");
    };
    match Interface::of(descriptor) {
        Ok(interface) => interface,
        Err(e) => panic!("{e}"),
    }
}

/// Each method as one line: its parameters, what it gives and what it fails
/// with.
fn lines(interface: &Interface) -> Vec<String> {
    let methods = interface.methods.iter().map(|m| {
        let params: Vec<String> = m
            .params
            .iter()
            .map(|p| format!("{}: {}", p.name, interface.text(&p.ty)))
            .collect();
        let (word, ty) = match &m.answer {
            Answer::Once(ty) => ("", ty),
            Answer::Each(ty) => ("each ", ty),
        };
        let err = m
            .err
            .as_ref()
            .map_or_else(String::new, |e| format!(" or {}", interface.text(e)));
        let answer = interface.text(ty);
        format!("{}({}) {word}{answer}{err}", m.name, params.join(", "))
    });
    methods.collect()
}

mod elsewhere {
    /// A type of another module under another name.
    pub type Amount = i64;
    pub type Rows<T> = Vec<T>;
}

mod io {
    /// As `std::io::Result`: one type to give, and it is called `Result`.
    pub type Result<T> = std::result::Result<T, String>;
}

/// A type whose conversions are written by hand, as before there were
/// descriptors.
struct Celsius(f64);

impl FromHostValue for Celsius {
    fn from_host(value: HostValue) -> Self {
        Self(f64::from_host(value))
    }
}
impl IntoHostValue for Celsius {
    fn into_host(self) -> HostValue {
        self.0.into_host()
    }
}

#[derive(Debug, PartialEq, byard::HostValue)]
struct Folder {
    name: String,
    #[host(rename = "inside")]
    folders: Vec<Folder>,
}

#[derive(Debug, PartialEq, byard::HostValue)]
struct Page<T> {
    items: Vec<T>,
    next: Option<u32>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, byard::HostValue)]
enum Status {
    Paid,
    InTransit,
    #[host(rename = "gone")]
    Lost,
}

#[derive(Debug, PartialEq, byard::HostValue)]
enum Payment {
    Cash,
    Card {
        last_four: String,
        #[host(rename = "expiresIn")]
        days: u16,
    },
    Free {},
}

#[derive(Debug, byard::HostError)]
enum StockError {
    #[host(message = "there is no part `{sku}`")]
    Missing { sku: String },
    #[host(message = "only {left} left", rename = "too_few")]
    Short { left: u64 },
    #[host(message = "the shelf is closed")]
    Closed,
}

#[byard::byard_controller]
#[derive(Clone)]
struct Everything;

#[byard::byard_controller(version = 4, needs("network", "files"))]
impl Everything {
    /// Every number there is.
    ///
    /// And this is another paragraph.
    fn numbers(&self, a: i8, b: u32, c: i64, d: u64, e: usize, f: f32, g: f64) -> u16 {
        let _ = (a, b, c, d, e, f, g);
        0
    }

    fn plain(&self, yes: bool, text: String, time: Duration, any: HostValue) -> Option<String> {
        let _ = (yes, text, time, any);
        None
    }

    fn several(
        &self,
        list: elsewhere::Rows<Option<i64>>,
        set: BTreeSet<String>,
        hashed: HashSet<i64>,
        map: BTreeMap<Status, i64>,
        named: HashMap<String, Vec<u8>>,
    ) {
        let _ = (list, set, hashed, map, named);
    }

    #[byard(rename = "sum", read)]
    fn add_up(&self, of: elsewhere::Amount) -> elsewhere::Amount {
        of
    }

    #[byard(complete)]
    async fn save(&self, r#type: String) -> io::Result<()> {
        Err(r#type)
    }

    fn by_hand(&self, now: Celsius) -> Celsius {
        now
    }

    fn folder(&self) -> Result<Folder, StockError> {
        Err(StockError::Closed)
    }

    fn page(&self) -> Page<Page<Status>> {
        Page {
            items: Vec::new(),
            next: None,
        }
    }

    fn pay(&self, with: Payment) -> Payment {
        with
    }

    fn borrowed<'a>(&'a self, (x, y): (f32, f32)) -> &'a str {
        let _ = (x, y);
        "here"
    }

    fn hidden(&self) -> Result<impl IntoHostValue + use<>, StockError> {
        Ok(1_i64)
    }

    #[byard(state)]
    fn level(&self) -> impl byard::Stream<Item = f32> + use<> {
        byard::feed(|_| async {})
    }

    fn lines(&self) -> Result<impl byard::Stream<Item = Result<String, String>> + use<>, String> {
        Ok(byard::feed(|_| async {}))
    }

    fn files(&self) -> Result<impl byard::Stream<Item = io::Result<String>> + use<>, i64> {
        Ok(byard::feed(|_| async {}))
    }

    /// Not a method, and not described.
    fn new() -> Self {
        Self
    }
}

#[test]
fn every_type_is_named_as_byld_does() {
    let interface = described(&Everything::new());
    assert_eq!(
        lines(&interface),
        [
            "numbers(a: Int, b: Int, c: Int, d: Int, e: Int, f: Float, g: Float) Int",
            "plain(yes: Bool, text: Str, time: Duration, any: Any) Str?",
            "several(list: List<Int?>, set: Set<Str>, hashed: Set<Int>, map: Map<Status, Int>, \
             named: Map<Str, List<Int>>) nothing",
            "sum(of: Int) Int",
            "save(type: Str) nothing or Str",
            "byHand(now: Any) Any",
            "folder() Folder or StockError",
            "page() Page<Page<Status>>",
            "pay(with: Payment) Payment",
            "borrowed(argument 1: Any) Str",
            "hidden() Any or StockError",
            "level() each Float",
            "lines() each Str or Str",
            "files() each Str or Any",
        ]
    );
}

#[test]
fn an_integer_says_which_numbers_it_holds() {
    let interface = described(&Everything);
    let ranges: Vec<_> = interface.methods[0]
        .params
        .iter()
        .filter_map(|p| match p.ty {
            Type::Int(Range { min, max }) => Some((min, max)),
            _ => None,
        })
        .collect();
    assert_eq!(
        ranges,
        [
            (-128, 127),
            (0, 4_294_967_295),
            (i64::MIN, i64::MAX),
            (0, i64::MAX),
            (0, i64::MAX),
        ]
    );
}

#[test]
fn a_type_is_described_once_by_what_it_is_made_of() {
    let interface = described(&Everything);
    let shape = |name: &str| {
        let found = interface.types.iter().find(|(n, _)| n == name);
        let Some((_, shape)) = found else {
            panic!("no `{name}`");
        };
        shape
    };
    let fields = |fields: &[byard::bridge::contract::Field]| -> Vec<String> {
        fields
            .iter()
            .map(|f| format!("{}: {}", f.name, interface.text(&f.ty)))
            .collect()
    };
    let cases = |cases: &[byard::bridge::contract::Case]| -> Vec<String> {
        cases
            .iter()
            .map(|c| format!("{}({})", c.name, fields(&c.fields).join(", ")))
            .collect()
    };
    let names: Vec<&str> = interface.types.iter().map(|(n, _)| &**n).collect();
    assert_eq!(
        names,
        [
            "Status",
            "Folder",
            "StockError",
            "Page<Status>",
            "Page<Page<Status>>",
            "Payment"
        ]
    );
    let Shape::Record(folder) = shape("Folder") else {
        panic!("a struct is a record");
    };
    assert_eq!(fields(folder), ["name: Str", "inside: List<Folder>"]);
    let Shape::Enum(status) = shape("Status") else {
        panic!("an enum is an enum");
    };
    assert_eq!(cases(status), ["paid()", "inTransit()", "gone()"]);
    let Shape::Enum(payment) = shape("Payment") else {
        panic!("an enum is an enum");
    };
    assert_eq!(
        cases(payment),
        ["cash()", "card(last_four: Str, expiresIn: Int)", "free()"]
    );
    let Shape::Error(error) = shape("StockError") else {
        panic!("an error is an error");
    };
    assert_eq!(
        cases(error),
        ["missing(sku: Str)", "too_few(left: Int)", "closed()"]
    );
}

#[test]
fn what_a_controller_says_of_itself_is_kept() {
    let interface = described(&Everything);
    assert_eq!(interface.name, "Everything");
    assert_eq!(interface.version, 4);
    assert_eq!(interface.needs, [Need::Files, Need::Network]);
    assert_eq!(interface.methods[0].doc, "Every number there is.");
    let modes: Vec<_> = interface
        .methods
        .iter()
        .filter_map(|m| Some((&*m.name, m.mode?)))
        .collect();
    assert_eq!(
        modes,
        [
            ("sum", Mode::Read),
            ("save", Mode::Complete),
            ("level", Mode::State),
        ]
    );
    // A `state` stream is a `latest` one.
    assert_eq!(Everything.latest_methods(), ["level"]);
}

mod nested {
    #[derive(Clone)]
    pub struct Deep;
}

#[byard::byard_controller]
impl nested::Deep {
    fn one(&self) -> i64 {
        1
    }
}

#[test]
fn a_controller_is_injected_by_the_name_of_its_type() {
    assert_eq!(nested::Deep.type_name(), "Deep");
    assert_eq!(described(&nested::Deep).name, "Deep");
}

/// A controller written by hand.
struct ByHand;

impl Controller for ByHand {
    fn type_name(&self) -> &'static str {
        "ByHand"
    }
    fn invoke(
        &self,
        _method: &str,
        _args: Vec<HostValue>,
    ) -> byard::bridge::BoxFuture<'static, Result<HostValue, HostValue>> {
        Box::pin(async { Ok(HostValue::Unit) })
    }
}

#[test]
fn a_controller_written_by_hand_has_no_descriptor() {
    assert!(ByHand.descriptor().is_none());
}

// ── Enums and errors as they cross ──────────────────────────────────────────

fn text(s: &str) -> HostValue {
    HostValue::Str(s.to_owned())
}

fn record<const N: usize>(fields: [(&str, HostValue); N]) -> HostValue {
    HostValue::Record(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

#[test]
fn an_enum_crosses_as_its_case_and_back() {
    assert_eq!(Status::InTransit.into_host(), text("inTransit"));
    assert_eq!(Status::Lost.into_host(), text("gone"));
    assert_eq!(Status::try_from_host(text("gone")), Ok(Status::Lost));
    let card = || {
        record([
            ("case", text("card")),
            ("last_four", text("1234")),
            ("expiresIn", HostValue::Int(30)),
        ])
    };
    let paid = Payment::Card {
        last_four: "1234".to_owned(),
        days: 30,
    };
    assert_eq!(Payment::from_host(card()), paid);
    assert_eq!(Payment::try_from_host(card()), Ok(paid));
    assert_eq!(
        Payment::Card {
            last_four: "1234".to_owned(),
            days: 30
        }
        .try_into_host(),
        Ok(card())
    );
    assert_eq!(Payment::Free {}.into_host(), text("free"));
    assert_eq!(Payment::try_from_host(text("free")), Ok(Payment::Free {}));
}

#[test]
fn a_text_that_is_no_case_is_refused_and_says_which_there_are() {
    let refused = |value| Status::try_from_host(value).map_err(|e| e.to_string());
    assert_eq!(
        refused(text("late")),
        Err("`late` is not a case of `Status`, which has `paid`, `inTransit`, `gone`".to_owned())
    );
    assert_eq!(
        refused(HostValue::Int(1)),
        Err("this is not a case of `Status`, which has `paid`, `inTransit`, `gone`".to_owned())
    );
    // What cannot refuse is the first case.
    assert_eq!(Status::from_host(text("late")), Status::Paid);
    let refused = Payment::try_from_host(record([
        ("case", text("card")),
        ("expiresIn", HostValue::Int(-1)),
    ]));
    assert_eq!(
        refused.map_err(|e| e.path().to_owned()),
        Err("expiresIn".to_owned())
    );
}

#[test]
fn an_error_crosses_as_its_kind_its_message_and_its_fields() {
    assert_eq!(
        StockError::Missing {
            sku: "A-1".to_owned()
        }
        .into_host(),
        record([
            ("kind", text("missing")),
            ("message", text("there is no part `A-1`")),
            ("sku", text("A-1")),
        ])
    );
    assert_eq!(
        StockError::Short { left: 2 }.try_into_host(),
        Ok(record([
            ("kind", text("too_few")),
            ("message", text("only 2 left")),
            ("left", HostValue::Int(2)),
        ]))
    );
    assert_eq!(
        StockError::Closed.into_host(),
        record([
            ("kind", text("closed")),
            ("message", text("the shelf is closed")),
        ])
    );
}

#[byard::byard_controller]
#[derive(Clone)]
struct Wide;

#[byard::byard_controller]
impl Wide {
    fn size(&self, past: bool) -> Vec<u64> {
        vec![1, if past { u64::MAX } else { 2 }]
    }

    fn sizes(&self) -> impl byard::Stream<Item = u64> + use<> {
        byard::feed(|out| async move {
            for size in [1, u64::MAX, 3] {
                if out.send(size).await.is_err() {
                    return;
                }
            }
        })
    }
}

/// The kind and the place of an error Byard answers with.
fn kind_and_path(answer: &Result<HostValue, HostValue>) -> Option<(&HostValue, &HostValue)> {
    let error = answer.as_ref().err()?;
    Some((error.field("kind")?, error.field("path")?))
}

#[test]
fn an_answer_no_int_can_hold_is_an_error_and_not_another_number() {
    let answer = |past| pollster::block_on(Wide.invoke("size", vec![HostValue::Bool(past)]));
    assert_eq!(
        answer(false),
        Ok(HostValue::List(vec![HostValue::Int(1), HostValue::Int(2)]))
    );
    let past = answer(true);
    assert_eq!(
        kind_and_path(&past),
        Some((&text("bad_reply"), &text("[1]")))
    );
    // In a stream it is the last item.
    let Some(mut sizes) = Wide.invoke_stream("sizes", Vec::new()) else {
        panic!("it is a stream");
    };
    let items = pollster::block_on(async {
        let mut items = Vec::new();
        while let Some(item) = byard::bridge::next_item(&mut sizes).await {
            items.push(item);
        }
        items
    });
    assert_eq!(items.len(), 2, "{items:?}");
    assert_eq!(items[0], Ok(HostValue::Int(1)));
    assert_eq!(
        kind_and_path(&items[1]),
        Some((&text("bad_reply"), &text("")))
    );
}
