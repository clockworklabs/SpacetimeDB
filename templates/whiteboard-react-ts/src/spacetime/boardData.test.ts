import { describe, expect, it } from 'vitest';
import type { DbConnection } from '../module_bindings/index.ts';
import type { Item } from '../module_bindings/types.ts';
import { openBoard } from './boardData.ts';

type Callback = (ctx: never, row: never) => void;

const fakeTable = (rows: unknown[] = []) => {
  const inserts = new Set<Callback>();
  const deletes = new Set<Callback>();
  return {
    iter: () => rows,
    onInsert: (cb: Callback) => inserts.add(cb),
    removeOnInsert: (cb: Callback) => inserts.delete(cb),
    onDelete: (cb: Callback) => deletes.add(cb),
    removeOnDelete: (cb: Callback) => deletes.delete(cb),
    insert: (row: unknown) =>
      inserts.forEach(cb => cb({} as never, row as never)),
    delete: (row: unknown) =>
      deletes.forEach(cb => cb({} as never, row as never)),
  };
};

const CODE = 'K7QX2MPA';

const fakeConnection = (failure?: string) => {
  const tables = new Map<string, ReturnType<typeof fakeTable>>([
    ['boardByCode', fakeTable([{ id: 1n, code: CODE }])],
  ]);
  const db = new Proxy(
    {},
    {
      get: (_, name: string) => {
        if (!tables.has(name)) tables.set(name, fakeTable());
        return tables.get(name);
      },
    }
  );
  const subscriptionBuilder = () => {
    let applied = () => {};
    let failed = (_ctx: { event?: Error }) => {};
    const builder = {
      onApplied: (cb: () => void) => ((applied = cb), builder),
      onError: (cb: typeof failed) => ((failed = cb), builder),
      subscribe: () => {
        if (failure) failed({ event: new Error(failure) });
        else applied();
        return { isEnded: () => false, unsubscribe: () => {} };
      },
    };
    return builder;
  };
  const conn = { db, subscriptionBuilder } as unknown as DbConnection;
  const items = (db as Record<string, ReturnType<typeof fakeTable>>).boardItems;
  return { conn, items };
};

const note = (stamp: bigint): Item => ({
  id: 7n,
  boardId: 1n,
  x: 0,
  y: 0,
  width: 160,
  height: 140,
  z: 1,
  color: 0,
  stamp,
  kind: { tag: 'Note', value: { text: `v${stamp}` } },
});

const settle = () => Promise.resolve();

describe('board data', () => {
  it('keeps the new row whichever half of a change comes first', async () => {
    const { conn, items } = fakeConnection();
    const board = openBoard(conn, CODE);
    expect(board.get().status).toBe('ready');

    items.insert(note(1n));
    await settle();
    items.insert(note(2n));
    items.delete(note(1n));
    await settle();
    expect(board.get().items.get(7n)?.stamp).toBe(2n);

    items.delete(note(2n));
    items.insert(note(3n));
    await settle();
    expect(board.get().items.get(7n)?.stamp).toBe(3n);

    items.delete(note(3n));
    await settle();
    expect(board.get().items.has(7n)).toBe(false);
    board.close();
  });

  it('reports why a subscription failed', () => {
    const { conn } = fakeConnection('Unknown view');
    const board = openBoard(conn, CODE);
    expect(board.get()).toMatchObject({
      status: 'failed',
      error: 'Unknown view',
    });
    board.close();
  });
});
