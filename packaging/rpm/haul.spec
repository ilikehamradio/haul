# Binary package built from an existing `cargo build --release` tree.
#   rpmbuild -bb packaging/rpm/haul.spec --define "srcroot $PWD" --define "pkgversion 0.1.0" --define "pkgrelease 1"
Name:           haul
Version:        %{pkgversion}
Release:        %{pkgrelease}%{?dist}
Summary:        Software manager for dnf, zypper, pacman/AUR, apt, Flatpak and AppImage
License:        GPL-3.0-or-later
URL:            https://github.com/ilikehamradio/haul
Requires:       gtk4 >= 4.14
Requires:       libadwaita >= 1.5
Requires:       polkit
Requires:       squashfs-tools
Requires:       kf6-kirigami
Requires:       qt6-qtdeclarative
Recommends:     flatpak
Recommends:     kf6-qqc2-desktop-style
%global debug_package %{nil}

%description
Haul installs and updates software from the distribution repositories,
Flatpak remotes and AppImages, without PackageKit. It has GTK4/libadwaita and
Qt/Kirigami interfaces chosen to match the desktop, a tray icon that checks
for updates and recommends restarts, and a command line tool.

%install
cd %{srcroot}
DESTDIR=%{buildroot} PREFIX=/usr HAUL_OPEN_PACKAGES=rpm sh scripts/install.sh
install -Dm644 LICENSE %{buildroot}/usr/share/licenses/haul/LICENSE

%post
# The autostart entry only applies from the next login: start the tray in
# running desktop sessions now, and restart it after an upgrade.
/usr/lib/haul/haul-start-tray --restart || :

%preun
if [ $1 -eq 0 ]; then
    /usr/lib/haul/haul-start-tray --stop || :
fi

%files
/usr/share/licenses/haul/LICENSE
/usr/bin/haul
/usr/bin/haul-gtk
/usr/bin/haul-qt
/usr/bin/haul-tray
/usr/lib/haul/
/usr/share/polkit-1/actions/org.haul.policy
/usr/share/applications/org.haul.Haul.desktop
/usr/share/icons/hicolor/scalable/apps/haul.svg
/usr/share/icons/hicolor/scalable/status/haul-*.svg
%config(noreplace) /etc/xdg/autostart/haul-tray.desktop
