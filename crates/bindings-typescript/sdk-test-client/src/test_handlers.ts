// Port of `sdks/rust/tests/test-client/src/test_handlers.rs`.
//
// Each exported handler matches a Rust subcommand of the same name, and follows the
// Rust handler's flow: register expected results with a `TestCounter`, drive the module
// through reducers, check rows in table callbacks, then wait for every result.
//
// Differences from the Rust client follow from the TypeScript SDK's API:
// - A reducer call returns a promise instead of taking a `_then` callback. The promise
//   carries no event context, so reducer-event checks are made in row callbacks instead.
// - The SDK logs and swallows exceptions thrown by callbacks, so callbacks are wrapped
//   with `guard`/`once`, which fail the client like a panic in the Rust client.

import { randomBytes } from 'node:crypto';
import {
  ConnectionId,
  Identity,
  TimeDuration,
  Timestamp,
  Uuid,
} from 'spacetimedb';
import {
  DbConnection,
  type EventContext,
  type SubscriptionEventContext,
} from './module_bindings/index.js';
import {
  assertCommitted,
  assertEq,
  connect,
  connectThen,
  connectWithThen,
  type Ctx,
  ensure,
  expectReducerEvent,
  SERVER_URL,
  show,
  subscribeTheseThen,
} from './common.js';
import * as Pk from './pk_test_table.js';
import { insertUpdateDeleteOne } from './pk_test_table.js';
import * as S from './simple_test_table.js';
import { insertOne, onInsertOne } from './simple_test_table.js';
import {
  check,
  err,
  fatal,
  guard,
  OK,
  once,
  putResult,
  type ResultRecorder,
  TestCounter,
} from './test_counter.js';
import * as U from './unique_test_table.js';
import { insertThenDeleteOne } from './unique_test_table.js';

type Reducers = DbConnection['reducers'];
type EveryPrimitiveStruct = Parameters<
  Reducers['insertOneEveryPrimitiveStruct']
>[0]['s'];
type EveryVecStruct = Parameters<Reducers['insertOneEveryVecStruct']>[0]['s'];
type LargeTable = Parameters<Reducers['insertLargeTable']>[0];

/** `Timestamp::now()` is not used, so that runs are reproducible. */
function fixedTestTimestamp(): Timestamp {
  return new Timestamp(1_706_000_000_000_000n);
}

/** Each test runs against a fresh database, so every table is empty until a reducer inserts. */
function assertAllTablesEmpty(ctx: Ctx): void {
  const db = ctx.db;
  const tables: Array<[string, { count(): bigint }]> = [
    ['one_u_8', db.oneU8],
    ['one_u_16', db.oneU16],
    ['one_u_32', db.oneU32],
    ['one_u_64', db.oneU64],
    ['one_u_128', db.oneU128],
    ['one_u_256', db.oneU256],
    ['one_i_8', db.oneI8],
    ['one_i_16', db.oneI16],
    ['one_i_32', db.oneI32],
    ['one_i_64', db.oneI64],
    ['one_i_128', db.oneI128],
    ['one_i_256', db.oneI256],
    ['one_bool', db.oneBool],
    ['one_f_32', db.oneF32],
    ['one_f_64', db.oneF64],
    ['one_string', db.oneString],
    ['one_identity', db.oneIdentity],
    ['one_connection_id', db.oneConnectionId],
    ['one_timestamp', db.oneTimestamp],
    ['one_uuid', db.oneUuid],
    ['one_simple_enum', db.oneSimpleEnum],
    ['one_enum_with_payload', db.oneEnumWithPayload],
    ['one_unit_struct', db.oneUnitStruct],
    ['one_byte_struct', db.oneByteStruct],
    ['one_every_primitive_struct', db.oneEveryPrimitiveStruct],
    ['one_every_vec_struct', db.oneEveryVecStruct],
    ['vec_u_8', db.vecU8],
    ['vec_u_16', db.vecU16],
    ['vec_u_32', db.vecU32],
    ['vec_u_64', db.vecU64],
    ['vec_u_128', db.vecU128],
    ['vec_u_256', db.vecU256],
    ['vec_i_8', db.vecI8],
    ['vec_i_16', db.vecI16],
    ['vec_i_32', db.vecI32],
    ['vec_i_64', db.vecI64],
    ['vec_i_128', db.vecI128],
    ['vec_i_256', db.vecI256],
    ['vec_bool', db.vecBool],
    ['vec_f_32', db.vecF32],
    ['vec_f_64', db.vecF64],
    ['vec_string', db.vecString],
    ['vec_identity', db.vecIdentity],
    ['vec_connection_id', db.vecConnectionId],
    ['vec_timestamp', db.vecTimestamp],
    ['vec_uuid', db.vecUuid],
    ['vec_simple_enum', db.vecSimpleEnum],
    ['vec_enum_with_payload', db.vecEnumWithPayload],
    ['vec_unit_struct', db.vecUnitStruct],
    ['vec_byte_struct', db.vecByteStruct],
    ['vec_every_primitive_struct', db.vecEveryPrimitiveStruct],
    ['vec_every_vec_struct', db.vecEveryVecStruct],
    ['option_i_32', db.optionI32],
    ['option_string', db.optionString],
    ['option_identity', db.optionIdentity],
    ['option_uuid', db.optionUuid],
    ['option_simple_enum', db.optionSimpleEnum],
    ['option_every_primitive_struct', db.optionEveryPrimitiveStruct],
    ['option_vec_option_i_32', db.optionVecOptionI32],
    ['unique_u_8', db.uniqueU8],
    ['unique_u_16', db.uniqueU16],
    ['unique_u_32', db.uniqueU32],
    ['unique_u_64', db.uniqueU64],
    ['unique_u_128', db.uniqueU128],
    ['unique_u_256', db.uniqueU256],
    ['unique_i_8', db.uniqueI8],
    ['unique_i_16', db.uniqueI16],
    ['unique_i_32', db.uniqueI32],
    ['unique_i_64', db.uniqueI64],
    ['unique_i_128', db.uniqueI128],
    ['unique_i_256', db.uniqueI256],
    ['unique_bool', db.uniqueBool],
    ['unique_string', db.uniqueString],
    ['unique_identity', db.uniqueIdentity],
    ['unique_connection_id', db.uniqueConnectionId],
    ['unique_uuid', db.uniqueUuid],
    ['pk_u_8', db.pkU8],
    ['pk_u_16', db.pkU16],
    ['pk_u_32', db.pkU32],
    ['pk_u_64', db.pkU64],
    ['pk_u_128', db.pkU128],
    ['pk_u_256', db.pkU256],
    ['pk_i_8', db.pkI8],
    ['pk_i_16', db.pkI16],
    ['pk_i_32', db.pkI32],
    ['pk_i_64', db.pkI64],
    ['pk_i_128', db.pkI128],
    ['pk_i_256', db.pkI256],
    ['pk_bool', db.pkBool],
    ['pk_string', db.pkString],
    ['pk_identity', db.pkIdentity],
    ['pk_connection_id', db.pkConnectionId],
    ['pk_uuid', db.pkUuid],
    ['large_table', db.largeTable],
    ['table_holds_table', db.tableHoldsTable],
  ];
  for (const [name, table] of tables) {
    const count = table.count();
    ensure(
      count === 0n,
      `Expected table ${name} to be empty, but found ${count} rows resident`
    );
  }
}

/** A great big honking query that subscribes to all rows from all tables. */
const SUBSCRIBE_ALL = [
  'SELECT * FROM one_u_8;',
  'SELECT * FROM one_u_16;',
  'SELECT * FROM one_u_32;',
  'SELECT * FROM one_u_64;',
  'SELECT * FROM one_u_128;',
  'SELECT * FROM one_u_256;',
  'SELECT * FROM one_i_8;',
  'SELECT * FROM one_i_16;',
  'SELECT * FROM one_i_32;',
  'SELECT * FROM one_i_64;',
  'SELECT * FROM one_i_128;',
  'SELECT * FROM one_i_256;',
  'SELECT * FROM one_bool;',
  'SELECT * FROM one_f_32;',
  'SELECT * FROM one_f_64;',
  'SELECT * FROM one_string;',
  'SELECT * FROM one_identity;',
  'SELECT * FROM one_connection_id;',
  'SELECT * FROM one_timestamp;',
  'SELECT * FROM one_uuid;',
  'SELECT * FROM one_simple_enum;',
  'SELECT * FROM one_enum_with_payload;',
  'SELECT * FROM one_unit_struct;',
  'SELECT * FROM one_byte_struct;',
  'SELECT * FROM one_every_primitive_struct;',
  'SELECT * FROM one_every_vec_struct;',
  'SELECT * FROM vec_u_8;',
  'SELECT * FROM vec_u_16;',
  'SELECT * FROM vec_u_32;',
  'SELECT * FROM vec_u_64;',
  'SELECT * FROM vec_u_128;',
  'SELECT * FROM vec_u_256;',
  'SELECT * FROM vec_i_8;',
  'SELECT * FROM vec_i_16;',
  'SELECT * FROM vec_i_32;',
  'SELECT * FROM vec_i_64;',
  'SELECT * FROM vec_i_128;',
  'SELECT * FROM vec_i_256;',
  'SELECT * FROM vec_bool;',
  'SELECT * FROM vec_f_32;',
  'SELECT * FROM vec_f_64;',
  'SELECT * FROM vec_string;',
  'SELECT * FROM vec_identity;',
  'SELECT * FROM vec_connection_id;',
  'SELECT * FROM vec_timestamp;',
  'SELECT * FROM vec_uuid;',
  'SELECT * FROM vec_simple_enum;',
  'SELECT * FROM vec_enum_with_payload;',
  'SELECT * FROM vec_unit_struct;',
  'SELECT * FROM vec_byte_struct;',
  'SELECT * FROM vec_every_primitive_struct;',
  'SELECT * FROM vec_every_vec_struct;',
  'SELECT * FROM option_i_32;',
  'SELECT * FROM option_string;',
  'SELECT * FROM option_identity;',
  'SELECT * FROM option_uuid;',
  'SELECT * FROM option_simple_enum;',
  'SELECT * FROM option_every_primitive_struct;',
  'SELECT * FROM option_vec_option_i_32;',
  'SELECT * FROM unique_u_8;',
  'SELECT * FROM unique_u_16;',
  'SELECT * FROM unique_u_32;',
  'SELECT * FROM unique_u_64;',
  'SELECT * FROM unique_u_128;',
  'SELECT * FROM unique_u_256;',
  'SELECT * FROM unique_i_8;',
  'SELECT * FROM unique_i_16;',
  'SELECT * FROM unique_i_32;',
  'SELECT * FROM unique_i_64;',
  'SELECT * FROM unique_i_128;',
  'SELECT * FROM unique_i_256;',
  'SELECT * FROM unique_bool;',
  'SELECT * FROM unique_string;',
  'SELECT * FROM unique_identity;',
  'SELECT * FROM unique_connection_id;',
  'SELECT * FROM unique_uuid;',
  'SELECT * FROM pk_u_8;',
  'SELECT * FROM pk_u_16;',
  'SELECT * FROM pk_u_32;',
  'SELECT * FROM pk_u_64;',
  'SELECT * FROM pk_u_128;',
  'SELECT * FROM pk_u_256;',
  'SELECT * FROM pk_i_8;',
  'SELECT * FROM pk_i_16;',
  'SELECT * FROM pk_i_32;',
  'SELECT * FROM pk_i_64;',
  'SELECT * FROM pk_i_128;',
  'SELECT * FROM pk_i_256;',
  'SELECT * FROM pk_bool;',
  'SELECT * FROM pk_string;',
  'SELECT * FROM pk_identity;',
  'SELECT * FROM pk_connection_id;',
  'SELECT * FROM pk_uuid;',
  'SELECT * FROM large_table;',
  'SELECT * FROM table_holds_table;',
];

