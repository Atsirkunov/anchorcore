// Stripe Payment Links — paste your Test or Live Stripe Payment Link URLs here
// once created in Stripe Managed Payments, then rebuild & deploy website/.
// Empty strings fall back gracefully to the page's built-in href (trial/quote/email).
export const STRIPE_PRO_SOLO_URL = "";
export const STRIPE_TEAM_URL = "";

export function initCheckoutLinks(): void {
  const map: Record<string, string> = {
    pro_solo: STRIPE_PRO_SOLO_URL.trim(),
    team: STRIPE_TEAM_URL.trim(),
  };
  for (const el of document.querySelectorAll<HTMLAnchorElement>("a[data-checkout]")) {
    const key = el.dataset.checkout ?? "";
    const url = map[key];
    if (url) {
      el.href = url;
      el.target = "_blank";
      el.rel = "noopener noreferrer";
    }
  }
}
