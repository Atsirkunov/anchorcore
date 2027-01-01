//! R39.10 — golden retrieval eval set.
//!
//! A dozen-document fixture corpus plus query→expected-doc pairs that pin
//! retrieval behavior while fusion is tuned (Phase 39). The runner reports
//! per-leg recall@k — vector leg, keyword leg, TOC leaf — **and** fused
//! recall, so each leg can be measured independently before tuning fusion.
//!
//! Harness idiom: this mirrors the repo's Rust-only retrieval harness
//! (`retrieval.rs` P0 3.1 `harness_db`: tempdir + real `db::init_db`, seed
//! rows with rusqlite, call the leg functions directly). The legs come from
//! the crate's `lib` target — every leg call below is the production code,
//! not a reimplementation. (The R36.1 `bench_parent_child.py` idiom drives
//! the live `POST /qa/search` API instead; that surface only exposes fused
//! hits, so it cannot measure legs independently.)
//!
//! Run (from `rust/`):
//!   cargo test -p anchorcore --test retrieval_eval -- --nocapture  # prints the table
//!   EVAL_VERBOSE=1 cargo test -p anchorcore --test retrieval_eval -- --nocapture  # + ranked lists
//! Plain `cargo test` also runs the set (assertions gate CI; output captured).
//!
//! Design notes:
//! - Fixture DB: one source, one section per doc, one `document` leaf chunk
//!   + one `section_summary` chunk per doc, all embedded. Scoring is by
//!   owning item (`external_id`), at k=5 (`bench_parent_child.py` TOP_K).
//! - Embeddings are deterministic token-hash vectors (FNV-1a, dim 256, tf,
//!   L2-normalized) computed with the same function for chunks and queries.
//!   They are a *lexical proxy*, not semantics: they understate true vector
//!   recall on paraphrase queries. The eval measures leg plumbing + fusion,
//!   not model quality. The vector leg is the production scan over
//!   `chunks.embedding` (`cosine > 0.2`); the TOC stages are keyword-only,
//!   as in production (no sqlite-vec linked).
//! - Fused recall calls the production fusion path itself
//!   (`retrieval::orchestrate_fusion`, shared with `answer.rs::orchestrate`
//!   since R39.12 — the old `orchestrate_mirror` restatement is deleted, so
//!   the eval can never drift from production): TOC-or-flat legs → RRF fuse
//!   → `fuse_and_rank` → keyword slots → filename boost → `parent_return` →
//!   status re-filter → relevance gate, at production defaults
//!   (keyword_weight=1.0, halflife=365d, max_per_source=3, exclude
//!   disputed). The shared fn re-runs the same leg functions on the same
//!   inputs, so it fuses the same outputs the table reports.
//! - The set asserts the golden bar (fused recall 1.0 on every pair) plus
//!   the R39.2 signature (bare opaque codes are keyword-floor-only); the
//!   per-leg columns are reported, not asserted, so fusion tuning has room.
//! - Corpus + pairs live in `tests/eval_data/` (`eval.json` manifest,
//!   `corpus/` docs). See `tests/eval_data/README.md` for how to add pairs.

// Production legs + packing from the lib target (no `#[path]` second
// compilation — that used to run 100 unit tests twice). R45.5 note: the
// vector legs filter by provenance family; the eval never records a query
// fingerprint, so the filter is a no-op here (hash vectors compare with
// hash vectors).
use anchorcore::{db, embedder, retrieval};

use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};

/// Recall depth: legs and fusion are all called and scored at k=5.
const K: usize = 5;
/// Hash-embedding dim. Must only be self-consistent (chunks + queries).
const DIM: usize = 256;
const EVAL_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/eval_data");

/// Stopwords for the hash tokenizer — mirrors `retrieval.rs::query_terms`
/// (private) so the lexical proxy drops the same glue words FTS drops.
const STOPWORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "of", "in", "on", "at", "to", "for", "with",
    "about", "is", "are", "was", "were", "be", "been", "being", "am", "do", "does", "did",
    "have", "has", "had", "will", "would", "can", "could", "should", "shall", "may",
    "might", "must", "what", "which", "who", "whom", "whose", "when", "where", "why", "how",
    "this", "that", "these", "those", "it", "its", "not", "no", "so", "if", "then", "than",
    "too", "very", "s", "t", "you", "your", "we", "our", "they", "their", "i", "me", "my",
];

