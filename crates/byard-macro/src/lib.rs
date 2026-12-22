//! Procedural macros for byard: `#[byard_controller]`, the boundary marker
//! (RFC-0028 §2, correcting erratum CB1), `#[native_view]`, which declares
//! a package-authored widget (RFC-0039), and `#[commands]`, which exposes the
//! command methods of a native view to byld (RFC-0070 §4).
//!
//! `#[byard_controller]` has two forms, distinguished by what it annotates:
//!
//! - **On a `struct`** it emits the struct **unchanged** plus an inherent `impl`
//!   exposing field metadata (`BYARD_FIELDS` / `byard_field_type`) the LSP and
//!   interpreter use for type-directed member access. It does **not** by itself
//!   make the struct callable, that is the impl-block form below.
//! - **On an `impl` block** it emits the block unchanged plus
//!   `impl ::byard::bridge::Controller`: a `type_name` and an `invoke` that
//!   dispatches each method taking `&self`, `async` or not, by name,
//!   converting arguments from `HostValue`, running the method on the pool, and
//!   mapping `Ok`/`Err` back to `HostValue`.
//!
//! `#[derive(FromHostValue, IntoHostValue)]` (or `#[derive(HostValue)]`, both)
//! lets a struct with named fields cross the boundary as a record.
//!
//! The generated code references only `::byard::bridge::*` from the *app* crate's
//! dependency graph, so `byard-macro` keeps **no** dependency on
//! `byard-core`/`byard-compiler`. A controller struct must be `Clone`
//! (the shim clones `self` into the `'static` reply future).

use proc_macro::TokenStream;
use quote::quote;
use syn::ext::IdentExt as _;
use syn::{DeriveInput, Fields, Item, ReturnType, Type, parse_macro_input};

mod command_view;
mod host_value;
mod inspect;
mod names;
mod native_view;
#[cfg(test)]
mod snapshots;

/// Derives `::byard::bridge::FromHostValue` for a struct with named fields: a
/// `HostValue::Record` becomes the struct, each field read by name through its
/// own type's `from_host`. A field the record lacks, or a value that is not a
/// record, gives the field what its type makes of nothing (`0`, `""`, `None`),
/// as the conversions written by hand do. `#[host(rename = "…")]` on a field
/// names it differently in the record. Enums and tuple structs are a compile
/// error.
#[proc_macro_derive(FromHostValue, attributes(host))]
pub fn derive_from_host_value(input: TokenStream) -> TokenStream {
    derive(input, host_value::from_host_value)
}

/// Derives `::byard::bridge::IntoHostValue` for a struct with named fields: it
/// becomes a `HostValue::Record` with a key per field, in declaration order.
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
/// §2). See the crate docs for the two forms. On a struct it emits
/// `BYARD_FIELDS` + `byard_field_type`; on an `impl` block it emits
/// `impl Controller` dispatching the block's methods that take `&self`.
#[proc_macro_attribute]
pub fn byard_controller(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let parsed = parse_macro_input!(item as Item);
    match parsed {
        Item::Struct(s) => expand_struct(&s).into(),
        Item::Impl(i) => expand_impl(&i).into(),
        other => syn::Error::new_spanned(
            other,
            "#[byard_controller] applies to a struct or an `impl` block",
        )
        .to_compile_error()
        .into(),
    }
}

