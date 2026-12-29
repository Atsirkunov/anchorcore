#!/usr/bin/env bash
# AnchorCore packaged build (B24 + Rust shipped 1.0.20). Run from repo root:
#   ./build.sh
# Produces dist/AnchorCore.app — double-click macOS app (no terminal, opens browser),
# ad-hoc signed (not notarized: first launch needs Open Anyway) — then packs it the
# same way as CI (release.yml build-rust-macos):
#   dist/AnchorCore-macos.dmg  — AnchorCore.app + /Applications symlink (R41.2)
#   dist/AnchorCore-macos.zip  — the same .app, zipped (kept one release)
# Rust binary is the shipped artifact (frontend/dist embedded via include_dir!).
# Requires: macOS (codesign, hdiutil), Rust ($HOME/.cargo/env), Node 20.
set -euo pipefail

[ "$(uname -s)" = "Darwin" ] || { echo "build.sh: macOS only (codesign + hdiutil); use build.ps1 on Windows, cargo build --release on Linux" >&2; exit 1; }

cd "$(dirname "$0")"
ROOT="$(pwd)"
VERSION="$(grep -E '^version = ' "$ROOT/rust/Cargo.toml" | head -1 | sed -E 's/.*\"([^\"]+)\".*/\1/')"

# 0. Kill a running app so the binary isn't locked while we overwrite it.
pkill -f "dist/AnchorCore.app" 2>/dev/null || true
pkill -f "dist/AnchorCore" 2>/dev/null || true
sleep 0.5

# 1. Frontend build (embedded into Rust binary via include_dir!)
echo "==> Building frontend (npm run build)..."
(cd "$ROOT/frontend" && npm run build)

# 2. Rust release build (statically-linked, lto+strip, 9.9M)
echo "==> Building Rust anchorcore $VERSION (cargo build --release)..."
source "$HOME/.cargo/env" 2>/dev/null || true
(cd "$ROOT/rust" && cargo build --release)

# 3. Create double-click .app bundle wrapping the Rust binary
echo "==> Creating dist/AnchorCore.app (Rust)..."
rm -rf "$ROOT/dist/AnchorCore.app"
mkdir -p "$ROOT/dist/AnchorCore.app/Contents/MacOS"
mkdir -p "$ROOT/dist/AnchorCore.app/Contents/Resources"
cp "$ROOT/rust/target/release/anchorcore" "$ROOT/dist/AnchorCore.app/Contents/MacOS/AnchorCore"
chmod +x "$ROOT/dist/AnchorCore.app/Contents/MacOS/AnchorCore"

# R51.19: generate AppIcon.icns (Stone & Sage mark matching frontend/public/favicon.svg)
# and bundle it into Contents/Resources/ so Finder/Dock show the AnchorCore icon.
ICON_TMP="$(mktemp -d "${TMPDIR:-/tmp}/anchorcore-icon.XXXXXX")"
python3 - "$ICON_TMP/icon_512.png" <<'PY'
import math, struct, sys, zlib
N = 512
S = N / 64.0
TAUPE, PINE, CLEAR = (0x9A, 0x8B, 0x7A, 0xFF), (0x4A, 0x5A, 0x52, 0xFF), bytes((0, 0, 0, 0))
def sdf(px, py, x0, y0, w, h, r):
    dx = abs(px - (x0 + w * 0.5)) - (w * 0.5 - r)
    dy = abs(py - (y0 + h * 0.5)) - (h * 0.5 - r)
    return math.hypot(max(dx, 0.0), max(dy, 0.0)) + min(max(dx, dy), 0.0) - r
def blend(dst, src, a):
    if a <= 0.0: return dst
    if a >= 1.0: return bytes(src)
    ia = 1.0 - a
    return bytes(int(src[i] * a + dst[i] * ia + 0.5) for i in range(4))
rows = bytearray()
shapes = ((16, 12, 10, 40, 3, PINE), (32, 17, 16, 6, 3, TAUPE), (32, 29, 12, 6, 3, TAUPE), (32, 41, 16, 6, 3, TAUPE))
for y in range(N):
    rows.append(0)
    py = (y + 0.5) / S
    for x in range(N):
        px = (x + 0.5) / S
        d0 = sdf(px, py, 2, 2, 60, 60, 14)
        if d0 > 2.2:
            rows.extend(CLEAR)
            continue
        a0 = max(0.0, min(1.0, 0.5 - d0 * S))
        c = bytes((0xF2, 0xF0, 0xEB, int(255 * a0 + 0.5))) if a0 > 0.0 else CLEAR
        for rx, ry, rw, rh, rr, col in shapes:
            a = max(0.0, min(1.0, 0.5 - sdf(px, py, rx, ry, rw, rh, rr) * S))
            if a > 0.0:
                c = blend(c, col, a)
        a_s = max(0.0, min(1.0, 0.5 - (abs(d0) - 2.0) * S))
        if a_s > 0.0:
            c = blend(c, TAUPE, a_s)
        rows.extend(c)
def chunk(tag, data):
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
ihdr = struct.pack(">IIBBBBB", N, N, 8, 6, 0, 0, 0)
with open(sys.argv[1], "wb") as f:
    f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(rows), 6)) + chunk(b"IEND", b""))
