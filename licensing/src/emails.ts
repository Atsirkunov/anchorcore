export interface OutgoingEmail {
  subject: string;
  text: string;
  html: string;
  attachments?: Array<{
    filename: string;
    content: string;
    type: string;
    disposition: "attachment";
  }>;
}

function escapeHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function licenseAttachment(licenseJson: string) {
  // Cloudflare SendEmail encodes attachment content for MIME transport itself;
  // pass raw UTF-8 JSON (not pre-base64) so recipients receive plain JSON.
  return {
    filename: "anchorcore.lic",
    content: licenseJson + "\n",
    type: "application/json",
    disposition: "attachment" as const,
  };
}

export function buildTrialEmail(opts: {
  org: string;
  expires: string;
  licenseJson: string;
}): OutgoingEmail {
  const safeOrg = escapeHtml(opts.org);
  const safeExpires = escapeHtml(opts.expires);
  const safeJson = escapeHtml(opts.licenseJson);

  const subject = `Your AnchorCore Team 14-day trial license (${opts.org})`;
  const text = [
    `Hi,`,
    ``,
    `Here is your 14-day offline trial license for AnchorCore Team (${opts.org}), valid through ${opts.expires}.`,
    ``,
    `How to activate (zero phone-home, 100% air-gap compatible):`,
    `1. Start the Team container (see https://anchorcore.dev/team for docker-compose.yml).`,
    `2. Sign in as admin and drop the attached anchorcore.lic file (or paste the JSON below) into the activation screen.`,
    `   Or mount it headlessly via ANCHOR_LICENSE_FILE=/path/to/anchorcore.lic.`,
    ``,
    `Note: Trial keys expire on ${opts.expires}. Paid Team licenses ($490/yr, flat up to 25 members) include perpetual fallback so your instance keeps running even if you don't renew.`,
    ``,
    `--- anchorcore.lic ---`,
    opts.licenseJson,
    `----------------------`,
    ``,
    `Questions or need help setting up? Just reply to this email.`,
    ``,
    `AnchorCore · Tsirkunov Holding OÜ`,
    `https://anchorcore.dev`,
  ].join("\n");

  const html = `<!doctype html>
<html>
<body style="font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;color:#0f172a;line-height:1.55;max-width:620px;margin:0 auto;padding:20px;">
  <h2 style="margin:0 0 12px;">Your AnchorCore Team 14-day trial key</h2>
  <p>Here is your offline trial license for <strong>${safeOrg}</strong>, valid through <code>${safeExpires}</code>.</p>
  <h3 style="margin:18px 0 8px;font-size:15px;">Activate in 30 seconds (zero phone-home)</h3>
  <ol style="padding-left:20px;margin:0 0 16px;">
    <li>Start the AnchorCore Team Docker container (<a href="https://anchorcore.dev/team">setup guide</a>).</li>
    <li>Sign in as Admin and drop the attached <code>anchorcore.lic</code> file (or paste the JSON below) on the activation screen.</li>
    <li>Prefer GitOps? Mount the file via <code>ANCHOR_LICENSE_FILE</code> or set <code>ANCHOR_LICENSE</code>.</li>
  </ol>
  <p style="font-size:13px;color:#475467;">Trial keys expire on <code>${safeExpires}</code>. Paid annual Team licenses ($490/yr, up to 25 members) include perpetual fallback.</p>
  <pre style="background:#f8f9fb;border:1px solid #e2e6ee;border-radius:6px;padding:12px;font-size:12px;overflow-x:auto;">${safeJson}</pre>
  <p style="font-size:13px;color:#475467;">Questions? Reply directly to this email.</p>
</body>
</html>`;

  return {
    subject,
    text,
    html,
    attachments: [licenseAttachment(opts.licenseJson)],
  };
}

