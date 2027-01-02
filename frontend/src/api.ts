import type { ApiToken, AppSettings, AskResponse, AskTurn, BackupExportOptions, BackupImportOptions, BackupImportReport, CancelJobResult, Citation, CreatedApiToken, CreatedTeamInvite, Entity, FolderListing, Health, Job, LicenseResponse, LogFile, McpClient, McpInfo, OnboardingState, Project, PullProgress, SensitiveSharing, SharingDestinationId, Source, EventGroup, EventLevel, EventMatch, EventSummary, SystemStatus, TeamInvite, TestConnectionResult, UpdateStatus, ActionFilters, ActionRecord, DecisionFilters, DecisionRecord, EmbedModelStatus, GlossaryEntry, ItemDetail, ItemList, MediaList, MediaPatch, MediaRow, RecordListing, ReportBundle, Section, Tag } from "./types";
import type { SkillInstallResult } from "./skillHandle";

export class RequestAbortedError extends Error {
  constructor(message = "Request cancelled") {
    super(message);
    this.name = "RequestAbortedError";
  }
}

/** R48.7: no reply in time — distinct from a cancel, and the server may still be working. */
export class RequestTimeoutError extends Error {
  constructor(timeoutMs: number) {
    super(`No reply after ${Math.round(timeoutMs / 1000)} s. The app may still be working on it. Try again in a moment.`);
    this.name = "RequestTimeoutError";
  }
}

/** One readable line from anything a request can throw. */
export const errMsg = (e: unknown): string => (e instanceof Error ? e.message : String(e));

const REQUEST_TIMEOUT_MS = 30_000;
/** Ask waits for generation: the server allows `answer_timeout` (120 s default) plus query expansion. */
export const ASK_TIMEOUT_MS = 180_000;
const MUTATING = new Set(["POST", "PUT", "PATCH", "DELETE"]);

// R7.1: per-session CSRF token for mutating requests. The server mints a new
// one on every start, so a refusal clears it and the request retries once.
let csrfToken: string | null = null;
async function getCsrfToken(): Promise<string | null> {
  if (csrfToken !== null) return csrfToken;
  try {
    const res = await fetch("/csrf", { method: "GET" });
    if (res.ok) csrfToken = ((await res.json()).csrf_token as string | undefined) ?? null;
  } catch {
    // unreachable server: the request itself reports it
  }
  return csrfToken;
}

/** fetch with an optional timeout and caller signal; a timeout and a cancel throw different errors. */
async function fetchWithTimeout(path: string, init: RequestInit, timeoutMs: number | null): Promise<Response> {
  const controller = new AbortController();
  let timedOut = false;
  const timer = timeoutMs === null ? undefined : window.setTimeout(() => {
    timedOut = true;
    controller.abort();
  }, timeoutMs);
  const external = init.signal;
  const forward = () => controller.abort();
  if (external?.aborted) controller.abort();
  else external?.addEventListener("abort", forward, { once: true });
  try {
    return await fetch(path, { ...init, signal: controller.signal });
  } catch (e) {
    if (timedOut && timeoutMs !== null) throw new RequestTimeoutError(timeoutMs);
    if (controller.signal.aborted) throw new RequestAbortedError();
    throw e;
  } finally {
    window.clearTimeout(timer);
    external?.removeEventListener("abort", forward);
  }
}

async function isCsrfRefusal(res: Response): Promise<boolean> {
  return res.status === 403 && (await res.clone().text()).includes("CSRF");
}

// R50.3 (Team): with `ANCHOR_AUTH_SECRET` set, every API route but /health,
// /csrf and /auth/{status,login,signup} needs `Authorization: Bearer`. The
// token lives in localStorage (best effort: a blocked store means signing in
// again per page load); a 401 drops it and tells the AuthGate to show sign-in.
const AUTH_TOKEN_KEY = "anchor-auth-token";
let authToken: string | null | undefined;

export function getAuthToken(): string | null {
  if (authToken === undefined) {
    try {
      authToken = localStorage.getItem(AUTH_TOKEN_KEY);
    } catch {
      authToken = null;
    }
  }
  return authToken;
}

