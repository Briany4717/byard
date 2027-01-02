//! Procedural macros for byard: `#[byard_controller]`, the boundary marker
//! (RFC-0028 §2, correcting erratum CB1), `#[native_view]`, which declares
//! a package-authored widget (RFC-0039), and `#[commands]`, which exposes the
//! command methods of a native view to byld (RFC-0070 §4).
//!
//! `#[byard_controller]` has two forms, distinguished by what it annotates:
//!
//! - **On a `struct`** it emits the struct **unchanged**, and with the
//!   `inspect` feature its fields for an inspect tool. It does **not** by
//!   itself make the struct callable, that is the impl-block form below.
//! - **On an `impl` block** it emits the block unchanged plus
//!   `impl ::byard::bridge::Controller`: a `type_name`, an `invoke` that
//!   dispatches each method taking `&self`, `async` or not, by name,
//!   converting arguments from `HostValue`, running the method on the pool, and
//!   mapping `Ok`/`Err` back to `HostValue`, and a `descriptor` that says what
//!   those methods take and give (RFC-0080 §2).
//!
//! `#[derive(FromHostValue, IntoHostValue)]` (or `#[derive(HostValue)]`, both)
//! lets a struct with named fields cross the boundary as a record, and an enum
//! as its case. `#[derive(HostError)]` makes an enum the error of a method.
//!
//! The generated code references only `::byard::bridge::*` from the *app* crate's
//! dependency graph, so `byard-macro` keeps **no** dependency on
//! `byard-core`/`byard-compiler`. A controller struct must be `Clone`
//! (the shim clones `self` into the `'static` reply future).

use proc_macro::TokenStream;
use quote::quote;
use syn::ext::IdentExt as _;
use syn::{DeriveInput, Item, ReturnType, Type, parse_macro_input};

mod attributes;
mod command_view;
mod describe;
mod host_value;
mod inspect;
mod names;
mod native_view;
#[cfg(test)]
mod snapshots;

use attributes::Mode;

/// Derives `::byard::bridge::FromHostValue` for a struct with named fields: a
/// `HostValue::Record` becomes the struct, each field read by name through its
/// own type's `from_host`. A field the record lacks, or a value that is not a
/// record, gives the field what its type makes of nothing (`0`, `""`, `None`),
/// as the conversions written by hand do.
///
/// An enum is read from its case: the variant's name in camelCase, as a
/// `HostValue::Str`, or for a variant with fields a `HostValue::Record` of them
/// and `case`. An argument that names no case of the enum is refused.
///
/// `#[host(rename = "…")]` on a field or a variant names it differently. A
/// tuple struct, or a tuple variant, is a compile error.
///
/// Nested `Option`s cannot be described by the contract:
///
/// ```compile_fail
/// #[derive(byard::FromHostValue)]
/// struct Bad {
///     twice: Option<Option<String>>,
/// }
/// ```
#[proc_macro_derive(FromHostValue, attributes(host))]
pub fn derive_from_host_value(input: TokenStream) -> TokenStream {
    derive(input, host_value::from_host_value)
}

/// Derives `::byard::bridge::IntoHostValue` for a struct with named fields: it
/// becomes a `HostValue::Record` with a key per field, in declaration order. An
/// enum becomes its case.
/// See [`FromHostValue`](macro@FromHostValue) for `#[host(rename = "…")]` and
/// for what is refused.
#[proc_macro_derive(IntoHostValue, attributes(host))]
pub fn derive_into_host_value(input: TokenStream) -> TokenStream {
    derive(input, host_value::into_host_value)
}

/// Derives both `FromHostValue` and `IntoHostValue`, which is what RFC-0028
/// and RFC-0029 call `#[derive(HostValue)]`.
#[proc_macro_derive(HostValue, attributes(host))]
pub fn derive_host_value(input: TokenStream) -> TokenStream {
    derive(input, host_value::host_value)
}

/// Derives `::byard::bridge::IntoHostValue` for an enum that is the error of a
/// controller method: each variant is a kind of error, and an `err` arm receives
/// a record of its `kind` (the variant's name in `snake_case`), its `message`
/// and its fields.
///
/// ```
/// #[derive(byard::HostError)]
/// enum StockError {
///     #[host(message = "there is no part `{sku}`")]
///     Missing { sku: String },
///     #[host(message = "only {left} left", rename = "too_few")]
///     Short { left: i64 },
/// }
/// ```
///
/// Every variant has a `message`, written as for `format!` and with the
/// variant's fields in reach. `#[host(rename = "…")]` on a variant replaces its
/// kind, and on a field its name. Two kinds may share a field when it has one
/// type, no field can be called `kind` or `message`, and no kind can be one of
/// those Byard answers with itself, as `bad_argument`.
///
/// ```compile_fail
/// #[derive(byard::HostError)]
/// enum StockError {
///     #[host(message = "only {left} left")]
///     Short { left: i64 },
///     #[host(message = "{left} left the shelf")]
///     Gone { left: String }, // `left` is a number above
/// }
/// ```
#[proc_macro_derive(HostError, attributes(host))]
pub fn derive_host_error(input: TokenStream) -> TokenStream {
    derive(input, host_value::host_error)
}

