import { schema } from './schema.ts';
import { table } from '../lib/table.ts';
import t from '../lib/type_builders.ts';

const person = table(
  {
    name: 'person',
    indexes: [
      {
        accessor: 'name_id_idx',
        name: 'name_id_idx',
        algorithm: 'btree',
        columns: ['name', 'id'] as const,
      },
    ],
  },
  {
    id: t.u32().primaryKey(),
    name: t.string(),
  }
);

const personWithExtra = table(
  { name: 'personWithExtra' },
  {
    id: t.u32(),
    name: t.string(),
    extraField: t.string(),
  }
);

const personWithMissing = table(
  { name: 'personWithMissing' },
  {
    id: t.u32(),
  }
);

const personReordered = table(
  { name: 'personReordered' },
  {
    name: t.string(),
    id: t.u32(),
  }
);

const order = table(
  {
    name: 'order',
    indexes: [
      {
        accessor: 'id_person_id',
        name: 'id_person_id', // We are adding this to make sure `person_id` still isn't considered indexed.
        algorithm: 'btree',
        columns: ['id', 'person_id'] as const,
      },
    ],
  },
  {
    id: t.u32().primaryKey(),
    person_name: t.string().index(),
    person_id: t.u32(),
  }
);

const eventOnly = table(
  {
    name: 'eventOnly',
    event: true,
  },
  {
    id: t.u32().primaryKey(),
    person_id: t.u32(),
  }
);

const spacetime = schema({
  person,
  order,
  eventOnly,
  personWithExtra,
  personReordered,
  personWithMissing,
});

const arrayRetValue = t.array(person.rowType);
const optionalPerson = t.option(person.rowType);
const multiplePrimaryKeyRows = t.array(
  t.row('MultiplePrimaryKeyRows', {
    id: t.u32().primaryKey(),
    name: t.string().primaryKey(),
  })
);

spacetime.anonymousView({ name: 'v1', public: true }, arrayRetValue, ctx => {
  return ctx.from.person.build();
});

// @ts-expect-error views can have at most one primaryKey column on the returned row type.
spacetime.anonymousView(
  { name: 'multiplePrimaryRows', public: true },
  multiplePrimaryKeyRows,
  () => []
);

// @ts-expect-error the same multiple-primary-key check also applies to query-builder views.
spacetime.anonymousView(
  { name: 'multiplePrimaryRowsQuery', public: true },
  multiplePrimaryKeyRows,
  ctx => {
    return ctx.from.person;
  }
);

spacetime.anonymousView(
  { name: 'optionalPerson', public: true },
  optionalPerson,
  ctx => {
    return ctx.db.person.iter().next().value;
  }
);

spacetime.anonymousView(
  { name: 'optionalPersonWrong', public: true },
  optionalPerson,
  // @ts-expect-error returns a value of the wrong type.
  ctx => {
    return ctx.db.order.iter().next().value;
  }
);

// Extra fields are only an issue for queries.
spacetime.anonymousView(
  { name: 'optionalPersonWithExtra', public: true },
  optionalPerson,
  ctx => {
    return ctx.db.personWithExtra.iter().next().value;
  }
);

spacetime.anonymousView(
  { name: 'v2', public: true },
  arrayRetValue,
  // @ts-expect-error returns a query of the wrong type.
  ctx => {
    return ctx.from.order.build();
  }
);

// For queries, we can't return rows with extra fields.
spacetime.anonymousView(
  { name: 'v3', public: true },
  arrayRetValue,
  // @ts-expect-error returns a query of the wrong type.
  ctx => {
    return ctx.from.personWithExtra.build();
  }
);

// Ideally this would fail, since we depend on the field ordering for serialization.
spacetime.anonymousView(
  { name: 'reorderedPerson', public: true },
  arrayRetValue,
  // Comment this out if we can fix the types.
  // // @ts-expect-error returns a query of the wrong type.
  ctx => {
    return ctx.from.personReordered.build();
  }
);

// Fails because it is missing a field.
spacetime.anonymousView(
  { name: 'missingField', public: true },
  arrayRetValue,
  // @ts-expect-error returns a query of the wrong type.
  ctx => {
    return ctx.from.personWithMissing.build();
  }
);