export function setAuthToken(token: string | null): void {
  authToken = token;
  try {
    if (token) localStorage.setItem(AUTH_TOKEN_KEY, token);
    else localStorage.removeItem(AUTH_TOKEN_KEY);
  } catch {
    // storage blocked: the token lives for this page only
  }
}

const unauthorizedListeners = new Set<() => void>();

/** Called on every 401 from the app (never for a wrong password at sign-in). */
export function onUnauthorized(listener: () => void): () => void {
  unauthorizedListeners.add(listener);
  return () => {
    unauthorizedListeners.delete(listener);
  };
}

/** The sign-in form's own calls: a 401 there is a wrong password, shown in the form. */
const AUTH_FORM_PATHS = new Set(["/auth/login", "/auth/signup", "/auth/reset-password"]);

function handleUnauthorized(path: string, res: Response): void {
  if (res.status !== 401 || AUTH_FORM_PATHS.has(path)) return;
  setAuthToken(null);
  unauthorizedListeners.forEach((listener) => listener());
}

const licenseRequiredListeners = new Set<() => void>();

/** Called on any 402 Payment Required from Team edition (never fires in Personal mode). */
export function onLicenseRequired(listener: () => void): () => void {
  licenseRequiredListeners.add(listener);
  return () => {
    licenseRequiredListeners.delete(listener);
  };
}

function handleLicenseRequired(res: Response): void {
  if (res.status !== 402) return;
  licenseRequiredListeners.forEach((listener) => listener());
}

export type AuthUser = { id: number; email: string; role?: string };
type AuthSession = { access_token: string; token_type: string; user: AuthUser };

/** `{enabled}`: open without a token, so it decides whether to show sign-in. */
export const authStatus = () => request<{ enabled: boolean }>("/auth/status");

/** The signed-in account; a 401 here means the stored token is gone or expired. */
export const authMe = () => request<AuthUser>("/auth/me");

async function authForm(
  path: "/auth/login" | "/auth/signup",
  email: string,
  password: string,
  inviteCode?: string,
): Promise<AuthUser> {
  const payload: Record<string, string> = { email, password };
  if (inviteCode && inviteCode.trim()) payload.invite_code = inviteCode.trim();
  const session = await request<AuthSession>(path, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(payload),
  });
  setAuthToken(session.access_token);
  return session.user;
}

export const signIn = (email: string, password: string) => authForm("/auth/login", email, password);
/** Creates the first admin account (R50.2), or joins with a Team invite code (R43.18). */
export const createFirstAccount = (email: string, password: string, inviteCode?: string) =>
  authForm("/auth/signup", email, password, inviteCode);
/** R53.1: complete an admin-issued one-time password reset (`ac_rst_…`). */
export async function resetPassword(email: string, resetCode: string, password: string): Promise<AuthUser> {
  const session = await request<AuthSession>("/auth/reset-password", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ email, reset_code: resetCode.trim(), password }),
  });
  setAuthToken(session.access_token);
  return session.user;
}
/** Tokens are stateless on the server: signing out forgets this browser's copy. */
export const signOut = () => setAuthToken(null);

// R51.2: per-boot UI capability token injected into index.html <head>.
let uiToken: string | null | undefined;
function getUiToken(): string | null {
  if (uiToken === undefined) {
    uiToken =
      typeof document !== "undefined"
        ? document.querySelector('meta[name="anchor-ui-token"]')?.getAttribute("content") ?? null
        : null;
  }
  return uiToken;
}

/** Every call to the app goes through here: the UI client header + per-boot
 *  capability token (R35.5, R51.2), the Bearer token when signed in (R50.3),
 *  the CSRF token on mutations (R7.1, refreshed once when stale) and the
 *  timeout. A 401 drops the token. */
