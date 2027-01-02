import { useCallback, useEffect, useState } from "react";
import { api, errMsg } from "../../api";
import { stripPlaceholders } from "../../placeholders";
import { theme, radius } from "../../theme";
import type { AppSettings, AskResponse, EmbedProvider, LlmMode } from "../../types";
import { BuiltinEmbedder } from "../../BuiltinEmbedder";
import { SensitiveSharingCard } from "../SensitiveSharingCard";
import { UpdateCard } from "../../Updates";

type ProbeResult = { status: "pass" | "fail" | "inconclusive"; message: string };

type ProviderId = "local" | "cloud";

function isLocalUrl(url: string): boolean {
  const u = (url || "").trim();
  return u === "" || u.startsWith("http://localhost") || u.startsWith("http://127.0.0.1");
}

const POLL_CONNECTORS: { key: keyof AppSettings; label: string; placeholder: string }[] = [
  { key: "folder_scan_minutes", label: "Folders (catch-up scan)", placeholder: "60" },
  { key: "jira_poll_minutes", label: "Jira", placeholder: "15" },
  { key: "linear_poll_minutes", label: "Linear", placeholder: "15" },
  { key: "gdrive_poll_minutes", label: "Google Drive", placeholder: "30" },
  { key: "miro_poll_minutes", label: "Miro", placeholder: "60" },
  { key: "rest_poll_minutes", label: "Generic REST API", placeholder: "60" },
  { key: "github_poll_minutes", label: "GitHub", placeholder: "15" },
  { key: "notion_poll_minutes", label: "Notion", placeholder: "30" },
  { key: "confluence_poll_minutes", label: "Confluence", placeholder: "30" },
  { key: "slack_poll_minutes", label: "Slack", placeholder: "15" },
];

/** The sections of Settings that edit `app_settings` through one form (R49.9
 *  splits them across the rail; each keeps its own Save). Sensitive sharing
 *  sits here too so a saved provider change re-reads its switches. */
export type FormSection = "answers" | "search" | "sharing" | "updates" | "advanced";

