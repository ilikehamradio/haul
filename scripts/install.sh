#!/bin/sh
# Install or update Haul. Safe to run any number of times.
#
#   scripts/install.sh             update the source (git), build, install
#   sudo scripts/install.sh        same; the build still runs as you, not root
#
# Options:
#   --no-pull    don't fetch updates from git; build what's checked out
#   --no-build   install what's already in target/release
#
# Each run: fast-forwards the checkout when it is clean and tracks a remote
# branch, rebuilds (cargo skips unchanged code), replaces only the files
# that changed, and restarts the tray if it was running. If the build
# fails, the installed copy is left untouched.
#
# Packagers: DESTDIR=pkgdir PREFIX=/usr scripts/install.sh
#   (with DESTDIR set, nothing is pulled or built: prebuilt files are copied)
set -eu
cd "$(dirname "$0")/.."
repo=$(pwd)
PREFIX=${PREFIX:-/usr}
DESTDIR=${DESTDIR:-}
T=target/release

do_pull=yes
do_build=yes
for a in "$@"; do
    case "$a" in
        --no-pull) do_pull=no ;;
        --no-build) do_build=no ;;
        -h|--help) sed -n '2,19p' "$0"; exit 0 ;;
        *) echo "unknown option: $a" >&2; exit 2 ;;
    esac
done
if [ -n "$DESTDIR" ]; then
    do_pull=no
    do_build=no
fi

say() { printf ':: %s\n' "$*"; }
note() { printf '   %s\n' "$*"; }

