//! What the attributes of a controller say: `#[byard_controller(…)]` on its
//! `impl` block and `#[byard(…)]` on its methods. One that is misspelt, or
//! where it means nothing, is an error where it is written.

use proc_macro2::{Span, TokenStream};
use quote::format_ident;
use syn::parse::Parser as _;
use syn::spanned::Spanned as _;

/// What a controller may touch outside the app, as `needs(…)` names it, and as
/// `contract::Need` does.
const NEEDS: [(&str, &str); 4] = [
    ("devices", "Devices"),
    ("files", "Files"),
    ("network", "Network"),
    ("processes", "Processes"),
];

/// The arguments of `#[byard_controller(…)]` on an `impl` block.
#[derive(Debug)]
pub struct ControllerArgs {
    /// The variants of `contract::Need` it names, in the order of `NEEDS`.
    pub needs: Vec<syn::Ident>,
    pub version: u32,
    /// The function that gives what to hold until an item of a stream is over.
    pub follow: Option<syn::Path>,
}

impl Default for ControllerArgs {
    fn default() -> Self {
        Self {
            needs: Vec::new(),
            version: 1,
            follow: None,
        }
    }
}

/// Reads the arguments of the attribute on an `impl` block.
pub fn controller_args(attr: TokenStream) -> syn::Result<ControllerArgs> {
    let mut needs: Option<Vec<&str>> = None;
    let mut version = None;
    let mut follow = None;
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("needs") {
            if needs.is_some() {
                return Err(meta.error("`needs` is given twice"));
            }
            let content;
            syn::parenthesized!(content in meta.input);
            let names = content
                .parse_terminated(<syn::LitStr as syn::parse::Parse>::parse, syn::Token![,])?;
            let mut found = Vec::with_capacity(names.len());
            for name in &names {
                found.push(need(name, &found)?);
            }
            needs = Some(found);
            return Ok(());
        }
        if meta.path.is_ident("version") {
            if version.is_some() {
                return Err(meta.error("`version` is given twice"));
            }
            let number: syn::LitInt = meta.value()?.parse()?;
            let value = number.base10_parse::<u32>()?;
            if value == 0 {
                return Err(syn::Error::new(number.span(), "a version starts at 1"));
            }
            version = Some(value);
            return Ok(());
        }
        if meta.path.is_ident("follow") {
            if follow.is_some() {
                return Err(meta.error("`follow` is given twice"));
            }
            follow = Some(meta.value()?.parse::<syn::Path>()?);
            return Ok(());
        }
        Err(meta.error(
            "unknown `byard_controller` option; the options are `needs(\"…\")`, `version = …` and \
             `follow = …`",
        ))
    });
    parser.parse2(attr)?;
    let needs = needs.unwrap_or_default();
    Ok(ControllerArgs {
        needs: NEEDS
            .iter()
            .filter(|(name, _)| needs.contains(name))
            .map(|(_, variant)| format_ident!("{variant}"))
            .collect(),
        version: version.unwrap_or(1),
        follow,
    })
}

/// The need written `name`, which is not one of those `found` before it.
fn need(name: &syn::LitStr, found: &[&str]) -> syn::Result<&'static str> {
    let written = name.value();
    let Some((need, _)) = NEEDS.iter().find(|(known, _)| *known == written) else {
        return Err(syn::Error::new(
            name.span(),
            format!(
                "`{written}` is not something a controller needs; it is one of `devices`, \
                 `files`, `network` and `processes`"
            ),
        ));
    };
    if found.contains(need) {
        return Err(syn::Error::new(
            name.span(),
            format!("`{need}` is given twice"),
        ));
    }
    Ok(need)
}

/// Refuses arguments on the struct, where the attribute takes none.
pub fn no_struct_args(attr: &TokenStream) -> syn::Result<()> {
    if attr.is_empty() {
        return Ok(());
    }
    Err(syn::Error::new_spanned(
        attr,
        "`#[byard_controller]` takes no options on a struct\n\
         help: what a controller offers is written on its `impl` block: move them there",
    ))
}

/// The one word a method may say about itself, as `contract::Mode` has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Read,
    Complete,
    Latest,
    State,
}

impl Mode {
    const ALL: [Self; 4] = [Self::Read, Self::Complete, Self::Latest, Self::State];

