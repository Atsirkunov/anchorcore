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

const GDRIVE: Source = {
  id: 21,
  connector: "gdrive",
  name: "Team Drive",
  enabled: true,
  label: "internal",
  last_synced_at: null,
  last_error: null,
  error_count: 0,
  created_at: "2026-11-02T00:00:00+00:00",
};

describe("Google Drive edit form: OAuth refresh fields (R43.14)", () => {
  it("strips masked OAuth refresh placeholders when saving", async () => {
    const fetchMock = stubFetch(json(GDRIVE));
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    await act(async () => {
      root!.render(
        <SourceEditForm
          source={GDRIVE}
          config={{
            folder_id: "fld-1",
            token: "***set***",
            client_id: "***set***",
            client_secret: "***set***",
            refresh_token: "***set***",
          }}
          onSaved={() => {}}
          onCancel={() => {}}
        />,
      );
    });
    const saveBtn = [...container.querySelectorAll("button")].find((b) => b.textContent === "Save");
    if (!saveBtn) throw new Error("Save button not found");
    await act(async () => {
      saveBtn.click();
      await new Promise((r) => setTimeout(r, 5));
    });
    const call = fetchMock.mock.calls.find((c) => c[0] === "/sources/21") as unknown as [string, RequestInit] | undefined;
    if (!call) throw new Error("no /sources/21 update call");
    const body = JSON.parse(call[1].body as string) as { config: Record<string, string> };
    expect(body.config).toEqual({ folder_id: "fld-1" });
    expect(JSON.stringify(body)).not.toContain("***set***");
  });

  it("reveals optional OAuth refresh fields and sends typed values", async () => {
    const fetchMock = stubFetch(json(GDRIVE));
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    await act(async () => {
      root!.render(<SourceEditForm source={GDRIVE} config={{ folder_id: "fld-2" }} onSaved={() => {}} onCancel={() => {}} />);
    });
    const toggle = [...container.querySelectorAll("button")].find((b) => b.textContent?.includes("OAuth auto-refresh"));
    if (!toggle) throw new Error("OAuth toggle button not found");
    await act(async () => {
      toggle.click();
    });
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!;
    const setByPlaceholder = async (needle: string, val: string) => {
      const el = [...container!.querySelectorAll("input")].find((i) => i.placeholder.includes(needle)) as HTMLInputElement | undefined;
      if (!el) throw new Error(`input matching ${needle} not found`);
      await act(async () => {
        setter.call(el, val);
        el.dispatchEvent(new Event("input", { bubbles: true }));
      });
    };
    await setByPlaceholder("OAuth client ID", "cid-abc");
    await setByPlaceholder("OAuth client secret", "csec-xyz");
    await setByPlaceholder("OAuth refresh token", "rt-999");
    const saveBtn = [...container.querySelectorAll("button")].find((b) => b.textContent === "Save");
    if (!saveBtn) throw new Error("Save button not found");
    await act(async () => {
      saveBtn.click();
      await new Promise((r) => setTimeout(r, 5));
    });
    const call = fetchMock.mock.calls.find((c) => c[0] === "/sources/21") as unknown as [string, RequestInit] | undefined;
    if (!call) throw new Error("no /sources/21 update call");
    const body = JSON.parse(call[1].body as string) as { config: Record<string, string> };
    expect(body.config).toEqual({
      folder_id: "fld-2",
      token: "",
      client_id: "cid-abc",
      client_secret: "csec-xyz",
      refresh_token: "rt-999",
    });
  });
});

describe("GitHub edit form & per-source poll override (R52.2a + R52.4)", () => {
  it("strips masked GitHub PAT placeholder and sends poll_minutes override", async () => {
    const GH: Source = {
      id: 33,
      connector: "github",
      name: "Core Repo",
      enabled: true,
      label: "internal",
      last_synced_at: null,
      last_error: null,
      error_count: 0,
      created_at: "2027-01-02T00:00:00+00:00",
    };
    const fetchMock = stubFetch(json(GH));
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    await act(async () => {
      root!.render(
        <SourceEditForm
          source={GH}
          config={{ token: "***set***", repos: "acme/api", include: "issues,prs,docs" }}
          onSaved={() => {}}
          onCancel={() => {}}
        />,
      );
    });
    const pollInput = container.querySelector('input[aria-label="Auto-sync interval override"]') as HTMLInputElement;
    expect(pollInput).toBeTruthy();
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!;
      setter.call(pollInput, "10");
      pollInput.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const saveBtn = [...container.querySelectorAll("button")].find((b) => b.textContent === "Save") as HTMLButtonElement;
    await act(async () => {
      saveBtn.click();
      await new Promise((r) => setTimeout(r, 5));
    });
    const call = fetchMock.mock.calls.find((c) => c[0] === "/sources/33") as unknown as [string, RequestInit] | undefined;
    expect(call).toBeTruthy();
    const body = JSON.parse(call![1].body as string) as { config: Record<string, string> };
    expect(body.config.repos).toBe("acme/api");
    expect(body.config.poll_minutes).toBe("10");
    expect(body.config.token).toBeUndefined();
    expect(JSON.stringify(body)).not.toContain("***set***");
  });

  it("strips masked tokens on Notion, Confluence, and Slack edit forms (R52.2b + R52.2c)", async () => {
    for (const [id, connector, cfg] of [
      [34, "notion", { token: "***set***", root_ids: "db-1" }],
      [35, "confluence", { base_url: "https://acme.atlassian.net/wiki", email: "ops@acme.dev", token: "***set***", spaces: "ENG" }],
      [36, "slack", { token: "***set***", channels: "deploys", export_path: "" }],
    ] as [number, string, Record<string, string>][]) {
      const src: Source = {
        id,
        connector,
        name: `Test ${connector}`,
        enabled: true,
        label: "internal",
        last_synced_at: null,
        last_error: null,
        error_count: 0,
        created_at: "2027-01-02T00:00:00+00:00",
      };
      const fetchMock = stubFetch(json(src));
      container = document.createElement("div");
      document.body.appendChild(container);
      root = createRoot(container);
      await act(async () => {
        root!.render(<SourceEditForm source={src} config={cfg} onSaved={() => {}} onCancel={() => {}} />);
      });
      const saveBtn = [...container.querySelectorAll("button")].find((b) => b.textContent === "Save") as HTMLButtonElement;
      await act(async () => {
        saveBtn.click();
        await new Promise((r) => setTimeout(r, 5));
      });
      const call = fetchMock.mock.calls.find((c) => c[0] === `/sources/${id}`) as unknown as [string, RequestInit] | undefined;
      expect(call).toBeTruthy();
      expect(call![1].body as string).not.toContain("***set***");
      await act(async () => {
        root!.unmount();
      });
      container.remove();
      root = null;
      container = null;
    }
  });
});