async function send(path: string, init: RequestInit = {}, timeoutMs: number | null = REQUEST_TIMEOUT_MS): Promise<Response> {
  const mutating = MUTATING.has((init.method ?? "GET").toUpperCase()) && path !== "/csrf";
  const attempt = async () => {
    const token = mutating ? await getCsrfToken() : null;
    const bearer = getAuthToken();
    const uiCap = getUiToken();
    const headers: Record<string, string> = {
      "X-Anchor-Client": "ui",
      ...(uiCap ? { "X-Anchor-UI-Token": uiCap } : {}),
      ...(init.headers as Record<string, string> | undefined),
      ...(token ? { "X-CSRF-Token": token } : {}),
      ...(bearer ? { Authorization: `Bearer ${bearer}` } : {}),
    };
    return fetchWithTimeout(path, { ...init, headers }, timeoutMs);
  };
  let res = await attempt();
  if (mutating && (await isCsrfRefusal(res))) {
    csrfToken = null;
    res = await attempt();
  }
  handleUnauthorized(path, res);
  handleLicenseRequired(res);
  return res;
}

async function request<T>(path: string, init?: RequestInit, timeoutMs: number | null = REQUEST_TIMEOUT_MS): Promise<T> {
  const res = await send(path, init, timeoutMs);
  if (!res.ok) throw new Error(await errorMessage(res));
  return res.json();
}

async function errorMessage(res: Response): Promise<string> {
  const text = (await res.text()).trim();
  if (!text) return `Request failed: ${res.status}`;
  try {
    const parsed = JSON.parse(text);
    if (typeof parsed.detail === "string") return parsed.detail;
  } catch {
    // not JSON — fall through
  }
  return text.slice(0, 500);
}

/** R35.5: raw bytes with the UI client header (`<img>` can't set headers,
 *  so thumbnails fetch through here and render a blob URL). */
async function requestBlob(path: string): Promise<Blob> {
  const res = await send(path);
  if (!res.ok) throw new Error(await errorMessage(res));
  return res.blob();
}

/** Hand a blob to the browser as a file download, then free the object URL. */
function saveBlob(blob: Blob, filename: string): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.style.display = "none";
  document.body.appendChild(a);
  try {
    a.click();
  } finally {
    a.remove();
    // revoke once the click has handed the URL to the browser's download path
    window.setTimeout(() => URL.revokeObjectURL(url), 0);
  }
}

export type AskStreamMeta = {
  citations: Citation[];
  retrieval: string;
  mode: string;
  refusal: string | null;
  warning: string | null;
};

export type AskStreamDone = {
  answer: string;
  mode: string;
  warning: string | null;
  citations?: Citation[];
  retrieval?: string;
  refusal?: string | null;
};

export type AskStreamHandlers = {
  onMeta?: (meta: AskStreamMeta) => void;
  onDelta?: (text: string) => void;
  onDone?: (done: AskStreamDone) => void;
};

function dispatchSseFrame(rawFrame: string, handlers: AskStreamHandlers): void {
  let eventName = "message";
  const dataLines: string[] = [];
  for (const line of rawFrame.split("\n")) {
    if (line.startsWith("event:")) {
      eventName = line.slice(6).trim();
    } else if (line.startsWith("data:")) {
      dataLines.push(line.slice(5).trimStart());
    }
  }
  if (dataLines.length === 0) return;
  const payload = dataLines.join("\n");
  if (eventName === "meta") {
    handlers.onMeta?.(JSON.parse(payload) as AskStreamMeta);
  } else if (eventName === "delta") {
    const parsed = JSON.parse(payload) as { text?: string };
    if (typeof parsed.text === "string" && parsed.text.length > 0) {
      handlers.onDelta?.(parsed.text);
    }
  } else if (eventName === "done") {
    handlers.onDone?.(JSON.parse(payload) as AskStreamDone);
  }
}

/** R45.9: filters → query string, dropping empty values. */
function recordQuery(f: Record<string, string | number | boolean | undefined>): string {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(f)) {
    if (v === undefined || v === "" || v === false) continue;
    q.set(k, String(v));
  }
  const qs = q.toString();
  return qs ? `?${qs}` : "";
}

