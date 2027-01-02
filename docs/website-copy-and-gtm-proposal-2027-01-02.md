# AnchorCore — Website Copy & Marketing / Promotion Proposal

**Date:** 2027-01-02  
**Target Files:** [`website/index.html`](../website/index.html), [`website/team.html`](../website/team.html), launch posts, and content pipeline.  
**Companion Findings:** [`docs/product-evaluation-2027-01-02.md`](product-evaluation-2027-01-02.md)

---

## Part 1 — Drop-In Website Copy Proposals (`anchorcore.dev`)

The current site design and tone are strong — do **not** redesign the layout or add generic SaaS fluff. Instead, make **five surgical copy additions/edits** that surface all 10 shipped `v1.9.0` connectors (**GitHub, Notion, Confluence, Slack** + existing), the **Tool-Agnostic Context Bus ("swap tools without rewiring agents")** advantage, the **live-binary-verified 12.5× / 3.0× token savings**, **upstream leak containment**, and **Early-Adopter pricing urgency**.

---

### 1.1 Hero & Meta Updates (`website/index.html` lines 6–65)

**Goal:** Include the newly shipped **GitHub** connector (`R52.2a`) and plant the *"one stable search across any tool, swap anytime"* hook right in the subheadline.

- **`<meta name="description">` (line 7 & 10):**
  > Private AI search and cited context for you and your coding agents. Index local folders, GitHub, Google Drive, Jira, Linear, Miro, and any JSON API into one SQLite file — return exact line-cited passages over one stable MCP connection.

