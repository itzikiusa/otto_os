-- What ran a history row: 'agent' (an agent's read-only query), 'import',
-- 'export', 'multirun'; NULL = the person in the editor (and every row
-- written before this). Additive: an older daemon ignores the column.
ALTER TABLE db_query_history ADD COLUMN origin TEXT;
