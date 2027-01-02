# syntax=docker/dockerfile:1
# AnchorCore Team image — ONE container running the same Rust backend as the
# local app (R19.1 / B59). Frontend is embedded into the binary at build time;
# state lives in a SQLite file on the /data volume. No Python, no Postgres.
#
#   docker build -f hosting/Dockerfile -t anchorcore:team .
#
# The image bakes ANCHOR_EDITION=team and requires ANCHOR_AUTH_SECRET (>= 32
# chars) when binding 0.0.0.0. Unlicensed containers boot cleanly and let the
# Admin activate a key in the browser UI (see hosting/README.md). For a bare
# personal smoke without auth:
#   docker run -e ANCHOR_EDITION=personal -p 8000:8000 anchorcore:team

# ---------- 1) frontend (embedded into the binary via include_dir!) ----------
FROM node:20-slim AS frontend
WORKDIR /src/frontend
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY frontend/ ./
RUN npm run build

# ---------- 2) Rust toolchain + cargo-chef base (R53.5 multi-arch caching) ----------
FROM lukemathwalker/cargo-chef:latest-rust-slim-bookworm AS chef
RUN apt-get update \
  && apt-get install -y --no-install-recommends build-essential pkg-config \
  && rm -rf /var/lib/apt/lists/*
WORKDIR /src/rust

# ---------- 3) cargo-chef recipe (invalidates only on Cargo.toml / Cargo.lock) ----------
FROM chef AS planner
COPY rust/ .
RUN cargo chef prepare --recipe-path recipe.json

# ---------- 4) Rust release binary (deps layer cached in GHA across code edits) ----------
FROM chef AS builder
COPY --from=planner /src/rust/recipe.json recipe.json
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    cargo chef cook --release --recipe-path recipe.json
COPY rust/ /src/rust/
# R23.6: skills are baked in via include_str! (system.rs, skills_setup.rs) —
# without this the builder fails on a missing file. A newly SERVED skill
# needs no change here (whole dir) but must be re-included in
# Dockerfile.dockerignore (context filter); same for any new include
# OUTSIDE rust/.
COPY .agents/skills/ /src/.agents/skills/
# R50.21: the sample corpus is embedded via include_dir! (sample.rs) and
# written under /data/sample on request — same rule, include outside rust/.
COPY sample/ /src/sample/
COPY --from=frontend /src/frontend/dist /src/frontend/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    cargo build --release -p anchorcore \
  && cp /src/rust/target/release/anchorcore /usr/local/bin/anchorcore
# R45.4: prefetch the built-in embedder (pinned revision, SHA-256 checked,
# converted to f16) so the Team image embeds with no Ollama and no download
# at runtime. Cache mount id is pinned to the revision prefix in
# model_store.rs so code rebuilds skip re-downloading 547 MB while a revision
# bump gets a fresh cache.
RUN --mount=type=cache,id=anchorcore-embed-e9b67630,target=/var/cache/anchorcore-models \
    ANCHOR_MODELS_DIR=/var/cache/anchorcore-models ANCHOR_TRAY=0 \
    anchorcore --data-dir /tmp/anchorcore-build embed-model fetch \
  && rm -rf /opt/anchorcore/models \
  && mkdir -p /opt/anchorcore/models \
  && cp -a /var/cache/anchorcore-models/nomic-embed-text-v1.5 /opt/anchorcore/models/nomic-embed-text-v1.5

# ---------- 5) runtime — one process, one volume ----------
FROM debian:bookworm-slim
RUN apt-get update \
  && apt-get install -y --no-install-recommends ca-certificates curl \
  && rm -rf /var/lib/apt/lists/* \
  && useradd --system --uid 10001 --create-home --home-dir /home/anchorcore anchorcore \
  && install -d -o anchorcore -g anchorcore /data
COPY --from=builder /opt/anchorcore/models /opt/anchorcore/models
COPY --from=builder /usr/local/bin/anchorcore /usr/local/bin/anchorcore
ENV ANCHOR_DATA_DIR=/data \
    ANCHOR_MODELS_DIR=/opt/anchorcore/models \
    ANCHOR_SECRETS_NO_KEYRING=1 \
    ANCHOR_EDITION=team \
    ANCHOR_TRAY=0 \
    ANCHOR_OPEN_BROWSER=0
USER anchorcore
WORKDIR /home/anchorcore
EXPOSE 8000
HEALTHCHECK --interval=30s --timeout=15s --start-period=30s --retries=3 \
  CMD curl -fsS --max-time 10 http://127.0.0.1:8000/health || exit 1
CMD ["anchorcore", "--host", "0.0.0.0", "--port", "8000", "--data-dir", "/data"]
