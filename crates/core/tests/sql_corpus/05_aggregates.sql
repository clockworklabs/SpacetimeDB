-- Counting.
SELECT COUNT(*) AS n FROM player;
SELECT COUNT(*) FROM player;
SELECT count(*) AS n FROM player;
SELECT COUNT(*) AS n FROM player WHERE level = 5;
SELECT COUNT(*) AS n FROM player WHERE level = 99;
SELECT COUNT(*) AS n FROM player p JOIN item i ON p.id = i.owner_id;
SELECT COUNT(id) AS n FROM player;
SELECT COUNT(DISTINCT name) AS n FROM player;
SELECT COUNT(DISTINCT level) AS n FROM player;

-- Other aggregates.
SELECT SUM(score) AS total FROM player;
SELECT SUM(qty) AS total FROM item;
SELECT SUM(qty) AS total FROM item WHERE kind = 'potion';
SELECT MIN(score) AS lowest FROM player;
SELECT MAX(score) AS highest FROM player;
SELECT AVG(level) AS mean FROM player;
SELECT MIN(name) AS first FROM player;
SELECT COUNT(*) AS n, SUM(score) AS total FROM player;
SELECT MIN(score) AS lowest, MAX(score) AS highest FROM player;

-- Grouping.
SELECT level, COUNT(*) AS n FROM player GROUP BY level;
SELECT name, COUNT(*) AS n FROM player GROUP BY name;
SELECT kind, SUM(qty) AS total FROM item GROUP BY kind;
SELECT kind, COUNT(*) AS n, SUM(qty) AS total FROM item GROUP BY kind;
SELECT owner_id, COUNT(*) AS n FROM item GROUP BY owner_id;
SELECT level, active, COUNT(*) AS n FROM player GROUP BY level, active;
SELECT level FROM player GROUP BY level;
SELECT p.name, COUNT(*) AS n FROM player p JOIN item i ON p.id = i.owner_id GROUP BY p.name;
SELECT kind, SUM(qty) AS total FROM item GROUP BY kind HAVING SUM(qty) > 1;
SELECT level, COUNT(*) AS n FROM player GROUP BY level HAVING COUNT(*) > 1;
SELECT level, COUNT(*) AS n FROM player WHERE active = true GROUP BY level;
