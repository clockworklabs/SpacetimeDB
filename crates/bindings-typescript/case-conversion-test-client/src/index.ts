/**
 * TypeScript SDK test client for case-conversion with Rust module `sdk-test-case-conversion`.
 *
 * Tests that:
 * - Table accessor names with digits (`player1`, `person2`) work correctly
 * - Field names with digit boundaries (`player1Id`, `currentLevel2`, `status3Field`) are converted
 * - Nested struct fields (`personInfo.ageValue1`) work
 * - Enum variants (`Player2Status`) work
 * - Reducers with explicit names (`banPlayer1`) work
 * - Reducers and procedures whose explicit names snake-casing would change (`ban2`, `sum2`) work
 * - Query builder filters and joins work with case-converted names
 *
 * Driven by the Rust test harness via subcommands:
 *   node dist/index.js insert-player
 *   node dist/index.js insert-person
 *   node dist/index.js ban-player
 *   node dist/index.js explicit-reducer-name
 *   node dist/index.js explicit-procedure-name
 *   node dist/index.js query-builder-filter
 *   node dist/index.js query-builder-join
 */

import { DbConnection, tables } from './module_bindings/index.js';

const SERVER_URL = process.env.SPACETIME_SDK_TEST_SERVER_URL;
if (!SERVER_URL) {
  throw new Error('Missing SPACETIME_SDK_TEST_SERVER_URL');
}

function dbNameOrPanic(): string {
  const name = process.env.SPACETIME_SDK_TEST_DB_NAME;
  if (!name) {
    throw new Error('Failed to read db name from env');
  }
  return name;
}

class TestError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'TestError';
  }
}

function assertEqual<T>(expected: T, found: T, label: string): void {
  const exp = JSON.stringify(expected);
  const fnd = JSON.stringify(found);
  if (exp !== fnd) {
    throw new TestError(`${label}: expected ${exp} but found ${fnd}`);
  }
}

/**
 * Connect to the database and run a callback once connected.
 * Returns a promise that resolves when the callback completes.
 */
function connectThen(callback: (db: DbConnection) => void): Promise<void> {
  const name = dbNameOrPanic();
  return new Promise<void>((resolve, reject) => {
    const conn = DbConnection.builder()
      .withDatabaseName(name)
      .withUri(SERVER_URL)
      .onConnect((ctx, _identity, _token) => {
        try {
          callback(ctx);
        } catch (error) {
          ctx.disconnect();
          reject(error);
        }
      })
      .onConnectError((_ctx, error) => {
        reject(error);
      })
      .build();

    // Store resolve/reject so tests can call them when done
    (conn as any).__resolve = resolve;
    (conn as any).__reject = reject;
  });
}

/**
 * Test: Insert a player via createPlayer1 reducer.
 * Verifies table accessor `player1`, field names with digit boundaries
 * (`player1Id`, `currentLevel2`, `status3Field`), and enum variant `Active1`.
 */
async function execInsertPlayer(): Promise<void> {
  await connectThen(db => {
    db.db.player1.onInsert((_ctx, row) => {
      try {
        assertEqual('Alice', row.playerName, 'playerName');
        assertEqual(5, row.currentLevel2, 'currentLevel2');
        assertEqual('Active1', row.status3Field.tag, 'status3Field tag');
        db.disconnect();
        (db as any).__resolve();
      } catch (error) {
        db.disconnect();
        (db as any).__reject(error);
      }
    });

    db.subscriptionBuilder()
      .onError(_ctx => {
        (db as any).__reject(new Error('Subscription errored'));
      })
      .onApplied(_ctx => {
        db.reducers.createPlayer1({
          player1Name: 'Alice',
          start2Level: 5,
        });
      })
      .subscribe([tables.player1]);
  });
}

/**
 * Test: Insert a person via addPerson2 reducer.
 * Verifies nested struct `personInfo` with digit-boundary fields
 * (`ageValue1`, `scoreTotal`), and table accessor `person2`.
 */
