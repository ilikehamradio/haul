import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

Kirigami.ScrollablePage {
    id: page
    // Pages parked off-screen in single-column mode would show through the sidebar.
    titleDelegate: applicationWindow().breadcrumbs
    title: "Updates"
    property var st: applicationWindow().status
    property bool checking: false
    // This window's own check, or one the tray is running.
    readonly property bool busyChecking: checking || (st.checking === true)
    property string progress: "Checking for updates…"
    readonly property var order: ["native", "aur", "flatpak", "appimage"]
    property var groups: order.map(s => ({ source: s, items: st.updates.filter(u => u.source === s) }))
                              .filter(g => g.items.length > 0)
    property var rebootNames: st.updates.filter(u => u.needs_reboot && !u.held_back).map(u => u.name)
    // Updates that updating would apply (held-back ones are left out).
    readonly property bool actionable: st.updates.some(u => !u.held_back)

    function skip(u) {
        const err = applicationWindow().backend.skipUpdate(u.source, u.key)
        if (err) { applicationWindow().showPassiveNotification(err); return }
        applicationWindow().showPassiveNotification("Skipped " + u.name)
        applicationWindow().refreshStatus()
    }
    function restoreSkipped() {
        const err = applicationWindow().backend.restoreSkipped()
        if (err) applicationWindow().showPassiveNotification(err)
        else check()
    }

    readonly property bool haulInstallable: !!st.haulUpdate && st.haulUpdate.installable
    // Update Haul itself, then restart on this page running the new build.
    function updateHaul() {
        applicationWindow().job.start("Updating Haul", "update-haul", "", "", () => {
            applicationWindow().backend.relaunchAfterExit()
            Qt.quit()
        })
    }

    function check() {
        if (checking) return
        checking = true
        applicationWindow().backend.checkUpdates()
    }
    Component.onCompleted: {
        if (Date.now() / 1000 - st.checkedAt > 3600) check()
    }
    Connections {
        target: applicationWindow().backend
        function onCheckProgress(text) { page.progress = text + "…" }
        function onUpdatesChecked(json) {
            page.checking = false
            applicationWindow().refreshStatus()
            const s = JSON.parse(json)
            for (const e of s.errors) applicationWindow().showPassiveNotification(e)
        }
    }

    actions: [
        Kirigami.Action { text: "Check Now"; icon.name: "view-refresh"; enabled: !page.busyChecking; onTriggered: page.check() },
        Kirigami.Action {
            text: "Update All"
            icon.name: "system-software-update"
            enabled: !page.busyChecking && (page.actionable || page.haulInstallable)
            // Packages first, then Haul (the app restarts after it).
            onTriggered: {
                if (!page.actionable) { page.updateHaul(); return }
                const haul = page.haulInstallable
                applicationWindow().job.start("Updating Everything", "update-all", "", "", () => { if (haul) page.updateHaul() })
            }
        }
    ]

    ColumnLayout {
        spacing: Kirigami.Units.largeSpacing

        ColumnLayout {
            visible: page.busyChecking
            Layout.alignment: Qt.AlignHCenter
            Layout.topMargin: Kirigami.Units.gridUnit * 6
            QQC2.BusyIndicator { running: page.busyChecking; Layout.alignment: Qt.AlignHCenter }
            QQC2.Label { text: page.checking ? page.progress : "Checking for updates…"; opacity: 0.7; Layout.alignment: Qt.AlignHCenter }
        }

        Kirigami.PlaceholderMessage {
            visible: !page.busyChecking && page.st.total === 0
            Layout.fillWidth: true
            Layout.topMargin: Kirigami.Units.gridUnit * 4
            icon.name: page.st.checkedAt > 0 ? "checkmark" : "update-none"
            text: page.st.checkedAt > 0 ? "Your system is up to date" : "Updates have not been checked yet"
            explanation: page.st.checkedAt > 0 ? "Last checked " + page.st.checkedText : ""
            helpfulAction: Kirigami.Action { text: "Check Now"; icon.name: "view-refresh"; onTriggered: page.check() }
        }

        ColumnLayout {
            visible: !page.busyChecking && page.st.total > 0
            Layout.fillWidth: true
            spacing: Kirigami.Units.largeSpacing

            Kirigami.Heading {
                level: 1
                text: page.st.total + (page.st.total === 1 ? " update available" : " updates available")
            }
            QQC2.Label {
                opacity: 0.7
                text: (page.st.downloadSize ? page.st.downloadSize + " to download · " : "") + "Last checked " + page.st.checkedText
            }
            Kirigami.InlineMessage {
                Layout.fillWidth: true
                visible: page.rebootNames.length > 0
                type: Kirigami.MessageType.Information
                icon.name: "system-reboot"
                text: "A restart will be recommended after updating: " + page.rebootNames.join(", ")
            }

            // A newer Haul build: reported only, installed by the user.
            ColumnLayout {
                visible: !!page.st.haulUpdate
                Layout.fillWidth: true
                Layout.topMargin: Kirigami.Units.largeSpacing
                RowLayout {
                    Layout.fillWidth: true
                    Kirigami.Heading { level: 3; text: "Haul"; Layout.fillWidth: true }
                    QQC2.Button {
                        visible: page.haulInstallable
                        text: "Update"
                        onClicked: page.updateHaul()
                    }
                }
                QQC2.Label { text: page.st.haulUpdate ? page.st.haulUpdate.howTo : ""; opacity: 0.7; wrapMode: Text.Wrap; Layout.fillWidth: true }
                RowLayout {
                    Layout.fillWidth: true
                    spacing: Kirigami.Units.largeSpacing
                    Kirigami.Icon {
                        source: "haul"
                        Layout.preferredWidth: Kirigami.Units.iconSizes.medium
                        Layout.preferredHeight: Kirigami.Units.iconSizes.medium
                    }
                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 0
                        QQC2.Label { text: page.st.haulUpdate ? page.st.haulUpdate.title : ""; font.weight: Font.DemiBold; elide: Text.ElideRight; Layout.fillWidth: true }
                        QQC2.Label { text: page.st.haulUpdate ? page.st.haulUpdate.versions : ""; opacity: 0.7; elide: Text.ElideRight; Layout.fillWidth: true }
                    }
                    QQC2.Button {
                        text: "Release Page"
                        icon.name: "internet-services"
                        onClicked: Qt.openUrlExternally(page.st.haulUpdate.url)
                    }
                }
            }

            Repeater {
                model: page.groups
                ColumnLayout {
                    id: group
                    required property var modelData
                    Layout.fillWidth: true
                    Layout.topMargin: Kirigami.Units.largeSpacing
                    RowLayout {
                        Layout.fillWidth: true
                        Kirigami.Heading {
                            level: 3
                            Layout.fillWidth: true
                            text: group.modelData.items[0].sourceLabel + " (" + group.modelData.items.length + ")"
                        }
                        QQC2.Button {
                            text: "Update"
                            onClicked: applicationWindow().job.start("Updating " + applicationWindow().sourceLabel(group.modelData.source), "update", group.modelData.source, "", () => {})
                        }
                    }
                    QQC2.Label {
                        visible: group.modelData.source === "native" && applicationWindow().env.family === "arch"
                        text: "Arch based systems are always updated as a whole."
                        opacity: 0.7
                    }
                    Repeater {
                        model: group.modelData.items
                        QQC2.ItemDelegate {
                            Layout.fillWidth: true
                            contentItem: RowLayout {
                                spacing: Kirigami.Units.largeSpacing
                                Kirigami.Icon {
                                    source: modelData.iconSource
                                    fallback: "package-x-generic"
                                    Layout.preferredWidth: Kirigami.Units.iconSizes.medium
                                    Layout.preferredHeight: Kirigami.Units.iconSizes.medium
                                }
                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 0
                                    QQC2.Label { text: modelData.name; font.weight: Font.DemiBold; elide: Text.ElideRight; Layout.fillWidth: true }
                                    QQC2.Label { text: modelData.current_version + " → " + modelData.new_version; opacity: 0.7; elide: Text.ElideRight; Layout.fillWidth: true }
                                    QQC2.Label {
                                        visible: !!modelData.held_back
                                        text: "Held back: " + (modelData.held_back || "")
                                        opacity: 0.7
                                        wrapMode: Text.Wrap
                                        Layout.fillWidth: true
                                    }
                                }
                                Badge { visible: !!modelData.held_back; text: "held back"; tint: "#c64600" }
                                Badge { visible: modelData.needs_reboot; text: "restart"; tint: "#e01b24" }
                                QQC2.Label { visible: !!modelData.size; text: modelData.size || ""; opacity: 0.7 }
                                QQC2.ToolButton {
                                    visible: group.modelData.source !== "native"
                                    icon.name: "download"
                                    QQC2.ToolTip.text: "Update only this"
                                    QQC2.ToolTip.visible: hovered
                                    onClicked: applicationWindow().job.start("Updating " + modelData.name, "update", modelData.source, modelData.id, () => {})
                                }
                                QQC2.ToolButton {
                                    icon.name: "list-remove"
                                    QQC2.ToolTip.text: "Skip this version (remove it from the list until a newer one comes out)"
                                    QQC2.ToolTip.visible: hovered
                                    onClicked: page.skip(modelData)
                                }
                            }
                        }
                    }
                }
            }
        }

        // Skipped updates come back with the next check.
        QQC2.Button {
            visible: !page.busyChecking && page.st.skipped > 0
            Layout.alignment: Qt.AlignHCenter
            flat: true
            text: "Show " + page.st.skipped + (page.st.skipped === 1 ? " Skipped Update" : " Skipped Updates") + " Again"
            onClicked: page.restoreSkipped()
        }
    }
}
