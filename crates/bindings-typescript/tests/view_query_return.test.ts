import { describe, expect, it, vi } from 'vitest';

const sysMock = vi.hoisted(() => ({
  moduleHooks: Symbol('moduleHooks'),
}));

vi.mock('spacetime:sys@2.0', () => ({
  moduleHooks: sysMock.moduleHooks,
}));

vi.mock('spacetime:sys@2.1', () => ({
  moduleHooks: sysMock.moduleHooks,
}));

import { schema } from '../src/server/schema';
import { table } from '../src/lib/table';
import { t } from '../src/lib/type_builders';
import { isRowTypedQuery, makeQueryBuilder } from '../src/lib/query';

describe('t.query view return type', () => {
  it('marks the view as a query view, with no explicit key, and rejects rows', () => {
    const player = table(
      { name: 'player' },
      { id: t.u32().primaryKey(), hp: t.u32() }
    );
    const spacetimedb = schema({ player });
    const players_min_hp = spacetimedb.anonymousView(
      { public: true },
      { min_hp: t.u32() },
      t.query(player.rowType),
      (ctx, { min_hp }) => ctx.from.player.where(p => p.hp.gte(min_hp))
    );
    const all_players = spacetimedb.anonymousView(
      { public: true },
      t.query(player.rowType),
      ctx => ctx.from.player
    );
    const players_as_rows = spacetimedb.anonymousView(
      { public: true },
      t.query(player.rowType),
      // @ts-expect-error A `t.query(...)` view must return a query.
      () => []
    );

    const { dispatch } = spacetimedb.buildSubmoduleDispatch({
      players_min_hp,
      all_players,
      players_as_rows,
    });

    // The host recognizes a query view by its `{ __query__: T }` return type.
    const playerRow = spacetimedb.moduleDef.tables[0].productTypeRef;
    for (const view of spacetimedb.moduleDef.views) {
      expect(view.returnType).toEqual({
        tag: 'Product',
        value: {
          elements: [
            {
              name: '__query__',
              algebraicType: { tag: 'Ref', value: playerRow },
            },
          ],
        },
      });
    }
    // The host gives a query view its table's key, so none is sent.
    expect(spacetimedb.moduleDef.viewPrimaryKeys).toEqual([]);

    const viewCtx = {
      db: {},
      env: { get: () => null },
      from: makeQueryBuilder(spacetimedb.schemaType),
    };
    const [minHp, , asRows] = dispatch.anonViewFns;
    expect(isRowTypedQuery(minHp.fn(viewCtx, { min_hp: 50 }))).toBe(true);
    expect(() => asRows.fn(viewCtx, {})).toThrow(/must return a query/);
  });
});
