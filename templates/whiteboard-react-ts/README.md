Get a shared Spacetime whiteboard running with React and TypeScript.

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

Open [http://localhost:5173](http://localhost:5173), pick a name and start a blank, retro or kanban board. The board code is in the address, so sharing the link invites people. For a second person on one computer, use a private window.

- Add notes, shapes, drawings, arrows, frames and stickers. Double-click empty space for a note; Tab adds the next one.
- Paste or drop images, or add them from the toolbar. The browser shrinks each one before upload.
- Dragging a frame by its title moves everything inside it.
- Dragging snaps to the edges and centers of nearby items. Hold Alt to drag freely.
- Selected items are held: others see your color and can't move them until you let go.
- Undo and redo cover your own changes only.
- Click someone's avatar to follow their view, or turn on Spotlight so everyone follows you.
- Press `R` for reactions, `/` for cursor chat, and `L` for the laser.
- Start a timer everyone sees, or a vote. Votes stay secret until the round ends.
- The map in the corner shows the whole board and your view. Press it to go there.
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
│       ├── reducers/         # Player actions, meetings and the cleanup timer
│       ├── board/            # Boards, starters, presence, meetings, the sweep, undo and edits
│       └── items/            # One handler per item kind
├── src/                      # React frontend
│   ├── App.tsx               # Join screen or board, from the address
│   ├── screens/              # The join screen
│   ├── board/                # Camera, input, selection, motion and commands
│   ├── items/                # How each item kind draws and exports
│   ├── tools/                # One file per toolbar tool
│   ├── spacetime/            # Subscriptions, pointer traffic and reducer calls
│   ├── chrome/               # Toolbars, panels and menus
│   ├── util/                 # Board codes and the store
│   └── module_bindings/      # Auto-generated types
└── package.json
```

## Understand tables and views

Tables are private except `pointer`. A client subscribes to views that take a board code, such as `board_items`, so only people with the code see a board's content. Only reducers change tables, and each checks that the caller is on the board and that its edit is legal. A refused edit throws a `SenderError`, which the client shows.

Votes are private: `my_votes` shows each person only their own while a round is open. Ending the round counts them into `board_vote_results`.

`pointer` is a public event table, because views can't read event tables yet. Anyone can watch every board's cursors, drags and views by board number, but never notes, text or drawings.

## Test with the CLI

```bash
cd my-spacetime-app
spacetime call set_name Ada
spacetime call create_board K7QXM2PA 0
spacetime sql "SELECT * FROM board_by_code('K7QXM2PA')"
```

Open `http://localhost:5173/#K7QXM2PA` to join it, then read its items:

```bash
spacetime sql "SELECT * FROM board_items('K7QXM2PA')"
```

## Understand live traffic

- Cursors, drag previews, laser trails, reactions and followed views go through `pointer`, an event table. Event rows reach subscribers and are never stored. A tab subscribes to other tabs’ pointer events and sends its view only while someone follows it.
- When you are alone, cursor and pen previews stay local. Releasing the pen still saves the stroke. On a shared board, the server tracks the number of preview points per tab so each new chunk needs no scan of earlier points.
- Ink in progress, chat bubbles and the spotlight use short-lived tables so late joiners can see them.
- Each tab has its own presence. A disconnect takes the tab off the board. On reconnect the tab joins again and gets back its presence and undo history.
- `sweep_timer` frees items held by idle tabs, forgets tabs that never came back, and forgets names not seen for a while. It deletes boards nobody has used for a while, and empty boards sooner.

## Understand images and timers

- Image bytes are in `image`, and an `Image` item points at its row. The row stays when the item is deleted, so undo can bring the picture back. When a board reaches its image caps, rows no item uses are deleted, and undo then skips those pictures.
- A timer is a `timer` row and a scheduled `timer_alarm`, which marks it done when time is up. Clients count down from `ends_at`.

## Understand undo

Every edit records how to reverse itself, per presence. Undo skips steps that someone else's edit has since overwritten, items someone else holds, and what a full board has no room for. Typing, erasing and nudging in quick succession each merge into one step. Steps are in `history`, and their changes in `history_change`, so counting steps never reads a change.

## Customize the whiteboard

- A new tool is a file in `src/tools/` and a line in `tools/index.ts`. A tool that draws while pressed adds its fields to `Draft` and a `Preview` component. Options of its own, like the pen's widths, go in `Toolbar.tsx` and `PhoneMenu.tsx`.
- A new item kind is a variant at the end of `ItemKind` in `schema.ts`, which needs `--delete-data` on publish because undo history stores items, an add reducer in `reducers/items.ts`, a handler in `spacetimedb/src/items/`, a view and body in `src/items/`, a line in each `index.ts`, and a tool or command that adds it. A kind with rows of its own, as strokes have points, also needs a view in `views.ts` and an entry in `src/spacetime/boardData.ts`.
- A new pointer action is a variant in `PointerAction`, a check in `reducers/live.ts`, and a case in `src/spacetime/live.ts`.
- Colors, reactions, pen widths and stickers are in `src/config.ts`. Their counts must match `limits.ts`.
- Starter boards are in `spacetimedb/src/board/starters.ts`, with their names in `src/config.ts` in the same order.

## Next steps

- Read the [TypeScript SDK Reference](https://spacetimedb.com/docs/clients/typescript) for detailed API docs
- See the [Chat App Tutorial](https://spacetimedb.com/docs/tutorials/chat-app) for another complete React example
