use spacetimedb_data_structures::error_stream::ErrorStream;
use spacetimedb_data_structures::map::HashMap;
use spacetimedb_lib::bsatn::Deserializer;
use spacetimedb_lib::db::raw_def::v10::*;
use spacetimedb_lib::db::raw_def::v9::Lifecycle;
use spacetimedb_lib::db::view::{extract_view_return_product_type_ref, ViewKind};
use spacetimedb_lib::de::DeserializeSeed as _;
use spacetimedb_lib::http::character_is_acceptable_for_route_path;
use spacetimedb_primitives::ReducerId;
use spacetimedb_sats::{AlgebraicType, Typespace, WithTypespace};

use crate::def::validate::v9::{
    check_function_names_are_unique, check_scheduled_functions_exist, convert, generate_schedule_name,
    generate_unique_constraint_name, identifier, CoreValidator, TableValidator, ViewValidator,
};
use crate::def::*;
use crate::error::ValidationError;
use crate::identifier::{NamespacePath, NamespacedIdentifier};
use crate::reducer_name::ReducerName;
use crate::type_for_generate::ProductTypeDef;
use crate::{def::validate::Result, error::TypeLocation};
use spacetimedb_sats::raw_identifier::{RawIdentifier, RawNamespacedIdentifier};
// Utitility struct to look up canonical names for tables, functions, and indexes based on the
// explicit names provided in the `RawModuleDefV10`.
#[derive(Default)]
pub struct ExplicitNamesLookup {
    pub tables: HashMap<RawIdentifier, RawIdentifier>,
    pub functions: HashMap<RawIdentifier, RawIdentifier>,
    pub indexes: HashMap<RawIdentifier, RawIdentifier>,
    pub namespaces: HashMap<RawIdentifier, RawIdentifier>,
}

impl ExplicitNamesLookup {
    fn new(ex: ExplicitNames) -> Self {
        let mut tables = HashMap::default();
        let mut functions = HashMap::default();
        let mut indexes = HashMap::default();
        let mut namespaces = HashMap::default();

        for entry in ex.into_entries() {
            match entry {
                ExplicitNameEntry::Table(m) => {
                    tables.insert(m.source_name, m.canonical_name);
                }
                ExplicitNameEntry::Function(m) => {
                    functions.insert(m.source_name, m.canonical_name);
                }
                ExplicitNameEntry::Index(m) => {
                    indexes.insert(m.source_name, m.canonical_name);
                }
                ExplicitNameEntry::Namespace(m) => {
                    namespaces.insert(m.source_name, m.canonical_name);
                }
                _ => {}
            }
        }

        ExplicitNamesLookup {
            tables,
            functions,
            indexes,
            namespaces,
        }
    }
}

/// Internal representation of case conversion policy, used during validation to determine how to
/// apply case conversion to names.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ValidationCase {
    None,
    SnakeCase,
    CamelCase,
}

impl From<CaseConversionPolicy> for ValidationCase {
    fn from(policy: CaseConversionPolicy) -> Self {
        match policy {
            CaseConversionPolicy::None => ValidationCase::None,
            CaseConversionPolicy::SnakeCase => ValidationCase::SnakeCase,
            _ => panic!("Unsupported case conversion policy: {:?}", policy),
        }
    }
}
/// Validate a `RawModuleDefV10` and convert it into a `ModuleDef`,
/// or return a stream of errors if the definition is invalid.
pub fn validate(def: RawModuleDefV10) -> Result<ModuleDef> {
    let environment = validate_environment(&def);
    let mut typespace = def.typespace().cloned().unwrap_or_else(|| Typespace::EMPTY.clone());
    let known_type_definitions = def.types().into_iter().flatten().map(|def| def.ty);
    let case_policy = def.case_conversion_policy().into();
    let explicit_names = def
        .explicit_names()
        .cloned()
        .map(ExplicitNamesLookup::new)
        .unwrap_or_default();
    let view_primary_keys = def.view_primary_keys().cloned().unwrap_or_default();
    // The parent chooses the namespaces its submodules are mounted under, so the parent's
    // naming policy and explicit names decide their canonical form.
    let submodules = validate_submodules(
        def.submodules().into_iter().flat_map(|s| s.iter().cloned()).collect(),
        case_policy,
        &explicit_names,
    );

    // Original `typespace` needs to be preserved to be assign `accesor_name`s to columns.
    let typespace_with_accessor_names = typespace.clone();
    // Apply case conversion to `typespace`.
    CoreValidator::typespace_case_conversion(case_policy, &mut typespace);

    let mut validator = ModuleValidatorV10 {
        core: CoreValidator {
            typespace: &typespace,
            stored_in_table_def: Default::default(),
            type_namespace: Default::default(),
            lifecycle_reducers: Default::default(),
            typespace_for_generate: TypespaceForGenerate::builder(
                &typespace_with_accessor_names,
                known_type_definitions,
            ),
            case_policy,
            explicit_names,
        },
    };

    // Important general note:
    // This file uses the `ErrorStream` combinator to return *multiple errors
    // at once* when validating a definition.
    // The general pattern is that we use `collect_all_errors` when building
    // a collection, and `combine_errors` when we have multiple
    // things to validate that are independent of each other.
    // We try to avoid using `?` until the end of a function, after we've called
    // `combine_errors` or `collect_all_errors` on all the things we need to validate.
    // Sometimes it is unavoidable to use `?` early and this should be commented on.

    let reducers = def
        .reducers()
        .cloned()
        .into_iter()
        .flatten()
        .map(|reducer| validator.validate_reducer_def(reducer))
        // Collect into a `Vec` first to preserve duplicate names.
        // Later on, in `check_function_names_are_unique`, we'll transform this into an `IndexMap`.
        .collect_all_errors::<Vec<_>>();

    let procedures = def
        .procedures()
        .cloned()
        .into_iter()
        .flatten()
        .map(|procedure| {
            validator
                .validate_procedure_def(procedure)
                .map(|procedure_def| (procedure_def.name.clone(), procedure_def))
        })
        // Collect into a `Vec` first to preserve duplicate names.
        // Later on, in `check_function_names_are_unique`, we'll transform this into an `IndexMap`.
        .collect_all_errors::<Vec<_>>();

    let http_handlers = def
        .http_handlers()
        .cloned()
        .into_iter()
        .flatten()
        .map(|handler| {
            validator
                .validate_http_handler_def(handler)
                .map(|handler_def| (handler_def.name.clone(), handler_def))
        })
        .collect_all_errors::<Vec<_>>();

    let views = def
        .views()
        .cloned()
        .into_iter()
        .flatten()
        .map(|view| {
            validator
                .validate_view_def(view, &typespace_with_accessor_names)
                .map(|view_def| (view_def.name.clone(), view_def))
        })
        .collect_all_errors();

    let tables = def
        .tables()
        .cloned()
        .into_iter()
        .flatten()
        .map(|table| {
            validator
                .validate_table_def(table, &typespace_with_accessor_names)
                .map(|table_def| (table_def.name.clone(), table_def))
        })
        .collect_all_errors();

    let mut refmap = HashMap::default();
    let types = def
        .types()
        .cloned()
        .into_iter()
        .flatten()
        .map(|ty| {
            validator.core.validate_type_def(ty.into()).map(|type_def| {
                refmap.insert(type_def.ty, type_def.accessor_name.clone());
                (type_def.accessor_name.clone(), type_def)
            })
        })
        .collect_all_errors::<HashMap<_, _>>();

    // Validate schedules - they need the validated tables to exist first
    let schedules = tables
        .as_ref()
        .ok()
        .map(|tables_map| {
            def.schedules()
                .cloned()
                .into_iter()
                .flatten()
                .map(|schedule| validator.validate_schedule_def(schedule, tables_map))
                .collect_all_errors::<Vec<_>>()
        })
        .unwrap_or_else(|| Ok(Vec::new()));

    let raw_outboxes = def.outboxes().cloned().unwrap_or_default();

    // Validate lifecycle reducers - they reference reducers by name
    let lifecycle_validations = reducers
        .as_ref()
        .ok()
        .map(|reducers_vec| {
            def.lifecycle_reducers()
                .cloned()
                .into_iter()
                .flatten()
                .map(|lifecycle_def| {
                    let function_name = ReducerName::new(
                        validator
                            .core
                            .resolve_function_ident(lifecycle_def.function_name.clone())?,
                    );

                    let (pos, _) = reducers_vec
                        .iter()
                        .enumerate()
                        .find(|(_, (_, r))| r.name == function_name)
                        .ok_or_else(|| ValidationError::LifecycleWithoutReducer {
                            lifecycle: lifecycle_def.lifecycle_spec,
                        })?;

                    let reducer_id = ReducerId(pos as u32);

                    validator.validate_lifecycle_reducer(lifecycle_def.clone(), reducer_id)?;

                    Ok((reducer_id, lifecycle_def.lifecycle_spec))
                })
                .collect_all_errors::<Vec<_>>()
        })
        .unwrap_or_else(|| Ok(Vec::new()));

    let http_handlers_and_routes = http_handlers.and_then(|handlers| {
        let handlers = check_http_handler_names_are_unique(handlers)?;
        let routes = def
            .http_routes()
            .cloned()
            .into_iter()
            .flatten()
            .map(|route| validator.validate_http_route_def(route, &handlers))
            .collect_all_errors::<Vec<_>>()?;
        validate_http_routes_are_unique(&routes)?;
        Ok((handlers, routes))
    });
    // Combine all validation results
    let tables_types_reducers_procedures_views = (
        tables,
        types,
        reducers,
        procedures,
        views,
        schedules,
        lifecycle_validations,
        http_handlers_and_routes,
        Ok(raw_outboxes),
    )
        .combine_errors()
        .and_then(
            |(
                mut tables,
                types,
                reducers,
                procedures,
                views,
                schedules,
                lifecycles,
                http_handlers_and_routes,
                raw_outboxes,
            )| {
                let (mut reducers, mut procedures, mut views) =
                    check_function_names_are_unique(reducers, procedures, views)?;
                // Attach lifecycles to their respective reducers
                attach_lifecycles_to_reducers(&mut reducers, lifecycles)?;
                check_file_lifecycle_signatures(&reducers, &typespace)?;

                // Attach schedules to their respective tables
                attach_schedules_to_tables(&mut tables, schedules)?;

                attach_outboxes_to_tables(&mut tables, &mut reducers, raw_outboxes, &mut validator.core)?;
                attach_cache_policies_to_tables(&mut tables, def.table_cache_policies())?;

                check_scheduled_functions_exist(&mut tables, &reducers, &procedures)?;
                change_scheduled_functions_and_lifetimes_visibility(&tables, &mut reducers, &mut procedures)?;
                attach_view_primary_keys(&mut views, view_primary_keys)?;
                assign_query_view_primary_keys(&tables, &mut views);
                infer_event_views(&tables, &mut views);

                Ok((tables, types, reducers, procedures, views, http_handlers_and_routes))
            },
        );
    let CoreValidator {
        stored_in_table_def,
        typespace_for_generate,
        lifecycle_reducers,
        ..
    } = validator.core;

    let row_level_security_raw = def
        .row_level_security()
        .into_iter()
        .flatten()
        .map(|rls| (rls.sql.clone(), rls.to_owned()))
        .collect();

    let ((tables, types, reducers, procedures, views, (http_handlers, http_routes)), submodules, environment) =
        (tables_types_reducers_procedures_views, submodules, environment)
            .combine_errors()
            .and_then(|(defs, submodules, environment)| {
                let (tables, _, reducers, procedures, views, _) = &defs;
                check_names_do_not_conflict_with_namespaces(tables, reducers, procedures, views, &submodules)?;
                Ok((defs, submodules, environment))
            })
            .map_err(|errors: ValidationErrors| errors.sort_deduplicate())?;

    let typespace_for_generate = typespace_for_generate.finish();

    let migrations = def
        .migrations()
        .into_iter()
        .flatten()
        .cloned()
        .map(|migration| {
            let RawMigrationDefV10 {
                schema_hash,
                name,
                dropped,
            } = migration;
            let submodule_validation = dropped
                .sections
                .iter()
                .all(|section| {
                    matches!(
                        section,
                        RawModuleDefV10Section::Tables(_)
                            | RawModuleDefV10Section::Types(_)
                            | RawModuleDefV10Section::Typespace(_)
                            | RawModuleDefV10Section::ExplicitNames(_)
                            | RawModuleDefV10Section::CaseConversionPolicy(_)
                            | RawModuleDefV10Section::TableCachePolicies(_)
                    )
                })
                .then_some(())
                .ok_or_else(|| ValidationError::InvalidMigrationSubmodule { schema_hash }.into());
            let name = identifier(name);
            let (name, (), dropped) = (name, submodule_validation, validate(dropped)).combine_errors()?;
            let migration_def = MigrationDef {
                name,
                namespace: NamespacePath::root(),
                dropped,
            };
            Ok((schema_hash, migration_def))
        })
        .collect_all_errors()?;

    let mut module_def = ModuleDef {
        // Set by `apply_namespace` below.
        path: NamespacePath::root(),
        accessor_path: NamespacePath::root(),
        tables,
        reducers,
        views,
        types,
        typespace,
        typespace_for_generate,
        stored_in_table_def,
        refmap,
        row_level_security_raw,
        lifecycle_reducers,
        procedures,
        http_handlers,
        http_routes,
        raw_module_def_version: RawModuleDefVersion::V10,
        submodules,
        environment,
        migrations,
    };

    // Submodules were validated in isolation, so their defs carry root-relative names.
    // Now that the tree is assembled, qualify every name by the namespace it is mounted
    // under. This recurses, so nesting resolves at whichever level ends up outermost.
    module_def.apply_namespace(&NamespacePath::root(), &NamespacePath::root());
    #[cfg(debug_assertions)]
    module_def.assert_namespaces_applied(&NamespacePath::root());

    Ok(module_def)
}

fn validate_environment(def: &RawModuleDefV10) -> Result<Option<spacetimedb_lib::environment::EnvironmentSchema>> {
    let Some(declarations) = def.sections.iter().find_map(|section| match section {
        RawModuleDefV10Section::Environment(declarations) => Some(declarations),
        _ => None,
    }) else {
        return Ok(None);
    };
    let declarations = declarations.iter().map(|x| x.clone().into()).collect();
    let schema = spacetimedb_lib::environment::EnvironmentSchema::from_declarations(declarations)
        .map_err(ValidationError::from)?;
    Ok(Some(schema))
}

/// The canonical form of a submodule namespace: the explicit name if one was given,
/// otherwise the source name with the parent's case conversion policy applied.
/// This mirrors how table and function names are resolved.
fn resolve_namespace_ident(
    source: &RawIdentifier,
    case_policy: ValidationCase,
    explicit_names: &ExplicitNamesLookup,
) -> Result<Identifier> {
    let canonical = match explicit_names.namespaces.get(source) {
        Some(canonical) => canonical.clone(),
        None => convert(source.clone(), case_policy).into(),
    };
    Identifier::new(canonical).map_err(|error| ValidationError::IdentifierError { error }.into())
}

/// Validate that each submodule's namespace is a valid identifier of at most 63 characters
/// in both its accessor and canonical forms, that no two submodules share the same canonical
/// namespace, and that no submodule declares lifecycle reducers (lifecycle reducers are only
/// permitted in the root module).
/// This function will inspect each sub-submodule and recursively collect errors.
///
/// The returned map is keyed by canonical namespace; each def's `accessor_path` is seeded
/// with the accessor namespace it was mounted under, to be completed by `apply_namespace`.
fn validate_submodules(
    submodules: Vec<RawSubmoduleV10>,
    case_policy: ValidationCase,
    explicit_names: &ExplicitNamesLookup,
) -> Result<IndexMap<Identifier, ModuleDef>> {
    let mut errors = vec![];
    let mut map = IndexMap::with_capacity(submodules.len());
    let mut accessors = std::collections::HashSet::with_capacity(submodules.len());

    for submodule in submodules {
        let source = RawIdentifier::new(&submodule.namespace);
        let accessor = match Identifier::new(source.clone()) {
            Ok(accessor) => accessor,
            Err(error) => {
                errors.push(ValidationError::IdentifierError { error });
                continue;
            }
        };
        let namespace = match resolve_namespace_ident(&source, case_policy, explicit_names) {
            Ok(namespace) => namespace,
            Err(e) => {
                errors.extend(e);
                continue;
            }
        };

        let mut too_long = false;
        let mut checked: Vec<&Identifier> = vec![&accessor];
        if namespace != accessor {
            checked.push(&namespace);
        }
        for name in checked {
            if name.len() > 63 {
                errors.push(ValidationError::NamespaceTooLong {
                    namespace: name.as_raw().clone(),
                    len: name.len(),
                });
                too_long = true;
            }
        }
        if too_long {
            continue;
        }

        if !accessors.insert(accessor.clone()) {
            errors.push(ValidationError::DuplicateName {
                name: accessor.as_raw().clone(),
            });
        } else if map.contains_key(&namespace) {
            errors.push(ValidationError::DuplicateName {
                name: namespace.as_raw().clone(),
            });
        } else {
            match validate(submodule.module) {
                Ok(mut def) => {
                    if !def.environment().is_empty() {
                        errors.push(ValidationError::EnvironmentInSubmodule {
                            namespace: namespace.to_string(),
                        });
                    }
                    for (lifecycle, opt_id) in def.lifecycle_reducers_map() {
                        if opt_id.is_some() {
                            errors.push(ValidationError::LifecycleInSubmodule {
                                lifecycle,
                                namespace: namespace.to_string(),
                            });
                        }
                    }
                    def.accessor_path = NamespacePath::root().child(accessor);
                    map.insert(namespace, def);
                }
                Err(e) => errors.extend(e),
            }
        }
    }

    ValidationErrors::add_extra_errors(Ok(map), errors)
}

