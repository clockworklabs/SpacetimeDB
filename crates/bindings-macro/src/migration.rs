use heck::ToUpperCamelCase;
use proc_macro2::{Ident, Span, TokenStream};
use quote::quote;
use syn::parse::{ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::{parse_quote, Result, Token};

use crate::util::{check_duplicate, match_meta, preinit, superize_path, HexLiteral};
use crate::{sats, sym};

pub(crate) struct MigrationArgs {
    function: syn::Path,
    hash: HexLiteral<32>,
}

impl MigrationArgs {
    pub(crate) fn parse(input: TokenStream) -> syn::Result<Self> {
        let mut hash = None;
        let mut function = None;
        syn::meta::parser(|meta| {
            match_meta!(match meta {
                sym::function => {
                    check_duplicate(&function, &meta)?;
                    function = Some(meta.value()?.parse()?);
                }
                sym::hash => {
                    check_duplicate(&hash, &meta)?;
                    hash = Some(meta.value()?.parse()?);
                }
            });
            Ok(())
        })
        .parse2(input)?;
        let hash = hash.ok_or_else(|| syn::Error::new(Span::call_site(), "must specify hash"))?;
        let function = function.ok_or_else(|| syn::Error::new(Span::call_site(), "must specify function"))?;

        Ok(MigrationArgs { hash, function })
    }
}

pub(crate) struct MigrationData {
    pub(crate) tablehandle_idents: Vec<Ident>,
    pub(crate) db_view_ident: Ident,
}

pub(crate) fn migration_impl(args: MigrationArgs, mod_: &mut syn::ItemMod) -> Result<TokenStream> {
    let Some((_, content)) = &mut mod_.content else {
        return Err(syn::Error::new_spanned(
            mod_,
            "#[spacetimedb::migration] must be applied to an inline module",
        ));
    };

    let mod_ident = &mod_.ident;
    let db_view_ident = Ident::new(&mod_ident.to_string().to_upper_camel_case(), mod_ident.span());

    let mut migration_data = MigrationData {
        tablehandle_idents: vec![],
        db_view_ident: db_view_ident.clone(),
    };

    let mut error: Option<syn::Error> = None;
    let mut add_error = |e| {
        if let Some(error) = &mut error {
            error.combine(e)
        } else {
            error = Some(e)
        }
    };

    let mut extra_items: Vec<TokenStream> = vec![];

    for item in &mut *content {
        for result in process_item(item, &mut migration_data).unwrap_or_else(|e| vec![Err(e)]) {
            match result {
                Ok(tokens) => extra_items.push(tokens),
                Err(e) => add_error(e),
            }
        }
    }

    for tokens in extra_items {
        (|input: ParseStream| {
            while !input.is_empty() {
                content.push(input.parse()?);
            }
            Ok(())
        })
        .parse2(tokens)
        .expect("bad output from table_impl");
    }

    let register = quote!(spacetimedb::rt::register_migration::<#db_view_ident>());
    let register_func = preinit(20, "register_migration", args.hash.as_hex(), false, register);

    let hash_array = args.hash.to_array();
    let function = superize_path(args.function);
    let table_idents = &migration_data.tablehandle_idents;
    content.extend([
        parse_quote!(#[non_exhaustive] pub(super) struct #db_view_ident { db: spacetimedb::Local }),
        parse_quote! {
            impl spacetimedb::rt::MigrationModule for #db_view_ident {
                const HASH: spacetimedb::spacetimedb_lib::Hash = spacetimedb::spacetimedb_lib::Hash::from_byte_array(#hash_array);
                fn invoke(db: spacetimedb::Local) -> Result<(), Box<str>> {
                    spacetimedb::rt::invoke_migration(#function, db.clone(), Self { db })
                }
                fn describe_tables(migration: &mut spacetimedb::rt::MigrationBuilder) {
                    #(migration.add_table::<#table_idents>();)*
                }
            }
        },
        syn::parse2(register_func).unwrap(),
    ]);

    let error = error.map(syn::Error::into_compile_error);

    Ok(quote!(use #mod_ident::#db_view_ident; #error))
}

fn process_item(item: &mut syn::Item, migration: &mut MigrationData) -> Result<Vec<Result<TokenStream>>> {
    let struc = match item {
        syn::Item::Struct(struc) => struc,
        syn::Item::Enum(enu) => {
            if let syn::Visibility::Inherited = enu.vis {
                enu.vis = parse_quote!(pub(super));
            }
            replace_spacetimetype_derive(&mut enu.attrs)?;
            return Ok(Default::default());
        }
        _ => return Err(syn::Error::new_spanned(item, "must be struct or enum")),
    };
    if let syn::Visibility::Inherited = struc.vis {
        struc.vis = parse_quote!(pub(super));
    }
    replace_spacetimetype_derive(&mut struc.attrs)?;
    let attrs = struc
        .attrs
        .extract_if(.., |attr| {
            attr.path().segments.last().is_some_and(|x| x.ident == "table")
        })
        .collect::<Vec<_>>();
    if attrs.is_empty() {
        return Ok(Default::default());
    }

    let derive_helper = migration_type_helper_attr();
    if !struc.attrs.contains(&derive_helper) {
        struc.attrs.push(derive_helper);
    }

    let sats_ty = sats::extract_sats_type_from_item_struct(struc, quote!(spacetimedb::spacetimedb_lib))?;
    Ok(attrs
        .into_iter()
        .map(|attr| {
            let args = attr.meta.require_list()?.tokens.clone();
            let args = crate::table::TableArgs::parse(args, attr.bracket_token.span.join(), &struc.ident)?;
            crate::table::table_impl_inner(args, &struc.vis, &sats_ty, Some(migration))
        })
        .collect())
}

fn migration_type_helper_attr() -> syn::Attribute {
    parse_quote!(#[derive(spacetimedb::__MigrationTypeHelper)])
}

/// Swaps `derive(SpacetimeType)` for `derive(__MigrationTypeHelper)`.
///
/// `SpacetimeType` registers the type with the module, which would put the old schema's types
/// into the new module's typespace, and collide with any type of the same name in the new module.
fn replace_spacetimetype_derive(attrs: &mut [syn::Attribute]) -> Result<()> {
    for attr in attrs {
        if !attr.path().is_ident("derive") {
            continue;
        }
        let mut paths = attr.parse_args_with(Punctuated::<syn::Path, Token![,]>::parse_terminated)?;
        let mut changed = false;
        for path in &mut paths {
            if path.segments.last().is_some_and(|seg| seg.ident == "SpacetimeType") {
                *path = parse_quote!(spacetimedb::__MigrationTypeHelper);
                changed = true;
            }
        }
        if changed {
            *attr = parse_quote!(#[derive(#paths)]);
        }
    }
    Ok(())
}
