Get a multiplayer Spacetime whiteboard running with React and TypeScript.

## Prerequisites

- A recent version of [Node.js](https://nodejs.org/) 22, 24, or 26 or later
- [Spacetime CLI](https://spacetimedb.com/install) installed

Install the [Spacetime CLI](https://spacetimedb.com/install) before continuing.

---

## Create your project

Run the `spacetime dev` command to create a new project with a TypeScript Spacetime module and React client.

This will start the local Spacetime server, publish your module, generate TypeScript bindings, and start the React development server.

```bash
spacetime dev --template whiteboard-react-ts
```

## Open your app

Open [http://localhost:5173](http://localhost:5173), pick a name and start a board. The board code is in the address, so sharing the link invites people. For a second person on one computer, use a private window.

- Add notes, shapes, drawings and arrows. Double-click empty space for a note; Tab adds the next one.
- Selected items are held: others see your color and can't move them until you let go.
- Undo and redo cover your own changes only.
- Click someone's avatar to follow their view, or turn on Spotlight so everyone follows you.
- Press `R` for reactions, `/` for cursor chat, and `L` for the laser.
- Export saves the board as a PNG, drawn in the browser.

## Explore the project structure

The server is in `spacetimedb/`, the interface in `src/`.

```
my-spacetime-app/
├── spacetimedb/              # Your Spacetime module
│   └── src/
│       ├── index.ts          # Exports reducers and views
│       ├── limits.ts         # Sizes, rates and counts the server enforces
│       ├── schema.ts         # Tables
│       ├── views.ts          # One board's rows, by code
│       ├── reducers/         # Player actions and the cleanup timer
│       ├── board/            # Boards, presence, undo history and edits
│       └── items/            # One handler per item kind
├── src/                      # React frontend
│   ├── App.tsx               # Join screen or board, from the address
│   ├── board/                # Camera, input, selection, motion and commands
│   ├── items/                # How each item kind draws and exports
│   ├── tools/                # One file per toolbar tool
│   ├── spacetime/            # Subscriptions, pointer traffic and reducer calls
│   ├── chrome/               # Toolbars, panels and menus
│   └── module_bindings/      # Auto-generated types
└── package.json
```

## Understand tables and views

Tables are private except `pointer`. A client subscribes to views that take a board code, such as `board_items`, so only people with the code see a board's content. Only reducers change tables, and each checks that the caller is on the board and that its edit is legal. A refused edit throws a `SenderError`, which the client shows.

`pointer` is a public event table, because views can't read event tables yet. Anyone can watch every board's cursors, drags and views by board number, but never notes, text or drawings.

## Test with the CLI

```bash
cd my-spacetime-app
spacetime call set_name Ada
spacetime call create_board K7QXM2PA
spacetime sql "SELECT * FROM board_by_code('K7QXM2PA')"
```

Open `http://localhost:5173/#K7QXM2PA` to join it, then read its items:

```bash
spacetime sql "SELECT * FROM board_items('K7QXM2PA')"
```

## Understand live traffic

- Cursors, drag previews, laser trails, reactions and followed views go through `pointer`, an event table. Event rows reach subscribers and are never stored.
- Ink in progress, chat bubbles and the spotlight are short-lived tables, so late joiners see them.
- Each tab has its own presence. A disconnect takes the tab off the board. On reconnect the tab joins again and gets back its presence and undo history.
- `sweep_timer` frees items held by idle tabs, forgets tabs that never came back, and forgets names not seen for a while. It deletes boards nobody has used for a while, and empty boards sooner.

## Understand undo

Every edit records how to reverse itself, per presence. Undo skips steps that someone else's edit has since overwritten, and items someone else holds. Typing, erasing and nudging in quick succession each merge into one step. Steps are in `history`, and their changes in `history_change`, so counting steps never reads a change.

## Customize the whiteboard

- A new tool is a file in `src/tools/` and a line in `tools/index.ts`. A tool that draws while pressed adds its fields to `Draft` and a `Preview` component. Options of its own, like the pen's widths, go in `Toolbar.tsx` and `PhoneMenu.tsx`.
- A new item kind is a variant at the end of `ItemKind` in `schema.ts`, an add reducer in `reducers/items.ts`, a handler in `spacetimedb/src/items/`, a view and body in `src/items/`, a line in each `index.ts`, and a tool or command that adds it. A kind with rows of its own, as strokes have points, also needs a view in `views.ts` and an entry in `src/spacetime/boardData.ts`.
- A new pointer action is a variant in `PointerAction`, a check in `reducers/live.ts`, and a case in `src/spacetime/live.ts`.
- Colors, reactions and pen widths are in `src/config.ts`. Their counts must match `limits.ts`.

## Next steps

- Read the [TypeScript SDK Reference](https://spacetimedb.com/docs/clients/typescript) for detailed API docs
- See the [Chat App Tutorial](https://spacetimedb.com/docs/tutorials/chat-app) for another complete React example
