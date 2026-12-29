import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api, type AskStreamHandlers } from "../api";
import type { Citation, Source } from "../types";
import { AskTab } from "./AskTab";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;

function mkCitation(overrides: Partial<Citation> = {}): Citation {
  return {
    entity_id: 0,
    item_id: 1,
    kind: "document",
    summary: "Refund policy summary",
    source_ref: "docs/refunds.md",
    path: "docs/refunds.md",
    tags: [],
    score: 0.9,
    snippet: "Refunds are issued within 14 days.",
    doc_type: "markdown",
    env: "live",
    conflicts_with: [],
    content: "Refunds are issued within 14 days.",
    item_title: "Refund Policy",
    content_truncated: false,
    line_start: 1,
    line_end: 5,
    ...overrides,
  };
}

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
  sessionStorage.clear();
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

describe("AskTab SSE streaming and sessionStorage persistence (R51.18)", () => {
  it("renders citations on meta before deltas arrive, then appends deltas and persists turns", async () => {
    vi.spyOn(api, "listSources").mockResolvedValue([mkFolderSource("/tmp/docs")]);
    vi.spyOn(api, "listItems").mockResolvedValue({ items: [], total: 2 });
    vi.spyOn(api, "listDecisions").mockResolvedValue({ decisions: [], total: 0, blocked: 0, refusal: null });
    vi.spyOn(api, "listActions").mockResolvedValue({ actions: [], total: 0, blocked: 0, refusal: null });

    let capturedHandlers: AskStreamHandlers | undefined;
    let resolveStream!: () => void;
    vi.spyOn(api, "askStream").mockImplementation((_q, _h, _p, _s, _pub, handlers) => {
      capturedHandlers = handlers;
      return new Promise<void>((resolve) => {
        resolveStream = resolve;
      });
    });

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

    const input = container.querySelector("input") as HTMLInputElement;
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    await act(async () => {
      setter?.call(input, "What is the refund policy?");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const askBtn = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === "Ask")!;
    await act(async () => {
      askBtn.click();
    });

    // Phase 1: meta arrives — citations render immediately before any delta
    await act(async () => {
      capturedHandlers?.onMeta?.({
        citations: [mkCitation()],
        retrieval: "hybrid",
        mode: "streaming",
        refusal: null,
        warning: null,
      });
    });
    expect(container.textContent).toContain("docs/refunds.md");
    expect(container.textContent).not.toContain("Refunds take 14 days");

    // Phase 2: deltas arrive progressively
    await act(async () => {
      capturedHandlers?.onDelta?.("Refunds take ");
    });
    expect(container.textContent).toContain("Refunds take");

    await act(async () => {
      capturedHandlers?.onDelta?.("14 days [S1].");
      capturedHandlers?.onDone?.({
        answer: "Refunds take 14 days [S1].",
        mode: "composed",
        warning: null,
      });
      resolveStream();
    });
    await flush();

    expect(container.textContent).toContain("Refunds take 14 days");
    const saved = JSON.parse(sessionStorage.getItem("anchor-ask-turns") ?? "[]");
    expect(saved).toHaveLength(2);
    expect(saved[1].content).toBe("Refunds take 14 days [S1].");
  });

  it("restores saved turns from sessionStorage and clears them on Clear context", async () => {
    sessionStorage.setItem(
      "anchor-ask-turns",
      JSON.stringify([
        { role: "user", content: "Saved question?" },
        { role: "assistant", content: "Saved answer.", citations: [mkCitation()], mode: "composed", retrieval: "hybrid", warning: null },
      ]),
    );
    vi.spyOn(api, "listSources").mockResolvedValue([mkFolderSource("/tmp/docs")]);
    vi.spyOn(api, "listItems").mockResolvedValue({ items: [], total: 1 });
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

    expect(container.textContent).toContain("Saved question?");
    expect(container.textContent).toContain("Saved answer.");

    const clearBtn = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === "Clear context")!;
    await act(async () => {
      clearBtn.click();
    });
    await flush();

    expect(container.textContent).not.toContain("Saved question?");
    expect(sessionStorage.getItem("anchor-ask-turns")).toBeNull();
  });
});
