import type { EnvironmentFor } from '../lib/environment.ts';
import {
  AlgebraicType,
  ProductType,
  type AlgebraicTypeVariants,
  type Deserializer,
  type Serializer,
} from '../lib/algebraic_type.ts';
import type { Identity } from '../lib/identity.ts';
import type { OptionAlgebraicType } from '../lib/option.ts';
import type { ParamsObj } from '../lib/reducers.ts';
import { type UntypedSchemaDef } from '../lib/schema.ts';
import {
  ArrayBuilder,
  OptionBuilder,
  QueryReturnBuilder,
  RowBuilder,
  type ColumnBuilder,
  type ColumnMetadata,
  type Infer,
  type InferSpacetimeTypeOfTypeBuilder,
  type InferTypeOfRow,
  type RowObj,
  type TypeBuilder,
} from '../lib/type_builders.ts';
import type { IsUnion } from '../lib/type_util.ts';
import { bsatnBaseSize, toPascalCase } from '../lib/util.ts';
import type { NonEventSchema, ReadonlyDbView } from './db_view.ts';
import {
  getQueryTableDef,
  isRowTypedQuery,
  type QueryBuilder,
  type RowTypedQuery,
} from './query.ts';
import {
  exportContext,
  registerExport,
  type ModuleExport,
  type SchemaInner,
} from './schema.ts';

export type ViewExport<ViewFn> = ViewFn & ModuleExport;

export function makeViewExport<
  S extends UntypedSchemaDef,
  Params extends ParamsObj,
  Ret extends ViewReturnTypeBuilder,
  F extends ViewFn<S, Params, Ret>,
>(
  ctx: SchemaInner,
  opts: ViewOpts,
  params: Params,
  ret: Ret,
  fn: F
): ViewExport<F> {
  const viewExport =
    // @ts-expect-error typescript incorrectly says Function#bind requires an argument.
    fn.bind() as ViewExport<F>;
  viewExport[exportContext] = ctx;
  viewExport[registerExport] = (ctx, exportName) => {
    registerView(ctx, opts, exportName, params, ret, fn);
  };
  return viewExport;
}

export function makeAnonViewExport<
  S extends UntypedSchemaDef,
  Params extends ParamsObj,
  Ret extends ViewReturnTypeBuilder,
  F extends AnonymousViewFn<S, Params, Ret>,
>(
  ctx: SchemaInner,
  opts: ViewOpts,
  params: Params,
  ret: Ret,
  fn: F
): ViewExport<F> {
  const viewExport =
    // @ts-expect-error typescript incorrectly says Function#bind requires an argument.
    fn.bind() as ViewExport<F>;
  viewExport[exportContext] = ctx;
  viewExport[registerExport] = (ctx, exportName) => {
    registerAnonymousView(ctx, opts, exportName, params, ret, fn);
  };
  return viewExport;
}

// `FromSchema` is the schema of `from`: a `t.query(...)` view's also has event tables.
export type ViewCtx<
  S extends UntypedSchemaDef,
  FromSchema extends UntypedSchemaDef = NonEventSchema<S>,
> = Readonly<{
  sender: Identity;
  db: ReadonlyDbView<S>;
  env: EnvironmentFor<S>;
  from: QueryBuilder<FromSchema>;
}>;

export type AnonymousViewCtx<
  S extends UntypedSchemaDef,
  FromSchema extends UntypedSchemaDef = NonEventSchema<S>,
> = Readonly<{
  db: ReadonlyDbView<S>;
  env: EnvironmentFor<S>;
  from: QueryBuilder<FromSchema>;
}>;

export type ViewOpts = {
  name?: string;
  public: true;
};

type FlattenedArray<T> = T extends readonly (infer E)[] ? E : never;

// Compile-time mirror of `viewReturnRow` below. Views currently return either
// `array(row(...))` or `option(row(...))`; this extracts the row object type
// from those builders so we can inspect column metadata at the type level.
// Non-row returns collapse to `never`, which makes the primary-key validation
// below a no-op for unsupported shapes.
type ViewReturnRow<Ret extends ViewReturnTypeBuilder> =
  Ret extends ArrayBuilder<infer Element>
    ? Element extends RowBuilder<infer Row>
      ? Row
      : never
    : Ret extends OptionBuilder<infer Value>
      ? Value extends RowBuilder<infer Row>
        ? Row
        : never
      : never;