export function SettingsForm({ section }: { section: FormSection }) {
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [form, setForm] = useState<AppSettings | null>(null);
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [testResult, setTestResult] = useState<{ provider: string; ok: boolean; message: string } | null>(null);
  const [testBusy, setTestBusy] = useState<string | null>(null);
  const [probeBusy, setProbeBusy] = useState(false);
  const [probeResult, setProbeResult] = useState<ProbeResult | null>(null);
  const [savedCount, setSavedCount] = useState(0);

  const refresh = useCallback(() => {
    api
      .getSettings()
      .then((s) => {
        setSettings(s);
        setForm({ ...s });
      })
      .catch((e) => setError(errMsg(e)));
  }, []);

  useEffect(() => refresh(), [refresh]);

  const keySet = (key: string) => (settings?.[key as keyof AppSettings] ?? "") === "***set***";

  // each provider block is self-contained: provider select + key + base url + model
  const embedderProvider: ProviderId = isLocalUrl(form?.embed_base_url ?? "") ? "local" : "cloud";
  const answerProvider: ProviderId = isLocalUrl(form?.answer_base_url ?? "") ? "local" : "cloud";

  function setEmbedderProvider(p: ProviderId) {
    if (!form) return;
    setForm({ ...form, embed_base_url: p === "local" ? "" : "https://api.openai.com/v1" });
  }
  function setAnswerProvider(p: ProviderId) {
    if (!form) return;
    setForm({
      ...form,
      answer_base_url: p === "local" ? "http://localhost:11434/v1" : "https://api.openai.com/v1",
      ...(p === "local" ? { answer_model: "llama3.2:3b" } : { answer_model: "gpt-4o-mini" }),
    });
  }

  async function save() {
    if (!form) return;
    setBusy(true);
    setSaved(false);
    setError(null);
    try {
      const payload: Partial<AppSettings> = stripPlaceholders({ ...form });
      // API keys already masked (or blank) are dropped so they never overwrite
      // the stored secret with the literal placeholder.
      for (const k of ["answer_api_key", "embed_api_key"] as const) {
        if (!payload[k]) delete payload[k];
      }
      const updated = await api.updateSettings(payload);
      setSettings(updated);
      setForm({ ...updated });
      setSaved(true);
      setSavedCount((n) => n + 1);
    } catch (e) {
      setError(errMsg(e));
    } finally {
      setBusy(false);
    }
  }

  async function testConnection(providerId: "ollama" | "embedder" | "answer") {
    setTestBusy(providerId);
    setTestResult(null);
    setError(null);
    try {
      const r = await api.testConnection(providerId);
      setTestResult({ provider: providerId, ok: r.ok, message: r.message });
    } catch (e) {
      setError(errMsg(e));
    } finally {
      setTestBusy(null);
    }
  }

  // R23.4: the one-flow BYOM check — a real ask whose mode must be
  // "composed". Save first (the probe reads the saved endpoint), then test
  // the connection, then probe: only composed means answers really work.
  async function runComposeProbe() {
    setProbeBusy(true);
    setProbeResult(null);
    setError(null);
    try {
      const raw = await api.ask("Summarize what this memory contains in one sentence.", [], undefined, undefined, false);
      const res = raw as AskResponse & { warning?: string | null };
      if (res.mode === "composed") {
        setProbeResult({ status: "pass", message: "Your answer model wrote a real answer. Answers work." });
      } else if (res.refusal) {
        setProbeResult({ status: "fail", message: res.warning ?? "The check was refused: the matching documents are Sensitive and not shared with this provider." });
      } else if ((res.citations?.length ?? 0) === 0) {
        setProbeResult({
          status: "inconclusive",
          message: "Nothing in your library to answer from yet, so the check can't tell. Sync a source, then try again.",
        });
      } else {
        setProbeResult({ status: "fail", message: res.warning ?? "No answer model ran. Save your settings, then try again." });
      }
    } catch (e) {
      setError(errMsg(e));
    } finally {
      setProbeBusy(false);
    }
  }

  const set = (key: keyof AppSettings) => (e: React.ChangeEvent<HTMLInputElement>) =>
    setForm({ ...form!, [key]: e.target.value });

  const providerSelect = (
    value: ProviderId,
    onChange: (p: ProviderId) => void,
    localLabel: string,
    cloudLabel: string
  ) => (
    <select style={styles.input} value={value} onChange={(e) => onChange(e.target.value as ProviderId)}>
      <option value="local">{localLabel}</option>
      <option value="cloud">{cloudLabel}</option>
    </select>
  );

  const keyInput = (key: "answer_api_key" | "embed_api_key", provider: ProviderId, label: string) => (
    <>
      <label style={styles.label}>{label}</label>
      <input
        style={styles.input}
        type="password"
        value={form![key]}
        onChange={set(key)}
        placeholder={keySet(key) ? "•••••••• (stored; type to replace)" : provider === "local" ? "not needed for local" : "sk-…"}
      />
    </>
  );

  if (!form) {
    return (
      <div>
        {error ? (
          <p style={{ color: theme.red }}>Failed to load settings: {error}</p>
        ) : (
          <div>Loading settings…</div>
        )}
      </div>
    );
  }

  return (
    <div>
      <div style={{ display: "grid", gap: 12, maxWidth: 720 }}>
        {section === "search" && (
        <div style={styles.section}>
          <div style={styles.sectionTitle}>Search model (embeddings)</div>
          <label style={styles.label}>Engine</label>
          <select
            style={styles.input}
            value={form.embed_provider ?? "auto"}
            onChange={(e) => setForm({ ...form, embed_provider: e.target.value as EmbedProvider })}
          >
            <option value="auto">Automatic: Ollama or the endpoint below when it serves, else the built-in model</option>
            <option value="builtin">Built-in model (in the app, no Ollama)</option>
            <option value="ollama">Ollama or a cloud endpoint (below)</option>
          </select>
          <BuiltinEmbedder />
          {form.embed_provider !== "builtin" && (
            <>
          {providerSelect(embedderProvider, setEmbedderProvider, "Local Ollama (free, private)", "Cloud OpenAI-compatible")}
          {keyInput("embed_api_key", embedderProvider, "API key")}
          <label style={styles.label}>Base URL</label>
          <input
            style={styles.input}
            value={form.embed_base_url || (embedderProvider === "local" ? form.ollama_base_url : "")}
            onChange={set("embed_base_url")}
            placeholder={embedderProvider === "local" ? "http://localhost:11434 (uses Ollama)" : "https://api.openai.com/v1"}
          />
          <label style={styles.label}>Model</label>
          <input style={styles.input} value={form.embed_model} onChange={set("embed_model")} placeholder="nomic-embed-text / text-embedding-3-small" />
          {embedderProvider === "cloud" && (
            <div style={{ fontSize: 14, color: theme.amber, marginTop: 6 }}>
              Note: changing the embedding model means re-embedding all chunks (reclassify sources or wait for the backfill job).
            </div>
          )}
          <button style={styles.button} disabled={testBusy === "embedder"} onClick={() => testConnection("embedder")}>
            {testBusy === "embedder" ? "Testing…" : "Test embeddings"}
          </button>
            </>
          )}
        </div>
        )}

        {section === "advanced" && (
        <>
        <div style={styles.section}>
          <div style={styles.sectionTitle}>Scheduled auto-sync (minutes)</div>
          <div style={{ fontSize: 14, color: theme.textDim, lineHeight: 1.5, marginBottom: 8 }}>
            How often enabled sources check for updates automatically. Set <code>0</code> to disable background polling for a connector (max 10,080 = 7 days). Individual sources can override their interval in Library → Edit.
          </div>
          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))", gap: 10 }}>
            {POLL_CONNECTORS.map((c) => (
              <div key={c.key}>
                <label style={{ ...styles.label, marginTop: 2 }} htmlFor={`poll-${c.key}`}>{c.label}</label>
                <input
                  id={`poll-${c.key}`}
                  style={styles.input}
                  type="number"
                  min={0}
                  max={10080}
                  value={(form[c.key] as string | undefined) ?? c.placeholder}
                  onChange={set(c.key)}
                  placeholder={c.placeholder}
                />
              </div>
            ))}
          </div>
          <div style={{ fontSize: 13, color: theme.textMuted, marginTop: 8 }}>
            Local folders also watch for file changes live; the folder interval is a periodic catch-up scan. Changes apply immediately on Save.
          </div>
        </div>
        <div style={styles.section}>
          <div style={styles.sectionTitle}>Sections and tags</div>
          <div style={{ fontSize: 14, color: theme.textDim, lineHeight: 1.5 }}>
            Sections are split at headings (<code>§434</code>, <code>4.2.1</code>, <code>Article 12</code>) into a tree (<code>level/path</code>) with per-section summaries. Each section gets up to four keyword tags, picked by rules from its text (no model). A new keyword joins an existing tag when the two are similar enough; otherwise it becomes a new tag.
          </div>
          <label style={styles.label}>Tag reuse threshold (similarity 0–1, default 0.82)</label>
          <input
            style={styles.input}
            value={form ? (form as unknown as Record<string, string>)["tag_reuse_threshold"] ?? "0.82" : "0.82"}
            onChange={(e) => setForm({ ...(form as unknown as Record<string, string>), tag_reuse_threshold: e.target.value } as unknown as AppSettings)}
            placeholder="0.82 (higher = stricter reuse, lower = more merging)"
          />
          <div style={{ fontSize: 13, color: theme.textMuted, marginTop: 4 }}>
            Higher values reuse an existing tag only for very close keywords, so you get more tags; lower values merge more. Applies to documents indexed after the change. Env <code>ANCHOR_TAG_REUSE_THRESHOLD</code> overrides.
          </div>
        </div>
        </>
        )}

        {section === "updates" && <UpdateCard />}
        {section === "updates" && (
        <div style={styles.section}>
          <div style={styles.sectionTitle}>Check at startup</div>
          <div style={{ fontSize: 14, color: theme.textDim, lineHeight: 1.5 }}>
            AnchorCore never checks for new releases on its own. Use <b>Check for updates</b> above, or turn on
            the opt-in below for one check when the app starts.
          </div>
          <label style={{ display: "flex", gap: 8, alignItems: "flex-start", marginTop: 10, fontSize: 15, cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={["1", "true", "yes", "on"].includes(
                ((form as unknown as Record<string, string>)["update_check_enabled"] ?? "").toLowerCase(),
              )}
              onChange={(e) =>
                setForm({
                  ...(form as unknown as Record<string, string>),
                  update_check_enabled: e.target.checked ? "1" : "0",
                } as unknown as AppSettings)
              }
            />
            <span>
              Check for new releases once at startup
              <span style={{ display: "block", fontSize: 13, color: theme.textMuted }}>
                One request to github.com at launch: a plain fetch of the public release info; nothing about you
                is sent. Off unless you turn it on.
              </span>
            </span>
          </label>
        </div>
        )}

        {section === "answers" && (
        <>
        <div style={styles.section}>
          <div style={styles.sectionTitle}>Who writes the answers?</div>
          <select
            style={styles.input}
            value={form?.llm_mode === "agent" ? "agent" : "model"}
            onChange={(e) => form && setForm({ ...form, llm_mode: e.target.value as LlmMode })}
          >
            <option value="agent">My AI agent (MCP or the ask-docs skill)</option>
            <option value="model">An answer model (local Ollama or OpenAI-compatible API)</option>
          </select>
          <div style={{ fontSize: 13, color: theme.textMuted, marginTop: 6, lineHeight: 1.5 }}>
            {form.llm_mode === "agent" ? (
              <>
                Effective mode: <b>Agent</b> — AnchorCore runs no server answer model and returns ranked, cited passages for your agent to compose.
              </>
            ) : (
              <>
                Effective provider:{" "}
                <b>
                  {answerProvider === "local"
                    ? `Local Ollama (${form.answer_model || "unset"})`
                    : `Cloud (${form.answer_base_url || "unset"} · ${form.answer_model || "unset"})`}
                </b>
                . Switch any time; nothing is re-indexed.
              </>
            )}
          </div>
        </div>

        {form.llm_mode === "agent" ? (
        <div style={styles.section}>
          <div style={styles.sectionTitle}>Agent mode active</div>
          <div style={{ fontSize: 14, color: theme.textDim, lineHeight: 1.5 }}>
            In Agent mode, your connected AI agent writes the answers from cited passages — no server answer model is called.
            Switch “Who writes the answers?” above to an answer model (local Ollama or OpenAI-compatible API) to configure one here.
          </div>
        </div>
        ) : (
        <div style={styles.section}>
          <div style={styles.sectionTitle}>Answer model (Q&A)</div>
          {providerSelect(answerProvider, setAnswerProvider, "Local Ollama (free, private)", "Cloud OpenAI-compatible")}
          {keyInput("answer_api_key", answerProvider, "API key")}
          <label style={styles.label}>Base URL</label>
          <input
            style={styles.input}
            value={form.answer_base_url}
            onChange={set("answer_base_url")}
            placeholder="http://localhost:11434/v1 / https://api.openai.com/v1"
          />
          <label style={styles.label}>Model</label>
          <input style={styles.input} value={form.answer_model} onChange={set("answer_model")} placeholder="llama3.2:3b / gpt-4o-mini" />
          <label style={styles.label}>Reasoning effort (for reasoning-capable models)</label>
          <select
            style={styles.input}
            value={form.answer_reasoning_effort || "none"}
            onChange={(e) => setForm({ ...form, answer_reasoning_effort: e.target.value })}
          >
            <option value="none">none: fast, no reasoning (default)</option>
            <option value="low">low</option>
            <option value="medium">medium</option>
            <option value="high">high</option>
          </select>
          <div style={{ fontSize: 14, color: theme.textDim, marginTop: 4 }}>
            Cloud (o-series, gpt-5): sends <code>reasoning_effort</code>. Local Ollama: enables thinking on reasoning models (deepseek-r1, qwen3, llama3.3-thinking).
          </div>
          <div style={{ fontSize: 14, color: theme.textDim, marginTop: 4 }}>
            Local-only? Set the Ollama URL explicitly here. Answers never fall back to Ollama on their own (embeddings do).
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <button style={styles.button} disabled={testBusy === "answer"} onClick={() => testConnection("answer")}>
              {testBusy === "answer" ? "Testing…" : "Test answer model"}
            </button>
            <button
              style={styles.button}
              disabled={probeBusy}
              onClick={runComposeProbe}
              title="Asks one real question of your saved settings and checks that the answer model wrote the reply"
            >
              {probeBusy ? "Checking…" : "Try a real question"}
            </button>
          </div>
          <div style={{ fontSize: 14, color: theme.textDim, marginTop: 4 }}>
            Pick local Ollama or your own endpoint and save. "Test answer model" checks that it can be reached;
            "Try a real question" checks that it actually writes answers.
          </div>
          {probeResult && (
            <div
              style={{
                marginTop: 8,
                padding: "0.5rem 0.75rem",
                borderRadius: radius,
                background: probeResult.status === "pass" ? theme.greenBg : probeResult.status === "fail" ? theme.redBg : theme.amberBg,
                color: probeResult.status === "pass" ? theme.greenText : probeResult.status === "fail" ? theme.redText : theme.amber,
                fontSize: 15,
              }}
            >
              {probeResult.message}
            </div>
          )}
        </div>
        )}
        </>
        )}

        {section === "sharing" && <SensitiveSharingCard refreshKey={savedCount} />}

        {testResult && (
          <div
            style={{
              padding: "0.5rem 0.75rem",
              borderRadius: radius,
              background: testResult.ok ? theme.greenBg : theme.redBg,
              color: testResult.ok ? theme.greenText : theme.redText,
              fontSize: 15,
            }}
          >
            {testResult.provider}: {testResult.message}
          </div>
        )}

        {error && <p style={{ color: theme.red, margin: 0 }}>{error}</p>}
        {section !== "sharing" && (
        <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
          <button style={{ ...styles.button, background: theme.accent, color: theme.onAccent }} disabled={busy} onClick={save}>
            {busy ? "Saving…" : "Save"}
          </button>
          {saved && <span style={{ color: theme.green, fontSize: 15 }}>Saved and applied, no restart needed</span>}
        </div>
        )}
      </div>
    </div>
  );
}

const styles: Record<string, React.CSSProperties> = {
  label: { display: "block", fontSize: 14, color: theme.textMuted, marginBottom: 4, marginTop: 8 },
  input: { width: "100%", padding: "0.6rem 0.8rem", borderRadius: radius, border: `1px solid ${theme.border}`, background: theme.bgCard, color: theme.text, boxSizing: "border-box", fontSize: 15 },
  button: { marginTop: 10, padding: "0.5rem 1rem", borderRadius: radius, border: "none", background: theme.buttonBg, color: theme.text, cursor: "pointer", fontSize: 15 },
  section: { background: theme.bgCard, border: `1px solid ${theme.border}`, borderRadius: radius, padding: "1.25rem 1.4rem" },
  sectionTitle: { fontWeight: 600, fontSize: 16, marginBottom: 4 },
};
