# Team self-hosted — one container (Rust)

> **Same backend as the Personal app.** This image runs the shipped Rust
> binary: Axum + SQLite (FTS5 + pre-normalized vector scan), the React UI
> embedded, state on a `/data` volume. One container, one process — no Postgres
> sidecar, no Python.
> The Team edition ($490/yr flat up to 25 members, or a free 14-day trial at
> https://anchorcore.dev/team#trial) verifies licenses 100% offline via Ed25519.
> Unlicensed or trial-expired containers boot cleanly and let the Admin paste
> or drop `anchorcore.lic` in the browser UI (or mount `ANCHOR_LICENSE_FILE`).

## Quickstart

```bash
# from the repo root
cp hosting/.env.example hosting/.env     # edit: ANCHOR_AUTH_SECRET + access URL (+ optional license/models)
docker compose -f hosting/docker-compose.yml up -d
# (pulls multi-arch ghcr.io/atsirkunov/anchorcore:team; add --build to compile from source)
# app at http://localhost:8000 — first visit: "Create the first account"
```

`ANCHOR_AUTH_SECRET` is required: Compose stops with
`set ANCHOR_AUTH_SECRET in hosting/.env` until it holds a value
(`openssl rand -hex 32`), because the Team binary refuses to bind `0.0.0.0`
without it.

Build without Compose:

```bash
docker build -f hosting/Dockerfile -t anchorcore:team .
docker run -d --name anchorcore --restart unless-stopped -p 8000:8000 \
  -v anchorcore-data:/data \
  -e ANCHOR_AUTH_SECRET="$(openssl rand -hex 32)" \
  -e ANCHOR_CORS_ORIGINS="https://memory.example.com" \
  anchorcore:team
# Sign in at http://localhost:8000 to create the Admin account and activate
# anchorcore.lic in the browser — or add for headless/GitOps activation:
#   -v "$PWD/anchorcore.lic:/etc/anchorcore/license.json:ro" -e ANCHOR_LICENSE_FILE=/etc/anchorcore/license.json
```

Releases also publish a multi-arch (`linux/amd64` + `linux/arm64`) prebuilt
image: `ghcr.io/atsirkunov/anchorcore:<version>` and `:team` (built and
smoke-tested by CI on `v*` tags).

## License

The image bakes `ANCHOR_EDITION=team` and verifies licenses 100% offline via
a compiled-in Ed25519 public key (checker: `rust/crates/anchorcore/src/license.rs`).

- **Browser activation (easiest):** Boot the container without a license file,
  sign in as Admin, and drag-and-drop `anchorcore.lic` (or paste its JSON) on
  the activation screen (saved atomically to `/data/license.json` with `0o600`
  permissions and hot-reloaded immediately — zero restart).
- **Headless / GitOps:** Mount `-v /path/to/anchorcore.lic:/etc/anchorcore/license.json:ro -e ANCHOR_LICENSE_FILE=/etc/anchorcore/license.json`
  (mounting outside `/data` keeps `/data/license.json` writable if an Admin
  later upgrades a trial key in the browser), or pass the JSON in
  `ANCHOR_LICENSE`. When multiple keys exist, the valid key with the latest
  `maintenance_until` wins (preferring paid over trial).
- **Perpetual fallback vs. trial:** Paid annual licenses keep running
  indefinitely in `Lapsed` mode after `maintenance_until` (only updates/support
  lapse). Free 14-day trial keys (`"trial": "true"`) expire on `maintenance_until`
  and gate API/MCP with `402` until an Admin drops in a paid key.
- Get a 14-day free trial key or buy Team ($490/yr up to 25 members) at
  https://anchorcore.dev/team.

## Models

Same options as Personal, with built-in embeddings pre-baked into the image:

- **Built-in embeddings (out of the box):** the image prefetches
  `nomic-embed-text-v1.5` (f16, SHA-256 verified) into `/opt/anchorcore/models`,
  so hybrid semantic + keyword search works with zero Ollama and zero runtime
  downloads.
- **Host Ollama (optional):** if [Ollama](https://ollama.com) runs on the host
  and serves `nomic-embed-text`, `auto` uses it for faster bulk indexing
  (identical vector family, zero re-embedding). Add a chat model such as
  `llama3.2:3b` only if you want `local`-mode written answers — ingest never
  uses a chat model, and in `agent` mode (`ANCHOR_LLM_MODE=agent`) your AI
  agent writes the answers from cited evidence.
- **Cloud:** any OpenAI-compatible API — set base URL + key in `.env` or in
  the app's Settings tab (runtime-mutable, no restart).

## Networking & auth

- The container listens on `0.0.0.0:8000`; map ports or put it behind your
  ingress / Cloudflare Tunnel. The app speaks plain HTTP — terminate TLS in
  front (Caddy, Traefik, your cloud LB).
- **Automatic HTTPS with Caddy (included):** set `ANCHOR_DOMAIN=memory.example.com`
  in `hosting/.env`, point DNS at the server, and launch with the Caddy overlay:
  ```bash
  docker compose -f hosting/docker-compose.yml -f hosting/docker-compose.caddy.yml up -d
  ```
  This provisions Let's Encrypt TLS on `:80`/`:443`, closes direct host port
  `8000`, sets `ANCHOR_TRUSTED_PROXY=1`, and adds `https://$ANCHOR_DOMAIN` to
  `ANCHOR_CORS_ORIGINS`.
- `http://localhost:8000` works out of the box. For LAN/VPC IPs, a domain, or
  a remapped `ANCHOR_PORT` (e.g. `ANCHOR_PORT=8080` → `http://localhost:8080`),
  add each access URL to `ANCHOR_CORS_ORIGINS` (Host/Origin allowlist).
- Team logins: `ANCHOR_AUTH_SECRET` (minimum 32 characters) enables `/auth`
  (Argon2id password hashes, HS256 JWT). The first signup creates the **Admin**
  account; teammates join via Admin-generated one-time expiring invite codes
  (`admin` or `member` roles, managed via `/auth/invites` and the web UI).
  The secret is **required** on any non-loopback bind: Team refuses to boot on
  `0.0.0.0` without it.
- Coding agents connect remotely over **Streamable HTTP `/mcp`** using
  revocable, read-only `ac_tok_*` API tokens (created in the **Agents** tab or
  `POST /auth/tokens`, optionally scoped to a single project or `public_only`).
- With the secret set, the app opens on a sign-in screen ("First time here?
  Create the first account" on a fresh instance). The browser keeps the
  token in local storage until **Sign out** (header) or until it expires
  (`ANCHOR_AUTH_TOKEN_HOURS`, default 168), then asks again. Keep the secret
  stable: changing it signs everyone out.
- `ANCHOR_CORS_ORIGINS` is read once at startup; restart after changing it.
- Failed logins are rate-limited per client address **and** email: 5 failures
  in a minute lock that email from that address for a minute (429), and 50
  failures from one address across any emails lock the address. The address is
  the TCP peer; behind a reverse proxy set `ANCHOR_TRUSTED_PROXY=1` so the
  rightmost `X-Forwarded-For` hop (appended by your proxy) or `X-Real-IP` counts
  instead.
- Requests without a valid token get 401 with a JSON `{"detail": …}` body.

## Operations

- **Data** (the `appdata` volume, `/data`): `anchorcore.db` (SQLite),
  `secrets.enc.*` (file secret store), `anchorcore.log`, and `license.json`
  when activated in the browser. Named volumes inherit UID `10001` ownership
  automatically; if you use a host bind mount (`-v /srv/anchorcore:/data`), run
  `chown -R 10001:10001 /srv/anchorcore` first. Back it up like any file —
  there is no database server.
- **Migrations** apply automatically at startup (`rusqlite_migration`).
- **Health:** `GET /health`; the image ships a `HEALTHCHECK`.
- **Config:** `.env` / compose `environment:` — see `.env.example`. Runtime
  model settings can also be changed in the app (Settings tab overrides env).

## History (why this changed)

The first skeleton (B46/v1.5) was a two-service Python stack — FastAPI built
from the frozen `archive/python-final` snapshot + a `pgvector/pg16` Postgres —
while the website promised "One Docker container" (B59). R19.1 moved the Team
image onto the shipped Rust binary: the promise is now the artifact. Postgres +
pgvector remains an option for the future Hosted (cloud) tier only; it is not
the Team self-hosted story.

See `docs/archived-python.md` for the archive layout (frozen backend, used by
the conformance suite and nothing else).
