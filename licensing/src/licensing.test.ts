import { describe, expect, it } from "vitest";
import { base64ToBytes, pyCanonical, pyJsonString, signTeamLicense, verifyTeamLicense } from "./license";
import { computeStripeSignatureHeader, verifyStripeSignature } from "./stripe";
import { routeRequest } from "./index";
import type { LicensingEnv } from "./handlers";

// Exact test vector from `rust/crates/anchorcore/src/license.rs` (produced by `scripts/make_license.py`).
const RUST_TEST_PUB = "ac7dbe211334819eb697b35f8aec9c9ea32015eb96dca7cb36adaa1c85b50a72";
const RUST_VALID_DOC =
  '{"payload": {"org": "B59 T\\u00ebst \\ud83d\\ude80 SAS", "edition": "team", "issued": "2026-10-10", "maintenance_until": "2027-10-10", "key_id": "ac7dbe21"}, "signature": "fHlWcVaIFWsPzW97ye+snoTgotBdeL03zUb9ifG3IwmEKKv93u1DkxOiD3go5qrBYbyu7NXm6Ttf72MjRac8DQ=="}';

// Deterministic throwaway Ed25519 seed for unit tests only (never used in production).
const TEST_PRIV_HEX = "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20";
const TEST_WEBHOOK_SECRET = "whsec_test_secret_0123456789abcdef";

class MemoryKv {
  store = new Map<string, string>();
  async get(key: string): Promise<string | null> {
    return this.store.get(key) ?? null;
  }
  async put(key: string, value: string): Promise<void> {
    this.store.set(key, value);
  }
}

class MemoryEmail {
  sent: EmailMessageBuilder[] = [];
  async send(msg: EmailMessage | EmailMessageBuilder): Promise<EmailSendResult> {
    this.sent.push(msg as EmailMessageBuilder);
    return { messageId: `msg_${this.sent.length}` } as EmailSendResult;
  }
}

function makeEnv(): { env: LicensingEnv; kv: MemoryKv; email: MemoryEmail } {
  const kv = new MemoryKv();
  const email = new MemoryEmail();
  const env: LicensingEnv = {
    LICENSING_KV: kv as unknown as KVNamespace,
    EMAIL: email as unknown as SendEmail,
    ANCHOR_LICENSE_PRIVATE_KEY: TEST_PRIV_HEX,
    STRIPE_WEBHOOK_SECRET: TEST_WEBHOOK_SECRET,
    FROM_EMAIL: "licenses@anchorcore.dev",
    FROM_NAME: "AnchorCore Licensing",
    REPLY_TO_EMAIL: "alex@anchorcore.dev",
    BCC_EMAIL: "alex@anchorcore.dev",
    ALLOWED_ORIGINS: "https://anchorcore.dev,https://www.anchorcore.dev",
    STRIPE_PRICE_PRO_SOLO: "price_pro_solo_test",
    STRIPE_PRICE_TEAM: "price_team_test",
    STRIPE_BILLING_PORTAL_URL: "https://billing.stripe.com/p/login/test",
  };
  return { env, kv, email };
}

describe("pyCanonical & Ed25519 parity with Rust license.rs", () => {
  it("matches Rust/Python string escaping including non-ASCII and emoji surrogate pairs", () => {
    expect(pyJsonString("B59 T\u00ebst \u{1f680} SAS")).toBe('"B59 T\\u00ebst \\ud83d\\ude80 SAS"');
    expect(pyJsonString('"\n\t\\\u007f\u00e9')).toBe('"\\"\\n\\t\\\\\\u007f\\u00e9"');
    expect(pyJsonString("\b\f\r")).toBe('"\\b\\f\\r"');
  });

  it("matches Rust canonical bytes and verifies the exact Rust/Python fixture signature", async () => {
    const parsed = JSON.parse(RUST_VALID_DOC) as { payload: Record<string, string> };
    expect(pyCanonical(parsed.payload)).toBe(
      '{"edition":"team","issued":"2026-10-10","key_id":"ac7dbe21","maintenance_until":"2027-10-10","org":"B59 T\\u00ebst \\ud83d\\ude80 SAS"}',
    );
    expect(await verifyTeamLicense(RUST_VALID_DOC, RUST_TEST_PUB)).toBe(true);
    expect(await verifyTeamLicense(RUST_VALID_DOC.replace("2027-10-10", "2028-10-10"), RUST_TEST_PUB)).toBe(false);
  });

  it("signs and verifies both paid and trial keys with non-ASCII org names", async () => {
    const paid = await signTeamLicense({
      privateKeyHex: TEST_PRIV_HEX,
      org: "B59 T\u00ebst \u{1f680} O\u00dc",
      issued: "2026-12-31",
      maintenanceUntil: "2027-12-31",
      trial: false,
    });
    expect(paid.document.payload.trial).toBeUndefined();
    expect(paid.document.payload.edition).toBe("team");

    const trial = await signTeamLicense({
      privateKeyHex: TEST_PRIV_HEX,
      org: "Eval Corp",
      issued: "2026-12-31",
      maintenanceUntil: "2027-01-14",
      trial: true,
    });
    expect(trial.document.payload.trial).toBe("true");
    expect(trial.keyId).toBe(paid.keyId);

    // Derive public key hex from the same seed via Web Crypto and verify both.
    const pkcs8 = new Uint8Array([
      0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06,
      0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
      ...Array.from({ length: 32 }, (_, i) => i + 1),
    ]);
    const priv = await crypto.subtle.importKey("pkcs8", pkcs8, { name: "Ed25519" }, true, ["sign"]);
    const jwk = await crypto.subtle.exportKey("jwk", priv);
    const padded = jwk.x!.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (jwk.x!.length % 4)) % 4);
    const pubHex = Array.from(base64ToBytes(padded))
      .map((b) => b.toString(16).padStart(2, "0"))
      .join("");

    expect(await verifyTeamLicense(paid.json, pubHex)).toBe(true);
    expect(await verifyTeamLicense(trial.json, pubHex)).toBe(true);
  });
});