// Produces a union of the returned row's column names marked with
// `.primaryKey()`. For example, `{ id: t.u32().primaryKey(), name: t.string() }`
// becomes `"id"`, while two marked columns becomes `"id" | "name"`.
type PrimaryKeyColumnNames<Row extends RowObj> = {
  [K in keyof Row & string]: Row[K] extends ColumnBuilder<any, any, infer M>
    ? M extends { isPrimaryKey: true }
      ? K
      : never
    : never;
}[keyof Row & string];

// In generic code, row keys may widen from literal names like "id" | "name"
// to plain `string`. That means "unknown column name", not "multiple primary
// keys", so avoid a false-positive type error and rely on the runtime check.
type HasMultiplePrimaryKeys<Row extends RowObj> =
  string extends PrimaryKeyColumnNames<Row>
    ? false
    : IsUnion<PrimaryKeyColumnNames<Row>>;

type MultiplePrimaryKeyColumns<Ret extends ViewReturnTypeBuilder> =
  PrimaryKeyColumnNames<ViewReturnRow<Ret>>;

type ERROR_view_return_type_can_have_at_most_one_primaryKey<
  Columns extends string,
> = {
  _primaryKeyColumns: Columns;
  _fix: 'Remove primaryKey() from all but one column on the returned row type';
};

// Used as a rest parameter type on `Schema.view` and `Schema.anonymousView`.
// Valid return builders produce `[]`, so callers pass no extra arguments. If
// the returned row has multiple `.primaryKey()` columns, this becomes a
// one-element tuple containing an explanatory error type, which makes the
// normal three-argument call fail to type-check.
export type ValidateViewPrimaryKey<Ret extends ViewReturnTypeBuilder> =
  HasMultiplePrimaryKeys<ViewReturnRow<Ret>> extends true
    ? [
        error: ERROR_view_return_type_can_have_at_most_one_primaryKey<
          MultiplePrimaryKeyColumns<Ret>
        >,
      ]
    : [];

// // If we allowed functions to return either.
// type ViewReturn<Ret extends ViewReturnTypeBuilder> =
//   | Infer<Ret>
//   | RowTypedQuery<FlattenedArray<Infer<Ret>>>;

type ViewQuery<Ret extends ViewReturnTypeBuilder> = RowTypedQuery<
  FlattenedArray<Infer<Ret>>,
  ExtractArrayProduct<Ret>
>;

// A `t.query(...)` view must return a query, and may query event tables.
export type ViewFn<
  S extends UntypedSchemaDef,
  Params extends ParamsObj,
  Ret extends ViewReturnTypeBuilder,
> = [Ret] extends [QueryReturnBuilder<any>]
  ? (ctx: ViewCtx<S, S>, params: InferTypeOfRow<Params>) => ViewQuery<Ret>
  :
      | ((ctx: ViewCtx<S>, params: InferTypeOfRow<Params>) => Infer<Ret>)
      | ((ctx: ViewCtx<S>, params: InferTypeOfRow<Params>) => ViewQuery<Ret>);

export type AnonymousViewFn<
  S extends UntypedSchemaDef,
  Params extends ParamsObj,
  Ret extends ViewReturnTypeBuilder,
> = [Ret] extends [QueryReturnBuilder<any>]
  ? (
      ctx: AnonymousViewCtx<S, S>,
      params: InferTypeOfRow<Params>
    ) => ViewQuery<Ret>
  :
      | ((
          ctx: AnonymousViewCtx<S>,
          params: InferTypeOfRow<Params>
        ) => Infer<Ret>)
      | ((
          ctx: AnonymousViewCtx<S>,
          params: InferTypeOfRow<Params>
        ) => ViewQuery<Ret>);

export type ViewReturnTypeBuilder =
  | TypeBuilder<
      readonly object[],
      { tag: 'Array'; value: AlgebraicTypeVariants.Product }
    >
  | TypeBuilder<
      object | undefined,
      OptionAlgebraicType<AlgebraicTypeVariants.Product>
    >;

export function registerView<
  S extends UntypedSchemaDef,
  Params extends ParamsObj,
  Ret extends ViewReturnTypeBuilder,
