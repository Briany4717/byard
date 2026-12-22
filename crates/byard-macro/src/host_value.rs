//! `#[derive(FromHostValue)]`, `#[derive(IntoHostValue)]`,
//! `#[derive(HostValue)]` (RFC-0028 §2, RFC-0029 §3) and `#[derive(HostError)]`
//! (RFC-0080 §7): a struct crosses the controller boundary as a
//! `HostValue::Record`, field for field, an enum as its case, and the error of a
//! method as a record of its kind, its message and its fields.
//!
//! The generated code names only `::byard::bridge::*`, like
//! `#[byard_controller]` does, so this crate keeps no dependency on
//! `byard-core`.
//!
//! The conversions are total, as the hand-written ones are (arguments are user
//! data, and user data never panics): a record that lacks a field gives that
//! field what its type makes of nothing (`0`, `""`, an empty list, `None`), and
//! a value that is not a record at all gives that for every field. An argument is
//! read with `try_from_host`, which differs in two things: a field whose type
//! cannot hold its number refuses the record, and says which field it is, and a
//! text that is no case of an enum is refused.
//!
//! Beside the conversion, each says what the type is, for the descriptor of the
//! controllers that use it (RFC-0080 §2).

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::punctuated::Punctuated;
use syn::{Data, DeriveInput, Fields, GenericParam, LitStr, Token, Type};

use crate::describe::{self, Direction};

/// One field of a struct or a variant, and the name it has in the record.
struct HostField<'a> {
    ident: &'a syn::Ident,
    ty: &'a Type,
    key: String,
}

