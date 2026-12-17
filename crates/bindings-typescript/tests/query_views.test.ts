import { describe, expect, it, vi } from 'vitest';
import { moduleHooks } from 'spacetime:sys@2.0';

vi.mock('spacetime:sys@2.0', () => ({
  moduleHooks: Symbol('moduleHooks'),
  table_id_from_name: () => 1,
  index_id_from_name: () => 1,
  row_iter_bsatn_close: () => {},
}));

import { schema } from '../src/server/schema';
import { table } from '../src/lib/table';
import { t } from '../src/lib/type_builders';

// Views declared with `t.query(...)`: the host sees `{ __query__: T }`, so a
// query over an event table is an event view.
describe('t.query views', () => {
  function makeTables() {
    const person = table(
      { name: 'person', public: true },
      { id: t.u32().primaryKey() }
    );
    const audit = table({ name: 'audit', event: true }, { id: t.u32() });
    return { person, audit };
  }

  it('describes a t.query view as a query view without its own primary key', () => {
    const { person, audit } = makeTables();
    const spacetime = schema({ person, audit });
    const personQuery = spacetime.view(
      { public: true },
      t.query(person.rowType),
      ctx => ctx.from.person
    );
    const personArray = spacetime.view(
      { public: true },
      t.array(person.rowType),
      ctx => ctx.from.person
    );
    spacetime[moduleHooks]({ personQuery, personArray });

    const [queryDef, arrayDef] = spacetime.moduleDef.views;
    expect(queryDef.returnType).toMatchObject({
      tag: 'Product',
      value: { elements: [{ name: '__query__' }] },
    });
    expect(arrayDef.returnType.tag).toBe('Array');
    expect(
      spacetime.moduleDef.viewPrimaryKeys.map(pk => pk.viewSourceName)
    ).toEqual(['personArray']);
  });

  it('rejects rows from a t.query view', () => {
    const { person, audit } = makeTables();
    const spacetime = schema({ person, audit });
    const rows = spacetime.anonymousView(
      { public: true },
      t.query(person.rowType),
      // @ts-expect-error a `t.query(...)` view must return a query.
      () => []
    );
    const hooks = spacetime[moduleHooks]({ rows });

    expect(() => hooks.__call_view_anon__(0, new Uint8Array())).toThrow(
      'must return a query'
    );
  });

  it('rejects a t.query view without a table row type', () => {
    const { person, audit } = makeTables();
    const spacetime = schema({ person, audit });
    expect(() => {
      const bad = spacetime.anonymousView(
        { public: true },
        // @ts-expect-error `t.query(...)` takes a table's row type.
        t.query(t.u32()),
        ctx => ctx.from.person
      );
      spacetime[moduleHooks]({ bad });
    }).toThrow("must pass a table's row type to `t.query(...)`");
  });

  // The host takes event status and the primary key from the declared row type,
  // so a same-shaped table can't stand in for it.
  it('rejects a query over a table with a different row type', () => {
    const { person, audit } = makeTables();
    const lookalike = table(
      { name: 'lookalike', event: true },
      { id: t.u32().primaryKey() }
    );
    const spacetime = schema({ person, audit, lookalike });
    const wrongTable = spacetime.anonymousView(
      { public: true },
      t.query(person.rowType),
      ctx => ctx.from.lookalike
    );
    const hooks = spacetime[moduleHooks]({ wrongTable });

    expect(() => hooks.__call_view_anon__(0, new Uint8Array())).toThrow(
      "must query a table with that row type, not 'lookalike'"
    );
  });

  it('checks the table a semijoin returns', () => {
    const { person, audit } = makeTables();
    const member = table(
      { name: 'member' },
      { personId: t.u32().index('btree') }
    );
    const spacetime = schema({ person, audit, member });
    const members = spacetime.anonymousView(
      { public: true },
      t.query(person.rowType),
      ctx =>
        ctx.from.member.rightSemijoin(ctx.from.person, (m, p) =>
          m.personId.eq(p.id)
        )
    );
    const hooks = spacetime[moduleHooks]({ members });

    expect(() => hooks.__call_view_anon__(0, new Uint8Array())).not.toThrow();
  });
});
