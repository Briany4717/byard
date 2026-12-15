//! `#[byard::commands]`, the imperative half of a native or platform view's
//! interface (RFC-0070 §4).
//!
//! Applied to the view's `impl NativeView` or `impl PlatformView` block, it
//! takes every method marked `#[command]` out of that block, writes it as an
//! ordinary inherent method, and fills in the two trait members the engine
//! calls: the catalog of commands (their byld names, argument types and return
//! type) and the dispatch from a name and [`HostValue`] arguments.
//!
//! Why the `NativeView` / `PlatformView` block and not a bare `impl WebView`:
//! the engine holds a `Box<dyn NativeView>` or `Box<dyn PlatformView>`, so the
//! command dispatch has to be a member of that trait to be reachable through
//! the box. A second trait implemented by the view would need the registry to
//! know about it, and Rust has no way to ask "does this type also implement
//! that" without specialization.
//!
//! [`HostValue`]: byard_core::bridge::HostValue

use proc_macro2::TokenStream;
use quote::quote;
use syn::{FnArg, ImplItem, ItemImpl, ReturnType, Type};

/// Which view trait `#[byard::commands]` annotates.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    /// `impl NativeView for T`
    Native,
    /// `impl PlatformView for T`
    Platform,
}

/// One `#[command]` method, as the catalog and the dispatch need it.
struct Command {
    /// The Rust method, now an ordinary inherent method of the view.
    method: syn::ImplItemFn,
    /// The name byld calls it by.
    public: String,
    /// Each argument's Rust type and the catalog type it maps to.
    args: Vec<(Type, &'static str)>,
    /// The catalog type of what it returns, `None` for nothing.
    returns: Option<&'static str>,
    /// Whether the Rust method takes a trailing `&mut Host<'_>` (platform
    /// views only).
    takes_host: bool,
}

pub fn expand(item: TokenStream) -> TokenStream {
    let input: ItemImpl = match syn::parse2(item) {
        Ok(input) => input,
        Err(e) => return e.to_compile_error(),
    };
    let target = match check_target(&input) {
        Ok(target) => target,
        Err(e) => return e.to_compile_error(),
    };
    let (commands, mut errors) = collect(&input, target);

    // The trait impl keeps every ordinary member and loses the commands, which
    // are not trait methods. The catalog and the dispatch take their place, and
    // the command bodies come back below as an inherent impl.
    let mut cleaned = input.clone();
    cleaned.items.retain(|item| {
        !matches!(item, ImplItem::Fn(f)
            if f.attrs.iter().any(|a| a.path().is_ident("command")))
    });

    if target == Target::Platform
        && cleaned
            .items
            .iter()
            .any(|item| matches!(item, ImplItem::Fn(f) if f.sig.ident == "command"))
    {
        refuse(
            &mut errors,
            syn::Error::new_spanned(
                &input.self_ty,
                "`#[byard::commands]` generates `PlatformView::command`; mark each command method \
                 with `#[command]` instead of writing `fn command` by hand",
            ),
        );
    }

    let methods: Vec<&syn::ImplItemFn> = commands.iter().map(|c| &c.method).collect();
    cleaned.items.push(ImplItem::Fn(build_catalog(&commands)));
    cleaned
        .items
        .push(ImplItem::Fn(build_dispatch(&commands, target)));

    let self_ty = &input.self_ty;
    let (impl_generics, _, where_clause) = input.generics.split_for_impl();
    let errors = errors.map(syn::Error::into_compile_error);
    quote! {
        #errors
        #cleaned

        impl #impl_generics #self_ty #where_clause {
            #(#methods)*
        }
    }
}