/// Emits a controller struct unchanged plus its field-metadata inherent `impl`.
fn expand_struct(input: &syn::ItemStruct) -> proc_macro2::TokenStream {
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    // Collect (field name, byld type) for each named field. Tuple/unit structs
    // simply produce empty metadata (still valid).
    let mut entries = Vec::new();
    if let Fields::Named(named) = &input.fields {
        for field in &named.named {
            if let Some(ident) = &field.ident {
                let fname = ident.to_string();
                let bty = byld_type_name(&field.ty);
                entries.push((fname, bty));
            }
        }
    }

    let field_names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    let field_types: Vec<&str> = entries.iter().map(|(_, t)| t.as_str()).collect();
    let inspect_fields = inspect::controller_struct(input);

    let expanded = quote! {
        #input

        impl #impl_generics #name #ty_generics #where_clause {
            /// `(field name, byld type)` metadata for every named field, in
            /// declaration order. Consumed by the byard interpreter for
            /// type-directed `member` access (generated by `#[byard_controller]`).
            pub const BYARD_FIELDS: &'static [(&'static str, &'static str)] = &[
                #( ( #field_names, #field_types ) ),*
            ];

            /// The byld type name of one field, or `None` if no such field
            /// exists (generated by `#[byard_controller]`).
            #[must_use]
            pub fn byard_field_type(name: &str) -> ::core::option::Option<&'static str> {
                Self::BYARD_FIELDS
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, t)| *t)
            }
        }

        #inspect_fields
    };

    expanded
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
fn expand_impl(input: &syn::ItemImpl) -> proc_macro2::TokenStream {
    let self_ty = &input.self_ty;

    // One match arm per method; what cannot be one is an error, reported
    // beside the untouched impl so nothing else of the person's code is lost.
    let mut arms = Vec::new();
    // The stream half: one `invoke_stream` arm per stream method, and the
    // names the descriptor reports to the interpreter and the checker.
    let mut stream_arms = Vec::new();
    let mut stream_names: Vec<String> = Vec::new();
    let mut latest_names: Vec<String> = Vec::new();
    let mut read_names = Vec::new();
    let mut complete_names: Vec<String> = Vec::new();
    let mut errors: Option<syn::Error> = None;
    // (name in Byld, name in Rust) of each method taken so far, to refuse two
    // that would be one name, and to answer the Rust spelling with the Byld one.
    let mut taken: Vec<(String, String)> = Vec::new();
    let mut spelled: Vec<(String, String)> = Vec::new();
    for item in &input.items {
        let syn::ImplItem::Fn(f) = item else { continue };
        match classify(f) {
            Ok(Method::Call) => {}
            Ok(Method::Other) => continue,
            Err(e) => {
                refuse(&mut errors, e);
                continue;
            }
        }
        let ident = &f.sig.ident;
        let attrs = match method_attrs(f) {
            Ok(attrs) => attrs,
            Err(e) => {
                refuse(&mut errors, e);
                continue;
            }
        };
        let name_str = attrs
            .rename
            .clone()
            .unwrap_or_else(|| names::of_ident(ident));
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
        taken.push((name_str.clone(), rust_name.clone()));
        spelled.push((name_str.clone(), rust_name));

        let params = parameters(f);
        let shape = match &f.sig.output {
            ReturnType::Type(_, ty) => stream_shape(ty),
            ReturnType::Default => None,
        };
        if let Some(shape) = shape {
            stream_names.push(name_str.clone());
            if attrs.latest {
                latest_names.push(name_str.clone());
            }
            if attrs.read {
                refuse(
                    &mut errors,
                    syn::Error::new_spanned(
                        ident,
                        "`read` applies to a method that answers once. Streams already stop on exit",
                    ),
                );
            }
            if attrs.complete {
                let method = ident.unraw();
                refuse(
                    &mut errors,
                    syn::Error::new_spanned(
                        ident,
                        format!(
                            "`{method}` is a stream, and `complete` is for a method that answers \
                             once: a stream stops when its view goes, and with `complete` nothing \
                             could stop it\n\
                             help: put the work that has to finish in a method of its own, marked \
                             `complete`, and leave it off the stream"
                        ),
                    ),
                );
            }
            stream_arms.push(stream_arm(f, &shape, &name_str, &params));
            // A stream method called with `ok`/`err` still has to say
            // something useful rather than "unknown method".
            arms.push(not_a_future_arm(&name_str));
        } else {
            if attrs.latest {
                refuse(
                    &mut errors,
                    syn::Error::new_spanned(
                        ident,
                        "`latest` applies to a stream method: a one-shot call has one answer",
                    ),
                );
            }
            let dispatch = dispatch(f, &params);
            let take = take_arguments(
                &name_str,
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
            if attrs.complete {
                complete_names.push(name_str);
            } else if attrs.read {
                read_names.push(name_str);
            }
        }
    }

    // A view that calls the Rust spelling is told the Byld one, rather than
    // left to wonder why a method it can see in the source is "unknown".
    let hints = rust_name_hints(&spelled);

    // `#[byard(rename = "…")]` is ours; the impl that comes out is ordinary Rust.
    let mut input = input.clone();
    for item in &mut input.items {
        if let syn::ImplItem::Fn(f) = item {
            f.attrs.retain(|a| !a.path().is_ident("byard"));
        }
    }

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
    quote! {
        #errors
        // A controller method is `async` because the boundary is async, not
        // because its body awaits: a method that computes its answer outright
        // is perfectly ordinary and the shim still has to hand back a future.
        // Allowed on the re-emitted impl so every caller of this macro gets
        // it, rather than each one rediscovering it in its own file.
        #[allow(clippy::unused_async_trait_impl)]
        #input

        impl ::byard::bridge::Controller for #self_ty {
            fn type_name(&self) -> &'static str {
                ::core::stringify!(#self_ty)
            }

            #stream_methods
            #latest_methods
            #abandoned_on_exit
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
            #inspect_fields
        }
    }
}