describe("Stripe signature verification", () => {
  it("accepts valid signatures and rejects tampered or stale ones", async () => {
    const body = '{"id":"evt_1","type":"ping"}';
    const now = 1_700_000_000;
    const header = await computeStripeSignatureHeader(body, TEST_WEBHOOK_SECRET, now);

    expect(await verifyStripeSignature(body, header, TEST_WEBHOOK_SECRET, now + 10)).toBe(true);
    expect(await verifyStripeSignature(body + " ", header, TEST_WEBHOOK_SECRET, now + 10)).toBe(false);
    expect(await verifyStripeSignature(body, header, "whsec_wrong", now + 10)).toBe(false);
    expect(await verifyStripeSignature(body, header, TEST_WEBHOOK_SECRET, now + 600)).toBe(false);
  });
});

describe("POST /api/licensing/trial", () => {
  it("validates input, issues a 14-day trial key, emails anchorcore.lic, and enforces KV rate limits", async () => {
    const { env, email } = makeEnv();
    const now = new Date("2026-12-31T10:00:00Z");

    // Invalid email -> 422
    const bad = await routeRequest(
      new Request("https://anchorcore.dev/api/licensing/trial", {
        method: "POST",
        headers: { "Content-Type": "application/json", Origin: "https://anchorcore.dev" },
        body: JSON.stringify({ email: "not-an-email", org: "Acme" }),
      }),
      env,
      now,
    );
    expect(bad.status).toBe(422);
    expect(bad.headers.get("access-control-allow-origin")).toBe("https://anchorcore.dev");

    // Valid request -> 200 + email with attachment
    const ok = await routeRequest(
      new Request("https://anchorcore.dev/api/licensing/trial", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "CF-Connecting-IP": "198.51.100.10",
          Origin: "https://anchorcore.dev",
        },
        body: JSON.stringify({ email: "alex@acme.example", org: "Acme Engineering" }),
      }),
      env,
      now,
    );
    expect(ok.status).toBe(200);
    const body = (await ok.json()) as { ok: boolean; expires: string };
    expect(body.ok).toBe(true);
    expect(body.expires).toBe("2027-01-14");
    expect(email.sent).toHaveLength(1);
    expect(email.sent[0].to).toBe("alex@acme.example");
    expect(email.sent[0].bcc).toBe("alex@anchorcore.dev");
    expect(email.sent[0].replyTo).toBe("alex@anchorcore.dev");
    expect(email.sent[0].attachments?.[0].filename).toBe("anchorcore.lic");
    const attachedJson = new TextDecoder().decode(base64ToBytes(email.sent[0].attachments![0].content as string));
    const parsedLic = JSON.parse(attachedJson) as { payload: Record<string, string> };
    expect(parsedLic.payload.trial).toBe("true");
    expect(parsedLic.payload.maintenance_until).toBe("2027-01-14");
    expect(parsedLic.payload.org).toBe("Acme Engineering");

    // Repeat with same email -> 429
    const dup = await routeRequest(
      new Request("https://anchorcore.dev/api/licensing/trial", {
        method: "POST",
        headers: { "Content-Type": "application/json", "CF-Connecting-IP": "198.51.100.11" },
        body: JSON.stringify({ email: "ALEX@acme.example", org: "Acme Engineering" }),
      }),
      env,
      now,
    );
    expect(dup.status).toBe(429);
    expect(email.sent).toHaveLength(1);
  });
});