/// Reject any table, view, reducer or procedure whose accessor name is also the accessor
/// name of a submodule mounted in this module.
///
/// Generated client bindings expose both under the same key (`conn.reducers.auth` for the
/// reducer, `conn.reducers.auth.login` for the namespace), so one would shadow the other.
/// Only accessor names can collide this way. Canonical names can't. On the wire a function
/// `auth` and a namespace's functions `auth.*` are distinct, and `validate_submodules` already
/// rejects two namespaces with the same canonical name.
///
/// `validate` runs this at every level of the module tree, so a submodule's own functions
/// are checked against the namespaces it mounts in turn.
fn check_names_do_not_conflict_with_namespaces(
    tables: &IdentifierMap<TableDef>,
    reducers: &IndexMap<Identifier, ReducerDef>,
    procedures: &IndexMap<Identifier, ProcedureDef>,
    views: &IndexMap<Identifier, ViewDef>,
    submodules: &IndexMap<Identifier, ModuleDef>,
) -> Result<()> {
    let namespaces: HashMap<&str, &Identifier> = submodules
        .values()
        .filter_map(|submodule| submodule.mount_accessor_name())
        .map(|accessor| (&**accessor, accessor))
        .collect();
    if namespaces.is_empty() {
        return Ok(());
    }

    let mut errors = vec![];
    let mut check = |kind: &'static str, accessor_name: &Identifier| {
        if let Some(namespace) = namespaces.get(&**accessor_name) {
            errors.push(ValidationError::NamespaceNameConflict {
                kind,
                name: accessor_name.as_raw().clone(),
                namespace: namespace.as_raw().clone(),
            });
        }
    };
    for table in tables.values() {
        check("table", &table.accessor_name);
    }
    for view in views.values() {
        check("view", &view.accessor_name);
    }
    for reducer in reducers.values() {
        check("reducer", reducer.accessor_name.local());
    }
    for procedure in procedures.values() {
        check("procedure", &procedure.accessor_name);
    }

    ValidationErrors::add_extra_errors(Ok(()), errors)
}

/// Change the visibility of scheduled functions and lifecycle reducers to Internal.
///
fn change_scheduled_functions_and_lifetimes_visibility(
    tables: &HashMap<Identifier, TableDef>,
    reducers: &mut IndexMap<Identifier, ReducerDef>,
    procedures: &mut IndexMap<Identifier, ProcedureDef>,
) -> Result<()> {
    for sched_def in tables.iter().filter_map(|(_, t)| t.schedule.as_ref()) {
        match sched_def.function_kind {
            FunctionKind::Reducer => {
                let def = reducers.get_mut(&sched_def.function_name).ok_or_else(|| {
                    ValidationError::MissingScheduledFunction {
                        schedule: sched_def.name.clone(),
                        function: sched_def.function_name.clone(),
                    }
                })?;

                def.visibility = crate::def::FunctionVisibility::Private;
            }

            FunctionKind::Procedure => {
                let def = procedures.get_mut(&sched_def.function_name).ok_or_else(|| {
                    ValidationError::MissingScheduledFunction {
                        schedule: sched_def.name.clone(),
                        function: sched_def.function_name.clone(),
                    }
                })?;

                def.visibility = crate::def::FunctionVisibility::Private;
            }

            FunctionKind::Unknown => {}
        }
    }

    for red_def in reducers.iter_mut().map(|(_, r)| r) {
        if red_def.lifecycle.is_some() {
            red_def.visibility = crate::def::FunctionVisibility::Private;
        }
    }

    Ok(())
}

fn validate_http_route_path(path: &RawIdentifier) -> Result<()> {
    let path_str = path.as_ref();
    if (!path_str.is_empty() && !path_str.starts_with('/'))
        || !path_str.chars().all(character_is_acceptable_for_route_path)
    {
        return Err(ValidationError::InvalidHttpRoutePath { path: path.clone() }.into());
    }
    Ok(())
}

fn routes_overlap(a: &HttpRouteDef, b: &HttpRouteDef) -> bool {
    if a.path != b.path {
        return false;
    }
    matches!(a.method, MethodOrAny::Any) || matches!(b.method, MethodOrAny::Any) || a.method == b.method
}

fn validate_http_routes_are_unique(routes: &[HttpRouteDef]) -> Result<()> {
    let mut errors = Vec::new();
    for (idx, route) in routes.iter().enumerate() {
        if routes.iter().take(idx).any(|existing| routes_overlap(existing, route)) {
            errors.push(ValidationError::DuplicateHttpRoute {
                path: RawIdentifier::new(route.path.as_ref()),
                method: route.method.clone(),
            });
        }
    }
    ErrorStream::add_extra_errors(Ok(()), errors)
}

fn check_http_handler_names_are_unique(
    handlers: Vec<(Identifier, HttpHandlerDef)>,
) -> Result<IndexMap<Identifier, HttpHandlerDef>> {
    let mut errors = vec![];
    let mut handlers_map = IndexMap::with_capacity(handlers.len());

    for (name, def) in handlers {
        if handlers_map.contains_key(&name) {
            errors.push(ValidationError::DuplicateHttpHandlerName { name });
        } else {
            handlers_map.insert(name, def);
        }
    }

    ErrorStream::add_extra_errors(Ok(handlers_map), errors)
}

struct ModuleValidatorV10<'a> {
    core: CoreValidator<'a>,
}

impl<'a> ModuleValidatorV10<'a> {
    fn validate_table_def(&mut self, table: RawTableDefV10, typespace_with_accessor: &Typespace) -> Result<TableDef> {
        let RawTableDefV10 {
            source_name: raw_table_name,
            product_type_ref,
            primary_key,
            indexes,
            constraints,
            sequences,
            table_type,
            table_access,
            default_values,
            is_event,
        } = table;

        let product_type: &ProductType = self
            .core
            .typespace
            .get(product_type_ref)
            .and_then(AlgebraicType::as_product)
            .ok_or_else(|| {
                ValidationErrors::from(ValidationError::InvalidProductTypeRef {
                    table: raw_table_name.clone(),
                    ref_: product_type_ref,
                })
            })?;

        let mut table_validator = TableValidator::new(
            raw_table_name.clone(),
            product_type_ref,
            product_type,
            &mut self.core,
            CoreValidator::resolve_table_ident,
        )?;

        let table_ident = table_validator.table_ident.clone();

        // Validate columns first
        let mut columns: Vec<ColumnDef> = (0..product_type.elements.len())
            .map(|id| {
                let product_type_for_column: &ProductType = typespace_with_accessor
                    .get(product_type_ref)
                    .and_then(AlgebraicType::as_product)
                    .ok_or_else(|| {
                        ValidationErrors::from(ValidationError::InvalidProductTypeRef {
                            table: raw_table_name.clone(),
                            ref_: product_type_ref,
                        })
                    })?;

                table_validator.validate_column_def(id.into(), product_type_for_column)
            })
            .collect_all_errors()?;

        let indexes = indexes
            .into_iter()
            .map(|index| {
                table_validator
                    .validate_index_def_v10(index)
                    .map(|index| (index.name.clone(), index))
            })
            .collect_all_errors::<StrMap<_>>();

        let constraints_primary_key = constraints
            .into_iter()
            .map(|constraint| {
                table_validator
                    .validate_constraint_def(constraint.into(), |_source_name, cols| {
                        generate_unique_constraint_name(&table_ident, product_type, cols)
                    })
                    .map(|constraint| (constraint.name.clone(), constraint))
            })
            .collect_all_errors()
            .and_then(|constraints: StrMap<ConstraintDef>| {
                table_validator.validate_primary_key(constraints, primary_key)
            });

        let constraints_backed_by_indices =
            if let (Ok((constraints, _)), Ok(indexes)) = (&constraints_primary_key, &indexes) {
                constraints
                    .values()
                    .filter_map(|c| c.data.unique_columns().map(|cols| (c, cols)))
                    .filter(|(_, unique_cols)| {
                        !indexes
                            .values()
                            .any(|i| ColSet::from(i.algorithm.columns()) == **unique_cols)
                    })
                    .map(|(c, cols)| {
                        let constraint = c.name.clone();
                        let columns = cols.clone();
                        Err(ValidationError::UniqueConstraintWithoutIndex { constraint, columns }.into())
                    })
                    .collect_all_errors()
            } else {
                Ok(())
            };

        let sequences = sequences
            .into_iter()
            .map(|sequence| {
                table_validator
                    .validate_sequence_def(sequence.into())
                    .map(|sequence| (sequence.name.clone(), sequence))
            })
            .collect_all_errors();

        // `raw_table_name` should also go in global namespace as it will be used as alias
        let raw_table_name = table_validator.add_to_global_namespace(raw_table_name.clone())?;

        let name = {
            let name = table_validator
                .module_validator
                .resolve_table_ident(raw_table_name.clone())?;
            if table_type != TableType::System && name.starts_with("st_") {
                Err(ValidationError::TableNameReserved { table: name }.into())
            } else {
                let mut name = name.as_raw().clone();
                if name != raw_table_name {
                    name = table_validator.add_to_global_namespace(name)?;
                }

                Ok(name)
            }
        };

        // Validate default values inline and attach them to columns
        let validated_defaults: Result<HashMap<ColId, AlgebraicValue>> = default_values
            .iter()
            .map(|cdv| {
                let col_id = cdv.col_id;
                let Some(col_elem) = product_type.elements.get(col_id.idx()) else {
                    return Err(ValidationError::ColumnNotFound {
                        table: raw_table_name.clone(),
                        def: raw_table_name.clone(),
                        column: col_id,
                    }
                    .into());
                };

                let mut reader = &cdv.value[..];
                let ty = WithTypespace::new(self.core.typespace, &col_elem.algebraic_type);
                let field_value = ty.deserialize(Deserializer::new(&mut reader)).map_err(|decode_error| {
                    ValidationError::ColumnDefaultValueMalformed {
                        table: raw_table_name.clone(),
                        col_id,
                        err: decode_error,
                    }
                })?;

                Ok((col_id, field_value))
            })
            .collect_all_errors();

        let validated_defaults = validated_defaults?;
        // Attach default values to columns
        for column in &mut columns {
            if let Some(default_value) = validated_defaults.get(&column.col_id) {
                column.default_value = Some(default_value.clone());
            }
        }

        let (name, indexes, (constraints, primary_key), (), sequences) = (
            name,
            indexes,
            constraints_primary_key,
            constraints_backed_by_indices,
            sequences,
        )
            .combine_errors()?;

        let name = identifier(name)?;
        Ok(TableDef {
            // Set by `ModuleDef::apply_namespace` once the module tree is assembled.
            namespace: NamespacePath::root(),
            name,
            product_type_ref,
            primary_key,
            columns,
            indexes,
            constraints,
            sequences,
            schedule: None, // V10 handles schedules separately
            table_type,
            table_access,
            is_event,
            accessor_name: identifier(raw_table_name)?,
            outbox: None,
            cache_policy: Default::default(),
        })
    }

    fn validate_reducer_def(&mut self, reducer_def: RawReducerDefV10) -> Result<(Identifier, ReducerDef)> {
        let RawReducerDefV10 {
            source_name,
            params,
            visibility,
            ok_return_type,
            err_return_type,
        } = reducer_def;
        let accessor_name = identifier(source_name.clone()).map(ReducerName::new);

        let params_for_generate =
            self.core
                .params_for_generate(&params, |position, arg_name| TypeLocation::ReducerArg {
                    reducer_name: source_name.clone(),
                    position,
                    arg_name,
                });

        let name_result = self.core.resolve_function_ident(source_name.clone());

        let return_res: Result<_> = (ok_return_type.is_unit() && err_return_type.is_string())
            .then_some((ok_return_type.clone(), err_return_type.clone()))
            .ok_or_else(move || {
                ValidationError::InvalidReducerReturnType {
                    reducer_name: source_name.clone(),
                    ok_type: ok_return_type.into(),
                    err_type: err_return_type.into(),
                }
                .into()
            });

        let (name_result, accessor_name, params_for_generate, return_res) =
            (name_result, accessor_name, params_for_generate, return_res).combine_errors()?;
        let (ok_return_type, err_return_type) = return_res;
        let reducer_name = ReducerName::new(name_result.clone());

        Ok(ReducerDef {
            name: reducer_name.clone(),
            accessor_name,
            params: params.clone(),
            params_for_generate: ProductTypeDef {
                elements: params_for_generate,
                recursive: false, // A ProductTypeDef not stored in a Typespace cannot be recursive.
            },
            lifecycle: None, // V10 handles lifecycle separately
            visibility: visibility.into(),
            ok_return_type,
            err_return_type,
        })
        .map(|reducer_def| (name_result, reducer_def))
    }

    fn validate_schedule_def(
        &mut self,
        schedule: RawScheduleDefV10,
        tables: &HashMap<Identifier, TableDef>,
    ) -> Result<(ScheduleDef, Identifier)> {
        let RawScheduleDefV10 {
            source_name: _,
            table_name,
            schedule_at_col,
            function_name,
        } = schedule;

        let table_ident = self.core.resolve_table_ident(table_name.clone())?;

        // Look up the table to validate the schedule
        let table = tables.get(&table_ident).ok_or_else(|| ValidationError::TableNotFound {
            table: table_name.clone(),
        })?;

        let product_type = self
            .core
            .typespace
            .get(table.product_type_ref)
            .and_then(AlgebraicType::as_product)
            .ok_or_else(|| ValidationError::InvalidProductTypeRef {
                table: table_name.clone(),
                ref_: table.product_type_ref,
            })?;

        let source_name = generate_schedule_name(&table_ident);
        self.core
            .validate_schedule_def(
                table_name.clone(),
                source_name,
                function_name,
                product_type,
                schedule_at_col,
                table.primary_key,
            )
            .map(|schedule_def| (schedule_def, table_ident))
    }

    fn validate_lifecycle_reducer(
        &mut self,
        lifecycle_def: RawLifeCycleReducerDefV10,
        reducer_id: ReducerId,
    ) -> Result<Lifecycle> {
        let RawLifeCycleReducerDefV10 {
            lifecycle_spec,
            function_name: _,
        } = lifecycle_def;

        self.core.register_lifecycle(lifecycle_spec, reducer_id)?;
        Ok(lifecycle_spec)
    }

    fn validate_procedure_def(&mut self, procedure_def: RawProcedureDefV10) -> Result<ProcedureDef> {
        let RawProcedureDefV10 {
            source_name,
            params,
            return_type,
            visibility,
        } = procedure_def;

        let params_for_generate =
            self.core
                .params_for_generate(&params, |position, arg_name| TypeLocation::ProcedureArg {
                    procedure_name: source_name.clone(),
                    position,
                    arg_name,
                });

        let return_type_for_generate = self.core.validate_for_type_use(
            || TypeLocation::ProcedureReturn {
                procedure_name: source_name.clone(),
            },
            &return_type,
        );

        let accessor_name = identifier(source_name.clone());
        let name_result = self.core.resolve_function_ident(source_name);

        let (name_result, accessor_name, params_for_generate, return_type_for_generate) = (
            name_result,
            accessor_name,
            params_for_generate,
            return_type_for_generate,
        )
            .combine_errors()?;

        Ok(ProcedureDef {
            name: name_result.clone(),
            accessor_name,
            params,
            params_for_generate: ProductTypeDef {
                elements: params_for_generate,
                recursive: false,
            },
            return_type,
            return_type_for_generate,
            visibility: visibility.into(),
        })
    }

    fn validate_http_handler_def(&mut self, handler_def: RawHttpHandlerDefV10) -> Result<HttpHandlerDef> {
        let RawHttpHandlerDefV10 { source_name, .. } = handler_def;
        let accessor_name = identifier(source_name.clone());
        let name_result = self.core.resolve_function_ident(source_name);
        let (name_result, accessor_name) = (name_result, accessor_name).combine_errors()?;
        Ok(HttpHandlerDef {
            name: name_result,
            accessor_name,
        })
    }

    fn validate_http_route_def(
        &mut self,
        route_def: RawHttpRouteDefV10,
        handlers: &IndexMap<Identifier, HttpHandlerDef>,
    ) -> Result<HttpRouteDef> {
        let RawHttpRouteDefV10 {
            handler_function,
            method,
            path,
            ..
        } = route_def;

        validate_http_route_path(&path)?;

        let handler_name = self.core.resolve_function_ident(handler_function.clone())?;
        if !handlers.contains_key(&handler_name) {
            return Err(ValidationError::MissingHttpHandler {
                handler: handler_function,
            }
            .into());
        }

        Ok(HttpRouteDef {
            handler_name,
            method,
            path: path.as_ref().into(),
        })
    }

    fn validate_view_def(&mut self, view_def: RawViewDefV10, typespace_with_accessor: &Typespace) -> Result<ViewDef> {
        let RawViewDefV10 {
            source_name: accessor_name,
            is_public,
            is_anonymous,
            params,
            return_type,
            index,
        } = view_def;

        let invalid_return_type = || {
            ValidationErrors::from(ValidationError::InvalidViewReturnType {
                view: accessor_name.clone(),
                ty: return_type.clone().into(),
            })
        };

        let (product_type_ref, return_kind) =
            extract_view_return_product_type_ref(&return_type).ok_or_else(invalid_return_type)?;

        let product_type = self
            .core
            .typespace
            .get(product_type_ref)
            .and_then(AlgebraicType::as_product)
            .ok_or_else(|| {
                ValidationErrors::from(ValidationError::InvalidProductTypeRef {
                    table: accessor_name.clone(),
                    ref_: product_type_ref,
                })
            })?;

        let name = self.core.resolve_function_ident(accessor_name.clone())?;

        let params_for_generate =
            self.core
                .params_for_generate(&params, |position, arg_name| TypeLocation::ViewArg {
                    view_name: name.as_raw().clone(),
                    position,
                    arg_name,
                })?;

        let return_type_for_generate_input = match return_kind {
            ViewKind::Procedural => return_type.clone(),
            // Query-builder views still return rows from the client's perspective.
            // For codegen purposes we model this as `Vec<T>`.
            ViewKind::Query => AlgebraicType::array(product_type_ref.into()),
        };

        let return_type_for_generate = self.core.validate_for_type_use(
            || TypeLocation::ViewReturn {
                view_name: name.as_raw().clone(),
            },
            &return_type_for_generate_input,
        );

        let mut view_validator = ViewValidator::new(
            accessor_name.clone(),
            product_type_ref,
            product_type,
            &params,
            &params_for_generate,
            &mut self.core,
        )?;

        let _ = view_validator.add_to_global_namespace(name.as_raw().clone())?;

        let n = product_type.elements.len();
        let return_columns = (0..n)
            .map(|id| {
                let product_type = typespace_with_accessor
                    .get(product_type_ref)
                    .and_then(AlgebraicType::as_product)
                    .ok_or_else(|| {
                        ValidationErrors::from(ValidationError::InvalidProductTypeRef {
                            table: accessor_name.clone(),
                            ref_: product_type_ref,
                        })
                    })?;
                view_validator.validate_view_column_def(id.into(), product_type)
            })
            .collect_all_errors();

        let n = params.elements.len();
        let param_columns = (0..n)
            .map(|id| view_validator.validate_param_column_def(id.into()))
            .collect_all_errors();

        // Float params are disallowed for now, see `ValidationError::ViewFloatParam`.
        let float_params = params
            .elements
            .iter()
            .enumerate()
            .filter(|(_, param)| param.algebraic_type.is_float())
            .map(|(pos, param)| {
                Err(ValidationError::ViewFloatParam {
                    view: accessor_name.clone(),
                    param: param.name.clone().unwrap_or_else(|| pos.to_string().into()),
                }
                .into())
            })
            .collect_all_errors::<()>();

        let (return_type_for_generate, return_columns, param_columns, ()) =
            (return_type_for_generate, return_columns, param_columns, float_params).combine_errors()?;

        Ok(ViewDef {
            namespace: NamespacePath::root(),
            name,
            accessor_name: identifier(accessor_name)?,
            is_anonymous,
            is_public,
            params,
            fn_ptr: index.into(),
            params_for_generate: ProductTypeDef {
                elements: params_for_generate,
                recursive: false, // A `ProductTypeDef` not stored in a `Typespace` cannot be recursive.
            },
            return_type,
            return_type_for_generate,
            product_type_ref,
            primary_key: None,
            // Set by `infer_event_views`.
            is_event: false,
            return_columns,
            param_columns,
        })
    }
}

