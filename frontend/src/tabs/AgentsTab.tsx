import { useEffect, useState } from "react";
import { api, getAuthToken } from "../api";
import { McpConnectCard } from "../McpConnect";
import { theme } from "../theme";
import { AgentSkillsCard } from "./agents/AgentSkillsCard";
import { ApiTokensCard } from "./agents/ApiTokensCard";
import { SensitiveSharingCard } from "./SensitiveSharingCard";

/** R49.9 / R51.15: the Agents tab — the "your agent writes it" path in one
 *  place: connect a coding agent over MCP (local stdio on loopback, or
 *  Streamable HTTP from a laptop on remote/Team deployments), revocable API
 *  tokens when auth is enabled, the skill files for when MCP is blocked, and
 *  whether agents may read Sensitive content (the same audited switch as
 *  Settings → Sensitive sharing). */
export function AgentsTab() {
  const [authEnabled, setAuthEnabled] = useState<boolean>(() => Boolean(getAuthToken()));

  useEffect(() => {
    let cancelled = false;
    api
      .authStatus()
      .then((res) => {
        if (!cancelled) setAuthEnabled(res.enabled);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  return (
    <div>
      <h2 style={{ marginBottom: 4 }}>Agents</h2>
      <p style={{ margin: "0 0 20px", color: theme.textMuted, fontSize: 14 }}>
        Let a coding agent search your library and cite it. AnchorCore stays read-only to agents.
      </p>
      {/* R50.39: one card frame (`agents/cardStyles.ts`, matching the MCP
          card) and one 16px gap between cards; the MCP card brings its own. */}
      <McpConnectCard authEnabled={authEnabled} />
      <div style={{ display: "grid", gap: 16 }}>
        <ApiTokensCard authEnabled={authEnabled} />
        <SensitiveSharingCard refreshKey={0} only={["agents"]} compact />
        <AgentSkillsCard />
      </div>
    </div>
  );
}
