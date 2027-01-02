# Automated Retrieval Quality & Multi-Silo Benchmarking Guide

Manual question-asking in the `Ask` tab mixes LLM prose generation with search quality and stops scaling past ~15 questions. Because AnchorCore separates retrieval (`POST /qa/search`) from answer generation, retrieval quality and agent token savings can be tested deterministically across hundreds of queries and thousands of documents in seconds.

---

## 1. The Four Complementary Test Harnesses

| Harness | Command | What It Tests |
| :--- | :--- | :--- |
| **110-Query Retrieval Quality Suite** ([`scripts/eval_retrieval_quality.py`](../scripts/eval_retrieval_quality.py)) | `python3 scripts/eval_retrieval_quality.py --scale-docs 500` | **End-to-end quality & regression gate:** 110 graded queries across 6 categories (`exact_code_symbol`, `config_rules`, `heading_and_paraphrase`, `multi_silo_breadth`, `real_repo`, `unanswerable`). Scores `MRR@10`, `nDCG@8`, `File@5`, `Section@5`, `Fact-in-Chunk@5` (`must_contain`), `Coverage@8`, `TokenPrecision@8`, and `Abstention%`. Supports both fast offline SQLite (`local-sqlite`) and the real `anchorcore` server (`--backend live-binary`). |
| **5-Tool Agent Token & ROI Benchmark** ([`scripts/bench_multisilo_agent.py`](../scripts/bench_multisilo_agent.py)) | `python3 scripts/bench_multisilo_agent.py --backend live-binary` | **Customer value & context-cost proof:** Measures exact 12-tool `anchorcore mcp` wire JSON (`2,425 tok/turn`) and compares **AnchorCore (`1` `POST /qa/search k=8` call, real `sensitive_override` gate)** vs. **modeled 5-silo eager fan-out** AND **best-case oracle-routed 3-silo deferred-tool-search** baselines across a 301-doc simulated fintech org and AnchorCore's real 195-file repo (`docs/` + `rust/crates/anchorcore/src/`). Also supports fast offline `--backend local-sqlite` (<1s). |
| **Rust 500×–2,500× Scale-Stress Eval** ([`retrieval_scale_eval.rs`](../rust/crates/anchorcore/tests/retrieval_scale_eval.rs)) | `cd rust && ANCHOR_SCALE_CHUNKS=10000 ANCHOR_SCALE_REAL_EMBED=1 ANCHOR_SECRETS_NO_KEYRING=1 cargo test -p anchorcore --test retrieval_scale_eval -- --ignored --nocapture` | **Internal Rust engine scale curve:** Tests `retrieval::orchestrate_fusion` directly at 1k–50k leaf chunks (`1.6k–75k` total chunks), verifying `PRD-v1..v5` shingle dedupe (`R51.8`), >30 duplicate filename ranking & deep `path_prefix` SQL filtering (`R51.9`), unanswerable gate abstention, and p50/p95 scan latency. |
| **Parent-Child Live API Harness** ([`bench_parent_child.py`](../rust/scripts/bench_parent_child.py)) | `python3 rust/scripts/bench_parent_child.py` | **Focused chunking smoke:** 8 repo questions (`sample/` + `sample-ai/`) + 5 owner private-corpus slots (`--include-owner-run`). |

---

## 2. Common Workflows with `eval_retrieval_quality.py`

### A. Fast Pre-Commit Quality & Scale Smoke (< 5 seconds, no server required)
```sh
python3 scripts/eval_retrieval_quality.py --self-check
python3 scripts/eval_retrieval_quality.py --scale-docs 0 --json-out /tmp/rq_base.json
python3 scripts/eval_retrieval_quality.py --scale-docs 500 --compare /tmp/rq_base.json --fail-on-regression
```

### B. Full End-to-End Run Against the Real `anchorcore` Binary + `nomic-embed-text-v1.5`
Boots a clean `anchorcore` server on a free loopback port, automatically reuses `~/.anchorcore/models/nomic-embed-text-v1.5` if downloaded (or pass `--models-dir`), ingests the corpus through `extract.rs` + `chunking.rs`, resolves exact `item_id → path` mappings via `GET /items` (and marks `Sensitive` fixtures via `PATCH /items/:id`), counts indexed leaf chunks directly from `anchorcore.db`, and evaluates `POST /qa/search`:
```sh
cd rust && cargo build --release -p anchorcore && cd ..
python3 scripts/bench_multisilo_agent.py \
  --backend live-binary \
  --binary rust/target/release/anchorcore \
  --json-out /tmp/bench_live.json

python3 scripts/eval_retrieval_quality.py \
  --backend live-binary \
  --binary rust/target/release/anchorcore \
  --scale-docs 500 \
  --json-out /tmp/live_v1_8_1.json
```

When testing a retrieval/chunker change on a branch, compare directly against the saved release baseline:
```sh
python3 scripts/eval_retrieval_quality.py \
  --backend live-binary \
  --binary rust/target/release/anchorcore \
  --scale-docs 500 \
  --compare /tmp/live_v1_8_1.json \
  --fail-on-regression
```

---

## 3. Scaling Your Query Set Without Hand-Writing Questions