fn attach_lifecycles_to_reducers(
    reducers: &mut IndexMap<Identifier, ReducerDef>,
    lifecycles: Vec<(ReducerId, Lifecycle)>,
) -> Result<()> {
    for lifecycle in lifecycles {
        let (reducer_id, lifecycle) = lifecycle;
        let reducer = reducers
            .values_mut()
            .nth(reducer_id.idx())
            .ok_or_else(|| ValidationError::LifecycleWithoutReducer { lifecycle })?;

        // Enforce invariant: only one lifecycle per reducer
        if reducer.lifecycle.is_some() {
            return Err(ValidationError::DuplicateLifecycle { lifecycle }.into());
        }

        reducer.lifecycle = Some(lifecycle);
    }

    Ok(())
}

/// The host calls the `allow_file_upload` reducer with one `UploadRequest`, and the `allow_file_delete`
/// reducer with one `FileId`, so each must take exactly that.
///
/// Compares the shapes of the types, ignoring names, which case conversion may have changed.
pub(crate) fn check_file_lifecycle_signatures(
    reducers: &IndexMap<Identifier, ReducerDef>,
    typespace: &Typespace,
) -> Result<()> {
    use spacetimedb_lib::{FileId, SpacetimeType, UploadRequest};
    let check = |lifecycle: Lifecycle,
                 expected_name: &'static str,
                 make_type: fn(&mut spacetimedb_lib::ModuleDefBuilder) -> AlgebraicType| {
        let Some(reducer) = reducers.values().find(|reducer| reducer.lifecycle == Some(lifecycle)) else {
            return Ok(());
        };
        let mut builder = spacetimedb_lib::ModuleDefBuilder::default();
        let expected = make_type(&mut builder);
        let expected = builder.typespace().with_type(&expected).resolve_refs();
        let actual = match &reducer.params.elements[..] {
            [param] => Some(typespace.with_type(&param.algebraic_type).resolve_refs()),
            _ => None,
        };
        match (expected, actual) {
            (Ok(expected), Some(Ok(actual))) if same_shape(&expected, &actual) => Ok(()),
            _ => Err(ValidationError::FileLifecycleSignature {
                lifecycle,
                reducer: reducer.name.clone().into(),
                expected: expected_name,
            }
            .into()),
        }
    };
    (
        check(Lifecycle::AllowFileUpload, "UploadRequest", |b| {
            UploadRequest::make_type(b)
        }),
        check(Lifecycle::AllowFileDelete, "FileId", FileId::make_type),
    )
        .combine_errors()?;
    Ok(())
}

/// Whether two resolved types have the same structure, ignoring field and variant names.
fn same_shape(a: &AlgebraicType, b: &AlgebraicType) -> bool {
    match (a, b) {
        (AlgebraicType::Product(a), AlgebraicType::Product(b)) => {
            a.elements.len() == b.elements.len()
                && a.elements
                    .iter()
                    .zip(b.elements.iter())
                    .all(|(a, b)| same_shape(&a.algebraic_type, &b.algebraic_type))
        }
        (AlgebraicType::Sum(a), AlgebraicType::Sum(b)) => {
            a.variants.len() == b.variants.len()
                && a.variants
                    .iter()
                    .zip(b.variants.iter())
                    .all(|(a, b)| same_shape(&a.algebraic_type, &b.algebraic_type))
        }
        (AlgebraicType::Array(a), AlgebraicType::Array(b)) => same_shape(&a.elem_ty, &b.elem_ty),
        (a, b) => a == b,
    }
}

fn attach_schedules_to_tables(
    tables: &mut HashMap<Identifier, TableDef>,
    schedules: Vec<(ScheduleDef, Identifier)>,
) -> Result<()> {
    for schedule in schedules {
        let (schedule, table_name) = schedule;
        let table = tables.values_mut().find(|t| *t.name == *table_name).ok_or_else(|| {
            ValidationError::MissingScheduleTable {
                table_name: table_name.as_raw().clone(),
                schedule_name: schedule.name.clone(),
            }
        })?;

        // Enforce invariant: only one schedule per table
        if table.schedule.is_some() {
            return Err(ValidationError::DuplicateSchedule {
                table: table.name.clone(),
            }
            .into());
        }

        if table.is_event {
            return Err(ValidationError::ScheduledEventTable {
                table: table.name.clone(),
            }
            .into());
        }

        table.schedule = Some(schedule);
    }

    Ok(())
}

fn attach_cache_policies_to_tables<'a>(
    tables: &mut HashMap<Identifier, TableDef>,
    policies: impl Iterator<Item = &'a RawTableCachePolicyV10>,
) -> Result<()> {
    let mut seen = spacetimedb_data_structures::map::HashSet::default();
    for entry in policies {
        let table = tables
            .values_mut()
            .find(|table| table.accessor_name.as_raw() == &entry.table_name)
            .ok_or_else(|| ValidationError::TableNotFound {
                table: entry.table_name.clone(),
            })?;
        if !seen.insert(table.name.clone()) {
            return Err(ValidationError::DuplicateTableCachePolicy {
                table: table.name.clone(),
            }
            .into());
        }
        if entry.policy != TableCachePolicy::RequiredInMemory
            && let Some(index) = table
                .indexes
                .values()
                .find(|index| !matches!(index.algorithm, IndexAlgorithm::BTree(_)))
        {
            return Err(ValidationError::CachePolicyRequiresBTree {
                table: table.name.clone(),
                index: index.name.clone(),
            }
            .into());
        }
        table.cache_policy = entry.policy;
    }
    Ok(())
}

fn attach_outboxes_to_tables(
    tables: &mut HashMap<Identifier, TableDef>,
    reducers: &mut IndexMap<Identifier, ReducerDef>,
    outboxes: Vec<RawOutboxDefV10>,
    core: &mut CoreValidator<'_>,
) -> Result<()> {
    for outbox in outboxes {
        let RawOutboxDefV10 {
            table_name: table_source_name,
            remote_reducer,
            target_column,
            arg_columns,
            on_result_reducer,
            signature_hash,
        } = outbox;

        let table = tables
            .values_mut()
            .find(|table| table.accessor_name.as_raw() == &table_source_name)
            .ok_or_else(|| ValidationError::MissingOutboxTable {
                table_name: table_source_name.clone(),
            })?;

        if table.outbox.is_some() {
            return Err(ValidationError::DuplicateOutbox {
                table: table.name.clone(),
            }
            .into());
        }
        if table.is_event {
            return Err(ValidationError::OutboxEventTable {
                table: table.name.clone(),
            }
            .into());
        }
        if table.schedule.is_some() {
            return Err(ValidationError::OutboxScheduledTable {
                table: table.name.clone(),
            }
            .into());
        }

        let primary_key = table
            .primary_key
            .ok_or_else(|| ValidationError::OutboxMissingPrimaryKey {
                table: table.name.clone(),
            })?;
        let primary_key_ty = &table.columns[primary_key.idx()].ty;
        if *primary_key_ty != AlgebraicType::U64 {
            return Err(ValidationError::OutboxInvalidPrimaryKey {
                table: table.name.clone(),
                found: primary_key_ty.clone().into(),
            }
            .into());
        }

        let Some(target_col) = table.columns.get(target_column.idx()) else {
            return Err(ValidationError::OutboxTargetColumnMissing {
                table: table.name.clone(),
            }
            .into());
        };
        if target_col.col_id == primary_key || !(target_col.ty == AlgebraicType::U256 || target_col.ty.is_identity()) {
            return Err(ValidationError::OutboxTargetColumnMissing {
                table: table.name.clone(),
            }
            .into());
        }

        for arg_column in &arg_columns {
            if table.columns.get(arg_column.idx()).is_none() {
                return Err(ValidationError::OutboxArgumentColumnNotFound {
                    table: table.name.clone(),
                    column: *arg_column,
                }
                .into());
            }
        }

        let on_result_reducer = on_result_reducer
            .map(|name| {
                if name.contains('.') || name.contains("::") {
                    return Err(ValidationError::OutboxOnResultMustBeLocal {
                        table: table.name.clone(),
                        reducer_name: name,
                    }
                    .into());
                }
                let raw_name = name.clone();
                let name = core.resolve_function_ident(name)?;
                if let Some(reducer) = reducers.get_mut(&name) {
                    let result_type = AlgebraicType::result(AlgebraicType::unit(), AlgebraicType::String);
                    let valid_params = match &*reducer.params.elements {
                        [row, result] => {
                            row.algebraic_type == AlgebraicType::Ref(table.product_type_ref)
                                && core
                                    .typespace
                                    .with_type(&result.algebraic_type)
                                    .resolve_refs()
                                    .is_ok_and(|ty| ty == result_type)
                        }
                        _ => false,
                    };
                    if !valid_params {
                        return Err(ValidationError::IncorrectOutboxOnResultParams {
                            table: table.name.clone(),
                            reducer_name: raw_name,
                            expected: AlgebraicType::product([AlgebraicType::Ref(table.product_type_ref), result_type])
                                .into(),
                            actual: reducer.params.clone().into(),
                        }
                        .into());
                    }
                    reducer.visibility = crate::def::FunctionVisibility::Private;
                    Ok::<_, ValidationErrors>(name)
                } else {
                    Err(ValidationError::MissingOutboxOnResult {
                        table: table.name.clone(),
                        reducer_name: raw_name,
                    }
                    .into())
                }
            })
            .transpose()?;

        table.outbox = Some(OutboxDef {
            remote_reducer: ReducerName::new(
                NamespacedIdentifier::new(&RawNamespacedIdentifier::new(remote_reducer.into_inner()))
                    .map_err(|error| ValidationError::IdentifierError { error })?,
            ),
            target_column,
            arg_columns,
            on_result_reducer: on_result_reducer.map(ReducerName::new),
            signature_hash,
        });
    }

    Ok(())
}

/// Attach explicit view primary-key metadata from the raw V10 `ViewPrimaryKeys`
/// section to validated [`ViewDef`]s.
///
/// Entries in the raw section refer to view and column source/accessor names,
/// not canonical names. This resolves those names against the already validated
/// views, checks the current single-column restriction, and stores the resolved
/// [`ColId`] on `ViewDef::primary_key`.
fn attach_view_primary_keys(
    views: &mut IndexMap<Identifier, ViewDef>,
    primary_keys: Vec<RawViewPrimaryKeyDefV10>,
) -> Result<()> {
    let mut errors = Vec::new();
    let mut seen = Vec::new();

    // `ViewPrimaryKeys` is a separate V10 section keyed by view source/accessor
    // name. Validation happens after all views have been built so that we can
    // resolve each entry against the validated `ViewDef` and its validated return
    // columns.
    for primary_key in primary_keys {
        let RawViewPrimaryKeyDefV10 {
            view_source_name,
            columns,
        } = primary_key;

        // Keep one primary-key declaration per view. Multiple section entries
        // for the same view are treated as a schema error rather than merged so
        // typos or duplicate module def output do not silently change behavior.
        if seen.contains(&view_source_name) {
            errors.push(ValidationError::RepeatedViewPrimaryKey {
                view: view_source_name.clone(),
            });
            continue;
        }
        seen.push(view_source_name.clone());

        // The raw ABI stores a vector so multi-column keys can be added later
        // without changing the section shape. The current schema model and
        // client caches only support a single view primary-key column.
        if columns.len() > 1 {
            errors.push(ValidationError::MultipleViewPrimaryKeyColumns {
                view: view_source_name.clone(),
                columns,
            });
            continue;
        }

        let Some(column_name) = columns.into_iter().next() else {
            continue;
        };

        // Match the view by accessor/source name because this is raw
        // module-definition metadata produced before validation applies case
        // conversion and explicit-name resolution. The canonical view name may
        // differ from the source name.
        let Some(view) = views
            .values_mut()
            .find(|view| view.accessor_name.as_raw() == &view_source_name)
        else {
            errors.push(ValidationError::ViewPrimaryKeyViewNotFound { view: view_source_name });
            continue;
        };

        // Rows from every instance of a parameterized view share one client
        // cache, so the same key can arrive from more than one instance.
        if !view.params.elements.is_empty() {
            errors.push(ValidationError::ViewPrimaryKeyWithParams { view: view_source_name });
            continue;
        }

        // Match return columns by accessor/source name for the same reason. For
        // raw schemas produced from a validated `ModuleDef`, the accessor name
        // may already be canonical; in both cases it must agree with the return
        // type names present in that raw schema.
        let Some(column) = view
            .return_columns
            .iter()
            .find(|column| column.accessor_name.as_raw() == &column_name)
        else {
            errors.push(ValidationError::ViewPrimaryKeyColumnNotFound {
                view: view_source_name,
                column: column_name,
            });
            continue;
        };

        // Store the resolved column id on the canonical view definition. Later
        // schema construction and codegen use this just like a table primary key.
        view.primary_key = Some(column.col_id);
    }

    ValidationErrors::add_extra_errors(Ok(()), errors)
}

fn assign_query_view_primary_keys(tables: &IdentifierMap<TableDef>, views: &mut IndexMap<Identifier, ViewDef>) {
    let primary_key_for_product_type_ref = |product_type_ref: AlgebraicTypeRef| {
        let mut primary_key = None;
        for table in tables
            .values()
            .filter(|table| table.product_type_ref == product_type_ref)
        {
            let Some(table_primary_key) = table.primary_key else {
                continue;
            };
            match primary_key {
                Some(existing) if existing != table_primary_key => {
                    // Ambiguous source table: keep the view without a primary key.
                    return None;
                }
                None => primary_key = Some(table_primary_key),
                Some(_) => {}
            }
        }
        primary_key
    };

    for view in views.values_mut() {
        view.primary_key = match extract_view_return_product_type_ref(&view.return_type) {
            Some((_, ViewKind::Procedural)) => view.primary_key,
            // Parameterized views don't inherit one, see `attach_view_primary_keys`.
            Some((_, ViewKind::Query)) if !view.params.elements.is_empty() => view.primary_key,
            Some((product_type_ref, ViewKind::Query)) => view
                .primary_key
                .or_else(|| primary_key_for_product_type_ref(product_type_ref)),
            None => view.primary_key,
        };
    }
}

/// Mark query views whose row type belongs only to event tables as event views.
///
/// Never rejects a module: the host revalidates deployed modules on every load.
/// Only this module's tables are considered, not its submodules'.
fn infer_event_views(tables: &IdentifierMap<TableDef>, views: &mut IndexMap<Identifier, ViewDef>) {
    for view in views.values_mut() {
        assert!(
            !view.is_event,
            "view `{}` was marked as an event view before inference",
            view.name
        );

        let Some((product_type_ref, kind)) = extract_view_return_product_type_ref(&view.return_type) else {
            continue;
        };
        assert_eq!(product_type_ref, view.product_type_ref);
        // Function views can read event tables by keys that go stale, so only query views qualify.
        if kind != ViewKind::Query {
            continue;
        }

        let mut has_event_table = false;
        let mut has_ordinary_table = false;
        for table in tables.values() {
            if table.product_type_ref != product_type_ref {
                continue;
            }
            if table.is_event {
                has_event_table = true;
            } else {
                has_ordinary_table = true;
            }
        }

        view.is_event = has_event_table && !has_ordinary_table;
    }
}

#[cfg(test)]
mod tests {
    use crate::def::validate::tests::{
        check_product_type, expect_identifier, expect_raw_type_name, expect_resolve, expect_type_name,
    };
    use crate::def::{validate::Result, ModuleDef};
    use crate::def::{
        BTreeAlgorithm, ConstraintData, DirectAlgorithm, FunctionKind, FunctionVisibility, IndexAlgorithm, IndexDef,
        UniqueConstraintData,
    };
    use crate::error::*;
    use crate::identifier::Identifier;
    use crate::identifier::NamespacePath;
    use crate::reducer_name::ReducerName;
    use crate::type_for_generate::ClientCodegenError;

    use itertools::Itertools;
    use spacetimedb_data_structures::expect_error_matching;
    use spacetimedb_lib::db::raw_def::v10::{
        CaseConversionPolicy, ExplicitNames, MethodOrAny, RawMigrationDefV10, RawModuleDefV10, RawModuleDefV10Builder,
        RawModuleDefV10Section, RawSubmoduleV10, TableCachePolicy,
    };
    use spacetimedb_lib::db::raw_def::v9::{btree, direct, hash};
    use spacetimedb_lib::db::raw_def::*;
    use spacetimedb_lib::db::view::QUERY_VIEW_RETURN_TAG;
    use spacetimedb_lib::hash_bytes;
    use spacetimedb_lib::http::Method as HttpMethod;
    use spacetimedb_lib::ScheduleAt;
    use spacetimedb_primitives::{ColId, ColList, ColSet};
    use spacetimedb_sats::raw_identifier::RawIdentifier;
    use spacetimedb_sats::{AlgebraicType, AlgebraicTypeRef, AlgebraicValue, ProductType, SumValue};
    use v9::{Lifecycle, TableAccess, TableType};

