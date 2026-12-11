import type { ParamsObj } from '../lib/reducers.ts';
import type { ReducerSchema } from '../lib/reducer_schema.ts';
import type { ViewReturnRow, ViewReturnTypeBuilder } from '../server/views.ts';
import {
  FunctionSchema,
  FunctionGroup,
  Schema,
  type FunctionKind,
  type ModuleSchemaExports,
  type SchemaEntries,
} from '../schema/module.ts';
import {
  ModuleContext,
  tableToSchema,
  type TableToSchema,
} from '../lib/schema.ts';
import { table, type CoerceRow, type UntypedTableDef } from '../lib/table.ts';
import type { TableSchema, UntypedTableSchema } from '../lib/table_schema.ts';
import {
  ArrayBuilder,
  OptionBuilder,
  RowBuilder,
  type TypeBuilder,
} from '../lib/type_builders.ts';
import { makeQueryBuilder, type QueryBuilder } from '../lib/query.ts';
import type { NestAccessors, SnakeCase } from '../lib/type_util.ts';
import { toSnakeCase } from '../lib/util.ts';
import type { DbConnectionConfig } from './db_connection_impl.ts';
import { DbConnectionImpl } from './db_connection_impl.ts';
import { DbConnectionBuilder as Builder } from './db_connection_builder.ts';
import { SubscriptionBuilderImpl } from './subscription_builder_impl.ts';
import {
  reducerSchema,
  reducersToSchema,
  type ReducersToSchema,
  type UntypedReducerDef,
} from './reducers.ts';
import {
  procedureSchema,
  type ProcedureDef,
  type UntypedProcedureDef,
} from './procedures.ts';
import { convertToAccessorMap, type ConvertToAccessorMap } from './schema.ts';
import { _MINIMUM_CLI_VERSION } from './version.ts';
import type { RemoteModule, UntypedRemoteModule } from './spacetime_module.ts';

// The SDK consumes the same module schema at runtime and at the type level.
type AnyFunction = FunctionSchema<any, any, any, any>;
// What `collect` may assume about a function schema it has not inspected.
type UntypedFunction = FunctionSchema<
  FunctionKind,
  ParamsObj,
  TypeBuilder<any, any> | undefined,
  { readonly name?: string }
>;
type ModuleEntries<Module> = Module extends { default: Schema<infer E, any> }
  ? E
  : never;
type ChildModule<E> = E extends { module: infer Module } ? Module : E;
// Infer in parameter position to combine a union of entry records.
type UnionToIntersection<U> = (
  U extends unknown ? (x: U) => void : never
) extends (x: infer I) => void
  ? I
  : {};
// Flatten exported functions and export groups into named entries.
type FunctionEntries<Module> = UnionToIntersection<
  {
    [K in keyof Module & string]: Module[K] extends FunctionGroup<infer E>
      ? E
      : Module[K] extends AnyFunction
        ? Record<K, Module[K]>
        : {};
  }[keyof Module & string]
>;
type ViewRow<D> =
  D extends FunctionSchema<'view' | 'anonymousView', any, infer R, any>
    ? ViewReturnRow<Extract<R, ViewReturnTypeBuilder>>
    : never;
type ViewTable<K extends string, D> = TableToSchema<
  K,
  TableSchema<CoerceRow<ViewRow<D>>, readonly []>
>;
// Collect tables and views using dotted accessor paths, including submodules.
// `string extends keyof ModuleEntries<Module>` is true only when the entries
// have a wide `string` index signature, i.e. the schema type was not inferred
// precisely (e.g. a plain ModuleSchemaExports). That yields `never`, which
// createClient rejects instead of producing an untyped client.
type ModuleTables<
  Module,
  AccessorPrefix extends string = '',
> = string extends keyof ModuleEntries<Module>
  ? never
  : UnionToIntersection<
      {
        [K in keyof ModuleEntries<Module> &
          string]: ModuleEntries<Module>[K] extends UntypedTableSchema
          ? {
              [A in `${AccessorPrefix}${K}`]: TableToSchema<
                A,
                ModuleEntries<Module>[K]
              >;
            }
          : ModuleTables<
              ChildModule<ModuleEntries<Module>[K]>,
              `${AccessorPrefix}${K}.`
            >;
      }[keyof ModuleEntries<Module> & string]
    > & {
      [K in keyof FunctionEntries<Module> &
        string as FunctionEntries<Module>[K] extends FunctionSchema<
        'view' | 'anonymousView',
        any,
        any,
        any
      >
        ? `${AccessorPrefix}${K}`
        : never]: ViewTable<
        `${AccessorPrefix}${K}`,
        FunctionEntries<Module>[K]
      >;
    };
