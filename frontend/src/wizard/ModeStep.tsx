import { useEffect, useState } from "react";
import { api, errMsg } from "../api";
import { BuiltinEmbedder } from "../BuiltinEmbedder";
import { theme } from "../theme";
import type { AppSettings, EmbedModelStatus, LlmMode, OnboardingState } from "../types";
import { useModelPull } from "../useModelPull";
import { PullProgress } from "./PullProgress";
import { styles } from "./styles";
import { isMissing } from "./wizardText";

type Props = {
  state: OnboardingState | null;
  mode: LlmMode;
  embedModel: string;
  onMode: (m: LlmMode) => void;
  recheck: () => Promise<void>;
};

type AnswerChoice = "agent" | "local" | "cloud";

const CHOICES: { id: AnswerChoice; llmMode: LlmMode; title: string; body: string }[] = [
  {
    id: "agent",
    llmMode: "agent",
    title: "My AI agent",
    body: "Claude Code, Codex, Cursor… write answers from cited passages, over MCP or the ask-docs skill. No answer model on this computer.",
  },
  {
    id: "local",
    llmMode: "local",
    title: "A local model on this computer (Ollama)",
    body: "AnchorCore writes answers privately on this machine with an Ollama model sized to your RAM.",
  },
  {
    id: "cloud",
    llmMode: "local",
    title: "My own cloud AI (OpenAI-compatible)",
    body: "Bring your own OpenAI-compatible API key (OpenAI, OpenRouter, Azure, Together…). Sensitive sources stay local unless you allow them.",
  },
];

/** R45.6 / R51.18 step 1: who writes the answers (agent, local Ollama, or
 * BYO cloud OpenAI-compatible API), then search embeddings (built-in model
 * first; Ollama is optional and only makes indexing faster). */
