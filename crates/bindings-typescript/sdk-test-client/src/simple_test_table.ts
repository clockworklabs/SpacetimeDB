// Port of `sdks/rust/tests/test-client/src/simple_test_table.rs`.
//
// Each entry names a table holding one value, the reducer that inserts into it,
// and how to read the value back out of a row. Accessors are written out per table
// so that `tsc` checks every generated table and reducer this client touches.

import type { EventContext } from './module_bindings/index.js';
import {
  assertEq,
  assertCommitted,
  expectReducerEvent,
  type Ctx,
} from './common.js';
import { check, guard, type TestCounter } from './test_counter.js';

export interface TableHandle<Row> {
  onInsert(cb: (ctx: EventContext, row: Row) => void): void;
}

export interface SimpleTestTable<Row, Contents> {
  name: string;
  insertReducer: string;
  table(ctx: Ctx): TableHandle<Row>;
  contents(row: Row): Contents;
  insert(ctx: Ctx, contents: Contents): Promise<void>;
}

function simple<Row, Contents>(
  t: SimpleTestTable<Row, Contents>
): SimpleTestTable<Row, Contents> {
  return t;
}

export const OneU8 = simple({
  name: 'OneU8',
  insertReducer: 'insert_one_u8',
  table: ctx => ctx.db.oneU8,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOneU8({ n }),
});
export const OneU16 = simple({
  name: 'OneU16',
  insertReducer: 'insert_one_u16',
  table: ctx => ctx.db.oneU16,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOneU16({ n }),
});
export const OneU32 = simple({
  name: 'OneU32',
  insertReducer: 'insert_one_u32',
  table: ctx => ctx.db.oneU32,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOneU32({ n }),
});
export const OneU64 = simple({
  name: 'OneU64',
  insertReducer: 'insert_one_u64',
  table: ctx => ctx.db.oneU64,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOneU64({ n }),
});
export const OneU128 = simple({
  name: 'OneU128',
  insertReducer: 'insert_one_u128',
  table: ctx => ctx.db.oneU128,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOneU128({ n }),
});
export const OneU256 = simple({
  name: 'OneU256',
  insertReducer: 'insert_one_u256',
  table: ctx => ctx.db.oneU256,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOneU256({ n }),
});
export const OneI8 = simple({
  name: 'OneI8',
  insertReducer: 'insert_one_i8',
  table: ctx => ctx.db.oneI8,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOneI8({ n }),
});
export const OneI16 = simple({
  name: 'OneI16',
  insertReducer: 'insert_one_i16',
  table: ctx => ctx.db.oneI16,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOneI16({ n }),
});
export const OneI32 = simple({
  name: 'OneI32',
  insertReducer: 'insert_one_i32',
  table: ctx => ctx.db.oneI32,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOneI32({ n }),
});
export const OneI64 = simple({
  name: 'OneI64',
  insertReducer: 'insert_one_i64',
  table: ctx => ctx.db.oneI64,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOneI64({ n }),
});
export const OneI128 = simple({
  name: 'OneI128',
  insertReducer: 'insert_one_i128',
  table: ctx => ctx.db.oneI128,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOneI128({ n }),
});
export const OneI256 = simple({
  name: 'OneI256',
  insertReducer: 'insert_one_i256',
  table: ctx => ctx.db.oneI256,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOneI256({ n }),
});
export const OneBool = simple({
  name: 'OneBool',
  insertReducer: 'insert_one_bool',
  table: ctx => ctx.db.oneBool,
  contents: row => row.b,
  insert: (ctx, b) => ctx.reducers.insertOneBool({ b }),
});
export const OneF32 = simple({
  name: 'OneF32',
  insertReducer: 'insert_one_f32',
  table: ctx => ctx.db.oneF32,
  contents: row => row.f,
  insert: (ctx, f) => ctx.reducers.insertOneF32({ f }),
});
export const OneF64 = simple({
  name: 'OneF64',
  insertReducer: 'insert_one_f64',
  table: ctx => ctx.db.oneF64,
  contents: row => row.f,
  insert: (ctx, f) => ctx.reducers.insertOneF64({ f }),
});
export const OneString = simple({
  name: 'OneString',
  insertReducer: 'insert_one_string',
  table: ctx => ctx.db.oneString,
  contents: row => row.s,
  insert: (ctx, s) => ctx.reducers.insertOneString({ s }),
});
export const OneIdentity = simple({
  name: 'OneIdentity',
  insertReducer: 'insert_one_identity',
  table: ctx => ctx.db.oneIdentity,
  contents: row => row.i,
  insert: (ctx, i) => ctx.reducers.insertOneIdentity({ i }),
});
export const OneConnectionId = simple({
  name: 'OneConnectionId',
  insertReducer: 'insert_one_connection_id',
  table: ctx => ctx.db.oneConnectionId,
  contents: row => row.a,
  insert: (ctx, a) => ctx.reducers.insertOneConnectionId({ a }),
});
export const OneTimestamp = simple({
  name: 'OneTimestamp',
  insertReducer: 'insert_one_timestamp',
  table: ctx => ctx.db.oneTimestamp,
  contents: row => row.t,
  insert: (ctx, t) => ctx.reducers.insertOneTimestamp({ t }),
});
export const OneUuid = simple({
  name: 'OneUuid',
  insertReducer: 'insert_one_uuid',
  table: ctx => ctx.db.oneUuid,
  contents: row => row.u,
  insert: (ctx, u) => ctx.reducers.insertOneUuid({ u }),
});
export const OneSimpleEnum = simple({
  name: 'OneSimpleEnum',
  insertReducer: 'insert_one_simple_enum',
  table: ctx => ctx.db.oneSimpleEnum,
  contents: row => row.e,
  insert: (ctx, e) => ctx.reducers.insertOneSimpleEnum({ e }),
});
export const OneEnumWithPayload = simple({
  name: 'OneEnumWithPayload',
  insertReducer: 'insert_one_enum_with_payload',
  table: ctx => ctx.db.oneEnumWithPayload,
  contents: row => row.e,
  insert: (ctx, e) => ctx.reducers.insertOneEnumWithPayload({ e }),
});
export const OneUnitStruct = simple({
  name: 'OneUnitStruct',
  insertReducer: 'insert_one_unit_struct',
  table: ctx => ctx.db.oneUnitStruct,
  contents: row => row.s,
  insert: (ctx, s) => ctx.reducers.insertOneUnitStruct({ s }),
});
export const OneByteStruct = simple({
  name: 'OneByteStruct',
  insertReducer: 'insert_one_byte_struct',
  table: ctx => ctx.db.oneByteStruct,
  contents: row => row.s,
  insert: (ctx, s) => ctx.reducers.insertOneByteStruct({ s }),
});
export const OneEveryPrimitiveStruct = simple({
  name: 'OneEveryPrimitiveStruct',
  insertReducer: 'insert_one_every_primitive_struct',
  table: ctx => ctx.db.oneEveryPrimitiveStruct,
  contents: row => row.s,
  insert: (ctx, s) => ctx.reducers.insertOneEveryPrimitiveStruct({ s }),
});
export const OneEveryVecStruct = simple({
  name: 'OneEveryVecStruct',
  insertReducer: 'insert_one_every_vec_struct',
  table: ctx => ctx.db.oneEveryVecStruct,
  contents: row => row.s,
  insert: (ctx, s) => ctx.reducers.insertOneEveryVecStruct({ s }),
});

