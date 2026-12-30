import { describe, expect, it, vi } from 'vitest';
import { Identity } from '../src/lib/identity';
import {
  makeQueryBuilder,
  makeFromBuilder,
  and,
  or,
  not,
  toSql,
  toComparableValue,
  evaluateBooleanExpr,
  literal,
  type BooleanExpr,
} from '../src/server/query';
import { ModuleContext, tablesToSchema } from '../src/lib/schema';
import { table } from '../src/lib/table';
import { t } from '../src/lib/type_builders';
import { ConnectionId, Timestamp } from '../src';

const personTable = table(
  {
    name: 'person',

    indexes: [
      {
        accessor: 'id_name_idx',
        name: 'id_name_idx',
        algorithm: 'btree',
        columns: ['id', 'name'] as const,
      },
    ] as const,
  },
  {
    id: t.identity(),
    name: t.string(),
    age: t.u32(),
    active: t.bool(),
    createdAt: t.timestamp(),
  }
);

const ordersTable = table(
  {
    name: 'orders',
    indexes: [
      {
        accessor: 'orders_person_id_idx',
        name: 'orders_person_id_idx',
        algorithm: 'btree',
        columns: ['person_id'],
      },
    ] as const,
  },

  {
    order_id: t.identity(),
    person_id: t.identity(),
    item_name: t.string(),
  }
);

const renamedColumnsTable = table(
  {
    name: 'renamed_columns',
  },
  {
    displayName: t.string().name('display_name'),
    ageYears: t.u32().name('age_years'),
  }
);

const sessionsTable = table(
  { name: 'sessions' },
  { owner: t.identity(), viewer: t.identity(), connection: t.connectionId() }
);

const schemaDef = tablesToSchema(new ModuleContext(), {
  person: personTable,
  orders: ordersTable,
  renamedColumns: renamedColumnsTable,
  sessions: sessionsTable,
});

describe('Timestamp thing', () => {
  it('Compares them', () => {
    const d1 = new Date('2024-01-01T00:00:00Z');
    const d2 = new Date('2024-01-02T00:00:00Z');
    const t1 = Timestamp.fromDate(d1);
    const t2 = Timestamp.fromDate(d2);

    expect(toComparableValue(t1) <= toComparableValue(t2)).toBe(true);
    expect(toComparableValue(t1) >= toComparableValue(t2)).toBe(false);
  });
});

describe('client-side ID filters', () => {
  const low = 0x0fn;
  const mid = 0xa0n;
  const high = 1n << 100n;
  const matches = (
    build: (row: any) => BooleanExpr<any>,
    row: Record<string, unknown>
  ) => {
    let expr!: BooleanExpr<any>;
    makeQueryBuilder(schemaDef).sessions.where(cols => (expr = build(cols)));
    return evaluateBooleanExpr(expr, row);
  };

  describe.each([
    ['Identity', 'owner', (value: bigint) => new Identity(value)],
    ['ConnectionId', 'connection', (value: bigint) => new ConnectionId(value)],
  ] as const)('%s', (_name, column, make) => {
    describe.each([
      ['an instance', (value: bigint) => make(value)],
      ['a hex string', (value: bigint) => make(value).toHexString()],
      [
        'a hex string literal()',
        (value: bigint) => literal(make(value).toHexString()),
      ],
    ])('compared with %s', (_form, operand) => {
      it.each([low, mid, high])('matches and orders %s', value => {
        const row = { [column]: make(value) };
        const compare = (op: string) =>
          matches(cols => cols[column][op](operand(mid)), row);
        expect({
          eq: compare('eq'),
          ne: compare('ne'),
          lt: compare('lt'),
          lte: compare('lte'),
          gt: compare('gt'),
          gte: compare('gte'),
        }).toEqual({
          eq: value === mid,
          ne: value !== mid,
          lt: value < mid,
          lte: value <= mid,
          gt: value > mid,
          gte: value >= mid,
        });
      });
    });

    it('filters by an instance without building hex strings', () => {
      const rowId = make(mid);
      const filterId = make(mid);
      const toHex = vi.spyOn(Object.getPrototypeOf(rowId), 'toHexString');
      try {
        expect(
          matches(cols => cols[column].eq(filterId), { [column]: rowId })
        ).toBe(true);
        expect(rowId.isEqual(filterId as any)).toBe(true);
        expect(rowId.isEqual(make(low) as any)).toBe(false);
        expect(toHex).not.toHaveBeenCalled();
      } finally {
        toHex.mockRestore();
      }
    });
  });

  it('compares two identity columns', () => {
    const row = { owner: new Identity(mid), viewer: new Identity(mid) };
    expect(matches(cols => cols.owner.eq(cols.viewer), row)).toBe(true);
    row.viewer = new Identity(low);
    expect(matches(cols => cols.owner.eq(cols.viewer), row)).toBe(false);
  });
});

