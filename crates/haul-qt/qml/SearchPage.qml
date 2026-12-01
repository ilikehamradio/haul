import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

Kirigami.ScrollablePage {
    id: page
    // Pages parked off-screen in single-column mode would show through the sidebar.
    titleDelegate: applicationWindow().breadcrumbs
    property string query: ""
    property var results: []
    property bool loading: true
    readonly property var sources: [null, "native", "aur", "flatpak", "appimage"]
    property var shown: {
        const src = sources[sourceBox.currentIndex]
        const appsOnly = appsBox.checked
        const nativeMeta = applicationWindow().env.appstreamOk
        return results.filter(p => (src === null || p.source === src || p.alternatives.some(a => a.source === src))
                                && (!appsOnly || p.is_app || (!nativeMeta && (p.source === "native" || p.source === "aur"))))
                      .slice(0, 300)
    }
    title: "Results for “" + query + "”"

    Component.onCompleted: applicationWindow().backend.search(query)
    Connections {
        target: applicationWindow().backend
        function onSearchFinished(q, json) {
            if (q === page.query) { page.results = JSON.parse(json); page.loading = false }
        }
    }

    header: QQC2.ToolBar {
        RowLayout {
            anchors.fill: parent
            Item { Layout.fillWidth: true }
            QQC2.CheckBox { id: appsBox; text: "Applications only"; checked: JSON.parse(applicationWindow().backend.getConfig()).general.apps_only }
            QQC2.ComboBox { id: sourceBox; model: ["All sources", "System packages", "AUR", "Flatpak", "AppImage"] }
        }
    }

    ListView {
        model: page.shown
        delegate: AppRow { pkg: modelData }
        Kirigami.PlaceholderMessage {
            anchors.centerIn: parent
            width: parent.width - Kirigami.Units.gridUnit * 4
            visible: !page.loading && page.shown.length === 0
            icon.name: "edit-find"
            text: "No results"
            explanation: "Try different keywords or another source."
        }
        QQC2.BusyIndicator { anchors.centerIn: parent; visible: page.loading; running: visible }
    }
}