export const VecU8 = simple({
  name: 'VecU8',
  insertReducer: 'insert_vec_u8',
  table: ctx => ctx.db.vecU8,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertVecU8({ n }),
});
export const VecU16 = simple({
  name: 'VecU16',
  insertReducer: 'insert_vec_u16',
  table: ctx => ctx.db.vecU16,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertVecU16({ n }),
});
export const VecU32 = simple({
  name: 'VecU32',
  insertReducer: 'insert_vec_u32',
  table: ctx => ctx.db.vecU32,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertVecU32({ n }),
});
export const VecU64 = simple({
  name: 'VecU64',
  insertReducer: 'insert_vec_u64',
  table: ctx => ctx.db.vecU64,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertVecU64({ n }),
});
export const VecU128 = simple({
  name: 'VecU128',
  insertReducer: 'insert_vec_u128',
  table: ctx => ctx.db.vecU128,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertVecU128({ n }),
});
export const VecU256 = simple({
  name: 'VecU256',
  insertReducer: 'insert_vec_u256',
  table: ctx => ctx.db.vecU256,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertVecU256({ n }),
});
export const VecI8 = simple({
  name: 'VecI8',
  insertReducer: 'insert_vec_i8',
  table: ctx => ctx.db.vecI8,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertVecI8({ n }),
});
export const VecI16 = simple({
  name: 'VecI16',
  insertReducer: 'insert_vec_i16',
  table: ctx => ctx.db.vecI16,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertVecI16({ n }),
});
export const VecI32 = simple({
  name: 'VecI32',
  insertReducer: 'insert_vec_i32',
  table: ctx => ctx.db.vecI32,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertVecI32({ n }),
});
export const VecI64 = simple({
  name: 'VecI64',
  insertReducer: 'insert_vec_i64',
  table: ctx => ctx.db.vecI64,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertVecI64({ n }),
});
export const VecI128 = simple({
  name: 'VecI128',
  insertReducer: 'insert_vec_i128',
  table: ctx => ctx.db.vecI128,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertVecI128({ n }),
});
export const VecI256 = simple({
  name: 'VecI256',
  insertReducer: 'insert_vec_i256',
  table: ctx => ctx.db.vecI256,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertVecI256({ n }),
});
export const VecBool = simple({
  name: 'VecBool',
  insertReducer: 'insert_vec_bool',
  table: ctx => ctx.db.vecBool,
  contents: row => row.b,
  insert: (ctx, b) => ctx.reducers.insertVecBool({ b }),
});
export const VecF32 = simple({
  name: 'VecF32',
  insertReducer: 'insert_vec_f32',
  table: ctx => ctx.db.vecF32,
  contents: row => row.f,
  insert: (ctx, f) => ctx.reducers.insertVecF32({ f }),
});
export const VecF64 = simple({
  name: 'VecF64',
  insertReducer: 'insert_vec_f64',
  table: ctx => ctx.db.vecF64,
  contents: row => row.f,
  insert: (ctx, f) => ctx.reducers.insertVecF64({ f }),
});
export const VecString = simple({
  name: 'VecString',
  insertReducer: 'insert_vec_string',
  table: ctx => ctx.db.vecString,
  contents: row => row.s,
  insert: (ctx, s) => ctx.reducers.insertVecString({ s }),
});
export const VecIdentity = simple({
  name: 'VecIdentity',
  insertReducer: 'insert_vec_identity',
  table: ctx => ctx.db.vecIdentity,
  contents: row => row.i,
  insert: (ctx, i) => ctx.reducers.insertVecIdentity({ i }),
});
export const VecConnectionId = simple({
  name: 'VecConnectionId',
  insertReducer: 'insert_vec_connection_id',
  table: ctx => ctx.db.vecConnectionId,
  contents: row => row.a,
  insert: (ctx, a) => ctx.reducers.insertVecConnectionId({ a }),
});
export const VecTimestamp = simple({
  name: 'VecTimestamp',
  insertReducer: 'insert_vec_timestamp',
  table: ctx => ctx.db.vecTimestamp,
  contents: row => row.t,
  insert: (ctx, t) => ctx.reducers.insertVecTimestamp({ t }),
});
export const VecUuid = simple({
  name: 'VecUuid',
  insertReducer: 'insert_vec_uuid',
  table: ctx => ctx.db.vecUuid,
  contents: row => row.u,
  insert: (ctx, u) => ctx.reducers.insertVecUuid({ u }),
});
export const VecSimpleEnum = simple({
  name: 'VecSimpleEnum',
  insertReducer: 'insert_vec_simple_enum',
  table: ctx => ctx.db.vecSimpleEnum,
  contents: row => row.e,
  insert: (ctx, e) => ctx.reducers.insertVecSimpleEnum({ e }),
});
export const VecEnumWithPayload = simple({
  name: 'VecEnumWithPayload',
  insertReducer: 'insert_vec_enum_with_payload',
  table: ctx => ctx.db.vecEnumWithPayload,
  contents: row => row.e,
  insert: (ctx, e) => ctx.reducers.insertVecEnumWithPayload({ e }),
});
export const VecUnitStruct = simple({
  name: 'VecUnitStruct',
  insertReducer: 'insert_vec_unit_struct',
  table: ctx => ctx.db.vecUnitStruct,
  contents: row => row.s,
  insert: (ctx, s) => ctx.reducers.insertVecUnitStruct({ s }),
});
export const VecByteStruct = simple({
  name: 'VecByteStruct',
  insertReducer: 'insert_vec_byte_struct',
  table: ctx => ctx.db.vecByteStruct,
  contents: row => row.s,
  insert: (ctx, s) => ctx.reducers.insertVecByteStruct({ s }),
});
export const VecEveryPrimitiveStruct = simple({
  name: 'VecEveryPrimitiveStruct',
  insertReducer: 'insert_vec_every_primitive_struct',
  table: ctx => ctx.db.vecEveryPrimitiveStruct,
  contents: row => row.s,
  insert: (ctx, s) => ctx.reducers.insertVecEveryPrimitiveStruct({ s }),
});
export const VecEveryVecStruct = simple({
  name: 'VecEveryVecStruct',
  insertReducer: 'insert_vec_every_vec_struct',
  table: ctx => ctx.db.vecEveryVecStruct,
  contents: row => row.s,
  insert: (ctx, s) => ctx.reducers.insertVecEveryVecStruct({ s }),
});

