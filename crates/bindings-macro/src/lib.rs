//! Defines procedural macros like `#[spacetimedb::table]`,
//! simplifying writing SpacetimeDB modules in Rust.

// DO NOT WRITE (public) DOCS IN THIS MODULE.
// Docs should be written in the `spacetimedb` crate (i.e. `bindings/`) at reexport sites
// using `#[doc(inline)]`.
// We do this so that links to library traits, structs, etc can resolve correctly.
//
// (private documentation for the macro authors is totally fine here and you SHOULD write that!)

mod environment;
mod http;
mod migration;
mod procedure;
mod reducer;
mod sats;
mod table;
mod util;
mod view;

use self::util::{cvt_attr, cvt_attr_mut, ok_or_compile_error};
use proc_macro::TokenStream as StdTokenStream;
use proc_macro2::TokenStream;
use quote::quote;
use std::time::Duration;
use syn::{parse::ParseStream, Attribute};
use syn::{ItemConst, ItemFn};

#[proc_macro_attribute]
pub fn procedure(args: StdTokenStream, item: StdTokenStream) -> StdTokenStream {
    cvt_attr::<ItemFn>(args, item, quote!(), |args, original_function| {
        let args = procedure::ProcedureArgs::parse(args)?;
        procedure::procedure_impl(args, original_function)
    })
}

#[proc_macro_attribute]
pub fn reducer(args: StdTokenStream, item: StdTokenStream) -> StdTokenStream {
    cvt_attr::<ItemFn>(args, item, quote!(), |args, original_function| {
        let args = reducer::ReducerArgs::parse(args)?;
        reducer::reducer_impl(args, original_function)
    })
}

#[proc_macro_attribute]
pub fn table(args: StdTokenStream, item: StdTokenStream) -> StdTokenStream {
    expand_table(args, item, false)
}

#[proc_macro_attribute]
pub fn view(args: StdTokenStream, item: StdTokenStream) -> StdTokenStream {
    let item_ts: TokenStream = item.into();
    let original_function = match syn::parse2::<ItemFn>(item_ts.clone()) {
        Ok(f) => f,
        Err(e) => return TokenStream::from_iter([item_ts, e.into_compile_error()]).into(),
    };
    let args = match view::ViewArgs::parse(args.into(), &original_function.sig.ident) {
        Ok(a) => a,
        Err(e) => return TokenStream::from_iter([item_ts, e.into_compile_error()]).into(),
    };
    match view::view_impl(args, &original_function) {
        Ok(ts) => ts.into(),
        Err(e) => TokenStream::from_iter([item_ts, e.into_compile_error()]).into(),
    }
}

#[proc_macro_attribute]
pub fn http_handler(args: StdTokenStream, item: StdTokenStream) -> StdTokenStream {
    ok_or_compile_error(|| {
        let item_ts: TokenStream = item.into();
        let original_function: ItemFn = syn::parse2(item_ts)?;
        http::handler_impl(args.into(), &original_function)
    })
}

#[proc_macro_attribute]
pub fn http_router(args: StdTokenStream, item: StdTokenStream) -> StdTokenStream {
    ok_or_compile_error(|| {
        let item_ts: TokenStream = item.into();
        let original_function: ItemFn = syn::parse2(item_ts)?;
        http::router_impl(args.into(), &original_function)
    })
}

/// Expands an outbox table emitted by generated receiver bindings. A custom
/// accessor comes from a `macro_rules!` metavariable, so its span must be reset
/// before table codegen to keep generated method bindings hygienic.
#[proc_macro_attribute]
pub fn generated_outbox_table(args: StdTokenStream, item: StdTokenStream) -> StdTokenStream {
    expand_table(args, item, true)
}

