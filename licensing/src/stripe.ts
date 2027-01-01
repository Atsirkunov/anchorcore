import { bytesToHex, hexToBytes } from "./license";

export const DEFAULT_SIGNATURE_TOLERANCE_SEC = 300;

export type PlanKind = "team" | "pro_solo";

export interface StripeEvent {
  id: string;
  type: string;
  data: {
    object: Record<string, unknown>;
  };
}

export interface StripeCustomField {
  key?: string;
  label?: { custom?: string };
  text?: { value?: string | null };
}

export interface StripeCheckoutSession {
  id: string;
  mode?: string;
  payment_status?: string;
  customer?: string | null;
  customer_email?: string | null;
  customer_details?: {
    email?: string | null;
    name?: string | null;
  } | null;
  amount_total?: number | null;
  currency?: string | null;
  metadata?: Record<string, string> | null;
  custom_fields?: StripeCustomField[];
  line_items?: {
    data?: Array<{
      price?: { id?: string } | null;
    }>;
  };
}

export interface StripeInvoiceLine {
  price?: { id?: string } | null;
  pricing?: { price_details?: { price?: string } | null } | null;
  period?: { start?: number; end?: number } | null;
  metadata?: Record<string, string> | null;
}

export interface StripeInvoice {
  id: string;
  billing_reason?: string | null;
  customer?: string | null;
  customer_email?: string | null;
  customer_name?: string | null;
  subscription_details?: { metadata?: Record<string, string> | null } | null;
  parent?: {
    subscription_details?: { metadata?: Record<string, string> | null } | null;
  } | null;
  lines?: {
    data?: StripeInvoiceLine[];
  };
}

function constantTimeEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) {
    diff |= a[i] ^ b[i];
  }
  return diff === 0;
}

/**
 * Pure Web Crypto Stripe webhook HMAC-SHA256 verification.
 * Header format: `t=<unix_sec>,v1=<hex>,v1=<hex2>`
 */
export async function verifyStripeSignature(
  rawBody: string,
  header: string | null,
  secret: string,
  nowSec: number = Math.floor(Date.now() / 1000),
  toleranceSec: number = DEFAULT_SIGNATURE_TOLERANCE_SEC,
): Promise<boolean> {
  if (!header || !secret) return false;

  let timestamp: number | null = null;
  const signatures: string[] = [];
  for (const part of header.split(",")) {
    const eq = part.indexOf("=");
    if (eq === -1) continue;
    const k = part.slice(0, eq).trim();
    const v = part.slice(eq + 1).trim();
    if (k === "t") {
      const parsed = Number.parseInt(v, 10);
      if (Number.isFinite(parsed) && parsed > 0) timestamp = parsed;
    } else if (k === "v1" && v.length === 64) {
      signatures.push(v.toLowerCase());
    }
  }

  if (timestamp === null || signatures.length === 0) return false;
  if (Math.abs(nowSec - timestamp) > toleranceSec) return false;

  const key = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const signedPayload = `${timestamp}.${rawBody}`;
  const macBuf = await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(signedPayload));
  const expected = new Uint8Array(macBuf);

  for (const sigHex of signatures) {
    try {
      const candidate = hexToBytes(sigHex);
      if (constantTimeEqual(expected, candidate)) return true;
    } catch {
      // Malformed hex — keep checking remaining v1 candidates.
    }
  }
  return false;
}

/** Helper used by tests to produce valid Stripe-Signature headers. */
export async function computeStripeSignatureHeader(
  rawBody: string,
  secret: string,
  timestampSec: number = Math.floor(Date.now() / 1000),
): Promise<string> {
  const key = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const macBuf = await crypto.subtle.sign(
    "HMAC",
    key,
    new TextEncoder().encode(`${timestampSec}.${rawBody}`),
  );
  return `t=${timestampSec},v1=${bytesToHex(new Uint8Array(macBuf))}`;
}

