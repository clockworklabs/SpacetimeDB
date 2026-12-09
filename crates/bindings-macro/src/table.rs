use crate::migration::MigrationData;
use crate::sats;
use crate::sym;
use crate::util::preinit;
use crate::util::{check_duplicate, check_duplicate_msg, match_meta, native_test_utils_registration};
use core::slice;
use heck::ToSnakeCase;
use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned, ToTokens};
use std::borrow::Cow;
use syn::ext::IdentExt;
use syn::meta::ParseNestedMeta;
use syn::parse::Parse;
use syn::parse::Parser as _;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::LitStr;
use syn::{parse_quote, Ident, Path, Token};

pub(crate) struct TableArgs {
    access: Option<TableAccess>,
    name: Option<LitStr>,
    scheduled: Option<ScheduledArg>,
    outbox: Option<OutboxArg>,
    accessor: Ident,
    indices: Vec<IndexArg>,
    event: Option<Span>,
    cache_policy: Option<Ident>,
}

enum TableAccess {
    Public(Span),
    Private(Span),
}

impl TableAccess {
    fn to_value(&self) -> TokenStream {
        let (TableAccess::Public(span) | TableAccess::Private(span)) = *self;
        let name = match self {
            TableAccess::Public(_) => "Public",
            TableAccess::Private(_) => "Private",
        };
        let ident = Ident::new(name, span);
        quote_spanned!(span => spacetimedb::table::TableAccess::#ident)
    }
}

struct ScheduledArg {
    span: Span,
    reducer_or_procedure: Path,
    at: Option<Ident>,
}

struct OutboxArg {
    span: Span,
    receiver_reducer: Path,
}

struct IndexArg {
    accessor: Ident,
    canonical_name: Option<LitStr>,
    is_unique: bool,
    kind: IndexType,
}

impl IndexArg {
    fn new(accessor: Ident, kind: IndexType, canonical_name: Option<LitStr>) -> Self {
        // We don't know if its unique yet.
        // We'll discover this once we have collected constraints.
        let is_unique = false;
        Self {
            canonical_name,
            accessor,
            is_unique,
            kind,
        }
    }
}

enum IndexType {
    BTree { columns: Vec<Ident> },
    Hash { columns: Vec<Ident> },
    Direct { column: Ident },
}

impl TableArgs {
    pub(crate) fn use_call_site_accessor_span(&mut self) {
        self.accessor.set_span(Span::call_site());
    }

