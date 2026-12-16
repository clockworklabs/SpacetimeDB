// Port of `sdks/rust/tests/test-client/src/pk_test_table.rs`.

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
  onUpdate(cb: (ctx: EventContext, oldRow: Row, newRow: Row) => void): void;
}

export interface PkTestTable<Row, Key> {
  name: string;
  insertReducer: string;
  updateReducer: string;
  deleteReducer: string;
  table(ctx: Ctx): TableHandle<Row>;
  key(row: Row): Key;
  value(row: Row): number;
  insert(ctx: Ctx, key: Key, data: number): Promise<void>;
  update(ctx: Ctx, key: Key, data: number): Promise<void>;
  delete(ctx: Ctx, key: Key): Promise<void>;
}

function pk<Row, Key>(t: PkTestTable<Row, Key>): PkTestTable<Row, Key> {
  return t;
}

export const PkU8 = pk({
  name: 'PkU8',
  insertReducer: 'insert_pk_u8',
  updateReducer: 'update_pk_u8',
  deleteReducer: 'delete_pk_u8',
  table: ctx => ctx.db.pkU8,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkU8({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkU8({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkU8({ n }),
});
export const PkU16 = pk({
  name: 'PkU16',
  insertReducer: 'insert_pk_u16',
  updateReducer: 'update_pk_u16',
  deleteReducer: 'delete_pk_u16',
  table: ctx => ctx.db.pkU16,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkU16({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkU16({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkU16({ n }),
});
export const PkU32 = pk({
  name: 'PkU32',
  insertReducer: 'insert_pk_u32',
  updateReducer: 'update_pk_u32',
  deleteReducer: 'delete_pk_u32',
  table: ctx => ctx.db.pkU32,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkU32({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkU32({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkU32({ n }),
});
export const PkU32Two = pk({
  name: 'PkU32Two',
  insertReducer: 'insert_pk_u32_two',
  updateReducer: 'update_pk_u32_two',
  deleteReducer: 'delete_pk_u32_two',
  table: ctx => ctx.db.pkU32Two,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkU32Two({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkU32Two({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkU32Two({ n }),
});
export const PkU64 = pk({
  name: 'PkU64',
  insertReducer: 'insert_pk_u64',
  updateReducer: 'update_pk_u64',
  deleteReducer: 'delete_pk_u64',
  table: ctx => ctx.db.pkU64,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkU64({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkU64({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkU64({ n }),
});
export const PkU128 = pk({
  name: 'PkU128',
  insertReducer: 'insert_pk_u128',
  updateReducer: 'update_pk_u128',
  deleteReducer: 'delete_pk_u128',
  table: ctx => ctx.db.pkU128,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkU128({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkU128({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkU128({ n }),
});
export const PkU256 = pk({
  name: 'PkU256',
  insertReducer: 'insert_pk_u256',
  updateReducer: 'update_pk_u256',
  deleteReducer: 'delete_pk_u256',
  table: ctx => ctx.db.pkU256,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkU256({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkU256({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkU256({ n }),
});
export const PkI8 = pk({
  name: 'PkI8',
  insertReducer: 'insert_pk_i8',
  updateReducer: 'update_pk_i8',
  deleteReducer: 'delete_pk_i8',
  table: ctx => ctx.db.pkI8,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkI8({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkI8({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkI8({ n }),
});
export const PkI16 = pk({
  name: 'PkI16',
  insertReducer: 'insert_pk_i16',
  updateReducer: 'update_pk_i16',
  deleteReducer: 'delete_pk_i16',
  table: ctx => ctx.db.pkI16,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkI16({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkI16({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkI16({ n }),
});
export const PkI32 = pk({
  name: 'PkI32',
  insertReducer: 'insert_pk_i32',
  updateReducer: 'update_pk_i32',
  deleteReducer: 'delete_pk_i32',
  table: ctx => ctx.db.pkI32,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkI32({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkI32({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkI32({ n }),
});
export const PkI64 = pk({
  name: 'PkI64',
  insertReducer: 'insert_pk_i64',
  updateReducer: 'update_pk_i64',
  deleteReducer: 'delete_pk_i64',
  table: ctx => ctx.db.pkI64,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkI64({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkI64({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkI64({ n }),
});
export const PkI128 = pk({
  name: 'PkI128',
  insertReducer: 'insert_pk_i128',
  updateReducer: 'update_pk_i128',
  deleteReducer: 'delete_pk_i128',
  table: ctx => ctx.db.pkI128,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkI128({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkI128({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkI128({ n }),
});
export const PkI256 = pk({
  name: 'PkI256',
  insertReducer: 'insert_pk_i256',
  updateReducer: 'update_pk_i256',
  deleteReducer: 'delete_pk_i256',
  table: ctx => ctx.db.pkI256,
  key: row => row.n,
  value: row => row.data,
  insert: (ctx, n, data) => ctx.reducers.insertPkI256({ n, data }),
  update: (ctx, n, data) => ctx.reducers.updatePkI256({ n, data }),
  delete: (ctx, n) => ctx.reducers.deletePkI256({ n }),
});
export const PkBool = pk({
  name: 'PkBool',
  insertReducer: 'insert_pk_bool',
  updateReducer: 'update_pk_bool',
  deleteReducer: 'delete_pk_bool',
  table: ctx => ctx.db.pkBool,
  key: row => row.b,
  value: row => row.data,
  insert: (ctx, b, data) => ctx.reducers.insertPkBool({ b, data }),
  update: (ctx, b, data) => ctx.reducers.updatePkBool({ b, data }),
  delete: (ctx, b) => ctx.reducers.deletePkBool({ b }),
});
export const PkString = pk({
  name: 'PkString',
  insertReducer: 'insert_pk_string',
  updateReducer: 'update_pk_string',
  deleteReducer: 'delete_pk_string',
  table: ctx => ctx.db.pkString,
  key: row => row.s,
  value: row => row.data,
  insert: (ctx, s, data) => ctx.reducers.insertPkString({ s, data }),
  update: (ctx, s, data) => ctx.reducers.updatePkString({ s, data }),
  delete: (ctx, s) => ctx.reducers.deletePkString({ s }),
});
export const PkIdentity = pk({
  name: 'PkIdentity',
  insertReducer: 'insert_pk_identity',
  updateReducer: 'update_pk_identity',
  deleteReducer: 'delete_pk_identity',
  table: ctx => ctx.db.pkIdentity,
  key: row => row.i,
  value: row => row.data,
  insert: (ctx, i, data) => ctx.reducers.insertPkIdentity({ i, data }),
  update: (ctx, i, data) => ctx.reducers.updatePkIdentity({ i, data }),
  delete: (ctx, i) => ctx.reducers.deletePkIdentity({ i }),
});
export const PkConnectionId = pk({
  name: 'PkConnectionId',
  insertReducer: 'insert_pk_connection_id',
  updateReducer: 'update_pk_connection_id',
  deleteReducer: 'delete_pk_connection_id',
  table: ctx => ctx.db.pkConnectionId,
  key: row => row.a,
  value: row => row.data,
  insert: (ctx, a, data) => ctx.reducers.insertPkConnectionId({ a, data }),
  update: (ctx, a, data) => ctx.reducers.updatePkConnectionId({ a, data }),
  delete: (ctx, a) => ctx.reducers.deletePkConnectionId({ a }),
});
export const PkUuid = pk({
  name: 'PkUuid',
  insertReducer: 'insert_pk_uuid',
  updateReducer: 'update_pk_uuid',
  deleteReducer: 'delete_pk_uuid',
  table: ctx => ctx.db.pkUuid,
  key: row => row.u,
  value: row => row.data,
  insert: (ctx, u, data) => ctx.reducers.insertPkUuid({ u, data }),
  update: (ctx, u, data) => ctx.reducers.updatePkUuid({ u, data }),
  delete: (ctx, u) => ctx.reducers.deletePkUuid({ u }),
});

/**
 * Insert a row, then update it, then delete it, checking that each step is
 * reported as an insert, an update (not a delete and insert), and a delete.
 */
export function insertUpdateDeleteOne<Row, Key>(
  ctx: Ctx,
  testCounter: TestCounter,
  t: PkTestTable<Row, Key>,
  key: Key,
  initialValue: number,
  updateValue: number
): void {
  let insertResult: ResultRecorder | undefined = testCounter.addTest(
    `insert-${t.name}`
  );
  let updateResult: ResultRecorder | undefined = testCounter.addTest(
    `update-${t.name}`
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
        assertEq([key, updateValue], [t.key(row), t.value(row)], 'row value');
        expectReducerEvent(ctx, t.deleteReducer);
      })
    );
  };

  const onUpdate = (ctx: EventContext, oldRow: Row, newRow: Row) => {
    if (!updateResult) {
      return;
    }
    const record = updateResult;
    updateResult = undefined;
    record(
      check(() => {
        assertEq(
          [key, initialValue],
          [t.key(oldRow), t.value(oldRow)],
          'old row value'
        );
        assertEq(
          [key, updateValue],
          [t.key(newRow), t.value(newRow)],
          'new row value'
        );
        expectReducerEvent(ctx, t.updateReducer);
      })
    );
    t.table(ctx).onDelete(guard(onDelete));
    void assertCommitted(t.deleteReducer, t.delete(ctx, key));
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
          assertEq(
            [key, initialValue],
            [t.key(row), t.value(row)],
            'row value'
          );
          expectReducerEvent(ctx, t.insertReducer);
        })
      );
      t.table(ctx).onUpdate(guard(onUpdate));
      void assertCommitted(t.updateReducer, t.update(ctx, key, updateValue));
    })
  );

  void assertCommitted(t.insertReducer, t.insert(ctx, key, initialValue));
}
