# AnchorCore — Agent Connectivity via MCP

> Goal: let any AI harness (Claude Code, Codex, opencode, Cursor, …) connect
> to AnchorCore's memory — locally or against a shared instance — and
> consume it with full provenance.
> Status: **shipped** — `anchorcore mcp` (same binary, stdio, 12 read-only
> tools, `public_only` gate, ask/search audit) AND Streamable HTTP `POST /mcp`
> (B14.2 / R51.15, same 12 read-only tools, revocable scoped API tokens).
> Every tool has a REST equivalent (the `ask-docs` skill), so no feature is
> MCP-only. Write-back is planned (B14.3).

---

## 1. Why MCP

Harnesses (Claude Code, Codex, opencode, Cursor…) start every session with no
memory and no provenance. They all speak MCP, so one adapter serves every
harness; each tool result carries `source_ref`, status and provenance from the
same retrieval the UI uses. Agents that prefer plain HTTP use the REST skill.

## 2. Tool surface (v1 — read-only)

**Asked in the user's own words (R47.3).** People rarely say "AnchorCore": they ask "what did we decide about refunds?", "who owns the payout migration?", "where is onboarding documented?". `initialize` returns server `instructions` that route those (decisions → `decisions`, owners and open work → `actions`, everything else → `search`, then `get_item`/`get_outline` before citing), and the `search`/`decisions`/`actions` descriptions lead with the same question shapes. The `ask-docs` skill's description carries the same wording for REST-only agents, plus a sandbox step. A failed connection isn't trusted on its own, since a sandbox block looks like a refused connection. The agent checks the `runtime.json` pid with `ps`. Alive means the sandbox is blocking the call, so it asks once for approval to run the skill outside the sandbox this session and never leaves without a yes. On first run it also offers once, as a yes/no, the persistent fix: allow the base URL's host (e.g. 127.0.0.1:8000) in sandbox settings (in Claude Code: run `/sandbox`). No file or a dead pid means "open the AnchorCore app". With a hosted `ANCHOR_BACKEND_URL` it can't check a pid: it asks the sandbox question, and if the call still fails it points the user to their network or whoever runs the server. Every message names the skill by its installed handle (e.g. "OK to run kb outside the sandbox?"), not "AnchorCore".

| Tool | Parameters | Returns | Maps to |
|---|---|---|---|
| `ask` | `question` (required), `project_id?`, `public_only?`, `include_content?` | composed answer (model mode) or `agent_compose` evidence (agent mode, §2.2) + citations with provenance (item id + file path + title + env class on every citation; full chunk bytes on opt-in — always in agent mode — capped at 4000 chars with `content_truncated`) + `mode`/`warning` flags (§2.1) | `POST /qa`, `POST /qa/public` |
| `search` | `query` (required), `k` (default 8, max 50), `project_id?`, `public_only?`, `env?` (`live`/`test`) | cited chunks with provenance (item id/title/path, env class, source ref, score); summaries/snippets window on the match; test fixtures rank below live hits unless the query names them; long chunks capped at 4000 chars with `content_truncated` flagged; `images` (asset refs on the passage, R46.10 — fetch with `get_asset`) | `POST /qa/search` |
| `get_asset` | `asset_id` (from `images` on a hit/citation) | the image as an MCP image block + metadata (`mime`, `w`, `h`, `size`, `url`); SVG returns as markup text; over 1.5 MB → error with size + raw url; sensitive sources gated like `search` (R46.10) | `GET /media/:uid?format=json` |
| `get_entity` | `entity_id` | entity + parent item/chunk links (`item_id`, `chunk_id`) + parent item's Sensitive state (`item_sensitive`) | Entity graph |
| `get_source` | `source_id` | source details (no config/secrets) | Sources |
| `list_sources` | — | names, connectors, last sync | Sources |
| `memory_status` | — | version, model availability, pending embeddings | `/system/status` |
| `decisions` | `q?`, `status?` (`accepted`/`superseded`/`rejected`/`deferred`/`proposed`/`current`), `source_ids?`, `project_id?`, `public_only?`, `limit?`, `offset?` | decision log parsed from record structure: `record_id`, effective `status`, `current`, `owner`, `supersedes`/`superseded_by` (inverse links resolved), `provenance` (item id, source id, path, title, chunk id) + `total`/`blocked`/`refusal` | `GET /decisions` (R45.9) |
| `actions` | `owner?`, `state?` (`open` default/`done`/`all`), `overdue?`, `q?`, `source_ids?`, `project_id?`, `public_only?`, `limit?`, `offset?` | action items: `task`, `owner`, `due`, `done`, `provenance` + `total`/`blocked`/`refusal`; ISO-dated first | `GET /actions` (R45.9) |
| `list_items` | `path_prefix?`, `source_id?`, `public_only?`, `limit?` (default 100, max 1000), `offset?` | item metadata (no bytes): `id`, `source_id`, `title`, `path`, `sensitive_override`, `is_glossary`, `pdf_quality` + `total`; a malformed `path_prefix` is an error naming the expected form (R36.15) | `GET /items` |
| `get_item` | `item_id` (required), `lines?` (`a-b`, `a`, `a-`), `public_only?` | the item's stored text as `content` + metadata + `assets`; with `lines` only that window plus `lines: {start, end, total}`; content over 32000 chars is cut (`content_truncated`, `total_chars`) — page with `lines` (R36.15) | `GET /items/:id?lines=a-b` |
| `get_outline` | `item_id` or `node_id`; `depth?` (outline); `include?` (`parent,children,siblings,text`), `max_chars?` (node); `public_only?` | with `item_id`: the section tree with sizes + line spans; with `node_id`: one node with the requested links and/or its ordered leaf text (`text`, `text_truncated`, `text_chars`, `text_chunk_count`) (R36.15) | `GET /items/:id/outline`, `GET /nodes/:id?include=` |