export const OptionI32 = simple({
  name: 'OptionI32',
  insertReducer: 'insert_option_i32',
  table: ctx => ctx.db.optionI32,
  contents: row => row.n,
  insert: (ctx, n) => ctx.reducers.insertOptionI32({ n }),
});
export const OptionString = simple({
  name: 'OptionString',
  insertReducer: 'insert_option_string',
  table: ctx => ctx.db.optionString,
  contents: row => row.s,
  insert: (ctx, s) => ctx.reducers.insertOptionString({ s }),
});
export const OptionIdentity = simple({
  name: 'OptionIdentity',
  insertReducer: 'insert_option_identity',
  table: ctx => ctx.db.optionIdentity,
  contents: row => row.i,
  insert: (ctx, i) => ctx.reducers.insertOptionIdentity({ i }),
});
export const OptionUuid = simple({
  name: 'OptionUuid',
  insertReducer: 'insert_option_uuid',
  table: ctx => ctx.db.optionUuid,
  contents: row => row.u,
  insert: (ctx, u) => ctx.reducers.insertOptionUuid({ u }),
});
export const OptionSimpleEnum = simple({
  name: 'OptionSimpleEnum',
  insertReducer: 'insert_option_simple_enum',
  table: ctx => ctx.db.optionSimpleEnum,
  contents: row => row.e,
  insert: (ctx, e) => ctx.reducers.insertOptionSimpleEnum({ e }),
});
export const OptionEveryPrimitiveStruct = simple({
  name: 'OptionEveryPrimitiveStruct',
  insertReducer: 'insert_option_every_primitive_struct',
  table: ctx => ctx.db.optionEveryPrimitiveStruct,
  contents: row => row.s,
  insert: (ctx, s) => ctx.reducers.insertOptionEveryPrimitiveStruct({ s }),
});
export const OptionVecOptionI32 = simple({
  name: 'OptionVecOptionI32',
  insertReducer: 'insert_option_vec_option_i32',
  table: ctx => ctx.db.optionVecOptionI32,
  contents: row => row.v,
  insert: (ctx, v) => ctx.reducers.insertOptionVecOptionI32({ v }),
});