- **Hero `<h1>` (keep current — it's sharp):**
  > Cited context for you and your **coding agents**.

- **Hero Subheadline (`#hero-sub`, line 53 — tightened option with tool-agnostic + GitHub hook):**
  > Coding agents grep one repo fine — until context spans repos, GitHub PRs, specs, and tickets. Connect all your tools once to one local index: your agents get exact cited lines instead of 30k-token tool dumps, zero cloud upload, and zero MCP rewiring when you change tools.

- **Hero Micro-Facts (`ul.facts`, lines 59–63 — keep exact line citations intact right above the 3-tab demo, and fold the unified MCP + connector breadth into bullet 3):**
  1. `Single SQLite index on your disk — zero cloud upload`
  2. `Every answer cites file, section & exact lines`
  3. `One 12-tool MCP across folders, GitHub, trackers & any JSON API`

---

### 1.2 Step `01 · CONNECT` + New "Tool-Agnostic Context Layer" Callout (`website/index.html` lines 131–160)

**Update `01 · CONNECT` (line 134) to include all 10 shipped connectors (`v1.9.0` wave: GitHub, Notion, Confluence, Slack):**
> **01 · CONNECT — Index what you already have (and whatever you use next)**  
> Point AnchorCore at folders or Obsidian vaults, **GitHub** (PRs, Issues, Discussions, ADRs), **Notion**, **Confluence**, **Slack** (export ZIP or live workspace), Google Drive, Jira, Linear, Miro, or [any JSON API](/guides/json-api). PDFs, Word, Excel, Markdown, code, and diagrams stay where they live and re-sync automatically.

**NEW Sub-Block / Callout Card at the bottom of `#how` (or top of `#use`) — *"Decouple your agents from your SaaS stack"*:**
> ### One stable MCP connection — swap your tools without rewiring your agents
> Wiring coding agents directly to five vendor MCPs locks your prompts, skills, and every developer's IDE config to each vendor's schema — Jira ADF JSON, Notion block trees, Linear GraphQL, Drive exports — while burning ~28,000 tokens of tool definitions per turn in eager-loading clients (or extra discovery round-trips under deferred tool search).
>
> AnchorCore sits in between as your **local context layer**:
> - **Change tools with zero agent churn:** Migrate Jira → Linear or Confluence → Git Markdown without editing a single `CLAUDE.md`, skill, or MCP config across your team's laptops. Old and new tools return in one unified ranking during transition.
> - **Retire old SaaS seats without losing history:** Export an old wiki or tracker to a local folder, cancel the subscription, and keep years of historical decisions searchable alongside live tickets.
> - **Connect internal APIs that have no MCP:** Map any internal REST/JSON endpoint in 60 seconds — no custom MCP server code to write, deploy, or maintain.

---

### 1.3 NEW Section Proposal (Between `#use` and `#trust`): Measured Benchmark Card

Developer buyers on Hacker News, `r/ClaudeAI`, and `r/cursor` respond strongly to **auditable receipts** run against the **real compiled binary** (`--backend live-binary`) — with both an eager fan-out baseline and a best-case oracle-routed / deferred-tool-search baseline so nobody can dismiss it as a strawman. Drop this compact comparison block right below the SVG architecture diagram in `#use`:

> ### Measured: 1 local MCP search vs. multi-MCP fan-out + `grep`
> *AnchorCore column measured on the compiled Rust release binary (`POST /mcp` `search k=8`, compact cited sections, real `Sensitive` gate) vs. modeled vendor MCP fan-out across 301 multi-silo docs (Code, YAML configs, Linear, Drive, Notion PRDs v1–v5, Confluence runbooks; [run `scripts/bench_multisilo_agent.py --backend live-binary` yourself →](https://github.com/Atsirkunov/anchorcore/blob/main/scripts/bench_multisilo_agent.py)):*
>
> | Cross-silo question (avg of 12) | 4 SaaS MCPs + `grep` *(eager)* | Oracle-routed 3 silos *(deferred tools)* | AnchorCore live binary (`search k=8`) |
> | :--- | :--- | :--- | :--- |
> | **MCP schemas loaded / turn** | ~28,200 tokens | ~2,800 tokens *(on-demand)* | **2,425 tokens** *(12 tools, live wire JSON)* |
> | **Tool calls & agent round-trips** | ~14 calls (3 LLM turns) | ~9 calls (3 LLM turns) | **1 local call (2 LLM turns)** |
> | **Returned context payload** | ~25,400 tokens *(full pages/JSON)* | ~15,200 tokens | **~3,070 tokens** *(-88% / -80%)* |
> | **Cumulative billed LLM input** | ~114,800 tokens / question | ~27,200 tokens / question | **~9,200 tokens / question (12.5× / 3.0× cheaper)** |
> | **Confidential `Sensitive` docs leaked** | 4 leaks *(if OAuth can read)* | 1 leak | **0 leaks (held back locally upstream)** |
>
> *On AnchorCore's own 198-file Rust + Markdown repo, one live MCP `search k=8` call returned **12.1× fewer payload tokens** than `ripgrep` + full `Read` (`42.1k → 3.5k`) with higher doc+code coverage (`90%` vs `70%`).*

---

### 1.4 `#trust` Copy Tightening — Upstream Containment Framing (`website/index.html` lines 200–234)

Captures developer distrust after recent AI tooling leaks (CLI `User-Agent` email header leaks, unannounced desktop probes, and chat titles/project names sent to third-party fraud vendors) **without** attacking Claude by name or making false interception claims:

- **Replace `#trust` lead paragraph (`p.trust-lead`, line 203):**
  > **Privacy policies don't enforce boundaries — architecture does.** An external coding agent (or its third-party vendors) cannot leak documents it never receives. AnchorCore holds `Sensitive` sources and documents back locally *before* an agent or cloud model sees a single title, filename, or line — with zero telemetry, zero third-party SDKs, and clean outbound headers. [Full security notes →](/security)

---

### 1.5 `#pricing` & `/team` Copy Upgrades (`website/index.html` lines 245–311 & `website/team.html`)

1. **Interim CTA safety (until LHV + Stripe Payment Links are live in `pricingLinks.ts`):**
   - While `mailto:` is active on Pro Solo, change bullet 3 from *"Instant VAT-ready B2B receipt via Stripe Managed Payments"* to *"VAT-ready B2B invoice from Tsirkunov Holding OÜ (EU)"* — then flip back to *"Instant VAT-ready B2B receipt via Stripe"* the minute Payment Links go live.
2. **Pro Solo Card (\$99/yr recommended, or \$79/yr launch lock-in):**
   - Add explicit perpetual-fallback clarity so buyers aren't confused by an annual plan on a key-free binary:
     - `Includes 1 year of updates + perpetual right to use the version you bought`
     - `Priced under $100 for no-approval company card expensing`
   - *Sync reminder if moving to \$99/yr:* update `website/index.html` FAQ (line 239), `website/team.html` comparison table (line 138), and `LICENSE.md` / `website/terms.html` together so no stale `$79/yr` remains.
3. **Team Self-Hosted Card — Keep \$490/yr Early-Adopter Rate Open for Launch Window:**
   - Badge: `Early-adopter rate · up to 25 members`
   - Price subnote: `$490 / year — early-adopter rate locked in on renewal (standard Team rate: $790/yr)`
   - Update connector mention on `website/team.html` line 55:
     > Run one Rust Docker container on your own VPC or air-gapped network. Index **GitHub**, **Notion**, **Confluence**, **Slack**, Google Drive, Jira, Linear, Miro, docs, and internal JSON APIs into a single SQLite volume — swap tools anytime without rewiring a single developer's MCP config.
4. **Pricing Footnote — Introduce the \$1,990/yr Business / Regulated Anchor:**
   - Replace `25+ seats or PO invoice? Request a custom quote →` with:
     > **Business & Regulated ($1,990/yr — up to 75 members):** Includes PO / SEPA wire invoicing, priority SLA support, and early access to source-scoped agent tokens & OIDC SSO. [Request Business invoice or 75+ custom quote →](/team#quote)

---

### 1.6 Quick Technical Website Checklist
- [ ] Update SVG diagram (`website/index.html` line 169–173) box 3 from `Jira · Linear · JSON APIs` → `GitHub · Jira · Linear · APIs`.
- [ ] Verify `/demo.webm` serves `200`/`206` on live Cloudflare Pages (`website/public/demo.webm` and `website/dist/demo.webm` are present locally at 1.2 MB — confirm whether the observed `ERR_ABORTED` was an un-deployed asset or normal browser `preload="metadata"` range cancellation before removing `<source src="/demo.webm">`).
- [ ] Add Cloudflare Pages `_redirects` (or Vite routes) for `/pricing /#pricing 302` and `/docs /guides 302`.

---

## Part 2 — Marketing & Promotion Proposal (Zero-Fluff Developer GTM)

Developers ignore generic *"Introducing our AI-powered company memory"* launches. You have **four concrete, polarizingly technical hooks** — each tailored to a specific high-intent engineering channel so posts never look like cross-posted spam.

---

### 2.1 Four Channel-Specific Positioning Hooks

#### Hook A — The Token & `/context` Tax Receipt *(Best for: `r/ClaudeAI`, `r/cursor`, X / Twitter)*
- **Core angle:** *"We measured what connecting Atlassian Rovo + Linear + Notion + Drive MCPs vs. one local AnchorCore MCP actually costs a coding agent: ~28,200 schema tokens/turn in eager clients (115k billed input tokens on a cross-silo question) — and even with deferred MCP tool search + oracle silo routing, 1 local `search k=8` call still cuts payload tokens by 65% and billed input tokens by 2.4×."*
- **Why it spreads:** Almost every heavy Claude Code / Cursor power user has hit context auto-compaction and usage-cap pain after enabling 3–5 MCP servers. Showing a **real side-by-side `/context` screenshot** plus a live-binary-reproducible benchmark script (`scripts/bench_multisilo_agent.py --backend live-binary`) gives immediate practical value even before pitching the download.

#### Hook B — Upstream Containment ("Agents can't leak what they never receive") *(Best for: `Hacker News`, `r/LocalLLaMA`, `r/selfhosted`, Lobsters)*
- **Core angle:** Recent AI client incidents — CLI tools leaking account emails in outbound `User-Agent` HTTP headers, unannounced desktop fingerprinting binaries, and years of chat titles & project names routed to third-party fraud vendors — proved that privacy policies are not security boundaries.
- **Why it spreads:** Positions AnchorCore's local Rust `Sensitive` gate (`127.0.0.1` Ollama for confidential docs, exact cited snippets of approved docs for cloud coding agents, zero third-party SDKs, auditable Rust source) as **architectural hygiene** rather than fear-mongering.

#### Hook C — Tool-Agnostic Memory Bus & SaaS Exit *(Best for: CTOs / Staff Engineers on LinkedIn, DevOps & Platform Engineering newsletters, `r/ExperiencedDevs`)*
- **Core angle:** *"Don't hardcode your team's AI agents to Jira's or Notion's MCP schema."*
- **Concrete story:** Show two high-ROI team scenarios:
  1. **Mid-migration continuity:** Half your specs are still in Confluence/Jira, new work is in Linear/GitHub/Markdown — agents query one local endpoint and get both seamlessly.
  2. **The "Cancel Old SaaS" play:** Export a legacy wiki/tracker to a folder, cancel 30 idle SaaS seats (saving \$3,000–\$6,000/yr immediately), and keep every historical decision and runbook searchable in AnchorCore for \$490/yr.

#### Hook D — Systems Engineering Craft *(Best for: `r/rust`, This Week in Rust, local-first / SQLite communities)*
- **Core angle:** Shipping a complete hybrid RAG + MCP server + React SPA + f16 `nomic-embed-text v1.5` (`candle` Metal/CPU with `0.999998` Ollama vector parity, zero re-embed on switch) + unrolled `f32` SQLite vector scan + deterministic zero-LLM ADR parser in **one 21 MB Rust binary** with zero sidecars.

---

### 2.2 Ready-to-Use Launch Drafts

#### Draft 1: Show HN (Post 15:30–16:30 Tallinn / 8:30–9:30 ET once Stripe links are live)
- **Title (~76 chars):**  
  `Show HN: AnchorCore – One local SQLite+MCP index across code, docs, and APIs`
- **First Comment (Founder voice — direct, benchmarked, candid about limits):**
  > Hi HN — I built AnchorCore (`https://anchorcore.dev`, source at `https://github.com/Atsirkunov/anchorcore`) after hitting three walls using coding agents (Claude Code / Cursor) across real company projects where context spans Git repos, PDFs/Word specs, Drive docs, Jira/Linear tickets, and internal JSON APIs:
  >
  > 1. **Multi-MCP bloat & lock-in:** Connecting 4 official SaaS MCPs (Rovo + Linear + Notion + Drive) adds ~28k tokens of tool schemas per turn in eager clients (~115k cumulative billed input tokens on a cross-silo fan-out), and even with deferred tool search + oracle routing still burns ~15k payload tokens / ~27k billed tokens across ~9 calls. Worse, your skills and team IDE configs get coupled to each vendor's schema — swap Jira for Linear or archive an old wiki, and everything breaks.
  > 2. **No upstream boundary for sensitive docs:** Recent AI client privacy incidents reinforced a simple architectural rule: if a document shouldn't leak to a cloud model or third-party vendor, it shouldn't enter an external agent's context window in the first place.
  > 3. **Heavy RAG stacks:** I didn't want Postgres + Qdrant + Python containers running on my laptop just to search 20k passages.
  >
  > **What AnchorCore is:**
  > - One ~21 MB Rust binary (macOS notarized DMG, Windows, Linux, plus a 1-container Team image) storing everything in a single SQLite file (`FTS5` + pre-normalized `f32` vector scan + embedded `candle` f16 `nomic-embed-text v1.5` embedder, zero LLM calls during ingest).
  > - Connects folders/Obsidian, GitHub (PRs, Issues, Discussions, ADRs), Notion, Confluence, Slack (export ZIP or live Bot sync), Drive, Jira, Linear, Miro, and **any JSON API** behind **one 12-tool / 2.4k-token MCP surface**. On our reproducible 5-silo benchmark run against the compiled binary (`scripts/bench_multisilo_agent.py --backend live-binary`), cumulative billed tokens drop **12.5× vs. eager fan-out (`115k → 9.2k`)** and **3.0× even vs. oracle-routed 3-silo deferred tool search (`27.2k → 9.2k`)**.
  > - Per-source and per-document `Sensitive` gate (closed by default to cloud LLMs and external agents; searchable locally on `127.0.0.1` via Ollama).
  >
  > **Known limits (being upfront):**
  > - Source-available license (free for personal use + 30-day work eval; paid annual Solo/Team with offline Ed25519 keys & perpetual fallback — zero phone-home), not OSI open source.
  > - Vectors use a pre-normalized brute-force scan in SQLite (`<100ms` at 50k chunks on M-series Mac; ANN/`sqlite-vec` not linked yet), and CPU-only Linux embedding without GPU/Ollama is ~3.5 chunks/s on first backfill.
  > - Windows binary isn't Authenticode-signed yet (setting up Azure Artifact Signing next), and Team doesn't have SAML/OIDC SSO or per-user Drive ACL inheritance yet.
  >
  > Happy to answer questions about the retrieval fusion (hierarchical TOC + BM25 + vector RRF), Candle f16 parity with Ollama, or where the approach breaks.

---

#### Draft 2: X / Twitter Launch Post (Pair with native 38s `demo.mp4` or `/context` comparison image)
> Connecting 4 official SaaS MCPs (Jira/Confluence + Linear + Notion + Drive) to a coding agent burns **~28,200 schema tokens/turn** in eager clients — and **~115k billed tokens** on a cross-silo fan-out (still **~27k** even with deferred tool search + perfect silo routing).
>
> Worse: swap one SaaS tool, and you rewrite prompts & re-auth MCPs across every dev laptop.
>
> So I built **AnchorCore** in Rust:
> - One 21 MB binary + single SQLite file
> - Index folders, GitHub, Notion, Confluence, Slack, Drive, Jira, Linear, Miro & **any JSON API** once locally
> - Expose **1 stable 12-tool (2.4k-token) MCP** → **~9.2k billed tokens/question on the live binary (12.5× cheaper vs. eager / 3.0× vs. oracle deferred)**
> - Upstream `Sensitive` gate: confidential docs stay on `127.0.0.1`, never enter external agent prompts
>
> Free for personal use (+ 30-day work eval), source-available: https://anchorcore.dev  
> Reproducible `--backend live-binary` benchmark in repo ↓

---

### 2.3 High-Leverage Evergreen Distribution & SEO Playbook (Weeks 1–6)

1. **Publish 2 high-intent technical engineering posts (hosted on `anchorcore.dev/guides/` or blog, syndicated to Dev.to / HN / Substack):**
   - **Post 1 (Benchmark magnet):** *"The Hidden 28,000-Token Tax of Connecting Multiple SaaS MCP Servers to Claude Code (With Reproducible Benchmark)"* — ranks directly for developers searching `"Claude Code MCP token bloat"` / `"Atlassian Rovo MCP context window"`.
   - **Post 2 (Migration / CTO magnet):** *"How to Swap Trackers or Cancel an Old Wiki Without Breaking Your Coding Agents (The Local Context Bus Pattern)"* — sells Team (\$490→\$790/yr) and the generic JSON API connector.
2. **Comparison Pages (`/vs/...`) — expand the winning `/vs/notebooklm` pattern:**
   - `/vs/multi-mcp` (*AnchorCore vs. Connecting 5 Official Vendor MCPs*) — directly addresses the #1 technical objection from senior engineers.
   - `/vs/qmd-and-grep` (*When free local Markdown CLI search is enough — and when cross-silo PDFs, trackers, config rules & `Sensitive` gating earn their keep*).
   - *(Keep the same disarming honesty as `/vs/notebooklm` — explicitly tell visitors when they **don't** need AnchorCore! That honesty converts high-trust buyers better than any sales pitch.)*
3. **Zero-Cost Ecosystem Directory Listings (High-Intent Agent Traffic):**
   - Submit AnchorCore to **Official MCP Servers / Community Registries**, **Smithery**, **Cursor Directory**, **mcp.so**, **Glama.ai MCP directory**, **Awesome-Rust**, **Awesome-Selfhosted** *(note source-available license section)*, and **Obsidian Community Tools**.
4. **High-Converting 2-Email Plain-Text Trial Sequence (For `/team#trial` Signups):**
   - Since `/team#trial` captures work email + company name when issuing the 14-day `anchorcore.lic` key, send **two short, plain-text personal emails from `alex@anchorcore.dev`** (zero HTML marketing templates):
     - **Day 3:** *"Quick check on your AnchorCore Team container — did your first repo/tracker sync cleanly, or did you hit a connector/VPC snag? (Also happy to jump on a 15-min call if you're mapping a custom JSON API.)"*
     - **Day 11 (3 days before trial key expiry):** *"Your 14-day trial key wraps up on [Date] (your `/data` SQLite volume stays untouched). If the team wants to keep `/mcp` live, you can lock in the \$490/yr early-adopter Team rate (up to 25 members, perpetual fallback included — standard rate is \$790/yr) here: [Stripe Link]."*

---

### 2.4 Recommended Execution Order

1. **Before Big Launch Traffic (`Day 0`):**
   - Finish LHV IBAN → Stripe Managed Payments activation → paste live Payment Links into [`website/src/pricingLinks.ts`](../website/src/pricingLinks.ts).
   - Apply the **GitHub connector additions**, **Tool-Agnostic callout**, **Measured Benchmark table**, **Early-Adopter \$490/yr badge + Solo perpetual-fallback line**, and `/pricing` + `/docs` redirects to `website/`.
2. **Launch Week (`Days 1–5`):**
   - Run the **4-Angle staggered rollout**: `r/rust` + `r/LocalLLaMA` (craft & containment) → **Show HN** + **X thread** (token receipt + tool-agnostic architecture) → `r/ClaudeAI` + `r/cursor` (`/context` bloat receipt) → `r/selfhosted` (1-container VPC + offline Ed25519 perpetual fallback).
   - Capture the first **3 real user/team quotes** from trial replies and put them on `anchorcore.dev` immediately.
3. **Weeks 2–6 (Compounding Moat & Price Step-Up):**
   - Set up **Azure Artifact Signing (\$9.99/mo)** in `release.yml` for Windows builds.
   - Ship **Team user revocation (`R53.1`)**, keep the **\$490/yr early-adopter Team rate** open through initial adoption, then step new Team customers up to the standard **\$790/yr** rate alongside the **\$1,990/yr Business** tier.
