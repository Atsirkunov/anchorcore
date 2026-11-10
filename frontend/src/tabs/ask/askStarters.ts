import { SAMPLE_QUESTIONS } from "../../starters";

// R50.39: the Ask empty state never goes blank on a fresh library. Sample
// corpus → its questions; records → questions built from them
// (`startersFromRecords`); documents but no records yet → general questions
// that work on any corpus; nothing indexed → none.

export const FALLBACK_STARTERS = ["What do my documents cover?", "Where is getting started or setup described?"];

/** Starters for the empty Ask view. `fromRecords` is null while loading so
 *  the fallback never flashes before the records arrive. */
export function pickStarters(sample: boolean, fromRecords: string[] | null, docCount: number | null): string[] {
  if (sample) return SAMPLE_QUESTIONS;
  if (fromRecords === null) return [];
  if (fromRecords.length > 0) return fromRecords;
  return docCount ? FALLBACK_STARTERS : [];
}

function plural(n: number, word: string): string {
  return `${n.toLocaleString()} ${word}${n === 1 ? "" : "s"}`;
}

/** "Your library: 42 documents from 3 sources." — null until both are known. */
export function librarySizeLine(docCount: number | null, sourceCount: number | null): string | null {
  if (docCount === null || !sourceCount) return null;
  if (docCount === 0) return `Your library has ${plural(sourceCount, "source")} but no documents yet. Sync a source to read it.`;
  return `Your library: ${plural(docCount, "document")} from ${plural(sourceCount, "source")}.`;
}