    pub(crate) fn parse(input: TokenStream, call_site: Span, struct_ident: &Ident) -> syn::Result<Self> {
        let mut access = None;
        let mut scheduled = None;
        let mut outbox = None;
        let mut accessor = None;
        let mut name: Option<LitStr> = None;
        let mut indices = Vec::new();
        let mut event = None;
        let mut cache_policy = None;
        syn::meta::parser(|meta| {
            match_meta!(match meta {
                sym::public => {
                    check_duplicate_msg(&access, &meta, "already specified access level")?;
                    access = Some(TableAccess::Public(meta.path.span()));
                }
                sym::private => {
                    check_duplicate_msg(&access, &meta, "already specified access level")?;
                    access = Some(TableAccess::Private(meta.path.span()));
                }
                sym::accessor => {
                    check_duplicate(&accessor, &meta)?;
                    let value = meta.value()?;
                    accessor = Some(value.parse()?);
                }
                sym::name => {
                    check_duplicate(&name, &meta)?;
                    let value = meta.value()?;
                    // `fork` as a way to do lookahead `peek`, so that below when we parse as the `LitStr` we actually want,
                    // it works.
                    if let Ok(sym) = value.fork().parse::<Ident>() {
                        // The update from SpacetimeDB 1.* to 2.* changes `name =` to `accessor =`,
                        // and uses `name =` for a different thing. Now, only `accessor =` is mandatory,
                        // and `name =` accepts a string literal rather than an identifier.
                        // Detect the specific case where the user specifies a 1.*-style `name = ident`,
                        // and offer a diagnostic with a simple migration path.
                        // Unfortunately, we can't hook in to rustc's system for providing quick fixes in compiler errors,
                        // until [this ancient issue](https://github.com/rust-lang/rust/issues/54140) gets stabilized.
                        return Err(
                            if accessor.is_some() {
                                // If we've already encountered an `accessor`,
                                // then probably the user is actually trying to overwrite the `name`,
                                // so tell them to use a string literal instead of an ident.
                                // This is a best-effort check, and we won't hit it if the user specifies `name` first,
                                // but we're prioritizing the migration UX here.
                                meta.error(format_args!(
                                    "Expected a string literal for `name`, but found an identifier.

To overwrite the canonical name of the table, replace `name = {sym}` with `name = \"{sym}\"`."
                                ))
                            } else {
                                // FIXME: Ideally, this error span would point to the full pair `name = my_table`,
                                // but I (pgoldman 2026-02-18) can only figure out how to get it at either `name` or `my_table`.
                                // This version points at `name`, which, :shrug:.
                                // Note that, if the user specifies `name = {ident}` followed by `accessor = {ident}`,
                                // we'll hit this branch, even though the diagnostic doesn't apply and we'd prefer not to.
                                // I (pgoldman 2026-02-18) don't see a good way to distinguish this case
                                // without making our parsing dramatically more complicated,
                                // and it seems unlikely to occur.
                                meta.error(format_args!(
                                    "Expected a string literal for `name`, but found an identifier. Did you mean to specify an `accessor`?

If you're migrating from SpacetimeDB 1.*, replace `name = {sym}` with `accessor = {sym}`."
                                ))
                            })
                    }
                    name = Some(value.parse()?);
                }
                sym::index => indices.push(IndexArg::parse_meta(meta)?),
                sym::scheduled => {
                    check_duplicate(&scheduled, &meta)?;
                    scheduled = Some(ScheduledArg::parse_meta(meta)?);
                }
                sym::outbox => {
                    check_duplicate(&outbox, &meta)?;
                    outbox = Some(OutboxArg::parse_meta(meta)?);
                }
                sym::event => {
                    check_duplicate(&event, &meta)?;
                    event = Some(meta.path.span());
                }
                sym::cache_policy => {
                    check_duplicate(&cache_policy, &meta)?;
                    let value: Ident = meta.value()?.parse()?;
                    if value != sym::required_in_memory
                        && value != sym::required_on_disk
                        && value != sym::no_requirement
                    {
                        return Err(syn::Error::new_spanned(value,
                            "expected required_in_memory, required_on_disk, or no_requirement"));
                    }
                    cache_policy = Some(value);
                }
            });
            Ok(())
        })
        .parse2(input)?;
        let accessor = accessor.ok_or_else(|| {
            if let Some(name_str) = &name {
                // If a user's gotten partway through migrating from 1.* to 2.* in a misguided way,
                // they may end up with a `table` invocation that specifies `name = "my_table_name"` and no `accessor`.
                // In this case, they probably intended to change `name =` to `accessor =`,
                // but were misled into keeping `name =` and changing the name from an ident into a lit string.
                // Detect that and offer a diagnostic with a simple fix.
                // Unfortunately, we can't hook in to rustc's system for providing quick fixes in compiler errors,
                // until [this ancient issue](https://github.com/rust-lang/rust/issues/54140) gets stabilized.
                let name_str_value = name_str.value();
                syn::Error::new_spanned(
                    name_str,
                    format_args!(
                        "Expected an `accessor` in table definition, but got only a `name`.
Did you mean to specify `accessor` instead?
`accessor` is required, but `name` is optional.

If you're migrating from SpacetimeDB 1.*, replace `name = {name_str_value:?}` with `accessor = {name_str_value}`",
                    ),
                )
            } else {
                let table = struct_ident.to_string().to_snake_case();
                syn::Error::new(
                    call_site,
                    format_args!("must specify table accessor, e.g. `#[spacetimedb::table(accessor = {table})]"),
                )
            }
        })?;
        Ok(TableArgs {
            access,
            scheduled,
            outbox,
            accessor,
            indices,
            name,
            event,
            cache_policy,
        })
    }
}

impl OutboxArg {
    fn parse_meta(meta: ParseNestedMeta) -> syn::Result<Self> {
        let span = meta.path.span();
        let mut receiver_reducer = None;

        meta.parse_nested_meta(|meta| {
            check_duplicate_msg(&receiver_reducer, &meta, "can only specify one outbox receiver reducer")?;
            receiver_reducer = Some(meta.path);
            Ok(())
        })?;

        let receiver_reducer = receiver_reducer
            .ok_or_else(|| meta.error("must specify outbox receiver reducer: outbox(receiver::reducer)"))?;
        Ok(Self { span, receiver_reducer })
    }
}

impl ScheduledArg {
    fn parse_meta(meta: ParseNestedMeta) -> syn::Result<Self> {
        let span = meta.path.span();
        let mut reducer_or_procedure = None;
        let mut at = None;

        meta.parse_nested_meta(|meta| {
            if meta.input.peek(syn::Token![=]) || meta.input.peek(syn::token::Paren) {
                match_meta!(match meta {
                    sym::at => {
                        check_duplicate(&at, &meta)?;
                        let ident = meta.value()?.parse()?;
                        at = Some(ident);
                    }
                })
            } else {
                check_duplicate_msg(
                    &reducer_or_procedure,
                    &meta,
                    "can only specify one scheduled reducer or procedure",
                )?;
                reducer_or_procedure = Some(meta.path);
            }
            Ok(())
        })?;

        let reducer_or_procedure = reducer_or_procedure.ok_or_else(|| {
            meta.error(
                "must specify scheduled reducer or procedure associated with the table: scheduled(function_name)",
            )
        })?;
        Ok(Self {
            span,
            reducer_or_procedure,
            at,
        })
    }
}

impl IndexArg {
    fn parse_meta(meta: ParseNestedMeta) -> syn::Result<Self> {
        let mut accessor = None;
        let mut canonical_name = None;
        let mut algo = None;

        meta.parse_nested_meta(|meta| {
            match_meta!(match meta {
                sym::accessor => {
                    check_duplicate(&accessor, &meta)?;
                    accessor = Some(meta.value()?.parse()?);
                }
                sym::name => {
                    check_duplicate(&canonical_name, &meta)?;
                    canonical_name = Some(meta.value()?.parse()?);
                }

                sym::btree => {
                    check_duplicate_msg(&algo, &meta, "index algorithm specified twice")?;
                    algo = Some(Self::parse_btree(meta)?);
                }
                sym::hash => {
                    check_duplicate_msg(&algo, &meta, "index algorithm specified twice")?;
                    algo = Some(Self::parse_hash(meta)?);
                }
                sym::direct => {
                    check_duplicate_msg(&algo, &meta, "index algorithm specified twice")?;
                    algo = Some(Self::parse_direct(meta)?);
                }
                sym::name => {
                    // If the user is trying to specify a `name`, do a bit of guessing at what their goal is.
                    // This is going to be best-effort, and we're not going to try to do lookahead or anything.

                    return Err(if accessor.is_some() {
                        // If the user's already specified an `accessor`,
                        // then probably they're trying to specify the canonical name,
                        // like you can for tables.
                        // Print an error that says this is unsupported.
                        meta.error(
                            "Unexpected argument `name` in index definition.

Overwriting the `name` of an index is currently unsupported.",
                        )
                    } else if let Ok(sym) = meta.value().and_then(|val| val.parse::<Ident>()) {
                        // If we haven't seen an `accessor` yet, and the value is an ident,
                        // then probably this is 1.* syntax that needs a migration.
                        // Note that, if the user specifies `name = {ident}` followed by `accessor = {ident}`,
                        // we'll hit this branch, even though the diagnostic doesn't apply and we'd prefer not to.
                        // I (pgoldman 2026-02-18) don't see a good way to distinguish this case
                        // without making our parsing dramatically more complicated,
                        // and it seems unlikely to occur.
                        meta.error(format_args!(
                            "Expected an `accessor` in index definition, but got a `name` instead.

If you're migrating from SpacetimeDB 1.*, replace `name = {sym}` with `accessor = {sym}`."
                        ))
                    } else {
                        // If we haven't seen an `accessor` yet, but the value is not an ident,
                        // then we're not really sure what's going wrong, so print a more generic error message.
                        meta.error(format_args!(
                            "Unexpected argument `name` in index definition.

Overwriting the `name` of an index is currently unsupported.
Did you mean to specify an `accessor` instead? Do so with `accessor = my_index`, where `my_index` is an unquoted identifier."
                        ))
                    });
                }
            });
            Ok(())
        })?;
        let accessor = accessor.ok_or_else(|| meta.error("missing index accessor, e.g. `accessor = my_index`"))?;
        let kind = algo.ok_or_else(|| {
            meta.error(
                "missing index algorithm, e.g., `btree(columns = [col1, col2])`, \
                `hash(columns = [col1, col2])`, or `direct(column = col1)`",
            )
        })?;

        Ok(IndexArg::new(accessor, kind, canonical_name))
    }

    fn parse_columns(meta: &ParseNestedMeta) -> syn::Result<Option<Vec<Ident>>> {
        let mut columns = None;
        meta.parse_nested_meta(|meta| {
            match_meta!(match meta {
                sym::columns => {
                    check_duplicate(&columns, &meta)?;
                    let value = meta.value()?;
                    let inner;
                    syn::bracketed!(inner in value);
                    columns = Some(
                        Punctuated::<Ident, Token![,]>::parse_terminated(&inner)?
                            .into_iter()
                            .collect::<Vec<_>>(),
                    );
                }
            });
            Ok(())
        })?;
        Ok(columns)
    }

    fn parse_btree(meta: ParseNestedMeta) -> syn::Result<IndexType> {
        let columns = Self::parse_columns(&meta)?;
        let columns = columns
            .ok_or_else(|| meta.error("must specify columns for btree index, e.g. `btree(columns = [col1, col2])`"))?;
        Ok(IndexType::BTree { columns })
    }

    fn parse_hash(meta: ParseNestedMeta) -> syn::Result<IndexType> {
        let columns = Self::parse_columns(&meta)?;
        let columns = columns
            .ok_or_else(|| meta.error("must specify columns for hash index, e.g. `hash(columns = [col1, col2])`"))?;
        Ok(IndexType::Hash { columns })
    }

    fn parse_direct(meta: ParseNestedMeta) -> syn::Result<IndexType> {
        let mut column = None;
        meta.parse_nested_meta(|meta| {
            match_meta!(match meta {
                sym::column => {
                    check_duplicate(&column, &meta)?;
                    let value = meta.value()?;
                    let inner;
                    syn::bracketed!(inner in value);
                    column = Some(Ident::parse(&inner)?);
                }
            });
            Ok(())
        })?;
        let column = column
            .ok_or_else(|| meta.error("must specify the column for direct index, e.g. `direct(column = col1)`"))?;
        Ok(IndexType::Direct { column })
    }

