import spacetimedb from '../../src/submodule/schema';
import { install } from '../../src/submodule/install';
export {
  addLobbyAdmin,
  cancelTicket,
  joinQueue,
  joinRoom,
  leaveRoom,
  lobbySweep,
  removeLobbyAdmin,
  setRating,
  updateConfig,
} from '../../src/submodule/operations';
export {
  lobbyAdminMatchResults,
  lobbyAdminRoomSeats,
  lobbyAdminRooms,
  lobbyAdminTickets,
  lobbyQueueSummary,
  lobbyRankedLeaderboard,
  myLobbyRatings,
  myLobbyRoomSeats,
  myLobbyRooms,
  myLobbyTickets,
} from '../../src/submodule/views';

export default spacetimedb;

export const init = spacetimedb.init(ctx => {
  install(ctx);
});
