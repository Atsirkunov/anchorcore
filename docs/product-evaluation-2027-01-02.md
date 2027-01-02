# AnchorCore — Master Product, Pricing & Benchmark Findings

**Date:** 2027-01-02  
**Scope:** Independent buyer & market evaluation of `https://anchorcore.dev/` (`v1.8.1` + `HEAD`), competitive positioning, tool-agnostic architecture value, pricing tiers, Windows signing economics, 5-tool token/ROI benchmarks, and 500×–2,500× scale testing.  
**Companion Docs:**
- Website copy & GTM playbook: [`docs/website-copy-and-gtm-proposal-2027-01-02.md`](website-copy-and-gtm-proposal-2027-01-02.md)
- Retrieval quality & scale testing guide: [`docs/retrieval-quality-testing.md`](retrieval-quality-testing.md)
- Reproducible benchmark harnesses: [`scripts/bench_multisilo_agent.py`](../scripts/bench_multisilo_agent.py) · [`scripts/eval_retrieval_quality.py`](../scripts/eval_retrieval_quality.py)

---

## 1. Executive Scorecard (Unfiltered Baseline)

| Dimension | Score | Blunt Verdict |
| :--- | :---: | :--- |
| **Engineering Craft & Clarity** | **8.0 / 10** | Crisp, non-hype developer aesthetic. Explains *what* it does in 10 seconds via an interactive 3-tab hero demo, 38s MP4 screencast, and unusually honest `/security` disclosures. |
| **Commercial Proof & Readiness** | **4.0 / 10** | Zero external social proof (no user quotes, team logos, or published benchmarks yet). Live "Buy" buttons currently fall back to `mailto:` / `#trial` pending Stripe activation while copy already claims *"Instant Stripe receipt."* Live site also omits the newly shipped **GitHub** connector (`R52.2a`). |
| **Product Usefulness & Moat** | **8.5 / 10** *(once framed properly)* | Narrowly pitched as *"local file/ticket search,"* it looks squeezed between free CLI tools (`qmd`) and official vendor MCPs. Pitched as a **Tool-Agnostic Context Bus + 12.5× Token Reducer + Upstream `Sensitive` Gate**, it solves three structural pains that individual SaaS MCPs cannot solve. |
| **Pricing Structure** | **6.0 / 10** | Buyer-friendly (flat bands, perpetual fallback, zero phone-home), **under-optimized for revenue**: Pro Solo (\$79/yr) undershoots the <\$100 auto-expense threshold and lacks explicit perpetual-fallback wording; Team (\$490/yr for 25 seats) lacks an Early-Adopter frame and a \$1,990/yr Business/Regulated anchor tier. |

---

## 2. The Four Real Value Pillars (Including the Missing "Connect-to-Anything" Moat)

On `anchorcore.dev` today, the homepage leads strongly on **privacy** and **line citations**, while underselling two massive practical wins for engineering teams: **tool-agnostic decoupling** and **agent token economics**.

### Pillar 1 — Tool-Agnostic Context Bus ("Swap tools anytime without rewiring your agents")
When a team wires coding agents directly to vendor MCP servers (`Atlassian Rovo MCP`, `Notion MCP`, `Linear MCP`, `Google Drive MCP`), every laptop, IDE (`Claude Code`, `Cursor`, `Codex`, `Windsurf`, `Zed`), prompt file (`CLAUDE.md` / `AGENTS.md`), and custom skill becomes tightly coupled to each SaaS vendor's API quirks (Jira ADF JSON, Notion block UUID trees, Confluence XHTML, Linear GraphQL).

AnchorCore decouples **where knowledge lives** from **how agents consume it**:
- **One stable MCP/HTTP contract forever:** Configure or swap connectors once inside AnchorCore; every engineer's IDE and internal app keeps calling the exact same **12 normalized read tools** (`ask`, `search`, `decisions`, `actions`, `list_items`, `get_item`, `get_outline`, `get_asset`, `get_entity`, `list_sources`, `get_source`, `memory_status`).
- **Pain-free SaaS migrations & hybrid stacks:** Migrating from Jira → Linear, Confluence → Notion, or Google Docs → Git Markdown takes months where half your history lives in the old tool and half in the new one. AnchorCore searches old + new simultaneously with one ranking pass.
- **Cancel old SaaS seats without losing company memory:** Export a retired Confluence, Notion, or Slack workspace to a folder, cancel the recurring SaaS licenses, and keep years of historical decisions searchable alongside your active tracker.
- **Connect to *anything* — including internal APIs with no MCP:** Most teams run 1–3 homegrown admin APIs, legacy CMSs, or incident trackers that will never ship an official MCP server. AnchorCore's **generic JSON API (`REST`) connector** + **multi-format file extractor** (PDF, Word, Excel, Markdown, code, draw.io/Excalidraw/SVG diagrams) turns any endpoint or folder into cited agent memory in 60 seconds — zero custom MCP server boilerplate to write or host.