export function buildTeamPurchaseEmail(opts: {
  org: string;
  maintenanceUntil: string;
  licenseJson: string;
  billingPortalUrl?: string;
}): OutgoingEmail {
  const safeOrg = escapeHtml(opts.org);
  const safeUntil = escapeHtml(opts.maintenanceUntil);
  const safeJson = escapeHtml(opts.licenseJson);
  const portalLine = opts.billingPortalUrl
    ? `\nManage billing or download invoices: ${opts.billingPortalUrl}\n`
    : "";
  const portalHtml = opts.billingPortalUrl
    ? `<p style="font-size:13px;">Manage billing, VAT details, or renewal settings: <a href="${escapeHtml(opts.billingPortalUrl)}">Billing Portal</a></p>`
    : "";

  const subject = `Your AnchorCore Team license key (${opts.org})`;
  const text = [
    `Thank you for purchasing AnchorCore Team!`,
    ``,
    `Organization: ${opts.org}`,
    `Updates & support until: ${opts.maintenanceUntil}`,
    `Perpetual fallback: Included — your server keeps running indefinitely offline even after ${opts.maintenanceUntil}.`,
    ``,
    `How to activate (or upgrade from a trial):`,
    `1. Open your AnchorCore Team web UI as Admin (activation screen, or Settings → Status & logs → Replace / renew license).`,
    `2. Drop the attached anchorcore.lic file or paste the JSON below.`,
    `   (Headless / GitOps: mount ANCHOR_LICENSE_FILE or set ANCHOR_LICENSE.)`,
    portalLine,
    `--- anchorcore.lic ---`,
    opts.licenseJson,
    `----------------------`,
    ``,
    `30-day no-questions-asked refund guarantee. Reply to this email anytime for support.`,
    ``,
    `AnchorCore · Tsirkunov Holding OÜ`,
    `https://anchorcore.dev`,
  ].join("\n");

  const html = `<!doctype html>
<html>
<body style="font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;color:#0f172a;line-height:1.55;max-width:620px;margin:0 auto;padding:20px;">
  <h2 style="margin:0 0 12px;">Thank you for purchasing AnchorCore Team</h2>
  <p><strong>Organization:</strong> ${safeOrg}<br/>
     <strong>Updates &amp; support until:</strong> <code>${safeUntil}</code><br/>
     <strong>Perpetual fallback:</strong> Included (100% offline, zero phone-home).</p>
  <h3 style="margin:18px 0 8px;font-size:15px;">Activate or upgrade from a trial</h3>
  <ol style="padding-left:20px;margin:0 0 16px;">
    <li>Sign in to AnchorCore Team as Admin.</li>
    <li>Drop the attached <code>anchorcore.lic</code> file (or paste the JSON below) on the activation screen, or under <strong>Settings → Status &amp; logs → Replace / renew license</strong>.</li>
    <li>Headless / GitOps deployments can mount <code>ANCHOR_LICENSE_FILE</code> or set <code>ANCHOR_LICENSE</code>.</li>
  </ol>
  ${portalHtml}
  <pre style="background:#f8f9fb;border:1px solid #e2e6ee;border-radius:6px;padding:12px;font-size:12px;overflow-x:auto;">${safeJson}</pre>
  <p style="font-size:13px;color:#475467;">30-day no-questions-asked refund guarantee. Reply to this email anytime for support.</p>
</body>
</html>`;

  return {
    subject,
    text,
    html,
    attachments: [licenseAttachment(opts.licenseJson)],
  };
}

