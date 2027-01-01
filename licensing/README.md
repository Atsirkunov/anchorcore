# AnchorCore Licensing Worker (`anchorcore-licensing`)

Zero-touch Cloudflare Worker mounted on `anchorcore.dev/api/licensing/*`. Signs offline Ed25519 Team licenses (`anchorcore.lic`) and delivers them via **Cloudflare Email Sending** (`send_email` binding — zero third-party mail API keys).

## Endpoints

- `GET /api/licensing/health` — liveness check.
- `POST /api/licensing/trial` — issues a 14-day Team trial key (`"trial": "true"`), KV rate-limited per email (1 / 30d) and IP (5 / 24h), and emails `anchorcore.lic` from `licenses@anchorcore.dev` (`Reply-To` & `BCC`: `alex@anchorcore.dev`).
- `POST /api/licensing/stripe-webhook` — verifies `Stripe-Signature` (Web Crypto HMAC-SHA256), deduplicates via KV (`evt:<id>`), and handles:
  - `checkout.session.completed` (Team → signs +365d perpetual-fallback `anchorcore.lic` + stores `cust:<customer_id> → org` in KV; Pro Solo → sends commercial license confirmation).
  - `invoice.paid` (`billing_reason: "subscription_cycle"` → looks up `org` from KV, signs fresh Team renewal `anchorcore.lic` through new period end).

## First-Time Cloudflare Setup

```bash
cd licensing
npm install

# 1. Enable Cloudflare Email Sending on anchorcore.dev (once per zone)
npx wrangler email sending enable anchorcore.dev

# 2. Create the KV namespace and paste the returned ID into wrangler.jsonc
npx wrangler kv namespace create LICENSING_KV

# 3. Upload secrets (never commit these)
npx wrangler secret put ANCHOR_LICENSE_PRIVATE_KEY   # 64-char hex Ed25519 seed
npx wrangler secret put STRIPE_WEBHOOK_SECRET        # whsec_... from Stripe Dashboard
# Optional (only needed if Stripe Payment Links don't set metadata.plan):
npx wrangler secret put STRIPE_API_KEY               # sk_test_... or sk_live_...

# 4. Set STRIPE_PRICE_TEAM, STRIPE_PRICE_PRO_SOLO, and optional STRIPE_BILLING_PORTAL_URL in wrangler.jsonc

# 5. Regenerate types, test, dry-run, and deploy
npm run types
npm run typecheck
npm test
npm run deploy:dry-run
npm run deploy
```

## Stripe Test Mode Checklist

1. Create two annual Products/Prices in Stripe Test Mode:
   - **AnchorCore Pro Solo** (`$79/yr`) → copy `price_...` into `STRIPE_PRICE_PRO_SOLO` (or set Payment Link metadata `plan=pro_solo`).
   - **AnchorCore Team (Self-Hosted)** (`$490/yr`) → copy `price_...` into `STRIPE_PRICE_TEAM` (or set Payment Link metadata `plan=team`). Add a required custom text field (`key: org`, label `Organization name`) and enable **Collect tax IDs** (Managed Payments MoR).
2. Add a Stripe webhook endpoint pointing to `https://anchorcore.dev/api/licensing/stripe-webhook` subscribed to:
   - `checkout.session.completed`
   - `invoice.paid`
3. Test locally with `stripe listen --forward-to http://127.0.0.1:8787/api/licensing/stripe-webhook` and `npx wrangler dev`.