export function extractOrgName(session: StripeCheckoutSession): string {
  for (const field of session.custom_fields ?? []) {
    const key = (field.key ?? "").toLowerCase();
    const label = (field.label?.custom ?? "").toLowerCase();
    const val = field.text?.value?.trim();
    if (
      val &&
      (key.includes("org") || key.includes("company") || label.includes("org") || label.includes("company"))
    ) {
      return val.slice(0, 120);
    }
  }
  // Fallback to any single custom text field if present.
  const firstText = session.custom_fields?.find((f) => f.text?.value?.trim())?.text?.value?.trim();
  if (firstText) return firstText.slice(0, 120);

  const metaOrg = session.metadata?.org?.trim() || session.metadata?.organization?.trim();
  if (metaOrg) return metaOrg.slice(0, 120);

  const customerName = session.customer_details?.name?.trim();
  if (customerName) return customerName.slice(0, 120);

  const email = session.customer_details?.email?.trim() || session.customer_email?.trim();
  if (email && email.includes("@")) {
    return email.split("@")[1].slice(0, 120);
  }
  return "Licensed Organization";
}

function planFromMetadata(meta: Record<string, string> | null | undefined): PlanKind | null {
  const raw = meta?.plan?.trim().toLowerCase();
  if (raw === "team") return "team";
  if (raw === "pro_solo" || raw === "pro-solo" || raw === "pro") return "pro_solo";
  return null;
}

function planFromPriceIds(
  priceIds: string[],
  teamPriceId: string,
  proSoloPriceId: string,
): PlanKind | null {
  const team = teamPriceId.trim();
  const pro = proSoloPriceId.trim();
  if (team && priceIds.includes(team)) return "team";
  if (pro && priceIds.includes(pro)) return "pro_solo";
  return null;
}

export async function resolveCheckoutPlan(
  session: StripeCheckoutSession,
  opts: { stripePriceTeam: string; stripePriceProSolo: string; stripeApiKey?: string },
): Promise<PlanKind | null> {
  const byMeta = planFromMetadata(session.metadata);
  if (byMeta) return byMeta;

  const inlinePrices = (session.line_items?.data ?? [])
    .map((li) => li.price?.id)
    .filter((id): id is string => typeof id === "string" && id.length > 0);
  const byInline = planFromPriceIds(inlinePrices, opts.stripePriceTeam, opts.stripePriceProSolo);
  if (byInline) return byInline;

  if (opts.stripeApiKey && session.id) {
    const resp = await fetch(
      `https://api.stripe.com/v1/checkout/sessions/${encodeURIComponent(session.id)}/line_items?limit=10`,
      { headers: { Authorization: `Bearer ${opts.stripeApiKey}` } },
    );
    if (!resp.ok) {
      throw new Error(`Stripe line_items lookup failed (${resp.status})`);
    }
    const body = (await resp.json()) as { data?: Array<{ price?: { id?: string } | null }> };
    const fetchedPrices = (body.data ?? [])
      .map((li) => li.price?.id)
      .filter((id): id is string => typeof id === "string" && id.length > 0);
    return planFromPriceIds(fetchedPrices, opts.stripePriceTeam, opts.stripePriceProSolo);
  }
  return null;
}

export function resolveInvoicePlan(
  invoice: StripeInvoice,
  opts: { stripePriceTeam: string; stripePriceProSolo: string },
): PlanKind | null {
  const subMeta = invoice.parent?.subscription_details?.metadata ?? invoice.subscription_details?.metadata;
  const byMeta = planFromMetadata(subMeta);
  if (byMeta) return byMeta;

  const priceIds: string[] = [];
  for (const line of invoice.lines?.data ?? []) {
    const metaPlan = planFromMetadata(line.metadata);
    if (metaPlan) return metaPlan;
    if (line.price?.id) priceIds.push(line.price.id);
    if (line.pricing?.price_details?.price) priceIds.push(line.pricing.price_details.price);
  }
  return planFromPriceIds(priceIds, opts.stripePriceTeam, opts.stripePriceProSolo);
}

export function invoicePeriodEndSeconds(invoice: StripeInvoice): number | null {
  let maxEnd: number | null = null;
  for (const line of invoice.lines?.data ?? []) {
    const end = line.period?.end;
    if (typeof end === "number" && end > 0) {
      maxEnd = maxEnd === null ? end : Math.max(maxEnd, end);
    }
  }
  return maxEnd;
}
