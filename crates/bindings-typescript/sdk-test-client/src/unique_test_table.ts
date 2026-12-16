// Port of `sdks/rust/tests/test-client/src/unique_test_table.rs`.

import type { EventContext } from './module_bindings/index.js';
import {
  assertCommitted,
  assertEq,
  expectReducerEvent,
  type Ctx,
} from './common.js';
import {
  check,
  guard,
  type ResultRecorder,
  type TestCounter,
} from './test_counter.js';

interface TableHandle<Row> {
  onInsert(cb: (ctx: EventContext, row: Row) => void): void;
  onDelete(cb: (ctx: EventContext, row: Row) => void): void;
}

export interface UniqueTestTable<Row, Key> {
  name: string;
  insertReducer: string;
  deleteReducer: string;
  table(ctx: Ctx): TableHandle<Row>;
  key(row: Row): Key;
  value(row: Row): number;
  insert(ctx: Ctx, key: Key, data: number): Promise<void>;
  delete(ctx: Ctx, key: Key): Promise<void>;
}

function unique<Row, Key>(
  t: UniqueTestTable<Row, Key>
): UniqueTestTable<Row, Key> {
  return t;
}

export const UniqueU8 = unique({
  name: 'UniqueU8',
  insertReducer: 'insert_unique_u8',
  deleteReducer: 'delete_unique_u8',
  table: ctx => ctx.db.uniqueU8,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertUniqueU8({ n, data }),
  delete: (ctx, n) => ctx.reducers.deleteUniqueU8({ n }),
});
export const UniqueU16 = unique({
  name: 'UniqueU16',
  insertReducer: 'insert_unique_u16',
  deleteReducer: 'delete_unique_u16',
  table: ctx => ctx.db.uniqueU16,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertUniqueU16({ n, data }),
  delete: (ctx, n) => ctx.reducers.deleteUniqueU16({ n }),
});
export const UniqueU32 = unique({
  name: 'UniqueU32',
  insertReducer: 'insert_unique_u32',
  deleteReducer: 'delete_unique_u32',
  table: ctx => ctx.db.uniqueU32,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertUniqueU32({ n, data }),
  delete: (ctx, n) => ctx.reducers.deleteUniqueU32({ n }),
});
export const UniqueU64 = unique({
  name: 'UniqueU64',
  insertReducer: 'insert_unique_u64',
  deleteReducer: 'delete_unique_u64',
  table: ctx => ctx.db.uniqueU64,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertUniqueU64({ n, data }),
  delete: (ctx, n) => ctx.reducers.deleteUniqueU64({ n }),
});
export const UniqueU128 = unique({
  name: 'UniqueU128',
  insertReducer: 'insert_unique_u128',
  deleteReducer: 'delete_unique_u128',
  table: ctx => ctx.db.uniqueU128,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertUniqueU128({ n, data }),
  delete: (ctx, n) => ctx.reducers.deleteUniqueU128({ n }),
});
export const UniqueU256 = unique({
  name: 'UniqueU256',
  insertReducer: 'insert_unique_u256',
  deleteReducer: 'delete_unique_u256',
  table: ctx => ctx.db.uniqueU256,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertUniqueU256({ n, data }),
  delete: (ctx, n) => ctx.reducers.deleteUniqueU256({ n }),
});
export const UniqueI8 = unique({
  name: 'UniqueI8',
  insertReducer: 'insert_unique_i8',
  deleteReducer: 'delete_unique_i8',
  table: ctx => ctx.db.uniqueI8,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertUniqueI8({ n, data }),
  delete: (ctx, n) => ctx.reducers.deleteUniqueI8({ n }),
});
export const UniqueI16 = unique({
  name: 'UniqueI16',
  insertReducer: 'insert_unique_i16',
  deleteReducer: 'delete_unique_i16',
  table: ctx => ctx.db.uniqueI16,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertUniqueI16({ n, data }),
  delete: (ctx, n) => ctx.reducers.deleteUniqueI16({ n }),
});
export const UniqueI32 = unique({
  name: 'UniqueI32',
  insertReducer: 'insert_unique_i32',
  deleteReducer: 'delete_unique_i32',
  table: ctx => ctx.db.uniqueI32,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertUniqueI32({ n, data }),
  delete: (ctx, n) => ctx.reducers.deleteUniqueI32({ n }),
});
export const UniqueI64 = unique({
  name: 'UniqueI64',
  insertReducer: 'insert_unique_i64',
  deleteReducer: 'delete_unique_i64',
  table: ctx => ctx.db.uniqueI64,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertUniqueI64({ n, data }),
  delete: (ctx, n) => ctx.reducers.deleteUniqueI64({ n }),
});
export const UniqueI128 = unique({
  name: 'UniqueI128',
  insertReducer: 'insert_unique_i128',
  deleteReducer: 'delete_unique_i128',
  table: ctx => ctx.db.uniqueI128,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertUniqueI128({ n, data }),
  delete: (ctx, n) => ctx.reducers.deleteUniqueI128({ n }),
});
export const UniqueI256 = unique({
  name: 'UniqueI256',
  insertReducer: 'insert_unique_i256',
  deleteReducer: 'delete_unique_i256',
  table: ctx => ctx.db.uniqueI256,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertUniqueI256({ n, data }),
  delete: (ctx, n) => ctx.reducers.deleteUniqueI256({ n }),
});
export const UniqueBool = unique({
  name: 'UniqueBool',
  insertReducer: 'insert_unique_bool',
  deleteReducer: 'delete_unique_bool',
  table: ctx => ctx.db.uniqueBool,
  key: row => row.b,
  value: row => row.data,
  insert: (ctx, b, data) => ctx.reducers.insertUniqueBool({ b, data }),
  delete: (ctx, b) => ctx.reducers.deleteUniqueBool({ b }),
});
export const UniqueString = unique({
  name: 'UniqueString',
  insertReducer: 'insert_unique_string',
  deleteReducer: 'delete_unique_string',
  table: ctx => ctx.db.uniqueString,
  key: row => row.s,
  value: row => row.data,
  insert: (ctx, s, data) => ctx.reducers.insertUniqueString({ s, data }),
  delete: (ctx, s) => ctx.reducers.deleteUniqueString({ s }),
});
export const UniqueIdentity = unique({
  name: 'UniqueIdentity',
  insertReducer: 'insert_unique_identity',
  deleteReducer: 'delete_unique_identity',
  table: ctx => ctx.db.uniqueIdentity,
  key: row => row.i,
  value: row => row.data,
  insert: (ctx, i, data) => ctx.reducers.insertUniqueIdentity({ i, data }),
  delete: (ctx, i) => ctx.reducers.deleteUniqueIdentity({ i }),
});
export const UniqueConnectionId = unique({
  name: 'UniqueConnectionId',
  insertReducer: 'insert_unique_connection_id',
  deleteReducer: 'delete_unique_connection_id',
  table: ctx => ctx.db.uniqueConnectionId,
  key: row => row.a,
  value: row => row.data,
  insert: (ctx, a, data) => ctx.reducers.insertUniqueConnectionId({ a, data }),
  delete: (ctx, a) => ctx.reducers.deleteUniqueConnectionId({ a }),
});
export const UniqueUuid = unique({
  name: 'UniqueUuid',
  insertReducer: 'insert_unique_uuid',
  deleteReducer: 'delete_unique_uuid',
  table: ctx => ctx.db.uniqueUuid,
  key: row => row.u,
  value: row => row.data,
  insert: (ctx, u, data) => ctx.reducers.insertUniqueUuid({ u, data }),
  delete: (ctx, u) => ctx.reducers.deleteUniqueUuid({ u }),
});

