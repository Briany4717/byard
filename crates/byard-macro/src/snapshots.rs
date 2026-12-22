//! What `#[byard_controller]` and the `HostValue` derives write, held against
//! files in `tests/snapshots`, token for token.
//!
//! Without the `inspect` feature the output must stay what it was before the
//! feature existed (RFC-0077 Q4): an app that does not ask for inspection
//! compiles exactly the code it compiled before. With the feature, the
//! output is held against its own files. Set `BYARD_MACRO_BLESS=1` to write
//! the files for the build's feature set after a change meant to alter them.

use quote::quote;
use syn::parse_quote;

/// The files of this build's feature set.
const SET: &str = if cfg!(feature = "inspect") {
    "inspect"
} else {
    "plain"
};

/// Holds `tokens` against the file `name` of this feature set.
fn check(name: &str, tokens: &proc_macro2::TokenStream) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(format!("{name}.{SET}.txt"));
    // One item a line, so a change shows where it is.
    let text = tokens
        .to_string()
        .replace("} impl ", "}\nimpl ")
        .replace("] impl ", "]\nimpl ")
        + "\n";
    if std::env::var_os("BYARD_MACRO_BLESS").is_some() {
        std::fs::write(&path, &text).unwrap();
        return;
    }
    let held = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}; bless it with BYARD_MACRO_BLESS=1", path.display()))
        // Git may check the files out with `\r\n` on Windows.
        .replace("\r\n", "\n");
    assert!(
        held == text,
        "the expansion of {name} changed:\n--- held ({})\n{held}\n--- now\n{text}",
        path.display()
    );
}

#[test]
fn a_controller_struct_expands_as_held() {
    let item: syn::ItemStruct = parse_quote! {
        #[derive(Clone)]
        pub struct Stockroom {
            products: std::sync::Arc<std::sync::Mutex<Vec<Product>>>,
            threshold: i64,
            socket: Option<Socket>,
        }
    };
    check("controller_struct", &crate::expand_struct(&item));
}

#[test]
fn a_controller_impl_expands_as_held() {
    let item: syn::ItemImpl = parse_quote! {
        impl Stockroom {
            fn new() -> Self { todo!() }
            fn count(&self) -> i64 { 1 }
            async fn export_csv(&self, path: String) -> Result<(), String> { Ok(()) }
            #[byard(latest)]
            fn watch(&self) -> impl byard::Stream<Item = i64> { todo!() }
        }
    };
    check(
        "controller_impl",
        &crate::expand_impl(item, &crate::attributes::ControllerArgs::default()),
    );
}

#[test]
fn the_host_value_derives_expand_as_held() {
    let input: syn::DeriveInput = parse_quote! {
        pub struct Product {
            name: String,
            #[host(rename = "unitPrice")]
            unit_price: f64,
            tags: Vec<String>,
        }
    };
    let into = crate::host_value::into_host_value(&input).unwrap();
    let from = crate::host_value::from_host_value(&input).unwrap();
    let both = crate::host_value::host_value(&input).unwrap();
    check("into_host_value", &into);
    check("from_host_value", &from);
    check("host_value", &quote! { #both });
}

#[test]
fn descriptor_types_expand_as_held() {
    let args =
        crate::attributes::controller_args(quote!(version = 2, needs("files", "network"))).unwrap();
    let item: syn::ItemImpl = parse_quote! {
        impl Catalog {
            /// Every primitive, container, alias, and custom type.
            #[byard(read)]
            fn primitives(
                &self,
                unit: (),
                flag: bool,
                a: i8,
                b: i16,
                c: i32,
                d: i64,
                e: u8,
                f: u16,
                g: u32,
                h: u64,
                i: usize,
                j: f32,
                k: f64,
                text: String,
                span: std::time::Duration,
                maybe: Option<String>,
                list: Vec<i64>,
                bset: BTreeSet<String>,
                hset: HashSet<i64>,
                bmap: BTreeMap<String, i64>,
                hmap: HashMap<String, Vec<u8>>,
                rec: Item,
                kind: Status,
                any: HostValue,
                alias: Amount,
                other: other::Value,
                hand: Celsius,
            ) -> Result<(), String> {
                Ok(())
            }

            #[byard(rename = "saveAll", complete)]
            async fn save(&self) {}

            #[byard(latest)]
            fn updates(&self) -> impl byard::Stream<Item = i64> {
                todo!()
            }

            #[byard(state)]
            fn current(&self) -> impl byard::Stream<Item = bool> {
                todo!()
            }
        }
    };
    check("descriptor_types", &crate::expand_impl(item, &args));
}

#[test]
fn recursive_record_expands_as_held() {
    let input: syn::DeriveInput = parse_quote! {
        pub struct Node {
            label: String,
            parent: Option<Box<Self>>,
            children: Vec<Self>,
        }
    };
    let both = crate::host_value::host_value(&input).unwrap();
    check("recursive_record", &both);
}

#[test]
fn host_enum_expands_as_held() {
    let input: syn::DeriveInput = parse_quote! {
        pub enum Event {
            Started,
            Failed { code: i32, reason: String },
        }
    };
    let both = crate::host_value::host_value(&input).unwrap();
    check("host_enum", &both);
}

#[test]
fn host_error_expands_as_held() {
    let input: syn::DeriveInput = parse_quote! {
        pub enum StoreError {
            #[host(message = "missing `{key}`")]
            Missing { key: String },
            #[host(message = "too full", rename = "full")]
            Full { limit: u64 },
        }
    };
    let err = crate::host_value::host_error(&input).unwrap();
    check("host_error", &err);
}
