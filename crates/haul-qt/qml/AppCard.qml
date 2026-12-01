import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

// App tile for grids. Its height never depends on text wrapping: Qt Quick
// layouts don't do height-for-width, so wrapping content would overflow the
// card. The summary always takes two lines, badges stay on one clipped
// line, and "installed" is an emblem on the icon (as in Mint's store).
Kirigami.AbstractCard {
    id: card
    property var pkg
    showClickFeedback: true
    Layout.fillWidth: true
    onClicked: applicationWindow().openDetails(pkg.source, pkg.id)

    FontMetrics {
        id: summaryMetrics
        font.pointSize: Kirigami.Theme.defaultFont.pointSize * 0.88
    }

    contentItem: RowLayout {
        spacing: Kirigami.Units.largeSpacing

        Item {
            Layout.preferredWidth: Kirigami.Units.iconSizes.huge
            Layout.preferredHeight: Kirigami.Units.iconSizes.huge
            Layout.alignment: Qt.AlignVCenter
            Kirigami.Icon {
                anchors.fill: parent
                source: card.pkg.iconSource
                fallback: "package-x-generic"
            }
            Rectangle {
                visible: card.pkg.installed
                width: Kirigami.Units.iconSizes.small + Kirigami.Units.smallSpacing
                height: width
                radius: width / 2
                color: Kirigami.Theme.positiveTextColor
                border.color: Kirigami.Theme.backgroundColor
                border.width: 2
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                Kirigami.Icon {
                    anchors.centerIn: parent
                    width: Kirigami.Units.iconSizes.small - Kirigami.Units.smallSpacing
                    height: width
                    source: "checkmark"
                    color: "white"
                    isMask: true
                }
                QQC2.ToolTip.text: "Installed"
                QQC2.ToolTip.visible: installedHover.hovered
                HoverHandler { id: installedHover }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            Layout.alignment: Qt.AlignVCenter
            spacing: Kirigami.Units.smallSpacing
            QQC2.Label {
                Layout.fillWidth: true
                text: card.pkg.name
                font.weight: Font.Bold
                elide: Text.ElideRight
            }
            QQC2.Label {
                Layout.fillWidth: true
                // Always two lines tall, so every card has the same height.
                Layout.preferredHeight: summaryMetrics.lineSpacing * 2
                verticalAlignment: Text.AlignTop
                text: card.pkg.summary
                opacity: 0.75
                wrapMode: Text.Wrap
                maximumLineCount: 2
                elide: Text.ElideRight
                font.pointSize: summaryMetrics.font.pointSize
            }
            Item {
                Layout.fillWidth: true
                Layout.preferredHeight: badges.implicitHeight
                clip: true
                Row {
                    id: badges
                    spacing: Kirigami.Units.smallSpacing
                    Badge { text: applicationWindow().sourceLabel(card.pkg.source); tint: applicationWindow().sourceColor(card.pkg.source) }
                    Repeater {
                        model: card.pkg.alternatives.slice(0, 2)
                        Badge { text: applicationWindow().sourceLabel(modelData.source); tint: applicationWindow().sourceColor(modelData.source) }
                    }
                }
            }
        }
    }
}
