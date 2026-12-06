#!/usr/bin/env bash
set -euxo pipefail

: "${TAG:?TAG env var is required}"
: "${VER:?VER env var is required}"
: "${HOST_UID:?HOST_UID env var is required}"
: "${HOST_GID:?HOST_GID env var is required}"

export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends \
  ca-certificates \
  curl \
  build-essential \
  cmake \
  pkg-config \
  git \
  file \
  binutils \
  dpkg-dev \
  librsvg2-bin \
  libwayland-dev \
  libxkbcommon-dev \
  libgl1-mesa-dev \
  libxcb-render0-dev \
  libxcb-shape0-dev \
  libxcb-xfixes0-dev

export CARGO_HOME=/tmp/cargo
export RUSTUP_HOME=/tmp/rustup
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | \
  sh -s -- -y --profile minimal --default-toolchain stable
export PATH="/tmp/cargo/bin:${PATH}"

cargo test --release --lib --locked
cargo test --release -p scruple-gui --locked
cargo build --release --workspace --locked

ldd target/release/scruple target/release/scruple-gui
if objdump -T target/release/scruple target/release/scruple-gui | \
  grep -E 'GLIBC_2\.(3[6-9]|[4-9][0-9])|GLIBCXX_3\.4\.(3[1-9]|[4-9][0-9])'; then
  echo "ERROR: dynamic symbol newer than Ubuntu 22.04 LTS (glibc 2.35) detected!" >&2
  exit 1
fi

rm -rf dist staging
mkdir -p dist

# 1. Portable .tar.gz archive (CLI + GUI)
PKG="scruple-${TAG}-x86_64-unknown-linux-gnu"
mkdir -p "staging/${PKG}"
cp target/release/scruple "staging/${PKG}/"
cp target/release/scruple-gui "staging/${PKG}/"
cp LICENSE README.md SPEC.md "staging/${PKG}/"
tar -C staging -czf "dist/${PKG}.tar.gz" "${PKG}"

# Render 256x256 PNG icon from official SVG
rsvg-convert -w 256 -h 256 assets/scruple-icon.svg -o staging/scruple.png

# 2. Universal Debian / Ubuntu .deb package (xz-compressed for dpkg across 22.04..26.04+)
DEB_ROOT="staging/deb"
mkdir -p \
  "${DEB_ROOT}/DEBIAN" \
  "${DEB_ROOT}/usr/bin" \
  "${DEB_ROOT}/usr/share/applications" \
  "${DEB_ROOT}/usr/share/icons/hicolor/256x256/apps" \
  "${DEB_ROOT}/usr/share/icons/hicolor/scalable/apps" \
  "${DEB_ROOT}/usr/share/doc/scruple"

install -m 0755 target/release/scruple "${DEB_ROOT}/usr/bin/scruple"
install -m 0755 target/release/scruple-gui "${DEB_ROOT}/usr/bin/scruple-gui"
install -m 0644 staging/scruple.png "${DEB_ROOT}/usr/share/icons/hicolor/256x256/apps/scruple.png"
install -m 0644 assets/scruple-icon.svg "${DEB_ROOT}/usr/share/icons/hicolor/scalable/apps/scruple.svg"
install -m 0644 LICENSE README.md SPEC.md "${DEB_ROOT}/usr/share/doc/scruple/"

cat > "${DEB_ROOT}/usr/share/applications/scruple.desktop" <<'DESKEOF'
[Desktop Entry]
Type=Application
Name=Scruple
Comment=Post-quantum SQIsign + RandomX cryptocurrency node and wallet
Exec=scruple-gui
Icon=scruple
Terminal=false
Categories=Finance;Network;
StartupWMClass=scruple-gui
DESKEOF

cat > "${DEB_ROOT}/DEBIAN/control" <<CTLEOF
Package: scruple
Version: ${VER}
Section: utils
Priority: optional
Architecture: amd64
Depends: libc6 (>= 2.35), libgcc-s1, libstdc++6
Recommends: libgl1, libxkbcommon0, libwayland-client0 | libx11-6
Maintainer: Scruple Developers <barrydeen@protonmail.com>
Homepage: https://scruple.money
Description: Scruple (XSL) post-quantum cryptocurrency full node and desktop wallet
 Minimalist, post-quantum (SQIsign Round-3 + RandomX) UTXO cryptocurrency
 node (scruple) and pure-Rust desktop wallet, visualizer, and solo/pool miner (scruple-gui).
CTLEOF

dpkg-deb -Zxz --build --root-owner-group "${DEB_ROOT}" "dist/scruple_${VER}_amd64.deb"

# 3. Stage Scruple.AppDir for AppImage bundling
APPDIR="staging/Scruple.AppDir"
mkdir -p "${APPDIR}/usr/bin"
install -m 0755 target/release/scruple-gui "${APPDIR}/usr/bin/scruple-gui"
install -m 0755 target/release/scruple "${APPDIR}/usr/bin/scruple"
install -m 0644 staging/scruple.png "${APPDIR}/scruple.png"
cp "${DEB_ROOT}/usr/share/applications/scruple.desktop" "${APPDIR}/scruple.desktop"

cat > "${APPDIR}/AppRun" <<'RUNEOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export PATH="${HERE}/usr/bin:${PATH}"
exec "${HERE}/usr/bin/scruple-gui" "$@"
RUNEOF
chmod +x "${APPDIR}/AppRun"

chown -R "${HOST_UID}:${HOST_GID}" dist staging target