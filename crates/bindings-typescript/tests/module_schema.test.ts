import { describe, expect, test, vi } from 'vitest';
import BinaryReader from '../src/lib/binary_reader';
import BinaryWriter from '../src/lib/binary_writer';
import { Timestamp } from '../src/lib/timestamp';
import { ServerMessage } from '../src/sdk/client_api/types';
import { makeQuerySetUpdate } from './utils';
import { CaseConversionPolicy, schema, table, t } from '../src/schema/module';
import { createClient } from '../src/sdk/create_client';
import { toSnakeCase } from '../src/lib/util';
import { INTERNAL_REMOTE_MODULE } from '../src/sdk/internal';
import WebsocketTestAdapter from '../src/sdk/websocket_test_adapter';

const Person = t.row({
  id: t.u32().primaryKey().autoInc(),
  name: t.string().name('full_name'),
  age: t.u8().default(18),
});
const people = table(
  {
    name: 'people',
    public: true,
    indexes: [{ accessor: 'byAge', algorithm: 'btree', columns: ['age'] }],
  },
  Person
);
const childSchema = schema({ people });
const child = {
  default: childSchema,
  add: childSchema.reducer({ name: 'insert_person' }, { name: t.string() }),
};
const root = schema({ people, auth: { name: 'auth_wire', module: child } });
const moduleSchema = {
  default: root,
  add: root.reducer({ name: 'add_person' }, { name: t.string() }),
  sayHello: root.reducer({}),
  greet: root.procedure({ name: t.string() }, t.string()),
  names: root.anonymousView(
    { public: true },
    t.array(t.row({ name: t.string() }))
  ),
  named: root.view({ public: true }, { name: t.string() }, t.array(Person)),
  me: root.view({ public: true }, t.option(Person)),
  Person,
  actions: root.exportGroup({ default: root.reducer({}) }),
};

const client = createClient(moduleSchema, {
  tableAliases: { people_legacy: 'people' },
});

type IsUnion<T, U = T> = T extends unknown
  ? [U] extends [T]
    ? false
    : true
  : never;

/**
 * Checks one expected literal twice: the compiler checks it against the type
 * of `actual`, and the test checks it against the value. Refuses an `actual`
 * whose type is `string` or a union, which would accept more than one value.
 */
function expectLiteral<T extends string>(
  actual: T,
  expected: string extends T
    ? never
    : IsUnion<T> extends true
      ? never
      : NoInfer<T>
) {
  expect(actual).toBe(expected);
}