function subscribeAllThen(
  conn: DbConnection,
  callback: (ctx: SubscriptionEventContext) => void
): void {
  subscribeTheseThen(conn, SUBSCRIBE_ALL, callback);
}

/** The identity the server assigned to `conn`, which is set once it has connected. */
function identityOf(conn: DbConnection): Identity {
  const identity = conn.identity;
  ensure(identity !== undefined, 'connection has no identity yet');
  return identity;
}

/** Record whether `call` committed, without failing the client if it did not. */
function recordCommitted(
  reducerName: string,
  call: Promise<void>,
  result: ResultRecorder
): void {
  call.then(
    () => result(OK),
    error =>
      result(
        err(new Error(`\`${reducerName}\` reducer failed: ${String(error)}`))
      )
  );
}

export async function execSubscribeAndCancel(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const cb = testCounter.addTest('unsubscribe_then_called');
  connectThen(dbName, testCounter, conn => {
    const handle = conn
      .subscriptionBuilder()
      .onApplied(
        once(() => {
          throw new Error('Subscription should never be applied');
        })
      )
      .onError(
        guard(ctx => {
          throw new Error(`Subscription errored: ${show(ctx.event)}`);
        })
      )
      .subscribe('SELECT * FROM one_u_8;');
    ensure(!handle.isActive(), 'handle should not be active');
    ensure(!handle.isEnded(), 'handle should not be ended');
    handle.unsubscribeThen(
      guard(() => {
        ensure(!handle.isActive(), 'handle should not be active');
        ensure(handle.isEnded(), 'handle should be ended');
        cb(OK);
      })
    );
  });
  await testCounter.waitForAll();
}

export async function execSubscribeAndUnsubscribe(
  dbName: string
): Promise<void> {
  const testCounter = new TestCounter();
  const cb = testCounter.addTest('unsubscribe_then_called');
  connectThen(dbName, testCounter, conn => {
    void assertCommitted('insert_one_u8', conn.reducers.insertOneU8({ n: 1 }));
    const handle = conn
      .subscriptionBuilder()
      .onApplied(
        once((ctx: SubscriptionEventContext) => {
          ensure(handle.isActive(), 'handle should be active');
          ensure(!handle.isEnded(), 'handle should not be ended');
          ensure(ctx.db.oneU8.count() === 1n, 'expected one row in one_u_8');
          handle.unsubscribeThen(
            guard((ectx: SubscriptionEventContext) => {
              ensure(!handle.isActive(), 'handle should not be active');
              ensure(handle.isEnded(), 'handle should be ended');
              ensure(
                ectx.db.oneU8.count() === 0n,
                'expected no rows in one_u_8'
              );
              cb(OK);
            })
          );
        })
      )
      .onError(
        guard(ctx => {
          throw new Error(`Subscription errored: ${show(ctx.event)}`);
        })
      )
      .subscribe('SELECT * FROM one_u_8;');
    ensure(!handle.isActive(), 'handle should not be active');
    ensure(!handle.isEnded(), 'handle should not be ended');
  });
  await testCounter.waitForAll();
}

export async function execSubscriptionErrorSmokeTest(
  dbName: string
): Promise<void> {
  const testCounter = new TestCounter();
  const cb = testCounter.addTest('error_callback_is_called');
  connectThen(dbName, testCounter, conn => {
    const handle = conn
      .subscriptionBuilder()
      .onApplied(
        once(() => {
          throw new Error('Subscription should never be applied');
        })
      )
      .onError(guard(() => cb(OK)))
      .subscribe('SELEcCT * FROM one_u8;'); // intentional typo
    ensure(!handle.isActive(), 'handle should not be active');
    ensure(!handle.isEnded(), 'handle should not be ended');
  });
  await testCounter.waitForAll();
}

/**
 * This tests that we can:
 * - Pass primitive types to reducers.
 * - Deserialize primitive types in rows and in reducer arguments.
 * - Observe `onInsert` callbacks with appropriate reducer events.
 */
export async function execInsertPrimitive(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      insertOne(ctx, testCounter, S.OneU8, 0);
      insertOne(ctx, testCounter, S.OneU16, 0);
      insertOne(ctx, testCounter, S.OneU32, 0);
      insertOne(ctx, testCounter, S.OneU64, 0n);
      insertOne(ctx, testCounter, S.OneU128, 0n);
      insertOne(ctx, testCounter, S.OneU256, 0n);

      insertOne(ctx, testCounter, S.OneI8, 0);
      insertOne(ctx, testCounter, S.OneI16, 0);
      insertOne(ctx, testCounter, S.OneI32, 0);
      insertOne(ctx, testCounter, S.OneI64, 0n);
      insertOne(ctx, testCounter, S.OneI128, 0n);
      insertOne(ctx, testCounter, S.OneI256, 0n);

      insertOne(ctx, testCounter, S.OneBool, false);

      insertOne(ctx, testCounter, S.OneF32, 0.0);
      insertOne(ctx, testCounter, S.OneF64, 0.0);

      insertOne(ctx, testCounter, S.OneString, '');

      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
}

/** This tests that we can observe `onDelete` callbacks. */
export async function execDeletePrimitive(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      insertThenDeleteOne(ctx, testCounter, U.UniqueU8, 0, 0xbeef);
      insertThenDeleteOne(ctx, testCounter, U.UniqueU16, 0, 0xbeef);
      insertThenDeleteOne(ctx, testCounter, U.UniqueU32, 0, 0xbeef);
      insertThenDeleteOne(ctx, testCounter, U.UniqueU64, 0n, 0xbeef);
      insertThenDeleteOne(ctx, testCounter, U.UniqueU128, 0n, 0xbeef);
      insertThenDeleteOne(ctx, testCounter, U.UniqueU256, 0n, 0xbeef);

      insertThenDeleteOne(ctx, testCounter, U.UniqueI8, 0, 0xbeef);
      insertThenDeleteOne(ctx, testCounter, U.UniqueI16, 0, 0xbeef);
      insertThenDeleteOne(ctx, testCounter, U.UniqueI32, 0, 0xbeef);
      insertThenDeleteOne(ctx, testCounter, U.UniqueI64, 0n, 0xbeef);
      insertThenDeleteOne(ctx, testCounter, U.UniqueI128, 0n, 0xbeef);
      insertThenDeleteOne(ctx, testCounter, U.UniqueI256, 0n, 0xbeef);

      insertThenDeleteOne(ctx, testCounter, U.UniqueBool, false, 0xbeef);

      insertThenDeleteOne(ctx, testCounter, U.UniqueString, '', 0xbeef);

      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
  assertAllTablesEmpty(connection);
}

/** This tests that we can distinguish between `onUpdate` and `onDelete` callbacks for tables with primary keys. */
export async function execUpdatePrimitive(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      insertUpdateDeleteOne(ctx, testCounter, Pk.PkU8, 0, 0xbeef, 0xbabe);
      insertUpdateDeleteOne(ctx, testCounter, Pk.PkU16, 0, 0xbeef, 0xbabe);
      insertUpdateDeleteOne(ctx, testCounter, Pk.PkU32, 0, 0xbeef, 0xbabe);
      insertUpdateDeleteOne(ctx, testCounter, Pk.PkU64, 0n, 0xbeef, 0xbabe);
      insertUpdateDeleteOne(ctx, testCounter, Pk.PkU128, 0n, 0xbeef, 0xbabe);
      insertUpdateDeleteOne(ctx, testCounter, Pk.PkU256, 0n, 0xbeef, 0xbabe);

      insertUpdateDeleteOne(ctx, testCounter, Pk.PkI8, 0, 0xbeef, 0xbabe);
      insertUpdateDeleteOne(ctx, testCounter, Pk.PkI16, 0, 0xbeef, 0xbabe);
      insertUpdateDeleteOne(ctx, testCounter, Pk.PkI32, 0, 0xbeef, 0xbabe);
      insertUpdateDeleteOne(ctx, testCounter, Pk.PkI64, 0n, 0xbeef, 0xbabe);
      insertUpdateDeleteOne(ctx, testCounter, Pk.PkI128, 0n, 0xbeef, 0xbabe);
      insertUpdateDeleteOne(ctx, testCounter, Pk.PkI256, 0n, 0xbeef, 0xbabe);

      insertUpdateDeleteOne(ctx, testCounter, Pk.PkBool, false, 0xbeef, 0xbabe);

      insertUpdateDeleteOne(ctx, testCounter, Pk.PkString, '', 0xbeef, 0xbabe);

      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
  assertAllTablesEmpty(connection);
}

