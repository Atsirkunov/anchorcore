import { useState, type CSSProperties, type MouseEvent } from "react";
import { api, errMsg, getAuthToken } from "./api";
import { theme } from "./theme";

/** A log file download that works with Team sign-in (R50.3 follow-up).
 *  Auth off (Personal): the plain `<a href download>` link, unchanged.
 *  Signed in: the click fetches through `send()` with the Bearer token and
 *  saves the blob, since a bare link can't carry the header and would 401. */
export function LogDownloadLink({ name, label = "Download", style }: { name: string; label?: string; style?: CSSProperties }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const onClick = async (e: MouseEvent<HTMLAnchorElement>) => {
    if (!getAuthToken()) return; // no token: the browser follows the link
    e.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await api.downloadLog(name);
    } catch (err) {
      setError(errMsg(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <span style={{ display: "inline-flex", alignItems: "center", gap: 6, alignSelf: "center" }}>
      <a href={api.logDownloadUrl(name)} download onClick={onClick} style={style} aria-busy={busy || undefined}>
        {busy ? "Downloading…" : label}
      </a>
      {error && (
        <span role="alert" style={{ fontSize: 13, color: theme.red }}>
          {error}
        </span>
      )}
    </span>
  );
}