async function execInsertPerson(): Promise<void> {
  await connectThen(db => {
    db.db.person2.onInsert((_ctx, person) => {
      try {
        assertEqual('Bob', person.firstName, 'firstName');
        assertEqual(25, person.personInfo.ageValue1, 'ageValue1');
        assertEqual(1000, person.personInfo.scoreTotal, 'scoreTotal');
        db.disconnect();
        (db as any).__resolve();
      } catch (error) {
        db.disconnect();
        (db as any).__reject(error);
      }
    });

    db.db.player1.onInsert((_ctx, player) => {
      db.reducers.addPerson2({
        first3Name: 'Bob',
        playerRef: player.player1Id,
        ageValue: 25,
        scoreTotal: 1000,
      });
    });

    db.subscriptionBuilder()
      .onError(_ctx => {
        (db as any).__reject(new Error('Subscription errored'));
      })
      .onApplied(_ctx => {
        db.reducers.createPlayer1({
          player1Name: 'PlayerForPerson',
          start2Level: 1,
        });
      })
      .subscribe([tables.player1, tables.person2]);
  });
}

/**
 * Test: Ban a player via banPlayer1 reducer (explicit name).
 * Verifies that reducers with explicit names work, and that updating a player's
 * status from `Active1` to `BannedUntil(9999)` is reflected correctly.
 */
async function execBanPlayer(): Promise<void> {
  await connectThen(db => {
    db.db.player1.onUpdate((_ctx, _old, updated) => {
      try {
        assertEqual('BannedUntil', updated.status3Field.tag, 'status tag');
        assertEqual(9999, (updated.status3Field as any).value, 'ban value');
        db.disconnect();
        (db as any).__resolve();
      } catch (error) {
        db.disconnect();
        (db as any).__reject(error);
      }
    });

    db.db.player1.onInsert((_ctx, player) => {
      db.reducers.banPlayer1({
        player1Id: player.player1Id,
        banUntil6: 9999,
      });
    });

    db.subscriptionBuilder()
      .onError(_ctx => {
        (db as any).__reject(new Error('Subscription errored'));
      })
      .onApplied(_ctx => {
        db.reducers.createPlayer1({
          player1Name: 'ToBan',
          start2Level: 1,
        });
      })
      .subscribe(tables.player1);
  });
}

/**
 * Test: Ban a player via the `ban2` reducer.
 * Its server name is exactly `ban2`, but snake-casing the accessor gives `ban_2`.
 * The generated bindings must carry the explicit name, or the server reports no such reducer.
 */
async function execExplicitReducerName(): Promise<void> {
  await connectThen(db => {
    db.db.player1.onUpdate((_ctx, _old, updated) => {
      try {
        assertEqual('BannedUntil', updated.status3Field.tag, 'status tag');
        assertEqual(9999, (updated.status3Field as any).value, 'ban value');
        db.disconnect();
        (db as any).__resolve();
      } catch (error) {
        db.disconnect();
        (db as any).__reject(error);
      }
    });

    db.db.player1.onInsert((_ctx, player) => {
      db.reducers
        .ban2({ player1Id: player.player1Id, banUntil6: 9999 })
        .catch((db as any).__reject);
    });

    db.subscriptionBuilder()
      .onError(_ctx => {
        (db as any).__reject(new Error('Subscription errored'));
      })
      .onApplied(_ctx => {
        db.reducers.createPlayer1({
          player1Name: 'ToBan',
          start2Level: 1,
        });
      })
      .subscribe(tables.player1);
  });
}

/**
 * Test: Call the `sum2` procedure.
 * The same check as `execExplicitReducerName`, for a procedure.
 */
async function execExplicitProcedureName(): Promise<void> {
  await connectThen(db => {
    db.procedures
      .sum2({ a: 2, b: 3 })
      .then(sum => {
        assertEqual(5, sum, 'sum2 result');
        db.disconnect();
        (db as any).__resolve();
      })
      .catch((db as any).__reject);
  });
}

