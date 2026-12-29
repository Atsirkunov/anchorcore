import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../api";
import { AnswerView, type AnswerTurn } from "./AnswerView";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let container: HTMLDivElement | null = null;

function mkTurn(question: string, answer: string, ref: string): AnswerTurn {
  return {
    question,
    answer,
    citations: [
      {
        entity_id: 0,
        item_id: 1,
        kind: "document",
        source_ref: ref,
        item_title: ref,
        snippet: `Excerpt from ${ref}`,
        summary: `Summary from ${ref}`,
        env: "live",
        content: "",
        content_truncated: false,
        score: 0.9,
      },
    ],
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
  window.location.hash = "";
});

describe("AnswerView citation anchors (R51.6)", () => {
  it("scopes citation IDs per turn and scrolls programmatically without clobbering #/ask", async () => {
    window.location.hash = "#/ask";
    const turnA = mkTurn("First question?", "First answer [S1].", "docs/first.md");
    const turnB = mkTurn("Second question?", "Second answer [S1].", "docs/second.md");

    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);

    await act(async () => {
      root!.render(
        <div>
          <AnswerView turn={turnA} roots={[]} latest={false} />
          <AnswerView turn={turnB} roots={[]} latest={true} />
        </div>,
      );
    });

    const cards = [...container.querySelectorAll("ol li")];
    expect(cards).toHaveLength(2);
    expect(cards[0].id).toBeTruthy();
    expect(cards[1].id).toBeTruthy();
    expect(cards[0].id).not.toBe(cards[1].id);

    const scrollFirst = vi.fn();
    const scrollSecond = vi.fn();
    cards[0].scrollIntoView = scrollFirst;
    cards[1].scrollIntoView = scrollSecond;

    const marks = [...container.querySelectorAll("a")];
    expect(marks).toHaveLength(2);
    expect(marks[0].getAttribute("href")).toBe(`#${cards[0].id}`);
    expect(marks[1].getAttribute("href")).toBe(`#${cards[1].id}`);

    await act(async () => {
      marks[1].dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    });

    expect(scrollFirst).not.toHaveBeenCalled();
    expect(scrollSecond).toHaveBeenCalledTimes(1);
    expect(window.location.hash).toBe("#/ask");
  });
});

describe("AnswerView external links and document preview drawer (R51.13)", () => {
  it("renders https:// source_ref as a safe external link and never links javascript: URLs", async () => {
    const turn: AnswerTurn = {
      question: "Where is this tracked?",
      answer: "Tracked in Linear [S1] and unsafe ref [S2].",
      citations: [
        {
          entity_id: 0,
          item_id: 21,
          kind: "document",
          source_ref: "https://linear.app/acme/issue/ENG-42 §1",
          item_title: "ENG-42",
          snippet: "Linear ticket body",
          summary: "Linear ticket",
          env: "live",
          content: "",
          content_truncated: false,
          score: 0.9,
        },
        {
          entity_id: 0,
          item_id: 22,
          kind: "document",
          source_ref: "javascript:alert(1)",
          item_title: "Bad Ref",
          snippet: "Should not be linked",
          summary: "Bad ref",
          env: "live",
          content: "",
          content_truncated: false,
          score: 0.8,
        },
      ],
    };

    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);

    await act(async () => {
      root!.render(<AnswerView turn={turn} roots={[]} latest={true} />);
    });

    const extLinks = Array.from(container.querySelectorAll('a[target="_blank"]'));
    expect(extLinks.length).toBeGreaterThan(0);
    for (const link of extLinks) {
      expect(link.getAttribute("href")).toBe("https://linear.app/acme/issue/ENG-42");
      expect(link.getAttribute("rel")).toBe("noopener noreferrer");
    }

    const allHrefs = Array.from(container.querySelectorAll("a")).map((a) => a.getAttribute("href") ?? "");
    expect(allHrefs.some((h) => h.toLowerCase().startsWith("javascript:"))).toBe(false);
  });

  it("opens the document drawer from a local citation, highlights cited lines, and closes on Escape", async () => {
    const scrollSpy = vi.fn();
    const origScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scrollSpy;

    try {
      const getItem = vi.spyOn(api, "item").mockResolvedValue({
        id: 42,
        source_id: 1,
        title: "Design Doc",
        path: "docs/design.md",
        sensitive_override: null,
        content: "line one\nline two\nline three\nline four\nline five",
      });
      vi.spyOn(api, "sections").mockResolvedValue([]);

      const turn: AnswerTurn = {
        question: "What does line 2 say?",
        answer: "See design doc [S1].",
        citations: [
          {
            entity_id: 0,
            item_id: 42,
            kind: "document",
            source_ref: "docs/design.md",
            item_title: "Design Doc",
            snippet: "line two",
            summary: "line two",
            env: "live",
            content: "",
            content_truncated: false,
            score: 0.95,
            line_start: 2,
            line_end: 4,
          },
        ],
      };

      container = document.createElement("div");
      document.body.appendChild(container);
      root = createRoot(container);

      await act(async () => {
        root!.render(<AnswerView turn={turn} roots={[]} latest={true} />);
      });

      const titleBtn = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === "Design Doc") as HTMLButtonElement;
      expect(titleBtn).toBeTruthy();

      await act(async () => {
        titleBtn.dispatchEvent(new MouseEvent("click", { bubbles: true }));
      });
      await act(async () => {});

      expect(getItem).toHaveBeenCalledWith(42);
      const dialog = container.querySelector('[role="dialog"]');
      expect(dialog).toBeTruthy();
      expect(dialog?.textContent).toContain("Lines 2–4");

      const highlightedLines = Array.from(container.querySelectorAll('[data-highlighted="true"]')).map((el) => el.getAttribute("data-line"));
      expect(highlightedLines).toEqual(["2", "3", "4"]);
      expect(scrollSpy).toHaveBeenCalled();

      await act(async () => {
        window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      });
      expect(container.querySelector('[role="dialog"]')).toBeNull();
    } finally {
      Element.prototype.scrollIntoView = origScroll;
    }
  });
});
