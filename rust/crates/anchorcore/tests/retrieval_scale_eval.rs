//! R51.10 — 500× retrieval scale-stress eval harness.
//!
//! Seeds 10k–50k realistic distractor chunks around the golden pairs from
//! `tests/eval_data/eval.json` plus targeted stress distractors and
//! unanswerable queries (`tests/eval_data/scale_queries.json`) to establish
//! baseline metrics before landing `R51.7`–`R51.9`:
//! - Golden pairs: Recall@5, Recall@10, MRR, per-leg Recall@5
//! - Unanswerable queries: `passes_relevance_gate` abstention rate & false-positive rate
//! - Targeted probes:
//!   - R51.7: TOC tag-filter poisoning & high-frequency OR-flooding pressure
//!   - R51.8: Multi-version near-duplicate (`PRD-v1..v5`) top-5 slot waste
//!   - R51.9: `best_item_for_name` >30 matching filenames (`LIMIT 25`) &
//!     deep `path_prefix` post-filter starvation
//! - Latency: median, p95, max query latency (ms)
//!
//! Run:
//!   # Fast non-ignored smoke test (1,000 distractor leaf chunks):
//!   ANCHOR_SECRETS_NO_KEYRING=1 cargo test -p anchorcore --test retrieval_scale_eval -- --nocapture
//!
//!   # 10k-chunk stress benchmark (default 10,000 distractor leaf chunks):
//!   ANCHOR_SECRETS_NO_KEYRING=1 cargo test -p anchorcore --test retrieval_scale_eval -- --ignored --nocapture
//!
//!   # Custom scale (e.g. 50,000 distractor leaf chunks):
//!   ANCHOR_SCALE_CHUNKS=50000 ANCHOR_SECRETS_NO_KEYRING=1 cargo test -p anchorcore --test retrieval_scale_eval -- --ignored --nocapture
//!
//!   # Optional real nomic-embed-text-v1.5 embedder (uses local model if downloaded,
//!   # otherwise logs a warning and falls back to the deterministic hash embedder):
//!   ANCHOR_SCALE_REAL_EMBED=1 ANCHOR_SECRETS_NO_KEYRING=1 cargo test -p anchorcore --test retrieval_scale_eval -- --ignored --nocapture

use anchorcore::{db, embed_local, embedder, model_store, retrieval};
use rusqlite::{params, Connection, TransactionBehavior};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

const EVAL_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/eval_data");
const HASH_DIM: usize = 256;
const SMOKE_CHUNKS: usize = 1_000;
const DEFAULT_STRESS_CHUNKS: usize = 10_000;

const STOPWORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "of", "in", "on", "at", "to", "for", "with",
    "about", "is", "are", "was", "were", "be", "been", "being", "am", "do", "does", "did",
    "have", "has", "had", "will", "would", "can", "could", "should", "shall", "may",
    "might", "must", "what", "which", "who", "whom", "whose", "when", "where", "why", "how",
    "this", "that", "these", "those", "it", "its", "not", "no", "so", "if", "then", "than",
    "too", "very", "s", "t", "you", "your", "we", "our", "they", "their", "i", "me", "my",
];

// --- Deterministic PRNG + hash embedder ---

struct Rng64(u64);

impl Rng64 {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound.max(1)
    }

    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.usize(slice.len())]
    }
}

