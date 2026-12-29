import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../api";
import type { Source } from "../types";
import { AskTab } from "./AskTab";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;

function mkFolderSource(path: string): Source {
  return {
    id: 1,
    connector: "folder",
    name: "Sample",
    enabled: true,
    label: "internal",
    config: { path },
    last_synced_at: "2026-12-01T10:00:00+00:00",
    last_error: null,
    error_count: 0,
    created_at: "2026-12-01T10:00:00+00:00",
  };
}

async function flush(ticks = 6) {
  for (let i = 0; i < ticks; i++) {
    await act(async () => {
      await new Promise((r) => setTimeout(r, 5));
    });
  }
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

describe("AskTab sources refresh (R51.6)", () => {
  it("refreshes sourceCount and roots when the sources query is invalidated", async () => {
    const listSources = vi
      .spyOn(api, "listSources")
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([mkFolderSource("/tmp/data/sample")]);
    vi.spyOn(api, "listItems").mockResolvedValue({ items: [], total: 8 });
    vi.spyOn(api, "listDecisions").mockResolvedValue({ decisions: [], total: 0, blocked: 0, refusal: null });
    vi.spyOn(api, "listActions").mockResolvedValue({ actions: [], total: 0, blocked: 0, refusal: null });

    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);

    await act(async () => {
      root!.render(
        <QueryClientProvider client={queryClient}>
          <AskTab />
        </QueryClientProvider>,
      );
    });
    await flush();

    expect(listSources).toHaveBeenCalledTimes(1);
    expect(container.textContent).toContain("No sources connected yet.");

    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: ["sources"] });
    });
    await flush();

    expect(listSources).toHaveBeenCalledTimes(2);
    expect(container.textContent).not.toContain("No sources connected yet.");
    expect(container.textContent).toContain("8 documents");
  });
});
