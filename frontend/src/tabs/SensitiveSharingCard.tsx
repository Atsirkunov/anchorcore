import { useCallback, useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { api, errMsg } from "../api";
import { destinationStatus, SHARING_QUERY_KEY } from "../sharingText";
import { radius, theme } from "../theme";
import type { SensitiveSharing, SharingDestination, SharingDestinationId } from "../types";
import { agentCard } from "./agents/cardStyles";


const ORDER: SharingDestinationId[] = ["embed", "answer", "agents"];

/** R35.6: the "Sensitive sources" card — one switch per destination, off by
 * default, each naming what it allows. Changes apply at once (no Save) and
 * are audited server-side. `refreshKey` re-reads after the model settings
 * are saved (a new provider host closes its switch). `only` limits the card
 * to some destinations (the Agents tab shows the agents switch, R49.9);
 * `compact` uses the Agents-tab card frame (R50.39). */
export function SensitiveSharingCard({ refreshKey, only, compact = false }: { refreshKey: number; only?: SharingDestinationId[]; compact?: boolean }) {
  const [state, setState] = useState<SensitiveSharing | null>(null);
  const [busy, setBusy] = useState<SharingDestinationId | null>(null);
  const [error, setError] = useState<string | null>(null);
  const queryClient = useQueryClient();

  const load = useCallback(() => {
    api
      .getSensitiveSharing()
      .then(setState)
      .catch((e) => setError(errMsg(e)));
  }, []);

  useEffect(() => load(), [load, refreshKey]);

  async function toggle(id: SharingDestinationId, on: boolean) {
    setBusy(id);
    setError(null);
    try {
      const next = await api.updateSensitiveSharing({ [id]: on });
      setState(next);
      queryClient.setQueryData(SHARING_QUERY_KEY, next);
    } catch (e) {
      setError(errMsg(e));
    } finally {
      setBusy(null);
    }
  }

  return (
    <div style={compact ? agentCard.card : styles.section}>
      <div style={compact ? agentCard.title : styles.sectionTitle}>Sensitive sources</div>
      <div style={compact ? agentCard.intro : { fontSize: 14, color: theme.textDim, lineHeight: 1.5 }}>
        Content from Sensitive sources (and documents marked Sensitive) stays with local models and this app by default.
        Each switch allows one destination to receive it. You see everything here either way.
      </div>
      {!state && !error && <div style={{ fontSize: 14, marginTop: 8 }}>Loading…</div>}
      {state && ORDER.filter((id) => !only || only.includes(id)).map((id) => <DestinationRow key={id} d={state[id]} busy={busy === id} compact={compact} onToggle={toggle} />)}
      {error && <div style={{ color: theme.red, fontSize: 14, marginTop: 8 }}>{error}</div>}
    </div>
  );
}

function DestinationRow({ d, busy, compact, onToggle }: { d: SharingDestination; busy: boolean; compact: boolean; onToggle: (id: SharingDestinationId, on: boolean) => void }) {
  const fixed = d.local || d.env;
  return (
    <label style={{ display: "flex", gap: 8, alignItems: "flex-start", marginTop: compact ? 6 : 10, fontSize: compact ? 13 : 15, cursor: fixed ? "default" : "pointer" }}>
      <input
        type="checkbox"
        aria-label={d.label}
        checked={d.allowed}
        disabled={fixed || busy}
        onChange={(e) => onToggle(d.id, e.target.checked)}
      />
      <span>
        {d.label}
        <span style={{ display: "block", fontSize: 13, color: theme.textMuted, overflowWrap: "anywhere" }}>
          Allows: {d.destination}
        </span>
        <span style={{ display: "block", fontSize: 13, color: d.allowed && !d.local ? theme.amber : theme.textMuted }}>
          {destinationStatus(d)}
        </span>
      </span>
    </label>
  );
}

const styles: Record<string, React.CSSProperties> = {
  section: { background: theme.bgCard, border: `1px solid ${theme.border}`, borderRadius: radius, padding: "0.9rem 1rem" },
  sectionTitle: { fontWeight: 600, fontSize: 16, marginBottom: 4 },
};
