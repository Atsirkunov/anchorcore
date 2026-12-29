-- R51.5: fire `chunks_fts_au` only when `content` changes. Previously
-- `AFTER UPDATE ON chunks` fired on every `embedding` and `embed_fp` write,
-- causing redundant FTS5 delete + re-tokenize passes on ingest, re-embed,
-- and backfill.
DROP TRIGGER IF EXISTS chunks_fts_au;
CREATE TRIGGER chunks_fts_au AFTER UPDATE OF content ON chunks BEGIN
  INSERT INTO chunks_fts(chunks_fts, rowid, content) VALUES('delete', old.id, old.content);
  INSERT INTO chunks_fts(rowid, content) VALUES (new.id, new.content);
END;

-- R51.5: missing FK indexes so ON DELETE CASCADE / SET NULL does not scan
-- child tables when parents (sections, items, sources) are deleted.
CREATE INDEX IF NOT EXISTS ix_assets_section_id ON assets(section_id);
CREATE INDEX IF NOT EXISTS ix_vocabulary_item_id ON vocabulary(item_id);
CREATE INDEX IF NOT EXISTS ix_system_events_source_id ON system_events(source_id);