// True when the module's schema opts out of snake_case conversion.
type KeepsAccessorCase<Module> = Module extends {
  default: Schema<any, infer O>;
}
  ? O extends { CASE_CONVERSION_POLICY: { tag: 'None' } }
    ? true
    : false
  : false;
// Wire/namespace name rule: an explicit `name` option wins, otherwise the
// accessor key, snake_cased unless the schema's policy is `None`. Mirrors the
// runtime `canonical()` in `collect()`.
type ExplicitOrDefaultName<Named, K extends string, Module> = Named extends {
  name: infer N extends string;
}
  ? N
  : KeepsAccessorCase<Module> extends true
    ? K
    : SnakeCase<K>;
type WireName<
  K extends string,
  D extends AnyFunction,
  Module,
> = ExplicitOrDefaultName<D['options'], K, Module>;
type NamespaceName<E, K extends string, Module> = ExplicitOrDefaultName<
  E,
  K,
  Module
>;
// Use the same descriptor types as runtime schema conversion.
type FunctionDescriptor<
  Kind extends 'reducer' | 'procedure',
  Name extends string,
  Params extends ParamsObj,
  Return,
  Accessor extends string,
> = Kind extends 'procedure'
  ? ProcedureDef<Name, Params, Extract<Return, TypeBuilder<any, any>>, Accessor>
  : ReducersToSchema<
      readonly [ReducerSchema<Name, Params, Accessor>]
    >['reducers'][number];

// Collect function descriptors; client accessor and server wire prefixes can differ.
// Uses the same wide-index-signature check as ModuleTables.
type ModuleFunctions<
  Module,
  Kind extends 'reducer' | 'procedure',
  AccessorPrefix extends string = '',
  WirePrefix extends string = '',
> = string extends keyof ModuleEntries<Module>
  ? never
  :
      | {
          [K in keyof FunctionEntries<Module> &
            string]: FunctionEntries<Module>[K] extends FunctionSchema<
            Kind,
            infer Args,
            infer Ret,
            any
          >
            ? FunctionDescriptor<
                Kind,
                `${WirePrefix}${WireName<K, FunctionEntries<Module>[K], Module>}`,
                Args,
                Ret,
                `${AccessorPrefix}${K}`
              >
            : never;
        }[keyof FunctionEntries<Module> & string]
      | {
          [K in keyof ModuleEntries<Module> &
            string]: ModuleEntries<Module>[K] extends UntypedTableSchema
            ? never
            : ModuleFunctions<
                ChildModule<ModuleEntries<Module>[K]>,
                Kind,
                `${AccessorPrefix}${K}.`,
                `${WirePrefix}${NamespaceName<ModuleEntries<Module>[K], K, Module>}.`
              >;
        }[keyof ModuleEntries<Module> & string];

// Alias entries for targets in T. An alias reads the same value as its target,
// so a table reached through an alias keeps the target's `accessorName`.
type TableAliases<T, AliasMap extends Record<string, string>> = {
  /** @deprecated Use the canonical table accessor instead. This alias will be removed in the next major version. */
  readonly [K in Exclude<keyof AliasMap, keyof T>]: AliasMap[K] extends keyof T
    ? T[AliasMap[K]]
    : never;
};
type WithAliases<T, AliasMap extends Record<string, string>> = T &
  TableAliases<T, AliasMap>;

export type RemoteModuleOfSchema<
  Module,
  AliasMap extends Record<string, string> = {},
> = RemoteModule<
  {
    tables: WithAliases<
      Extract<ModuleTables<Module>, Record<string, UntypedTableDef>>,
      AliasMap
    >;
  },
  { reducers: readonly ModuleFunctions<Module, 'reducer'>[] },
  { procedures: readonly ModuleFunctions<Module, 'procedure'>[] }
> & { viewsWithArgs: readonly string[] };

type AccessorMap<T extends { accessorName: string }> = NestAccessors<
  ConvertToAccessorMap<readonly T[]>
>;

export type ClientConnection<
  Module,
  AliasMap extends Record<string, string> = {},
> = DbConnectionImpl<RemoteModuleOfSchema<Module, AliasMap>>;

export interface Client<Module, AliasMap extends Record<string, string> = {}> {
  DbConnection: typeof DbConnectionImpl<
    RemoteModuleOfSchema<Module, AliasMap>
  > & {
    /** Creates a new connection builder to configure and connect to the remote SpacetimeDB instance. */
    builder(): Builder<ClientConnection<Module, AliasMap>>;
  };
  DbConnectionBuilder: typeof Builder<ClientConnection<Module, AliasMap>>;
  SubscriptionBuilder: typeof SubscriptionBuilderImpl<
    RemoteModuleOfSchema<Module, AliasMap>
  >;
  tables: Readonly<
    WithAliases<
      NestAccessors<QueryBuilder<RemoteModuleOfSchema<Module, AliasMap>>>,
      AliasMap
    >
  >;
  reducers: AccessorMap<ModuleFunctions<Module, 'reducer'>>;
  procedures: AccessorMap<ModuleFunctions<Module, 'procedure'>>;
}

