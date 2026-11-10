import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Source } from "../../types";
import { SourceEditForm } from "./SourceForm";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;

const JIRA: Source = {
  id: 12,
  connector: "jira",
  name: "Tickets",
  enabled: true,
  label: "internal",
  last_synced_at: null,
  last_error: null,
  error_count: 0,
  created_at: "2026-11-02T00:00:00+00:00",
};

const STORED = { base_url: "https://acme.atlassian.net", email: "pm@acme.test", token: "***set***", project: "" };

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
}

/** fetch stub: `/csrf` hands out a token, `/sources/jira/projects` answers `projects`. */
function stubFetch(projects: Response) {
  const fetchMock = vi.fn((url: string) =>
    Promise.resolve(url === "/csrf" ? json({ csrf_token: "c" }) : projects.clone()),
  );
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

async function render(config: Record<string, string>) {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root!.render(<SourceEditForm source={JIRA} config={config} onSaved={() => {}} onCancel={() => {}} />);
  });
  return container;
}

async function loadProjects(c: HTMLElement) {
  const btn = [...c.querySelectorAll("button")].find((b) => b.textContent === "Load Jira projects");
  if (!btn) throw new Error("Load Jira projects button not found");
  expect(btn.disabled).toBe(false);
  await act(async () => {
    btn.click();
    await new Promise((r) => setTimeout(r, 5));
  });
}

function projectsCall(fetchMock: ReturnType<typeof stubFetch>) {
  const call = fetchMock.mock.calls.find((c) => c[0] === "/sources/jira/projects") as unknown as [string, RequestInit] | undefined;
  if (!call) throw new Error("no /sources/jira/projects call");
  return JSON.parse(call[1].body as string) as Record<string, unknown>;
}

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  root = null;
  container = null;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("Jira edit form: load projects (R50.12 follow-up)", () => {
  it("a masked token sends source_id, never the placeholder, and lists the projects", async () => {
    const fetchMock = stubFetch(json([{ key: "PM", name: "Product" }]));
    const c = await render(STORED);
    await loadProjects(c);
    const body = projectsCall(fetchMock);
    expect(body).toEqual({ base_url: STORED.base_url, email: STORED.email, source_id: 12 });
    expect(JSON.stringify(body)).not.toContain("***set***");
    expect(c.textContent).toContain("Product");
    expect(c.textContent).not.toContain("Re-enter API token");
  });

  it("a typed token is sent as typed, without source_id", async () => {
    const fetchMock = stubFetch(json([]));
    const c = await render({ ...STORED, token: "" });
    const tokenInput = c.querySelector('input[type="password"]') as HTMLInputElement;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!;
      setter.call(tokenInput, "new-token");
      tokenInput.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await loadProjects(c);
    expect(projectsCall(fetchMock)).toEqual({ base_url: STORED.base_url, email: STORED.email, token: "new-token" });
  });

  it("shows the server's refusal (e.g. a changed URL needs the token again)", async () => {
    stubFetch(json({ detail: "Re-enter the API token to use a different Jira URL" }, 422));
    const c = await render(STORED);
    await loadProjects(c);
    expect(c.textContent).toContain("Re-enter the API token to use a different Jira URL");
  });
});
