import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AuthContext, type AuthInfo } from "./authState";
import { TeamLicenseGate } from "./TeamLicenseGate";
import { StatusSection } from "./tabs/settings/StatusSection";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;

const settle = () =>
  act(async () => {
    await new Promise((r) => setTimeout(r, 15));
  });

async function render(node: ReactNode) {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root!.render(node);
  });
  await settle();
  return container;
}

function json(status: number, body: unknown) {
  return Promise.resolve(new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } }));
}

type Route = (init?: RequestInit) => Promise<Response>;

function stubServer(routes: Record<string, Route>) {
  const fetchMock = vi.fn((url: string, init?: RequestInit) => {
    const exact = routes[url];
    if (exact) return exact(init);
    if (url.startsWith("/system/errors?")) return json(200, []);
    if (url.startsWith("/sources/jobs")) return json(200, []);
    return json(200, {});
  });
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

function setTextarea(el: HTMLTextAreaElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  setter.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
}

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  root = null;
  container = null;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("TeamLicenseGate", () => {
  it("passes Personal edition straight through with zero license UI", async () => {
    stubServer({
      "/system/license": () => json(200, { edition: "personal", license: null, license_required: false }),
    });
    const c = await render(
      <TeamLicenseGate>
        <div data-testid="app">personal-app</div>
      </TeamLicenseGate>,
    );
    expect(c.textContent).toContain("personal-app");
    expect(c.textContent).not.toContain("Activate AnchorCore Team");
  });

  it("fails open when /system/license is unavailable so Personal never blocks", async () => {
    stubServer({
      "/system/license": () => json(404, { detail: "not found" }),
    });
    const c = await render(
      <TeamLicenseGate>
        <div data-testid="app">fallback-app</div>
      </TeamLicenseGate>,
    );
    expect(c.textContent).toContain("fallback-app");
  });

  it("gates unlicensed Team edition and unlocks immediately after admin pastes a key", async () => {
    let activated = false;
    stubServer({
      "/csrf": () => json(200, { csrf_token: "tok" }),
      "/system/license": (init) => {
        if (init?.method === "PUT") {
          activated = true;
          return json(200, {
            edition: "team",
            license_required: false,
            license: { status: "ok", org: "Acme Corp", maintenance_until: "2027-12-31", trial: false, message: "ok", license_required: false },
          });
        }
        return json(200, {
          edition: "team",
          license_required: !activated,
          license: { status: "missing", org: null, maintenance_until: null, trial: false, message: "no license provided", license_required: true },
        });
      },
    });

    const adminAuth: AuthInfo = { email: "admin@acme.test", role: "admin", signOut: vi.fn() };
    const c = await render(
      <AuthContext.Provider value={adminAuth}>
        <TeamLicenseGate>
          <div data-testid="app">team-workspace</div>
        </TeamLicenseGate>
      </AuthContext.Provider>,
    );
    expect(c.textContent).toContain("Activate AnchorCore Team");
    expect(c.textContent).not.toContain("team-workspace");

    await act(async () => {
      setTextarea(c.querySelector("textarea") as HTMLTextAreaElement, '{"payload":{"edition":"team"},"signature":"sig"}');
    });
    await act(async () => {
      (c.querySelector("form") as HTMLFormElement).requestSubmit();
    });
    await settle();

    expect(c.textContent).toContain("team-workspace");
  });

  it("shows trial-expired messaging and hides paste form for non-admin members", async () => {
    stubServer({
      "/system/license": () =>
        json(200, {
          edition: "team",
          license_required: true,
          license: {
            status: "trial_expired",
            org: "Eval Org",
            maintenance_until: "2026-12-15",
            trial: true,
            message: "trial expired",
            license_required: true,
          },
        }),
    });
    const memberAuth: AuthInfo = { email: "member@acme.test", role: "member", signOut: vi.fn() };
    const c = await render(
      <AuthContext.Provider value={memberAuth}>
        <TeamLicenseGate>
          <div>workspace</div>
        </TeamLicenseGate>
      </AuthContext.Provider>,
    );
    expect(c.textContent).toContain("Team trial expired");
    expect(c.textContent).toContain("Eval Org");
    expect(c.textContent).toContain("Ask an administrator");
    expect(c.querySelector("textarea")).toBeNull();
  });
});

describe("StatusSection Edition card", () => {
  const baseStatus = {
    version: "1.8.1",
    ollama: { reachable: false, base_url: "http://localhost:11434", embed_model: "nomic-embed-text", missing_models: [] },
    extraction: { mode: "rules" as const },
    embedder: { provider: "local" as const, base_url: "http://localhost:11434", model: "nomic-embed-text" },
    answer: { provider: "ollama", model: "llama3.2", base_url: "http://localhost:11434" },
    answer_ready: true,
    pending_embeddings: 0,
    failing_sources: [],
  };

  it("renders a discreet key-free Edition card in Personal mode", async () => {
    stubServer({
      "/system/status": () => json(200, { ...baseStatus, edition: "personal", license: null }),
      "/system/logs": () => json(200, []),
      "/sources": () => json(200, []),
      "/sources/jobs?limit=50": () => json(200, []),
      "/system/errors/summary": () => json(200, { levels: { error: 0, warning: 0, info: 0 }, components: [], sources: [], dismissed: 0 }),
      "/system/errors?group=true&levels=error%2Cwarning": () => json(200, []),
    });
    const qc = new QueryClient();
    const c = await render(
      <QueryClientProvider client={qc}>
        <StatusSection />
      </QueryClientProvider>,
    );
    expect(c.textContent).toContain("Personal · Free for personal use & 30-day work evaluation");
    expect(c.textContent).toContain("Pro Solo & Team plans");
    expect(c.textContent).not.toContain("Replace / renew license");
  });

  it("renders Team license metadata and Replace / renew control in Team mode", async () => {
    stubServer({
      "/system/status": () =>
        json(200, {
          ...baseStatus,
          edition: "team",
          license: {
            status: "ok",
            org: "Acme Corp",
            maintenance_until: "2027-12-31",
            trial: false,
            message: "licensed to Acme Corp until 2027-12-31",
            license_required: false,
          },
        }),
      "/system/logs": () => json(200, []),
      "/sources": () => json(200, []),
      "/sources/jobs?limit=50": () => json(200, []),
      "/system/errors/summary": () => json(200, { levels: { error: 0, warning: 0, info: 0 }, components: [], sources: [], dismissed: 0 }),
      "/system/errors?group=true&levels=error%2Cwarning": () => json(200, []),
    });
    const qc = new QueryClient();
    const c = await render(
      <QueryClientProvider client={qc}>
        <StatusSection />
      </QueryClientProvider>,
    );
    expect(c.textContent).toContain("Team · Acme Corp");
    expect(c.textContent).toContain("Updates & support until:");
    expect(c.textContent).toContain("2027-12-31");
    expect(c.textContent).toContain("Replace / renew license");
  });
});
