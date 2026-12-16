#!/usr/bin/env bash
set -euo pipefail

# Packages GitRust for Linux (Wayland & X11):
# - Portable .tar.gz archive
# - Debian/Ubuntu .deb package
# - Portable .AppImage (when appimagetool is available)
# - .sha256 sidecar checksums for every artifact

VERSION="${1:-0.4.1}"
ARCH="${2:-x64}"
TARGET="${3:-x86_64-unknown-linux-gnu}"
OUT_DIR="${4:-dist}"

CLEAN_VERSION="${VERSION#v}"
CLEAN_VERSION="${CLEAN_VERSION#V}"
DEB_ARCH="amd64"
APPIMAGE_ARCH="x86_64"
if [[ "${ARCH}" == "arm64" || "${ARCH}" == "aarch64" ]]; then
  DEB_ARCH="arm64"
  APPIMAGE_ARCH="aarch64"
elif [[ "${ARCH}" != "x64" && "${ARCH}" != "x86_64" ]]; then
  APPIMAGE_ARCH="${ARCH}"
fi
LOGO_PNG="${ROOT_DIR}/crates/gitrust-app/assets/gitrust-logo.png"

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

if [[ "${SKIP_VERSION_CHECK:-0}" != "1" ]]; then
  CARGO_VER="$(awk '/^\[workspace\.package\]/{in_sec=1; next} /^\[/{in_sec=0} in_sec && /^version[[:space:]]*=/{gsub(/.*=[[:space:]]*"|".*/, ""); print; exit}' Cargo.toml)"
  if [[ -n "${CARGO_VER}" && "${CLEAN_VERSION}" != "${CARGO_VER}" ]]; then
    echo "[GitRust] Error: Version (${CLEAN_VERSION}) does not match Cargo.toml (${CARGO_VER}). Set SKIP_VERSION_CHECK=1 to override." >&2
    exit 1
  fi
fi

echo "[GitRust] Building Linux release binary for ${TARGET} (--locked)..."
cargo build --locked --release --target "${TARGET}" -p gitrust-app

BIN_PATH="${ROOT_DIR}/target/${TARGET}/release/gitrust-app"
mkdir -p "${OUT_DIR}"
ABS_OUT="$(cd "${OUT_DIR}" && pwd)"

write_sha256() {
  local file="$1"
  local name
  name="$(basename "$file")"
  (cd "$(dirname "$file")" && sha256sum "${name}" > "${name}.sha256")
}

# 1. Portable .tar.gz
TAR_STAGE="${ABS_OUT}/stage-tar-${ARCH}"
rm -rf "${TAR_STAGE}"
mkdir -p "${TAR_STAGE}/gitrust-${CLEAN_VERSION}"
cp "${BIN_PATH}" "${TAR_STAGE}/gitrust-${CLEAN_VERSION}/gitrust"
chmod +x "${TAR_STAGE}/gitrust-${CLEAN_VERSION}/gitrust"
TAR_PATH="${ABS_OUT}/gitrust-${CLEAN_VERSION}-linux-${ARCH}.tar.gz"
tar -C "${TAR_STAGE}" -czf "${TAR_PATH}" "gitrust-${CLEAN_VERSION}"
write_sha256 "${TAR_PATH}"
rm -rf "${TAR_STAGE}"

# 2. Debian .deb package
if command -v dpkg-deb >/dev/null 2>&1; then
  DEB_STAGE="${ABS_OUT}/stage-deb-${ARCH}"
  rm -rf "${DEB_STAGE}"
  mkdir -p "${DEB_STAGE}/DEBIAN" \
           "${DEB_STAGE}/usr/bin" \
           "${DEB_STAGE}/usr/share/applications" \
           "${DEB_STAGE}/usr/share/icons/hicolor/256x256/apps"

  cp "${BIN_PATH}" "${DEB_STAGE}/usr/bin/gitrust"
  chmod 755 "${DEB_STAGE}/usr/bin/gitrust"
  if [[ -f "${LOGO_PNG}" ]]; then
    cp "${LOGO_PNG}" "${DEB_STAGE}/usr/share/icons/hicolor/256x256/apps/gitrust.png"
    chmod 644 "${DEB_STAGE}/usr/share/icons/hicolor/256x256/apps/gitrust.png"
  fi

  cat > "${DEB_STAGE}/DEBIAN/control" <<EOF
