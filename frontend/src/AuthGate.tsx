import { useCallback, useEffect, useState, type FormEvent, type ReactNode } from "react";
import { createFirstAccount, errMsg, onUnauthorized, resetPassword, signIn, signOut } from "./api";
import { AuthContext, resolveAuth, SESSION_ENDED, type AuthInfo, type GateState } from "./authState";
import { commonStyles, radius, theme } from "./theme";

/** Sits under the StartupGate: with Team auth on (`/auth/status` enabled),
 *  nothing below it calls the API until the person has signed in. A 401
 *  anywhere drops the token and returns here — no reload. */
export function AuthGate({ children, onSignedOut }: { children: ReactNode; onSignedOut?: () => void }) {
  const [state, setState] = useState<GateState>({ kind: "checking" });

  const recheck = useCallback(
    (notice: string | null) => {
      onSignedOut?.();
      resolveAuth(notice).then(setState);
    },
    [onSignedOut],
  );

  useEffect(() => {
    let cancelled = false;
    resolveAuth().then((s) => {
      if (!cancelled) setState(s);
    });
    return () => {
      cancelled = true;
    };
  }, []);

  // Several polls can 401 at once: only the first one while the app is shown
  // (signed in, or auth believed off) re-checks; the rest find the gate moved on.
  const showingApp = state.kind === "in" || state.kind === "off";
  useEffect(() => {
    if (!showingApp) return;
    return onUnauthorized(() => {
      setState({ kind: "checking" });
      recheck(SESSION_ENDED);
    });
  }, [showingApp, recheck]);

  if (state.kind === "checking") return null;
  if (state.kind === "off") return <>{children}</>;
  if (state.kind === "out") return <SignInScreen notice={state.notice} onSignedIn={(email, role) => setState({ kind: "in", email, role })} />;
  const info: AuthInfo = {
    email: state.email,
    role: state.role,
    signOut: () => {
      signOut();
      onSignedOut?.();
      setState({ kind: "out", notice: null });
    },
  };
  return <AuthContext.Provider value={info}>{children}</AuthContext.Provider>;
}

type Mode = "signin" | "create" | "reset";

export function SignInScreen({ notice, onSignedIn }: { notice: string | null; onSignedIn: (email: string, role?: string) => void }) {
  const [mode, setMode] = useState<Mode>("signin");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const creating = mode === "create";
  const resetting = mode === "reset";

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const user = resetting
        ? await resetPassword(email.trim(), code, password)
        : creating
          ? await createFirstAccount(email.trim(), password, code || undefined)
          : await signIn(email.trim(), password);
      onSignedIn(user.email, user.role);
    } catch (err) {
      setError(errMsg(err));
      setBusy(false);
    }
  };

  const title = resetting ? "Reset your password" : creating ? "Create the first account" : "Sign in to AnchorCore";
  const sub = resetting
    ? "Enter the one-time reset code from your Team admin and choose a new password."
    : creating
      ? "Create the first admin account, or enter a Team invite code to join."
      : "This AnchorCore server requires an account.";

  return (
    <div style={styles.page}>
      <form style={styles.card} onSubmit={submit} aria-label={title}>
        <h1 style={styles.title}>{title}</h1>
        <p style={styles.muted}>{sub}</p>
        {notice && !error && (
          <p role="status" style={styles.notice}>
            {notice}
          </p>
        )}
        {error && (
          <div role="alert" style={styles.error}>
            {error}
          </div>
        )}
        <label style={styles.label}>
          Email
          <input
            type="email"
            autoComplete="username"
            required
            value={email}
            onChange={(e) => setEmail(e.target.value)}
            style={commonStyles.input}
          />
        </label>
        {(creating || resetting) && (
          <label style={styles.label}>
            {resetting ? "Reset code" : "Invite code (optional for first account)"}
            <input
              type="text"
              required={resetting}
              placeholder={resetting ? "ac_rst_…" : "ac_inv_…"}
              value={code}
              onChange={(e) => setCode(e.target.value)}
              style={commonStyles.input}
            />
          </label>
        )}
        <label style={styles.label}>
          {resetting ? "New password" : "Password"}
          <input
            type="password"
            autoComplete={creating || resetting ? "new-password" : "current-password"}
            required
            minLength={creating || resetting ? 8 : undefined}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            style={commonStyles.input}
          />
          {(creating || resetting) && <span style={styles.hint}>At least 8 characters.</span>}
        </label>
        <button type="submit" disabled={busy} style={styles.primary}>
          {busy ? "Working…" : resetting ? "Set new password" : creating ? "Create account" : "Sign in"}
        </button>
        <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
          <button
            type="button"
            onClick={() => {
              setMode(creating ? "signin" : "create");
              setError(null);
            }}
            style={styles.toggle}
          >
            {creating ? "Already have an account? Sign in" : "First time here? Create the first account"}
          </button>
          <button
            type="button"
            onClick={() => {
              setMode(resetting ? "signin" : "reset");
              setError(null);
            }}
            style={styles.toggle}
          >
            {resetting ? "Back to sign in" : "Reset password with code"}
          </button>
        </div>
      </form>
    </div>
  );
}

const styles: Record<string, React.CSSProperties> = {
  page: {
    minHeight: "100vh",
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    background: theme.bg,
    color: theme.text,
    fontFamily: theme.sans,
    padding: "1rem",
  },
  card: {
    ...commonStyles.card,
    maxWidth: 420,
    width: "100%",
    padding: "1.5rem 1.75rem",
    display: "flex",
    flexDirection: "column",
    gap: "0.85rem",
  },
  title: { fontFamily: theme.serif, fontSize: "1.4rem", margin: 0 },
  muted: { margin: 0, color: theme.textMuted, fontSize: "0.9rem" },
  notice: { margin: 0, fontSize: "0.9rem" },
  error: {
    background: theme.redBg,
    border: `1px solid ${theme.redBorder}`,
    color: theme.redText,
    borderRadius: radius,
    padding: "0.6rem 0.8rem",
    fontSize: "0.9rem",
  },
  label: { display: "flex", flexDirection: "column", gap: 4, fontSize: "0.9rem" },
  hint: { color: theme.textDim, fontSize: "0.8rem" },
  primary: { ...commonStyles.button, background: theme.accent, color: theme.onAccent, borderColor: theme.accent },
  toggle: {
    background: "none",
    border: "none",
    padding: 0,
    color: theme.textMuted,
    textDecoration: "underline",
    cursor: "pointer",
    fontSize: "0.85rem",
    alignSelf: "flex-start",
  },
};
