//! Canonicalized module definitions.
//!
//! This module contains a set of types that represent the canonical form of SpacetimeDB module definitions.
//! These types are immutable to prevent accidental introduction of errors.
//! The internal data structures of this module are not considered public API or ABI and may change
//! at any time.
//!
//! Different module ABI versions correspond to different submodules of `spacetimedb_lib::db::raw_def`.
//! All of these ABI versions can be converted to the standard form in this module via `TryFrom`.
//! We provide streams of errors in case the conversion fails, to provide as much information
//! to the user as possible about why their module is invalid.
//!
//! The `ModuleDef` type is the main type in this module. It contains all the information about a module, including its tables, reducers, typespace, and type metadata.
//!
//! After validation, a `ModuleDef` can be converted to the `*Schema` types in `crate::schema` for use in the database.
//! (Eventually, we may unify these types...)

use std::collections::BTreeMap;
use std::fmt::{self, Debug, Write};
use std::hash::Hash;

use crate::error::{IdentifierError, ValidationErrors};
use crate::identifier::{Identifier, NamespacePath, NamespacedIdentifier};
use crate::reducer_name::ReducerName;
use crate::schema::{Schema, TableCachePolicy, TableSchema};
use crate::type_for_generate::{AlgebraicTypeUse, ProductTypeDef, TypespaceForGenerate};
use deserialize::ArgsSeed;
use enum_map::EnumMap;
use indexmap::IndexMap;
use itertools::Itertools;
use spacetimedb_data_structures::error_stream::{CollectAllErrors, CombineErrors, ErrorStream};
use spacetimedb_data_structures::map::{Equivalent, HashMap};
use spacetimedb_lib::db::raw_def;
use spacetimedb_lib::db::raw_def::v10::{
    ExplicitNames, MethodOrAny, RawColumnDefaultValueV10, RawConstraintDefV10, RawHttpHandlerDefV10,
    RawHttpRouteDefV10, RawIndexDefV10, RawLifeCycleReducerDefV10, RawMigrationDefV10, RawModuleDefV10,
    RawModuleDefV10Section, RawOutboxDefV10, RawProcedureDefV10, RawReducerDefV10, RawRowLevelSecurityDefV10,
    RawScheduleDefV10, RawScopedTypeNameV10, RawSequenceDefV10, RawSubmoduleV10, RawTableCachePolicyV10,
    RawTableDefV10, RawTypeDefV10, RawViewDefV10, RawViewPrimaryKeyDefV10,
};
use spacetimedb_lib::db::raw_def::v9::{
    Lifecycle, RawColumnDefaultValueV9, RawConstraintDataV9, RawConstraintDefV9, RawIndexAlgorithm, RawIndexDefV9,
    RawMiscModuleExportV9, RawModuleDefV9, RawProcedureDefV9, RawReducerDefV9, RawRowLevelSecurityDefV9,
    RawScheduleDefV9, RawScopedTypeNameV9, RawSequenceDefV9, RawSql, RawTableDefV9, RawTypeDefV9,
    RawUniqueConstraintDataV9, RawViewDefV9, TableAccess, TableType,
};
use spacetimedb_lib::db::view::{extract_view_return_product_type_ref, ViewKind};
use spacetimedb_lib::environment::EnvironmentSchema;
use spacetimedb_lib::{hash_bytes, Hash as SpacetimeHash, ProductType, RawModuleDef};
use spacetimedb_primitives::{
    ColId, ColList, ColOrCols, ColSet, HttpHandlerId, ProcedureId, ReducerId, TableId, ViewFnPtr,
};
use spacetimedb_sats::raw_identifier::RawIdentifier;
use spacetimedb_sats::{bsatn, AlgebraicType, AlgebraicTypeRef, AlgebraicValue, Typespace};

pub mod deserialize;
pub mod error;
mod hash;
pub mod validate;

/// A map from `Identifier`s to values of type `T`.
pub type IdentifierMap<T> = HashMap<Identifier, T>;

/// A map from `RawIdentifier`s to values of type `T`.
pub type StrMap<T> = HashMap<RawIdentifier, T>;

// We may eventually want to reorganize this module to look more
// like the system tables, with numeric IDs used for lookups
// in addition to `Identifier`s.
//
// If that path is taken, it might be possible to have this type
// entirely subsume the various `Schema` types, which would be cool.

/// A validated, canonicalized, immutable module definition.
///
/// Cannot be created directly. Instead, create/deserialize a [spacetimedb_lib::RawModuleDef] and call [ModuleDef::try_from].
///
/// ```rust
/// use spacetimedb_lib::RawModuleDef;
/// use spacetimedb_sats::raw_identifier::RawIdentifier;
/// use spacetimedb_schema::def::{ModuleDef, TableDef, IndexDef, TypeDef, ModuleDefLookup, ScopedTypeName};
/// use spacetimedb_schema::identifier::{Identifier, NamespacePath};
///
/// fn read_raw_module_def_from_file() -> RawModuleDef {
///     // ...
/// #   RawModuleDef::V9(Default::default())
/// }
///
/// let raw_module_def = read_raw_module_def_from_file();
/// let module_def = ModuleDef::try_from(raw_module_def).expect("valid module def");
///
/// let table_name = Identifier::new("my_table".into()).expect("valid table name");
/// let index_name: RawIdentifier = "my_table_my_column_idx_btree".into();
/// let scoped_type_name = ScopedTypeName::try_new([], "MyType").expect("valid scoped type name");
///
/// // Items owned by a module are keyed by `(namespace, name)`, where the namespace is the
/// // path the owning module is mounted under -- empty for the root module.
/// let root = NamespacePath::root();
///
/// let table: Option<&TableDef> = module_def.lookup((&root, &table_name));
/// let index: Option<&IndexDef> = module_def.lookup((&root, &index_name));
/// // Types are keyed by their scoped name, which is already unique across the module.
/// let type_def: Option<&TypeDef> = module_def.lookup(&scoped_type_name);
/// // etc.
/// ```
///
/// Author's apology:
/// If you find yourself asking:
/// "Why are we using strings to look up everything here, rather than integer indexes?"
/// The answer is "I tried to get rid of the strings, but people thought it would be too confusing to have multiple
/// kinds of integer index." Because the system tables and stuff would be using a different sort of integer index.
/// shrug emoji.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ModuleDef {
    /// The canonical namespace path this module is mounted under, empty for the root.
    ///
    /// Maintained by [`ModuleDef::apply_namespace`] alongside the `namespace` of every def,
    /// and used to resolve namespace-qualified keys relative to whichever module they are
    /// looked up in.
    path: NamespacePath,

    /// The accessor namespace path this module is mounted under, empty for the root.
    accessor_path: NamespacePath,

    /// The tables of the module definition.
    tables: IdentifierMap<TableDef>,

    /// The reducers of the module definition.
    /// Note: this is using IndexMap because reducer order is important
    /// and must be preserved for future calls to `__call_reducer__`.
    reducers: IndexMap<Identifier, ReducerDef>,

    /// The procedures of the module definition.
    ///
    /// Like `reducers`, this uses [`IndexMap`] to preserve order
    /// so that `__call_procedure__` receives stable integer IDs.
    procedures: IndexMap<Identifier, ProcedureDef>,

    /// The HTTP handlers of the module definition.
    ///
    /// Uses [`IndexMap`] to preserve order so that `__call_http_handler__`
    /// receives stable integer IDs.
    http_handlers: IndexMap<Identifier, HttpHandlerDef>,

    /// The HTTP routes of the module definition.
    http_routes: Vec<HttpRouteDef>,

    /// The views of the module definition.
    ///
    /// Like `reducers`, this uses [`IndexMap`] to preserve order
    /// so that `__call_view__` receives stable integer IDs.
    views: IndexMap<Identifier, ViewDef>,

    /// A map from lifecycle reducer kind to reducer id.
    lifecycle_reducers: EnumMap<Lifecycle, Option<ReducerId>>,

    /// The type definitions of the module definition.
    types: HashMap<ScopedTypeName, TypeDef>,

    /// The typespace of the module definition.
    typespace: Typespace,

    /// The typespace, restructured to be useful for client codegen.
    typespace_for_generate: TypespaceForGenerate,

    /// The global namespace of the module:
    /// tables, indexes, constraints, schedules, and sequences live in the global namespace.
    /// Concretely, though, they're stored in the `TableDef` data structures.
    /// This map allows looking up which `TableDef` stores the `Def` you're looking for.
    stored_in_table_def: StrMap<Identifier>,

    /// A map from type defs to their names.
    refmap: HashMap<AlgebraicTypeRef, ScopedTypeName>,

    /// The row-level security policies.
    ///
    /// **Note**: Are only validated syntax-wise.
    row_level_security_raw: HashMap<RawSql, RawRowLevelSecurityDefV9>,

    /// Indicates which raw module definition semantics this module
    /// was authored under.
    #[allow(unused)]
    raw_module_def_version: RawModuleDefVersion,

    /// Submodules, keyed by the canonical namespace they are registered under.
    submodules: IndexMap<Identifier, ModuleDef>,

    environment: Option<EnvironmentSchema>,

    /// Migrations, keyed by the schema hash of the old module.
    migrations: IndexMap<spacetimedb_lib::Hash, MigrationDef>,

    /// The raw definition this module was validated from, if it was authored as V10.
    ///
    /// Converting a `ModuleDef` back to a raw def loses every accessor name
    /// that the case conversion policy derived a different canonical name from,
    /// such as a C# column `Id` with the canonical name `id`.
    /// Validating this def again gives back every name.
    raw_def_v10: Option<RawModuleDefV10>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum RawModuleDefVersion {
    /// Represents [`RawModuleDefV9`] and earlier.
    V9OrEarlier,
    /// Represents [`RawModuleDefV10`].
    V10,
}

impl ModuleDef {
    /// The validated root environment schema. Legacy modules have an empty schema.
    pub fn environment(&self) -> &EnvironmentSchema {
        match &self.environment {
            Some(schema) => schema,
            None => const { &EnvironmentSchema::empty() },
        }
    }

    /// The raw definition this module was validated from, if it was authored as V10.
    ///
    /// Unlike `RawModuleDefV10::from(module_def)`, validating it again keeps every accessor name.
    pub fn raw_def_v10(&self) -> Option<&RawModuleDefV10> {
        self.raw_def_v10.as_ref()
    }

    /// The raw module definition version this module was authored under.
    pub fn raw_module_def_version(&self) -> RawModuleDefVersion {
        self.raw_module_def_version
    }

    /// The submodules of the module definition, keyed by canonical namespace.
    pub fn submodules(&self) -> &IndexMap<Identifier, ModuleDef> {
        &self.submodules
    }

    /// The canonical namespace path this module is mounted under, empty for the root.
    pub fn path(&self) -> &NamespacePath {
        &self.path
    }

    /// The accessor namespace path this module is mounted under, empty for the root.
    pub fn accessor_path(&self) -> &NamespacePath {
        &self.accessor_path
    }

    /// The accessor name this module is mounted under in its parent, `None` for the root.
    pub fn mount_accessor_name(&self) -> Option<&Identifier> {
        self.accessor_path.segments().last()
    }

    /// The tables of the module definition.
    pub fn tables(&self) -> impl Iterator<Item = &TableDef> {
        self.tables.values()
    }

    /// The indexes of the module definition.
    pub fn indexes(&self) -> impl Iterator<Item = &IndexDef> {
        self.tables().flat_map(|table| table.indexes.values())
    }

    /// The constraints of the module definition.
    pub fn constraints(&self) -> impl Iterator<Item = &ConstraintDef> {
        self.tables().flat_map(|table| table.constraints.values())
    }

    /// The sequences of the module definition.
    pub fn sequences(&self) -> impl Iterator<Item = &SequenceDef> {
        self.tables().flat_map(|table| table.sequences.values())
    }

    /// The schedules of the module definition.
    pub fn schedules(&self) -> impl Iterator<Item = &ScheduleDef> {
        self.tables().filter_map(|table| table.schedule.as_ref())
    }

    /// All tables across this module and all submodules, in depth-first order.
    ///
    /// Each item is `(path, owning_def, table_def)` where `path` is the namespace path
    /// to be prepended to the table's name for database storage (empty for the root).
    pub fn all_tables_with_prefix(&self) -> Vec<(NamespacePath, &ModuleDef, &TableDef)> {
        let mut out = Vec::new();
        self.collect_tables_with_prefix(&NamespacePath::root(), &mut out);
        out
    }