export const api = {
  health: () => request<Health>("/health"),

  // R51.15 / R43.18: Team auth — status, revocable API tokens & invites.
  authStatus,
  listApiTokens: () => request<ApiToken[]>("/auth/tokens"),
  createApiToken: (payload: { name: string; project_id?: number | null; public_only?: boolean }) =>
    request<CreatedApiToken>("/auth/tokens", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    }),
  revokeApiToken: (id: number) =>
    request<{ revoked: boolean }>(`/auth/tokens/${id}`, { method: "DELETE" }),
  listInvites: () =>
    request<{ invites: TeamInvite[] } | TeamInvite[]>("/auth/invites").then((r) => (Array.isArray(r) ? r : r.invites ?? [])),
  createInvite: (payload?: { role?: "member" | "admin"; expires_hours?: number }) =>
    request<CreatedTeamInvite>("/auth/invites", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload ?? {}),
    }),
  deleteInvite: (id: number) =>
    request<{ deleted: boolean }>(`/auth/invites/${id}`, { method: "DELETE" }),
  // R53.1: Team admin user lifecycle (list, role/deactivate, password-reset invite).
  listUsers: () =>
    request<{ users: import("./types").TeamUser[] }>("/auth/users").then((r) => r.users ?? []),
  patchUser: (id: number, payload: { role?: "admin" | "member"; active?: boolean }) =>
    request<import("./types").TeamUser>(`/auth/users/${id}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    }),
  createResetInvite: (id: number, payload?: { expires_hours?: number }) =>
    request<import("./types").CreatedPasswordReset>(`/auth/users/${id}/reset-invite`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload ?? {}),
    }),

  // R45.9: decision log + action tracker (same contract as the MCP tools).
  listDecisions: (f: DecisionFilters = {}) =>
    request<RecordListing<"decisions", DecisionRecord>>(`/decisions${recordQuery(f)}`),
  listActions: (f: ActionFilters = {}) =>
    request<RecordListing<"actions", ActionRecord>>(`/actions${recordQuery(f)}`),

  listSources: () => request<Source[]>("/sources"),
  createSource: (payload: { connector: string; name: string; config: Record<string, string>; label?: string }) =>
    request<Source>("/sources", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    }),
  syncSource: (id: number) =>
    request<Job>(`/sources/${id}/sync`, { method: "POST" }),
  reclassifySource: (id: number) =>
    request<Job>(`/sources/${id}/reclassify`, { method: "POST" }),
  getJob: (id: number) => request<Job>(`/sources/jobs/${id}`),
  cancelJob: (id: number) =>
    request<CancelJobResult>(`/sources/jobs/${id}/cancel`, { method: "POST" }),
  listJobs: (sourceId?: number, limit = 10) => {
    const params = new URLSearchParams({ limit: String(limit) });
    if (sourceId !== undefined) params.set("source_id", String(sourceId));
    return request<Job[]>(`/sources/jobs?${params}`);
  },
  runningJobs: () => request<Job[]>("/sources/jobs/running"),
  deleteSource: (id: number) => request<{ deleted: boolean }>(`/sources/${id}`, { method: "DELETE" }),
  updateSource: (id: number, payload: { name?: string; enabled?: boolean; config?: Record<string, string>; label?: string }) =>
    request<Source>(`/sources/${id}`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    }),
  /** Form credentials, or `source_id` (R50.12) so the server fills a saved
   *  source's token itself — sent only toward that source's stored URL. */
  listJiraProjects: (payload: { base_url: string; email: string; token?: string; source_id?: number }) =>
    request<{ key: string; name: string }[]>("/sources/jira/projects", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    }),
  previewRest: (config: Record<string, string>) =>
    request<{ count: number; truncated: boolean; docs: { external_id: string; title: string; text_preview: string; author: string; updated_at: string; source_ref: string }[] }>(
      "/sources/rest/preview",
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ config }),
      },
    ),

  listProjects: () => request<Project[]>("/projects"),
  createProject: (payload: { name: string; source_ids?: number[] }) =>
    request<Project>("/projects", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    }),
  updateProject: (id: number, payload: { name?: string; is_default?: boolean; source_ids?: number[] }) =>
    request<Project>(`/projects/${id}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    }),
  deleteProject: (id: number) => request<{ deleted: boolean }>(`/projects/${id}`, { method: "DELETE" }),

  updateEntity: (id: number, payload: Partial<Pick<Entity, "kind" | "status" | "owner">>) =>
    request<Entity>(`/entities/${id}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    }),
  disputeEntity: (id: number, reason: string) =>
    request<Entity>(`/entities/${id}/dispute`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ reason }),
    }),

  // R45.13: people-owned glossary (replaces the "Words to confirm" queue).
  glossary: () => request<GlossaryEntry[]>("/glossary"),
  addGlossaryEntry: (term: string, expansion: string) =>
    request<GlossaryEntry>("/glossary", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ term, expansion }),
    }),
  deleteGlossaryEntry: (id: number) => request<{ deleted: number }>(`/glossary/${id}`, { method: "DELETE" }),
  setItemGlossary: (itemId: number, isGlossary: boolean) =>
    request<{ id: number; is_glossary: boolean }>(`/items/${itemId}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ is_glossary: isGlossary }),
    }),
  setItemSensitive: (itemId: number, sensitiveOverride: boolean | null) =>
    request<{ id: number; sensitive_override: boolean | null; effective_sensitive?: boolean }>(`/items/${itemId}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ sensitive_override: sensitiveOverride }),
    }),

  ask: (question: string, history: AskTurn[] = [], projectId?: number, signal?: AbortSignal, publicOnly = false) =>
    request<AskResponse>(publicOnly ? "/qa/public" : "/qa", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      signal,
      body: JSON.stringify({
        question,
        history: history.map((t) => ({ role: t.role, content: t.content })),
        project_id: projectId ?? null,
        public_only: publicOnly,
      }),
    }, ASK_TIMEOUT_MS),

  /** R51.18: two-phase SSE streaming ask (`POST /qa/stream`). Routes through
   *  `send()` so UI headers, CSRF, Bearer auth and 401 handling apply. */
  askStream: async (
    question: string,
    history: AskTurn[] = [],
    projectId?: number,
    signal?: AbortSignal,
    publicOnly = false,
    handlers: AskStreamHandlers = {},
  ): Promise<void> => {
    const res = await send(
      "/qa/stream",
      {
        method: "POST",
        headers: { "Content-Type": "application/json", Accept: "text/event-stream" },
        signal,
        body: JSON.stringify({
          question,
          history: history.map((t) => ({ role: t.role, content: t.content })),
          project_id: projectId ?? null,
          public_only: publicOnly,
        }),
      },
      ASK_TIMEOUT_MS,
    );
    if (!res.ok) throw new Error(await errorMessage(res));
    const reader = res.body?.getReader();
    if (!reader) return;
    const decoder = new TextDecoder();
    let buffer = "";
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true }).replace(/\r\n/g, "\n");
        let sep: number;
        while ((sep = buffer.indexOf("\n\n")) !== -1) {
          const frame = buffer.slice(0, sep);
          buffer = buffer.slice(sep + 2);
          if (frame.trim()) dispatchSseFrame(frame, handlers);
        }
      }
      buffer += decoder.decode().replace(/\r\n/g, "\n");
      if (buffer.trim()) dispatchSseFrame(buffer, handlers);
    } catch (e) {
      if (signal?.aborted) throw new RequestAbortedError();
      throw e;
    } finally {
      reader.releaseLock();
    }
  },

  systemStatus: () => request<SystemStatus>("/system/status"),
  systemLicense: () => request<LicenseResponse>("/system/license"),
  putSystemLicense: (license: string) =>
    request<LicenseResponse>("/system/license", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ license }),
    }),
  /** R47.0: redacted bundle for the last query ("it's wrong" flow). */
  getReport: (index = 0) =>
    request<ReportBundle>(`/system/report${index > 0 ? `?index=${index}` : ""}`),
  /** R29.1: `refresh` performs the GitHub request; without it this only reads the cache. */
  updateStatus: (refresh = false) => request<UpdateStatus>(`/system/update${refresh ? "?refresh=1" : ""}`),
  onboarding: () => request<OnboardingState>("/system/onboarding"),
  /** R50.21: write the embedded sample corpus under the data dir (idempotent, keeps edits). */
  prepareSample: () => request<{ path: string; written: number; kept: number }>("/system/sample", { method: "POST" }),
  getSettings: () => request<AppSettings>("/settings"),
  updateSettings: (payload: Partial<AppSettings>) =>
    request<AppSettings>("/settings", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    }),
  /** R35.6: per-destination Sensitive sharing (Settings → Sensitive sources). */
  getSensitiveSharing: () => request<SensitiveSharing>("/settings/sensitive-sharing"),
  /** R35.6: flip switches; each change is audited server-side. UI-only endpoint. */
  updateSensitiveSharing: (changes: Partial<Record<SharingDestinationId, boolean>>) =>
    request<SensitiveSharing>("/settings/sensitive-sharing", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(changes),
    }),
  testConnection: (provider: "ollama" | "embedder" | "answer") =>
    request<TestConnectionResult>("/settings/test-connection", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ provider }),
    }),
  // R47.2: the errors & warnings panel (grouped rows, filter counts, dismiss/restore).
  systemErrorGroups: (params: { levels: EventLevel[]; component?: string; sourceId?: number; includeDismissed?: boolean; limit?: number }) => {
    const q = new URLSearchParams({ group: "true" });
    if (params.levels.length) q.set("levels", params.levels.join(","));
    if (params.component) q.set("component", params.component);
    if (params.sourceId != null) q.set("source_id", String(params.sourceId));
    if (params.includeDismissed) q.set("include_dismissed", "true");
    if (params.limit) q.set("limit", String(params.limit));
    return request<EventGroup[]>(`/system/errors?${q}`);
  },
  systemErrorSummary: () => request<EventSummary>("/system/errors/summary"),
  dismissErrors: (match: EventMatch) =>
    request<{ dismissed: number }>("/system/errors/dismiss", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(match) }),
  restoreErrors: (match: EventMatch) =>
    request<{ restored: number }>("/system/errors/restore", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(match) }),
  systemLogs: () => request<LogFile[]>("/system/logs"),
  systemMcp: () => request<McpInfo>("/system/mcp"),
  browseFolders: (path?: string) => {
    const q = new URLSearchParams();
    if (path?.trim()) q.set("path", path.trim());
    return request<FolderListing>(`/system/fs${q.toString() ? `?${q}` : ""}`);
  },
  mcpClients: () => request<{ clients: McpClient[] }>("/system/mcp/clients"),
  mcpConnect: (client: string) =>
    request<{ ok: boolean; method?: string; config_path?: string; backup?: string | null; removed?: boolean; error?: string }>("/system/mcp/connect", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ client }),
    }),
  mcpDisconnect: (client: string) =>
    request<{ ok: boolean; method?: string; config_path?: string; removed?: boolean; error?: string }>("/system/mcp/disconnect", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ client }),
    }),
  logDownloadUrl: (name: string) => `/system/logs/${encodeURIComponent(name)}`,
  /** R50.3 follow-up: a plain `<a download>` can't carry the Bearer token, so
   *  when signed in the log comes through `send()` as a blob and is saved via
   *  a short-lived object URL. No timeout: a 10 MB log on a slow link is fine. */
  downloadLog: async (name: string): Promise<void> => {
    const res = await send(`/system/logs/${encodeURIComponent(name)}`, {}, null);
    if (!res.ok) throw new Error(await errorMessage(res));
    saveBlob(await res.blob(), name);
  },
  skillUrl: (name: string) => `/system/skills/${encodeURIComponent(name)}`,
  fetchSkill: async (name: string): Promise<string> => {
    const res = await send(`/system/skills/${encodeURIComponent(name)}`);
    if (!res.ok) throw new Error(await errorMessage(res));
    return res.text();
  },
  skillInstallTargets: () =>
    request<{
      skills: { name: string; dir: string; file: string }[];
      clients: { id: string; name: string; detected: boolean; skills_dir: string | null; search_handles?: string[] }[];
    }>("/system/skills/install-targets"),
  // R47.4: `handle` (search skill only) is the folder and `/name` it installs as.
  skillInstall: (name: string, client: string, handle?: string) =>
    request<SkillInstallResult>(
      `/system/skills/${encodeURIComponent(name)}/install`,
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(handle ? { client, handle } : { client }),
      }
    ),

  // R25.5: backup & restore. No timeout — an archive is a blob download and
  // an import is a multipart upload that may run for minutes.
  backupExport: async (payload: BackupExportOptions): Promise<{ blob: Blob; filename: string }> => {
    const res = await send(
      "/backup/export",
      { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(payload) },
      null,
    );
    if (!res.ok) throw new Error(await errorMessage(res));
    const disposition = res.headers.get("content-disposition") ?? "";
    const filename = /filename="([^"]+)"/.exec(disposition)?.[1] ?? "anchorcore-backup.anchorcore-backup";
    return { blob: await res.blob(), filename };
  },
  backupImport: async (file: File, options: BackupImportOptions): Promise<BackupImportReport> => {
    const form = new FormData();
    form.append("file", file);
    form.append("options", JSON.stringify(options));
    const res = await send("/backup/import", { method: "POST", body: form }, null);
    if (!res.ok) throw new Error(await errorMessage(res));
    return res.json();
  },

  startOllama: () => request<{ ok: boolean; already_running?: boolean; launched?: boolean; error?: string }>("/system/ollama/start", { method: "POST" }),
  pullModels: (models: string[]) =>
    request<{ started: string[]; already_running?: string[] }>("/system/ollama/pull", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ models }),
    }),
  ollamaPulls: () => request<{ pulls: PullProgress[] }>("/system/ollama/pulls"),
  embedModel: () => request<EmbedModelStatus>("/system/embed-model"),
  downloadEmbedModel: () =>
    request<{ started: boolean; ready: boolean }>("/system/embed-model/download", { method: "POST" }),

  sections: (params?: { item_id?: number; source_id?: number }) => {
    const q = new URLSearchParams();
    if (params?.item_id) q.set("item_id", String(params.item_id));
    if (params?.source_id) q.set("source_id", String(params.source_id));
    const qs = q.toString();
    return request<Section[]>(`/sections${qs ? `?${qs}` : ""}`);
  },
  tags: () => request<Tag[]>("/tags"),
  /** R46.12: images by attribution (`none` = unplaced; `total` is the badge). */
  media: (params?: { attribution?: string; source_id?: number; limit?: number; offset?: number }) => {
    const q = new URLSearchParams();
    if (params?.attribution) q.set("attribution", params.attribution);
    if (params?.source_id) q.set("source_id", String(params.source_id));
    if (params?.limit) q.set("limit", String(params.limit));
    if (params?.offset) q.set("offset", String(params.offset));
    const qs = q.toString();
    return request<MediaList>(`/media${qs ? `?${qs}` : ""}`);
  },
  /** R46.12: a person's caption / target / ignore for one image. */
  patchMedia: (assetId: string, patch: MediaPatch) =>
    request<MediaRow>(`/media/${encodeURIComponent(assetId)}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(patch),
    }),
  /** R35.5: one image's bytes (UI client header — Sensitive images stay
   *  visible to the person at the UI). */
  assetBlob: async (assetId: string): Promise<Blob> => requestBlob(`/media/${encodeURIComponent(assetId)}`),

  /** R46.11: one item with its `assets` (image refs; bytes via /media). */
  item: (itemId: number) => request<ItemDetail>(`/items/${itemId}`),
  listItems: (params?: { path_prefix?: string; source_id?: number; limit?: number; offset?: number }) => {
    const q = new URLSearchParams();
    if (params?.path_prefix) q.set("path_prefix", params.path_prefix);
    if (params?.source_id) q.set("source_id", String(params.source_id));
    if (params?.limit) q.set("limit", String(params.limit));
    if (params?.offset) q.set("offset", String(params.offset));
    const qs = q.toString();
    return request<ItemList>(`/items${qs ? `?${qs}` : ""}`);
  },
};
