# AnchorCore — Hosting & Team Access

When `ANCHOR_AUTH_SECRET` is set (minimum 32 characters; e.g. `openssl rand -hex 32`),
AnchorCore switches to authenticated Team mode. Every API route except
`/health`, `/csrf`, `/auth/status`, `/auth/signup`, `/auth/login`, and the SPA
shell requires a `Bearer` token.

## Roles (`R43.18`)

Every account has a `role` (`admin` or `member`), returned by `/auth/signup`,
`/auth/login`, and `/auth/me`.

- **First account:** The first `POST /auth/signup` creates the instance's
  `admin` account. Existing databases upgraded via migration 41 promote the
  earliest user (`MIN(id)`) to `admin`.
- **Admin-only routes** (403 `{"detail": "admin role required"}` for members):
  - Mutating `/sources*` (`POST`/`PUT`/`DELETE`)
  - Mutating `/settings*` (`PUT`, `POST /settings/test-connection`)
  - `/backup/*` (`POST`)
  - `/auth/invites*` (all methods)
  - Mutating `/projects*` (`POST`/`PATCH`/`DELETE`)
  - `POST /system/sample`, mutating `/system/embed-model/*`
- **Member routes:** All read/query routes (`/qa`, `/qa/public`, `/qa/stream`,
  `/qa/search`, `/decisions`, `/actions`, `/items*`, `/entities*`, `/sections*`,
  `/media*`, `/glossary`, `GET /projects`, `GET /sources`, `POST /mcp`,
  `GET /auth/me`, and `/auth/tokens*` for their own tokens).

## Invite-Only Signup (`R43.18`)

After the first account exists, `POST /auth/signup` is closed (403) unless the
request includes a valid, unexpired, unused `invite_code`:

- `POST /auth/invites` (admin) — `{ "role": "member" | "admin", "expires_hours": 72 }`
  → `201 { id, code, role, expires_at }`. Plaintext `code` is returned once;
  only its SHA-256 hash is stored.
- `GET /auth/invites` (admin) — lists invite metadata (never `code_hash`).
- `DELETE /auth/invites/:id` (admin) — revokes/deletes an invite.

Redeeming an invite on `POST /auth/signup` assigns the invite's `role` and
marks `used_at` atomically in one `BEGIN IMMEDIATE` transaction.

## Revocable Scoped Read-Only API Tokens (`R51.15`)

Agents and CI jobs authenticate via revocable read-only API tokens (`ac_tok_<64 hex>`):

- `POST /auth/tokens` — `{ "name": "...", "project_id"?: number, "public_only"?: bool }`
  → `201 { id, name, token, token_prefix, project_id, public_only, created_at }`
  (plaintext `token` shown once; only `token_prefix` and SHA-256 `token_hash`
  are stored).
- `GET /auth/tokens` — lists token metadata (admins see all; members see their own).
- `DELETE /auth/tokens/:id` — revokes the token immediately (`revoked_at` set;
  subsequent calls return 401).

API tokens are strictly read-only (`GET`/`HEAD`/`OPTIONS` plus `POST` on
`/mcp`, `/qa`, `/qa/public`, `/qa/stream`, `/qa/search`; mutations return 403),
strip any UI headers so they never bypass the Sensitive gate, and enforce their
`project_id` / `public_only` scope on every query and MCP tool call.

## Streamable HTTP MCP (`B14.2`)

Point remote MCP clients at `POST https://your-host/mcp` with
`Authorization: Bearer ac_tok_...`. See [mcp.md](./mcp.md) for the full tool
surface.
