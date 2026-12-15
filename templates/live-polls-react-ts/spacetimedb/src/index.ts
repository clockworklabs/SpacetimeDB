import { t } from 'spacetimedb/server';
import spacetime from './schema';

export default spacetime;
export * from './reducers';
export * from './views';
export * from './presence';

export const serverTime = spacetime.procedure(
  {},
  t.timestamp(),
  ctx => ctx.timestamp
);