fn is_stopword(token: &str) -> bool {
    STOPWORDS.contains(&token)
}

fn fnv1a64(s: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in s.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Lowercased alphanumeric runs, len ≥ 2, stopwords removed — same shape as
/// `query_terms` (which additionally keeps `_§-` inside tokens; the proxy
/// splits on them, which only costs sub-token matches, never adds any).
fn hash_tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 2 && !is_stopword(t))
        .map(|t| t.to_string())
        .collect()
}

/// Deterministic stand-in for model embeddings: hashed token counts,
/// L2-normalized. Same function embeds chunks and queries.
fn hash_embed(text: &str) -> Vec<f32> {
    let mut vec = vec![0f32; DIM];
    for token in hash_tokens(text) {
        let idx = (fnv1a64(&token) % DIM as u64) as usize;
        vec[idx] += 1.0;
    }
    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in &mut vec {
            *x /= norm;
        }
    }
    vec
}

// --- Manifest (`tests/eval_data/eval.json`) ---

struct EvalDoc {
    id: String,
    file: String,
    title: String,
    summary: String,
    /// R40.5: optional section heading. When present, the leaf chunk's
    /// *embedding input* is `heading + "\n" + content` — modeling production
    /// `markdown::embed_input(chunks.path, content)` (R38.2) — while FTS and
    /// snippets still see the raw content. Pairs that put query terms in the
    /// heading but not the body measure the vector-leg gain of the prefix.
    heading: Option<String>,
    /// R40.7/R45.13: optional per-doc vocabulary, seeded as glossary rows for
    /// the doc's item (`[[term, expansion], ...]`). Pairs whose query term
    /// matches a seeded term (but appears in no body) measure the
    /// query-time vocab expansion end to end.
    vocab: Vec<(String, String)>,
    /// R46.12: a person's caption on an unplaced image. The doc is then an
    /// image item with no text, no section and no summary — one
    /// `kind='caption'` chunk (production `captions::materialize` with no
    /// target), so only the flat legs can find it.
    caption: Option<String>,
}

struct EvalPair {
    id: String,
    query: String,
    expected: Vec<String>,
    floor_only_keyword: bool,
}

fn eval_path(rel: &str) -> String {
    format!("{EVAL_DIR}/{rel}")
}

fn str_field(value: &serde_json::Value, field: &str, ctx: &str) -> String {
    value
        .get(field)
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("{ctx}: missing string field '{field}'"))
        .to_string()
}

fn str_list(value: &serde_json::Value, field: &str, ctx: &str) -> Vec<String> {
    value
        .get(field)
        .and_then(|v| v.as_array())
        .unwrap_or_else(|| panic!("{ctx}: missing array field '{field}'"))
        .iter()
        .map(|v| {
            v.as_str()
                .unwrap_or_else(|| panic!("{ctx}: non-string entry in '{field}'"))
                .to_string()
        })
        .collect()
}