// Every function kind, checked against `FunctionKind` so a new kind is a
// compile error here until it is handled.
const FUNCTION_KINDS: Record<FunctionKind, true> = {
  reducer: true,
  procedure: true,
  view: true,
  anonymousView: true,
};

function looksLikeFunctionSchema(value: unknown): boolean {
  return (
    typeof value === 'object' &&
    value !== null &&
    'kind' in value &&
    typeof value.kind === 'string' &&
    Object.hasOwn(FUNCTION_KINDS, value.kind) &&
    'schema' in value &&
    'params' in value &&
    'returnType' in value &&
    'options' in value
  );
}

/** Copy `value` and add a property for each alias that reads its target. */
function withAliases<
  T extends Record<string, unknown>,
  AliasMap extends Record<string, string>,
>(
  value: T,
  aliases: AliasMap | undefined,
  enumerable: boolean
): WithAliases<T, AliasMap> {
  const result: object = Object.create(Object.getPrototypeOf(value));
  Object.defineProperties(result, Object.getOwnPropertyDescriptors(value));
  for (const [alias, target] of Object.entries(aliases ?? {})) {
    if (!(target in value))
      throw new TypeError(`Unknown table alias target: ${target}`);
    if (!(alias in result))
      Object.defineProperty(result, alias, {
        enumerable,
        get: () => value[target],
      });
  }
  // `defineProperty` in a loop is invisible to the type checker. The tests
  // check this type against the object for aliases, targets and collisions.
  return result as WithAliases<T, AliasMap>;
}

/** Turn dotted accessor paths into the same nested API used by connections. */
function nest<T extends Record<string, unknown>>(flat: T): NestAccessors<T> {
  const result: Record<string, unknown> = Object.create(null);
  const namespaces = new Map<string, Record<string, unknown>>();
  for (const [path, value] of Object.entries(flat)) {
    const dot = path.lastIndexOf('.');
    let target = result;
    let prefix = '';
    for (const part of dot < 0 ? [] : path.slice(0, dot).split('.')) {
      prefix += `${part}.`;
      let namespace = namespaces.get(prefix);
      if (!namespace) {
        if (part in target)
          throw new TypeError(`Duplicate client accessor: ${prefix}`);
        const created: Record<string, unknown> = Object.create(null);
        namespaces.set(prefix, created);
        target[part] = created;
        namespace = created;
      }
      target = namespace;
    }
    const key = path.slice(dot + 1);
    if (key in target)
      throw new TypeError(`Duplicate client accessor: ${path}`);
    target[key] = value;
  }
  // Splitting keys on dots is invisible to the type checker. The tests check
  // `NestAccessors` against this function's output.
  return result as NestAccessors<T>;
}

/** Construct the client API from body-free module schemas. */
export function createClient<
  const M extends ModuleSchemaExports,
  const AliasMap extends Record<string, string> = {},