    /// How it is written in the attribute.
    pub fn word(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Complete => "complete",
            Self::Latest => "latest",
            Self::State => "state",
        }
    }

    /// Its variant of `contract::Mode`.
    pub fn ident(self) -> syn::Ident {
        match self {
            Self::Read => format_ident!("Read"),
            Self::Complete => format_ident!("Complete"),
            Self::Latest => format_ident!("Latest"),
            Self::State => format_ident!("State"),
        }
    }

    /// Whether only the newest item of each tick reaches a view.
    pub fn keeps_the_newest(self) -> bool {
        matches!(self, Self::Latest | Self::State)
    }

    /// Why it cannot be said of `method`, a stream or not.
    pub fn refusal(self, method: &syn::Ident, is_stream: bool) -> Option<String> {
        match (self, is_stream) {
            (Self::Complete, true) => Some(format!(
                "`{method}` is a stream, and `complete` is for a method that answers once: a \
                 stream stops when its view goes, and with `complete` nothing could stop it\n\
                 help: put the work that has to finish in a method of its own, marked \
                 `complete`, and leave it off the stream"
            )),
            (Self::Read, true) => Some(format!(
                "`{method}` is a stream, and `read` is for a method that answers once: a stream \
                 is always stopped when its view goes or the app quits\n\
                 help: leave it off the stream"
            )),
            (Self::Latest | Self::State, false) => Some(format!(
                "`{}` applies to a stream method: a one-shot call has one answer",
                self.word()
            )),
            _ => None,
        }
    }
}

/// What a method's `#[byard(…)]` attributes say.
#[derive(Default)]
pub struct MethodAttrs {
    /// Time from the first poll, in milliseconds.
    pub deadline: Option<u64>,
    /// The name a view calls it by, when renamed.
    pub rename: Option<String>,
    /// What it says about itself, and where.
    pub mode: Option<(Mode, Span)>,
}

/// Reads the `#[byard(…)]` attributes of `f`.
pub fn method_attrs(f: &syn::ImplItemFn) -> syn::Result<MethodAttrs> {
    let mut attrs = MethodAttrs::default();
    for attr in byard_attrs(f) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("deadline") {
                if attrs.deadline.is_some() {
                    return Err(meta.error("`deadline` is given twice"));
                }
                let literal: syn::LitStr = meta.value()?.parse()?;
                let text = literal.value();
                let millis = [("ms", 1), ("s", 1000), ("m", 60_000), ("h", 3_600_000)]
                    .into_iter().find_map(|(unit, factor)| {
                        let digits = text.strip_suffix(unit)?;
                        if !digits.bytes().all(|b| b.is_ascii_digit()) { return None; }
                        digits.parse::<u64>().ok()?.checked_mul(factor)
                    });
                let Some(ms) = millis.filter(|ms| *ms > 0) else {
                    return Err(syn::Error::new(literal.span(), "a deadline needs a positive whole number followed by ms, s, m or h"));
                };
                attrs.deadline = Some(ms);
                return Ok(());
            }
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
            let mode = Mode::ALL.into_iter().find(|m| meta.path.is_ident(m.word()));
            let Some(mode) = mode else {
                return Err(meta.error(
                    "unknown `byard` option; the options are `deadline`, `rename = \"…\"`, `read` and \
                     `complete` for a method that answers once, and `latest` and `state` for a \
                     stream",
                ));
            };
            match attrs.mode {
                Some((other, _)) if other != mode => Err(meta.error(format!(
                    "a method is `{}` or `{}`, not both",
                    other.word(),
                    mode.word()
                ))),
                _ => {
                    attrs.mode = Some((mode, meta.path.span()));
                    Ok(())
                }
            }
        })?;
    }
    Ok(attrs)
}

/// Refuses a `#[byard(…)]` on `f`, which is no controller method.
pub fn no_method_attrs(f: &syn::ImplItemFn) -> syn::Result<()> {
    let Some(attr) = byard_attrs(f).next() else {
        return Ok(());
    };
    Err(syn::Error::new_spanned(
        attr,
        format!(
            "`{}` is not a controller method, since it does not take `&self`, so no view calls it \
             and `#[byard(…)]` says nothing about it",
            f.sig.ident
        ),
    ))
}

/// Whether a method parameter carries `#[byard(secret)]`.
pub fn param_secret(attrs: &[syn::Attribute]) -> syn::Result<bool> {
    let mut secret = false;
    for attr in attrs.iter().filter(|a| a.path().is_ident("byard")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("secret") {
                if secret {
                    return Err(meta.error("`secret` is given twice"));
                }
                secret = true;
                return Ok(());
            }
            Err(meta.error("unknown `byard` option on a parameter; the only option is `secret`"))
        })?;
    }
    Ok(secret)
}

/// Refuses a `#[byard(…)]` on any parameter of `f`, which is no controller method.
pub fn no_param_attrs(f: &syn::ImplItemFn) -> syn::Result<()> {
    for input in &f.sig.inputs {
        let syn::FnArg::Typed(param) = input else {
            continue;
        };
        let Some(attr) = param.attrs.iter().find(|a| a.path().is_ident("byard")) else {
            continue;
        };
        return Err(syn::Error::new_spanned(
            attr,
            format!(
                "`{}` is not a controller method, since it does not take `&self`, so no view calls it \
                 and `#[byard(…)]` says nothing about its parameters",
                f.sig.ident
            ),
        ));
    }
    Ok(())
}