describe("POST /api/licensing/stripe-webhook", () => {
  async function postStripeEvent(env: LicensingEnv, event: unknown, now: Date): Promise<Response> {
    const raw = JSON.stringify(event);
    const sig = await computeStripeSignatureHeader(raw, TEST_WEBHOOK_SECRET, Math.floor(now.getTime() / 1000));
    return routeRequest(
      new Request("https://anchorcore.dev/api/licensing/stripe-webhook", {
        method: "POST",
        headers: { "Content-Type": "application/json", "Stripe-Signature": sig },
        body: raw,
      }),
      env,
      now,
    );
  }

  it("issues Team key on checkout.session.completed, deduplicates replay, and renews on invoice.paid", async () => {
    const { env, kv, email } = makeEnv();
    const now = new Date("2026-12-31T12:00:00Z");

    const checkoutEvent = {
      id: "evt_team_checkout_1",
      type: "checkout.session.completed",
      data: {
        object: {
          id: "cs_test_1",
          payment_status: "paid",
          customer: "cus_acme_123",
          customer_details: { email: "ops@acme.example", name: "Jane Ops" },
          custom_fields: [{ key: "org", text: { value: "Acme Holdings O\u00dc" } }],
          line_items: { data: [{ price: { id: "price_team_test" } }] },
        },
      },
    };

    const res1 = await postStripeEvent(env, checkoutEvent, now);
    expect(res1.status).toBe(200);
    expect(email.sent).toHaveLength(1);
    expect(email.sent[0].attachments?.[0].filename).toBe("anchorcore.lic");
    const lic1 = JSON.parse(new TextDecoder().decode(base64ToBytes(email.sent[0].attachments![0].content as string))) as {
      payload: Record<string, string>;
    };
    expect(lic1.payload.org).toBe("Acme Holdings O\u00dc");
    expect(lic1.payload.trial).toBeUndefined();
    expect(lic1.payload.maintenance_until).toBe("2027-12-31");
    expect(kv.store.get("cust:cus_acme_123")).toContain("Acme Holdings");

    // Duplicate Stripe delivery is a no-op
    const replay = await postStripeEvent(env, checkoutEvent, now);
    expect(replay.status).toBe(200);
    expect(await replay.json()).toEqual({ received: true, duplicate: true });
    expect(email.sent).toHaveLength(1);

    // Initial subscription_create invoice is ignored (no double email)
    const initialInv = await postStripeEvent(
      env,
      {
        id: "evt_inv_initial",
        type: "invoice.paid",
        data: {
          object: {
            id: "in_initial",
            billing_reason: "subscription_create",
            customer: "cus_acme_123",
            customer_email: "ops@acme.example",
            lines: { data: [{ price: { id: "price_team_test" }, period: { end: 1830297600 } }] },
          },
        },
      },
      now,
    );
    expect(initialInv.status).toBe(200);
    expect(email.sent).toHaveLength(1);

    // Year-2 subscription_cycle renewal looks up org from KV and issues renewed key
    const renewDate = new Date("2027-12-31T12:00:00Z");
    const periodEnd2028 = Math.floor(new Date("2028-12-31T00:00:00Z").getTime() / 1000);
    const renewal = await postStripeEvent(
      env,
      {
        id: "evt_inv_renew_2",
        type: "invoice.paid",
        data: {
          object: {
            id: "in_renew_2",
            billing_reason: "subscription_cycle",
            customer: "cus_acme_123",
            customer_email: "ops@acme.example",
            lines: { data: [{ price: { id: "price_team_test" }, period: { end: periodEnd2028 } }] },
          },
        },
      },
      renewDate,
    );
    expect(renewal.status).toBe(200);
    expect(email.sent).toHaveLength(2);
    const lic2 = JSON.parse(new TextDecoder().decode(base64ToBytes(email.sent[1].attachments![0].content as string))) as {
      payload: Record<string, string>;
    };
    expect(lic2.payload.org).toBe("Acme Holdings O\u00dc");
    expect(lic2.payload.maintenance_until).toBe("2028-12-31");
  });

  it("sends commercial confirmation without attachment for Pro Solo checkout", async () => {
    const { env, email } = makeEnv();
    const now = new Date("2026-12-31T12:00:00Z");

    const res = await postStripeEvent(
      env,
      {
        id: "evt_pro_solo_1",
        type: "checkout.session.completed",
        data: {
          object: {
            id: "cs_pro_1",
            payment_status: "paid",
            customer: "cus_dev_1",
            customer_details: { email: "dev@company.example", name: "Alex Dev" },
            metadata: { plan: "pro_solo" },
          },
        },
      },
      now,
    );
    expect(res.status).toBe(200);
    expect(email.sent).toHaveLength(1);
    expect(email.sent[0].subject).toContain("Pro Solo");
    expect(email.sent[0].attachments).toBeUndefined();
  });
});
