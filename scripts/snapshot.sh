#!/bin/sh
# Render a Haul GTK page to a PNG inside a headless nested KWin on a private
# D-Bus session, so nothing appears on the real desktop.
#   scripts/snapshot.sh out.png [VAR=value ...]
# e.g. scripts/snapshot.sh /tmp/u.png HAUL_SNAPSHOT_PAGE=updates
#
# The nested session also gets its own XDG_RUNTIME_DIR. Services D-Bus
# starts inside it (xdg-document-portal in particular) mount things under
# $XDG_RUNTIME_DIR and remove them when the session ends; with the real
# runtime directory that removed the desktop's /run/user/UID/doc mount and
# no Flatpak app could start until the portal was restarted.
set -eu
out=$(realpath -m "$1"); shift
bin=$(realpath "${HAUL_GTK_BIN:-$(dirname "$0")/../target/release/haul-gtk}")
sock="haul-snap-$$"
# Short path: Unix socket paths are limited to 108 bytes.
rt="/run/user/$(id -u)/haul-snap-$$"
mkdir -m 700 "$rt"
# Screen size follows HAUL_SNAPSHOT_SIZE (WxH) when given.
size=$(printf "%s\n" "$@" | sed -n "s/^HAUL_SNAPSHOT_SIZE=//p")
if [ -n "$size" ]; then W=$(( ${size%x*} + 80 )); H=$(( ${size#*x} + 60 )); else W=1200; H=840; fi
log="${TMPDIR:-/tmp}/haul-snapshot-$$.log"
setsid env XDG_RUNTIME_DIR="$rt" dbus-run-session -- env "$@" W="$W" H="$H" HAUL_SNAPSHOT="$out" SOCK="$sock" BIN="$bin" sh -c '
  kwin_wayland --virtual --no-lockscreen --no-global-shortcuts --socket "$SOCK" --width "${W:-1200}" --height "${H:-840}" &
  kw=$!
  i=0; while [ ! -S "$XDG_RUNTIME_DIR/$SOCK" ] && [ $i -lt 50 ]; do sleep 0.1; i=$((i+1)); done
  sleep 1
  WAYLAND_DISPLAY="$SOCK" GDK_BACKEND=wayland timeout 60 "$BIN"
  kill $kw 2>/dev/null || true' </dev/null >"$log" 2>&1 &
pid=$!
wait $pid || true
# Take down anything the nested session left behind.
pkill -s "$pid" 2>/dev/null || true
sleep 1
grep -E "snapshot failed|panicked" "$log" || true
rm -f "$log"
# Remove the private runtime dir, but never through a mount still inside it.
if grep -q " $rt" /proc/self/mountinfo; then
    echo "note: $rt still has a mount; leaving it in place" >&2
else
    rm -rf "$rt"
fi
[ -f "$out" ] && echo "wrote $out"
