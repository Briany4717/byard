//! What a type or a method is, written as a constant for the controller's
//! descriptor (RFC-0080 §2).
//!
//! A type is named and never read: `<T as FromHostValue>::HOST_TYPE` is
//! resolved by rustc, so an alias, a type of another crate and a type whose
//! conversions are written by hand are all what they are, which their tokens
//! could not say.

use proc_macro2::{TokenStream, TokenTree};
use quote::{ToTokens as _, quote};
use syn::{ReturnType, Type};

use crate::attributes::Mode;
use crate::{Parameter, StreamShape, is_result, type_arguments};

/// One of the two traits a value crosses by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// `FromHostValue`: from a view to Rust.
    From,
    /// `IntoHostValue`: from Rust to a view.
    Into,
}

impl Direction {
    pub fn trait_name(self) -> &'static str {
        match self {
            Self::From => "FromHostValue",
            Self::Into => "IntoHostValue",
        }
    }

    pub fn path(self) -> TokenStream {
        match self {
            Self::From => quote!(::byard::bridge::FromHostValue),
            Self::Into => quote!(::byard::bridge::IntoHostValue),
        }
    }
}

/// The `TypeRef` of `ty`, a type written where its lifetimes are in scope.
pub fn type_ref(ty: &Type, direction: Direction) -> TokenStream {
    let path = direction.path();
    quote!(<#ty as #path>::HOST_TYPE)
}

/// The `TypeRef` of `ty`, a type of a method's signature. A type that cannot
/// be written outside the signature (`impl IntoHostValue`) is `Any`.
fn signature_type(ty: &Type, direction: Direction) -> TokenStream {
    let path = direction.path();
    match outside(ty) {
        Some(ty) => quote!(<#ty as #path>::HOST_TYPE),
        None => any(),
    }
}

fn any() -> TokenStream {
    quote!(::byard::bridge::contract::TypeRef::Any)
}

/// `ty` as it can be written outside its signature: its lifetimes, which are
/// not in scope there and change nothing a view sees, are `'static`. `None` for
/// a type with no name (`impl Trait`) or with lifetimes of its own (`for<'a>`).
fn outside(ty: &Type) -> Option<TokenStream> {
    fn walk(tokens: TokenStream, out: &mut Vec<TokenTree>) -> Option<()> {
        let mut tokens = tokens.into_iter();
        while let Some(token) = tokens.next() {
            match token {
                TokenTree::Punct(p) if p.as_char() == '\'' => {
                    tokens.next();
                    out.extend(quote!('static));
                }
                TokenTree::Ident(word) if word == "impl" || word == "for" => return None,
                TokenTree::Group(group) => {
                    let mut inner = Vec::new();
                    walk(group.stream(), &mut inner)?;
                    let mut new =
                        proc_macro2::Group::new(group.delimiter(), inner.into_iter().collect());
                    new.set_span(group.span());
                    out.push(TokenTree::Group(new));
                }
                token => out.push(token),
            }
        }
        Some(())
    }
    let mut out = Vec::new();
    walk(ty.to_token_stream(), &mut out)?;
    Some(out.into_iter().collect())
}

/// What a method answers and what it fails with.
struct Answer {
    /// The type of the answer, or of an item of the stream.
    ok: TokenStream,
    err: Option<TokenStream>,
}

/// The answer of a method that gives back `ty`, once.
fn once(ty: &Type) -> Answer {
    if !is_result(ty) {
        return Answer {
            ok: signature_type(ty, Direction::Into),
            err: None,
        };
    }
    // Its two types are the ones of `Result`, however it is spelled:
    // `io::Result<T>` has one written and one not.
    if let Some(ty) = outside(ty) {
        let side = |side: TokenStream| {
            quote! {
                <<#ty as ::byard::bridge::contract::Outcome>::#side
                    as ::byard::bridge::IntoHostValue>::HOST_TYPE
            }
        };
        return Answer {
            ok: side(quote!(Ok)),
            err: Some(side(quote!(Err))),
        };
    }
    let mut written = type_arguments(ty).into_iter();
    let mut next = || {
        written
            .next()
            .map_or_else(any, |ty| signature_type(ty, Direction::Into))
    };
    Answer {
        ok: next(),
        err: Some(next()),
    }
}

/// The answer of a method that gives back a stream, whose return type is `ty`.
fn each(ty: &Type, shape: &StreamShape<'_>) -> Answer {
    // Both a stream that does not start and an item that failed end up in the
    // `err` arm.
    let start = shape.outer_result.then(|| {
        type_arguments(ty)
            .get(1)
            .map_or_else(any, |ty| signature_type(ty, Direction::Into))
    });
    let Answer { ok, err: item } = once(shape.item);
    let err = match (start, item) {
        (Some(start), Some(_)) => {
            let written = |ty| Some(type_arguments(ty).get(1)?.to_token_stream().to_string());
            let alike = written(ty) == written(shape.item);
            Some(if alike { start } else { any() })
        }
        (start, item) => start.or(item),
    };
    Answer { ok, err }
}

/// The `MethodRef` of the method `f`, which a view calls `name`.
pub fn method(
    f: &syn::ImplItemFn,
    name: &str,
    params: &[Parameter<'_>],
    stream: Option<&StreamShape<'_>>,
    mode: Option<Mode>,
) -> TokenStream {
    let doc = doc(&f.attrs);
    let secrets: Vec<usize> = params
        .iter()
        .enumerate()
        .filter(|(_, p)| p.secret)
        .map(|(i, _)| i)
        .collect();
    let params = params
        .iter()
        .map(|p| field(&p.name, &signature_type(p.ty, Direction::From)));
    let (kind, answer) = match (&f.sig.output, stream) {
        (ReturnType::Type(_, ty), Some(shape)) => (quote!(Each), each(ty, shape)),
        (ReturnType::Type(_, ty), None) => (quote!(Once), once(ty)),
        (ReturnType::Default, _) => (
            quote!(Once),
            Answer {
                ok: quote!(::byard::bridge::contract::TypeRef::Nothing),
                err: None,
            },
        ),
    };
    let Answer { ok, err } = answer;
    let err = option(err);
    let mode = option(mode.map(|mode| {
        let mode = mode.ident();
        quote!(::byard::bridge::contract::Mode::#mode)
    }));
    quote! {
        ::byard::bridge::contract::MethodRef {
            name: #name,
            doc: ::byard::bridge::contract::doc(#doc),
            params: &[#(#params),*],
            answer: ::byard::bridge::contract::AnswerRef::#kind(#ok),
            err: #err,
            mode: #mode,
            secret: &[#(#secrets),*],
        }
    }
}

/// The `FieldRef` of something called `name`.
pub fn field(name: &str, ty: &TokenStream) -> TokenStream {
    quote! {
        ::byard::bridge::contract::FieldRef { name: #name, ty: #ty }
    }
}

fn option(tokens: Option<TokenStream>) -> TokenStream {
    tokens.map_or_else(
        || quote!(::core::option::Option::None),
        |tokens| quote!(::core::option::Option::Some(#tokens)),
    )
}

/// The first paragraph of a doc comment, on one line.
fn doc(attrs: &[syn::Attribute]) -> String {
    let mut text = String::new();
    let lines = attrs.iter().filter_map(|attr| match &attr.meta {
        syn::Meta::NameValue(doc) if doc.path.is_ident("doc") => match &doc.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(line),
                ..
            }) => Some(line.value()),
            _ => None,
        },
        _ => None,
    });
    // `/** … */` and `#[doc = "…"]` hold several lines in one.
    for comment in lines {
        for line in comment.split('\n').map(str::trim) {
            if line.is_empty() {
                if text.is_empty() {
                    continue;
                }
                return text;
            }
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(line);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    #[test]
    fn the_first_paragraph_of_a_doc_comment_is_one_line() {
        let f: syn::ImplItemFn = parse_quote! {
            ///
            /// Takes `count` of a part
            /// off the shelf.
            ///
            /// And more.
            #[must_use]
            fn take(&self) {}
        };
        assert_eq!(doc(&f.attrs), "Takes `count` of a part off the shelf.");
        let f: syn::ImplItemFn = parse_quote! {
            #[doc = "One\nparagraph.\n\nTwo."]
            fn take(&self) {}
        };
        assert_eq!(doc(&f.attrs), "One paragraph.");
        let f: syn::ImplItemFn = parse_quote! { fn take(&self) {} };
        assert_eq!(doc(&f.attrs), "");
    }

    #[test]
    fn a_type_is_written_without_the_lifetimes_of_its_signature() {
        let written = |ty: Type| outside(&ty).map(|ty| ty.to_string());
        assert_eq!(
            written(parse_quote!(Option<&'a str>)).as_deref(),
            Some("Option < & 'static str >")
        );
        assert_eq!(
            written(parse_quote!((Cow<'_, str>, i64))).as_deref(),
            Some("(Cow < 'static , str > , i64)")
        );
        assert_eq!(written(parse_quote!(impl IntoHostValue)), None);
        assert_eq!(written(parse_quote!(Vec<impl IntoHostValue>)), None);
    }
}
