-- Misspelled keywords and broken syntax.
SELEXT * FROM player;
SELECT * FORM player;
SELECT * FROM player WERE id = 1;
SELECT * FROM player WHERE;
SELECT * FROM player WHERE id = ;
SELECT * FROM player WHERE id == 1;
SELECT * FROM player WHERE (id = 1;
SELECT * FROM player WHERE id = 1);
SELECT FROM player;
SELECT * FROM;
SELECT * player;
SELECT id name FROM FROM player;
SELECT * FROM player WHERE name = 'ann;
SELECT * FROM player ORDER id;
SELECT * FROM player GROUP BY level ORDER BY level GROUP BY level;
SELECT COUNT(*) AS n FROM player ORDER BY n GROUP BY level;

-- Names that do not exist.
SELECT * FROM players;
SELECT * FROM Player;
SELECT nmae FROM player;
SELECT * FROM player WHERE nmae = 'ann';
SELECT * FROM player WHERE lvl = 5;
SELECT q.* FROM player p;
SELECT p.nope FROM player p;
SELECT * FROM player p JOIN item i ON p.id = i.owner WHERE p.id = 1;
SELECT * FROM player WHERE item.id = 1;
SELECT nope(name) AS n FROM player;
SELECT * FROM player WHERE lowr(name) = 'ann';

-- Types that do not match.
SELECT * FROM player WHERE id = 'one';
SELECT * FROM player WHERE name = 1;
SELECT * FROM player WHERE level = 1.5;
SELECT * FROM player WHERE level = -1;
SELECT * FROM player WHERE level = 99999999999;
SELECT * FROM player WHERE active = 1;
SELECT * FROM player WHERE active = 'yes';
SELECT * FROM player WHERE id = true;
SELECT * FROM player WHERE name = level;
SELECT * FROM player WHERE id;
SELECT * FROM player WHERE name;
SELECT * FROM player WHERE 'ann';
SELECT * FROM player WHERE 1;
SELECT * FROM player WHERE id = 1 AND name;
SELECT p.* FROM player p JOIN item i ON p.name = i.id;
SELECT p.* FROM player p JOIN item i ON p.id;

-- Ambiguity and structure.
SELECT id FROM player p JOIN item i ON p.id = i.owner_id;
SELECT * FROM player p JOIN player p ON p.id = p.id;
SELECT * FROM player WHERE COUNT(*) > 1;
SELECT name, COUNT(*) AS n FROM player;
SELECT * FROM player; SELECT * FROM item;
SELECT * FROM player WHERE id = :sender;
SELECT * FROM player WHERE id = ?;
SELECT * FROM player WHERE id = $1;

-- Statements that are not queries.
CREATE TABLE t (id INTEGER);
DROP TABLE player;
ALTER TABLE player ADD COLUMN x INTEGER;
TRUNCATE player;
BEGIN;
