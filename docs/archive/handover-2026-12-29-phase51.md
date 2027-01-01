# Handover — Phase 51 Execution (2026-12-29)

> Fresh-session brief for executing **Phase 51 (`R51.1`–`R51.21`)** without re-exploring the codebase. Full row specs live in [`rust/BACKLOG.md`](../rust/BACKLOG.md); read [`AGENTS.md`](../AGENTS.md) and [`rust/AGENTS.md`](../rust/AGENTS.md) first.

---

## 1. Current State

- **Git baseline:** `main` at `a61d530` (`v1.7.0` + Phase 50, 48 commits ahead of cached `origin/main`). Reconcile with `git fetch origin` before committing.
- **Working tree:** Only `rust/BACKLOG.md` is modified (added **Phase 51**, 21 non-duplicate rows from the 2026-12-29 architecture, security, UX, and 500× context-scale review). Untracked `generated_images/` was already present.
- **Environment notes (macOS):**
  - Run Rust tests with `ANCHOR_SECRETS_NO_KEYRING=1 cargo test -p anchorcore` (avoids real keychain).
  - If `/usr/bin/git` hits `xcode-select` sandbox errors, use `/opt/homebrew/bin/git`.
  - Gates for every change: `ANCHOR_SECRETS_NO_KEYRING=1 cargo test -p anchorcore` (incl. `retrieval_eval` at 1.00), `RUSTFLAGS="-D warnings" cargo check`, `lizard -l rust -w rust/crates/anchorcore/src -C 15` (baseline 5, no new warnings), and `cd frontend && npm test && npm run lint && npm run build` for UI changes.

---

## 2. Ready to Execute Now — Wave 1A (6 Parallel, File-Disjoint Lanes)

All 6 lanes below touch **zero overlapping files** and can run concurrently (e.g., via parallel worktrees/subagents):

