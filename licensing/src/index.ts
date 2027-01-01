import { handleStripeWebhook, handleTrial, type LicensingEnv } from "./handlers";

function corsHeadersFor(request: Request, env: LicensingEnv): Record<string, string> {
  const origin = request.headers.get("origin")?.trim() ?? "";
  const allowed = (env.ALLOWED_ORIGINS ?? "https://anchorcore.dev,https://www.anchorcore.dev")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);

  if (origin && allowed.some((a) => a.toLowerCase() === origin.toLowerCase())) {
    return {
      "Access-Control-Allow-Origin": origin,
      "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
      "Access-Control-Allow-Headers": "Content-Type",
      Vary: "Origin",
    };
  }
  return { Vary: "Origin" };
}

export async function routeRequest(
  request: Request,
  env: LicensingEnv,
  now: Date = new Date(),
): Promise<Response> {
  const url = new URL(request.url);
  const path = url.pathname.replace(/\/+$/, "");
  const cors = corsHeadersFor(request, env);

  if (request.method === "OPTIONS" && path.startsWith("/api/licensing")) {
    return new Response(null, { status: 204, headers: cors });
  }

  if (request.method === "GET" && path === "/api/licensing/health") {
    return new Response(JSON.stringify({ ok: true, service: "anchorcore-licensing" }), {
      status: 200,
      headers: { "Content-Type": "application/json", ...cors },
    });
  }

  if (request.method === "POST" && path === "/api/licensing/trial") {
    return handleTrial(request, env, cors, now);
  }

  if (request.method === "POST" && path === "/api/licensing/stripe-webhook") {
    return handleStripeWebhook(request, env, now);
  }

  return new Response(JSON.stringify({ error: "Not found" }), {
    status: 404,
    headers: { "Content-Type": "application/json", ...cors },
  });
}

export default {
  async fetch(request: Request, env: LicensingEnv): Promise<Response> {
    try {
      return await routeRequest(request, env);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      console.error(JSON.stringify({ event: "unhandled_error", error: msg }));
      return new Response(JSON.stringify({ error: "Internal server error" }), {
        status: 500,
        headers: { "Content-Type": "application/json" },
      });
    }
  },
} satisfies ExportedHandler<LicensingEnv>;
