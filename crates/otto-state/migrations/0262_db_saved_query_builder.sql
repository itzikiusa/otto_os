-- The visual builder's canvas of a saved query (visual-builder.md 2.10), as
-- opaque JSON the UI owns. NULL = a text query (and every row written before
-- this). The statement stays the source of truth: the UI ignores a doc whose
-- own sql differs from it. Additive: an older daemon ignores the column.
ALTER TABLE db_saved_queries ADD COLUMN builder_json TEXT;