**Item reads are REST first too** (R36.15). `list_items`, `get_item` and
`get_outline` forward only the REST query keys (a test pins it). Nodes fold
into `get_outline` through `node_id`, following the owner call of 2026-10-19.
REST contract:

- `GET /items/:id?lines=a-b` serves a line window: 1-based and inclusive,
  also `a` (one line) or `a-` (to the end). Lines count the stored item text,
  the same text the whole-item read returns. Config, code and markdown
  section spans (`line_start`/`line_end` on hits and outline entries) index
  that text directly. Prose spans count the cleaned text and can be off by a
  few lines. An end past the last line clamps. A malformed range, `a > b`
  or a start past the end is a 400 whose `detail` names the accepted forms
  or the line count.
- `GET /nodes/:id?include=` takes any mix of `parent`, `children`,
  `siblings` and `text`. Unknown tokens are ignored. `text` is the
  section's own leaf chunks plus its descendants', in document order,
  joined like a search parent-return. It comes with `text_truncated`,
  `text_chars` (the full size) and `text_chunk_count`, capped by
  `max_chars` (default 32000, max 1000000).
- `path_prefix` on `GET /items` and `POST /qa/search` (both modes) must be a
  relative item path as listed or an absolute path under a folder source's
  root. Wildcards (`*`, `?`), `..` segments, a leading `./` or `~`, URL
  schemes, drive-relative `C:x` and control characters get a 400 that names
  the expected form, never an empty result. A well-formed prefix with no
  matches is still an empty list.
- Scope and gate (R35.5): `public_only=true` on `/items`, `/items/:id`,
  `/items/:id/outline` and `/nodes/:id` serves only public sources minus
  effective-Sensitive items. Anything else reads as 404, so the share-safe
  surface never confirms that an item exists. The whole-item read, line
  windows, node `text`, section/tag chunk lists and entity reads from
  Sensitive items answer 403 `refusal: "gated_provider"` unless the person
  turned on the "AI agents" switch (R35.6, Settings → Sensitive sources;
  multi-item lists drop the gated rows instead), with a
  gate event, the same as `/media`. Outline and node metadata stay
  readable. The app itself sends `X-Anchor-Client: ui` and is never gated;
  MCP is an agent caller and stays gated until the person allows agents.