/**
 * Test: Query builder with a filter on a digit-boundary column.
 * Subscribes to player1 rows WHERE currentLevel2 == 5.
 */
async function execQueryBuilderFilter(): Promise<void> {
  await connectThen(db => {
    db.db.player1.onInsert((_ctx, row) => {
      try {
        assertEqual(5, row.currentLevel2, 'currentLevel2');
        assertEqual('FilterMatch', row.playerName, 'playerName');
        db.disconnect();
        (db as any).__resolve();
      } catch (error) {
        db.disconnect();
        (db as any).__reject(error);
      }
    });

    db.subscriptionBuilder()
      .onError(_ctx => {
        (db as any).__reject(new Error('Subscription errored'));
      })
      .onApplied(_ctx => {
        // Insert a player at level 3 (should NOT match filter)
        db.reducers.createPlayer1({
          player1Name: 'NoMatch',
          start2Level: 3,
        });
        // Insert a player at level 5 (should match filter)
        db.reducers.createPlayer1({
          player1Name: 'FilterMatch',
          start2Level: 5,
        });
      })
      .subscribe(tables.player1.where(p => p.currentLevel2.eq(5)));
  });
}

/**
 * Test: Query builder with a JOIN between player1 and person2.
 * Uses a right semijoin: player1 RIGHT SEMIJOIN person2 ON player1Id = playerRef.
 * Verifies digit-boundary column names work in join predicates and
 * joined results are received correctly.
 */
async function execQueryBuilderJoin(): Promise<void> {
  await connectThen(db => {
    db.db.person2.onInsert((_ctx, person) => {
      if (person.firstName === 'JoinPerson') {
        try {
          assertEqual('JoinPerson', person.firstName, 'firstName');
          assertEqual(30, person.personInfo.ageValue1, 'ageValue1');
          assertEqual(500, person.personInfo.scoreTotal, 'scoreTotal');
          db.disconnect();
          (db as any).__resolve();
        } catch (error) {
          db.disconnect();
          (db as any).__reject(error);
        }
      }
    });

    db.db.player1.onInsert((_ctx, player) => {
      if (player.playerName === 'JoinedPlayer') {
        db.reducers.addPerson2({
          first3Name: 'JoinPerson',
          playerRef: player.player1Id,
          ageValue: 30,
          scoreTotal: 500,
        });
      }
    });

    db.subscriptionBuilder()
      .onError(_ctx => {
        (db as any).__reject(new Error('Subscription errored'));
      })
      .onApplied(_ctx => {
        db.reducers.createPlayer1({
          player1Name: 'JoinedPlayer',
          start2Level: 7,
        });
      })
      .subscribe([
        tables.player1.rightSemijoin(tables.person2, (player, person) =>
          player.player1Id.eq(person.playerRef)
        ),
        tables.player1,
      ]);
  });
}

async function main(): Promise<void> {
  const testName = process.argv[2];
  if (!testName) {
    throw new Error(
      'Pass a test name as a command-line argument to the test client'
    );
  }

  try {
    switch (testName) {
      case 'insert-player':
        await execInsertPlayer();
        break;
      case 'insert-person':
        await execInsertPerson();
        break;
      case 'ban-player':
        await execBanPlayer();
        break;
      case 'explicit-reducer-name':
        await execExplicitReducerName();
        break;
      case 'explicit-procedure-name':
        await execExplicitProcedureName();
        break;
      case 'query-builder-filter':
        await execQueryBuilderFilter();
        break;
      case 'query-builder-join':
        await execQueryBuilderJoin();
        break;
      default:
        throw new Error(`Unknown test: ${testName}`);
    }
    console.log(`Test "${testName}" passed`);
    process.exit(0);
  } catch (error) {
    console.error(`Test "${testName}" failed:`, error);
    process.exit(1);
  }
}

main().catch(error => {
  console.error('Fatal error:', error);
  process.exit(1);
});
