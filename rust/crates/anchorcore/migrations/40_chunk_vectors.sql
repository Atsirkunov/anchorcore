-- R51.12 / R43.10: Narrow vector-scan table (`chunk_vectors`) storing only
-- leaf chunk vectors (`kind IN ('document','caption')`) so full vector scans
-- read contiguous vector pages instead of walking `chunks.content` overflow
-- pages. Sync triggers and normalized backfill run in the migration 40 hook
-- after ensuring `chunks.kind` exists (fresh DBs add `kind` in `ensure_columns`).
CREATE TABLE IF NOT EXISTS chunk_vectors (
    chunk_id INTEGER PRIMARY KEY REFERENCES chunks(id) ON DELETE CASCADE,
    embed_fp TEXT NOT NULL,
    embedding BLOB NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_chunk_vectors_fp ON chunk_vectors(embed_fp);
