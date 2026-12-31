-- Comparison operators against literals.
SELECT * FROM player WHERE id = 1;
SELECT * FROM player WHERE 1 = id;
SELECT * FROM player WHERE id <> 1;
SELECT * FROM player WHERE id != 1;
SELECT * FROM player WHERE level < 3;
SELECT * FROM player WHERE level <= 3;
SELECT * FROM player WHERE level > 3;
SELECT * FROM player WHERE level >= 3;
SELECT * FROM player WHERE 3 < level;
SELECT * FROM player WHERE score = -40;
SELECT * FROM player WHERE score > -1;
SELECT * FROM player WHERE score = +75;
SELECT * FROM player WHERE name = 'ann';
SELECT * FROM player WHERE name <> 'ann';
SELECT * FROM player WHERE name < 'bob';
SELECT * FROM player WHERE name >= 'cy';
SELECT * FROM item WHERE weight = 0.25;
SELECT * FROM item WHERE weight > 1;
SELECT * FROM item WHERE weight > 1.0;
SELECT * FROM item WHERE weight < 3.5e0;
SELECT * FROM player WHERE active = true;
SELECT * FROM player WHERE active = false;
SELECT * FROM player WHERE active;
SELECT * FROM player WHERE NOT active;
SELECT * FROM player WHERE true;
SELECT * FROM player WHERE false;
SELECT * FROM player WHERE 1 = 1;

-- Comparing two columns.
SELECT * FROM player WHERE id = level;
SELECT * FROM player WHERE level < id;
SELECT * FROM item WHERE id = owner_id;

-- Logic.
SELECT * FROM player WHERE level = 5 AND active = true;
SELECT * FROM player WHERE level = 5 OR level = 1;
SELECT * FROM player WHERE level = 5 AND score > 0 AND active = true;
SELECT * FROM player WHERE level = 1 OR level = 2 OR level = 3;
SELECT * FROM player WHERE level = 5 AND (score > 100 OR active = false);
SELECT * FROM player WHERE (level = 5 AND score > 100) OR name = 'dee';
SELECT * FROM player WHERE level = 5 AND score > 100 OR name = 'dee';
SELECT * FROM player WHERE NOT level = 5;
SELECT * FROM player WHERE NOT (level = 5 OR level = 1);
SELECT * FROM player WHERE ((id = 1));

-- Ranges on an indexed column.
SELECT * FROM player WHERE level > 1 AND level < 5;
SELECT * FROM player WHERE level >= 2 AND level <= 3;
SELECT * FROM player WHERE level > 5 AND level < 1;
SELECT * FROM player WHERE id = 1 AND id = 2;
