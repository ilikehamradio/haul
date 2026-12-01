#!/bin/sh
# Install Haul from a release build.
#   cargo build --release && sudo scripts/install.sh
# Packagers: DESTDIR=pkgdir PREFIX=/usr scripts/install.sh
set -eu
cd "$(dirname "$0")/.."
PREFIX=${PREFIX:-/usr}
DESTDIR=${DESTDIR:-}
T=target/release

for b in haul haul-gtk haul-qt haul-tray; do
    if [ -f "$T/$b" ]; then
        install -Dm755 "$T/$b" "$DESTDIR$PREFIX/bin/$b"
    else
        echo "note: $T/$b not built, skipping" >&2
    fi
done
# The helper path is fixed: the polkit policy refers to it.
install -Dm755 "$T/haul-helper" "$DESTDIR/usr/lib/haul/haul-helper"
install -Dm755 data/haul-sudo "$DESTDIR/usr/lib/haul/haul-sudo"
install -Dm644 data/polkit/org.haul.policy "$DESTDIR/usr/share/polkit-1/actions/org.haul.policy"
install -Dm644 data/applications/org.haul.Haul.desktop "$DESTDIR$PREFIX/share/applications/org.haul.Haul.desktop"
install -Dm644 data/haul-tray.desktop "$DESTDIR/etc/xdg/autostart/haul-tray.desktop"
install -Dm644 data/icons/hicolor/scalable/apps/haul.svg "$DESTDIR$PREFIX/share/icons/hicolor/scalable/apps/haul.svg"
for f in data/icons/hicolor/scalable/status/*.svg; do
    install -Dm644 "$f" "$DESTDIR$PREFIX/share/icons/hicolor/scalable/status/$(basename "$f")"
done
if [ -z "$DESTDIR" ] && command -v gtk-update-icon-cache >/dev/null; then
    gtk-update-icon-cache -q -t "$PREFIX/share/icons/hicolor" || true
fi
echo "Haul installed to $DESTDIR$PREFIX"
