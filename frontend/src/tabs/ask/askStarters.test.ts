import { describe, expect, it } from "vitest";
import { SAMPLE_QUESTIONS } from "../../starters";
import { FALLBACK_STARTERS, librarySizeLine, pickStarters } from "./askStarters";

describe("Ask starters (R50.39)", () => {
  it("uses the sample questions on the sample corpus", () => {
    expect(pickStarters(true, null, 12)).toEqual(SAMPLE_QUESTIONS);
  });

  it("prefers questions built from records", () => {
    expect(pickStarters(false, ["Who owns billing?"], 40)).toEqual(["Who owns billing?"]);
  });

  it("falls back to general starters when there are documents but no records", () => {
    expect(pickStarters(false, [], 40)).toEqual(FALLBACK_STARTERS);
  });

  it("shows nothing while records load or when the library is empty", () => {
    expect(pickStarters(false, null, 40)).toEqual([]);
    expect(pickStarters(false, [], 0)).toEqual([]);
    expect(pickStarters(false, [], null)).toEqual([]);
  });
});

describe("library size line (R50.39)", () => {
  it("names documents and sources", () => {
    expect(librarySizeLine(42, 3)).toBe("Your library: 42 documents from 3 sources.");
    expect(librarySizeLine(1, 1)).toBe("Your library: 1 document from 1 source.");
  });

  it("says when sources hold no documents yet", () => {
    expect(librarySizeLine(0, 2)).toContain("no documents yet");
  });

  it("stays hidden until both counts are known", () => {
    expect(librarySizeLine(null, 2)).toBeNull();
    expect(librarySizeLine(5, 0)).toBeNull();
    expect(librarySizeLine(5, null)).toBeNull();
  });
});
