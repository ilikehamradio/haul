#!/bin/sh
# Install or update Haul. Safe to run any number of times.
#
#   scripts/install.sh             update the source (git), build, install
#   sudo scripts/install.sh        same; the build still runs as you, not root
#
# Options:
#   --no-pull     don't fetch updates from git; build what's checked out
#   --no-build    install what's already in target/release
#   --no-install  stop after building (used by Haul's own updater)
#   --strict      fail when the checkout can't be updated from its remote,
#                 instead of building it as it is
#   --keep-app    leave open Haul windows running (the caller restarts itself)
#
# Each run: fast-forwards the checkout when it is clean and tracks a remote
# branch, rebuilds (cargo skips unchanged code), replaces only the files
# that changed (closing the tray and app first, then relaunching the
# tray), and restarts nothing when already up to date. If the build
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
do_install=yes
strict=no
keep_app=no
for a in "$@"; do
    case "$a" in
        --no-pull) do_pull=no ;;
        --no-build) do_build=no ;;
        --no-install) do_install=no ;;
        --strict) strict=yes ;;
        --keep-app) keep_app=yes ;;
        -h|--help) sed -n '2,23p' "$0"; exit 0 ;;
        *) echo "unknown option: $a" >&2; exit 2 ;;
    esac
done
if [ -n "$DESTDIR" ]; then
    do_pull=no
    do_build=no
fi

say() { printf ':: %s\n' "$*"; }
note() { printf '   %s\n' "$*"; }
# The checkout can't be updated: a note, or with --strict an error.
cannot_pull() {
    if [ "$strict" = yes ]; then
        echo "$1" >&2
        exit 1
    fi
    note "$1"
}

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
        cannot_pull "$repo is not a git checkout, so it can't be updated."
    elif ! upstream=$(as_user git -C "$repo" rev-parse --abbrev-ref --symbolic-full-name '@{u}' 2>/dev/null); then
        cannot_pull "Branch $(as_user git -C "$repo" branch --show-current) in $repo has no remote branch to update from."
    elif [ -n "$(as_user git -C "$repo" status --porcelain --untracked-files=no)" ]; then
        cannot_pull "$repo has uncommitted changes, so nothing was pulled."
    elif ! as_user git -C "$repo" fetch --quiet; then
        cannot_pull "Could not reach the remote of $repo."
    else
        behind=$(as_user git -C "$repo" rev-list --count 'HEAD..@{u}')
        if [ "$behind" -eq 0 ]; then
            note "Already up to date with $upstream."
        elif as_user git -C "$repo" merge --quiet --ff-only '@{u}'; then
            note "Updated to $(as_user git -C "$repo" log -1 --format='%h %s') ($behind new commit(s))."
        else
            cannot_pull "Your branch in $repo has diverged from $upstream, so it was not updated."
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

if [ "$do_install" = no ]; then
    say "Built; not installing (--no-install)."
    exit 0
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

# The desktop entry offers "Open with Haul" for AppImages and for the
# package type this system installs: .deb with apt, .rpm with dnf/zypper,
# Arch packages with pacman. Packagers set HAUL_OPEN_PACKAGES=deb|rpm|pacman|none.
open_pkgs=${HAUL_OPEN_PACKAGES:-}
if [ -z "$open_pkgs" ]; then
    if command -v pacman >/dev/null; then open_pkgs=pacman
    elif command -v apt-get >/dev/null; then open_pkgs=deb
    elif command -v dnf >/dev/null || command -v zypper >/dev/null; then open_pkgs=rpm
    else open_pkgs=none
    fi
fi
desktop_entry="$T/org.haul.Haul.desktop"
mkdir -p "$T"
sh scripts/desktop-entry.sh "$open_pkgs" < data/applications/org.haul.Haul.desktop > "$desktop_entry" || exit 1

