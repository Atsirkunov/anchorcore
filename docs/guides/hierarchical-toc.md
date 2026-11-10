# Hierarchical TOC & Tag Taxonomy — Guide

> Shipped in 1.0.12. **TL;DR:** documents are section-aware now. Headings
> (`§434`, `4.2.1`, `Article 12`, ALL-CAPS) become a saved sections tree;
> each section gets a summary plus topic tags. Search goes coarse-to-fine —
> tags, then summaries, then passages — to rank the best sections first,
> while a flat recall floor over every passage still runs alongside it.
> The UI shows a `Art 12 › 12.3` breadcrumb plus tag chips on every citation.

## 1. Why

Chunking used to be flat: split text into passages, rank all of them. That
works for hundreds of documents and falls over for thousands — every query
ranked the whole pile. The chunker already knew the document's structure
(it splits at headings); now that structure is saved and searched.

## 2. What gets stored

- **`sections`** — one row per heading: title, level, parent, full path
  (`Art 12 › 12.3`), a short summary, and the summary's embedding.
- **`chunks`** — every passage points at its section (`section_id`, `level`,
  `path`), so siblings and breadcrumbs are one query away.
- **`tags` + `chunk_tags`** — a topic taxonomy built as documents arrive.
  Ingest proposes single words, and a single word is its own tag: it reuses
  only a tag with exactly that name. A multi-word name reuses an existing tag
  when close enough (similarity 0.82, tunable via `tag_reuse_threshold` in
  Settings), otherwise a new tag is created. Tags are lowercase-normalized
  with usage counts.

Migrations: `rust/crates/anchorcore/migrations/11_sections.sql`,
`12_tags.sql`; tag logic in `src/tags.rs`.

## 3. Ingestion

1. **Sections** (`src/chunking.rs`): headings detected (`§` forms, dotted
   numbers, article/annex/section words, ALL-CAPS lines) and nested with a
   stack into parent/child paths; passages pack up to 1600 chars per section.
2. **Summaries**: each section gets an extractive summary (first two
   paragraphs, capped — no model) plus one per document, stored as special chunks — these are what
   the coarse search pass reads.
3. **Tags** (`src/tags.rs`): keyword proposals per section, merged against
   existing tags at the 0.82 threshold (`count++`) or inserted new.
4. Re-syncing a document replaces its sections and chunks in one transaction;
   unchanged sections are hash-skipped.

Sources labeled `sensitive` skip cloud embedding here too — source labels
are the trust boundary for the whole pipeline.

## 4. Retrieval — coarse-to-fine

`toc_search` (in `src/retrieval.rs`, tried before the flat hybrid search):

1. **Tag prune** — sections matching the query's tags (and the active
   project's sources).
2. **Summary search** — vector + keyword search over section/doc summaries
   only (~5k nodes instead of ~150k chunks) → top 5 sections.
3. **Leaf search** — vector + FTS search restricted to those sections,
   RRF-fused. Entity chunks bypass the section filter (they carry no
   section).

The TOC vector steps need the `sqlite-vec` index, which is not linked yet
(R43.10): today they return nothing, so summary and leaf search here run
on keywords, and vectors reach the answer through the flat legs (the
R43.9 slim scan; see `retrieval-tuning.md`).

The TOC pass narrows ranking, not recall: the flat hybrid legs (vector +
keyword over every leaf chunk in scope) always run as a recall floor and are
RRF-fused under the TOC list (TOC at 1.0, floor legs at 0.5 — R39.12,
`toc_fusion_lists` in `retrieval.rs`), with reserved slots for floor keyword
hits the fusion would lock out (R39.2). So a passage outside the top
sections can still be cited. If the TOC pass comes back empty, the flat
legs alone are fused. Context expansion reads same-section siblings instead of ±1
neighbors. What happens after the legs (fusion, slots, gates) is in
[retrieval-tuning.md](./retrieval-tuning.md).

Benchmarks: the only current measurement is the flat vector leg after the
R43.9 slim scan — 88 ms unscoped and 70 ms scoped to one source on a
50k-chunk × 768-d corpus (release build, M-series Mac, best of 3; was 340
and 201 ms). Because the flat floor always runs, that scan bounds search
latency today. The earlier "~7 ms at 30k chunks" figure came from a
Python-era vec0 probe and no longer describes this build; TOC-path timings
and larger libraries are projected, not yet measured (they wait on
sqlite-vec, R43.10).

## 5. API

- `GET /sections?item_id=&source_id=` — the tree for a document or source.
- `GET /sections/:id/chunks` — passages in one section.
- `GET /items/:id/outline` — one item's tree with sizes and line spans;
  `GET /nodes/:id?include=parent,children,siblings,text` — one node, its
  neighbours, and (`text`) its ordered leaf text with a truncation flag;
  `GET /items/:id?lines=a-b` — a line window of the item (R36.15, contract in
  [mcp.md](../mcp.md) §2).
- `GET /tags` — taxonomy ordered by use count.
- `GET /tags/:id/chunks` — passages carrying one tag.
- `GET/PUT /settings` — includes `tag_reuse_threshold` (default 0.82,
  overridable via `ANCHOR_TAG_REUSE_THRESHOLD`).

## 6. UI

- Ask citations render a `path` breadcrumb (`›`-separated) plus tag chips
  (`AskTab.tsx`); Records rows show the record's path.
- Settings has a TOC & Tags section with the reuse-threshold input.

## 7. How to verify

```bash
cargo run -p anchorcore -- --port 8123 --data-dir /tmp/ac-final
# add a folder source containing §434 / 4.2.1 style headings, then sync it
curl "http://127.0.0.1:8123/sections?item_id=1" | jq
curl http://127.0.0.1:8123/tags | jq
curl -X POST http://127.0.0.1:8123/qa/search -H "Content-Type: application/json" -d '{"query":"billing","k":5}' | jq '.hits[] | {path, tags, score}'
```

(CSRF: local `POST`s from curl need the `X-CSRF-Token` header — fetch it from
`GET /csrf` first. `anchorcore mcp` handles this automatically.)

## 8. Caveats

- Entity chunks have a `NULL` section and bypass the section filter; cited
  entities are attributed via their item, not the hit.

## 9. References

- `rust/BACKLOG-archive.md` Phase 14 (`R14.1–R14.6`, shipped in 1.0.12)
- [architecture.md](../architecture.md) — system view
- [retrieval-tuning.md](./retrieval-tuning.md) — fusion, slots, gates
