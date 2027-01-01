import { createContext, useContext } from "react";
import { authMe, authStatus, getAuthToken } from "./api";

/** R50.3: who is signed in, for the header's sign-out control. Null when the
 *  server runs without auth (personal mode), so nothing extra renders there. */
export type AuthInfo = { email: string; role?: string; signOut: () => void };
export const AuthContext = createContext<AuthInfo | null>(null);
export const useAuth = () => useContext(AuthContext);

export type GateState =
  | { kind: "checking" }
  | { kind: "off" }
  | { kind: "in"; email: string; role?: string }
  | { kind: "out"; notice: string | null };

export const SESSION_ENDED = "Your session has ended. Sign in again.";

/** Resolves what to show: no auth → the app as always; auth on → the app only
 *  with a token the server still accepts, else the sign-in screen. */
export async function resolveAuth(notice: string | null = null): Promise<GateState> {
  let enabled: boolean;
  try {
    enabled = (await authStatus()).enabled;
  } catch {
    // An unreachable or older server: behave exactly as before auth existed.
    return { kind: "off" };
  }
  if (!enabled) return { kind: "off" };
  if (!getAuthToken()) return { kind: "out", notice };
  try {
    const me = await authMe();
    return { kind: "in", email: me.email, role: me.role };
  } catch {
    return { kind: "out", notice: notice ?? SESSION_ENDED };
  }
}
