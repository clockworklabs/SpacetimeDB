import { ConnectionId, Timestamp } from 'spacetimedb';
import {
  createModuleTestHarness,
  TestAuth,
} from 'spacetimedb/server/test-utils';
import spacetime, * as m from '../index';

export { m };
export type Test = ReturnType<typeof newTest>;
type Reducer<A> = (ctx: never, args: A) => void;

const START = new Timestamp(1_800_000_000_000_000n);

export const newTest = () => {
  const test = createModuleTestHarness(spacetime, m);
  test.clock.set(START);
  return test;
};

export const later = (test: Test, micros: bigint) =>
  test.clock.set(new Timestamp(test.clock.now().microsSinceUnixEpoch + micros));

let nextConnection = 1n;

/** A browser tab: one identity on one connection. */
export const tab = (test: Test, subject: string) => {
  const auth = TestAuth.fromJwtPayload(
    JSON.stringify({ iss: 'whiteboard-test', sub: subject }),
    new ConnectionId(nextConnection++)
  );
  const call = <A>(reducer: Reducer<A>, args: A) =>
    test.withReducerTx(auth, ctx => reducer(ctx as never, args));
  const me = () =>
    [...test.db.presence.iter()].find(p =>
      p.connectionId.isEqual(auth.connectionId!)
    );
  return { auth, call, me };
};
type Tab = ReturnType<typeof tab>;

export const CODE = 'K7QX2MPA';
export const OTHER_CODE = 'WHYZ3456';

/** Creates a board from its own identity, clear of the creation interval. */
export const create = (test: Test, code: string) => {
  const creator = tab(test, `creator-${code}`);
  creator.call(m.setName, { name: 'creator' });
  creator.call(m.createBoard, { code, starter: 0 });
};

export const onBoard = (test: Test, code: string, ...names: string[]) => {
  if (!test.db.board.code.find(code)) create(test, code);
  return names.map(name => {
    const t = tab(test, name);
    t.call(m.setName, { name });
    t.call(m.joinBoard, { code, previousPresenceId: undefined });
    return t;
  });
};

export const disconnect = (test: Test, t: Tab) =>
  test.withReducerTx(t.auth, ctx => m.clientDisconnected(ctx, {}));

export const note = (text = 'hi') => ({
  x: 0,
  y: 0,
  width: 160,
  height: 140,
  color: 0,
  text,
});

export const points = (n = 3) => ({
  baseWidth: 100,
  baseHeight: 100,
  points: Array.from({ length: n }, (_, i) => ({ x: i, y: i, pressure: 128 })),
});

export const stroke = (x = 0) => ({
  x,
  y: 0,
  width: 100,
  height: 100,
  color: 1,
  thickness: 3,
  points: points(),
});

export const pasteNote = (text = '') => ({
  x: 0,
  y: 0,
  width: 100,
  height: 100,
  color: 0,
  kind: { tag: 'Note' as const, value: { text } },
  points: undefined,
});

export const items = (test: Test) =>
  [...test.db.item.iter()].sort((a, b) => (a.id < b.id ? -1 : 1));
export const selectedBy = (test: Test, t: Tab) =>
  [...test.db.selection.iter()]
    .filter(s => s.presenceId === t.me()!.id)
    .map(s => s.itemId);
export const usage = (test: Test, code = CODE) =>
  test.db.boardUsage.boardId.find(test.db.board.code.find(code)!.id)!;