export function ModeStep({ state, mode, embedModel, onMode, recheck }: Props) {
  const [embed, setEmbed] = useState<EmbedModelStatus | null>(null);
  const [cloudPicked, setCloudPicked] = useState(false);
  const [cloudBase, setCloudBase] = useState("https://api.openai.com/v1");
  const [cloudKey, setCloudKey] = useState("");
  const [cloudKeyStored, setCloudKeyStored] = useState(false);
  const [cloudModel, setCloudModel] = useState("gpt-4o-mini");
  const [cloudBusy, setCloudBusy] = useState(false);
  const [cloudMsg, setCloudMsg] = useState<string | null>(null);
  const pull = useModelPull();

  const choice: AnswerChoice = mode === "agent" ? "agent" : cloudPicked ? "cloud" : "local";

  // Re-read the active embedder whenever the onboarding checks change
  // (built-in download finished, Ollama started, a model pulled).
  useEffect(() => {
    api.embedModel().then(setEmbed).catch(() => {});
  }, [state]);

  useEffect(() => {
    if (choice !== "cloud") return;
    api
      .getSettings()
      .then((s) => {
        if (s.answer_base_url && !s.answer_base_url.startsWith("http://localhost") && !s.answer_base_url.startsWith("http://127.0.0.1")) {
          setCloudBase(s.answer_base_url);
        }
        setCloudKeyStored(s.answer_api_key === "***set***");
        if (s.answer_model && !s.answer_model.includes(":")) {
          setCloudModel(s.answer_model);
        }
      })
      .catch(() => {});
  }, [choice]);

  const missing = state?.ollama.missing_models ?? [];
  const reachable = !!state?.ollama.reachable;
  const ollamaServes = embed?.active === "ollama" && reachable && !isMissing(missing, embedModel);
  const builtinServes = !!embed?.ready && embed.active === "builtin";
  const searchReady = ollamaServes || builtinServes;

  function selectChoice(next: AnswerChoice) {
    setCloudPicked(next === "cloud");
    onMode(next === "agent" ? "agent" : "local");
  }

  async function saveCloudEndpoint() {
    setCloudBusy(true);
    setCloudMsg(null);
    try {
      const payload: Partial<AppSettings> = {
        llm_mode: "local",
        answer_base_url: cloudBase.trim() || "https://api.openai.com/v1",
        answer_model: cloudModel.trim() || "gpt-4o-mini",
      };
      if (cloudKey.trim()) payload.answer_api_key = cloudKey.trim();
      await api.updateSettings(payload);
      const t = await api.testConnection("answer");
      setCloudMsg(t.ok ? `Saved. Connected: ${t.message}` : `Saved, but not connected: ${t.message}`);
      await recheck();
    } catch (e) {
      setCloudMsg(errMsg(e));
    } finally {
      setCloudBusy(false);
    }
  }

  async function pullEmbed() {
    const done = await pull.startPull([embedModel]);
    if (done.length > 0) await recheck();
  }

  return (
    <div style={styles.body}>
      <div style={styles.label}>Who writes the answers?</div>
      <div style={styles.choices} role="radiogroup" aria-label="Who writes the answers?">
        {CHOICES.map((c) => (
          <button
            key={c.id}
            role="radio"
            aria-checked={choice === c.id}
            style={{ ...styles.choice, ...(choice === c.id ? styles.choiceActive : {}) }}
            onClick={() => selectChoice(c.id)}
          >
            <div style={styles.choiceTitle}>{c.title}</div>
            <div style={{ color: theme.textMuted }}>{c.body}</div>
          </button>
        ))}
      </div>
      {choice === "cloud" && (
        <div style={styles.note}>
          <div style={{ ...styles.label, marginBottom: 6 }}>OpenAI-compatible answer endpoint</div>
          <div style={{ display: "grid", gap: 6 }}>
            <label style={styles.label}>API base URL</label>
            <input
              style={styles.input}
              value={cloudBase}
              onChange={(e) => setCloudBase(e.target.value)}
              placeholder="https://api.openai.com/v1"
            />
            <label style={styles.label}>API key (stored in the OS keychain)</label>
            <input
              style={styles.input}
              type="password"
              value={cloudKey}
              onChange={(e) => setCloudKey(e.target.value)}
              placeholder={cloudKeyStored ? "•••••••• (stored; type to replace)" : "sk-…"}
            />
            <label style={styles.label}>Model</label>
            <input
              style={styles.input}
              value={cloudModel}
              onChange={(e) => setCloudModel(e.target.value)}
              placeholder="gpt-4o-mini"
            />
            <div>
              <button style={{ ...styles.button, ...styles.secondary }} disabled={cloudBusy} onClick={saveCloudEndpoint}>
                {cloudBusy ? "Saving…" : "Save & test"}
              </button>
            </div>
            {cloudMsg && <div style={{ fontSize: 12, color: theme.accentAlt }}>{cloudMsg}</div>}
          </div>
        </div>
      )}
      <div style={styles.hint}>Switch any time in Settings; the index is the same in every mode.</div>

      <div style={styles.note}>
        <div style={{ ...styles.label, marginBottom: 6 }}>Search embeddings (needed in both modes)</div>
        <BuiltinEmbedder onReady={recheck} />
        {reachable && !ollamaServes && (
          <div style={{ marginTop: 10, fontSize: 13 }}>
            Ollama is running. {builtinServes ? "Optional: " : "Or "}pull <code>{embedModel}</code> into it for faster indexing, same
            vectors, nothing re-embeds when you switch.
            {!pull.pulling ? (
              <div>
                <button style={{ ...styles.button, ...styles.secondary, marginTop: 6 }} onClick={pullEmbed}>
                  Pull {embedModel} (~270 MB)
                </button>
              </div>
            ) : (
              <PullProgress pulls={pull.pulls} models={[embedModel]} error={null} />
            )}
            {pull.pullError && <div style={{ fontSize: 12, color: theme.red, marginTop: 6 }}>{pull.pullError}</div>}
          </div>
        )}
        {ollamaServes && (
          <div style={{ ...styles.checkRow, marginTop: 8, fontSize: 13 }}>
            <span style={{ ...styles.dot, background: theme.green }} />
            <span>Ollama serves {embedModel}, so indexing uses it. The built-in model takes over when Ollama is off.</span>
          </div>
        )}
        {embed && !searchReady && (
          <div style={{ ...styles.hint, marginTop: 8 }}>
            You can continue now. Search stays keyword-only until an embedding model is ready, then catches up on its own.
          </div>
        )}
        <div style={{ ...styles.hint, marginTop: 8 }}>
          A cloud embedder or your AI agent never sees Sensitive sources unless you allow it in Settings → Sensitive sources.
        </div>
      </div>
    </div>
  );
}