    /// This test attempts to exercise every successful path in the validation code.
    #[test]
    fn test_valid_definition_with_default_policy() {
        let mut builder = RawModuleDefV10Builder::new();

        let product_type = AlgebraicType::product([("a", AlgebraicType::U64), ("b", AlgebraicType::String)]);
        let product_type_ref = builder.add_algebraic_type(
            ["Scope1".into(), "Scope2".into()],
            "ReferencedProduct",
            product_type.clone(),
            false,
        );

        let sum_type = AlgebraicType::simple_enum(["Gala", "GrannySmith", "RedDelicious"].into_iter());
        let sum_type_ref = builder.add_algebraic_type([], "ReferencedSum", sum_type.clone(), false);

        let schedule_at_type = builder.add_type::<ScheduleAt>();

        let red_delicious = AlgebraicValue::Sum(SumValue::new(2, ()));

        builder
            .build_table_with_new_type(
                "Apples",
                ProductType::from([
                    ("id", AlgebraicType::U64),
                    ("Apple_name", AlgebraicType::String),
                    ("countFresh", AlgebraicType::U16),
                    ("type", sum_type_ref.into()),
                ]),
                true,
            )
            .with_index_no_accessor_name(btree([1, 2]), "apples_id")
            .with_index_no_accessor_name(direct(2), "Apples_count_direct")
            .with_unique_constraint(2)
            .with_index_no_accessor_name(btree(3), "Apples_type_btree")
            .with_unique_constraint(3)
            .with_default_column_value(2, AlgebraicValue::U16(37))
            .with_default_column_value(3, red_delicious.clone())
            .finish();

        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([
                    ("count", AlgebraicType::U16),
                    ("id", AlgebraicType::U64),
                    ("name", AlgebraicType::String),
                    (
                        "optional_product_column",
                        AlgebraicType::option(product_type_ref.into()),
                    ),
                ]),
                false,
            )
            .with_column_sequence(0)
            .with_unique_constraint(ColId(0))
            .with_primary_key(0)
            .with_access(TableAccess::Private)
            .with_index_no_accessor_name(btree(0), "bananas_count")
            .with_index_no_accessor_name(btree([0, 1, 2]), "bananas_count_id_name")
            .finish();

        let deliveries_product_type = builder
            .build_table_with_new_type(
                "Deliveries",
                ProductType::from([
                    ("id", AlgebraicType::U64),
                    ("scheduled_at", schedule_at_type.clone()),
                    ("scheduled_id", AlgebraicType::U64),
                ]),
                true,
            )
            .with_auto_inc_primary_key(2)
            .with_index_no_accessor_name(btree(2), "scheduled_id_index")
            .with_type(TableType::System)
            .finish();

        builder.add_lifecycle_reducer(Lifecycle::Init, "init", ProductType::unit());
        builder.add_lifecycle_reducer(Lifecycle::OnConnect, "on_connect", ProductType::unit());
        builder.add_lifecycle_reducer(Lifecycle::OnDisconnect, "on_disconnect", ProductType::unit());
        builder.add_reducer("extra_reducer", ProductType::from([("a", AlgebraicType::U64)]));
        builder.add_reducer(
            "check_deliveries",
            ProductType::from([("a", deliveries_product_type.into())]),
        );
        builder.add_schedule("Deliveries", 1, "check_deliveries");

        let def: ModuleDef = builder.finish().try_into().unwrap();

        let casing_policy = CaseConversionPolicy::default();
        assert_eq!(casing_policy, CaseConversionPolicy::SnakeCase);
        let apples = Identifier::for_test("apples");
        let bananas = Identifier::for_test("bananas");
        let deliveries = Identifier::for_test("deliveries");

        assert_eq!(def.tables.len(), 3);

        let apples_def = &def.tables[&apples];

        assert_eq!(apples_def.name, apples);
        assert_eq!(apples_def.table_type, TableType::User);
        assert_eq!(apples_def.table_access, TableAccess::Public);

        assert_eq!(apples_def.columns.len(), 4);
        assert_eq!(apples_def.columns[0].name, expect_identifier("id"));
        assert_eq!(apples_def.columns[0].ty, AlgebraicType::U64);
        assert_eq!(apples_def.columns[0].default_value, None);
        assert_eq!(apples_def.columns[1].name, expect_identifier("apple_name"));
        assert_eq!(apples_def.columns[1].ty, AlgebraicType::String);
        assert_eq!(apples_def.columns[1].default_value, None);
        assert_eq!(apples_def.columns[2].name, expect_identifier("count_fresh"));
        assert_eq!(apples_def.columns[2].ty, AlgebraicType::U16);
        assert_eq!(apples_def.columns[2].default_value, Some(AlgebraicValue::U16(37)));
        assert_eq!(apples_def.columns[3].name, expect_identifier("type"));
        assert_eq!(apples_def.columns[3].ty, sum_type_ref.into());
        assert_eq!(apples_def.columns[3].default_value, Some(red_delicious));
        let expected_sum_type = AlgebraicType::simple_enum(["gala", "grannySmith", "redDelicious"].into_iter());
        assert_eq!(
            expect_resolve(&def.typespace, &apples_def.columns[3].ty),
            expected_sum_type
        );

        assert_eq!(apples_def.primary_key, None);

        assert_eq!(apples_def.constraints.len(), 2);
        let apples_unique_constraint = "apples_type_key";
        assert_eq!(
            apples_def.constraints[apples_unique_constraint].data,
            ConstraintData::Unique(UniqueConstraintData {
                columns: ColId(3).into()
            })
        );
        assert_eq!(
            &apples_def.constraints[apples_unique_constraint].name[..],
            apples_unique_constraint
        );

        assert_eq!(apples_def.indexes.len(), 3);
        assert_eq!(
            apples_def
                .indexes
                .values()
                .sorted_by_key(|id| &id.name)
                .collect::<Vec<_>>(),
            [
                &IndexDef {
                    name: "apples_apple_name_count_fresh_idx_btree".into(),

                    namespace: NamespacePath::root(),
                    source_name: "apples_id".into(),
                    accessor_name: None,
                    algorithm: BTreeAlgorithm {
                        columns: [ColId(1), ColId(2)].into(),
                    }
                    .into(),
                },
                &IndexDef {
                    name: "apples_count_fresh_idx_direct".into(),

                    namespace: NamespacePath::root(),
                    accessor_name: None,
                    source_name: "Apples_count_direct".into(),
                    algorithm: DirectAlgorithm { column: ColId(2) }.into()
                },
                &IndexDef {
                    name: "apples_type_idx_btree".into(),

                    namespace: NamespacePath::root(),
                    source_name: "Apples_type_btree".into(),
                    accessor_name: None,
                    algorithm: BTreeAlgorithm {
                        columns: [ColId(3)].into()
                    }
                    .into()
                }
            ]
        );

        let bananas_def = &def.tables[&bananas];

        assert_eq!(bananas_def.name, bananas);
        assert_eq!(bananas_def.table_access, TableAccess::Private);
        assert_eq!(bananas_def.table_type, TableType::User);
        assert_eq!(bananas_def.columns.len(), 4);
        assert_eq!(bananas_def.columns[0].name, expect_identifier("count"));
        assert_eq!(bananas_def.columns[0].ty, AlgebraicType::U16);
        assert_eq!(bananas_def.columns[1].name, expect_identifier("id"));
        assert_eq!(bananas_def.columns[1].ty, AlgebraicType::U64);
        assert_eq!(bananas_def.columns[2].name, expect_identifier("name"));
        assert_eq!(bananas_def.columns[2].ty, AlgebraicType::String);
        assert_eq!(
            bananas_def.columns[3].name,
            expect_identifier("optional_product_column")
        );
        assert_eq!(
            bananas_def.columns[3].ty,
            AlgebraicType::option(product_type_ref.into())
        );
        assert_eq!(bananas_def.primary_key, Some(0.into()));
        assert_eq!(bananas_def.indexes.len(), 2);
        assert_eq!(bananas_def.constraints.len(), 1);
        let (bananas_constraint_name, bananas_constraint) = bananas_def.constraints.iter().next().unwrap();
        assert_eq!(bananas_constraint_name, &bananas_constraint.name);
        assert_eq!(
            bananas_constraint.data,
            ConstraintData::Unique(UniqueConstraintData {
                columns: ColId(0).into()
            })
        );

        let delivery_def = &def.tables[&deliveries];
        assert_eq!(delivery_def.name, deliveries);
        assert_eq!(delivery_def.table_access, TableAccess::Public);
        assert_eq!(delivery_def.table_type, TableType::System);
        assert_eq!(delivery_def.columns.len(), 3);
        assert_eq!(delivery_def.columns[0].name, expect_identifier("id"));
        assert_eq!(delivery_def.columns[0].ty, AlgebraicType::U64);
        assert_eq!(delivery_def.columns[1].name, expect_identifier("scheduled_at"));
        assert_eq!(delivery_def.columns[1].ty, schedule_at_type);
        assert_eq!(delivery_def.columns[2].name, expect_identifier("scheduled_id"));
        assert_eq!(delivery_def.columns[2].ty, AlgebraicType::U64);
        assert_eq!(delivery_def.schedule.as_ref().unwrap().at_column, 1.into());
        assert_eq!(
            &delivery_def.schedule.as_ref().unwrap().function_name[..],
            "check_deliveries"
        );
        assert_eq!(
            delivery_def.schedule.as_ref().unwrap().function_kind,
            FunctionKind::Reducer
        );
        assert_eq!(delivery_def.primary_key, Some(ColId(2)));

        assert_eq!(def.typespace.get(product_type_ref), Some(&product_type));
        assert_eq!(def.typespace.get(sum_type_ref), Some(&expected_sum_type));

        check_product_type(&def, apples_def);
        check_product_type(&def, bananas_def);
        check_product_type(&def, delivery_def);

        let product_type_name = expect_type_name("Scope1::Scope2::ReferencedProduct");
        let sum_type_name = expect_type_name("ReferencedSum");
        let apples_type_name = expect_type_name("Apples");
        let bananas_type_name = expect_type_name("Bananas");
        let deliveries_type_name = expect_type_name("Deliveries");

        assert_eq!(def.types[&product_type_name].ty, product_type_ref);
        assert_eq!(def.types[&sum_type_name].ty, sum_type_ref);
        assert_eq!(def.types[&apples_type_name].ty, apples_def.product_type_ref);
        assert_eq!(def.types[&bananas_type_name].ty, bananas_def.product_type_ref);
        assert_eq!(def.types[&deliveries_type_name].ty, delivery_def.product_type_ref);

        let init_name = expect_identifier("init");
        assert_eq!(&*def.reducers[&init_name].name, &*init_name);
        assert_eq!(def.reducers[&init_name].lifecycle, Some(Lifecycle::Init));

        let on_connect_name = expect_identifier("on_connect");
        assert_eq!(&*def.reducers[&on_connect_name].name, &*on_connect_name);
        assert_eq!(def.reducers[&on_connect_name].lifecycle, Some(Lifecycle::OnConnect));

        let on_disconnect_name = expect_identifier("on_disconnect");
        assert_eq!(&*def.reducers[&on_disconnect_name].name, &*on_disconnect_name);
        assert_eq!(
            def.reducers[&on_disconnect_name].lifecycle,
            Some(Lifecycle::OnDisconnect)
        );

        let extra_reducer_name = expect_identifier("extra_reducer");
        assert_eq!(&*def.reducers[&extra_reducer_name].name, &*extra_reducer_name);
        assert_eq!(def.reducers[&extra_reducer_name].lifecycle, None);
        assert_eq!(
            def.reducers[&extra_reducer_name].params,
            ProductType::from([("a", AlgebraicType::U64)])
        );

        let check_deliveries_name = expect_identifier("check_deliveries");
        assert_eq!(&*def.reducers[&check_deliveries_name].name, &*check_deliveries_name);
        assert_eq!(def.reducers[&check_deliveries_name].lifecycle, None);
        assert_eq!(
            def.reducers[&check_deliveries_name].params,
            ProductType::from([("a", deliveries_product_type.into())])
        );