fn expand_table(args: StdTokenStream, item: StdTokenStream, reset_accessor_span: bool) -> StdTokenStream {
    // put this on the struct so we don't get unknown attribute errors
    let derive_table_helper: syn::Attribute = derive_table_helper_attr();

    ok_or_compile_error(|| {
        let item = TokenStream::from(item);
        let mut derive_input: syn::DeriveInput = syn::parse2(item.clone())?;

        // Add `derive(__TableHelper)` only if it's not already in the attributes of the `derive_input.`
        // If multiple `#[table]` attributes are applied to the same `struct` item,
        // this will ensure that we don't emit multiple conflicting implementations
        // for traits like `SpacetimeType`, `Serialize` and `Deserialize`.
        //
        // We need to push at the end, rather than the beginning,
        // because rustc expands attribute macros (including derives) top-to-bottom,
        // and we need *all* `#[table]` attributes *before* the `derive(__TableHelper)`.
        // This way, the first `table` will insert a `derive(__TableHelper)`,
        // and all subsequent `#[table]`s on the same `struct` will see it,
        // and not add another.
        //
        // Note, thank goodness, that `syn`'s `PartialEq` impls (provided with the `extra-traits` feature)
        // skip any [`Span`]s contained in the items,
        // thereby comparing for syntactic rather than structural equality. This shouldn't matter,
        // since we expect that the `derive_table_helper` will always have the same [`Span`]s,
        // but it's nice to know.
        if !derive_input.attrs.contains(&derive_table_helper) {
            derive_input.attrs.push(derive_table_helper);
        }

        let args = TokenStream::from(args);
        // rustc resolves field cfg_attr predicates before derives, but after attribute
        // macros. Defer these tables to the helper, keeping ordinary table diagnostics
        // attached to the original attribute macro.
        if let syn::Data::Struct(data) = &derive_input.data
            && data
                .fields
                .iter()
                .flat_map(|f| &f.attrs)
                .any(|a| a.path().is_ident("cfg_attr"))
        {
            derive_input
                .attrs
                .push(syn::parse_quote!(#[__stdb_table(#reset_accessor_span, #args)]));
            return Ok(quote!(#derive_input));
        }
        let generated = generate_table(args, &derive_input, reset_accessor_span)?;
        Ok(quote!(#derive_input #generated))
    })
}

fn generate_table(args: TokenStream, item: &syn::DeriveInput, reset_accessor_span: bool) -> syn::Result<TokenStream> {
    let mut args = table::TableArgs::parse(args, proc_macro2::Span::call_site(), &item.ident)?;
    if reset_accessor_span {
        args.use_call_site_accessor_span();
    }
    table::table_impl(args, item)
}

#[proc_macro_attribute]
pub fn migration(args: StdTokenStream, item: StdTokenStream) -> StdTokenStream {
    cvt_attr_mut::<syn::ItemMod>(args, item, |args, mod_| {
        let args = migration::MigrationArgs::parse(args)?;
        migration::migration_impl(args, mod_)
    })
}

mod sym {
    /// A symbol known at compile-time against
    /// which identifiers and paths may be matched.
    pub struct Symbol(&'static str);

    macro_rules! symbol {
        ($ident:ident) => {
            symbol!($ident, $ident);
        };
        ($const:ident, $ident:ident) => {
            #[allow(non_upper_case_globals)]
            #[doc = concat!("Matches `", stringify!($ident), "`.")]
            pub const $const: Symbol = Symbol(stringify!($ident));
        };
    }

    symbol!(accessor);
    symbol!(at);
    symbol!(auto_inc);
    symbol!(btree);
    symbol!(cache_policy);
    symbol!(allow_file_upload);
    symbol!(allow_file_delete);
    symbol!(client_connected);
    symbol!(client_disconnected);
    symbol!(column);
    symbol!(columns);
    symbol!(crate_, crate);
    symbol!(default);
    symbol!(direct);
    symbol!(event);
    symbol!(function);
    symbol!(hash);
    symbol!(index);
    symbol!(init);
    symbol!(name);
    symbol!(no_requirement);
    symbol!(primary_key);
    symbol!(private);
    symbol!(public);
    symbol!(repr);
    symbol!(required_in_memory);
    symbol!(required_on_disk);
    symbol!(sats);
    symbol!(scheduled);
    symbol!(outbox);
    symbol!(on_result);
    symbol!(param);
    symbol!(target);
    symbol!(unique);
    symbol!(update);

    symbol!(u8);
    symbol!(i8);
    symbol!(u16);
    symbol!(i16);
    symbol!(u32);
    symbol!(i32);
    symbol!(u64);
    symbol!(i64);
    symbol!(u128);
    symbol!(i128);
    symbol!(f32);
    symbol!(f64);

    impl PartialEq<Symbol> for syn::Ident {
        fn eq(&self, sym: &Symbol) -> bool {
            *self == *sym.0
        }
    }
    impl PartialEq<Symbol> for &syn::Ident {
        fn eq(&self, sym: &Symbol) -> bool {
            *self == sym.0
        }
    }
    impl PartialEq<Symbol> for syn::Path {
        fn eq(&self, sym: &Symbol) -> bool {
            self.is_ident(sym)
        }
    }
    impl PartialEq<Symbol> for &syn::Path {
        fn eq(&self, sym: &Symbol) -> bool {
            self.is_ident(sym)
        }
    }
    impl std::fmt::Display for Symbol {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }
    impl std::borrow::Borrow<str> for Symbol {
        fn borrow(&self) -> &str {
            self.0
        }
    }
}

/// It turns out to be shockingly difficult to construct an [`Attribute`].
/// That type is not [`Parse`], instead having two distinct methods
/// for parsing "inner" vs "outer" attributes.
///
/// We need this [`Attribute`] in [`table`] so that we can "pushnew" it
/// onto the end of a list of attributes. See comments within [`table`].
fn derive_table_helper_attr() -> Attribute {
    syn::parse_quote!(#[derive(spacetimedb::__TableHelper)])
}

/// Special alias for `derive(SpacetimeType)`, aka [`schema_type`], for use by [`table`].
///
/// Provides helper attributes for `#[spacetimedb::table]`, so that we don't get unknown attribute errors.
#[doc(hidden)]
#[proc_macro_derive(
    __TableHelper,
    attributes(sats, unique, auto_inc, primary_key, target, index, default, param, __stdb_table)
)]
pub fn table_helper(input: StdTokenStream) -> StdTokenStream {
    ok_or_compile_error(|| {
        let item = syn::parse::<syn::DeriveInput>(input)?;
        let mut generated = derive_schema_type(&item)?;
        for attr in item.attrs.iter().filter(|attr| attr.path().is_ident("__stdb_table")) {
            generated.extend(attr.parse_args_with(|input: ParseStream| {
                let reset = input.parse::<syn::LitBool>()?;
                input.parse::<syn::Token![,]>()?;
                generate_table(input.parse()?, &item, reset.value)
            })?);
        }
        Ok(generated)
    })
}

/// Alias for `derive(SpacetimeType)` used on the items of a `#[spacetimedb::migration]` module.
///
/// Unlike `SpacetimeType`, this does not register the type with the module,
/// since the types in a migration's `dropped` module belong to the old schema
/// and are only added to the migration's own typespace, via its tables.
/// Also provides the helper attributes for tables, like [`table_helper`].
#[doc(hidden)]
#[proc_macro_derive(
    __MigrationTypeHelper,
    attributes(sats, unique, auto_inc, primary_key, index, default)
)]
pub fn migration_type_helper(input: StdTokenStream) -> StdTokenStream {
    sats_derive(input, true, |ty| {
        TokenStream::from_iter([
            sats::derive_satstype(ty),
            sats::derive_deserialize(ty),
            sats::derive_serialize(ty),
        ])
    })
}

#[proc_macro]
pub fn duration(input: StdTokenStream) -> StdTokenStream {
    let dur = syn::parse_macro_input!(input with parse_duration);
    let (secs, nanos) = (dur.as_secs(), dur.subsec_nanos());
    quote!({
        const DUR: ::core::time::Duration = ::core::time::Duration::new(#secs, #nanos);
        DUR
    })
    .into()
}

fn parse_duration(input: ParseStream) -> syn::Result<Duration> {
    let lookahead = input.lookahead1();
    let (s, span) = if lookahead.peek(syn::LitStr) {
        let s = input.parse::<syn::LitStr>()?;
        (s.value(), s.span())
    } else if lookahead.peek(syn::LitInt) {
        let i = input.parse::<syn::LitInt>()?;
        (i.to_string(), i.span())
    } else {
        return Err(lookahead.error());
    };
    humantime::parse_duration(&s).map_err(|e| syn::Error::new(span, format_args!("can't parse as duration: {e}")))
}

/// A helper for the common bits of the derive macros.
fn sats_derive(
    input: StdTokenStream,
    assume_in_module: bool,
    logic: impl FnOnce(&sats::SatsType) -> TokenStream,
) -> StdTokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    let crate_fallback = if assume_in_module {
        quote!(spacetimedb::spacetimedb_lib)
    } else {
        quote!(spacetimedb_lib)
    };
    sats::sats_type_from_derive(&input, crate_fallback)
        .map(|ty| logic(&ty))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

#[proc_macro_derive(Deserialize, attributes(sats))]
pub fn deserialize(input: StdTokenStream) -> StdTokenStream {
    sats_derive(input, false, sats::derive_deserialize)
}

#[proc_macro_derive(Serialize, attributes(sats))]
pub fn serialize(input: StdTokenStream) -> StdTokenStream {
    sats_derive(input, false, sats::derive_serialize)
}

#[proc_macro_derive(SpacetimeType, attributes(sats))]
pub fn schema_type(input: StdTokenStream) -> StdTokenStream {
    ok_or_compile_error(|| derive_schema_type(&syn::parse(input)?))
}

fn derive_schema_type(item: &syn::DeriveInput) -> syn::Result<TokenStream> {
    let ty = &sats::sats_type_from_derive(item, quote!(spacetimedb::spacetimedb_lib))?;
    let ident = ty.ident;
    let name = &ty.name;

    let krate = &ty.krate;
    Ok(TokenStream::from_iter([
        sats::derive_satstype(ty),
        sats::derive_deserialize(ty),
        sats::derive_serialize(ty),
        // unfortunately, generic types don't work in modules at the moment.
        quote!(#krate::__make_register_reftype!(#ident, #name);),
    ]))
}

#[proc_macro_attribute]
pub fn client_visibility_filter(args: StdTokenStream, item: StdTokenStream) -> StdTokenStream {
    ok_or_compile_error(|| {
        if !args.is_empty() {
            return Err(syn::Error::new_spanned(
                TokenStream::from(args),
                "The `client_visibility_filter` attribute does not accept arguments",
            ));
        }

        let item: ItemConst = syn::parse(item)?;
        let rls_ident = &item.ident;
        let register_func = util::preinit(
            20,
            "register_row_level_security",
            rls_ident,
            true,
            quote!(spacetimedb::rt::register_row_level_security(#rls_ident.sql_text())),
        );

        Ok(quote! {
            #item

            #register_func
        })
    })
}

/// Known setting names and their registration code generators.
const KNOWN_SETTINGS: &[&str] = &["CASE_CONVERSION_POLICY"];

#[proc_macro_attribute]
pub fn settings(args: StdTokenStream, item: StdTokenStream) -> StdTokenStream {
    ok_or_compile_error(|| {
        if !args.is_empty() {
            return Err(syn::Error::new_spanned(
                TokenStream::from(args),
                "The `settings` attribute does not accept arguments",
            ));
        }

        let item: ItemConst = syn::parse(item)?;
        let ident = &item.ident;
        let ident_str = ident.to_string();

        if !KNOWN_SETTINGS.contains(&ident_str.as_str()) {
            return Err(syn::Error::new_spanned(
                ident,
                format!(
                    "unknown setting `{ident_str}`. Known settings: {}",
                    KNOWN_SETTINGS.join(", ")
                ),
            ));
        }

        // Generate the registration call based on the setting name.
        let register_call = match ident_str.as_str() {
            "CASE_CONVERSION_POLICY" => quote! {
                spacetimedb::rt::register_case_conversion_policy(#ident)
            },
            _ => unreachable!("validated above"),
        };

        // Use a fixed export name so that two `#[spacetimedb::settings]` consts
        // for the same setting produce a linker error (duplicate symbol).
        let register_func = util::preinit(5, "register_setting", ident_str, true, register_call);

        Ok(quote! {
            #item

            #register_func
        })
    })
}

#[proc_macro_attribute]
pub fn env(args: StdTokenStream, item: StdTokenStream) -> StdTokenStream {
    ok_or_compile_error(|| environment::expand(args.into(), syn::parse(item)?))
}

#[proc_macro_derive(EnvironmentValue, attributes(env))]
pub fn derive_environment_value(item: StdTokenStream) -> StdTokenStream {
    ok_or_compile_error(|| environment::value::derive(syn::parse(item)?))
}
