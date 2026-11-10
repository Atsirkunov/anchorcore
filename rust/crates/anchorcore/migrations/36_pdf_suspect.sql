-- R50.18 (CR-31): stored PDF-suspect verdict per item. Retrieval (the TOC
-- fence skip) and the item flag used to re-run the split-word detector over
-- every in-scope PDF's full text per request; now sync computes it once when
-- it writes the text (`extract::pdf_suspect_verdict`) and readers use this
-- column. Existing rows are scored from their stored text by the
-- migration's hook (`backfill_pdf_suspect`, same transaction), so no row
-- keeps the default without having been scored. 1 = suspect.
ALTER TABLE ingested_items ADD COLUMN pdf_suspect INTEGER NOT NULL DEFAULT 0;

-- The per-query lookup reads only the (few) suspect rows.
CREATE INDEX IF NOT EXISTS ix_ingested_items_pdf_suspect ON ingested_items(source_id) WHERE pdf_suspect = 1;
