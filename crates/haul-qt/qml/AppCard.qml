import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

Kirigami.AbstractCard {
    id: card
    property var pkg
    showClickFeedback: true
    Layout.fillWidth: true
    onClicked: applicationWindow().openDetails(pkg.source, pkg.id)
    contentItem: RowLayout {
        spacing: Kirigami.Units.largeSpacing
        Kirigami.Icon {
            source: card.pkg.iconSource
            fallback: "package-x-generic"
            Layout.preferredWidth: Kirigami.Units.iconSizes.huge
            Layout.preferredHeight: Kirigami.Units.iconSizes.huge
        }
        ColumnLayout {
            Layout.fillWidth: true
            spacing: Kirigami.Units.smallSpacing
            QQC2.Label {
                Layout.fillWidth: true
                text: card.pkg.name
                font.weight: Font.Bold
                elide: Text.ElideRight
            }
            QQC2.Label {
                Layout.fillWidth: true
                text: card.pkg.summary
                opacity: 0.75
                wrapMode: Text.Wrap
                maximumLineCount: 2
                elide: Text.ElideRight
                font.pointSize: Kirigami.Theme.defaultFont.pointSize * 0.88
            }
            Flow {
                Layout.fillWidth: true
                spacing: Kirigami.Units.smallSpacing
                Badge { text: applicationWindow().sourceLabel(card.pkg.source); tint: applicationWindow().sourceColor(card.pkg.source) }
                Repeater {
                    model: card.pkg.alternatives.slice(0, 2)
                    Badge { text: applicationWindow().sourceLabel(modelData.source); tint: applicationWindow().sourceColor(modelData.source) }
                }
                Badge { visible: card.pkg.installed; text: "Installed"; tint: "#2ec27e" }
            }
        }
    }
}