>(
  ctx: SchemaInner,
  opts: ViewOpts,
  exportName: string,
  params: Params,
  ret: Ret,
  fn: ViewFn<S, Params, Ret>
) {
  const described = describeView(ctx, opts, exportName, false, params, ret);
  // `ctx.views` is schema-erased. `ViewCtx<S>` and `ViewCtx<any>` describe the same
  // shape, but TypeScript cannot relate two instantiations of the mapped type
  // `ReadonlyDbView` while the schema is still a type parameter, so erasing `S` here
  // needs an assertion. It is sound because the runtime builds the context it passes
  // back in from this very schema.
  ctx.views.push(buildViewInfo(ctx, described, fn as AnyViewFn));
}

export function registerAnonymousView<
  S extends UntypedSchemaDef,
  Params extends ParamsObj,
  Ret extends ViewReturnTypeBuilder,
>(
  ctx: SchemaInner,
  opts: ViewOpts,
  exportName: string,
  params: Params,
  ret: Ret,
  fn: AnonymousViewFn<S, Params, Ret>
) {
  const described = describeView(ctx, opts, exportName, true, params, ret);
  // Schema-erased for the same reason as `registerView` above.
  ctx.anonViews.push(buildViewInfo(ctx, described, fn as AnyAnonymousViewFn));
}

/**
 * The flavor-independent part of registering a view: register its types, record
 * it in the module def, and validate its primary key. Everything here is the
 * same for regular and anonymous views, so it is factored out of both.
 */
function describeView<
  Params extends ParamsObj,
  Ret extends ViewReturnTypeBuilder,
>(
  ctx: SchemaInner,
  opts: ViewOpts,
  exportName: string,
  anon: boolean,
  params: Params,
  ret: Ret
) {
  ctx.defineFunction(exportName);
  const paramsBuilder = new RowBuilder(params, toPascalCase(exportName));

  const query = ret instanceof QueryReturnBuilder;
  // Register return types if they are product types
  let returnType = ctx.registerTypesRecursively(ret).algebraicType;

  const { value: paramType } = ctx.resolveType(
    ctx.registerTypesRecursively(paramsBuilder)
  );

  ctx.moduleDef.views.push({
    sourceName: exportName,
    index: (anon ? ctx.anonViews : ctx.views).length,
    isPublic: opts.public,
    isAnonymous: anon,
    params: paramType,
    returnType: query ? queryReturnType(returnType) : returnType,
  });

  // Runtime counterpart to `ValidateViewPrimaryKey`: the type-level check gives
  // users an early diagnostic in normal code, but this still protects dynamic
  // or widened builders and is the source of the raw module-def metadata.
  const primaryKeyColumns = viewPrimaryKeyColumns(ret);
  if (primaryKeyColumns.length > 1) {
    throw new TypeError(
      `View '${exportName}' can have at most one primaryKey() column on its returned row type; found ${primaryKeyColumns.join(', ')}`
    );
  }
  // A view with params doesn't get a primary key: the host rejects one, and a
  // table's `rowType` carries its `.primaryKey()` into views that return it.
  // A `t.query(...)` view doesn't need one: the host gives it its table's key.
  if (
    primaryKeyColumns.length === 1 &&
    paramType.elements.length === 0 &&
    !query
  ) {
    ctx.moduleDef.viewPrimaryKeys.push({
      viewSourceName: exportName,
      columns: primaryKeyColumns,
    });
  }

  if (opts.name != null) {
    ctx.moduleDef.explicitNames.entries.push({
      tag: 'Function',
      value: {
        sourceName: exportName,
        canonicalName: opts.name,
      },
    });
  }

  // A `t.query(...)` view must query a table with its declared row type: the host
  // takes event status and the primary key from that type, not from the query.
  const queryRowRef = query
    ? (returnType as AlgebraicTypeVariants.Array).value
    : undefined;

  // An option-returning view is presented to the host as an array of zero or one
  // rows, so its function needs wrapping and its return type rewriting.
  const wrapOption = returnType.tag == 'Sum';
  // Tested directly rather than via `wrapOption` so that TypeScript narrows `returnType`.
  if (returnType.tag == 'Sum') {
    returnType = AlgebraicType.Array(
      returnType.value.variants[0].algebraicType
    );
  }

  return { paramType, returnType, wrapOption, query, queryRowRef };
}