    fn collect_tables_with_prefix<'a>(
        &'a self,
        prefix: &NamespacePath,
        out: &mut Vec<(NamespacePath, &'a ModuleDef, &'a TableDef)>,
    ) {
        for table in self.tables.values() {
            out.push((prefix.clone(), self, table));
        }
        for (ns, submodule) in &self.submodules {
            submodule.collect_tables_with_prefix(&prefix.child(ns.clone()), out);
        }
    }

    /// All views across this module and all submodules, in depth-first order.
    ///
    /// Each item is `(path, owning_def, view_def)` where `path` is the namespace path
    /// to be prepended to the view's name (empty for the root).
    pub fn all_views_with_prefix(&self) -> Vec<(NamespacePath, &ModuleDef, &ViewDef)> {
        let mut out = Vec::new();
        self.collect_views_with_prefix(&NamespacePath::root(), &mut out);
        out
    }

    fn collect_views_with_prefix<'a>(
        &'a self,
        prefix: &NamespacePath,
        out: &mut Vec<(NamespacePath, &'a ModuleDef, &'a ViewDef)>,
    ) {
        for view in self.views.values() {
            out.push((prefix.clone(), self, view));
        }
        for (ns, submodule) in &self.submodules {
            submodule.collect_views_with_prefix(&prefix.child(ns.clone()), out);
        }
    }

    /// Record the namespace path of this module on every def it owns, recursively.
    ///
    /// A def's [`ModuleDefLookup`] key is `(namespace, name)`, and a def cannot otherwise
    /// know which namespace it is mounted under: submodules are validated in isolation, so
    /// this runs once the module tree is assembled.
    fn apply_namespace(&mut self, path: &NamespacePath, accessor_path: &NamespacePath) {
        self.path = path.clone();
        self.accessor_path = accessor_path.clone();
        for table in self.tables.values_mut() {
            table.namespace = path.clone();
            for index in table.indexes.values_mut() {
                index.namespace = path.clone();
            }
            for sequence in table.sequences.values_mut() {
                sequence.namespace = path.clone();
            }
            for constraint in table.constraints.values_mut() {
                constraint.namespace = path.clone();
            }
            if let Some(schedule) = &mut table.schedule {
                schedule.namespace = path.clone();
            }
            if let Some(callback) = table
                .outbox
                .as_mut()
                .and_then(|outbox| outbox.on_result_reducer.as_mut())
            {
                *callback = ReducerName::new(path.join(callback.local().clone()));
            }
        }
        for view in self.views.values_mut() {
            view.namespace = path.clone();
        }
        for reducer in self.reducers.values_mut() {
            reducer.name = ReducerName::new(path.join(reducer.name.local().clone()));
        }
        for migration in self.migrations.values_mut() {
            migration.namespace = path.clone();
        }
        for (namespace, submodule) in &mut self.submodules {
            let accessor = submodule
                .mount_accessor_name()
                .cloned()
                .unwrap_or_else(|| namespace.clone());
            submodule.apply_namespace(&path.child(namespace.clone()), &accessor_path.child(accessor));
        }
    }

    /// Debug-only check that every def's recorded namespace matches its module.
    #[cfg(debug_assertions)]
    fn assert_namespaces_applied(&self, path: &NamespacePath) {
        debug_assert_eq!(&self.path, path, "module path stale");
        debug_assert_eq!(
            self.accessor_path.segments().len(),
            path.segments().len(),
            "accessor path depth mismatch"
        );
        for table in self.tables.values() {
            debug_assert_eq!(&table.namespace, path, "table namespace stale");
            for index in table.indexes.values() {
                debug_assert_eq!(&index.namespace, path, "index namespace stale");
            }
        }
        for view in self.views.values() {
            debug_assert_eq!(&view.namespace, path, "view namespace stale");
        }
        for (namespace, submodule) in &self.submodules {
            submodule.assert_namespaces_applied(&path.child(namespace.clone()));
        }
    }

    /// Resolve the submodule mounted at `path`, relative to this module.
    fn resolve_path(&self, path: &NamespacePath) -> Option<&ModuleDef> {
        // Keys are qualified from the root, so drop the part of the path we already are.
        let rest = path.segments().strip_prefix(self.path.segments())?;
        let mut owning = self;
        for namespace in rest {
            owning = owning.submodules.get(namespace)?;
        }
        Some(owning)
    }

    /// Look up a table by its [`ModuleItemKey`], also returning the module that owns it.
    ///
    /// The owning module is needed to resolve the table's type refs, which point into that
    /// module's typespace rather than the root's.
    pub fn find_table(&self, key: ModuleItemKey<'_, TableDef>) -> Option<(&ModuleDef, &TableDef)> {
        let owning = self.resolve_path(key.0)?;
        Some((owning, owning.tables.get(key.1)?))
    }

    /// Look up a view by its [`ModuleItemKey`], also returning the module that owns it.
    pub fn find_view(&self, key: ModuleItemKey<'_, ViewDef>) -> Option<(&ModuleDef, &ViewDef)> {
        let owning = self.resolve_path(key.0)?;
        Some((owning, owning.views.get(key.1)?))
    }

    /// The table that stores the sub-object (index, sequence, constraint or schedule)
    /// named `name` in the module mounted at `namespace`.
    pub fn find_storing_table(
        &self,
        namespace: &NamespacePath,
        name: &RawIdentifier,
    ) -> Option<(&ModuleDef, &TableDef)> {
        let owning = self.resolve_path(namespace)?;
        Some((owning, owning.stored_in_table_def(name)?))
    }

    /// The reducers of the module definition.
    pub fn reducers(&self) -> impl Iterator<Item = &ReducerDef> {
        self.reducers.values()
    }

    /// Returns all reducer ids and definitions in depth-first submodule order.
    ///
    /// IDs are assigned as follows: consumer's own reducers first (0..N), then each
    /// submodule's reducers in the order they appear in `submodules`, recursively.
    pub fn reducer_ids_and_defs(&self) -> Vec<(ReducerId, &ReducerDef)> {
        let mut out = Vec::with_capacity(self.reducer_count());
        self.collect_reducers(0, &mut out);
        out
    }

    /// Total reducer count including all submodules (depth-first sum).
    pub fn reducer_count(&self) -> usize {
        self.reducers.len() + self.submodules.values().map(|m| m.reducer_count()).sum::<usize>()
    }

    fn collect_reducers<'a>(&'a self, offset: usize, out: &mut Vec<(ReducerId, &'a ReducerDef)>) {
        for (i, def) in self.reducers.values().enumerate() {
            out.push(((offset + i).into(), def));
        }
        let mut child_offset = offset + self.reducers.len();
        for submodule in self.submodules.values() {
            submodule.collect_reducers(child_offset, out);
            child_offset += submodule.reducer_count();
        }
    }

    /// All reducers across this module and all submodules, in depth-first order.
    ///
    /// Each item is `(path, owning_def, reducer_def)` where `path` is the namespace path
    /// to be prepended to the reducer's name as its wire name (empty for the root).
    pub fn all_reducers_with_prefix(&self) -> Vec<(NamespacePath, &ModuleDef, &ReducerDef)> {
        let mut out = Vec::new();
        self.collect_reducers_with_prefix(&NamespacePath::root(), &mut out);
        out
    }

    fn collect_reducers_with_prefix<'a>(
        &'a self,
        prefix: &NamespacePath,
        out: &mut Vec<(NamespacePath, &'a ModuleDef, &'a ReducerDef)>,
    ) {
        for reducer in self.reducers.values() {
            out.push((prefix.clone(), self, reducer));
        }
        for (ns, submodule) in &self.submodules {
            submodule.collect_reducers_with_prefix(&prefix.child(ns.clone()), out);
        }
    }

    /// All procedures across this module and all submodules, in depth-first order.
    ///
    /// Each item is `(path, owning_def, procedure_def)` where `path` is the namespace path
    /// to be prepended to the procedure's name as its wire name (empty for the root).
    pub fn all_procedures_with_prefix(&self) -> Vec<(NamespacePath, &ModuleDef, &ProcedureDef)> {
        let mut out = Vec::new();
        self.collect_procedures_with_prefix(&NamespacePath::root(), &mut out);
        out
    }

    fn collect_procedures_with_prefix<'a>(
        &'a self,
        prefix: &NamespacePath,
        out: &mut Vec<(NamespacePath, &'a ModuleDef, &'a ProcedureDef)>,
    ) {
        for procedure in self.procedures.values() {
            out.push((prefix.clone(), self, procedure));
        }
        for (ns, submodule) in &self.submodules {
            submodule.collect_procedures_with_prefix(&prefix.child(ns.clone()), out);
        }
    }

    /// The procedures of the module definition.
    pub fn procedures(&self) -> impl Iterator<Item = &ProcedureDef> {
        self.procedures.values()
    }

    /// The HTTP handlers of the module definition.
    pub fn http_handlers(&self) -> impl Iterator<Item = &HttpHandlerDef> {
        self.http_handlers.values()
    }

    /// The HTTP routes of the module definition.
    pub fn http_routes(&self) -> &[HttpRouteDef] {
        &self.http_routes
    }

    /// Returns warnings about this module's definition that will not prevent publishing.
    ///
    /// - Warns when a submodule registers HTTP routes via a top-level router export
    ///   because those routes are ignored by the host.
    pub fn collect_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        for (namespace, submodule_def) in self.submodules() {
            if !submodule_def.http_routes().is_empty() {
                // Module code narrows contexts by accessor name, not by canonical namespace.
                let accessor = submodule_def.mount_accessor_name().unwrap_or(namespace);
                warnings.push(format!(
                    "The submodule under namespace '{namespace}' registers HTTP routes via a router. \
                     Route registrations in submodules are ignored. Only the root module's routes \
                     are served. Define routes in the root module and call the submodule's HTTP handler \
                     functions via `ctx.as.{accessor}`."
                ));
            }
            warnings.extend(submodule_def.collect_warnings());
        }
        warnings
    }

    /// Returns an iterator over all HTTP handler ids and definitions.
    pub fn http_handler_ids_and_defs(&self) -> impl ExactSizeIterator<Item = (HttpHandlerId, &HttpHandlerDef)> {
        self.http_handlers
            .values()
            .enumerate()
            .map(|(idx, def)| (idx.into(), def))
    }

    pub fn http_handler_by_id(&self, id: HttpHandlerId) -> &HttpHandlerDef {
        &self.http_handlers[id.0 as usize]
    }

    pub fn get_http_handler_by_id(&self, id: HttpHandlerId) -> Option<&HttpHandlerDef> {
        self.http_handlers.get_index(id.0 as usize).map(|(_, def)| def)
    }

    pub fn http_handler_full<K: ?Sized + Hash + Equivalent<Identifier>>(
        &self,
        name: &K,
    ) -> Option<(HttpHandlerId, &HttpHandlerDef)> {
        let (idx, _key, def) = self.http_handlers.get_full(name)?;
        Some((HttpHandlerId(idx as u32), def))
    }

    pub fn match_http_route(
        &self,
        method: &spacetimedb_lib::http::Method,
        path: &str,
    ) -> Option<(HttpHandlerId, &HttpHandlerDef, &HttpRouteDef)> {
        // TODO(perf): Replace this linear scan with a trie or other indexed routing structure.
        for route in &self.http_routes {
            if route.path.as_ref() != path {
                continue;
            }
            let method_matches = matches!(route.method, MethodOrAny::Any)
                || matches!(route.method, MethodOrAny::Method(ref route_method) if route_method == method);
            if !method_matches {
                continue;
            }
            let (handler_id, handler_def) = self.http_handler_full(&route.handler_name)?;
            return Some((handler_id, handler_def, route));
        }
        None
    }

    /// The views of the module definition.
    pub fn views(&self) -> impl Iterator<Item = &ViewDef> {
        self.views.values()
    }

    /// The type definitions of the module definition.
    pub fn types(&self) -> impl Iterator<Item = &TypeDef> {
        self.types.values()
    }

    /// The row-level security policies of the module definition.
    pub fn row_level_security(&self) -> impl Iterator<Item = &RawRowLevelSecurityDefV9> {
        self.row_level_security_raw.values()
    }

    /// The `Typespace` used by the module.
    ///
    /// `AlgebraicTypeRef`s in the table, reducer, and type alias declarations refer to this typespace.
    ///
    /// The typespace must satisfy `Typespace::is_valid_for_client_code_generation`. That is, all types stored in the typespace must either:
    /// 1. satisfy `AlgebraicType::is_valid_for_client_type_definition`
    /// 2. and/or `AlgebraicType::is_valid_for_client_type_use`.
    ///
    /// Types satisfying condition 1 correspond to generated classes in client code.
    /// (Types satisfying condition 2 are an artifact of the module bindings, and do not affect the semantics of the module definition.)
    ///
    /// Types satisfying condition 1 are required to have corresponding `RawTypeDefV9` declarations in the module.
    pub fn typespace(&self) -> &Typespace {
        &self.typespace
    }

    /// The typespace of the module from a different perspective, one useful for client code generation.
    pub fn typespace_for_generate(&self) -> &TypespaceForGenerate {
        &self.typespace_for_generate
    }

    /// The `TableDef` an entity in the global namespace is stored in, if any.
    ///
    /// Generally, you will want to use the `lookup` method on the entity type instead.
    pub fn stored_in_table_def(&self, name: &RawIdentifier) -> Option<&TableDef> {
        self.stored_in_table_def
            .get(name)
            .and_then(|table_name| self.tables.get(table_name))
    }

    /// Lookup a definition by its key in `self`.
    pub fn lookup<T: ModuleDefLookup>(&self, key: T::Key<'_>) -> Option<&T> {
        T::lookup(self, key)
    }

    /// Lookup a definition by its key in `self`, panicking if not found.
    /// Only use this method if you are sure the key exists in the module definition.
    pub fn lookup_expect<T: ModuleDefLookup>(&self, key: T::Key<'_>) -> &T {
        T::lookup(self, key).expect("expected ModuleDef to contain key, but it does not")
    }

    /// Convenience method to look up a table, possibly by a string.
    pub fn table<K: ?Sized + Hash + Equivalent<Identifier>>(&self, name: &K) -> Option<&TableDef> {
        // If the string IS a valid identifier, we can just look it up.
        self.tables.get(name)
    }

    /// Convenience method to look up a view, possibly by a string.
    pub fn view<K: ?Sized + Hash + Equivalent<Identifier>>(&self, name: &K) -> Option<&ViewDef> {
        // If the string IS a valid identifier, we can just look it up.
        self.views.get(name)
    }

    /// Convenience method to look up a view, possibly by a string, returning its id as well.
    pub fn view_full<K: ?Sized + Hash + Equivalent<Identifier>>(&self, name: &K) -> Option<(ViewFnPtr, &ViewDef)> {
        // If the string IS a valid identifier, we can just look it up.
        self.views.get(name).map(|def| (def.fn_ptr, def))
    }

    /// Convenience method to look up a reducer, possibly by a string.
    pub fn reducer<K: ?Sized + Hash + Equivalent<Identifier>>(&self, name: &K) -> Option<&ReducerDef> {
        // If the string IS a valid identifier, we can just look it up.
        self.reducers.get(name)
    }

    /// Convenience method to look up a reducer, possibly by a string, returning its id as well.
    pub fn reducer_full<K: ?Sized + Hash + Equivalent<Identifier>>(
        &self,
        name: &K,
    ) -> Option<(ReducerId, &ReducerDef)> {
        // If the string IS a valid identifier, we can just look it up.
        self.reducers.get_full(name).map(|(idx, _, def)| (idx.into(), def))
    }

    /// Look up a reducer by its wire name, resolving qualified names like `"myauth.verify_token"`.
    ///
    /// A plain name searches the consumer's own reducers. A dot-qualified name routes to
    /// the matching submodule and recurses. Nesting is supported: `"auth.baz.cleanup"`.
    /// Returns the depth-first `ReducerId` and the `ReducerDef`.
    pub fn reducer_by_name(&self, name: &str) -> Option<(ReducerId, &ReducerDef)> {
        self.reducer_by_name_with_module(name).map(|(id, def, _)| (id, def))
    }

    /// Like `reducer_by_name` but also returns the `ModuleDef` that owns the reducer.
    /// Use the returned `ModuleDef` (not `self`) when calling `arg_seed_for`, so that
    /// type-index references in the `ReducerDef` are resolved against the correct typespace.
    pub fn reducer_by_name_with_module<'a>(&'a self, name: &str) -> Option<(ReducerId, &'a ReducerDef, &'a ModuleDef)> {
        match name.split_once('.') {
            None => self
                .reducers
                .get_full(name)
                .map(|(idx, _, def)| (idx.into(), def, self)),
            Some((namespace, rest)) => {
                let mut offset = self.reducers.len();
                for (ns, submodule) in &self.submodules {
                    if ns == namespace {
                        let (inner_id, def, owning) = submodule.reducer_by_name_with_module(rest)?;
                        return Some(((offset + inner_id.idx()).into(), def, owning));
                    }
                    offset += submodule.reducer_count();
                }
                None
            }
        }
    }

    /// Look up a reducer by its depth-first id.
    pub fn reducer_by_id(&self, id: ReducerId) -> &ReducerDef {
        self.get_reducer_by_id(id)
            .unwrap_or_else(|| panic!("reducer id {id:?} out of range"))
    }

    /// Look up a reducer by its depth-first id, returning `None` if it doesn't exist.
    pub fn get_reducer_by_id(&self, id: ReducerId) -> Option<&ReducerDef> {
        let idx = id.idx();
        if idx < self.reducers.len() {
            return self.reducers.get_index(idx).map(|(_, def)| def);
        }
        let mut offset = self.reducers.len();
        for submodule in self.submodules.values() {
            let count = submodule.reducer_count();
            if idx < offset + count {
                return submodule.get_reducer_by_id(ReducerId::from(idx - offset));
            }
            offset += count;
        }
        None
    }

    /// Look up a view by its id, and whether it is anonymous.
    pub fn get_view_by_id(&self, id: ViewFnPtr, is_anonymous: bool) -> Option<&ViewDef> {
        self.views
            .iter()
            .find(|(_, def)| def.fn_ptr == id && def.is_anonymous == is_anonymous)
            .map(|(_, def)| def)
    }

    /// Look up a view by its globally-unique fn_ptr (the offset-adjusted id used by the WASM dispatch layer).
    /// Returns the `ViewDef` and the owning `ModuleDef`.
    pub fn get_view_by_global_id_with_module(
        &self,
        global_id: ViewFnPtr,
        is_anonymous: bool,
    ) -> Option<(&ViewDef, &ModuleDef)> {
        self.get_view_by_global_id_inner(global_id.0, is_anonymous, 0, 0)
    }

    fn get_view_by_global_id_inner(
        &self,
        global_id: u32,
        is_anonymous: bool,
        anon_offset: u32,
        non_anon_offset: u32,
    ) -> Option<(&ViewDef, &ModuleDef)> {
        let local_count = if is_anonymous {
            self.anon_view_count() as u32
        } else {
            self.non_anon_view_count() as u32
        };
        let offset = if is_anonymous { anon_offset } else { non_anon_offset };
        if global_id < offset + local_count {
            return self
                .views
                .values()
                .find(|def| def.fn_ptr.0 + offset == global_id && def.is_anonymous == is_anonymous)
                .map(|def| (def, self));
        }
        let mut anon_off = anon_offset + self.anon_view_count() as u32;
        let mut non_anon_off = non_anon_offset + self.non_anon_view_count() as u32;
        for submodule in self.submodules.values() {
            let submodule_anon = submodule.total_anon_view_count() as u32;
            let submodule_non_anon = submodule.total_non_anon_view_count() as u32;
            let submodule_count = if is_anonymous {
                submodule_anon
            } else {
                submodule_non_anon
            };
            let submodule_off = if is_anonymous { anon_off } else { non_anon_off };
            if global_id < submodule_off + submodule_count {
                return submodule.get_view_by_global_id_inner(global_id, is_anonymous, anon_off, non_anon_off);
            }
            anon_off += submodule_anon;
            non_anon_off += submodule_non_anon;
        }
        None
    }

    /// Look up a view by its wire name, resolving dot-qualified names like `"lib.library_view"`.
    ///
    /// A plain name searches this module's own views. A dot-qualified name routes to
    /// the matching submodule and recurses. Returns the `ViewDef` and the owning `ModuleDef`.
    pub fn view_by_name_with_module<'a>(&'a self, name: &str) -> Option<(&'a ViewDef, &'a ModuleDef)> {
        match name.split_once('.') {
            None => self.views.get(name).map(|def| (def, self)),
            Some((namespace, rest)) => {
                let submodule = self.submodules.get(namespace)?;
                submodule.view_by_name_with_module(rest)
            }
        }
    }

    /// Like [`view_by_name_with_module`] but also returns the globally-unique `ViewFnPtr`
    /// that the WASM dispatch layer expects (offset by all anon/non-anon views that precede
    /// this one in depth-first module order).
    pub fn view_by_name_with_global_fn_ptr<'a>(
        &'a self,
        name: &NamespacedIdentifier,
    ) -> Option<(ViewFnPtr, &'a ViewDef, &'a ModuleDef)> {
        let anon_offset = 0u32;
        let non_anon_offset = 0u32;
        self.view_by_name_with_global_fn_ptr_inner(name, anon_offset, non_anon_offset)
    }

    fn view_by_name_with_global_fn_ptr_inner<'a>(
        &'a self,
        name: &str,
        anon_offset: u32,
        non_anon_offset: u32,
    ) -> Option<(ViewFnPtr, &'a ViewDef, &'a ModuleDef)> {
        match name.split_once('.') {
            None => {
                let def = self.views.get(name)?;
                let offset = if def.is_anonymous { anon_offset } else { non_anon_offset };
                Some((ViewFnPtr(def.fn_ptr.0 + offset), def, self))
            }
            Some((namespace, rest)) => {
                let mut anon_off = anon_offset + self.anon_view_count() as u32;
                let mut non_anon_off = non_anon_offset + self.non_anon_view_count() as u32;
                for (ns, submodule) in &self.submodules {
                    if ns == namespace {
                        return submodule.view_by_name_with_global_fn_ptr_inner(rest, anon_off, non_anon_off);
                    }
                    anon_off += submodule.total_anon_view_count() as u32;
                    non_anon_off += submodule.total_non_anon_view_count() as u32;
                }
                None
            }
        }
    }

    /// Count of anonymous views in this module (not including submodules).
    pub fn anon_view_count(&self) -> usize {
        self.views.values().filter(|v| v.is_anonymous).count()
    }

    /// Count of non-anonymous views in this module (not including submodules).
    pub fn non_anon_view_count(&self) -> usize {
        self.views.values().filter(|v| !v.is_anonymous).count()
    }

    /// Total anonymous view count including all submodules (depth-first sum).
    pub fn total_anon_view_count(&self) -> usize {
        self.anon_view_count()
            + self
                .submodules
                .values()
                .map(|m| m.total_anon_view_count())
                .sum::<usize>()
    }

    /// Total non-anonymous view count including all submodules (depth-first sum).
    pub fn total_non_anon_view_count(&self) -> usize {
        self.non_anon_view_count()
            + self
                .submodules
                .values()
                .map(|m| m.total_non_anon_view_count())
                .sum::<usize>()
    }

    /// Convenience method to look up a procedure, possibly by a string.
    pub fn procedure<K: ?Sized + Hash + Equivalent<Identifier>>(&self, name: &K) -> Option<&ProcedureDef> {
        // If the string IS a valid identifier, we can just look it up.
        self.procedures.get(name)
    }

    /// Convenience method to look up a procedure, possibly by a string, returning its id as well.
    pub fn procedure_full<K: ?Sized + Hash + Equivalent<Identifier>>(
        &self,
        name: &K,
    ) -> Option<(ProcedureId, &ProcedureDef)> {
        // If the string IS a valid identifier, we can just look it up.
        self.procedures.get_full(name).map(|(idx, _, def)| (idx.into(), def))
    }

    /// Look up a procuedure by its id, panicking if it doesn't exist.
    pub fn procedure_by_id(&self, id: ProcedureId) -> &ProcedureDef {
        self.get_procedure_by_id(id)
            .unwrap_or_else(|| panic!("procedure id {id:?} out of range"))
    }

    /// Look up a procuedure by its id, returning `None` if it doesn't exist.
    pub fn get_procedure_by_id(&self, id: ProcedureId) -> Option<&ProcedureDef> {
        self.get_procedure_by_id_with_module(id).map(|(_, def, _)| def)
    }

    /// Resolve a flattened wire ID to its host-qualified name, definition and
    /// owning module. Procedure definitions store local names and type refs.
    pub fn get_procedure_by_id_with_module(
        &self,
        id: ProcedureId,
    ) -> Option<(NamespacedIdentifier, &ProcedureDef, &ModuleDef)> {
        let idx = id.idx();
        if idx < self.procedures.len() {
            return self
                .procedures
                .get_index(idx)
                .map(|(_, def)| (self.path.join(def.name.clone()), def, self));
        }
        let mut offset = self.procedures.len();
        for submodule in self.submodules.values() {
            let count = submodule.procedure_count();
            if idx < offset + count {
                return submodule.get_procedure_by_id_with_module(ProcedureId::from(idx - offset));
            }
            offset += count;
        }
        None
    }

    /// Total procedure count including all submodules (depth-first sum).
    pub fn procedure_count(&self) -> usize {
        self.procedures.len() + self.submodules.values().map(|m| m.procedure_count()).sum::<usize>()
    }

    /// Look up a procedure by its wire name, resolving qualified names like `"mylib.proc_name"`.
    ///
    /// A plain name searches the module's own procedures. A dot-qualified name routes to
    /// the matching submodule and recurses. Returns the depth-first `ProcedureId` and the `ProcedureDef`.
    pub fn procedure_by_name(&self, name: &str) -> Option<(ProcedureId, &ProcedureDef)> {
        self.procedure_by_name_with_module(name).map(|(id, def, _)| (id, def))
    }

    /// Like `procedure_by_name` but also returns the `ModuleDef` that owns the procedure.
    /// Use the returned `ModuleDef` (not `self`) when calling `arg_seed_for`.
    pub fn procedure_by_name_with_module<'a>(
        &'a self,
        name: &str,
    ) -> Option<(ProcedureId, &'a ProcedureDef, &'a ModuleDef)> {
        match name.split_once('.') {
            None => self
                .procedures
                .get_full(name)
                .map(|(idx, _, def)| (idx.into(), def, self)),
            Some((namespace, rest)) => {
                let mut offset = self.procedures.len();
                for (ns, submodule) in &self.submodules {
                    if ns == namespace {
                        let (inner_id, def, owning) = submodule.procedure_by_name_with_module(rest)?;
                        return Some(((offset + inner_id.idx()).into(), def, owning));
                    }
                    offset += submodule.procedure_count();
                }
                None
            }
        }
    }

    /// Looks up a lifecycle reducer defined in the module.
    pub fn lifecycle_reducer(&self, lifecycle: Lifecycle) -> Option<(ReducerId, &ReducerDef)> {
        self.lifecycle_reducers[lifecycle].map(|i| (i, &self.reducers[i.idx()]))
    }

    /// All lifecycle reducer assignments for this module (does not include submodules).
    pub fn lifecycle_reducers_map(&self) -> &EnumMap<Lifecycle, Option<ReducerId>> {
        &self.lifecycle_reducers
    }

    pub fn migrations_map(&self) -> &IndexMap<spacetimedb_lib::Hash, MigrationDef> {
        &self.migrations
    }

    /// Returns a `DeserializeSeed` that can pull data from a `Deserializer` for `def`.
    pub fn arg_seed_for<'a, T>(&'a self, def: &'a T) -> ArgsSeed<'a, T> {
        ArgsSeed(self.typespace.with_type(def))
    }

    /// Look up the name corresponding to an `AlgebraicTypeRef`.
    pub fn type_def_from_ref(&self, r: AlgebraicTypeRef) -> Option<(&ScopedTypeName, &TypeDef)> {
        let name = self.refmap.get(&r)?;
        let def = self
            .types
            .get(name)
            .expect("if it was in refmap, it should be in types");

        Some((name, def))
    }

    /// Convenience method to look up a table and convert it to a `TableSchema`.
    /// All indexes, constraints, etc inside the table will have ID 0!
    pub fn table_schema<K: ?Sized + Hash + Equivalent<Identifier>>(
        &self,
        name: &K,
        table_id: TableId,
    ) -> Option<TableSchema> {
        // If the string IS a valid identifier, we can just look it up.
        let table_def = self.tables.get(name)?;
        Some(TableSchema::from_module_def(self, table_def, (), table_id))
    }

    /// Lookup a definition by its key in `self`, panicking if it is not found.
    pub fn expect_lookup<T: ModuleDefLookup>(&self, key: T::Key<'_>) -> &T {
        if let Some(result) = T::lookup(self, key) {
            result
        } else {
            panic!("expected ModuleDef to contain {key:?}, but it does not");
        }
    }

    /// Expect that this module definition contains a definition.
    pub fn expect_contains<Def: ModuleDefLookup>(&self, def: &Def) {
        if let Some(my_def) = self.lookup(def.key()) {
            assert_eq!(
                def as *const Def, my_def as *const Def,
                "expected ModuleDef to contain {def:?}, but it contained {my_def:?}"
            );
        } else {
            panic!("expected ModuleDef to contain {:?}, but it does not", def.key());
        }
    }
}

