#!/bin/sh
# Build Haul-x86_64.AppImage (+ .zsync) with linuxdeploy and its GTK plugin.
# Bundles the GTK interface, tray, CLI and helper. Run on an old enough base
# (CI uses Ubuntu 24.04) after `cargo build --release`.
#   packaging/appimage/build-appimage.sh <version> <outdir>
set -eu
cd "$(dirname "$0")/../.."
version=$1; out=$(realpath -m "$2")
repo=${GITHUB_REPOSITORY:-ilikehamradio/haul}
work=$(mktemp -d)
tools="$work/tools"
mkdir -p "$tools" "$out"
export APPIMAGE_EXTRACT_AND_RUN=1

dl() { curl -fsSL -o "$tools/$1" "$2"; chmod +x "$tools/$1"; }
dl linuxdeploy-x86_64.AppImage https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-x86_64.AppImage
dl linuxdeploy-plugin-appimage-x86_64.AppImage https://github.com/linuxdeploy/linuxdeploy-plugin-appimage/releases/download/continuous/linuxdeploy-plugin-appimage-x86_64.AppImage
dl linuxdeploy-plugin-gtk.sh https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gtk/master/linuxdeploy-plugin-gtk.sh

app="$work/AppDir"
T=target/release
for b in haul haul-gtk haul-tray haul-helper; do install -Dm755 "$T/$b" "$app/usr/bin/$b"; done
install -Dm644 data/applications/org.haul.Haul.desktop "$app/usr/share/applications/org.haul.Haul.desktop"
install -Dm644 data/icons/hicolor/scalable/apps/haul.svg "$app/usr/share/icons/hicolor/scalable/apps/haul.svg"
for f in data/icons/hicolor/scalable/status/*.svg; do
    install -Dm644 "$f" "$app/usr/share/icons/hicolor/scalable/status/$(basename "$f")"
done

export PATH="$tools:$PATH"
export DEPLOY_GTK_VERSION=4
export LDAI_UPDATE_INFORMATION="gh-releases-zsync|${repo%%/*}|${repo##*/}|continuous|Haul-*x86_64.AppImage.zsync"
export LDAI_OUTPUT="Haul-x86_64.AppImage"
export VERSION="$version"
(
    cd "$work"
    linuxdeploy-x86_64.AppImage --appdir "$app" \
        -e "$app/usr/bin/haul" -e "$app/usr/bin/haul-gtk" -e "$app/usr/bin/haul-tray" \
        -d "$app/usr/share/applications/org.haul.Haul.desktop" \
        -i "$app/usr/share/icons/hicolor/scalable/apps/haul.svg" \
        --plugin gtk --output appimage
)
mv "$work"/Haul-x86_64.AppImage "$work"/Haul-x86_64.AppImage.zsync "$out"/
rm -rf "$work"
ls -la "$out"
