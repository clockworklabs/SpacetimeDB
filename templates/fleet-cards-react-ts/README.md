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
- Spell cards take effect once: Repair Drones repairs one of your ships or your mothership, Missile Strike hits one enemy ship or the enemy mothership, and Flak Burst hits every enemy ship.
- A ship can't attack on the turn it is played. After that, each ship attacks once per turn.
- Drag one of your ready ships onto an enemy ship or the enemy mothership, or click one and then the other. Two ships deal damage to each other. A mothership doesn't hit back.
- While the enemy has a Shield ship in play, your ships must attack a Shield ship. Spells ignore Shield.
- You have 45 seconds per turn. Miss two turns in a row and you lose.

If nobody else joins within 5 seconds, the computer takes the other seat. To play another person on the same computer, open the second player in a private window, so each player gets their own identity.

## Explore the project structure

Your project contains both server and client code.

Edit `spacetimedb/src/index.ts` to change the rules or the cards. Edit the files in `src/` to change the game interface. The client talks to Spacetime in `App.tsx`, which subscribes to the tables and calls the reducers, and `Board.tsx`, which turns your clicks and drags into moves. Everything in `src/motion/` only animates what the tables already say.

```
my-spacetime-app/
├── spacetimedb/              # Your Spacetime module
│   └── src/
│       └── index.ts          # Cards, tables, reducers, and timers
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
│   ├── motion/               # Animation only
│   │   ├── usePlays.ts       # Shows each card and attack one move at a time, from `played` and `combat`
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
- `cast_spell` casts a spell from your hand, at a ship or, when `target_ship_id` is left out, at a mothership.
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

# Inspect the public board and your private hand
spacetime sql "SELECT * FROM game"
spacetime sql "SELECT * FROM seat"
spacetime sql "SELECT * FROM my_hand"
```

## Understand hidden hands and turns

A card game needs information that only one player can see. The module keeps it on the server:

- `game`, `seat`, and `ship` are public. Both players see the board, each mothership's hull and energy, and how many cards each player holds.
- `played` and `combat` are public too. They record each card played and each attack, so both players can watch every move, including the enemy's spells and an attack that destroys a ship.
- `card` is private. Clients cannot subscribe to it.
- `my_hand` is a view that returns only the caller's own cards in hand. Your opponent's hand never leaves the server.
- Decks are not stored in order. Each draw picks a random card left in the deck with `ctx.random`, so there is no hidden order to read.
- `game_timer` is a schedule table. It runs `run_timer` to end a turn after 45 seconds, to seat the computer player, to play the computer's turn, and to delete a finished game after a minute. Two timed-out turns in a row lose the game.

## Customize the game

The card list and the game's numbers are at the top of `spacetimedb/src/index.ts`. Add ships or spells, change costs and stats, or change the mothership's hull, the energy cap, the turn length, or how rare a holographic card is (`HOLO_ONE_IN`) there. A new kind of spell needs a new `CardKind`, a case in `castSpell`, regenerated bindings, and a case in the client's `aimOf` (`src/targeting.ts`) and `effectOf` (`src/Cards.tsx`).

The computer player is `playBotMove` in the same file. It makes one move at a time, so you can watch each one. It plays its most expensive cards first, casting a spell only when `botSpellAim` finds a use for it, then attacks with every ready ship.

Each ship is an SVG drawing in `src/art/Ships.tsx`, and each spell one in `src/art/Spells.tsx`, looked up by the card's name. A new card needs a drawing there, or it gets a plain placeholder. Every drawing is a flat white mark, shown inside the emblem in `src/art/Emblem.tsx`: a ring of glyphs and a grey ring, which is a ship's hull. The lines on a card, front and back, are in `src/art/CardFrame.tsx`. The white and grey of the drawings are in `src/art/art.css`; the colours that change with the side (`--side` and `--glyph`) are in `src/Board.css`, and the colour of a card (`--tint`) is in `src/Cards.css`. Each part of the board is styled in the stylesheet beside its component.

`src/Board.tsx` and `src/Mothership.tsx` repeat four numbers from the module so they know how much to draw: the turn length, the ship limit, the mothership's hull, and the energy cap. Change them there when you change them on the server.

## Next steps

- Read the [TypeScript SDK Reference](https://spacetimedb.com/docs/clients/typescript) for detailed API docs
- See the [Chat App Tutorial](https://spacetimedb.com/docs/tutorials/chat-app) for another complete React example