fn load_manifest() -> (Vec<EvalDoc>, Vec<EvalPair>) {
    let raw = std::fs::read_to_string(eval_path("eval.json")).expect("eval.json must be readable");
    let root: serde_json::Value = serde_json::from_str(&raw).expect("eval.json must parse");
    let docs = root
        .get("docs")
        .and_then(|v| v.as_array())
        .expect("eval.json must have a docs array")
        .iter()
        .map(|d| {
            let ctx = format!("doc {}", d.get("id").and_then(|v| v.as_str()).unwrap_or("?"));
            let caption = d.get("caption").and_then(|v| v.as_str()).map(|s| s.to_string());
            EvalDoc {
                id: str_field(d, "id", &ctx),
                file: str_field(d, "file", &ctx),
                title: str_field(d, "title", &ctx),
                summary: if caption.is_some() { String::new() } else { str_field(d, "summary", &ctx) },
                caption,
                heading: d.get("heading").and_then(|v| v.as_str()).map(|s| s.to_string()),
                vocab: d
                    .get("vocab")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .map(|e| {
                                let pair = e.as_array().unwrap_or_else(|| {
                                    panic!("{ctx}: vocab entries are [term, expansion] pairs")
                                });
                                assert_eq!(pair.len(), 2, "{ctx}: vocab entries are [term, expansion] pairs");
                                let term = pair[0].as_str().unwrap_or_else(|| panic!("{ctx}: vocab term must be a string")).to_string();
                                let expansion =
                                    pair[1].as_str().unwrap_or_else(|| panic!("{ctx}: vocab expansion must be a string")).to_string();
                                assert!(!term.trim().is_empty() && !expansion.trim().is_empty(), "{ctx}: vocab pair must be non-empty");
                                (term, expansion)
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            }
        })
        .collect();
    let pairs = root
        .get("pairs")
        .and_then(|v| v.as_array())
        .expect("eval.json must have a pairs array")
        .iter()
        .map(|p| {
            let ctx = format!("pair {}", p.get("id").and_then(|v| v.as_str()).unwrap_or("?"));
            EvalPair {
                id: str_field(p, "id", &ctx),
                query: str_field(p, "query", &ctx),
                expected: str_list(p, "expected", &ctx),
                floor_only_keyword: p.get("floor_only_keyword").and_then(|v| v.as_bool()).unwrap_or(false),
            }
        })
        .collect();
    (docs, pairs)
}

// --- Fixture DB (real migrations, hand-inserted corpus) ---

fn corpus_text(doc: &EvalDoc) -> String {
    std::fs::read_to_string(eval_path(&format!("corpus/{}", doc.file)))
        .unwrap_or_else(|_| panic!("doc {}: missing corpus file {}", doc.id, doc.file))
}

fn insert_chunk(
    conn: &Connection,
    item_id: i64,
    section_id: i64,
    kind: &str,
    source_ref: &str,
    content: &str,
    embed_text: &str,
) -> i64 {
    let embedding = embedder::pack_single(&hash_embed(embed_text));
    let ident_tokens = retrieval::ident_tokens_for_content(content);
    conn.execute(
        "INSERT INTO chunks (item_id, entity_id, source_ref, content, ident_tokens, embedding, kind, section_id, level, path, created_at) VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6, ?7, 0, '', datetime('now'))",
        params![item_id, source_ref, content, ident_tokens, embedding, kind, section_id],
    )
    .expect("insert chunk");
    conn.last_insert_rowid()
}

/// R46.12: an image item carrying only a person's caption chunk.
fn insert_captioned_image(conn: &Connection, source_id: i64, doc: &EvalDoc, caption: &str) {
    conn.execute(
        "INSERT INTO ingested_items (source_id, external_id, title, text, content_hash, author, doc_type, stale, created_at) VALUES (?1, ?2, ?3, '', ?4, '', 'image', 0, datetime('now'))",
        params![source_id, doc.file, doc.title, format!("eval-{:016x}", fnv1a64(caption))],
    )
    .expect("insert image item");
    let item_id = conn.last_insert_rowid();
    let path = anchorcore::captions::CAPTION_CRUMB;
    let embedding = embedder::pack_single(&hash_embed(&format!("{path}\n{caption}")));
    let ident_tokens = retrieval::ident_tokens_for_content(caption);
    conn.execute(
        "INSERT INTO chunks (item_id, source_ref, content, ident_tokens, embedding, kind, section_id, level, path, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 'caption', NULL, 0, ?6, datetime('now'))",
        params![item_id, doc.file, caption, ident_tokens, embedding, path],
    )
    .expect("insert caption chunk");
}

fn insert_doc(conn: &Connection, source_id: i64, doc: &EvalDoc) {
    if let Some(caption) = &doc.caption {
        return insert_captioned_image(conn, source_id, doc, caption);
    }
    let content = corpus_text(doc);
    conn.execute(
        "INSERT INTO ingested_items (source_id, external_id, title, text, content_hash, author, stale, created_at) VALUES (?1, ?2, ?3, ?4, ?5, '', 0, datetime('now'))",
        params![source_id, doc.file, doc.title, content, format!("eval-{:016x}", fnv1a64(&content))],
    )
    .expect("insert item");
    let item_id = conn.last_insert_rowid();
    // R40.7/R45.13: per-doc vocabulary, seeded as a fixture glossary (origin
    // 'glossary' — a marked file's rows), so it expands in every llm_mode.
    for (term, expansion) in &doc.vocab {
        conn.execute(
            "INSERT INTO vocabulary (term, expansion, item_id, source_id, origin, status) VALUES (?1,?2,?3,?4,'glossary','active')",
            params![term, expansion, item_id, source_id],
        )
        .expect("insert vocab");
    }
    conn.execute(
        "INSERT INTO sections (item_id, parent_id, level, title, path, chunk_range, summary, summary_hash, created_at) VALUES (?1, NULL, 0, ?2, ?2, '', ?3, '', datetime('now'))",
        params![item_id, doc.title, doc.summary],
    )
    .expect("insert section");
    let section_id = conn.last_insert_rowid();
    // R40.5: a declared heading prefixes the leaf *embedding input only*
    // (production `embed_input` split); FTS/snippet content stays raw.
    let leaf_embed = doc.heading.as_ref().map(|h| format!("{h}\n{content}")).unwrap_or_else(|| content.clone());
    insert_chunk(conn, item_id, section_id, "document", &doc.title, &content, &leaf_embed);
    insert_chunk(conn, item_id, section_id, "section_summary", &doc.title, &doc.summary, &doc.summary);
}

/// Fresh temp DB per test: real `init_db` migration chain (FTS triggers,
/// sections, vec fallback table), one `internal` folder source, the whole
/// manifest corpus inserted as items + sections + leaf/summary chunks.
fn build_eval_db(docs: &[EvalDoc]) -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().expect("tempdir");
    let conn = db::init_db(&dir.path().join("eval.db")).expect("init_db");
    conn.execute(
        "INSERT INTO sources (name, connector, config, label, enabled, last_sync_cursor, error_count, created_at) VALUES ('eval-fixture', 'folder', '{}', 'internal', 1, '', 0, datetime('now'))",
        [],
    )
    .expect("insert source");
    let source_id = conn.last_insert_rowid();
    for doc in docs {
        insert_doc(&conn, source_id, doc);
    }
    (dir, conn)
}

fn item_externals(conn: &Connection) -> HashMap<i64, String> {
    let mut map = HashMap::new();
    let mut stmt = conn.prepare("SELECT id, external_id FROM ingested_items").expect("items query");
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .expect("items rows");
    for row in rows.flatten() {
        map.insert(row.0, row.1);
    }
    map
}

// --- Legs + fusion ---

struct LegResults {
    vector: Vec<retrieval::Hit>,
    keyword: Vec<retrieval::Hit>,
    toc: Vec<retrieval::Hit>,
    fused: Vec<retrieval::Hit>,
}

fn run_query(conn: &Connection, query: &str) -> LegResults {
    let query_emb = hash_embed(query);
    let vector = retrieval::vector_search(conn, &query_emb, None, K, true);
    let keyword = retrieval::keyword_search(conn, query, None, K, true);
    let toc = retrieval::toc_search(conn, query, Some(&query_emb), None, K, true);
    // R39.12: the fused column calls the production fusion path itself
    // (`retrieval::orchestrate_fusion`, shared with `answer.rs::orchestrate`)
    // at production defaults (keyword_weight 1.0, halflife 365d,
    // max_per_source 3, exclude disputed) — the old `orchestrate_mirror`
    // restatement is deleted, so the eval can never drift from production.
    // The shared fn re-runs the same leg functions on the same inputs, so
    // it fuses the same outputs the per-leg columns report.
    let fused = retrieval::orchestrate_fusion(conn, query, Some(&query_emb), None, K, 1.0, 365.0, 3, true);
    LegResults { vector, keyword, toc, fused }
}

// --- Scoring + reporting ---

/// Best (1-based) rank per owning item external_id.
fn best_ranks(hits: &[retrieval::Hit], item_ext: &HashMap<i64, String>) -> HashMap<String, usize> {
    let mut ranks = HashMap::new();
    for (idx, hit) in hits.iter().enumerate() {
        if let Some(item_id) = hit.item_id {
            if let Some(external) = item_ext.get(&item_id) {
                ranks.entry(external.clone()).or_insert(idx + 1);
            }
        }
    }
    ranks
}

/// Fraction of `expected_files` present in the ranked list + their ranks.
/// Multi-doc pairs (ADR-vs-lint-config) get partial credit.
fn pair_recall(ranked: &HashMap<String, usize>, expected_files: &[String]) -> (f64, Vec<usize>) {
    let mut found: Vec<usize> = expected_files.iter().filter_map(|f| ranked.get(f).copied()).collect();
    found.sort_unstable();
    (found.len() as f64 / expected_files.len() as f64, found)
}

fn rank_cell(found: &[usize]) -> String {
    if found.is_empty() {
        return "·".to_string();
    }
    let ranks: Vec<String> = found.iter().map(|r| r.to_string()).collect();
    format!("✓{}", ranks.join(","))
}

struct TableRow {
    pair: String,
    expected: String,
    cells: [String; 4],
}

fn print_table(rows: &[TableRow], means: [f64; 4], doc_count: usize, pair_count: usize) {
    println!(
        "R39.10 golden retrieval eval — recall@{K} per leg ({doc_count} docs, {pair_count} pairs, hash-emb dim {DIM})"
    );
    println!(
        "{:<20} {:<26} {:>8} {:>8} {:>8} {:>8}",
        "pair", "expected", "vector", "keyword", "toc", "fused"
    );
    for row in rows {
        println!(
            "{:<20} {:<26} {:>8} {:>8} {:>8} {:>8}",
            row.pair, row.expected, row.cells[0], row.cells[1], row.cells[2], row.cells[3]
        );
    }
    println!(
        "{:<20} {:<26} {:>8.2} {:>8.2} {:>8.2} {:>8.2}",
        "MEAN (recall)", "", means[0], means[1], means[2], means[3]
    );
}

fn verbose_dump(
    pair_id: &str,
    query: &str,
    legs: &LegResults,
    item_ext: &HashMap<i64, String>,
) {
    println!("--- {pair_id}: {query}");
    let lists = [
        ("vector", &legs.vector),
        ("keyword", &legs.keyword),
        ("toc", &legs.toc),
        ("fused", &legs.fused),
    ];
    for (name, hits) in lists {
        println!("  {name}:");
        if hits.is_empty() {
            println!("    (no hits)");
        }
        for (idx, hit) in hits.iter().enumerate() {
            let external = hit
                .item_id
                .and_then(|id| item_ext.get(&id).cloned())
                .unwrap_or_else(|| "?".to_string());
            println!("    #{} {external} score={:.4}", idx + 1, hit.score);
        }
    }
}

fn verbose_enabled() -> bool {
    std::env::var("EVAL_VERBOSE").as_deref() == Ok("1")
}

struct PairOutcome {
    legs: LegResults,
    recalls: [(f64, Vec<usize>); 4],
}

fn score_pair(
    conn: &Connection,
    item_ext: &HashMap<i64, String>,
    files: &HashMap<&str, &str>,
    pair: &EvalPair,
) -> PairOutcome {
    let legs = run_query(conn, &pair.query);
    let expected_files: Vec<String> =
        pair.expected.iter().map(|id| files[id.as_str()].to_string()).collect();
    let recalls = [
        pair_recall(&best_ranks(&legs.vector, item_ext), &expected_files),
        pair_recall(&best_ranks(&legs.keyword, item_ext), &expected_files),
        pair_recall(&best_ranks(&legs.toc, item_ext), &expected_files),
        pair_recall(&best_ranks(&legs.fused, item_ext), &expected_files),
    ];
    PairOutcome { legs, recalls }
}

// --- Tests ---

/// Manifest self-check (no DB): every expected id resolves, every doc is
/// covered by at least one pair, nothing is empty, corpus files exist.
#[test]
fn eval_manifest_is_consistent() {
    let (docs, pairs) = load_manifest();
    assert!(!docs.is_empty(), "eval.json must list docs");
    assert!(!pairs.is_empty(), "eval.json must list pairs");
    let ids: HashSet<&str> = docs.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids.len(), docs.len(), "duplicate doc ids in eval.json");
    let pair_ids: HashSet<&str> = pairs.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(pair_ids.len(), pairs.len(), "duplicate pair ids in eval.json");
    let mut covered: HashSet<&str> = HashSet::new();
    for pair in &pairs {
        assert!(!pair.query.trim().is_empty(), "pair {} has an empty query", pair.id);
        assert!(!pair.expected.is_empty(), "pair {} has no expected docs", pair.id);
        for expected in &pair.expected {
            assert!(ids.contains(expected.as_str()), "pair {} expects unknown doc '{expected}'", pair.id);
            covered.insert(expected.as_str());
        }
        if pair.floor_only_keyword {
            assert_eq!(
                pair.expected.len(),
                1,
                "pair {}: the floor-only signature is per-doc",
                pair.id
            );
        }
    }
    for doc in &docs {
        let content = match &doc.caption {
            // R46.12: a captioned image has no file text and no summary.
            Some(caption) => caption.clone(),
            None => {
                assert!(!doc.summary.trim().is_empty(), "doc {} has an empty summary", doc.id);
                corpus_text(doc)
            }
        };
        assert!(!content.trim().is_empty(), "doc {} has an empty corpus file", doc.id);
        assert!(covered.contains(doc.id.as_str()), "doc {} is covered by no pair", doc.id);
    }
    assert!(pairs.iter().any(|p| p.floor_only_keyword), "no floor-only R39.2 pair in eval.json");
}

