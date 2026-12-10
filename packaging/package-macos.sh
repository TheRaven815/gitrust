#!/usr/bin/env bash
set -euo pipefail

# Packages GitRust for macOS (Apple Silicon arm64 or Intel x64):
# - Verifies version against workspace Cargo.toml
# - Builds release binary with --locked
# - Generates GitRust.icns via sips + iconutil from gitrust-logo.png
# - Assembles GitRust.app bundle with Info.plist (including CFBundleIconFile)
# - Code-signs with Hardened Runtime when APPLE_SIGNING_IDENTITY is configured
# - Performs two-stage Apple notarization (1: inner GitRust.app, 2: outer .dmg) when credentials are set
# - Writes .sha256 sidecar checksum

VERSION="${1:-0.1.0}"
ARCH="${2:-arm64}"
TARGET="${3:-aarch64-apple-darwin}"
OUT_DIR="${4:-dist}"

CLEAN_VERSION="${VERSION#v}"
CLEAN_VERSION="${CLEAN_VERSION#V}"

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

if [[ "${SKIP_VERSION_CHECK:-0}" != "1" ]]; then
  CARGO_VER="$(awk '/^\[workspace\.package\]/{in_sec=1; next} /^\[/{in_sec=0} in_sec && /^version[[:space:]]*=/{gsub(/.*=[[:space:]]*"|".*/, ""); print; exit}' Cargo.toml)"
  if [[ -n "${CARGO_VER}" && "${CLEAN_VERSION}" != "${CARGO_VER}" ]]; then
    echo "[GitRust] Error: Version (${CLEAN_VERSION}) does not match Cargo.toml (${CARGO_VER}). Set SKIP_VERSION_CHECK=1 to override." >&2
    exit 1
  fi
fi

echo "[GitRust] Building macOS release binary for ${TARGET} (--locked)..."
cargo build --locked --release --target "${TARGET}" -p gitrust-app

BIN_PATH="${ROOT_DIR}/target/${TARGET}/release/gitrust-app"
mkdir -p "${OUT_DIR}"
ABS_OUT="$(cd "${OUT_DIR}" && pwd)"

STAGE_DIR="${ABS_OUT}/stage-macos-${ARCH}"
APP_BUNDLE="${STAGE_DIR}/GitRust.app"
rm -rf "${STAGE_DIR}"
mkdir -p "${APP_BUNDLE}/Contents/MacOS" "${APP_BUNDLE}/Contents/Resources"

cp "${BIN_PATH}" "${APP_BUNDLE}/Contents/MacOS/gitrust"
chmod +x "${APP_BUNDLE}/Contents/MacOS/gitrust"

# Generate macOS .icns app icon from gitrust-logo.png via sips + iconutil
LOGO_PNG="${ROOT_DIR}/crates/gitrust-app/assets/gitrust-logo.png"
ICON_PLIST_ENTRY=""
if [[ -f "${LOGO_PNG}" ]] && command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
  echo "[GitRust] Generating GitRust.icns via sips + iconutil..."
  ICONSET_DIR="${STAGE_DIR}/GitRust.iconset"
  mkdir -p "${ICONSET_DIR}"
  sips -z 16 16     "${LOGO_PNG}" --out "${ICONSET_DIR}/icon_16x16.png" >/dev/null
  sips -z 32 32     "${LOGO_PNG}" --out "${ICONSET_DIR}/icon_16x16@2x.png" >/dev/null
  sips -z 32 32     "${LOGO_PNG}" --out "${ICONSET_DIR}/icon_32x32.png" >/dev/null
  sips -z 64 64     "${LOGO_PNG}" --out "${ICONSET_DIR}/icon_32x32@2x.png" >/dev/null
  sips -z 128 128   "${LOGO_PNG}" --out "${ICONSET_DIR}/icon_128x128.png" >/dev/null
  sips -z 256 256   "${LOGO_PNG}" --out "${ICONSET_DIR}/icon_128x128@2x.png" >/dev/null
  sips -z 256 256   "${LOGO_PNG}" --out "${ICONSET_DIR}/icon_256x256.png" >/dev/null
  sips -z 512 512   "${LOGO_PNG}" --out "${ICONSET_DIR}/icon_256x256@2x.png" >/dev/null
  sips -z 512 512   "${LOGO_PNG}" --out "${ICONSET_DIR}/icon_512x512.png" >/dev/null
  sips -z 1024 1024 "${LOGO_PNG}" --out "${ICONSET_DIR}/icon_512x512@2x.png" >/dev/null
  iconutil -c icns "${ICONSET_DIR}" -o "${APP_BUNDLE}/Contents/Resources/GitRust.icns"
  rm -rf "${ICONSET_DIR}"
  ICON_PLIST_ENTRY="  <key>CFBundleIconFile</key>
  <string>GitRust</string>"
else
  echo "[GitRust] Warning: sips/iconutil or gitrust-logo.png unavailable; skipping .icns generation."
fi

cat > "${APP_BUNDLE}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>gitrust</string>
${ICON_PLIST_ENTRY}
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

HAS_NOTARY=0
if [[ -n "${APPLE_ID:-}" && -n "${APPLE_APP_SPECIFIC_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]]; then
  HAS_NOTARY=1
fi

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  echo "[GitRust] Code-signing GitRust.app with hardened runtime..."
  codesign --force --deep --options runtime --timestamp \
    --sign "${APPLE_SIGNING_IDENTITY}" \
    "${APP_BUNDLE}"
  codesign --verify --deep --strict --verbose=2 "${APP_BUNDLE}"

  # Stage 1 Notarization: notarize & staple inner GitRust.app BEFORE creating the DMG
  if [[ "${HAS_NOTARY}" -eq 1 ]]; then
    echo "[GitRust] Stage 1: Submitting GitRust.app archive for Apple notarization..."
    APP_ZIP="${STAGE_DIR}/GitRust-${ARCH}-notary.zip"
    ditto -c -k --keepParent "${APP_BUNDLE}" "${APP_ZIP}"
    xcrun notarytool submit "${APP_ZIP}" \
      --apple-id "${APPLE_ID}" \
      --password "${APPLE_APP_SPECIFIC_PASSWORD}" \
      --team-id "${APPLE_TEAM_ID}" \
      --wait
    rm -f "${APP_ZIP}"
    echo "[GitRust] Stapling notarization ticket to GitRust.app..."
    xcrun stapler staple "${APP_BUNDLE}"
    xcrun stapler validate "${APP_BUNDLE}"
  fi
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

# Stage 2 Notarization: notarize & staple the final DMG container
if [[ "${HAS_NOTARY}" -eq 1 && -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  echo "[GitRust] Stage 2: Submitting DMG for Apple notarization..."
  xcrun notarytool submit "${DMG_PATH}" \
    --apple-id "${APPLE_ID}" \
    --password "${APPLE_APP_SPECIFIC_PASSWORD}" \
    --team-id "${APPLE_TEAM_ID}" \
    --wait
  xcrun stapler staple "${DMG_PATH}"
  xcrun stapler validate "${DMG_PATH}"
fi

(cd "${ABS_OUT}" && shasum -a 256 "${DMG_NAME}" > "${DMG_NAME}.sha256")
rm -rf "${STAGE_DIR}"
echo "[GitRust] macOS packaging complete -> ${DMG_PATH}"
