import { useEffect, useRef, useState } from "react";
import { api, errMsg } from "../api";
import { ImageStrip } from "../ImageStrip";
import { radius, theme } from "../theme";
import type { ItemDetail, Section } from "../types";

function safeExternalUrl(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.href;
    }
  } catch {
    // not a valid absolute URL
  }
  return null;
}

export type DocumentDrawerProps = {
  itemId: number | null;
  /** Optional 1-based inclusive line range to highlight and scroll into view. */
  lineStart?: number | null;
  lineEnd?: number | null;
  /** Optional fallback title shown while the document loads. */
  title?: string;
  onClose: () => void;
};

/** R51.13: slide-over in-app document viewer with line numbers, optional
 *  section outline jump links, and cited line-range highlighting. */
export function DocumentDrawer({ itemId, lineStart, lineEnd, title, onClose }: DocumentDrawerProps) {
  if (itemId === null) return null;
  return (
    <DocumentDrawerBody
      key={`${itemId}:${lineStart ?? ""}:${lineEnd ?? ""}`}
      itemId={itemId}
      lineStart={lineStart}
      lineEnd={lineEnd}
      title={title}
      onClose={onClose}
    />
  );
}

function DocumentDrawerBody({
  itemId,
  lineStart,
  lineEnd,
  title,
  onClose,
}: Omit<DocumentDrawerProps, "itemId"> & { itemId: number }) {
  const rangeStart = lineStart && lineStart >= 1 ? lineStart : null;
  const rangeEnd = rangeStart !== null ? Math.max(rangeStart, lineEnd ?? rangeStart) : null;

  const [doc, setDoc] = useState<ItemDetail | null>(null);
  const [sections, setSections] = useState<Section[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [activeLine, setActiveLine] = useState<number | null>(rangeStart);
  const lineRefs = useRef<Map<number, HTMLDivElement>>(new Map());

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose]);

  useEffect(() => {
    let cancelled = false;
    Promise.allSettled([api.item(itemId), api.sections({ item_id: itemId })]).then(([itemRes, secRes]) => {
      if (cancelled) return;
      if (itemRes.status === "fulfilled") {
        setDoc(itemRes.value);
      } else {
        setError(errMsg(itemRes.reason));
      }
      if (secRes.status === "fulfilled") {
        setSections(secRes.value);
      }
      setLoading(false);
    });
    return () => {
      cancelled = true;
    };
  }, [itemId]);

  useEffect(() => {
    if (!doc || activeLine === null) return;
    const el = lineRefs.current.get(activeLine);
    el?.scrollIntoView?.({ behavior: "smooth", block: "center" });
  }, [doc, activeLine]);

  const displayTitle = doc?.title || title || doc?.path || `Document #${itemId}`;
  const content = doc?.content ?? doc?.text ?? "";
  const lines = content ? content.split("\n") : [];
  const externalUrl = safeExternalUrl(doc?.path);
  const jumpSections = sections.filter((s) => typeof s.line_start === "number" && s.line_start >= 1);

  const jumpToLine = (ln: number) => {
    setActiveLine(ln);
    lineRefs.current.get(ln)?.scrollIntoView?.({ behavior: "smooth", block: "center" });
  };

  return (
    <div
      style={styles.backdrop}
      data-testid="document-drawer-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <aside
        role="dialog"
        aria-modal="true"
        aria-label={displayTitle}
        style={styles.drawer}
      >
        <header style={styles.header}>
          <div style={styles.headerText}>
            <div style={styles.titleRow}>
              <h3 style={styles.title}>{displayTitle}</h3>
              {(doc?.sensitive_override || doc?.effective_sensitive) && (
                <span style={styles.sensitiveBadge}>Sensitive</span>
              )}
              {rangeStart !== null && rangeEnd !== null && (
                <span style={styles.rangeBadge}>
                  {rangeStart === rangeEnd ? `Line ${rangeStart}` : `Lines ${rangeStart}–${rangeEnd}`}
                </span>
              )}
            </div>
            {doc?.path && doc.path !== displayTitle && (
              <div style={styles.path}>
                {externalUrl ? (
                  <a href={externalUrl} target="_blank" rel="noopener noreferrer">
                    {doc.path} ↗
                  </a>
                ) : (
                  doc.path
                )}
              </div>
            )}
          </div>
          <button type="button" onClick={onClose} aria-label="Close document preview" style={styles.closeBtn}>
            Close
          </button>
        </header>

        {jumpSections.length > 0 && (
          <nav aria-label="Document sections" style={styles.sectionsBar}>
            {jumpSections.slice(0, 12).map((s) => (
              <button
                key={s.id}
                type="button"
                style={styles.sectionChip}
                onClick={() => s.line_start && jumpToLine(s.line_start)}
                title={s.path || s.title}
              >
                {s.title || s.path}
              </button>
            ))}
          </nav>
        )}

        <div style={styles.body}>
          {loading && <p style={styles.status}>Loading document…</p>}
          {error && <p style={styles.error}>{error}</p>}
          {!loading && !error && doc && lines.length === 0 && (
            <p style={styles.status}>No text stored for this document.</p>
          )}
          {!loading && !error && lines.length > 0 && (
            <div style={styles.codeWrap} role="document">
              {lines.map((line, i) => {
                const ln = i + 1;
                const highlighted = rangeStart !== null && rangeEnd !== null && ln >= rangeStart && ln <= rangeEnd;
                return (
                  <div
                    key={ln}
                    ref={(node) => {
                      if (node) lineRefs.current.set(ln, node);
                      else lineRefs.current.delete(ln);
                    }}
                    data-line={ln}
                    data-highlighted={highlighted ? "true" : undefined}
                    style={{ ...styles.lineRow, ...(highlighted ? styles.lineHighlighted : {}) }}
                  >
                    <span style={{ ...styles.lineNo, ...(highlighted ? styles.lineNoHighlighted : {}) }}>{ln}</span>
                    <span style={styles.lineText}>{line || " "}</span>
                  </div>
                );
              })}
            </div>
          )}
          {!loading && !error && doc?.assets && doc.assets.length > 0 && (
            <div style={styles.assetsWrap}>
              <ImageStrip images={doc.assets} />
            </div>
          )}
        </div>
      </aside>
    </div>
  );
}

