// Unit tests run the module against an in-memory database, with no server.
// See https://spacetimedb.com/docs/how-to/unit-testing
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ConnectionId } from 'spacetimedb';
import {
  createModuleTestHarness,
  TestAuth,
} from 'spacetimedb/server/test-utils';

import spacetimedb, * as moduleExports from './index';
import { add, sayHello } from './index';

// Each test gets a fresh in-memory database built from the module's schema.
const newDatabase = () => createModuleTestHarness(spacetimedb, moduleExports);

// Reducers are called by clients, so the tests call them as one: Alice,
// signed in with a token from `test-issuer`.
const alice = () =>
  TestAuth.fromJwtPayload(
    JSON.stringify({ iss: 'test-issuer', sub: 'alice' }),
    new ConnectionId(1n)
  );

afterEach(() => {
  vi.restoreAllMocks();
});

describe('add', () => {
  it('inserts a person with the given name', () => {
    const test = newDatabase();

    test.withReducerTx(alice(), ctx => add(ctx, { name: 'Alice' }));

    expect([...test.db.person.iter()]).toEqual([{ name: 'Alice' }]);
  });

  it('leaves no trace when the reducer throws', () => {
    const test = newDatabase();

    expect(() =>
      test.withReducerTx(alice(), ctx => {
        add(ctx, { name: 'Alice' });
        throw new Error('Something went wrong');
      })
    ).toThrow('Something went wrong');

    expect(test.db.person.count()).toBe(0n);
  });
});

describe('sayHello', () => {
  it('greets everyone in the person table, then the world', () => {
    const test = newDatabase();
    test.withReducerTx(alice(), ctx => {
      add(ctx, { name: 'Alice' });
      add(ctx, { name: 'Bob' });
    });
    const info = vi.spyOn(console, 'info').mockImplementation(() => {});

    test.withReducerTx(alice(), ctx => sayHello(ctx, {}));

    const greetings: string[] = info.mock.calls.map(([message]) => message);
    const world = greetings.pop();
    expect(greetings.sort()).toEqual(['Hello, Alice!', 'Hello, Bob!']);
    expect(world).toBe('Hello, World!');
  });
});