        assert_eq!(
            def.reducers[&check_deliveries_name].visibility,
            FunctionVisibility::Private,
        );
        assert_eq!(def.reducers[&init_name].visibility, FunctionVisibility::Private);
        assert_eq!(
            def.reducers[&extra_reducer_name].visibility,
            FunctionVisibility::ClientCallable
        );
    }

    #[test]
    fn outbox_flows_from_module_def_to_table_schema() {
        use crate::schema::{Schema, TableSchema};
        use spacetimedb_primitives::TableId;

        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "outbound_pings",
                ProductType::from([
                    ("msg_id", AlgebraicType::U64),
                    ("target", AlgebraicType::identity()),
                    ("payload", AlgebraicType::String),
                ]),
                true,
            )
            .with_auto_inc_primary_key(0)
            .with_index_no_accessor_name(direct(0), "outbound_pings_msg_id_idx_btree")
            .finish();
        builder.add_reducer("receive_ping", ProductType::from([("payload", AlgebraicType::String)]));
        let signature_hash = hash_bytes(b"test-signature");
        builder.add_outbox(
            "outbound_pings",
            "receive_ping",
            ColId(1),
            [ColId(2)],
            Option::<&str>::None,
            signature_hash,
        );

        let module: ModuleDef = builder.finish().try_into().expect("valid outbox module");
        let table = module.table("outbound_pings").expect("outbox table exists");
        let outbox = table.outbox.as_ref().expect("TableDef carries outbox metadata");
        assert_eq!(&outbox.remote_reducer[..], "receive_ping");
        assert_eq!(outbox.target_column, ColId(1));
        assert_eq!(outbox.arg_columns, vec![ColId(2)]);
        assert_eq!(outbox.signature_hash, signature_hash);

        let schema = TableSchema::from_module_def(&module, table, (), TableId::SENTINEL);
        let outbox = schema.outbox.expect("TableSchema carries outbox metadata");
        assert_eq!(&outbox.remote_reducer[..], "receive_ping");
        assert_eq!(outbox.target_column, ColId(1));
    }

    #[test]
    fn outbox_rejects_event_table() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "outbound_pings",
                ProductType::from([
                    ("msg_id", AlgebraicType::U64),
                    ("target", AlgebraicType::identity()),
                    ("payload", AlgebraicType::String),
                ]),
                true,
            )
            .with_event(true)
            .with_auto_inc_primary_key(0)
            .with_index_no_accessor_name(direct(0), "outbound_pings_msg_id_idx_btree")
            .finish();
        builder.add_reducer("receive_ping", ProductType::from([("payload", AlgebraicType::String)]));
        builder.add_outbox(
            "outbound_pings",
            "receive_ping",
            ColId(1),
            [ColId(2)],
            Option::<&str>::None,
            spacetimedb_lib::hash_bytes(b"test-signature"),
        );

        let result: Result<ModuleDef> = builder.finish().try_into();
        expect_error_matching!(result, ValidationError::OutboxEventTable { table } => {
            table == &expect_identifier("outbound_pings")
        });
    }

    #[test]
    fn invalid_product_type_ref() {
        let mut builder = RawModuleDefV10Builder::new();

        // `build_table` does NOT initialize table.product_type_ref, which should result in an error.
        builder.build_table("Bananas", AlgebraicTypeRef(1337)).finish();

        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::InvalidProductTypeRef { table, ref_ } => {
            &table[..] == "Bananas" && ref_ == &AlgebraicTypeRef(1337)
        });
    }

    #[test]
    fn not_canonically_ordered_columns() {
        let mut builder = RawModuleDefV10Builder::new();
        let product_type = ProductType::from([("b", AlgebraicType::U16), ("a", AlgebraicType::U64)]);
        builder
            .build_table_with_new_type("Bananas", product_type.clone(), false)
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::TypeHasIncorrectOrdering { type_name, ref_, bad_type } => {
            type_name == &expect_raw_type_name("Bananas") &&
            ref_ == &AlgebraicTypeRef(0) &&
            bad_type == &product_type.clone().into()
        });
    }

    #[test]
    fn invalid_table_name() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "",
                ProductType::from([("b", AlgebraicType::U16), ("a", AlgebraicType::U64)]),
                false,
            )
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::IdentifierError { error } => {
            error == &IdentifierError::Empty {}
        });
    }

    #[test]
    fn invalid_column_name() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "",
                ProductType::from([("b", AlgebraicType::U16), ("a", AlgebraicType::U64)]),
                false,
            )
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::IdentifierError { error } => {
            error == &IdentifierError::Empty {}
        });
    }

    #[test]
    fn invalid_index_column_ref() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([("b", AlgebraicType::U16), ("a", AlgebraicType::U64)]),
                true,
            )
            .with_index_no_accessor_name(btree([0, 55]), "Bananas_a_b")
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::ColumnNotFound { table, def, column } => {
            &table[..] == "Bananas" &&
            &def[..] == "bananas_b_col_55_idx_btree" &&
            column == &55.into()
        });
    }

    /// Defs in a submodule must carry namespace-qualified keys, and `lookup` must round-trip
    /// through them. Nesting resolves at whichever level ends up outermost.
    #[test]
    fn submodule_defs_have_namespaced_keys() {
        use crate::def::{ModuleDefLookup, TableDef};

        let mut inner = RawModuleDefV10Builder::new();
        inner
            .build_table_with_new_type("sessions", ProductType::from([("id", AlgebraicType::U64)]), true)
            .finish();

        let mut middle = RawModuleDefV10Builder::new().finish();
        middle
            .sections
            .push(RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "inner".to_string(),
                module: inner.finish(),
            }]));

        let mut root = RawModuleDefV10Builder::new().finish();
        root.sections
            .push(RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "outer".to_string(),
                module: middle,
            }]));

        let def: ModuleDef = root.try_into().expect("should validate");

        let (_, _, table) = def
            .all_tables_with_prefix()
            .into_iter()
            .next()
            .expect("nested submodule table should exist");

        // The recorded namespace is the full mount path, not just the innermost segment,
        // and the local name is untouched.
        assert_eq!(table.namespace.to_string(), "outer.inner.");
        assert_eq!(&*table.name, "sessions");
        // The joined form is built on demand from the two.
        assert_eq!(&*table.namespace.join(table.name.clone()), "outer.inner.sessions");

        // And the key round-trips through `lookup` from the root.
        let found = <TableDef as ModuleDefLookup>::lookup(&def, table.key()).expect("lookup by key");
        assert_eq!(found.key(), table.key());

        // A namespace that does not resolve to a real mount yields nothing.
        let bogus = NamespacePath::root()
            .child(Identifier::for_test("outer"))
            .child(Identifier::for_test("nope"));
        assert!(<TableDef as ModuleDefLookup>::lookup(&def, (&bogus, &table.name)).is_none());
    }

    #[test]
    fn validates_submodules_recursively() {
        let mut submodule_builder = RawModuleDefV10Builder::new();
        submodule_builder
            .build_table_with_new_type("Sessions", ProductType::from([("id", AlgebraicType::U64)]), true)
            .finish();

        let raw = RawModuleDefV10 {
            sections: vec![RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "authlib".to_string(),
                module: submodule_builder.finish(),
            }])],
        };

        let def: ModuleDef = raw.try_into().expect("submodule should validate");
        let submodules = def.submodules();

        assert_eq!(submodules.len(), 1);
        let submodule = submodules.get("authlib").expect("authlib submodule should exist");
        assert!(submodule.table(&expect_identifier("sessions")).is_some());
    }

    fn sessions_submodule() -> RawModuleDefV10 {
        let mut sub = RawModuleDefV10Builder::new();
        sub.build_table_with_new_type("sessions", ProductType::from([("id", AlgebraicType::U64)]), true)
            .finish();
        sub.add_reducer("cleanExpiredSessions", ProductType::unit());
        sub.finish()
    }

    /// The key a submodule is mounted under is its accessor namespace. Its canonical
    /// namespace follows the parent's case conversion policy, exactly like a table name.
    #[test]
    fn submodule_namespace_is_case_converted() {
        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("myAuth", sessions_submodule());
        let def: ModuleDef = root.finish().try_into().expect("submodule should validate");

        assert!(
            def.submodules().get("myAuth").is_none(),
            "accessor name must not be the key"
        );
        let sub = def
            .submodules()
            .get("my_auth")
            .expect("submodule should be keyed by its snake_case canonical namespace");
        assert_eq!(sub.mount_accessor_name().map(|n| &**n), Some("myAuth"));
        assert_eq!(sub.path().to_string(), "my_auth.");
        assert_eq!(sub.accessor_path().to_string(), "myAuth.");

        // Every def under it is keyed by the canonical path, while its alias uses the accessor path.
        let (prefix, owning, table) = def.all_tables_with_prefix().into_iter().next().expect("table");
        assert_eq!(prefix.to_string(), "my_auth.");
        assert_eq!(&*prefix.join(table.name.clone()), "my_auth.sessions");
        assert_eq!(
            &*owning.accessor_path().join(table.accessor_name.clone()),
            "myAuth.sessions"
        );

        assert!(def.reducer_by_name("my_auth.clean_expired_sessions").is_some());
        assert!(def.reducer_by_name("myAuth.clean_expired_sessions").is_none());
    }

    /// An explicit namespace name is stored verbatim, bypassing the case conversion policy.
    /// This is the escape hatch for modules that published a camelCase namespace before
    /// namespaces were case-converted.
    #[test]
    fn submodule_namespace_explicit_name_overrides_policy() {
        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("myAuth", sessions_submodule());
        let mut explicit = ExplicitNames::default();
        explicit.insert_namespace("myAuth", "myAuth");
        root.add_explicit_names(explicit);
        let def: ModuleDef = root.finish().try_into().expect("submodule should validate");

        assert!(def.submodules().get("my_auth").is_none());
        let sub = def.submodules().get("myAuth").expect("explicit canonical namespace");
        assert_eq!(sub.mount_accessor_name().map(|n| &**n), Some("myAuth"));
        assert_eq!(sub.path().to_string(), "myAuth.");
        assert_eq!(sub.accessor_path().to_string(), "myAuth.");
        assert!(def.reducer_by_name("myAuth.clean_expired_sessions").is_some());

        // The explicit name need not resemble the accessor at all.
        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("myAuth", sessions_submodule());
        let mut explicit = ExplicitNames::default();
        explicit.insert_namespace("myAuth", "AuthLib");
        root.add_explicit_names(explicit);
        let def: ModuleDef = root.finish().try_into().expect("submodule should validate");
        let sub = def.submodules().get("AuthLib").expect("explicit canonical namespace");
        assert_eq!(sub.mount_accessor_name().map(|n| &**n), Some("myAuth"));
        assert_eq!(sub.accessor_path().to_string(), "myAuth.");
    }

    /// Explicit namespace names are validated like any other identifier.
    #[test]
    fn submodule_namespace_explicit_name_must_be_valid() {
        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("myAuth", sessions_submodule());
        let mut explicit = ExplicitNames::default();
        explicit.insert_namespace("myAuth", "");
        root.add_explicit_names(explicit);
        let result: Result<ModuleDef> = root.finish().try_into();

        expect_error_matching!(result, ValidationError::IdentifierError { error } => {
            error == &IdentifierError::Empty {}
        });
    }

    /// `CaseConversionPolicy::None` keeps namespaces verbatim, like every other name.
    #[test]
    fn submodule_namespace_none_policy_keeps_source_name() {
        let mut root = RawModuleDefV10Builder::new();
        root.set_case_conversion_policy(CaseConversionPolicy::None);
        root.add_submodule("myAuth", sessions_submodule());
        let def: ModuleDef = root.finish().try_into().expect("submodule should validate");

        let sub = def.submodules().get("myAuth").expect("verbatim canonical namespace");
        assert_eq!(sub.mount_accessor_name().map(|n| &**n), Some("myAuth"));
        assert_eq!(sub.path().to_string(), "myAuth.");
    }

    #[test]
    fn duplicate_submodule_accessor_namespaces_are_rejected() {
        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("myAuth", sessions_submodule());
        root.add_submodule("myAuth", sessions_submodule());
        let result: Result<ModuleDef> = root.finish().try_into();

        expect_error_matching!(result, ValidationError::DuplicateName { name } => {
            &name[..] == "myAuth"
        });
    }

    /// Two accessor namespaces that canonicalize to the same name are a duplicate.
    #[test]
    fn submodule_namespaces_colliding_after_conversion_are_rejected() {
        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("myAuth", sessions_submodule());
        root.add_submodule("my_auth", sessions_submodule());
        let result: Result<ModuleDef> = root.finish().try_into();

        expect_error_matching!(result, ValidationError::DuplicateName { name } => {
            &name[..] == "my_auth"
        });
    }

    /// A function or table cannot share its accessor name with a namespace mounted beside it,
    /// since generated client bindings would expose both under the same key.
    #[test]
    fn names_conflicting_with_submodule_namespaces_are_rejected() {
        let conflict = |kind: &str, result: Result<ModuleDef>| {
            expect_error_matching!(
                result,
                ValidationError::NamespaceNameConflict { kind: k, name, namespace } => {
                    *k == kind && &name[..] == "auth" && &namespace[..] == "auth"
                }
            );
        };

        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("auth", sessions_submodule());
        root.add_reducer("auth", ProductType::unit());
        conflict("reducer", root.finish().try_into());

        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("auth", sessions_submodule());
        root.add_procedure("auth", ProductType::unit(), AlgebraicType::unit());
        conflict("procedure", root.finish().try_into());

        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("auth", sessions_submodule());
        let row = root.add_algebraic_type([], "Row", AlgebraicType::product([("id", AlgebraicType::U64)]), true);
        root.add_view(
            "auth",
            0,
            true,
            true,
            ProductType::unit(),
            AlgebraicType::array(AlgebraicType::Ref(row)),
        );
        conflict("view", root.finish().try_into());

        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("auth", sessions_submodule());
        root.build_table_with_new_type("auth", ProductType::from([("id", AlgebraicType::U64)]), true)
            .finish();
        conflict("table", root.finish().try_into());
    }

    /// The conflict is on accessor names. A function whose canonical name happens to match a
    /// namespace's canonical name is fine: the two are distinct on the wire.
    #[test]
    fn canonical_names_matching_a_namespace_are_allowed() {
        // Reducer `myAuth` canonicalizes to `my_auth`, which is also the canonical form of the
        // `authLib` namespace once pinned, but the accessor names `myAuth` and `authLib` differ.
        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("authLib", sessions_submodule());
        let mut explicit = ExplicitNames::default();
        explicit.insert_namespace("authLib", "my_auth");
        root.add_explicit_names(explicit);
        root.add_reducer("myAuth", ProductType::unit());
        let def: ModuleDef = root
            .finish()
            .try_into()
            .expect("canonical name overlap should validate");

        assert!(def.submodules().contains_key("my_auth"));
        assert!(def.reducer_by_name("my_auth").is_some());
        assert!(def.reducer_by_name("my_auth.clean_expired_sessions").is_some());
    }

    /// The check applies at every level: a submodule's own functions are checked against the
    /// namespaces it mounts.
    #[test]
    fn names_conflicting_with_nested_submodule_namespaces_are_rejected() {
        let mut middle = RawModuleDefV10Builder::new();
        middle.add_submodule("audit", sessions_submodule());
        middle.add_reducer("audit", ProductType::unit());

        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("auth", middle.finish());
        let result: Result<ModuleDef> = root.finish().try_into();

        expect_error_matching!(
            result,
            ValidationError::NamespaceNameConflict { kind, name, namespace } => {
                *kind == "reducer" && &name[..] == "audit" && &namespace[..] == "audit"
            }
        );
    }

    /// Nested mounts carry both paths through every level.
    #[test]
    fn nested_submodule_namespaces_carry_both_paths() {
        let mut outer = RawModuleDefV10Builder::new();
        outer.add_submodule("myInner", sessions_submodule());
        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("myOuter", outer.finish());
        let def: ModuleDef = root.finish().try_into().expect("submodule should validate");

        let inner = def
            .submodules()
            .get("my_outer")
            .and_then(|outer| outer.submodules().get("my_inner"))
            .expect("nested submodule keyed by canonical names");
        assert_eq!(inner.path().to_string(), "my_outer.my_inner.");
        assert_eq!(inner.accessor_path().to_string(), "myOuter.myInner.");

        let (prefix, owning, table) = def.all_tables_with_prefix().into_iter().next().expect("table");
        assert_eq!(&*prefix.join(table.name.clone()), "my_outer.my_inner.sessions");
        assert_eq!(
            &*owning.accessor_path().join(table.accessor_name.clone()),
            "myOuter.myInner.sessions"
        );
        assert!(def
            .reducer_by_name("my_outer.my_inner.clean_expired_sessions")
            .is_some());
    }

    /// Converting a `ModuleDef` back to a raw def and validating it again must preserve
    /// both the canonical and the accessor namespace (the CLI does this for `describe`).
    #[test]
    fn submodule_namespaces_round_trip_through_raw_def() {
        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("myAuth", sessions_submodule());
        root.add_submodule("pinned", sessions_submodule());
        let mut explicit = ExplicitNames::default();
        explicit.insert_namespace("pinned", "PinnedLib");
        root.add_explicit_names(explicit);
        let def: ModuleDef = root.finish().try_into().expect("submodule should validate");

        let raw: RawModuleDefV10 = def.into();
        let def: ModuleDef = raw.try_into().expect("round-tripped def should validate");

        let keys: Vec<_> = def.submodules().keys().map(|k| k.to_string()).collect();
        assert_eq!(keys, ["my_auth", "PinnedLib"]);
        assert_eq!(
            def.submodules()["my_auth"].mount_accessor_name().map(|n| &**n),
            Some("myAuth")
        );
        assert_eq!(
            def.submodules()["PinnedLib"].mount_accessor_name().map(|n| &**n),
            Some("pinned")
        );
    }

    /// A migration's `dropped` def declares its tables like the module does, cache policy included.
    #[test]
    fn migration_dropped_def_may_declare_cache_policies() {
        let tables = || {
            let mut builder = RawModuleDefV10Builder::new();
            builder
                .build_table_with_new_type("t", ProductType::from([("id", AlgebraicType::U64)]), true)
                .finish();
            builder.add_table_cache_policy("t", TableCachePolicy::RequiredOnDisk);
            builder
        };
        let mut builder = tables();
        builder.add_migration(RawMigrationDefV10 {
            schema_hash: hash_bytes(b"old schema"),
            name: "migrate".into(),
            dropped: tables().finish(),
        });
        let def: ModuleDef = builder.finish().try_into().expect("migration should validate");
        assert_eq!(def.migrations_map().len(), 1);
    }

    /// Converting a module back to its raw def gives each migration's `dropped` def
    /// a case conversion policy section, which must still validate.
    #[test]
    fn migration_round_trips_through_raw_def() {
        fn tables() -> RawModuleDefV10Builder {
            let mut builder = RawModuleDefV10Builder::new();
            builder
                .build_table_with_new_type("t", ProductType::from([("id", AlgebraicType::U64)]), true)
                .finish();
            builder
        }
        let mut builder = tables();
        builder.add_migration(RawMigrationDefV10 {
            schema_hash: hash_bytes(b"old schema"),
            name: "migrate".into(),
            dropped: tables().finish(),
        });
        let def: ModuleDef = builder.finish().try_into().expect("migration should validate");

        let raw: RawModuleDefV10 = def.into();
        let migrations = raw
            .sections
            .iter()
            .find_map(|section| match section {
                RawModuleDefV10Section::Migrations(migrations) => Some(migrations),
                _ => None,
            })
            .expect("raw def should have the migration");
        assert!(migrations[0]
            .dropped
            .sections
            .iter()
            .any(|section| matches!(section, RawModuleDefV10Section::CaseConversionPolicy(_))));
        let def: ModuleDef = raw.try_into().expect("round-tripped migration should validate");
        assert_eq!(def.migrations_map().len(), 1);
    }

    #[test]
    fn invalid_submodule_namespace() {
        let raw = RawModuleDefV10 {
            sections: vec![RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "".to_string(),
                module: RawModuleDefV10::default(),
            }])],
        };

        let result: Result<ModuleDef> = raw.try_into();

        expect_error_matching!(result, ValidationError::IdentifierError { error } => {
            error == &IdentifierError::Empty {}
        });
    }

    #[test]
    fn duplicate_submodule_namespace() {
        let raw = RawModuleDefV10 {
            sections: vec![RawModuleDefV10Section::Submodules(vec![
                RawSubmoduleV10 {
                    namespace: "authlib".to_string(),
                    module: RawModuleDefV10::default(),
                },
                RawSubmoduleV10 {
                    namespace: "authlib".to_string(),
                    module: RawModuleDefV10::default(),
                },
            ])],
        };

        let result: Result<ModuleDef> = raw.try_into();

        expect_error_matching!(result, ValidationError::DuplicateName { name } => {
            name == &RawIdentifier::from("authlib")
        });
    }

    #[test]
    fn invalid_unique_constraint_column_ref() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([("b", AlgebraicType::U16), ("a", AlgebraicType::U64)]),
                true,
            )
            .with_unique_constraint(ColId(55))
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::ColumnNotFound { table, def, column } => {
            &table[..] == "Bananas" &&
            &def[..] == "bananas_col_55_key" &&
            column == &55.into()
        });
    }

    #[test]
    fn invalid_sequence_column_ref() {
        // invalid column id
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([("b", AlgebraicType::U16), ("a", AlgebraicType::U64)]),
                true,
            )
            .with_column_sequence(55)
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::ColumnNotFound { table, def, column } => {
            &table[..] == "Bananas" &&
            &def[..] == "bananas_col_55_seq" &&
            column == &55.into()
        });

        // incorrect column type
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([("b", AlgebraicType::U16), ("a", AlgebraicType::String)]),
                true,
            )
            .with_column_sequence(1)
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::InvalidSequenceColumnType { sequence, column, column_type } => {
            &sequence[..] == "bananas_a_seq" &&
            column == &RawColumnName::new("Bananas", "a") &&
            column_type.0 == AlgebraicType::String
        });
    }

    #[test]
    fn invalid_index_column_duplicates() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([("b", AlgebraicType::U16), ("a", AlgebraicType::U64)]),
                true,
            )
            .with_index_no_accessor_name(btree([0, 0]), "bananas_b_b")
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::DuplicateColumns{ def, columns } => {
            &def[..] == "bananas_b_b_idx_btree" && columns == &ColList::from_iter([0, 0])
        });
    }

    #[test]
    fn invalid_unique_constraint_column_duplicates() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([("a", AlgebraicType::U16), ("b", AlgebraicType::U64)]),
                true,
            )
            .with_unique_constraint(ColList::from_iter([1, 1]))
            .with_unique_constraint(ColList::from_iter([1, 1]))
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::DuplicateColumns{ def, columns } => {
            &def[..] == "bananas_b_b_key" && columns == &ColList::from_iter([1, 1])
        });
    }
    #[test]
    fn recursive_ref() {
        let recursive_type = AlgebraicType::product([("a", AlgebraicTypeRef(0).into())]);

        let mut builder = RawModuleDefV10Builder::new();
        let ref_ = builder.add_algebraic_type([], "Recursive", recursive_type.clone(), false);
        builder.add_reducer("silly", ProductType::from([("a", ref_.into())]));
        let result: ModuleDef = builder.finish().try_into().unwrap();

        assert!(result.typespace_for_generate[ref_].is_recursive());
    }

    #[test]
    fn out_of_bounds_ref() {
        let invalid_type_1 = AlgebraicType::product([("a", AlgebraicTypeRef(31).into())]);
        let mut builder = RawModuleDefV10Builder::new();
        let ref_ = builder.add_algebraic_type([], "Invalid", invalid_type_1.clone(), false);
        builder.add_reducer("silly", ProductType::from([("a", ref_.into())]));
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::ClientCodegenError { location, error: ClientCodegenError::TypeRefError(_)  } => {
            location == &TypeLocation::InTypespace { ref_: AlgebraicTypeRef(0) }
        });
    }

    #[test]
    fn not_valid_for_client_code_generation() {
        let inner_type_invalid_for_use = AlgebraicType::product([("b", AlgebraicType::U32)]);
        let invalid_type = AlgebraicType::product([("a", inner_type_invalid_for_use.clone())]);
        let mut builder = RawModuleDefV10Builder::new();
        let ref_ = builder.add_algebraic_type([], "Invalid", invalid_type.clone(), false);
        builder.add_reducer("silly", ProductType::from([("a", ref_.into())]));
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(
            result,
            ValidationError::ClientCodegenError {
                location,
                error: ClientCodegenError::NonSpecialTypeNotAUse { ty }
            } => {
                location == &TypeLocation::InTypespace { ref_: AlgebraicTypeRef(0) } &&
                ty.0 == inner_type_invalid_for_use
            }
        );
    }

    #[test]
    fn hash_index_supported() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([("b", AlgebraicType::U16), ("a", AlgebraicType::U64)]),
                true,
            )
            .with_index_no_accessor_name(hash(0), "bananas_b")
            .finish();
        let def: ModuleDef = builder.finish().try_into().unwrap();
        let indexes = def.indexes().collect::<Vec<_>>();
        assert_eq!(indexes.len(), 1);
        assert_eq!(indexes[0].algorithm, IndexAlgorithm::Hash(0.into()));
    }

    #[test]
    fn unique_constrain_without_index() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([("a", AlgebraicType::U16), ("b", AlgebraicType::U64)]),
                true,
            )
            .with_unique_constraint(1)
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(
            result,
            ValidationError::UniqueConstraintWithoutIndex { constraint, columns } => {
                &**constraint == "bananas_b_key" && *columns == ColSet::from(1)
            }
        );
    }

    #[test]
    fn direct_index_only_u8_to_u64() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([("b", AlgebraicType::I32), ("a", AlgebraicType::U64)]),
                false,
            )
            .with_index_no_accessor_name(direct(0), "bananas_b")
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::DirectIndexOnBadType { index, .. } => {
            &index[..] == "bananas_b_idx_direct"
        });
    }

    #[test]
    fn one_auto_inc() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([("b", AlgebraicType::U16), ("a", AlgebraicType::U64)]),
                false,
            )
            .with_column_sequence(1)
            .with_column_sequence(1)
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::OneAutoInc { column } => {
            column == &RawColumnName::new("Bananas", "a")
        });
    }

    #[test]
    fn invalid_primary_key() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([("b", AlgebraicType::U16), ("a", AlgebraicType::U64)]),
                false,
            )
            .with_primary_key(44)
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::ColumnNotFound { table, def, column } => {
            &table[..] == "Bananas" &&
            &def[..] == "Bananas" &&
            column == &44.into()
        });
    }

    #[test]
    fn allow_file_upload_takes_one_upload_request() {
        let mut builder = RawModuleDefV10Builder::new();
        let upload_request = builder.add_type::<spacetimedb_lib::UploadRequest>();
        builder.add_lifecycle_reducer(
            Lifecycle::AllowFileUpload,
            "check_upload",
            ProductType::from([("upload", upload_request)]),
        );
        let def: ModuleDef = builder.finish().try_into().expect("a valid allow_file_upload reducer");
        let (_, reducer) = def
            .lifecycle_reducer(Lifecycle::AllowFileUpload)
            .expect("it is registered");
        assert_eq!(&*reducer.name, "check_upload");
    }

    #[test]
    fn allow_file_upload_with_the_wrong_parameters_is_rejected() {
        for params in [ProductType::unit(), ProductType::from([("size", AlgebraicType::U64)])] {
            let mut builder = RawModuleDefV10Builder::new();
            builder.add_lifecycle_reducer(Lifecycle::AllowFileUpload, "check_upload", params);
            let result: Result<ModuleDef> = builder.finish().try_into();
            expect_error_matching!(result, ValidationError::FileLifecycleSignature { reducer, .. } => {
                &reducer[..] == "check_upload"
            });
        }
    }

    #[test]
    fn allow_file_delete_takes_one_file_id() {
        let mut builder = RawModuleDefV10Builder::new();
        builder.add_lifecycle_reducer(
            Lifecycle::AllowFileDelete,
            "check_delete",
            ProductType::from([("file", AlgebraicType::file_id())]),
        );
        let def: ModuleDef = builder.finish().try_into().expect("a valid allow_file_delete reducer");
        let (_, reducer) = def
            .lifecycle_reducer(Lifecycle::AllowFileDelete)
            .expect("it is registered");
        assert_eq!(&*reducer.name, "check_delete");
    }

    #[test]
    fn allow_file_delete_with_the_wrong_parameters_is_rejected() {
        for params in [ProductType::unit(), ProductType::from([("file", AlgebraicType::U128)])] {
            let mut builder = RawModuleDefV10Builder::new();
            builder.add_lifecycle_reducer(Lifecycle::AllowFileDelete, "check_delete", params);
            let result: Result<ModuleDef> = builder.finish().try_into();
            expect_error_matching!(result, ValidationError::FileLifecycleSignature { reducer, lifecycle, .. } => {
                &reducer[..] == "check_delete" && lifecycle == &Lifecycle::AllowFileDelete
            });
        }
    }

    #[test]
    fn missing_primary_key_unique_constraint() {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "Bananas",
                ProductType::from([("b", AlgebraicType::U16), ("a", AlgebraicType::U64)]),
                false,
            )
            .with_primary_key(0)
            .finish();
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::MissingPrimaryKeyUniqueConstraint { column } => {
            column == &RawColumnName::new("Bananas", "b")
        });
    }

    #[test]
    fn duplicate_type_name() {
        let mut builder = RawModuleDefV10Builder::new();
        builder.add_algebraic_type(
            ["scope1".into(), "scope2".into()],
            "Duplicate",
            AlgebraicType::U64,
            false,
        );
        builder.add_algebraic_type(
            ["scope1".into(), "scope2".into()],
            "Duplicate",
            AlgebraicType::U32,
            false,
        );
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::DuplicateTypeName { name } => {
            name == &expect_type_name("Scope1::Scope2::Duplicate")
        });
    }

    #[test]
    fn duplicate_lifecycle() {
        let mut builder = RawModuleDefV10Builder::new();
        builder.add_lifecycle_reducer(Lifecycle::Init, "init1", ProductType::unit());
        builder.add_lifecycle_reducer(Lifecycle::Init, "init1", ProductType::unit());
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::DuplicateLifecycle { lifecycle } => {
            lifecycle == &Lifecycle::Init
        });
    }

    fn outbox_with_on_result() -> RawModuleDefV10Builder {
        let mut builder = RawModuleDefV10Builder::new();
        let row_type = builder
            .build_table_with_new_type(
                "PingOutbox",
                ProductType::from([
                    ("msg_id", AlgebraicType::U64),
                    ("target", AlgebraicType::U256),
                    ("payload", AlgebraicType::String),
                ]),
                true,
            )
            .with_auto_inc_primary_key(0)
            .with_index_no_accessor_name(direct(0), "ping_outbox_msg_id_idx_btree")
            .finish();
        builder.add_reducer(
            "on_ping_result",
            ProductType::from([
                ("row", row_type.into()),
                (
                    "result",
                    AlgebraicType::result(AlgebraicType::unit(), AlgebraicType::String),
                ),
            ]),
        );
        builder.add_outbox(
            "PingOutbox",
            "receive_ping",
            ColId(1),
            [ColId(2)],
            Some("on_ping_result"),
            hash_bytes(b"receive_ping"),
        );
        builder
    }

    #[test]
    fn outbox_on_result_reducer_is_attached() {
        let def: ModuleDef = outbox_with_on_result().finish().try_into().unwrap();
        let table = &def.tables[&expect_identifier("ping_outbox")];
        let outbox = table.outbox.as_ref().unwrap();

        assert_eq!(outbox.remote_reducer, ReducerName::for_test("receive_ping"));
        assert_eq!(outbox.target_column, ColId(1));
        assert_eq!(outbox.on_result_reducer, Some(ReducerName::for_test("on_ping_result")));
        assert_eq!(
            def.reducers[&expect_identifier("on_ping_result")].visibility,
            FunctionVisibility::Private
        );
    }

    #[test]
    fn outbox_on_result_accepts_referenced_result_and_arbitrary_parameter_names() {
        let mut builder = outbox_with_on_result();
        let result_type = builder.add_algebraic_type(
            [],
            "DeliveryResult",
            AlgebraicType::result(AlgebraicType::unit(), AlgebraicType::String),
            true,
        );
        let mut raw = builder.finish();
        for section in &mut raw.sections {
            if let RawModuleDefV10Section::Reducers(reducers) = section {
                reducers[0].params.elements[0].name = Some("message".into());
                reducers[0].params.elements[1].name = Some("outcome".into());
                reducers[0].params.elements[1].algebraic_type = result_type.into();
            }
        }
        let def: ModuleDef = raw.try_into().unwrap();
        assert_eq!(
            def.reducers[&expect_identifier("on_ping_result")].visibility,
            FunctionVisibility::Private
        );
    }

    #[test]
    fn outbox_on_result_rejects_invalid_signatures() {
        let raw = outbox_with_on_result().finish();
        let row = AlgebraicType::Ref(raw.tables().unwrap()[0].product_type_ref);
        let result = AlgebraicType::result(AlgebraicType::unit(), AlgebraicType::String);
        for params in [
            ProductType::unit(),
            ProductType::from([("row", row.clone())]),
            ProductType::from([("row", AlgebraicType::U64), ("result", result.clone())]),
            ProductType::from([("result", result.clone()), ("row", row.clone())]),
            ProductType::from([
                ("row", row.clone()),
                (
                    "result",
                    AlgebraicType::result(AlgebraicType::U64, AlgebraicType::String),
                ),
            ]),
            ProductType::from([
                ("row", row.clone()),
                (
                    "result",
                    AlgebraicType::result(AlgebraicType::unit(), AlgebraicType::U64),
                ),
            ]),
            ProductType::from([
                ("row", row.clone()),
                ("result", AlgebraicType::option(AlgebraicType::String)),
            ]),
            ProductType::from([("row", row), ("result", result), ("extra", AlgebraicType::U64)]),
        ] {
            let mut invalid = raw.clone();
            for section in &mut invalid.sections {
                if let RawModuleDefV10Section::Reducers(reducers) = section {
                    reducers[0].params = params.clone();
                }
            }
            let result: Result<ModuleDef> = invalid.try_into();
            expect_error_matching!(result, ValidationError::IncorrectOutboxOnResultParams {
                table,
                reducer_name,
                ..
            } => {
                assert_eq!(table, &expect_identifier("ping_outbox"));
                assert_eq!(&**reducer_name, "on_ping_result");
                true
            });
        }
    }

    #[test]
    fn outbox_on_result_rejects_cross_module_callbacks() {
        for policy in [CaseConversionPolicy::SnakeCase, CaseConversionPolicy::None] {
            let table_name = if matches!(policy, CaseConversionPolicy::None) {
                "PingOutbox"
            } else {
                "ping_outbox"
            };
            for callback in ["child.on_ping_result", "child::on_ping_result"] {
                let mut child = RawModuleDefV10Builder::new();
                child.add_reducer("on_ping_result", ProductType::unit());
                let mut parent = outbox_with_on_result();
                parent.set_case_conversion_policy(policy);
                parent.add_reducer("child_on_ping_result", ProductType::unit());
                let mut names = ExplicitNames::default();
                names.insert_function(callback, "child_on_ping_result");
                parent.add_explicit_names(names);
                parent.add_submodule("child", child.finish());
                let mut raw = parent.finish();
                for section in &mut raw.sections {
                    if let RawModuleDefV10Section::Outboxes(outboxes) = section {
                        outboxes[0].on_result_reducer = Some(callback.into());
                    }
                }
                let result: Result<ModuleDef> = raw.try_into();

                expect_error_matching!(result, ValidationError::OutboxOnResultMustBeLocal {
                    table,
                    reducer_name,
                } => {
                    assert_eq!(table, &expect_identifier(table_name));
                    assert_eq!(&**reducer_name, callback);
                    true
                });
            }
        }
    }

    #[test]
    fn outbox_on_result_uses_canonical_submodule_namespace_and_round_trips() {
        let mut child = outbox_with_on_result();
        let mut names = ExplicitNames::default();
        names.insert_table("PingOutbox", "WireOutbox");
        names.insert_function("on_ping_result", "ResultDone");
        child.add_explicit_names(names);

        let mut middle = RawModuleDefV10Builder::new();
        middle.add_submodule("innerMount", child.finish());
        let mut names = ExplicitNames::default();
        names.insert_namespace("innerMount", "InnerWire");
        middle.add_explicit_names(names);

        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("outerLib", middle.finish());
        let mut def: ModuleDef = root.finish().try_into().unwrap();

        for _ in 0..3 {
            let child = &def.submodules()["outer_lib"].submodules()["InnerWire"];
            let table = &child.tables[&expect_identifier("WireOutbox")];
            let outbox = table.outbox.as_ref().unwrap();
            let callback = outbox.on_result_reducer.as_ref().unwrap();
            assert_eq!(&**callback, "outer_lib.InnerWire.ResultDone");
            assert_eq!(
                def.reducer_by_name(callback).unwrap().1.visibility,
                FunctionVisibility::Private
            );
            assert_eq!(outbox.remote_reducer, ReducerName::for_test("receive_ping"));
            assert_eq!(&*table.accessor_name, "PingOutbox");

            let raw: RawModuleDefV10 = def.into();
            def = raw.try_into().expect("mounted outbox callback should round-trip");
        }
    }

    #[test]
    fn missing_scheduled_reducer() {
        let mut builder = RawModuleDefV10Builder::new();
        let schedule_at_type = builder.add_type::<ScheduleAt>();
        builder
            .build_table_with_new_type(
                "Deliveries",
                ProductType::from([
                    ("id", AlgebraicType::U64),
                    ("scheduled_at", schedule_at_type.clone()),
                    ("scheduled_id", AlgebraicType::U64),
                ]),
                true,
            )
            .with_auto_inc_primary_key(2)
            .with_index_no_accessor_name(btree(2), "scheduled_id_index")
            .with_type(TableType::System)
            .finish();

        builder.add_schedule("Deliveries", 1, "check_deliveries");
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::MissingScheduledFunction { schedule, function } => {
            &schedule[..] == "deliveries_sched" &&
                function == &expect_identifier("check_deliveries")
        });
    }

    #[test]
    fn incorrect_scheduled_reducer_args() {
        let mut builder = RawModuleDefV10Builder::new();
        let schedule_at_type = builder.add_type::<ScheduleAt>();
        let deliveries_product_type = builder
            .build_table_with_new_type(
                "Deliveries",
                ProductType::from([
                    ("id", AlgebraicType::U64),
                    ("scheduled_at", schedule_at_type.clone()),
                    ("scheduled_id", AlgebraicType::U64),
                ]),
                true,
            )
            .with_auto_inc_primary_key(2)
            .with_index_no_accessor_name(direct(2), "scheduled_id_idx")
            .with_type(TableType::System)
            .finish();

        builder.add_schedule("Deliveries", 1, "check_deliveries");
        builder.add_reducer("check_deliveries", ProductType::from([("a", AlgebraicType::U64)]));
        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::IncorrectScheduledFunctionParams { function_name, function_kind, expected, actual } => {
            &function_name[..] == "check_deliveries" &&
                *function_kind == FunctionKind::Reducer &&
                expected.0 == AlgebraicType::product([AlgebraicType::Ref(deliveries_product_type)]) &&
                actual.0 == ProductType::from([("a", AlgebraicType::U64)]).into()
        });
    }

    #[test]
    fn duplicate_reducer_names() {
        let mut builder = RawModuleDefV10Builder::new();

        builder.add_reducer("foo", [("i", AlgebraicType::I32)].into());
        builder.add_reducer("foo", [("name", AlgebraicType::String)].into());

        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::DuplicateFunctionName { name } => {
            &name[..] == "foo"
        });
    }

    #[test]
    fn duplicate_procedure_names() {
        let mut builder = RawModuleDefV10Builder::new();

        builder.add_procedure("foo", [("i", AlgebraicType::I32)].into(), AlgebraicType::unit());
        builder.add_procedure("foo", [("name", AlgebraicType::String)].into(), AlgebraicType::unit());

        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::DuplicateFunctionName { name } => {
            &name[..] == "foo"
        });
    }

    #[test]
    fn duplicate_procedure_and_reducer_name() {
        let mut builder = RawModuleDefV10Builder::new();

        builder.add_reducer("foo", [("i", AlgebraicType::I32)].into());
        builder.add_procedure("foo", [("i", AlgebraicType::I32)].into(), AlgebraicType::unit());

        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::DuplicateFunctionName { name } => {
            &name[..] == "foo"
        });
    }

    #[test]
    fn duplicate_http_handler_names() {
        let mut builder = RawModuleDefV10Builder::new();

        builder.add_http_handler("handle");
        builder.add_http_handler("handle");

        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::DuplicateHttpHandlerName { name } => {
            name == &expect_identifier("handle")
        });
    }

    #[test]
    fn http_routes_same_path_and_method() {
        let mut builder = RawModuleDefV10Builder::new();

        builder.add_http_handler("handle");
        builder.add_http_route("handle", MethodOrAny::Method(HttpMethod::Get), "/hook");
        builder.add_http_route("handle", MethodOrAny::Method(HttpMethod::Get), "/hook");

        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::DuplicateHttpRoute { path, method } => {
            path.as_ref() == "/hook" && *method == MethodOrAny::Method(HttpMethod::Get)
        });
    }

    #[test]
    fn http_routes_overlap_with_any() {
        let mut builder = RawModuleDefV10Builder::new();

        builder.add_http_handler("handle");
        builder.add_http_route("handle", MethodOrAny::Any, "/hook");
        builder.add_http_route("handle", MethodOrAny::Method(HttpMethod::Get), "/hook");

        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::DuplicateHttpRoute { path, method } => {
            path.as_ref() == "/hook" && *method == MethodOrAny::Method(HttpMethod::Get)
        });
    }

    #[test]
    fn http_routes_invalid_paths() {
        let mut builder = RawModuleDefV10Builder::new();

        builder.add_http_handler("handle");
        builder.add_http_route("handle", MethodOrAny::Any, "no-slash");
        for path in [
            "/Uppercase",
            "/caf\u{e9}",
            "/ampersand&",
            "/dollar$",
            "/plus+",
            "/comma,",
            "/colon:",
            "/semicolon;",
            "/equals=",
            "/question?",
            "/at@",
            "/hash#",
            "/space here",
            "/less<",
            "/greater>",
            "/left[",
            "/right]",
            "/left-brace{",
            "/right-brace}",
            "/pipe|",
            "/backslash\\",
            "/caret^",
            "/percent%",
        ] {
            builder.add_http_route("handle", MethodOrAny::Any, path);
        }

        let result: Result<ModuleDef> = builder.finish().try_into();

        if let Err(errs) = result {
            let mut paths = errs
                .iter()
                .filter_map(|err| match err {
                    ValidationError::InvalidHttpRoutePath { path } => Some(path.as_ref()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            paths.sort_unstable();

            let mut expected = vec![
                "no-slash",
                "/Uppercase",
                "/caf\u{e9}",
                "/ampersand&",
                "/dollar$",
                "/plus+",
                "/comma,",
                "/colon:",
                "/semicolon;",
                "/equals=",
                "/question?",
                "/at@",
                "/hash#",
                "/space here",
                "/less<",
                "/greater>",
                "/left[",
                "/right]",
                "/left-brace{",
                "/right-brace}",
                "/pipe|",
                "/backslash\\",
                "/caret^",
                "/percent%",
            ];
            expected.sort_unstable();

            assert_eq!(paths, expected);
        } else {
            panic!("expected invalid HTTP route path errors");
        }
    }

    #[test]
    fn http_routes_missing_handler() {
        let mut builder = RawModuleDefV10Builder::new();

        builder.add_http_route("missing", MethodOrAny::Any, "/hook");

        let result: Result<ModuleDef> = builder.finish().try_into();

        expect_error_matching!(result, ValidationError::MissingHttpHandler { handler } => {
            handler.as_ref() == "missing"
        });
    }

    #[test]
    fn reducer_and_http_handler_can_share_name() {
        let mut builder = RawModuleDefV10Builder::new();

        builder.add_reducer("handle", ProductType::unit());
        builder.add_http_handler("handle");

        let result: Result<ModuleDef> = builder.finish().try_into();

        assert!(result.is_ok());
    }

    fn make_case_conversion_builder() -> (RawModuleDefV10Builder, AlgebraicTypeRef) {
        let mut builder = RawModuleDefV10Builder::new();

        // Sum type: PascalCase variants → camelCase after conversion.
        let color_sum = AlgebraicType::simple_enum(["RedApple", "GreenApple", "YellowApple"].into_iter());
        let color_ref = builder.add_algebraic_type([], "FruitColor", color_sum, true);

        // Product type with scope: the scope segments and the unscoped name all become PascalCase.
        builder.add_algebraic_type(
            ["myLib".into(), "utils".into()],
            "metaInfo",
            AlgebraicType::product([("kind", AlgebraicType::U8)]),
            false,
        );

        // Table 1: "FruitBasket"
        //   [0] BasketId     PascalCase → "basket_id"
        //   [1] fruitName    camelCase  → "fruit_name"
        //   [2] ItemCount    PascalCase → "item_count"
        //   [3] color_label  snake_case → "color_label"
        builder
            .build_table_with_new_type(
                "FruitBasket",
                ProductType::from([
                    ("BasketId", AlgebraicType::U64),
                    ("fruitName", AlgebraicType::String),
                    ("ItemCount", AlgebraicType::U32),
                    ("color_label", color_ref.into()),
                ]),
                true,
            )
            .with_index(btree([0, 1]), "RawBasketLookup", "fruitNameIndex")
            .with_index(direct(2), "RawCountDirect", "ItemCount")
            .with_unique_constraint(ColId(2))
            .with_column_sequence(0)
            .finish();

        // Table 2: "deliveryRecord"
        //   [0] recordId    camelCase  → "record_id"
        //   [1] ScheduledAt PascalCase → "scheduled_at"
        //   [2] SeqId       PascalCase → "seq_id"
        let schedule_at_type = builder.add_type::<spacetimedb_lib::ScheduleAt>();

        let builder_type_ref = builder
            .build_table_with_new_type(
                "deliveryRecord",
                ProductType::from([
                    ("recordId", AlgebraicType::U64),
                    ("ScheduledAt", schedule_at_type),
                    ("SeqId", AlgebraicType::U64),
                ]),
                true,
            )
            .with_auto_inc_primary_key(2)
            .with_index(btree(2), "SeqIdIndex", "SeqId")
            .with_type(TableType::System)
            .finish();

        builder.add_reducer("doDelivery", ProductType::from([("a", builder_type_ref.into())]));
        builder.add_reducer("ProcessItem", ProductType::from([("b", AlgebraicType::U32)]));
        builder.add_schedule("deliveryRecord", 1, "doDelivery");

        (builder, color_ref)
    }

    /// Exhaustive test for case-conversion under the default [`CaseConversionPolicy::SnakeCase`].
    ///
    /// Rules under verification:
    ///
    /// | Entity          | Source style     | Canonical style           | Notes                          |
    /// |-----------------|------------------|---------------------------|--------------------------------|
    /// | Table name      | any              | snake_case                | raw name preserved as accessor |
    /// | Column name     | any              | snake_case                | raw name preserved as accessor |
    /// | Reducer name    | any              | snake_case                | —                              |
    /// | Type name       | any              | PascalCase                | scope segments too             |
    /// | Enum variant    | any              | camelCase                 | —                              |
    /// | Index name      | autogenerated    | `{tbl}_{cols}_idx_{algo}` | uses canonical table+col names |
    /// | Index accessor  | raw source_name  | **unchanged**             | no conversion applied          |
    /// | Constraint name | autogenerated    | `{tbl}_{cols}_key`        | uses canonical table+col names |
    /// | Sequence name   | autogenerated    | `{tbl}_{col}_seq`         | uses canonical table+col names |
    /// | Schedule name   | autogenerated    | `{tbl}_sched`             | uses canonical table name      |
    #[test]
    fn test_case_conversion_snake_case_policy() {
        use crate::def::*;
        use crate::identifier::Identifier;
        use itertools::Itertools;
        use spacetimedb_lib::db::raw_def::v10::CaseConversionPolicy;
        use spacetimedb_sats::AlgebraicType;

        let id = |s: &str| Identifier::for_test(s);

        let (builder, color_ref) = make_case_conversion_builder();
        let def: ModuleDef = builder.finish().try_into().unwrap();

        // Sanity: policy is SnakeCase by default.
        assert_eq!(CaseConversionPolicy::default(), CaseConversionPolicy::SnakeCase);

        // ═══════════════════════════════════════════════════════════════════════════
        // TABLE NAMES
        // ═══════════════════════════════════════════════════════════════════════════

        assert_eq!(def.tables.len(), 2);

        // "FruitBasket" → canonical "fruit_basket"
        let fruit_basket = id("fruit_basket");
        assert!(def.tables.contains_key(&fruit_basket), "table 'fruit_basket' not found");
        let fb = &def.tables[&fruit_basket];
        assert_eq!(fb.name, fruit_basket, "table canonical name");
        assert_eq!(
            &*fb.accessor_name, "FruitBasket",
            "table accessor_name must preserve raw source"
        );

        // "deliveryRecord" → canonical "delivery_record"
        let delivery_record = id("delivery_record");
        assert!(
            def.tables.contains_key(&delivery_record),
            "table 'delivery_record' not found"
        );
        let dr = &def.tables[&delivery_record];
        assert_eq!(dr.name, delivery_record, "table canonical name");
        assert_eq!(
            &*dr.accessor_name, "deliveryRecord",
            "table accessor_name must preserve raw source"
        );

        // ═══════════════════════════════════════════════════════════════════════════
        // COLUMN NAMES — FruitBasket
        // ═══════════════════════════════════════════════════════════════════════════

        assert_eq!(fb.columns.len(), 4);

        // [0] "BasketId" (PascalCase) → "basket_id"
        assert_eq!(fb.columns[0].name, id("basket_id"), "col 0 canonical");
        assert_eq!(&*fb.columns[0].accessor_name, "BasketId", "col 0 accessor");
        assert_eq!(fb.columns[0].ty, AlgebraicType::U64);

        // [1] "fruitName" (camelCase) → "fruit_name"
        assert_eq!(fb.columns[1].name, id("fruit_name"), "col 1 canonical");
        assert_eq!(&*fb.columns[1].accessor_name, "fruitName", "col 1 accessor");
        assert_eq!(fb.columns[1].ty, AlgebraicType::String);

        // [2] "ItemCount" (PascalCase) → "item_count"
        assert_eq!(fb.columns[2].name, id("item_count"), "col 2 canonical");
        assert_eq!(&*fb.columns[2].accessor_name, "ItemCount", "col 2 accessor");
        assert_eq!(fb.columns[2].ty, AlgebraicType::U32);

        // [3] "color_label" (already snake) → "color_label"
        assert_eq!(fb.columns[3].name, id("color_label"), "col 3 canonical");
        assert_eq!(&*fb.columns[3].accessor_name, "color_label", "col 3 accessor");

        // ═══════════════════════════════════════════════════════════════════════════
        // COLUMN NAMES — deliveryRecord
        // ═══════════════════════════════════════════════════════════════════════════

        assert_eq!(dr.columns.len(), 3);

        // [0] "recordId" (camelCase) → "record_id"
        assert_eq!(dr.columns[0].name, id("record_id"), "dr col 0 canonical");
        assert_eq!(&*dr.columns[0].accessor_name, "recordId", "dr col 0 accessor");

        // [1] "ScheduledAt" (PascalCase) → "scheduled_at"
        assert_eq!(dr.columns[1].name, id("scheduled_at"), "dr col 1 canonical");
        assert_eq!(&*dr.columns[1].accessor_name, "ScheduledAt", "dr col 1 accessor");

        // [2] "SeqId" (PascalCase) → "seq_id"
        assert_eq!(dr.columns[2].name, id("seq_id"), "dr col 2 canonical");
        assert_eq!(&*dr.columns[2].accessor_name, "SeqId", "dr col 2 accessor");

        // ═══════════════════════════════════════════════════════════════════════════
        // REDUCER NAMES
        // ═══════════════════════════════════════════════════════════════════════════

        // "doDelivery" (camelCase) → "do_delivery"
        let do_delivery = id("do_delivery");
        assert!(
            def.reducers.contains_key(&do_delivery),
            "reducer 'do_delivery' not found"
        );
        assert_eq!(def.reducers[&do_delivery].name.local(), &do_delivery);

        // "ProcessItem" (PascalCase) → "process_item"
        let process_item = id("process_item");
        assert!(
            def.reducers.contains_key(&process_item),
            "reducer 'process_item' not found"
        );
        assert_eq!(def.reducers[&process_item].name.local(), &process_item);

        // ═══════════════════════════════════════════════════════════════════════════
        // TYPE NAMES — PascalCase, including each scope segment
        // ═══════════════════════════════════════════════════════════════════════════

        // "FruitColor" (already Pascal) → "FruitColor"
        assert!(
            def.types.contains_key(&expect_type_name("FruitColor")),
            "type 'FruitColor' not found"
        );

        // "metaInfo" (lower-camel unscoped) → "MetaInfo"; scope "myLib","utils" → "MyLib","Utils"
        assert!(
            def.types.contains_key(&expect_type_name("MyLib::Utils::MetaInfo")),
            "type 'MyLib::Utils::MetaInfo' not found"
        );

        // Anonymous table types keep the raw source name as-is.
        assert!(def.types.contains_key(&expect_type_name("FruitBasket")));
        assert!(
            def.types.contains_key(&expect_type_name("deliveryRecord"))
                || def.types.contains_key(&expect_type_name("DeliveryRecord")),
            "anonymous type for deliveryRecord not found"
        );

        // ═══════════════════════════════════════════════════════════════════════════
        // ENUM VARIANT NAMES — camelCase
        // ═══════════════════════════════════════════════════════════════════════════

        // "RedApple" → "redApple", "GreenApple" → "greenApple", "YellowApple" → "yellowApple"
        let expected_color_sum = AlgebraicType::simple_enum(["redApple", "greenApple", "yellowApple"].into_iter());
        assert_eq!(
            def.typespace.get(color_ref),
            Some(&expected_color_sum),
            "enum variants should be camelCase"
        );

        // ═══════════════════════════════════════════════════════════════════════════
        // INDEX NAMES — autogenerated from canonical table + canonical column names
        // ═══════════════════════════════════════════════════════════════════════════
        //
        // "FruitBasket" → "fruit_basket"; cols [0]="basket_id" [1]="fruit_name" [2]="item_count"
        //   btree([0,1]) → "fruit_basket_basket_id_fruit_name_idx_btree"
        //   direct(2)    → "fruit_basket_item_count_idx_direct"
        //
        // accessor_name = raw source_name passed to with_index(), never converted.

        assert_eq!(fb.indexes.len(), 2);

        let fb_indexes = fb.indexes.values().sorted_by_key(|i| &i.name).collect::<Vec<_>>();

        // btree([0,1]) sorts first alphabetically
        assert_eq!(
            fb_indexes[0].name,
            "fruit_basket_basket_id_fruit_name_idx_btree".into(),
            "btree index name uses canonical table and col names"
        );
        assert_eq!(
            fb_indexes[0].accessor_name,
            Some(id("fruitNameIndex")),
            "btree index accessor_name is the raw source_name, never converted"
        );
        assert_eq!(
            fb_indexes[0].source_name,
            "RawBasketLookup".into(),
            "sourcename == autogenerated name in V10"
        );

        // direct(2) sorts second
        assert_eq!(
            fb_indexes[1].name,
            "fruit_basket_item_count_idx_direct".into(),
            "direct index name uses canonical table and col names"
        );
        assert_eq!(
            fb_indexes[1].accessor_name,
            Some(id("ItemCount")),
            "direct index accessor_name is the raw source_name, never converted"
        );
        assert_eq!(fb_indexes[1].source_name, "RawCountDirect".into(),);
        // ═══════════════════════════════════════════════════════════════════════════
        // CONSTRAINT NAMES — autogenerated from canonical table + canonical col name
        // ═══════════════════════════════════════════════════════════════════════════
        //
        // unique on FruitBasket col [2] "ItemCount" → "item_count"
        //   → "fruit_basket_item_count_key"

        assert_eq!(fb.constraints.len(), 1);
        let (constraint_key, constraint) = fb.constraints.iter().next().unwrap();
        assert_eq!(
            &**constraint_key, "fruit_basket_item_count_key",
            "constraint name uses canonical table and col names"
        );
        assert_eq!(
            constraint.data,
            ConstraintData::Unique(UniqueConstraintData {
                columns: ColId(2).into()
            }),
        );

        // ═══════════════════════════════════════════════════════════════════════════
        // SEQUENCE NAMES — autogenerated from canonical table + canonical col name
        // ═══════════════════════════════════════════════════════════════════════════
        //
        // sequence on FruitBasket col [0] "BasketId" → "basket_id"
        //   → "fruit_basket_basket_id_seq"

        assert_eq!(fb.sequences.len(), 1);
        let (seq_key, _seq) = fb.sequences.iter().next().unwrap();
        assert_eq!(
            &**seq_key, "fruit_basket_basket_id_seq",
            "sequence name uses canonical table and col names"
        );

        // ═══════════════════════════════════════════════════════════════════════════
        // SCHEDULE NAMES — autogenerated from canonical table name
        // ═══════════════════════════════════════════════════════════════════════════
        //
        // "deliveryRecord" → "delivery_record" → "delivery_record_sched"

        let schedule = dr.schedule.as_ref().expect("deliveryRecord should have a schedule");
        assert_eq!(
            &*schedule.name, "delivery_record_sched",
            "schedule name uses canonical table name"
        );
        assert_eq!(
            schedule.function_name, do_delivery,
            "schedule function_name is the canonical reducer name"
        );
        assert_eq!(schedule.at_column, 1.into());
        assert_eq!(schedule.function_kind, FunctionKind::Reducer);
    }

    /// Tests that explicit name overrides bypass case-conversion policy,
    /// using the same schema as [`test_case_conversion_snake_case_policy`].
    ///
    /// Three overrides are applied on top of that schema:
    ///
    /// | Source name         | Kind     | Explicit canonical |
    /// |---------------------|----------|--------------------|
    /// | `"FruitBasket"`     | table    | `"FB"`             |
    /// | `"doDelivery"`      | function | `"Deliver"`        |
    /// | `"RawBasketLookup"` | index    | `"fb_lookuP"`      |
    ///
    /// Everything else is left to the default `SnakeCase` policy,
    /// proving overrides are scoped only to what was explicitly mapped.
    #[test]
    fn test_explicit_name_overrides() {
        use crate::def::*;
        use spacetimedb_lib::db::raw_def::v10::ExplicitNames;

        let id = |s: &str| Identifier::for_test(s);

        let (mut builder, _color_ref) = make_case_conversion_builder();

        let mut explicit = ExplicitNames::default();
        explicit.insert_table("FruitBasket", "FB"); // bypasses → "fruit_basket"
        explicit.insert_function("doDelivery", "Deliver"); // bypasses → "do_delivery"
        explicit.insert_index("RawBasketLookup", "fb_lookuP"); // bypasses autogenerated name
        builder.add_explicit_names(explicit);

        let def: ModuleDef = builder.finish().try_into().unwrap();

        // ═══════════════════════════════════════════════════════════════════════════
        // TABLE — explicit "FB" replaces policy-derived "fruit_basket"
        // ═══════════════════════════════════════════════════════════════════════════

        assert_eq!(def.tables.len(), 2);

        let fb_ident = id("FB");
        assert!(def.tables.contains_key(&fb_ident), "table 'FB' not found");
        assert!(
            !def.tables.contains_key(&id("fruit_basket")),
            "'fruit_basket' must not exist when overridden"
        );

        let fb = &def.tables[&fb_ident];
        assert_eq!(fb.name, fb_ident, "canonical name is the explicit value");
        assert_eq!(&*fb.accessor_name, "FruitBasket", "accessor_name preserves raw source");

        // Non-overridden table still follows SnakeCase.
        let delivery_record = id("delivery_record");
        assert!(def.tables.contains_key(&delivery_record));
        let dr = &def.tables[&delivery_record];
        assert_eq!(&*dr.accessor_name, "deliveryRecord");

        // ═══════════════════════════════════════════════════════════════════════════
        // COLUMNS — no explicit override; SnakeCase still applies
        // ═══════════════════════════════════════════════════════════════════════════

        assert_eq!(fb.columns[0].name, id("basket_id"), "col 0: SnakeCase unchanged");
        assert_eq!(fb.columns[1].name, id("fruit_name"), "col 1: SnakeCase unchanged");
        assert_eq!(fb.columns[2].name, id("item_count"), "col 2: SnakeCase unchanged");
        assert_eq!(fb.columns[3].name, id("color_label"), "col 3: SnakeCase unchanged");

        // ═══════════════════════════════════════════════════════════════════════════
        // INDEXES — one explicitly overridden, one not
        // ═══════════════════════════════════════════════════════════════════════════

        assert_eq!(fb.indexes.len(), 2);

        // "RawBasketLookup" → explicit "fb_lookuP"
        let idx_explicit = fb
            .indexes
            .values()
            .find(|i| i.accessor_name == Some(id("fruitNameIndex")))
            .expect("index with accessor 'RawBasketLookup' not found");
        assert_eq!(
            idx_explicit.name,
            "fb_lookuP".into(),
            "explicit index name used verbatim"
        );
        assert_eq!(
            idx_explicit.accessor_name,
            Some(id("fruitNameIndex")),
            "accessor_name preserves raw source"
        );
        //
        // Non-overridden index on deliveryRecord still uses policy-derived table name.
        let dr_index = dr.indexes.values().next().unwrap();
        assert_eq!(dr_index.name, "delivery_record_seq_id_idx_btree".into());

        // ═══════════════════════════════════════════════════════════════════════════
        // AUTOGENERATED NAMES — all derived from explicit canonical table name "FB"
        // ═══════════════════════════════════════════════════════════════════════════

        // constraint: col [2] "ItemCount" → "item_count" under table "FB"
        //   → "FB_item_count_key"  (not "fruit_basket_item_count_key")
        assert_eq!(fb.constraints.len(), 1);
        let (constraint_key, constraint) = fb.constraints.iter().next().unwrap();
        assert_eq!(
            &**constraint_key, "FB_item_count_key",
            "constraint autogenerated from explicit canonical table name"
        );
        assert_eq!(
            constraint.data,
            ConstraintData::Unique(UniqueConstraintData {
                columns: ColId(2).into()
            }),
        );

        // sequence: col [0] "BasketId" → "basket_id" under table "FB"
        //   → "FB_basket_id_seq"  (not "fruit_basket_basket_id_seq")
        assert_eq!(fb.sequences.len(), 1);
        let (seq_key, _) = fb.sequences.iter().next().unwrap();
        assert_eq!(
            &**seq_key, "FB_basket_id_seq",
            "sequence autogenerated from explicit canonical table name"
        );

        // ═══════════════════════════════════════════════════════════════════════════
        // REDUCER — explicit "Deliver" replaces policy-derived "do_delivery"
        // ═══════════════════════════════════════════════════════════════════════════

        let deliver_ident = id("Deliver");
        assert!(def.reducers.contains_key(&deliver_ident), "reducer 'Deliver' not found");
        assert!(
            !def.reducers.contains_key(&id("do_delivery")),
            "'do_delivery' must not exist when overridden"
        );
        assert_eq!(def.reducers[&deliver_ident].name.local(), &deliver_ident);

        // Non-overridden reducer still follows SnakeCase.
        assert!(def.reducers.contains_key(&id("process_item")));
        assert!(!def.reducers.contains_key(&id("ProcessItem")));

        // ═══════════════════════════════════════════════════════════════════════════
        // SCHEDULE — function_name resolves to the explicit canonical reducer name
        // ═══════════════════════════════════════════════════════════════════════════

        let schedule = dr.schedule.as_ref().expect("deliveryRecord should have a schedule");
        assert_eq!(&*schedule.name, "delivery_record_sched");
        assert_eq!(
            schedule.function_name, deliver_ident,
            "schedule function_name uses the explicit canonical reducer name"
        );
        assert_eq!(schedule.at_column, 1.into());
        assert_eq!(schedule.function_kind, FunctionKind::Reducer);
    }

    #[test]
    fn test_child_defs_use_explicit_view_name() {
        use spacetimedb_lib::db::raw_def::v10::ExplicitNames;

        let id = |s: &str| Identifier::for_test(s);

        let mut builder = RawModuleDefV10Builder::new();
        let return_type_ref = builder.add_algebraic_type(
            [],
            "Person",
            AlgebraicType::product([("PersonId", AlgebraicType::U64)]),
            true,
        );
        builder.add_view(
            "PersonAtLevel2",
            0,
            true,
            true,
            ProductType::from([("Level", AlgebraicType::U32)]),
            AlgebraicType::array(AlgebraicType::Ref(return_type_ref)),
        );

        let mut explicit = ExplicitNames::default();
        explicit.insert_function("PersonAtLevel2", "Level2Person");
        builder.add_explicit_names(explicit);

        let def: ModuleDef = builder.finish().try_into().unwrap();
        let view = def
            .view("Level2Person")
            .expect("view should use explicit canonical name");

        assert_eq!(view.name, id("Level2Person"));
        assert_eq!(view.accessor_name, id("PersonAtLevel2"));
        assert_eq!(view.return_columns[0].view_name, id("Level2Person"));
        assert_eq!(view.param_columns[0].view_name, id("Level2Person"));
    }

    #[test]
    fn view_primary_key_with_params_is_rejected() {
        let mut builder = RawModuleDefV10Builder::new();
        let return_type_ref =
            builder.add_algebraic_type([], "Person", AlgebraicType::product([("id", AlgebraicType::U64)]), true);
        builder.add_view(
            "person_by_id",
            0,
            true,
            true,
            ProductType::from([("id", AlgebraicType::U64)]),
            AlgebraicType::array(AlgebraicType::Ref(return_type_ref)),
        );
        builder.add_view_primary_key("person_by_id", ["id"]);

        let result: Result<ModuleDef> = builder.finish().try_into();
        expect_error_matching!(result, ValidationError::ViewPrimaryKeyWithParams { view } => {
            view == &RawIdentifier::from("person_by_id")
        });
    }

    #[test]
    fn view_float_param_is_rejected() {
        let mut builder = RawModuleDefV10Builder::new();
        let return_type_ref =
            builder.add_algebraic_type([], "Person", AlgebraicType::product([("id", AlgebraicType::U64)]), true);
        builder.add_view(
            "people_near",
            0,
            true,
            true,
            ProductType::from([("x", AlgebraicType::F64)]),
            AlgebraicType::array(AlgebraicType::Ref(return_type_ref)),
        );

        let result: Result<ModuleDef> = builder.finish().try_into();
        expect_error_matching!(result, ValidationError::ViewFloatParam { view, param } => {
            view == &RawIdentifier::from("people_near") && param == &RawIdentifier::from("x")
        });
    }

    #[test]
    fn query_view_with_params_has_no_primary_key() {
        let mut builder = RawModuleDefV10Builder::new();
        let person_ref = builder
            .build_table_with_new_type("person", ProductType::from([("id", AlgebraicType::U64)]), true)
            .with_unique_constraint(ColId(0))
            .with_primary_key(0)
            .with_index_no_accessor_name(btree(0), "person_id")
            .finish();
        let query_type = AlgebraicType::product([(QUERY_VIEW_RETURN_TAG, AlgebraicType::Ref(person_ref))]);
        builder.add_view("all_people", 0, true, true, ProductType::unit(), query_type.clone());
        builder.add_view(
            "person_by_id",
            1,
            true,
            true,
            ProductType::from([("id", AlgebraicType::U64)]),
            query_type,
        );

        let def: ModuleDef = builder.finish().try_into().unwrap();
        assert_eq!(def.view("all_people").unwrap().primary_key, Some(ColId(0)));
        assert_eq!(def.view("person_by_id").unwrap().primary_key, None);
    }

    fn hit_row() -> ProductType {
        ProductType::from([("target", AlgebraicType::U64), ("amount", AlgebraicType::U32)])
    }

    fn query_of(row_ref: AlgebraicTypeRef) -> AlgebraicType {
        AlgebraicType::product([(QUERY_VIEW_RETURN_TAG, AlgebraicType::Ref(row_ref))])
    }

    fn is_event_view(def: &ModuleDef, view: &str) -> bool {
        def.view(view).expect("view should exist").is_event
    }

    #[test]
    fn query_view_over_event_table_is_event_view() {
        let mut builder = RawModuleDefV10Builder::new();
        let hit_ref = builder
            .build_table_with_new_type("hit", hit_row(), true)
            .with_event(true)
            .finish();
        builder.add_view("hits", 0, true, true, ProductType::unit(), query_of(hit_ref));
        builder.add_view(
            "hits_on",
            1,
            true,
            true,
            ProductType::from([("target", AlgebraicType::U64)]),
            query_of(hit_ref),
        );

        let def: ModuleDef = builder.finish().try_into().unwrap();
        assert!(is_event_view(&def, "hits"));
        assert!(
            is_event_view(&def, "hits_on"),
            "view arguments don't prevent an event view"
        );
    }

    #[test]
    fn query_view_over_ordinary_table_is_not_event_view() {
        let mut builder = RawModuleDefV10Builder::new();
        let counter_ref = builder.build_table_with_new_type("counter", hit_row(), true).finish();
        builder.add_view("counters", 0, true, true, ProductType::unit(), query_of(counter_ref));

        let def: ModuleDef = builder.finish().try_into().unwrap();
        assert!(!is_event_view(&def, "counters"));
    }

    #[test]
    fn function_view_over_event_table_is_not_event_view() {
        let mut builder = RawModuleDefV10Builder::new();
        let hit_ref = builder
            .build_table_with_new_type("hit", hit_row(), true)
            .with_event(true)
            .finish();
        builder.add_view(
            "hits_vec",
            0,
            true,
            true,
            ProductType::unit(),
            AlgebraicType::array(AlgebraicType::Ref(hit_ref)),
        );
        builder.add_view(
            "hit_opt",
            1,
            true,
            true,
            ProductType::unit(),
            AlgebraicType::option(AlgebraicType::Ref(hit_ref)),
        );

        let def: ModuleDef = builder.finish().try_into().unwrap();
        assert!(!is_event_view(&def, "hits_vec"));
        assert!(!is_event_view(&def, "hit_opt"));
    }

    #[test]
    fn row_type_shared_with_ordinary_table_is_not_event_view() {
        let mut builder = RawModuleDefV10Builder::new();
        let hit_ref = builder
            .build_table_with_new_type("hit", hit_row(), true)
            .with_event(true)
            .finish();
        builder.build_table("hit_log", hit_ref).finish();
        builder.add_view("hits", 0, true, true, ProductType::unit(), query_of(hit_ref));

        let def: ModuleDef = builder.finish().try_into().unwrap();
        assert!(!is_event_view(&def, "hits"));
    }

    #[test]
    fn row_type_shared_by_two_event_tables_is_event_view() {
        let mut builder = RawModuleDefV10Builder::new();
        let hit_ref = builder
            .build_table_with_new_type("hit", hit_row(), true)
            .with_event(true)
            .finish();
        builder.build_table("crit", hit_ref).with_event(true).finish();
        builder.add_view("hits", 0, true, true, ProductType::unit(), query_of(hit_ref));

        let def: ModuleDef = builder.finish().try_into().unwrap();
        assert!(is_event_view(&def, "hits"));
    }

    #[test]
    fn event_tables_count_only_in_the_views_own_module() {
        let mut child = RawModuleDefV10Builder::new();
        let child_hit_ref = child
            .build_table_with_new_type("hit", hit_row(), true)
            .with_event(true)
            .finish();
        child.add_view("hits", 0, true, true, ProductType::unit(), query_of(child_hit_ref));

        // Same row shape as the submodule's event table, but no table in the root.
        let mut root = RawModuleDefV10Builder::new();
        let root_hit_ref = root.add_algebraic_type([], "Hit", AlgebraicType::from(hit_row()), true);
        root.add_view("mid_hits", 0, true, true, ProductType::unit(), query_of(root_hit_ref));
        root.add_submodule("mid", child.finish());

        let def: ModuleDef = root.finish().try_into().unwrap();
        assert!(!is_event_view(&def, "mid_hits"));
        let mid = &def.submodules()[&expect_identifier("mid")];
        assert!(is_event_view(mid, "hits"));
    }

    #[test]
    fn namespace_exactly_63_chars_is_ok() {
        let namespace = "a".repeat(63);
        let raw = RawModuleDefV10 {
            sections: vec![RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace,
                module: RawModuleDefV10::default(),
            }])],
        };
        let result: Result<ModuleDef> = raw.try_into();
        assert!(result.is_ok(), "63-char namespace should be valid");
    }

    #[test]
    fn namespace_64_chars_is_rejected() {
        let namespace = "a".repeat(64);
        let raw = RawModuleDefV10 {
            sections: vec![RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: namespace.clone(),
                module: RawModuleDefV10::default(),
            }])],
        };
        let expected_ns = RawIdentifier::from(namespace.clone());
        let result: Result<ModuleDef> = raw.try_into();
        expect_error_matching!(result, ValidationError::NamespaceTooLong { namespace: ns, len } => {
            ns == &expected_ns && len == &64usize
        });
    }

    fn make_module_with_lifecycle(lifecycle: Lifecycle) -> RawModuleDefV10 {
        let mut b = RawModuleDefV10Builder::new();
        b.add_lifecycle_reducer(lifecycle, "lifecycle_fn", ProductType::unit());
        b.finish()
    }

    #[test]
    fn lifecycle_in_submodule_is_rejected() {
        let raw = RawModuleDefV10 {
            sections: vec![RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "auth".to_string(),
                module: make_module_with_lifecycle(Lifecycle::Init),
            }])],
        };

        let result: Result<ModuleDef> = raw.try_into();
        expect_error_matching!(result, ValidationError::LifecycleInSubmodule { lifecycle, namespace } => {
            lifecycle == &Lifecycle::Init && namespace == "auth"
        });
    }

    #[test]
    fn lifecycle_in_root_with_submodule_is_ok() {
        // Root declares Init; the submodule has no lifecycle — this is valid.
        let consumer_raw = make_module_with_lifecycle(Lifecycle::Init);
        let mut sections = consumer_raw.sections;
        sections.push(RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
            namespace: "auth".to_string(),
            module: RawModuleDefV10::default(),
        }]));

        let result: Result<ModuleDef> = RawModuleDefV10 { sections }.try_into();
        assert!(
            result.is_ok(),
            "lifecycle in root with a lifecycle-free submodule should be valid"
        );
    }

    #[test]
    fn lifecycle_in_nested_submodule_is_rejected() {
        // Root uses auth as submodule; auth uses baz as submodule; baz declares a lifecycle. Should be rejected.
        let auth = RawModuleDefV10 {
            sections: vec![RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "baz".to_string(),
                module: make_module_with_lifecycle(Lifecycle::Init),
            }])],
        };

        let raw = RawModuleDefV10 {
            sections: vec![RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "auth".to_string(),
                module: auth,
            }])],
        };

        let result: Result<ModuleDef> = raw.try_into();
        expect_error_matching!(result, ValidationError::LifecycleInSubmodule { lifecycle, namespace } => {
            lifecycle == &Lifecycle::Init && namespace == "baz"
        });
    }
}

