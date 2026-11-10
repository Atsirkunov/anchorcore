import { radius, theme } from "../../theme";

/** R50.39: one card frame for every card on the Agents tab — the same box,
 *  heading and intro line as the MCP card (`McpConnect.tsx`), so the three
 *  cards read as one set. */
export const agentCard = {
  card: { background: theme.bgCard, border: `1px solid ${theme.border}`, borderRadius: radius, padding: "0.7rem 0.9rem" },
  title: { fontWeight: 600, marginBottom: 4 },
  intro: { fontSize: 13, marginBottom: 6 },
} as const satisfies Record<string, React.CSSProperties>;
