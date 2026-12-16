import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

// The screen a file opened from the file manager gets first (the way GDebi
// shows a .deb): what the file is, what opening it would do, and buttons to
// go ahead. `info` is haul_core::fileinfo::FileInfo as JSON (see
// Backend::checkFile); "Install" and friends call `go(duplicate)`.
Kirigami.Dialog {
    id: dlg
    property string path: ""
    property var info: null
    property string error: ""
    signal go(string duplicate)
    signal launch(string id)

    title: info ? info.kind_label : (error !== "" ? "Could Not Read the File" : "Reading File…")
    preferredWidth: Kirigami.Units.gridUnit * 32
    padding: Kirigami.Units.largeSpacing
    standardButtons: Kirigami.Dialog.NoButton

    readonly property bool blocked: info !== null && info.problem !== null && info.problem !== undefined

    customFooterActions: [
        Kirigami.Action {
            text: dlg.blocked || (dlg.info && dlg.info.plan === "integrated") || dlg.error !== "" ? "Close" : "Cancel"
            icon.name: "dialog-cancel"
            onTriggered: dlg.close()
        },
        Kirigami.Action {
            visible: dlg.info !== null && dlg.info.plan === "conflict"
            text: "Keep Both"
            icon.name: "edit-copy"
            onTriggered: { dlg.close(); dlg.go("keep") }
        },
        Kirigami.Action {
            visible: dlg.info !== null && dlg.info.plan === "integrated" && !!dlg.info.launch
            text: "Open"
            icon.name: "media-playback-start"
            onTriggered: { dlg.close(); dlg.launch(dlg.info.launch) }
        },
        Kirigami.Action {
            visible: dlg.info !== null && dlg.info.plan !== "integrated"
            enabled: !dlg.blocked
            text: dlg.info ? dlg.info.verb : ""
            icon.name: dlg.info && dlg.info.plan === "conflict" ? "document-replace" : "download"
            onTriggered: { dlg.close(); dlg.go(dlg.info.plan === "conflict" ? "replace" : "") }
        }
    ]

    ColumnLayout {
        spacing: Kirigami.Units.largeSpacing

        QQC2.BusyIndicator {
            visible: dlg.info === null && dlg.error === ""
            running: visible
            Layout.alignment: Qt.AlignHCenter
        }
        Kirigami.InlineMessage {
            visible: dlg.error !== ""
            type: Kirigami.MessageType.Error
            text: dlg.error
            Layout.fillWidth: true
        }

        RowLayout {
            visible: dlg.info !== null
            spacing: Kirigami.Units.largeSpacing
            Kirigami.Icon {
                source: dlg.info ? dlg.info.iconSource : ""
                fallback: "package-x-generic"
                Layout.preferredWidth: Kirigami.Units.iconSizes.huge
                Layout.preferredHeight: Kirigami.Units.iconSizes.huge
            }
            ColumnLayout {
                Layout.fillWidth: true
                spacing: Kirigami.Units.smallSpacing
                Kirigami.Heading { text: dlg.info ? dlg.info.name : ""; level: 1; wrapMode: Text.Wrap; Layout.fillWidth: true }
                QQC2.Label {
                    text: dlg.info ? (dlg.info.version ? dlg.info.version + " · " : "") + dlg.info.kind_label : ""
                    opacity: 0.7
                }
                QQC2.Label {
                    visible: text !== ""
                    text: dlg.info ? dlg.info.summary : ""
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }
            }
        }

        Kirigami.InlineMessage {
            visible: dlg.info !== null
            Layout.fillWidth: true
            type: dlg.blocked ? Kirigami.MessageType.Error
                : dlg.info && (dlg.info.plan === "downgrade" || dlg.info.plan === "conflict") ? Kirigami.MessageType.Warning
                : dlg.info && (dlg.info.plan === "integrated" || dlg.info.plan === "reinstall") ? Kirigami.MessageType.Positive
                : Kirigami.MessageType.Information
            text: dlg.info ? dlg.info.status + (dlg.blocked ? "\n" + dlg.info.problem : "") : ""
        }

        QQC2.Label {
            visible: dlg.info !== null && dlg.info.description !== ""
            text: dlg.info ? dlg.info.description : ""
            wrapMode: Text.Wrap
            textFormat: Text.PlainText
            Layout.fillWidth: true
        }

        Kirigami.FormLayout {
            visible: dlg.info !== null
            Layout.fillWidth: true
            Item { Kirigami.FormData.isSection: true; Kirigami.FormData.label: "Details" }
            Repeater {
                model: dlg.info ? dlg.info.details : []
                QQC2.Label {
                    Kirigami.FormData.label: modelData[0] + ":"
                    text: modelData[1]
                    wrapMode: Text.WrapAnywhere
                    Layout.maximumWidth: Kirigami.Units.gridUnit * 20
                }
            }
            QQC2.Label { Kirigami.FormData.label: "Download size:"; text: dlg.info ? dlg.info.fileSizeText : "" }
            QQC2.Label { Kirigami.FormData.label: "Installed size:"; text: dlg.info ? dlg.info.installedSizeText : ""; visible: text !== "" }
            Kirigami.UrlButton { Kirigami.FormData.label: "Homepage:"; url: dlg.info && dlg.info.homepage ? dlg.info.homepage : ""; visible: url !== "" }
            QQC2.Label {
                Kirigami.FormData.label: "Dependencies:"
                visible: dlg.info !== null && dlg.info.depends.length > 0
                text: dlg.info ? dlg.info.depends.join("\n") : ""
                wrapMode: Text.Wrap
                Layout.maximumWidth: Kirigami.Units.gridUnit * 20
            }
        }
    }
}