    /// Parses an inline `#[index(btree)]`, `#[index(hash)]`, or `#[index(direct)]` attribute on a field.
    fn parse_index_attr(field: &Ident, attr: &syn::Attribute) -> syn::Result<Self> {
        let mut kind = None;
        attr.parse_nested_meta(|meta| {
            match_meta!(match meta {
                sym::btree => {
                    check_duplicate_msg(&kind, &meta, "index type specified twice")?;
                    kind = Some(IndexType::BTree {
                        columns: vec![field.clone()],
                    });
                }
                sym::hash => {
                    check_duplicate_msg(&kind, &meta, "index type specified twice")?;
                    kind = Some(IndexType::Hash {
                        columns: vec![field.clone()],
                    });
                }
                sym::direct => {
                    check_duplicate_msg(&kind, &meta, "index type specified twice")?;
                    kind = Some(IndexType::Direct { column: field.clone() })
                }
            });
            Ok(())
        })?;
        let kind =
            kind.ok_or_else(|| syn::Error::new_spanned(&attr.meta, "must specify kind of index (`btree` , `direct`)"))?;

        // Default accessor = field name if not provided
        let accessor = field.clone();
        Ok(IndexArg::new(accessor, kind, None))
    }

    fn validate<'a>(&'a self, table_name: &str, cols: &'a [Column<'a>]) -> syn::Result<ValidatedIndex<'a>> {
        let find_column = |ident| find_column(cols, ident);
        let (kind, kind_str) = match &self.kind {
            IndexType::BTree { columns } => {
                let cols = columns.iter().map(find_column).collect::<syn::Result<Vec<_>>>()?;
                (ValidatedIndexType::BTree { cols }, "btree")
            }
            IndexType::Hash { columns } => {
                let cols = columns.iter().map(find_column).collect::<syn::Result<Vec<_>>>()?;
                (ValidatedIndexType::Hash { cols }, "hash")
            }
            IndexType::Direct { column } => {
                let col = find_column(column)?;

                if !self.is_unique {
                    return Err(syn::Error::new(
                        column.span(),
                        "a direct index must be paired with a `#[unique] constraint",
                    ));
                }

                (ValidatedIndexType::Direct { col }, "direct")
            }
        };
        let gen_index_name = || {
            // See crates/schema/src/validate/v9.rs for the format of index names.
            // It's slightly unnerving that we just trust that component to generate this format correctly,
            // but what can you do.
            let cols = kind.columns();
            let cols = cols.iter().map(|col| col.ident.to_string()).collect::<Vec<_>>();
            let cols = cols.join("_");
            format!("{table_name}_{cols}_idx_{kind_str}")
        };

        Ok(ValidatedIndex {
            is_unique: self.is_unique,
            // This must be the canonical name (name used internally in database),
            // as it is used in `index_id_from_name` abi.
            index_name: gen_index_name(),
            accessor_name: &self.accessor,
            kind,
            canonical_name: self.canonical_name.as_ref().map(|s| s.value()),
        })
    }
}

enum AccessorType {
    Read,
    ReadWrite,
}

impl AccessorType {
    fn unique(&self) -> proc_macro2::TokenStream {
        match self {
            AccessorType::Read => quote!(spacetimedb::UniqueColumnReadOnly),
            AccessorType::ReadWrite => quote!(spacetimedb::UniqueColumn),
        }
    }

    fn range(&self) -> proc_macro2::TokenStream {
        match self {
            AccessorType::Read => quote!(spacetimedb::RangedIndexReadOnly),
            AccessorType::ReadWrite => quote!(spacetimedb::RangedIndex),
        }
    }

    fn point(&self) -> proc_macro2::TokenStream {
        match self {
            AccessorType::Read => quote!(spacetimedb::PointIndexReadOnly),
            AccessorType::ReadWrite => quote!(spacetimedb::PointIndex),
        }
    }

    fn unique_doc_typename(&self) -> &'static str {
        match self {
            AccessorType::Read => "UniqueColumnReadOnly",
            AccessorType::ReadWrite => "UniqueColumn",
        }
    }

    fn range_doc_typename(&self) -> &'static str {
        match self {
            AccessorType::Read => "RangedIndexReadOnly",
            AccessorType::ReadWrite => "RangedIndex",
        }
    }

    fn point_doc_typename(&self) -> &'static str {
        match self {
            AccessorType::Read => "PointIndexReadOnly",
            AccessorType::ReadWrite => "PointIndex",
        }
    }
}

struct ValidatedIndex<'a> {
    index_name: String,
    accessor_name: &'a Ident,
    is_unique: bool,
    kind: ValidatedIndexType<'a>,
    canonical_name: Option<String>,
}

enum ValidatedIndexType<'a> {
    BTree { cols: Vec<&'a Column<'a>> },
    Hash { cols: Vec<&'a Column<'a>> },
    Direct { col: &'a Column<'a> },
}

impl ValidatedIndexType<'_> {
    fn columns(&self) -> &[&Column<'_>] {
        match self {
            Self::BTree { cols } | Self::Hash { cols } => cols,
            Self::Direct { col } => slice::from_ref(col),
        }
    }

    fn one_col(&self) -> Option<&Column<'_>> {
        match self.columns() {
            [col] => Some(col),
            _ => None,
        }
    }
}

