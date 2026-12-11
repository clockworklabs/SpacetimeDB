Get a two-player Spacetime card game running with React and TypeScript.

## Prerequisites

- A recent version of [Node.js](https://nodejs.org/) 22, 24, or 26 or later
- [Spacetime CLI](https://spacetimedb.com/install) installed

Install the [Spacetime CLI](https://spacetimedb.com/install) before continuing.

---

## Create your project

Run the `spacetime dev` command to create a new project with a TypeScript Spacetime module and React client.

This will start the local Spacetime server, publish your module, generate TypeScript bindings, and start the React development server.

```bash
spacetime dev --template fleet-cards-react-ts
```

## Open your app

Open [http://localhost:5173](http://localhost:5173). If nobody else joins, you play the computer. For two players on one computer, use a private window for the second.

- Destroy the enemy mothership to win.
- Cards cost energy, which grows each turn.
- Ships stay in play and attack once per turn, from the turn after they arrive. Charge ships can attack the turn they arrive. Spells take effect once.
- Enemy Shield ships must be attacked first.
- Drag a card or ship to its target, or click both.
- Hover a ship's name to read its abilities.
- Turns are timed. Time out too often in a row and you lose.

## Explore the project structure

The server is in `spacetimedb/`, the interface in `src/`.

```
my-spacetime-app/
├── data/                     # Rules, decks, and one file per card
├── spacetimedb/              # Your Spacetime module
│   └── src/
│       ├── index.ts          # Exports reducers and views
│       ├── codes.ts          # Ids for cards, decks and abilities
│       ├── schema.ts         # Tables
│       ├── views.ts          # What each player sees
│       ├── reducers/         # Player actions, timers, and data upload
│       ├── game/             # Turns, combat, and the computer player
│       ├── abilities/        # Ability actions and targets
│       ├── timers/           # Timer kinds
│       └── staticData/       # Checks and loads each data folder
├── scripts/uploadData.ts     # Uploads data/
├── src/                      # React frontend
│   ├── App.tsx               # Subscriptions and screens
│   ├── Screens.tsx           # Name entry, title and matchmaking
│   ├── board/                # Board, cards, targeting, and dragging
│   ├── motion/               # Move animations and sound
│   ├── art/                  # SVG drawings
│   └── module_bindings/      # Auto-generated types
└── package.json
```

## Understand tables and reducers

Tables hold game state, and only reducers change it. There is one reducer per player action, such as `play_card`, `attack` and `end_turn`. The server checks every rule and throws a `SenderError` for an illegal move, which the client shows.

## Test with the CLI

```bash
cd my-spacetime-app
spacetime call set_name Ada
spacetime call find_game
```

After a few seconds the computer joins:

```bash
spacetime sql "SELECT * FROM my_games"
spacetime sql "SELECT * FROM my_seats"
spacetime sql "SELECT * FROM my_hand"
```

With no moves, your turns time out until you forfeit.

## Understand hidden hands and turns

- Tables are private, except `move` and `rules`. Clients subscribe to views.
- `my_player`, `my_games`, `my_seats`, `my_ships`: your games and their boards.
- `my_hand`: your cards only.
- `move` is public because views can't read event tables yet, so moves hold nothing secret.
- Draws use `ctx.random`.
- `game_timer` schedules turn timeouts, the computer's moves, and cleanup.

## Understand moves

Tables show the current board, not how it changed. Each move inserts a row in `move`, an event table, listing its effects in order. Event rows go to subscribers and are never stored.

`useMoves` subscribes to its game's moves:

```typescript
connection
  .subscriptionBuilder()
  .subscribe(tables.move.where(row => row.gameId.eq(gameId)));
connection.db.move.onInsert((ctx, move) => {
  // Show the move.
});
```

A move arrives in the same update as the rows it changed, so `useMoves` has the board before and after.

## Understand game data

- The dev server uploads `data/` when it starts and when a data file changes. Set `VITE_UPLOAD_DATA=false` to turn this off. After a publish that clears the database, run `npm run upload-data`.
- Uploads use your `spacetime login` token, or the `SPACETIMEDB_TOKEN` environment variable if it is set.
- To publish and upload to a deployed database in one step, put its `VITE_SPACETIMEDB_HOST` and `VITE_SPACETIMEDB_DB_NAME` in `.env.production`, the file a production build reads, and run `npm run spacetime:publish:data` (or `npm run upload-data production` for data only).
- Each data folder or top-level file has a loader in `spacetimedb/src/staticData/`.
- Cards, decks, triggers, actions and targets have number ids, named in `spacetimedb/src/codes.ts`. Never change an id once used, because tables store the number.
- Data files are TypeScript, so editors check them against the server's types. The server checks everything again on upload.
- Files are staged in batches. `commit_staged_data` checks them and replaces all game data in one transaction, so a bad file changes nothing.
- Only admins can upload. `init` makes the publisher an admin.
- `card_definition` is private. Your hand, ships and moves carry the card faces.

## Understand cards and abilities

A card is a Ship or a Spell. Passives, such as Shield, are always on. Each ability combines a trigger, an action, a target and an amount. Actions and targets are handlers in `spacetimedb/src/abilities/`, one file each. The server writes the card text on upload. The client highlights legal moves as a hint.

## Customize the game

- Cards, decks and rules are in `data/`. A new card or deck also needs an id in `codes.ts`. A change to `codes.ts` needs a publish before the upload; `spacetime dev` publishes on save.
- A new action or target is a file in `spacetimedb/src/abilities/actions/` or `abilities/targets/`, with an id in `codes.ts` and a line in `abilities/index.ts`.
- `spacetimedb/src/game/bot.ts` is the computer player.
- Card art is matched by card id in `src/art/`. A card without art gets a placeholder.

## Next steps

- Read the [TypeScript SDK Reference](https://spacetimedb.com/docs/clients/typescript) for detailed API docs
- See the [Chat App Tutorial](https://spacetimedb.com/docs/tutorials/chat-app) for another complete React example
