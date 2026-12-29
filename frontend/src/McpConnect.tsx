import { useCallback, useEffect, useState } from "react";
import { api, errMsg } from "./api";
import { theme, radius } from "./theme";
import type { McpClient, McpInfo } from "./types";

const LOOPBACK_HOSTS = new Set(["localhost", "127.0.0.1", "::1", "[::1]"]);

/** R51.15: true when served from a non-loopback host (e.g. a Team container
 *  or LAN/HTTPS deployment), so desktop agents connect from the user's
 *  laptop over Streamable HTTP rather than spawning local stdio. */
// eslint-disable-next-line react-refresh/only-export-components
export function isRemoteDeployment(hostname?: string): boolean {
  const raw = hostname ?? window.location?.hostname ?? "";
  const h = raw.trim().toLowerCase();
  if (!h) {
    try {
      const parsed = new URL(window.location?.origin ?? "").hostname.toLowerCase();
      return parsed !== "" && !LOOPBACK_HOSTS.has(parsed);
    } catch {
      return false;
    }
  }
  return !LOOPBACK_HOSTS.has(h);
}

/**
 * R20.9 / R51.15 — "Agent access (MCP)" card. Used by AgentsTab and the
 * onboarding wizard: one-click Connect/Disconnect for detected local clients
 * on loopback, or Streamable HTTP laptop connect snippets when running
 * remotely (or toggled on for remote laptops / Team auth).
 */
