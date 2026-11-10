# Team self-hosted — one container (Rust)

> **Same backend as the Personal app.** This image runs the shipped Rust
> binary: Axum + SQLite (FTS5 + embedding scan), the React UI embedded, state on a
> `/data` volume. One container, one process — no Postgres sidecar, no Python.
> The Team edition requires a paid platform license (request a quote at
> https://anchorcore.dev/team), verified offline at
> startup (missing/forged refuses to boot; lapsed maintenance warns and runs).

## Quickstart

```bash
# from the repo root
cp hosting/.env.example hosting/.env     # edit: license + ANCHOR_AUTH_SECRET + models + access URL
docker compose -f hosting/docker-compose.yml up --build
# app at http://localhost:8000 — first visit: "Create the first account"
```

`ANCHOR_AUTH_SECRET` is required: Compose stops with
`set ANCHOR_AUTH_SECRET in hosting/.env` until it holds a value
(`openssl rand -hex 32`), because the Team binary refuses to bind `0.0.0.0`
without it.

Build without Compose:

```bash
docker build -f hosting/Dockerfile -t anchorcore:team .
docker run -d --name anchorcore -p 8000:8000 \
  -v anchorcore-data:/data \
  -v "$PWD/license.json:/data/license.json:ro" \
  -e ANCHOR_LICENSE_FILE=/data/license.json \
  -e ANCHOR_AUTH_SECRET="$(openssl rand -hex 32)" \
  -e ANCHOR_OLLAMA_BASE_URL=http://host.docker.internal:11434 \
  anchorcore:team
```

Releases also publish a prebuilt image: `ghcr.io/atsirkunov/anchorcore:<version>`
and `:team` (built by CI on `v*` tags).

## License

The image bakes `ANCHOR_EDITION=team` and verifies the license offline on
every boot — ed25519, format-compatible with `scripts/make_license.py`
(checker: `rust/crates/anchorcore/src/license.rs`).

- Mount the file: `-v /path/to/license.json:/data/license.json:ro -e ANCHOR_LICENSE_FILE=/data/license.json`
  (Compose: uncomment the volume + env lines in `docker-compose.yml`), or paste
  the JSON into `ANCHOR_LICENSE`.
- Missing/forged → refuses to boot (exit 2). Expired maintenance → boots with a
  warning (maintenance lapsing only stops support/updates; the app keeps running).
- Issue licenses with `python scripts/make_license.py issue --org "Acme"` on
  the seller machine. The signing private key never ships or gets committed.

## Models

Same options as Personal:

- **Local (default):** run [Ollama](https://ollama.com) on the host; Compose
  already points the container at `host.docker.internal:11434`. Pull
  `nomic-embed-text` there (plus a chat model such as `llama3.2:3b` only if
  you want `local`-mode answers — ingest never uses a chat model, and in
  `agent` mode your agent writes the answers).
- **Cloud:** any OpenAI-compatible API — set base URL + key in `.env` or in
  the app's Settings tab (runtime-mutable, no restart).
- **Without models:** keyword search still works; answers degrade honestly.

## Networking & auth

- The container listens on `0.0.0.0:8000`; map ports or put it behind your
  ingress / Cloudflare Tunnel. The app speaks plain HTTP — terminate TLS in
  front (Caddy, Traefik, your cloud LB).
- `http://localhost:8000` works out of the box. For LAN/VPC IPs or a domain,
  add each access URL to `ANCHOR_CORS_ORIGINS` (Host/Origin allowlist).
- Team logins: `ANCHOR_AUTH_SECRET` enables `/auth` (signup/login, HS256
  JWT). Signup creates the **first account only** — once one exists,
  `POST /auth/signup` is 403 and that account signs in with login (more
  accounts and roles are not built yet). The secret is **required** on any
  non-loopback bind: Team refuses to boot
  on `0.0.0.0` without it, because Host/Origin checks authenticate nothing
  against non-browser clients.
- With the secret set, the app opens on a sign-in screen ("First time here?
  Create the first account" on a fresh instance). The browser keeps the
  token in local storage until **Sign out** (header) or until it expires
  (`ANCHOR_AUTH_TOKEN_HOURS`, default 168), then asks again. Keep the secret
  stable: changing it signs everyone out.
- `ANCHOR_CORS_ORIGINS` is read once at startup; restart after changing it.
- Failed logins are rate-limited per client address **and** email: 5 failures
  in a minute lock that email from that address for a minute (429), and 50
  failures from one address across any emails lock the address. A teammate on
  another address is never locked out by someone else's guesses. The address
  is the TCP peer; behind a reverse proxy set `ANCHOR_TRUSTED_PROXY=1` so the
  first `X-Forwarded-For` (or `X-Real-IP`) hop counts instead — only when the
  proxy overwrites those headers, since clients can send them too.
- Requests without a valid token get 401 with a JSON `{"detail": …}` body.

## Operations

- **Data** (the `appdata` volume, `/data`): `anchorcore.db` (SQLite),
  `secrets.enc.*` (file secret store), `anchorcore.log`, your `license.json`
  if mounted. Back it up like any file — there is no database server.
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