impl TryFrom<RawModuleDef> for ModuleDef {
    type Error = ValidationErrors;

    fn try_from(raw: RawModuleDef) -> Result<Self, Self::Error> {
        match raw {
            RawModuleDef::V8BackCompat(v8_mod) => Self::try_from(v8_mod),
            RawModuleDef::V9(v9_mod) => Self::try_from(v9_mod),
            RawModuleDef::V10(v10_mod) => Self::try_from(v10_mod),
            _ => unimplemented!(),
        }
    }
}
impl TryFrom<raw_def::v8::RawModuleDefV8> for ModuleDef {
    type Error = ValidationErrors;

    fn try_from(v8_mod: raw_def::v8::RawModuleDefV8) -> Result<Self, Self::Error> {
        // it is not necessary to generate indexes for a v8 mod, since the validation
        // handles index generation.
        validate::v8::validate(v8_mod)
    }
}
impl TryFrom<raw_def::v9::RawModuleDefV9> for ModuleDef {
    type Error = ValidationErrors;

    fn try_from(v9_mod: raw_def::v9::RawModuleDefV9) -> Result<Self, Self::Error> {
        validate::v9::validate(v9_mod)
    }
}
/// Note: this conversion is lossy for modules with submodules. `RawModuleDefV9` has no
/// submodule representation, so submodules (and everything defined in them) are dropped.
/// Callers serving V9 to old clients should be aware those clients see a partial module.
impl From<ModuleDef> for RawModuleDefV9 {
    fn from(val: ModuleDef) -> Self {
        let ModuleDef {
            path: _,
            tables,
            views,
            reducers,
            lifecycle_reducers: _,
            types,
            typespace,
            stored_in_table_def: _,
            typespace_for_generate: _,
            refmap: _,
            row_level_security_raw,
            procedures,
            http_handlers: _,
            http_routes: _,
            raw_module_def_version: _,
            submodules: _,
            accessor_path: _,
            environment: _,
            migrations: _,
            raw_def_v10: _,
        } = val;

        // Extract column defaults from tables before consuming tables
        let column_defaults: Vec<_> = tables
            .iter()
            .flat_map(|(table_name, table_def)| {
                table_def.columns.iter().enumerate().filter_map(|(col_id, col)| {
                    col.default_value.as_ref().map(|default_val| {
                        RawMiscModuleExportV9::ColumnDefaultValue(RawColumnDefaultValueV9 {
                            table: table_name.clone().into(),
                            col_id: ColId(col_id as u16),
                            value: spacetimedb_sats::bsatn::to_vec(default_val).unwrap().into(),
                        })
                    })
                })
            })
            .collect();

        RawModuleDefV9 {
            tables: to_raw(tables),
            reducers: reducers.into_iter().map(|(_, def)| def.into()).collect(),
            types: to_raw(types),
            misc_exports: column_defaults
                .into_iter()
                .chain(procedures.into_iter().map(|(_, def)| def.into()))
                .chain(views.into_iter().map(|(_, def)| def.into()))
                .collect(),
            typespace,
            row_level_security: row_level_security_raw.into_iter().map(|(_, def)| def).collect(),
        }
    }
}

impl TryFrom<raw_def::v10::RawModuleDefV10> for ModuleDef {
    type Error = ValidationErrors;

    fn try_from(v10_mod: raw_def::v10::RawModuleDefV10) -> Result<Self, Self::Error> {
        validate::v10::validate(v10_mod)
    }
}