/** This tests that we can serialize and deserialize `Identity` in various contexts. */
export async function execInsertIdentity(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      insertOne(ctx, testCounter, S.OneIdentity, Identity.zero());
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
}

/** This tests that we can retrieve and use the caller's `Identity` from the reducer context. */
export async function execInsertCallerIdentity(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      onInsertOne(
        ctx,
        testCounter,
        S.OneIdentity,
        identityOf(conn),
        'insert_caller_one_identity'
      );
      void assertCommitted(
        'insert_caller_one_identity',
        ctx.reducers.insertCallerOneIdentity({})
      );
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
}

/** This test doesn't add much alongside `execInsertIdentity` and `execDeletePrimitive`, but it's here for symmetry. */
export async function execDeleteIdentity(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      insertThenDeleteOne(
        ctx,
        testCounter,
        U.UniqueIdentity,
        identityOf(conn),
        0xbeef
      );
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
  assertAllTablesEmpty(connection);
}

/** This tests that we can distinguish between `onDelete` and `onUpdate` events for tables with `Identity` primary keys. */
export async function execUpdateIdentity(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      insertUpdateDeleteOne(
        ctx,
        testCounter,
        Pk.PkIdentity,
        identityOf(conn),
        0xbeef,
        0xbabe
      );
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
  assertAllTablesEmpty(connection);
}

/** This tests that we can serialize and deserialize `ConnectionId` in various contexts. */
export async function execInsertConnectionId(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      insertOne(ctx, testCounter, S.OneConnectionId, conn.connectionId);
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
}

/** This tests that we can serialize and deserialize `ConnectionId` in various contexts. */
export async function execInsertCallerConnectionId(
  dbName: string
): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      onInsertOne(
        ctx,
        testCounter,
        S.OneConnectionId,
        conn.connectionId,
        'insert_caller_one_connection_id'
      );
      void assertCommitted(
        'insert_caller_one_connection_id',
        ctx.reducers.insertCallerOneConnectionId({})
      );
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
}

/** This test doesn't add much alongside `execInsertConnectionId` and `execDeletePrimitive`, but it's here for symmetry. */
export async function execDeleteConnectionId(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      insertThenDeleteOne(
        ctx,
        testCounter,
        U.UniqueConnectionId,
        conn.connectionId,
        0xbeef
      );
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
  assertAllTablesEmpty(connection);
}

/** This tests that we can distinguish between `onDelete` and `onUpdate` events for tables with `ConnectionId` primary keys. */
export async function execUpdateConnectionId(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connect(dbName, testCounter);
  subscribeAllThen(connection, ctx => {
    insertUpdateDeleteOne(
      ctx,
      testCounter,
      Pk.PkConnectionId,
      new ConnectionId(0n),
      0xbeef,
      0xbabe
    );
    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
  });
  await testCounter.waitForAll();
  assertAllTablesEmpty(connection);
}

export async function execInsertTimestamp(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      insertOne(ctx, testCounter, S.OneTimestamp, fixedTestTimestamp());
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
}

export async function execInsertCallTimestamp(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      let onInsertResult: ResultRecorder | undefined =
        testCounter.addTest('on_insert');
      ctx.db.oneTimestamp.onInsert(
        guard((ctx: EventContext, row) => {
          const record = onInsertResult;
          ensure(record !== undefined, 'on_insert fired twice');
          onInsertResult = undefined;
          record(
            check(() => {
              expectReducerEvent(ctx, 'insert_call_timestamp');
              ensure(ctx.event.tag === 'Reducer', 'expected a reducer event');
              assertEq(ctx.event.value.timestamp, row.t, 'reducer timestamp');
            })
          );
        })
      );
      void assertCommitted(
        'insert_call_timestamp',
        ctx.reducers.insertCallTimestamp({})
      );
    });
    subAppliedNothingResult(check(() => assertAllTablesEmpty(conn)));
  });
  await testCounter.waitForAll();
}

/** This tests that we can serialize and deserialize `Uuid` in various contexts. */
export async function execInsertUuid(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      insertOne(ctx, testCounter, S.OneUuid, Uuid.NIL);
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
}

/** Disabled in the Rust client too: its body is commented out there. */
export async function execInsertCallerUuidV4(_dbName: string): Promise<void> {}

/** Disabled in the Rust client too: its body is empty there. */
export async function execInsertCallerUuidV7(_dbName: string): Promise<void> {}

/** This test doesn't add much alongside `execInsertUuid` and `execDeletePrimitive`, but it's here for symmetry. */
export async function execDeleteUuid(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connectThen(dbName, testCounter, conn => {
    subscribeAllThen(conn, ctx => {
      insertThenDeleteOne(ctx, testCounter, U.UniqueUuid, Uuid.NIL, 0xbeef);
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });
  await testCounter.waitForAll();
  assertAllTablesEmpty(connection);
}

/** This tests that we can distinguish between `onDelete` and `onUpdate` events for tables with `Uuid` primary keys. */
export async function execUpdateUuid(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connect(dbName, testCounter);
  subscribeAllThen(connection, ctx => {
    insertUpdateDeleteOne(
      ctx,
      testCounter,
      Pk.PkUuid,
      Uuid.NIL,
      0xbeef,
      0xbabe
    );
    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
  });
  await testCounter.waitForAll();
  assertAllTablesEmpty(connection);
}

/** This tests that we can observe reducer callbacks for successful reducer runs. */
export async function execOnReducer(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connect(dbName, testCounter);
  const reducerResult = testCounter.addTest('reducer-callback');
  const value = 128;

  subscribeAllThen(connection, ctx => {
    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    ctx.reducers.insertOneU8({ n: value }).then(
      () =>
        reducerResult(
          check(() => {
            const count = connection.db.oneU8.count();
            ensure(
              count === 1n,
              `Expected 1 row in table OneU8, but found ${count}`
            );
            const row = [...connection.db.oneU8.iter()][0];
            ensure(
              row.n === value,
              `Unexpected row value. Expected ${value} but found ${show(row)}`
            );
          })
        ),
      error =>
        reducerResult(err(new Error(`Unexpected status: ${String(error)}`)))
    );
  });
  await testCounter.waitForAll();
}

/** This tests that we can observe reducer callbacks for failed reducers. */
export async function execFailReducer(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const reducerSuccessResult = testCounter.addTest('reducer-callback-success');
  const reducerFailResult = testCounter.addTest('reducer-callback-failure');
  const connection = connect(dbName, testCounter);

  const key = 128;
  const initialData = 0xbeef;
  const failData = 0xbabe;

  const checkRow = () => {
    const count = connection.db.pkU8.count();
    ensure(count === 1n, `Expected 1 row in table PkU8, but found ${count}`);
    const row = [...connection.db.pkU8.iter()][0];
    ensure(
      row.n === key && row.data === initialData,
      `Unexpected row value. Expected (${key}, ${initialData}) but found ${show(row)}`
    );
  };

  // We'll call the reducer `insert_pk_u8` twice with the same key,
  // listening for a success the first time and a failure the second.
  subscribeAllThen(connection, ctx => {
    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));

    // First call: should succeed.
    ctx.reducers.insertPkU8({ n: key, data: initialData }).then(
      () => {
        reducerSuccessResult(check(checkRow));

        // Second call with same key: should fail (duplicate primary key).
        connection.reducers.insertPkU8({ n: key, data: failData }).then(
          () =>
            reducerFailResult(
              err(
                new Error(
                  'Expected reducer `insert_pk_u8` to error or panic, but got a successful return'
                )
              )
            ),
          () => reducerFailResult(check(checkRow))
        );
      },
      error =>
        reducerSuccessResult(
          err(new Error(`Expected success but got ${String(error)}`))
        )
    );
  });
  await testCounter.waitForAll();
}

/** This tests that we can serialize and deserialize `Vec<?>` in various contexts. */
export async function execInsertVec(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connect(dbName, testCounter);
  subscribeAllThen(connection, ctx => {
    insertOne(ctx, testCounter, S.VecU8, new Uint8Array([0, 1]));
    insertOne(ctx, testCounter, S.VecU16, [0, 1]);
    insertOne(ctx, testCounter, S.VecU32, [0, 1]);
    insertOne(ctx, testCounter, S.VecU64, [0n, 1n]);
    insertOne(ctx, testCounter, S.VecU128, [0n, 1n]);
    insertOne(ctx, testCounter, S.VecU256, [0n, 1n]);

    insertOne(ctx, testCounter, S.VecI8, [0, 1]);
    insertOne(ctx, testCounter, S.VecI16, [0, 1]);
    insertOne(ctx, testCounter, S.VecI32, [0, 1]);
    insertOne(ctx, testCounter, S.VecI64, [0n, 1n]);
    insertOne(ctx, testCounter, S.VecI128, [0n, 1n]);
    insertOne(ctx, testCounter, S.VecI256, [0n, 1n]);

    insertOne(ctx, testCounter, S.VecBool, [false, true]);

    insertOne(ctx, testCounter, S.VecF32, [0.0, 1.0]);
    insertOne(ctx, testCounter, S.VecF64, [0.0, 1.0]);

    insertOne(ctx, testCounter, S.VecString, ['zero', 'one']);

    insertOne(ctx, testCounter, S.VecIdentity, [identityOf(connection)]);
    insertOne(ctx, testCounter, S.VecConnectionId, [connection.connectionId]);

    insertOne(ctx, testCounter, S.VecTimestamp, [fixedTestTimestamp()]);

    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
  });
  await testCounter.waitForAll();
}

