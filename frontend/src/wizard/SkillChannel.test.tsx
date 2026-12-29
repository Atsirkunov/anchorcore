import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setAuthToken } from "../api";
import { SkillChannel } from "./SkillChannel";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;
const realUrlFns = { createObjectURL: URL.createObjectURL, revokeObjectURL: URL.revokeObjectURL };

function stubUrls() {
  const create = vi.fn(() => "blob:skill-1");
  const revoke = vi.fn();
  Object.assign(URL, { createObjectURL: create, revokeObjectURL: revoke });
  return { create, revoke };
}

async function flush(ticks = 6) {
  for (let i = 0; i < ticks; i++) {
    await act(async () => {
      await new Promise((r) => setTimeout(r, 5));
    });
  }
}

async function renderChannel() {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root!.render(<SkillChannel />);
  });
  await flush();
  return container;
}

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount();
    });
    root = null;
  }
  container?.remove();
  container = null;
  setAuthToken(null);
  Object.assign(URL, realUrlFns);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("SkillChannel authenticated download (R51.6)", () => {
  it("downloads SKILL.md via authenticated fetchSkill Blob instead of a raw anchor", async () => {
    setAuthToken("team-jwt-1");
    const fetchMock = vi.fn((url: string, _init?: RequestInit) => {
      if (url === "/system/skills/install-targets") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              skills: [],
              clients: [{ id: "claude", name: "Claude Code", detected: true, skills_dir: "/tmp/skills" }],
            }),
            { status: 200, headers: { "Content-Type": "application/json" } },
          ),
        );
      }
      if (url === "/system/skills/search") {
        return Promise.resolve(new Response("# ask-docs\n", { status: 200, headers: { "Content-Type": "text/markdown" } }));
      }
      return Promise.resolve(new Response("not found", { status: 404 }));
    });
    vi.stubGlobal("fetch", fetchMock);
    const { create, revoke } = stubUrls();

    const saved: string[] = [];
    const realClick = HTMLAnchorElement.prototype.click;
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
      if (this.href.startsWith("blob:")) saved.push(`${this.download}@${this.getAttribute("href")}`);
      else realClick.call(this);
    });

    const host = await renderChannel();
    expect(host.querySelector('a[href*="/system/skills/"]')).toBeNull();

    const downloadBtn = [...host.querySelectorAll("button")].find((b) => b.textContent === "Download SKILL.md");
    expect(downloadBtn).toBeTruthy();

    await act(async () => {
      downloadBtn!.click();
    });
    await flush();

    const skillCall = fetchMock.mock.calls.find(([u]) => u === "/system/skills/search");
    expect(skillCall).toBeTruthy();
    const headers = (skillCall![1]?.headers ?? {}) as Record<string, string>;
    expect(headers.Authorization).toBe("Bearer team-jwt-1");
    expect(headers["X-Anchor-Client"]).toBe("ui");
    expect(create).toHaveBeenCalledTimes(1);
    expect(saved).toEqual(["ask-docs-SKILL.md@blob:skill-1"]);
    expect(revoke).toHaveBeenCalledWith("blob:skill-1");
    expect(document.querySelectorAll('a[href^="blob:"]').length).toBe(0);
  });

  it("surfaces an error message when the skill download fails", async () => {
    setAuthToken("team-jwt-1");
    const fetchMock = vi.fn((url: string, _init?: RequestInit) => {
      if (url === "/system/skills/install-targets") {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              skills: [],
              clients: [{ id: "claude", name: "Claude Code", detected: true, skills_dir: "/tmp/skills" }],
            }),
            { status: 200, headers: { "Content-Type": "application/json" } },
          ),
        );
      }
      return Promise.resolve(new Response(JSON.stringify({ detail: "skill unavailable" }), { status: 500 }));
    });
    vi.stubGlobal("fetch", fetchMock);
    const { create } = stubUrls();

    const host = await renderChannel();
    const downloadBtn = [...host.querySelectorAll("button")].find((b) => b.textContent === "Download SKILL.md");
    await act(async () => {
      downloadBtn!.click();
    });
    await flush();

    expect(create).not.toHaveBeenCalled();
    expect(host.textContent).toContain("skill unavailable");
  });
});