/// The whole fixture must classify as live env: a stray test-env marker in
/// a fixture path or file head would let `prefer_live_envs` reorder hits and
/// make the eval order-dependent. (This also keeps `envs_for_chunks` used in
/// this target so `-D warnings` stays clean.)
#[test]
fn eval_fixture_is_live_env() {
    let (docs, _) = load_manifest();
    let (_dir, conn) = build_eval_db(&docs);
    let chunk_ids: Vec<i64> = {
        let mut stmt = conn.prepare("SELECT id FROM chunks").expect("chunks query");
        stmt.query_map([], |r| r.get::<_, i64>(0))
            .expect("chunks rows")
            .flatten()
            .collect()
    };
    assert!(!chunk_ids.is_empty(), "fixture inserted no chunks");
    let envs = retrieval::envs_for_chunks(&conn, &chunk_ids);
    assert_eq!(envs.len(), chunk_ids.len(), "every chunk must classify");
    for (chunk_id, env) in &envs {
        assert_eq!(
            env, "live",
            "chunk {chunk_id} classified as test env — check eval_data paths/heads for env markers"
        );
    }
}

/// Full run: print the per-leg recall table (visible with `-- --nocapture`)
/// and assert the golden bar — fused recall 1.0 on every pair. Per-leg
/// columns are reported, not asserted: fusion tuning needs room to move
/// them while the fused bar stays green.
#[test]
fn eval_golden_recall() {
    let (docs, pairs) = load_manifest();
    let (_dir, conn) = build_eval_db(&docs);
    let item_ext = item_externals(&conn);
    let files: HashMap<&str, &str> = docs.iter().map(|d| (d.id.as_str(), d.file.as_str())).collect();
    let verbose = verbose_enabled();
    let mut rows = Vec::new();
    let mut means = [0.0; 4];
    let mut fused_recalls = Vec::new();
    for pair in &pairs {
        let outcome = score_pair(&conn, &item_ext, &files, pair);
        if verbose {
            verbose_dump(&pair.id, &pair.query, &outcome.legs, &item_ext);
        }
        let mut cells: [String; 4] = Default::default();
        for (idx, (_, found)) in outcome.recalls.iter().enumerate() {
            cells[idx] = rank_cell(found);
            means[idx] += found.len() as f64 / pair.expected.len() as f64;
        }
        fused_recalls.push(outcome.recalls[3].0);
        rows.push(TableRow { pair: pair.id.clone(), expected: pair.expected.join("+"), cells });
    }
    let pair_count = pairs.len() as f64;
    for mean in &mut means {
        *mean /= pair_count;
    }
    print_table(&rows, means, docs.len(), pairs.len());
    for (pair, fused) in pairs.iter().zip(fused_recalls) {
        assert_eq!(
            fused, 1.0,
            "pair {}: fused recall {fused} — expected {:?} missing from top-{K}",
            pair.id, pair.expected
        );
    }
}