export function McpConnectCard({ authEnabled = false }: { authEnabled?: boolean }) {
  const remoteHost = isRemoteDeployment();
  const [mcp, setMcp] = useState<McpInfo | null>(null);
  const [clients, setClients] = useState<McpClient[]>([]);
  // R49.9: undetected agents fold into one line until asked for.
  const [showAll, setShowAll] = useState(false);
  const [remoteToggle, setRemoteToggle] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [notes, setNotes] = useState<Record<string, string>>({});
  const [copied, setCopied] = useState<string | null>(null);
  const [skillBusy, setSkillBusy] = useState(false);
  const [skillError, setSkillError] = useState<string | null>(null);

  const showRemote = remoteHost || authEnabled || remoteToggle;

  const refresh = useCallback(() => {
    api.systemMcp().then(setMcp).catch(() => {});
    if (!remoteHost) {
      api.mcpClients().then((r) => setClients(r.clients)).catch(() => {});
    }
  }, [remoteHost]);

  useEffect(() => {
    refresh();
    const timer = setInterval(refresh, 15000);
    return () => clearInterval(timer);
  }, [refresh]);

  const backendUrl = window.location.origin;
  const defaultBackend = backendUrl === "http://127.0.0.1:8000" || backendUrl === "http://localhost:8000";
  const env = defaultBackend ? undefined : { ANCHOR_BACKEND_URL: backendUrl };
  const command = mcp?.command ?? "";
  const args = mcp?.args ?? ["mcp"];
  const shellArg = (a: string) => (/\s/.test(a) ? `"${a}"` : a);
  const claudeLine = command ? `claude mcp add anchorcore -- "${command}" ${args.map(shellArg).join(" ")}` : "";
  const mcpServersJson = command
    ? JSON.stringify(
        {
          mcpServers: {
            anchorcore: {
              command,
              args,
              ...(env ? { env } : {}),
            },
          },
        },
        null,
        2
      )
    : "";
  const opencodeJson = command
    ? JSON.stringify(
        {
          mcp: {
            servers: {
              anchorcore: {
                type: "local",
                command: [command, ...args],
                ...(env ? { environment: env } : {}),
              },
            },
          },
        },
        null,
        2
      )
    : "";

  const mcpEndpoint = `${backendUrl}/mcp`;
  const remoteClaudeLine = `claude mcp add --transport http anchorcore ${mcpEndpoint} --header "Authorization: Bearer <YOUR_API_TOKEN>"`;
  const remoteJson = JSON.stringify(
    {
      mcpServers: {
        anchorcore: {
          url: mcpEndpoint,
          headers: {
            Authorization: "Bearer <YOUR_API_TOKEN>",
          },
        },
      },
    },
    null,
    2
  );

  const copy = (label: string, text: string) => {
    navigator.clipboard
      ?.writeText(text)
      .then(() => {
        setCopied(label);
        setTimeout(() => setCopied(null), 1500);
      })
      .catch(() => {});
  };

  const downloadAskDocsSkill = async () => {
    setSkillBusy(true);
    setSkillError(null);
    try {
      const text = await api.fetchSkill("ask-docs");
      const url = URL.createObjectURL(new Blob([text], { type: "text/markdown" }));
      const a = document.createElement("a");
      a.href = url;
      a.download = "ask-docs-SKILL.md";
      a.click();
      URL.revokeObjectURL(url);
    } catch (e) {
      setSkillError(errMsg(e));
    } finally {
      setSkillBusy(false);
    }
  };

  const act = async (id: string, action: "connect" | "disconnect") => {
    setBusy(id);
    setNotes((n) => ({ ...n, [id]: "" }));
    try {
      const r = action === "connect" ? await api.mcpConnect(id) : await api.mcpDisconnect(id);
      const note = r.ok
        ? r.method === "cli"
          ? "Done. Restart your agent to pick it up."
          : `Written to ${r.config_path ?? "config"}. Restart your agent.`
        : r.error ?? "Failed";
      setNotes((n) => ({ ...n, [id]: note }));
    } catch (e) {
      setNotes((n) => ({ ...n, [id]: errMsg(e) }));
    } finally {
      setBusy(null);
      refresh();
    }
  };

  return (
    <div style={{ ...styles.card, marginBottom: 16 }}>
      <div style={styles.cardTitle}>Agent access (MCP)</div>
      <div style={{ fontSize: 13, marginBottom: 6 }}>
        Claude Code, Claude Desktop, Cursor, opencode, Codex: same memory, same citations, no browser.
      </div>
      {showRemote ? (
        <div style={{ marginTop: 8 }}>
          <div style={{ fontSize: 13, fontWeight: 600, marginBottom: 4 }}>
            Connect from your laptop (Streamable HTTP MCP)
          </div>
          <div style={{ fontSize: 12, color: theme.textMuted, marginBottom: 8 }}>
            Create a read-only API token below, then point your laptop&apos;s coding agent at this server&apos;s MCP endpoint.
          </div>

          <div style={styles.fieldLabel}>MCP endpoint</div>
          <div style={{ display: "flex", gap: 8, alignItems: "center", marginBottom: 8 }}>
            <code style={styles.code}>{mcpEndpoint}</code>
            <button onClick={() => copy("endpoint", mcpEndpoint)} style={styles.clientButton}>
              {copied === "endpoint" ? "Copied" : "Copy"}
            </button>
          </div>

          <div style={styles.fieldLabel}>Claude Code CLI</div>
          <div style={{ display: "flex", gap: 8, alignItems: "center", marginBottom: 8 }}>
            <code style={styles.code}>{remoteClaudeLine}</code>
            <button onClick={() => copy("remote-cmd", remoteClaudeLine)} style={styles.clientButton}>
              {copied === "remote-cmd" ? "Copied" : "Copy"}
            </button>
          </div>

          <div style={styles.fieldLabel}>Cursor / Windsurf / Antigravity / VS Code (JSON)</div>
          <pre style={styles.pre}>{remoteJson}</pre>
          <div style={{ display: "flex", gap: 8, alignItems: "center", marginTop: 6, flexWrap: "wrap" }}>
            <button onClick={() => copy("remote-json", remoteJson)} style={styles.clientButton}>
              {copied === "remote-json" ? "Copied" : "Copy JSON"}
            </button>
            <button
              onClick={downloadAskDocsSkill}
              disabled={skillBusy}
              style={{ ...styles.clientButton, background: theme.bgHover, border: `1px solid ${theme.border}` }}
            >
              {skillBusy ? "Downloading…" : "Download ask-docs SKILL.md"}
            </button>
          </div>
          {skillError && (
            <div style={{ fontSize: 12, color: theme.red, marginTop: 6 }}>{skillError}</div>
          )}

          {!remoteHost && !authEnabled && (
            <div style={{ marginTop: 8 }}>
              <button onClick={() => setRemoteToggle(false)} style={styles.linkButton}>
                Back to local desktop setup
              </button>
            </div>
          )}

          <div style={{ fontSize: 12, color: theme.textMuted, marginTop: 8 }}>
            Read-only tools: search, ask, decisions, actions, documents, outlines and more. Every call is audited.
            {mcp && mcp.calls > 0 && (
              <span>
                {" "}· {mcp.calls} {mcp.calls === 1 ? "call" : "calls"} audited
                {mcp.last_call_at ? `, last ${new Date(mcp.last_call_at).toLocaleString()}` : ""}
              </span>
            )}
          </div>
        </div>
      ) : mcp === null || !command ? (
        <div style={{ fontSize: 12, color: theme.textMuted }}>Checking MCP mode…</div>
      ) : (
        <>
          {clients.filter((c) => showAll || c.detected || c.connected).map((c) => (
            <div key={c.id} style={styles.clientRow}>
              <div style={{ flex: 1, minWidth: 0 }}>
                <div style={{ fontSize: 13 }}>
                  {c.name}{" "}
                  <span style={{ fontSize: 11, color: c.connected ? theme.green : c.detected ? theme.textMuted : theme.textDim }}>
                    {c.connected ? "connected" : c.detected ? "detected" : "not detected"}
                  </span>
                </div>
                {notes[c.id] && (
                  <div style={{ fontSize: 11, color: theme.textMuted, marginTop: 2, wordBreak: "break-all" }}>{notes[c.id]}</div>
                )}
              </div>
              {c.connected ? (
                <button disabled={busy === c.id} onClick={() => act(c.id, "disconnect")} style={styles.clientButton}>
                  {busy === c.id ? "…" : "Disconnect"}
                </button>
              ) : (
                <button
                  disabled={busy === c.id || !c.detected}
                  title={c.detected ? "" : `Not found on this machine${c.config_path ? ` (looked for ${c.config_path})` : ""}`}
                  onClick={() => act(c.id, "connect")}
                  style={{ ...styles.clientButton, background: theme.accent, color: theme.onAccent, opacity: c.detected ? 1 : 0.5 }}
                >
                  {busy === c.id ? "…" : "Connect"}
                </button>
              )}
            </div>
          ))}
          <MissingClients clients={clients} shown={showAll} onShow={() => setShowAll(true)} />

          <details style={{ marginTop: 10 }}>
            <summary style={styles.summary}>Manual setup (command / JSON)</summary>
            <div style={{ fontSize: 12, color: theme.textMuted, margin: "6px 0 4px" }}>
              The exact command (runs this app in stdio MCP mode, no separate binary):
            </div>
            <div style={{ display: "flex", gap: 8, alignItems: "center", marginBottom: 6 }}>
              <code style={styles.code}>{claudeLine}</code>
              <button onClick={() => copy("cmd", claudeLine)} style={styles.clientButton}>
                {copied === "cmd" ? "Copied" : "Copy"}
              </button>
            </div>
            <details>
              <summary style={styles.summary}>Claude Desktop / Cursor config (JSON)</summary>
              <pre style={styles.pre}>{mcpServersJson}</pre>
              <button onClick={() => copy("cmdjson", mcpServersJson)} style={{ ...styles.clientButton, marginTop: 6 }}>
                {copied === "cmdjson" ? "Copied" : "Copy JSON"}
              </button>
            </details>
            <details>
              <summary style={styles.summary}>opencode config (mcp.servers, V2)</summary>
              <pre style={styles.pre}>{opencodeJson}</pre>
              <button onClick={() => copy("ocjson", opencodeJson)} style={{ ...styles.clientButton, marginTop: 6 }}>
                {copied === "ocjson" ? "Copied" : "Copy JSON"}
              </button>
            </details>
          </details>
          <div style={{ fontSize: 12, color: theme.textMuted, marginTop: 6 }}>
            Read-only tools: search, ask, decisions, actions, documents, outlines and more. Every call is audited.
            {mcp.calls > 0 && (
              <span>
                {" "}· {mcp.calls} {mcp.calls === 1 ? "call" : "calls"} audited
                {mcp.last_call_at ? `, last ${new Date(mcp.last_call_at).toLocaleString()}` : ""}
              </span>
            )}
            {" · "}
            <button onClick={() => setRemoteToggle(true)} style={styles.linkButton}>
              Connect a remote laptop
            </button>
          </div>
        </>
      )}
    </div>
  );
}

