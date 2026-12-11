// The module the playground's editor starts with. The interactive tutorial
// begins from the same code.
export const STARTER_MODULE = `import { schema, table, t } from 'spacetimedb/server';

const person = table(
  { name: 'person', public: true },
  {
    name: t.string(),
  }
);

const spacetimedb = schema({ person });
export default spacetimedb;

export const add = spacetimedb.reducer({ name: t.string() }, (ctx, { name }) => {
  ctx.db.person.insert({ name });
});
`;

/** The database the playground's Publish button publishes to. */
export const DATABASE = 'playground';