export function buildTeamRenewalEmail(opts: {
  org: string;
  maintenanceUntil: string;
  licenseJson: string;
  billingPortalUrl?: string;
}): OutgoingEmail {
  const safeOrg = escapeHtml(opts.org);
  const safeUntil = escapeHtml(opts.maintenanceUntil);
  const safeJson = escapeHtml(opts.licenseJson);
  const portalHtml = opts.billingPortalUrl
    ? `<p style="font-size:13px;">Billing &amp; invoices: <a href="${escapeHtml(opts.billingPortalUrl)}">Billing Portal</a></p>`
    : "";

  const subject = `Your renewed AnchorCore Team license key (${opts.org})`;
  const text = [
    `Your AnchorCore Team subscription has renewed!`,
    ``,
    `Organization: ${opts.org}`,
    `Updates & support extended until: ${opts.maintenanceUntil}`,
    ``,
    `Drop the attached anchorcore.lic file into Settings → Status & logs → Replace / renew license to extend your updates & support window (zero restart required).`,
    ``,
    `--- anchorcore.lic ---`,
    opts.licenseJson,
    `----------------------`,
    ``,
    `AnchorCore · Tsirkunov Holding OÜ`,
    `https://anchorcore.dev`,
  ].join("\n");

  const html = `<!doctype html>
<html>
<body style="font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;color:#0f172a;line-height:1.55;max-width:620px;margin:0 auto;padding:20px;">
  <h2 style="margin:0 0 12px;">Your AnchorCore Team license has renewed</h2>
  <p><strong>Organization:</strong> ${safeOrg}<br/>
     <strong>Updates &amp; support extended until:</strong> <code>${safeUntil}</code></p>
  <p>Drop the attached <code>anchorcore.lic</code> file into <strong>Settings → Status &amp; logs → Replace / renew license</strong> to update your server immediately with zero restart.</p>
  ${portalHtml}
  <pre style="background:#f8f9fb;border:1px solid #e2e6ee;border-radius:6px;padding:12px;font-size:12px;overflow-x:auto;">${safeJson}</pre>
  <p style="font-size:13px;color:#475467;">Questions? Reply directly to this email.</p>
</body>
</html>`;

  return {
    subject,
    text,
    html,
    attachments: [licenseAttachment(opts.licenseJson)],
  };
}

export function buildProSoloEmail(opts: {
  org: string;
  validUntil: string;
  billingPortalUrl?: string;
}): OutgoingEmail {
  const safeOrg = escapeHtml(opts.org);
  const safeUntil = escapeHtml(opts.validUntil);
  const portalLine = opts.billingPortalUrl
    ? `\nManage billing or download your VAT invoice: ${opts.billingPortalUrl}\n`
    : "";
  const portalHtml = opts.billingPortalUrl
    ? `<p style="font-size:13px;">Manage subscription or VAT invoices: <a href="${escapeHtml(opts.billingPortalUrl)}">Billing Portal</a></p>`
    : "";

  const subject = `Your AnchorCore Pro Solo commercial license confirmation`;
  const text = [
    `Thank you for supporting AnchorCore!`,
    ``,
    `Licensee: ${opts.org}`,
    `Plan: AnchorCore Pro Solo (1 developer commercial desktop license)`,
    `Term through: ${opts.validUntil}`,
    ``,
    `No license key needed: the AnchorCore desktop app stays 100% offline and key-free. Keep this email and your Stripe invoice as proof of your commercial license.`,
    ``,
    `Download the latest desktop build: https://anchorcore.dev/#download`,
    portalLine,
    `30-day no-questions-asked refund guarantee. Reply to this email anytime for support.`,
    ``,
    `AnchorCore · Tsirkunov Holding OÜ`,
    `https://anchorcore.dev`,
  ].join("\n");

  const html = `<!doctype html>
<html>
<body style="font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;color:#0f172a;line-height:1.55;max-width:620px;margin:0 auto;padding:20px;">
  <h2 style="margin:0 0 12px;">Your AnchorCore Pro Solo license is active</h2>
  <p><strong>Licensee:</strong> ${safeOrg}<br/>
     <strong>Plan:</strong> Pro Solo (1 developer commercial desktop license)<br/>
     <strong>Term through:</strong> <code>${safeUntil}</code></p>
  <p><strong>No license key required:</strong> the desktop binary stays 100% offline and key-free. Keep this email and your Stripe receipt for company expense or procurement records.</p>
  <p><a href="https://anchorcore.dev/#download">Download the latest desktop app →</a></p>
  ${portalHtml}
  <p style="font-size:13px;color:#475467;">30-day no-questions-asked refund guarantee. Reply anytime if you need help.</p>
</body>
</html>`;

  return { subject, text, html };
}
