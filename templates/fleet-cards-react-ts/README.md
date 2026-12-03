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

Navigate to [http://localhost:5173](http://localhost:5173) to play.

Each player commands a mothership with 20 hull. The first mothership to reach 0 hull loses.

- You start with 3 cards and draw 1 at the start of each turn. You can hold at most 7.
- If your deck is empty, each draw damages your mothership instead: 1 hull the first time, then 2, then 3.
- Your energy goes up by 1 each turn, to a maximum of 8. Spend it to play cards.
- Ship cards stay in play, in the slot of your row you drop them on. Drag a ship card onto an empty slot, or click the card and then the slot. You can have at most 5 ships in play.
- About one card in ten is a rare holographic edition. It looks different and plays the same.
- Spell cards take effect once. Drag a spell onto what it hits, or click it and then its target. A spell that hits every enemy ship, such as Flak Burst, can be dropped anywhere in either lane.
- Many ships have abilities, written on the card: something they do when played, when destroyed, or at the start or end of your turn. In play, a ship with abilities has a small diamond after its name. Point at the name to read them.
- A ship can't attack on the turn it is played, unless it has Charge. After that, each ship attacks once per turn.
- Drag one of your ready ships onto an enemy ship or the enemy mothership, or click one and then the other. Two ships deal damage to each other. A mothership doesn't hit back.
- While the enemy has a Shield ship in play, your ships must attack a Shield ship. Spells ignore Shield.
- You have 45 seconds per turn. Miss two turns in a row and you lose.
- If one move destroys both motherships, the first to reach 0 hull loses.

If nobody else joins within 5 seconds, the computer takes the other seat. To play another person on the same computer, open the second player in a private window, so each player gets their own identity.

## Explore the project structure

Your project contains both server and client code.

Edit `spacetimedb/src/index.ts` to change the rules or the cards. Edit the files in `src/` to change the game interface. The client talks to Spacetime in `App.tsx`, which subscribes to your own game's rows and calls the reducers, and in `src/motion/useMoves.ts`, which receives each move. `Board.tsx` turns your clicks and drags into moves. Everything in `src/motion/` is there to show each move as it happens. It decides when the board draws a move, and never what a player may do.

```
my-spacetime-app/
├── spacetimedb/              # Your Spacetime module
│   └── src/
│       └── index.ts          # Cards and abilities, tables, reducers, and timers
├── src/                      # React frontend
│   ├── App.tsx               # Subscriptions, reducer calls, and the screens around the game
│   ├── Screens.tsx           # The title and the matchmaking radar
│   ├── Board.tsx             # The game board, turns, and playing cards
│   ├── targeting.ts          # Which ships and motherships a card or ship can aim at
│   ├── useDrag.ts            # Dragging cards and ships to their targets
│   ├── AimArrow.tsx          # The arrow drawn while you aim
│   ├── GameMenu.tsx          # The gear menu that holds Concede
│   ├── Mothership.tsx        # A mothership with its hull and energy meters
│   ├── Cards.tsx             # Ships in play and cards in hand
│   ├── useTimeLeft.ts        # The turn countdown
│   ├── view.ts               # One game's board, picked out of your seats and ships
│   ├── motion/               # Showing each move
│   │   ├── useMoves.ts       # Receives each move and shows them one at a time
│   │   ├── useSentCards.ts   # Your own played cards, until they reach what they hit
│   │   ├── PlayedCard.tsx    # A played card, held up and then sent to what it hits
│   │   ├── useBoardMotion.ts # Slides, draws, attacks, hits, and wrecks
│   │   └── animate.ts        # The small animation helpers they use
│   ├── art/                  # Ship, spell, mothership, emblem, card frame, and icon drawings
│   └── module_bindings/      # Auto-generated types
└── package.json
```

## Understand tables and reducers

Open `spacetimedb/src/index.ts` to see the module code. Tables store game state. Reducers are functions that modify data. They are the only way to write to the database.

The template has one reducer for each move a player makes:

- `set_name` picks your commander name.
- `find_game` joins a waiting player or starts waiting for one.
- `play_card` puts a ship from your hand into the slot you pick in your row.
- `cast_spell` casts a spell from your hand at the ship you pick. Leave out `target_ship_id` to pick a mothership instead, or for a spell that takes no target.
- `attack` sends one of your ships against an enemy ship, or against the enemy mothership when `target_ship_id` is left out.
- `end_turn` passes the turn.
- `concede` gives up the game.

Every rule is checked on the server. A reducer that rejects a move throws a `SenderError`, and the client shows its message:

```typescript
export const play_card = spacetimedb.reducer(
  { card_id: t.u64(), slot: t.u8() },
  (ctx, { card_id, slot }) => {
    const { me } = startMove(ctx);
    playCard(ctx, me, card_id, slot);
  }
);
```

## Test with the CLI

Open a new terminal and navigate to your project directory. Then use the Spacetime CLI to start a game and inspect it.

```bash
cd my-spacetime-app

# Pick a name, then find a game
spacetime call set_name '"Ada"'
spacetime call find_game

# Inspect your game, the board, and your hand
spacetime sql "SELECT * FROM my_games"
spacetime sql "SELECT * FROM my_seats"
spacetime sql "SELECT * FROM my_hand"
```

## Understand hidden hands and turns

A card game needs information that only one player can see. The module keeps it on the server:

- Every table but `move` is private. Clients cannot subscribe to them, and get what they may see through views instead. A view runs on the server for each player who subscribes to it.
- `my_player`, `my_games`, `my_seats` and `my_ships` return your own name, the games you have a seat in, and the seats and ships in those games. Both players see the board, each mothership's hull and energy, and how many cards each player holds.
- `my_hand` returns only your own cards in hand. Your opponent's hand never leaves the server.
- `move` is the one public table, because a view cannot read an event table yet. It is an event table: a row is sent to the clients once, and the table never keeps it. The client subscribes only to its own game's moves, but any client could subscribe to every game's, so a move holds only what both players see. See [Understand moves](#understand-moves).
- Decks are not stored in order. Each draw picks a random card left in the deck with `ctx.random`.
- `game_timer` is a schedule table. It runs `run_timer` to end a turn after 45 seconds, to seat the computer player, to play the computer's turn, and to delete a finished game after a minute. Two timed-out turns in a row lose the game.

## Understand moves

The tables hold the board as it is now. They don't say how it got that way, so an attack that destroys a ship would only make the ship disappear. The `move` table says what happened. Each reducer that makes a move inserts one row, with everything the move did in order:

```typescript
const move = table(
  { name: 'move', public: true, event: true },
  {
    game_id: t.u64(),
    seat_index: t.u8(),
    kind: MoveKind, // a card, an attack, or the end of a turn
    effects: t.array(Effect), // damage, repairs, boosts, and destroyed ships
  }
);
```

With `event: true`, Spacetime sends each row to the subscribed clients and the table never keeps it, so there is nothing to clean up. A player who opens the page in the middle of a game sees the current board, and no old moves.

`useMoves` subscribes to its game's moves. It gets no rows back, and hears of each row in a callback instead:

```typescript
connection
  .subscriptionBuilder()
  .subscribe(tables.move.where(row => row.gameId.eq(gameId)));
connection.db.move.onInsert((ctx, move) => {
  // Show the move.
});
```

The row arrives together with the rows the move changed. `useMoves` keeps the board from before and after each move, so it can hold an enemy card up before the board shows what the card did. What a player may do next always comes from the current tables.

## Understand cards and abilities

Every card is one line in `CARDS` at the top of `spacetimedb/src/index.ts`:

```typescript
shipCard('Scrap Drone', 1, 1, 2, repair('Destroyed', 'MyMothership', 2)),
shipCard('Laser Scout', 1, 2, 1, 'Charge'),
spellCard('Missile Strike', 2, damage('Play', 'Chosen', 3)),
```

A ship card has a name, a cost, attack and hull, then any keywords and abilities. A spell card has a name, a cost and abilities. The keywords are `Shield` and `Charge`. Each ability has:

- a trigger: `Play`, `Destroyed`, `TurnStart` or `TurnEnd`
- an action: `damage`, `repair`, `boost` or `draw`
- a target: `Chosen`, which the player picks when they cast a spell, or one picked for them, such as `EnemyShips`, `RandomEnemy` or `Self`
- an amount

The comment above `CARDS` explains each of them. `runAbilities` runs every ability, a spell's or a ship's: when a card is played, when a ship is destroyed, and at the start and end of each turn. It hands each one to `act`, the only place an action happens, which asks `targetsOf` what the action acts on.

The server writes each card's text from its abilities. It also works out what the player has to pick when they cast a spell (`aim`), and sends both with the card. So the client can show any card and aim any spell without knowing what it does:

- A new card built from the existing triggers, actions and targets is one line in `CARDS`, with no client change.
- A new action or target needs a case in `targetsOf` or `act`, and in `sentence` for the card text. A new action that a spell can aim also needs a case in `aimOf`. For the players to see a new action happen, add it to `EffectKind`, and give it a number at the end of `Board.tsx` and a colour under `.pop` in `src/motion/motion.css`.
- The module refuses to start if a card breaks the rules in that comment, such as a ship with a `Chosen` target, or if its text is too long to fit on the card.

`rules` is a view that sends the game's fixed numbers to the client: the mothership's hull, the energy cap, the number of slots and the turn length. Change them at the top of the module and the client follows.

## Customize the game

The game's numbers are at the top of `spacetimedb/src/index.ts`: the mothership's hull, the energy cap, the turn length, the hand and ship limits, and how rare a holographic card is (`HOLO_ONE_IN`).

The computer player is `playBotMove` in the same file. It makes one move at a time, so you can watch each one. It plays its most expensive cards first, casting a spell only when `botAim` finds a use for it, then attacks with every ready ship.

Each ship is an SVG drawing in `src/art/Ships.tsx`, and each spell one in `src/art/Spells.tsx`, looked up by the card's name. A new card needs a drawing there, or it gets a plain placeholder. Every drawing is a flat white mark, shown inside the emblem in `src/art/Emblem.tsx`: a ring of glyphs and a grey ring, which is a ship's hull. The lines on a card, front and back, are in `src/art/CardFrame.tsx`. The white and grey of the drawings are in `src/art/art.css`; the colours that change with the side or the card (`--side`, `--glyph` and `--tint`) are set in the stylesheet beside each part: `src/Board.css`, `src/Mothership.css` and `src/Cards.css`.

## Next steps

- Read the [TypeScript SDK Reference](https://spacetimedb.com/docs/clients/typescript) for detailed API docs
- See the [Chat App Tutorial](https://spacetimedb.com/docs/tutorials/chat-app) for another complete React example
