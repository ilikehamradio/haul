# Haul

A software manager for Linux written in Rust. It covers pamac's feature set (repositories, AUR, updates, maintenance) with an app-store front page in the style of Linux Mint's Software Manager. It also handles Flatpak and AppImage, and works without PackageKit.

* **Arch / Artix / Manjaro**: pacman, plus AUR through paru
* **Debian / Ubuntu / Mint**: apt
* **Fedora / RHEL**: dnf (dnf4 and dnf5)
* **openSUSE**: zypper
* **Everywhere**: Flatpak, and AppImage integration in the style of Gear Lever

The launcher opens the **Qt/Kirigami** interface on KDE, LXQt and similar desktops. Everywhere else it opens **GTK4/libadwaita**. You can override this in Settings or with `--gtk` / `--qt`.

## Downloads

Every commit is built by GitHub Actions; packages are attached to each workflow run, and the newest `master` build is always on the [continuous release](https://github.com/ilikehamradio/haul/releases/tag/continuous):

| File | For |
|---|---|
| `haul_*.deb` | Ubuntu 24.04+, Linux Mint 22+, Debian 13+: GTK and Qt interfaces, tray, CLI. Qt is used on Qt desktops where KDE Frameworks 6 is installed (Debian 13+, Ubuntu 25.04+), GTK everywhere else |
| `haul-*.rpm` | Fedora (GTK and Qt interfaces) |
| `Haul-x86_64.AppImage` | Most distributions; self-updates through the embedded zsync information |
| `packaging/arch/PKGBUILD` | Arch / Artix / Manjaro: `makepkg -si` |

The AppImage bundles the GTK interface. Because the polkit policy is not installed with an AppImage, system changes ask for your password every time; installing a native package avoids that.

## Layout

| Crate | What it is |
|---|---|
| `haul-core` | All logic, no GUI code: backends, AppStream catalog, config, update checks, reboot detection, autostart |
| `haul-helper` | The only code that runs as root. Started through `pkexec`, with a fixed verb list and no dependencies |
| `haul-tray` | StatusNotifierItem tray icon: periodic checks, notifications, opens the GUI |
| `haul-gtk` | GTK4 + libadwaita interface (needs libadwaita ≥ 1.5 / GTK ≥ 4.14, so it runs on Ubuntu 24.04 and Mint 22) |
| `haul-qt` | Qt 6 + Kirigami interface (cxx-qt; started from a small C++ `QApplication` so the native Plasma style works) |
| `haul` | Launcher that picks the interface, plus a CLI (`haul search firefox`, `haul check`, `haul --help`) |

### How it works without PackageKit

* **Reading** comes straight from the source. Haul parses pacman's sync/local databases itself, which is fast and works with any libalpm version. It uses the AUR RPC API, `dpkg-query`/`apt-cache`, `rpm`/`dnf`, `zypper --xmlout`, and the `flatpak` CLI. AppStream catalogs (Flathub, `archlinux-appstream-data`, Fedora/openSUSE app-info) supply names, icons, screenshots and categories. Installed apps without AppStream data get their name and icon from their `.desktop` file.
* **Checking for updates on Arch** happens on a private copy of the databases, refreshed under `fakeroot` the way `checkupdates` does it. The system databases never change before a real `-Syu`, so a check can't cause a partial upgrade. Installs use `pacman -Syu --needed <pkg>` by default (configurable).
* **Changes** run through `pkexec /usr/lib/haul/haul-helper <verb> <backend> …`. polkit action `org.haul.manage` uses `auth_admin_keep`, so you authenticate once per session of changes. Within one operation (an install, an update, or Update All) Haul authenticates once and starts `haul-helper session`, a root process that runs the operation's remaining helper commands, including the pacman calls paru makes through `haul-sudo`, over a socket in `/run/haul` that only your user can use. It exits when the operation ends. `org.haul.refresh` (refreshing apt/zypper lists) needs no password for the active session.
* **AUR builds** run paru as your user, never as root. paru elevates through `/usr/lib/haul/haul-sudo`, which forwards a restricted set of pacman operations to the helper. The PKGBUILD is shown for review before building (configurable).
* **AppImages are compatible with Gear Lever.** Haul uses Gear Lever's layout as its own: files in Gear Lever's folder (default `~/AppImages`), icons in `.icons/`, a `<name>.desktop` menu entry with `TryExec`, and per-app settings in `gearlever.conf`. AppImages integrated by either app appear in both and can be updated or removed from either, and an update source set in one is used by the other. Updates follow Gear Lever's rules: its GitHub, GitLab, Codeberg, Forgejo and static-URL sources, or the update information embedded in the AppImage (`gh-releases-zsync`, `zsync`), compared by SHA-1, SHA-256 or size exactly as Gear Lever does. FTP sources are left to Gear Lever. Integration produces the same files Gear Lever does: the same file and icon names, the same icon choice, and desktop files written exactly as Gear Lever's desktop-entry-lib writes them. An app whose name is already integrated asks to keep both or replace, as Gear Lever does, and removed or replaced AppImages go to the trash. Where Gear Lever has a bug, Haul does the sensible thing: name clashes become `name_1_0.appimage` (not `name.appimage_1_0.appimage`), arguments with spaces stay quoted, a replacement keeps its update source, an existing desktop file of the same name is not overwritten, and icon links never point outside the AppImage. AppImages are inspected without being run: Haul reads the desktop file and icon with 7-Zip, `unsquashfs` or DwarFS, the tools Gear Lever uses, and refuses with a clear message when none is installed.
* **Open with Haul.** File managers offer Haul for AppImages (integrated as above) and for the package type your system installs: `.deb` files on apt systems, `.rpm` files on dnf and zypper systems, Arch packages (`.pkg.tar.zst` and the other compressions; Haul adds the `application/x-alpm-package` MIME type for them) on pacman systems. Nothing is installed straight away: a preview, like GDebi's, shows the app's icon, name, version and description, the package details (architecture, maintainer, license, sizes, dependencies; for an AppImage its update source and where it goes) and what opening it would do — install, upgrade, reinstall, downgrade (with a warning), already installed (with an Open button), or for an AppImage whose name is taken, keep both or replace. A package made for another distribution or architecture is shown with the reason it can't be installed. Packages are installed with the system package manager through `haul-helper install-file` (`pacman -U` for Arch packages). From a terminal: `haul inspect <file>` prints the same details, `haul open <file>` opens it without asking.
* **Haul updates itself the way it was installed.** It compares its commit with the continuous release. When it is behind, it updates according to which package manager owns its binary. From a `.deb` or `.rpm` package, it downloads that package from the release, checks it against the SHA-256 that GitHub publishes, and installs it with apt, dnf or zypper. From a pacman package, it fetches the release's commit, builds it with `makepkg` as your user (installing any missing build dependencies first), and installs it with `pacman -U`. A source checkout installed with `scripts/install.sh` builds a fresh clone and installs it. From the AppImage, Haul downloads the new AppImage (checked the same way) and replaces the running one. If that AppImage is integrated, Haul updates it like any other integrated AppImage, so its menu entry and settings are kept. `haul version` shows which of these applies, and `haul self-update` runs the update.
* **"Restart recommended"** is raised when any of these is true: the running kernel's modules have disappeared; core packages (kernel, glibc, init/elogind, mesa, nvidia, microcode, …; editable list) were upgraded since boot according to `/var/log/pacman.log`; `/var/run/reboot-required` exists; `dnf needs-restarting -r` or `zypper needs-rebooting` says so; or Haul itself just updated such packages.

### Tray

`/etc/xdg/autostart/haul-tray.desktop` starts the tray at login on any desktop, with or without systemd. It checks for updates as soon as it starts (retrying for a few minutes if the network is not up yet), then every *N* hours (default 6), shows up-to-date / updates / restart / checking states, and notifies when the set of updates changes. It shares `~/.local/state/haul/status.json` with the GUIs, so a check in either one updates both. Turning autostart off in Settings writes a per-user `Hidden=true` override.

## Building

```sh
# Arch/Artix build deps: rust, gtk4, libadwaita, qt6-declarative, kirigami, clang
cargo build --release              # everything
cargo build --release -p haul-gtk  # skip Qt if Qt 6 dev files are missing
cargo test -p haul-core
```

## Installing

```sh
scripts/install.sh                           # update (git pull), build and install into /usr;
                                             # run it again any time to get updates. Asks for sudo only to install;
                                             # closes Haul and its tray while updating, then restarts the tray.
scripts/install.sh --no-pull                 # build and install what is checked out
DESTDIR=pkg PREFIX=/usr scripts/install.sh   # for packagers
cd packaging/arch && makepkg -si             # Arch / Artix package

# Uninstalling (installs made with install.sh; for the makepkg package use: sudo pacman -R haul)
sudo scripts/uninstall.sh                    # keeps your settings
sudo scripts/uninstall.sh --purge            # also removes settings, caches and state
```

The helper must be at `/usr/lib/haul/haul-helper`, because the polkit policy refers to that path. Development builds find a `haul-helper` next to the executable, but polkit will then ask for a password on every action.

## Configuration

`~/.config/haul/config.toml` holds every option shown in Settings: toolkit, style, preferred source, check interval, notifications, reboot package list, tray behaviour, pacman/apt/dnf/zypper options, AUR (PKGBUILD review, extra paru flags), Flatpak scope and remote, AppImage folder, and so on.

## Development aids

```sh
target/release/haul search gimp            # search every source
target/release/haul check                  # same check the tray runs
scripts/snapshot.sh /tmp/gtk.png HAUL_SNAPSHOT_PAGE=updates     # GTK, headless nested KWin
QT_QPA_PLATFORM=offscreen HAUL_SNAPSHOT=/tmp/qt.png target/release/haul-qt
```

`HAUL_SNAPSHOT_SEARCH=<query>` and `HAUL_SNAPSHOT_DETAILS=<source>:<id>` work with both interfaces.
