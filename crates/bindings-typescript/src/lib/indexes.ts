import type { RowType, table, UntypedTableDef } from './table.ts';
import type { ColumnMetadata, IndexTypes } from './type_builders.ts';
import type { CollapseTuple, Prettify } from './type_util.ts';
import type { Identity } from './identity.ts';
import { Range } from '../server/range.ts';
import type { ColumnIsUnique } from './constraints.ts';

/**
 * Index helper type used *inside* {@link table} to enforce that only
 * existing column names are referenced.
 */
export type IndexOpts<AllowedCol extends string> = {
  accessor: string;
  name?: string | undefined;
} & (
  | { algorithm: 'btree'; columns: readonly AllowedCol[] }
  | { algorithm: 'hash'; columns: readonly AllowedCol[] }
  | { algorithm: 'direct'; column: AllowedCol }
);

/**
 * An untyped representation of an index definition.
 */
export type UntypedIndex<AllowedCol extends string> = {
  name: string;
  unique?: boolean;
  algorithm: 'btree' | 'direct' | 'hash';
  columns: readonly AllowedCol[];
};

/**
 * A helper type to extract the column names from an index definition.
 */
export type IndexColumns<I extends IndexOpts<any>> = I extends {
  columns: readonly string[];
}
  ? readonly [...I['columns']]
  : I extends { column: infer Name extends string }
    ? readonly [Name]
    : never;

/**
 * A type representing the indexes defined on a table.
 */
export type Indexes<
  TableDef extends UntypedTableDef,
  I extends Record<string, UntypedIndex<keyof TableDef['columns'] & string>>,
> = {
  [k in keyof I]: Index<TableDef, I[k]>;
};

/**
 * Check whether every column in an index is a primary key column.
 */
type AllColumnsPrimaryKey<
  TableDef extends UntypedTableDef,
  Columns extends readonly string[],
> = Columns extends readonly [
  infer Head extends keyof TableDef['columns'] & string,
  ...infer Tail extends readonly string[],
]
  ? TableDef['columns'][Head]['columnMetadata'] extends { isPrimaryKey: true }
    ? AllColumnsPrimaryKey<TableDef, Tail>
    : false
  : true;

/**
 * A type representing a database index,
 * which can either be unique or filter for a single value or range of values.
 * Unique indexes on primary key columns additionally support `update`.
 */
export type Index<
  TableDef extends UntypedTableDef,
  I extends UntypedIndex<keyof TableDef['columns'] & string>,
> = I['unique'] extends true
  ? AllColumnsPrimaryKey<TableDef, I['columns']> extends true
    ? UniqueIndex<TableDef, I> & {
        update(row: Prettify<RowType<TableDef>>): Prettify<RowType<TableDef>>;
      }
    : UniqueIndex<TableDef, I>
  : I['algorithm'] extends 'hash'
    ? PointIndex<TableDef, I>
    : RangedIndex<TableDef, I>;

/**
 * A type representing a collection of read-only indexes defined on a table.
 */
export type ReadonlyIndexes<
  TableDef extends UntypedTableDef,
  I extends Record<string, UntypedIndex<keyof TableDef['columns'] & string>>,
> = {
  [k in keyof I]: ReadonlyIndex<TableDef, I[k]>;
};

/**
 * A type representing a read-only database index,
 * which can be either unique, pointed, or ranged.
 * This type only exposes read-only operations.
 */
export type ReadonlyIndex<
  TableDef extends UntypedTableDef,
  I extends UntypedIndex<keyof TableDef['columns'] & string>,
> = I['unique'] extends true
  ? ReadonlyUniqueIndex<TableDef, I>
  : I['algorithm'] extends 'hash'
    ? ReadonlyPointIndex<TableDef, I>
    : ReadonlyRangedIndex<TableDef, I>;

/**
 * A type representing a read-only unique index on a database table.
 */
export type ReadonlyUniqueIndex<
  TableDef extends UntypedTableDef,
  I extends UntypedIndex<keyof TableDef['columns'] & string>,
> = {
  find(colVal: IndexVal<TableDef, I>): RowType<TableDef> | null;
};

/**
 * A type representing a unique index on a database table.
 * Unique indexes enforce that the indexed columns contain unique values.
 */
export interface UniqueIndex<
  TableDef extends UntypedTableDef,
  I extends UntypedIndex<keyof TableDef['columns'] & string>,
> extends ReadonlyUniqueIndex<TableDef, I> {
  delete(colVal: IndexVal<TableDef, I>): boolean;
  /**
   * Updates the row whose values in the indexed columns match those of `row`,
   * or inserts `row` if there is no such row.
   *
   * Returns the row as stored, with any auto-increment placeholders replaced
   * by their generated values. A placeholder gets a newly generated value even
   * when a row is updated, so to keep an existing row's generated values, pass
   * them in `row`.
   *
   * If `row` has a different primary key than the row it replaces, clients see
   * the change as a delete and an insert rather than as an update.
   *
   * Throws if `row` would violate a constraint, in which case the table is
   * left unchanged.
   */
  upsert(row: Prettify<RowType<TableDef>>): Prettify<RowType<TableDef>>;
}