/// Builds the `commands()` catalog method for either `NativeView` or
/// `PlatformView`.
fn build_catalog(commands: &[Command]) -> syn::ImplItemFn {
    let names: Vec<&str> = commands.iter().map(|c| c.public.as_str()).collect();
    let arg_types: Vec<Vec<syn::Ident>> = commands
        .iter()
        .map(|c| {
            c.args
                .iter()
                .map(|(_, ty)| syn::Ident::new(ty, proc_macro2::Span::call_site()))
                .collect()
        })
        .collect();
    let returns: Vec<TokenStream> = commands
        .iter()
        .map(|c| {
            if let Some(ty) = c.returns {
                let ty = syn::Ident::new(ty, proc_macro2::Span::call_site());
                quote! { ::core::option::Option::Some(::byard::render::NativePropType::#ty) }
            } else {
                quote! { ::core::option::Option::None }
            }
        })
        .collect();

    syn::parse_quote! {
        fn commands() -> &'static [::byard::render::NativeCommand]
        where
            Self: ::core::marker::Sized,
        {
            &[
                #(
                    ::byard::render::NativeCommand {
                        name: #names,
                        args: &[ #( ::byard::render::NativePropType::#arg_types ),* ],
                        returns: #returns,
                    }
                ),*
            ]
        }
    }
}

/// Builds `invoke_command` (for `NativeView`) or `command` (for
/// `PlatformView`).
fn build_dispatch(commands: &[Command], target: Target) -> syn::ImplItemFn {
    match target {
        Target::Native => {
            let dispatches: Vec<TokenStream> = commands.iter().map(dispatch).collect();
            syn::parse_quote! {
                fn invoke_command(
                    &mut self,
                    __name: &str,
                    __args: ::std::vec::Vec<::byard::bridge::HostValue>,
                ) -> ::core::result::Result<
                    ::byard::bridge::HostValue,
                    ::byard::bridge::HostValue,
                > {
                    let mut __args = __args.into_iter();
                    match __name {
                        #(#dispatches)*
                        _ => ::core::result::Result::Err(::byard::bridge::HostValue::Record(
                            ::std::vec![
                                (
                                    ::std::string::String::from("kind"),
                                    ::byard::bridge::HostValue::Str(
                                        ::std::string::String::from("unknown_command")
                                    ),
                                ),
                                (
                                    ::std::string::String::from("message"),
                                    ::byard::bridge::HostValue::Str(::std::format!(
                                        "`{__name}` is not a command of this view"
                                    )),
                                ),
                            ]
                        )),
                    }
                }
            }
        }
        Target::Platform => {
            let dispatches: Vec<TokenStream> = commands.iter().map(dispatch_platform).collect();
            syn::parse_quote! {
                fn command(
                    &mut self,
                    __name: &str,
                    __args: &::byard::bridge::HostValue,
                    __host: &mut ::byard::render::Host<'_>,
                ) {
                    let _ = (__args, &*__host);
                    match __name {
                        #(#dispatches)*
                        _ => {}
                    }
                }
            }
        }
    }
}

/// Whether `input` is the block this macro belongs on.
fn check_target(input: &ItemImpl) -> syn::Result<Target> {
    let Some((_, trait_path, _)) = &input.trait_ else {
        return Err(syn::Error::new_spanned(
            &input.self_ty,
            "`#[byard::commands]` goes on the `impl NativeView for …` or `impl PlatformView for …` \
             block of a view: the engine reaches a view's commands through its trait handle",
        ));
    };
    match trait_path
        .segments
        .last()
        .map(|s| s.ident.to_string())
        .as_deref()
    {
        Some("NativeView") => Ok(Target::Native),
        Some("PlatformView") => Ok(Target::Platform),
        _ => Err(syn::Error::new_spanned(
            trait_path,
            "`#[byard::commands]` exposes commands of a `NativeView` or `PlatformView`",
        )),
    }
}

/// Every `#[command]` method of the block, and the first errors beside them.
fn collect(input: &ItemImpl, target: Target) -> (Vec<Command>, Option<syn::Error>) {
    let mut commands: Vec<Command> = Vec::new();
    let mut errors: Option<syn::Error> = None;
    for item in &input.items {
        let ImplItem::Fn(f) = item else { continue };
        if !f.attrs.iter().any(|a| a.path().is_ident("command")) {
            continue;
        }
        match read_command(f, target) {
            Ok(command) => {
                if let Some(other) = commands
                    .iter()
                    .find(|c: &&Command| c.public == command.public)
                {
                    refuse(
                        &mut errors,
                        syn::Error::new_spanned(
                            &f.sig.ident,
                            format!(
                                "`{}` and `{}` are both `{}` in byld\n\
                                 help: name one of them with `#[byard(rename = \"…\")]`",
                                f.sig.ident, other.method.sig.ident, command.public
                            ),
                        ),
                    );
                    continue;
                }
                commands.push(command);
            }
            Err(e) => refuse(&mut errors, e),
        }
    }
    (commands, errors)
}

/// Reads one `#[command]` method, or says why it cannot be one.
fn read_command(f: &syn::ImplItemFn, target: Target) -> syn::Result<Command> {
    let name = &f.sig.ident;
    if f.sig.asyncness.is_some() {
        let where_runs = match target {
            Target::Native => {
                "runs on the logic thread between frames: do the waiting through the view's own \
                 async path (a controller call, or a thread that wakes the view), and return the \
                 answer"
            }
            Target::Platform => {
                "runs on the main thread when the relay delivers it: start async work on a worker \
                 and report through `emitter` instead"
            }
        };
        return Err(syn::Error::new_spanned(
            &f.sig,
            format!("the command `{name}` is `async`, and a command {where_runs}"),
        ));
    }
    if !f.sig.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            &f.sig.generics,
            format!("the command `{name}` cannot be generic: byld calls it with values"),
        ));
    }
    match f.sig.receiver() {
        Some(r) if r.reference.is_some() && r.mutability.is_some() => {}
        Some(r) => {
            let msg = match target {
                Target::Native => format!(
                    "the command `{name}` takes `&mut self`: it runs on the logic thread \
                     while the view is idle, so it may change the view"
                ),
                Target::Platform => format!(
                    "the command `{name}` takes `&mut self`: it runs on the main thread \
                     where the view is owned, so it may change the view"
                ),
            };
            return Err(syn::Error::new_spanned(r, msg));
        }
        None => {
            return Err(syn::Error::new_spanned(
                name,
                format!("the command `{name}` takes `&mut self`: a command is a method"),
            ));
        }
    }

    let (args, takes_host) = read_command_args(f, target)?;
    let returns = read_command_return(f, target)?;

    // The marker attributes are ours; the methods that come out the other side
    // are ordinary Rust.
    let mut method = f.clone();
    method
        .attrs
        .retain(|a| !(a.path().is_ident("command") || a.path().is_ident("byard")));

    Ok(Command {
        public: crate::method_name(f)?,
        method,
        args,
        returns,
        takes_host,
    })
}