/// One parameter of a method, besides `&self`.
pub(crate) struct Parameter<'a> {
    /// The variable its argument is taken into.
    var: syn::Ident,
    ty: &'a Type,
    /// What an error about its argument calls it: its name in Rust.
    name: String,
}

/// The parameters of `f`, besides `&self`.
fn parameters(f: &syn::ImplItemFn) -> Vec<Parameter<'_>> {
    f.sig
        .inputs
        .iter()
        .filter_map(|input| match input {
            syn::FnArg::Typed(param) => Some(param),
            syn::FnArg::Receiver(_) => None,
        })
        .enumerate()
        .map(|(i, param)| Parameter {
            var: quote::format_ident!("__arg{i}"),
            ty: &param.ty,
            name: match &*param.pat {
                syn::Pat::Ident(p) => p.ident.unraw().to_string(),
                // `(x, y): (f32, f32)` has no name to call it by.
                _ => format!("argument {}", i + 1),
            },
        })
        .collect()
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
    let binds = params.iter().map(|Parameter { var, ty, .. }| {
        quote! {
            let #var: #ty = match __args.take() {
                ::core::result::Result::Ok(__value) => __value,
                ::core::result::Result::Err(__error) => return #refusal,
            };
        }
    });
    quote! {
        let mut __args = match #open {
            ::core::result::Result::Ok(__args) => __args,
            ::core::result::Result::Err(__error) => return #refusal,
        };
        #(#binds)*
    }
}

/// The call of `f` and the mapping of its result back to a `HostValue`.
fn dispatch(f: &syn::ImplItemFn, params: &[Parameter<'_>]) -> proc_macro2::TokenStream {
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
                ::core::result::Result::Ok(__v) =>
                    ::core::result::Result::Ok(::byard::bridge::IntoHostValue::into_host(__v)),
                ::core::result::Result::Err(__e) =>
                    ::core::result::Result::Err(::byard::bridge::IntoHostValue::into_host(__e)),
            }
        }
    } else {
        quote! {
            ::core::result::Result::Ok(
                ::byard::bridge::IntoHostValue::into_host(#call_expr)
            )
        }
    }
}