#[cfg(test)]
mod environment_tests {
    use super::*;

    fn declared(name: &str) -> RawModuleDefV10 {
        RawModuleDefV10 {
            sections: vec![RawModuleDefV10Section::Environment(vec![
                RawEnvironmentDeclarationV10 {
                    name: name.into(),
                    ty: RawEnvVarTypeV10::String,
                    optional: true,
                },
            ])],
        }
    }

    #[test]
    fn environment_schema_round_trip_preserves_exact_keys() {
        let module = validate(declared("Mixed_CASE")).unwrap();
        assert!(module.environment().get("Mixed_CASE").is_some());
        assert!(module.environment().get("mixed_case").is_none());
        let raw: RawModuleDefV10 = module.into();
        assert!(validate(raw).unwrap().environment().get("Mixed_CASE").is_some());
        assert_eq!(
            spacetimedb_lib::bsatn::to_vec(&RawModuleDefV10Section::Environment(vec![])).unwrap(),
            vec![15, 0, 0, 0, 0]
        );
    }

    #[test]
    fn environment_rejects_ambiguous_sections_and_nested_declarations() {
        let nested = RawModuleDefV10 {
            sections: vec![RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "outer".into(),
                module: RawModuleDefV10 {
                    sections: vec![RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                        namespace: "inner".into(),
                        module: declared("SECRET"),
                    }])],
                },
            }])],
        };
        assert!(validate(nested)
            .unwrap_err()
            .into_iter()
            .any(|error| matches!(error, ValidationError::EnvironmentInSubmodule { .. })));
        let empty = RawModuleDefV10 {
            sections: vec![RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "allowed".into(),
                module: RawModuleDefV10 {
                    sections: vec![RawModuleDefV10Section::Environment(vec![])],
                },
            }])],
        };
        assert!(validate(empty).is_ok());
        assert!(validate(declared("INVALID-NAME")).is_err());
    }
}