/// R39.2 regression pin: a bare opaque code must be invisible to the vector
/// leg (no lexical signal, cosine under the 0.2 floor — the hash proxy for a
/// real embedder's no-signal direction) and to TOC (summaries carry no code
/// tokens), while the keyword leg fires and the fused result still hits via
/// the keyword floor.
#[test]
fn r39_2_exact_code_is_keyword_floor_only() {
    let (docs, pairs) = load_manifest();
    let flagged: Vec<&EvalPair> = pairs.iter().filter(|p| p.floor_only_keyword).collect();
    assert!(!flagged.is_empty(), "no floor_only_keyword pairs in eval.json");
    let (_dir, conn) = build_eval_db(&docs);
    let item_ext = item_externals(&conn);
    let files: HashMap<&str, &str> = docs.iter().map(|d| (d.id.as_str(), d.file.as_str())).collect();
    for pair in flagged {
        let outcome = score_pair(&conn, &item_ext, &files, pair);
        let [vec_r, kw_r, toc_r, fused_r] = &outcome.recalls;
        assert_eq!(vec_r.0, 0.0, "pair {}: vector leg must MISS the opaque code", pair.id);
        assert_eq!(kw_r.0, 1.0, "pair {}: keyword leg must HIT the opaque code", pair.id);
        assert_eq!(toc_r.0, 0.0, "pair {}: TOC leg must MISS (no code in summaries)", pair.id);
        assert_eq!(fused_r.0, 1.0, "pair {}: fused must HIT via the keyword floor", pair.id);
    }
}

