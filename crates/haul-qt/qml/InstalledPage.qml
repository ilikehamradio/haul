import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

Kirigami.ScrollablePage {
    id: page
    // Pages parked off-screen in single-column mode would show through the sidebar.
    titleDelegate: applicationWindow().breadcrumbs
    title: "Installed"
    property var items: []
    property bool loading: true
    readonly property var sources: [null, "native", "aur", "flatpak", "appimage"]
    property var shown: {
        const q = filter.text.toLowerCase()
        const src = sources[sourceBox.currentIndex]
        return items.filter(p => (src === null || p.source === src)
                              && (!appsBox.checked || p.is_app)
                              && (q === "" || p.name.toLowerCase().includes(q) || p.id.toLowerCase().includes(q)))
    }
    function reload() { applicationWindow().backend.loadInstalled() }
    Component.onCompleted: reload()
    Connections {
        target: applicationWindow().backend
        function onInstalledLoaded(json) { page.items = JSON.parse(json); page.loading = false }
        function onJobFinished(ok, message) { if (ok) page.reload() }
    }
    actions: [
        Kirigami.Action { text: "Add AppImage…"; icon.name: "list-add"; onTriggered: applicationWindow().appImageDialogOpen() },
        Kirigami.Action { text: "Refresh"; icon.name: "view-refresh"; onTriggered: page.reload() }
    ]
    header: QQC2.ToolBar {
        RowLayout {
            anchors.fill: parent
            Kirigami.SearchField { id: filter; Layout.fillWidth: true; placeholderText: "Filter installed software" }
            QQC2.CheckBox { id: appsBox; text: "Applications only"; checked: true }
            QQC2.ComboBox { id: sourceBox; model: ["All sources", "System packages", "AUR", "Flatpak", "AppImage"] }
            QQC2.Label { text: page.shown.length + " of " + page.items.length; opacity: 0.7 }
        }
    }
    ListView {
        model: page.shown.slice(0, 1500)
        delegate: AppRow { pkg: modelData; removable: true }
        QQC2.BusyIndicator { anchors.centerIn: parent; visible: page.loading; running: visible }
        Kirigami.PlaceholderMessage {
            anchors.centerIn: parent
            visible: !page.loading && page.shown.length === 0
            text: "Nothing matches"
            icon.name: "edit-find"
        }
    }
}
