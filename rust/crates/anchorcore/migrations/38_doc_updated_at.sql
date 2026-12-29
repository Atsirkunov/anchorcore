-- R51.8: real document modification timestamp for retrieval age decay.
-- Nullable: retrieval falls back to COALESCE(i.doc_updated_at, c.created_at).
ALTER TABLE ingested_items ADD COLUMN doc_updated_at TEXT;
