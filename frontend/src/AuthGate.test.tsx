import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api, getAuthToken, onUnauthorized, setAuthToken } from "./api";
import { AuthGate } from "./AuthGate";
import { SESSION_ENDED, useAuth } from "./authState";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;

const settle = () =>
  act(async () => {
    await new Promise((r) => setTimeout(r, 5));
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

const empty401 = () => Promise.resolve(new Response(null, { status: 401 }));

type Route = (init?: RequestInit) => Promise<Response>;

/** fetch stub keyed by path; anything unlisted is a 200 `{}`. */
function stubServer(routes: Record<string, Route>) {
  const fetchMock = vi.fn((url: string, init?: RequestInit) => (routes[url] ?? (() => json(200, {})))(init));
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

function App() {
  const auth = useAuth();
  return <div data-testid="app">{auth ? `in as ${auth.email}` : "personal"}</div>;
}

function setInput(el: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  setter.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
}

async function fillAndSubmit(c: HTMLElement, email: string, password: string) {
  await act(async () => {
    setInput(c.querySelector('input[type="email"]') as HTMLInputElement, email);
    setInput(c.querySelector('input[type="password"]') as HTMLInputElement, password);
  });
  await act(async () => {
    (c.querySelector("form") as HTMLFormElement).requestSubmit();
  });
  await settle();
}

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  root = null;
  container = null;
  setAuthToken(null);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("api auth plumbing (R50.3)", () => {
  it("attaches the Bearer token once signed in, and nothing before", async () => {
    const fetchMock = stubServer({ "/health": () => json(200, { status: "ok" }) });
    await api.health();
    expect((fetchMock.mock.calls[0][1]?.headers as Record<string, string>).Authorization).toBeUndefined();
    setAuthToken("tok-1");
    await api.health();
    const headers = fetchMock.mock.calls[1][1]?.headers as Record<string, string>;
    expect(headers.Authorization).toBe("Bearer tok-1");
    expect(headers["X-Anchor-Client"]).toBe("ui");
    expect(localStorage.getItem("anchor-auth-token")).toBe("tok-1");
  });

  it("a 401 drops the token and tells the listeners; a wrong password does not", async () => {
    stubServer({ "/sources": empty401, "/auth/login": () => json(401, { detail: "Invalid credentials" }) });
    const heard = vi.fn();
    const off = onUnauthorized(heard);
    try {
      setAuthToken("stale");
      const { signIn } = await import("./api");
      await expect(signIn("a@b.co", "wrongpass")).rejects.toThrow("Invalid credentials");
      expect(heard).not.toHaveBeenCalled();
      expect(getAuthToken()).toBe("stale");
      await expect(api.listSources()).rejects.toThrow(/401/);
      expect(heard).toHaveBeenCalledTimes(1);
      expect(getAuthToken()).toBeNull();
      expect(localStorage.getItem("anchor-auth-token")).toBeNull();
    } finally {
      off();
    }
  });
});

describe("AuthGate (R50.3)", () => {
  it("auth off: renders the app as before, with no sign-in and no token calls", async () => {
    const fetchMock = stubServer({ "/auth/status": () => json(200, { enabled: false }) });
    const c = await render(
      <AuthGate>
        <App />
      </AuthGate>,
    );
    expect(c.querySelector('[data-testid="app"]')?.textContent).toBe("personal");
    expect(c.querySelector("form")).toBeNull();
    expect(fetchMock.mock.calls.map((call) => call[0])).toEqual(["/auth/status"]);
  });

  it("an unreachable status check falls back to the app (personal behaviour)", async () => {
    stubServer({ "/auth/status": () => Promise.reject(new TypeError("Failed to fetch")) });
    const c = await render(
      <AuthGate>
        <App />
      </AuthGate>,
    );
    expect(c.querySelector('[data-testid="app"]')).not.toBeNull();
  });

  it("auth on without a token: sign-in screen, and signing in shows the app", async () => {
    stubServer({
      "/auth/status": () => json(200, { enabled: true }),
      "/auth/login": () => json(200, { access_token: "fresh", token_type: "bearer", user: { id: 1, email: "ops@example.com" } }),
    });
    const c = await render(
      <AuthGate>
        <App />
      </AuthGate>,
    );
    expect(c.querySelector('[data-testid="app"]')).toBeNull();
    expect(c.textContent).toContain("Sign in to AnchorCore");
    await fillAndSubmit(c, "ops@example.com", "longenough");
    expect(c.querySelector('[data-testid="app"]')?.textContent).toBe("in as ops@example.com");
    expect(getAuthToken()).toBe("fresh");
  });

  it("first-account toggle surfaces the server's 403 text plainly", async () => {
    const detail = "Signup is closed: this instance already has an account. Sign in instead.";
    stubServer({
      "/auth/status": () => json(200, { enabled: true }),
      "/csrf": () => json(200, { csrf_token: "c" }),
      "/auth/signup": () => json(403, { detail }),
    });
    const c = await render(
      <AuthGate>
        <App />
      </AuthGate>,
    );
    const toggle = Array.from(c.querySelectorAll("button")).find((b) => b.textContent?.includes("Create the first account"))!;
    await act(async () => toggle.click());
    expect(c.querySelector("h1")?.textContent).toBe("Create the first account");
    await fillAndSubmit(c, "second@example.com", "longenough");
    expect(c.querySelector('[role="alert"]')?.textContent).toBe(detail);
    expect(c.querySelector('[data-testid="app"]')).toBeNull();
  });

  it("a stored token is checked; a later 401 returns to sign-in without a reload", async () => {
    let meStatus = 200;
    stubServer({
      "/auth/status": () => json(200, { enabled: true }),
      "/auth/me": () => (meStatus === 200 ? json(200, { id: 1, email: "ops@example.com" }) : empty401()),
      "/sources": empty401,
    });
    setAuthToken("kept");
    const onSignedOut = vi.fn();
    const c = await render(
      <AuthGate onSignedOut={onSignedOut}>
        <App />
      </AuthGate>,
    );
    expect(c.querySelector('[data-testid="app"]')?.textContent).toBe("in as ops@example.com");
    meStatus = 401;
    await act(async () => {
      await api.listSources().catch(() => {});
    });
    await settle();
    expect(c.querySelector('[data-testid="app"]')).toBeNull();
    expect(c.textContent).toContain(SESSION_ENDED);
    expect(getAuthToken()).toBeNull();
    expect(onSignedOut).toHaveBeenCalled();
  });

  it("an expired stored token goes straight to sign-in", async () => {
    stubServer({ "/auth/status": () => json(200, { enabled: true }), "/auth/me": empty401 });
    setAuthToken("expired");
    const c = await render(
      <AuthGate>
        <App />
      </AuthGate>,
    );
    expect(c.querySelector("form")).not.toBeNull();
    expect(getAuthToken()).toBeNull();
  });
});
