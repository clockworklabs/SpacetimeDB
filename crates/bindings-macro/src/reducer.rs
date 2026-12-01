use crate::sym;
use crate::util::{check_duplicate, check_duplicate_msg, ident_to_litstr, match_meta, native_test_utils_registration};
use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::parse::Parser as _;
use syn::spanned::Spanned;
use syn::{FnArg, Ident, ItemFn, LitStr, PatType};

#[derive(Default)]
pub(crate) struct ReducerArgs {
    name: Option<LitStr>,
    lifecycle: Option<LifecycleReducer>,
    on_result: Option<syn::Path>,
}

enum LifecycleReducer {
    Init(Span),
    ClientConnected(Span),
    ClientDisconnected(Span),
    Update(Span),
}
impl LifecycleReducer {
    fn to_lifecycle_value(&self) -> Option<TokenStream> {
        let (Self::Init(span) | Self::ClientConnected(span) | Self::ClientDisconnected(span) | Self::Update(span)) =
            *self;
        let name = match self {
            Self::Init(_) => "Init",
            Self::ClientConnected(_) => "OnConnect",
            Self::ClientDisconnected(_) => "OnDisconnect",
            Self::Update(_) => return None,
        };
        let ident = Ident::new(name, span);
        Some(quote_spanned!(span => spacetimedb::rt::LifecycleReducer::#ident))
    }
}

impl ReducerArgs {
    pub(crate) fn parse(input: TokenStream) -> syn::Result<Self> {
        let mut args = Self::default();
        syn::meta::parser(|meta| {
            let mut set_lifecycle = |kind: fn(Span) -> _| -> syn::Result<()> {
                check_duplicate_msg(&args.lifecycle, &meta, "already specified a lifecycle reducer kind")?;
                args.lifecycle = Some(kind(meta.path.span()));
                Ok(())
            };
            match_meta!(match meta {
                sym::init => set_lifecycle(LifecycleReducer::Init)?,
                sym::client_connected => set_lifecycle(LifecycleReducer::ClientConnected)?,
                sym::client_disconnected => set_lifecycle(LifecycleReducer::ClientDisconnected)?,
                sym::update => set_lifecycle(LifecycleReducer::Update)?,
                sym::name => {
                    check_duplicate(&args.name, &meta)?;
                    args.name = Some(meta.value()?.parse()?);
                }
                sym::on_result => {
                    check_duplicate(&args.on_result, &meta)?;
                    let content;
                    syn::parenthesized!(content in meta.input);
                    args.on_result = Some(content.parse()?);
                }
            });
            Ok(())
        })
        .parse2(input)?;
        Ok(args)
    }
}

pub(crate) fn assert_only_lifetime_generics(original_function: &ItemFn, function_kind_plural: &str) -> syn::Result<()> {
    for param in &original_function.sig.generics.params {
        let err = |msg| syn::Error::new_spanned(param, msg);
        match param {
            syn::GenericParam::Lifetime(_) => {}
            syn::GenericParam::Type(_) => {
                return Err(err(format!(
                    "type parameters are not allowed on {function_kind_plural}"
                )));
            }
            syn::GenericParam::Const(_) => {
                return Err(err(format!(
                    "const parameters are not allowed on {function_kind_plural}"
                )));
            }
        }
    }
    Ok(())
}

/// Extract all function parameters, except for `self` ones that aren't allowed.
pub(crate) fn extract_typed_args(original_function: &ItemFn) -> syn::Result<Vec<&PatType>> {
    original_function
        .sig
        .inputs
        .iter()
        .map(|arg| match arg {
            FnArg::Typed(arg) => Ok(arg),
            _ => Err(syn::Error::new_spanned(arg, "expected typed argument")),
        })
        .collect()
}

pub(crate) fn reducer_impl(args: ReducerArgs, original_function: &ItemFn) -> syn::Result<TokenStream> {
    let func_name = &original_function.sig.ident;
    let vis = &original_function.vis;

    let reducer_name = ident_to_litstr(func_name);

    assert_only_lifetime_generics(original_function, "reducers")?;

    let lifecycle = args.lifecycle.iter().filter_map(|lc| lc.to_lifecycle_value());
    let on_result_outbox = args.on_result.as_ref().map(|path| {
        let accessor = &path.segments.last().unwrap().ident;
        quote!(
            const ON_RESULT_OUTBOX: Option<&'static str> =
                Some(spacetimedb::rt::on_result_outbox(#path::#accessor));
        )
    });
    let on_result_typecheck = args.on_result.as_ref().map(|path| {
        let accessor = &path.segments.last().unwrap().ident;
        quote! {
            spacetimedb::rt::on_result_typecheck(#func_name, #path::#accessor);
        }
    });

    let typed_args = extract_typed_args(original_function)?;

    let explicit_name = args.name.as_ref();

    let generate_explicit_names = generate_explicit_names_impl(&reducer_name.value(), func_name, explicit_name);
    let outbox_typecheck = generate_local_outbox_typecheck(func_name, &typed_args);

    // Extract all function parameter names.
    let opt_arg_names = typed_args.iter().map(|arg| {
        if let syn::Pat::Ident(i) = &*arg.pat {
            let name = i.ident.to_string();
            quote!(Some(#name))
        } else {
            quote!(None)
        }
    });

    let arg_tys = typed_args.iter().map(|arg| arg.ty.as_ref()).collect::<Vec<_>>();
    let first_arg_ty = arg_tys.first().into_iter();
    let rest_arg_tys = arg_tys.iter().skip(1);

    // Extract the return type.
    let ret_ty = match &original_function.sig.output {
        syn::ReturnType::Default => None,
        syn::ReturnType::Type(_, t) => Some(&**t),
    }
    .into_iter();

    let register_describer_symbol = format!("__preinit__20_register_describer_{}", reducer_name.value());

    let lt_params = &original_function.sig.generics;
    let lt_where_clause = &lt_params.where_clause;

    let generated_describe_function = quote! {
        #[unsafe(export_name = #register_describer_symbol)]
        pub extern "C" fn __register_describer() {
            spacetimedb::rt::register_reducer::<_, #func_name>(#func_name)
        }
    };
    let test_utils_registration = native_test_utils_registration(quote! {
        __register_describer()
    });

    Ok(quote! {
        const _: () = {
            #generated_describe_function
            #test_utils_registration
        };
        #[allow(non_camel_case_types)]
        #vis struct #func_name { _never: ::core::convert::Infallible }
        const _: () = {
            fn _assert_args #lt_params () #lt_where_clause {
                #(let _ = <#first_arg_ty as spacetimedb::rt::ReducerContextArg>::_ITEM;)*
                #(let _ = <#rest_arg_tys as spacetimedb::rt::ReducerArg>::_ITEM;)*
                #(let _ = <#ret_ty as spacetimedb::rt::IntoReducerResult>::into_result;)*
                #on_result_typecheck
            }
        };
        impl #func_name {
            fn invoke(__ctx: &spacetimedb::ReducerContext, __args: &[u8]) -> spacetimedb::ReducerResult {
                spacetimedb::rt::invoke_reducer(#func_name, __ctx, __args)
            }
        }
        #[automatically_derived]
        impl spacetimedb::rt::FnInfo for #func_name {
            type Invoke = spacetimedb::rt::ReducerFn;
            /// The function kind, which will cause scheduled tables to accept reducers.
            type FnKind = spacetimedb::rt::FnKindReducer;
            const NAME: &'static str = #reducer_name;
            #(const LIFECYCLE: Option<spacetimedb::rt::LifecycleReducer> = Some(#lifecycle);)*
            #on_result_outbox
            const ARG_NAMES: &'static [Option<&'static str>] = &[#(#opt_arg_names),*];
            const INVOKE: Self::Invoke = #func_name::invoke;
        }

        impl spacetimedb::rt::OutboxReceiver for #func_name {
            type Identity = spacetimedb::Identity;
            const NAME: &'static str = <Self as spacetimedb::rt::FnInfo>::NAME;
            const SIGNATURE_HASH: Option<&'static str> = None;
        }

        #generate_explicit_names
        #outbox_typecheck
    })
}

fn generate_local_outbox_typecheck(func_name: &Ident, args: &[&PatType]) -> TokenStream {
    let func_name = func_name.unraw().to_string();
    let macro_name = format_ident!("__spacetimedb_typecheck_outbox_{}", func_name);
    let mut helpers = Vec::new();
    let mut checks = Vec::new();
    for arg in args.iter().skip(1) {
        let syn::Pat::Ident(pattern) = arg.pat.as_ref() else {
            checks.push(quote!(compile_error!(
                "local outbox reducer parameters must have names"
            )));
            continue;
        };
        let param = pattern.ident.unraw();
        let ty = &arg.ty;
        // Every reducer emits these, so their names must not collide with another reducer's.
        // The reducer name's length separates `add` + `name` from `add_name` + a parameter,
        // and the prefix differs from the reducer-level macro's.
        let lookup = format_ident!("__spacetimedb_outbox_param_{}_{}_{}", func_name.len(), func_name, param);
        helpers.push(quote! {
            #[doc(hidden)]
            macro_rules! #lookup {
                (@reject_duplicate $module:ident;) => {};
                (@reject_duplicate $module:ident; ($index:literal, $field:ident : $column_ty:ty as #param), $($rest:tt)*) => {
                    compile_error!(concat!("outbox has multiple columns matching reducer parameter `", stringify!(#param), "`"));
                };
                (@reject_duplicate $module:ident; ($index:literal, $field:ident : $column_ty:ty as $other:ident), $($rest:tt)*) => {
                    $module::#lookup!(@reject_duplicate $module; $($rest)*);
                };
                ($module:ident;) => {{
                    compile_error!(concat!("outbox has no column matching reducer parameter `", stringify!(#param), "`"));
                    0u16
                }};
                ($module:ident; ($index:literal, $field:ident : $column_ty:ty as #param), $($rest:tt)*) => {{
                    #[allow(unused_imports)]
                    use $module::*;
                    let _ = |x: $column_ty| { let _: #ty = x; };
                    $module::#lookup!(@reject_duplicate $module; $($rest)*);
                    $index
                }};
                ($module:ident; ($index:literal, $field:ident : $column_ty:ty as $other:ident), $($rest:tt)*) => {
                    $module::#lookup!($module; $($rest)*)
                };
            }
            #[doc(hidden)]
            #[allow(unused_imports)]
            pub(crate) use #lookup;
        });
        checks.push(quote!(__outbox_receiver::#lookup!(__outbox_receiver; $($columns)*)));
    }
    quote! {
        #(#helpers)*
        #[doc(hidden)]
        macro_rules! #macro_name {
            ($module:path, { $($columns:tt)* }) => {{
                #[allow(unused_imports)]
                use $module as __outbox_receiver;
                &[#(#checks),*]
            }};
        }
        #[doc(hidden)]
        #[allow(unused_imports)]
        pub(crate) use #macro_name;
    }
}

pub(crate) fn generate_explicit_names_impl(
    func_name: &str,
    func_handle: &Ident,
    explicit_name: Option<&LitStr>,
) -> TokenStream {
    let mut explicit_names_body = Vec::new();

    // Table name
    if let Some(explicit_name) = explicit_name {
        explicit_names_body.push(quote! {
            names.insert_function(
                #func_name,
                #explicit_name,
            );
        });
    };

    quote! {

        impl spacetimedb::rt::ExplicitNames for #func_handle {
            fn explicit_names() -> spacetimedb::spacetimedb_lib::ExplicitNames {
                let mut names = spacetimedb::spacetimedb_lib::ExplicitNames::default();
                #(#explicit_names_body)*
                names
            }
        }
    }
}