/// Validates and extracts typed command parameters, plus whether a platform
/// view command asked for a trailing `&mut Host<'_>`.
fn read_command_args(
    f: &syn::ImplItemFn,
    target: Target,
) -> syn::Result<(Vec<(Type, &'static str)>, bool)> {
    let params: Vec<&syn::PatType> = f
        .sig
        .inputs
        .iter()
        .filter_map(|input| match input {
            FnArg::Typed(pat) => Some(pat),
            FnArg::Receiver(_) => None,
        })
        .collect();
    let mut args = Vec::new();
    let mut takes_host = false;
    for (idx, pat) in params.iter().enumerate() {
        if target == Target::Platform && is_mut_host_ref(&pat.ty) {
            if idx + 1 != params.len() {
                return Err(syn::Error::new_spanned(
                    &pat.ty,
                    "`&mut Host<'_>` must be the last parameter of a platform view command",
                ));
            }
            takes_host = true;
            continue;
        }
        let Some(ty) = crate::native_view::prop_type(&pat.ty) else {
            return Err(syn::Error::new_spanned(
                &pat.ty,
                "a command argument must be a type byld can write: an integer, a float, \
                 a bool, a String, a colour (u32), a (f32, f32), or a Vec of numbers",
            ));
        };
        args.push(((*pat.ty).clone(), ty));
    }
    Ok((args, takes_host))
}

/// Checks the return type of a `#[command]` method for `target`.
fn read_command_return(f: &syn::ImplItemFn, target: Target) -> syn::Result<Option<&'static str>> {
    match target {
        Target::Native => match &f.sig.output {
            ReturnType::Default => Ok(None),
            ReturnType::Type(_, ty) => match result_value(ty) {
                Some(inner) => command_return(inner),
                None => command_return(ty),
            },
        },
        Target::Platform => match &f.sig.output {
            ReturnType::Default => Ok(None),
            ReturnType::Type(_, ty) if matches!(&**ty, Type::Tuple(t) if t.elems.is_empty()) => {
                Ok(None)
            }
            ReturnType::Type(_, ty) => Err(syn::Error::new_spanned(
                ty,
                "a platform view command runs on the main thread and answers nothing; return \
                 `()` and raise an event from the view when it needs to report back",
            )),
        },
    }
}

