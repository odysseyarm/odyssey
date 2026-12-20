//! Attribute and derive macros for `odyssey-protocol`.
//!
//! Every wire type repeats the same feature-gated derives. `protocol_type`
//! prepends them so a type only spells out what differs.

use proc_macro::TokenStream;
use quote::quote;

mod postcard_schema;

/// Derives `postcard_schema::Schema` to match the type's serde wire layout.
///
/// `#[postcard_type = "..."]` on a field names the type of its wire form. A serde attribute that
/// changes the layout in a way the derive does not model is a compile error.
#[proc_macro_derive(PostcardSchema, attributes(postcard_type))]
pub fn postcard_schema(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    postcard_schema::expand(input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Derives `defmt::Format`, serde and minicbor, each behind its feature.
///
/// `no_cbor` skips minicbor, for types another type carries through a
/// `serde(from = ..., into = ...)`.
///
/// `#[device_to_host]` on an enum variant's field makes firmware (`device` without `std`)
/// reject that payload instead of linking a decoder for something it only ever sends.
///
/// The [executable Version example](https://github.com/odysseyarm/odyssey/blob/master/crates/odyssey-protocol/tests/protocol_type.rs)
/// checks the C layout and feature-gated wire encodings of a one-field struct.
#[proc_macro_attribute]
pub fn protocol_type(args: TokenStream, item: TokenStream) -> TokenStream {
    let cbor = match args.to_string().trim() {
        "" => true,
        "no_cbor" => false,
        other => {
            let message = format!("unknown protocol_type argument: {other}");
            return quote!(compile_error!(#message);).into();
        }
    };

    let minicbor = cbor.then(|| {
        quote! {
            #[cfg_attr(
                feature = "minicbor",
                derive(::minicbor::Encode, ::minicbor::Decode, ::minicbor::CborLen)
            )]
        }
    });
    let mut item = syn::parse_macro_input!(item as syn::DeriveInput);
    if let syn::Data::Enum(data) = &mut item.data {
        for field in data
            .variants
            .iter_mut()
            .flat_map(|variant| &mut variant.fields)
        {
            let attrs = field.attrs.len();
            field
                .attrs
                .retain(|attr| !attr.path().is_ident("device_to_host"));
            if field.attrs.len() == attrs {
                continue;
            }
            field.attrs.push(syn::parse_quote! {
                #[cfg_attr(
                    all(feature = "serde", feature = "device", not(feature = "std")),
                    serde(deserialize_with = "crate::serde_reject::device_to_host")
                )]
            });
            field.attrs.push(syn::parse_quote! {
                #[cfg_attr(
                    all(feature = "minicbor", feature = "device", not(feature = "std")),
                    cbor(decode_with = "crate::cbor::reject_device_to_host")
                )]
            });
        }
    }

    quote! {
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        #[derive(::odyssey_protocol_macros::PostcardSchema)]
        #minicbor
        #item
    }
    .into()
}