/// R52.3 regression pin: code + docs identifier recall across camelCase,
/// PascalCase, snake_case, kebab-case, dotted paths, and acronyms.
#[test]
fn r52_3_code_identifier_retrieval_eval() {
    let dir = tempfile::tempdir().expect("tempdir");
    let conn = db::init_db(&dir.path().join("ident_eval.db")).expect("init_db");
    conn.execute("INSERT INTO sources (name, connector, label) VALUES ('repo', 'folder', 'internal')", [])
        .expect("source");
    let sid = conn.last_insert_rowid();

    let fixtures = [
        (
            "src/billing/migrate.ts",
            "export async function billingProviderMigration(cfg: BillingConfig) { return runDualWriteSwitch(cfg); }",
        ),
        (
            "src/auth/jwt.rs",
            "pub const AUTH_TOKEN_HOURS: u64 = 168;\npub fn validate_auth_token_hours(exp: i64) -> bool { exp > 0 }",
        ),
        (
            "src/http/client.go",
            "func parseHTTPResponse(resp *http.Response) (*RetryPolicy, error) { return nil, nil }",
        ),
        (
            "docs/adr-auth.md",
            "We rotate signing keys every 90 days; oauth2Token refresh runs through config.auth.tokenHours.",
        ),
    ];
    let mut item_by_file: HashMap<&str, i64> = HashMap::new();
    for (file, body) in &fixtures {
        conn.execute(
            "INSERT INTO ingested_items (source_id, external_id, title, text, content_hash, author, doc_type, stale, created_at) \
             VALUES (?1, ?2, ?2, ?3, ?4, '', 'code', 0, datetime('now'))",
            params![sid, file, body, format!("h-{:016x}", fnv1a64(body))],
        )
        .expect("item");
        let iid = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO sections (item_id, parent_id, level, title, path, chunk_range, summary, summary_hash, created_at) VALUES (?1, NULL, 1, ?2, ?2, '', '', '', datetime('now'))",
            params![iid, file],
        )
        .expect("section");
        let sec = conn.last_insert_rowid();
        insert_chunk(&conn, iid, sec, "document", file, body, body);
        item_by_file.insert(file, iid);
    }

    let queries = [
        ("billing provider", "src/billing/migrate.ts"),
        ("billing_provider_migration", "src/billing/migrate.ts"),
        ("dual write switch", "src/billing/migrate.ts"),
        ("auth token hours", "src/auth/jwt.rs"),
        ("authTokenHours", "src/auth/jwt.rs"),
        ("auth-token-hours", "src/auth/jwt.rs"),
        ("http response retry policy", "src/http/client.go"),
        ("parse_http_response", "src/http/client.go"),
        ("oauth2 token", "docs/adr-auth.md"),
        ("config.auth.tokenHours", "docs/adr-auth.md"),
    ];
    let mut hits_ok = 0usize;
    for (query, expected_file) in &queries {
        let qemb = hash_embed(query);
        let hits = retrieval::orchestrate_fusion(&conn, query, Some(&qemb), None, 3, 1.0, 365.0, 2, true);
        let expected_iid = item_by_file[expected_file];
        assert!(
            hits.iter().any(|h| h.item_id == Some(expected_iid) && h.keyword_matched),
            "query `{query}` missed expected file `{expected_file}` (got {:?})",
            hits.iter().map(|h| (&h.source_ref, h.keyword_matched)).collect::<Vec<_>>()
        );
        hits_ok += 1;
    }
    assert_eq!(hits_ok, queries.len(), "all code-identifier eval queries must pass");
}
