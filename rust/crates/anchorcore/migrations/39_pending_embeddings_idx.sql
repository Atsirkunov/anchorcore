-- R51.11: partial index so GET /health's pending_embeddings count is O(pending)
-- instead of scanning every row of chunks.
CREATE INDEX IF NOT EXISTS ix_chunks_embedding_null ON chunks(id) WHERE embedding IS NULL;
