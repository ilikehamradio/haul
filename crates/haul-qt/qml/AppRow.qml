import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

QQC2.ItemDelegate {
    id: row
    property var pkg
    property bool removable: false
    width: ListView.view ? ListView.view.width : implicitWidth
    onClicked: applicationWindow().openDetails(pkg.source, pkg.id)
    contentItem: RowLayout {
        spacing: Kirigami.Units.largeSpacing
        Kirigami.Icon {
            source: row.pkg.iconSource
            fallback: "package-x-generic"
            Layout.preferredWidth: Kirigami.Units.iconSizes.large
            Layout.preferredHeight: Kirigami.Units.iconSizes.large
        }
        ColumnLayout {
            Layout.fillWidth: true
            spacing: 0
            QQC2.Label { Layout.fillWidth: true; text: row.pkg.name; font.weight: Font.DemiBold; elide: Text.ElideRight }
            QQC2.Label {
                Layout.fillWidth: true
                text: row.pkg.summary || row.pkg.id
                opacity: 0.7
                elide: Text.ElideRight
            }
        }
        Badge { visible: row.pkg.selfInstalled; text: "Installed"; tint: "#2ec27e" }
        Badge {
            text: applicationWindow().sourceLabel(row.pkg.source) + (row.pkg.source === "native" && row.pkg.origin && row.pkg.origin !== "local" ? " · " + row.pkg.origin : "")
            tint: applicationWindow().sourceColor(row.pkg.source)
        }
        Repeater {
            model: row.pkg.alternatives
            Badge { text: applicationWindow().sourceLabel(modelData.source); tint: applicationWindow().sourceColor(modelData.source) }
        }
        QQC2.ToolButton {
            visible: row.removable
            icon.name: "edit-delete"
            QQC2.ToolTip.text: "Remove"
            QQC2.ToolTip.visible: hovered
            onClicked: applicationWindow().remove(row.pkg, () => {})
        }
    }
}