const styles: Record<string, React.CSSProperties> = {
  backdrop: {
    position: "fixed",
    inset: 0,
    background: theme.overlay,
    display: "flex",
    justifyContent: "flex-end",
    zIndex: 1000,
  },
  drawer: {
    width: "min(760px, 94vw)",
    height: "100%",
    background: theme.bgElevated,
    color: theme.text,
    borderLeft: `1px solid ${theme.border}`,
    boxShadow: theme.shadow,
    display: "flex",
    flexDirection: "column",
    overflow: "hidden",
  },
  header: {
    display: "flex",
    alignItems: "flex-start",
    justifyContent: "space-between",
    gap: 12,
    padding: "0.9rem 1.1rem",
    borderBottom: `1px solid ${theme.border}`,
    background: theme.bgCard,
  },
  headerText: { minWidth: 0, flex: 1 },
  titleRow: { display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" },
  title: { margin: 0, fontSize: 17, fontFamily: theme.serif, fontWeight: 500, overflowWrap: "anywhere" },
  path: { marginTop: 4, fontSize: 12, fontFamily: theme.mono, color: theme.textMuted, overflowWrap: "anywhere" },
  sensitiveBadge: {
    fontSize: 11,
    fontWeight: 600,
    padding: "0.1rem 0.45rem",
    borderRadius: radius,
    background: theme.amberBg,
    color: theme.amber,
  },
  rangeBadge: {
    fontSize: 11,
    fontFamily: theme.mono,
    fontWeight: 600,
    padding: "0.1rem 0.45rem",
    borderRadius: radius,
    background: theme.citeSoft,
    color: theme.cite,
  },
  closeBtn: {
    flexShrink: 0,
    padding: "0.35rem 0.7rem",
    borderRadius: radius,
    border: `1px solid ${theme.border}`,
    background: theme.buttonBg,
    color: theme.text,
    cursor: "pointer",
    fontSize: 12,
  },
  sectionsBar: {
    display: "flex",
    gap: 6,
    flexWrap: "wrap",
    padding: "0.5rem 1.1rem",
    borderBottom: `1px solid ${theme.borderSoft}`,
    background: theme.bg,
  },
  sectionChip: {
    padding: "0.2rem 0.5rem",
    borderRadius: radius,
    border: `1px solid ${theme.border}`,
    background: theme.bgCard,
    color: theme.textMuted,
    cursor: "pointer",
    fontSize: 11,
    maxWidth: 220,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  body: {
    flex: 1,
    overflow: "auto",
    padding: "0.85rem 1.1rem",
  },
  status: { margin: 0, fontSize: 13, color: theme.textMuted },
  error: { margin: 0, fontSize: 13, color: theme.red },
  codeWrap: {
    fontFamily: theme.mono,
    fontSize: 12.5,
    lineHeight: 1.55,
    border: `1px solid ${theme.borderSoft}`,
    borderRadius: radius,
    background: theme.bgCard,
    overflowX: "auto",
  },
  lineRow: {
    display: "flex",
    gap: 12,
    padding: "0.05rem 0.65rem",
  },
  lineHighlighted: {
    background: theme.citeSoft,
  },
  lineNo: {
    width: 40,
    flexShrink: 0,
    textAlign: "right",
    color: theme.textDim,
    userSelect: "none",
  },
  lineNoHighlighted: {
    color: theme.cite,
    fontWeight: 600,
  },
  lineText: {
    whiteSpace: "pre-wrap",
    overflowWrap: "anywhere",
    flex: 1,
    minWidth: 0,
  },
  assetsWrap: {
    marginTop: 12,
  },
};
