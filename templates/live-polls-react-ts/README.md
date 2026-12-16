# Pulse

Run live polls and anonymous Q&A with a React client and a TypeScript module for Spacetime.

## Start a room

Install the [Spacetime CLI](https://spacetimedb.com/install) and a supported Node.js version (see `engines` in `package.json`). Then run

```sh
spacetime dev --template live-polls-react-ts
```

1. Open the URL that Vite prints. Select **Create a room** and enter a name.
2. Select a template or **New poll**. Edit the question and two to six options. Select **Start poll**.
3. Select **Share room**. Open the link in a private window to try a second identity. You can also enter the six-character code on the home page.
4. Vote in both windows. Change a vote and watch the counts update. Post a question, upvote it, then mark it answered as the host.
5. Select **Present**. Use **Join** to show the room code, **Poll** to show results, or **Q&A** to show the three most popular open questions. Select a question to spotlight it. Press Escape to return to the controls.

On small screens, use the **Polls** and **Q&A** tabs to switch views. The demo poll on the home page uses sample counts and saves no votes.

## Run a live event

- Select **Add to queue** to save up to 20 polls. Only the host can read drafts. Expand a question to check its options. Use the play button to launch a specific poll, or **Start next poll** to run them in order.
- Choose a timer to close voting automatically. Leave **No timer** selected to close voting manually. Only one poll can be open at a time.
- Select **Hide results until reveal** for a surprise result. Everyone can see the vote total and their own selection. After voting closes, select **Reveal results** on the dashboard or in the presentation.
- Pick a poll from the history to reopen it. This keeps all votes and restarts the timer. Results stay visible once revealed.
- The online count includes the host. Multiple tabs with the same identity count once. The progress bar counts online voters. Total votes include people who left.
- Send a reaction with the icons near the room name. Reactions appear on the presenter’s screen and on other devices.

The QR code contains the current page URL. A localhost link works only on this computer. For phones, serve the app at a reachable URL and set `VITE_SPACETIMEDB_HOST` and `VITE_SPACETIMEDB_DB_NAME` to a database the phones can reach.

## How it works

- `spacetimedb/src/schema.ts` defines private tables. The room code selects a room. Anyone with the code can participate.
- `spacetimedb/src/views.ts` exposes room data and aggregate counts. Only the sender can read their own votes and upvotes through the views. Questions have no author field.
- `spacetimedb/src/reducers.ts` checks the host identity and updates ballots in one transaction. For hidden polls, it counts votes per option only on reveal. While a poll is open, only a small room activity row carries live totals. Closing the poll saves its results to history. A scheduled reducer closes each timed poll. The vote reducer also checks the deadline.
- `spacetimedb/src/presence.ts` counts an identity on its first connection and removes it on its last disconnect. A vote checks one indexed identity instead of scanning the audience. The server limits each identity to one reaction per 800 ms and each room to 128 active reactions. Reactions expire after five seconds.
- `src/useServerClock.ts` samples the `server_time` procedure when a timed poll starts, on reconnect, and on tab return during a timed poll. The presenter and audience count down to the same server deadline using a monotonic clock.
- `src/useRoom.ts` subscribes to seven views for the current room and refreshes only the views that change. `src/Audience.tsx` subscribes separately to new reactions. `src/panels/` contains the poll and Q&A controls.
- `src/main.tsx` saves the identity token in local storage for this database. Use the same browser profile and room link to return as host. Clearing site data loses that access.

This example allows 200 questions per room. An empty room expires after 30 days, including its polls, ballots, drafts and questions. Joining cancels the timer. The last person to leave starts a new one. Existing rooms from earlier versions get a timer the next time they empty. Codes are invitations, not authentication. For public events, consider sign-in, limits on requests, and a retention period that fits the event.

## Development

Run `npm test` for the server tests and `npm run build` to check both TypeScript projects and build the client.

After a schema change, run `npm run spacetime:generate` from the project root, even while `spacetime dev` is running. The default project has no automatic binding generation target. You can skip this command if you configure a TypeScript generate target in `spacetime.json`.
