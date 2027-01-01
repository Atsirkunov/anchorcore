import {
  buildProSoloEmail,
  buildTeamPurchaseEmail,
  buildTeamRenewalEmail,
  buildTrialEmail,
  type OutgoingEmail,
} from "./emails";
import { addDaysIso, bytesToHex, signTeamLicense, unixSecondsToIsoDate } from "./license";
import {
  extractOrgName,
  invoicePeriodEndSeconds,
  resolveCheckoutPlan,
  resolveInvoicePlan,
  verifyStripeSignature,
  type StripeCheckoutSession,
  type StripeEvent,
  type StripeInvoice,
} from "./stripe";

export interface LicensingEnv extends Omit<Env, "FROM_EMAIL" | "FROM_NAME" | "REPLY_TO_EMAIL" | "BCC_EMAIL" | "ALLOWED_ORIGINS" | "STRIPE_PRICE_PRO_SOLO" | "STRIPE_PRICE_TEAM" | "STRIPE_BILLING_PORTAL_URL"> {
  ANCHOR_LICENSE_PRIVATE_KEY: string;
  STRIPE_WEBHOOK_SECRET: string;
  STRIPE_API_KEY?: string;
  FROM_EMAIL: string;
  FROM_NAME: string;
  REPLY_TO_EMAIL: string;
  BCC_EMAIL?: string;
  ALLOWED_ORIGINS?: string;
  STRIPE_PRICE_PRO_SOLO: string;
  STRIPE_PRICE_TEAM: string;
  STRIPE_BILLING_PORTAL_URL?: string;
}

const MAX_TRIAL_BODY_BYTES = 4 * 1024;
const MAX_WEBHOOK_BODY_BYTES = 256 * 1024;
const TRIAL_DAYS = 14;
const PAID_TERM_DAYS = 365;
const EMAIL_RATE_TTL_SEC = 30 * 24 * 3600;
const IP_RATE_TTL_SEC = 24 * 3600;
const IP_RATE_MAX_PER_DAY = 5;
const EVENT_DEDUPE_TTL_SEC = 30 * 24 * 3600;

async function readBoundedText(request: Request, maxBytes: number): Promise<string | null> {
  const lenHeader = request.headers.get("content-length");
  if (lenHeader) {
    const declared = Number.parseInt(lenHeader, 10);
    if (Number.isFinite(declared) && declared > maxBytes) return null;
  }
  const reader = request.body?.getReader();
  if (!reader) return "";
  const chunks: Uint8Array[] = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > maxBytes) {
      await reader.cancel();
      return null;
    }
    chunks.push(value);
  }
  const combined = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    combined.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return new TextDecoder().decode(combined);
}

async function sha256Hex(input: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(input));
  return bytesToHex(new Uint8Array(digest));
}

function isValidEmail(email: string): boolean {
  if (email.length < 5 || email.length > 254) return false;
  return /^[^\s@]+@[^\s@]+\.[^\s@]{2,}$/.test(email);
}

async function sendMail(env: LicensingEnv, to: string, email: OutgoingEmail): Promise<void> {
  await env.EMAIL.send({
    from: { email: env.FROM_EMAIL, name: env.FROM_NAME || "AnchorCore Licensing" },
    to,
    ...(env.BCC_EMAIL ? { bcc: env.BCC_EMAIL } : {}),
    replyTo: env.REPLY_TO_EMAIL,
    subject: email.subject,
    text: email.text,
    html: email.html,
    ...(email.attachments ? { attachments: email.attachments } : {}),
  });
}

function jsonResp(body: unknown, status: number, extraHeaders: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json", ...extraHeaders },
  });
}

