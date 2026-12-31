-- Inserts.
INSERT INTO guild (id, name) VALUES (102, 'green');
SELECT * FROM guild;
INSERT INTO guild VALUES (103, 'gold');
INSERT INTO guild (name, id) VALUES ('grey', 104);
SELECT * FROM guild;
INSERT INTO guild (id, name) VALUES (105, 'a'), (106, 'b');
INSERT INTO guild (id) VALUES (107);
INSERT INTO guild (id, name) VALUES (108);
INSERT INTO guild (id, name) VALUES ('x', 'y');
INSERT INTO guild (id, name) VALUES (-1, 'negative');
-- oracle: known-bug INSERT checks only the length of the column list, so names are ignored and values are taken in table order
INSERT INTO guild (id, nope) VALUES (109, 'z');
-- oracle: known-bug INSERT checks only the length of the column list, so a column can be listed twice
INSERT INTO guild (id, id) VALUES (110, 111);
INSERT INTO guild VALUES (112);
INSERT INTO guild VALUES ('x', 'y');
INSERT INTO guild VALUES (113, 'm'), (114, 'n');
INSERT INTO nope (id) VALUES (1);
INSERT INTO membership (player_id, guild_id) VALUES (4, 101);
INSERT INTO item (id, owner_id, kind, qty, weight) VALUES (15, 4, 'bow', 1, 1.5);
INSERT INTO guild (id, name) SELECT id, name FROM player;
SELECT * FROM guild;

-- Updates.
UPDATE player SET level = 6 WHERE id = 1;
SELECT * FROM player WHERE id = 1;
UPDATE player SET level = 4, score = 1 WHERE name = 'bob';
UPDATE player SET active = false WHERE level > 4;
UPDATE player SET name = 'zed' WHERE id = 99;
UPDATE player SET score = 0;
UPDATE player SET level = level + 1 WHERE id = 2;
UPDATE player SET level = 'high' WHERE id = 2;
UPDATE player SET nope = 1 WHERE id = 2;
UPDATE player SET name = 'dan' WHERE id = 4 AND active = true;
SELECT * FROM player;

-- Deletes.
DELETE FROM item WHERE id = 14;
DELETE FROM item WHERE kind = 'potion' AND qty < 5;
DELETE FROM item WHERE id = 999;
SELECT * FROM item;
DELETE FROM membership WHERE guild_id = 100 OR player_id = 3;
SELECT * FROM membership;
DELETE FROM guild WHERE nope = 1;
DELETE FROM guild;
SELECT * FROM guild;
SELECT COUNT(*) AS n FROM guild;