spacetime.anonymousView({ name: 'v4', public: true }, arrayRetValue, ctx => {
  // @ts-expect-error returns a query of the wrong type.
  const _invalid = ctx.from.person.where(row => row.id.eq('string')).build();
  const _columnEqs = ctx.from.person.where(row => row.id.eq(row.id)).build();
  return ctx.from.person.where(row => row.id.eq(5)).build();
});

spacetime.anonymousView({ name: 'v5', public: true }, arrayRetValue, ctx => {
  const _nonIndexedSemijoin = ctx.from.person
    .where(row => row.id.eq(5))
    // @ts-expect-error person_id is not indexed.
    .leftSemijoin(ctx.from.order, (p, o) => p.id.eq(o.person_id))
    .build();
  const _fromCompositeIndex = ctx.from.person
    .where(row => row.id.eq(5))
    .leftSemijoin(ctx.from.order, (p, o) => p.name.eq(o.person_name))
    .build();
  const _mixedScopeAndInJoinPredicate = ctx.from.person
    // @ts-expect-error semijoin on(...) only supports one table scope for and/or clauses.
    .leftSemijoin(ctx.from.order, (p, o) => p.id.eq(o.id).and(o.id.eq(5)))
    .build();
  return ctx.from.person
    .where(row => row.id.eq(5))
    .leftSemijoin(ctx.from.order, (p, o) => p.id.eq(o.id))
    .build();
});

// Views can take params, which are passed to the function as an object.
spacetime.anonymousView(
  { name: 'personById', public: true },
  { id: t.u32() },
  arrayRetValue,
  (ctx, { id }) => {
    const _id: number = id;
    // @ts-expect-error `id` is a number.
    const _notAString: string = id;
    return ctx.from.person.where(row => row.id.eq(id)).build();
  }
);

spacetime.view(
  { name: 'personByName', public: true },
  { name: t.string() },
  optionalPerson,
  (ctx, { name }) => {
    const _sender = ctx.sender;
    for (const row of ctx.db.person.iter()) {
      if (row.name === name) {
        return row;
      }
    }
    return undefined;
  }
);

spacetime.anonymousView(
  { name: 'unknownParam', public: true },
  { id: t.u32() },
  arrayRetValue,
  // @ts-expect-error `name` is not one of this view's params.
  (_ctx, { name: _name }) => []
);

// @ts-expect-error the multiple-primary-key check also applies to views with params.
spacetime.anonymousView(
  { name: 'multiplePrimaryRowsWithParams', public: true },
  { id: t.u32() },
  multiplePrimaryKeyRows,
  () => []
);

// `ctx.db.eventOnly` in a view is not tested here: the schema's `namespaces` type
// has a string index signature, so any name on `ctx.db` type-checks. Event tables
// are left out of view contexts at runtime instead.

spacetime.view({ name: 'v8', public: true }, arrayRetValue, ctx => {
  // @ts-expect-error event tables should not be exposed in view query builder context.
  return ctx.from.eventOnly;
});

spacetime.anonymousView({ name: 'v9', public: true }, arrayRetValue, ctx => {
  // @ts-expect-error event tables should not be exposed in view query builder context.
  return ctx.from.eventOnly;
});

// A `t.query(...)` view's `from` has event tables: a query over one makes an event view.
const eventOnlyQuery = t.query(eventOnly.rowType);

spacetime.view({ name: 'v10', public: true }, eventOnlyQuery, ctx => {
  return ctx.from.eventOnly;
});

spacetime.anonymousView({ name: 'v11', public: true }, eventOnlyQuery, ctx => {
  return ctx.from.eventOnly.where(row => row.person_id.eq(1));
});

spacetime.anonymousView(
  { name: 'v12', public: true },
  eventOnlyQuery,
  // @ts-expect-error a `t.query(...)` view must return a query, not rows.
  () => []
);

spacetime.anonymousView(
  { name: 'v13', public: true },
  eventOnlyQuery,
  // @ts-expect-error the query must read the declared row type.
  ctx => ctx.from.person
);

// A return builder that is either an array or an option still takes a callback
// returning either shape.
const arrayOrOption = Math.random() < 0.5 ? arrayRetValue : optionalPerson;

spacetime.anonymousView({ name: 'v14', public: true }, arrayOrOption, ctx => {
  const first = ctx.db.person.iter().next().value;
  return Math.random() < 0.5 ? first : [...ctx.db.person.iter()];
});
