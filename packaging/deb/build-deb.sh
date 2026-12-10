#!/bin/sh
# Build .deb packages from target/release.
#   packaging/deb/build-deb.sh <haul|haul-qt> <version> <outdir>
# haul     : CLI, GTK interface, tray, privileged helper (works on Ubuntu 24.04+ / Mint 22+ / Debian 13+)
# haul-qt  : Qt/Kirigami interface (needs KDE Frameworks 6: Debian 13+, Ubuntu 25.04+)
set -eu
cd "$(dirname "$0")/../.."
pkg=$1; version=$2; out=$3
arch=$(dpkg --print-architecture)
stage=$(mktemp -d)
T=target/release

case "$pkg" in
haul)
    DESTDIR="$stage" PREFIX=/usr sh -c '
        T=target/release
        for b in haul haul-gtk haul-tray; do install -Dm755 "$T/$b" "$DESTDIR/usr/bin/$b"; done
        install -Dm755 "$T/haul-helper" "$DESTDIR/usr/lib/haul/haul-helper"
        install -Dm755 data/haul-sudo "$DESTDIR/usr/lib/haul/haul-sudo"
        install -Dm644 data/polkit/org.haul.policy "$DESTDIR/usr/share/polkit-1/actions/org.haul.policy"
        sh scripts/desktop-entry.sh deb < data/applications/org.haul.Haul.desktop |
            install -Dm644 /dev/stdin "$DESTDIR/usr/share/applications/org.haul.Haul.desktop"
        install -Dm644 data/haul-tray.desktop "$DESTDIR/etc/xdg/autostart/haul-tray.desktop"
        install -Dm644 data/icons/hicolor/scalable/apps/haul.svg "$DESTDIR/usr/share/icons/hicolor/scalable/apps/haul.svg"
        for f in data/icons/hicolor/scalable/status/*.svg; do
            install -Dm644 "$f" "$DESTDIR/usr/share/icons/hicolor/scalable/status/$(basename "$f")"
        done'
    depends="libc6, libgtk-4-1 (>= 4.14), libadwaita-1-0 (>= 1.5), pkexec | policykit-1, squashfs-tools, ca-certificates"
    recommends="flatpak"
    suggests="haul-qt"
    desc="Software manager for apt, Flatpak and AppImage (also pacman/AUR, dnf, zypper)
 Haul installs and updates software from the distribution repositories,
 Flatpak remotes and AppImages, without PackageKit. It includes a GTK4 /
 libadwaita interface, a tray icon that checks for updates and tells you
 when a restart is recommended, and a command line tool."
    ;;
haul-qt)
    install -Dm755 "$T/haul-qt" "$stage/usr/bin/haul-qt"
    depends="haul (>= ${version%%+*}), libc6, libqt6widgets6, libqt6network6, libqt6qml6, libqt6quick6, libqt6quickcontrols2-6, qml6-module-org-kde-kirigami, qml6-module-qtquick-controls, qml6-module-qtquick-layouts, qml6-module-qtquick-dialogs, qml6-module-qtqml-workerscript, qml6-module-qtquick-templates"
    recommends="qml6-module-org-kde-qqc2desktopstyle"
    suggests=""
    desc="Qt 6 / Kirigami interface for the Haul software manager
 A Plasma-native interface for Haul. The haul launcher picks it
 automatically on KDE Plasma, LXQt and other Qt desktops."
    ;;
*) echo "unknown package $pkg" >&2; exit 1 ;;
esac

size=$(du -sk "$stage" | cut -f1)
mkdir -p "$stage/DEBIAN" "$out"
cat > "$stage/DEBIAN/control" <<CTRL
Package: $pkg
Version: $version
Architecture: $arch
Maintainer: Haul contributors <ilikehamradio@users.noreply.github.com>
Installed-Size: $size
Depends: $depends
Recommends: $recommends
Suggests: $suggests
Section: admin
Priority: optional
Homepage: https://github.com/ilikehamradio/haul
Description: $desc
CTRL
sed -i '/^Suggests: $/d' "$stage/DEBIAN/control"
dpkg-deb --root-owner-group --build "$stage" "$out/${pkg}_${version}_${arch}.deb"
rm -rf "$stage"