fn byard_attrs(f: &syn::ImplItemFn) -> impl Iterator<Item = &syn::Attribute> {
    f.attrs.iter().filter(|a| a.path().is_ident("byard"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;
    use syn::parse_quote;

    fn refused(attr: TokenStream) -> String {
        match controller_args(attr) {
            Ok(args) => panic!("taken as {args:?}"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn the_arguments_of_a_controller_are_read() {
        let Ok(args) = controller_args(quote!(version = 3, needs("network", "files"))) else {
            panic!("they are right");
        };
        let needs: Vec<String> = args.needs.iter().map(ToString::to_string).collect();
        assert_eq!(
            (args.version, needs),
            (3, vec!["Files".into(), "Network".into()])
        );
        let Ok(args) = controller_args(TokenStream::new()) else {
            panic!("none are needed");
        };
        assert_eq!((args.version, args.needs.len()), (1, 0));
        assert!(args.follow.is_none());
        let Ok(args) = controller_args(quote!(follow = Feed::over)) else {
            panic!("a function has a path");
        };
        assert!(args.follow.is_some_and(|f| f.segments.len() == 2));
    }

    #[test]
    fn an_argument_that_is_not_one_is_refused() {
        assert!(refused(quote!(need("files"))).contains("unknown `byard_controller` option"));
        assert!(refused(quote!(needs("file"))).contains("`file` is not something"));
        assert!(refused(quote!(needs("files", "files"))).contains("given twice"));
        assert!(refused(quote!(needs("files"), needs())).contains("given twice"));
        assert!(refused(quote!(version = 0)).contains("starts at 1"));
        assert!(refused(quote!(version = 1, version = 2)).contains("given twice"));
        assert!(refused(quote!(follow = a, follow = b)).contains("given twice"));
        refused(quote!(follow = "over"));
        refused(quote!(needs = "files"));
        refused(quote!(version = "1"));
        assert!(no_struct_args(&TokenStream::new()).is_ok());
        assert!(no_struct_args(&quote!(needs("files"))).is_err());
    }

    fn refused_on(f: &syn::ImplItemFn) -> String {
        match method_attrs(f) {
            Ok(_) => panic!("taken"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn a_method_has_one_mode() {
        let f = parse_quote! { #[byard(read)] #[byard(complete)] fn a(&self) {} };
        assert!(refused_on(&f).contains("`read` or `complete`, not both"));
        let f = parse_quote! { #[byard(deadline = "30s")] fn a(&self) {} };
        assert_eq!(method_attrs(&f).unwrap().deadline, Some(30_000));
        let f = parse_quote! { #[byard(deadline = "0s")] fn a(&self) {} };
        assert!(refused_on(&f).contains("positive"));
        let f = parse_quote! { #[byard] fn a(&self) {} };
        refused_on(&f);
        let f: syn::ImplItemFn = parse_quote! { #[byard(rename = "x")] fn new() {} };
        assert!(no_method_attrs(&f).is_err());
    }

    #[test]
    fn a_parameter_may_be_marked_secret() {
        let plain: syn::ImplItemFn = parse_quote! { fn a(&self, x: String) {} };
        let Some(syn::FnArg::Typed(param)) = plain.sig.inputs.iter().nth(1) else {
            panic!("expected typed param");
        };
        assert_eq!(param_secret(&param.attrs).ok(), Some(false));

        let secret: syn::ImplItemFn =
            parse_quote! { fn a(&self, #[byard(secret)] token: String) {} };
        let Some(syn::FnArg::Typed(param)) = secret.sig.inputs.iter().nth(1) else {
            panic!("expected typed param");
        };
        assert_eq!(param_secret(&param.attrs).ok(), Some(true));

        let dup: syn::ImplItemFn =
            parse_quote! { fn a(&self, #[byard(secret)] #[byard(secret)] token: String) {} };
        let Some(syn::FnArg::Typed(param)) = dup.sig.inputs.iter().nth(1) else {
            panic!("expected typed param");
        };
        assert!(
            param_secret(&param.attrs)
                .err()
                .is_some_and(|e| e.to_string().contains("given twice"))
        );

        let unknown: syn::ImplItemFn =
            parse_quote! { fn a(&self, #[byard(read)] token: String) {} };
        let Some(syn::FnArg::Typed(param)) = unknown.sig.inputs.iter().nth(1) else {
            panic!("expected typed param");
        };
        assert!(
            param_secret(&param.attrs)
                .err()
                .is_some_and(|e| e.to_string().contains("unknown `byard` option"))
        );

        let helper: syn::ImplItemFn = parse_quote! { fn new(#[byard(secret)] token: String) {} };
        assert!(no_param_attrs(&helper).is_err());
    }
}