function everyPrimitiveStruct(): EveryPrimitiveStruct {
  // The numbers are intentionally chosen to have asymmetrical binary
  // representations with all bytes being non-zero.
  // This allows to catch endianness issues in BSATN implementations.
  const u128 = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10n;
  const u128Hi = 0x1112_1314_1516_1718_191a_1b1c_1d1e_1f20n;
  return {
    a: 0x01,
    b: 0x0102,
    c: 0x0102_0304,
    d: 0x0102_0304_0506_0708n,
    e: u128,
    // `u256::from_words(high, low)`.
    f: (u128 << 128n) | u128Hi,
    g: -0x01,
    h: -0x0102,
    i: -0x0102_0304,
    j: -0x0102_0304_0506_0708n,
    k: -u128,
    l: -((u128 << 128n) | u128Hi),
    m: false,
    n: 1.0,
    o: -1.0,
    p: 'string',
    q: Identity.zero(),
    r: new ConnectionId(0n),
    s: new Timestamp(9876543210n),
    t: new TimeDuration(-67_419_000_000_003n),
    u: new Uuid(u128),
  };
}

function everyVecStruct(): EveryVecStruct {
  return {
    a: new Uint8Array([]),
    b: [1],
    c: [2, 2],
    d: [3n, 3n, 3n],
    e: [4n, 4n, 4n, 4n],
    f: [5n, 5n, 5n, 5n, 5n],
    g: [-1],
    h: [-2, -2],
    i: [-3, -3, -3],
    j: [-4n, -4n, -4n, -4n],
    k: [-5n, -5n, -5n, -5n, -5n],
    l: [-6n, -6n, -6n, -6n, -6n, -6n],
    m: [false, true, true, false],
    n: [0.0, -1.0, 1.0, -2.0, 2.0],
    o: [0.0, -0.5, 0.5, -1.5, 1.5],
    p: ['vec', 'of', 'strings'],
    q: [Identity.zero()],
    r: [new ConnectionId(0n)],
    s: [new Timestamp(9876543210n)],
    t: [new TimeDuration(-67_419_000_000_003n)],
    u: [Uuid.NIL],
  };
}

function largeTable(): LargeTable {
  return {
    a: 0,
    b: 1,
    c: 2,
    d: 3n,
    e: 4n,
    f: 5n,
    g: 0,
    h: -1,
    i: -2,
    j: -3n,
    k: -4n,
    l: -5n,
    m: false,
    n: 0.0,
    o: 1.0,
    p: 'string',
    q: { tag: 'Zero' },
    r: { tag: 'Bool', value: false },
    s: {},
    t: { b: 0b10101010 },
    u: everyPrimitiveStruct(),
    v: everyVecStruct(),
  };
}

/**
 * This tests that we can serialize and deserialize `Option`s of various payload types which are `Some`.
 *
 * This must be a separate test from `execInsertOptionNone`,
 * as `insertOne` cannot handle running multiple tests for the same table in parallel.
 */
export async function execInsertOptionSome(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connect(dbName, testCounter);
  subscribeAllThen(connection, ctx => {
    insertOne(ctx, testCounter, S.OptionI32, 0);
    insertOne(ctx, testCounter, S.OptionString, 'string');
    insertOne(ctx, testCounter, S.OptionIdentity, identityOf(connection));
    insertOne(ctx, testCounter, S.OptionSimpleEnum, { tag: 'Zero' });
    insertOne(
      ctx,
      testCounter,
      S.OptionEveryPrimitiveStruct,
      everyPrimitiveStruct()
    );
    insertOne(ctx, testCounter, S.OptionVecOptionI32, [0, undefined]);
    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
  });
  await testCounter.waitForAll();
}

/**
 * This tests that we can serialize and deserialize `Option`s of various payload types which are `None`.
 *
 * This must be a separate test from `execInsertOptionSome`,
 * as `insertOne` cannot handle running multiple tests for the same table in parallel.
 */
export async function execInsertOptionNone(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connect(dbName, testCounter);
  subscribeAllThen(connection, ctx => {
    insertOne(ctx, testCounter, S.OptionI32, undefined);
    insertOne(ctx, testCounter, S.OptionString, undefined);
    insertOne(ctx, testCounter, S.OptionIdentity, undefined);
    insertOne(ctx, testCounter, S.OptionSimpleEnum, undefined);
    insertOne(ctx, testCounter, S.OptionEveryPrimitiveStruct, undefined);
    insertOne(ctx, testCounter, S.OptionVecOptionI32, undefined);
    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
  });
  await testCounter.waitForAll();
}

/** This tests that we can serialize and deserialize structs in various contexts. */
export async function execInsertStruct(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connect(dbName, testCounter);
  subscribeAllThen(connection, ctx => {
    insertOne(ctx, testCounter, S.OneUnitStruct, {});
    insertOne(ctx, testCounter, S.OneByteStruct, { b: 0 });
    insertOne(
      ctx,
      testCounter,
      S.OneEveryPrimitiveStruct,
      everyPrimitiveStruct()
    );
    insertOne(ctx, testCounter, S.OneEveryVecStruct, everyVecStruct());

    insertOne(ctx, testCounter, S.VecUnitStruct, [{}]);
    insertOne(ctx, testCounter, S.VecByteStruct, [{ b: 0 }]);
    insertOne(ctx, testCounter, S.VecEveryPrimitiveStruct, [
      everyPrimitiveStruct(),
    ]);
    insertOne(ctx, testCounter, S.VecEveryVecStruct, [everyVecStruct()]);

    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
  });
  await testCounter.waitForAll();
}

/** This tests that we can serialize and deserialize C-style enums in various contexts. */
export async function execInsertSimpleEnum(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connect(dbName, testCounter);
  subscribeAllThen(connection, ctx => {
    insertOne(ctx, testCounter, S.OneSimpleEnum, { tag: 'One' });
    insertOne(ctx, testCounter, S.VecSimpleEnum, [
      { tag: 'Zero' },
      { tag: 'One' },
      { tag: 'Two' },
    ]);
    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
  });
  await testCounter.waitForAll();
}

/** This tests that we can serialize and deserialize sum types in various contexts. */
export async function execInsertEnumWithPayload(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connect(dbName, testCounter);
  subscribeAllThen(connection, ctx => {
    insertOne(ctx, testCounter, S.OneEnumWithPayload, { tag: 'U8', value: 0 });
    insertOne(ctx, testCounter, S.VecEnumWithPayload, [
      { tag: 'U8', value: 0 },
      { tag: 'U16', value: 1 },
      { tag: 'U32', value: 2 },
      { tag: 'U64', value: 3n },
      { tag: 'U128', value: 4n },
      { tag: 'U256', value: 5n },
      { tag: 'I8', value: 0 },
      { tag: 'I16', value: -1 },
      { tag: 'I32', value: -2 },
      { tag: 'I64', value: -3n },
      { tag: 'I128', value: -4n },
      { tag: 'I128', value: -5n },
      { tag: 'Bool', value: true },
      { tag: 'F32', value: 0.0 },
      { tag: 'F64', value: 100.0 },
      { tag: 'Str', value: 'enum holds string' },
      { tag: 'Identity', value: identityOf(connection) },
      { tag: 'Bytes', value: new Uint8Array([0xde, 0xad, 0xbe, 0xef]) },
      { tag: 'Strings', value: ['enum', 'of', 'vec', 'of', 'strings'] },
      {
        tag: 'SimpleEnums',
        value: [{ tag: 'Zero' }, { tag: 'One' }, { tag: 'Two' }],
      },
    ]);
    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
  });
  await testCounter.waitForAll();
}

/** This tests that the test machinery itself is functional and can detect failures. */
export async function execShouldFail(_dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const fail = testCounter.addTest('should-fail');
  fail(err(new Error('This is an intentional failure')));
  await testCounter.waitForAll();
}

/**
 * This test invokes a reducer with many arguments of many types,
 * and observes a callback for an inserted table with many columns of many types.
 */
export async function execInsertDeleteLargeTable(
  dbName: string
): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connect(dbName, testCounter);
  let insertResult: ResultRecorder | undefined =
    testCounter.addTest('insert-large-table');
  let deleteResult: ResultRecorder | undefined =
    testCounter.addTest('delete-large-table');

  subscribeAllThen(connection, ctx => {
    const table = ctx.db.largeTable;
    table.onInsert(
      guard((ctx: EventContext, inserted) => {
        if (!insertResult) {
          return;
        }
        const record = insertResult;
        insertResult = undefined;
        record(
          check(() => {
            assertEq(largeTable(), inserted, 'inserted row');
            expectReducerEvent(ctx, 'insert_large_table');
            // Now we'll delete the row we just inserted and check that the delete callback is called.
            void assertCommitted(
              'delete_large_table',
              ctx.reducers.deleteLargeTable(largeTable())
            );
          })
        );
      })
    );
    table.onDelete(
      guard((ctx: EventContext, row) => {
        if (!deleteResult) {
          return;
        }
        const record = deleteResult;
        deleteResult = undefined;
        record(
          check(() => {
            assertEq(largeTable(), row, 'deleted row');
            expectReducerEvent(ctx, 'delete_large_table');
          })
        );
      })
    );
    void assertCommitted(
      'insert_large_table',
      ctx.reducers.insertLargeTable(largeTable())
    );
    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
  });
  await testCounter.waitForAll();
}

