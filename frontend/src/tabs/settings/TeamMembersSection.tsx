import { useEffect, useState } from "react";
import { api, errMsg } from "../../api";
import { commonStyles, radius, theme } from "../../theme";
import type { CreatedPasswordReset, CreatedTeamInvite, TeamInvite, TeamUser } from "../../types";

/** R53.1: Admin-only Team lifecycle panel (list teammates, change roles,
 *  immediately deactivate/revoke tokens, issue one-time password resets & invites). */
export function TeamMembersSection({ currentUserEmail }: { currentUserEmail: string }) {
  const [users, setUsers] = useState<TeamUser[]>([]);
  const [invites, setInvites] = useState<TeamInvite[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<number | null>(null);
  const [inviteRole, setInviteRole] = useState<"member" | "admin">("member");
  const [inviteBusy, setInviteBusy] = useState(false);
  const [newInvite, setNewInvite] = useState<CreatedTeamInvite | null>(null);
  const [newReset, setNewReset] = useState<CreatedPasswordReset | null>(null);
  const [copied, setCopied] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    Promise.all([api.listUsers(), api.listInvites()])
      .then(([u, inv]) => {
        if (!active) return;
        setError(null);
        setUsers(u);
        setInvites(inv);
      })
      .catch((e) => {
        if (active) setError(errMsg(e));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, []);

  async function copyCode(code: string) {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(code);
      window.setTimeout(() => setCopied((cur) => (cur === code ? null : cur)), 2000);
    } catch {
      setCopied(null);
    }
  }

  async function updateUser(u: TeamUser, patch: { role?: "admin" | "member"; active?: boolean }) {
    setBusyId(u.id);
    setError(null);
    try {
      const updated = await api.patchUser(u.id, patch);
      setUsers((prev) => prev.map((row) => (row.id === updated.id ? updated : row)));
    } catch (e) {
      setError(errMsg(e));
    } finally {
      setBusyId(null);
    }
  }

  async function issueReset(u: TeamUser) {
    setBusyId(u.id);
    setError(null);
    try {
      const created = await api.createResetInvite(u.id);
      setNewReset(created);
    } catch (e) {
      setError(errMsg(e));
    } finally {
      setBusyId(null);
    }
  }

  async function createInvite() {
    setInviteBusy(true);
    setError(null);
    try {
      const created = await api.createInvite({ role: inviteRole });
      setNewInvite(created);
      const inv = await api.listInvites();
      setInvites(inv);
    } catch (e) {
      setError(errMsg(e));
    } finally {
      setInviteBusy(false);
    }
  }

  async function revokeInvite(id: number) {
    setError(null);
    try {
      await api.deleteInvite(id);
      setInvites((prev) => prev.filter((i) => i.id !== id));
    } catch (e) {
      setError(errMsg(e));
    }
  }

  if (loading) {
    return <p style={{ color: theme.textMuted }}>Loading team members…</p>;
  }

  const activeInvites = invites.filter((i) => !i.used_at);

  return (
    <div style={{ display: "grid", gap: 20 }}>
      <p style={{ margin: 0, fontSize: 14, color: theme.textMuted }}>
        Manage Team accounts, roles, one-time invite codes, and password resets. Deactivating a teammate immediately revokes their sessions and API tokens.
      </p>

      {error && (
        <div role="alert" style={styles.error}>
          {error}
        </div>
      )}

      {newReset && (
        <div role="status" style={styles.codeBox}>
          <div>
            <strong>Password reset code for {newReset.email}</strong> (shown once; expires {newReset.expires_at.slice(0, 16).replace("T", " ")} UTC)
          </div>
          <div style={styles.codeRow}>
            <code style={styles.code}>{newReset.code}</code>
            <button type="button" style={commonStyles.button} onClick={() => copyCode(newReset.code)}>
              {copied === newReset.code ? "Copied" : "Copy"}
            </button>
          </div>
          <div style={{ fontSize: 12, color: theme.textDim }}>
            Share this code privately. They can use it under &ldquo;Reset password with code&rdquo; on the sign-in screen.
          </div>
        </div>
      )}

      <div style={commonStyles.card}>
        <h3 style={styles.subhead}>Members ({users.length})</h3>
        <div style={{ display: "grid", gap: 10 }}>
          {users.map((u) => {
            const isSelf = u.email.toLowerCase() === currentUserEmail.toLowerCase();
            const busy = busyId === u.id;
            return (
              <div key={u.id} style={styles.row}>
                <div style={{ minWidth: 0, flex: "1 1 200px" }}>
                  <div style={{ fontWeight: 600, fontSize: 14 }}>
                    {u.email} {isSelf && <span style={styles.pill}>you</span>}
                    {!u.active && <span style={{ ...styles.pill, background: theme.redBg, color: theme.redText }}>disabled</span>}
                  </div>
                  <div style={{ fontSize: 12, color: theme.textDim }}>
                    {u.active_tokens} active API {u.active_tokens === 1 ? "token" : "tokens"}
                  </div>
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
                  <select
                    aria-label={`Role for ${u.email}`}
                    value={u.role}
                    disabled={busy || !u.active}
                    onChange={(e) => updateUser(u, { role: e.target.value as "admin" | "member" })}
                    style={{ ...commonStyles.input, width: "auto", padding: "4px 8px", fontSize: 13 }}
                  >
                    <option value="member">Member</option>
                    <option value="admin">Admin</option>
                  </select>
                  {u.active && (
                    <button type="button" disabled={busy} style={commonStyles.button} onClick={() => issueReset(u)}>
                      Reset password
                    </button>
                  )}
                  {!isSelf && (
                    <button
                      type="button"
                      disabled={busy}
                      style={commonStyles.button}
                      onClick={() => updateUser(u, { active: !u.active })}
                    >
                      {u.active ? "Deactivate" : "Reactivate"}
                    </button>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </div>

      <div style={commonStyles.card}>
        <h3 style={styles.subhead}>Invite a teammate</h3>
        <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
          <select
            aria-label="Invite role"
            value={inviteRole}
            onChange={(e) => setInviteRole(e.target.value as "member" | "admin")}
            style={{ ...commonStyles.input, width: "auto" }}
          >
            <option value="member">Member</option>
            <option value="admin">Admin</option>
          </select>
          <button
            type="button"
            disabled={inviteBusy}
            onClick={createInvite}
            style={{ ...commonStyles.button, background: theme.accent, color: theme.onAccent, borderColor: theme.accent }}
          >
            {inviteBusy ? "Creating…" : "Create invite code"}
          </button>
        </div>

        {newInvite && (
          <div role="status" style={{ ...styles.codeBox, marginTop: 12 }}>
            <div>
              <strong>One-time {newInvite.role} invite code</strong> (expires {newInvite.expires_at.slice(0, 16).replace("T", " ")} UTC)
            </div>
            <div style={styles.codeRow}>
              <code style={styles.code}>{newInvite.code}</code>
              <button type="button" style={commonStyles.button} onClick={() => copyCode(newInvite.code)}>
                {copied === newInvite.code ? "Copied" : "Copy"}
              </button>
            </div>
          </div>
        )}

        {activeInvites.length > 0 && (
          <div style={{ marginTop: 14, display: "grid", gap: 8 }}>
            <div style={{ fontSize: 12, fontWeight: 600, color: theme.textDim }}>Pending invites ({activeInvites.length})</div>
            {activeInvites.map((inv) => (
              <div key={inv.id} style={styles.row}>
                <span style={{ fontSize: 13 }}>
                  #{inv.id} · <strong>{inv.role}</strong> · expires {inv.expires_at.slice(0, 16).replace("T", " ")} UTC
                </span>
                <button type="button" style={commonStyles.button} onClick={() => revokeInvite(inv.id)}>
                  Revoke
                </button>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

const styles: Record<string, React.CSSProperties> = {
  subhead: { margin: "0 0 12px", fontSize: 15 },
  row: {
    display: "flex",
    flexWrap: "wrap",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 10,
    padding: "10px 12px",
    border: `1px solid ${theme.border}`,
    borderRadius: radius,
  },
  pill: {
    display: "inline-block",
    marginLeft: 6,
    padding: "1px 6px",
    borderRadius: 99,
    fontSize: 11,
    fontWeight: 600,
    background: theme.bgHover,
    color: theme.textMuted,
  },
  codeBox: {
    display: "grid",
    gap: 8,
    padding: 12,
    borderRadius: radius,
    border: `1px solid ${theme.border}`,
    background: theme.bgHover,
    fontSize: 13,
  },
  codeRow: { display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" },
  code: {
    fontFamily: theme.mono,
    fontSize: 13,
    padding: "4px 8px",
    borderRadius: radius,
    background: theme.bgCard,
    border: `1px solid ${theme.border}`,
    wordBreak: "break-all",
  },
  error: {
    background: theme.redBg,
    border: `1px solid ${theme.redBorder}`,
    color: theme.redText,
    borderRadius: radius,
    padding: "8px 12px",
    fontSize: 13,
  },
};
