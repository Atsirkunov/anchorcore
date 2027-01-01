import { useRef, useState, type DragEvent, type FormEvent } from "react";
import { api, errMsg } from "./api";
import { commonStyles, radius, theme } from "./theme";
import type { LicenseResponse } from "./types";

type Props = {
  onActivated: (res: LicenseResponse) => void;
  submitLabel?: string;
  compact?: boolean;
};

/** Drag-and-drop `.lic`/`.json` + raw JSON paste input for Team license activation/renewal. */
export function LicenseDropzone({ onActivated, submitLabel = "Activate license", compact = false }: Props) {
  const [raw, setRaw] = useState("");
  const [dragging, setDragging] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fileRef = useRef<HTMLInputElement>(null);

  const submitRaw = async (text: string) => {
    const trimmed = text.trim();
    if (!trimmed) {
      setError("Paste your license JSON or drop an anchorcore.lic file.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const res = await api.putSystemLicense(trimmed);
      setRaw("");
      onActivated(res);
    } catch (err) {
      setError(errMsg(err));
    } finally {
      setBusy(false);
    }
  };

  const loadFile = async (file: File | undefined) => {
    if (!file) return;
    try {
      const text = await file.text();
      setRaw(text);
      await submitRaw(text);
    } catch (err) {
      setError(errMsg(err));
    }
  };

  const handleDrop = (e: DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    setDragging(false);
    const file = e.dataTransfer?.files?.[0];
    void loadFile(file);
  };

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    void submitRaw(raw);
  };

  return (
    <form onSubmit={handleSubmit} style={{ display: "flex", flexDirection: "column", gap: compact ? 8 : 12 }}>
      <div
        onDragOver={(e) => {
          e.preventDefault();
          setDragging(true);
        }}
        onDragLeave={() => setDragging(false)}
        onDrop={handleDrop}
        style={{
          ...styles.dropzone,
          borderColor: dragging ? theme.accent : theme.border,
          background: dragging ? theme.bgHover : theme.bgElevated,
          padding: compact ? "0.65rem 0.8rem" : "0.9rem 1rem",
        }}
      >
        <div style={{ fontSize: compact ? 13 : 14, color: theme.textMuted }}>
          Drop <code style={{ fontFamily: theme.mono }}>anchorcore.lic</code> here, or{" "}
          <button
            type="button"
            disabled={busy}
            onClick={() => fileRef.current?.click()}
            style={styles.fileBtn}
          >
            choose a file
          </button>
        </div>
        <input
          ref={fileRef}
          type="file"
          accept=".lic,.json,application/json,text/plain"
          aria-label="Choose license file"
          style={{ display: "none" }}
          onChange={(e) => {
            const file = e.target.files?.[0];
            e.target.value = "";
            void loadFile(file);
          }}
        />
      </div>

      <label style={{ display: "flex", flexDirection: "column", gap: 4, fontSize: compact ? 13 : 14 }}>
        <span>Or paste license JSON</span>
        <textarea
          rows={compact ? 4 : 5}
          value={raw}
          onChange={(e) => setRaw(e.target.value)}
          placeholder='{"payload":{"edition":"team","org":"Acme Corp",...},"signature":"..."}'
          spellCheck={false}
          style={{ ...commonStyles.input, fontFamily: theme.mono, fontSize: 12, resize: "vertical" }}
        />
      </label>

      {error && (
        <div role="alert" style={styles.error}>
          {error}
        </div>
      )}

      <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
        <button type="submit" disabled={busy || !raw.trim()} style={{ ...styles.primary, opacity: busy || !raw.trim() ? 0.6 : 1 }}>
          {busy ? "Verifying…" : submitLabel}
        </button>
      </div>
    </form>
  );
}

const styles: Record<string, React.CSSProperties> = {
  dropzone: {
    borderWidth: 1,
    borderStyle: "dashed",
    borderRadius: radius,
    textAlign: "center",
  },
  fileBtn: {
    background: "none",
    border: "none",
    padding: 0,
    color: theme.text,
    textDecoration: "underline",
    cursor: "pointer",
    fontSize: "inherit",
  },
  error: {
    background: theme.redBg,
    border: `1px solid ${theme.redBorder}`,
    color: theme.redText,
    borderRadius: radius,
    padding: "0.55rem 0.75rem",
    fontSize: 13,
  },
  primary: {
    ...commonStyles.button,
    background: theme.accent,
    color: theme.onAccent,
    borderColor: theme.accent,
  },
};
