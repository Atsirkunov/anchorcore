// Entry for the audience pages (/team, /hosted - R44.16): nav menu + trial/quote/waitlist forms + checkout links.
import { initNavMenu } from "./nav";
import { initThemeSwitch } from "./themeMode";
import { initQuoteForm, initTrialForm, initWaitlistForm } from "./capture";
import { initCheckoutLinks } from "./pricingLinks";

initNavMenu();
initThemeSwitch();
initCheckoutLinks();
initTrialForm({ form: "trial-form", email: "t-email", org: "t-org", honeypot: "t-website", msg: "trial-msg" });
initQuoteForm({ form: "quote-form", msg: "quote-msg", source: "team-page" });
initWaitlistForm({ form: "hosted-form", email: "h-email", msg: "hosted-msg", source: "hosted-page" }, "hosted");