/// Whether `ty` is `&mut Host<…>` (or `&mut …::Host<…>`), the optional trailing
/// parameter a platform view command can ask for.
fn is_mut_host_ref(ty: &Type) -> bool {
    let Type::Reference(r) = ty else {
        return false;
    };
    if r.mutability.is_none() {
        return false;
    }
    let Type::Path(p) = &*r.elem else {
        return false;
    };
    p.path.segments.last().is_some_and(|s| s.ident == "Host")
}

/// The catalog type a command's return value has: nothing for `()`, one of the
/// prop types otherwise.
fn command_return(ty: &Type) -> syn::Result<Option<&'static str>> {
    if matches!(ty, Type::Tuple(t) if t.elems.is_empty()) {
        return Ok(None);
    }
    match crate::native_view::prop_type(ty) {
        Some(ty) => Ok(Some(ty)),
        None => Err(syn::Error::new_spanned(
            ty,
            "a command returns a type byld can read: an integer, a float, a bool, a String, \
             a colour (u32), a (f32, f32), a Vec of numbers, or `()`",
        )),
    }
}

/// `T` of a `Result<T, E>` return type, if `ty` is one.
fn result_value(ty: &Type) -> Option<&Type> {
    let Type::Path(path) = ty else { return None };
    let last = path.path.segments.last()?;
    if last.ident != "Result" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    match args.args.first()? {
        syn::GenericArgument::Type(inner) => Some(inner),
        _ => None,
    }
}

/// `E` of a `Result<T, E>` return type, if `ty` is one.
fn result_error(ty: &Type) -> Option<&Type> {
    let Type::Path(path) = ty else { return None };
    let last = path.path.segments.last()?;
    if last.ident != "Result" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    match args.args.iter().nth(1)? {
        syn::GenericArgument::Type(inner) => Some(inner),
        _ => None,
    }
}

