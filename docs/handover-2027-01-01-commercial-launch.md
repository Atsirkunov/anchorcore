# Handover & Launch Plan — Commercial Launch + Post-Launch Roadmap (Updated 2027-01-02)

> Living status brief for **AnchorCore `v1.8.1`** commercial launch and post-launch backlog priorities. Read [`AGENTS.md`](../AGENTS.md) and [`rust/BACKLOG.md`](../rust/BACKLOG.md) alongside this file.

---

## 1. Live Production State (As of 2027-01-02)

- **Git baseline:** `main` at `f9115f6` (aligned with `origin/main`, latest tag **`v1.8.1`** at `b000fb6`).
- **`v1.8.1` Release (LIVE & VERIFIED):** https://github.com/Atsirkunov/anchorcore/releases/tag/v1.8.1
  - macOS notarized & stapled (`source=Notarized Developer ID`, `Gatekeeper accepts DMG + app`).
  - Assets: `AnchorCore-macos.dmg`, `AnchorCore-{macos,windows,linux}.zip`, `SHA256SUMS` + release notes ([`docs/release-notes/v1.8.1.md`](release-notes/v1.8.1.md)).
  - Multi-arch Team Docker image published & smoke-tested on both `linux/amd64` and `linux/arm64`: `ghcr.io/atsirkunov/anchorcore:1.8.1` and `:team` (with Docker packaging fixes: `/etc/anchorcore/license.json:ro` headless mount separation, 2s Ollama probe + 15s `HEALTHCHECK`, prebuilt GHCR Compose default, `docker-compose.caddy.yml` automatic HTTPS overlay, and `docker exec anchorcore export` direct WAL support).
- **`https://anchorcore.dev` (LIVE):**
  - Redesigned light-default architectural site + dark toggle, animated document-minimap hero, tightened code+docs hero copy, self-hosted `demo.mp4` walkthrough, `/team`, `/terms` (`Tsirkunov Holding OÜ`, Registry code `17541585`, Estonia), `/privacy`, `/security`, `/og-card.png`.
  - Buy buttons gracefully fall back to `mailto:alex@anchorcore.dev` until live Stripe Payment Link URLs are added in [`website/src/pricingLinks.ts`](../website/src/pricingLinks.ts).
- **`anchorcore-licensing` Cloudflare Worker (LIVE on Workers Paid $5/mo):**
  - Routed on `anchorcore.dev/api/licensing/*` (`GET /health` verified `200`).
  - `LICENSING_KV` (`81b527a4ce5446e4aec8eb9e78873cdf`), Cloudflare Email Sending (`licenses@anchorcore.dev`, SPF + DKIM `cf-bounce._domainkey` + DMARC `p=reject` active), and `ANCHOR_LICENSE_PRIVATE_KEY` uploaded.
  - Plain-UTF-8 `anchorcore.lic` attachment fix deployed (`Version 19e841e5`, committed `f9115f6`).
  - End-to-end verified: live trial key issued by Worker unlocked `ghcr.io/atsirkunov/anchorcore:1.8.1` via `PUT /system/license` (`402` → `200`).
- **Private launch copy artifact:** Wave 1–3 launch drafts live outside the repo at `~/.gemini/antigravity/brain/0f732ffe-6be8-49f9-9016-35328f17b026/launch_playbook.md`.
- **Untracked local-only files (intentionally excluded from git):** `docs/handover-2026-12-29-phase51.md`, `docs/handover-2027-01-01-commercial-launch.md`, `generated_images/`, gitignored `hosting/.env`.

---

## 2. Exact Remaining Steps to Complete Launch

### Step A — Bank Account & Stripe Activation (Waiting on LHV)
1. Receive `Tsirkunov Holding OÜ` EUR IBAN (`EE.. 77..`) from LHV (application submitted 2027-01-02 under EMTAK `64211` + AnchorCore `58291` description).
2. Reopen saved Stripe onboarding draft at **Add an account for payouts**, enter the LHV IBAN, and submit **Live KYB + Stripe Managed Payments**.
3. Create the two annual products/prices in Stripe:
   - **Pro Solo:** `$79/year`
   - **Team Self-Hosted:** `$490/year` (Payment Link: collect tax IDs + required custom text field `key: org`, label `Organization name`)
4. Add Stripe webhook `https://anchorcore.dev/api/licensing/stripe-webhook` subscribed to `checkout.session.completed` and `invoice.paid`, then upload secret:
   ```bash
   cd licensing && npx wrangler secret put STRIPE_WEBHOOK_SECRET
   ```
