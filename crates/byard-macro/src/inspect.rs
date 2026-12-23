//! What the macros write for an inspect tool (RFC-0077 Q4), only with this
//! crate's `inspect` feature, which `byard`'s `inspect` feature turns on.
//!
//! Each function answers no tokens without the feature, and the callers
//! splice that in as nothing, so an app that does not ask for inspection compiles
//! the same tokens it compiled before the feature existed (the snapshots in
//! `tests/snapshots` hold that). With it, a field is written through
//! `::byard::bridge::inspect::specialize`: by value when its type has
//! `InspectValue`, by its type's name when it has not, chosen at compile time
//! so no field type has to have the trait.

use proc_macro2::TokenStream;

/// `impl InspectFields` for a `#[byard_controller]` struct.
#[cfg(feature = "inspect")]
pub fn controller_struct(input: &syn::ItemStruct) -> TokenStream {
    use quote::quote;
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let writes = field_writes(&input.fields, &quote!(__out));
    quote! {
        impl #impl_generics ::byard::bridge::InspectFields for #name #ty_generics #where_clause {
            fn write_fields(&self, __out: &mut ::byard::bridge::FieldsWriter) {
                #[allow(unused_imports)]
                use ::byard::bridge::inspect::specialize::{ByType as _, ByValue as _};
                #(#writes)*
            }
        }
    }
}

#[cfg(not(feature = "inspect"))]
pub fn controller_struct(_input: &syn::ItemStruct) -> TokenStream {
    TokenStream::new()
}

/// `Controller::inspect_fields` for a `#[byard_controller] impl`: the
/// struct's fields when it implements `InspectFields`, none when it does not
/// (a struct without the attribute).
#[cfg(feature = "inspect")]
pub fn controller_impl() -> TokenStream {
    use quote::quote;
    quote! {
        fn inspect_fields(&self, __out: &mut ::byard::bridge::FieldsWriter) {
            #[allow(unused_imports)]
            use ::byard::bridge::inspect::specialize::{WithFields as _, WithoutFields as _};
            (&::byard::bridge::inspect::specialize::Probe(self)).fields_to(__out);
        }
    }
}

#[cfg(not(feature = "inspect"))]
pub fn controller_impl() -> TokenStream {
    TokenStream::new()
}

/// `impl InspectValue` for a struct that derives `IntoHostValue`: a record of
/// its fields, each under the name it has in the record.
#[cfg(feature = "inspect")]
pub fn record(
    input: &syn::DeriveInput,
    generics: &syn::Generics,
    fields: &[(&syn::Ident, &str)],
) -> TokenStream {
    use quote::quote;
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let writes = fields.iter().map(|(ident, key)| {
        quote! {
            (&::byard::bridge::inspect::specialize::Probe(&self.#ident)).field_to(#key, __fields);
        }
    });
    quote! {
        impl #impl_generics ::byard::bridge::InspectValue for #name #ty_generics #where_clause {
            fn inspect(&self, __out: &mut ::byard::bridge::ValueWriter) {
                __out.record(|__fields| {
                    #[allow(unused_imports)]
                    use ::byard::bridge::inspect::specialize::{ByType as _, ByValue as _};
                    #(#writes)*
                });
            }
        }
    }
}

#[cfg(not(feature = "inspect"))]
pub fn record(
    _input: &syn::DeriveInput,
    _generics: &syn::Generics,
    _fields: &[(&syn::Ident, &str)],
) -> TokenStream {
    TokenStream::new()
}

/// A variant of an enum for [`cases`]: the pattern that takes it apart, its
/// case, and the variable and the name of each of its fields.
pub type Case<'a> = (TokenStream, &'a str, Vec<(syn::Ident, &'a str)>);

/// `impl InspectValue` for an enum that derives `IntoHostValue`: its case, as a
/// view has it.
#[cfg(feature = "inspect")]
pub fn cases(
    input: &syn::DeriveInput,
    generics: &syn::Generics,
    cases: &[Case<'_>],
) -> TokenStream {
    use quote::quote;
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let arms = cases.iter().map(|(pattern, case, fields)| {
        if fields.is_empty() {
            return quote!(#pattern => __out.text(#case),);
        }
        let writes = fields.iter().map(|(var, key)| {
            quote! {
                (&::byard::bridge::inspect::specialize::Probe(#var)).field_to(#key, __fields);
            }
        });
        quote! {
            #pattern => __out.record(|__fields| {
                #[allow(unused_imports)]
                use ::byard::bridge::inspect::specialize::{ByType as _, ByValue as _};
                __fields.field("case", #case);
                #(#writes)*
            }),
        }
    });
    quote! {
        impl #impl_generics ::byard::bridge::InspectValue for #name #ty_generics #where_clause {
            fn inspect(&self, __out: &mut ::byard::bridge::ValueWriter) {
                match self { #(#arms)* }
            }
        }
    }
}

#[cfg(not(feature = "inspect"))]
pub fn cases(
    _input: &syn::DeriveInput,
    _generics: &syn::Generics,
    _cases: &[Case<'_>],
) -> TokenStream {
    TokenStream::new()
}

/// One write to `out` for each field of a struct, named by its name, or by
/// its index in a tuple struct.
#[cfg(feature = "inspect")]
fn field_writes(fields: &syn::Fields, out: &TokenStream) -> Vec<TokenStream> {
    use quote::quote;
    fields
        .iter()
        .enumerate()
        .map(|(at, field)| {
            let (member, key) = field.ident.as_ref().map_or_else(
                || {
                    let index = syn::Index::from(at);
                    (quote!(#index), at.to_string())
                },
                |ident| (quote!(#ident), ident.to_string()),
            );
            // A field that is only there on some systems is only written there.
            let when = field.attrs.iter().filter(|a| a.path().is_ident("cfg"));
            quote! {
                #(#when)*
                (&::byard::bridge::inspect::specialize::Probe(&self.#member)).field_to(#key, #out);
            }
        })
        .collect()
}
