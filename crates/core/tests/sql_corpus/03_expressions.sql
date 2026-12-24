-- Arithmetic.
SELECT * FROM player WHERE level + 1 = 6;
SELECT * FROM player WHERE level - 1 = 4;
SELECT * FROM player WHERE level * 2 = 10;
SELECT * FROM player WHERE score / 5 = 15;
SELECT * FROM player WHERE score % 2 = 1;
SELECT * FROM player WHERE level = 2 + 3;
SELECT * FROM player WHERE score = -(40);
SELECT * FROM player WHERE -score = 40;
SELECT id, level + 1 AS next_level FROM player;
SELECT id, score * 2 AS doubled FROM player;
SELECT id, qty * weight AS total FROM item;

-- Membership and ranges.
SELECT * FROM player WHERE level IN (1, 5);
SELECT * FROM player WHERE level NOT IN (1, 5);
SELECT * FROM player WHERE name IN ('ann', 'cy');
SELECT * FROM player WHERE level BETWEEN 2 AND 3;
SELECT * FROM player WHERE level NOT BETWEEN 2 AND 3;

-- Pattern matching.
SELECT * FROM player WHERE name LIKE 'a%';
SELECT * FROM player WHERE name LIKE '%e';
SELECT * FROM player WHERE name LIKE '_y';
SELECT * FROM player WHERE name NOT LIKE 'a%';

-- Nulls.
SELECT * FROM player WHERE name IS NULL;
SELECT * FROM player WHERE name IS NOT NULL;
SELECT * FROM player WHERE name = NULL;

-- Functions.
SELECT * FROM player WHERE lower(name) = 'ann';
SELECT * FROM player WHERE upper(name) = 'ANN';
SELECT * FROM player WHERE length(name) = 2;
SELECT * FROM player WHERE abs(score) = 40;
SELECT id, upper(name) AS shout FROM player;
SELECT id, name || '!' AS excited FROM player;
SELECT id, coalesce(name, 'nobody') AS n FROM player;

-- Conditionals and casts.
SELECT id, CASE WHEN level > 3 THEN 'high' ELSE 'low' END AS tier FROM player;
SELECT * FROM player WHERE CAST(level AS BIGINT) = 5;
SELECT id, CAST(score AS TEXT) AS s FROM player;
