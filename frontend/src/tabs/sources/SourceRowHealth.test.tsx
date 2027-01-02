import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../../api";
import type { Job, Source } from "../../types";
import { SourceRow } from "./SourceRow";
import { docCountLabel, sourceHealth } from "./sourceHealth";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;

function mkSource(over: Partial<Source> = {}): Source {
  return {
    id: 7,
    connector: "folder",
    name: "Team docs",
    enabled: true,
    label: "internal",
    last_synced_at: "2026-11-09T10:00:00+00:00",
    last_error: null,
    error_count: 0,
    created_at: "2026-11-01T00:00:00+00:00",
    ...over,
  };
}

function mkJob(kind: Job["kind"], status: Job["status"]): Job {
  return { id: 1, source_id: 7, kind, status, total: 0, processed: 0, result: {}, error: null, created_at: "2026-11-10 10:00:00", started_at: null, finished_at: null };
}

async function renderRow(source: Source, jobs: Job[] = [], config: Record<string, string> = { path: "/tmp/docs" }) {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <QueryClientProvider client={new QueryClient()}>
        <SourceRow source={source} config={config} jobs={jobs} onChanged={() => {}} />
      </QueryClientProvider>,
    );
  });
  for (let i = 0; i < 20 && !container.textContent?.includes("document"); i++) {
    await act(async () => {
      await new Promise((r) => setTimeout(r, 5));
    });
  }
  return container;
}

afterEach(async () => {
  vi.restoreAllMocks();
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  container?.remove();
  container = null;
});

describe("source health (R50.39)", () => {
  it("names one state per source, busiest first", () => {
    expect(sourceHealth(mkSource(), []).label).toBe("Healthy");
    expect(sourceHealth(mkSource({ last_synced_at: null }), []).label).toBe("Not synced yet");
    expect(sourceHealth(mkSource({ enabled: false }), []).label).toBe("Paused");
    expect(sourceHealth(mkSource({ error_count: 3 }), []).label).toBe("Sync failing");
    expect(sourceHealth(mkSource({ error_count: 3 }), [mkJob("sync", "running")]).label).toBe("Syncing");
    expect(sourceHealth(mkSource(), [mkJob("embed", "running")]).label).toBe("Embedding");
    expect(sourceHealth(mkSource(), [mkJob("sync", "pending")]).label).toBe("Queued");
  });

  it("counts documents in plain words", () => {
    expect(docCountLabel(undefined)).toBeNull();
    expect(docCountLabel(1)).toBe("1 document");
    expect(docCountLabel(42)).toBe("42 documents");
  });
});

describe("Library row (R50.39)", () => {
  it("shows the document count and health", async () => {
    const spy = vi.spyOn(api, "listItems").mockResolvedValue({ items: [], total: 42 });
    const host = await renderRow(mkSource());
    expect(spy).toHaveBeenCalledWith({ source_id: 7, limit: 1 });
    expect(host.textContent).toContain("42 documents");
    expect(host.textContent).toContain("Healthy");
  });

  it("shows a failing source as failing", async () => {
    vi.spyOn(api, "listItems").mockResolvedValue({ items: [], total: 0 });
    const host = await renderRow(mkSource({ error_count: 2, last_error: "boom" }));
    expect(host.textContent).toContain("Sync failing");
  });

  it("keeps Delete out of the Edit / Sync button cluster", async () => {
    vi.spyOn(api, "listItems").mockResolvedValue({ items: [], total: 3 });
    const host = await renderRow(mkSource());
    const buttons = [...host.querySelectorAll("button")];
    const del = buttons.find((b) => b.textContent?.startsWith("Delete"));
    const sync = buttons.find((b) => b.textContent === "Sync now");
    expect(del).toBeTruthy();
    expect(sync).toBeTruthy();
    expect(del!.parentElement).not.toBe(sync!.parentElement);
  });
});

describe("SourceRow configSummary (R51.6)", () => {
  it("formats linear sources without falling back to Jira", async () => {
    vi.spyOn(api, "listItems").mockResolvedValue({ items: [], total: 2 });
    const withTeam = await renderRow(mkSource({ connector: "linear", name: "Eng Linear" }), [], { team: "ENG,PM" });
    expect(withTeam.textContent).toContain("Linear: ENG,PM");
    expect(withTeam.textContent).not.toContain("Jira source");

    await act(async () => {
      root!.unmount();
    });
    container?.remove();
    root = null;
    container = null;

    const empty = await renderRow(mkSource({ connector: "linear", name: "Eng Linear" }), [], {});
    expect(empty.textContent).toContain("Linear source");
    expect(empty.textContent).not.toContain("Jira source");
  });

  it("formats miro sources without falling back to Jira", async () => {
    vi.spyOn(api, "listItems").mockResolvedValue({ items: [], total: 4 });
    const withBoards = await renderRow(mkSource({ connector: "miro", name: "Product Boards" }), [], {
      boards: "uXjV1,uXjV2",
      team_id: "t42",
    });
    expect(withBoards.textContent).toContain("Miro: boards: uXjV1,uXjV2 · team: t42");
    expect(withBoards.textContent).not.toContain("Jira source");

    await act(async () => {
      root!.unmount();
    });
    container?.remove();
    root = null;
    container = null;

    const empty = await renderRow(mkSource({ connector: "miro", name: "Product Boards" }), [], {});
    expect(empty.textContent).toContain("Miro source");
    expect(empty.textContent).not.toContain("Jira source");
  });

  it("formats github sources with repos and orgs (R52.2a)", async () => {
    vi.spyOn(api, "listItems").mockResolvedValue({ items: [], total: 12 });
    const withRepos = await renderRow(mkSource({ connector: "github", name: "Eng GitHub" }), [], {
      repos: "acme/api,acme/docs",
      orgs: "acme",
    });
    expect(withRepos.textContent).toContain("GitHub: acme/api,acme/docs · org: acme");
    expect(withRepos.textContent).not.toContain("Jira source");
  });

  it("formats notion, confluence, and slack sources (R52.2b + R52.2c)", async () => {
    vi.spyOn(api, "listItems").mockResolvedValue({ items: [], total: 8 });
    const nRow = await renderRow(mkSource({ connector: "notion", name: "Wiki" }), [], {});
    expect(nRow.textContent).toContain("Notion workspace");

    const cRow = await renderRow(mkSource({ connector: "confluence", name: "Runbooks" }), [], {
      base_url: "https://acme.atlassian.net/wiki",
      spaces: "OPS,ENG",
    });
    expect(cRow.textContent).toContain("Confluence: https://acme.atlassian.net/wiki · OPS,ENG");

    const sRow = await renderRow(mkSource({ connector: "slack", name: "Slack Deploys" }), [], {
      channels: "deploys,arch",
    });
    expect(sRow.textContent).toContain("Slack: #deploys,arch");
  });
});