/** Insert a row, check `on_insert`, then delete it and check `on_delete`. */
export function insertThenDeleteOne<Row, Key>(
  ctx: Ctx,
  testCounter: TestCounter,
  t: UniqueTestTable<Row, Key>,
  key: Key,
  value: number
): void {
  let insertResult: ResultRecorder | undefined = testCounter.addTest(
    `insert-${t.name}`
  );
  let deleteResult: ResultRecorder | undefined = testCounter.addTest(
    `delete-${t.name}`
  );

  const onDelete = (ctx: EventContext, row: Row) => {
    if (!deleteResult) {
      return;
    }
    const record = deleteResult;
    deleteResult = undefined;
    record(
      check(() => {
        assertEq([key, value], [t.key(row), t.value(row)], 'row value');
        expectReducerEvent(ctx, t.deleteReducer);
      })
    );
  };

  t.table(ctx).onInsert(
    guard((ctx: EventContext, row: Row) => {
      if (!insertResult) {
        return;
      }
      const record = insertResult;
      insertResult = undefined;
      record(
        check(() => {
          assertEq([key, value], [t.key(row), t.value(row)], 'row value');
          expectReducerEvent(ctx, t.insertReducer);
        })
      );
      t.table(ctx).onDelete(guard(onDelete));
      void assertCommitted(t.deleteReducer, t.delete(ctx, key));
    })
  );

  void assertCommitted(t.insertReducer, t.insert(ctx, key, value));
}
