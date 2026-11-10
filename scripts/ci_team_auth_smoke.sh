#!/usr/bin/env bash
# R50.3: Team auth smoke against a running server started with ANCHOR_AUTH_SECRET.
#   scripts/ci_team_auth_smoke.sh [base_url]   (default http://127.0.0.1:8000)
# Checks: /auth/status says enabled; an API route without a token is 401;
# the first signup returns a Bearer token; the same route with it is 200;
# a second signup is refused (403). Exits non-zero on the first failure.
set -euo pipefail

BASE="${1:-http://127.0.0.1:8000}"
UI=(-H "X-Anchor-Client: ui")
fail() { echo "FAIL: $*" >&2; exit 1; }
code() { curl -s -o /dev/null -w "%{http_code}" "$@"; }

status=$(curl -sf "$BASE/auth/status") || fail "/auth/status unreachable"
echo "auth/status: $status"
echo "$status" | grep -q '"enabled":true' || fail "auth is not enabled: $status"

c=$(code "${UI[@]}" "$BASE/sources")
[ "$c" = "401" ] || fail "GET /sources without a token returned $c, expected 401"
echo "no token: GET /sources -> 401"

email="ci-$(date +%s)@example.com"
password="ci-$(openssl rand -hex 12)"
signup=$(curl -s -w "\n%{http_code}" -X POST "$BASE/auth/signup" \
  -H "Content-Type: application/json" -d "{\"email\":\"$email\",\"password\":\"$password\"}")
signup_code=$(echo "$signup" | tail -n1)
[ "$signup_code" = "201" ] || fail "first signup returned $signup_code: $(echo "$signup" | head -n1)"
token=$(echo "$signup" | head -n1 | sed -n 's/.*"access_token":"\([^"]*\)".*/\1/p')
[ -n "$token" ] || fail "signup returned no access_token"
echo "signup: 201, token received"

c=$(code "${UI[@]}" -H "Authorization: Bearer $token" "$BASE/sources")
[ "$c" = "200" ] || fail "GET /sources with the token returned $c, expected 200"
echo "with token: GET /sources -> 200"

c=$(code -X POST "$BASE/auth/signup" -H "Content-Type: application/json" \
  -d "{\"email\":\"second-$email\",\"password\":\"$password\"}")
[ "$c" = "403" ] || fail "second signup returned $c, expected 403"
echo "second signup: 403"

c=$(code -X POST "$BASE/auth/login" -H "Content-Type: application/json" \
  -d "{\"email\":\"$email\",\"password\":\"$password\"}")
[ "$c" = "200" ] || fail "login returned $c, expected 200"
echo "login: 200"
echo "Team auth smoke OK"