let onInsertCounter = 0;

/**
 * Register a check that the first row inserted into `t` holds `value`
 * and was inserted by a reducer matching `expectedReducer`.
 */
export function onInsertOne<Row, Contents>(
  ctx: Ctx,
  testCounter: TestCounter,
  t: SimpleTestTable<Row, Contents>,
  value: Contents,
  expectedReducer: string
): void {
  let setResult: ((o: ReturnType<typeof check>) => void) | undefined =
    testCounter.addTest(`insert-${t.name}-${onInsertCounter++}`);
  t.table(ctx).onInsert(
    guard((ctx: EventContext, row: Row) => {
      if (!setResult) {
        return;
      }
      const record = setResult;
      setResult = undefined;
      record(
        check(() => {
          assertEq(value, t.contents(row), 'row value');
          expectReducerEvent(ctx, expectedReducer);
        })
      );
    })
  );
}

/** Insert `value` into `t` through its insert reducer, and check the `on_insert` callback. */
export function insertOne<Row, Contents>(
  ctx: Ctx,
  testCounter: TestCounter,
  t: SimpleTestTable<Row, Contents>,
  value: Contents
): void {
  onInsertOne(ctx, testCounter, t, value, t.insertReducer);
  void assertCommitted(t.insertReducer, t.insert(ctx, value));
}
