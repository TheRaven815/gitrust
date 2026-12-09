#!/usr/bin/env bash
set -euo pipefail

# Packages GitRust for macOS (Apple Silicon arm64 or Intel x64):
# - Builds release binary
# - Assembles GitRust.app bundle with Info.plist
# - Code-signs with Hardened Runtime when APPLE_SIGNING_IDENTITY is configured
# - Creates compressed .dmg + optional Apple notarization & stapling
# - Writes .sha256 sidecar checksum

VERSION="${1:-0.1.0}"
ARCH="${2:-arm64}"
TARGET="${3:-aarch64-apple-darwin}"
OUT_DIR="${4:-dist}"

CLEAN_VERSION="${VERSION#v}"
CLEAN_VERSION="${CLEAN_VERSION#V}"

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

echo "[GitRust] Building macOS release binary for ${TARGET}..."
cargo build --release --target "${TARGET}" -p gitrust-app

BIN_PATH="${ROOT_DIR}/target/${TARGET}/release/gitrust-app"
mkdir -p "${OUT_DIR}"
ABS_OUT="$(cd "${OUT_DIR}" && pwd)"

STAGE_DIR="${ABS_OUT}/stage-macos-${ARCH}"
APP_BUNDLE="${STAGE_DIR}/GitRust.app"
rm -rf "${STAGE_DIR}"
mkdir -p "${APP_BUNDLE}/Contents/MacOS" "${APP_BUNDLE}/Contents/Resources"

cp "${BIN_PATH}" "${APP_BUNDLE}/Contents/MacOS/gitrust"
chmod +x "${APP_BUNDLE}/Contents/MacOS/gitrust"

cat > "${APP_BUNDLE}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>gitrust</string>
  <key>CFBundleIdentifier</key>
  <string>dev.gitrust.desktop</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>GitRust</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${CLEAN_VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${CLEAN_VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>12.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  echo "[GitRust] Code-signing GitRust.app with hardened runtime..."
  codesign --force --deep --options runtime --timestamp \
    --sign "${APPLE_SIGNING_IDENTITY}" \
    "${APP_BUNDLE}"
  codesign --verify --deep --strict --verbose=2 "${APP_BUNDLE}"
else
  echo "[GitRust] APPLE_SIGNING_IDENTITY not set; performing ad-hoc local signature."
  codesign --force --deep --sign - "${APP_BUNDLE}" || true
fi

ln -s /Applications "${STAGE_DIR}/Applications"
DMG_NAME="gitrust-${CLEAN_VERSION}-macos-${ARCH}.dmg"
DMG_PATH="${ABS_OUT}/${DMG_NAME}"
rm -f "${DMG_PATH}"

hdiutil create \
  -volname "GitRust ${CLEAN_VERSION}" \
  -srcfolder "${STAGE_DIR}" \
  -ov -format UDZO \
  "${DMG_PATH}"

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  codesign --force --timestamp --sign "${APPLE_SIGNING_IDENTITY}" "${DMG_PATH}"
fi

if [[ -n "${APPLE_ID:-}" && -n "${APPLE_APP_SPECIFIC_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]]; then
  echo "[GitRust] Submitting DMG for Apple notarization..."
  xcrun notarytool submit "${DMG_PATH}" \
    --apple-id "${APPLE_ID}" \
    --password "${APPLE_APP_SPECIFIC_PASSWORD}" \
    --team-id "${APPLE_TEAM_ID}" \
    --wait
  xcrun stapler staple "${DMG_PATH}"
fi

(cd "${ABS_OUT}" && shasum -a 256 "${DMG_NAME}" > "${DMG_NAME}.sha256")
rm -rf "${STAGE_DIR}"
echo "[GitRust] macOS packaging complete -> ${DMG_PATH}"
