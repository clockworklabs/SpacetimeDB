import * as assert from 'node:assert/strict';
import {
  expectedScore,
  rankedBand,
  rankedSelection,
  updatedRating,
} from '../src/matchmaking';
import { lobbyCompositeKey } from '../src/keys';

assert.equal(expectedScore(1000, 1000), 0.5);
assert.ok(expectedScore(1200, 1000) > 0.75);
assert.equal(updatedRating(1000, 0.5, 1), 1016);
assert.equal(updatedRating(1000, 0.5, 0), 984);
assert.equal(updatedRating(100, 1, 0), 100);
assert.equal(updatedRating(5000, 0, 1), 5000);

const at = (microsSinceUnixEpoch: bigint) => ({ microsSinceUnixEpoch });
assert.equal(rankedBand({ createdAt: at(100_000_000n) }, 100_000_000n), 100);
assert.equal(rankedBand({ createdAt: at(0n) }, 20_000_000n), 200);
assert.equal(rankedBand({ createdAt: at(0n) }, 1_000_000_000n), 800);

// The index can return the ticket inserted in this transaction first.
const queue = [
  { ticketId: 'c', rating: 1090, createdAt: at(2n) },
  { ticketId: 'a', rating: 1000, createdAt: at(0n) },
  { ticketId: 'b', rating: 1160, createdAt: at(1n) },
];
assert.deepEqual(
  rankedSelection(queue, 5_000_000n)?.map(ticket => ticket.ticketId),
  ['a', 'c']
);
// Pick the closest rating within the oldest player's band.
const closest = [
  { ticketId: 'anchor', rating: 1000, createdAt: at(0n) },
  { ticketId: 'far', rating: 1090, createdAt: at(1n) },
  { ticketId: 'near', rating: 960, createdAt: at(3n) },
];
assert.deepEqual(
  rankedSelection(closest, 0n)?.map(ticket => ticket.ticketId),
  ['anchor', 'near']
);

// Far-apart ratings stay unmatched; selection stays fast at the scan cap.
const spread = Array.from({ length: 5000 }, (_, index) => ({
  rating: 100 + index * 1000,
  createdAt: at(BigInt(index)),
}));
const started = Date.now();
assert.equal(rankedSelection(spread, 0n), undefined);
assert.ok(Date.now() - started < 1000);

assert.notEqual(lobbyCompositeKey('a:b', 'c'), lobbyCompositeKey('a', 'b:c'));
assert.equal(lobbyCompositeKey('ranked', 'player-1'), '6:ranked8:player-1');

console.log('lobby tests passed');