export async function execInsertPrimitivesAsStrings(
  dbName: string
): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connect(dbName, testCounter);
  let result: ResultRecorder | undefined = testCounter.addTest(
    'insert-primitives-as-strings'
  );

  subscribeAllThen(connection, ctx => {
    const s = everyPrimitiveStruct();
    // The module formats each field with its own language's formatting;
    // every module language produces the same strings as Rust's `to_string`.
    const strings = [
      s.a.toString(),
      s.b.toString(),
      s.c.toString(),
      s.d.toString(),
      s.e.toString(),
      s.f.toString(),
      s.g.toString(),
      s.h.toString(),
      s.i.toString(),
      s.j.toString(),
      s.k.toString(),
      s.l.toString(),
      s.m.toString(),
      s.n.toString(),
      s.o.toString(),
      s.p.toString(),
      s.q.toHexString(),
      s.r.toHexString(),
      '1970-01-01T02:44:36.543210+00:00',
      s.t.toString(),
      s.u.toString(),
    ];

    ctx.db.vecString.onInsert(
      guard((ctx: EventContext, row) => {
        if (!result) {
          return;
        }
        const record = result;
        result = undefined;
        record(
          check(() => {
            assertEq(strings, row.s, 'strings');
            expectReducerEvent(ctx, 'insert_primitives_as_strings');
          })
        );
      })
    );
    void assertCommitted(
      'insert_primitives_as_strings',
      ctx.reducers.insertPrimitivesAsStrings({ s })
    );
    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
  });
  await testCounter.waitForAll();
}

/**
 * Part of the `reauth` test: connect to get new credentials, and keep the token.
 * The Rust client saves the token to a credentials file; a process-local variable
 * serves the same purpose here, since both parts run in one process.
 */
async function execReauthPart1(dbName: string): Promise<string> {
  const testCounter = new TestCounter();
  const saveResult = testCounter.addTest('save-credentials');
  let saved: string | undefined;
  DbConnection.builder()
    .onConnect(
      guard((_conn: DbConnection, _identity: Identity, token: string) => {
        saved = token;
        saveResult(OK);
      })
    )
    .onConnectError(
      guard((_ctx, error: Error) => {
        throw new Error(`Connect failed: ${String(error)}`);
      })
    )
    .withDatabaseName(dbName)
    .withUri(SERVER_URL)
    .build();
  await testCounter.waitForAll();
  ensure(saved !== undefined, 'no token was saved');
  return saved;
}

/** Part of the `reauth` test: connect with the saved token and check it is returned. */
async function execReauthPart2(dbName: string, token: string): Promise<void> {
  const testCounter = new TestCounter();
  const credsMatchResult = testCounter.addTest('creds-match');
  DbConnection.builder()
    .onConnect(
      guard((_conn: DbConnection, _identity: Identity, recvToken: string) => {
        credsMatchResult(check(() => assertEq(token, recvToken, 'token')));
      })
    )
    .onConnectError(
      guard((_ctx, error: Error) => {
        throw new Error(`Connect failed: ${String(error)}`);
      })
    )
    .withDatabaseName(dbName)
    .withToken(token)
    .withUri(SERVER_URL)
    .build();
  await testCounter.waitForAll();
}

export async function execReauth(dbName: string): Promise<void> {
  const token = await execReauthPart1(dbName);
  await execReauthPart2(dbName, token);
}

/** Ensure a new connection gets a different connection id. */
export async function execReconnectDifferentConnectionId(
  dbName: string
): Promise<void> {
  const initialTestCounter = new TestCounter();
  const initialConnectResult = initialTestCounter.addTest('connect');

  const disconnectTestCounter = new TestCounter();
  const disconnectResult = disconnectTestCounter.addTest('disconnect');

  const initialConnection = DbConnection.builder()
    .withDatabaseName(dbName)
    .withUri(SERVER_URL)
    .onConnectError(
      guard((_ctx, error: Error) => {
        throw new Error(`on_connect_error: ${String(error)}`);
      })
    )
    .onConnect(guard(() => initialConnectResult(OK)))
    .onDisconnect(
      once((_ctx, error?: Error) => {
        disconnectResult(error === undefined ? OK : err(error));
      })
    )
    .build();

  await initialTestCounter.waitForAll();

  const myConnectionId = initialConnection.connectionId;

  initialConnection.disconnect();

  await disconnectTestCounter.waitForAll();

  const reconnectTestCounter = new TestCounter();
  const reconnectResult = reconnectTestCounter.addTest('reconnect');
  const addrAfterReconnectResult = reconnectTestCounter.addTest(
    'addr_after_reconnect'
  );

  DbConnection.builder()
    .withDatabaseName(dbName)
    .withUri(SERVER_URL)
    .onConnectError(
      guard((_ctx, error: Error) => {
        throw new Error(`on_connect_error: ${String(error)}`);
      })
    )
    .onConnect(
      guard((conn: DbConnection) => {
        reconnectResult(OK);
        // A new connection should have a different connection id.
        addrAfterReconnectResult(
          check(() =>
            ensure(
              !conn.connectionId.isEqual(myConnectionId),
              'reconnected with the same connection id'
            )
          )
        );
      })
    )
    .build();
  await reconnectTestCounter.waitForAll();
}

export async function execCallerAlwaysNotified(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const noOpResult = testCounter.addTest('notified_of_no_op_reducer');
  const connection = connect(dbName, testCounter);
  recordCommitted(
    'no_op_succeeds',
    connection.reducers.noOpSucceeds({}),
    noOpResult
  );
  await testCounter.waitForAll();
}

/**
 * Duplicates the test `insert-primitive`,
 * but using `subscribeToAllTables` rather than an explicit query set.
 */
export async function execSubscribeAllSelectStar(
  dbName: string
): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const connection = connect(dbName, testCounter);

  connection
    .subscriptionBuilder()
    .onApplied(
      once((ctx: SubscriptionEventContext) => {
        insertOne(ctx, testCounter, S.OneU8, 0);
        insertOne(ctx, testCounter, S.OneU16, 0);
        insertOne(ctx, testCounter, S.OneU32, 0);
        insertOne(ctx, testCounter, S.OneU64, 0n);
        insertOne(ctx, testCounter, S.OneU128, 0n);
        insertOne(ctx, testCounter, S.OneU256, 0n);

        insertOne(ctx, testCounter, S.OneI8, 0);
        insertOne(ctx, testCounter, S.OneI16, 0);
        insertOne(ctx, testCounter, S.OneI32, 0);
        insertOne(ctx, testCounter, S.OneI64, 0n);
        insertOne(ctx, testCounter, S.OneI128, 0n);
        insertOne(ctx, testCounter, S.OneI256, 0n);

        insertOne(ctx, testCounter, S.OneBool, false);

        insertOne(ctx, testCounter, S.OneF32, 0.0);
        insertOne(ctx, testCounter, S.OneF64, 0.0);

        insertOne(ctx, testCounter, S.OneString, '');

        subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
      })
    )
    .onError(
      guard(ctx => {
        throw new Error(`Subscription error: ${show(ctx.event)}`);
      })
    )
    .subscribeToAllTables();

  await testCounter.waitForAll();
}

export async function execSortedUuidsInsert(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest('sorted-uuids-insert');
  let rowsDrained = 0;
  let rowsDrainedResult: ResultRecorder | undefined = testCounter.addTest(
    'sorted-uuids-insert-rows-drained'
  );

  const connection = connect(dbName, testCounter);

  subscribeAllThen(connection, ctx => {
    // The reducer result can arrive before the client has finished applying the 1000
    // row burst. Waiting for the final insert keeps teardown from racing the stream.
    ctx.db.pkUuid.onInsert(
      guard(() => {
        rowsDrained += 1;
        if (rowsDrained === 1000 && rowsDrainedResult) {
          const done = rowsDrainedResult;
          rowsDrainedResult = undefined;
          done(OK);
        }
      })
    );
    // The Rust client registers this result from inside its reducer callback.
    const callbackResult = testCounter.addTest('sorted-uuids-insert-callback');
    recordCommitted(
      'sorted_uuids_insert',
      ctx.reducers.sortedUuidsInsert({}),
      callbackResult
    );

    subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
  });

  await testCounter.waitForAll();
}

export async function execCallerAliceReceivesReducerCallbackButNotBob(
  dbName: string
): Promise<void> {
  const checkVal = <T>(val: T, eq: T) =>
    ensure(
      val === eq,
      `wrong value received: \`${String(val)}\`, expected: \`${String(eq)}\``
    );

  const counter = new TestCounter();
  const preInsCounter = new TestCounter();

  // Have two actors, Alice and Bob, connect to the module.
  // For each actor, subscribe to all tables, and watch `one_u_8` and `one_u_16`.
  const conns = (['alice', 'bob'] as const).map(who => {
    const conn = connectWithThen(
      dbName,
      preInsCounter,
      who,
      b => b,
      () => {}
    );
    const subApplied = preInsCounter.addTest(`sub_applied_${who}`);

    subscribeAllThen(conn, ctx => {
      subApplied(OK);

      // Test that we are notified when a row is inserted.
      let oneU8Inserted: ResultRecorder | undefined = counter.addTest(
        `one_u8_inserted_${who}`
      );
      ctx.db.oneU8.onInsert(
        guard((_ctx: EventContext, row) => {
          putResult(
            { current: oneU8Inserted },
            check(() => checkVal(row.n, 42))
          );
          oneU8Inserted = undefined;
        })
      );
      let oneU16Inserted: ResultRecorder | undefined = counter.addTest(
        `one_u16_inserted_${who}`
      );
      const isAlice = who === 'alice';
      ctx.db.oneU16.onInsert(
        guard((event: EventContext, row) => {
          putResult(
            { current: oneU16Inserted },
            check(() => {
              // The caller sees a reducer event; other clients see a transaction.
              if (isAlice) {
                ensure(
                  event.event.tag === 'Reducer',
                  `alice's event should be Reducer, but found ${event.event.tag}`
                );
              } else {
                ensure(
                  event.event.tag === 'Transaction',
                  `bob's event should be Transaction, but found ${event.event.tag}`
                );
              }
              checkVal(row.n, 24);
            })
          );
          oneU16Inserted = undefined;
        })
      );
    });
    return conn;
  });

  // Ensure both have finished connecting and subscribing, so that there isn't a race
  // between Alice calling the reducer and Bob connecting or either subscription applying.
  await preInsCounter.waitForAll();

  // Alice calls a reducer. This should cause a row callback for Alice and for Bob,
  // but only Alice gets the reducer result.
  const aliceGetsReducerCallback = counter.addTest(
    'gets_reducer_callback_alice'
  );
  conns[0].reducers.insertOneU8({ n: 42 }).then(
    () => aliceGetsReducerCallback(OK),
    error =>
      fatal(
        new Error(`\`insert_one_u8\` reducer did not commit: ${String(error)}`)
      )
  );

  void assertCommitted(
    'insert_one_u16',
    conns[0].reducers.insertOneU16({ n: 24 })
  );

  await counter.waitForAll();

  // For the integrity of the test, ensure that Alice != Bob.
  ensure(
    !identityOf(conns[0]).isEqual(identityOf(conns[1])),
    'alice and bob have the same identity'
  );
}

