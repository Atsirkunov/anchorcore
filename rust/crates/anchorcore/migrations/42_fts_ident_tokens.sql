-- R52.3 / R36.5: Add derived `ident_tokens` column for code-identifier splitting
-- (`camelCase`, `PascalCase`, `snake_case`, acronyms) so FTS5 keyword search
-- matches both intact identifiers and their split sub-tokens without modifying
-- `chunks.content`. Backfill + 2-column `chunks_fts` recreation run in the
-- migration 42 hook (`db::backfill_ident_tokens`).
DROP TRIGGER IF EXISTS chunks_fts_ai;
DROP TRIGGER IF EXISTS chunks_fts_ad;
DROP TRIGGER IF EXISTS chunks_fts_au;
DROP TABLE IF EXISTS chunks_fts;