fn fnv1a64(s: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in s.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn hash_embed(text: &str) -> Vec<f32> {
    let mut vec = vec![0f32; HASH_DIM];
    for token in text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 2 && !STOPWORDS.contains(t))
    {
        let idx = (fnv1a64(token) % HASH_DIM as u64) as usize;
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

// --- Embedder backend (hash by default, optional real nomic-embed-text-v1.5) ---

enum ScaleEmbedder {
    Hash,
    Nomic(embed_local::Engine),
}

impl ScaleEmbedder {
    fn from_env() -> Self {
        if std::env::var("ANCHOR_SCALE_REAL_EMBED").as_deref() != Ok("1") {
            return Self::Hash;
        }
        let Some(dir) = locate_nomic_model_dir() else {
            eprintln!(
                "[scale-eval] ANCHOR_SCALE_REAL_EMBED=1 set, but nomic-embed-text-v1.5 is not ready on disk; falling back to hash-256"
            );
            return Self::Hash;
        };
        match embed_local::Engine::load(&dir) {
            Ok(engine) => {
                eprintln!("[scale-eval] loaded real nomic-embed-text-v1.5 from {}", dir.display());
                Self::Nomic(engine)
            }
            Err(err) => {
                eprintln!(
                    "[scale-eval] failed to load nomic-embed-text-v1.5 ({err}); falling back to hash-256"
                );
                Self::Hash
            }
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Hash => "hash-256",
            Self::Nomic(_) => "nomic-embed-text-v1.5",
        }
    }

    fn embed_docs(&self, texts: &[String]) -> Vec<Vec<f32>> {
        match self {
            Self::Hash => texts.iter().map(|t| hash_embed(t)).collect(),
            Self::Nomic(engine) => {
                let prefixed: Vec<String> = texts
                    .iter()
                    .map(|t| embedder::prefix_document_text(t, "nomic-embed-text-v1.5"))
                    .collect();
                engine.embed(&prefixed).expect("nomic doc embed")
            }
        }
    }

    fn embed_query(&self, query: &str) -> Vec<f32> {
        match self {
            Self::Hash => hash_embed(query),
            Self::Nomic(engine) => {
                let prefixed = vec![embedder::prefix_query_text(query, "nomic-embed-text-v1.5")];
                engine.embed(&prefixed).expect("nomic query embed").into_iter().next().unwrap()
            }
        }
    }
}

fn locate_nomic_model_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(dir) = std::env::var("ANCHOR_MODELS_DIR") {
        if !dir.trim().is_empty() {
            candidates.push(model_store::model_dir(&PathBuf::from(dir)));
        }
    }
    if let Ok(data_dir) = std::env::var("ANCHOR_DATA_DIR") {
        if !data_dir.trim().is_empty() {
            candidates.push(model_store::model_dir(&PathBuf::from(data_dir).join("models")));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let home = PathBuf::from(home);
        candidates.push(model_store::model_dir(&home.join(".anchorcore").join("models")));
        candidates.push(model_store::model_dir(
            &home.join("Library/Application Support/AnchorCore/models"),
        ));
    }
    candidates.into_iter().find(|d| model_store::ready(d))
}

// --- Manifests ---

struct GoldenDoc {
    id: String,
    file: String,
    title: String,
    summary: String,
    heading: Option<String>,
    vocab: Vec<(String, String)>,
    caption: Option<String>,
}

struct GoldenPair {
    id: String,
    query: String,
    expected: Vec<String>,
}

struct UnanswerableQuery {
    id: String,
    category: String,
    query: String,
}

struct NearDupProbe {
    id: String,
    query: String,
    cluster_prefix: String,
    companion_file: String,
}

struct FilenameProbe {
    id: String,
    query: String,
    target_file: String,
}

struct PathPrefixProbe {
    id: String,
    query: String,
    path_prefix: String,
    target_file: String,
}

struct ScaleQueries {
    unanswerable: Vec<UnanswerableQuery>,
    near_dup: NearDupProbe,
    filename_limit: FilenameProbe,
    path_prefix: PathPrefixProbe,
}

fn eval_path(rel: &str) -> String {
    format!("{EVAL_DIR}/{rel}")
}

fn req_str(v: &serde_json::Value, key: &str, ctx: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or_else(|| panic!("{ctx}: missing string field '{key}'"))
        .to_string()
}

fn load_golden_manifest() -> (Vec<GoldenDoc>, Vec<GoldenPair>) {
    let raw = std::fs::read_to_string(eval_path("eval.json")).expect("read eval.json");
    let root: serde_json::Value = serde_json::from_str(&raw).expect("parse eval.json");
    let docs = root["docs"]
        .as_array()
        .expect("eval.json docs array")
        .iter()
        .map(|d| {
            let id = req_str(d, "id", "doc");
            let caption = d.get("caption").and_then(|v| v.as_str()).map(|s| s.to_string());
            let vocab = d
                .get("vocab")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .map(|pair| {
                            (
                                pair[0].as_str().expect("vocab term").to_string(),
                                pair[1].as_str().expect("vocab expansion").to_string(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            GoldenDoc {
                id: id.clone(),
                file: req_str(d, "file", &id),
                title: req_str(d, "title", &id),
                summary: if caption.is_some() { String::new() } else { req_str(d, "summary", &id) },
                heading: d.get("heading").and_then(|v| v.as_str()).map(|s| s.to_string()),
                vocab,
                caption,
            }
        })
        .collect();
    let pairs = root["pairs"]
        .as_array()
        .expect("eval.json pairs array")
        .iter()
        .map(|p| {
            let id = req_str(p, "id", "pair");
            let expected = p["expected"]
                .as_array()
                .expect("pair expected")
                .iter()
                .map(|v| v.as_str().expect("expected str").to_string())
                .collect();
            GoldenPair { id: id.clone(), query: req_str(p, "query", &id), expected }
        })
        .collect();
    (docs, pairs)
}

fn load_scale_queries() -> ScaleQueries {
    let raw =
        std::fs::read_to_string(eval_path("scale_queries.json")).expect("read scale_queries.json");
    let root: serde_json::Value = serde_json::from_str(&raw).expect("parse scale_queries.json");
    let unanswerable = root["unanswerable"]
        .as_array()
        .expect("unanswerable array")
        .iter()
        .map(|q| {
            let id = req_str(q, "id", "unanswerable");
            UnanswerableQuery {
                id: id.clone(),
                category: req_str(q, "category", &id),
                query: req_str(q, "query", &id),
            }
        })
        .collect();
    let probes = &root["probes"];
    let nd = &probes["near_duplicate"];
    let fl = &probes["filename_limit"];
    let pp = &probes["path_prefix"];
    ScaleQueries {
        unanswerable,
        near_dup: NearDupProbe {
            id: req_str(nd, "id", "near_duplicate"),
            query: req_str(nd, "query", "near_duplicate"),
            cluster_prefix: req_str(nd, "cluster_prefix", "near_duplicate"),
            companion_file: req_str(nd, "companion_file", "near_duplicate"),
        },
        filename_limit: FilenameProbe {
            id: req_str(fl, "id", "filename_limit"),
            query: req_str(fl, "query", "filename_limit"),
            target_file: req_str(fl, "target_file", "filename_limit"),
        },
        path_prefix: PathPrefixProbe {
            id: req_str(pp, "id", "path_prefix"),
            query: req_str(pp, "query", "path_prefix"),
            path_prefix: req_str(pp, "path_prefix", "path_prefix"),
            target_file: req_str(pp, "target_file", "path_prefix"),
        },
    }
}

// --- Synthetic distractor generation & batched DB seeding ---

struct PendingDoc {
    external_id: String,
    title: String,
    summary: String,
    created_at: String,
    /// `(content, embed_text, tag_names)`
    leaves: Vec<(String, String, Vec<&'static str>)>,
}

const POISON_TAGS: &[&str] = &[
    "deploy", "checkout", "billing", "pagination", "session",
    "proration", "alert", "flags", "glossary", "escrow",
    "dunning", "reversal",
];

const SHARED_DOMAIN_TERMS: &[&str] = &[
    "production", "deploy", "checkout", "billing", "cursor", "pagination",
    "rate", "limits", "alert", "payments", "session", "token",
    "proration", "flag", "flow", "policy", "schedule", "notice",
    "settlement", "ledger", "reconciliation", "variance", "gateway",
    "rollback", "outage", "incident", "runbook", "architecture",
    "router", "upstream", "timeout", "retries", "merchant", "payout",
];

const DEPARTMENTS: &[&str] = &[
    "platform", "payments", "core", "growth", "risk", "finance",
    "ops", "infra", "data", "support", "catalog", "identity",
];

const DOC_TYPES: &[(&str, &str)] = &[
    ("notes", "weekly-sync"),
    ("rfcs", "proposal"),
    ("specs", "design-spec"),
    ("runbooks", "ops-guide"),
    ("reports", "quarterly-review"),
    ("memos", "status-update"),
    ("decisions", "decision-note"),
    ("archive", "retrospective"),
];

const FILLER_SENTENCES: &[&str] = &[
    "The quarterly review tracked throughput, p99 latency, and error budgets across regional clusters.",
    "Owners confirmed that dashboards, runbooks, and escalation rotations were updated before the freeze.",
    "Capacity planning assumes steady traffic growth with headroom reserved for seasonal peak windows.",
    "Backfill jobs run during off-peak hours and emit structured telemetry for audit verification.",
    "Cross-team dependencies are tracked in the release calendar with sign-off required two days prior.",
    "Configuration overrides are validated in CI before rollout to primary customer-facing regions.",
    "Historical snapshots are retained in cold storage according to the corporate retention schedule.",
    "Service owners review latency regressions and alert volume during the Monday operational triage.",
    "Schema changes follow expand-and-contract deployment steps so rolling restarts remain backward compatible.",
    "Support escalations are routed through the regional queue with automated ticket categorization.",
];

fn build_distractor_docs(target_leaf_chunks: usize) -> Vec<PendingDoc> {
    let mut rng = Rng64::new(0x51_10_5CA1E_u64);
    let mut docs = Vec::new();
    let mut leaf_count = 0usize;

    // 1. R51.8 — Multi-version near-duplicate clusters (PRD-v1..v5 + RFC/spec version groups)
    //    Includes the probed Phoenix ledger PRD v1..v5 + a distinct companion SLA doc.
    let phoenix_shared = "Phoenix ledger merchant payout settlement cutoffs run daily at 16:00 UTC for domestic rails and 14:00 UTC for international wires. \
        The phoenix ledger PRD specifies cutoff validation, batch queuing, holiday calendar adjustments, and merchant payout reconciliation hooks. \
        All merchant payout settlement cutoffs require dual approval when aggregate batch volume exceeds regional thresholds.";
    for v in 1..=5 {
        let content = format!(
            "# Phoenix Ledger PRD (v{v})\nRevision {v} — updated 2026-0{v}-15.\n{phoenix_shared}\nMinor formatting adjustment in appendix {v}."
        );
        docs.push(PendingDoc {
            external_id: format!("docs/prd/PRD-phoenix-v{v}.md"),
            title: format!("Phoenix Ledger PRD v{v}"),
            summary: format!(
                "Phoenix ledger PRD v{v}: merchant payout settlement cutoffs and batch queuing rules."
            ),
            created_at: format!("2026-0{v}-15 10:00:00"),
            leaves: vec![(content.clone(), content, vec![])],
        });
        leaf_count += 1;
    }
    let companion = "Phoenix Ledger SLA Companion: merchant payout settlement cutoffs are backed by a 99.95% on-time disbursement SLA. \
        If a phoenix ledger PRD cutoff is missed due to banking partner maintenance, automated failover routes payouts through the secondary clearing house within 45 minutes.";
    docs.push(PendingDoc {
        external_id: "docs/specs/phoenix-ledger-sla.md".to_string(),
        title: "Phoenix Ledger SLA".to_string(),
        summary: "Companion SLA for phoenix ledger merchant payout settlement cutoffs and failover."
            .to_string(),
        created_at: "2026-06-01 10:00:00".to_string(),
        leaves: vec![(companion.to_string(), companion.to_string(), vec![])],
    });
    leaf_count += 1;

    // Additional multi-version near-duplicate groups around corporate topics
    let dup_families = [
        ("PRD-checkout", "checkout flow roadmap, cart state transitions, and payment confirmation"),
        ("PRD-billing", "billing cycle invoicing, subscription tiers, and dunning escalation"),
        ("RFC-deploy", "production deploy pipeline stages, canary verification, and rollback checklist"),
        ("RFC-pagination", "API cursor pagination conventions, page size caps, and sort stability"),
        ("SPEC-session", "session lifecycle, refresh token expiration, and device revocation"),
        ("SPEC-alerts", "incident alert routing, escalation policy, and sev1 paging thresholds"),
    ];
    for (prefix, topic) in dup_families {
        let shared = format!(
            "Specification covering {topic}. Teams align on service boundaries, telemetry invariants, and rollout gates. \
             This document standardizes naming, error handling, and operational ownership across dependent services."
        );
        for v in 1..=5 {
            let content = format!("# {prefix} v{v}\n{shared}\nChange log entry for draft {v}.");
            docs.push(PendingDoc {
                external_id: format!("docs/versions/{prefix}-v{v}.md"),
                title: format!("{prefix} v{v}"),
                summary: format!("{prefix} v{v}: overview of {topic}."),
                created_at: format!("2026-0{v}-10 09:00:00"),
                leaves: vec![(content.clone(), content, vec![])],
            });
            leaf_count += 1;
        }
    }

    // 2. R51.9a — >35 matching filenames inserted BEFORE the exact target so
    //    `best_item_for_name`'s `ORDER BY id LIMIT 25` truncates the exact target!
    for i in 1..=38 {
        let dept = DEPARTMENTS[i % DEPARTMENTS.len()];
        let ext = format!("services/{dept}/svc-{i:02}/legacy-router-policy.yml.bak");
        let content = format!(
            "# Backup router policy for {dept} service {i:02}\nupstream_timeout_ms: {}\nupstream_pool: {dept}-{i:02}\nhealth_check_interval_ms: {}\n",
            1500 + (i * 50),
            500 + (i * 25)
        );
        docs.push(PendingDoc {
            external_id: ext,
            title: format!("{dept} svc-{i:02} legacy router policy"),
            summary: format!("Legacy backup router policy for {dept} service {i:02}."),
            created_at: "2026-03-01 08:00:00".to_string(),
            leaves: vec![(content.clone(), content, vec![])],
        });
        leaf_count += 1;
    }
    let exact_router = "# Production edge router policy\nupstream_timeout_ms: 4200\nidle_keepalive_s: 60\nretry_budget_pct: 15\n";
    docs.push(PendingDoc {
        external_id: "services/edge/prod/router-policy.yml".to_string(),
        title: "router-policy.yml".to_string(),
        summary: "Edge production router-policy.yml configuring upstream timeout and retry budget."
            .to_string(),
        created_at: "2026-06-10 08:00:00".to_string(),
        leaves: vec![(exact_router.to_string(), exact_router.to_string(), vec![])],
    });
    leaf_count += 1;

    // 3. R51.9b — Deep `path_prefix` target doc buried under hundreds of
    //    reconciliation/settlement distractors outside that subtree.
    let target_reconcile = "Overnight settlement variance in the ledger reconciliation guide: \
        when the morning clearing file diverges from ledger postings by more than $0.05, \
        the reconciliation job opens a suspense entry and notifies Treasury before 09:00 UTC.";
    docs.push(PendingDoc {
        external_id: "org/platform/payments/ledger/settlement/reconciliation-guide.md".to_string(),
        title: "Ledger settlement reconciliation guide".to_string(),
        summary: "How ledger reconciliation handles overnight settlement variance and suspense entries."
            .to_string(),
        created_at: "2026-04-15 12:00:00".to_string(),
        leaves: vec![(target_reconcile.to_string(), target_reconcile.to_string(), vec![])],
    });
    leaf_count += 1;

    // 120 high-overlap reconciliation/settlement distractors in OTHER subtrees
    // (designed to crowd out global top-50 before post-filtering by path_prefix).
    let other_roots = ["archive/finance", "legacy/ops", "reports/treasury", "notes/accounting"];
    for i in 0..120 {
        if leaf_count >= target_leaf_chunks {
            break;
        }
        let root = other_roots[i % other_roots.len()];
        let content = format!(
            "Ledger reconciliation report #{i:03}: overnight settlement variance review for batch {i:03}. \
             Ledger reconciliation checked settlement variance across regional accounts and confirmed variance handling for overnight settlement."
        );
        docs.push(PendingDoc {
            external_id: format!("{root}/reconciliation-batch-{i:03}.md"),
            title: format!("Ledger reconciliation overnight settlement variance #{i:03}"),
            summary: format!(
                "Ledger reconciliation overnight settlement variance summary for batch {i:03}."
            ),
            created_at: "2026-05-20 12:00:00".to_string(),
            leaves: vec![(content.clone(), content, vec![])],
        });
        leaf_count += 1;
    }

    // 4. R51.7 — Tagged distractor docs (poisoning `matching_tag_sections` for
    //    golden query terms) + high-frequency OR-flooding distractors.
    for (ti, &tag) in POISON_TAGS.iter().enumerate() {
        for j in 0..6 {
            if leaf_count >= target_leaf_chunks {
                break;
            }
            let dept = DEPARTMENTS[(ti + j) % DEPARTMENTS.len()];
            let s1 = rng.pick(FILLER_SENTENCES);
            let s2 = rng.pick(FILLER_SENTENCES);
            let content = format!(
                "Quarterly {dept} {tag} digest #{j}: high-level tracking notes mentioning {tag} metrics and backlog triage. {s1} {s2}"
            );
            docs.push(PendingDoc {
                external_id: format!("digest/{dept}/{tag}-digest-{j:02}.md"),
                title: format!("{dept} {tag} digest #{j}"),
                summary: format!("General {dept} digest covering {tag} backlog and quarterly metrics."),
                created_at: "2026-05-01 12:00:00".to_string(),
                leaves: vec![(content.clone(), content, vec![tag])],
            });
            leaf_count += 1;
        }
    }

    // 5. General corporate background corpus to reach `target_leaf_chunks`
    //    (mix of 1–4 leaf chunks per doc, sharing high-frequency domain terms).
    let mut doc_seq = 0usize;
    while leaf_count < target_leaf_chunks {
        doc_seq += 1;
        let dept = *rng.pick(DEPARTMENTS);
        let (dir, kind) = *rng.pick(DOC_TYPES);
        let t1 = *rng.pick(SHARED_DOMAIN_TERMS);
        let t2 = *rng.pick(SHARED_DOMAIN_TERMS);
        let t3 = *rng.pick(SHARED_DOMAIN_TERMS);
        let remaining = target_leaf_chunks - leaf_count;
        let chunks_in_doc = (1 + rng.usize(3)).min(remaining);
        let month = 1 + (doc_seq % 6);
        let day = 1 + (doc_seq % 28);
        let mut leaves = Vec::with_capacity(chunks_in_doc);
        for c in 0..chunks_in_doc {
            let s1 = *rng.pick(FILLER_SENTENCES);
            let s2 = *rng.pick(FILLER_SENTENCES);
            let extra = *rng.pick(SHARED_DOMAIN_TERMS);
            let content = format!(
                "[{dept} {kind} #{doc_seq:05} part {c}] Discussion of {t1}, {t2}, and {t3} with notes on {extra}. \
                 {s1} {s2} Reference id CORP-{doc_seq:05}-{c}."
            );
            leaves.push((content.clone(), content, vec![]));
        }
        docs.push(PendingDoc {
            external_id: format!("{dir}/{dept}/{kind}-{doc_seq:05}.md"),
            title: format!("{dept} {kind} #{doc_seq:05}: {t1} and {t2}"),
            summary: format!("{dept} {kind} covering {t1}, {t2}, and {t3} operational notes."),
            created_at: format!("2026-{month:02}-{day:02} 12:00:00"),
            leaves,
        });
        leaf_count += chunks_in_doc;
    }

    docs
}

struct SeedStats {
    golden_items: usize,
    distractor_items: usize,
    total_leaf_chunks: usize,
    total_summary_chunks: usize,
    seed_ms: u128,
}

fn seed_scale_db(
    golden_docs: &[GoldenDoc],
    distractor_chunks: usize,
    emb: &ScaleEmbedder,
) -> (tempfile::TempDir, Connection, SeedStats) {
    let started = Instant::now();
    let dir = tempfile::tempdir().expect("tempdir");
    let mut conn = db::init_db(&dir.path().join("scale_eval.db")).expect("init_db");

    // Pre-generate distractors and compute embeddings in batches before opening
    // the single SQLite write transaction.
    let distractors = build_distractor_docs(distractor_chunks);

    let mut golden_leaf_inputs = Vec::new();
    let mut golden_summary_inputs = Vec::new();
    let mut golden_contents = Vec::new();
    for doc in golden_docs {
        if let Some(caption) = &doc.caption {
            let path = anchorcore::captions::CAPTION_CRUMB;
            golden_contents.push(caption.clone());
            golden_leaf_inputs.push(format!("{path}\n{caption}"));
            golden_summary_inputs.push(String::new());
        } else {
            let content = std::fs::read_to_string(eval_path(&format!("corpus/{}", doc.file)))
                .unwrap_or_else(|_| panic!("missing corpus file {}", doc.file));
            let leaf_embed = doc
                .heading
                .as_ref()
                .map(|h| format!("{h}\n{content}"))
                .unwrap_or_else(|| content.clone());
            golden_contents.push(content);
            golden_leaf_inputs.push(leaf_embed);
            golden_summary_inputs.push(doc.summary.clone());
        }
    }

    let golden_leaf_vecs = emb.embed_docs(&golden_leaf_inputs);
    let golden_summary_vecs = emb.embed_docs(&golden_summary_inputs);

    let mut dist_leaf_texts = Vec::new();
    let mut dist_summary_texts = Vec::with_capacity(distractors.len());
    for d in &distractors {
        dist_summary_texts.push(d.summary.clone());
        for (_, embed_text, _) in &d.leaves {
            dist_leaf_texts.push(embed_text.clone());
        }
    }
    let dist_leaf_vecs = emb.embed_docs(&dist_leaf_texts);
    let dist_summary_vecs = emb.embed_docs(&dist_summary_texts);

    let mut total_leaf_chunks = 0usize;
    let mut total_summary_chunks = 0usize;

    {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .expect("begin immediate");

        tx.execute(
            "INSERT INTO sources (name, connector, config, label, enabled, last_sync_cursor, error_count, created_at) \
             VALUES ('scale-eval', 'folder', '{}', 'internal', 1, '', 0, datetime('now'))",
            [],
        )
        .expect("insert source");
        let source_id = tx.last_insert_rowid();

        // Pre-seed poison tags so chunk_tags inserts can resolve tag_id in memory.
        let mut tag_ids: HashMap<&'static str, i64> = HashMap::new();
        {
            let mut tag_stmt = tx
                .prepare("INSERT INTO tags (name, description, count, created_at) VALUES (?1, '', 1, datetime('now'))")
                .expect("prep tag");
            for &tag in POISON_TAGS {
                tag_stmt.execute(params![tag]).expect("insert tag");
                tag_ids.insert(tag, tx.last_insert_rowid());
            }
        }

        let mut ins_item = tx
            .prepare(
                "INSERT INTO ingested_items (source_id, external_id, title, text, content_hash, author, doc_type, stale, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, '', ?6, 0, ?7)",
            )
            .expect("prep item");
        let mut ins_sec = tx
            .prepare(
                "INSERT INTO sections (item_id, parent_id, level, title, path, chunk_range, summary, summary_hash, created_at) \
                 VALUES (?1, NULL, 0, ?2, ?2, '', ?3, '', ?4)",
            )
            .expect("prep section");
        let mut ins_chunk = tx
            .prepare(
                "INSERT INTO chunks (item_id, entity_id, source_ref, content, embedding, kind, section_id, level, path, created_at) \
                 VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8)",
            )
            .expect("prep chunk");
        let mut ins_vocab = tx
            .prepare(
                "INSERT INTO vocabulary (term, expansion, item_id, source_id, origin, status) \
                 VALUES (?1, ?2, ?3, ?4, 'glossary', 'active')",
            )
            .expect("prep vocab");
        let mut ins_chunk_tag = tx
            .prepare("INSERT OR IGNORE INTO chunk_tags (chunk_id, tag_id) VALUES (?1, ?2)")
            .expect("prep chunk_tag");

        // Insert golden docs first
        for (idx, doc) in golden_docs.iter().enumerate() {
            let content = &golden_contents[idx];
            let hash = format!("golden-{:016x}", fnv1a64(content));
            if doc.caption.is_some() {
                ins_item
                    .execute(params![
                        source_id,
                        doc.file,
                        doc.title,
                        "",
                        hash,
                        "image",
                        "2026-06-01 12:00:00"
                    ])
                    .expect("insert golden image");
                let item_id = tx.last_insert_rowid();
                let packed = embedder::pack_single(&golden_leaf_vecs[idx]);
                ins_chunk
                    .execute(params![
                        item_id,
                        doc.file,
                        content,
                        packed,
                        "caption",
                        Option::<i64>::None,
                        anchorcore::captions::CAPTION_CRUMB,
                        "2026-06-01 12:00:00"
                    ])
                    .expect("insert golden caption");
                total_leaf_chunks += 1;
                continue;
            }

            ins_item
                .execute(params![
                    source_id,
                    doc.file,
                    doc.title,
                    content,
                    hash,
                    "doc",
                    "2026-06-01 12:00:00"
                ])
                .expect("insert golden item");
            let item_id = tx.last_insert_rowid();
            for (term, expansion) in &doc.vocab {
                ins_vocab
                    .execute(params![term, expansion, item_id, source_id])
                    .expect("insert vocab");
            }
            ins_sec
                .execute(params![item_id, doc.title, doc.summary, "2026-06-01 12:00:00"])
                .expect("insert golden section");
            let section_id = tx.last_insert_rowid();

            let leaf_packed = embedder::pack_single(&golden_leaf_vecs[idx]);
            ins_chunk
                .execute(params![
                    item_id,
                    doc.title,
                    content,
                    leaf_packed,
                    "document",
                    Some(section_id),
                    "",
                    "2026-06-01 12:00:00"
                ])
                .expect("insert golden leaf");
            total_leaf_chunks += 1;

            let sum_packed = embedder::pack_single(&golden_summary_vecs[idx]);
            ins_chunk
                .execute(params![
                    item_id,
                    doc.title,
                    doc.summary,
                    sum_packed,
                    "section_summary",
                    Some(section_id),
                    "",
                    "2026-06-01 12:00:00"
                ])
                .expect("insert golden summary");
            total_summary_chunks += 1;
        }

        // Insert distractors
        let mut leaf_vec_idx = 0usize;
        for (d_idx, doc) in distractors.iter().enumerate() {
            let full_text = doc.leaves.first().map(|l| l.0.as_str()).unwrap_or("");
            let hash = format!("dist-{d_idx:06}-{:016x}", fnv1a64(full_text));
            ins_item
                .execute(params![
                    source_id,
                    doc.external_id,
                    doc.title,
                    full_text,
                    hash,
                    "doc",
                    doc.created_at
                ])
                .expect("insert distractor item");
            let item_id = tx.last_insert_rowid();

            ins_sec
                .execute(params![item_id, doc.title, doc.summary, doc.created_at])
                .expect("insert distractor section");
            let section_id = tx.last_insert_rowid();

            for (content, _, tags) in &doc.leaves {
                let packed = embedder::pack_single(&dist_leaf_vecs[leaf_vec_idx]);
                leaf_vec_idx += 1;
                ins_chunk
                    .execute(params![
                        item_id,
                        doc.title,
                        content,
                        packed,
                        "document",
                        Some(section_id),
                        "",
                        doc.created_at
                    ])
                    .expect("insert distractor leaf");
                let chunk_id = tx.last_insert_rowid();
                total_leaf_chunks += 1;
                for &tag in tags {
                    if let Some(&tag_id) = tag_ids.get(tag) {
                        ins_chunk_tag.execute(params![chunk_id, tag_id]).expect("insert chunk_tag");
                    }
                }
            }

            let sum_packed = embedder::pack_single(&dist_summary_vecs[d_idx]);
            ins_chunk
                .execute(params![
                    item_id,
                    doc.title,
                    doc.summary,
                    sum_packed,
                    "section_summary",
                    Some(section_id),
                    "",
                    doc.created_at
                ])
                .expect("insert distractor summary");
            total_summary_chunks += 1;
        }

        drop(ins_item);
        drop(ins_sec);
        drop(ins_chunk);
        drop(ins_vocab);
        drop(ins_chunk_tag);
        tx.commit().expect("commit scale db");
    }

    let stats = SeedStats {
        golden_items: golden_docs.len(),
        distractor_items: distractors.len(),
        total_leaf_chunks,
        total_summary_chunks,
        seed_ms: started.elapsed().as_millis(),
    };
    (dir, conn, stats)
}

// --- Scoring & metrics ---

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

fn best_ranks(hits: &[retrieval::Hit], item_ext: &HashMap<i64, String>) -> HashMap<String, usize> {
    let mut ranks = HashMap::new();
    for (idx, hit) in hits.iter().enumerate() {
        if let Some(item_id) = hit.item_id {
            if let Some(ext) = item_ext.get(&item_id) {
                ranks.entry(ext.clone()).or_insert(idx + 1);
            }
        }
    }
    ranks
}

fn recall_at(ranked: &HashMap<String, usize>, expected: &[String], k: usize) -> f64 {
    let hits = expected.iter().filter(|f| ranked.get(*f).is_some_and(|&r| r <= k)).count();
    hits as f64 / expected.len() as f64
}

fn reciprocal_rank(ranked: &HashMap<String, usize>, expected: &[String]) -> f64 {
    expected
        .iter()
        .filter_map(|f| ranked.get(f).copied())
        .min()
        .map(|best| 1.0 / best as f64)
        .unwrap_or(0.0)
}

fn percentile_ms(sorted_ms: &[f64], p: f64) -> f64 {
    if sorted_ms.is_empty() {
        return 0.0;
    }
    let idx = (((sorted_ms.len() - 1) as f64) * p).round() as usize;
    sorted_ms[idx.min(sorted_ms.len() - 1)]
}

struct ScaleReport {
    recall_at_5: f64,
    recall_at_10: f64,
    mrr_at_10: f64,
    vec_recall_5: f64,
    kw_recall_5: f64,
    toc_recall_5: f64,
    toc_zero_pairs: usize,
    abstention_rate: f64,
    false_positive_rate: f64,
    zero_overlap_abstention: f64,
    partial_overlap_abstention: f64,
    near_dup_slots_in_top5: usize,
    near_dup_companion_in_top5: bool,
    filename_limit_hit_rank1: bool,
    path_prefix_target_survived: bool,
    latency_median_ms: f64,
    latency_p95_ms: f64,
    latency_max_ms: f64,
}

fn run_scale_eval(distractor_chunks: usize) -> ScaleReport {
    let (golden_docs, golden_pairs) = load_golden_manifest();
    let scale_queries = load_scale_queries();
    let emb = ScaleEmbedder::from_env();
    let (_dir, conn, stats) = seed_scale_db(&golden_docs, distractor_chunks, &emb);
    let item_ext = item_externals(&conn);
    let id_to_file: HashMap<&str, &str> =
        golden_docs.iter().map(|d| (d.id.as_str(), d.file.as_str())).collect();

    // 1. Golden pairs at k=5 and k=10
    let mut r5_sum = 0.0;
    let mut r10_sum = 0.0;
    let mut mrr_sum = 0.0;
    let mut vec_r5_sum = 0.0;
    let mut kw_r5_sum = 0.0;
    let mut toc_r5_sum = 0.0;
    let mut toc_zero_pairs = 0usize;
    let mut latencies_ms = Vec::new();
    let mut missed_at_5 = Vec::new();

    for pair in &golden_pairs {
        let expected_files: Vec<String> =
            pair.expected.iter().map(|id| id_to_file[id.as_str()].to_string()).collect();
        let q_emb = emb.embed_query(&pair.query);

        let vec_hits = retrieval::vector_search(&conn, &q_emb, None, 5, true);
        let kw_hits = retrieval::keyword_search(&conn, &pair.query, None, 5, true);
        let toc_hits = retrieval::toc_search(&conn, &pair.query, Some(&q_emb), None, 5, true);

        let t0 = Instant::now();
        let fused_5 =
            retrieval::orchestrate_fusion(&conn, &pair.query, Some(&q_emb), None, 5, 1.0, 365.0, 3, true);
        latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

        let fused_10 = retrieval::orchestrate_fusion(
            &conn,
            &pair.query,
            Some(&q_emb),
            None,
            10,
            1.0,
            365.0,
            3,
            true,
        );

        let vr5 = recall_at(&best_ranks(&vec_hits, &item_ext), &expected_files, 5);
        let kr5 = recall_at(&best_ranks(&kw_hits, &item_ext), &expected_files, 5);
        let tr5 = recall_at(&best_ranks(&toc_hits, &item_ext), &expected_files, 5);
        let fr5 = recall_at(&best_ranks(&fused_5, &item_ext), &expected_files, 5);
        let ranks_10 = best_ranks(&fused_10, &item_ext);
        let fr10 = recall_at(&ranks_10, &expected_files, 10);
        let rr = reciprocal_rank(&ranks_10, &expected_files);

        vec_r5_sum += vr5;
        kw_r5_sum += kr5;
        toc_r5_sum += tr5;
        if tr5 == 0.0 {
            toc_zero_pairs += 1;
        }
        r5_sum += fr5;
        r10_sum += fr10;
        mrr_sum += rr;
        if fr5 < 1.0 {
            missed_at_5.push(format!("{}(r@5={:.2},r@10={:.2})", pair.id, fr5, fr10));
        }
    }

    let n_pairs = golden_pairs.len() as f64;
    let recall_at_5 = r5_sum / n_pairs;
    let recall_at_10 = r10_sum / n_pairs;
    let mrr_at_10 = mrr_sum / n_pairs;
    let vec_recall_5 = vec_r5_sum / n_pairs;
    let kw_recall_5 = kw_r5_sum / n_pairs;
    let toc_recall_5 = toc_r5_sum / n_pairs;

    // 2. Unanswerable queries (abstention rate via orchestrate_fusion / passes_relevance_gate)
    let mut abstained_total = 0usize;
    let mut zero_total = 0usize;
    let mut zero_abstained = 0usize;
    let mut partial_total = 0usize;
    let mut partial_abstained = 0usize;
    let mut false_positives = Vec::new();

    for uq in &scale_queries.unanswerable {
        let q_emb = emb.embed_query(&uq.query);
        let t0 = Instant::now();
        let hits =
            retrieval::orchestrate_fusion(&conn, &uq.query, Some(&q_emb), None, 5, 1.0, 365.0, 3, true);
        latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

        let abstained = hits.is_empty() || !retrieval::passes_relevance_gate(&hits);
        if abstained {
            abstained_total += 1;
        } else {
            let top = hits[0]
                .item_id
                .and_then(|id| item_ext.get(&id).cloned())
                .unwrap_or_else(|| "?".to_string());
            false_positives.push(format!("{}(top={},kw={},cos={:?})", uq.id, top, hits[0].keyword_matched, hits[0].cosine));
        }
        if uq.category == "zero_overlap" {
            zero_total += 1;
            if abstained {
                zero_abstained += 1;
            }
        } else {
            partial_total += 1;
            if abstained {
                partial_abstained += 1;
            }
        }
    }

    let n_unans = scale_queries.unanswerable.len() as f64;
    let abstention_rate = abstained_total as f64 / n_unans;
    let false_positive_rate = 1.0 - abstention_rate;
    let zero_overlap_abstention =
        if zero_total > 0 { zero_abstained as f64 / zero_total as f64 } else { 1.0 };
    let partial_overlap_abstention =
        if partial_total > 0 { partial_abstained as f64 / partial_total as f64 } else { 1.0 };

    // 3. R51.8 probe: near-duplicate cluster slot waste
    let nd_emb = emb.embed_query(&scale_queries.near_dup.query);
    let nd_hits = retrieval::orchestrate_fusion(
        &conn,
        &scale_queries.near_dup.query,
        Some(&nd_emb),
        None,
        5,
        1.0,
        365.0,
        3,
        true,
    );
    let nd_files: Vec<String> = nd_hits
        .iter()
        .filter_map(|h| h.item_id.and_then(|id| item_ext.get(&id).cloned()))
        .collect();
    let near_dup_slots_in_top5 = nd_files
        .iter()
        .filter(|f| f.starts_with(&scale_queries.near_dup.cluster_prefix))
        .count();
    let near_dup_companion_in_top5 =
        nd_files.iter().any(|f| f == &scale_queries.near_dup.companion_file);

    // 4. R51.9a probe: filename_boost `LIMIT 25` truncation
    let fl_emb = emb.embed_query(&scale_queries.filename_limit.query);
    let fl_hits = retrieval::orchestrate_fusion(
        &conn,
        &scale_queries.filename_limit.query,
        Some(&fl_emb),
        None,
        5,
        1.0,
        365.0,
        3,
        true,
    );
    let filename_limit_hit_rank1 = fl_hits
        .first()
        .and_then(|h| h.item_id)
        .and_then(|id| item_ext.get(&id))
        .is_some_and(|f| f == &scale_queries.filename_limit.target_file);

    // 5. R51.9b probe: deep `path_prefix` SQL-pushed filter (mirrors answer.rs)
    let pp_emb = emb.embed_query(&scale_queries.path_prefix.query);
    let pp_filter = retrieval::SqlSearchFilter {
        path_prefix: Some(scale_queries.path_prefix.path_prefix.clone()),
        ..Default::default()
    };
    let pp_pool = retrieval::orchestrate_fusion_filtered(
        &conn,
        &scale_queries.path_prefix.query,
        Some(&pp_emb),
        None,
        5,
        1.0,
        365.0,
        3,
        true,
        &pp_filter,
    );
    let pp_filtered: Vec<String> = pp_pool
        .iter()
        .filter_map(|h| h.item_id.and_then(|id| item_ext.get(&id).cloned()))
        .filter(|ext| ext.starts_with(&scale_queries.path_prefix.path_prefix))
        .take(5)
        .collect();
    let path_prefix_target_survived =
        pp_filtered.iter().any(|f| f == &scale_queries.path_prefix.target_file);

    // Latency stats
    latencies_ms.sort_by(|a, b| a.total_cmp(b));
    let latency_median_ms = percentile_ms(&latencies_ms, 0.50);
    let latency_p95_ms = percentile_ms(&latencies_ms, 0.95);
    let latency_max_ms = latencies_ms.last().copied().unwrap_or(0.0);

    // Print structured baseline report
    println!("=== R51.10 Retrieval Scale-Stress Eval ===");
    println!(
        "corpus: embedder={} golden_items={} distractor_items={} leaf_chunks={} summary_chunks={} total_chunks={} seed_ms={}",
        emb.label(),
        stats.golden_items,
        stats.distractor_items,
        stats.total_leaf_chunks,
        stats.total_summary_chunks,
        stats.total_leaf_chunks + stats.total_summary_chunks,
        stats.seed_ms,
    );
    println!(
        "golden (n={}): recall@5={:.3} recall@10={:.3} mrr@10={:.3} | legs@5: vec={:.3} kw={:.3} toc={:.3} (toc_zero_pairs={}/{})",
        golden_pairs.len(),
        recall_at_5,
        recall_at_10,
        mrr_at_10,
        vec_recall_5,
        kw_recall_5,
        toc_recall_5,
        toc_zero_pairs,
        golden_pairs.len(),
    );
    if !missed_at_5.is_empty() {
        println!("golden missed@5: {}", missed_at_5.join(", "));
    }
    println!(
        "unanswerable (n={}): abstention={:.3} ({}/{}) fp_rate={:.3} | zero_overlap_abst={:.3} partial_overlap_abst={:.3}",
        scale_queries.unanswerable.len(),
        abstention_rate,
        abstained_total,
        scale_queries.unanswerable.len(),
        false_positive_rate,
        zero_overlap_abstention,
        partial_overlap_abstention,
    );
    if !false_positives.is_empty() && std::env::var("EVAL_VERBOSE").as_deref() == Ok("1") {
        println!("unanswerable false positives: {}", false_positives.join(", "));
    }
    println!(
        "probes: [{}] dup_slots_in_top5={}/5 companion_in_top5={} | [{}] exact_rank1={} | [{}] prefix_survived={}",
        scale_queries.near_dup.id,
        near_dup_slots_in_top5,
        near_dup_companion_in_top5,
        scale_queries.filename_limit.id,
        filename_limit_hit_rank1,
        scale_queries.path_prefix.id,
        path_prefix_target_survived,
    );
    println!(
        "latency (n={} queries, k=5): median={:.1}ms p95={:.1}ms max={:.1}ms",
        latencies_ms.len(),
        latency_median_ms,
        latency_p95_ms,
        latency_max_ms,
    );

    ScaleReport {
        recall_at_5,
        recall_at_10,
        mrr_at_10,
        vec_recall_5,
        kw_recall_5,
        toc_recall_5,
        toc_zero_pairs,
        abstention_rate,
        false_positive_rate,
        zero_overlap_abstention,
        partial_overlap_abstention,
        near_dup_slots_in_top5,
        near_dup_companion_in_top5,
        filename_limit_hit_rank1,
        path_prefix_target_survived,
        latency_median_ms,
        latency_p95_ms,
        latency_max_ms,
    }
}

fn configured_stress_chunks() -> usize {
    std::env::var("ANCHOR_SCALE_CHUNKS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_STRESS_CHUNKS)
}

// --- Tests ---

#[test]
fn scale_queries_manifest_is_valid() {
    let q = load_scale_queries();
    assert!(q.unanswerable.len() >= 10, "need at least 10 unanswerable queries");
    let ids: HashSet<&str> = q.unanswerable.iter().map(|u| u.id.as_str()).collect();
    assert_eq!(ids.len(), q.unanswerable.len(), "duplicate unanswerable query ids");
    for u in &q.unanswerable {
        assert!(!u.query.trim().is_empty(), "empty unanswerable query {}", u.id);
        assert!(
            u.category == "zero_overlap" || u.category == "partial_overlap",
            "unexpected category '{}' on {}",
            u.category,
            u.id
        );
    }
    assert!(!q.near_dup.query.trim().is_empty());
    assert!(!q.filename_limit.query.trim().is_empty());
    assert!(!q.path_prefix.query.trim().is_empty());
}

/// Non-ignored fast smoke test (1,000 distractor leaf chunks) so normal
/// `cargo test` always compiles and exercises the scale-stress harness.
#[test]
fn scale_eval_smoke() {
    let report = run_scale_eval(SMOKE_CHUNKS);
    assert!(report.recall_at_5 >= 0.0 && report.recall_at_5 <= 1.0);
    assert!(report.recall_at_10 >= report.recall_at_5);
    assert!(report.mrr_at_10 > 0.0, "golden MRR should be non-zero at 1k distractors");
    assert!(report.vec_recall_5 >= 0.0 && report.kw_recall_5 >= 0.0 && report.toc_recall_5 >= 0.0);
    assert!(report.abstention_rate >= 0.0 && report.abstention_rate <= 1.0);
    assert!((report.abstention_rate + report.false_positive_rate - 1.0).abs() < 1e-9);
    assert!(report.zero_overlap_abstention >= 0.0 && report.partial_overlap_abstention >= 0.0);
    assert!(report.latency_p95_ms >= report.latency_median_ms);
    assert!(report.latency_max_ms >= report.latency_p95_ms);
    // Keep diagnostic fields read so `-D warnings` stays clean.
    let _ = (
        report.toc_zero_pairs,
        report.near_dup_slots_in_top5,
        report.near_dup_companion_in_top5,
        report.filename_limit_hit_rank1,
        report.path_prefix_target_survived,
    );
}

/// Full scale-stress benchmark (default 10,000 distractor leaf chunks;
/// override with `ANCHOR_SCALE_CHUNKS=50000` and/or `ANCHOR_SCALE_REAL_EMBED=1`).
#[test]
#[ignore]
fn scale_eval_stress() {
    let chunks = configured_stress_chunks();
    let report = run_scale_eval(chunks);
    assert!(report.recall_at_10 >= report.recall_at_5);
    assert!(report.mrr_at_10 > 0.0);
    assert!(report.latency_max_ms >= report.latency_p95_ms);
}
