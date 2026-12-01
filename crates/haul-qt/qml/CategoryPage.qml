import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

Kirigami.ScrollablePage {
    id: page
    // Pages parked off-screen in single-column mode would show through the sidebar.
    titleDelegate: applicationWindow().breadcrumbs
    property string categoryId: ""
    property var apps: null
    Component.onCompleted: applicationWindow().backend.loadCategory(categoryId)
    Connections {
        target: applicationWindow().backend
        function onCategoryLoaded(id, json) { if (id === page.categoryId) page.apps = JSON.parse(json) }
    }
    ColumnLayout {
        QQC2.BusyIndicator { visible: page.apps === null; running: visible; Layout.alignment: Qt.AlignHCenter }
        QQC2.Label { visible: page.apps !== null; text: page.apps ? page.apps.length + " applications" : ""; opacity: 0.7 }
        Kirigami.CardsLayout {
            // Same column widths in every grid, whatever the text length.
            uniformCellWidths: true
            uniformCellHeights: true
            Layout.fillWidth: true
            maximumColumns: 4
            Repeater {
                model: page.apps ? page.apps.slice(0, 400) : []
                AppCard { pkg: modelData }
            }
        }
    }
}
