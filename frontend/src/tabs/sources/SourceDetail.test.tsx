import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../../api";
import type { Source } from "../../types";
import { SourceDetail } from "./SourceDetail";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;

function mkSource(label: Source["label"]): Source {
  return {
    id: 7,
    connector: "folder",
    name: "Engineering Docs",
    enabled: true,
    label,
    last_synced_at: "2026-01-01T00:00:00Z",
    last_error: null,
    error_count: 0,
    created_at: "2026-01-01T00:00:00Z",
    config: { path: "/docs" },
  };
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

async function renderDetail(source: Source) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <QueryClientProvider client={qc}>
        <SourceDetail source={source} activeJobs={[]} allJobs={[]} onChanged={() => {}} onBack={() => {}} />
      </QueryClientProvider>,
    );
  });
  await act(async () => {});
  return container;
}

describe("SourceDetail R51.13 (Sensitive toggle & document preview)", () => {
  it("toggles per-document Sensitive override on and off via api.setItemSensitive", async () => {
    vi.spyOn(api, "listItems").mockResolvedValue({
      items: [
        { id: 10, source_id: 7, title: "Payroll Policy", path: "hr/payroll.md", sensitive_override: null },
      ],
      total: 1,
    });
    const setSensitive = vi
      .spyOn(api, "setItemSensitive")
      .mockResolvedValueOnce({ id: 10, sensitive_override: true, effective_sensitive: true })
      .mockResolvedValueOnce({ id: 10, sensitive_override: null, effective_sensitive: false });

    const c = await renderDetail(mkSource("internal"));
    const toggle = c.querySelector('button[role="switch"]') as HTMLButtonElement;
    expect(toggle).toBeTruthy();
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    expect(toggle.textContent).toBe("Mark sensitive");

    await act(async () => {
      toggle.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    await act(async () => {});

    expect(setSensitive).toHaveBeenNthCalledWith(1, 10, true);
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    expect(toggle.textContent).toBe("Sensitive");

    await act(async () => {
      toggle.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    await act(async () => {});

    expect(setSensitive).toHaveBeenNthCalledWith(2, 10, null);
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    expect(toggle.textContent).toBe("Mark sensitive");
  });

  it("shows disabled Sensitive (from source) state when the parent source is sensitive", async () => {
    vi.spyOn(api, "listItems").mockResolvedValue({
      items: [
        { id: 11, source_id: 7, title: "HR Notes", path: "hr/notes.md", sensitive_override: null },
      ],
      total: 1,
    });
    vi.spyOn(api, "getSensitiveSharing").mockResolvedValue({
      embed: { id: "embed", label: "Embed", destination: "local", local: true, env: false, switch: false, allowed: true, stale_for: null },
      answer: { id: "answer", label: "Answer", destination: "local", local: true, env: false, switch: false, allowed: true, stale_for: null },
      agents: { id: "agents", label: "Agents", destination: "agents", local: false, env: false, switch: false, allowed: false, stale_for: null },
    });
    const setSensitive = vi.spyOn(api, "setItemSensitive");

    const c = await renderDetail(mkSource("sensitive"));
    const toggle = c.querySelector('button[role="switch"]') as HTMLButtonElement;
    expect(toggle).toBeTruthy();
    expect(toggle.disabled).toBe(true);
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    expect(toggle.textContent).toBe("Sensitive (from source)");

    await act(async () => {
      toggle.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    expect(setSensitive).not.toHaveBeenCalled();
  });

  it("opens the document preview drawer when clicking a document row", async () => {
    vi.spyOn(api, "listItems").mockResolvedValue({
      items: [
        { id: 12, source_id: 7, title: "Architecture", path: "docs/arch.md", sensitive_override: null },
      ],
      total: 1,
    });
    const getItem = vi.spyOn(api, "item").mockResolvedValue({
      id: 12,
      source_id: 7,
      title: "Architecture",
      path: "docs/arch.md",
      sensitive_override: null,
      content: "# Architecture\nLine two",
    });
    vi.spyOn(api, "sections").mockResolvedValue([]);

    const c = await renderDetail(mkSource("internal"));
    const docBtn = Array.from(c.querySelectorAll("button")).find((b) => b.textContent === "Architecture") as HTMLButtonElement;
    expect(docBtn).toBeTruthy();

    await act(async () => {
      docBtn.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    await act(async () => {});

    expect(getItem).toHaveBeenCalledWith(12);
    const dialog = c.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(dialog?.textContent).toContain("# Architecture");
    expect(dialog?.textContent).toContain("Line two");
  });
});
