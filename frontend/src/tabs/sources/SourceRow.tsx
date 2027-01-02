import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { sensitiveHint } from "../../sharingText";
import { SHARING_QUERY_KEY } from "../../sharingText";
import { api, errMsg } from "../../api";
import { theme, commonStyles, radius } from "../../theme";
import type { Job, Source } from "../../types";
import { JobStopButton, StopNoteLine } from "../../JobStopButton";
import { useJobStop } from "../../useJobStop";
import { SourceEditForm } from "./SourceForm";
import { docCountLabel, sourceHealth, type HealthTone } from "./sourceHealth";

function jobLabel(job: Job): string {
  if (job.status === "pending") return `Queued ${job.kind} #${job.id}`;
  const verb = job.kind === "reclassify" ? "Reclassifying" : job.kind === "embed" ? "Embedding" : "Syncing";
  if (job.total > 0) {
    // `processed/total` counts files scanned; `result.items` is the live
    // changed count, so "514/514 · 3 changed" can't read as a full re-sync.
    const changed = job.result?.items;
    const suffix = typeof changed === "number" ? ` · ${changed} changed` : "";
    return `${verb} #${job.id}… ${job.processed}/${job.total}${suffix}`;
  }
  return `${verb} #${job.id}…`;
}

const TONE_STYLE: Record<HealthTone, React.CSSProperties> = {
  ok: { background: theme.greenBg, color: theme.greenText },
  busy: { background: theme.blueBg, color: theme.text },
  warn: { background: theme.amberBg, color: theme.amber },
  bad: { background: theme.redBg, color: theme.redText },
  idle: { background: theme.mutedBg, color: theme.textMuted },
};

const LABEL_ALLOWS: Record<string, string> = {
  public: "answerable in shared/public scope",
};

/** B37: one source row — status, every active job with its own Stop
 * control (R30.4), actions, inline edit form. */
