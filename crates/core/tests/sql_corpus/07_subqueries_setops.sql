-- Subqueries.
SELECT * FROM player WHERE id IN (SELECT owner_id FROM item);
SELECT * FROM player WHERE id NOT IN (SELECT owner_id FROM item);

-- Set operations.
SELECT id FROM player UNION SELECT owner_id FROM item;
SELECT id FROM player UNION ALL SELECT owner_id FROM item;
SELECT * FROM player WHERE level = 5 UNION ALL SELECT * FROM player WHERE level = 1;
VALUES (1, 'a'), (2, 'b');