# Every installed file as "mode<TAB>source<TAB>destination".
manifest() {
    for b in haul haul-gtk haul-qt haul-tray; do
        if [ -f "$T/$b" ]; then
            printf '755\t%s\t%s\n' "$T/$b" "$DESTDIR$PREFIX/bin/$b"
        elif [ "$b" != haul-qt ]; then
            echo "error: $T/$b is missing; run without --no-build" >&2
            exit 1
        fi
    done
    # The helper path is fixed: the polkit policy refers to it.
    printf '755\t%s\t%s\n' "$T/haul-helper" "$DESTDIR/usr/lib/haul/haul-helper"
    printf '755\t%s\t%s\n' data/haul-sudo "$DESTDIR/usr/lib/haul/haul-sudo"
    printf '755\t%s\t%s\n' data/haul-self-install "$DESTDIR/usr/lib/haul/haul-self-install"
    printf '755\t%s\t%s\n' data/haul-start-tray "$DESTDIR/usr/lib/haul/haul-start-tray"
    printf '644\t%s\t%s\n' data/polkit/org.haul.policy "$DESTDIR/usr/share/polkit-1/actions/org.haul.policy"
    printf '644\t%s\t%s\n' "$desktop_entry" "$DESTDIR$PREFIX/share/applications/org.haul.Haul.desktop"
    # Arch packages have no MIME type of their own in shared-mime-info.
    if [ "$open_pkgs" = pacman ]; then
        printf '644\t%s\t%s\n' data/mime/org.haul.Haul.xml "$DESTDIR$PREFIX/share/mime/packages/org.haul.Haul.xml"
    fi
    printf '644\t%s\t%s\n' data/haul-tray.desktop "$DESTDIR/etc/xdg/autostart/haul-tray.desktop"
    printf '644\t%s\t%s\n' data/icons/hicolor/scalable/apps/haul.svg "$DESTDIR$PREFIX/share/icons/hicolor/scalable/apps/haul.svg"
    for f in data/icons/hicolor/scalable/status/*.svg; do
        printf '644\t%s\t%s\n' "$f" "$DESTDIR$PREFIX/share/icons/hicolor/scalable/status/$(basename "$f")"
    done
}

# Pass 1: which files differ from what's installed?
files=$(manifest) || exit 1
pending=$(printf '%s\n' "$files" | while IFS="$(printf '\t')" read -r mode src dst; do
    if [ ! -f "$dst" ] || ! cmp -s "$src" "$dst"; then printf '%s\t%s\t%s\n' "$mode" "$src" "$dst"; fi
done)
manage=no
[ -z "$DESTDIR" ] && manage=yes

running() { pgrep -u "$user_uid" -x "$1" >/dev/null 2>&1; }
any_running() {
    for p in "$@"; do running "$p" && return 0; done
    return 1
}

# The user's desktop session environment (session bus, display), read from
# a running process of that session. The session bus is not always
# /run/user/UID/bus: without systemd (e.g. Artix) the desktop is usually
# started by dbus-run-session with a private bus address, and a tray on any
# other bus never appears in the panel.
# The pid of one of the user's graphical processes (WAYLAND_DISPLAY or
# DISPLAY set) on the session bus most of them share: a desktop or window
# manager not listed above still has its panel, apps and terminals there.
graphical_pid() {
    for d in /proc/[0-9]*; do
        [ "$(stat -c %u "$d" 2>/dev/null)" = "$1" ] || continue
        [ "$(cat "$d/comm" 2>/dev/null)" = haul-tray ] && continue
        e=$(tr '\0' '\n' 2>/dev/null < "$d/environ") || continue
        printf '%s\n' "$e" | grep -qE '^(WAYLAND_DISPLAY|DISPLAY)=.' || continue
        bus=$(printf '%s\n' "$e" | grep -m1 '^DBUS_SESSION_BUS_ADDRESS=.') || continue
        echo "${d#/proc/} $bus"
    done | awk '{ n[$2]++; p[$2] = $1 } END { for (b in n) if (n[b] > m) { m = n[b]; best = p[b] } if (best) print best }'
}

# Panels, shells, compositors and session managers, which run only inside
# a graphical session.
# (pgrep -x sees at most 15 characters of a name: keep them that short.)
session_procs="plasmashell gnome-shell cinnamon xfce4-panel mate-panel lxqt-panel budgie-panel
wf-panel cosmic-panel cosmic-session cosmic-comp dde-dock wingpanel gala enlightenment lxpanel
lxsession waybar polybar tint2 Hyprland sway niri labwc river kwin_wayland kwin_x11 ksmserver
xfce4-session mate-session lxqt-session haul-gtk haul-qt"

session_env() {
    for pid in $(for name in $session_procs; do pgrep -u "$user_uid" -x "$name" 2>/dev/null; done) \
               $(graphical_pid "$user_uid"); do
        e=$(tr '\0' '\n' 2>/dev/null < "/proc/$pid/environ" \
            | grep -E '^(DBUS_SESSION_BUS_ADDRESS|XDG_RUNTIME_DIR|DISPLAY|WAYLAND_DISPLAY|XDG_CURRENT_DESKTOP|XDG_SESSION_TYPE|XAUTHORITY)=') || continue
        if printf '%s\n' "$e" | grep -q '^DBUS_SESSION_BUS_ADDRESS='; then
            printf '%s\n' "$e"
            return 0
        fi
    done
    # Last resort: the systemd-style per-user bus.
    if [ -S "/run/user/$user_uid/bus" ]; then
        printf 'XDG_RUNTIME_DIR=/run/user/%s\nDBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/%s/bus\n' "$user_uid" "$user_uid"
    fi
    return 0
}

# Start the tray as the user, inside their desktop session.
start_tray() {
    if [ -z "$session" ]; then
        note "No running desktop session found for $user; the tray starts at your next login (or run: haul tray)."
        return 0
    fi
    set --
    while IFS= read -r kv; do
        [ -n "$kv" ] && set -- "$@" "$kv"
    done <<EOT
$session
EOT
    # Not from here: this may be a temporary clone (a self-update) that is
    # deleted afterwards, and the tray, and every window it opens, would
    # inherit a working directory that no longer exists.
    (
        cd /
        if [ "$(id -u)" -eq 0 ] && [ "$user" != root ]; then
            sudo -u "$user" -H env "$@" setsid -f "$PREFIX/bin/haul-tray" >/dev/null 2>&1 </dev/null || true
        else
            env "$@" setsid -f "$PREFIX/bin/haul-tray" >/dev/null 2>&1 </dev/null || true
        fi
    )
    note "Started the tray icon."
}

# Autostart is on unless the user's override hides it.
autostart_on() {
    o="$user_home/.config/autostart/haul-tray.desktop"
    ! { [ -f "$o" ] && grep -q '^Hidden=true' "$o"; }
}

# Read the desktop session before anything is closed (an open Haul
# window is also a valid source).
session=""
if [ "$manage" = yes ]; then session=$(session_env || true); fi

# A tray connected to a different bus than the desktop's is invisible.
tray_on_wrong_bus() {
    want=$(printf '%s\n' "$session" | grep '^DBUS_SESSION_BUS_ADDRESS=' || true)
    [ -n "$want" ] || return 1
    for pid in $(pgrep -u "$user_uid" -x haul-tray 2>/dev/null); do
        have=$(tr '\0' '\n' 2>/dev/null < "/proc/$pid/environ" | grep '^DBUS_SESSION_BUS_ADDRESS=' || true)
        [ "$have" != "$want" ] && return 0
    done
    return 1
}

if [ -z "$pending" ]; then
    say "Everything is already up to date."
    if [ "$manage" = yes ]; then
        if running haul-tray && tray_on_wrong_bus; then
            note "The tray icon was running outside your desktop session; restarting it."
            pkill -u "$user_uid" -x haul-tray 2>/dev/null || true
            sleep 1
            start_tray
        elif ! running haul-tray && autostart_on; then
            start_tray
        fi
    fi
    exit 0
fi

tray_was_running=no
app_was_running=no
if [ "$manage" = yes ]; then
    # Never interrupt an install/update Haul is performing as root.
    if pgrep -x haul-helper >/dev/null 2>&1 || pgrep -f '/usr/lib/haul/haul-helper' >/dev/null 2>&1; then
        echo "Haul is installing or updating software right now. Run this again when it has finished." >&2
        exit 1
    fi
    # With --keep-app the open window is the one updating itself: it
    # restarts on its own once this is done. Files are replaced by rename,
    # so it keeps running the old copy until then.
    close="haul-tray"
    [ "$keep_app" = yes ] || close="haul-tray haul-gtk haul-qt"
    running haul-tray && tray_was_running=yes
    [ "$keep_app" = no ] && { running haul-gtk || running haul-qt; } && app_was_running=yes
    if [ "$tray_was_running" = yes ] || [ "$app_was_running" = yes ]; then
        say "Closing Haul"
        for p in $close; do pkill -TERM -u "$user_uid" -x "$p" 2>/dev/null || true; done
        i=0
        while [ $i -lt 10 ] && any_running $close; do
            sleep 0.5; i=$((i + 1))
        done
        for p in $close; do pkill -KILL -u "$user_uid" -x "$p" 2>/dev/null || true; done
    fi
fi

# Pass 2: install what changed (atomic replace; leaves no partial files).
changed=0
tab=$(printf '\t')
while IFS="$tab" read -r mode src dst; do
    [ -n "$dst" ] || continue
    mkdir -p "$(dirname "$dst")"
    install -m "$mode" "$src" "$dst.haul-new"
    mv -f "$dst.haul-new" "$dst"
    note "updated $dst"
    changed=$((changed + 1))
done <<EOT
$pending
EOT

if [ "$manage" = yes ] && command -v gtk-update-icon-cache >/dev/null; then
    gtk-update-icon-cache -q -t "$PREFIX/share/icons/hicolor" || true
fi
# "Open with Haul" for AppImages and packages (MimeType in the desktop entry).
if [ "$manage" = yes ] && [ "$open_pkgs" = pacman ] && command -v update-mime-database >/dev/null; then
    update-mime-database "$PREFIX/share/mime" >/dev/null 2>&1 || true
fi
if [ "$manage" = yes ] && command -v update-desktop-database >/dev/null; then
    update-desktop-database -q "$PREFIX/share/applications" || true
fi

if [ "$manage" = yes ]; then
    if [ "$tray_was_running" = yes ] || autostart_on; then
        start_tray
    fi
    if [ "$app_was_running" = yes ]; then
        note "Haul was closed for the update; open it again from your application menu."
    fi
fi
say "Haul installed ($changed file(s) updated)."