export async function execRowDeduplication(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );

  const ins24Result = {
    current: testCounter.addTest('ins_24') as ResultRecorder | undefined,
  };
  const ins42Result = {
    current: testCounter.addTest('ins_42') as ResultRecorder | undefined,
  };
  const del24Result = {
    current: testCounter.addTest('del_24') as ResultRecorder | undefined,
  };
  const upd42Result = {
    current: testCounter.addTest('upd_42') as ResultRecorder | undefined,
  };

  const conn = connectThen(dbName, testCounter, conn => {
    const queries = [
      'SELECT * FROM pk_u_32 WHERE pk_u_32.n < 100;',
      'SELECT * FROM pk_u_32 WHERE pk_u_32.n < 200;',
    ];

    // We expect at most a single `onX` callback per row.
    // If we receive duplicate callbacks, there's a problem with row deduplication
    // and `putResult` will throw.
    conn.db.pkU32.onInsert(
      guard((ctx: EventContext, i) => {
        switch (i.n) {
          case 24:
            putResult(ins24Result, OK);
            // Trigger the delete we expect.
            void assertCommitted('delete_pk_u32', Pk.PkU32.delete(ctx, 24));
            break;
          case 42:
            putResult(ins42Result, OK);
            // Trigger the update we expect.
            void assertCommitted(
              'update_pk_u32',
              Pk.PkU32.update(ctx, 42, 0xfeeb)
            );
            break;
          default:
            throw new Error('only 24 and 42 were expected insertions');
        }
      })
    );

    conn.db.pkU32.onDelete(
      guard((_ctx: EventContext, d) => {
        switch (d.n) {
          case 24:
            putResult(del24Result, OK);
            break;
          case 42:
            throw new Error(
              'should not have received delete for 42, only update'
            );
          default:
            throw new Error(`only 24 and 42 were expected rows, got: ${d.n}`);
        }
      })
    );

    conn.db.pkU32.onUpdate(
      guard((_ctx: EventContext, d, i) => {
        if (d.n === 24 && i.n === 24) {
          throw new Error(
            'should not have received update for 24, only delete'
          );
        } else if (
          d.n === 42 &&
          i.n === 42 &&
          d.data === 0xbeef &&
          i.data === 0xfeeb
        ) {
          putResult(upd42Result, OK);
        } else {
          throw new Error(
            `only 24 and 42 were expected rows, got: ${show([d, i])}`
          );
        }
      })
    );

    subscribeTheseThen(conn, queries, ctx => {
      void assertCommitted('insert_pk_u32', Pk.PkU32.insert(ctx, 24, 0xbeef));
      void assertCommitted('insert_pk_u32', Pk.PkU32.insert(ctx, 42, 0xbeef));
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
  });

  await testCounter.waitForAll();

  // Ensure we're not double counting anything.
  const table = conn.db.pkU32;
  ensure(
    table.count() === 1n,
    `expected 1 row in pk_u_32, found ${table.count()}`
  );
  ensure(table.n.find(24) === null, 'row 24 should have been deleted');
  assertEq({ n: 42, data: 0xfeeb }, table.n.find(42), 'row 42');
}

export async function execRowDeduplicationJoinRAndS(
  dbName: string
): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );

  const pkU32OnInsertResult = {
    current: testCounter.addTest('pk_u32_on_insert') as
      | ResultRecorder
      | undefined,
  };
  const pkU32OnUpdateResult = {
    current: testCounter.addTest('pk_u32_on_update') as
      | ResultRecorder
      | undefined,
  };
  const uniqueU32OnInsertResult = {
    current: testCounter.addTest('unique_u32_on_insert') as
      | ResultRecorder
      | undefined,
  };

  connectThen(dbName, testCounter, conn => {
    const queries = [
      'SELECT * FROM pk_u_32;',
      'SELECT unique_u_32.* FROM unique_u_32 JOIN pk_u_32 ON unique_u_32.n = pk_u_32.n;',
    ];

    // These never happen. In the case of `PkU32` we get an update instead.
    conn.db.uniqueU32.onDelete(
      guard(() => {
        throw new Error('we never delete a `UniqueU32`');
      })
    );
    conn.db.pkU32.onDelete(
      guard(() => {
        throw new Error('we never delete a `PkU32`');
      })
    );

    const KEY = 42;
    const DU = 0xbeef;
    const D1 = 50;
    const D2 = 100;

    // Here is where we start.
    subscribeTheseThen(conn, queries, ctx => {
      void assertCommitted('insert_pk_u32', Pk.PkU32.insert(ctx, KEY, D1));
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
    // We first get an insert for `PkU32` from the subscription callback,
    // and then update that row and insert into `UniqueU32`.
    conn.db.pkU32.onInsert(
      guard((ctx: EventContext, val) => {
        assertEq(KEY, val.n, 'pk_u_32.n');
        assertEq(D1, val.data, 'pk_u_32.data');
        putResult(pkU32OnInsertResult, OK);
        void assertCommitted(
          'insert_unique_u32_update_pk_u32',
          ctx.reducers.insertUniqueU32UpdatePkU32({
            n: KEY,
            dUnique: DU,
            dPk: D2,
          })
        );
      })
    );
    // This is caused by the reducer call above.
    conn.db.pkU32.onUpdate(
      guard((_ctx: EventContext, oldRow, newRow) => {
        assertEq(KEY, oldRow.n, 'old pk_u_32.n');
        assertEq(KEY, newRow.n, 'new pk_u_32.n');
        assertEq(D1, oldRow.data, 'old pk_u_32.data');
        assertEq(D2, newRow.data, 'new pk_u_32.data');
        putResult(pkU32OnUpdateResult, OK);
      })
    );
    // This is caused by the reducer call above.
    conn.db.uniqueU32.onInsert(
      guard((_ctx: EventContext, val) => {
        assertEq(KEY, val.n, 'unique_u_32.n');
        assertEq(DU, val.data, 'unique_u_32.data');
        putResult(uniqueU32OnInsertResult, OK);
      })
    );
  });

  await testCounter.waitForAll();
}

export async function execRowDeduplicationRJoinSAndRJoinT(
  dbName: string
): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );

  const pkU32OnInsertResult = {
    current: testCounter.addTest('pk_u32_on_insert') as
      | ResultRecorder
      | undefined,
  };
  const pkU32OnDeleteResult = {
    current: testCounter.addTest('pk_u32_on_delete') as
      | ResultRecorder
      | undefined,
  };
  const pkU32TwoOnInsertResult = {
    current: testCounter.addTest('pk_u32_two_on_insert') as
      | ResultRecorder
      | undefined,
  };

  let countUniqueU32OnInsert = 0;

  connectThen(dbName, testCounter, conn => {
    const queries = [
      'SELECT * FROM pk_u_32;',
      'SELECT * FROM pk_u_32_two;',
      'SELECT unique_u_32.* FROM unique_u_32 JOIN pk_u_32 ON unique_u_32.n = pk_u_32.n;',
      'SELECT unique_u_32.* FROM unique_u_32 JOIN pk_u_32_two ON unique_u_32.n = pk_u_32_two.n;',
    ];

    const KEY = 42;
    const DATA = 0xbeef;

    void assertCommitted(
      'insert_unique_u32',
      U.UniqueU32.insert(conn, KEY, DATA)
    );

    subscribeTheseThen(conn, queries, ctx => {
      void assertCommitted('insert_pk_u32', Pk.PkU32.insert(ctx, KEY, DATA));
      subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
    });
    conn.db.pkU32.onInsert(
      guard((ctx: EventContext, val) => {
        assertEq({ n: KEY, data: DATA }, val, 'pk_u_32 row');
        putResult(pkU32OnInsertResult, OK);
        void assertCommitted(
          'delete_pk_u32_insert_pk_u32_two',
          ctx.reducers.deletePkU32InsertPkU32Two({ n: KEY, data: DATA })
        );
      })
    );
    conn.db.pkU32Two.onInsert(
      guard((_ctx: EventContext, val) => {
        assertEq({ n: KEY, data: DATA }, val, 'pk_u_32_two row');
        putResult(pkU32TwoOnInsertResult, OK);
      })
    );
    conn.db.pkU32.onDelete(
      guard((_ctx: EventContext, val) => {
        assertEq({ n: KEY, data: DATA }, val, 'pk_u_32 row');
        putResult(pkU32OnDeleteResult, OK);
      })
    );
    conn.db.uniqueU32.onInsert(
      guard(() => {
        countUniqueU32OnInsert += 1;
      })
    );
    conn.db.uniqueU32.onDelete(
      guard(() => {
        throw new Error('unexpected unique_u_32 delete');
      })
    );
    conn.db.pkU32Two.onDelete(
      guard(() => {
        throw new Error('unexpected pk_u_32_two delete');
      })
    );
  });

  await testCounter.waitForAll();

  assertEq(1, countUniqueU32OnInsert, 'unique_u_32 insert callbacks');
}