/// The match arm binding the arguments and calling the method.
fn dispatch(command: &Command) -> TokenStream {
    let ident = &command.method.sig.ident;
    let binds: Vec<TokenStream> = command
        .args
        .iter()
        .enumerate()
        .map(|(i, (ty, _))| {
            let var = quote::format_ident!("__arg{i}");
            quote! {
                let #var: #ty = ::byard::bridge::FromHostValue::from_host(
                    __args.next().unwrap_or(::byard::bridge::HostValue::Unit)
                );
            }
        })
        .collect();
    let call_args: Vec<syn::Ident> = (0..command.args.len())
        .map(|i| quote::format_ident!("__arg{i}"))
        .collect();
    let public = &command.public;
    let call = quote! { self.#ident(#(#call_args),*) };
    let fallible = match &command.method.sig.output {
        ReturnType::Type(_, ty) => result_error(ty),
        ReturnType::Default => None,
    };
    let body = if let Some(error) = fallible {
        let err = if is_text(error) {
            quote! {
                {
                    let __message: ::std::string::String =
                        ::std::convert::Into::into(__e);
                    ::byard::bridge::HostValue::Record(::std::vec![
                        (
                            ::std::string::String::from("kind"),
                            ::byard::bridge::HostValue::Str(
                                ::std::string::String::from("command")
                            ),
                        ),
                        (
                            ::std::string::String::from("message"),
                            ::byard::bridge::HostValue::Str(__message),
                        ),
                    ])
                }
            }
        } else {
            quote! { ::byard::bridge::IntoHostValue::into_host(__e) }
        };
        quote! {
            match #call {
                ::core::result::Result::Ok(__v) =>
                    ::core::result::Result::Ok(
                        ::byard::bridge::IntoHostValue::into_host(__v)
                    ),
                ::core::result::Result::Err(__e) =>
                    ::core::result::Result::Err(#err),
            }
        }
    } else {
        quote! {
            ::core::result::Result::Ok(
                ::byard::bridge::IntoHostValue::into_host(#call)
            )
        }
    };
    quote! {
        #public => {
            #(#binds)*
            #body
        }
    }
}

/// The match arm for a platform view command: unpacks `HostValue::List` into
/// typed arguments and calls the fire-and-forget method.
fn dispatch_platform(command: &Command) -> TokenStream {
    let ident = &command.method.sig.ident;
    let public = &command.public;
    let mut call_args: Vec<TokenStream> = (0..command.args.len())
        .map(|i| {
            let var = quote::format_ident!("__arg{i}");
            quote! { #var }
        })
        .collect();
    if command.takes_host {
        call_args.push(quote! { __host });
    }
    let call = quote! { self.#ident(#(#call_args),*); };
    if command.args.is_empty() {
        return quote! {
            #public => {
                #call
            }
        };
    }
    let binds: Vec<TokenStream> = command
        .args
        .iter()
        .enumerate()
        .map(|(i, (ty, _))| {
            let var = quote::format_ident!("__arg{i}");
            quote! {
                let #var: #ty = ::byard::bridge::FromHostValue::from_host(
                    __iter.next().cloned().unwrap_or(::byard::bridge::HostValue::Unit)
                );
            }
        })
        .collect();
    quote! {
        #public => {
            let __slice: &[::byard::bridge::HostValue] = match __args {
                ::byard::bridge::HostValue::List(__list) => __list.as_slice(),
                _ => &[],
            };
            let mut __iter = __slice.iter();
            #(#binds)*
            #call
        }
    }
}

/// Whether a type is text: `String`, `&str`, `str`, or a reference to one.
fn is_text(ty: &Type) -> bool {
    match ty {
        Type::Reference(r) => is_text(&r.elem),
        Type::Path(p) => p
            .path
            .segments
            .last()
            .is_some_and(|s| matches!(s.ident.to_string().as_str(), "String" | "str")),
        _ => false,
    }
}

/// Adds `e` to the errors found so far.
fn refuse(errors: &mut Option<syn::Error>, e: syn::Error) {
    match errors {
        Some(all) => all.combine(e),
        None => *errors = Some(e),
    }
}

#[cfg(test)]
mod tests {
    use super::expand;
    use quote::quote;

    fn text(item: proc_macro2::TokenStream) -> String {
        expand(item).to_string()
    }

    #[test]
    fn a_command_is_moved_out_of_the_trait_impl_and_keeps_its_body() {
        let t = text(quote! {
            impl NativeView for V {
                fn render(&mut self) {}
                #[command]
                fn go(&mut self) -> bool { true }
            }
        });
        assert!(!t.contains("compile_error"), "{t}");
        assert!(t.contains("fn go"), "the body is still written: {t}");
        assert!(!t.contains("# [command]"), "the marker is stripped: {t}");
        assert!(t.contains("fn commands"), "the catalog is written: {t}");
        assert!(
            t.contains("fn invoke_command"),
            "the dispatch is written: {t}"
        );
    }

