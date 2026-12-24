-- Queries that real apps needed, taken from the example apps in the spacetimedb-cookbook repository.
-- Some were written as SQL or with the typed query builder.
-- Others were written as code, in a view or in the client, because SQL could not express them;
-- those are given here as the SQL they stand for.
-- Tables and columns are renamed to this fixture's; each statement names the file it came from.
--
-- `:sender` is the fixture's first gym_user, a known_identity, and the client of appointments 1 and 4.

-- web-request-example

-- frontend/src/Stdb.tsx and special-client/Program.cs, as subscriptions.
SELECT * FROM web_request;

-- server/Lib.cs, as a client visibility filter. The join has no ON.
-- oracle: skip the reference has no :sender
SELECT web_request.* FROM web_request JOIN known_identity WHERE known_identity.identity = :sender;

-- chess-tournament

-- agents/shared/match.ts, run by the database owner to register an agent.
-- oracle: skip the reference reads the hex literal as the number 7
INSERT INTO agent (identity) VALUES (0x0000000000000000000000000000000000000000000000000000000000000007);
SELECT * FROM agent;

-- agents/shared/match.ts and src/MatchView.tsx, as subscriptions.
SELECT * FROM chess_move WHERE match_id = 1;
SELECT * FROM comment WHERE match_id = 1;

-- src/game.ts sorts the moves it subscribed to.
SELECT * FROM chess_move WHERE match_id = 1 ORDER BY move_index;

-- src/Commentary.tsx sorts the comments it subscribed to, newest first.
SELECT * FROM comment WHERE match_id = 1 ORDER BY posted_at DESC;

-- gym-bookings

-- setup.sh
select * from gym_user;

-- spacetimedb/src/index.ts, the view `me`.
-- oracle: skip the reference has no :sender
SELECT * FROM gym_user WHERE identity = :sender;

-- spacetimedb/src/index.ts, the view `providers`, which filters every user in code.
SELECT * FROM gym_user WHERE service IS NOT NULL;

-- src/App.tsx sorts the providers.
SELECT * FROM gym_user WHERE service IS NOT NULL ORDER BY name;

-- src/WeekCalendar.tsx, as a subscription: my appointments in one week.
-- oracle: skip the reference has no :sender
SELECT * FROM appointment WHERE client = :sender AND starts_at >= '2026-01-05T00:00:00+00:00' AND starts_at < '2026-01-12T00:00:00+00:00';

-- The same range without :sender, so that the reference can check it.
SELECT * FROM appointment WHERE starts_at >= '2026-01-05T00:00:00+00:00' AND starts_at < '2026-01-12T00:00:00+00:00';

-- spacetimedb/src/index.ts, the view `my_appointments`:
-- two index lookups, then two lookups of a user for each row.
-- oracle: skip the reference has no :sender
SELECT a.id, a.client, a.provider, a.starts_at, c.name AS client_name, p.name AS provider_name, p.service
FROM appointment a
LEFT JOIN gym_user c ON c.identity = a.client
LEFT JOIN gym_user p ON p.identity = a.provider
WHERE a.client = :sender OR a.provider = :sender;

-- The same joins without :sender, so that the reference can check them.
SELECT a.id, a.client, a.provider, a.starts_at, c.name AS client_name, p.name AS provider_name, p.service
FROM appointment a
LEFT JOIN gym_user c ON c.identity = a.client
LEFT JOIN gym_user p ON p.identity = a.provider;

-- src/Schedule.tsx sorts the appointments.
SELECT * FROM appointment ORDER BY starts_at;

-- spacetimedb/src/index.ts, the view `sessions_per_week`:
-- a loop over every appointment that counts them by week, for admins only.
-- oracle: skip the reference has no :sender and no date_trunc
SELECT date_trunc('week', starts_at) AS week_start, COUNT(*) AS sessions
FROM appointment
WHERE EXISTS (SELECT 1 FROM gym_user WHERE identity = :sender AND is_admin = true)
GROUP BY date_trunc('week', starts_at);

-- wikiwatch

-- scripts/set-contact.sh
DELETE FROM settings WHERE id = 0;
INSERT INTO settings (id, wikipedia_contact) VALUES (0, 'someone@example.com');
SELECT wikipedia_contact FROM settings;

-- src/subscriptions.ts, as subscriptions.
SELECT * FROM edit WHERE live = true;
SELECT * FROM edit WHERE page_id = 7;
SELECT * FROM article_preview WHERE page_id = 7;
SELECT * FROM edit WHERE in_argument = true;

-- src/subscriptions.ts, as a subscription: the previews of articles with a live edit.
-- The query builder's semijoin returns each preview once. This join returns it once for each edit.
SELECT article_preview.* FROM edit JOIN article_preview ON edit.page_id = article_preview.page_id WHERE edit.live = true;

-- The semijoin itself.
SELECT * FROM article_preview WHERE page_id IN (SELECT page_id FROM edit WHERE live = true);

-- src/replay.ts orders the edits it subscribed to.
SELECT * FROM edit WHERE live = true ORDER BY edited_at, rc_id;

-- src/components/ArticlePage.tsx sums the change in size of an article's edits.
SELECT SUM(new_len - old_len) FROM edit WHERE page_id = 7;

-- src/replay.ts ranks articles and keeps the top few.
-- It ranks by a score that decays with age. This ranks by the number of edits.
SELECT page_id, COUNT(*) AS edits FROM edit WHERE live = true AND is_bot = false GROUP BY page_id ORDER BY edits DESC, page_id LIMIT 2;

-- src/arguments.ts finds who has reverted an article at least twice.
SELECT page_id, user_name, COUNT(*) AS reverts
FROM edit
WHERE in_argument = true AND is_bot = false
GROUP BY page_id, user_name
HAVING COUNT(*) >= 2
ORDER BY page_id, reverts DESC, user_name;

-- multiple-position-updates

-- rust-module/src/lib.rs describes these two as the subscriptions a client would make,
-- for entities near to it and far from it. `my_pos_x` and `my_pos_z` are 0 here.
-- oracle: skip the reference has no nested columns
SELECT * FROM entity_position
WHERE transform.position.x <= (0 + 10) AND transform.position.x >= (0 - 10)
AND transform.position.z <= (0 + 10) AND transform.position.z >= (0 - 10);

-- oracle: skip the reference has no nested columns
SELECT * FROM entity_position
WHERE transform.position.x > (0 + 10) OR transform.position.x < (0 - 10)
OR transform.position.z > (0 + 10) OR transform.position.z < (0 - 10);
