import type { Job, Source } from "../../types";

// R50.39: one plain-language health word per Library row, derived from what
// `GET /sources` and the jobs poll already return (no backend field).

export type HealthTone = "ok" | "busy" | "warn" | "bad" | "idle";
export type SourceHealth = { label: string; tone: HealthTone; detail: string };

export function sourceHealth(source: Source, jobs: Job[]): SourceHealth {
  const running = jobs.find((j) => j.status === "running");
  if (running) {
    const label = running.kind === "embed" ? "Embedding" : running.kind === "reclassify" ? "Reclassifying" : "Syncing";
    return { label, tone: "busy", detail: "A job is working on this source now." };
  }
  if (jobs.length > 0) return { label: "Queued", tone: "busy", detail: "A job for this source is waiting for a free slot." };
  if (source.error_count > 0) {
    const times = source.error_count === 1 ? "once" : `${source.error_count} times in a row`;
    return { label: "Sync failing", tone: "bad", detail: `The last sync failed ${times}.` };
  }
  if (!source.enabled) return { label: "Paused", tone: "idle", detail: "Automatic syncs are off for this source." };
  if (!source.last_synced_at) return { label: "Not synced yet", tone: "warn", detail: "Sync the source to read its documents." };
  return { label: "Healthy", tone: "ok", detail: "The last sync finished without errors." };
}

/** "42 documents" / "1 document" / null while unknown. */
export function docCountLabel(count: number | null | undefined): string | null {
  if (count === null || count === undefined) return null;
  return `${count.toLocaleString()} document${count === 1 ? "" : "s"}`;
}