| Lane | Row(s) | Scope | Files |
|---|---|---|---|
| **1** | `R51.6` | Fix stale `AskTab` after `OnboardingWizard` (*"No sources connected yet"*), Linear/Miro `"Jira source"` subtitle in `SourceRow.tsx`, Team wizard skill download 401 (`SkillChannel.tsx`), and `#cite-1` hash/multi-turn anchor collision (`AnswerView.tsx`). | `frontend/src/App.tsx`, `tabs/AskTab.tsx`, `tabs/AnswerView.tsx`, `tabs/sources/SourceRow.tsx`, `wizard/SkillChannel.tsx` |
| **2** | `R51.14` | Fix stale `/team` & `/security` copy (*"no web sign-in screen yet"*, Personal `0.0.0.0` claim, `llms.txt`), update `anchorcore-setup/SKILL.md` (12 MCP tools, Miro, `POST /system/sample`, live `/sources/jira/projects`), trigger website deploy in `release.yml` on `docs/guides/` changes, and fail (not warn) when `MACOS_CERT_P12_BASE64` is missing on `v*` tags. | `website/*`, `.agents/skills/anchorcore-setup/SKILL.md`, `.github/workflows/{release,ci}.yml` |
| **3** | `R51.3` | Rightmost-hop `X-Forwarded-For` behind `ANCHOR_TRUSTED_PROXY=1`, `ANCHOR_AUTH_SECRET >= 32` chars at boot, 256-byte password cap, constant-time dummy verify on unknown email, `token_hours` overflow guard, Argon2id for new hashes. | `auth.rs`, `main.rs` (`team_auth_gate`), `tests/api_auth.rs` |
| **4** | `R51.5` + `R50.15` *(DB/ingest core)* | **Migration 37:** recreate `chunks_fts_au` as `AFTER UPDATE OF content ON chunks` (fixes 3× FTS5 re-indexing), add FK indexes (`assets.section_id`, `vocabulary.item_id`, `system_events.source_id`), batch `embedding` + `embed_fp` in one `BEGIN IMMEDIATE` tx. *(Defer the 4 handler `unchecked_transaction()` swaps to Wave 1B/2A so `sources.rs`/`items.rs`/`entities.rs` don't collide.)* Extend v10-sim test. | `migrations/37_*.sql`, `db.rs`, `pipeline.rs`, `scheduler.rs`, `embedder.rs` |
| **5** | `R51.10` | Add 500× scale-stress eval (`10k–50k` distractor chunks + unanswerable abstention + optional real `nomic-embed-text-v1.5`) to establish the baseline before touching `retrieval.rs`. | `tests/retrieval_scale_eval.rs`, `tests/eval_data/*` |
| **6** | `R51.17` | Scan past 12k chars in `classifier::assign_bucket`, emit multiple `DecisionRecord`s per 16k window in `records.rs`, accept `@handle`/lowercase `Owner:` values. | `classifier.rs`, `records.rs` |

---

## 3. Subsequent Waves & Strict Serialization Rules

- **Wave 1B (3 parallel lanes, after `R51.3` & `R51.6`):**
  - `R51.2` (`security.rs`, `read_gate.rs`, `sharing.rs`, `frontend.rs`, `main.rs`, `frontend/src/api.ts`) — bind localhost CORS to listening port + replace spoofable `X-Anchor-Client: ui` with `index.html`-bootstrapped UI capability token.
  - `R51.1` + `R50.9` + `R50.13` (`items.rs`, `entities.rs`, `sections.rs`, `assets_api.rs`, `captions.rs`, `glossary.rs`, `vocab.rs`, `answer.rs`, `projects.rs`) — close remaining Sensitive-gate bypasses, empty-context cloud leak, `/qa/public` oracle, and swap `unchecked_transaction()` in `items.rs`/`entities.rs`/`projects.rs`.
  - `R51.13` (`SourceDetail.tsx`, `AnswerView.tsx`, `RecordsViews.tsx`) — per-doc Sensitive UI toggle + clickable external `source_ref` links + line-highlighted local doc preview drawer.
- **Wave 2 (5 parallel tracks, after Wave 1B):**
  - Track 1: `R51.4` + `R43.23` (`sources.rs`, `settings.rs`, `connectors/rest.rs`, `fsbrowse.rs`, `common.rs`) — SSRF guard, `base_url` secret protection, Team folder root restriction, `sources.rs` tx/label-downgrade.
  - Track 2: `R51.16` + `R43.13` + `R43.22` (`backup.rs`, `secrets.rs`, `extract.rs`, `connectors/gdrive.rs`) — `/backup/export` UI check, bounded `data.jsonl` + RAII temp cleanup, `0o600` secrets/exports, file-size caps, per-doc Drive streaming.
  - Track 3 *(sequential on `retrieval.rs`)*: `R51.7` (`+ R43.27`) → `R51.8` (**Migration 38**) → `R51.9` — 500× context-scale retrieval fixes, each measured against `R51.10`.
  - Track 4: `R51.11` (`+ R50.24`/`R50.25`) — offload remaining Tokio blockers (`health.rs`, `settings.rs`, folder extraction, 547 MB SHA-256, `RotatingLogWriter`), reconnect `state.embedder` in `sources.rs`/`watcher/service.rs`, yield `embed_local::RUN` between 16-chunk batches, throttle no-op sync progress writes.
  - Track 5: `R51.19` (`mcp_setup.rs`, `skills_setup.rs`, `build.sh`, `release.yml`, `cli.rs`) — add Antigravity/Windsurf/VS Code/Zed + bundle `AppIcon.icns` + Windows CLI console attach.
- **Wave 3 (2 parallel lanes, after Wave 2 Tracks 3 & 4):**
  - `R51.12` / `R43.10` (**Migration 39**) — narrow `chunk_vectors` table (or `sqlite-vec`) + unrolled pre-normalized dot product + bounded `BinaryHeap`.
  - `R51.18` — SSE streaming answers + hide Answer-model card in Agent mode + cleaner BYO cloud onboarding.
- **Wave 4 (Team Unlock, after `R51.2` + `R51.12`):**
  - `R51.15` (`B14.2`) + `R43.18` (**Migration 40**) — Streamable HTTP `/mcp` + long-lived scoped read-only API tokens + roles/invites + remote-aware `Agents` tab.

**Hard serialization locks:**
- Migrations: `R51.5 (37)` → `R51.8 (38)` → `R51.12 (39)` → `R51.15 (40)` (extend v10-sim every time).
- `retrieval.rs`: `R51.7` → `R51.8` → `R51.9` → `R51.12`.

---

## 4. Open Owner Calls Before Picking Dependent Rows

- **`R51.1` / `R50.9` / `R50.13`:** Confirm UI-only (backed by `R51.2`'s capability token) for clearing `sensitive_override`, setting `verified`, relabeling Sensitive sources, and triggering `/backup/export`.
- **`R51.20`:** Only pick up a top-40 reranker if `R51.10` proves RRF precision@5 degrades unacceptably at 250k+ chunks (needs a new decision entry overriding `R39.11`).
- **`R51.21`:** Commercial solo/work-eval carve-out, flat Team pricing on `/team`, and next flagship connectors (GitHub, Notion/Confluence, Slack `B45`).