/// The `invoke_stream` arm of a stream method (RFC-0070 §1): converts the
/// arguments, starts the method, then forwards each item through
/// `IntoHostValue` into a [`feed`](::byard::bridge::feed). Doing it with `feed`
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
            ::core::option::Option::Some(::std::boxed::Box::pin(
                ::byard::bridge::feed(move |__tx| async move {
                    let _ = __tx.send(::core::result::Result::Err(__error)).await;
                })
            ))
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
                        ::byard::bridge::IntoHostValue::into_host(__e)
                    )).await;
                    return;
                }
            };
        }
    } else {
        quote! { let __stream = #call; }
    };
    let send_item = if is_result(shape.item) {
        quote! {
            match __item {
                ::core::result::Result::Ok(__v) => {
                    if __tx.send(::core::result::Result::Ok(
                        ::byard::bridge::IntoHostValue::into_host(__v)
                    )).await.is_err() {
                        return;
                    }
                }
                ::core::result::Result::Err(__e) => {
                    let _ = __tx.send(::core::result::Result::Err(
                        ::byard::bridge::IntoHostValue::into_host(__e)
                    )).await;
                    return;
                }
            }
        }
    } else {
        quote! {
            if __tx.send(::core::result::Result::Ok(
                ::byard::bridge::IntoHostValue::into_host(__item)
            )).await.is_err() {
                return;
            }
        }
    };
    quote! {
        #name => {
            #take
            let __this = ::core::clone::Clone::clone(self);
            ::core::option::Option::Some(::std::boxed::Box::pin(
                ::byard::bridge::feed(move |__tx| async move {
                    #start
                    let mut __stream = ::std::pin::pin!(__stream);
                    while let ::core::option::Option::Some(__item) =
                        ::byard::bridge::next_item(&mut __stream).await
                    {
                        #send_item
                    }
                })
            ))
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

/// The name a view calls `f` by: its `#[byard(rename = "…")]`, or its Rust name
/// in camelCase.
pub(crate) fn method_name(f: &syn::ImplItemFn) -> syn::Result<String> {
    Ok(method_attrs(f)?
        .rename
        .unwrap_or_else(|| names::of_ident(&f.sig.ident)))
}

/// What a method's `#[byard(…)]` attributes say.
#[derive(Default)]
struct MethodAttrs {
    /// The name a view calls it by, when renamed.
    rename: Option<String>,
    /// Keep only the newest item of a stream per tick.
    latest: bool,
    /// Do not cancel it when its scope unmounts. Only for a one-shot method.
    complete: bool,
    read: bool,
}

/// The name a view calls `f` by: its `#[byard(rename = "…")]`, or its Rust name
/// in camelCase, and the other things its `#[byard(…)]` says.
fn method_attrs(f: &syn::ImplItemFn) -> syn::Result<MethodAttrs> {
    let mut attrs = MethodAttrs::default();
    for attr in f.attrs.iter().filter(|a| a.path().is_ident("byard")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("rename") {
                if attrs.rename.is_some() {
                    return Err(meta.error("`rename` is given twice"));
                }
                let name: syn::LitStr = meta.value()?.parse()?;
                if name.value().is_empty() {
                    return Err(syn::Error::new(name.span(), "a method needs a name"));
                }
                attrs.rename = Some(name.value());
                return Ok(());
            }
            if attrs.read || attrs.latest || attrs.complete {
                return Err(meta.error("choose just one of `read`, `complete` and `latest`"));
            }
            if meta.path.is_ident("read") {
                attrs.read = true;
                return Ok(());
            }
            if meta.path.is_ident("latest") {
                attrs.latest = true;
                return Ok(());
            }
            if meta.path.is_ident("complete") {
                attrs.complete = true;
                return Ok(());
            }
            Err(meta.error(
                "unknown `byard` option; the options are `rename = \"…\"`, `latest`, `read` and `complete`",
            ))
        })?;
    }
    Ok(attrs)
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
            let first = result_ok_type(ty)?;
            let inner = stream_shape(first)?;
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

/// The `T` of a `Result<T, E>` written as a path.
fn result_ok_type(ty: &Type) -> Option<&Type> {
    let Type::Path(p) = ty else {
        return None;
    };
    let segment = p.path.segments.last()?;
    if segment.ident != "Result" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    args.args.iter().find_map(|arg| match arg {
        syn::GenericArgument::Type(ty) => Some(ty),
        _ => None,
    })
}

/// Maps a Rust field type to the byld type name the interpreter understands.
fn byld_type_name(ty: &Type) -> String {
    let ident = match ty {
        Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        Type::Reference(r) => return byld_type_name(&r.elem),
        _ => None,
    };
    match ident.as_deref() {
        Some(
            "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128"
            | "usize",
        ) => "Int".to_string(),
        Some("f32" | "f64") => "Float".to_string(),
        Some("bool") => "Bool".to_string(),
        Some("String" | "str") => "Str".to_string(),
        Some(other) => other.to_string(),
        None => "Unknown".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    fn expansion(item: &syn::ItemImpl) -> String {
        expand_impl(item).to_string()
    }

    #[test]
    fn a_synchronous_method_taking_ref_self_is_dispatched() {
        let item: syn::ItemImpl = parse_quote! {
            impl Calc {
                fn double(&self, n: i64) -> i64 { n * 2 }
            }
        };
        let text = expansion(&item);
        assert!(text.contains("\"double\" =>"), "{text}");
        assert!(!text.contains(". await"), "{text}");
        assert!(!text.contains("compile_error"), "{text}");
    }

    #[test]
    fn an_async_method_is_awaited() {
        let item: syn::ItemImpl = parse_quote! {
            impl Calc { async fn slow(&self) -> i64 { 1 } }
        };
        assert!(expansion(&item).contains(". await"));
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
        let text = expansion(&item);
        assert!(!text.contains("compile_error"), "{text}");
        assert!(!text.contains("\"new\""), "{text}");
        assert!(!text.contains("\"with_base\""), "{text}");
        assert!(text.contains("\"helper\""), "{text}");
    }

    fn refusal(item: &syn::ItemImpl) -> String {
        let text = expansion(item);
        assert!(text.contains("compile_error"), "should refuse: {text}");
        text
    }

    #[test]
    fn a_mutable_receiver_is_refused_and_says_why() {
        let text = refusal(&parse_quote! { impl C { fn bump(&mut self) {} } });
        assert!(text.contains("takes `&mut self`"), "{text}");
        assert!(text.contains("Arc<Mutex"), "{text}");
        let text = refusal(&parse_quote! { impl C { async fn bump(&mut self) {} } });
        assert!(text.contains("takes `&mut self`"), "{text}");
    }

    #[test]
    fn an_async_function_that_is_not_a_method_is_refused() {
        let text = refusal(&parse_quote! { impl C { async fn make() -> i64 { 1 } } });
        assert!(text.contains("does not take `&self`"), "{text}");
        let text = refusal(&parse_quote! { impl C { async fn eat(self) {} } });
        assert!(text.contains("does not take `&self`"), "{text}");
    }

    #[test]
    fn a_generic_method_is_refused() {
        let text = refusal(&parse_quote! { impl C { fn id<T>(&self, t: T) -> T { t } } });
        assert!(text.contains("cannot be generic"), "{text}");
    }

    #[test]
    fn read_excludes_other_modes_and_streams() {
        let text = refusal(&parse_quote! {
            impl C {
                #[byard(complete)]
                #[byard(read)]
                fn save(&self) {}
            }
        });
        assert!(text.contains("choose just one"), "{text}");
        let text = refusal(&parse_quote! {
            impl C {
                #[byard(read)]
                fn watch(&self) -> impl byard::Stream<Item = i64> { ticks() }
            }
        });
        assert!(text.contains("`read` applies"), "{text}");
    }

    #[test]
    fn a_stream_cannot_be_marked_complete() {
        let text = refusal(&parse_quote! {
            impl C {
                #[byard(complete)]
                fn watch(&self) -> impl byard::Stream<Item = i64> { ticks() }
            }
        });
        assert!(text.contains("`watch` is a stream"), "{text}");
        assert!(text.contains("nothing could stop it"), "{text}");
        // `Result<impl Stream<…>, E>` is one too.
        let text = refusal(&parse_quote! {
            impl C {
                #[byard(complete)]
                fn watch(&self) -> Result<impl byard::Stream<Item = i64>, String> { ticks() }
            }
        });
        assert!(text.contains("`watch` is a stream"), "{text}");
        // A one-shot method can.
        let text = expansion(&parse_quote! {
            impl C {
                #[byard(complete)]
                fn save(&self) {}
            }
        });
        assert!(!text.contains("compile_error"), "{text}");
    }

    #[test]
    fn every_problem_is_reported_and_the_impl_is_kept() {
        let text = refusal(&parse_quote! {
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