impl HostField<'_> {
    /// Its value as a `HostValue`, from `value`: `fallible` for the conversion
    /// that may refuse it.
    fn encode(&self, value: &TokenStream, fallible: bool) -> TokenStream {
        let key = &self.key;
        let value = if fallible {
            quote! {
                ::byard::bridge::IntoHostValue::try_into_host(#value)
                    .map_err(|__error| __error.in_field(#key))?
            }
        } else {
            quote!(::byard::bridge::IntoHostValue::into_host(#value))
        };
        quote!((::std::string::String::from(#key), #value,))
    }

    /// The Rust field read out of `__fields`.
    fn decode(&self, fallible: bool) -> TokenStream {
        let (ident, ty, key) = (self.ident, self.ty, &self.key);
        let value = quote! {
            __fields
                .iter()
                .position(|(__key, _)| __key == #key)
                .map_or(::byard::bridge::HostValue::Unit, |__at| {
                    __fields.swap_remove(__at).1
                })
        };
        if fallible {
            quote! {
                #ident: <#ty as ::byard::bridge::FromHostValue>::try_from_host(#value)
                    .map_err(|__error| __error.in_field(#key))?
            }
        } else {
            quote!(#ident: <#ty as ::byard::bridge::FromHostValue>::from_host(#value))
        }
    }
}

/// One variant of an enum, and the case it is in a view.
struct HostCase<'a> {
    ident: &'a syn::Ident,
    /// Whether it is written with braces, `Late { … }`, fields or not.
    braces: bool,
    name: String,
    fields: Vec<HostField<'a>>,
}

impl HostCase<'_> {
    /// The pattern that takes its fields apart, each into a variable that no
    /// name of the program can be.
    fn pattern(&self) -> TokenStream {
        let fields = self.fields.iter().zip(self.vars()).map(|(f, var)| {
            let ident = f.ident;
            quote!(#ident: #var)
        });
        self.with(&quote!(#(#fields),*))
    }

    /// The variant with `inside` between its braces, if it has them.
    fn with(&self, inside: &TokenStream) -> TokenStream {
        let ident = self.ident;
        if self.braces {
            quote!(Self::#ident { #inside })
        } else {
            quote!(Self::#ident)
        }
    }

    fn vars(&self) -> impl Iterator<Item = syn::Ident> {
        (0..self.fields.len()).map(|at| format_ident!("__field{at}"))
    }
}

/// What a derive is for.
enum HostShape<'a> {
    Record(Vec<HostField<'a>>),
    Enum(Vec<HostCase<'a>>),
}

/// `#[derive(FromHostValue)]`.
pub fn from_host_value(input: &DeriveInput) -> syn::Result<TokenStream> {
    let shape = host_shape(input, Direction::From)?;
    let generics = bounded(input, &Direction::From.path());
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let name = &input.ident;
    let host_type = host_type(input, &shape, Direction::From);
    let (from, try_from) = match &shape {
        HostShape::Record(fields) => (read_record(fields, false), read_record(fields, true)),
        HostShape::Enum(cases) => (read_case(name, cases, false), read_case(name, cases, true)),
    };
    Ok(quote! {
        impl #impl_generics ::byard::bridge::FromHostValue for #name #ty_generics #where_clause {
            #host_type

            fn from_host(value: ::byard::bridge::HostValue) -> Self {
                #from
            }

            fn try_from_host(
                value: ::byard::bridge::HostValue,
            ) -> ::core::result::Result<Self, ::byard::bridge::HostValueError> {
                #try_from
            }
        }
    })
}

/// The struct read out of the record `value`.
fn read_record(fields: &[HostField<'_>], fallible: bool) -> TokenStream {
    let reads = fields.iter().map(|f| f.decode(fallible));
    let built = quote!(Self { #(#reads,)* });
    let built = if fallible {
        quote!(::core::result::Result::Ok(#built))
    } else {
        built
    };
    quote! {
        // A struct with no fields never reads the vector it was given.
        #[allow(unused_mut, unused_variables)]
        let mut __fields = match value {
            ::byard::bridge::HostValue::Record(__fields) => __fields,
            _ => ::std::vec::Vec::new(),
        };
        #built
    }
}

/// The enum read out of `value`. One that is no case of it is its first, or
/// is refused.
fn read_case(name: &syn::Ident, cases: &[HostCase<'_>], fallible: bool) -> TokenStream {
    let read = |case: &HostCase<'_>| {
        let reads = case.fields.iter().map(|f| f.decode(fallible));
        let built = case.with(&quote!(#(#reads,)*));
        if fallible {
            quote!(::core::result::Result::Ok(#built))
        } else {
            built
        }
    };
    let names: Vec<&str> = cases.iter().map(|case| case.name.as_str()).collect();
    let (matched, other) = if fallible {
        let type_name = name.unraw().to_string();
        let refusal = quote! {
            ::core::result::Result::Err(
                ::byard::bridge::not_a_case(&__case, #type_name, &[#(#names),*])
            )
        };
        (cases, refusal)
    } else {
        // There is at least one: an enum of none is refused.
        let (first, rest) = cases.split_at(1.min(cases.len()));
        (rest, first.iter().map(read).collect())
    };
    let arms = matched.iter().map(|case| {
        let (name, read) = (&case.name, read(case));
        quote!(#name => #read,)
    });
    let chosen = if matched.is_empty() {
        other
    } else {
        quote! {
            match __case.as_str() {
                #(#arms)*
                _ => #other,
            }
        }
    };
    quote! {
        // Not every enum has fields, and one of a single case is always it.
        #[allow(unused_mut, unused_variables)]
        let (__case, mut __fields) = ::byard::bridge::case_of(value);
        #chosen
    }
}

/// `#[derive(IntoHostValue)]`.
pub fn into_host_value(input: &DeriveInput) -> syn::Result<TokenStream> {
    let shape = host_shape(input, Direction::Into)?;
    let inspect = {
        let generics = bounded(input, &quote!(::byard::bridge::InspectValue));
        match &shape {
            HostShape::Record(fields) => {
                let keys: Vec<(&syn::Ident, &str)> =
                    fields.iter().map(|f| (f.ident, f.key.as_str())).collect();
                crate::inspect::record(input, &generics, &keys)
            }
            HostShape::Enum(cases) => {
                let cases: Vec<_> = cases
                    .iter()
                    .map(|case| {
                        let keys = case.fields.iter().map(|f| f.key.as_str());
                        let fields: Vec<(syn::Ident, &str)> = case.vars().zip(keys).collect();
                        (case.pattern(), case.name.as_str(), fields)
                    })
                    .collect();
                crate::inspect::cases(input, &generics, &cases)
            }
        }
    };
    let host_type = host_type(input, &shape, Direction::Into);
    let (into, try_into) = match &shape {
        HostShape::Record(fields) => (write_record(fields, false), write_record(fields, true)),
        HostShape::Enum(cases) => (write_case(cases, false), write_case(cases, true)),
    };
    let converts = into_impl(input, &host_type, &into, &try_into);
    Ok(quote! {
        #converts
        #inspect
    })
}

/// The `impl IntoHostValue` of a type.
fn into_impl(
    input: &DeriveInput,
    host_type: &TokenStream,
    into: &TokenStream,
    try_into: &TokenStream,
) -> TokenStream {
    let name = &input.ident;
    let generics = bounded(input, &Direction::Into.path());
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    quote! {
        impl #impl_generics ::byard::bridge::IntoHostValue for #name #ty_generics #where_clause {
            #host_type

            fn into_host(self) -> ::byard::bridge::HostValue {
                #into
            }

            fn try_into_host(
                self,
            ) -> ::core::result::Result<
                ::byard::bridge::HostValue,
                ::byard::bridge::HostValueError,
            > {
                ::core::result::Result::Ok(#try_into)
            }
        }
    }
}

/// `self`, a struct, as a record.
fn write_record(fields: &[HostField<'_>], fallible: bool) -> TokenStream {
    let encodes = fields.iter().map(|f| {
        let ident = f.ident;
        f.encode(&quote!(self.#ident), fallible)
    });
    quote!(::byard::bridge::HostValue::Record(
        ::std::vec![ #(#encodes,)* ]
    ))
}

/// `self`, an enum, as its case.
fn write_case(cases: &[HostCase<'_>], fallible: bool) -> TokenStream {
    let arms = cases.iter().map(|case| {
        let (pattern, name) = (case.pattern(), &case.name);
        let name = quote! {
            ::byard::bridge::HostValue::Str(::std::string::String::from(#name))
        };
        if case.fields.is_empty() {
            return quote!(#pattern => #name,);
        }
        let encodes = case
            .fields
            .iter()
            .zip(case.vars())
            .map(|(f, var)| f.encode(&quote!(#var), fallible));
        quote! {
            #pattern => ::byard::bridge::HostValue::Record(::std::vec![
                (::std::string::String::from("case"), #name),
                #(#encodes,)*
            ]),
        }
    });
    quote!(match self { #(#arms)* })
}

/// `#[derive(HostValue)]`: both, as RFC-0028 and RFC-0029 write it.
pub fn host_value(input: &DeriveInput) -> syn::Result<TokenStream> {
    let from = from_host_value(input);
    let into = into_host_value(input);
    match (from, into) {
        (Ok(from), Ok(into)) => Ok(quote!(#from #into)),
        // The two fail for the same reason: say it once.
        (Err(error), _) | (_, Err(error)) => Err(error),
    }
}

/// The kinds of error Byard itself answers a call with, which no controller
/// can take for its own.
const RESERVED_KINDS: [&str; 13] = [
    "bad_argument",
    "bad_reply",
    "busy",
    "disconnected",
    "incompatible",
    "not_a_future",
    "not_a_stream",
    "panicked",
    "shape",
    "timed_out",
    "too_large",
    "unknown_method",
    "unregistered",
];

/// `#[derive(HostError)]`: an enum whose variants are kinds of error.
pub fn host_error(input: &DeriveInput) -> syn::Result<TokenStream> {
    let name = &input.ident;
    no_container_attributes(input)?;
    let Data::Enum(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            name,
            format!(
                "`HostError` is derived for an enum, whose variants are the kinds of error, and \
                 `{name}` is not one\n\
                 help: a struct with a `kind` and a `message` can derive `IntoHostValue`"
            ),
        ));
    };
    let kinds = host_kinds(name, data)?;
    let shared = shared_fields(&kinds);
    let cases: Vec<&HostCase<'_>> = kinds.iter().map(|(case, _)| case).collect();
    let shape = shape_of(input, CaseKind::Error, &cases, Direction::Into, &shared);
    let host_type = quote! {
        const HOST_TYPE: ::byard::bridge::contract::TypeRef = #shape;
    };
    let write = |fallible: bool| {
        let arms = kinds.iter().map(|(case, message)| {
            let kind = &case.name;
            let fields = case.fields.iter().map(|f| f.ident);
            let encodes = case.fields.iter().map(|f| {
                let ident = f.ident;
                f.encode(&quote!(#ident), fallible)
            });
            // Its fields keep their names, which its message can use.
            let pattern = case.with(&quote!(#(#fields),*));
            quote! {
                #pattern => {
                    let __message = ::std::format!(#message);
                    ::byard::bridge::HostValue::Record(::std::vec![
                        (
                            ::std::string::String::from("kind"),
                            ::byard::bridge::HostValue::Str(::std::string::String::from(#kind)),
                        ),
                        (
                            ::std::string::String::from("message"),
                            ::byard::bridge::HostValue::Str(__message),
                        ),
                        #(#encodes,)*
                    ])
                }
            }
        });
        quote!(match self { #(#arms)* })
    };
    Ok(into_impl(input, &host_type, &write(false), &write(true)))
}

/// The variants of an error enum as its kinds, each with its message.
fn host_kinds<'a>(
    name: &syn::Ident,
    data: &'a syn::DataEnum,
) -> syn::Result<Vec<(HostCase<'a>, LitStr)>> {
    if data.variants.is_empty() {
        return Err(syn::Error::new_spanned(
            name,
            format!("`{name}` has no variants, so it has no error that could cross"),
        ));
    }
    let mut kinds: Vec<(HostCase<'a>, LitStr)> = Vec::with_capacity(data.variants.len());
    for variant in &data.variants {
        let ident = &variant.ident;
        let HostAttrs { rename, message } = host_attrs(&variant.attrs, true)?;
        let Some(message) = message else {
            return Err(syn::Error::new_spanned(
                ident,
                format!(
                    "`{ident}` has no message to show\n\
                     help: give it one: `#[host(message = \"…\")]`, which can use its fields, as \
                     `format!` does"
                ),
            ));
        };
        let kind = rename.unwrap_or_else(|| snake_case(&ident.unraw().to_string()));
        if RESERVED_KINDS.contains(&kind.as_str()) {
            return Err(syn::Error::new_spanned(
                ident,
                format!(
                    "`{kind}` is a kind of error Byard answers with itself, so a view could not \
                     tell this one from it\n\
                     help: name it differently with `#[host(rename = \"…\")]`"
                ),
            ));
        }
        if let Some((other, _)) = kinds.iter().find(|(other, _)| other.name == kind) {
            return Err(syn::Error::new_spanned(
                ident,
                format!(
                    "`{}` and `{ident}` of `{name}` are both of the kind `{kind}`",
                    other.ident
                ),
            ));
        }
        let fields = variant_fields(name, variant, &["kind", "message"])?;
        let case = HostCase {
            ident,
            braces: matches!(variant.fields, Fields::Named(_)),
            name: kind,
            fields,
        };
        kinds.push((case, message));
    }
    Ok(kinds)
}

/// An assertion for each field that two kinds share and write differently: that
/// it is one type. A view reads `e.left` whatever the kind was.
fn shared_fields(kinds: &[(HostCase<'_>, LitStr)]) -> Vec<TokenStream> {
    let fields: Vec<_> = kinds
        .iter()
        .flat_map(|(case, _)| case.fields.iter().map(move |f| (case.ident, f)))
        .collect();
    let mut asserts = Vec::new();
    for (at, (variant, field)) in fields.iter().enumerate() {
        let mut before = fields[..at].iter();
        let Some((first, other)) = before.find(|(_, other)| other.key == field.key) else {
            continue;
        };
        let (a, b) = (other.ty, field.ty);
        if quote!(#a).to_string() == quote!(#b).to_string() {
            continue;
        }
        let message = format!(
            "`{}` has one type in `{first}` and another in `{variant}`: a view reads it from \
             either, so it has to be the same",
            field.key
        );
        let a = describe::type_ref(a, Direction::Into);
        let b = describe::type_ref(b, Direction::Into);
        asserts.push(quote! {
            ::core::assert!(::byard::bridge::contract::same(&#a, &#b), #message);
        });
    }
    asserts
}

/// The `HOST_TYPE` of a type.
fn host_type(input: &DeriveInput, shape: &HostShape<'_>, direction: Direction) -> TokenStream {
    let ty = match shape {
        HostShape::Record(fields) => {
            let fields = field_refs(fields, direction);
            named(
                input,
                &quote!(::byard::bridge::contract::ShapeRef::Record(#fields)),
                direction,
                false,
                &[],
            )
        }
        HostShape::Enum(cases) => {
            let cases: Vec<&HostCase<'_>> = cases.iter().collect();
            shape_of(input, CaseKind::Enum, &cases, direction, &[])
        }
    };
    quote! {
        const HOST_TYPE: ::byard::bridge::contract::TypeRef = #ty;
    }
}

/// Which `contract::ShapeRef` variant a case-based type expands to.
#[derive(Clone, Copy)]
enum CaseKind {
    Enum,
    Error,
}

/// The `TypeRef` of an enum or an error, `kind` being which.
fn shape_of(
    input: &DeriveInput,
    kind: CaseKind,
    cases: &[&HostCase<'_>],
    direction: Direction,
    checks: &[TokenStream],
) -> TokenStream {
    let refs = cases.iter().map(|case| {
        let (name, fields) = (&case.name, field_refs(&case.fields, direction));
        quote!(::byard::bridge::contract::CaseRef { name: #name, fields: #fields })
    });
    let (variant, is_key) = match kind {
        CaseKind::Enum => (
            quote!(Enum),
            cases.iter().all(|case| case.fields.is_empty()),
        ),
        CaseKind::Error => (quote!(Error), false),
    };
    let body = quote!(::byard::bridge::contract::ShapeRef::#variant(&[#(#refs),*]));
    named(input, &body, direction, is_key, checks)
}

fn field_refs(fields: &[HostField<'_>], direction: Direction) -> TokenStream {
    let fields = fields
        .iter()
        .map(|f| describe::field(&f.key, &describe::type_ref(f.ty, direction)));
    quote!(&[#(#fields),*])
}

/// The `TypeRef` of the type of `input`, made of `shape`. The shape is behind a
/// function, so a type can hold itself. `checks` run in the same `const`
/// block, so rustc checks them even when `HOST_TYPE` is never named.
fn named(
    input: &DeriveInput,
    shape: &TokenStream,
    direction: Direction,
    is_key: bool,
    checks: &[TokenStream],
) -> TokenStream {
    let name = input.ident.unraw().to_string();
    let path = direction.path();
    let args = input.generics.type_params().map(|t| {
        let ident = &t.ident;
        quote!(<#ident as #path>::HOST_TYPE)
    });
    quote! {
        ::byard::bridge::contract::TypeRef::Named {
            name: #name,
            args: &[#(#args),*],
            key: #is_key,
            shape: || const {
                #(#checks)*
                &#shape
            },
        }
    }
}

/// `input`'s generics, each type parameter bounded by `trait_path`, so
/// `Page<T>` converts when `T` does.
fn bounded(input: &DeriveInput, trait_path: &TokenStream) -> syn::Generics {
    let mut generics = input.generics.clone();
    let parameters: Vec<syn::Ident> = generics
        .params
        .iter()
        .filter_map(|p| match p {
            GenericParam::Type(t) => Some(t.ident.clone()),
            _ => None,
        })
        .collect();
    let clause = generics.make_where_clause();
    for parameter in parameters {
        clause
            .predicates
            .push(syn::parse_quote!(#parameter: #trait_path));
    }
    generics
}

/// The fields of a struct with the key each has in the record, or the variants
/// of an enum with the case each is.
fn host_shape(input: &DeriveInput, direction: Direction) -> syn::Result<HostShape<'_>> {
    let derive = direction.trait_name();
    let name = &input.ident;
    no_container_attributes(input)?;
    match &input.data {
        Data::Struct(data) => {
            let Fields::Named(named) = &data.fields else {
                return Err(syn::Error::new_spanned(
                    name,
                    format!(
                        "`{derive}` can only be derived for a struct with named fields, and \
                         `{name}` has none: a record is a set of named values\n\
                         help: give the fields names, or implement `{derive}` by hand"
                    ),
                ));
            };
            host_fields(name, &named.named).map(HostShape::Record)
        }
        Data::Enum(data) => host_cases(name, data).map(HostShape::Enum),
        Data::Union(_) => Err(syn::Error::new_spanned(
            name,
            format!("`{derive}` cannot be derived for the union `{name}`"),
        )),
    }
}

/// The variants of the enum `name`, each with the case it is.
fn host_cases<'a>(name: &syn::Ident, data: &'a syn::DataEnum) -> syn::Result<Vec<HostCase<'a>>> {
    if data.variants.is_empty() {
        return Err(syn::Error::new_spanned(
            name,
            format!("`{name}` has no variants, so it has no value that could cross"),
        ));
    }
    let mut cases: Vec<HostCase<'a>> = Vec::with_capacity(data.variants.len());
    for variant in &data.variants {
        let ident = &variant.ident;
        let case = host_attrs(&variant.attrs, false)?
            .rename
            .unwrap_or_else(|| lower_first(&ident.unraw().to_string()));
        if let Some(other) = cases.iter().find(|other| other.name == case) {
            return Err(syn::Error::new_spanned(
                ident,
                format!(
                    "`{}` and `{ident}` of `{name}` are both `{case}` in a view",
                    other.ident
                ),
            ));
        }
        cases.push(HostCase {
            ident,
            braces: matches!(variant.fields, Fields::Named(_)),
            name: case,
            fields: variant_fields(name, variant, &["case"])?,
        });
    }
    Ok(cases)
}

/// The fields of a variant, none of which is called one of the `taken` names.
fn variant_fields<'a>(
    name: &syn::Ident,
    variant: &'a syn::Variant,
    taken: &[&str],
) -> syn::Result<Vec<HostField<'a>>> {
    let ident = &variant.ident;
    let fields = match &variant.fields {
        Fields::Unit => return Ok(Vec::new()),
        Fields::Named(named) => host_fields(ident, &named.named)?,
        Fields::Unnamed(_) => {
            return Err(syn::Error::new_spanned(
                variant,
                format!(
                    "the fields of `{name}::{ident}` have no names, and a view reads them by \
                     name\n\
                     help: write it `{ident} {{ … }}`"
                ),
            ));
        }
    };
    if let Some(field) = fields.iter().find(|f| taken.contains(&f.key.as_str())) {
        return Err(syn::Error::new_spanned(
            field.ident,
            format!(
                "a field of `{name}::{ident}` cannot be called `{key}`: that is where a view reads \
                 which one it is and what it says\n\
                 help: name it differently with `#[host(rename = \"…\")]`",
                key = field.key
            ),
        ));
    }
    Ok(fields)
}

/// `fields`, of the struct or variant `name`, with the key each has in the
/// record.
fn host_fields<'a>(
    name: &syn::Ident,
    named: &'a Punctuated<syn::Field, Token![,]>,
) -> syn::Result<Vec<HostField<'a>>> {
    let mut fields: Vec<HostField<'a>> = Vec::with_capacity(named.len());
    for field in named {
        let Some(ident) = &field.ident else { continue };
        let key = host_attrs(&field.attrs, false)?
            .rename
            .unwrap_or_else(|| ident.unraw().to_string());
        if fields.iter().any(|other| other.key == key) {
            return Err(syn::Error::new_spanned(
                ident,
                format!("two fields of `{name}` are named `{key}` in the record"),
            ));
        }
        fields.push(HostField {
            ident,
            ty: &field.ty,
            key,
        });
    }
    Ok(fields)
}

/// What `#[host(…)]` says of a field or a variant.
#[derive(Default)]
struct HostAttrs {
    /// The name it has in a view.
    rename: Option<String>,
    /// What an error says, on a variant of one.
    message: Option<LitStr>,
}

/// Reads `#[host(…)]`, which takes a `message` when `has_message`.
fn host_attrs(attrs: &[syn::Attribute], has_message: bool) -> syn::Result<HostAttrs> {
    let mut found = HostAttrs::default();
    for attr in attrs.iter().filter(|a| a.path().is_ident("host")) {
        attr.parse_nested_meta(|meta| {
            if has_message && meta.path.is_ident("message") {
                if found.message.is_some() {
                    return Err(meta.error("`message` is given twice"));
                }
                found.message = Some(meta.value()?.parse()?);
                return Ok(());
            }
            if !meta.path.is_ident("rename") {
                return Err(meta.error(if has_message {
                    "unknown `host` option; they are `message = \"…\"` and `rename = \"…\"`"
                } else {
                    "unknown `host` option; the only one is `rename = \"…\"`"
                }));
            }
            if found.rename.is_some() {
                return Err(meta.error("`rename` is given twice"));
            }
            let key: LitStr = meta.value()?.parse()?;
            if key.value().is_empty() {
                return Err(syn::Error::new(key.span(), "it needs a name in a view"));
            }
            found.rename = Some(key.value());
            Ok(())
        })?;
    }
    Ok(found)
}

/// Refuses `#[host(…)]` on the type itself, where it says nothing.
fn no_container_attributes(input: &DeriveInput) -> syn::Result<()> {
    match input.attrs.iter().find(|a| a.path().is_ident("host")) {
        None => Ok(()),
        Some(attr) => Err(syn::Error::new_spanned(
            attr,
            "`#[host(…)]` goes on a field or a variant, and says nothing on the type itself",
        )),
    }
}

/// A variant's name in camelCase: `InTransit` is `inTransit`.
fn lower_first(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A variant's name in `snake_case`: `NotFound` is `not_found`.
fn snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for ch in name.chars() {
        if ch.is_uppercase() && !out.is_empty() {
            out.push('_');
        }
        out.extend(ch.to_lowercase());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    fn message(result: syn::Result<TokenStream>) -> String {
        match result {
            Ok(tokens) => panic!("the derive must refuse, and wrote {tokens}"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn an_enum_that_cannot_be_a_case_is_refused_with_a_way_out() {
        let tuple: DeriveInput = parse_quote! { enum Mode { Fast, At(u32) } };
        let text = message(from_host_value(&tuple));
        assert!(
            text.contains("the fields of `Mode::At` have no names"),
            "{text}"
        );
        assert!(text.contains("help: write it `At { … }`"), "{text}");
        // The combined derive says it once, not twice.
        let text = message(host_value(&tuple));
        assert_eq!(text.matches("have no names").count(), 1, "{text}");
        let empty: DeriveInput = parse_quote! { enum Never {} };
        assert!(message(into_host_value(&empty)).contains("no variants"));
        let taken: DeriveInput = parse_quote! { enum Mode { At { case: u32 } } };
        assert!(message(into_host_value(&taken)).contains("cannot be called `case`"));
        let clash: DeriveInput = parse_quote! {
            enum Mode { Fast, #[host(rename = "fast")] Quick }
        };
        assert!(message(into_host_value(&clash)).contains("`Fast` and `Quick` of `Mode`"));
    }

    #[test]
    fn a_tuple_or_unit_struct_is_refused() {
        for input in [
            parse_quote! { struct Pair(i32, i32); },
            parse_quote! { struct Marker; },
        ] {
            let text = message(from_host_value(&input));
            assert!(text.contains("named fields"), "{text}");
        }
    }

    #[test]
    fn a_union_is_refused() {
        let input: DeriveInput = parse_quote! { union Bits { a: u32, b: f32 } };
        assert!(message(into_host_value(&input)).contains("union"));
    }

    #[test]
    fn two_fields_with_one_key_are_refused() {
        let input: DeriveInput = parse_quote! {
            struct Clash { a: i32, #[host(rename = "a")] b: i32 }
        };
        let text = message(from_host_value(&input));
        assert!(
            text.contains("two fields of `Clash` are named `a`"),
            "{text}"
        );
    }

    #[test]
    fn a_bad_host_attribute_is_refused() {
        let unknown: DeriveInput = parse_quote! { struct S { #[host(skip)] a: i32 } };
        assert!(message(from_host_value(&unknown)).contains("unknown `host` option"));
        let twice: DeriveInput =
            parse_quote! { struct S { #[host(rename = "x", rename = "y")] a: i32 } };
        assert!(message(from_host_value(&twice)).contains("given twice"));
        let empty: DeriveInput = parse_quote! { struct S { #[host(rename = "")] a: i32 } };
        assert!(message(from_host_value(&empty)).contains("needs a name"));
        let bare: DeriveInput = parse_quote! { struct S { #[host(rename)] a: i32 } };
        assert!(from_host_value(&bare).is_err());
        let outside: DeriveInput = parse_quote! { #[host(rename = "T")] struct S { a: i32 } };
        assert!(message(from_host_value(&outside)).contains("goes on a field or a variant"));
        let not_an_error: DeriveInput = parse_quote! { enum E { #[host(message = "x")] A } };
        assert!(message(from_host_value(&not_an_error)).contains("unknown `host` option"));
    }

    #[test]
    fn a_rename_and_a_raw_identifier_set_the_key() {
        let input: DeriveInput = parse_quote! {
            struct S { #[host(rename = "userName")] user_name: String, r#type: String, plain: i32 }
        };
        let Ok(HostShape::Record(fields)) = host_shape(&input, Direction::From) else {
            panic!("a struct is a record");
        };
        let keys: Vec<String> = fields.into_iter().map(|f| f.key).collect();
        assert_eq!(keys, ["userName", "type", "plain"]);
    }

    #[test]
    fn an_error_that_cannot_be_one_is_refused() {
        let silent: DeriveInput = parse_quote! { enum E { Missing } };
        assert!(message(host_error(&silent)).contains("`Missing` has no message"));
        let reserved: DeriveInput = parse_quote! { enum E { #[host(message = "x")] TimedOut } };
        assert!(message(host_error(&reserved)).contains("`timed_out` is a kind of error Byard"));
        let taken: DeriveInput =
            parse_quote! { enum E { #[host(message = "x")] A { message: String } } };
        assert!(message(host_error(&taken)).contains("cannot be called `message`"));
        let clash: DeriveInput = parse_quote! {
            enum E { #[host(message = "x")] A, #[host(message = "y", rename = "a")] B }
        };
        assert!(message(host_error(&clash)).contains("both of the kind `a`"));
        let record: DeriveInput = parse_quote! { struct E { a: i32 } };
        assert!(message(host_error(&record)).contains("derived for an enum"));
        let unknown: DeriveInput = parse_quote! { enum E { #[host(messag = "x")] A } };
        assert!(message(host_error(&unknown)).contains("unknown `host` option"));
        let empty: DeriveInput = parse_quote! { enum Empty {} };
        assert!(message(host_error(&empty)).contains("no variants"));
    }

    #[test]
    fn a_variant_is_named_as_a_view_writes_one() {
        assert_eq!(lower_first("InTransit"), "inTransit");
        assert_eq!(lower_first("Paid"), "paid");
        assert_eq!(snake_case("NotFound"), "not_found");
        assert_eq!(snake_case("Short"), "short");
    }

    #[test]
    fn every_type_parameter_is_bounded() {
        let input: DeriveInput = parse_quote! {
            struct Page<'a, T, U: Clone = i32> where T: Sized {
                items: Vec<T>,
                next: Option<U>,
                tag: &'a str,
            }
        };
        let tokens = into_host_value(&input).unwrap().to_string();
        assert!(
            tokens.contains("T : :: byard :: bridge :: IntoHostValue"),
            "{tokens}"
        );
        assert!(
            tokens.contains("U : :: byard :: bridge :: IntoHostValue"),
            "{tokens}"
        );
        // The user's own bound stays, and the lifetime is carried.
        assert!(tokens.contains("T : Sized"), "{tokens}");
        assert!(tokens.contains("Page < 'a , T , U >"), "{tokens}");
    }
}