#[cfg(test)]
mod cache_policy_tests {
    use crate::def::ModuleDef;
    use crate::error::ValidationError;
    use crate::schema::{Schema, TableSchema};
    use spacetimedb_data_structures::expect_error_matching;
    use spacetimedb_lib::db::raw_def::v10::*;
    use spacetimedb_lib::db::raw_def::v9::hash;
    use spacetimedb_lib::{AlgebraicType, ProductType};
    use spacetimedb_primitives::TableId;

    fn table(policy: TableCachePolicy) -> RawModuleDefV10 {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type("items", ProductType::from([("id", AlgebraicType::U64)]), true)
            .finish();
        builder.add_table_cache_policy("items", policy);
        builder.finish()
    }

    #[test]
    fn cache_policy_flows_to_schema_and_survives_round_trip() {
        for policy in [
            TableCachePolicy::RequiredInMemory,
            TableCachePolicy::RequiredOnDisk,
            TableCachePolicy::NoRequirement,
        ] {
            let raw = table(policy);
            assert_eq!(
                raw.clone().table_cache_policies().count(),
                usize::from(policy != TableCachePolicy::RequiredInMemory)
            );
            let def: ModuleDef = raw.try_into().unwrap();
            let schema = TableSchema::from_module_def(&def, def.table("items").unwrap(), (), TableId::SENTINEL);
            assert_eq!(schema.cache_policy, policy);
            let raw: RawModuleDefV10 = def.into();
            let def: ModuleDef = raw.try_into().unwrap();
            assert_eq!(def.table("items").unwrap().cache_policy, policy);
        }
    }

