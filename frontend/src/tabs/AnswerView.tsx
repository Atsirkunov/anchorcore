import { errMsg } from "../api";
import { useId, useState } from "react";
import { DocumentDrawer } from "../components/DocumentDrawer";
import { theme, radius } from "../theme";
import { AGENT_COMPOSE_HINT, CONTEXT_ONLY_HINT, isAgentCompose, isEvidenceView, modeBannerNotes } from "../answerMode";
import { excerpt, parseAnswer, relativeTo, splitSourceRef, type Inline } from "../answerText";
import type { Citation } from "../types";
import { ImageStrip } from "../ImageStrip";

function safeExternalUrl(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") return parsed.href;
  } catch {
    // not an absolute URL
  }
  return null;
}

/** One asked question and what came back: a written answer (local model) or
 *  the cited passages — what an agent composes from (R45.2 agent mode), or
 *  what matched when no answer model ran (`context_only`). */
export type AnswerTurn = {
  question: string;
  answer: string;
  citations: Citation[];
  mode?: string;
  retrieval?: string;
  warning?: string | null;
};

type PreviewTarget = {
  itemId: number;
  lineStart?: number | null;
  lineEnd?: number | null;
  title?: string;
};

export function AnswerView({ turn, roots, latest }: { turn: AnswerTurn; roots: string[]; latest: boolean }) {
  const [active, setActive] = useState<number | null>(null);
  const [preview, setPreview] = useState<PreviewTarget | null>(null);
  const turnId = useId();
  const citeId = (n: number) => `${turnId}-cite-${n}`;
  const jumpTo = (n: number) => {
    setActive(n);
    document.getElementById(citeId(n))?.scrollIntoView?.({ behavior: "smooth", block: "nearest" });
  };
  const agent = isAgentCompose(turn.mode);
  // Evidence turns show ranked passages, never the server's fallback text.
  // The server's `warning` is written for agents ("do not quote this"); the
  // person gets the one calm hint instead (UX audit #1).
  const evidence = isEvidenceView(turn.mode);
  const label = agent ? "Evidence for your agent" : evidence ? "Matching passages" : "Sources";
  return (
    <article className="animated" style={{ ...styles.turn, ...(latest ? styles.latest : {}), animation: "fadeIn 0.15s ease both" }}>
      <p style={styles.question}>{turn.question}</p>
      {turn.warning && !evidence ? <div style={styles.degradedNote}>{turn.warning}</div> : null}
      {modeBannerNotes(turn.mode, turn.retrieval).map((note) => (
        <div key={note} style={styles.degradedNote}>{note}</div>
      ))}
      {evidence ? (
        <p style={styles.agentNote}>{agent ? AGENT_COMPOSE_HINT : CONTEXT_ONLY_HINT}</p>
      ) : (
        <div style={styles.answer}>
          <p style={styles.label}>Answer</p>
          <AnswerBody text={turn.answer} onCite={setActive} onJump={jumpTo} citeId={citeId} count={turn.citations.length} />
        </div>
      )}
      {turn.citations.length > 0 && (
        <div style={styles.sources}>
          <p style={styles.label}>{label} · {turn.citations.length}</p>
          <ol style={styles.list}>
            {turn.citations.map((c, i) => (
              <SourceCard
                key={`${c.source_ref}-${i}`}
                id={citeId(i + 1)}
                c={c}
                n={i + 1}
                roots={roots}
                evidence={evidence}
                active={active === i + 1}
                onOpen={setPreview}
              />
            ))}
          </ol>
        </div>
      )}
      <ReportButton />
      <DocumentDrawer
        itemId={preview?.itemId ?? null}
        lineStart={preview?.lineStart}
        lineEnd={preview?.lineEnd}
        title={preview?.title}
        onClose={() => setPreview(null)}
      />
    </article>
  );
}

/** R47.0: "it's wrong" flow — downloads the redacted bundle for the last
 *  query (ranks and counts, no document text) so it can go to support. */
