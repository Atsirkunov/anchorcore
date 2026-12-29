import { useEffect, useState } from "react";
import { api, errMsg } from "../../api";
import { DocumentDrawer } from "../../components/DocumentDrawer";
import { cancelledLine } from "../../jobControlsText";
import { radius, theme } from "../../theme";
import type { ItemMeta, Job, Source } from "../../types";
import { SourceRow } from "./SourceRow";

const PAGE = 50;
const RECENT_JOBS = 8;

/** R49.9: one source's Library page (`#/library/<id>`): its controls, the
 *  documents it holds (GET /items, metadata only) and its recent jobs. */
export function SourceDetail({
  source,
  activeJobs,
  allJobs,
  onChanged,
  onBack,
}: {
  source: Source;
  activeJobs: Job[];
  allJobs: Job[];
  onChanged: () => void;
  onBack: () => void;
}) {
  const jobs = allJobs.filter((j) => j.source_id === source.id).slice(0, RECENT_JOBS);
  return (
    <div>
      <a
        href="#/library"
        onClick={(e) => {
          e.preventDefault();
          onBack();
        }}
        style={{ fontSize: 13, color: theme.textMuted }}
      >
        ← Library
      </a>
      <h2 style={{ marginTop: 8 }}>{source.name}</h2>
      <ul style={{ listStyle: "none", padding: 0, margin: "0 0 24px" }}>
        <SourceRow source={source} config={source.config ?? {}} jobs={activeJobs} onChanged={onChanged} />
      </ul>
      <Documents sourceId={source.id} sourceLabel={source.label} syncedAt={source.last_synced_at} />
      <h3 style={styles.h3}>Recent jobs</h3>
      {jobs.length === 0 ? (
        <p style={styles.empty}>No jobs for this source yet.</p>
      ) : (
        <ul style={styles.list}>
          {jobs.map((j) => (
            <li key={j.id} style={styles.row}>
              <span style={{ fontWeight: 600, color: j.status === "failed" ? theme.red : theme.text }}>{j.kind} {j.status}</span>
              <span style={{ color: theme.textMuted }}> · {new Date(j.created_at).toLocaleString()}</span>
              <JobOutcome job={j} />
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function JobOutcome({ job: j }: { job: Job }) {
  if (j.status === "failed" && j.error) return <div style={{ color: theme.red, fontSize: 12 }}>{j.error}</div>;
  if (j.status === "cancelled") return <div style={styles.meta}>{cancelledLine(j.processed, j.total)}</div>;
  if (j.status === "done" && j.result) return <div style={styles.meta}>{j.result.items ?? 0} documents, {j.result.entities ?? 0} records</div>;
  return <div style={styles.meta}>{j.processed}/{j.total}</div>;
}

function Documents({
  sourceId,
  sourceLabel,
  syncedAt,
}: {
  sourceId: number;
  sourceLabel: Source["label"];
  syncedAt: string | null;
}) {
  const [items, setItems] = useState<ItemMeta[]>([]);
  const [total, setTotal] = useState<number | null>(null);
  const [limit, setLimit] = useState(PAGE);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<number | null>(null);
  const [preview, setPreview] = useState<{ itemId: number; title?: string } | null>(null);
  const fromSource = sourceLabel === "sensitive";

  useEffect(() => {
    let cancelled = false;
    api
      .listItems({ source_id: sourceId, limit })
      .then((r) => {
        if (cancelled) return;
        setItems(r.items);
        setTotal(r.total);
      })
      .catch((e) => !cancelled && setError(errMsg(e)));
    return () => {
      cancelled = true;
    };
  }, [sourceId, limit, syncedAt]);

  async function toggleSensitive(it: ItemMeta) {
    if (fromSource || busyId !== null) return;
    const next = it.sensitive_override ? null : true;
    setBusyId(it.id);
    setError(null);
    try {
      const updated = await api.setItemSensitive(it.id, next);
      setItems((prev) =>
        prev.map((row) =>
          row.id === it.id
            ? {
                ...row,
                sensitive_override: updated.sensitive_override,
                effective_sensitive: updated.effective_sensitive,
              }
            : row,
        ),
      );
    } catch (e) {
      setError(errMsg(e));
    } finally {
      setBusyId(null);
    }
  }

  return (
    <>
      <h3 style={styles.h3}>Documents{total !== null ? ` · ${total}` : ""}</h3>
      {error && <p style={{ color: theme.red, fontSize: 13 }}>{error}</p>}
      {total === 0 && <p style={styles.empty}>No documents yet. Sync the source to read it.</p>}
      <ul style={styles.list}>
        {items.map((it) => {
          const docLabel = it.title || it.path;
          const marked = Boolean(it.sensitive_override);
          return (
            <li key={it.id} style={styles.docRow}>
              <div style={styles.docMain}>
                <div style={styles.docHead}>
                  <button
                    type="button"
                    style={styles.docLink}
                    onClick={() => setPreview({ itemId: it.id, title: docLabel })}
                  >
                    {docLabel}
                  </button>
                  {it.is_glossary && <span style={styles.tag}>glossary</span>}
                </div>
                {it.title && it.path !== it.title && <div style={styles.path}>{it.path}</div>}
              </div>
              <div style={styles.docControls}>
                {fromSource ? (
                  <button
                    type="button"
                    role="switch"
                    aria-checked={true}
                    disabled
                    style={styles.sensitiveInherited}
                    title="This source is labeled Sensitive, so all its documents are Sensitive."
                  >
                    Sensitive (from source)
                  </button>
                ) : (
                  <button
                    type="button"
                    role="switch"
                    aria-checked={marked}
                    aria-label={marked ? `Remove Sensitive mark from ${docLabel}` : `Mark ${docLabel} as Sensitive`}
                    disabled={busyId === it.id}
                    onClick={() => toggleSensitive(it)}
                    style={marked ? styles.sensitiveActive : styles.sensitiveOff}
                    title={marked ? "Marked Sensitive — click to inherit source label" : "Mark this document as Sensitive"}
                  >
                    {busyId === it.id ? "Saving…" : marked ? "Sensitive" : "Mark sensitive"}
                  </button>
                )}
              </div>
            </li>
          );
        })}
      </ul>
      {total !== null && items.length < total && (
        <button onClick={() => setLimit((l) => l + PAGE)} style={styles.more}>
          Show more ({total - items.length} left)
        </button>
      )}
      <DocumentDrawer
        itemId={preview?.itemId ?? null}
        title={preview?.title}
        onClose={() => setPreview(null)}
      />
    </>
  );
}

const styles: Record<string, React.CSSProperties> = {
  h3: { margin: "24px 0 8px" },
  empty: { color: theme.textDim, fontSize: 13 },
  list: { listStyle: "none", padding: 0, margin: 0, display: "grid", gap: 4 },
  row: { padding: "0.45rem 0.7rem", border: `1px solid ${theme.borderSoft}`, borderRadius: radius, background: theme.bgCard, fontSize: 13 },
  docRow: {
    display: "flex",
    alignItems: "flex-start",
    justifyContent: "space-between",
    gap: 12,
    padding: "0.45rem 0.7rem",
    border: `1px solid ${theme.borderSoft}`,
    borderRadius: radius,
    background: theme.bgCard,
    fontSize: 13,
  },
  docMain: { minWidth: 0, flex: 1 },
  docHead: { display: "flex", alignItems: "center", flexWrap: "wrap", gap: 6 },
  docLink: {
    background: "none",
    border: "none",
    padding: 0,
    color: theme.text,
    fontWeight: 600,
    fontSize: 13,
    textAlign: "left",
    cursor: "pointer",
    textDecoration: "underline",
    textUnderlineOffset: 2,
    overflowWrap: "anywhere",
  },
  docControls: { flexShrink: 0, display: "flex", alignItems: "center" },
  sensitiveOff: {
    padding: "0.2rem 0.55rem",
    borderRadius: radius,
    border: `1px solid ${theme.border}`,
    background: theme.buttonBg,
    color: theme.textMuted,
    cursor: "pointer",
    fontSize: 11,
    fontWeight: 600,
  },
  sensitiveActive: {
    padding: "0.2rem 0.55rem",
    borderRadius: radius,
    border: `1px solid ${theme.amber}`,
    background: theme.amberBg,
    color: theme.amber,
    cursor: "pointer",
    fontSize: 11,
    fontWeight: 600,
  },
  sensitiveInherited: {
    padding: "0.2rem 0.55rem",
    borderRadius: radius,
    border: `1px solid ${theme.border}`,
    background: theme.mutedBg,
    color: theme.textMuted,
    cursor: "not-allowed",
    fontSize: 11,
    fontWeight: 600,
  },
  meta: { fontSize: 12, color: theme.textMuted },
  path: { fontFamily: theme.mono, fontSize: 12, color: theme.textMuted, overflowWrap: "anywhere" },
  tag: { fontSize: 11, fontWeight: 600, color: theme.textMuted },
  more: { marginTop: 8, padding: "0.4rem 0.8rem", borderRadius: radius, border: `1px solid ${theme.border}`, background: theme.buttonBg, color: theme.text, cursor: "pointer", fontSize: 13 },
};