async function lhsJoinUpdate(dbName: string, joinQuery: string): Promise<void> {
  const insertCounter = new TestCounter();
  const updateCounter = new TestCounter();
  const onUpdate1 = {
    current: updateCounter.addTest('on_update_1') as ResultRecorder | undefined,
  };
  const onUpdate2 = {
    current: updateCounter.addTest('on_update_2') as ResultRecorder | undefined,
  };
  const onInsert1 = {
    current: insertCounter.addTest('on_insert_1') as ResultRecorder | undefined,
  };
  const onInsert2 = {
    current: insertCounter.addTest('on_insert_2') as ResultRecorder | undefined,
  };

  const conn = connectThen(dbName, updateCounter, conn => {
    subscribeTheseThen(
      conn,
      ['SELECT p.* FROM pk_u_32 p WHERE n = 1', joinQuery],
      () => {}
    );
  });

  // Add two pk_u32 rows to the subscription.
  void assertCommitted(
    'insert_pk_u32',
    conn.reducers.insertPkU32({ n: 1, data: 0 })
  ).then(() => putResult(onInsert1, OK));
  void assertCommitted(
    'insert_pk_u32',
    conn.reducers.insertPkU32({ n: 2, data: 0 })
  ).then(() => putResult(onInsert2, OK));
  void assertCommitted(
    'insert_unique_u32',
    conn.reducers.insertUniqueU32({ n: 1, data: 3 })
  );
  void assertCommitted(
    'insert_unique_u32',
    conn.reducers.insertUniqueU32({ n: 2, data: 4 })
  );

  // Wait for the subscription to be updated, then update one of the pk_u32 rows.
  await insertCounter.waitForAll();
  void assertCommitted(
    'update_pk_u32',
    conn.reducers.updatePkU32({ n: 2, data: 1 })
  ).then(() => {
    putResult(onUpdate1, OK);
    // Chain another update to verify the second update callback.
    void assertCommitted(
      'update_pk_u32',
      conn.reducers.updatePkU32({ n: 2, data: 0 })
    ).then(() => putResult(onUpdate2, OK));
  });

  // Wait for the second row update for pk_u32.
  await updateCounter.waitForAll();
}

/** This test asserts that the correct callbacks are invoked when updating the lhs table of a join. */
export function testLhsJoinUpdate(dbName: string): Promise<void> {
  return lhsJoinUpdate(
    dbName,
    'SELECT p.* FROM pk_u_32 p JOIN unique_u_32 u ON p.n = u.n WHERE u.data > 0 AND u.data < 5'
  );
}

/** This test asserts that the correct callbacks are invoked when updating the lhs table of a join. */
export function testLhsJoinUpdateDisjointQueries(
  dbName: string
): Promise<void> {
  return lhsJoinUpdate(
    dbName,
    'SELECT p.* FROM pk_u_32 p JOIN unique_u_32 u ON p.n = u.n WHERE u.data > 0 AND u.data < 5 AND u.n != 1'
  );
}

/**
 * Test that when subscribing to a single join query,
 * the server returns a bag of rows to the client - not a set.
 *
 * Ported as-is from the Rust client, where the test is ignored as under-synchronized:
 * it does not wait for its results.
 */
export async function testIntraQueryBagSemanticsForJoin(
  dbName: string
): Promise<void> {
  const testCounter = new TestCounter();
  const subAppliedNothingResult = testCounter.addTest(
    'on_subscription_applied_nothing'
  );
  const pkU32OnDeleteResult = {
    current: testCounter.addTest('pk_u32_on_delete') as
      | ResultRecorder
      | undefined,
  };

  connectThen(dbName, testCounter, conn => {
    subscribeTheseThen(
      conn,
      [
        'SELECT * from btree_u32',
        'SELECT pk_u32.* FROM pk_u32 JOIN btree_u32 ON pk_u32.n = btree_u32.n',
      ],
      ctx => {
        void assertCommitted(
          'insert_into_btree_u32',
          ctx.reducers.insertIntoBtreeU32({ rows: [{ n: 0, data: 0 }] })
        );
        void assertCommitted(
          'insert_into_pk_btree_u32',
          ctx.reducers.insertIntoPkBtreeU32({
            pkU32: [{ n: 0, data: 0 }],
            btU32: [{ n: 0, data: 1 }],
          })
        );
        void assertCommitted(
          'delete_from_btree_u32',
          ctx.reducers.deleteFromBtreeU32({ rows: [{ n: 0, data: 0 }] })
        );
        void assertCommitted(
          'delete_from_btree_u32',
          ctx.reducers.deleteFromBtreeU32({ rows: [{ n: 0, data: 1 }] })
        );
        subAppliedNothingResult(check(() => assertAllTablesEmpty(ctx)));
      }
    );
    conn.db.pkU32.onDelete(
      guard((ctx: EventContext) => {
        ensure(
          ctx.db.btreeU32.count() === 0n,
          'Bag semantics not implemented correctly'
        );
        putResult(pkU32OnDeleteResult, OK);
      })
    );
  });
}

/**
 * Test that several clients subscribing to the same query
 * can use different compression algorithms than each other.
 */
export async function execTwoDifferentCompressionAlgos(
  dbName: string
): Promise<void> {
  // 32 KiB of random bytes makes it very likely that compression is used.
  const bytes = new Uint8Array(randomBytes(1 << 15));

  const testCounter = new TestCounter();
  const barrier = new TestCounter();

  const connectWithCompression = (
    name: string,
    compression: 'brotli' | 'gzip' | 'none'
  ): DbConnection => {
    const recorder = {
      current: testCounter.addTest(`got_right_row_${name}`) as
        | ResultRecorder
        | undefined,
    };
    const subscribed = barrier.addTest(`subscribed_${name}`);
    return connectWithThen(
      dbName,
      testCounter,
      name,
      b => b.withCompression(compression),
      conn => {
        subscribeTheseThen(conn, ['SELECT * FROM vec_u_8'], ctx => {
          ctx.db.vecU8.onInsert(
            guard((_ctx: EventContext, actual) => {
              putResult(
                recorder,
                check(() => assertEq(bytes, actual.n, 'vec_u_8 row'))
              );
            })
          );
          subscribed(OK);
        });
      }
    );
  };

  connectWithCompression('brotli', 'brotli');
  connectWithCompression('gzip', 'gzip');
  const noneConn = connectWithCompression('none', 'none');
  // All clients are subscribed before any insert happens.
  await barrier.waitForAll();
  void assertCommitted('insert_vec_u8', S.VecU8.insert(noneConn, bytes));
  await testCounter.waitForAll();
}

/**
 * Two clients issue parameterized subscriptions which are identical syntactically
 * but not semantically, because they are parameterized by `:sender`.
 */
export async function testParameterizedSubscription(
  dbName: string
): Promise<void> {
  const ctrForTest = new TestCounter();
  const ctrForSubs = new TestCounter();

  const subscribeAndPrepare = (
    testName: string,
    oldValue: number,
    newValue: number,
    recordSub: ResultRecorder,
    recordIns: ResultRecorder,
    recordUpd: ResultRecorder
  ): DbConnection => {
    const sub = { current: recordSub as ResultRecorder | undefined };
    const ins = { current: recordIns as ResultRecorder | undefined };
    const upd = { current: recordUpd as ResultRecorder | undefined };
    return connectWithThen(
      dbName,
      ctrForTest,
      testName,
      b => b,
      conn => {
        const sender = identityOf(conn);
        subscribeTheseThen(
          conn,
          ['SELECT * FROM pk_identity WHERE i = :sender'],
          () => {
            putResult(sub, OK);
          }
        );
        conn.db.pkIdentity.onInsert(
          guard((_ctx: EventContext, row) => {
            assertEq(sender, row.i, 'pk_identity.i');
            assertEq(oldValue, row.data, 'pk_identity.data');
            putResult(ins, OK);
          })
        );
        conn.db.pkIdentity.onUpdate(
          guard((_ctx: EventContext, oldRow, newRow) => {
            assertEq(sender, oldRow.i, 'old pk_identity.i');
            assertEq(sender, newRow.i, 'new pk_identity.i');
            assertEq(oldValue, oldRow.data, 'old pk_identity.data');
            assertEq(newValue, newRow.data, 'new pk_identity.data');
            putResult(upd, OK);
          })
        );
      }
    );
  };

  const sub0 = ctrForSubs.addTest('sub_0');
  const sub1 = ctrForSubs.addTest('sub_1');
  const conn0 = subscribeAndPrepare(
    'client_0',
    1,
    2,
    sub0,
    ctrForTest.addTest('insert_0'),
    ctrForTest.addTest('update_0')
  );
  const conn1 = subscribeAndPrepare(
    'client_1',
    3,
    4,
    sub1,
    ctrForTest.addTest('insert_1'),
    ctrForTest.addTest('update_1')
  );

  await ctrForSubs.waitForAll();
  void assertCommitted(
    'insert_pk_identity',
    Pk.PkIdentity.insert(conn0, identityOf(conn0), 1)
  );
  void assertCommitted(
    'update_pk_identity',
    Pk.PkIdentity.update(conn0, identityOf(conn0), 2)
  );
  void assertCommitted(
    'insert_pk_identity',
    Pk.PkIdentity.insert(conn1, identityOf(conn1), 3)
  );
  void assertCommitted(
    'update_pk_identity',
    Pk.PkIdentity.update(conn1, identityOf(conn1), 4)
  );

  await ctrForTest.waitForAll();
}

/**
 * Two clients subscribe to the `users` table, which a row-level security rule
 * filters to the caller's own row, so each client should receive different rows.
 */