5. Paste `STRIPE_PRICE_PRO_SOLO`, `STRIPE_PRICE_TEAM`, `STRIPE_BILLING_PORTAL_URL` into [`licensing/wrangler.jsonc`](../licensing/wrangler.jsonc) and live Payment Link URLs into [`website/src/pricingLinks.ts`](../website/src/pricingLinks.ts); commit and redeploy both `licensing/` and `website/`.

### Step B — Final Pre-Launch Smoke (15 min)
1. Submit one `+test2` trial on `https://anchorcore.dev/team#trial` → confirm the fixed `anchorcore.lic` attachment downloads as plain readable JSON and drops straight into `ghcr.io/atsirkunov/anchorcore:team`.
2. Run a Stripe Test/Live checkout smoke for Team + Pro Solo → confirm paid `anchorcore.lic` arrives and upgrades a trial key in `Settings → Status & logs`.
3. Download the real `v1.8.1` `AnchorCore-macos.dmg` from GitHub Releases and verify clean launch + MCP connect (`B48`).
4. Set a $10 **Billing Usage** notification + optional free **WAF Rate Limit** rule on `POST /api/licensing/trial` in Cloudflare Dashboard.

### Step C — Execute 3-Wave Launch
Follow `~/.gemini/antigravity/brain/0f732ffe-6be8-49f9-9016-35328f17b026/launch_playbook.md`:
- **Day 1:** `r/rust` + `r/LocalLLaMA` (live funnel check).
- **Day 2 (15:30–16:30 Tallinn / 8:30–9:30am ET):** **Show HN** (`https://anchorcore.dev`, GitHub link in first comment) + **X** native `demo.mp4` upload.
- **Days 3–4 (spaced 12–24h):** `r/ClaudeAI`, `r/cursor`, `r/selfhosted`.

---

## 3. Clear Product & Engineering Gaps (Post-Launch Roadmap)

### P1 — High-Impact Gaps for Early Paying Users & Conversion
1. **Flagship Team connectors (`R51.21` part 3 / `B45`):**
   - **GitHub (PRs, Issues, Discussions, multi-repo docs)** — highest synergy with the "code + docs for coding agents" positioning.
   - **Notion / Confluence** — where most 10–50 person engineering teams keep ADRs and specs.
   - **Slack (`B45`)** — local export import first, live app as Team differentiator.
2. **Code-search identifier splitting (`R36.5`, P1):**
   - FTS5 currently does not split `camelCase` / `snake_case` identifiers (`billingProviderMigration` / `auth_token_hours`), weakening keyword recall on code+docs queries.
3. **Per-connector scheduled polling in Settings (`R50.23`, P2):**
   - Drive, Linear, Miro, and REST sources need visible, configurable polling intervals (with per-source reload instead of full scheduler restart) so Team instances stay fresh hands-free.
4. **Team admin user lifecycle (new gap):**
   - Admins can create invites (`R51.15`), but need UI/API to **list teammates, revoke/deactivate accounts, and issue password-reset invites** before real 10–25 person teams onboard.

### P2 — Operational & Trust Polish
5. **Rename misleading `llm_mode = "local"` (`R50.36`):**
   - `local` currently covers both local Ollama and BYO OpenAI-compatible cloud APIs, confusing users who configure OpenAI/OpenRouter.
6. **DB/asset size visibility + `system_events` retention (`R46.14` + `R47.5`):**
   - Team containers accumulate MCP audit rows indefinitely and lack storage breakdown in `Settings → Status & logs`.
7. **Live connector integration test pass (`B22`) + clean-machine `B48` pass:**
   - Validate real Jira, Linear, Google Drive (OAuth refresh), and Miro workspaces end-to-end.
8. **Hard CI quality gates (`R50.17` + `R43.25`):**
   - Promote `clippy`, `lizard`, `rustfmt --check`, and `cargo audit` to hard CI checks; add `cargo-chef` dependency caching to `hosting/Dockerfile` to cut multi-arch Docker release builds from ~7 min to ~2 min.

### Backlog Hygiene (Safe to Close/Mark Done in `rust/BACKLOG.md` Next Pass)
- `R51.21` (parts 1 & 2 shipped in `v1.8.1`; split part 3 "next connectors" into its own row)
- `R49.10` (website redesign shipped in `v1.8.1`)
- `R50.38` (`#why` founder note removed in `v1.8.1`)
- `R45.22` (superseded by `R50.21` embedded sample path)
- `R36.14` (`rtf_to_text` already refactored in `R48.9`)
