#!/bin/sh
# Remove a Haul installation made with scripts/install.sh.
#   sudo scripts/uninstall.sh           # remove the program, keep your settings
#   sudo scripts/uninstall.sh --purge   # also remove settings, caches and state
# Packagers / staged installs: DESTDIR=pkg PREFIX=/usr scripts/uninstall.sh
#
# Never touched: your AppImages, their menu entries and Gear Lever's config.
# They are shared with Gear Lever and keep working without Haul.
set -eu
PREFIX=${PREFIX:-/usr}
DESTDIR=${DESTDIR:-}
purge=no
for a in "$@"; do
    case "$a" in
        --purge) purge=yes ;;
        -h|--help) sed -n '2,9p' "$0"; exit 0 ;;
        *) echo "unknown option: $a" >&2; exit 2 ;;
    esac
done

if [ -z "$DESTDIR" ] && [ "$(id -u)" -ne 0 ]; then
    echo "Run with sudo (system files are owned by root)." >&2
    exit 1
fi

# Stop running copies so nothing keeps the old binaries in use.
if [ -z "$DESTDIR" ]; then
    pkill -x haul-tray 2>/dev/null || true
    pkill -x haul-gtk 2>/dev/null || true
    pkill -x haul-qt 2>/dev/null || true
fi

removed=0
rm_file() {
    if [ -e "$1" ] || [ -L "$1" ]; then
        rm -f "$1" && echo "removed $1" && removed=$((removed + 1))
    fi
}

for b in haul haul-gtk haul-qt haul-tray; do
    rm_file "$DESTDIR$PREFIX/bin/$b"
done
rm_file "$DESTDIR/usr/lib/haul/haul-helper"
rm_file "$DESTDIR/usr/lib/haul/haul-sudo"
rm_file "$DESTDIR/usr/lib/haul/haul-self-install"
rm_file "$DESTDIR/usr/lib/haul/haul-start-tray"
rmdir "$DESTDIR/usr/lib/haul" 2>/dev/null || true
rm_file "$DESTDIR/usr/share/polkit-1/actions/org.haul.policy"
rm_file "$DESTDIR$PREFIX/share/applications/org.haul.Haul.desktop"
rm_file "$DESTDIR$PREFIX/share/mime/packages/org.haul.Haul.xml"
rm_file "$DESTDIR/etc/xdg/autostart/haul-tray.desktop"
rm_file "$DESTDIR$PREFIX/share/icons/hicolor/scalable/apps/haul.svg"
for s in haul-checking haul-reboot-required haul-updates-available haul-up-to-date; do
    rm_file "$DESTDIR$PREFIX/share/icons/hicolor/scalable/status/$s.svg"
done

if [ -z "$DESTDIR" ] && command -v gtk-update-icon-cache >/dev/null; then
    gtk-update-icon-cache -q -t "$PREFIX/share/icons/hicolor" || true
fi
# "Open with Haul" for AppImages and packages (MimeType in the desktop entry).
if [ -z "$DESTDIR" ] && command -v update-mime-database >/dev/null; then
    update-mime-database "$PREFIX/share/mime" >/dev/null 2>&1 || true
fi
if [ -z "$DESTDIR" ] && command -v update-desktop-database >/dev/null; then
    update-desktop-database -q "$PREFIX/share/applications" || true
fi

# Per-user files belong to the user who ran sudo.
if [ "$purge" = yes ] && [ -z "$DESTDIR" ]; then
    user=${SUDO_USER:-$(id -un)}
    home=$(getent passwd "$user" | cut -d: -f6)
    if [ -n "$home" ] && [ -d "$home" ]; then
        for p in \
            "$home/.config/haul" \
            "$home/.cache/haul" \
            "$home/.local/state/haul" \
            "$home/.local/share/haul" \
            "$home/.config/autostart/haul-tray.desktop"; do
            if [ -e "$p" ]; then
                rm -rf "$p" && echo "removed $p" && removed=$((removed + 1))
            fi
        done
        # Private package databases used for update checks (pacman).
        uid=$(id -u "$user")
        rm -rf "/run/user/$uid/haul-checkup-db" "/run/user/$uid/haul-checkup-db2" "/run/user/$uid/haul" 2>/dev/null || true
    fi
fi

if [ "$removed" -eq 0 ]; then
    echo "Nothing to remove: Haul is not installed under $DESTDIR$PREFIX."
else
    echo "Haul uninstalled ($removed items)."
    [ "$purge" = yes ] || echo "Your settings were kept. Run with --purge to remove them as well."
fi
