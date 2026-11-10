-- R50.8 (CR-30): one row per (source_id, external_id). Sync looks items up
-- by that pair and `mark_item_processed` updates by it, but nothing enforced
-- it, so a race or an old bug could leave copies that each carried chunks.
--
-- 1. An empty external_id is not an identity (no connector writes one; old
--    fixtures and Python-era rows did): beyond the first per source, each
--    gets a per-row placeholder instead of being merged away.
UPDATE ingested_items
SET external_id = '#legacy-item-' || id
WHERE external_id = ''
  AND id NOT IN (SELECT MIN(id) FROM ingested_items WHERE external_id = '' GROUP BY source_id);

-- 2. Real duplicates: keep the most complete, most recent row: fully
--    processed (processed_hash = content_hash) first, then any completion
--    marker, then the latest update, then the highest id. Deleting the rest
--    cascades through foreign keys (chunks, entities, sections, assets,
--    vocabulary).
DELETE FROM ingested_items WHERE id IN (
    SELECT id FROM (
        SELECT id, ROW_NUMBER() OVER (
            PARTITION BY source_id, external_id
            ORDER BY (processed_hash IS NOT NULL AND processed_hash = content_hash) DESC,
                     (processed_hash IS NOT NULL) DESC,
                     COALESCE(updated_at, created_at) DESC,
                     id DESC
        ) AS rn
        FROM ingested_items
    ) WHERE rn > 1
);

-- 3. The key itself. Leading with source_id, it also serves the
--    `ingested_items.source_id` foreign key (source deletes no longer scan).
CREATE UNIQUE INDEX IF NOT EXISTS ux_ingested_items_source_external ON ingested_items(source_id, external_id);