PY
ICONSET="$ICON_TMP/AppIcon.iconset"
mkdir -p "$ICONSET"
for SZ in 16 32 128 256 512; do
  sips -s format png -z "$SZ" "$SZ" "$ICON_TMP/icon_512.png" --out "$ICONSET/icon_${SZ}x${SZ}.png" >/dev/null
  SZ2=$((SZ * 2))
  sips -s format png -z "$SZ2" "$SZ2" "$ICON_TMP/icon_512.png" --out "$ICONSET/icon_${SZ}x${SZ}@2x.png" >/dev/null
done
if ! iconutil -c icns "$ICONSET" -o "$ROOT/dist/AnchorCore.app/Contents/Resources/AppIcon.icns" 2>/dev/null; then
  sips -s format icns "$ICON_TMP/icon_512.png" --out "$ROOT/dist/AnchorCore.app/Contents/Resources/AppIcon.icns" >/dev/null
fi
rm -rf "$ICON_TMP"
[ -s "$ROOT/dist/AnchorCore.app/Contents/Resources/AppIcon.icns" ] || { echo "FAULT: AppIcon.icns was not generated" >&2; exit 1; }

# R20.8: `anchorcore mcp` is a mode of the same binary — nothing else to bundle.
cat > "$ROOT/dist/AnchorCore.app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>AnchorCore</string>
  <key>CFBundleIdentifier</key><string>com.anchorcore.app</string>
  <key>CFBundleName</key><string>AnchorCore</string>
  <key>CFBundleDisplayName</key><string>AnchorCore</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>LSMinimumSystemVersion</key><string>10.13</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSUIElement</key><false/>
</dict>
</plist>
PLIST

# 4. Sign the .app. R41.4: with NOTARY_PROFILE set (a `notarytool
# store-credentials` profile) and a Developer ID Application identity in the
# keychain, sign like release.yml (hardened runtime + timestamp) and notarize +
# staple; otherwise ad-hoc sign so Gatekeeper shows "Open Anyway".
DEVID=""
if [ -n "${NOTARY_PROFILE:-}" ]; then
  DEVID="$(security find-identity -v -p codesigning | awk '/Developer ID Application/ {print $2; exit}')"
  [ -n "$DEVID" ] || { echo "FAULT: NOTARY_PROFILE is set but no 'Developer ID Application' identity is in the keychain" >&2; exit 1; }
fi
if [ -n "$DEVID" ]; then
  echo "==> Developer ID signing + notarizing dist/AnchorCore.app (Rust $VERSION)..."
  codesign --force --options runtime --timestamp --sign "$DEVID" "$ROOT/dist/AnchorCore.app"
  codesign --verify --deep --strict "$ROOT/dist/AnchorCore.app"
  NOTARY_ZIP="$(mktemp -d "${TMPDIR:-/tmp}/anchorcore-notary.XXXXXX")/AnchorCore.zip"
  ditto -c -k --keepParent "$ROOT/dist/AnchorCore.app" "$NOTARY_ZIP"
  bash "$ROOT/scripts/notarize_macos.sh" "$NOTARY_ZIP" "$ROOT/dist/AnchorCore.app"
  rm -rf "$(dirname "$NOTARY_ZIP")"
else
  echo "==> Ad-hoc signing dist/AnchorCore.app (Rust $VERSION; set NOTARY_PROFILE to notarize)..."
  codesign --force --deep --sign - "$ROOT/dist/AnchorCore.app"
  codesign --verify --verbose=2 "$ROOT/dist/AnchorCore.app" 2>&1 | head -n 5 || true
fi

# 5. Zip for distribution (Finder shows .app as one file; recipients unzip once)
# Same name as the CI asset (release.yml build-rust-macos).
echo "==> Zipping dist/AnchorCore.app..."
rm -f "$ROOT/dist/AnchorCore-macos.zip"
(cd "$ROOT/dist" && zip -rq AnchorCore-macos.zip AnchorCore.app)

# 6. R41.2: drag-to-Applications DMG + the CI checks (layout, signature, MCP
# handshake against the mounted payload). Shared scripts keep CI and local identical.
echo "==> Packing dist/AnchorCore-macos.dmg..."
bash "$ROOT/scripts/make_macos_dmg.sh" "$ROOT/dist/AnchorCore.app" "$ROOT/dist/AnchorCore-macos.dmg"
if [ -n "$DEVID" ]; then
  codesign --force --timestamp --sign "$DEVID" "$ROOT/dist/AnchorCore-macos.dmg"
  bash "$ROOT/scripts/notarize_macos.sh" "$ROOT/dist/AnchorCore-macos.dmg"
fi
ANCHOR_REQUIRE_NOTARIZED="$([ -n "$DEVID" ] && echo 1 || echo 0)" \
  bash "$ROOT/scripts/verify_macos_dmg.sh" "$ROOT/dist/AnchorCore-macos.dmg"

echo ""
echo "Done: $ROOT/dist/AnchorCore-macos.dmg (+ .zip) (Rust $VERSION, opens http://127.0.0.1:8000)"
echo "Open the DMG, drag AnchorCore.app onto Applications, then open it from /Applications."
echo "First run creates ~/.anchorcore and opens http://127.0.0.1:8000 (set ANCHOR_OPEN_BROWSER=0 to disable)"
