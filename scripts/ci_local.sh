#!/usr/bin/env bash
# AnchorCore local CI gate (R51.22). Run from anywhere:
#   ./scripts/ci_local.sh          # full pre-push gate (Rust tests + lizard + frontend + website)
#   ./scripts/ci_local.sh --quick  # fast check (cargo check + lizard + frontend + website)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
QUICK=0
for arg in "$@"; do
  case "$arg" in
    --quick) QUICK=1 ;;
    -h|--help)
      echo "Usage: $0 [--quick]"
      echo "  default: version check, cargo check -D warnings, cargo test -p anchorcore, lizard, frontend, website"
      echo "  --quick: skips cargo test -p anchorcore for fast iteration"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 2
      ;;
  esac
done

echo "==> 1/6 Version single-source check"
python3 "$ROOT/scripts/sync_version.py" --check
python3 "$ROOT/rust/scripts/sync_version.py" --check

echo "==> 2/6 Rust format, strict check, and hard clippy gate"
(cd "$ROOT/rust" && cargo fmt --check)
(cd "$ROOT/rust" && RUSTFLAGS="-D warnings" cargo check --all-targets)
(cd "$ROOT/rust" && RUSTFLAGS="-D warnings" cargo clippy -p anchorcore -- \
  -A clippy::all \
  -D clippy::correctness \
  -D clippy::suspicious \
  -D clippy::perf \
  -D clippy::needless_range_loop \
  -D clippy::unnecessary_unwrap \
  -D clippy::redundant_closure \
  -D clippy::option_map_unit_fn \
  -D clippy::bind_instead_of_map)

if [ "$QUICK" -eq 0 ]; then
  echo "==> 3/6 Rust tests (unit + API contract + golden eval)"
  (cd "$ROOT/rust" && ANCHOR_SECRETS_NO_KEYRING=1 cargo test -p anchorcore)
else
  echo "==> 3/6 Rust tests (skipped: --quick)"
fi

echo "==> 4/6 Lizard complexity gate (baseline <= 5 warnings at CCN > 15)"
if command -v lizard >/dev/null 2>&1; then
  LIZARD_OUT="$(lizard -l rust -w "$ROOT/rust/crates/anchorcore/src" -C 15 || true)"
  WARN_COUNT="$(printf '%s\n' "$LIZARD_OUT" | grep -c 'warning:' || true)"
  if [ "$WARN_COUNT" -gt 5 ]; then
    echo "FAIL: lizard reported $WARN_COUNT warnings (baseline is 5):" >&2
    printf '%s\n' "$LIZARD_OUT" >&2
    exit 1
  fi
  echo "ok: lizard warnings = $WARN_COUNT (baseline <= 5)"
else
  echo "note: lizard not installed (pip install lizard) — skipped"
fi

echo "==> 5/6 Frontend checks"
(cd "$ROOT/frontend" && npm run lint && npm test && npm run build)

echo "==> 6/6 Website checks"
(cd "$ROOT/website" && npm run typecheck && npm run lint && npm run build)

echo ""
echo "ALL LOCAL CI GATES PASSED"
