import type { ParamsObj } from '../lib/reducers.ts';
import type { ReducerSchema } from '../lib/reducer_schema.ts';
import type { ViewReturnRow, ViewReturnTypeBuilder } from '../server/views.ts';
import {
  FunctionSchema,
  FunctionGroup,
  Schema,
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
} from './reducers.ts';
import { procedureSchema, type ProcedureDef } from './procedures.ts';
import type { ConvertToAccessorMap } from './schema.ts';
import { _MINIMUM_CLI_VERSION } from './version.ts';
import type { RemoteModule, UntypedRemoteModule } from './spacetime_module.ts';

// The SDK consumes the same module schema at runtime and at the type level.
type AnyFunction = FunctionSchema<any, any, any, any>;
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

// Alias entries for targets in T. `Rewrite` re-labels each table's accessorName
// with the alias (connection tables); otherwise the target is reused as is.
type TableAliases<
  T,
  AliasMap extends Record<string, string>,
  Rewrite extends boolean = true,
> = {
  /** @deprecated Use the canonical table accessor instead. This alias will be removed in the next major version. */
  readonly [K in Exclude<keyof AliasMap, keyof T>]: AliasMap[K] extends keyof T
    ? Rewrite extends true
      ? Omit<T[AliasMap[K]], 'accessorName'> & { readonly accessorName: K }
      : T[AliasMap[K]]
    : never;
};

export type RemoteModuleOfSchema<
  Module,
  AliasMap extends Record<string, string> = {},
> = RemoteModule<
  {
    tables: Extract<ModuleTables<Module>, Record<string, UntypedTableDef>> &
      TableAliases<ModuleTables<Module>, AliasMap>;
  },
  { reducers: readonly ModuleFunctions<Module, 'reducer'>[] },
  { procedures: readonly ModuleFunctions<Module, 'procedure'>[] }
> & { viewsWithArgs: readonly string[] };

type AccessorMap<T extends { accessorName: string }> = NestAccessors<
  ConvertToAccessorMap<readonly T[]>
>;

type WithAliases<T, AliasMap extends Record<string, string>> = T &
  TableAliases<T, AliasMap, false>;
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
  tables: WithAliases<
    NestAccessors<QueryBuilder<RemoteModuleOfSchema<Module>>>,
    AliasMap
  >;
  reducers: AccessorMap<ModuleFunctions<Module, 'reducer'>>;
  procedures: AccessorMap<ModuleFunctions<Module, 'procedure'>>;
}

function looksLikeFunctionSchema(value: unknown): boolean {
  if (typeof value !== 'object' || value === null) return false;
  const v = value as Record<string, unknown>;
  return (
    (v.kind === 'reducer' || v.kind === 'procedure' || v.kind === 'view') &&
    'schema' in v &&
    'params' in v &&
    'returnType' in v &&
    'options' in v
  );
}

function withAliases<T extends object>(
  value: T,
  aliases: Record<string, string>
): T {
  const result = Object.create(Object.getPrototypeOf(value));
  Object.defineProperties(result, Object.getOwnPropertyDescriptors(value));
  for (const [alias, target] of Object.entries(aliases)) {
    if (!(target in value))
      throw new TypeError(`Unknown table alias target: ${target}`);
    if (!(alias in result))
      Object.defineProperty(result, alias, {
        enumerable: true,
        get: () => (value as Record<string, unknown>)[target],
      });
  }
  return result;
}

/** Turn dotted accessor paths into the same nested API used by connections. */
function nest<T extends Record<string, unknown>>(flat: T): NestAccessors<T> {
  const result: Record<string, unknown> = Object.create(null);
  for (const [path, value] of Object.entries(flat)) {
    const parts = path.split('.');
    let target = result;
    for (const part of parts.slice(0, -1)) {
      target = (target[part] ??= Object.create(null)) as Record<
        string,
        unknown
      >;
    }
    const key = parts.at(-1)!;
    if (key in target)
      throw new TypeError(`Duplicate client accessor: ${path}`);
    target[key] = value;
  }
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
  const remote: UntypedRemoteModule & {
    reducers: UntypedRemoteModule['reducers'][number][];
    procedures: UntypedRemoteModule['procedures'][number][];
    viewsWithArgs: string[];
  } = {
    tables: Object.create(null),
    reducers: [],
    procedures: [],
    versionInfo: {
      cliVersion: options.cliVersion ?? _MINIMUM_CLI_VERSION.toString(),
    },
    viewsWithArgs: [],
  };
  const active = new Set<Schema<any>>();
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
      if (def.accessorName in remote.tables)
        throw new TypeError(`Duplicate table: ${def.accessorName}`);
      remote.tables[def.accessorName] = def;
    };
    for (const [accessor, entry] of Object.entries(
      schema.entries as SchemaEntries
    )) {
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
      if (value.schema !== schema)
        throw new TypeError(`Function ${accessor} belongs to another schema`);
      if (names.has(accessor))
        throw new TypeError(`Duplicate function: ${accessor}`);
      names.add(accessor);
      const wireName =
        canonicalPrefix + (value.options.name ?? canonical(accessor));
      const accessorName = accessorPrefix + accessor;
      if (value.kind === 'reducer') {
        const descriptor = reducerSchema(wireName, value.params, accessorName);
        remote.reducers.push(...reducersToSchema([descriptor]).reducers);
      } else if (value.kind === 'procedure') {
        remote.procedures.push(
          procedureSchema(
            wireName,
            value.params,
            value.returnType,
            accessorName
          )
        );
      } else {
        const builder = value.returnType;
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
            { name: value.options.name ?? canonical(accessor), public: true },
            row
          )
        );
        if (Object.keys(value.params).length)
          remote.viewsWithArgs.push(wireName);
      }
    }
    active.delete(schema);
  }
  collect(moduleSchema);
  const module: UntypedRemoteModule = remote;
  class SubscriptionBuilder extends SubscriptionBuilderImpl<typeof module> {}
  class DbConnection extends DbConnectionImpl<typeof module> {
    constructor(config: DbConnectionConfig<typeof module>) {
      super(config);
      this.db = withAliases(this.db, options.tableAliases ?? {});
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
  class DbConnectionBuilder extends Builder<DbConnection> {}
  const tables = Object.freeze(
    withAliases(nest(makeQueryBuilder(module)), options.tableAliases ?? {})
  );
  const reducers = nest(
    Object.fromEntries(module.reducers.map(r => [r.accessorName, r]))
  );
  const procedures = nest(
    Object.fromEntries(module.procedures.map(p => [p.accessorName, p]))
  );
  return {
    DbConnection,
    DbConnectionBuilder,
    SubscriptionBuilder,
    tables,
    reducers,
    procedures,
  } as unknown as Client<M, AliasMap>;
}
