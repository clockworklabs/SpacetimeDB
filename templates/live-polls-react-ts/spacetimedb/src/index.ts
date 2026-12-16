import { t } from 'spacetimedb/server';
import spacetime from './schema';

export default spacetime;
export * from './reducers';
export { expireRoom } from './retention';
export * from './views';
export {
  joinRoom,
  leaveRoom,
  onDisconnect,
  roomAttendance,
  react,
  expireReaction,
  roomReactions,
} from './presence';

export const serverTime = spacetime.procedure(
  {},
  t.timestamp(),
  ctx => ctx.timestamp
);