### Method 1: "Chunk → Query Inversion" (`--invert-chunks`)
Instead of inventing questions and manually hunting for expected files/sections, sample informative leaf chunks from any real folder or repo—every candidate already has `expected_docs`, `expected_section`, and `line_range` pre-populated:
```sh
python3 scripts/eval_retrieval_quality.py \
  --invert-chunks /path/to/your/private-corpus \
  --sample 100 \
  --out /tmp/inverted_candidates.jsonl
```
Feed `llm_inversion_prompt` once through local Ollama or an OpenAI-compatible script to synthesize **paraphrase**, **exact-symbol**, **shorthand**, and **unanswerable sibling** queries, skim the output (~5s/row to drop weak phrasings), and freeze the JSON into your regression suite.

### Method 2: Mine Real Coding-Agent Struggles from Dogfooding (`--mine-mcp-misses`)
AnchorCore logs local MCP tool calls into `system_events` (`component = 'mcp'`). Extract zero-hit searches and rapid re-query bursts (`>=2` searches in the same minute) from your own machine:
```sh
python3 scripts/eval_retrieval_quality.py --mine-mcp-misses ~/.anchorcore
```
Promote real misses into `eval_retrieval_quality.py` or `tests/eval_data/eval.json` so every real-world miss stays fixed permanently.

---

## 4. Long-Term Anti-Degradation Strategy (Corpus Aging, Scale & Zero-Telemetry Ops)

Over 6–36 months, retrieval systems degrade from **knowledge rot** (stale drafts, closed tickets, and chat noise drowning out live truth) far more often than from vector math. AnchorCore's long-term defense has four layers:

### 4.1 Fight "Knowledge Rot" (Document-Class Decay & Deterministic Staleness)
- **Split decay curves by artifact class (not one flat 365-day half-life):**
  - *Evergreen authority* (`code`, `configs`, `Accepted` ADRs, active `runbooks`/SLAs): minimal or zero time decay unless deleted/superseded.
  - *Ephemeral stream* (sprint notes, PR discussions, closed tickets, Slack threads): steeper decay (60–90d half-life) + automatic rank demotion for terminal non-shipped states (`Cancelled`, `Won't Fix`, `Duplicate`, unmerged closed PRs).
- **Code-cross-checked doc staleness (100% deterministic, preserves model-free ingest `R45.18`):** Flag or slightly demote specs/runbooks referencing file paths, config keys, or symbols that no longer exist in the connected `folder`/`github` code sources.
- **Cold-archive tiering for retired tools:** Let Admins mark an exported legacy wiki/folder `archived` — excluded from default `k=8` top slots when live sources pass the relevance gate, automatically searched as a fallback when live sources miss or `include_archive=true`.

### 4.2 Scale Retrieval in Stages (Only as Chunk Thresholds Are Crossed)
1. **Now (`0 – 50k` chunks):**
   - **Default to `project_id`-scoped `ac_tok_*` tokens** per repo/team so agents search the relevant 10k–15k chunks rather than 80k unrelated org chunks (highest-ROI quality preservation).
   - **Asymmetric Rank-1 specificity relevance gate** in `retrieval.rs` (strict rare-term/coverage check on Rank #1 + relaxed `>=2`-term breadth check on Ranks 2..8) to cut partial-overlap unanswerable false positives from ~50% to ~10%.
2. **Next (`50k – 250k` chunks):**
   - **Matryoshka two-stage scan (`256d` f16/int8 coarse scan → `768d` top-200 rescore)** or linked `sqlite-vec` / HNSW (`R43.10`). `nomic-embed-text v1.5` already proved zero recall loss at 512d in `docs/probes/2026-10-21-embedding-engine.md`.
   - **Optional query-time-only Candle cross-encoder reranker on top-30 (`R51.20`, ~25 MB f16):** Zero ingest cost; restores `MRR@10 > 0.93` at 100k+ chunks for local 3B answer models.
3. **Enterprise (`250k – 1M+` chunks):** Background ANN index + cold-archive source tiering.

### 4.3 Self-Healing Without Cloud Telemetry ("Local Memory Hygiene" Panel)
Because AnchorCore sends zero telemetry home, give users and Team Admins a local health loop in `Settings` / `Library`:
- **Top unanswered / retried MCP queries** (computed locally from `system_events` `component='mcp'`) → prompts Admins to connect a missing repo or add a `/glossary` acronym.
- **Duplicate cluster & `pdf_suspect` alerts** → surfaces `PRD-v1..v4` version collisions (`R51.8`) and garbled PDFs (`R50.18`) for 1-click archiving or re-upload.

### 4.4 CI & Release Ratchet
- Pin `eval_retrieval_quality.py --backend live-binary --scale-docs 500 --compare baseline.json --fail-on-regression` and `ANCHOR_SCALE_REAL_EMBED=1` (`retrieval_scale_eval`) on every release tag (`v*`).
- Every real retrieval miss turns into 1 permanent row in the graded suite before merging the fix, while `chunker_version` (`R36.2`), `extractor_gen` (`R48.18`), and `embed_fp` (`R45.5`) automatically re-chunk/re-extract existing customer databases on upgrade.