/** "Cursor · Codex not found on this computer (show)" — one line, not rows of disabled buttons. */
function MissingClients({ clients, shown, onShow }: { clients: McpClient[]; shown: boolean; onShow: () => void }) {
  const missing = clients.filter((c) => !c.detected && !c.connected);
  if (shown || missing.length === 0) return null;
  return (
    <div style={{ fontSize: 12, color: theme.textDim, padding: "0.35rem 0" }}>
      {missing.map((c) => c.name).join(" · ")} not found on this computer{" "}
      <button onClick={onShow} style={styles.linkButton}>
        show
      </button>
    </div>
  );
}

const styles: Record<string, React.CSSProperties> = {
  card: { background: theme.bgCard, border: `1px solid ${theme.border}`, borderRadius: radius, padding: "0.7rem 0.9rem" },
  cardTitle: { fontWeight: 600, marginBottom: 4 },
  fieldLabel: { fontSize: 12, color: theme.textMuted, marginBottom: 4 },
  clientRow: { display: "flex", alignItems: "center", gap: 8, padding: "0.35rem 0", borderBottom: `1px solid ${theme.border}` },
  clientButton: { padding: "0.35rem 0.7rem", borderRadius: radius, border: "none", background: theme.buttonBg, color: theme.text, cursor: "pointer", fontSize: 12, flexShrink: 0 },
  linkButton: { background: "none", border: "none", padding: 0, color: theme.text, textDecoration: "underline", cursor: "pointer", fontSize: 12 },
  code: { flex: 1, fontSize: 12, background: theme.bgElevated, border: `1px solid ${theme.border}`, borderRadius: radius, padding: "0.5rem 0.75rem", wordBreak: "break-all" },
  pre: { margin: "6px 0 0", padding: "0.5rem 0.75rem", fontSize: 12, background: theme.bgElevated, border: `1px solid ${theme.border}`, borderRadius: radius, overflowX: "auto" },
  summary: { fontSize: 12, color: theme.textMuted, cursor: "pointer" },
};
