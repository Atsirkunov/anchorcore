import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../../api";
import type { AppSettings } from "../../types";
import { SettingsForm } from "./SettingsForm";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;

function mkSettings(overrides: Partial<AppSettings> = {}): AppSettings {
  return {
    ollama_base_url: "http://localhost:11434",
    embed_model: "nomic-embed-text",
    embed_base_url: "",
    answer_model: "llama3.2:3b",
    answer_base_url: "http://localhost:11434/v1",
    answer_timeout: "120",
    answer_reasoning_effort: "none",
    answer_api_key: "",
    embed_api_key: "",
    llm_mode: "agent",
    embed_provider: "auto",
    ...overrides,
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

describe("SettingsForm Answers section (R51.18)", () => {
  it("hides the Answer model card in agent mode and shows it when switched to local mode", async () => {
    vi.spyOn(api, "getSettings").mockResolvedValue(mkSettings({ llm_mode: "agent" }));

    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);

    await act(async () => {
      root!.render(<SettingsForm section="answers" />);
    });
    await flush();

    expect(container.textContent).toContain("Agent mode active");
    expect(container.textContent).not.toContain("Answer model (Q&A)");

    const select = container.querySelector("select") as HTMLSelectElement;
    await act(async () => {
      select.value = "local";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush();

    expect(container.textContent).toContain("Answer model (Q&A)");
    expect(container.textContent).not.toContain("Agent mode active");
  });
});
