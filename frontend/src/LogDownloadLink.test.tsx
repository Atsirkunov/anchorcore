import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setAuthToken } from "./api";
import { LogDownloadLink } from "./LogDownloadLink";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;

async function render() {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root!.render(<LogDownloadLink name="anchorcore.log" label="Download log" />);
  });
  return container.querySelector("a") as HTMLAnchorElement;
}

/** Click the link and report whether the app took over (default prevented). */
async function click(link: HTMLAnchorElement): Promise<boolean> {
  let prevented = false;
  // record what the app decided, then stop jsdom's (unimplemented) navigation
  const watch = (e: Event) => {
    prevented = e.defaultPrevented;
    e.preventDefault();
  };
  document.addEventListener("click", watch, { once: true });
  await act(async () => {
    link.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    await new Promise((r) => setTimeout(r, 5));
  });
  return prevented;
}

const realUrlFns = { createObjectURL: URL.createObjectURL, revokeObjectURL: URL.revokeObjectURL };

function stubUrls() {
  const create = vi.fn(() => "blob:log-1");
  const revoke = vi.fn();
  Object.assign(URL, { createObjectURL: create, revokeObjectURL: revoke });
  return { create, revoke };
}

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  root = null;
  container = null;
  setAuthToken(null);
  Object.assign(URL, realUrlFns);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("LogDownloadLink (R50.3 follow-up)", () => {
  it("auth off: a plain download link the browser follows, no fetch", async () => {
    const fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
    const link = await render();
    expect(link.getAttribute("href")).toBe("/system/logs/anchorcore.log");
    expect(link.hasAttribute("download")).toBe(true);
    expect(await click(link)).toBe(false);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("signed in: fetches with the Bearer token and saves the blob", async () => {
    setAuthToken("tok-1");
    const fetchMock = vi.fn(() => Promise.resolve(new Response("log line\n", { status: 200 })));
    vi.stubGlobal("fetch", fetchMock);
    const { create, revoke } = stubUrls();
    const saved: string[] = [];
    const realClick = HTMLAnchorElement.prototype.click;
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
      if (this.href.startsWith("blob:")) saved.push(`${this.download}@${this.getAttribute("href")}`);
      else realClick.call(this);
    });
    const link = await render();
    expect(await click(link)).toBe(true);
    await act(async () => {
      await new Promise((r) => setTimeout(r, 5));
    });
    const [url, init] = fetchMock.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe("/system/logs/anchorcore.log");
    const headers = init.headers as Record<string, string>;
    expect(headers.Authorization).toBe("Bearer tok-1");
    expect(headers["X-Anchor-Client"]).toBe("ui");
    expect(create).toHaveBeenCalledTimes(1);
    expect(saved).toEqual(["anchorcore.log@blob:log-1"]);
    expect(revoke).toHaveBeenCalledWith("blob:log-1");
    expect(document.querySelectorAll('a[href^="blob:"]').length).toBe(0);
  });

  it("signed in, server refuses: shows the reason, saves nothing", async () => {
    setAuthToken("tok-1");
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(new Response(JSON.stringify({ detail: "log not found" }), { status: 404 }))),
    );
    const { create } = stubUrls();
    const link = await render();
    await click(link);
    expect(create).not.toHaveBeenCalled();
    expect(container?.querySelector('[role="alert"]')?.textContent).toBe("log not found");
  });
});
