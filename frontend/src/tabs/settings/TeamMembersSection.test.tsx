// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../../api";
import { TeamMembersSection } from "./TeamMembersSection";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;

afterEach(async () => {
  if (root) {
    await act(async () => root!.unmount());
    root = null;
  }
  container?.remove();
  container = null;
  vi.restoreAllMocks();
});

const flush = () => act(async () => { await new Promise((r) => setTimeout(r, 0)); });

describe("TeamMembersSection (R53.1)", () => {
  it("lists teammates, deactivates a member, and issues a one-time reset code", async () => {
    vi.spyOn(api, "listUsers").mockResolvedValue([
      { id: 1, email: "admin@acme.dev", role: "admin", active: true, disabled_at: null, created_at: "2027-01-01", active_tokens: 0 },
      { id: 2, email: "dev@acme.dev", role: "member", active: true, disabled_at: null, created_at: "2027-01-02", active_tokens: 2 },
    ]);
    vi.spyOn(api, "listInvites").mockResolvedValue([]);
    const patchSpy = vi.spyOn(api, "patchUser").mockResolvedValue({
      id: 2,
      email: "dev@acme.dev",
      role: "member",
      active: false,
      disabled_at: "2027-01-02T15:00:00Z",
      created_at: "2027-01-02",
      active_tokens: 0,
    });
    const resetSpy = vi.spyOn(api, "createResetInvite").mockResolvedValue({
      id: 9,
      user_id: 2,
      email: "dev@acme.dev",
      code: "ac_rst_deadbeef1234",
      expires_at: "2027-01-03T15:00:00Z",
    });

    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    await act(async () => {
      root!.render(<TeamMembersSection currentUserEmail="admin@acme.dev" />);
    });
    await flush();

    expect(container.textContent).toContain("admin@acme.dev");
    expect(container.textContent).toContain("dev@acme.dev");
    expect(container.textContent).toContain("2 active API tokens");

    // Issue password reset for dev@acme.dev
    const resetBtns = [...container.querySelectorAll("button")].filter((b) => b.textContent === "Reset password");
    expect(resetBtns.length).toBe(2);
    await act(async () => {
      resetBtns[1].click();
    });
    await flush();
    expect(resetSpy).toHaveBeenCalledWith(2);
    expect(container.textContent).toContain("ac_rst_deadbeef1234");

    // Deactivate dev@acme.dev (admin self has no Deactivate button)
    const deactBtns = [...container.querySelectorAll("button")].filter((b) => b.textContent === "Deactivate");
    expect(deactBtns.length).toBe(1);
    await act(async () => {
      deactBtns[0].click();
    });
    await flush();
    expect(patchSpy).toHaveBeenCalledWith(2, { active: false });
    expect(container.textContent).toContain("disabled");
  });
});