export async function handleTrial(
  request: Request,
  env: LicensingEnv,
  corsHeaders: Record<string, string>,
  now: Date = new Date(),
): Promise<Response> {
  const raw = await readBoundedText(request, MAX_TRIAL_BODY_BYTES);
  if (raw === null) {
    return jsonResp({ error: "Request body too large" }, 413, corsHeaders);
  }

  let parsed: { email?: unknown; org?: unknown; company?: unknown; website?: unknown };
  try {
    parsed = JSON.parse(raw) as typeof parsed;
  } catch {
    return jsonResp({ error: "Invalid JSON payload" }, 400, corsHeaders);
  }

  // Silent honeypot for spam bots.
  if (typeof parsed.website === "string" && parsed.website.trim().length > 0) {
    return jsonResp({ ok: true, message: "Trial license emailed" }, 200, corsHeaders);
  }

  const email = typeof parsed.email === "string" ? parsed.email.trim().toLowerCase() : "";
  const orgRaw = typeof parsed.org === "string" ? parsed.org : typeof parsed.company === "string" ? parsed.company : "";
  const org = orgRaw.trim();

  if (!isValidEmail(email)) {
    return jsonResp({ error: "Please enter a valid work email address." }, 422, corsHeaders);
  }
  if (org.length < 2 || org.length > 120) {
    return jsonResp({ error: "Please enter your company or team name (2–120 characters)." }, 422, corsHeaders);
  }

  const emailKey = `trial:email:${await sha256Hex(email)}`;
  const ip = request.headers.get("cf-connecting-ip") ?? "unknown";
  const ipKey = `trial:ip:${await sha256Hex(ip)}`;

  const [existingEmail, existingIpCount] = await Promise.all([
    env.LICENSING_KV.get(emailKey),
    env.LICENSING_KV.get(ipKey),
  ]);
  if (existingEmail) {
    return jsonResp(
      { error: "A 14-day trial key was already sent to this email recently. Check your inbox or email alex@anchorcore.dev." },
      429,
      corsHeaders,
    );
  }
  const ipCount = existingIpCount ? Number.parseInt(existingIpCount, 10) || 0 : 0;
  if (ipCount >= IP_RATE_MAX_PER_DAY) {
    return jsonResp({ error: "Too many trial requests from this network. Please try again tomorrow." }, 429, corsHeaders);
  }

  const expires = addDaysIso(now, TRIAL_DAYS);
  const signed = await signTeamLicense({
    privateKeyHex: env.ANCHOR_LICENSE_PRIVATE_KEY,
    org,
    issued: now.toISOString().slice(0, 10),
    maintenanceUntil: expires,
    trial: true,
  });

  await sendMail(env, email, buildTrialEmail({ org, expires, licenseJson: signed.json }));

  await Promise.all([
    env.LICENSING_KV.put(emailKey, JSON.stringify({ org, expires }), { expirationTtl: EMAIL_RATE_TTL_SEC }),
    env.LICENSING_KV.put(ipKey, String(ipCount + 1), { expirationTtl: IP_RATE_TTL_SEC }),
  ]);

  console.log(JSON.stringify({ event: "trial_issued", org, expires, keyId: signed.keyId }));
  return jsonResp(
    { ok: true, org, expires, message: `14-day trial license emailed to ${email}.` },
    200,
    corsHeaders,
  );
}

interface StoredCustomer {
  org: string;
  email: string;
  updatedAt: string;
}

async function handleCheckoutCompleted(
  session: StripeCheckoutSession,
  env: LicensingEnv,
  now: Date,
): Promise<{ handled: boolean; plan?: string }> {
  if (session.payment_status && session.payment_status !== "paid" && session.payment_status !== "no_payment_required") {
    return { handled: false };
  }
  const email = session.customer_details?.email?.trim() || session.customer_email?.trim();
  if (!email) {
    throw new Error(`checkout.session.completed ${session.id} missing customer email`);
  }
  const plan = await resolveCheckoutPlan(session, {
    stripePriceTeam: env.STRIPE_PRICE_TEAM,
    stripePriceProSolo: env.STRIPE_PRICE_PRO_SOLO,
    stripeApiKey: env.STRIPE_API_KEY,
  });
  if (!plan) {
    throw new Error(`Cannot determine plan for checkout session ${session.id} (configure metadata.plan or STRIPE_PRICE_*)`);
  }

  const org = extractOrgName(session);
  const until = addDaysIso(now, PAID_TERM_DAYS);

  if (plan === "team") {
    const signed = await signTeamLicense({
      privateKeyHex: env.ANCHOR_LICENSE_PRIVATE_KEY,
      org,
      issued: now.toISOString().slice(0, 10),
      maintenanceUntil: until,
      trial: false,
    });
    if (session.customer) {
      const record: StoredCustomer = { org, email, updatedAt: now.toISOString() };
      await env.LICENSING_KV.put(`cust:${session.customer}`, JSON.stringify(record));
    }
    await sendMail(
      env,
      email,
      buildTeamPurchaseEmail({
        org,
        maintenanceUntil: until,
        licenseJson: signed.json,
        billingPortalUrl: env.STRIPE_BILLING_PORTAL_URL || undefined,
      }),
    );
    console.log(JSON.stringify({ event: "team_license_issued", org, until, keyId: signed.keyId }));
    return { handled: true, plan: "team" };
  }

  await sendMail(
    env,
    email,
    buildProSoloEmail({
      org,
      validUntil: until,
      billingPortalUrl: env.STRIPE_BILLING_PORTAL_URL || undefined,
    }),
  );
  console.log(JSON.stringify({ event: "pro_solo_confirmed", org, until }));
  return { handled: true, plan: "pro_solo" };
}

