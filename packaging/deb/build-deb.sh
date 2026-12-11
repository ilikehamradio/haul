#!/bin/sh
# Build the haul .deb from target/release.
#   packaging/deb/build-deb.sh <version> <outdir>
#
# One package with both interfaces; the haul launcher picks Qt or GTK by
# desktop (or --gtk / --qt). The GTK interface, tray, CLI and helper are
# built on Ubuntu 24.04 so they run on Ubuntu 24.04+ / Mint 22+ / Debian 13+.
# haul-qt needs KDE Frameworks 6 (Debian 13+, Ubuntu 25.04+) and is built
# there; where it cannot run (`haul-qt --probe` fails) the launcher uses GTK.
# Its libraries are only suggested: Plasma already has them, and GTK
# desktops should not get Qt pulled in. target/release/haul-qt is optional.
set -eu
cd "$(dirname "$0")/../.."
version=$1; out=$2
arch=$(dpkg --print-architecture)
stage=$(mktemp -d)
T=target/release

for b in haul haul-gtk haul-tray; do install -Dm755 "$T/$b" "$stage/usr/bin/$b"; done
if [ -f "$T/haul-qt" ]; then
    install -Dm755 "$T/haul-qt" "$stage/usr/bin/haul-qt"
else
    echo "note: $T/haul-qt not found; building the package without the Qt interface" >&2
fi
install -Dm755 "$T/haul-helper" "$stage/usr/lib/haul/haul-helper"
install -Dm755 data/haul-sudo "$stage/usr/lib/haul/haul-sudo"
install -Dm755 data/haul-self-install "$stage/usr/lib/haul/haul-self-install"
install -Dm755 data/haul-start-tray "$stage/usr/lib/haul/haul-start-tray"
install -Dm644 data/polkit/org.haul.policy "$stage/usr/share/polkit-1/actions/org.haul.policy"
sh scripts/desktop-entry.sh deb < data/applications/org.haul.Haul.desktop |
    install -Dm644 /dev/stdin "$stage/usr/share/applications/org.haul.Haul.desktop"
install -Dm644 data/haul-tray.desktop "$stage/etc/xdg/autostart/haul-tray.desktop"
install -Dm644 data/icons/hicolor/scalable/apps/haul.svg "$stage/usr/share/icons/hicolor/scalable/apps/haul.svg"
for f in data/icons/hicolor/scalable/status/*.svg; do
    install -Dm644 "$f" "$stage/usr/share/icons/hicolor/scalable/status/$(basename "$f")"
done
install -Dm644 LICENSE "$stage/usr/share/doc/haul/copyright"

size=$(du -sk "$stage" | cut -f1)
mkdir -p "$stage/DEBIAN" "$out"
cat > "$stage/DEBIAN/control" <<CTRL
Package: haul
Version: $version
Architecture: $arch
Maintainer: Haul contributors <ilikehamradio@users.noreply.github.com>
Installed-Size: $size
Depends: libc6, libgtk-4-1 (>= 4.14), libadwaita-1-0 (>= 1.5), pkexec | policykit-1, squashfs-tools, ca-certificates
Recommends: flatpak
Suggests: qml6-module-org-kde-kirigami, qml6-module-org-kde-qqc2desktopstyle, qml6-module-qtquick-controls, qml6-module-qtquick-layouts, qml6-module-qtquick-dialogs, qml6-module-qtqml-workerscript, qml6-module-qtquick-templates
Breaks: haul-qt
Replaces: haul-qt
Section: admin
Priority: optional
Homepage: https://github.com/ilikehamradio/haul
Description: Software manager for apt, Flatpak and AppImage (also pacman/AUR, dnf, zypper)
 Haul installs and updates software from the distribution repositories,
 Flatpak remotes and AppImages, without PackageKit. It has a GTK4 /
 libadwaita interface and a Qt 6 / Kirigami one, chosen to match the
 desktop, a tray icon that checks for updates and tells you when a restart
 is recommended, and a command line tool.
CTRL

# Start the tray in running desktop sessions now (the autostart entry only
# applies from the next login); restart it after an upgrade.
cat > "$stage/DEBIAN/postinst" <<'SCRIPT'
#!/bin/sh
set -e
if [ "$1" = configure ]; then
    /usr/lib/haul/haul-start-tray --restart || true
fi
exit 0
SCRIPT
cat > "$stage/DEBIAN/prerm" <<'SCRIPT'
#!/bin/sh
set -e
if [ "$1" = remove ]; then
    /usr/lib/haul/haul-start-tray --stop || true
fi
exit 0
SCRIPT
chmod 755 "$stage/DEBIAN/postinst" "$stage/DEBIAN/prerm"
dpkg-deb --root-owner-group --build "$stage" "$out/haul_${version}_${arch}.deb"
rm -rf "$stage"
