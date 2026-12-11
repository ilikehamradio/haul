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
    // Per-source rows for "Update All": { source, phase, text, fraction }.
    // Updated in place, so rows are not rebuilt on every progress tick.
    readonly property ListModel sources: ListModel {}
    readonly property var labels: ({ native: "System Packages", aur: "AUR", flatpak: "Flatpak", appimage: "AppImages" })
    // Overall progress across the sources that have work to do.
    property real overall: -1
    // The log keeps only its tail: a huge text area is slow to lay out.
    readonly property int logLimit: 200000

    function updateSource(source, state, text, fraction) {
        let i = 0
        while (i < dlg.sources.count && dlg.sources.get(i).source !== source) i++
        if (i < dlg.sources.count) dlg.sources.set(i, { phase: state, text: text, fraction: fraction })
        else dlg.sources.append({ source: source, phase: state, text: text, fraction: fraction })
        let active = 0, sum = 0
        for (let j = 0; j < dlg.sources.count; j++) {
            const s = dlg.sources.get(j)
            if (s.phase === "skipped") continue
            active++
            sum += (s.phase === "done" || s.phase === "failed") ? 1 : (s.phase === "running" ? Math.max(0, s.fraction) : 0)
        }
        overall = active === 0 ? -1 : sum / active
    }

    function appendLog(text) {
        log.append(text)
        if (log.length > logLimit) {
            // Cut at a line break so the first line shown is whole.
            const cut = log.length - Math.floor(logLimit * 3 / 4)
            const nl = log.text.indexOf("\n", cut)
            log.remove(0, nl < 0 ? cut : nl + 1)
        }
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
        dlg.sources.clear()
        overall = -1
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
            indeterminate: dlg.sources.count > 0 ? dlg.overall < 0 : dlg.fraction < 0
            value: dlg.sources.count > 0 ? Math.max(0, dlg.overall) : Math.max(0, dlg.fraction)
        }

        // One row per source (Update All runs several in parallel).
        ColumnLayout {
            visible: dlg.sources.count > 0
            Layout.fillWidth: true
            spacing: 0
            Repeater {
                model: dlg.sources
                ColumnLayout {
                    id: sourceRow
                    required property string source
                    required property string phase
                    required property string text
                    required property real fraction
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
                                visible: sourceRow.phase === "running"
                                running: visible
                                padding: 0
                            }
                            Kirigami.Icon {
                                anchors.fill: parent
                                visible: sourceRow.phase !== "running"
                                source: ({ waiting: "chronometer", done: "checkmark", failed: "dialog-error", skipped: "media-skip-forward" })[sourceRow.phase] || ""
                                color: sourceRow.phase === "done" ? Kirigami.Theme.positiveTextColor
                                     : sourceRow.phase === "failed" ? Kirigami.Theme.negativeTextColor
                                     : Kirigami.Theme.disabledTextColor
                                isMask: sourceRow.phase !== "failed"
                            }
                        }
                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 0
                            QQC2.Label {
                                Layout.fillWidth: true
                                text: dlg.labels[sourceRow.source] || sourceRow.source
                                font.weight: Font.DemiBold
                            }
                            QQC2.Label {
                                Layout.fillWidth: true
                                opacity: 0.7
                                elide: Text.ElideRight
                                font.pointSize: Kirigami.Theme.defaultFont.pointSize * 0.88
                                text: ({ done: "Updated", skipped: "Nothing to update" })[sourceRow.phase]
                                      || (sourceRow.text.split("\n")[0])
                            }
                        }
                        QQC2.ProgressBar {
                            visible: sourceRow.phase === "running"
                            Layout.preferredWidth: Kirigami.Units.gridUnit * 6
                            indeterminate: sourceRow.fraction < 0
                            value: Math.max(0, sourceRow.fraction)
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
        // Only for this dialog's own job (the next job gets a new dialog).
        enabled: dlg.running
        function onJobLog(text) { dlg.appendLog(text) }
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
                dlg.appendLog("\n" + message)
                detailsButton.checked = true
            }
        }
    }
}