impl ValidatedIndex<'_> {
    fn desc(&self) -> TokenStream {
        let algo = match &self.kind {
            ValidatedIndexType::BTree { cols } => {
                let col_ids = cols.iter().map(|col| col.index);
                quote!(spacetimedb::table::IndexAlgo::BTree {
                    columns: &[#(#col_ids),*]
                })
            }
            ValidatedIndexType::Hash { cols } => {
                let col_ids = cols.iter().map(|col| col.index);
                quote!(spacetimedb::table::IndexAlgo::Hash {
                    columns: &[#(#col_ids),*]
                })
            }
            ValidatedIndexType::Direct { col } => {
                let col_id = col.index;
                quote!(spacetimedb::table::IndexAlgo::Direct {
                    column: #col_id
                })
            }
        };
        let source_name = self.index_name.clone();
        let accessor_name = self.accessor_name.to_string();
        // Note: we do not pass the index_name through here.
        // We trust the schema validation logic to reconstruct the name we've stored in `self.name`.
        //TODO(shub): pass generated index name instead of accessor name as source_name
        quote!(spacetimedb::table::IndexDesc {
            source_name: #source_name,
            accessor_name: #accessor_name,
            algo: #algo,
        })
    }

    fn accessor(
        &self,
        vis: &syn::Visibility,
        row_type_ident: &Ident,
        tbl_type_ident: &Ident,
        flavor: AccessorType,
        backend: TokenStream,
    ) -> TokenStream {
        if self.is_unique {
            self.unique_accessor(row_type_ident, tbl_type_ident, flavor, backend)
        } else {
            self.non_unique_accessor(vis, row_type_ident, tbl_type_ident, flavor, backend)
        }
    }

    fn unique_accessor(
        &self,
        row_type_ident: &Ident,
        tbl_type_ident: &Ident,
        flavor: AccessorType,
        backend: TokenStream,
    ) -> TokenStream {
        let col = self.kind.one_col().unwrap();
        let index_ident = self.accessor_name;
        let vis = col.vis;
        let col_ty = col.ty;
        let column_ident = col.ident;

        let unique_ty = flavor.unique();
        let tbl_token = quote!(#tbl_type_ident);
        let doc_type = flavor.unique_doc_typename();

        let doc = format!(
            "Gets the [`{doc_type}`][spacetimedb::{doc_type}] for the \
             [`{column_ident}`][{row_type_ident}::{column_ident}] column."
        );
        quote! {
            #[doc = #doc]
            #vis fn #column_ident(&self) -> #unique_ty<#tbl_token, #col_ty, __indices::#index_ident> {
                #unique_ty::__new(#backend)
            }
        }
    }

    fn non_unique_accessor(
        &self,
        vis: &syn::Visibility,
        row_type_ident: &Ident,
        tbl_type_ident: &Ident,
        flavor: AccessorType,
        backend: TokenStream,
    ) -> TokenStream {
        let index_ident = self.accessor_name;
        let cols = self.kind.columns();
        let col_tys = cols.iter().map(|c| c.ty);

        let (handle_ty, doc_type, kind_doc) = match &self.kind {
            ValidatedIndexType::BTree { .. } => (flavor.range(), flavor.range_doc_typename(), "B-tree"),
            // Should be unreachable, but we might as well include this.
            ValidatedIndexType::Direct { .. } => (flavor.range(), flavor.range_doc_typename(), "Direct"),
            ValidatedIndexType::Hash { .. } => (flavor.point(), flavor.point_doc_typename(), "Hash"),
        };
        let mut doc = format!(
            "Gets the `{index_ident}` [`{doc_type}`][spacetimedb::{doc_type}] as defined \
                    on this table.\n\nThis {kind_doc} index is defined on the following columns, in order:\n"
        );
        for col in cols {
            use std::fmt::Write;
            writeln!(
                doc,
                "- [`{ident}`][{row_type_ident}#structfield.{ident}]: [`{ty}`]",
                ident = col.ident,
                ty = col.ty.to_token_stream()
            )
            .unwrap();
        }

        let tbl_token = quote!(#tbl_type_ident);
        quote! {
            #[doc = #doc]
            #vis fn #index_ident(&self) -> #handle_ty<#tbl_token, (#(#col_tys,)*), __indices::#index_ident> {
                #handle_ty::__new(#backend)
            }
        }
    }

    fn marker_type(
        &self,
        vis: &syn::Visibility,
        tablehandle_ident: &Ident,
        primary_key_column: Option<&Column<'_>>,
        migration: bool,
    ) -> TokenStream {
        let index_ident = self.accessor_name;
        let index_name = &self.index_name;
        let index_name_for_id = if migration {
            &*["dropped.", index_name].concat()
        } else {
            index_name
        };

        let (typeck_direct_index, is_ranged) = match &self.kind {
            ValidatedIndexType::BTree { .. } => (None, true),
            ValidatedIndexType::Direct { col } => {
                let col_ty = col.ty;
                let typeck = quote_spanned!(col_ty.span()=>
                    const _: () = {
                        spacetimedb::spacetimedb_lib::assert_column_type_valid_for_direct_index::<#col_ty>();
                    };
                );
                (Some(typeck), true)
            }
            ValidatedIndexType::Hash { .. } => (None, false),
        };
        let vis = if self.is_unique {
            self.kind.one_col().unwrap().vis
        } else {
            vis
        };
        let vis = superize_vis(vis);

        let cols = self.kind.columns();
        let num_cols = cols.len();
        let index_kind_trait = if is_ranged {
            quote!(IndexIsRanged)
        } else {
            quote!(IndexIsPointed)
        };
        let mut decl = quote! {
            #typeck_direct_index

            #vis struct #index_ident;
            impl spacetimedb::table::#index_kind_trait for #index_ident {}
            impl spacetimedb::table::Index for #index_ident {
                // Test backends resolve the index by name; the host uses the cached `index_id` below.
                const INDEX_NAME: &'static str = #index_name;
                const NUM_COLS_INDEXED: usize = #num_cols;
                fn index_id() -> spacetimedb::table::IndexId {
                    static INDEX_ID: std::sync::OnceLock<spacetimedb::table::IndexId> = std::sync::OnceLock::new();
                    *INDEX_ID.get_or_init(|| {
                        spacetimedb::sys::index_id_from_name(#index_name_for_id).unwrap()
                    })
                }
            }
        };
        if self.is_unique {
            let col = self.kind.one_col().unwrap();
            let col_ty = col.ty;
            let col_name = col.ident.to_string();
            let field_ident = col.ident;
            decl.extend(quote! {
                impl spacetimedb::table::Column for #index_ident {
                    type Table = #tablehandle_ident;
                    type ColType = #col_ty;
                    const COLUMN_NAME: &'static str = #col_name;
                    fn get_field(row: &<Self::Table as spacetimedb::Table>::Row) -> &Self::ColType {
                        &row.#field_ident
                    }
                }
            });
            if primary_key_column.is_some_and(|pk| col.ident == pk.ident) {
                decl.extend(quote!(impl spacetimedb::table::PrimaryKey for #index_ident {}));
            }
        }
        decl
    }
}

/// Transform a visibility marker to one with the same effective visibility, but
/// for use in a child module of the module of the original marker.
fn superize_vis(vis: &syn::Visibility) -> Cow<'_, syn::Visibility> {
    match vis {
        syn::Visibility::Public(_) => Cow::Borrowed(vis),
        syn::Visibility::Restricted(vis_r) => {
            let first = &vis_r.path.segments[0];
            if first.ident == "crate" || vis_r.path.leading_colon.is_some() {
                Cow::Borrowed(vis)
            } else {
                let mut vis_r = vis_r.clone();
                if first.ident == "super" {
                    vis_r.path.segments.insert(0, first.clone())
                } else if first.ident == "self" {
                    vis_r.path.segments[0].ident = Ident::new("super", Span::call_site())
                }
                Cow::Owned(syn::Visibility::Restricted(vis_r))
            }
        }
        syn::Visibility::Inherited => Cow::Owned(parse_quote!(pub(super))),
    }
}

#[derive(Clone)]
struct Column<'a> {
    index: u16,
    vis: &'a syn::Visibility,
    ident: &'a syn::Ident,
    ty: &'a syn::Type,
    param_name: String,
    default_value: Option<syn::Expr>,
}

fn is_string_type(ty: &syn::Type) -> bool {
    let syn::Type::Path(type_path) = ty else {
        return false;
    };
    type_path
        .path
        .segments
        .last()
        .is_some_and(|segment| segment.ident == "String")
}

fn try_find_column<'a, 'b, T: ?Sized>(cols: &'a [Column<'b>], name: &T) -> Option<&'a Column<'b>>
where
    Ident: PartialEq<T>,
{
    cols.iter().find(|col| col.ident == name)
}

fn find_column<'a, 'b>(cols: &'a [Column<'b>], name: &Ident) -> syn::Result<&'a Column<'b>> {
    try_find_column(cols, name).ok_or_else(|| syn::Error::new(name.span(), "not a column of the table"))
}

enum ColumnAttr {
    Unique(Span),
    AutoInc(Span),
    PrimaryKey(Span),
    Target(Span),
    Index(IndexArg),
    Default(syn::Expr, Span),
    ParamName(Ident),
}

impl ColumnAttr {
    fn parse(attr: &syn::Attribute, field_ident: &Ident) -> syn::Result<Option<Self>> {
        let Some(ident) = attr.path().get_ident() else {
            return Ok(None);
        };
        Ok(if ident == sym::index {
            let index = IndexArg::parse_index_attr(field_ident, attr)?;
            Some(ColumnAttr::Index(index))
        } else if ident == sym::unique {
            attr.meta.require_path_only()?;
            Some(ColumnAttr::Unique(ident.span()))
        } else if ident == sym::auto_inc {
            attr.meta.require_path_only()?;
            Some(ColumnAttr::AutoInc(ident.span()))
        } else if ident == sym::primary_key {
            attr.meta.require_path_only()?;
            Some(ColumnAttr::PrimaryKey(ident.span()))
        } else if ident == sym::target {
            attr.meta.require_path_only()?;
            Some(ColumnAttr::Target(ident.span()))
        } else if ident == sym::param {
            Some(ColumnAttr::ParamName(parse_param_attr(attr)?))
        } else if ident == sym::default {
            Some(parse_default_attr(attr, ident)?)
        } else {
            None
        })
    }
}