fn derive(
    input: TokenStream,
    expand: fn(&DeriveInput) -> syn::Result<proc_macro2::TokenStream>,
) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Marks a Rust struct as a native view (RFC-0039): a package-authored widget
/// that draws, measures and handles events like an intrinsic.
///
/// ```
/// # use byard::render::{Layout, NativeView, RenderCtx};
/// #[byard::native_view(name = "Sparkline")]
/// #[derive(Default)]
/// struct Sparkline {
///     #[prop] data: Vec<f32>,
///     #[prop(layout)] thickness: f32,
///     #[event] hover_point: (),
/// }
/// # impl NativeView for Sparkline {
/// #     fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}
/// # }
/// ```
///
/// `role = "button"` (or `slider`, `image`, `dialog`, …) says what a screen
/// reader should call the view (RFC-0042); without it the view is a group.
///
/// It emits the struct unchanged, a `Default`-based constructor, the catalog
/// entry the compiler validates `byld` against, and the `set_prop` half of
/// `NativeView` that assigns each declared field from the value the language
/// evaluated this tick. The `NativeView` impl itself stays the author's: what
/// the widget draws is the one thing a macro must not guess.
#[proc_macro_attribute]
pub fn native_view(attr: TokenStream, item: TokenStream) -> TokenStream {
    native_view::expand(attr, item)
}

/// Exposes a native or platform view's commands to `byld` (RFC-0070 §4):
/// `#[command]` methods on the `impl NativeView` or `impl PlatformView` block
/// become `name.method(args)` calls, with their byld names, argument types and
/// (for native views) return type in the view's catalog.
///
/// ```
/// # use byard::bridge::HostValue;
/// # use byard::render::{Layout, NativeView, RenderCtx};
/// # #[byard::native_view(name = "WebView")]
/// # #[derive(Default)]
/// # struct WebView { history: Vec<String> }
/// #[byard::commands]
/// impl NativeView for WebView {
///     fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}
///
///     /// Goes back one page, answering whether there was one.
///     #[command]
///     fn go_back(&mut self) -> bool {
///         self.history.pop().is_some()
///     }
/// }
/// ```
///
/// On a `NativeView`, a command takes `&mut self`, runs on the logic thread
/// between frames, and returns a value byld can read (`i64`, `f64`, `bool`,
/// `String`, …), `()` or a `Result` of one. A `Result`'s error reaches the
/// call's `err` arm; a `String` error arrives as a record with `kind` and
/// `message`.
///
/// On a `PlatformView`, a command runs on the main thread and answers nothing
/// (`()`), optionally taking a trailing `&mut Host<'_>`; raise an event through
/// `host.emitter()` when it needs to report back.
#[proc_macro_attribute]
pub fn commands(_attr: TokenStream, item: TokenStream) -> TokenStream {
    command_view::expand(item.into()).into()
}

/// Marks a Rust struct as a platform view (RFC-0069 §2): the Rust half of an OS
/// view (a web view, a video layer, a map SDK) that Byard places in its window
/// but never draws.
///
/// ```
/// # use byard::render::{Host, PlatformView, PlatformViewError};
/// #[byard::platform_view(name = "WebView")]
/// #[derive(Default)]
/// struct WebView {
///     #[prop] url: String,
///     #[event] title: String,
/// }
/// # impl PlatformView for WebView {
/// #     fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
/// #         Ok(())
/// #     }
/// # }
/// ```
///
/// It emits the same catalog entry `#[native_view]` does (so `byld` checks a
/// platform view's props, events and commands identically), and a constructor
/// that makes a `PlatformView`. Put `#[byard::commands]` on the
/// `impl PlatformView` block to expose `#[command]` methods. The `PlatformView`
/// impl stays the author's: it runs on the main thread and fills the OS view
/// Byard gives it.
#[proc_macro_attribute]
pub fn platform_view(attr: TokenStream, item: TokenStream) -> TokenStream {
    native_view::expand_platform(attr, item)
}

