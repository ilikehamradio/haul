import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

// Progress for install/remove/update. Kirigami.Dialog has no padding by
// design (for edge-to-edge lists), so non-list content sets it explicitly,
// matching Kirigami.PromptDialog.
Kirigami.Dialog {
    id: dlg
    property var after: null
    property bool running: false
    property bool failed: false
    property string statusText: ""
    property real fraction: -1
    // Per-source rows for "Update All": [{ source, state, text, fraction }].
    property var sources: []
    readonly property var labels: ({ native: "System Packages", aur: "AUR", flatpak: "Flatpak", appimage: "AppImages" })
    // Overall progress across the sources that have work to do.
    readonly property real overall: {
        const active = sources.filter(s => s.state !== "skipped")
        if (active.length === 0) return -1
        let sum = 0
        for (const s of active) sum += (s.state === "done" || s.state === "failed") ? 1 : (s.state === "running" ? Math.max(0, s.fraction) : 0)
        return sum / active.length
    }

    function updateSource(source, state, text, fraction) {
        const next = sources.slice()
        const i = next.findIndex(s => s.source === source)
        const entry = { source: source, state: state, text: text, fraction: fraction }
        if (i < 0) next.push(entry)
        else next[i] = entry
        sources = next
    }

    padding: Kirigami.Units.largeSpacing
    preferredWidth: Kirigami.Units.gridUnit * 30
    closePolicy: running ? QQC2.Popup.NoAutoClose : QQC2.Popup.CloseOnEscape
    showCloseButton: !running
    standardButtons: running ? Kirigami.Dialog.NoButton : Kirigami.Dialog.Close

    function start(title, kind, source, id, afterFn) {
        if (applicationWindow().backend.busy) {
            applicationWindow().showPassiveNotification("Another operation is still running")
            return
        }
        dlg.title = title
        after = afterFn
        running = true
        failed = false
        statusText = "Starting…"
        fraction = -1
        sources = []
        log.text = ""
        detailsButton.checked = false
        open()
        applicationWindow().backend.run(kind, source, id)
    }

    ColumnLayout {
        spacing: Kirigami.Units.largeSpacing

        QQC2.Label {
            Layout.fillWidth: true
            text: dlg.failed ? "The operation failed" : dlg.statusText
            color: dlg.failed ? Kirigami.Theme.negativeTextColor : Kirigami.Theme.textColor
            wrapMode: Text.Wrap
        }

        QQC2.ProgressBar {
            Layout.fillWidth: true
            visible: dlg.running
            indeterminate: dlg.sources.length > 0 ? dlg.overall < 0 : dlg.fraction < 0
            value: dlg.sources.length > 0 ? Math.max(0, dlg.overall) : Math.max(0, dlg.fraction)
        }

        // One row per source (Update All runs several in parallel).
        ColumnLayout {
            visible: dlg.sources.length > 0
            Layout.fillWidth: true
            spacing: 0
            Repeater {
                model: dlg.sources
                ColumnLayout {
                    id: sourceRow
                    required property var modelData
                    required property int index
                    Layout.fillWidth: true
                    spacing: 0
                    Kirigami.Separator { visible: sourceRow.index > 0; Layout.fillWidth: true }
                    RowLayout {
                        Layout.fillWidth: true
                        Layout.topMargin: Kirigami.Units.smallSpacing
                        Layout.bottomMargin: Kirigami.Units.smallSpacing
                        spacing: Kirigami.Units.largeSpacing
                        Item {
                            implicitWidth: Kirigami.Units.iconSizes.smallMedium
                            implicitHeight: Kirigami.Units.iconSizes.smallMedium
                            QQC2.BusyIndicator {
                                anchors.fill: parent
                                visible: sourceRow.modelData.state === "running"
                                running: visible
                                padding: 0
                            }
                            Kirigami.Icon {
                                anchors.fill: parent
                                visible: sourceRow.modelData.state !== "running"
                                source: ({ waiting: "chronometer", done: "checkmark", failed: "dialog-error", skipped: "media-skip-forward" })[sourceRow.modelData.state] || ""
                                color: sourceRow.modelData.state === "done" ? Kirigami.Theme.positiveTextColor
                                     : sourceRow.modelData.state === "failed" ? Kirigami.Theme.negativeTextColor
                                     : Kirigami.Theme.disabledTextColor
                                isMask: sourceRow.modelData.state !== "failed"
                            }
                        }
                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 0
                            QQC2.Label {
                                Layout.fillWidth: true
                                text: dlg.labels[sourceRow.modelData.source] || sourceRow.modelData.source
                                font.weight: Font.DemiBold
                            }
                            QQC2.Label {
                                Layout.fillWidth: true
                                opacity: 0.7
                                elide: Text.ElideRight
                                font.pointSize: Kirigami.Theme.defaultFont.pointSize * 0.88
                                text: ({ done: "Updated", skipped: "Nothing to update" })[sourceRow.modelData.state]
                                      || (sourceRow.modelData.text.split("\n")[0])
                            }
                        }
                        QQC2.ProgressBar {
                            visible: sourceRow.modelData.state === "running"
                            Layout.preferredWidth: Kirigami.Units.gridUnit * 6
                            indeterminate: sourceRow.modelData.fraction < 0
                            value: Math.max(0, sourceRow.modelData.fraction)
                        }
                    }
                }
            }
        }

        QQC2.Button {
            id: detailsButton
            checkable: true
            flat: true
            text: checked ? "Hide Details" : "Show Details"
            icon.name: checked ? "arrow-up" : "arrow-down"
            Layout.alignment: Qt.AlignLeft
        }

        QQC2.ScrollView {
            visible: detailsButton.checked
            Layout.fillWidth: true
            Layout.preferredHeight: Kirigami.Units.gridUnit * 14
            QQC2.TextArea {
                id: log
                readOnly: true
                font.family: "monospace"
                wrapMode: TextEdit.WrapAnywhere
                onTextChanged: cursorPosition = length
            }
        }
    }

    Connections {
        target: applicationWindow().backend
        function onJobLog(line) { log.append(line) }
        function onJobStatus(text, fraction) { dlg.statusText = text; dlg.fraction = fraction }
        function onJobSource(source, state, text, fraction) { dlg.updateSource(source, state, text, fraction) }
        function onJobFinished(ok, message) {
            dlg.running = false
            applicationWindow().refreshStatus()
            if (ok) {
                dlg.close()
                applicationWindow().showPassiveNotification("Done")
                if (dlg.after) dlg.after()
            } else {
                dlg.failed = true
                log.append("\n" + message)
                detailsButton.checked = true
            }
        }
    }
}
