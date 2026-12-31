import { schema, table, t, SenderError } from 'spacetimedb/server';

const db = schema({
  notice: table({ public: true, event: true }, { message: t.string() }),
});
export default db;

export const emit = db.reducer(
  { message: t.string(), abort: t.bool() },
  (ctx, { message, abort }) => {
    ctx.db.notice.insert({ message });
    if (abort) throw new SenderError('cancelled');
  }
);
