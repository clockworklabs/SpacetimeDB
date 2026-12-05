import type { ParamsObj } from '../lib/reducers.ts';
import {
  ModuleContext,
  tablesToSchema,
  type TablesToSchema,
  type UntypedSchemaDef,
} from '../lib/schema.ts';
import type { UntypedTableSchema } from '../lib/table_schema.ts';

class Tables<S extends UntypedSchemaDef> {
  constructor(readonly schemaType: S) {}
}

/**
 * Creates a schema from table definitions
 * @param handles - Array of table handles created by table() function
 * @returns ColumnBuilder representing the complete database schema
 * @example
 * ```ts
 * const spacetimedb = schema({
 *   user: table({}, userType),
 *   post: table({}, postType)
 * });
 * ```
 */
export function schema<const H extends Record<string, UntypedTableSchema>>(
  tables: H
): Tables<TablesToSchema<H>> {
  const ctx = new ModuleContext();

  return new Tables(tablesToSchema(ctx, tables));
}

/**
 * Marks a table as a view with args, so the query builder exposes it as a
 * function that takes those args. Used by generated bindings.
 */
export function withViewParams<
  const T extends UntypedTableSchema,
  const Params extends ParamsObj,
>(
  table: T,
  params: Params
): Omit<T, 'viewParams'> & { readonly viewParams: Params } {
  return { ...table, viewParams: params };
}

type HasAccessor = { accessorName: PropertyKey };

export type ConvertToAccessorMap<TableDefs extends readonly HasAccessor[]> = {
  [Tbl in TableDefs[number] as Tbl['accessorName']]: Tbl;
};

export function convertToAccessorMap<T extends readonly HasAccessor[]>(
  arr: T
): ConvertToAccessorMap<T> {
  return Object.fromEntries(
    arr.map(v => [v.accessorName, v])
  ) as ConvertToAccessorMap<T>;
}