**`decisions`/`actions` are REST first** (R45.9): the MCP tools forward only
the REST query keys (a test pins it), so an agent on the `ask-docs`
skill gets the same answers without MCP. Scope and gating mirror `search` for
the same caller: `project_id` + `public_only` resolve the same way, stale (and
disputed, per `ANCHOR_QA_EXCLUDE_DISPUTED`) rows drop, and without the "AI agents"
switch Sensitive rows are withheld (source label or per-document override,
R35.4) (`blocked`, plus `refusal: "gated_provider"` when nothing survives).

**`search` is the workhorse for harnesses.** Harnesses don't want a final
answer they can't inspect; they want raw context (entities, chunks, refs) to
feed their own reasoning loop. `ask` is for humans; `search` is for agents.

All results respect status filtering — disputed/stale entities excluded, same
as Q&A — so agents never cite contested facts. With `public_only`, only
sources labeled public are searched (the share-safe surface).

### 2.1 Bring your own model (BYOM) — the answer contract (R23.4)

AnchorCore never picks a model behind the user's back. The contract:

- **Harness agents prefer `search` + their own model.** `search` returns
  cited chunks (verbatim bytes on `fields: all`, capped at 4000 chars with
  `content_truncated`); the harness composes the answer with whatever model
  the user already runs. No server-side model is involved at all.
- **`ask` uses the server's configured answer model — the user's own.**
  Local Ollama or the user's own OpenAI-compatible endpoint (Settings →
  Answer model, or the onboarding wizard's "Answer model" step, which
  recommends an Ollama model sized to the machine's RAM). There
  is no silent fallback to a model the user did not choose.
- **Degraded answers stay visible, never silent.** Every `ask` result
  carries `mode` (`composed` | `agent_compose` | `context_only` | `none`)
  and — whenever `mode` is `context_only` or `none` — a plain-language
  `warning` (`agent_compose` is by design, §2.2, and never warns). Agents must not quote
  warned text as an answer: use the citations, or fall back to `search` +
  their own model. The Ask tab shows `context_only` turns as
  "Matching passages" with one hint line (R49.2) — the cited passages, never
  the fallback text as an answer.