impl From<ModuleDef> for RawModuleDefV10 {
    fn from(val: ModuleDef) -> Self {
        let ModuleDef {
            path: _,
            tables,
            views,
            reducers,
            lifecycle_reducers,
            types,
            typespace,
            stored_in_table_def: _,
            typespace_for_generate: _,
            refmap: _,
            row_level_security_raw,
            procedures,
            http_handlers,
            http_routes,
            raw_module_def_version: _,
            submodules,
            accessor_path: _,
            environment,
            migrations,
            raw_def_v10: _,
        } = val;

        // Names are already canonicalized. Disable further case conversion so revalidation
        // preserves them.
        let mut sections = vec![RawModuleDefV10Section::CaseConversionPolicy(
            raw_def::v10::CaseConversionPolicy::None,
        )];
        if let Some(environment) = environment {
            sections.push(RawModuleDefV10Section::Environment(
                environment.into_declarations().into_iter().map(|x| x.into()).collect(),
            ));
        }
        let mut explicit_names = ExplicitNames::default();

        sections.push(RawModuleDefV10Section::Typespace(typespace));

        // Extract lifecycle reducer names before consuming reducers.
        let raw_lifecycle: Vec<RawLifeCycleReducerDefV10> = lifecycle_reducers
            .into_iter()
            .filter_map(|(lifecycle, reducer_id)| {
                let id = reducer_id?;
                let (name, _) = reducers.get_index(id.idx())?;
                Some(RawLifeCycleReducerDefV10 {
                    lifecycle_spec: lifecycle,
                    function_name: name.clone().into(),
                })
            })
            .collect();

        let raw_types: Vec<RawTypeDefV10> = types.into_values().map(Into::into).collect();
        if !raw_types.is_empty() {
            sections.push(RawModuleDefV10Section::Types(raw_types));
        }

        // Collect schedules and outboxes from tables (V10 stores them in separate sections).
        // Also collect ExplicitNames for tables: accessor_name → source_name, name → canonical_name.
        let mut schedules = Vec::new();
        let mut outboxes = Vec::new();
        let mut cache_policies = Vec::new();
        let raw_tables: Vec<RawTableDefV10> = tables
            .into_values()
            .map(|td| {
                if td.cache_policy != TableCachePolicy::RequiredInMemory {
                    cache_policies.push(RawTableCachePolicyV10 {
                        table_name: td.accessor_name.clone().into(),
                        policy: td.cache_policy,
                    });
                }
                // Always emit name as ExplicitNames canonical_name.
                explicit_names.insert_table(
                    RawIdentifier::from(td.accessor_name.clone()),
                    RawIdentifier::from(td.name.clone()),
                );
                if let Some(sched) = td.schedule.clone() {
                    schedules.push(RawScheduleDefV10 {
                        source_name: Some(sched.name.into()),
                        table_name: td.name.clone().into(),
                        schedule_at_col: sched.at_column,
                        function_name: sched.function_name.into(),
                    });
                }
                if let Some(outbox) = td.outbox.clone() {
                    outboxes.push(RawOutboxDefV10 {
                        table_name: td.accessor_name.clone().into(),
                        remote_reducer: outbox.remote_reducer.into(),
                        target_column: outbox.target_column,
                        arg_columns: outbox.arg_columns,
                        on_result_reducer: outbox
                            .on_result_reducer
                            .map(|name| reducers[name.local()].accessor_name.clone().into()),
                        signature_hash: outbox.signature_hash,
                    });
                }
                td.into()
            })
            .collect();
        if !raw_tables.is_empty() {
            sections.push(RawModuleDefV10Section::Tables(raw_tables));
        }
        if !cache_policies.is_empty() {
            sections.push(RawModuleDefV10Section::TableCachePolicies(cache_policies));
        }

        // Collect ExplicitNames for reducers: accessor_name → source_name, name → canonical_name.
        // local name so re-validating this raw def doesn't reject dotted identifiers.
        let raw_reducers: Vec<RawReducerDefV10> = reducers
            .into_values()
            .map(|rd| {
                explicit_names.insert_function(
                    RawIdentifier::from(rd.accessor_name.clone()),
                    RawIdentifier::from(rd.name.local().clone()),
                );
                rd.into()
            })
            .collect();
        if !raw_reducers.is_empty() {
            sections.push(RawModuleDefV10Section::Reducers(raw_reducers));
        }

        // Collect ExplicitNames for procedures: accessor_name → source_name, name → canonical_name.
        let raw_procedures: Vec<RawProcedureDefV10> = procedures
            .into_values()
            .map(|pd| {
                explicit_names.insert_function(
                    RawIdentifier::from(pd.accessor_name.clone()),
                    RawIdentifier::from(pd.name.clone()),
                );
                pd.into()
            })
            .collect();
        if !raw_procedures.is_empty() {
            sections.push(RawModuleDefV10Section::Procedures(raw_procedures));
        }

        let raw_http_routes: Vec<RawHttpRouteDefV10> = http_routes
            .into_iter()
            .map(|route| RawHttpRouteDefV10 {
                handler_function: http_handlers[&route.handler_name].accessor_name.clone().into(),
                ..route.into()
            })
            .collect();
        let raw_http_handlers: Vec<RawHttpHandlerDefV10> = http_handlers
            .into_values()
            .map(|hd| {
                explicit_names.insert_function(
                    RawIdentifier::from(hd.accessor_name.clone()),
                    RawIdentifier::from(hd.name.clone()),
                );
                RawHttpHandlerDefV10 {
                    source_name: hd.accessor_name.into(),
                }
            })
            .collect();
        if !raw_http_handlers.is_empty() {
            sections.push(RawModuleDefV10Section::HttpHandlers(raw_http_handlers));
        }

        if !raw_http_routes.is_empty() {
            sections.push(RawModuleDefV10Section::HttpRoutes(raw_http_routes));
        }

        // Collect ExplicitNames for views: accessor_name → source_name, name → canonical_name.
        let mut raw_view_primary_keys = Vec::new();
        let raw_views: Vec<RawViewDefV10> = views
            .into_values()
            .map(|vd| {
                explicit_names.insert_function(
                    RawIdentifier::from(vd.accessor_name.clone()),
                    RawIdentifier::from(vd.name.clone()),
                );
                // Only explicit procedural-view primary keys are serialized into
                // `ViewPrimaryKeys`. Primary keys for query builder views are
                // inferred again during validation from the returned table type.
                if vd.is_procedural()
                    && let Some(primary_key) = vd.primary_key
                    && let Some(column) = vd.return_columns.get(primary_key.idx())
                {
                    raw_view_primary_keys.push(RawViewPrimaryKeyDefV10 {
                        view_source_name: RawIdentifier::from(vd.accessor_name.clone()),
                        // Use the already canonicalized column name, because this raw
                        // module def is being emitted from an already canonicalized
                        // `ModuleDef`. The `Typespace` section we emit below contains
                        // those canonical column names, and V10 has no column-level
                        // `ExplicitNames` section to translate source column names
                        // during the next validation pass. Therefore the serialized
                        // primary-key column must match the canonical name present in
                        // the emitted return type.
                        columns: vec![RawIdentifier::from(column.name.clone())],
                    });
                }
                vd.into()
            })
            .collect();
        if !raw_views.is_empty() {
            sections.push(RawModuleDefV10Section::Views(raw_views));
        }
        if !raw_view_primary_keys.is_empty() {
            sections.push(RawModuleDefV10Section::ViewPrimaryKeys(raw_view_primary_keys));
        }

        if !schedules.is_empty() {
            sections.push(RawModuleDefV10Section::Schedules(schedules));
        }

        if !outboxes.is_empty() {
            sections.push(RawModuleDefV10Section::Outboxes(outboxes));
        }

        if !raw_lifecycle.is_empty() {
            sections.push(RawModuleDefV10Section::LifeCycleReducers(raw_lifecycle));
        }

        let raw_rls: Vec<RawRowLevelSecurityDefV10> = row_level_security_raw.into_values().collect();
        if !raw_rls.is_empty() {
            sections.push(RawModuleDefV10Section::RowLevelSecurity(raw_rls));
        }

        let submodules: Vec<_> = submodules
            .into_iter()
            .map(|(namespace, module)| {
                let accessor = module.mount_accessor_name().unwrap_or(&namespace).to_string();
                explicit_names.insert_namespace(accessor.clone(), namespace);
                RawSubmoduleV10 {
                    namespace: accessor,
                    module: module.into(),
                }
            })
            .collect();
        if !submodules.is_empty() {
            sections.push(RawModuleDefV10Section::Submodules(submodules));
        }

        if !migrations.is_empty() {
            let migrations = migrations
                .into_iter()
                .map(|(schema_hash, MigrationDef { name, dropped, .. })| RawMigrationDefV10 {
                    schema_hash,
                    name: name.into(),
                    dropped: dropped.into(),
                })
                .collect();
            sections.push(RawModuleDefV10Section::Migrations(migrations))
        }

        // Always emit ExplicitNames so canonical names survive the round-trip.
        sections.push(RawModuleDefV10Section::ExplicitNames(explicit_names));

        RawModuleDefV10 { sections }
    }
}

/// Implemented by definitions stored in a `ModuleDef`.
/// Allows looking definitions up in a `ModuleDef`, and across
/// `ModuleDef`s during migrations.
pub trait ModuleDefLookup: Sized + Debug + 'static {
    /// A reference to a definition of this type within a module def. This reference should be portable across migrations.
    type Key<'a>: Debug + Copy;

    /// Get a reference to this definition.
    fn key(&self) -> Self::Key<'_>;

    /// Look up this entity in the module def.
    fn lookup<'a>(module_def: &'a ModuleDef, key: Self::Key<'_>) -> Option<&'a Self>;
}

pub type ModuleItemKey<'def, T> = <T as ModuleDefLookup>::Key<'def>;

/// A data structure representing the validated definition of a database table.
///
/// Cannot be created directly. Construct a [`ModuleDef`] by validating a [`RawModuleDef`] instead,
/// and then access the tables from there.
///
/// This struct holds information about the table, including its name, columns, indexes,
/// constraints, sequences, type, and access rights.
///
/// Validation rules:
/// - The table name must be a valid identifier.
/// - The table's columns must be sorted according to [crate::db::ordering::canonical_ordering].
/// - The table's indexes, constraints, and sequences must be sorted by their keys.
/// - The table's column types may refer only to types in the containing DatabaseDef's typespace.
/// - The table's column names must be unique.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct TableDef {
    /// The name of the table.
    /// Unique within a module, acts as the table's identifier.
    /// Must be a valid [crate::db::identifier::Identifier].
    pub name: Identifier,

    /// The namespace path this table's module is mounted under, empty for the root.
    ///
    /// Together with `name` this forms the table's [`ModuleDefLookup`] key. Storing the
    /// path rather than a pre-joined qualified name keeps the local name un-duplicated;
    /// the joined form is built at the few places that need it (see
    /// [`NamespacePath::join`]). Maintained by [`ModuleDef::apply_namespace`].
    pub namespace: NamespacePath,
    /// The table identifier as defined in the module source.
    ///
    /// All the codegens should use `accessor_name` to derive the table identifier for clients.
    /// However, the `name` field should still be used when communicating with the
    /// database over the network, since the database does not necessarily know
    /// about accessor names.
    pub accessor_name: Identifier,
    /// A reference to a `ProductType` containing the columns of this table.
    /// This is the single source of truth for the table's columns.
    /// All elements of the `ProductType` must have names.
    ///
    /// Like all types in the module, this must have the [default element ordering](crate::db::default_element_ordering), UNLESS a custom ordering is declared via `ModuleDef.misc_exports` for this type.
    pub product_type_ref: AlgebraicTypeRef,

    /// The primary key of the table, if present. Must refer to a valid column.
    ///
    /// Currently, there must be a unique constraint and an index corresponding to the primary key.
    /// Eventually, we may remove the requirement for an index.
    ///
    /// The database engine does not actually care about this, but client code generation does.
    pub primary_key: Option<ColId>,

    /// The columns of this table. This stores the information in
    /// `product_type_ref` in a more convenient-to-access format.
    pub columns: Vec<ColumnDef>,

    /// The indices on the table, indexed by name.
    pub indexes: StrMap<IndexDef>,

    /// The unique constraints on the table, indexed by name.
    pub constraints: StrMap<ConstraintDef>,

    /// The sequences for the table, indexed by name.
    pub sequences: StrMap<SequenceDef>,

    /// The schedule for the table, if present.
    pub schedule: Option<ScheduleDef>,

    /// Whether this is a system- or user-created table.
    pub table_type: TableType,

    /// Whether this table is public or private.
    pub table_access: TableAccess,

    /// Residency requirement for this table's pages and blobs.
    pub cache_policy: TableCachePolicy,

    /// Whether this is an event table.
    ///
    /// Event tables persist to the commitlog but are not merged into committed state.
    /// Their rows are only visible to V2 subscribers in the transaction that inserted them.
    pub is_event: bool,

    /// IDC outbox configuration, if this table sends remote reducer calls.
    pub outbox: Option<OutboxDef>,
}

/// Configuration for an IDC outbox table.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct OutboxDef {
    /// The reducer to invoke on the target database.
    pub remote_reducer: ReducerName,
    /// Column containing the receiver database identity.
    pub target_column: ColId,
    /// Columns to encode as reducer arguments, in receiver parameter order.
    pub arg_columns: Vec<ColId>,
    /// Local reducer to invoke with the remote result before acknowledging this stream.
    pub on_result_reducer: Option<ReducerName>,
    /// Hash of the receiver reducer signature as seen by sender bindings.
    pub signature_hash: SpacetimeHash,
}

impl TableDef {
    /// Get a column of the `TableDef`.
    pub fn get_column(&self, id: ColId) -> Option<&ColumnDef> {
        self.columns.get(id.idx())
    }
    /// Get a column by the column's name.
    pub fn get_column_by_name(&self, name: &Identifier) -> Option<&ColumnDef> {
        self.columns.iter().find(|c| &c.name == name)
    }
}

impl From<TableDef> for RawTableDefV9 {
    fn from(val: TableDef) -> Self {
        let TableDef {
            name,
            product_type_ref,
            primary_key,
            columns: _, // will be reconstructed from the product type.
            indexes,
            constraints,
            sequences,
            schedule,
            table_type,
            table_access,
            ..
        } = val;

        RawTableDefV9 {
            name: name.into(),
            product_type_ref,
            primary_key: ColList::from_iter(primary_key),
            indexes: to_raw(indexes),
            constraints: to_raw(constraints),
            sequences: to_raw(sequences),
            schedule: schedule.map(Into::into),
            table_type,
            table_access,
        }
    }
}

impl From<TableDef> for RawTableDefV10 {
    fn from(val: TableDef) -> Self {
        let TableDef {
            name: _,
            namespace: _,
            product_type_ref,
            primary_key,
            columns, // names/types are reconstructed from the product type; only defaults are read here.
            indexes,
            constraints,
            sequences,
            schedule: _, // V10 stores schedules in a separate section; handled in From<ModuleDef>.
            table_type,
            table_access,
            is_event,
            accessor_name,
            outbox: _,       // V10 stores outboxes in a separate section; handled in From<ModuleDef>.
            cache_policy: _, // Stored in the optional TableCachePolicies section.
        } = val;

        RawTableDefV10 {
            source_name: accessor_name.into(),
            product_type_ref,
            primary_key: ColList::from_iter(primary_key),
            indexes: indexes.into_values().map(Into::into).collect(),
            constraints: constraints.into_values().map(Into::into).collect(),
            sequences: sequences.into_values().map(Into::into).collect(),
            table_type,
            table_access,
            default_values: columns
                .iter()
                .filter_map(|col| {
                    let default_value = col.default_value.as_ref()?;
                    Some(RawColumnDefaultValueV10 {
                        col_id: col.col_id,
                        value: spacetimedb_sats::bsatn::to_vec(default_value).unwrap().into(),
                    })
                })
                .collect(),
            is_event,
        }
    }
}

