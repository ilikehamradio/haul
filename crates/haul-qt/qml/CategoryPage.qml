import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

// Apps in one category. Main.openCategory loads the list before opening
// the page, so it appears complete; the GridView only creates the cards
// that are visible, which keeps large categories (400+ apps) instant.
Kirigami.ScrollablePage {
    id: page
    titleDelegate: applicationWindow().breadcrumbs
    property string categoryId: ""
    property var apps: null

    // Fallback when opened without preloaded data.
    Component.onCompleted: if (apps === null) applicationWindow().backend.loadCategory(categoryId)
    Connections {
        target: applicationWindow().backend
        enabled: page.apps === null
        function onCategoryLoaded(id, json) { if (id === page.categoryId) page.apps = JSON.parse(json) }
    }

    GridView {
        id: grid
        readonly property int columns: Math.max(1, Math.min(4, Math.floor(width / (Kirigami.Units.gridUnit * 16))))
        // Page margins (a Flickable gets none from ScrollablePage); each cell
        // carries the gap to its right/bottom neighbour.
        leftMargin: Kirigami.Units.largeSpacing
        topMargin: Kirigami.Units.largeSpacing
        bottomMargin: Kirigami.Units.largeSpacing
        cellWidth: Math.floor((width - leftMargin) / columns)
        // Cards have a constant height by design; take it from the real cards.
        property real cardHeight: Kirigami.Units.gridUnit * 6
        cellHeight: cardHeight + Kirigami.Units.largeSpacing
        model: page.apps || []
        reuseItems: true

        header: QQC2.Label {
            width: grid.width
            visible: page.apps !== null
            text: page.apps ? page.apps.length + " applications" : ""
            opacity: 0.7
            bottomPadding: Kirigami.Units.largeSpacing
        }

        delegate: Item {
            required property var modelData
            width: grid.cellWidth
            height: grid.cellHeight
            AppCard {
                anchors.fill: parent
                anchors.rightMargin: Kirigami.Units.largeSpacing
                anchors.bottomMargin: Kirigami.Units.largeSpacing
                pkg: parent.modelData
                onImplicitHeightChanged: if (implicitHeight > grid.cardHeight) grid.cardHeight = implicitHeight
                Component.onCompleted: if (implicitHeight > grid.cardHeight) grid.cardHeight = implicitHeight
            }
        }

        QQC2.BusyIndicator {
            anchors.centerIn: parent
            visible: page.apps === null
            running: visible
        }
    }
}