describe('TableScan.toSql', () => {
  it('renders a full-table scan when no filters are applied', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.person.build());

    expect(sql).toBe('SELECT * FROM "person"');
  });

  it('renders a WHERE clause for simple equality filters', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.person.where(row => row.name.eq("O'Brian")).build());

    expect(sql).toBe(
      `SELECT * FROM "person" WHERE "person"."name" = 'O''Brian'`
    );
  });

  it('renders numeric literals and column references', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.person.where(row => row.age.eq(42)).build());

    expect(sql).toBe(`SELECT * FROM "person" WHERE "person"."age" = 42`);
  });

  it('renders AND clauses across multiple predicates', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.person.where(row => and(row.name.eq('Alice'), row.age.eq(30))).build()
    );

    expect(sql).toBe(
      `SELECT * FROM "person" WHERE ("person"."name" = 'Alice') AND ("person"."age" = 30)`
    );
  });

  it('renders NOT clauses around subpredicates', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.person.where(row => not(row.name.eq('Bob'))).build());

    expect(sql).toBe(
      `SELECT * FROM "person" WHERE NOT ("person"."name" = 'Bob')`
    );
  });

  it('accumulates multiple filters with AND logic', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.person
        .where(row => row.name.eq('Eve'))
        .where(row => row.age.eq(25))
        .build()
    );

    expect(sql).toBe(
      `SELECT * FROM "person" WHERE ("person"."name" = 'Eve') AND ("person"."age" = 25)`
    );
  });

  it('renders OR clauses across multiple predicates', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.person
        .where(row => or(row.name.eq('Carol'), row.name.eq('Dave')))
        .build()
    );

    expect(sql).toBe(
      `SELECT * FROM "person" WHERE ("person"."name" = 'Carol') OR ("person"."name" = 'Dave')`
    );
  });

  it('accepts boolean columns directly as where predicates', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.person.where(row => row.active).build());

    expect(sql).toBe(`SELECT * FROM "person" WHERE "person"."active" = TRUE`);
  });

  it('renders Identity literals using their hex form', () => {
    const qb = makeQueryBuilder(schemaDef);
    const identity = new Identity(
      '0x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'
    );
    const sql = toSql(qb.person.where(row => row.id.eq(identity)).build());

    expect(sql).toBe(
      `SELECT * FROM "person" WHERE "person"."id" = 0x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef`
    );
  });

  it('renders Timestamp literals as RFC3339 strings', () => {
    const qb = makeQueryBuilder(schemaDef);
    const timestamp = Timestamp.fromDate(new Date('2024-01-01T00:00:00.123Z'));
    const sql = toSql(qb.person.where(row => row.createdAt.eq(timestamp)));

    expect(sql).toBe(
      `SELECT * FROM "person" WHERE "person"."createdAt" = '2024-01-01T00:00:00.123000Z'`
    );
  });

  it('supports Timestamp comparisons in where predicates', () => {
    const qb = makeQueryBuilder(schemaDef);
    const timestamp = Timestamp.fromDate(new Date('2024-01-01T00:00:00.123Z'));
    const sql = toSql(qb.person.where(row => row.createdAt.gt(timestamp)));

    expect(sql).toBe(
      `SELECT * FROM "person" WHERE "person"."createdAt" > '2024-01-01T00:00:00.123000Z'`
    );
  });

  it('renders semijoin queries without additional filters', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.person
        .rightSemijoin(qb.orders, (person, order) =>
          order.person_id.eq(person.id)
        )
        .build()
    );

    expect(sql).toBe(
      `SELECT "orders".* FROM "person" JOIN "orders" ON "orders"."person_id" = "person"."id"`
    );
  });

  it('renders semijoin queries alongside existing predicates', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.person
        .where(row => row.age.eq(42))
        .rightSemijoin(qb.orders, (person, order) =>
          order.person_id.eq(person.id)
        )
        .build()
    );

    expect(sql).toBe(
      `SELECT "orders".* FROM "person" JOIN "orders" ON "orders"."person_id" = "person"."id" WHERE "person"."age" = 42`
    );
  });

  it('escapes literals when rendering semijoin filters', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.person
        .where(row => row.name.eq("O'Brian"))
        .rightSemijoin(qb.orders, (person, order) =>
          order.person_id.eq(person.id)
        )
        .build()
    );

    expect(sql).toBe(
      `SELECT "orders".* FROM "person" JOIN "orders" ON "orders"."person_id" = "person"."id" WHERE "person"."name" = 'O''Brian'`
    );
  });

  it('renders compound AND filters for semijoin queries', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.person
        .where(row => and(row.name.eq('Alice'), row.age.eq(30)))
        .rightSemijoin(qb.orders, (person, order) =>
          order.person_id.eq(person.id)
        )
        .build()
    );

    expect(sql).toBe(
      `SELECT "orders".* FROM "person" JOIN "orders" ON "orders"."person_id" = "person"."id" WHERE ("person"."name" = 'Alice') AND ("person"."age" = 30)`
    );
  });

  it('basic where', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.orders.where(o => o.item_name.eq('Gadget')).build());
    expect(sql).toBe(
      `SELECT * FROM "orders" WHERE "orders"."item_name" = 'Gadget'`
    );
  });

  it('basic where ne', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.orders.where(o => o.item_name.ne('Gadget')).build());
    expect(sql).toBe(
      `SELECT * FROM "orders" WHERE "orders"."item_name" <> 'Gadget'`
    );
  });

  it('basic where lt', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.orders.where(o => o.item_name.lt('Gadget')).build());
    expect(sql).toBe(
      `SELECT * FROM "orders" WHERE "orders"."item_name" < 'Gadget'`
    );
  });

  it('basic where lte', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.orders.where(o => o.item_name.lte('Gadget')).build());
    expect(sql).toBe(
      `SELECT * FROM "orders" WHERE "orders"."item_name" <= 'Gadget'`
    );
  });

  it('basic where gt', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.orders.where(o => o.item_name.gt('Gadget')).build());
    expect(sql).toBe(
      `SELECT * FROM "orders" WHERE "orders"."item_name" > 'Gadget'`
    );
  });

  it('basic where gte', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.orders.where(o => o.item_name.gte('Gadget')).build());
    expect(sql).toBe(
      `SELECT * FROM "orders" WHERE "orders"."item_name" >= 'Gadget'`
    );
  });

  it('basic semijoin', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.person.rightSemijoin(qb.orders, (p, o) => p.id.eq(o.person_id)).build()
    );
    expect(sql).toBe(
      `SELECT "orders".* FROM "person" JOIN "orders" ON "person"."id" = "orders"."person_id"`
    );
  });

  it('basic left semijoin', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.person.leftSemijoin(qb.orders, (p, o) => p.id.eq(o.person_id)).build()
    );
    expect(sql).toBe(
      `SELECT "person".* FROM "orders" JOIN "person" ON "person"."id" = "orders"."person_id"`
    );
  });

  it('method-style chaining with .and()', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.person.where(row => row.age.gt(20).and(row.age.lt(30))).build()
    );
    expect(sql).toBe(
      `SELECT * FROM "person" WHERE ("person"."age" > 20) AND ("person"."age" < 30)`
    );
  });

  it('method-style chaining with .or()', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.person
        .where(row => row.name.eq('Carol').or(row.name.eq('Dave')))
        .build()
    );
    expect(sql).toBe(
      `SELECT * FROM "person" WHERE ("person"."name" = 'Carol') OR ("person"."name" = 'Dave')`
    );
  });

  it('method-style chaining with .not()', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.person.where(row => row.name.eq('Bob').not()).build());
    expect(sql).toBe(
      `SELECT * FROM "person" WHERE NOT ("person"."name" = 'Bob')`
    );
  });

  it('semijoin with filters on both sides', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.person
        .where(row => row.age.eq(42))
        .rightSemijoin(qb.orders, (p, o) => p.id.eq(o.person_id))
        .where(row => row.item_name.eq('Gadget'))
        .build()
    );
    expect(sql).toBe(
      `SELECT "orders".* FROM "person" JOIN "orders" ON "person"."id" = "orders"."person_id" WHERE ("person"."age" = 42) AND ("orders"."item_name" = 'Gadget')`
    );
  });

  it('passes builder directly to toSql() without .build()', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.person.where(row => row.age.eq(42)));
    expect(sql).toBe(`SELECT * FROM "person" WHERE "person"."age" = 42`);
  });

  it('passes table ref directly to toSql() without .build()', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(qb.person);
    expect(sql).toBe('SELECT * FROM "person"');
  });

  it('uses DB column names for accessors with explicit DB names', () => {
    const qb = makeQueryBuilder(schemaDef);
    const sql = toSql(
      qb.renamedColumns
        .where(row => row.displayName.eq('Alice').and(row.ageYears.gt(30)))
        .build()
    );

    expect(sql).toBe(
      `SELECT * FROM "renamed_columns" WHERE ("renamed_columns"."display_name" = 'Alice') AND ("renamed_columns"."age_years" > 30)`
    );
  });
});