impl From<ViewDef> for TableDef {
    fn from(def: ViewDef) -> Self {
        use TableAccess::*;
        let ViewDef {
            name,
            is_public,
            product_type_ref,
            primary_key,
            return_columns,
            accessor_name,
            ..
        } = def;
        Self {
            namespace: NamespacePath::root(),
            name,
            product_type_ref,
            primary_key,
            columns: return_columns.into_iter().map(ColumnDef::from).collect(),
            indexes: <_>::default(),
            constraints: <_>::default(),
            sequences: <_>::default(),
            schedule: None,
            table_type: TableType::User,
            table_access: if is_public { Public } else { Private },
            cache_policy: TableCachePolicy::RequiredInMemory,
            is_event: false,
            accessor_name,
            outbox: None,
        }
    }
}

/// A sequence definition for a database table column.
///
/// Previous versions of this definition exposed options `start`, `min_value`, `max_value` and `increment`.
/// SpacetimeDB never exercised these options in any useful way,
/// and supporting them caused considerable implementation burden,
/// so we chose to remove them.
/// All sequences start at some arbitrary nonnegative value near zero,
/// have the range of the non-negative `i128`s,
/// and increment by 1.
/// Raw defs still have these values, but we reject any def that uses values other than the defaults.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct SequenceDef {
    /// The name of the sequence. Must be unique within the containing `ModuleDef`.
    pub name: RawIdentifier,

    /// The namespace path this sequence's module is mounted under.
    ///
    /// Together with `name` this forms the sequence's [`ModuleDefLookup`] key. A pair is used
    /// rather than a dotted name because `name` is not guaranteed to be dot-free.
    pub namespace: NamespacePath,

    /// The position of the column associated with this sequence.
    /// This refers to a column in the same `RawTableDef` that contains this `RawSequenceDef`.
    /// The column must have integral type.
    /// This must be the unique `RawSequenceDef` for this column.
    pub column: ColId,
}

impl SequenceDef {
    /// All sequences increment by 1.
    pub const INCREMENT: i128 = 1;
}

impl From<SequenceDef> for RawSequenceDefV9 {
    fn from(val: SequenceDef) -> Self {
        RawSequenceDefV9 {
            name: Some(val.name),
            column: val.column,
            start: None,
            min_value: None,
            max_value: None,
            increment: SequenceDef::INCREMENT,
        }
    }
}

impl From<SequenceDef> for RawSequenceDefV10 {
    fn from(val: SequenceDef) -> Self {
        RawSequenceDefV10 {
            source_name: Some(val.name),
            column: val.column,
            start: None,
            min_value: None,
            max_value: None,
            increment: SequenceDef::INCREMENT,
        }
    }
}

/// A struct representing the validated definition of a database index.
///
/// Cannot be created directly. Construct a [`ModuleDef`] by validating a [`RawModuleDef`] instead,
/// and then access the index from there.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct IndexDef {
    /// The name of the index. Must be unique within the containing `ModuleDef`.
    ///
    /// In V9 and earlier, this was system generated.
    /// in V10, this can be optionally passed in by the user, but if not passed in, it will be
    /// generated by the system using the same algorithm as V9 and earlier.
    pub name: RawIdentifier,

    /// The namespace path this index's module is mounted under.
    ///
    /// Together with `name` this forms the index's [`ModuleDefLookup`] key. A pair is used
    /// rather than a dotted name because `name` is not guaranteed to be dot-free.
    pub namespace: NamespacePath,

    /// This will be the same as `name` for [`RawModuleDefV9`].
    /// For [`RawModuleDefV10`], this is an auto-generated globally unique name
    /// derived from the module source.
    ///
    /// This exists as a hacky workaround to make the `index_name_from_id`
    /// syscall work without requiring the module to know about the canonical
    /// index name field. It serves as an alias for `name` in Database.
    pub source_name: RawIdentifier,

    /// The name of the index to use for client code generation.
    ///
    /// In V9 and earlier, this could be supplied by the user via the `accessor`
    /// macro in bindings. In those versions, this may be `None` if the index
    /// was auto-generated and no accessor name was provided by the user. In
    /// that case, no client code will be generated for this index.
    pub accessor_name: Option<Identifier>,
    /// The algorithm parameters for the index.
    pub algorithm: IndexAlgorithm,
}

impl IndexDef {
    /// Whether this index was generated by the system.
    pub fn generated(&self) -> bool {
        self.accessor_name.is_none()
    }
}

impl From<IndexDef> for RawIndexDefV9 {
    fn from(val: IndexDef) -> Self {
        RawIndexDefV9 {
            name: Some(val.name),
            algorithm: match val.algorithm {
                IndexAlgorithm::BTree(BTreeAlgorithm { columns }) => RawIndexAlgorithm::BTree { columns },
                IndexAlgorithm::Hash(HashAlgorithm { columns }) => RawIndexAlgorithm::Hash { columns },
                IndexAlgorithm::Direct(DirectAlgorithm { column }) => RawIndexAlgorithm::Direct { column },
            },
            accessor_name: val.accessor_name.map(Into::into),
        }
    }
}

impl From<IndexDef> for RawIndexDefV10 {
    fn from(val: IndexDef) -> Self {
        RawIndexDefV10 {
            source_name: Some(val.source_name),
            accessor_name: val.accessor_name.map(Into::into),
            algorithm: val.algorithm.into(),
        }
    }
}

/// Data specifying a supported index algorithm.
#[non_exhaustive]
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum IndexAlgorithm {
    /// Implemented using a rust `std::collections::BTreeMap`.
    BTree(BTreeAlgorithm),
    /// Implemented using a rust `HashMap`.
    Hash(HashAlgorithm),
    /// Implemented using `DirectUniqueIndex`.
    Direct(DirectAlgorithm),
}

impl spacetimedb_memory_usage::MemoryUsage for IndexAlgorithm {
    fn heap_usage(&self) -> usize {
        match self {
            Self::BTree(a) => a.heap_usage(),
            Self::Direct(a) => a.heap_usage(),
            Self::Hash(a) => a.heap_usage(),
        }
    }
}

impl IndexAlgorithm {
    /// Get the columns of the index.
    pub fn columns(&self) -> ColOrCols<'_> {
        match self {
            Self::BTree(btree) => ColOrCols::ColList(&btree.columns),
            Self::Hash(hash) => ColOrCols::ColList(&hash.columns),
            Self::Direct(direct) => ColOrCols::Col(direct.column),
        }
    }
    /// Find the column index for a given field.
    ///
    /// *NOTE*: This take in account the possibility of permutations.
    pub fn find_col_index(&self, pos: usize) -> Option<ColId> {
        self.columns().iter().find(|col_id| col_id.idx() == pos)
    }
}

impl From<IndexAlgorithm> for RawIndexAlgorithm {
    fn from(val: IndexAlgorithm) -> Self {
        match val {
            IndexAlgorithm::BTree(BTreeAlgorithm { columns }) => Self::BTree { columns },
            IndexAlgorithm::Hash(HashAlgorithm { columns }) => Self::Hash { columns },
            IndexAlgorithm::Direct(DirectAlgorithm { column }) => Self::Direct { column },
        }
    }
}

/// Data specifying a BTree index.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct BTreeAlgorithm {
    /// The columns to index.
    pub columns: ColList,
}

impl spacetimedb_memory_usage::MemoryUsage for BTreeAlgorithm {
    fn heap_usage(&self) -> usize {
        self.columns.heap_usage()
    }
}

impl<CL: Into<ColList>> From<CL> for BTreeAlgorithm {
    fn from(columns: CL) -> Self {
        let columns = columns.into();
        Self { columns }
    }
}

impl From<BTreeAlgorithm> for IndexAlgorithm {
    fn from(val: BTreeAlgorithm) -> Self {
        IndexAlgorithm::BTree(val)
    }
}

/// Data specifying a Hash index.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct HashAlgorithm {
    /// The columns to index.
    pub columns: ColList,
}

impl spacetimedb_memory_usage::MemoryUsage for HashAlgorithm {
    fn heap_usage(&self) -> usize {
        self.columns.heap_usage()
    }
}

impl<CL: Into<ColList>> From<CL> for HashAlgorithm {
    fn from(columns: CL) -> Self {
        let columns = columns.into();
        Self { columns }
    }
}

impl From<HashAlgorithm> for IndexAlgorithm {
    fn from(val: HashAlgorithm) -> Self {
        IndexAlgorithm::Hash(val)
    }
}

/// Data specifying a Direct index.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct DirectAlgorithm {
    /// The column to index.
    pub column: ColId,
}

impl spacetimedb_memory_usage::MemoryUsage for DirectAlgorithm {
    fn heap_usage(&self) -> usize {
        self.column.heap_usage()
    }
}

impl<C: Into<ColId>> From<C> for DirectAlgorithm {
    fn from(column: C) -> Self {
        let column = column.into();
        Self { column }
    }
}

impl From<DirectAlgorithm> for IndexAlgorithm {
    fn from(val: DirectAlgorithm) -> Self {
        IndexAlgorithm::Direct(val)
    }
}

/// A struct representing the validated definition of a database column.
///
/// Cannot be created directly. Construct a [`ModuleDef`] by validating a [`RawModuleDef`] instead,
/// and then access the column from there.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct ColumnDef {
    /// The name of the column.
    /// Unique within the containing `TableDef`, but
    /// NOT within the containing `ModuleDef`.
    pub name: Identifier,

    /// The name of the column as define in the module source code.
    ///
    /// This should be used in client codegens and Not `name` field.
    pub accessor_name: Identifier,

    /// The ID of this column.
    pub col_id: ColId,

    /// The type of this column. May refer to the containing `ModuleDef`'s `Typespace`.
    /// Must satisfy `AlgebraicType::is_valid_for_client_type_use`.
    ///
    /// Will always correspond to the corresponding element of this table's
    /// `product_type_ref`, that is, the element at index `col_id.idx()`
    /// with name `Some(name.as_str())`.
    pub ty: AlgebraicType,

    /// The type of the column, formatted for client code generation.
    pub ty_for_generate: AlgebraicTypeUse,

    /// The table this `ColumnDef` is stored in.
    pub table_name: Identifier,

    /// The default value of this column, if present.
    pub default_value: Option<AlgebraicValue>,
}

impl From<ViewColumnDef> for ColumnDef {
    fn from(def: ViewColumnDef) -> Self {
        let ViewColumnDef {
            name,
            col_id,
            ty,
            ty_for_generate,
            view_name: table_name,
            accessor_name,
        } = def;
        Self {
            name,
            col_id,
            ty,
            ty_for_generate,
            table_name,
            default_value: None,
            accessor_name,
        }
    }
}

/// A struct representing a validated view column
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct ViewColumnDef {
    /// The name of the column.
    pub name: Identifier,

    pub accessor_name: Identifier,

    /// The position of this column in the view's return type.
    pub col_id: ColId,

    /// The type of this column.
    pub ty: AlgebraicType,

    /// The type of the column, formatted for client code generation.
    pub ty_for_generate: AlgebraicTypeUse,

    /// The view this def is stored in.
    pub view_name: Identifier,
}

impl From<ColumnDef> for ViewColumnDef {
    fn from(
        ColumnDef {
            name,
            col_id,
            ty,
            ty_for_generate,
            table_name: view_name,
            accessor_name,
            ..
        }: ColumnDef,
    ) -> Self {
        Self {
            name,
            col_id,
            ty,
            ty_for_generate,
            view_name,
            accessor_name,
        }
    }
}

/// A struct representing a validated view parameter
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct ViewParamDef {
    /// The name of the parameter.
    pub name: Identifier,

    /// The position of this parameter in the view's parameter list.
    pub col_id: ColId,

    /// The type of this parameter.
    pub ty: AlgebraicType,

    /// The type of the parameter, formatted for client code generation.
    pub ty_for_generate: AlgebraicTypeUse,

    /// The view this def is stored in.
    pub view_name: Identifier,
}

/// A constraint definition attached to a table.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ConstraintDef {
    /// The name of the constraint. Unique within the containing `ModuleDef`.
    pub name: RawIdentifier,

    /// The namespace path this constraint's module is mounted under.
    ///
    /// Together with `name` this forms the constraint's [`ModuleDefLookup`] key. A pair is used
    /// rather than a dotted name because `name` is not guaranteed to be dot-free.
    pub namespace: NamespacePath,

    /// The data for the constraint.
    pub data: ConstraintData,
}

impl From<ConstraintDef> for RawConstraintDefV9 {
    fn from(val: ConstraintDef) -> Self {
        RawConstraintDefV9 {
            name: Some(val.name),
            data: val.data.into(),
        }
    }
}

impl From<ConstraintDef> for RawConstraintDefV10 {
    fn from(val: ConstraintDef) -> Self {
        RawConstraintDefV10 {
            source_name: Some(val.name),
            data: val.data.into(),
        }
    }
}

/// Data for a constraint attached to a table.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub enum ConstraintData {
    Unique(UniqueConstraintData),
}

impl spacetimedb_memory_usage::MemoryUsage for ConstraintData {
    fn heap_usage(&self) -> usize {
        match self {
            ConstraintData::Unique(d) => d.heap_usage(),
        }
    }
}

impl ConstraintData {
    /// If this is a unique constraint, returns the columns that must be unique.
    /// Otherwise, returns `None`.
    pub fn unique_columns(&self) -> Option<&ColSet> {
        match &self {
            ConstraintData::Unique(UniqueConstraintData { columns }) => Some(columns),
        }
    }
}

impl From<ConstraintData> for RawConstraintDataV9 {
    fn from(val: ConstraintData) -> Self {
        match val {
            ConstraintData::Unique(unique) => RawConstraintDataV9::Unique(unique.into()),
        }
    }
}

/// Requires that the projection of the table onto these columns is an bijection.
///
/// That is, there must be a one-to-one relationship between a row and the `columns` of that row.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct UniqueConstraintData {
    /// The columns on the containing `TableDef`
    pub columns: ColSet,
}

impl spacetimedb_memory_usage::MemoryUsage for UniqueConstraintData {
    fn heap_usage(&self) -> usize {
        self.columns.heap_usage()
    }
}

impl From<UniqueConstraintData> for RawUniqueConstraintDataV9 {
    fn from(val: UniqueConstraintData) -> Self {
        RawUniqueConstraintDataV9 {
            columns: val.columns.into(),
        }
    }
}

impl From<UniqueConstraintData> for ConstraintData {
    fn from(val: UniqueConstraintData) -> Self {
        ConstraintData::Unique(val)
    }
}

/// Data for the `RLS` policy on a table.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct RowLevelSecurityDef {
    /// The `sql` expression to use for row-level security.
    pub sql: RawSql,
}

impl From<RowLevelSecurityDef> for RawRowLevelSecurityDefV9 {
    fn from(val: RowLevelSecurityDef) -> Self {
        RawRowLevelSecurityDefV9 { sql: val.sql }
    }
}

#[derive(Copy, Clone, Eq, PartialEq, Debug, Ord, PartialOrd)]
pub enum FunctionKind {
    /// Functions which have not yet been determined to be reducers or procedures.
    ///
    /// Used as a placeholder during module validation,
    /// when pre-processing [`ScheduleDef`]s prior to validating their scheduled functions.
    /// Will never appear in a fully-validated [`ModuleDef`],
    /// and should not be placed in errors either.
    Unknown,
    Reducer,
    Procedure,
}

impl fmt::Display for FunctionKind {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            FunctionKind::Unknown => "exported function",
            FunctionKind::Reducer => "reducer",
            FunctionKind::Procedure => "procedure",
        })
    }
}