- **No Ollama fallback for answers.** `answer_base_url` defaults to
  `https://api.openai.com/v1` — unlike embeddings, it never falls
  back to Ollama. A local-only setup must set
  `http://localhost:11434/v1` explicitly, or answers stay `context_only`
  with the warning shown. The Settings "Run compose probe" button (and
  the wizard's "Ask a question" step) verifies the endpoint end to end: only
  `mode: "composed"` means answers really work.

### 2.2 Agent vs answer model — `llm_mode` (R45.2, R53.2)

One setting (`PUT /settings {"llm_mode":"agent"|"model"}`, Settings → "Who
writes the answers?"; default `model`, so upgrades keep answering; legacy
`"local"` is accepted as a backwards-compatible alias and canonicalizes to
`"model"`). `GET /system/status` reports it as `llm_mode` (and `answer.mode`),
alongside `answer.provider` (`ollama` | `configured` | `missing`) and
`answer.base_url`.

- **`agent`** — the user's AI agent writes answers, over **MCP or the REST
  `ask-docs` skill** (equal channels; no feature is MCP-only).
  AnchorCore runs no chat model on the answer path: `ask` / `POST /qa` /
  `POST /qa/public` do scope + `public_only` + the Sensitive gate + fusion,
  skip the follow-up rewrite and generation, and return
  `mode: "agent_compose"` — `answer` is a one-line "compose from the cited
  passages" instruction, citations always carry `content`, and there is
  **no warning**. `answer_ready` is `true` with no answer model configured.
- **`model`** — the configured answer model (local Ollama or a BYO cloud
  OpenAI-compatible API) writes answers (`composed`; `context_only` + warning
  when it can't).

`search` / `POST /qa/search` is identical in both modes. The Sensitive gate
uses the same caller rule for `ask` and `search` in both modes (R35.5):
the app's own UI requests carry `X-Anchor-Client: ui` and are never gated;
agents are gated unless the person turned on the **AI agents** switch in
Settings → Sensitive sources (R35.6) or the admin set `ANCHOR_CLOUD_TRUST=1`.
Agent trust is its own destination, never inferred from the answer provider:
a local Ollama answer model does not open agents. Separate switches allow
the cloud embedder and the cloud answer provider (each bound to the host it
named — a new host closes it). In model mode an agent caller without the
agents switch also gets an answer composed without Sensitive input, so the
composed text cannot carry it. Only the app UI can flip a switch
(`PUT /settings/sensitive-sharing`, audited in `system_events`); agents
read the state with `GET /settings/sensitive-sharing`. Switching modes needs
no re-ingest.

## 3. Transports

### 3.1 Local — stdio (shipped)

**Setup is in the app — nothing to build.** Run AnchorCore, open the **System
tab → MCP**, and click **Connect** for your client: it writes that app's config
(backed up first) and prints the exact command. The onboarding wizard's
agent step offers the same card next to the REST-skill install (two equal
channels — agent mode asks which one; local mode offers it as an optional
last step), and `GET /system/mcp` returns the command and args for
harness setups that have no UI.

Under the hood: the same `anchorcore` binary also runs as the stdio MCP server —
the harness spawns `anchorcore mcp`, which talks to the running app over
`127.0.0.1`. The app stays the single owner of the DB, exactly like with the
browser UI.

**Finding the app (R20.4) — no env vars on any port.** After its listener binds,
the app writes `runtime.json` (`port`, `host`, `pid`, `version`; atomic temp +
rename) into its data dir and removes it on graceful shutdown. `anchorcore mcp`
resolves the backend in this order:

1. `ANCHOR_BACKEND_URL`, when set — always wins.
2. `runtime.json` in the data dir, only if that server answers `GET /health`
   (a file left by a crash is ignored).
3. `http://127.0.0.1:8000`.

The MCP side resolves the data dir like the app does: `anchorcore mcp --data-dir
<dir>` → `ANCHOR_DATA_DIR` → the `ANCHOR_DATABASE_URL` parent → `~/.anchorcore`. So
`anchorcore --port 8123` needs nothing extra. When the app runs on any other data
dir (`--data-dir`, `ANCHOR_DATA_DIR`), the System card and Connect add
`--data-dir <absolute dir>` to the MCP entry for you. The discovered URL is cached until a call fails
to connect, then re-resolved, so restarting the app on another port needs no
client restart. When nothing answers, tool errors say how to start the app.

Manual configuration (equivalent to what Connect writes):

```bash
# macOS (app bundle)
claude mcp add anchorcore -- /Applications/AnchorCore.app/Contents/MacOS/AnchorCore mcp
# Windows (unzipped folder)
claude mcp add anchorcore -- C:\path\to\anchorcore.exe mcp
# opencode V2: mcp.servers entry — or `opencode mcp add anchorcore --global -- <exe> mcp`
# from a repo checkout: see "For contributors" at the end of this document
```

> Old configs pointing at a separate `anchorcore-mcp` file: re-run Connect (= Repair).

Details: stdio JSON-RPC (`initialize`/`tools/list`/`tools/call`); every `ask`/`search`
call is logged to `system_events` (`component='mcp'`, visible under
`GET /system/errors?component=mcp`).

### 3.2 Centralized — streamable HTTP (shipped, B14.2 / R51.15)

MCP **streamable HTTP transport mounted on the same Axum app** at
`POST /mcp`:

```bash
claude mcp add anchorcore --transport http https://your-host/mcp \
  --header "Authorization: Bearer ac_tok_..."
```

- One process serves UI + REST API + MCP — no extra runtime.
- Accepts JSON-RPC 2.0 requests (`initialize`, `tools/list`, `tools/call`, `ping`)
  and returns `application/json` (or `202 Accepted` for notifications with no `id`).
- Works in Personal mode (auth off, no CSRF header needed) and Team mode
  (auth on with a Bearer API token `ac_tok_...` or JWT).
- **Scoped read-only API tokens (`POST /auth/tokens`):** prefix `ac_tok_<64 hex>`,
  stored as SHA-256 hash only, revocable via `DELETE /auth/tokens/:id`. Tokens
  are strictly read-only (`GET`/`HEAD`/`OPTIONS` plus `/mcp`, `/qa`, `/qa/public`,
  `/qa/stream`, `/qa/search`), strip any UI headers so they never bypass the
  Sensitive gate, and enforce their optional `project_id` / `public_only` scope
  on every tool call so a caller can never widen its scope.

## 4. Auth & Auditing

| Concern | Approach |
|---|---|
| Transport (HTTP) | Bearer token in `Authorization` header (`ac_tok_...` API token or JWT) |
| API tokens | Created via `POST /auth/tokens` (optional `project_id`, `public_only`), revoked via `DELETE /auth/tokens/:id`; only SHA-256 hash stored |
| Localhost | stdio needs no token; binds 127.0.0.1 |
| Permission tiers | Read-only API tokens (shipped); write-back tokens planned (v2) |
| Audit | Every `ask`/`search` call writes a `system_events` row (`component='mcp'`: tool, query sketch, hit counts) — "who asked what" is always answerable |

## 5. Write-back (v2, planned)

`ingest(text, source_ref, kind_hint)` — let harnesses feed decisions, docs,
and notes **back into** memory from their sessions. Harnesses become memory
producers, not just consumers. Risks to manage:

- **Trust**: ingested-from-agent items should be marked `unverified` + author
  `mcp:<token-id>` so the review UI owns confirmation — never auto-trusted.
- **Abuse**: write tokens only, rate-limited, per-team.

## 6. Where the code lives

- `rust/crates/anchorcore/src/mcp.rs` — stdio server, the tool definitions,
  HTTP calls into the app, audit logging.
- `rust/crates/anchorcore/src/mcp_setup.rs` — R20.9: client connect/
  disconnect (Claude Code/Desktop, Cursor, opencode, Codex).
- `rust/crates/anchorcore/src/runtime.rs` — R20.4: `runtime.json` write/read
  and the shared data-dir resolution.
- Config: `ANCHOR_BACKEND_URL` (overrides `runtime.json` discovery; default
  `http://127.0.0.1:8000`),
  `ANCHOR_MCP_TOKEN` is optional — sent as `Bearer` to the backend when set (required for the planned HTTP transport).
- Planned: mount `/mcp` on the Axum app when the HTTP transport ships.

Deliberately unchanged by MCP: DB schema (it's an adapter, not a new data
model), retrieval internals, secrets handling (token lives in
SecretStore/env; masked in logs via existing redaction).

## 7. Open questions

- [x] **Decided (R20.7, 2026-10-11): local stays stdio + `runtime.json` discovery (R20.4), and streamable HTTP (B14.2) is the Team/remote answer, re-ranked ahead of the registry (B14.4).** Rationale: a local harness must own the stdio process (stdin/stdout *are* the transport), while HTTP removes the path entirely for a shared instance — one URL, bearer token, no host paths to discover. The registry is still worth doing, but as a convenience rather than as the thing that unblocks Team. Details in the plan's "Decisions recorded".
- [ ] Token scoping model for v2 (per-user vs per-team, read/write tiers)?
- [x] ~~Cap `search` k to protect Ollama/context under agent load?~~ — resolved: `k` defaults to 8, max 50, server-side.
- [ ] Naming: expose the product as `anchorcore` (brand) or `memory` (function) in MCP tool namespaces?

---

## 8. For contributors (dev checkout)

From a repo checkout, build the same binary the release ships and point your
client at it:

```bash
cd rust && cargo build            # → rust/target/debug/anchorcore
./target/debug/anchorcore mcp     # exactly what the harness spawns
cargo test -p anchorcore          # MCP surface tests
```

`rust/crates/anchorcore/src/mcp.rs` is the implementation and `AGENTS.md` has the
full dev and release workflow. CI runs `scripts/ci_mcp_search_smoke.sh` on every
push: a REST-created folder source over `sample/`, synced, then a stdio `search`
that must return the billing documents (run it locally the same way:
`bash scripts/ci_mcp_search_smoke.sh rust/target/debug/anchorcore`). Open MCP
work (HTTP transport B14.2) is in `rust/BACKLOG.md`.

---

*Companion docs: [product-plan.md](./product-plan.md), [architecture.md](./architecture.md), [packaging.md](./packaging.md)*
