import { useEffect, useState, type FormEvent } from "react";
import { api, errMsg } from "../../api";
import { commonStyles, radius, theme } from "../../theme";
import type { ApiToken, CreatedApiToken } from "../../types";
import { useProjects } from "../../useProjects";
import { agentCard } from "./cardStyles";

/** R51.15: revocable, long-lived read-only API tokens for Streamable HTTP MCP
 *  and REST agents. Hidden when Team auth is disabled so Personal mode stays
 *  uncluttered. */
export function ApiTokensCard({ authEnabled }: { authEnabled?: boolean }) {
  const { projects } = useProjects();
  const [detectedAuth, setDetectedAuth] = useState<boolean>(authEnabled ?? false);
  const [tokens, setTokens] = useState<ApiToken[] | null>(null);
  const [name, setName] = useState("");
  const [projectId, setProjectId] = useState<string>("");
  const [publicOnly, setPublicOnly] = useState(false);
  const [creating, setCreating] = useState(false);
  const [revokingId, setRevokingId] = useState<number | null>(null);
  const [createdToken, setCreatedToken] = useState<CreatedApiToken | null>(null);
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const active = authEnabled !== undefined ? authEnabled : detectedAuth;

  useEffect(() => {
    if (authEnabled !== undefined) return;
    let cancelled = false;
    api
      .authStatus()
      .then((res) => {
        if (!cancelled) setDetectedAuth(res.enabled);
      })
      .catch(() => {
        if (!cancelled) setDetectedAuth(false);
      });
    return () => {
      cancelled = true;
    };
  }, [authEnabled]);

  useEffect(() => {
    if (!active) return;
    let cancelled = false;
    api
      .listApiTokens()
      .then((list) => {
        if (!cancelled) setTokens(list);
      })
      .catch((e) => {
        if (!cancelled) {
          setError(errMsg(e));
          setTokens([]);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [active]);

  if (!active) return null;

  const projectName = (pid: number | null) => {
    if (pid === null) return "All projects";
    return projects.find((p) => p.id === pid)?.name ?? `Project #${pid}`;
  };

  const handleCreate = async (e: FormEvent) => {
    e.preventDefault();
    const trimmed = name.trim();
    if (!trimmed) return;
    setCreating(true);
    setError(null);
    try {
      const minted = await api.createApiToken({
        name: trimmed,
        project_id: projectId ? Number(projectId) : null,
        public_only: publicOnly,
      });
      setCreatedToken(minted);
      setCopied(false);
      setName("");
      setProjectId("");
      setPublicOnly(false);
      setTokens((prev) => [minted, ...(prev ?? []).filter((t) => t.id !== minted.id)]);
    } catch (err) {
      setError(errMsg(err));
    } finally {
      setCreating(false);
    }
  };

  const handleRevoke = async (id: number) => {
    setRevokingId(id);
    setError(null);
    try {
      await api.revokeApiToken(id);
      setTokens((prev) =>
        (prev ?? []).map((t) => (t.id === id ? { ...t, revoked_at: t.revoked_at ?? new Date().toISOString() } : t))
      );
      if (createdToken?.id === id) setCreatedToken(null);
    } catch (err) {
      setError(errMsg(err));
    } finally {
      setRevokingId(null);
    }
  };

  const copyToken = (token: string) => {
    navigator.clipboard
      ?.writeText(token)
      .then(() => {
        setCopied(true);
        setTimeout(() => setCopied(false), 1500);
      })
      .catch(() => {});
  };

  return (
    <div style={agentCard.card}>
      <div style={agentCard.title}>API tokens</div>
      <div style={agentCard.intro}>
        Revocable read-only tokens for remote MCP and REST agents. Tokens never inherit UI privileges.
      </div>

      {createdToken && (
        <div role="status" style={styles.mintedBanner}>
          <div style={{ fontSize: 13, fontWeight: 600, marginBottom: 4 }}>
            Token created: {createdToken.name}
          </div>
          <div style={{ fontSize: 12, color: theme.textMuted, marginBottom: 6 }}>
            Copy this token now — it is shown once and cannot be retrieved again.
          </div>
          <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
            <code style={styles.tokenCode}>{createdToken.token}</code>
            <button
              type="button"
              onClick={() => copyToken(createdToken.token)}
              style={{ ...styles.button, background: theme.accent, color: theme.onAccent }}
            >
              {copied ? "Copied" : "Copy"}
            </button>
            <button
              type="button"
              onClick={() => setCreatedToken(null)}
              style={styles.button}
            >
              Dismiss
            </button>
          </div>
        </div>
      )}

      <form onSubmit={handleCreate} style={styles.form}>
        <input
          type="text"
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder="Token name (e.g. Alex laptop)"
          aria-label="Token name"
          disabled={creating}
          style={{ ...commonStyles.input, flex: "1 1 180px", fontSize: 13 }}
        />
        <select
          value={projectId}
          onChange={(e) => setProjectId(e.target.value)}
          aria-label="Project scope"
          disabled={creating}
          style={{ ...commonStyles.input, fontSize: 13 }}
        >
          <option value="">All projects</option>
          {projects.map((p) => (
            <option key={p.id} value={String(p.id)}>
              {p.name}
            </option>
          ))}
        </select>
        <label style={styles.checkboxLabel}>
          <input
            type="checkbox"
            checked={publicOnly}
            onChange={(e) => setPublicOnly(e.target.checked)}
            disabled={creating}
          />
          Public only
        </label>
        <button
          type="submit"
          disabled={creating || !name.trim()}
          style={{
            ...styles.button,
            background: theme.accent,
            color: theme.onAccent,
            opacity: creating || !name.trim() ? 0.5 : 1,
          }}
        >
          {creating ? "Creating…" : "Create token"}
        </button>
      </form>

      {error && (
        <div role="alert" style={{ fontSize: 12, color: theme.red, marginTop: 8 }}>
          {error}
        </div>
      )}

      <div style={{ marginTop: 10 }}>
        {tokens === null ? (
          <div style={{ fontSize: 12, color: theme.textMuted }}>Loading tokens…</div>
        ) : tokens.length === 0 ? (
          <div style={{ fontSize: 12, color: theme.textMuted }}>No API tokens yet.</div>
        ) : (
          tokens.map((t) => {
            const revoked = Boolean(t.revoked_at);
            return (
              <div key={t.id} style={styles.row}>
                <div style={{ flex: 1, minWidth: 0 }}>
                  <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
                    <span style={{ fontSize: 13, fontWeight: 600, opacity: revoked ? 0.6 : 1 }}>
                      {t.name}
                    </span>
                    <code style={styles.prefix}>{t.token_prefix}…</code>
                    <span style={styles.badge}>{projectName(t.project_id)}</span>
                    {t.public_only && <span style={styles.badge}>Public only</span>}
                    {revoked && <span style={{ ...styles.badge, color: theme.red }}>Revoked</span>}
                  </div>
                  <div style={{ fontSize: 11, color: theme.textDim, marginTop: 2 }}>
                    Created {new Date(t.created_at).toLocaleDateString()}
                    {" · "}
                    {t.last_used_at ? `Last used ${new Date(t.last_used_at).toLocaleString()}` : "Never used"}
                  </div>
                </div>
                <button
                  type="button"
                  disabled={revoked || revokingId === t.id}
                  onClick={() => handleRevoke(t.id)}
                  style={{ ...styles.button, opacity: revoked || revokingId === t.id ? 0.5 : 1 }}
                >
                  {revokingId === t.id ? "Revoking…" : revoked ? "Revoked" : "Revoke"}
                </button>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}

const styles: Record<string, React.CSSProperties> = {
  mintedBanner: {
    marginTop: 8,
    marginBottom: 10,
    padding: "0.6rem 0.75rem",
    background: theme.amberBg,
    border: `1px solid ${theme.amber}`,
    borderRadius: radius,
  },
  tokenCode: {
    flex: "1 1 220px",
    fontSize: 12,
    fontFamily: theme.mono,
    background: theme.bgElevated,
    border: `1px solid ${theme.border}`,
    borderRadius: radius,
    padding: "0.4rem 0.6rem",
    wordBreak: "break-all",
  },
  form: {
    display: "flex",
    gap: 8,
    alignItems: "center",
    flexWrap: "wrap",
    marginTop: 8,
  },
  checkboxLabel: {
    display: "inline-flex",
    alignItems: "center",
    gap: 5,
    fontSize: 12,
    color: theme.text,
    cursor: "pointer",
  },
  button: {
    padding: "0.4rem 0.75rem",
    borderRadius: radius,
    border: "none",
    background: theme.buttonBg,
    color: theme.text,
    cursor: "pointer",
    fontSize: 12,
    flexShrink: 0,
  },
  row: {
    display: "flex",
    alignItems: "center",
    gap: 8,
    padding: "0.45rem 0",
    borderBottom: `1px solid ${theme.border}`,
  },
  prefix: {
    fontSize: 11,
    fontFamily: theme.mono,
    color: theme.textMuted,
    background: theme.bgElevated,
    border: `1px solid ${theme.border}`,
    borderRadius: radius,
    padding: "0.1rem 0.35rem",
  },
  badge: {
    fontSize: 11,
    color: theme.textMuted,
    background: theme.mutedBg,
    borderRadius: radius,
    padding: "0.1rem 0.4rem",
  },
};