/// Marks a table as a timer table for a scheduled reducer or procedure.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct ScheduleDef {
    /// The name of the schedule. Must be unique within the containing `ModuleDef`.
    pub name: Identifier,

    /// The namespace path this schedule's module is mounted under.
    /// See [`TableDef::namespace`].
    pub namespace: NamespacePath,

    /// The name of the column that stores the desired invocation time.
    ///
    /// Must be named `scheduled_at` and be of type `ScheduleAt`.
    pub at_column: ColId,

    /// The name of the column that stores the invocation ID.
    ///
    /// Must be named `scheduled_id` and be of type `u64`.
    pub id_column: ColId,

    /// The name of the reducer or procedure to call.
    pub function_name: Identifier,

    /// Whether the `function_name` refers to a reducer or a procedure.
    pub function_kind: FunctionKind,
}

impl From<ScheduleDef> for RawScheduleDefV9 {
    fn from(val: ScheduleDef) -> Self {
        RawScheduleDefV9 {
            name: Some(val.name.into()),
            reducer_name: val.function_name.into(),
            scheduled_at_column: val.at_column,
        }
    }
}

/// A type exported by the module.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct TypeDef {
    /// The (scoped) name of the type.
    pub accessor_name: ScopedTypeName,

    /// The type to which the alias refers.
    /// Look in `ModuleDef.typespace` for the actual type,
    /// or in `ModuleDef.typespace_for_generate` for the client codegen version.
    pub ty: AlgebraicTypeRef,

    /// Whether this type has a custom ordering.
    pub custom_ordering: bool,
}
impl From<TypeDef> for RawTypeDefV9 {
    fn from(val: TypeDef) -> Self {
        RawTypeDefV9 {
            name: val.accessor_name.into(),
            ty: val.ty,
            custom_ordering: val.custom_ordering,
        }
    }
}

impl From<TypeDef> for RawTypeDefV10 {
    fn from(val: TypeDef) -> Self {
        RawTypeDefV10 {
            source_name: val.accessor_name.into(),
            ty: val.ty,
            custom_ordering: val.custom_ordering,
        }
    }
}

/// A scoped type name, in the form `scope0::scope1::...::scopeN::name`.
///
/// These are the names that will be used *in client code generation*, NOT the names used for types
/// in the module source code.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopedTypeName {
    /// The scope for this type.
    ///
    /// Empty unless a sats `name` attribute is used, e.g.
    /// `#[sats(name = "namespace.name")]` in Rust.
    scope: Box<[Identifier]>,

    /// The name of the type.
    ///
    /// Eventually, we may add more information to this, such as generic arguments.
    name: Identifier,
}
impl ScopedTypeName {
    /// Create a new `ScopedTypeName` from a scope and a name.
    pub fn new(scope: Box<[Identifier]>, name: Identifier) -> Self {
        ScopedTypeName { scope, name }
    }

    /// Try to create a new `ScopedTypeName` from a scope and a name.
    /// Errors if the scope or name are invalid.
    pub fn try_new(
        scope: impl IntoIterator<Item = RawIdentifier>,
        name: impl Into<RawIdentifier>,
    ) -> Result<Self, ErrorStream<IdentifierError>> {
        let scope = scope
            .into_iter()
            .map(|chunk| Identifier::new(chunk).map_err(ErrorStream::from))
            .collect_all_errors();
        let name = Identifier::new(name.into()).map_err(ErrorStream::from);
        let (scope, name) = (scope, name).combine_errors()?;
        Ok(ScopedTypeName { scope, name })
    }

    /// Create a new `ScopedTypeName` with an empty scope.
    pub fn from_name(name: Identifier) -> Self {
        ScopedTypeName {
            scope: Box::new([]),
            name,
        }
    }

    /// Retrieve the name of this type.
    pub fn name(&self) -> &Identifier {
        &self.name
    }

    /// Retrieve the name of this type, if the scope is empty.
    pub fn as_identifier(&self) -> Option<&Identifier> {
        self.scope.is_empty().then_some(&self.name)
    }

    /// Iterate over the segments of this name.
    pub fn name_segments(&self) -> impl Iterator<Item = &Identifier> {
        self.scope.iter().chain(std::iter::once(&self.name))
    }
}
impl fmt::Debug for ScopedTypeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // we can wrap this in a pair of double quotes, since we know
        // none of its elements contain quotes.
        f.write_char('"')?;
        for scope in &*self.scope {
            write!(f, "{scope}::")?;
        }
        write!(f, "{}\"", self.name)
    }
}
impl fmt::Display for ScopedTypeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for scope in &*self.scope {
            write!(f, "{scope}::")?;
        }
        fmt::Display::fmt(&self.name, f)
    }
}
impl TryFrom<RawScopedTypeNameV9> for ScopedTypeName {
    type Error = ErrorStream<IdentifierError>;

    fn try_from(value: RawScopedTypeNameV9) -> Result<Self, Self::Error> {
        Self::try_new(value.scope.into_vec(), value.name)
    }
}
impl From<ScopedTypeName> for RawScopedTypeNameV9 {
    fn from(val: ScopedTypeName) -> Self {
        RawScopedTypeNameV9 {
            scope: val.scope.into_vec().into_iter().map(|id| id.into()).collect(),
            name: val.name.into(),
        }
    }
}

impl From<ScopedTypeName> for RawScopedTypeNameV10 {
    fn from(val: ScopedTypeName) -> Self {
        RawScopedTypeNameV10 {
            scope: val.scope.into_vec().into_iter().map(|id| id.into()).collect(),
            source_name: val.name.into(),
        }
    }
}

/// A view exported by the module.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct ViewDef {
    /// The name of the view. This must be unique within the module.
    pub name: Identifier,

    /// The namespace path this view's module is mounted under.
    /// See [`TableDef::namespace`].
    pub namespace: NamespacePath,

    /// The view identifier as defined in the module source.
    ///
    /// Similar to `[TableDef.accessor_name]`.
    pub accessor_name: Identifier,

    /// Is this a public or a private view?
    /// Currently only public views are supported.
    /// Private views may be supported in the future.
    pub is_public: bool,

    /// Is this view anonymous?
    /// An anonymous view does not know who called it.
    /// Specifically, it is a view that has an `AnonymousViewContext` as its first argument.
    /// This type does not have access to the `Identity` of the caller.
    pub is_anonymous: bool,

    /// It represents the unique index of this view within the module.
    /// Module contains separate list for anonymous and non-anonymous views,
    /// so `is_anonymous` is needed to fully identify the view along with this index.
    pub fn_ptr: ViewFnPtr,

    /// The parameters of the view.
    ///
    /// This `ProductType` need not be registered in the module's `Typespace`.
    pub params: ProductType,

    /// The parameters of the view, formatted for client codegen.
    ///
    /// This `ProductType` need not be registered in the module's `TypespaceForGenerate`.
    pub params_for_generate: ProductTypeDef,

    /// The return type of the view.
    /// Either `Option<T>`, `Vec<T>`, or `Query<T>` where:
    ///
    /// 1. `T` is a [`ProductType`] containing the columns of the view
    /// 2. `T` is registered in the module's typespace
    /// 3. `Option<T>` refers to [`AlgebraicType::option()`]
    /// 4. `Vec<T>` refers to [`AlgebraicType::array()`]
    /// 5. `Query<T>` is a special [`ProductType`] `{ __query__: T }`
    pub return_type: AlgebraicType,

    /// The return type of the view, formatted for client codegen.
    pub return_type_for_generate: AlgebraicTypeUse,

    /// The single source of truth for the view's columns.
    ///
    /// If a view can return only `Option<T>`, `Vec<T>`, or `Query<T>`,
    /// this is a reference to the inner product type `T`.
    /// All elements of `T` must have names.
    pub product_type_ref: AlgebraicTypeRef,

    /// The primary key of the view.
    ///
    /// This is set for query-builder views when the underlying table has a primary key.
    /// The database engine does not actually care about this, but client code generation does.
    pub primary_key: Option<ColId>,

    /// The return columns of this view.
    /// The same information is stored in `product_type_ref`.
    /// This is just a more convenient-to-access format.
    pub return_columns: Vec<ViewColumnDef>,

    /// The columns that track the arguments of this view.
    /// The same information is stored in `params`.
    /// This is just a more convenient-to-access format.
    pub param_columns: Vec<ViewParamDef>,
}

impl ViewDef {
    /// Get a column by the column's name.
    pub fn get_column_by_name(&self, name: &Identifier) -> Option<&ViewColumnDef> {
        self.return_columns.iter().find(|c| &c.name == name)
    }

    /// Get a parameter by the parameter's name.
    pub fn get_param_by_name(&self, name: &Identifier) -> Option<&ViewParamDef> {
        self.param_columns.iter().find(|c| &c.name == name)
    }

    /// Is this a procedural view or query builder view?
    pub fn is_procedural(&self) -> bool {
        use extract_view_return_product_type_ref as extract_kind;
        matches!(extract_kind(&self.return_type), Some((_, ViewKind::Procedural)))
    }
}

impl From<ViewDef> for RawViewDefV9 {
    fn from(val: ViewDef) -> Self {
        let ViewDef {
            name,
            is_anonymous,
            is_public,
            params,
            return_type,
            fn_ptr: index,
            ..
        } = val;
        RawViewDefV9 {
            name: name.into(),
            index: index.into(),
            is_anonymous,
            is_public,
            params,
            return_type,
        }
    }
}

impl From<ViewDef> for RawViewDefV10 {
    fn from(val: ViewDef) -> Self {
        let ViewDef {
            accessor_name,
            is_anonymous,
            is_public,
            params,
            params_for_generate,
            return_type,
            fn_ptr,
            ..
        } = val;
        RawViewDefV10 {
            source_name: accessor_name.into(),
            index: fn_ptr.into(),
            is_public,
            is_anonymous,
            params: canonical_params(params, &params_for_generate),
            return_type,
        }
    }
}

impl From<ViewDef> for RawMiscModuleExportV9 {
    fn from(def: ViewDef) -> Self {
        Self::View(def.into())
    }
}

/// The visibility of a function (reducer or procedure).
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum FunctionVisibility {
    /// Not callable by arbitrary clients.
    ///
    /// Still callable by the module owner, collaborators,
    /// and internal module code.
    Private,

    /// Callable from client code.
    ClientCallable,
}

impl FunctionVisibility {
    pub fn is_private(&self) -> bool {
        matches!(self, FunctionVisibility::Private)
    }
}

use spacetimedb_lib::db::raw_def::v10::FunctionVisibility as RawFunctionVisibility;
impl From<RawFunctionVisibility> for FunctionVisibility {
    fn from(val: RawFunctionVisibility) -> Self {
        match val {
            RawFunctionVisibility::Private => FunctionVisibility::Private,
            RawFunctionVisibility::ClientCallable => FunctionVisibility::ClientCallable,
        }
    }
}

impl From<FunctionVisibility> for RawFunctionVisibility {
    fn from(val: FunctionVisibility) -> Self {
        match val {
            FunctionVisibility::Private => RawFunctionVisibility::Private,
            FunctionVisibility::ClientCallable => RawFunctionVisibility::ClientCallable,
        }
    }
}

/// A reducer exported by the module.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct ReducerDef {
    /// The name of the reducer. This must be unique within the module's set of reducers and
    /// procedures. Qualified by the namespace the module is mounted under; see [`ReducerName`].
    pub name: ReducerName,

    /// The reducer name as defined in the module source.
    ///
    /// All the codegens should use `accessor_name` to generate reducers.
    /// However, the `name` field should still be used when communicating with the
    /// database over the network, since the database does not necessarily know
    /// about accessor names.
    pub accessor_name: ReducerName,

    /// The parameters of the reducer.
    ///
    /// This `ProductType` need not be registered in the module's `Typespace`.
    pub params: ProductType,

    /// The parameters of the reducer, formatted for client codegen.
    ///
    /// This `ProductType` need not be registered in the module's `TypespaceForGenerate`.
    pub params_for_generate: ProductTypeDef,

    /// The special role of this reducer in the module lifecycle, if any.
    pub lifecycle: Option<Lifecycle>,

    /// The visibility of this reducer.
    pub visibility: FunctionVisibility,

    /// The return type of the reducer on success.
    pub ok_return_type: AlgebraicType,

    /// The return type of the reducer on error.
    pub err_return_type: AlgebraicType,
}

impl ReducerDef {
    /// Parameter types with schema names.
    pub fn params(&self) -> ProductType {
        canonical_params(self.params.clone(), &self.params_for_generate)
    }
}

// Keep the original typespace references, but use the names resolved by validation so
// revalidating the raw definition with CaseConversionPolicy::None preserves the schema.
fn canonical_params(mut params: ProductType, params_for_generate: &ProductTypeDef) -> ProductType {
    assert_eq!(params.elements.len(), params_for_generate.elements.len());
    for (param, (name, _)) in params.elements.iter_mut().zip(params_for_generate.elements.iter()) {
        param.name = Some(name.clone().into());
    }
    params
}

const REDUCER_SIGNATURE_HASH_DOMAIN: &[u8] = b"spacetimedb:idc:reducer-signature:v1\0";

/// Computes the IDC signature hash from parameter names, order, types, and both return types.
///
/// The encoding is the versioned domain prefix followed by BSATN
/// `(AlgebraicType::Product(params), ok_return_type, err_return_type, reducer_typespace)`,
/// hashed with Keccak-256. Reducer Typespace are a `Vec<AlgebraicType>` in first-use order,
/// traversing parameters, then the success type, then the error type, kind of reducer local
/// typespace.
pub fn reducer_signature_hash(
    params: &ProductType,
    ok_return_type: &AlgebraicType,
    err_return_type: &AlgebraicType,
    typespace: &Typespace,
) -> spacetimedb_lib::Hash {
    fn normalize(
        ty: &mut AlgebraicType,
        typespace: &Typespace,
        refs: &mut BTreeMap<AlgebraicTypeRef, AlgebraicTypeRef>,
        reducer_typespace: &mut Typespace,
    ) {
        match ty {
            AlgebraicType::Ref(original) => {
                // Number reachable types in first-use order so unrelated types and
                // their positions in the module's typespace do not affect the hash.
                let local_idx = if let Some(local_idx) = refs.get(original) {
                    *local_idx
                } else {
                    // Reserve the id before following references so recursive types
                    // can refer back to this definition while it is being copied.
                    let local_idx = reducer_typespace.add(AlgebraicType::unit());
                    refs.insert(*original, local_idx);
                    let mut definition = typespace[*original].clone();
                    normalize(&mut definition, typespace, refs, reducer_typespace);
                    reducer_typespace[local_idx] = definition;
                    local_idx
                };
                *original = local_idx;
            }
            AlgebraicType::Product(product) => {
                for field in &mut product.elements {
                    normalize(&mut field.algebraic_type, typespace, refs, reducer_typespace);
                }
            }
            AlgebraicType::Sum(sum) => {
                for variant in &mut sum.variants {
                    normalize(&mut variant.algebraic_type, typespace, refs, reducer_typespace);
                }
            }
            AlgebraicType::Array(array) => normalize(&mut array.elem_ty, typespace, refs, reducer_typespace),
            _ => {}
        }
    }

    let mut params = AlgebraicType::Product(params.clone());
    let mut ok_return_type = ok_return_type.clone();
    let mut err_return_type = err_return_type.clone();
    let mut refs = BTreeMap::new();
    let mut reducer_typespace = Typespace::default();
    for ty in [&mut params, &mut ok_return_type, &mut err_return_type] {
        normalize(ty, typespace, &mut refs, &mut reducer_typespace);
    }
    let mut bytes = REDUCER_SIGNATURE_HASH_DOMAIN.to_vec();
    bsatn::to_writer(
        &mut bytes,
        &(params, ok_return_type, err_return_type, reducer_typespace.types),
    )
    .expect("validated signature should serialize");
    hash_bytes(&bytes)
}