// The host recognizes a query view by its return type `{ __query__: T }`,
// where `T` is the row type. This is what the Rust, C# and C++ bindings emit.
// A `QueryReturnBuilder` is an `ArrayBuilder`, so `returnType` is always an array.
function queryReturnType(returnType: AlgebraicType): AlgebraicType {
  const row = (returnType as AlgebraicTypeVariants.Array).value;
  return AlgebraicType.Product({
    elements: [{ name: '__query__', algebraicType: row }],
  });
}

// Build the stored `ViewInfo` for `fn`. Generic over the stored function type so
// the regular and anonymous cases each keep their own context shape here, instead
// of being collapsed into one type by a cast.
function buildViewInfo<F extends (viewCtx: any, params: any) => any>(
  ctx: SchemaInner,
  {
    paramType,
    returnType,
    wrapOption,
    query,
    queryRowRef,
  }: ReturnType<typeof describeView>,
  fn: F
): ViewInfo<F> {
  const { typespace } = ctx;
  return {
    // Rows from a query view would share its inherited key without being table rows.
    fn: query
      ? (((viewCtx, args) => {
          const ret = fn(viewCtx, args);
          if (!isRowTypedQuery(ret)) {
            throw new TypeError(
              'A view returning `t.query(...)` must return a query, not rows'
            );
          }
          const table = getQueryTableDef(ret);
          if (
            queryRowRef?.tag !== 'Ref' ||
            table.tableDef.productTypeRef !== queryRowRef.value
          ) {
            throw new TypeError(
              `A view returning \`t.query(...)\` must query a table with that row type, not '${table.accessorName}'`
            );
          }
          return ret;
        }) as F)
      : wrapOption
        ? (((viewCtx, args) => {
            const ret = fn(viewCtx, args);
            return ret == null ? [] : [ret];
          }) as F)
        : fn,
    query,
    deserializeParams: ProductType.makeDeserializer(paramType, typespace),
    serializeReturn: AlgebraicType.makeSerializer(returnType, typespace),
    returnTypeBaseSize: bsatnBaseSize(typespace, returnType),
  };
}

// Inspect the returned row builder and collect the column property names marked
// with `.primaryKey()`. These names are the TypeScript row-builder keys, which
// are also the raw column names in the module definition emitted by the TS SDK.
function viewPrimaryKeyColumns(ret: ViewReturnTypeBuilder): string[] {
  const row = viewReturnRow(ret);
  if (row == null) {
    return [];
  }

  return Object.entries(row.row)
    .filter(
      (
        entry
      ): entry is [string, ColumnBuilder<any, any, ColumnMetadata<any>>] =>
        entry[1].columnMetadata.isPrimaryKey === true
    )
    .map(([name]) => name);
}

// Views can return either `array(row(...))` or `option(row(...))`. The primary
// key marker lives on the inner `RowBuilder`, so unwrap those two supported
// shapes and ignore anything else.
function viewReturnRow(
  ret: ViewReturnTypeBuilder
): RowBuilder<any> | undefined {
  if (ret instanceof ArrayBuilder && ret.element instanceof RowBuilder) {
    return ret.element;
  }
  if (ret instanceof OptionBuilder && ret.value instanceof RowBuilder) {
    return ret.value;
  }
  return undefined;
}

type ViewInfo<F> = {
  fn: F;
  /** Declared with `t.query(...)`: its `from` has the module's event tables. */
  query: boolean;
  deserializeParams: Deserializer<any>;
  serializeReturn: Serializer<any>;
  returnTypeBaseSize: number;
};

type AnyViewFn = (ctx: ViewCtx<any>, params: any) => any;
type AnyAnonymousViewFn = (ctx: AnonymousViewCtx<any>, params: any) => any;

export type Views = ViewInfo<AnyViewFn>[];
export type AnonViews = ViewInfo<AnyAnonymousViewFn>[];

// A helper to get the product type out of a type builder.
// This is only non-never if the type builder is an array.
type ExtractArrayProduct<T extends TypeBuilder<any, any>> =
  InferSpacetimeTypeOfTypeBuilder<T> extends { tag: 'Array'; value: infer V }
    ? V extends { tag: 'Product'; value: infer P }
      ? P
      : never
    : never;
