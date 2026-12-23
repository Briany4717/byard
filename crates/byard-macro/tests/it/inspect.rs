//! With the `inspect` feature (RFC-0077 Q4): a `#[byard_controller]` struct
//! writes its fields for an inspect tool, each by value when its type can be
//! shown and by its type's name when it cannot, and never waits on a lock
//! the app holds.

use std::sync::{Arc, Mutex};

use byard::bridge::{Controller, FieldsWriter, InspectFields};
use byard_core::inspect::Shown;
use byard_macro::{IntoHostValue, byard_controller};

/// Something Byard cannot show.
struct Socket;

#[derive(IntoHostValue)]
struct Product {
    name: String,
    #[host(rename = "unitPrice")]
    unit_price: f64,
}

#[byard_controller]
#[derive(Clone)]
struct Stockroom {
    products: Arc<Mutex<Vec<Product>>>,
    threshold: i64,
    socket: Arc<Socket>,
    /// On no system, as a field can be on some.
    #[cfg(any())]
    nowhere: i64,
}

#[byard_controller]
impl Stockroom {
    fn count(&self) -> i64 {
        self.threshold
    }
}

/// A controller whose struct has no attribute, so no fields to show.
#[derive(Clone)]
struct Plain {
    secret: i64,
}

#[byard_controller]
impl Plain {
    fn peek(&self) -> i64 {
        self.secret
    }
}

fn fields(controller: &dyn Controller) -> Vec<(String, Shown)> {
    let mut out = FieldsWriter::new();
    controller.inspect_fields(&mut out);
    out.finish()
}

fn stockroom() -> Stockroom {
    Stockroom {
        products: Arc::new(Mutex::new(vec![Product {
            name: "fuse".to_owned(),
            unit_price: 1.5,
        }])),
        threshold: 4,
        socket: Arc::new(Socket),
    }
}

#[test]
fn a_controllers_fields_show_by_value_and_by_type() {
    let room = stockroom();
    assert_eq!(
        fields(&room),
        [
            (
                "products".to_owned(),
                Shown::List {
                    items: vec![Shown::Record(vec![
                        ("name".to_owned(), Shown::text("fuse")),
                        ("unitPrice".to_owned(), Shown::Float(1.5)),
                    ])],
                    len: 1,
                }
            ),
            ("threshold".to_owned(), Shown::Int(4)),
            ("socket".to_owned(), Shown::Opaque("Arc<Socket>".to_owned())),
        ]
    );
    // The struct's own implementation writes the same.
    let mut out = FieldsWriter::new();
    InspectFields::write_fields(&room, &mut out);
    assert_eq!(out.finish(), fields(&room));
}

#[test]
fn a_field_behind_a_lock_the_app_holds_shows_as_locked() {
    let room = stockroom();
    let held = room.products.lock().unwrap();
    assert_eq!(fields(&room)[0], ("products".to_owned(), Shown::Locked));
    drop(held);
    assert!(matches!(fields(&room)[0].1, Shown::List { len: 1, .. }));
}

#[test]
fn a_controller_whose_struct_has_no_attribute_shows_no_fields() {
    assert!(fields(&Plain { secret: 9 }).is_empty());
}