impl From<ReducerDef> for RawReducerDefV9 {
    fn from(val: ReducerDef) -> Self {
        RawReducerDefV9 {
            name: val.name.into(),
            params: val.params,
            lifecycle: val.lifecycle,
        }
    }
}

impl From<ReducerDef> for RawReducerDefV10 {
    fn from(val: ReducerDef) -> Self {
        RawReducerDefV10 {
            source_name: val.accessor_name.into(),
            params: canonical_params(val.params, &val.params_for_generate),
            visibility: val.visibility.into(),
            ok_return_type: val.ok_return_type,
            err_return_type: val.err_return_type,
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct ProcedureDef {
    /// The name of the procedure.
    ///
    /// This must be unique within the module's set of reducers and procedures.
    pub name: Identifier,

    /// The procedure name as defined in the module source.
    ///
    /// Similar to `[ReducerDef.accessor_name]`.
    pub accessor_name: Identifier,
    /// The parameters of the procedure.
    ///
    /// This `ProductType` need not be registered in the module's `Typespace`.
    pub params: ProductType,

    /// The parameters of the procedure, formatted for client codegen.
    ///
    /// This `ProductType` need not be registered in the module's `TypespaceForGenerate`.
    pub params_for_generate: ProductTypeDef,

    /// The return type of the procedure.
    ///
    /// If this is a non-special compound type, it should be registered in the module's `Typespace`
    /// and indirected through an [`AlgebraicType::Ref`].
    pub return_type: AlgebraicType,

    /// The return type of the procedure.
    ///
    /// If this is a non-special compound type, it should be registered in the module's `TypespaceForGenerate`
    /// and indirected through an [`AlgebraicTypeUse::Ref`].
    pub return_type_for_generate: AlgebraicTypeUse,

    /// The visibility of this procedure.
    pub visibility: FunctionVisibility,
}

#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct HttpHandlerDef {
    /// The canonical name of the handler.
    pub name: Identifier,

    /// The handler name as defined in the module source.
    pub accessor_name: Identifier,
}

#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct HttpRouteDef {
    pub handler_name: Identifier,
    pub method: spacetimedb_lib::db::raw_def::v10::MethodOrAny,
    pub path: Box<str>,
}

impl From<HttpRouteDef> for RawHttpRouteDefV10 {
    fn from(val: HttpRouteDef) -> Self {
        RawHttpRouteDefV10 {
            handler_function: val.handler_name.into(),
            method: val.method,
            path: RawIdentifier::new(val.path.as_ref()),
        }
    }
}

impl From<ProcedureDef> for RawProcedureDefV9 {
    fn from(val: ProcedureDef) -> Self {
        RawProcedureDefV9 {
            name: val.name.into(),
            params: val.params,
            return_type: val.return_type,
        }
    }
}

impl From<ProcedureDef> for RawProcedureDefV10 {
    fn from(val: ProcedureDef) -> Self {
        RawProcedureDefV10 {
            source_name: val.accessor_name.into(),
            params: canonical_params(val.params, &val.params_for_generate),
            return_type: val.return_type,
            visibility: val.visibility.into(),
        }
    }
}

impl From<ProcedureDef> for RawMiscModuleExportV9 {
    fn from(def: ProcedureDef) -> Self {
        Self::Procedure(def.into())
    }
}

#[derive(Debug, Clone)]
pub struct MigrationDef {
    pub name: Identifier,
    pub namespace: NamespacePath,
    pub dropped: ModuleDef,
}

impl ModuleDefLookup for TableDef {
    // (namespace, name). See [`TableDef::namespace`].
    type Key<'a> = (&'a NamespacePath, &'a Identifier);

    fn key(&self) -> Self::Key<'_> {
        (&self.namespace, &self.name)
    }

    fn lookup<'a>(module_def: &'a ModuleDef, (namespace, name): Self::Key<'_>) -> Option<&'a Self> {
        module_def.resolve_path(namespace)?.tables.get(name)
    }
}

impl ModuleDefLookup for SequenceDef {
    // (namespace, name). See [`SequenceDef::namespace`].
    type Key<'a> = (&'a NamespacePath, &'a RawIdentifier);

    fn key(&self) -> Self::Key<'_> {
        (&self.namespace, &self.name)
    }

    fn lookup<'a>(module_def: &'a ModuleDef, (namespace, name): Self::Key<'_>) -> Option<&'a Self> {
        let owning = module_def.resolve_path(namespace)?;
        owning.stored_in_table_def(name)?.sequences.get(name)
    }
}

impl ModuleDefLookup for IndexDef {
    // (namespace, name). See [`IndexDef::namespace`].
    type Key<'a> = (&'a NamespacePath, &'a RawIdentifier);

    fn key(&self) -> Self::Key<'_> {
        (&self.namespace, &self.name)
    }

    fn lookup<'a>(module_def: &'a ModuleDef, (namespace, name): Self::Key<'_>) -> Option<&'a Self> {
        let owning = module_def.resolve_path(namespace)?;
        owning.stored_in_table_def(name)?.indexes.get(name)
    }
}

impl ModuleDefLookup for ColumnDef {
    // (table_name, column_name).
    // We don't use `ColId` here because we want this to be portable
    // across migrations.
    type Key<'a> = (&'a Identifier, &'a Identifier);

    fn key(&self) -> Self::Key<'_> {
        (&self.table_name, &self.name)
    }

    fn lookup<'a>(module_def: &'a ModuleDef, (table_name, name): Self::Key<'_>) -> Option<&'a Self> {
        module_def
            .tables
            .get(table_name)
            .and_then(|table| table.get_column_by_name(name))
    }
}

impl ModuleDefLookup for ViewColumnDef {
    // We don't use `ColId` here because we want this to be portable
    // across migrations.
    type Key<'a> = (&'a Identifier, &'a Identifier);

    fn key(&self) -> Self::Key<'_> {
        (&self.view_name, &self.name)
    }

    fn lookup<'a>(module_def: &'a ModuleDef, (view_name, name): Self::Key<'_>) -> Option<&'a Self> {
        module_def
            .views
            .get(view_name)
            .and_then(|view| view.get_column_by_name(name))
    }
}

impl ModuleDefLookup for ViewParamDef {
    // We don't use `ColId` here because we want this to be portable
    // across migrations.
    type Key<'a> = (&'a Identifier, &'a Identifier);

    fn key(&self) -> Self::Key<'_> {
        (&self.view_name, &self.name)
    }

    fn lookup<'a>(module_def: &'a ModuleDef, (view_name, name): Self::Key<'_>) -> Option<&'a Self> {
        module_def
            .views
            .get(view_name)
            .and_then(|view| view.get_param_by_name(name))
    }
}

impl ModuleDefLookup for ConstraintDef {
    // (namespace, name). See [`ConstraintDef::namespace`].
    type Key<'a> = (&'a NamespacePath, &'a RawIdentifier);

    fn key(&self) -> Self::Key<'_> {
        (&self.namespace, &self.name)
    }

    fn lookup<'a>(module_def: &'a ModuleDef, (namespace, name): Self::Key<'_>) -> Option<&'a Self> {
        let owning = module_def.resolve_path(namespace)?;
        owning.stored_in_table_def(name)?.constraints.get(name)
    }
}

impl ModuleDefLookup for RawRowLevelSecurityDefV9 {
    type Key<'a> = &'a RawSql;

    fn key(&self) -> Self::Key<'_> {
        &self.sql
    }

    fn lookup<'a>(module_def: &'a ModuleDef, key: Self::Key<'_>) -> Option<&'a Self> {
        module_def.row_level_security_raw.get(key)
    }
}

impl ModuleDefLookup for ScheduleDef {
    // (namespace, name). See [`ScheduleDef::namespace`].
    type Key<'a> = (&'a NamespacePath, &'a Identifier);

    fn key(&self) -> Self::Key<'_> {
        (&self.namespace, &self.name)
    }

    fn lookup<'a>(module_def: &'a ModuleDef, (namespace, name): Self::Key<'_>) -> Option<&'a Self> {
        let owning = module_def.resolve_path(namespace)?;
        let schedule = owning.stored_in_table_def(name.as_raw())?.schedule.as_ref()?;
        (&schedule.name == name).then_some(schedule)
    }
}

impl ModuleDefLookup for TypeDef {
    type Key<'a> = &'a ScopedTypeName;

    fn key(&self) -> Self::Key<'_> {
        &self.accessor_name
    }

    fn lookup<'a>(module_def: &'a ModuleDef, key: Self::Key<'_>) -> Option<&'a Self> {
        module_def.types.get(key)
    }
}

impl ModuleDefLookup for ReducerDef {
    type Key<'a> = &'a ReducerName;

    fn key(&self) -> Self::Key<'_> {
        &self.name
    }

    fn lookup<'a>(module_def: &'a ModuleDef, key: Self::Key<'_>) -> Option<&'a Self> {
        let key = &**key;
        module_def.reducers.get(key)
    }
}

impl ModuleDefLookup for ProcedureDef {
    type Key<'a> = &'a Identifier;

    fn key(&self) -> Self::Key<'_> {
        &self.name
    }

    fn lookup<'a>(module_def: &'a ModuleDef, key: Self::Key<'_>) -> Option<&'a Self> {
        let key = &**key;
        module_def.procedures.get(key)
    }
}

impl ModuleDefLookup for ViewDef {
    // (namespace, name). See [`TableDef::namespace`].
    type Key<'a> = (&'a NamespacePath, &'a Identifier);

    fn key(&self) -> Self::Key<'_> {
        (&self.namespace, &self.name)
    }

    fn lookup<'a>(module_def: &'a ModuleDef, (namespace, name): Self::Key<'_>) -> Option<&'a Self> {
        module_def.resolve_path(namespace)?.views.get(name)
    }
}

fn to_raw<Def, RawDef, Name>(data: HashMap<Name, Def>) -> Vec<RawDef>
where
    Def: ModuleDefLookup + Into<RawDef>,
    Name: Eq + Ord + 'static,
{
    let sorted: BTreeMap<Name, Def> = data.into_iter().collect();
    sorted.into_values().map_into().collect()
}

#[cfg(test)]
mod tests {
    use crate::{def::validate::tests::expect_identifier, error::ValidationError};

    use super::*;
    use proptest::prelude::*;
    use spacetimedb_data_structures::{expect_error_matching, map::HashCollectionExt as _};
    use spacetimedb_lib::db::raw_def::v9::RawModuleDefV9Builder;

    proptest! {
        #[test]
        fn to_raw_deterministic(vec in prop::collection::vec(any::<u32>(), 0..5)) {
            let mut map = HashMap::new();
            let name = ScopedTypeName::try_new([], "fake_name").unwrap();
            for k in vec {
                let def = TypeDef { accessor_name: name.clone(), ty: AlgebraicTypeRef(k), custom_ordering: false };
                map.insert(k, def);
            }
            let raw: Vec<RawTypeDefV9> = to_raw(map.clone());
            let raw2: Vec<RawTypeDefV9> = to_raw(map);
            prop_assert_eq!(raw, raw2);
        }
    }

    #[test]
    fn validate_new_column_with_multiple_values() {
        let mut old_builder = RawModuleDefV9Builder::new();
        old_builder
            .build_table_with_new_type(
                "Apples",
                ProductType::from([("id", AlgebraicType::U64), ("count", AlgebraicType::U16)]),
                true,
            )
            .with_default_column_value(1, AlgebraicValue::U16(12))
            .with_default_column_value(1, AlgebraicValue::U16(10))
            .finish();

        let result: Result<ModuleDef, ValidationErrors> = old_builder.finish().try_into();
        let apples = expect_identifier("Apples");

        expect_error_matching!(
            result,
            ValidationError::MultipleColumnDefaultValues {
                table,
                ..
            } => *table == apples.clone().into()
        );
    }

    #[test]
    fn v10_roundtrip_preserves_reducer_signature_casing() {
        use spacetimedb_lib::db::raw_def::v10::{CaseConversionPolicy, RawModuleDefV10Builder};

        for policy in [CaseConversionPolicy::None, CaseConversionPolicy::SnakeCase] {
            let mut builder = RawModuleDefV10Builder::new();
            builder.set_case_conversion_policy(policy);
            let item_ref = builder.add_algebraic_type(
                [],
                "Message",
                AlgebraicType::product([("Item", AlgebraicType::U64)]),
                false,
            );
            builder.add_reducer(
                "receive",
                ProductType::from([("MessageBody", AlgebraicType::Ref(item_ref))]),
            );
            builder.add_procedure(
                "read_message",
                ProductType::from([("MessageBody", AlgebraicType::Ref(item_ref))]),
                AlgebraicType::Ref(item_ref),
            );
            builder.add_view(
                "messages",
                0,
                true,
                true,
                ProductType::from([("MessageBody", AlgebraicType::Ref(item_ref))]),
                AlgebraicType::array(AlgebraicType::Ref(item_ref)),
            );
            let original: ModuleDef = builder.finish().try_into().expect("valid module");
            let roundtrip =
                ModuleDef::try_from(RawModuleDefV10::from(original.clone())).expect("valid roundtripped module");
            let signature = |module: &ModuleDef| {
                let (_, reducer) = module.reducer_by_name("receive").expect("receiver exists");
                reducer_signature_hash(
                    &reducer.params(),
                    &reducer.ok_return_type,
                    &reducer.err_return_type,
                    module.typespace(),
                )
            };

            assert_eq!(original.typespace(), roundtrip.typespace());
            assert_eq!(signature(&original), signature(&roundtrip));
            for (original, roundtrip) in original.procedures().zip(roundtrip.procedures()) {
                assert_eq!(original.params_for_generate, roundtrip.params_for_generate);
            }
            for (original, roundtrip) in original.views().zip(roundtrip.views()) {
                assert_eq!(original.params_for_generate, roundtrip.params_for_generate);
            }
        }
    }

