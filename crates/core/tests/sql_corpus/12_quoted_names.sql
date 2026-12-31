-- Names that are SQL keywords, or keywords to newer versions of our parser, without and with quotes.
-- SQLite takes some of them without quotes.
--
-- The fixture cannot make a column called `from` or `select`, so where one is quoted,
-- the statement gets past the parser and then fails because there is no such column.
--
-- fixture: CREATE TABLE replace(a INTEGER);
-- fixture: INSERT INTO replace VALUES (0);

-- A table.
UPDATE replace SET a = 1;
UPDATE "replace" SET a = 1;

-- A column alias.
SELECT id minus FROM guild;
SELECT id "minus" FROM guild;

-- A table alias.
SELECT * FROM guild sample;
SELECT * FROM guild "sample";

-- A column.
SELECT from, name FROM guild;
SELECT "from", name FROM guild;

-- A column in the column list of an INSERT.
-- oracle: known-bug INSERT checks only the length of the column list, so names are ignored and values are taken in table order
INSERT INTO guild (select, name) VALUES (102, 'green');
-- oracle: known-bug INSERT checks only the length of the column list, so names are ignored and values are taken in table order
INSERT INTO guild ("select", name) VALUES (102, 'green');