    #[test]
    fn a_shared_receiver_is_refused() {
        let t = text(quote! {
            impl NativeView for V {
                #[command]
                fn peek(&self) {}
            }
        });
        assert!(t.contains("compile_error"), "{t}");
        assert!(t.contains("&mut self"), "{t}");
    }

    #[test]
    fn an_async_command_is_refused() {
        let t = text(quote! {
            impl NativeView for V {
                #[command]
                async fn wait(&mut self) {}
            }
        });
        assert!(t.contains("compile_error"), "{t}");
        assert!(t.contains("logic thread"), "{t}");
    }

    #[test]
    fn a_bare_impl_is_refused_with_the_native_view_block_in_mind() {
        let t = text(quote! {
            impl V {
                #[command]
                fn go(&mut self) {}
            }
        });
        assert!(t.contains("compile_error"), "{t}");
        assert!(t.contains("impl NativeView"), "{t}");
    }

    #[test]
    fn two_commands_with_one_byld_name_are_refused() {
        let t = text(quote! {
            impl NativeView for V {
                #[command]
                fn go_back(&mut self) {}
                #[command]
                #[byard(rename = "goBack")]
                fn back(&mut self) {}
            }
        });
        assert!(t.contains("compile_error"), "{t}");
        assert!(t.contains("both `goBack`"), "{t}");
    }

    #[test]
    fn a_platform_view_command_generates_catalog_and_dispatch() {
        let t = text(quote! {
            impl PlatformView for W {
                fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
                    Ok(())
                }
                #[command]
                fn go_back(&mut self) {}
                #[command]
                fn find(&mut self, query: String, host: &mut Host<'_>) {
                    let _ = (query, host);
                }
            }
        });
        assert!(!t.contains("compile_error"), "{t}");
        assert!(t.contains("fn go_back"), "body kept: {t}");
        assert!(t.contains("fn find"), "body kept: {t}");
        assert!(!t.contains("# [command]"), "marker stripped: {t}");
        assert!(t.contains("fn commands"), "catalog written: {t}");
        assert!(t.contains("fn command"), "dispatch written: {t}");
        assert!(
            t.contains("\"goBack\"") && t.contains("\"find\""),
            "camelCase names in catalog: {t}"
        );
    }

    #[test]
    fn a_platform_view_command_with_a_return_type_is_refused() {
        for item in [
            quote! {
                impl PlatformView for W {
                    #[command]
                    fn go_back(&mut self) -> bool { true }
                }
            },
            quote! {
                impl PlatformView for W {
                    #[command]
                    fn find(&mut self, text: String) -> Result<i64, String> { Ok(0) }
                }
            },
        ] {
            let t = text(item);
            assert!(t.contains("compile_error"), "{t}");
            assert!(t.contains("answers nothing"), "{t}");
        }
    }

    #[test]
    fn a_platform_view_command_returning_unit_is_accepted() {
        let t = text(quote! {
            impl PlatformView for W {
                #[command]
                fn reload(&mut self) -> () {}
            }
        });
        assert!(!t.contains("compile_error"), "{t}");
    }

    #[test]
    fn a_platform_view_async_or_shared_command_is_refused() {
        let async_t = text(quote! {
            impl PlatformView for W {
                #[command]
                async fn load(&mut self) {}
            }
        });
        assert!(async_t.contains("compile_error"), "{async_t}");
        assert!(async_t.contains("main thread"), "{async_t}");

        let shared_t = text(quote! {
            impl PlatformView for W {
                #[command]
                fn peek(&self) {}
            }
        });
        assert!(shared_t.contains("compile_error"), "{shared_t}");
        assert!(shared_t.contains("&mut self"), "{shared_t}");
    }
}
