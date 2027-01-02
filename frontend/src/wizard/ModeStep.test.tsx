import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../api";
import type { AppSettings, EmbedModelStatus, OnboardingState } from "../types";
import { ModeStep } from "./ModeStep";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;

const EMBED_STATUS: EmbedModelStatus = {
  model: "nomic-embed-text-v1.5",
  revision: "main",
  setting: "auto",
  active: "builtin",
  ready: true,
  dir: "/tmp/models",
  download_bytes: 0,
  backend: "cpu",
  progress: { phase: "ready", done_bytes: 0, total_bytes: 0, file: null, error: null },
};

const ONBOARDING: OnboardingState = {
  needs_wizard: true,
  sources_count: 0,
  ollama: { reachable: false, missing_models: [] },
  answer_ready: false,
  embed_ready: true,
} as unknown as OnboardingState;

const SETTINGS: AppSettings = {
  ollama_base_url: "http://localhost:11434",
  embed_model: "nomic-embed-text",
  embed_base_url: "",
  answer_model: "gpt-4o-mini",
  answer_base_url: "https://api.openai.com/v1",
  answer_timeout: "120",
  answer_reasoning_effort: "none",
  answer_api_key: "",
  embed_api_key: "",
  llm_mode: "model",
  embed_provider: "auto",
};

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

describe("ModeStep BYO cloud onboarding (R51.18)", () => {
  it("exposes the BYO cloud OpenAI-compatible option alongside Ollama and reveals endpoint fields on click", async () => {
    vi.spyOn(api, "embedModel").mockResolvedValue(EMBED_STATUS);
    vi.spyOn(api, "getSettings").mockResolvedValue(SETTINGS);
    const onMode = vi.fn();

    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);

    await act(async () => {
      root!.render(
        <ModeStep
          state={ONBOARDING}
          mode="model"
          embedModel="nomic-embed-text"
          onMode={onMode}
          recheck={async () => {}}
        />,
      );
    });
    await flush();

    expect(container.textContent).toContain("My AI agent");
    expect(container.textContent).toContain("A local model on this computer (Ollama)");
    expect(container.textContent).toContain("My own cloud AI (OpenAI-compatible)");

    const cloudRadio = Array.from(container.querySelectorAll('button[role="radio"]')).find((b) =>
      b.textContent?.includes("My own cloud AI"),
    ) as HTMLButtonElement;
    expect(cloudRadio).toBeTruthy();

    await act(async () => {
      cloudRadio.click();
    });
    await flush();

    expect(onMode).toHaveBeenCalledWith("model");
    expect(container.textContent).toContain("OpenAI-compatible answer endpoint");
    expect(container.textContent).toContain("Save & test");
  });
});