>(
  // `[X] extends [never]` (tuple-wrapped to avoid distributing over `never`)
  // detects an imprecise schema; intersecting with `never` makes the argument
  // unassignable, giving a compile error instead of a loosely typed client.
  moduleSchema: M & ([ModuleTables<M>] extends [never] ? never : unknown),
  options: { cliVersion?: string; tableAliases?: AliasMap } = {}
): Client<M, AliasMap> {
  type Remote = RemoteModuleOfSchema<M, AliasMap>;
  const tableDefs: Record<string, UntypedTableDef> = Object.create(null);
  const reducerDefs: UntypedReducerDef[] = [];
  const procedureDefs: UntypedProcedureDef[] = [];
  const viewsWithArgs: string[] = [];
  const active = new Set<Schema<SchemaEntries>>();
  function collect(
    module: ModuleSchemaExports,
    accessorPrefix = '',
    canonicalPrefix = ''
  ) {
    const schema = module.default;
    if (!(schema instanceof Schema))
      throw new TypeError('Expected a module with a schema default export');
    if (active.has(schema)) throw new TypeError('Cyclic module schemas');
    active.add(schema);
    const ctx = new ModuleContext();
    const canonical = (name: string) =>
      schema.options.CASE_CONVERSION_POLICY?.tag === 'None'
        ? name
        : toSnakeCase(name);
    const registerTable = (
      accessor: string,
      tableSchema: UntypedTableSchema
    ) => {
      const def = tableToSchema(
        accessor,
        tableSchema,
        tableSchema.tableDef(ctx, accessor)
      );
      def.sourceName =
        canonicalPrefix + (tableSchema.tableName ?? canonical(accessor));
      def.accessorName = accessorPrefix + accessor;
      if (def.accessorName in tableDefs)
        throw new TypeError(`Duplicate table: ${def.accessorName}`);
      tableDefs[def.accessorName] = def;
    };
    for (const [accessor, entry] of Object.entries(schema.entries)) {
      if ('rowType' in entry) registerTable(accessor, entry);
      else {
        const child = 'module' in entry ? entry.module : entry;
        const name = 'module' in entry ? entry.name : canonical(accessor);
        collect(
          child,
          `${accessorPrefix}${accessor}.`,
          `${canonicalPrefix}${name}.`
        );
      }
    }
    const functionEntries = Object.entries(module).flatMap(
      ([name, value]): [string, unknown][] => {
        if (value instanceof FunctionGroup) {
          if (value.schema !== schema)
            throw new TypeError(
              `Function group ${name} belongs to another schema`
            );
          return Object.entries(value.exports);
        }
        return [[name, value]];
      }
    );
    const names = new Set<string>();
    for (const [accessor, value] of functionEntries) {
      if (!(value instanceof FunctionSchema)) {
        // A function schema from another copy of the SDK fails instanceof;
        // skipping it would silently drop the function from the client.
        if (looksLikeFunctionSchema(value))
          throw new TypeError(
            `Export ${accessor} looks like a function schema from another copy of the SDK`
          );
        continue;
      }
      const fn: UntypedFunction = value;
      if (fn.schema !== schema)
        throw new TypeError(`Function ${accessor} belongs to another schema`);
      if (names.has(accessor))
        throw new TypeError(`Duplicate function: ${accessor}`);
      names.add(accessor);
      const wireName =
        canonicalPrefix + (fn.options.name ?? canonical(accessor));
      const accessorName = accessorPrefix + accessor;
      switch (fn.kind) {
        case 'reducer': {
          const descriptor = reducerSchema(wireName, fn.params, accessorName);
          reducerDefs.push(...reducersToSchema([descriptor]).reducers);
          break;
        }
        case 'procedure': {
          if (!fn.returnType)
            throw new TypeError(`Procedure ${accessor} has no return type`);
          procedureDefs.push(
            procedureSchema(wireName, fn.params, fn.returnType, accessorName)
          );
          break;
        }
        case 'view':
        case 'anonymousView': {
          const builder = fn.returnType;
          const row =
            builder instanceof ArrayBuilder
              ? builder.element
              : builder instanceof OptionBuilder
                ? builder.value
                : undefined;
          if (!(row instanceof RowBuilder))
            throw new TypeError(
              `View ${accessor} must return an array or optional row`
            );
          registerTable(
            accessor,
            table(
              { name: fn.options.name ?? canonical(accessor), public: true },
              row
            )
          );
          if (Object.keys(fn.params).length) viewsWithArgs.push(wireName);
          break;
        }
        default:
          // A compile error here means a `FunctionKind` has no case above.
          fn.kind satisfies never;
          throw new TypeError(`Function ${accessor} has an unknown kind`);
      }
    }
    active.delete(schema);
  }
  collect(moduleSchema);
  const untyped: UntypedRemoteModule = {
    // Aliases are not enumerable, so code that walks the tables sees each
    // table once.
    tables: withAliases(tableDefs, options.tableAliases, false),
    reducers: reducerDefs,
    procedures: procedureDefs,
    versionInfo: {
      cliVersion: options.cliVersion ?? _MINIMUM_CLI_VERSION.toString(),
    },
    viewsWithArgs,
  };
  // The one place this function asserts a type. `collect` walks the schema
  // values, `Remote` is computed from the schema type, and the type checker
  // cannot relate a loop to a mapped type. Everything below is checked against
  // `Remote`, and the tests check `Remote` against the object.
  const module = untyped as Remote;
  class SubscriptionBuilder extends SubscriptionBuilderImpl<Remote> {}
  class DbConnection extends DbConnectionImpl<Remote> {
    constructor(config: DbConnectionConfig<Remote>) {
      super(config);
      this.db = withAliases(this.db, options.tableAliases, true);
    }
    static builder(): DbConnectionBuilder {
      return new DbConnectionBuilder(
        module,
        config => new DbConnection(config)
      );
    }
    /** Creates a new subscription builder to configure a subscription to the remote SpacetimeDB instance. */
    override subscriptionBuilder = (): SubscriptionBuilder =>
      new SubscriptionBuilder(this);
  }
  class DbConnectionBuilder extends Builder<DbConnectionImpl<Remote>> {}
  return {
    DbConnection,
    DbConnectionBuilder,
    SubscriptionBuilder,
    tables: Object.freeze(
      withAliases(nest(makeQueryBuilder(module)), options.tableAliases, true)
    ),
    reducers: nest(convertToAccessorMap(module.reducers)),
    procedures: nest(convertToAccessorMap(module.procedures)),
  };
}