export function SourceRow({
  source,
  config,
  jobs,
  onChanged,
  onOpen,
}: {
  source: Source;
  config: Record<string, string>;
  /** All pending/running jobs of this source, oldest first. */
  jobs: Job[];
  onChanged: () => void;
  /** R49.9: opens the source's Library page (documents, images, jobs). */
  onOpen?: () => void;
}) {
  const [editing, setEditing] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  // R30.1: disable both triggers while the POST is in flight — the jobs poll
  // lags the click by up to one interval, so without this a second click
  // slips through (the backend 409s it, but the button should never be live).
  const [busy, setBusy] = useState(false);
  const queryClient = useQueryClient();
  // R35.6: a Sensitive source's hint reflects the effective sharing state.
  const sharing = useQuery({
    queryKey: SHARING_QUERY_KEY,
    queryFn: api.getSensitiveSharing,
    enabled: source.label === "sensitive",
    staleTime: 30_000,
    retry: false,
  });
  const stopper = useJobStop(onChanged);
  // R30.1: sync + reclassify share one slot per source; embed jobs don't block them.
  const syncJob = jobs.find((j) => j.kind === "sync" || j.kind === "reclassify");
  // R50.39: document count per row — the `GET /items` total for this source
  // (one row fetched); re-read when a sync lands.
  const docs = useQuery({
    queryKey: ["source-doc-count", source.id, source.last_synced_at],
    queryFn: () => api.listItems({ source_id: source.id, limit: 1 }).then((r) => r.total),
    staleTime: 30_000,
    retry: false,
  });
  const health = sourceHealth(source, jobs);
  const docLabel = docCountLabel(docs.data);

  function configSummary(): string {
    if (source.connector === "folder") return config.path ? config.path : "folder source";
    if (source.connector === "gdrive") return config.folder_id ? `Drive: ${config.folder_id.slice(0, 10)}…` : "Drive source";
    if (source.connector === "linear") {
      const team = config.team || config.project;
      return team ? `Linear: ${team}` : "Linear source";
    }
    if (source.connector === "miro") {
      const parts = [
        config.boards ? `boards: ${config.boards}` : "",
        config.team_id ? `team: ${config.team_id}` : "",
      ].filter(Boolean);
      return parts.length ? `Miro: ${parts.join(" · ")}` : "Miro source";
    }
    if (source.connector === "github") {
      const parts = [
        config.repos ? config.repos : "",
        config.orgs ? `org: ${config.orgs}` : "",
      ].filter(Boolean);
      return parts.length ? `GitHub: ${parts.join(" · ")}` : "GitHub source";
    }
    if (source.connector === "notion") {
      return config.root_ids ? `Notion: ${config.root_ids.slice(0, 32)}` : "Notion workspace";
    }
    if (source.connector === "confluence") {
      const parts = [config.base_url, config.spaces].filter(Boolean);
      return parts.length ? `Confluence: ${parts.join(" · ")}` : "Confluence source";
    }
    if (source.connector === "slack") {
      const mode = config.export_path ? `export: ${config.export_path}` : config.channels ? `#${config.channels}` : "live workspace";
      return `Slack: ${mode.slice(0, 48)}`;
    }
    if (source.connector === "rest") return config.base_url ? (config.base_url + (config.list_path ?? "")).slice(0, 48) : "REST source";
    if (source.connector === "jira") {
      const parts = [config.base_url, config.project].filter(Boolean);
      return parts.length ? parts.join(" · ") : "Jira source";
    }
    return `${source.connector} source`;
  }

  async function startJob(id: number, kind: "sync" | "reclassify") {
    if (busy || syncJob) return;
    try {
      setBusy(true);
      setActionError(null);
      if (kind === "sync") await api.syncSource(id);
      else await api.reclassifySource(id);
      onChanged();
      // Refetch jobs immediately instead of waiting for the next poll tick,
      // so the row flips to Syncing… before a second click can land.
      await queryClient.invalidateQueries({ queryKey: ["jobs"] });
    } catch (e) {
      // R30.1: a 409 here names the live job ("…already active…(job N)").
      setActionError(errMsg(e));
    } finally {
      setBusy(false);
    }
  }

  async function deleteSource(id: number, name: string) {
    if (!window.confirm(`Delete source "${name}"? Its synced items, entities and jobs are removed for good. This cannot be undone.`)) return;
    try {
      setActionError(null);
      await api.deleteSource(id);
      onChanged();
      void queryClient.invalidateQueries({ queryKey: ["sources"] });
    } catch (e) {
      setActionError(errMsg(e));
    }
  }

  return (
    <li
      style={{
        background: theme.bgCard,
        border: `1px solid ${theme.border}`,
        borderRadius: radius,
        padding: "0.6rem 0.9rem",
      }}
    >
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12 }}>
        <div style={{ flex: 1, minWidth: 0 }}>
          <div style={{ fontWeight: 600 }}>
            {onOpen ? (
              <a
                href={`#/library/${source.id}`}
                onClick={(e) => {
                  e.preventDefault();
                  onOpen();
                }}
                style={{ color: theme.text }}
              >
                {source.name}
              </a>
            ) : (
              source.name
            )}
            <span title={health.detail} style={{ ...styles.health, ...TONE_STYLE[health.tone] }}>
              {health.label}
            </span>
          </div>
        <div style={{ fontSize: 12, color: theme.textMuted }}>
          {docLabel && <>{docLabel} · </>}
          {source.connector} · last sync: {source.last_synced_at ? new Date(source.last_synced_at).toLocaleString() : "never"}
        </div>
        <div style={{ fontSize: 12, fontFamily: theme.mono, color: theme.textMuted, marginTop: 2, overflowWrap: "anywhere" }} title={configSummary()}>
          {configSummary()}
        </div>
        {source.label !== "internal" && (
          <div style={{ fontSize: 11, color: source.label === "sensitive" ? theme.amber : theme.textMuted, marginTop: 2 }}>
            label: {source.label} · {LABEL_ALLOWS[source.label] ?? sensitiveHint(sharing.data)}
          </div>
        )}
          {jobs.map((job) => (
            <div key={job.id} style={{ marginTop: 6 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <span style={{ fontSize: 12, color: theme.accentAlt }}>{jobLabel(job)}</span>
                <JobStopButton job={job} sourceName={source.name} busy={stopper.inFlight.has(job.id)} onStop={stopper.stop} />
              </div>
              {job.total > 0 && (
                <div style={{ height: 6, borderRadius: radius, background: theme.border, marginTop: 4, overflow: "hidden" }}>
                  <div
                    style={{
                      height: "100%",
                      width: `${Math.min(100, (job.processed / job.total) * 100)}%`,
                      background: theme.blue,
                      transition: "width 0.3s",
                    }}
                  />
                </div>
              )}
            </div>
          ))}
          {Object.entries(stopper.notes).map(([id, note]) => (
            <StopNoteLine key={id} note={note} />
          ))}
          {source.last_error && (
            <div style={{ fontSize: 12, color: theme.red, marginTop: 2 }} title={source.last_error}>
              {source.last_error.slice(0, 120)}
            </div>
          )}
          {actionError && (
            <div style={{ fontSize: 12, color: theme.red, marginTop: 4 }} title={actionError}>
              Action failed: {actionError.slice(0, 200)}
            </div>
          )}
        </div>
        <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
          <button onClick={() => setEditing((v) => !v)} style={commonStyles.button}>
            {editing ? "Editing…" : "Edit"}
          </button>
          <button onClick={() => startJob(source.id, "sync")} disabled={!!syncJob || busy} style={commonStyles.button}>
            {syncJob?.kind === "sync" ? "Syncing…" : "Sync now"}
          </button>
          <button onClick={() => startJob(source.id, "reclassify")} disabled={!!syncJob || busy} style={commonStyles.button}>
            {syncJob?.kind === "reclassify" ? "Reclassifying…" : "Reclassify"}
          </button>
        </div>
      </div>
      {/* R50.39: Delete is not a peer of Sync/Edit — a quiet destructive link
          on its own line, away from the everyday cluster. */}
      <div style={styles.deleteRow}>
        <button
          onClick={() => deleteSource(source.id, source.name)}
          disabled={jobs.length > 0}
          title={jobs.length > 0 ? "Stop the active jobs first" : "Delete this source and its synced data"}
          style={{ ...styles.deleteLink, opacity: jobs.length > 0 ? 0.5 : 1, cursor: jobs.length > 0 ? "not-allowed" : "pointer" }}
        >
          Delete source…
        </button>
      </div>
      {editing && (
        <SourceEditForm
          source={source}
          config={config}
          onSaved={() => {
            setEditing(false);
            onChanged();
            void queryClient.invalidateQueries({ queryKey: ["sources"] });
          }}
          onCancel={() => setEditing(false)}
        />
      )}
    </li>
  );
}

const styles: Record<string, React.CSSProperties> = {
  health: { marginLeft: 8, fontSize: 11, padding: "0.1rem 0.5rem", borderRadius: radius, fontWeight: 600, whiteSpace: "nowrap" },
  deleteRow: { display: "flex", justifyContent: "flex-end", marginTop: 4 },
  deleteLink: { background: "none", border: "none", padding: 0, color: theme.red, textDecoration: "underline", fontSize: 12 },
};