fn parse_param_attr(attr: &syn::Attribute) -> syn::Result<Ident> {
    let mut name = None;
    attr.parse_nested_meta(|meta| {
        match_meta!(match meta {
            sym::name => {
                check_duplicate(&name, &meta)?;
                name = Some(meta.value()?.parse()?);
            }
        });
        Ok(())
    })?;
    name.ok_or_else(|| syn::Error::new_spanned(&attr.meta, "expected `#[param(name = parameter_name)]`"))
}

fn parse_default_attr(attr: &syn::Attribute, ident: &Ident) -> syn::Result<ColumnAttr> {
    if let Ok(expr) = attr.parse_args::<syn::Expr>() {
        return Ok(ColumnAttr::Default(expr, ident.span()));
    }

    Err(syn::Error::new_spanned(
        &attr.meta,
        "expected default value in format `#[default(CONSTANT_VALUE)]`",
    ))
}

use std::collections::HashSet;
use std::sync::Mutex;

// Same struct can be annotated with `#[spacetimedb::table]` multiple times.
// This mutex keeps track of which structs we've already generated code for.
// This avoids duplicate definitions when the same struct is annotated multiple times.
static GENERATED_STRUCTS: std::sync::LazyLock<Mutex<HashSet<String>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));

fn is_first_appearance(struct_name: &str) -> bool {
    let mut set = GENERATED_STRUCTS.lock().expect("mutex poisoned");

    set.insert(struct_name.to_string())
}

pub(crate) fn table_impl(args: TableArgs, item: &syn::DeriveInput) -> syn::Result<TokenStream> {
    let vis = &item.vis;

    for param in &item.generics.params {
        let err = |msg| syn::Error::new_spanned(param, msg);
        match param {
            syn::GenericParam::Lifetime(_) => {}
            syn::GenericParam::Type(_) => return Err(err("type parameters are not allowed on tables")),
            syn::GenericParam::Const(_) => return Err(err("const parameters are not allowed on tables")),
        }
    }

    let sats_ty = sats::sats_type_from_derive(item, quote!(spacetimedb::spacetimedb_lib))?;
    table_impl_inner(args, vis, &sats_ty, None)
}