### Pillar 2 — 12.5× Better Coding-Agent Token & Latency Economics (Verified on Live Binary `POST /mcp`)
Measured deterministically in [`scripts/bench_multisilo_agent.py`](../scripts/bench_multisilo_agent.py) against the compiled `HEAD` `anchorcore` release binary (`--backend live-binary`, real `POST /mcp` `search k=8` with `R52.3` `ident_tokens` + `R53.6` compact MCP wire projection) across a 5-silo engineering org:
- **-91.4% MCP tool-schema overhead in eager-loading clients:** **2,425 tokens/turn** (exact wire JSON of AnchorCore's 12 tools + instructions from `anchorcore mcp`) vs. **~28,200 tokens/turn** (Rovo + Linear + Notion + Drive MCPs loaded eagerly — saving **206,200 dead tokens** over an 8-turn session).
- **-92.0% cumulative billed input tokens vs. eager 5-tool fan-out (12.5× cheaper):** **9,193 tokens** (`1` local `POST /mcp` `search k=8` call returning compact parent-expanded, line-cited sections) vs. **114,828 tokens** (~14 calls across 5 silos and 3 LLM turns). Even against a **best-case oracle-routed 3-silo baseline with deferred MCP tool search** (~2,800 schema tokens/turn, zero wasted silo calls), AnchorCore still cuts billed input tokens by **-66.2% (3.0× cheaper: 27,174 → 9,193)** and payload tokens by **-79.8% (15,204 → 3,067)**.
- **Fast payback:** Saves **~\$0.32/question** on Sonnet-class models (\$3/1M input) and **~\$1.58/question** on Opus-class (\$15/1M input) vs. eager multi-MCP fan-out (and **\$0.05–\$0.27/question** even vs. oracle-routed 3-silo + deferred tool search) — paying back a Solo license in days/weeks and a 20-dev Team license in the first week.

### Pillar 3 — Upstream Architectural Containment (`Sensitive` Gate & Zero Third-Party SDKs)
- *"Agents — and their third-party fraud or analytics vendors — cannot leak what never enters their context window."*
- Per-source and per-document `Sensitive` marks block confidential HR, legal, M&A, and incident files inside the local Rust process *before* an external coding agent or cloud LLM sees a single title, filename, or line — while keeping them searchable locally via `127.0.0.1` + Ollama.
- Zero telemetry, zero phone-home, zero third-party SDKs, and clean outbound headers auditable directly in `rust/crates/anchorcore/src`.

### Pillar 4 — Zero-Ops Portability & Perpetual Fallback
- One ~21 MB native Rust binary + one SQLite file (desktop) or one container + `/data` volume (Team). No Postgres, Qdrant, Redis, or Python dependency chains.
- Offline Ed25519 Team license keys with perpetual `Lapsed`-mode fallback (zero lockout if unrenewed).

---

## 3. Competitive Landscape Matrix

| Capability | 5 Vendor MCPs + IDE `grep` | Free Local CLI (`qmd`) | Heavy Self-Hosted RAG *(Onyx / AnythingLLM)* | Cloud Workspaces *(NotebookLM / ChatGPT)* | **AnchorCore** |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Per-turn MCP schema tax** | ~28,200 tok *(eager)* / ~2,800 *(deferred)* | ~800 tokens | ~2,000–4,000 tokens | N/A (browser silo) | **2,425 tokens (12 tools)** |
| **Swap SaaS tools without rewiring agents** | No (new MCP + prompt rules per tool) | Local Markdown only | Partial (heavy connectors) | Manual re-upload | **Yes (1 stable MCP + generic JSON API)** |
| **Non-Markdown formats (PDF, Office, diagrams)** | Poor / raw file dumps | No (Markdown-focused) | Yes | Yes (cloud upload) | **Yes (adaptive PDF, Office, draw.io/Excalidraw)** |
| **Cross-silo RRF + `PRD-v1..v5` dedupe** | No (unranked per-tool islands) | Single local index | Basic hybrid | Opaque cloud | **Yes (TOC + BM25 + Vector RRF + `1/5` version cap)** |
| **Upstream `Sensitive` gate before cloud LLM** | No (leaks whatever OAuth can read) | Local only (no gate) | Workspace RBAC | Uploaded to vendor cloud | **Yes (host-bound, UI-only per-source/doc gate)** |
| **Ops footprint** | 4–5 OAuth setups per dev laptop | Node/Bun CLI + GGUF | Multi-container Docker / Postgres / Vector DB | Zero (SaaS) | **1 native binary or 1 container + SQLite** |

---

## 4. Concrete Audit Findings on Live `anchorcore.dev`

1. **Missing `GitHub` connector on the live website:** `R52.2a` shipped a full first-class GitHub connector (Issues, PRs + review comments, GraphQL Discussions, multi-repo docs/ADRs), yet `website/index.html` and `website/team.html` still list only *"folders, Google Drive, Jira, Linear, Miro, REST"*. Adding **GitHub** immediately strengthens the coding-agent pitch.
2. **Pre-Stripe button mismatch:** While waiting on LHV IBAN + Stripe Managed Payments activation, **Buy Pro Solo** (`mailto:`) clashes with *"Instant VAT-ready B2B receipt via Stripe Managed Payments"*, and **Buy Team** jumps to `#trial`. Fix by wiring live Stripe Payment Links before major traffic waves (or adjusting interim copy).
3. **Windows code signing economics (Point #2):**
   - **Requires extra cost:** Yes — **Azure Artifact Signing** (*formerly Azure Trusted Signing*) at **\$9.99/mo (~\$120/yr, 5,000 sigs/mo)** is the best CI-native option for `Tsirkunov Holding OÜ` (EU/Estonian companies are eligible with registry verification + free D&B DUNS; native `azure/login` OIDC in GitHub Actions). Alternatives: **Certum SimplySign Cloud** (~€130–€240/yr) or **SSL.com eSigner OV** (~\$309/yr).
   - **SmartScreen reality:** Microsoft ended *instant* SmartScreen bypass even on \$500/yr EV certs; reputation builds over downloads. Paying \$9.99/mo is still worth it immediately after launch to replace `"Unknown Publisher"` with `Verified Publisher: Tsirkunov Holding OÜ` and pass corporate policies that ban unsigned `.exe` binaries.
4. **Routing & asset hygiene:** Add `/pricing` → `/#pricing` and `/docs` → `/guides` redirects (both currently HTTP `404`), verify `/demo.webm` serves cleanly on live Cloudflare Pages (`website/public/demo.webm` and `website/dist/demo.webm` exist locally at 1.2 MB — confirm whether the observed `ERR_ABORTED` was an un-deployed asset or normal browser `preload="metadata"` range cancellation before touching `<source>`), and keep `"MCP"` / `"Private AI Search"` in `<title>` tags to disambiguate from *AnchorCore SE* (`anchorcore.com`).

---

## 5. Recommended Pricing Architecture

Keep flat seat bands, zero seat-counting, zero phone-home, and perpetual fallback — while capturing real B2B value and anchoring Team properly:

| Tier | Price | Who It's For | Key Packaging Adjustments |
| :--- | :--- | :--- | :--- |
| **Personal** | **\$0** *(Free forever)* | Personal vaults, OSS, students, + **30-day work eval** | Unchanged — full desktop app & connectors, zero nags, builds bottom-up developer adoption. |
| **Pro Solo** | **\$99 / year** *(or \$79/yr launch lock-in)* | 1 engineer commercial desktop use | Priced right under the universal **\$100 corporate auto-expense ceiling** (+25% ARPU with zero manager friction). **Explicitly state perpetual fallback** on the card (*"1 year of updates + perpetual right to use the version you bought"*). |
| **Team Self-Hosted** | **\$790 / year** *(Launch at **\$490/yr Early-Adopter lock-in**, up to 20–25 members)* | Engineering teams running 1 Docker container on their VPC | Keep **\$490/yr** open for early adopters, **badged as an Early-Adopter rate (locked on renewal; standard rate \$790/yr)**. Flips a low price from "cheap tool" into credible urgency without tying it to an already-shipped connector milestone. |
| **Business / Regulated** | **\$1,990 / year** *(Flat up to 75 members; custom 75+)* | Fintech, healthcare, defense & mid-market orgs | Price-anchors Team as a bargain while capturing high-willingness-to-pay buyers: **project/source-scoped `ac_tok_*` tokens**, **Team user revocation (`R53.1`)**, **OIDC/SSO (roadmap/priority)**, **audit export**, and **PO / SEPA wire invoicing**. |

---

## 6. Consolidated Benchmark & Scale Data

### 6.1 5-Tool Fan-Out + Code Grep vs. All-in-AnchorCore ([`scripts/bench_multisilo_agent.py`](../scripts/bench_multisilo_agent.py))
*301 simulated fintech docs across Code, Linear, Drive, Notion (`PRD-v1..v5`) & Confluence (1,186 KB, 12 3-silo questions) + 198 real AnchorCore repo files (3.67 MB, 10 code+docs questions). Primary column below is measured on the **live compiled `HEAD` `anchorcore` release binary** (`--backend live-binary`, `POST /mcp` `search k=8` with `R52.3` `ident_tokens` + `R53.6` compact MCP wire payload + real `PATCH /items/:id sensitive_override` gating); vendor fan-out & cloud RTT are modeled deterministically:*

| Benchmark | Eager 5-Tool Fan-Out *(Vendor JSON)* | Oracle-Routed 3-Silo *(Deferred Schema)* | Live `anchorcore` Binary (`POST /mcp` `k=8`) | Measured Gain *(vs. Eager / vs. Oracle-3-Silo)* |
| :--- | :--- | :--- | :--- | :--- |
| **MCP tool-schema overhead / turn** | ~28,200 tok/turn | ~2,800 tok/turn *(deferred)* | **2,425 tok/turn** *(12 tools, live wire JSON)* | **-91.4% eager (206k saved / 8 turns)** |
| **5-Tool simulated org: billed input tokens** | 114,828 tokens | 27,174 tokens | **9,193 tokens** *(7,335 compact SQLite mirror)* | **12.5× / 3.0× cheaper** |
| **5-Tool simulated org: tool payload & calls** | 25,412 tok · 13.8 calls | 15,204 tok · 8.6 calls | **3,067 tok · 1.0 call** *(1,209 compact mirror)* | **-87.9% / -79.8% payload · 13.8× / 8.6× fewer calls** |
| **5-Tool simulated org: recall & `Sensitive` leaks** | 97.2% recall · **4 leaks** | 97.2% recall · **1 leak** | **97.2% recall (`11/12`) · 0 leaks** | **Matched recall in 1 call · 100% upstream containment** |
| **Real 198-file repo (`docs/` + `src/`): payload & coverage** | 42,060 tok (`Full Read`) / 10,952 tok (`120-ln`) · 70% cov | — | **3,470 tok · 1.0 call · 90% cov (95% recall)** | **-91.7% vs. Full Read (12.1×) · +20 pts coverage** |

### 6.2 Retrieval Quality & Scale Retention (`1×` → `500×` → `2,500×`)
*Measured across live Rust `retrieval_scale_eval.rs` (`32` to `75,260` chunks) and [`scripts/eval_retrieval_quality.py`](../scripts/eval_retrieval_quality.py) (`110` graded queries across `+0`, `+500`, and `+2,500` multi-silo distractor docs):*

- **110-Query Suite (`+0` → `+500` → `+2,500` docs / `15,075` sim chunks + `4,921` real-repo chunks):** Holds steady at **`MRR@10 = 0.970`**, **`nDCG@8 = 0.973`**, **`File@5 = 100.0%`**, **`Section@5 = 100.0%`**, **`Fact-in-Chunk@5 = 98.7%`**, **`3-Silo Coverage@8 = 100.0%`**, and **`Abstention = 95.0%`**.
- **Compiled Rust Scale Stress (`15,171` chunks [`500×`] → `75,260` chunks [`2,500×`]):**
  - At **5,156 docs / 15,171 chunks (`500×`):** `Recall@5 = 1.000`, `Recall@10 = 1.000`, `MRR@10 = 0.786`, `PRD-v1..v5` dup cap = `1/5`, debug p50 = `113 ms`.
  - At **25,245 docs / 75,260 chunks (`2,500×`):** `Recall@5 = 0.950`, `Recall@10 = 1.000`, `MRR@10 = 0.779`, debug p50 = `297 ms` (<100 ms in `release` on Apple Silicon).
- **Known engineering limits to track honestly:**
  1. `retrieval.rs` `quorum_keyword_match` (`R53.9`, corpus-scaled `1.80 * ln(N)` specificity gate) now abstains `100%` on zero-overlap unanswerables and `80%` on domain-adjacent partial-overlap unanswerables (**90% overall** in `retrieval_scale_eval`, up from 75% / 50%) while keeping golden fused recall at `1.00`.
  2. Always run `ANCHOR_SCALE_REAL_EMBED=1` and `eval_retrieval_quality.py --backend live-binary` with real `nomic-embed-text-v1.5` weights before major releases to test dense 768-dim cosine crowding.
  3. On CPU-only Linux VPS containers (no GPU/Metal), built-in `candle` embeds at ~3.5 chunks/s (~4 hrs for a 50k-chunk initial backfill); document external/GPU embedding options for large Team deployments.
