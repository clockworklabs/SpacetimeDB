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
- Ships stay in play and attack once per turn, from the turn after they arrive. Spells take effect once.
- Enemy Shield ships must be attacked first.
- Drag a card or ship to its target, or click both.
- Hover a ship's name to read its abilities.
- Turns are timed. Time out twice in a row and you lose.

## Explore the project structure

Rules and cards are in `spacetimedb/src/index.ts`, the interface in `src/`. `src/motion/` only animates moves.

```
my-spacetime-app/
├── spacetimedb/              # Your Spacetime module
│   └── src/
│       └── index.ts          # Cards, tables, reducers, and timers
├── src/                      # React frontend
│   ├── App.tsx               # Subscriptions and screens
│   ├── Screens.tsx           # Title and matchmaking
│   ├── Board.tsx             # The board, and clicks and drags into moves
│   ├── targeting.ts          # What a card or ship can target
│   ├── useDrag.ts            # Dragging
│   ├── AimArrow.tsx          # The aiming arrow
│   ├── GameMenu.tsx          # Concede menu
│   ├── Mothership.tsx        # Mothership with hull and energy
│   ├── Cards.tsx             # Ships and cards
│   ├── useTimeLeft.ts        # Turn countdown
│   ├── view.ts               # One game's board from your seats and ships
│   ├── motion/               # Move animations
│   │   ├── useMoves.ts       # Receives moves and shows them in order
│   │   ├── useSentCards.ts   # Your played cards in flight
│   │   ├── PlayedCard.tsx    # A played card
│   │   ├── useBoardMotion.ts # Slides, draws, attacks, hits, and wrecks
│   │   └── animate.ts        # Animation helpers
│   ├── art/                  # SVG drawings
│   └── module_bindings/      # Auto-generated types
└── package.json
```

## Understand tables and reducers

Tables hold game state, and only reducers change it. There is one reducer per player action, such as `play_card`, `attack` and `end_turn`. The server checks every rule and throws a `SenderError` for an illegal move, which the client shows.

## Test with the CLI

```bash
cd my-spacetime-app
spacetime call set_name '"Ada"'
spacetime call find_game
```

After a few seconds the computer joins:

```bash
spacetime sql "SELECT * FROM my_games"
spacetime sql "SELECT * FROM my_seats"
spacetime sql "SELECT * FROM my_hand"
```

With no moves, you forfeit after two timed-out turns.

## Understand hidden hands and turns

- Tables are private, except `move`. Clients subscribe to views.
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

## Understand cards and abilities

Cards are defined in `CARDS` in `spacetimedb/src/index.ts`. A card's abilities each combine a trigger, an action, a target and an amount. The server writes the card text and works out spell targeting, so the client has no card logic.

## Customize the game

- Game numbers are at the top of `spacetimedb/src/index.ts`. The client reads them from the `rules` view.
- `playBotMove` is the computer player.
- Card art is matched by name in `src/art/`. A card without art gets a placeholder.

## Next steps

- Read the [TypeScript SDK Reference](https://spacetimedb.com/docs/clients/typescript) for detailed API docs
- See the [Chat App Tutorial](https://spacetimedb.com/docs/tutorials/chat-app) for another complete React example
