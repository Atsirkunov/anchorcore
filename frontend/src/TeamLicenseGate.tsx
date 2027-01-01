import { useCallback, useEffect, useState, type ReactNode } from "react";
import { api, onLicenseRequired } from "./api";
import { useAuth } from "./authState";
import { LicenseDropzone } from "./LicenseDropzone";
import { commonStyles, theme } from "./theme";
import type { LicenseInfo } from "./types";

type GateState =
  | { kind: "checking" }
  | { kind: "open" }
  | { kind: "required"; license: LicenseInfo | null };

/** Sits right inside AuthGate:
 *  - Personal edition: always passes straight through (`edition !== "team"`).
 *  - Team edition with an active or lapsed (perpetual fallback) license: passes through.
 *  - Team edition with a missing, invalid, or expired trial license: renders the
 *    activation screen so an Admin can paste/drop `anchorcore.lic` without container crash-loops. */
export function TeamLicenseGate({ children }: { children: ReactNode }) {
  const [state, setState] = useState<GateState>({ kind: "checking" });
  const auth = useAuth();

  const check = useCallback(async () => {
    try {
      const res = await api.systemLicense();
      if (res.edition === "team" && res.license_required) {
        setState({ kind: "required", license: res.license });
      } else {
        setState({ kind: "open" });
      }
    } catch {
      // Fail open on unreachable or older servers so Personal mode is never blocked.
      setState({ kind: "open" });
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    api
      .systemLicense()
      .then((res) => {
        if (cancelled) return;
        if (res.edition === "team" && res.license_required) {
          setState({ kind: "required", license: res.license });
        } else {
          setState({ kind: "open" });
        }
      })
      .catch(() => {
        if (!cancelled) setState({ kind: "open" });
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    return onLicenseRequired(() => {
      void check();
    });
  }, [check]);

  if (state.kind === "checking") return null;
  if (state.kind === "open") return <>{children}</>;

  const lic = state.license;
  const trialExpired = lic?.status === "trial_expired";
  const isNonAdmin = Boolean(auth && auth.role && auth.role !== "admin");

  return (
    <div style={styles.page}>
      <div style={styles.card}>
        <h1 style={styles.title}>{trialExpired ? "Team trial expired" : "Activate AnchorCore Team"}</h1>
        <p style={styles.muted}>
          {trialExpired ? (
            <>
              The 14-day trial for <strong>{lic?.org ?? "this workspace"}</strong> ended on{" "}
              <code style={{ fontFamily: theme.mono }}>{lic?.maintenance_until}</code>. Your indexed library is intact
              — activate a paid Team license to resume access.
            </>
          ) : (
            "Enter an offline Team license key or 14-day trial key to unlock this workspace. Verification runs 100% offline with zero phone-home."
          )}
        </p>

        {isNonAdmin ? (
          <p role="status" style={styles.notice}>
            Signed in as <strong>{auth?.email}</strong> ({auth?.role}). Ask an administrator to sign in and activate a
            Team license key.
          </p>
        ) : (
          <LicenseDropzone
            submitLabel="Activate license"
            onActivated={(res) => {
              if (!res.license_required) {
                setState({ kind: "open" });
              } else {
                setState({ kind: "required", license: res.license });
              }
            }}
          />
        )}

        <div style={styles.links}>
          <a href="https://anchorcore.dev/team#trial" target="_blank" rel="noopener noreferrer" style={styles.link}>
            Get a 14-day free trial key →
          </a>
          <a href="https://anchorcore.dev/team" target="_blank" rel="noopener noreferrer" style={styles.link}>
            Buy Team license →
          </a>
        </div>

        <p style={styles.hint}>
          Headless / GitOps: mount <code style={{ fontFamily: theme.mono }}>ANCHOR_LICENSE_FILE</code> or set{" "}
          <code style={{ fontFamily: theme.mono }}>ANCHOR_LICENSE</code> in your container config.
        </p>

        {auth && (
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", paddingTop: 4, borderTop: `1px solid ${theme.borderSoft}` }}>
            <span style={{ fontSize: 12, color: theme.textDim }}>Signed in as {auth.email}</span>
            <button type="button" onClick={auth.signOut} style={styles.signOut}>
              Sign out
            </button>
          </div>
        )}
      </div>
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
    maxWidth: 520,
    width: "100%",
    padding: "1.5rem 1.75rem",
    display: "flex",
    flexDirection: "column",
    gap: "0.9rem",
  },
  title: { fontFamily: theme.serif, fontSize: "1.4rem", margin: 0 },
  muted: { margin: 0, color: theme.textMuted, fontSize: "0.92rem", lineHeight: 1.5 },
  notice: { margin: 0, fontSize: "0.92rem", color: theme.text, lineHeight: 1.5 },
  links: { display: "flex", gap: 16, flexWrap: "wrap", fontSize: "0.88rem" },
  link: { color: theme.text, textDecoration: "underline" },
  hint: { margin: 0, fontSize: "0.8rem", color: theme.textDim, lineHeight: 1.45 },
  signOut: {
    background: "none",
    border: "none",
    padding: 0,
    color: theme.textMuted,
    textDecoration: "underline",
    cursor: "pointer",
    fontSize: 12,
  },
};
