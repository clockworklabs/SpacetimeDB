-- Ordering. Each ORDER BY here is total, so both databases must return the same sequence.
SELECT * FROM player ORDER BY id;
SELECT * FROM player ORDER BY id ASC;
SELECT * FROM player ORDER BY id DESC;
SELECT * FROM player ORDER BY name, id;
SELECT * FROM player ORDER BY level DESC, id ASC;
SELECT * FROM player ORDER BY score, id;
SELECT id, name FROM player ORDER BY id;
SELECT id, name FROM player ORDER BY name DESC, id DESC;
SELECT * FROM player WHERE level > 1 ORDER BY id;
SELECT * FROM item ORDER BY weight, id;
SELECT i.* FROM player p JOIN item i ON p.id = i.owner_id ORDER BY i.id;
SELECT id FROM player ORDER BY 1;
SELECT id, level + 1 AS l FROM player ORDER BY l, id;
SELECT * FROM player ORDER BY level + score, id;
SELECT * FROM player ORDER BY id NULLS FIRST;

-- Limits.
SELECT * FROM player ORDER BY id LIMIT 2;
SELECT * FROM player ORDER BY id DESC LIMIT 1;
SELECT * FROM player ORDER BY id LIMIT 0;
SELECT * FROM player ORDER BY id LIMIT 100;
SELECT * FROM player ORDER BY id LIMIT 2 OFFSET 1;
SELECT * FROM player ORDER BY id OFFSET 3;
SELECT * FROM player WHERE active = true ORDER BY id LIMIT 2;
SELECT id FROM player ORDER BY id LIMIT 3;
SELECT * FROM player ORDER BY id FETCH FIRST 2 ROWS ONLY;
-- oracle: skip LIMIT without ORDER BY returns an arbitrary row
SELECT * FROM player LIMIT 1;
-- oracle: skip LIMIT without ORDER BY returns arbitrary rows
SELECT * FROM player WHERE level = 5 LIMIT 1;
-- oracle: skip LIMIT without ORDER BY returns an arbitrary row
SELECT COUNT(*) AS n FROM player LIMIT 1;