describe('makeFromBuilder', () => {
  // Exercises the query builder used by `subscriptionBuilder().subscribe(tables => ...)`:
  // root tables (no dot in `sourceName`) are exposed directly, while namespaced/submodule
  // tables (dotted `sourceName`, e.g. `"lib.orders"`) are grouped under a sub-object keyed
  // by the namespace, so two tables with the same accessor name in different namespaces
  // don't collide.
  it('exposes root-level tables (no dot in sourceName) directly', () => {
    const from = makeFromBuilder(schemaDef.tables);
    const sql = toSql(from.person.build());

    expect(sql).toBe('SELECT * FROM "person"');
  });

  it('groups a namespaced table (dotted sourceName) under its namespace', () => {
    const namespacedTables = {
      ...schemaDef.tables,
      orders: { ...schemaDef.tables.orders, sourceName: 'lib.orders' },
    };
    const from = makeFromBuilder(namespacedTables) as any;

    expect(from.orders).toBeUndefined();
    const sql = toSql(from.lib.orders.build());
    expect(sql).toBe('SELECT * FROM "lib"."orders"');
  });

  it('keeps a root table with the same accessor name distinct from a namespaced one', () => {
    const namespacedTables = {
      ...schemaDef.tables,
      orders: { ...schemaDef.tables.orders, sourceName: 'lib.orders' },
    };
    const from = makeFromBuilder(namespacedTables) as any;

    // Root `person` is unaffected by the `lib.orders` namespace grouping.
    expect(toSql(from.person.build())).toBe('SELECT * FROM "person"');
    expect(toSql(from.lib.orders.build())).toBe('SELECT * FROM "lib"."orders"');
  });
});