async function handleInvoicePaid(
  invoice: StripeInvoice,
  env: LicensingEnv,
  now: Date,
): Promise<{ handled: boolean; plan?: string }> {
  // Initial purchase is handled by `checkout.session.completed`; only renew on cycles.
  if (invoice.billing_reason !== "subscription_cycle") {
    return { handled: false };
  }
  const plan = resolveInvoicePlan(invoice, {
    stripePriceTeam: env.STRIPE_PRICE_TEAM,
    stripePriceProSolo: env.STRIPE_PRICE_PRO_SOLO,
  });
  if (plan !== "team") {
    return { handled: false, plan: plan ?? undefined };
  }

  let stored: StoredCustomer | null = null;
  if (invoice.customer) {
    const raw = await env.LICENSING_KV.get(`cust:${invoice.customer}`);
    if (raw) {
      try {
        stored = JSON.parse(raw) as StoredCustomer;
      } catch {
        stored = null;
      }
    }
  }

  const email = invoice.customer_email?.trim() || stored?.email;
  if (!email) {
    throw new Error(`invoice.paid ${invoice.id} missing customer email`);
  }
  const org = stored?.org || invoice.customer_name?.trim() || email.split("@")[1] || "Licensed Organization";
  const periodEnd = invoicePeriodEndSeconds(invoice);
  const until = periodEnd ? unixSecondsToIsoDate(periodEnd) : addDaysIso(now, PAID_TERM_DAYS);

  const signed = await signTeamLicense({
    privateKeyHex: env.ANCHOR_LICENSE_PRIVATE_KEY,
    org,
    issued: now.toISOString().slice(0, 10),
    maintenanceUntil: until,
    trial: false,
  });

  await sendMail(
    env,
    email,
    buildTeamRenewalEmail({
      org,
      maintenanceUntil: until,
      licenseJson: signed.json,
      billingPortalUrl: env.STRIPE_BILLING_PORTAL_URL || undefined,
    }),
  );
  console.log(JSON.stringify({ event: "team_license_renewed", org, until, keyId: signed.keyId }));
  return { handled: true, plan: "team" };
}

export async function handleStripeWebhook(
  request: Request,
  env: LicensingEnv,
  now: Date = new Date(),
): Promise<Response> {
  const rawBody = await readBoundedText(request, MAX_WEBHOOK_BODY_BYTES);
  if (rawBody === null) {
    return jsonResp({ error: "Payload too large" }, 413);
  }

  const sigHeader = request.headers.get("stripe-signature");
  const valid = await verifyStripeSignature(
    rawBody,
    sigHeader,
    env.STRIPE_WEBHOOK_SECRET,
    Math.floor(now.getTime() / 1000),
  );
  if (!valid) {
    return jsonResp({ error: "Invalid Stripe signature" }, 400);
  }

  let event: StripeEvent;
  try {
    event = JSON.parse(rawBody) as StripeEvent;
  } catch {
    return jsonResp({ error: "Invalid JSON event" }, 400);
  }
  if (!event.id || !event.type || !event.data?.object) {
    return jsonResp({ error: "Malformed Stripe event" }, 400);
  }

  const dedupeKey = `evt:${event.id}`;
  if (await env.LICENSING_KV.get(dedupeKey)) {
    return jsonResp({ received: true, duplicate: true }, 200);
  }

  let outcome: { handled: boolean; plan?: string } = { handled: false };
  if (event.type === "checkout.session.completed") {
    outcome = await handleCheckoutCompleted(event.data.object as unknown as StripeCheckoutSession, env, now);
  } else if (event.type === "invoice.paid") {
    outcome = await handleInvoicePaid(event.data.object as unknown as StripeInvoice, env, now);
  }

  await env.LICENSING_KV.put(dedupeKey, "done", { expirationTtl: EVENT_DEDUPE_TTL_SEC });
  return jsonResp({ received: true, ...outcome }, 200);
}