Package: gitrust
Version: ${CLEAN_VERSION}
Section: devel
Priority: optional
Architecture: ${DEB_ARCH}
Depends: git, libc6, libfontconfig1, libfreetype6, libxkbcommon0, libwayland-client0 | libx11-6, libvulkan1
Homepage: https://github.com/TheRaven815/gitrust
Maintainer: GitRust Maintainers <gitrust@users.noreply.github.com>
Description: GPU-accelerated native Rust desktop Git client (Wayland & X11)
EOF

  cat > "${DEB_STAGE}/usr/share/applications/gitrust.desktop" <<EOF
[Desktop Entry]
Name=GitRust
Comment=GPU-accelerated native Rust desktop Git client
Exec=/usr/bin/gitrust
Icon=gitrust
Terminal=false
Type=Application
Categories=Development;RevisionControl;
EOF

  DEB_PATH="${ABS_OUT}/gitrust_${CLEAN_VERSION}_${DEB_ARCH}.deb"
  dpkg-deb --build "${DEB_STAGE}" "${DEB_PATH}"
  write_sha256 "${DEB_PATH}"
  rm -rf "${DEB_STAGE}"
fi

# 3. AppImage (when appimagetool is present)
APPDIR="${ABS_OUT}/GitRust.AppDir"
rm -rf "${APPDIR}"
mkdir -p "${APPDIR}/usr/bin"
cp "${BIN_PATH}" "${APPDIR}/usr/bin/gitrust"
chmod +x "${APPDIR}/usr/bin/gitrust"

cat > "${APPDIR}/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "${HERE}/usr/bin/gitrust" "$@"
EOF
chmod +x "${APPDIR}/AppRun"

cat > "${APPDIR}/gitrust.desktop" <<EOF
[Desktop Entry]
Name=GitRust
Exec=gitrust
Icon=gitrust
Type=Application
Categories=Development;RevisionControl;
EOF

# Copy the real GitRust icon for AppImage (with SVG fallback only if PNG is unavailable)
if [[ -f "${LOGO_PNG}" ]]; then
  mkdir -p "${APPDIR}/usr/share/icons/hicolor/256x256/apps"
  cp "${LOGO_PNG}" "${APPDIR}/gitrust.png"
  cp "${LOGO_PNG}" "${APPDIR}/.DirIcon"
  cp "${LOGO_PNG}" "${APPDIR}/usr/share/icons/hicolor/256x256/apps/gitrust.png"
else
  cat > "${APPDIR}/gitrust.svg" <<'EOF'
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
  <rect width="64" height="64" rx="14" fill="#10B981"/>
  <text x="32" y="42" text-anchor="middle" font-family="monospace" font-weight="bold" font-size="28" fill="#041E15">GR</text>
</svg>
EOF
fi

if command -v appimagetool >/dev/null 2>&1; then
  APPIMAGE_PATH="${ABS_OUT}/gitrust-${CLEAN_VERSION}-linux-${ARCH}.AppImage"
  ARCH="${APPIMAGE_ARCH}" appimagetool "${APPDIR}" "${APPIMAGE_PATH}"
  write_sha256 "${APPIMAGE_PATH}"
else
  echo "[GitRust] appimagetool not installed; AppDir prepared cleanly (tar.gz & deb generated)."
fi
rm -rf "${APPDIR}"

echo "[GitRust] Linux packaging complete -> ${ABS_OUT}"