    #[test]
    fn cache_policy_uses_source_name_inside_submodules() {
        let mut child = table(TableCachePolicy::RequiredOnDisk);
        let mut names = ExplicitNames::default();
        names.insert_table("items", "canonical_items");
        child.sections.push(RawModuleDefV10Section::ExplicitNames(names));
        let mut parent = RawModuleDefV10Builder::new();
        parent.add_submodule("auth", child);
        let def: ModuleDef = parent.finish().try_into().unwrap();
        let raw: RawModuleDefV10 = def.into();
        let def: ModuleDef = raw.try_into().unwrap();
        let (_, _, table) = def.all_tables_with_prefix().into_iter().next().unwrap();
        assert_eq!(table.cache_policy, TableCachePolicy::RequiredOnDisk);
    }

    #[test]
    fn disk_and_object_tables_reject_non_btree_indexes() {
        for policy in [TableCachePolicy::RequiredOnDisk, TableCachePolicy::NoRequirement] {
            let mut builder = RawModuleDefV10Builder::new();
            builder
                .build_table_with_new_type("items", ProductType::from([("id", AlgebraicType::U64)]), true)
                .with_index_no_accessor_name(hash(0), "items_id_hash")
                .finish();
            builder.add_table_cache_policy("items", policy);
            let result = ModuleDef::try_from(builder.finish());
            expect_error_matching!(result, ValidationError::CachePolicyRequiresBTree { .. });
        }
    }

    #[test]
    fn existing_table_cache_policy_changes_are_planned() {
        let policies = [
            TableCachePolicy::RequiredInMemory,
            TableCachePolicy::RequiredOnDisk,
            TableCachePolicy::NoRequirement,
        ];
        for old_policy in policies {
            let old: ModuleDef = table(old_policy).try_into().unwrap();
            for new_policy in policies {
                let new: ModuleDef = table(new_policy).try_into().unwrap();
                let plan = crate::auto_migrate::ponder_auto_migrate(&old, &new).unwrap();
                assert_eq!(
                    plan.steps
                        .iter()
                        .any(|step| matches!(step, crate::auto_migrate::AutoMigrateStep::ChangeCachePolicy(_))),
                    old_policy != new_policy
                );
            }
        }
    }
}
