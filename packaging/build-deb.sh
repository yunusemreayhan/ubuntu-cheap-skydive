#!/usr/bin/env bash
# Build dist/cheap-skydive_<version>_<arch>.deb from a release build.
# The file layout is exactly what `make install PREFIX=/usr DESTDIR=<stage>`
# produces; only the DEBIAN/control metadata is added here.
set -euo pipefail

cd "$(dirname "$0")/.."

VERSION="$(sed -n 's/^version = "\([^"]*\)".*/\1/p' app/Cargo.toml | head -n1)"
ARCH="$(dpkg --print-architecture)"
OUT="dist/cheap-skydive_${VERSION}_${ARCH}.deb"

echo ">> building release binary (version $VERSION, arch $ARCH)"
cargo build --release --manifest-path app/Cargo.toml

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
PKG="$STAGE/pkg"
mkdir -p "$PKG/DEBIAN"

echo ">> staging files into $PKG/usr"
make -s install DESTDIR="$PKG" PREFIX=/usr

# Library dependencies computed from the binary itself; fall back to a
# hand-written list when dpkg-shlibdeps is unavailable.
SHLIBS=""
if command -v dpkg-shlibdeps >/dev/null 2>&1; then
    SHLIBS="$(cd "$PKG" && dpkg-shlibdeps -O usr/bin/cheap-skydive 2>/dev/null \
        | sed -n 's/^shlibs:Depends=//p' | head -n1 || true)"
fi
if [ -z "$SHLIBS" ]; then
    SHLIBS="libc6 (>= 2.35), libxcb1, libxkbcommon0, libwayland-client0, libgl1"
fi

# Runtime tools the agent shells out to (see README "Runtime dependencies").
DEPENDS="$SHLIBS, python3 (>= 3.10), python3-gi, gir1.9-glib-2.0, python3-pil, xdotool, wmctrl, x11-utils, xterm, alsa-utils"
INSTALLED_SIZE="$(du -sk "$PKG/usr" | cut -f1)"

cat > "$PKG/DEBIAN/control" <<EOF
Package: cheap-skydive
Version: $VERSION
Section: utils
Priority: optional
Architecture: $ARCH
Maintainer: Yunus Emre Ayhan <yunusemreayhan@users.noreply.github.com>
Installed-Size: $INSTALLED_SIZE
Depends: $DEPENDS
Recommends: ydotool
Homepage: https://github.com/yunusemreayhan/ubuntu-cheap-skydive
Description: Prompt-driven Ubuntu desktop agent with a small vision model
 Cheap Skydive performs tasks on an Ubuntu/GNOME desktop from a
 plain-language prompt. A tool-calling "brain" model drives high-level
 desktop tools (see, click, type, press, open, scroll, windows) while a
 small vision model ("eyes") locates UI elements by recursively
 subdividing screenshots, which makes pixel-accurate clicking work with
 small VLMs.
 .
 Every run is recorded (tools used, screenshots, token/credit usage,
 duration) and browsable in the GUI history or via the non-interactive
 "cheap-skydive run" CLI. Settings, sessions and screenshots live in the
 usual XDG locations (~/.config, ~/.local/share, ~/.cache).
EOF

mkdir -p dist
echo ">> packing $OUT"
# --root-owner-group is supported by dpkg-deb >= 1.19; fall back gracefully.
if dpkg-deb --help 2>&1 | grep -q -- '--root-owner-group'; then
    dpkg-deb --build --root-owner-group "$PKG" "$OUT" >/dev/null
else
    dpkg-deb --build "$PKG" "$OUT" >/dev/null
fi

echo ">> built $OUT"
dpkg-deb --info "$OUT" | sed -n '1,20p'
echo ">> install with: sudo apt install ./$OUT"