/// Marks a Rust struct, or its `impl` block, as a byard controller (RFC-0028
/// §2). See the crate docs for the two forms. On a struct it changes nothing a
/// view sees; on an `impl` block it emits `impl Controller` dispatching the
/// block's methods that take `&self`.
///
/// On the `impl` block it takes these options (RFC-0080 §2):
///
/// - `needs("files", "network", "processes", "devices")`: what the controller
///   touches outside the app. It is written in its descriptor and stops
///   nothing.
/// - `version = 2`: raised when a method comes to mean something else and its
///   types stay the same, as a price that is now in cents. An app whose views
///   were written for another version does not start.
/// - `follow = Feed::over`: a function `(&self, method: &str, item: &HostValue)
///   -> Option<ItemGuard>`, asked for each item a stream gives. What it returns
///   is dropped when the view is done with the item and with the calls it made
///   for it, so a controller can answer somebody who waits for that.
///
/// On a method, `#[byard(…)]` takes `rename = "…"`, the name a view calls it by,
/// and one of these: `complete`, a call that runs to its end when its scope
/// unmounts; `read`, a call that changes nothing, which for now only its
/// descriptor says; `latest`, a stream of which a view gets the newest item of
/// each tick; `state`, a `latest` stream that sends its current value first.
/// On a parameter, `#[byard(secret)]` marks an argument as secret so it is
/// taken as a secret value and listed in the descriptor.
///
/// `complete` cannot be used on a stream:
///
/// ```compile_fail
/// #[derive(Clone)]
/// struct Feed;
/// #[byard::byard_controller]
/// impl Feed {
///     #[byard(complete)]
///     fn watch(&self) -> impl byard::Stream<Item = i64> {
///         byard::feed(|_| async {})
///     }
/// }
/// ```
///
/// A deadline such as `#[byard(deadline = "30s")]` starts at the first poll. A unit is required:
///
/// ```compile_fail
/// #[derive(Clone)]
/// struct Feed;
/// #[byard::byard_controller]
/// impl Feed {
///     #[byard(deadline = "30")]
///     fn ping(&self) {}
/// }
/// ```
///
/// Misspelt options and options on a controller struct are rejected:
///
/// ```compile_fail
/// #[byard::byard_controller(need("files"))]
/// #[derive(Clone)]
/// struct Feed;
/// ```
///
/// ```compile_fail
/// #[byard::byard_controller(version = 2)]
/// #[derive(Clone)]
/// struct Feed;
/// ```
#[proc_macro_attribute]
pub fn byard_controller(attr: TokenStream, item: TokenStream) -> TokenStream {
    let parsed = parse_macro_input!(item as Item);
    match parsed {
        Item::Struct(s) => {
            let misplaced = attributes::no_struct_args(&attr.into())
                .err()
                .map(syn::Error::into_compile_error);
            let expanded = expand_struct(&s);
            quote!(#misplaced #expanded).into()
        }
        Item::Impl(i) => {
            let (args, wrong) = match attributes::controller_args(attr.into()) {
                Ok(args) => (args, None),
                Err(e) => (
                    attributes::ControllerArgs::default(),
                    Some(e.into_compile_error()),
                ),
            };
            let expanded = expand_impl(i, &args);
            quote!(#wrong #expanded).into()
        }
        other => syn::Error::new_spanned(
            other,
            "#[byard_controller] applies to a struct or an `impl` block",
        )
        .to_compile_error()
        .into(),
    }
}

/// Emits a controller struct unchanged, plus its fields for an inspect tool.
fn expand_struct(input: &syn::ItemStruct) -> proc_macro2::TokenStream {
    let inspect_fields = inspect::controller_struct(input);
    quote! {
        #input
        #inspect_fields
    }
}

/// What a function of a `#[byard_controller] impl` is to the macro.
enum Method {
    /// A controller method: a view can call it by name.
    Call,
    /// An ordinary associated function (`fn new() -> Self`, `fn with(self, …)`),
    /// left as written.
    Other,
}

/// Decides what `f` is, or why it cannot be either.
///
/// A method takes `&self`, `async` or not. A controller is cloned for each
/// call, so a method that needs `&mut self` could only change a copy that is
/// then dropped: that is refused rather than left to fail at run time with
/// "unknown controller method". An `async fn` is plainly meant to be a method,
/// so one that cannot be (no receiver, `self` by value) is refused too. A
/// synchronous function that is not a method is a constructor or a helper, and
/// stays what it is.
fn classify(f: &syn::ImplItemFn) -> syn::Result<Method> {
    let name = &f.sig.ident;
    let is_async = f.sig.asyncness.is_some();
    match f.sig.receiver() {
        Some(r) if r.reference.is_some() && r.mutability.is_none() => {
            if f.sig
                .generics
                .params
                .iter()
                .any(|p| !matches!(p, syn::GenericParam::Lifetime(_)))
            {
                return Err(syn::Error::new_spanned(
                    &f.sig.generics,
                    format!(
                        "the controller method `{name}` cannot be generic: a view calls it with \
                         values, and a value has one type"
                    ),
                ));
            }
            Ok(Method::Call)
        }
        Some(r) if r.reference.is_some() => Err(syn::Error::new_spanned(
            r,
            format!(
                "the controller method `{name}` takes `&mut self`, and a controller method \
                 cannot: each call runs on its own copy of the controller, so a change to it \
                 would be lost\n\
                 help: take `&self` and keep what must change behind an `Arc<Mutex<…>>`, or \
                 move `{name}` to an `impl` block that is not `#[byard_controller]`"
            ),
        )),
        _ if is_async => Err(syn::Error::new_spanned(
            name,
            format!(
                "`{name}` is `async` but does not take `&self`, so a view cannot call it: a \
                 controller method is `async fn {name}(&self, …)`\n\
                 help: make it a method, or drop `async` if it is a helper"
            ),
        )),
        _ => Ok(Method::Other),
    }
}

/// Emits an `impl` block unchanged plus `impl Controller` dispatching its
/// methods by name (RFC-0028 §2). Each method's arguments are converted from
/// `HostValue` via `FromHostValue`, the method runs on a clone of `self` (so
/// the reply future is `'static`), and its `Ok`/`Err` map back through
/// `IntoHostValue`. A synchronous method is called when the future is first
/// polled, which is on the pool and not on the logic thread.
#[allow(
    clippy::too_many_lines,
    reason = "one walk of the impl that emits every arm; splitting it would only move the same lines"
)]
fn expand_impl(
    mut input: syn::ItemImpl,
    args: &attributes::ControllerArgs,
) -> proc_macro2::TokenStream {
    let type_name = controller_name(&input.self_ty);

    // One match arm per method; what cannot be one is an error, reported
    // beside the untouched impl so nothing else of the person's code is lost.
    let mut arms = Vec::new();
    // The stream half: one `invoke_stream` arm per stream method, and indices
    // into `taken` for the names the descriptor reports.
    let mut stream_arms = Vec::new();
    let mut stream_indices: Vec<usize> = Vec::new();
    let mut latest_indices: Vec<usize> = Vec::new();
    let mut deadlines = Vec::new();
    let mut complete_indices: Vec<usize> = Vec::new();
    let mut read_indices: Vec<usize> = Vec::new();
    // What the descriptor says of each.
    let mut described = Vec::new();
    let mut errors: Option<syn::Error> = None;
    // (name in Byld, name in Rust) of each method taken so far, to refuse two
    // that would be one name, and to answer the Rust spelling with the Byld one.
    let mut taken: Vec<(String, String)> = Vec::new();
    for item in &input.items {
        let syn::ImplItem::Fn(f) = item else { continue };
        match classify(f) {
            Ok(Method::Call) => {}
            Ok(Method::Other) => {
                if let Err(e) = attributes::no_method_attrs(f) {
                    refuse(&mut errors, e);
                }
                if let Err(e) = attributes::no_param_attrs(f) {
                    refuse(&mut errors, e);
                }
                continue;
            }
            Err(e) => {
                refuse(&mut errors, e);
                continue;
            }
        }
        let ident = &f.sig.ident;
        let attrs = match attributes::method_attrs(f) {
            Ok(attrs) => attrs,
            Err(e) => {
                refuse(&mut errors, e);
                continue;
            }
        };
        let name_str = attrs.rename.unwrap_or_else(|| names::of_ident(ident));
        let rust_name = ident.unraw().to_string();
        if let Some((_, other)) = taken.iter().find(|(public, _)| *public == name_str) {
            let e = syn::Error::new_spanned(
                ident,
                format!(
                    "`{rust_name}` and `{other}` are both `{name_str}` in a view\n\
                     help: name one of them with `#[byard(rename = \"…\")]`"
                ),
            );
            refuse(&mut errors, e);
            continue;
        }
        let index = taken.len();
        taken.push((name_str, rust_name));
        let name_str = &taken[index].0;

        if let Some(ms) = attrs.deadline {
            deadlines.push(quote! { #name_str => Some(::std::time::Duration::from_millis(#ms)), });
        }
        let params = match controller_parameters(f) {
            Ok(params) => params,
            Err(e) => {
                refuse(&mut errors, e);
                continue;
            }
        };
        let shape = match &f.sig.output {
            ReturnType::Type(_, ty) => stream_shape(ty),
            ReturnType::Default => None,
        };
        let mode = attrs.mode.map(|(mode, _)| mode);
        described.push(describe::method(f, name_str, &params, shape.as_ref(), mode));
        if let Some((mode, at)) = attrs.mode
            && let Some(why) = mode.refusal(&ident.unraw(), shape.is_some())
        {
            refuse(&mut errors, syn::Error::new(at, why));
        }
        if let Some(shape) = shape {
            stream_indices.push(index);
            if mode.is_some_and(Mode::keeps_the_newest) {
                latest_indices.push(index);
            }
            stream_arms.push(stream_arm(f, &shape, name_str, &params));
            // A stream method called with `ok`/`err` still has to say
            // something useful rather than "unknown method".
            arms.push(not_a_future_arm(name_str));
        } else {
            match mode {
                Some(Mode::Complete) => complete_indices.push(index),
                Some(Mode::Read) => read_indices.push(index),
                _ => {}
            }
            let dispatch = dispatch(f, name_str, &params);
            let take = take_arguments(
                name_str,
                &params,
                &quote! {
                    ::std::boxed::Box::pin(::core::future::ready(::core::result::Result::Err(
                        __error
                    )))
                },
            );
            arms.push(quote! {
                #name_str => {
                    #take
                    let __this = ::core::clone::Clone::clone(self);
                    ::std::boxed::Box::pin(async move { #dispatch })
                }
            });
        }
    }

    // A view that calls the Rust spelling is told the Byld one, rather than
    // left to wonder why a method it can see in the source is "unknown".
    let hints = rust_name_hints(&taken);
    let stream_names: Vec<&str> = stream_indices
        .iter()
        .map(|&i| taken[i].0.as_str())
        .collect();
    let latest_names: Vec<&str> = latest_indices
        .iter()
        .map(|&i| taken[i].0.as_str())
        .collect();
    let complete_names: Vec<&str> = complete_indices
        .iter()
        .map(|&i| taken[i].0.as_str())
        .collect();
    let read_names: Vec<&str> = read_indices.iter().map(|&i| taken[i].0.as_str()).collect();

    // `#[byard(…)]` is ours; the impl that comes out is ordinary Rust.
    for item in &mut input.items {
        if let syn::ImplItem::Fn(f) = item {
            f.attrs.retain(|a| !a.path().is_ident("byard"));
            for arg in &mut f.sig.inputs {
                if let syn::FnArg::Typed(param) = arg {
                    param.attrs.retain(|a| !a.path().is_ident("byard"));
                }
            }
        }
    }
    let self_ty = &input.self_ty;

    let errors = errors.map(syn::Error::into_compile_error);
    let stream_methods = (!stream_names.is_empty()).then(|| {
        quote! {
            fn stream_methods(&self) -> &'static [&'static str] {
                &[#(#stream_names),*]
            }
        }
    });
    let latest_methods = (!latest_names.is_empty()).then(|| {
        quote! {
            fn latest_methods(&self) -> &'static [&'static str] {
                &[#(#latest_names),*]
            }
        }
    });
    let abandoned_on_exit = (!read_names.is_empty()).then(|| {
        quote! {
            fn abandoned_on_exit(&self, method: &str) -> bool {
                matches!(method, #(#read_names)|*)
            }
        }
    });
    let deadline = (!deadlines.is_empty()).then(|| {
        quote! {
            fn deadline(&self, method: &str) -> ::core::option::Option<::std::time::Duration> {
                match method { #(#deadlines)* _ => None }
            }
        }
    });
    let completes_on_unmount = (!complete_names.is_empty()).then(|| {
        quote! {
            fn completes_on_unmount(&self, method: &str) -> bool {
                matches!(method, #(#complete_names)|*)
            }
        }
    });
    let invoke_stream = (!stream_arms.is_empty()).then(|| {
        quote! {
            fn invoke_stream(
                &self,
                method: &str,
                __args: ::std::vec::Vec<::byard::bridge::HostValue>,
            ) -> ::core::option::Option<::byard::bridge::BoxStream> {
                match method {
                    #(#stream_arms)*
                    _ => ::core::option::Option::None,
                }
            }
        }
    });
    let inspect_fields = inspect::controller_impl();
    let attributes::ControllerArgs {
        needs,
        version,
        follow,
    } = args;
    let follow_item = follow.as_ref().map(|follow| {
        quote! {
            fn follow_item(
                &self,
                method: &str,
                item: &::byard::bridge::HostValue,
            ) -> ::core::option::Option<::byard::bridge::ItemGuard> {
                #follow(self, method, item)
            }
        }
    });
    quote! {
        #errors
        // A controller method is `async` because the boundary is async, not
        // because its body awaits: a method that computes its answer outright
        // is perfectly ordinary and the shim still has to hand back a future.
        // Allowed on the re-emitted impl so every caller of this macro gets
        // it, rather than each one rediscovering it in its own file.
        #[allow(clippy::unused_async_trait_impl)]
        #input

        // The table is a constant: it is never on the stack, however many
        // methods there are.
        #[allow(clippy::large_stack_arrays)]
        impl ::byard::bridge::Described for #self_ty {
            const DESCRIPTOR: &'static ::byard::bridge::contract::Descriptor =
                &::byard::bridge::contract::Descriptor {
                    name: #type_name,
                    version: #version,
                    needs: &[#(::byard::bridge::contract::Need::#needs),*],
                    methods: &[#(#described),*],
                };
        }

        impl ::byard::bridge::Controller for #self_ty {
            fn type_name(&self) -> &'static str {
                #type_name
            }

            fn descriptor(
                &self,
            ) -> ::core::option::Option<&'static ::byard::bridge::contract::Descriptor> {
                ::core::option::Option::Some(<Self as ::byard::bridge::Described>::DESCRIPTOR)
            }

            #stream_methods
            #latest_methods
            #abandoned_on_exit
            #deadline
            #completes_on_unmount

            fn invoke(
                &self,
                method: &str,
                __args: ::std::vec::Vec<::byard::bridge::HostValue>,
            ) -> ::byard::bridge::BoxFuture<
                'static,
                ::core::result::Result<::byard::bridge::HostValue, ::byard::bridge::HostValue>,
            > {
                match method {
                    #(#arms)*
                    #(#hints)*
                    _ => {
                        let __m = method.to_string();
                        ::std::boxed::Box::pin(async move {
                            ::core::result::Result::Err(::byard::bridge::HostValue::Str(
                                ::std::format!("error[UnknownMethod]: unknown controller method `{__m}`")
                            ))
                        })
                    }
                }
            }

            #invoke_stream
            #follow_item
            #inspect_fields
        }
    }
}

/// The name an `inject` calls a controller by: its type's, without the path it
/// was written with, which no view could write.
fn controller_name(self_ty: &Type) -> proc_macro2::TokenStream {
    let last = match self_ty {
        Type::Path(ty) => ty.path.segments.last(),
        _ => None,
    };
    if let Some(last) = last {
        let name = &last.ident;
        quote!(::core::stringify!(#name))
    } else {
        quote!(::core::stringify!(#self_ty))
    }
}

/// One parameter of a method, besides `&self`.
pub(crate) struct Parameter<'a> {
    /// The variable its argument is taken into.
    var: syn::Ident,
    ty: &'a Type,
    /// What an error about its argument calls it: its name in Rust.
    name: String,
    /// Whether the parameter is marked `#[byard(secret)]`.
    secret: bool,
}

/// The parameters of `f`, besides `&self`, with no `#[byard(…)]` attributes read.
fn parameters(f: &syn::ImplItemFn) -> Vec<Parameter<'_>> {
    f.sig
        .inputs
        .iter()
        .filter_map(|input| match input {
            syn::FnArg::Typed(param) => Some(param),
            syn::FnArg::Receiver(_) => None,
        })
        .enumerate()
        .map(|(i, input)| Parameter {
            var: quote::format_ident!("__arg{i}"),
            ty: &input.ty,
            name: match &*input.pat {
                syn::Pat::Ident(p) => p.ident.unraw().to_string(),
                // `(x, y): (f32, f32)` has no name to call it by.
                _ => format!("argument {}", i + 1),
            },
            secret: false,
        })
        .collect()
}

/// The parameters of a controller method `f`, besides `&self`, with `#[byard(secret)]` parsed.
fn controller_parameters(f: &syn::ImplItemFn) -> syn::Result<Vec<Parameter<'_>>> {
    let mut params = parameters(f);
    let attrs = f.sig.inputs.iter().filter_map(|input| match input {
        syn::FnArg::Typed(param) => Some(&param.attrs),
        syn::FnArg::Receiver(_) => None,
    });
    for (param, attrs) in params.iter_mut().zip(attrs) {
        param.secret = attributes::param_secret(attrs)?;
    }
    Ok(params)
}

/// Takes each argument of a call to `method` from `__args` into its variable. A
/// call whose arguments do not fit returns `refusal`, which reads `__error`,
/// before the method runs.
pub(crate) fn take_arguments(
    method: &str,
    params: &[Parameter<'_>],
    refusal: &proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    let names = params.iter().map(|p| &p.name);
    let open = quote! { ::byard::bridge::Arguments::new(#method, &[#(#names),*], __args) };
    if params.is_empty() {
        return quote! {
            if let ::core::result::Result::Err(__error) = #open {
                return #refusal;
            }
        };
    }
    let binds = params.iter().map(
        |Parameter {
             var, ty, secret, ..
         }| {
            let take = if *secret {
                quote! { __args.take_secret() }
            } else {
                quote! { __args.take() }
            };
            quote! {
                let #var: #ty = match #take {
                    ::core::result::Result::Ok(__value) => __value,
                    ::core::result::Result::Err(__error) => return #refusal,
                };
            }
        },
    );
    quote! {
        let mut __args = match #open {
            ::core::result::Result::Ok(__args) => __args,
            ::core::result::Result::Err(__error) => return #refusal,
        };
        #(#binds)*
    }
}

/// The call of `f` and the mapping of its result back to a `HostValue`.
fn dispatch(f: &syn::ImplItemFn, name: &str, params: &[Parameter<'_>]) -> proc_macro2::TokenStream {
    let ident = &f.sig.ident;
    let call_args = params.iter().map(|p| &p.var);
    let is_async = f.sig.asyncness.is_some();
    let call_expr = if is_async {
        quote! { __this.#ident(#(#call_args),*).await }
    } else {
        quote! { __this.#ident(#(#call_args),*) }
    };

    // A `-> Result<T, E>` maps ok/err separately; any other return type is
    // treated as an infallible success.
    let returns_result = matches!(&f.sig.output, ReturnType::Type(_, ty) if is_result(ty));
    if returns_result {
        quote! {
            match #call_expr {
                ::core::result::Result::Ok(__v) => ::byard::bridge::reply(#name, __v),
                ::core::result::Result::Err(__e) =>
                    ::core::result::Result::Err(::byard::bridge::failure(#name, __e)),
            }
        }
    } else {
        quote! { ::byard::bridge::reply(#name, #call_expr) }
    }
}

/// The `invoke_stream` arm of a stream method (RFC-0070 §1): converts the
/// arguments, starts the method, then forwards each item through
/// `IntoHostValue` into what [`feed`](::byard::bridge::feed) makes. Doing it so
/// keeps every return shape (a stream, a `Result` of one, an item that is
/// itself a `Result`, an `async fn`) on one path.
fn stream_arm(
    f: &syn::ImplItemFn,
    shape: &StreamShape<'_>,
    name: &str,
    params: &[Parameter<'_>],
) -> proc_macro2::TokenStream {
    let ident = &f.sig.ident;
    let call_args = params.iter().map(|p| &p.var);
    // A stream of one error: the `err` arm reads it, and the stream is over.
    let take = take_arguments(
        name,
        params,
        &quote! {
            ::core::option::Option::Some(::byard::bridge::refused_stream(__error))
        },
    );
    let is_async = f.sig.asyncness.is_some();
    let call = if is_async {
        quote! { __this.#ident(#(#call_args),*).await }
    } else {
        quote! { __this.#ident(#(#call_args),*) }
    };
    let start = if shape.outer_result {
        quote! {
            let __stream = match #call {
                ::core::result::Result::Ok(__s) => __s,
                ::core::result::Result::Err(__e) => {
                    let _ = __tx.send(::core::result::Result::Err(
                        ::byard::bridge::failure(#name, __e)
                    )).await;
                    return;
                }
            };
        }
    } else {
        quote! { let __stream = #call; }
    };
    let item = if is_result(shape.item) {
        quote! {
            match __item {
                ::core::result::Result::Ok(__v) => ::byard::bridge::reply(#name, __v),
                ::core::result::Result::Err(__e) =>
                    ::core::result::Result::Err(::byard::bridge::failure(#name, __e)),
            }
        }
    } else {
        quote! { ::byard::bridge::reply(#name, __item) }
    };
    quote! {
        #name => {
            #take
            let __this = ::core::clone::Clone::clone(self);
            ::core::option::Option::Some(
                ::byard::bridge::feed_boxed(move |__tx| async move {
                    #start
                    let mut __stream = ::std::pin::pin!(__stream);
                    while let ::core::option::Option::Some(__item) =
                        ::byard::bridge::next_item(&mut __stream).await
                    {
                        let __item = #item;
                        // An error is the last thing a stream says.
                        let __over = __item.is_err();
                        if __tx.send(__item).await.is_err() || __over {
                            return;
                        }
                    }
                })
            )
        }
    }
}

/// The `invoke` arm of a stream method, reached only when a view wrote
/// `ok`/`err` where it needed `each`/`done`: says so instead of "unknown".
fn not_a_future_arm(name: &str) -> proc_macro2::TokenStream {
    quote! {
        #name => ::std::boxed::Box::pin(async move {
            ::core::result::Result::Err(::byard::bridge::HostValue::Record(::std::vec![
                (
                    ::std::string::String::from("kind"),
                    ::byard::bridge::HostValue::Str(::std::string::String::from("not_a_future")),
                ),
                (
                    ::std::string::String::from("message"),
                    ::byard::bridge::HostValue::Str(::std::format!(
                        "`{}` is a stream: use `each`/`done` arms",
                        #name
                    )),
                ),
            ]))
        }),
    }
}

/// For each method a view would call by a different name than Rust's, an arm
/// that answers the Rust spelling with the Byld one, rather than leaving the
/// author to wonder why a method visible in the source is "unknown".
fn rust_name_hints(spelled: &[(String, String)]) -> Vec<proc_macro2::TokenStream> {
    spelled
        .iter()
        .filter(|(public, rust)| public != rust && !spelled.iter().any(|(other, _)| other == rust))
        .map(|(public, rust)| {
            let message = format!(
                "error[UnknownMethod]: unknown controller method `{rust}`\n\
                 help: a controller method is called by its camelCase name in Byld: `{public}`"
            );
            quote! {
                #rust => ::std::boxed::Box::pin(async move {
                    ::core::result::Result::Err(::byard::bridge::HostValue::Str(
                        ::std::string::String::from(#message)
                    ))
                }),
            }
        })
        .collect()
}

/// Adds `e` to the errors found so far.
fn refuse(errors: &mut Option<syn::Error>, e: syn::Error) {
    match errors {
        Some(all) => all.combine(e),
        None => *errors = Some(e),
    }
}

/// The name a view calls the command `f` by: its `#[byard(rename = "…")]`, or
/// its Rust name in camelCase.
pub(crate) fn method_name(f: &syn::ImplItemFn) -> syn::Result<String> {
    let attrs = attributes::method_attrs(f)?;
    if let Some((mode, at)) = attrs.mode {
        let message = format!("`{}` is for the methods of a controller", mode.word());
        return Err(syn::Error::new(at, message));
    }
    Ok(attrs
        .rename
        .unwrap_or_else(|| names::of_ident(&f.sig.ident)))
}

/// Whether a return type is syntactically a `Result<…>` (so `invoke` maps its
/// `Ok`/`Err` arms).
fn is_result(ty: &Type) -> bool {
    matches!(ty, Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Result"))
}

/// What a stream-returning method's return type says (RFC-0070 §1).
struct StreamShape<'a> {
    /// `Result<impl Stream<…>, E>`: the stream itself may fail to start.
    outer_result: bool,
    /// The item the stream yields.
    item: &'a Type,
}

/// Reads `impl Stream<Item = T>`, `Result<impl Stream<Item = T>, E>` and their
/// parenthesized forms. `None` for anything else, which is a one-shot method.
fn stream_shape(ty: &Type) -> Option<StreamShape<'_>> {
    match ty {
        Type::ImplTrait(t) => stream_item(&t.bounds).map(|item| StreamShape {
            outer_result: false,
            item,
        }),
        Type::Paren(p) => stream_shape(&p.elem),
        Type::Group(g) => stream_shape(&g.elem),
        Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Result") => {
            let inner = stream_shape(type_arguments(ty).first()?)?;
            Some(StreamShape {
                outer_result: true,
                item: inner.item,
            })
        }
        _ => None,
    }
}

/// The `Item = …` of an `impl … Stream<Item = …>` bound list.
fn stream_item(
    bounds: &syn::punctuated::Punctuated<syn::TypeParamBound, syn::Token![+]>,
) -> Option<&Type> {
    for bound in bounds {
        let syn::TypeParamBound::Trait(t) = bound else {
            continue;
        };
        let Some(segment) = t.path.segments.last() else {
            continue;
        };
        if segment.ident != "Stream" {
            continue;
        }
        let syn::PathArguments::AngleBracketed(args) = &segment.arguments else {
            continue;
        };
        for arg in &args.args {
            if let syn::GenericArgument::AssocType(assoc) = arg
                && assoc.ident == "Item"
            {
                return Some(&assoc.ty);
            }
        }
    }
    None
}

/// The types written between the `<` and `>` of a path: `T` and `E` of a
/// `Result<T, E>`.
fn type_arguments(ty: &Type) -> Vec<&Type> {
    let Type::Path(path) = ty else {
        return Vec::new();
    };
    let Some(syn::PathArguments::AngleBracketed(args)) =
        path.path.segments.last().map(|last| &last.arguments)
    else {
        return Vec::new();
    };
    args.args
        .iter()
        .filter_map(|arg| match arg {
            syn::GenericArgument::Type(ty) => Some(ty),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    fn expansion(item: syn::ItemImpl) -> String {
        expand_impl(item, &attributes::ControllerArgs::default()).to_string()
    }

    #[test]
    fn a_synchronous_method_taking_ref_self_is_dispatched() {
        let item: syn::ItemImpl = parse_quote! {
            impl Calc {
                fn double(&self, n: i64) -> i64 { n * 2 }
            }
        };
        let text = expansion(item);
        assert!(text.contains("\"double\" =>"), "{text}");
        assert!(!text.contains(". await"), "{text}");
        assert!(!text.contains("compile_error"), "{text}");
    }

    #[test]
    fn an_async_method_is_awaited() {
        let item: syn::ItemImpl = parse_quote! {
            impl Calc { async fn slow(&self) -> i64 { 1 } }
        };
        assert!(expansion(item).contains(". await"));
    }

    #[test]
    fn constructors_and_builders_are_left_alone() {
        let item: syn::ItemImpl = parse_quote! {
            impl Calc {
                fn new() -> Self { Calc }
                fn with_base(self, base: i64) -> Self { self }
                fn helper(&self) -> i64 { 1 }
            }
        };
        let text = expansion(item);
        assert!(!text.contains("compile_error"), "{text}");
        assert!(!text.contains("\"new\""), "{text}");
        assert!(!text.contains("\"with_base\""), "{text}");
        assert!(text.contains("\"helper\""), "{text}");
    }

    fn refusal(item: syn::ItemImpl) -> String {
        let text = expansion(item);
        assert!(text.contains("compile_error"), "should refuse: {text}");
        text
    }

    #[test]
    fn a_mutable_receiver_is_refused_and_says_why() {
        let text = refusal(parse_quote! { impl C { fn bump(&mut self) {} } });
        assert!(text.contains("takes `&mut self`"), "{text}");
        assert!(text.contains("Arc<Mutex"), "{text}");
        let text = refusal(parse_quote! { impl C { async fn bump(&mut self) {} } });
        assert!(text.contains("takes `&mut self`"), "{text}");
    }

    #[test]
    fn an_async_function_that_is_not_a_method_is_refused() {
        let text = refusal(parse_quote! { impl C { async fn make() -> i64 { 1 } } });
        assert!(text.contains("does not take `&self`"), "{text}");
        let text = refusal(parse_quote! { impl C { async fn eat(self) {} } });
        assert!(text.contains("does not take `&self`"), "{text}");
    }

    #[test]
    fn a_generic_method_is_refused() {
        let text = refusal(parse_quote! { impl C { fn id<T>(&self, t: T) -> T { t } } });
        assert!(text.contains("cannot be generic"), "{text}");
    }

    #[test]
    fn a_stream_cannot_be_marked_read() {
        let text = refusal(parse_quote! {
            impl C {
                #[byard(read)]
                fn watch(&self) -> impl byard::Stream<Item = i64> { ticks() }
            }
        });
        assert!(text.contains("`watch` is a stream"), "{text}");
    }

    #[test]
    fn a_stream_cannot_be_marked_complete() {
        let text = refusal(parse_quote! {
            impl C {
                #[byard(complete)]
                fn watch(&self) -> impl byard::Stream<Item = i64> { ticks() }
            }
        });
        assert!(text.contains("`watch` is a stream"), "{text}");
        assert!(text.contains("nothing could stop it"), "{text}");
        // `Result<impl Stream<…>, E>` is one too.
        let text = refusal(parse_quote! {
            impl C {
                #[byard(complete)]
                fn watch(&self) -> Result<impl byard::Stream<Item = i64>, String> { ticks() }
            }
        });
        assert!(text.contains("`watch` is a stream"), "{text}");
        // A one-shot method can.
        let text = expansion(parse_quote! {
            impl C {
                #[byard(complete)]
                fn save(&self) {}
            }
        });
        assert!(!text.contains("compile_error"), "{text}");
    }

    #[test]
    fn every_problem_is_reported_and_the_impl_is_kept() {
        let text = refusal(parse_quote! {
            impl C {
                fn a(&mut self) {}
                async fn b() {}
            }
        });
        assert!(text.matches("compile_error").count() >= 2, "{text}");
        // The person's code is still there for the compiler's other messages.
        assert!(text.contains("fn a (& mut self)"), "{text}");
    }
}
