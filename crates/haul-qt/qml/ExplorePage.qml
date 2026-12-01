import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

Kirigami.ScrollablePage {
    id: page
    // Pages parked off-screen in single-column mode would show through the sidebar.
    titleDelegate: applicationWindow().breadcrumbs
    title: "Explore"
    property var home: null
    readonly property var gradients: [["#1c71d8", "#613583"], ["#26a269", "#1a5fb4"], ["#c64600", "#a51d2d"],
                                      ["#613583", "#a51d2d"], ["#1a5fb4", "#26a269"], ["#2d4a6b", "#1c71d8"]]
    function gradientFor(name) {
        let h = 7
        for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) >>> 0
        return gradients[h % gradients.length]
    }

    Component.onCompleted: applicationWindow().backend.loadHome()
    Connections {
        target: applicationWindow().backend
        function onHomeLoaded(json) { page.home = JSON.parse(json) }
    }

    ColumnLayout {
        spacing: Kirigami.Units.largeSpacing

        QQC2.BusyIndicator {
            visible: page.home === null
            running: visible
            Layout.alignment: Qt.AlignHCenter
            Layout.topMargin: Kirigami.Units.gridUnit * 6
        }

        // Featured carousel
        QQC2.SwipeView {
            id: swipe
            visible: page.home !== null && page.home.featured.length > 0
            Layout.fillWidth: true
            Layout.preferredHeight: Kirigami.Units.gridUnit * 11
            clip: true
            Repeater {
                model: page.home ? page.home.featured.slice(0, 6) : []
                Item {
                    Rectangle {
                        anchors.fill: parent
                        anchors.margins: Kirigami.Units.smallSpacing
                        radius: Kirigami.Units.gridUnit
                        gradient: Gradient {
                            orientation: Gradient.Horizontal
                            GradientStop { position: 0; color: page.gradientFor(modelData.name)[0] }
                            GradientStop { position: 1; color: page.gradientFor(modelData.name)[1] }
                        }
                        RowLayout {
                            anchors.fill: parent
                            anchors.margins: Kirigami.Units.gridUnit * 2
                            spacing: Kirigami.Units.gridUnit * 2
                            Kirigami.Icon {
                                source: modelData.iconSource
                                fallback: "package-x-generic"
                                Layout.preferredWidth: Kirigami.Units.iconSizes.enormous
                                Layout.preferredHeight: Kirigami.Units.iconSizes.enormous
                            }
                            ColumnLayout {
                                Layout.fillWidth: true
                                Kirigami.Heading { text: modelData.name; level: 1; color: "white"; font.pointSize: Kirigami.Theme.defaultFont.pointSize * 2.2; font.weight: Font.Bold; Layout.fillWidth: true }
                                QQC2.Label {
                                    text: modelData.summary
                                    color: Qt.rgba(1, 1, 1, 0.88)
                                    font.pointSize: Kirigami.Theme.defaultFont.pointSize * 1.2
                                    wrapMode: Text.Wrap
                                    Layout.fillWidth: true
                                }
                            }
                        }
                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: applicationWindow().openDetails(modelData.source, modelData.id)
                        }
                    }
                }
            }
        }
        QQC2.PageIndicator {
            visible: swipe.visible
            count: swipe.count
            currentIndex: swipe.currentIndex
            interactive: true
            onCurrentIndexChanged: swipe.currentIndex = currentIndex
            Layout.alignment: Qt.AlignHCenter
        }
        Timer {
            interval: 7000
            running: swipe.visible && swipe.count > 1
            repeat: true
            onTriggered: swipe.currentIndex = (swipe.currentIndex + 1) % swipe.count
        }

        Kirigami.Heading { text: "Categories"; level: 2; visible: page.home !== null; Layout.topMargin: Kirigami.Units.largeSpacing }
        GridLayout {
            visible: page.home !== null
            Layout.fillWidth: true
            uniformCellWidths: true
            columns: Math.max(2, Math.floor(page.width / (Kirigami.Units.gridUnit * 12)))
            columnSpacing: Kirigami.Units.smallSpacing
            rowSpacing: Kirigami.Units.smallSpacing
            Repeater {
                model: JSON.parse(applicationWindow().backend.categories())
                QQC2.Button {
                    Layout.fillWidth: true
                    icon.name: modelData.icon
                    icon.width: Kirigami.Units.iconSizes.medium
                    icon.height: Kirigami.Units.iconSizes.medium
                    text: modelData.label
                    down: pressed || applicationWindow().pendingCategory === modelData.id
                    onClicked: applicationWindow().openCategory(modelData.id, modelData.label)
                }
            }
        }

        Kirigami.Heading { text: "Editor’s Picks"; level: 2; visible: page.home !== null && page.home.featured.length > 6; Layout.topMargin: Kirigami.Units.largeSpacing }
        Kirigami.CardsLayout {
            // Same column widths in every grid, whatever the text length.
            uniformCellWidths: true
            uniformCellHeights: true
            Layout.fillWidth: true
            maximumColumns: 4
            Repeater {
                model: page.home ? page.home.featured.slice(6) : []
                AppCard { pkg: modelData }
            }
        }
        Kirigami.Heading { text: "New & Updated"; level: 2; visible: page.home !== null && page.home.recent.length > 0; Layout.topMargin: Kirigami.Units.largeSpacing }
        Kirigami.CardsLayout {
            // Same column widths in every grid, whatever the text length.
            uniformCellWidths: true
            uniformCellHeights: true
            Layout.fillWidth: true
            maximumColumns: 4
            Repeater {
                model: page.home ? page.home.recent : []
                AppCard { pkg: modelData }
            }
        }
    }
}
