-- Inner joins on an indexed column.
SELECT player.* FROM player JOIN item ON player.id = item.owner_id;
SELECT item.* FROM player JOIN item ON player.id = item.owner_id;
SELECT p.* FROM player p JOIN item i ON p.id = i.owner_id;
SELECT i.* FROM player p JOIN item i ON p.id = i.owner_id;
SELECT i.* FROM player p INNER JOIN item i ON p.id = i.owner_id;
SELECT i.* FROM item i JOIN player p ON p.id = i.owner_id;
SELECT i.* FROM item i JOIN player p ON i.owner_id = p.id;

-- Joins with filters.
SELECT i.* FROM player p JOIN item i ON p.id = i.owner_id WHERE p.level = 5;
SELECT p.* FROM player p JOIN item i ON p.id = i.owner_id WHERE i.kind = 'potion';
SELECT p.* FROM player p JOIN item i ON p.id = i.owner_id WHERE i.kind = 'potion' AND p.active = true;
SELECT i.* FROM player p JOIN item i ON p.id = i.owner_id WHERE p.name = 'ann' OR i.qty > 4;
SELECT i.* FROM player p JOIN item i ON p.id = i.owner_id AND p.level = 5;

-- Projecting columns from both sides.
SELECT p.name, i.kind FROM player p JOIN item i ON p.id = i.owner_id;
SELECT p.name AS owner, i.kind, i.qty FROM player p JOIN item i ON p.id = i.owner_id WHERE i.qty > 1;
SELECT * FROM player p JOIN item i ON p.id = i.owner_id;
SELECT p.*, i.* FROM player p JOIN item i ON p.id = i.owner_id;

-- Joins on columns without an index.
SELECT p.* FROM player p JOIN item i ON p.level = i.qty;
SELECT i.* FROM player p JOIN item i ON p.name = i.kind;

-- Unqualified column names.
SELECT name FROM player p JOIN item i ON p.id = i.owner_id;
SELECT p.* FROM player p JOIN item i ON id = owner_id;

-- Cross joins.
SELECT p.* FROM player p JOIN guild g;
SELECT p.* FROM player p CROSS JOIN guild g;
SELECT p.* FROM player p, guild g;
SELECT p.* FROM player p, guild g WHERE p.id = 1;

-- Self joins.
SELECT a.* FROM player a JOIN player b ON a.id = b.id;
SELECT a.* FROM player a JOIN player b ON a.level = b.level WHERE b.name = 'cy';

-- Three and four tables.
SELECT g.* FROM player p JOIN membership m ON p.id = m.player_id JOIN guild g ON g.id = m.guild_id;
SELECT p.* FROM player p JOIN membership m ON p.id = m.player_id JOIN guild g ON g.id = m.guild_id WHERE g.name = 'red';
SELECT p.name, g.name AS guild FROM player p JOIN membership m ON p.id = m.player_id JOIN guild g ON g.id = m.guild_id;
SELECT i.* FROM item i JOIN player p ON p.id = i.owner_id JOIN membership m ON p.id = m.player_id JOIN guild g ON g.id = m.guild_id WHERE g.name = 'red';

-- Outer joins.
SELECT p.* FROM player p LEFT JOIN item i ON p.id = i.owner_id;
SELECT p.name, i.kind FROM player p LEFT JOIN item i ON p.id = i.owner_id;
SELECT i.* FROM item i LEFT JOIN player p ON p.id = i.owner_id WHERE p.id IS NULL;

-- Other join forms.
SELECT p.* FROM player p JOIN item i ON p.id < i.owner_id;
SELECT p.* FROM player p JOIN item i ON p.id = i.owner_id AND p.level = i.qty;