# The person running the script (also when it runs under sudo).
if [ "$(id -u)" -eq 0 ] && [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then
    user=$SUDO_USER
else
    user=$(id -un)
fi
user_home=$(getent passwd "$user" | cut -d: -f6)
user_uid=$(id -u "$user")

# Run a command as that user (git and cargo must never run as root here:
# root-owned files in target/ or .git would break later builds).
as_user() {
    if [ "$(id -u)" -eq 0 ] && [ "$user" != root ]; then
        sudo -u "$user" -H env PATH="$user_home/.cargo/bin:$PATH" "$@"
    else
        "$@"
    fi
}

# ------------------------------------------------------------- update
if [ "$do_pull" = yes ]; then
    say "Checking for updates"
    if ! as_user git -C "$repo" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
        note "Not a git checkout; building the files as they are."
    elif ! upstream=$(as_user git -C "$repo" rev-parse --abbrev-ref --symbolic-full-name '@{u}' 2>/dev/null); then
        note "Branch $(as_user git -C "$repo" branch --show-current) has no remote branch to update from; building it as is."
    elif [ -n "$(as_user git -C "$repo" status --porcelain --untracked-files=no)" ]; then
        note "You have uncommitted changes, so nothing was pulled. Building your working copy."
    elif ! as_user git -C "$repo" fetch --quiet; then
        note "Could not reach the remote; building the current version."
    else
        behind=$(as_user git -C "$repo" rev-list --count 'HEAD..@{u}')
        if [ "$behind" -eq 0 ]; then
            note "Already up to date with $upstream."
        elif as_user git -C "$repo" merge --quiet --ff-only '@{u}'; then
            note "Updated to $(as_user git -C "$repo" log -1 --format='%h %s') ($behind new commit(s))."
        else
            note "Your branch has diverged from $upstream, so it was not updated. Building your local version."
        fi
    fi
fi

# -------------------------------------------------------------- build
if [ "$do_build" = yes ]; then
    if ! as_user sh -c 'command -v cargo' >/dev/null 2>&1; then
        echo "cargo was not found for $user. Install Rust (rustup or your distro's rust package) and try again." >&2
        exit 1
    fi
    pkgs="-p haul -p haul-gtk -p haul-tray -p haul-helper"
    if command -v qmake6 >/dev/null 2>&1 || [ -x /usr/lib/qt6/bin/qmake ]; then
        pkgs="$pkgs -p haul-qt"
    else
        note "Qt 6 development files not found: building without the Qt interface."
    fi
    say "Building (only changed code is recompiled)"
    # shellcheck disable=SC2086 # $pkgs is a list of separate arguments
    if ! as_user cargo build --release --locked --manifest-path "$repo/Cargo.toml" $pkgs; then
        echo "Build failed; the installed version was not changed." >&2
        exit 1
    fi
fi

# ------------------------------------------------- root for the install
if [ -z "$DESTDIR" ] && [ "$(id -u)" -ne 0 ]; then
    say "Installing needs administrator rights"
    if [ -n "${HAUL_INSTALL_ELEVATED:-}" ]; then
        echo "Could not get administrator rights." >&2
        exit 1
    fi
    exec sudo env PREFIX="$PREFIX" HAUL_INSTALL_ELEVATED=1 "$repo/scripts/install.sh" --no-pull --no-build
fi

# ------------------------------------------------------------ install
say "Installing to $DESTDIR$PREFIX"
changed=0
changed_bins=""

# Copy a file only when it differs; binaries are replaced atomically so
# running programs keep working.
put() {
    mode=$1 src=$2 dst=$3
    if [ -f "$dst" ] && cmp -s "$src" "$dst"; then
        return 0
    fi
    mkdir -p "$(dirname "$dst")"
    install -m "$mode" "$src" "$dst.haul-new"
    mv -f "$dst.haul-new" "$dst"
    note "updated $dst"
    changed=$((changed + 1))
    changed_bins="$changed_bins $(basename "$dst")"
}

for b in haul haul-gtk haul-qt haul-tray; do
    if [ -f "$T/$b" ]; then
        put 755 "$T/$b" "$DESTDIR$PREFIX/bin/$b"
    elif [ "$b" != haul-qt ]; then
        echo "error: $T/$b is missing; run without --no-build" >&2
        exit 1
    fi
done
# The helper path is fixed: the polkit policy refers to it.
put 755 "$T/haul-helper" "$DESTDIR/usr/lib/haul/haul-helper"
put 755 data/haul-sudo "$DESTDIR/usr/lib/haul/haul-sudo"
put 644 data/polkit/org.haul.policy "$DESTDIR/usr/share/polkit-1/actions/org.haul.policy"
put 644 data/applications/org.haul.Haul.desktop "$DESTDIR$PREFIX/share/applications/org.haul.Haul.desktop"
put 644 data/haul-tray.desktop "$DESTDIR/etc/xdg/autostart/haul-tray.desktop"
put 644 data/icons/hicolor/scalable/apps/haul.svg "$DESTDIR$PREFIX/share/icons/hicolor/scalable/apps/haul.svg"
for f in data/icons/hicolor/scalable/status/*.svg; do
    put 644 "$f" "$DESTDIR$PREFIX/share/icons/hicolor/scalable/status/$(basename "$f")"
done

if [ "$changed" -eq 0 ]; then
    say "Everything is already up to date."
    exit 0
fi

if [ -z "$DESTDIR" ] && command -v gtk-update-icon-cache >/dev/null; then
    gtk-update-icon-cache -q -t "$PREFIX/share/icons/hicolor" || true
fi

# Restart the tray if it was running and its binary changed. It only needs
# the user's session bus, so it can be started from here.
if [ -z "$DESTDIR" ] && echo "$changed_bins" | grep -qw haul-tray; then
    if pgrep -u "$user_uid" -x haul-tray >/dev/null 2>&1; then
        pkill -u "$user_uid" -x haul-tray || true
        sleep 1
        if [ -S "/run/user/$user_uid/bus" ]; then
            sudo -u "$user" -H env \
                XDG_RUNTIME_DIR="/run/user/$user_uid" \
                DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$user_uid/bus" \
                setsid -f "$PREFIX/bin/haul-tray" >/dev/null 2>&1 </dev/null || true
            note "Restarted the tray icon."
        else
            note "Stopped the old tray icon; it starts again at your next login (or run: haul tray)."
        fi
    fi
fi
if [ -z "$DESTDIR" ] && pgrep -u "$user_uid" -x 'haul-gtk|haul-qt' >/dev/null 2>&1; then
    note "Haul is open: restart it to use the new version."
fi
say "Haul installed ($changed file(s) updated)."
