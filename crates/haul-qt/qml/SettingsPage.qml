import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Dialogs
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

Kirigami.ScrollablePage {
    id: page
    // Pages parked off-screen in single-column mode would show through the sidebar.
    titleDelegate: applicationWindow().breadcrumbs
    title: "Settings"
    property var cfg: JSON.parse(applicationWindow().backend.getConfig())
    readonly property var env: applicationWindow().env
    readonly property bool arch: env.family === "arch"
    property var orphans: []
    property var remotes: JSON.parse(applicationWindow().backend.flatpakRemotes())
    // Own array so the list view updates (edits inside cfg don't notify).
    property var rebootPackages: cfg.updates.reboot_packages.slice()

    function setRebootPackages(list) {
        rebootPackages = list
        set("updates.reboot_packages", list)
    }
    function addRebootPackages(text) {
        const next = rebootPackages.slice()
        for (const p of text.split(/[\s,]+/)) {
            if (p.length > 0 && !next.includes(p)) next.push(p)
        }
        setRebootPackages(next)
        newRebootPackage.text = ""
        rebootList.positionViewAtEnd()
    }
    function removeRebootPackage(index) {
        const next = rebootPackages.slice()
        next.splice(index, 1)
        setRebootPackages(next)
    }

    function save() {
        const err = applicationWindow().backend.setConfig(JSON.stringify(cfg))
        errorMsg.text = err
        errorMsg.visible = err !== ""
    }
    // Assign a nested value and save: set("updates.notify", true)
    function set(path, value) {
        const parts = path.split(".")
        let o = cfg
        for (let i = 0; i < parts.length - 1; i++) o = o[parts[i]]
        o[parts[parts.length - 1]] = value
        save()
    }
    Component.onCompleted: if (arch) applicationWindow().backend.loadOrphans()
    Connections {
        target: applicationWindow().backend
        function onOrphansLoaded(json) { page.orphans = JSON.parse(json) }
    }

    header: Kirigami.InlineMessage {
        id: errorMsg
        type: Kirigami.MessageType.Error
        visible: false
        position: Kirigami.InlineMessage.Header
    }

    Kirigami.FormLayout {
        // ------------------------------------------------------- General
        Item { Kirigami.FormData.isSection: true; Kirigami.FormData.label: "General" }
        QQC2.ComboBox {
            Kirigami.FormData.label: "Interface toolkit:"
            model: ["Automatic (match desktop)", "GTK / libadwaita", "Qt / Kirigami"]
            currentIndex: ["auto", "gtk", "qt"].indexOf(page.cfg.general.toolkit)
            onActivated: page.set("general.toolkit", ["auto", "gtk", "qt"][currentIndex])
        }
        QQC2.ComboBox {
            Kirigami.FormData.label: "Style (GTK interface):"
            model: ["Follow system", "Light", "Dark"]
            currentIndex: ["system", "light", "dark"].indexOf(page.cfg.general.color_scheme)
            onActivated: page.set("general.color_scheme", ["system", "light", "dark"][currentIndex])
        }
        QQC2.CheckBox {
            Kirigami.FormData.label: "Search:"
            text: "Show only applications by default"
            checked: page.cfg.general.apps_only
            onToggled: page.set("general.apps_only", checked)
        }
        QQC2.ComboBox {
            Kirigami.FormData.label: "Preferred source:"
            model: ["System package", "Flatpak"]
            currentIndex: page.cfg.general.preferred_source === "flatpak" ? 1 : 0
            onActivated: page.set("general.preferred_source", currentIndex === 1 ? "flatpak" : "native")
        }
        QQC2.CheckBox {
            text: "Load screenshots"
            checked: page.cfg.general.load_screenshots
            onToggled: page.set("general.load_screenshots", checked)
        }
        QQC2.SpinBox {
            Kirigami.FormData.label: "Maximum results per source:"
            from: 50; to: 2000; stepSize: 50
            value: page.cfg.general.max_results
            onValueModified: page.set("general.max_results", value)
        }

        // ------------------------------------------------------- Updates
        Item { Kirigami.FormData.isSection: true; Kirigami.FormData.label: "Updates" }
        QQC2.CheckBox {
            Kirigami.FormData.label: "Background checks:"
            text: "Check for updates automatically"
            checked: page.cfg.updates.check_automatically
            onToggled: page.set("updates.check_automatically", checked)
        }
        QQC2.SpinBox {
            Kirigami.FormData.label: "Check every:"
            from: 1; to: 336
            value: Math.round(page.cfg.updates.check_interval_hours * 2)
            textFromValue: v => (v / 2) + " h"
            valueFromText: t => Math.round(parseFloat(t) * 2)
            onValueModified: page.set("updates.check_interval_hours", value / 2)
        }
        QQC2.Label {
            text: "The tray icon also checks as soon as it starts."
            opacity: 0.7
            wrapMode: Text.Wrap
            Layout.fillWidth: true
        }
        QQC2.CheckBox {
            Kirigami.FormData.label: "Also check:"
            visible: page.arch
            text: "AUR packages"
            checked: page.cfg.updates.check_aur
            onToggled: page.set("updates.check_aur", checked)
        }
        QQC2.CheckBox {
            visible: page.arch
            text: "AUR development packages (-git, slower)"
            checked: page.cfg.updates.check_aur_devel
            onToggled: page.set("updates.check_aur_devel", checked)
        }
        QQC2.CheckBox {
            text: "Flatpak applications and runtimes"
            checked: page.cfg.updates.check_flatpak
            onToggled: page.set("updates.check_flatpak", checked)
        }
        QQC2.CheckBox {
            text: "AppImages"
            checked: page.cfg.updates.check_appimage
            onToggled: page.set("updates.check_appimage", checked)
        }
        QQC2.CheckBox {
            text: "New Haul builds (asks GitHub)"
            checked: page.cfg.updates.check_haul
            onToggled: page.set("updates.check_haul", checked)
        }
        QQC2.CheckBox {
            Kirigami.FormData.label: "Notifications:"
            text: "Notify when updates are available"
            checked: page.cfg.updates.notify
            onToggled: page.set("updates.notify", checked)
        }
        QQC2.CheckBox {
            text: "Only notify about new updates"
            checked: page.cfg.updates.notify_only_on_change
            onToggled: page.set("updates.notify_only_on_change", checked)
        }
        QQC2.CheckBox {
            text: "Tell me when a restart is recommended"
            checked: page.cfg.updates.reboot_notifications
            onToggled: page.set("updates.reboot_notifications", checked)
        }
        ColumnLayout {
            Kirigami.FormData.label: "Restart after updating:"
            Kirigami.FormData.labelAlignment: Qt.AlignTop
            Layout.fillWidth: true
            Layout.maximumWidth: Kirigami.Units.gridUnit * 22
            spacing: Kirigami.Units.smallSpacing

            QQC2.ScrollView {
                id: rebootScroll
                Layout.fillWidth: true
                Layout.preferredHeight: Kirigami.Units.gridUnit * 11
                QQC2.ScrollBar.horizontal.policy: QQC2.ScrollBar.AlwaysOff
                // Framed list, like other KDE settings lists.
                Component.onCompleted: if (background) background.visible = true

                ListView {
                    id: rebootList
                    clip: true
                    model: page.rebootPackages
                    delegate: QQC2.ItemDelegate {
                        id: rebootDelegate
                        required property string modelData
                        required property int index
                        width: ListView.view.width
                        hoverEnabled: true
                        contentItem: RowLayout {
                            spacing: Kirigami.Units.smallSpacing
                            QQC2.Label {
                                text: rebootDelegate.modelData
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                            }
                            QQC2.ToolButton {
                                icon.name: "list-remove"
                                text: "Remove"
                                display: QQC2.AbstractButton.IconOnly
                                QQC2.ToolTip.text: "Remove “" + rebootDelegate.modelData + "”"
                                QQC2.ToolTip.visible: hovered
                                QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
                                onClicked: page.removeRebootPackage(rebootDelegate.index)
                            }
                        }
                    }
                    Kirigami.PlaceholderMessage {
                        anchors.centerIn: parent
                        width: parent.width - Kirigami.Units.gridUnit * 2
                        visible: rebootList.count === 0
                        text: "No packages"
                        explanation: "Restarts are never recommended."
                    }
                }
            }

            RowLayout {
                spacing: Kirigami.Units.smallSpacing
                QQC2.TextField {
                    id: newRebootPackage
                    Layout.fillWidth: true
                    placeholderText: "Package or pattern, e.g. linux-*"
                    onAccepted: page.addRebootPackages(text)
                }
                QQC2.Button {
                    text: "Add"
                    icon.name: "list-add"
                    enabled: newRebootPackage.text.trim().length > 0
                    onClicked: page.addRebootPackages(newRebootPackage.text)
                }
            }

            RowLayout {
                spacing: Kirigami.Units.smallSpacing
                QQC2.Label {
                    text: "* matches any characters."
                    opacity: 0.7
                    font.pointSize: Kirigami.Theme.defaultFont.pointSize * 0.88
                    Layout.fillWidth: true
                    wrapMode: Text.Wrap
                }
                QQC2.Button {
                    text: "Reset to Defaults"
                    icon.name: "edit-reset"
                    flat: true
                    onClicked: page.setRebootPackages(JSON.parse(applicationWindow().backend.defaultRebootPackages()))
                }
            }
        }
        QQC2.CheckBox {
            visible: page.env.family === "suse"
            Kirigami.FormData.label: "openSUSE:"
            text: "Use distribution upgrade (zypper dup)"
            checked: page.cfg.updates.zypper_dist_upgrade
            onToggled: page.set("updates.zypper_dist_upgrade", checked)
        }

        // ---------------------------------------------------------- Tray
        Item { Kirigami.FormData.isSection: true; Kirigami.FormData.label: "Tray Icon" }
        QQC2.CheckBox {
            text: "Start the tray icon when I log in"
            checked: page.cfg.tray.autostart
            onToggled: page.set("tray.autostart", checked)
        }
        QQC2.CheckBox {
            text: "Hide the icon while up to date"
            checked: page.cfg.tray.hide_when_up_to_date
            onToggled: page.set("tray.hide_when_up_to_date", checked)
        }

        // ------------------------------------------------ System packages
        Item { Kirigami.FormData.isSection: true; Kirigami.FormData.label: "System Packages (" + page.env.nativeTool + ")" }
        QQC2.CheckBox {
            visible: page.arch
            text: "Upgrade the system when installing (pacman -Syu, recommended)"
            checked: page.cfg.native.sysupgrade_on_install
            onToggled: page.set("native.sysupgrade_on_install", checked)
        }
        QQC2.CheckBox {
            text: page.arch ? "Remove unneeded dependencies (pacman -Rns)" : "Run autoremove after removing software"
            checked: page.arch ? page.cfg.native.remove_recursive : page.cfg.native.autoremove
            onToggled: page.set(page.arch ? "native.remove_recursive" : "native.autoremove", checked)
        }
        QQC2.SpinBox {
            visible: page.arch
            Kirigami.FormData.label: "Cached versions to keep:"
            from: 0; to: 10
            value: page.cfg.native.cache_keep_versions
            onValueModified: page.set("native.cache_keep_versions", value)
        }

        // ------------------------------------------------------------ AUR
        Item { visible: page.arch; Kirigami.FormData.isSection: true; Kirigami.FormData.label: "Arch User Repository" }
        Kirigami.InlineMessage {
            visible: page.arch && !page.env.paru
            Layout.fillWidth: true
            type: Kirigami.MessageType.Warning
            text: "paru is not installed. Install it to build packages from the AUR."
        }
        QQC2.CheckBox {
            visible: page.arch
            text: "Enable AUR support"
            checked: page.cfg.aur.enabled
            onToggled: page.set("aur.enabled", checked)
        }
        QQC2.CheckBox {
            visible: page.arch
            text: "Review PKGBUILD before building"
            checked: page.cfg.aur.review_pkgbuild
            onToggled: page.set("aur.review_pkgbuild", checked)
        }
        QQC2.TextField {
            visible: page.arch
            Kirigami.FormData.label: "Extra paru options:"
            text: page.cfg.aur.paru_flags.join(" ")
            onEditingFinished: page.set("aur.paru_flags", text.split(/\s+/).filter(s => s.length > 0))
        }
        QQC2.TextField {
            visible: page.arch
            Kirigami.FormData.label: "Elevation program:"
            text: page.cfg.aur.sudo_program
            onEditingFinished: page.set("aur.sudo_program", text)
        }

        // -------------------------------------------------------- Flatpak
        Item { Kirigami.FormData.isSection: true; Kirigami.FormData.label: "Flatpak" }
        QQC2.CheckBox {
            text: "Enable Flatpak support"
            checked: page.cfg.flatpak.enabled
            onToggled: page.set("flatpak.enabled", checked)
        }
        QQC2.ComboBox {
            Kirigami.FormData.label: "Install for:"
            model: ["All users (system)", "Only me (user)"]
            currentIndex: page.cfg.flatpak.default_scope === "user" ? 1 : 0
            onActivated: page.set("flatpak.default_scope", currentIndex === 1 ? "user" : "system")
        }
        QQC2.ComboBox {
            visible: page.remotes.length > 1
            Kirigami.FormData.label: "Default remote:"
            model: page.remotes
            currentIndex: Math.max(0, page.remotes.indexOf(page.cfg.flatpak.default_remote))
            onActivated: page.set("flatpak.default_remote", page.remotes[currentIndex])
        }

        // ------------------------------------------------------- AppImage
        Item { Kirigami.FormData.isSection: true; Kirigami.FormData.label: "AppImage" }
        QQC2.CheckBox {
            text: "Enable AppImage support"
            checked: page.cfg.appimage.enabled
            onToggled: page.set("appimage.enabled", checked)
        }
        QQC2.CheckBox {
            id: followGearLever
            text: "Use Gear Lever’s folder (" + page.env.gearleverFolder + ")"
            checked: page.cfg.appimage.follow_gearlever_folder
            onToggled: page.set("appimage.follow_gearlever_folder", checked)
        }
        RowLayout {
            enabled: !followGearLever.checked
            Kirigami.FormData.label: "AppImage folder:"
            QQC2.TextField {
                id: dirField
                Layout.fillWidth: true
                text: page.cfg.appimage.directory
                onEditingFinished: page.set("appimage.directory", text)
            }
            QQC2.Button { icon.name: "folder-open"; onClicked: folderDialog.open() }
        }
        QQC2.CheckBox {
            text: "Move files into the folder (otherwise copy)"
            checked: page.cfg.appimage.move_on_install
            onToggled: page.set("appimage.move_on_install", checked)
        }
        QQC2.CheckBox {
            text: "Allow self-extraction (runs code from the AppImage)"
            checked: page.cfg.appimage.allow_self_extract
            onToggled: page.set("appimage.allow_self_extract", checked)
        }

        // ---------------------------------------------------- Maintenance
        Item { Kirigami.FormData.isSection: true; Kirigami.FormData.label: "Maintenance" }
        RowLayout {
            visible: page.env.family !== "suse"
            Kirigami.FormData.label: page.arch ? "Orphaned packages:" : "Unneeded packages:"
            QQC2.Label { visible: page.arch; text: page.orphans.length === 0 ? "none" : page.orphans.length + " (" + page.orphans.join(", ") + ")"; elide: Text.ElideRight; Layout.maximumWidth: Kirigami.Units.gridUnit * 20 }
            QQC2.Button {
                text: "Remove"
                enabled: !page.arch || page.orphans.length > 0
                onClicked: applicationWindow().job.start("Removing Orphaned Packages", "remove-orphans", "native", "", () => applicationWindow().backend.loadOrphans())
            }
        }
        QQC2.Button {
            Kirigami.FormData.label: "Package cache:"
            text: "Clean"
            onClicked: applicationWindow().job.start("Cleaning Caches", "clean-cache", "native", "", () => {})
        }
        QQC2.Label {
            Kirigami.FormData.label: "System:"
            text: page.env.distro + " · " + page.env.sources.map(s => s.label).join(", ")
        }
    }

    FolderDialog {
        id: folderDialog
        onAccepted: {
            const p = decodeURIComponent(selectedFolder.toString().replace("file://", ""))
            dirField.text = p
            page.set("appimage.directory", p)
        }
    }
}