describe('module schemas', () => {
  test('retains table and function metadata and produces the typed client API', async () => {
    expect(moduleSchema.add.params.name.algebraicType.tag).toBe('String');
    expect(moduleSchema.greet.returnType.algebraicType.tag).toBe('String');
    expect(people.rowType.row.id.columnMetadata.isAutoIncrement).toBe(true);
    expect(people.rowType.row.age.columnMetadata.defaultValue).toBe(18);
    expect(client.tables.people_legacy).toBe(client.tables.people);
    expect(client.tables.people.toSql()).toBe('SELECT * FROM "people"');
    expect(client.tables.auth.people.toSql()).toBe(
      'SELECT * FROM "auth_wire"."people"'
    );
    expect(client.reducers.add.name).toBe('add_person');
    expect(client.reducers.auth.add.name).toBe('auth_wire.insert_person');

    const ws = new WebsocketTestAdapter();
    const conn = client.DbConnection.builder()
      .withUri('ws://localhost:3000')
      .withDatabaseName('example')
      .withWSFn(ws.openWebSocket)
      .build();
    expect(conn).toBeInstanceOf(client.DbConnection);
    expect(conn.db.people_legacy).toBe(conn.db.people);
    const module = conn[INTERNAL_REMOTE_MODULE]();
    expect(module.viewsWithArgs).toEqual(['named']);
    expect(Object.keys(module.tables)).toEqual([
      'people',
      'auth.people',
      'names',
      'named',
      'me',
    ]);
    expect(module.tables.people.sourceName).toBe('people');
    // An alias reads its target, under the target's accessor name.
    expect(module.tables.people_legacy).toBe(module.tables.people);
    expectLiteral(module.tables.people_legacy.accessorName, 'people');
    expectLiteral(module.tables['auth.people'].accessorName, 'auth.people');
    expectLiteral(module.tables.names.accessorName, 'names');
    expect(module.tables.people.columns.name.columnMetadata.name).toBe(
      'full_name'
    );
    await conn['wsPromise'];
    ws.acceptConnection();
    const inserted: string[] = [];
    conn.db.people.onInsert((ctx, row) => {
      expect(ctx.db.people).toBe(conn.db.people);
      expect(ctx.db.people_legacy).toBe(conn.db.people);
      inserted.push(row.name);
    });
    const writer = new BinaryWriter(64);
    Person.serialize(writer, { id: 1, name: 'Alice', age: 30 });
    ws.sendToClient(
      ServerMessage.TransactionUpdate({
        querySets: [makeQuerySetUpdate(0, 'people', writer.getBuffer())],
      })
    );
    await vi.waitFor(() => expect(inserted).toEqual(['Alice']));
    expect(conn.db.people.id.find(1)?.name).toBe('Alice');

    const call = conn.reducers.auth.add({ name: 'Bob' });
    await Promise.resolve();
    const request = ws.outgoingMessages.find(m => m.tag === 'CallReducer');
    if (request?.tag !== 'CallReducer')
      throw new Error('Expected a reducer request');
    expect(request.value.reducer).toBe('auth_wire.insert_person');
    expect(new BinaryReader(request.value.args).readString()).toBe('Bob');
    ws.sendToClient(
      ServerMessage.ReducerResult({
        requestId: request.value.requestId,
        timestamp: new Timestamp(0n),
        result: {
          tag: 'Ok',
          value: {
            retValue: new Uint8Array(),
            transactionUpdate: { querySets: [] },
          },
        },
      })
    );
    await call;
    conn.disconnect();
  });

  test('the SnakeCase type and toSnakeCase agree', () => {
    expectLiteral(toSnakeCase('fooBar'), 'foo_bar');
    expectLiteral(toSnakeCase('FooBar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo_bar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo-bar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo_Bar'), 'foo_bar');
    expectLiteral(toSnakeCase('some_Identifier-name'), 'some_identifier_name');
    expectLiteral(toSnakeCase('a'), 'a');
    expectLiteral(toSnakeCase(''), '');
    const either = Math.random() < 2 ? 'a' : 'b';
    // @ts-expect-error a union type is not one literal
    expectLiteral(either, 'a');
    const wide: string = 'a';
    // @ts-expect-error `string` is not one literal
    expectLiteral(wide, 'a');
  });

  test('type-level and runtime names agree under each case policy', () => {
    const none = schema(
      {},
      { CASE_CONVERSION_POLICY: CaseConversionPolicy.None }
    );
    const noneChild = { default: none, FooBar: none.reducer({}) };
    const noneClient = createClient({
      default: schema(
        { MyAuth: noneChild },
        { CASE_CONVERSION_POLICY: CaseConversionPolicy.None }
      ),
    });
    expectLiteral(noneClient.reducers.MyAuth.FooBar.name, 'MyAuth.FooBar');

    const snake = schema({});
    const snakeChild = {
      default: snake,
      fooBar: snake.reducer({}),
      FooBar: snake.reducer({}),
      'foo-baz': snake.reducer({}),
      explicit: snake.reducer({ name: 'Kept_As_Written' }, {}),
      getThing: snake.procedure(t.string()),
    };
    const snakeRoot = schema({
      MyAuth: snakeChild,
      renamed: { name: 'wire_ns', module: snakeChild },
    });
    const snakeClient = createClient({
      default: snakeRoot,
      FooBar: snakeRoot.reducer({}),
    });
    expectLiteral(snakeClient.reducers.FooBar.name, 'foo_bar');
    expectLiteral(snakeClient.reducers.MyAuth.fooBar.name, 'my_auth.foo_bar');
    expectLiteral(snakeClient.reducers.MyAuth.FooBar.name, 'my_auth.foo_bar');
    expectLiteral(
      snakeClient.reducers.MyAuth['foo-baz'].name,
      'my_auth.foo_baz'
    );
    expectLiteral(
      snakeClient.reducers.MyAuth.explicit.name,
      'my_auth.Kept_As_Written'
    );
    expectLiteral(
      snakeClient.procedures.MyAuth.getThing.name,
      'my_auth.get_thing'
    );
    expectLiteral(snakeClient.reducers.renamed.fooBar.name, 'wire_ns.foo_bar');
    expectLiteral(
      snakeClient.reducers.renamed.fooBar.accessorName,
      'renamed.fooBar'
    );
  });

  test('rejects functions exported from a different schema', () => {
    expect(() => {
      createClient({ default: schema({}), add: moduleSchema.add });
    }).toThrow('another schema');
  });

  test('rejects function schemas from another copy of the SDK', () => {
    const s = schema({});
    const row = t.array(t.row({ name: t.string() }));
    // A spread copy has the fields of a function schema but not its class.
    const foreign = [
      { ...s.reducer({}) },
      { ...s.procedure(t.string()) },
      { ...s.view({ public: true }, row) },
      { ...s.anonymousView({ public: true }, row) },
    ];
    for (const fn of foreign)
      expect(() => {
        createClient({ default: s, foreign: fn });
      }, fn.kind).toThrow('another copy');
  });
});