    #[test]
    #[allow(non_snake_case)]
    fn v10_canonical_params_deserialize_on_receiver() {
        use spacetimedb_lib::db::raw_def::v10::{CaseConversionPolicy, RawModuleDefV10Builder};
        use spacetimedb_sats::{de::DeserializeSeed as _, product, WithTypespace};

        #[derive(Debug, PartialEq, spacetimedb_sats::Deserialize)]
        #[sats(crate = spacetimedb_sats)]
        struct ReceiverMessage {
            Item: u64,
        }

        for policy in [CaseConversionPolicy::None, CaseConversionPolicy::SnakeCase] {
            let mut builder = RawModuleDefV10Builder::new();
            builder.set_case_conversion_policy(policy);
            let item_ref = builder.add_algebraic_type(
                [],
                "Message",
                AlgebraicType::product([("Item", AlgebraicType::U64)]),
                false,
            );
            builder.add_reducer(
                "receive",
                ProductType::from([
                    ("MessageBody", AlgebraicType::Ref(item_ref)),
                    ("RequestID", AlgebraicType::String),
                ]),
            );
            let original: ModuleDef = builder.finish().try_into().expect("valid module");
            let roundtrip =
                ModuleDef::try_from(RawModuleDefV10::from(original.clone())).expect("valid roundtripped module");
            let (_, sender) = roundtrip.reducer_by_name("receive").unwrap();
            let (_, receiver) = original.reducer_by_name("receive").unwrap();
            let expected_names = if matches!(policy, CaseConversionPolicy::None) {
                ["MessageBody", "RequestID"]
            } else {
                ["message_body", "request_id"]
            };
            assert_eq!(
                sender
                    .params
                    .elements
                    .iter()
                    .map(|param| param.name.as_ref().unwrap().as_ref())
                    .collect::<Vec<&str>>(),
                expected_names
            );
            assert_eq!(
                receiver.params.elements[0].name.as_ref().unwrap().as_ref(),
                "MessageBody"
            );

            // Encode using the exported canonical schema, as a sender does. Distinct
            // argument types make an accidental change in parameter order observable.
            let args = product![product![42u64], "request-7"];
            let bytes = bsatn::to_vec(&WithTypespace::new(roundtrip.typespace(), &sender.params).with_value(&args))
                .expect("canonical sender arguments should encode");

            // The host still decodes against the receiver's original parameter names.
            let mut remaining = bytes.as_slice();
            let decoded = original
                .arg_seed_for(receiver)
                .deserialize(bsatn::Deserializer::new(&mut remaining))
                .expect("receiver should accept arguments encoded with canonical names");
            assert_eq!(decoded, args);
            assert!(remaining.is_empty());

            // A Rust receiver then decodes the same bytes into its source-language
            // types. BSATN carries values in order, not schema field names.
            let typed: (ReceiverMessage, String) =
                bsatn::from_slice(&bytes).expect("Rust receiver should deserialize the original argument types");
            assert_eq!(typed, (ReceiverMessage { Item: 42 }, "request-7".to_owned()));
        }
    }

    #[test]
    fn v10_roundtrip_preserves_http_handler_names() {
        use spacetimedb_lib::db::raw_def::v10::{CaseConversionPolicy, RawModuleDefV10Builder};

        for policy in [CaseConversionPolicy::SnakeCase, CaseConversionPolicy::None] {
            for canonical_name in [None, Some("WireHandler")] {
                let mut builder = RawModuleDefV10Builder::new();
                builder.set_case_conversion_policy(policy);
                builder.add_http_handler("GetSimple");
                builder.add_http_route("GetSimple", MethodOrAny::Any, "/get");
                if let Some(canonical_name) = canonical_name {
                    let mut names = ExplicitNames::default();
                    names.insert_function("GetSimple", canonical_name);
                    builder.add_http_handler("WireHandler");
                    builder.add_http_route("WireHandler", MethodOrAny::Any, "/other");
                    names.insert_function("WireHandler", "OtherHandler");
                    builder.add_explicit_names(names);
                }
                let original: ModuleDef = builder.finish().try_into().expect("valid module");
                let roundtrip = ModuleDef::try_from(RawModuleDefV10::from(original.clone()))
                    .expect("valid roundtripped HTTP routes");

                assert_eq!(original.http_handlers, roundtrip.http_handlers);
                assert_eq!(original.http_routes, roundtrip.http_routes);
            }
        }
    }

    #[test]
    fn v10_roundtrip_preserves_column_defaults() {
        use spacetimedb_lib::db::raw_def::v10::RawModuleDefV10Builder;

        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Apples",
                ProductType::from([("id", AlgebraicType::U64), ("count", AlgebraicType::U16)]),
                true,
            )
            .with_default_column_value(1, AlgebraicValue::U16(12))
            .finish();

        let module_def: ModuleDef = builder.finish().try_into().expect("valid module");
        let raw = RawModuleDefV10::from(module_def);
        let tables = raw.tables().expect("tables section");
        let defaults = &tables[0].default_values;
        assert_eq!(defaults.len(), 1);
        assert_eq!(defaults[0].col_id, ColId(1));
        assert_eq!(
            defaults[0].value,
            spacetimedb_sats::bsatn::to_vec(&AlgebraicValue::U16(12))
                .unwrap()
                .into()
        );
    }

    #[test]
    fn validate_new_column_with_malformed_value() {
        let mut old_builder = RawModuleDefV9Builder::new();
        old_builder
            .build_table_with_new_type(
                "Apples",
                ProductType::from([("id", AlgebraicType::U64), ("count", AlgebraicType::U16)]),
                true,
            )
            .with_default_column_value(1, AlgebraicValue::Bool(false))
            .with_default_column_value(1, AlgebraicValue::unit())
            .finish();

        let result: Result<ModuleDef, ValidationErrors> = old_builder.finish().try_into();
        let apples = expect_identifier("Apples");

        expect_error_matching!(
            result,
            ValidationError::ColumnDefaultValueMalformed { table, col_id, .. } => *table == apples.clone().into() && *col_id == ColId(1)
        );
        assert!(result.is_err_and(|e| e
            .into_iter()
            .filter(|e| matches!(e, ValidationError::ColumnDefaultValueMalformed { .. }))
            .count()
            == 2))
    }

    #[test]
    fn submodule_reducer_ids_are_depth_first() {
        use spacetimedb_lib::db::raw_def::v10::{RawModuleDefV10Builder, RawModuleDefV10Section, RawSubmoduleV10};

        // baz library: 1 reducer
        let mut baz_builder = RawModuleDefV10Builder::new();
        baz_builder.add_reducer("baz_reduce", ProductType::unit());

        // auth library: 1 own reducer, uses baz as a submodule
        let mut auth_builder = RawModuleDefV10Builder::new();
        auth_builder.add_reducer("auth_verify", ProductType::unit());
        let mut auth_raw = auth_builder.finish();
        auth_raw
            .sections
            .push(RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "baz".to_string(),
                module: baz_builder.finish(),
            }]));

        // consumer: 2 own reducers, uses auth as a submodule
        let mut consumer_builder = RawModuleDefV10Builder::new();
        consumer_builder.add_reducer("consumer_a", ProductType::unit());
        consumer_builder.add_reducer("consumer_b", ProductType::unit());
        let mut consumer_raw = consumer_builder.finish();
        consumer_raw
            .sections
            .push(RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "auth".to_string(),
                module: auth_raw,
            }]));

        let def: ModuleDef = consumer_raw.try_into().expect("valid module");

        // Total count: 2 consumer + 1 auth + 1 baz
        assert_eq!(def.reducer_count(), 4);

        // Depth-first order: consumer_a=0, consumer_b=1, auth_verify=2, baz_reduce=3
        let ids_and_defs = def.reducer_ids_and_defs();
        assert_eq!(ids_and_defs.len(), 4);
        assert_eq!(ids_and_defs[0].0, ReducerId(0));
        assert_eq!(&*ids_and_defs[0].1.name, "consumer_a");
        assert_eq!(ids_and_defs[1].0, ReducerId(1));
        assert_eq!(&*ids_and_defs[1].1.name, "consumer_b");
        assert_eq!(ids_and_defs[2].0, ReducerId(2));
        // A submodule reducer's `name` is qualified; `local()` is the name within its module.
        assert_eq!(&*ids_and_defs[2].1.name, "auth.auth_verify");
        assert_eq!(&**ids_and_defs[2].1.name.local(), "auth_verify");
        assert_eq!(ids_and_defs[3].0, ReducerId(3));
        assert_eq!(&*ids_and_defs[3].1.name, "auth.baz.baz_reduce");
        assert_eq!(&**ids_and_defs[3].1.name.local(), "baz_reduce");

        // get_reducer_by_id resolves submodule reducer IDs correctly
        assert_eq!(&*def.reducer_by_id(ReducerId(2)).name, "auth.auth_verify");
        assert_eq!(&*def.reducer_by_id(ReducerId(3)).name, "auth.baz.baz_reduce");
        assert!(def.get_reducer_by_id(ReducerId(4)).is_none());

        // reducer_by_name routes plain names to own reducers
        let (id, rdef) = def.reducer_by_name("consumer_a").expect("plain name resolves");
        assert_eq!(id, ReducerId(0));
        assert_eq!(&*rdef.name, "consumer_a");

        // reducer_by_name routes qualified names to submodule reducers
        let (id, rdef) = def
            .reducer_by_name("auth.auth_verify")
            .expect("qualified name resolves");
        assert_eq!(id, ReducerId(2));
        assert_eq!(&*rdef.name, "auth.auth_verify");

        // reducer_by_name routes deeply nested qualified names
        let (id, rdef) = def
            .reducer_by_name("auth.baz.baz_reduce")
            .expect("nested qualified name resolves");
        assert_eq!(id, ReducerId(3));
        assert_eq!(&*rdef.name, "auth.baz.baz_reduce");

        // Non-existent names return None
        assert!(def.reducer_by_name("auth.nonexistent").is_none());
        assert!(def.reducer_by_name("nonexistent").is_none());
        assert!(def.reducer_by_name("nonamespace.auth_verify").is_none());
    }

    #[test]
    fn reducer_signature_hash_tracks_reachable_types_not_global_ids() {
        #[derive(Clone, Copy, Debug)]
        enum SignaturePart {
            Parameter,
            OkReturn,
            ErrReturn,
        }

        fn hash_for(mut typespace: Typespace, value_type: AlgebraicType, part: SignaturePart) -> spacetimedb_lib::Hash {
            // Reserve a slot so Node can refer to itself through its children.
            let node = typespace.add(AlgebraicType::unit());
            typespace[node] = AlgebraicType::product([
                ("value", value_type),
                ("children", AlgebraicType::array(AlgebraicType::Ref(node))),
            ]);

            // Put the recursive type in one signature position at a time, keeping
            // the other positions fixed so each traversal path is checked separately.
            let node = AlgebraicType::Ref(node);
            let (param_type, ok_return_type, err_return_type) = match part {
                SignaturePart::Parameter => (node, AlgebraicType::unit(), AlgebraicType::unit()),
                SignaturePart::OkReturn => (AlgebraicType::unit(), node, AlgebraicType::unit()),
                SignaturePart::ErrReturn => (AlgebraicType::unit(), AlgebraicType::unit(), node),
            };
            let params = ProductType::from([("node", param_type)]);
            reducer_signature_hash(&params, &ok_return_type, &err_return_type, &typespace)
        }

        // This unused definition moves Node from Ref(0) to Ref(1) without
        // changing its structure or making another type reachable from it.
        let mut with_unrelated_type = Typespace::default();
        with_unrelated_type.add(AlgebraicType::product([("other", AlgebraicType::Bool)]));

        for part in [
            SignaturePart::Parameter,
            SignaturePart::OkReturn,
            SignaturePart::ErrReturn,
        ] {
            let original = hash_for(Typespace::default(), AlgebraicType::U64, part);
            let renumbered = hash_for(with_unrelated_type.clone(), AlgebraicType::U64, part);
            let changed = hash_for(Typespace::default(), AlgebraicType::String, part);

            assert_eq!(original, renumbered, "unrelated types must not affect {part:?}");
            assert_ne!(original, changed, "changing Node.value must affect {part:?}");
        }
    }

    #[test]
    fn reducer_signature_hash_uses_schema_parameter_names() {
        use spacetimedb_lib::db::raw_def::v10::RawModuleDefV10Builder;

        // The parameter references Message, which contains an array of MessagePart
        // references. Hashing must follow both levels, including the nested fields.
        let mut builder = RawModuleDefV10Builder::new();
        let part_type =
            AlgebraicType::product([("sender", AlgebraicType::identity()), ("text", AlgebraicType::String)]);
        let part_ref = builder.add_algebraic_type([], "MessagePart", part_type.clone(), false);
        let message_type = AlgebraicType::product([
            ("label", AlgebraicType::option(AlgebraicType::String)),
            ("parts", AlgebraicType::array(AlgebraicType::Ref(part_ref))),
        ]);
        let message_ref = builder.add_algebraic_type([], "Message", message_type.clone(), false);
        builder.add_reducer(
            "receive",
            ProductType::from([
                ("messageBody", AlgebraicType::Ref(message_ref)),
                ("requestId", AlgebraicType::U64),
            ]),
        );
        // These type references belong to the child, not the parent typespace.
        let mut parent = RawModuleDefV10Builder::new();
        parent.add_submodule("child", builder.finish());
        let def: ModuleDef = parent.finish().try_into().expect("valid module");
        let (_, reducer, owning) = def.reducer_by_name_with_module("child.receive").unwrap();
        // Validation applies the module's naming policy to the source parameter names.
        let expected_params = ProductType::from([
            ("message_body", AlgebraicType::Ref(message_ref)),
            ("request_id", AlgebraicType::U64),
        ]);
        assert_eq!(reducer.params(), expected_params);

        let hash = reducer_signature_hash(
            &reducer.params(),
            &reducer.ok_return_type,
            &reducer.err_return_type,
            owning.typespace(),
        );
        // Rebuild just the referenced definitions, without the surrounding module.
        let mut typespace: Typespace = [part_type, message_type].into_iter().collect();
        // Source-language spelling is irrelevant when the schema names agree.
        assert_eq!(
            hash,
            reducer_signature_hash(
                &expected_params,
                &reducer.ok_return_type,
                &reducer.err_return_type,
                &typespace,
            )
        );

        // Keep the parameter names and reference ids fixed, but change MessagePart.text
        // from String to U64. The hash must include the referenced definition's contents.
        typespace[part_ref] =
            AlgebraicType::product([("sender", AlgebraicType::identity()), ("text", AlgebraicType::U64)]);
        assert_ne!(
            hash,
            reducer_signature_hash(
                &expected_params,
                &reducer.ok_return_type,
                &reducer.err_return_type,
                &typespace,
            )
        );
    }

    #[test]
    fn reducer_signature_hash_tracks_return_types() {
        let hash_for = |ok, err| reducer_signature_hash(&ProductType::unit(), &ok, &err, &Typespace::default());
        // With no parameters, only the success and error types contribute to these differences.
        let base = hash_for(AlgebraicType::unit(), AlgebraicType::String);
        // Changing either return type independently changes the signature.
        assert_ne!(base, hash_for(AlgebraicType::U64, AlgebraicType::String));
        assert_ne!(base, hash_for(AlgebraicType::unit(), AlgebraicType::U64));
        // Success and error are distinct positions, even when the same two types are used.
        assert_ne!(base, hash_for(AlgebraicType::String, AlgebraicType::unit()));
    }

    #[test]
    fn reducer_signature_hash_tracks_contract() {
        // Keep return types fixed to isolate changes to the parameters.
        let hash_for = |params: ProductType| {
            reducer_signature_hash(
                &params,
                &AlgebraicType::unit(),
                &AlgebraicType::String,
                &Typespace::default(),
            )
        };
        let base = hash_for(ProductType::from([
            ("a", AlgebraicType::U64),
            ("b", AlgebraicType::String),
        ]));

        // BSATN arguments are positional, so reordering parameters changes the contract.
        assert_ne!(
            base,
            hash_for(ProductType::from([
                ("b", AlgebraicType::String),
                ("a", AlgebraicType::U64)
            ]))
        );
        // Names also matter: outbox columns are matched to reducer parameters by name.
        assert_ne!(
            base,
            hash_for(ProductType::from([
                ("renamed", AlgebraicType::U64),
                ("b", AlgebraicType::String)
            ]))
        );
        // Keeping names and order unchanged must not hide a parameter type change.
        assert_ne!(
            base,
            hash_for(ProductType::from([
                ("a", AlgebraicType::U32),
                ("b", AlgebraicType::String)
            ]))
        );
    }
}