export async function testRlsSubscription(dbName: string): Promise<void> {
  const ctrForTest = new TestCounter();
  const ctrForSubs = new TestCounter();

  const subscribeAndPrepare = (
    testName: string,
    userName: string,
    recordSub: ResultRecorder,
    recordIns: ResultRecorder
  ): DbConnection => {
    const sub = { current: recordSub as ResultRecorder | undefined };
    const ins = { current: recordIns as ResultRecorder | undefined };
    return connectWithThen(
      dbName,
      ctrForTest,
      testName,
      b => b,
      conn => {
        const expectedIdentity = identityOf(conn);
        subscribeTheseThen(conn, ['SELECT * FROM users'], () => {
          putResult(sub, OK);
        });
        conn.db.users.onInsert(
          guard((_ctx: EventContext, user) => {
            assertEq(userName, user.name, 'users.name');
            assertEq(expectedIdentity, user.identity, 'users.identity');
            putResult(ins, OK);
          })
        );
      }
    );
  };

  const conn0 = subscribeAndPrepare(
    'client_0',
    'Alice',
    ctrForSubs.addTest('sub_0'),
    ctrForTest.addTest('insert_0')
  );
  const conn1 = subscribeAndPrepare(
    'client_1',
    'Bob',
    ctrForSubs.addTest('sub_1'),
    ctrForTest.addTest('insert_1')
  );

  await ctrForSubs.waitForAll();
  void assertCommitted(
    'insert_user',
    conn0.reducers.insertUser({ name: 'Alice', identity: identityOf(conn0) })
  );
  void assertCommitted(
    'insert_user',
    conn1.reducers.insertUser({ name: 'Bob', identity: identityOf(conn1) })
  );

  await ctrForTest.waitForAll();
}

export async function execPkSimpleEnum(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const updated = {
    current: testCounter.addTest('updated') as ResultRecorder | undefined,
  };
  connectThen(dbName, testCounter, conn => {
    subscribeTheseThen(conn, ['SELECT * FROM pk_simple_enum'], ctx => {
      const data1 = 42;
      const data2 = 24;
      const a = { tag: 'Two' } as const;
      ctx.db.pkSimpleEnum.onUpdate(
        guard((_ctx: EventContext, oldRow, newRow) => {
          assertEq(data1, oldRow.data, 'old data');
          assertEq(data2, newRow.data, 'new data');
          assertEq(a, oldRow.a, 'old a');
          assertEq(a, newRow.a, 'new a');
          putResult(updated, OK);
        })
      );
      ctx.db.pkSimpleEnum.onInsert(
        guard((ctx: EventContext, row) => {
          assertEq(data1, row.data, 'data');
          assertEq(a, row.a, 'a');
          void assertCommitted(
            'update_pk_simple_enum',
            ctx.reducers.updatePkSimpleEnum({ a, data: data2 })
          );
        })
      );
      ctx.db.pkSimpleEnum.onDelete(
        guard(() => {
          throw new Error('unreachable: pk_simple_enum delete');
        })
      );
      void assertCommitted(
        'insert_pk_simple_enum',
        ctx.reducers.insertPkSimpleEnum({ a, data: data1 })
      );
    });
  });
  await testCounter.waitForAll();
}

export async function execIndexedSimpleEnum(dbName: string): Promise<void> {
  const testCounter = new TestCounter();
  const updated = {
    current: testCounter.addTest('updated') as ResultRecorder | undefined,
  };
  connectThen(dbName, testCounter, conn => {
    subscribeTheseThen(conn, ['SELECT * FROM indexed_simple_enum'], ctx => {
      const a1 = { tag: 'Two' } as const;
      const a2 = { tag: 'One' } as const;
      ctx.db.indexedSimpleEnum.onInsert(
        guard((ctx: EventContext, row) => {
          switch (row.n.tag) {
            case 'Two':
              void assertCommitted(
                'update_indexed_simple_enum',
                ctx.reducers.updateIndexedSimpleEnum({ a: a1, b: a2 })
              );
              break;
            case 'One':
              assertEq(a2, row.n, 'n');
              putResult(updated, OK);
              break;
            case 'Zero':
              throw new Error('unreachable: indexed_simple_enum Zero');
          }
        })
      );
      void assertCommitted(
        'insert_into_indexed_simple_enum',
        ctx.reducers.insertIntoIndexedSimpleEnum({ n: a1 })
      );
    });
  });
  await testCounter.waitForAll();
}

/**
 * This tests for a bug where an SDK dropped all but the last `TableUpdate` for a
 * table within a `DatabaseUpdate`, which broke multiplicities after subscribing to
 * two or more overlapping queries that each matched the same row.
 */
export async function execOverlappingSubscriptions(
  dbName: string
): Promise<void> {
  // First, insert the row `{ n: 1, data: 0 }`, and wait for it to be present.
  const setupCounter = new TestCounter();
  const callInsertResult = setupCounter.addTest('call_insert_reducer');
  const rowInserted = {
    current: setupCounter.addTest('insert_reducer_done') as
      | ResultRecorder
      | undefined,
  };

  const conn = connectThen(dbName, setupCounter, conn => {
    conn.reducers.insertPkU8({ n: 1, data: 0 }).then(
      () => putResult(rowInserted, OK),
      error =>
        putResult(
          rowInserted,
          err(new Error(`insert_pk_u8 during setup failed: ${String(error)}`))
        )
    );
    callInsertResult(OK);
  });

  await setupCounter.waitForAll();

  const testCounter = new TestCounter();
  const subscribeResult = testCounter.addTest('subscribe_with_row_present');
  const callUpdateResult = testCounter.addTest('call_update_reducer');
  const updateResult = {
    current: testCounter.addTest('update_row') as ResultRecorder | undefined,
  };

  // Now, subscribe to two queries which each match that row.
  subscribeTheseThen(
    conn,
    ['select * from pk_u_8 where n < 100', 'select * from pk_u_8 where n > 0'],
    ctx => {
      // We expect the row to have multiplicity 2, though that is not exposed.
      subscribeResult(
        check(() =>
          ensure(
            ctx.db.pkU8.count() === 1n,
            `Expected one row for PkU8 but found ${ctx.db.pkU8.count()}`
          )
        )
      );
    }
  );

  // Once the row is in the cache, update it by replacing it with `{ n: 1, data: 1 }`.
  conn.db.pkU8.onUpdate(
    guard((ctx: EventContext, oldRow, newRow) => {
      // We expect two deletes for the old row and two inserts for the new row,
      // which the SDK combines into a single update event.
      putResult(
        updateResult,
        check(() => {
          ensure(oldRow.n === newRow.n, 'update changed the key');
          ensure(oldRow.n === 1, 'unexpected key');
          ensure(oldRow.data === 0, 'unexpected old data');
          ensure(newRow.data === 1, 'unexpected new data');
          ensure(ctx.db.pkU8.count() === 1n, 'unexpected row count');
        })
      );
    })
  );

  void assertCommitted(
    'update_pk_u8',
    conn.reducers.updatePkU8({ n: 1, data: 1 })
  );
  callUpdateResult(OK);

  await testCounter.waitForAll();
}

export const HANDLERS: Record<string, (dbName: string) => Promise<void>> = {
  'insert-primitive': execInsertPrimitive,
  'subscribe-and-cancel': execSubscribeAndCancel,
  'subscribe-and-unsubscribe': execSubscribeAndUnsubscribe,
  'subscription-error-smoke-test': execSubscriptionErrorSmokeTest,
  'delete-primitive': execDeletePrimitive,
  'update-primitive': execUpdatePrimitive,

  'insert-identity': execInsertIdentity,
  'insert-caller-identity': execInsertCallerIdentity,
  'delete-identity': execDeleteIdentity,
  'update-identity': execUpdateIdentity,

  'insert-connection-id': execInsertConnectionId,
  'insert-caller-connection-id': execInsertCallerConnectionId,
  'delete-connection-id': execDeleteConnectionId,
  'update-connection-id': execUpdateConnectionId,

  'insert-timestamp': execInsertTimestamp,
  'insert-call-timestamp': execInsertCallTimestamp,

  'insert-uuid': execInsertUuid,
  'insert-call-uuid-v4': execInsertCallerUuidV4,
  'insert-call-uuid-v7': execInsertCallerUuidV7,
  'delete-uuid': execDeleteUuid,
  'update-uuid': execUpdateUuid,

  'on-reducer': execOnReducer,
  'fail-reducer': execFailReducer,

  'insert-vec': execInsertVec,
  'insert-option-some': execInsertOptionSome,
  'insert-option-none': execInsertOptionNone,
  'insert-struct': execInsertStruct,
  'insert-simple-enum': execInsertSimpleEnum,
  'insert-enum-with-payload': execInsertEnumWithPayload,

  'insert-delete-large-table': execInsertDeleteLargeTable,

  'insert-primitives-as-strings': execInsertPrimitivesAsStrings,

  reauth: execReauth,

  'should-fail': execShouldFail,

  'reconnect-different-connection-id': execReconnectDifferentConnectionId,
  'caller-always-notified': execCallerAlwaysNotified,

  'subscribe-all-select-star': execSubscribeAllSelectStar,
  'caller-alice-receives-reducer-callback-but-not-bob':
    execCallerAliceReceivesReducerCallbackButNotBob,
  'row-deduplication': execRowDeduplication,
  'row-deduplication-join-r-and-s': execRowDeduplicationJoinRAndS,
  'row-deduplication-r-join-s-and-r-joint': execRowDeduplicationRJoinSAndRJoinT,
  'test-lhs-join-update': testLhsJoinUpdate,
  'test-lhs-join-update-disjoint-queries': testLhsJoinUpdateDisjointQueries,
  'test-intra-query-bag-semantics-for-join': testIntraQueryBagSemanticsForJoin,
  'two-different-compression-algos': execTwoDifferentCompressionAlgos,
  'test-parameterized-subscription': testParameterizedSubscription,
  'test-rls-subscription': testRlsSubscription,
  'pk-simple-enum': execPkSimpleEnum,
  'indexed-simple-enum': execIndexedSimpleEnum,

  'overlapping-subscriptions': execOverlappingSubscriptions,

  'sorted-uuids-insert': execSortedUuidsInsert,
};