function ReportButton() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState(false);
  const download = async () => {
    setBusy(true);
    setError(null);
    setDone(false);
    try {
      const { api } = await import("../api");
      const bundle = await api.getReport();
      const url = URL.createObjectURL(new Blob([JSON.stringify(bundle, null, 2)], { type: "application/json" }));
      const stamp = new Date().toISOString().replace(/[:.]/g, "-");
      const a = document.createElement("a");
      a.href = url;
      a.download = `anchorcore-report-${stamp}.json`;
      a.click();
      URL.revokeObjectURL(url);
      setDone(true);
    } catch (e) {
      setError(errMsg(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <p style={styles.reportRow}>
      <button onClick={download} disabled={busy} style={styles.reportLink} title="Download a redacted diagnostics bundle for this answer (no document text) to send to support">
        {busy ? "Preparing report…" : "Report issue"}
      </button>
      {done && !error ? <span style={styles.reportNote}>saved. Safe to share after a glance at the query text.</span> : null}
      {error ? <span style={styles.reportError}>{error}</span> : null}
    </p>
  );
}

function AnswerBody({
  text,
  onCite,
  onJump,
  citeId,
  count,
}: {
  text: string;
  onCite: (n: number | null) => void;
  onJump: (n: number) => void;
  citeId: (n: number) => string;
  count: number;
}) {
  const inline = (parts: Inline[]) =>
    parts.map((p, i) => {
      if (p.t === "bold") return <strong key={i}>{p.v}</strong>;
      if (p.t === "text") return <span key={i}>{p.v}</span>;
      const known = p.n >= 1 && p.n <= count;
      return (
        <a
          key={i}
          href={known ? `#${citeId(p.n)}` : undefined}
          style={styles.mark}
          onClick={
            known
              ? (e) => {
                  e.preventDefault();
                  onJump(p.n);
                }
              : undefined
          }
          onMouseEnter={() => onCite(p.n)}
          onMouseLeave={() => onCite(null)}
          onFocus={() => onCite(p.n)}
          onBlur={() => onCite(null)}
        >
          [S{p.n}]
        </a>
      );
    });
  return (
    <>
      {parseAnswer(text).map((b, i) =>
        b.t === "p" ? (
          <p key={i} style={styles.para}>{inline(b.parts)}</p>
        ) : b.t === "ol" ? (
          <ol key={i} start={b.start} style={styles.answerList}>{b.items.map((it, j) => <li key={j}>{inline(it)}</li>)}</ol>
        ) : (
          <ul key={i} style={styles.answerList}>{b.items.map((it, j) => <li key={j}>{inline(it)}</li>)}</ul>
        ),
      )}
    </>
  );
}

/** Evidence cards are the whole result, so they get the longer passage. */
function cardText(c: Citation, evidence: boolean): string {
  return evidence ? excerpt(c.content || c.snippet || c.summary, 600) : excerpt(c.snippet || c.summary, 240);
}

function SourceCard({
  id,
  c,
  n,
  roots,
  evidence,
  active,
  onOpen,
}: {
  id: string;
  c: Citation;
  n: number;
  roots: string[];
  evidence: boolean;
  active: boolean;
  onOpen: (target: PreviewTarget) => void;
}) {
  const { location, section } = splitSourceRef(c.source_ref);
  const externalUrl = safeExternalUrl(location);
  const crumbs = (c.path ?? "").split(" > ").filter(Boolean);
  const title = crumbs.length ? crumbs.join(" › ") : c.item_title || relativeTo(location, roots);
  const lines = c.line_start && c.line_end ? `lines ${c.line_start}–${c.line_end}` : null;
  const where = [relativeTo(location, roots), section ? `§${section}` : null, lines].filter(Boolean).join(" · ");
  const text = cardText(c, evidence);
  const canPreview = typeof c.item_id === "number" && c.item_id > 0;
  const openPreview = () => {
    if (!canPreview || c.item_id === null) return;
    onOpen({
      itemId: c.item_id,
      lineStart: c.line_start ?? null,
      lineEnd: c.line_end ?? null,
      title: c.item_title || title,
    });
  };
  return (
    <li id={id} style={{ ...styles.card, ...(active ? styles.cardActive : {}) }} title={`${c.kind} · score ${c.score}`}>
      <span style={styles.sid}>S{n}</span>
      <div style={{ minWidth: 0 }}>
        <div style={styles.cardTitle}>
          {externalUrl ? (
            <a href={externalUrl} target="_blank" rel="noopener noreferrer" style={styles.externalLink}>
              {title} ↗
            </a>
          ) : canPreview ? (
            <button type="button" style={styles.titleButton} onClick={openPreview}>
              {title}
            </button>
          ) : (
            title
          )}
          {c.doc_type === "code" && <span style={styles.badge}>code</span>}
          {externalUrl && canPreview && (
            <button type="button" style={styles.previewChip} onClick={openPreview}>
              Preview
            </button>
          )}
        </div>
        <div style={styles.where}>
          {externalUrl ? (
            <>
              <a href={externalUrl} target="_blank" rel="noopener noreferrer" style={styles.whereLink}>
                {location}
              </a>
              {section ? ` · §${section}` : ""}
              {lines ? ` · ${lines}` : ""}
            </>
          ) : (
            where
          )}
        </div>
        {text && <p style={styles.quote}>{text}</p>}
        {c.conflicts_with && c.conflicts_with.length > 0 && (
          <div style={{ color: theme.amber, fontSize: 12, marginTop: 4 }}>contradicts {c.conflicts_with.map((id) => `#${id}`).join(", ")}</div>
        )}
        {c.tags && c.tags.length > 0 && <div style={styles.tags}>{c.tags.slice(0, 4).join(" · ")}</div>}
        {c.images && c.images.length > 0 && <ImageStrip images={c.images} />}
      </div>
    </li>
  );
}

const styles: Record<string, React.CSSProperties> = {
  turn: { borderTop: `1px solid ${theme.border}`, paddingTop: 20 },
  latest: { borderTop: `1px solid ${theme.text}` },
  question: { margin: "0 0 14px", fontFamily: theme.serif, fontWeight: 500, fontSize: 20, lineHeight: 1.35 },
  label: { margin: "0 0 8px", fontFamily: theme.sans, fontWeight: 600, fontSize: 11, letterSpacing: "0.06em", textTransform: "uppercase", color: theme.textDim },
  answer: { fontFamily: theme.serif, fontSize: 16, lineHeight: 1.65 },
  para: { margin: "0 0 10px" },
  answerList: { margin: "0 0 10px", paddingLeft: "1.4em" },
  mark: { fontFamily: theme.mono, fontSize: "0.72em", fontWeight: 600, color: theme.cite, verticalAlign: "0.35em", textDecoration: "none", padding: "0 1px" },
  sources: { marginTop: 16, paddingTop: 14, borderTop: `1px dashed ${theme.border}` },
  list: { listStyle: "none", margin: 0, padding: 0, display: "grid", gap: 8 },
  card: {
    display: "flex",
    gap: 12,
    padding: "0.65rem 0.85rem",
    border: `1px solid ${theme.border}`,
    borderRadius: radius,
    background: theme.bgCard,
    fontSize: 13,
    lineHeight: 1.5,
    transition: "border-color 0.15s ease, background 0.15s ease",
  },
  cardActive: { borderColor: theme.cite, background: theme.citeSoft },
  sid: { flexShrink: 0, fontFamily: theme.mono, fontWeight: 600, color: theme.cite, paddingTop: 1 },
  cardTitle: { fontWeight: 600, display: "flex", alignItems: "center", flexWrap: "wrap", gap: 6 },
  titleButton: {
    background: "none",
    border: "none",
    padding: 0,
    color: theme.text,
    fontWeight: 600,
    fontSize: "inherit",
    fontFamily: "inherit",
    textAlign: "left",
    cursor: "pointer",
    textDecoration: "underline",
    textUnderlineOffset: 2,
  },
  externalLink: { color: theme.text, fontWeight: 600 },
  previewChip: {
    padding: "0.1rem 0.45rem",
    borderRadius: radius,
    border: `1px solid ${theme.border}`,
    background: theme.buttonBg,
    color: theme.textMuted,
    cursor: "pointer",
    fontSize: 11,
    fontFamily: theme.sans,
    fontWeight: 400,
  },
  badge: { fontFamily: theme.sans, fontSize: 11, color: theme.blue },
  where: { fontFamily: theme.mono, fontSize: 12, color: theme.textDim, overflowWrap: "anywhere" },
  whereLink: { color: theme.textDim },
  quote: { margin: "4px 0 0", fontFamily: theme.serif, fontSize: 14, color: theme.text, whiteSpace: "pre-wrap" },
  tags: { marginTop: 4, fontFamily: theme.sans, fontSize: 11, color: theme.textDim },
  degradedNote: {
    background: theme.amberBg,
    color: theme.amber,
    border: `1px solid ${theme.amber}`,
    borderRadius: radius,
    padding: "0.45rem 0.7rem",
    fontSize: 12,
    marginBottom: 10,
  },
  agentNote: { margin: "0 0 4px", fontSize: 13, lineHeight: 1.55, color: theme.textMuted },
  reportRow: { margin: "14px 0 0", fontSize: 12 },
  reportLink: { background: "none", border: "none", padding: 0, fontFamily: theme.sans, fontSize: 12, color: theme.textDim, cursor: "pointer", textDecoration: "underline" },
  reportNote: { marginLeft: 8, color: theme.textDim },
  reportError: { marginLeft: 8, color: theme.red },
};
