#!/usr/bin/env bash
# Smoke test for the AnchorCore Team Docker image (hosting/Dockerfile).
# Shared by .github/workflows/ci.yml, .github/workflows/release.yml (before
# pushing to GHCR), and local checks:
#   bash scripts/ci_docker_team_smoke.sh [image] [port]
set -euo pipefail

IMAGE="${1:-anchorcore:team}"
PORT="${2:-18080}"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
SUFFIX="$$"
C_TEAM="ac-smoke-team-${SUFFIX}"
C_AUTH="ac-smoke-auth-${SUFFIX}"

fail() { echo "FAIL: $*" >&2; exit 1; }
code() { curl -s -o /dev/null -w "%{http_code}" "$@"; }

cleanup() {
  local rc=$?
  if [ "$rc" -ne 0 ]; then
    echo "=== Container logs (failure) ===" >&2
    docker logs "$C_TEAM" 2>&1 || true
    docker logs "$C_AUTH" 2>&1 || true
  fi
  docker rm -f "$C_TEAM" "$C_AUTH" >/dev/null 2>&1 || true
}
trap cleanup EXIT

wait_health() {
  local url="$1"
  for _ in $(seq 1 40); do
    if curl -sf "$url/health" >/dev/null 2>&1; then return 0; fi
    sleep 0.5
  done
  fail "server at $url did not become healthy"
}

echo "==> 1/4 Auth secret boot gates ($IMAGE)"
out=$(docker run --rm "$IMAGE" 2>&1 || true)
echo "$out" | grep -q "ANCHOR_AUTH_SECRET" || fail "expected ANCHOR_AUTH_SECRET refusal, got: $out"
if docker run --rm -e ANCHOR_AUTH_SECRET=short "$IMAGE" >/dev/null 2>&1; then
  fail "Team image booted with a short ANCHOR_AUTH_SECRET"
fi
echo "ok: refuses missing and short ANCHOR_AUTH_SECRET"

echo "==> 2/4 Non-root user + pre-baked built-in embedding model"
out=$(docker run --rm --entrypoint sh "$IMAGE" -c 'id -u && anchorcore embed-model status')
echo "$out"
echo "$out" | grep -q "^10001$" || fail "expected uid 10001"
echo "$out" | grep -q "nomic-embed-text-v1.5 ready" || fail "built-in model not ready"

echo "==> 3/4 Team unlicensed boot — /health, SPA UI token, signup, 402/422 gates"
docker run -d --name "$C_TEAM" \
  -e "ANCHOR_AUTH_SECRET=$(openssl rand -hex 32)" \
  -e "ANCHOR_OLLAMA_BASE_URL=http://localhost:1" \
  -p "${PORT}:8000" "$IMAGE" >/dev/null
BASE="http://127.0.0.1:${PORT}"
wait_health "$BASE"

health=$(curl -sf "$BASE/health")
echo "$health" | grep -q '"provider":"builtin"' || fail "expected builtin embedder in /health: $health"

html=$(curl -sf "$BASE/")
ui_tok=$(printf '%s' "$html" | sed -n 's/.*name="anchor-ui-token" content="\([^"]*\)".*/\1/p')
[ -n "$ui_tok" ] || fail "missing anchor-ui-token meta tag in /"

signup=$(curl -sf -X POST "$BASE/auth/signup" -H "Content-Type: application/json" \
  -d '{"email":"admin@ci.example","password":"ci-admin-password-123"}')
tok=$(printf '%s' "$signup" | sed -n 's/.*"access_token":"\([^"]*\)".*/\1/p')
[ -n "$tok" ] || fail "admin signup returned no access_token: $signup"

lic=$(curl -sf -H "Authorization: Bearer $tok" "$BASE/system/license")
echo "$lic" | grep -q '"license_required":true' || fail "expected license_required:true: $lic"

c=$(code -H "Authorization: Bearer $tok" "$BASE/sources")
[ "$c" = "402" ] || fail "expected 402 on unlicensed GET /sources, got $c"

c=$(code -X POST -H "Authorization: Bearer $tok" -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize"}' "$BASE/mcp")
[ "$c" = "402" ] || fail "expected 402 on unlicensed POST /mcp, got $c"

c=$(code -X PUT -H "Authorization: Bearer $tok" -H "Content-Type: application/json" \
  -d '{"license":"{}"}' "$BASE/system/license")
[ "$c" = "403" ] || fail "expected 403 on PUT /system/license without UI headers, got $c"

c=$(code -X PUT -H "Authorization: Bearer $tok" \
  -H "X-Anchor-Client: ui" -H "X-Anchor-UI-Token: $ui_tok" \
  -H "Content-Type: application/json" \
  -d '{"license":"{\"payload\":{\"edition\":\"team\"},\"signature\":\"bad\"}"}' \
  "$BASE/system/license")
[ "$c" = "422" ] || fail "expected 422 on invalid PUT /system/license, got $c"

docker rm -f "$C_TEAM" >/dev/null
echo "ok: Team unlicensed boot, builtin embedder, UI token, 402/403/422 gates"

echo "==> 4/4 Auth smoke, embedded skills, and live CLI export"
docker run -d --name "$C_AUTH" \
  -e "ANCHOR_EDITION=personal" \
  -e "ANCHOR_AUTH_SECRET=$(openssl rand -hex 32)" \
  -e "ANCHOR_OLLAMA_BASE_URL=http://localhost:1" \
  -p "${PORT}:8000" "$IMAGE" >/dev/null
wait_health "$BASE"

bash "${SCRIPT_DIR}/ci_team_auth_smoke.sh" "$BASE"

docker exec "$C_AUTH" anchorcore export --out /tmp/ci-smoke.anchorcore-backup
docker exec "$C_AUTH" test -s /tmp/ci-smoke.anchorcore-backup
echo "ok: live docker exec anchorcore export"
echo "Docker Team smoke OK ($IMAGE)"
