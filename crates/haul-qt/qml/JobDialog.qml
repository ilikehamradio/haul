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
            indeterminate: dlg.fraction < 0
            value: Math.max(0, dlg.fraction)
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
