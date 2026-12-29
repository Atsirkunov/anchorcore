import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../../api";
import { ProjectsContext } from "../../useProjects";
import type { ApiToken, CreatedApiToken, Project } from "../../types";
import { ApiTokensCard } from "./ApiTokensCard";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const PROJECTS: Project[] = [
  { id: 7, name: "Payments", is_default: false, created_at: "2026-01-01T00:00:00Z", source_ids: [1] },
];

const EXISTING_TOKEN: ApiToken = {
  id: 1,
  name: "CI Bot",
  token_prefix: "ac_tok_old123",
  project_id: 7,
  public_only: false,
  revoked_at: null,
  last_used_at: null,
  created_at: "2026-06-01T00:00:00Z",
};

const CREATED_TOKEN: CreatedApiToken = {
  id: 2,
  name: "Alex laptop",
  token_prefix: "ac_tok_new999",
  token: "ac_tok_new999_secret_plaintext_value",
  project_id: 7,
  public_only: true,
  revoked_at: null,
  last_used_at: null,
  created_at: "2026-06-02T00:00:00Z",
};

let root: Root | null = null;
let container: HTMLDivElement | null = null;

async function renderCard(authEnabled?: boolean) {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <ProjectsContext.Provider value={{ projects: PROJECTS, refreshProjects: () => {} }}>
        <ApiTokensCard authEnabled={authEnabled} />
      </ProjectsContext.Provider>
    );
  });
  await act(async () => {});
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

function setNativeValue(el: HTMLInputElement | HTMLSelectElement, value: string) {
  const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, "value")!.set!;
  setter.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

describe("ApiTokensCard (R51.15)", () => {
  it("stays hidden when auth is disabled", async () => {
    const listSpy = vi.spyOn(api, "listApiTokens").mockResolvedValue([]);
    const statusSpy = vi.spyOn(api, "authStatus").mockResolvedValue({ enabled: false });

    const host = await renderCard();
    expect(statusSpy).toHaveBeenCalledTimes(1);
    expect(listSpy).not.toHaveBeenCalled();
    expect(host.innerHTML).toBe("");
  });

  it("stays hidden when authEnabled prop is false", async () => {
    const listSpy = vi.spyOn(api, "listApiTokens").mockResolvedValue([]);
    const host = await renderCard(false);
    expect(listSpy).not.toHaveBeenCalled();
    expect(host.innerHTML).toBe("");
  });

  it("creates a token and displays the plaintext token once with Copy", async () => {
    vi.spyOn(api, "listApiTokens").mockResolvedValue([EXISTING_TOKEN]);
    const createSpy = vi.spyOn(api, "createApiToken").mockResolvedValue(CREATED_TOKEN);
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    const host = await renderCard(true);
    expect(host.textContent).toContain("CI Bot");
    expect(host.textContent).toContain("ac_tok_old123");
    expect(host.textContent).toContain("Payments");

    const nameInput = host.querySelector<HTMLInputElement>('input[aria-label="Token name"]')!;
    const projectSelect = host.querySelector<HTMLSelectElement>('select[aria-label="Project scope"]')!;
    const publicCheckbox = host.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    const form = host.querySelector("form")!;

    await act(async () => {
      setNativeValue(nameInput, "Alex laptop");
      setNativeValue(projectSelect, "7");
      publicCheckbox.click();
    });

    await act(async () => {
      form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await act(async () => {});

    expect(createSpy).toHaveBeenCalledWith({
      name: "Alex laptop",
      project_id: 7,
      public_only: true,
    });
    expect(host.textContent).toContain("ac_tok_new999_secret_plaintext_value");
    expect(host.textContent).toContain("shown once");

    const copyBtn = Array.from(host.querySelectorAll("button")).find((b) => b.textContent === "Copy")!;
    await act(async () => {
      copyBtn.click();
    });
    expect(writeText).toHaveBeenCalledWith("ac_tok_new999_secret_plaintext_value");
  });

  it("revokes an existing token via api.revokeApiToken", async () => {
    vi.spyOn(api, "listApiTokens").mockResolvedValue([EXISTING_TOKEN]);
    const revokeSpy = vi.spyOn(api, "revokeApiToken").mockResolvedValue({ revoked: true });

    const host = await renderCard(true);
    const revokeBtn = Array.from(host.querySelectorAll("button")).find((b) => b.textContent === "Revoke")!;
    await act(async () => {
      revokeBtn.click();
    });
    await act(async () => {});

    expect(revokeSpy).toHaveBeenCalledWith(1);
    expect(host.textContent).toContain("Revoked");
  });
});
