-- Each `expect-error-mentions` line is something a good error message for the statement below it must say.
-- It describes what is wrong with the statement, not what we say today. See `error_quality` in sql_corpus.rs.
-- Some statements are written over several lines, and each of those has an `expect-error-at` line:
-- the line and column of the mistake, counted from 1 at the start of the statement.

-- Misspelled keywords and broken syntax.
-- expect-error-mentions: SELEXT
SELEXT * FROM player;
-- expect-error-mentions: FORM
-- expect-error-at: 2:1
SELECT *
FORM player;
-- expect-error-mentions: WERE
SELECT * FROM player WERE id = 1;
-- expect-error-mentions: WHERE
-- expect-error-at: 3:6
SELECT *
FROM player
WHERE;
-- expect-error-mentions: =
SELECT * FROM player WHERE id = ;
-- expect-error-mentions: ==
SELECT * FROM player WHERE id == 1;
-- expect-error-mentions: )
SELECT * FROM player WHERE (id = 1;
-- expect-error-mentions: )
-- expect-error-at: 3:13
SELECT *
FROM player
WHERE id = 1);
-- expect-error-mentions: SELECT
SELECT FROM player;
-- expect-error-mentions: FROM
SELECT * FROM;
-- expect-error-mentions: FROM
SELECT * player;
-- expect-error-mentions: FROM
SELECT id name FROM FROM player;
-- expect-error-mentions: string
SELECT * FROM player WHERE name = 'ann;
-- expect-error-mentions: BY
SELECT * FROM player ORDER id;
-- expect-error-mentions: GROUP
SELECT * FROM player GROUP BY level ORDER BY level GROUP BY level;
-- expect-error-mentions: GROUP
SELECT COUNT(*) AS n FROM player ORDER BY n GROUP BY level;

-- Names that do not exist.
-- expect-error-mentions: players
-- expect-error-at: 2:6
SELECT *
FROM players;
-- expect-error-mentions: Player
SELECT * FROM Player;
-- expect-error-mentions: nmae
-- expect-error-at: 2:3
SELECT
  nmae
FROM player;
-- expect-error-mentions: nmae
-- expect-error-at: 3:7
SELECT *
FROM player
WHERE nmae = 'ann';
-- expect-error-mentions: lvl
SELECT * FROM player WHERE lvl = 5;
-- expect-error-mentions: q
SELECT q.* FROM player p;
-- expect-error-mentions: nope
SELECT p.nope FROM player p;
-- expect-error-mentions: owner
SELECT * FROM player p JOIN item i ON p.id = i.owner WHERE p.id = 1;
-- expect-error-mentions: item
SELECT * FROM player WHERE item.id = 1;
-- expect-error-mentions: nope
SELECT nope(name) AS n FROM player;
-- expect-error-mentions: lowr
-- expect-error-at: 3:7
SELECT *
FROM player
WHERE lowr(name) = 'ann';

-- Types that do not match.
-- expect-error-mentions: one
-- expect-error-mentions: U64
SELECT * FROM player WHERE id = 'one';
-- expect-error-mentions: String
-- expect-error-mentions: 1
SELECT * FROM player WHERE name = 1;
-- expect-error-mentions: 1.5
-- expect-error-mentions: U32
SELECT * FROM player WHERE level = 1.5;
-- expect-error-mentions: -1
-- expect-error-mentions: U32
SELECT * FROM player WHERE level = -1;
-- expect-error-mentions: 99999999999
-- expect-error-mentions: U32
SELECT * FROM player WHERE level = 99999999999;
-- expect-error-mentions: 1
-- expect-error-mentions: Bool
SELECT * FROM player WHERE active = 1;
-- expect-error-mentions: yes
-- expect-error-mentions: Bool
SELECT * FROM player WHERE active = 'yes';
-- expect-error-mentions: U64
-- expect-error-mentions: Bool
SELECT * FROM player WHERE id = true;
-- expect-error-mentions: String
-- expect-error-mentions: U32
SELECT * FROM player WHERE name = level;
-- expect-error-mentions: U64
-- expect-error-mentions: Bool
SELECT * FROM player WHERE id;
-- expect-error-mentions: String
-- expect-error-mentions: Bool
SELECT * FROM player WHERE name;
-- expect-error-mentions: ann
-- expect-error-mentions: Bool
SELECT * FROM player WHERE 'ann';
-- expect-error-mentions: 1
-- expect-error-mentions: Bool
SELECT * FROM player WHERE 1;
-- expect-error-mentions: String
-- expect-error-mentions: Bool
-- expect-error-at: 4:7
SELECT *
FROM player
WHERE id = 1
  AND name;
-- expect-error-mentions: String
-- expect-error-mentions: U64
SELECT p.* FROM player p JOIN item i ON p.name = i.id;
-- expect-error-mentions: U64
-- expect-error-mentions: Bool
SELECT p.* FROM player p JOIN item i ON p.id;

-- Ambiguity and structure.
-- expect-error-mentions: id
SELECT id FROM player p JOIN item i ON p.id = i.owner_id;
-- expect-error-mentions: p
SELECT * FROM player p JOIN player p ON p.id = p.id;
-- expect-error-mentions: COUNT
SELECT * FROM player WHERE COUNT(*) > 1;
-- expect-error-mentions: COUNT
SELECT name, COUNT(*) AS n FROM player;
-- expect-error-mentions: statements
SELECT * FROM player; SELECT * FROM item;
-- expect-error-mentions: identity
-- expect-error-mentions: U64
SELECT * FROM player WHERE id = :sender;
-- expect-error-mentions: ?
SELECT * FROM player WHERE id = ?;
-- expect-error-mentions: $1
-- expect-error-at: 3:12
SELECT *
FROM player
WHERE id = $1;

-- Statements that are not queries.
-- expect-error-mentions: CREATE
CREATE TABLE t (id INTEGER);
-- expect-error-mentions: DROP
DROP TABLE player;
-- expect-error-mentions: ALTER
ALTER TABLE player ADD COLUMN x INTEGER;
-- expect-error-mentions: TRUNCATE
TRUNCATE player;
-- expect-error-mentions: BEGIN
BEGIN;