/**
 * A type representing a read-only point index on a database table.
 */
export interface ReadonlyPointIndex<
  TableDef extends UntypedTableDef,
  I extends UntypedIndex<keyof TableDef['columns'] & string>,
> {
  filter(
    point: IndexVal<TableDef, I>
  ): IteratorObject<Prettify<RowType<TableDef>>, undefined>;
}

/**
 * A type representing a point index on a database table.
 * Point indexes allow for exact match queries on the indexed columns.
 */
export interface PointIndex<
  TableDef extends UntypedTableDef,
  I extends UntypedIndex<keyof TableDef['columns'] & string>,
> extends ReadonlyPointIndex<TableDef, I> {
  delete(point: IndexVal<TableDef, I>): number;
}

/**
 * A type representing a read-only ranged index on a database table.
 */
export interface ReadonlyRangedIndex<
  TableDef extends UntypedTableDef,
  I extends UntypedIndex<keyof TableDef['columns'] & string>,
> {
  filter(
    range: IndexScanRangeBounds<TableDef, I>
  ): IteratorObject<Prettify<RowType<TableDef>>, undefined>;
}

/**
 * A type representing a ranged index on a database table.
 * Ranged indexes allow for range queries on the indexed columns.
 */
export interface RangedIndex<
  TableDef extends UntypedTableDef,
  I extends UntypedIndex<keyof TableDef['columns'] & string>,
> extends ReadonlyRangedIndex<TableDef, I> {
  delete(range: IndexScanRangeBounds<TableDef, I>): number;
}

/**
 * A helper type to extract the value type of an index based on the table definition and index definition.
 * This type constructs a tuple of the types of the columns that make up the index.
 */
export type IndexVal<
  TableDef extends UntypedTableDef,
  I extends UntypedIndex<keyof TableDef['columns'] & string>,
> = CollapseTuple<_IndexVal<TableDef, I['columns']>>;

/**
 * A helper type to extract the types of the columns that make up an index.
 */
type _IndexVal<
  TableDef extends UntypedTableDef,
  Columns extends readonly string[],
> = Columns extends readonly [
  infer Head extends string,
  ...infer Tail extends readonly string[],
]
  ? [
      UnbrandedIdentity<TableDef['columns'][Head]['typeBuilder']['type']>,
      ..._IndexVal<TableDef, Tail>,
    ]
  : [];

/**
 * A column type with a receiver identity's module brand removed; other types
 * pass through. Index keys and query comparisons use it, so they take a plain
 * `Identity` where a column holds a receiver's typed identity. A lookup makes
 * no claim about which module an identity belongs to, so a reducer or view can
 * check `ctx.sender` against such a column; rows keep the type.
 */
export type UnbrandedIdentity<T> = T extends Identity ? Identity : T;

/**
 * A helper type to define the bounds for scanning an index.
 * This type allows for specifying exact values or ranges for each column in the index.
 * It supports omitting trailing columns if the index is multi-column.
 */
export type IndexScanRangeBounds<
  TableDef extends UntypedTableDef,
  I extends UntypedIndex<keyof TableDef['columns'] & string>,
> = _IndexScanRangeBounds<_IndexVal<TableDef, I['columns']>>;

/**
 * A helper type to define the bounds for scanning an index.
 * This type allows for specifying exact values or ranges for each column in the index.
 * It supports omitting trailing columns if the index is multi-column.
 * This version only allows omitting the array if the index is single-column to avoid ambiguity.
 */
type _IndexScanRangeBounds<Columns extends readonly any[]> = Columns extends [
  infer Term,
]
  ? Term | Range<Term>
  : _IndexScanRangeBoundsCase<Columns>;

/**
 * A helper type to define the bounds for scanning an index.
 * This type allows for specifying exact values or ranges for each column in the index.
 * It supports omitting trailing columns if the index is multi-column.
 */
type _IndexScanRangeBoundsCase<Columns extends readonly any[]> =
  Columns extends [...infer Prefix, infer Term]
    ? readonly [...Prefix, Term | Range<Term>] | _IndexScanRangeBounds<Prefix>
    : never;

/**
 * A helper type representing a column index definition.
 */
export type ColumnIndex<
  Name extends string,
  M extends ColumnMetadata<any>,
> = Prettify<
  {
    name: Name;
    unique: ColumnIsUnique<M>;
    columns: readonly [Name];
    algorithm: 'btree' | 'direct' | 'hash';
  } & (M extends {
    indexType: infer I extends NonNullable<IndexTypes>;
  }
    ? { algorithm: I }
    : ColumnIsUnique<M> extends true
      ? { algorithm: 'btree' }
      : never)
>;