pub(crate) fn table_impl_inner(
    mut args: TableArgs,
    vis: &syn::Visibility,
    sats_ty: &sats::SatsType<'_>,
    migration: Option<&mut MigrationData>,
) -> syn::Result<TokenStream> {
    let original_struct_ident = sats_ty.ident;
    let table_ident = &args.accessor;
    let explicit_table_name = args.name.as_ref().map(|s| s.value());
    let view_trait_ident = format_ident!("{}__view", table_ident);
    let query_trait_ident = format_ident!("{}__query", table_ident);
    let query_cols_struct = format_ident!("{}Cols", original_struct_ident);
    let query_ix_cols_struct = format_ident!("{}IxCols", original_struct_ident);
    let table_name = table_ident.unraw().to_string();
    let sats::SatsTypeData::Product(fields) = &sats_ty.data else {
        return Err(syn::Error::new(Span::call_site(), "spacetimedb table must be a struct"));
    };

    // During a migration, the host prefixes dropped tables with `dropped.`, so we need to look them up as such.
    let table_name_for_id = match &migration {
        Some(_) => &*["dropped.", &table_name].concat(),
        None => &table_name,
    };
    let table_id_from_name_func = quote! {
        fn table_id() -> spacetimedb::TableId {
            static TABLE_ID: std::sync::OnceLock<spacetimedb::TableId> = std::sync::OnceLock::new();
            *TABLE_ID.get_or_init(|| {
                spacetimedb::table_id_from_name(#table_name_for_id)
            })
        }
    };

    if fields.len() > u16::MAX.into() {
        return Err(syn::Error::new(
            sats_ty.data_span,
            "too many columns; the most a table can have is 2^16",
        ));
    }

    let mut columns = vec![];
    let mut unique_columns = vec![];
    let mut sequenced_columns = vec![];
    let mut primary_key_column = None;
    let mut outbox_target_column = None;

    for (i, field) in fields.iter().enumerate() {
        let col_num = i as u16;
        let field_ident = field.ident.unwrap();

        let mut unique = None;
        let mut auto_inc = None;
        let mut primary_key = None;
        let mut target = None;
        let mut default_value = None;
        let mut param_name = None;
        for attr in field.original_attrs {
            let Some(attr) = ColumnAttr::parse(attr, field_ident)? else {
                continue;
            };
            match attr {
                ColumnAttr::Unique(span) => {
                    check_duplicate(&unique, span)?;
                    unique = Some(span);
                }
                ColumnAttr::AutoInc(span) => {
                    check_duplicate(&auto_inc, span)?;
                    auto_inc = Some(span);
                }
                ColumnAttr::PrimaryKey(span) => {
                    check_duplicate(&primary_key, span)?;
                    primary_key = Some(span);
                }
                ColumnAttr::Target(span) => {
                    check_duplicate(&target, span)?;
                    target = Some(span);
                }
                ColumnAttr::Index(index_arg) => args.indices.push(index_arg),
                ColumnAttr::Default(expr, span) => {
                    check_duplicate(&default_value, span)?;
                    default_value = Some(expr);
                }
                ColumnAttr::ParamName(name) => {
                    check_duplicate(&param_name, name.span())?;
                    param_name = Some(name);
                }
            }
        }

        if let Some(default_value) = &default_value
            && (auto_inc.is_some() || primary_key.is_some() || unique.is_some())
        {
            return Err(syn::Error::new(
                default_value.span(),
                "invalid combination: auto_inc, unique index or primary key cannot have a default value",
            ));
        };

        let column = Column {
            index: col_num,
            ident: field_ident,
            vis: field.vis,
            ty: field.ty,
            param_name: param_name.as_ref().unwrap_or(field_ident).unraw().to_string(),
            default_value,
        };

        if unique.is_some() || primary_key.is_some() {
            unique_columns.push(column.clone());
        }
        if auto_inc.is_some() {
            sequenced_columns.push(column.clone());
        }
        if let Some(span) = primary_key {
            check_duplicate_msg(&primary_key_column, span, "can only have one primary key per table")?;
            primary_key_column = Some(column.clone());
        }
        if let Some(span) = target {
            check_duplicate_msg(
                &outbox_target_column,
                span,
                "can only have one target column per outbox table",
            )?;
            outbox_target_column = Some((column.clone(), span));
        }

        columns.push(column.clone());
    }

    let row_type = quote!(#original_struct_ident);

    // Mark all indices with a single column matching a unique constraint as unique.
    // For all the unpaired unique columns, create a unique index.
    for unique_col in &unique_columns {
        if args.indices.iter_mut().any(|index| {
            let covered_by_index = match &index.kind {
                IndexType::BTree { columns } | IndexType::Hash { columns } => {
                    &**columns == slice::from_ref(unique_col.ident)
                }
                IndexType::Direct { column } => column == unique_col.ident,
            };
            index.is_unique |= covered_by_index;
            covered_by_index
        }) {
            continue;
        }
        // NOTE(centril): We pick `btree` here if the user does not specify otherwise,
        // as it's the safest choice of index for the general case,
        // even if isn't optimal in specific cases.
        let accessor = unique_col.ident.clone();
        let columns = vec![accessor.clone()];
        args.indices.push(IndexArg {
            accessor,
            //name: None,
            is_unique: true,
            kind: IndexType::BTree { columns },
            canonical_name: None,
        })
    }

    let mut indices = args
        .indices
        .iter()
        .map(|index| index.validate(&table_name, &columns))
        .collect::<syn::Result<Vec<_>>>()?;

    // Order unique accessors before index accessors.
    indices.sort_by_key(|index| !index.is_unique);

    let tablehandle_ident = format_ident!("{}__TableHandle", table_ident);
    let viewhandle_ident = format_ident!("{}__ViewHandle", table_ident);
    let outboxhandle_ident = format_ident!("{}__OutboxHandle", table_ident);
    let public_handle_ident = if args.outbox.is_some() {
        &outboxhandle_ident
    } else {
        &tablehandle_ident
    };

    let index_descs = indices.iter().map(|index| index.desc());
    let index_accessors_rw = indices.iter().map(|index| {
        index.accessor(
            vis,
            original_struct_ident,
            &tablehandle_ident,
            AccessorType::ReadWrite,
            quote!(self.__backend.clone()),
        )
    });
    let index_accessors_ro = indices.iter().map(|index| {
        index.accessor(
            vis,
            original_struct_ident,
            &tablehandle_ident,
            AccessorType::Read,
            quote!(self.__backend.clone()),
        )
    });
    let outbox_index_accessors = indices.iter().map(|index| {
        index.accessor(
            vis,
            original_struct_ident,
            &tablehandle_ident,
            AccessorType::Read,
            quote!(self.__table.__backend().clone()),
        )
    });
    let index_marker_types: Vec<_> = indices
        .iter()
        .map(|index| {
            index.marker_type(
                vis,
                &tablehandle_ident,
                primary_key_column.as_ref(),
                migration.is_some(),
            )
        })
        .collect();

    // Generate `integrate_generated_columns`
    // which will integrate all generated auto-inc col values into `_row`.
    let integrate_gen_col = sequenced_columns.iter().map(|col| {
        let field = col.ident;
        quote_spanned!(field.span()=>
            spacetimedb::table::SequenceTrigger::maybe_decode_into(&mut __row.#field, &mut __generated_cols);
        )
    });
    let integrate_generated_columns = quote_spanned!(sats_ty.data_span =>
        fn integrate_generated_columns(__row: &mut #row_type, mut __generated_cols: &[u8]) {
            #(#integrate_gen_col)*
        }
    );

    let table_access = args.access.iter().map(|acc| acc.to_value());
    let is_event = args.event.iter().map(|_| {
        quote!(
            const IS_EVENT: bool = true;
        )
    });
    let can_be_lookup_impl = if args.event.is_none() {
        quote! {
            impl spacetimedb::query_builder::CanBeLookupTable for #original_struct_ident {}
        }
    } else {
        quote! {}
    };
    let unique_col_ids = unique_columns.iter().map(|col| col.index);
    let primary_col_id = primary_key_column.clone().into_iter().map(|col| col.index);
    let sequence_col_ids = sequenced_columns.iter().map(|col| col.index);

    let default_type_check: TokenStream = columns
        .iter()
        .filter_map(|col| {
            if let Some(val) = &col.default_value {
                let ty = &col.ty;
                let ident_span = col.ident.span();

                if is_string_type(ty) {
                    Some(quote_spanned! { ident_span =>
                        let _check: &'static str = #val;
                    })
                } else {
                    // This closure enforces that `val` is of type `ty` at compile-time.
                    Some(quote_spanned! { ident_span =>
                        let _check: #ty = #val;
                    })
                }
            } else {
                None
            }
        })
        .collect();

    let col_defaults: Vec<TokenStream> = columns.iter().filter_map(|col| {
        if let Some(val) = &col.default_value {
            let col_id = col.index;
            let ty = &col.ty;
            let value = if is_string_type(ty) {
                quote! {
                    let value: &'static str = #val;
                    value.serialize(spacetimedb::sats::algebraic_value::ser::ValueSerializer).expect("default value serialization failed")
                }
            } else {
                quote! {
                    let value: #ty = #val;
                    value.serialize(spacetimedb::sats::algebraic_value::ser::ValueSerializer).expect("default value serialization failed")
                }
            };
            Some(quote! {
                spacetimedb::table::ColumnDefault {
                    col_id: #col_id,
                    value: { #value },
                },
            })
        } else {
            None
        }
    }).collect();

    let default_fn: TokenStream = quote! {
        fn get_default_col_values() -> Vec<spacetimedb::table::ColumnDefault> {
            [#(#col_defaults)*].to_vec()
        }
    };

    if migration.is_some() {
        if let Some(scheduled) = &args.scheduled {
            return Err(syn::Error::new(scheduled.span, "cannot specify schedule in migration"));
        }
        if let Some(outbox) = &args.outbox {
            return Err(syn::Error::new(outbox.span, "cannot specify outbox in migration"));
        }
    }
    let (schedule, schedule_typecheck) = args
        .scheduled
        .as_ref()
        .map(|sched| {
            let scheduled_at_column = match &sched.at {
                Some(at) => Some(find_column(&columns, at)?),
                None => try_find_column(&columns, "scheduled_at"),
            };
            // better error message when both are missing
            if scheduled_at_column.is_none() && primary_key_column.is_none() {
                return Err(syn::Error::new(
                    sched.span,
                    "scheduled table missing required columns; add these to your struct:\n\
                             #[primary_key]\n\
                             #[auto_inc]\n\
                             scheduled_id: u64,\n\
                             scheduled_at: spacetimedb::ScheduleAt,",
                ));
            }
            let scheduled_at_column = scheduled_at_column.ok_or_else(|| {
                syn::Error::new(
                    sched.span,
                    "scheduled tables must have a `scheduled_at: spacetimedb::ScheduleAt` column. \
                             if the column has a name besides `scheduled_at`, you can specify it with \
                             `scheduled(my_reducer, at = custom_scheduled_at)`",
                )
            })?;
            let primary_key_column = primary_key_column.clone().ok_or_else(|| {
                syn::Error::new(
                    sched.span,
                    "scheduled tables must have a `#[primary_key] #[auto_inc] scheduled_id: u64` column",
                )
            })?;

            let reducer_or_procedure = &sched.reducer_or_procedure;
            let scheduled_at_id = scheduled_at_column.index;
            let desc = quote!(spacetimedb::table::ScheduleDesc {
                reducer_or_procedure_name: <#reducer_or_procedure as spacetimedb::rt::FnInfo>::NAME,
                scheduled_at_column: #scheduled_at_id,
            });

            let primary_key_ty = primary_key_column.ty;
            let scheduled_at_ty = scheduled_at_column.ty;
            let typecheck = quote! {
                spacetimedb::rt::scheduled_typecheck::<
                    #original_struct_ident,
                    <#reducer_or_procedure as spacetimedb::rt::FnInfo>::FnKind,
                >(#reducer_or_procedure);
                spacetimedb::rt::assert_scheduled_table_primary_key::<#primary_key_ty>();
                let _ = |x: #scheduled_at_ty| { let _: spacetimedb::ScheduleAt = x; };
            };

            Ok((desc, typecheck))
        })
        .transpose()?
        .unzip();
    let schedule = schedule.into_iter();

    if let Some(outbox) = &args.outbox {
        if let Some(scheduled) = &args.scheduled {
            return Err(syn::Error::new(
                scheduled.span,
                "outbox tables cannot also be scheduled tables",
            ));
        }
        let primary_key_column = primary_key_column.as_ref().ok_or_else(|| {
            syn::Error::new_spanned(
                &outbox.receiver_reducer,
                "outbox tables must have a `#[primary_key] #[auto_inc]` column of type `u64`",
            )
        })?;
        if !sequenced_columns
            .iter()
            .any(|col| col.index == primary_key_column.index)
        {
            return Err(syn::Error::new_spanned(
                primary_key_column.ident,
                "outbox tables must have a `#[primary_key] #[auto_inc]` column of type `u64`",
            ));
        }
    }

    let mut outbox_arg_columns = None;
    let outbox_typecheck = args
        .outbox
        .iter()
        .map(|outbox| {
            let receiver_reducer = &outbox.receiver_reducer;
            let Some((target_column, _)) = &outbox_target_column else {
                return Err(syn::Error::new_spanned(
                    receiver_reducer,
                    "outbox tables must have a `#[target]` column",
                ));
            };
            let target_ty = target_column.ty;
            let mut receiver_module = receiver_reducer.clone();
            receiver_module.segments.pop();
            receiver_module.segments.pop_punct();
            if receiver_module.segments.is_empty() {
                return Err(syn::Error::new_spanned(
                    receiver_reducer,
                    "outbox receiver reducer must be qualified, e.g. `outbox(receiver::reducer)`",
                ));
            }
            let mut receiver_identity = receiver_module.clone();
            receiver_identity.segments.push(parse_quote!(Identity));
            let mut receiver_outbox_typecheck = receiver_module.clone();
            let reducer_ident = receiver_reducer
                .segments
                .last()
                .expect("receiver reducer path checked above")
                .ident
                .unraw();
            receiver_outbox_typecheck
                .segments
                .push(parse_quote!(__spacetimedb_typecheck_outbox));
            let reducer_name = receiver_outbox_typecheck
                .segments
                .last_mut()
                .expect("receiver reducer path checked above");
            reducer_name.ident = format_ident!("__spacetimedb_typecheck_outbox_{}", reducer_ident);
            let outbox_columns = columns.iter().map(|col| {
                let ident = col.ident;
                let ty = col.ty;
                let param = Ident::new(&col.param_name, ident.span());
                let index = col.index;
                quote!((#index, #ident: #ty as #param),)
            });
            outbox_arg_columns = Some(quote! {
                #receiver_outbox_typecheck!(#receiver_module, { #(#outbox_columns)* })
            });
            let primary_key_typecheck = primary_key_column.as_ref().map(|col| {
                let ty = col.ty;
                quote!(spacetimedb::rt::assert_outbox_table_primary_key::<#ty>();)
            });
            Ok(quote! {
                let _ = |x: #target_ty| { let _: #receiver_identity = x; };
                #primary_key_typecheck
            })
        })
        .collect::<syn::Result<Vec<_>>>()?;

    let outbox_desc = match (&args.outbox, &outbox_target_column) {
        (Some(outbox), Some((target_column, _))) => {
            let receiver_reducer = &outbox.receiver_reducer;
            let target_col = target_column.index;
            quote! {
                const OUTBOX: Option<spacetimedb::table::OutboxDesc<'static>> = Some(spacetimedb::table::OutboxDesc {
                    remote_reducer_name: <#receiver_reducer as spacetimedb::rt::RemoteReducer>::NAME,
                    arg_columns: #outbox_arg_columns,
                    target_column: #target_col,
                    signature_hash: <#receiver_reducer as spacetimedb::rt::RemoteReducer>::SIGNATURE_HASH,
                });
            }
        }
        _ => quote! {},
    };

    let unique_err = if !unique_columns.is_empty() {
        quote!(spacetimedb::UniqueConstraintViolation)
    } else {
        quote!(::core::convert::Infallible)
    };
    let autoinc_err = if !sequenced_columns.is_empty() {
        quote!(spacetimedb::AutoIncOverflow)
    } else {
        quote!(::core::convert::Infallible)
    };

    let field_types = fields.iter().map(|f| f.ty).collect::<Vec<_>>();
    let cache_policy = args.cache_policy.as_ref().map(|policy| {
        let variant = if policy == sym::required_in_memory {
            "RequiredInMemory"
        } else if policy == sym::required_on_disk {
            "RequiredOnDisk"
        } else if policy == sym::no_requirement {
            "NoRequirement"
        } else {
            unreachable!("table cache policy was validated during parsing")
        };
        let variant = Ident::new(variant, policy.span());
        quote! {
            const CACHE_POLICY: spacetimedb::table::TableCachePolicy = spacetimedb::table::TableCachePolicy::#variant;
        }
    });
    let tabletype_impl = quote! {
        use spacetimedb::Serialize;
        impl spacetimedb::Table for #tablehandle_ident {
            type Row = #row_type;

            type UniqueConstraintViolation = #unique_err;
            type AutoIncOverflow = #autoinc_err;

            #integrate_generated_columns
        }
        impl spacetimedb::table::TableInternal for #tablehandle_ident {
            const TABLE_NAME: &'static str = #table_name;
            // the default value if not specified is Private
            #(const TABLE_ACCESS: spacetimedb::table::TableAccess = #table_access;)*
            #(#is_event)*
            #cache_policy
            const UNIQUE_COLUMNS: &'static [u16] = &[#(#unique_col_ids),*];
            const INDEXES: &'static [spacetimedb::table::IndexDesc<'static>] = &[#(#index_descs),*];
            #(const PRIMARY_KEY: Option<u16> = Some(#primary_col_id);)*
            const SEQUENCES: &'static [u16] = &[#(#sequence_col_ids),*];
            #(const SCHEDULE: Option<spacetimedb::table::ScheduleDesc<'static>> = Some(#schedule);)*
            #outbox_desc

            #table_id_from_name_func

            fn __backend(&self) -> &spacetimedb::table::TableHandleBackend {
                &self.__backend
            }
            #default_fn
        }
    };

    let explicit_names_impl =
        generate_explicit_names_impl(&table_name, &tablehandle_ident, &explicit_table_name, &indices);

    let describe_table_func = preinit(
        20,
        "register_describer",
        table_ident,
        false,
        quote!(spacetimedb::rt::register_table::<#tablehandle_ident>()),
    );

    let table_handle_value = quote! {
        #tablehandle_ident { __backend: self.__table_backend() }
    };
    let public_handle_value = if args.outbox.is_some() {
        quote! {
            #outboxhandle_ident {
                __table: spacetimedb::table::OutboxTable::__new(#table_handle_value),
            }
        }
    } else {
        table_handle_value
    };

    // Output all macro data
    let trait_def = quote_spanned! {table_ident.span()=>
        #[allow(non_camel_case_types, dead_code)]
        #vis trait #table_ident {
            #[allow(non_camel_case_types, dead_code)]
            fn #table_ident(&self) -> #public_handle_ident;
        }
        impl #table_ident for spacetimedb::Local {
            #[allow(non_camel_case_types, dead_code)]
            fn #table_ident(&self) -> #public_handle_ident {
                #public_handle_value
            }
        }
    };

    // Event tables are not accessible from views: their rows exist only within
    // the transaction that inserted them, so a view over them has no defined result.
    let trait_def_view = if args.event.is_none() {
        quote_spanned! {table_ident.span()=>
            #[allow(non_camel_case_types, dead_code)]
            #vis trait #view_trait_ident {
                #[allow(non_camel_case_types, dead_code)]
                fn #table_ident(&self) -> #viewhandle_ident;
            }
            impl #view_trait_ident for spacetimedb::LocalReadOnly {
                #[inline]
                fn #table_ident(&self) -> #viewhandle_ident {
                    #viewhandle_ident {
                        __backend: self.__table_backend(),
                    }
                }
            }
        }
    } else {
        quote! {}
    };

    let cols_struct_fields = fields.iter().map(|col| {
        let ident = col.ident.unwrap();
        let ty = &col.ty;

        quote! {
            pub #ident: spacetimedb::query_builder::Col<#original_struct_ident, #ty>,
        }
    });

    let ix_cols_struct_fields = indices.iter().filter_map(|index| {
        let ident = index.accessor_name.clone();
        let ty = index.kind.one_col()?.ty;

        Some(quote! {
            pub #ident: spacetimedb::query_builder::IxCol<#original_struct_ident, #ty>,
        })
    });

    let cols_init = fields.iter().map(|col| {
        let ident = col.ident.as_ref().unwrap();

        quote! {
            #ident: spacetimedb::query_builder::Col::new(_table_name, stringify!(#ident)),
        }
    });

    let ix_cols_init = indices.iter().map(|index| {
        if index.kind.one_col().is_none() {
            quote! {}
        } else {
            let ident = index.accessor_name;
            quote! {
                #ident: spacetimedb::query_builder::IxCol::new(_table_name, stringify!(#ident)),
            }
        }
    });

    let query_builder_helper_structs = quote_spanned! {table_ident.span()=>
           #[allow(non_camel_case_types, dead_code)]
           pub struct #query_cols_struct{
               #(#cols_struct_fields)*
           }

           impl spacetimedb::query_builder::HasCols for #original_struct_ident  {
               type Cols = #query_cols_struct;
                fn cols(_table_name: &'static str) -> Self::Cols {
                     #query_cols_struct {
                          #(#cols_init)*
                     }
                }
           }

        #[allow(non_camel_case_types, dead_code)]
        pub struct #query_ix_cols_struct{
            #(#ix_cols_struct_fields)*
        }
        impl spacetimedb::query_builder::HasIxCols for #original_struct_ident {
            type IxCols = #query_ix_cols_struct;
            fn ix_cols(_table_name: &'static str) -> Self::IxCols {
                #query_ix_cols_struct {
                    #(#ix_cols_init)*
                }
            }
        }

        #can_be_lookup_impl

    };

    // Event tables are not accessible from views, including through the query builder.
    let table_query_handle_def = if args.event.is_none() {
        quote! {
            #[allow(non_camel_case_types, dead_code)]
            #vis trait #query_trait_ident {
                fn #table_ident(&self) -> spacetimedb::query_builder::Table<#original_struct_ident> {
                    spacetimedb::query_builder::Table::new(stringify!(#table_ident))
                }
            }
            impl #query_trait_ident for spacetimedb::QueryBuilder {}
        }
    } else {
        quote! {}
    };

    let tablehandle_def = quote! {
        #[allow(non_camel_case_types)]
        #[non_exhaustive]
        #vis struct #tablehandle_ident {
            #[doc(hidden)]
            pub __backend: spacetimedb::table::TableHandleBackend,
        }
    };

    // Keep the existing Table API intact. Outboxes expose a separate facade whose
    // deref target shares insertion/iteration, but never exposes the mutable handle.
    let outboxhandle_def = args.outbox.is_some().then(|| {
        quote! {
            #[allow(non_camel_case_types)]
            #[non_exhaustive]
            #vis struct #outboxhandle_ident {
                __table: spacetimedb::table::OutboxTable<#tablehandle_ident>,
            }
        }
    });
    let outboxhandle_impl = args.outbox.is_some().then(|| {
        quote! {
            impl #outboxhandle_ident {
                #(#outbox_index_accessors)*
            }
            impl ::core::ops::Deref for #outboxhandle_ident {
                type Target = spacetimedb::table::OutboxTable<#tablehandle_ident>;
                fn deref(&self) -> &Self::Target {
                    &self.__table
                }
            }
        }
    });

    let viewhandle_def = quote! {
        #[allow(non_camel_case_types)]
        #[non_exhaustive]
        #vis struct #viewhandle_ident {
            #[doc(hidden)]
            pub __backend: spacetimedb::table::TableHandleBackend,
        }
    };

    let typechecks = quote! {
        const _: () = {
            #(let _ = <#field_types as spacetimedb::rt::TableColumn>::_ITEM;)*
            #schedule_typecheck
            #(#outbox_typecheck)*
            #default_type_check
        };
    };

    if let Some(migration) = migration {
        migration.tablehandle_idents.push(tablehandle_ident.clone());
        let db_view = &migration.db_view_ident;
        return Ok(quote! {
            #typechecks

            #tablehandle_def
            // #table_query_handle_def

            impl #db_view {
                #[allow(non_camel_case_types, dead_code)]
                pub(super) fn #table_ident(&self) -> #tablehandle_ident {
                    #tablehandle_ident {
                        __backend: self.db.__table_backend(),
                    }
                }
            }

            const _: () = {
                impl #tablehandle_ident {
                    #[inline]
                    pub fn count(&self) -> u64 {
                        spacetimedb::table::count::<#tablehandle_ident>()
                    }

                    #(#index_accessors_ro)*
                }

                #tabletype_impl

                #explicit_names_impl

                #[allow(non_camel_case_types)]
                mod __indices {
                    #[allow(unused)]
                    use super::*;
                    #(#index_marker_types)*
                }
            };
        });
    }

    let struct_name = original_struct_ident.to_string();
    let is_first_table = is_first_appearance(&struct_name);

    let struct_level_query_impl = if is_first_table {
        quote! { #query_builder_helper_structs }
    } else {
        quote! {}
    };

    let test_utils_registration = native_test_utils_registration(quote! {
        spacetimedb::rt::register_table::<#tablehandle_ident>();
        spacetimedb::test_utils::__register_table_name(
            <#tablehandle_ident as spacetimedb::table::TableInternal>::TABLE_NAME,
        );
    });

    let emission = quote! {
        #typechecks

        #trait_def
        #trait_def_view

        #tablehandle_def
        #outboxhandle_def
        #viewhandle_def
        #table_query_handle_def
        #struct_level_query_impl

        const _: () = {
            #outboxhandle_impl
            impl #tablehandle_ident {
                #(#index_accessors_rw)*
            }

            impl #viewhandle_ident {
                #[inline]
                pub fn count(&self) -> u64 {
                    let table_id = self
                        .__backend
                        .table_id(<#tablehandle_ident as spacetimedb::table::TableInternal>::TABLE_NAME)
                        .expect("table_id_from_name() call failed");
                    self.__backend
                        .table_row_count(table_id)
                        .expect("datastore_table_row_count() call failed")
                }

                #(#index_accessors_ro)*
            }

            #tabletype_impl

            #explicit_names_impl

            #[allow(non_camel_case_types)]
            mod __indices {
                #[allow(unused)]
                use super::*;
                #(#index_marker_types)*
            }

            #describe_table_func

            #test_utils_registration
        };
    };

    if std::env::var("PROC_MACRO_DEBUG").is_ok() {
        {
            #![allow(clippy::disallowed_macros)]
            println!("{emission}");
        }
    }

    Ok(emission)
}

fn generate_explicit_names_impl(
    table_name: &str,
    tablehandle_ident: &Ident,
    explicit_table_name: &Option<String>,
    indexes: &[ValidatedIndex],
) -> TokenStream {
    let mut explicit_names_body = Vec::new();

    // Table name
    if let Some(explicit_table_name) = explicit_table_name {
        explicit_names_body.push(quote! {
            names.insert_table(
                #table_name,
                #explicit_table_name,
            );
        });
    };

    // Index names
    for index in indexes {
        if let Some(canonical_name) = &index.canonical_name {
            let index_name = &index.index_name;
            explicit_names_body.push(quote! {
                names.insert_index(
                    #index_name,
                    #canonical_name,
                );
            });
        }
    }

    quote! {

        impl spacetimedb::rt::ExplicitNames for #tablehandle_ident {
            fn explicit_names() -> spacetimedb::spacetimedb_lib::ExplicitNames {
                let mut names = spacetimedb::spacetimedb_lib::ExplicitNames::default();
                #(#explicit_names_body)*
                names
            }
        }
    }
}
