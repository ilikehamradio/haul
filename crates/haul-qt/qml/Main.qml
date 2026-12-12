import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Dialogs
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.haul.app

Kirigami.ApplicationWindow {
    id: root

    property string startPage: ""
    property string startOpen: ""
    property string startDetails: ""
    property string startJob: ""
    property string startCategory: ""
    property string startSearch: ""
    readonly property Backend backend: Backend {}
    property var env: JSON.parse(backend.environment())
    property var status: JSON.parse(backend.status())
    property string currentSection: "explore"
    property string pendingCategory: ""
    property string pendingCategoryLabel: ""

    title: "Haul"
    width: 1150
    height: 800
    minimumWidth: Kirigami.Units.gridUnit * 22
    minimumHeight: Kirigami.Units.gridUnit * 20

    pageStack.columnView.columnResizeMode: Kirigami.ColumnView.SingleColumn
    // Pages show a breadcrumb trail in their title (see Breadcrumbs.qml).
    pageStack.globalToolBar.style: Kirigami.ApplicationHeaderStyle.ToolBar
    pageStack.globalToolBar.showNavigationButtons: Kirigami.ApplicationHeaderStyle.ShowBackButton

    // ------------------------------------------------------------ helpers
    function sourceColor(s) {
        return ({ native: "#3584e4", aur: "#1793d1", flatpak: "#9141ac", appimage: "#e66100" })[s] || "#888888"
    }
    function sourceLabel(s) {
        return ({ native: "System package", aur: "AUR", flatpak: "Flatpak", appimage: "AppImage" })[s] || s
    }
    function refreshStatus() {
        status = JSON.parse(backend.status())
        env = JSON.parse(backend.environment())
    }
    // Called by the launcher when Haul is started again while running (e.g.
    // from the tray): raise the window; switch section only when one was asked for.
    function activateFromLauncher(page, file) {
        if (root.visibility === Window.Minimized) root.showNormal()
        root.show()
        root.raise()
        root.requestActivate()
        if (["explore", "installed", "updates", "settings"].includes(page)) showSection(page)
        if (file) openFile(file)
    }
    // After Haul updated itself: restart into the new build. The new window
    // takes focus (KWin focuses new windows), so while Haul is in the
    // background the restart waits until the user comes back to it.
    property bool restartPending: false
    function restartAfterUpdate() {
        if (!root.active) {
            restartPending = true
            return
        }
        backend.relaunchAfterExit()
        Qt.quit()
    }
    onActiveChanged: if (active && restartPending) restartAfterUpdate()
    // An AppImage, .deb or .rpm (file manager, Add AppImage, drag and drop).
    // Like Gear Lever, asks first when an app of the same name is integrated.
    function openFile(path) {
        backend.checkFile(path)
    }
    function startOpen(path, duplicate) {
        job.start(backend.openTitle(path), "open", duplicate, path, () => root.refreshStatus())
    }
    Connections {
        target: root.backend
        function onFileChecked(path, integrated, sameName) {
            if (integrated !== "") {
                root.showPassiveNotification(integrated + " is already integrated")
            } else if (sameName !== "") {
                conflictDialog.path = path
                conflictDialog.appName = sameName
                conflictDialog.open()
            } else {
                root.startOpen(path, "")
            }
        }
    }
    Kirigami.PromptDialog {
        id: conflictDialog
        property string path: ""
        property string appName: ""
        title: "Conflict with “" + appName + "”"
        subtitle: "There is already an app with the same name, how do you want to proceed? A replaced AppImage is moved to the trash."
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: [
            Kirigami.Action {
                text: "Keep both"
                onTriggered: { conflictDialog.close(); root.startOpen(conflictDialog.path, "keep") }
            },
            Kirigami.Action {
                text: "Replace"
                icon.name: "document-replace"
                onTriggered: { conflictDialog.close(); root.startOpen(conflictDialog.path, "replace") }
            }
        ]
    }
    function closeLayers() {
        if (pageStack.layers.depth > 1) pageStack.layers.pop(pageStack.layers.get(0))
    }
    function showSection(name) {
        currentSection = name
        closeLayers()
        pageStack.clear()
        if (name === "explore") pageStack.push(explorePage)
        else if (name === "installed") pageStack.push(installedPage)
        else if (name === "updates") pageStack.push(updatesPage)
        else if (name === "settings") pageStack.push(settingsPage)
    }
    function openDetails(source, id) {
        // Drill-down pages open as layers over the current section: proper
        // back navigation, and nothing parked beside the sidebar.
        pageStack.layers.push(detailsPage, { pkgSource: source, pkgId: id })
    }
    function openCategory(id, label) {
        // Load first, then open the page complete (no spinner flash during
        // the layer transition). The category button shows as pressed.
        pendingCategory = id
        pendingCategoryLabel = label
        backend.loadCategory(id)
    }
    function search(text) {
        if (text.trim().length === 0) { showSection("explore"); return }
        currentSection = "explore"
        closeLayers()
        pageStack.clear()
        pageStack.push(searchPage, { query: text })
    }
    function install(pkg, after) {
        const cfg = JSON.parse(backend.getConfig())
        let id = pkg.id
        if (pkg.source === "flatpak" && pkg.origin) id = pkg.origin + "::" + pkg.id
        if (pkg.source === "aur" && cfg.aur.review_pkgbuild) {
            const base = (pkg.extraRows.find(r => r.key === "Package base") || { value: pkg.id }).value
            pkgbuildDialog.open(base, () => job.start("Installing " + pkg.name, "install", pkg.source, id, after))
            return
        }
        job.start("Installing " + pkg.name, "install", pkg.source, id, after)
    }
    readonly property alias job: job
    function appImageDialogOpen() { appImageDialog.open() }
    function pkgbuildViewer(base) { pkgbuildDialog.open(base, null) }
    function remove(pkg, after) {
        removeDialog.pkg = pkg
        removeDialog.after = after
        removeDialog.open()
    }

    // ------------------------------------------------------------- drawer
    globalDrawer: Kirigami.GlobalDrawer {
        isMenu: false
        modal: !root.wideScreen
        width: Kirigami.Units.gridUnit * 14
        header: Kirigami.AbstractApplicationHeader {
            contentItem: Kirigami.SearchField {
                id: searchField
                anchors.fill: parent
                anchors.margins: Kirigami.Units.smallSpacing
                placeholderText: "Search…"
                delaySearch: true
                autoAccept: true
                onAccepted: root.search(text)
            }
        }
        actions: [
            Kirigami.Action {
                text: "Explore"
                icon.name: "go-home"
                checkable: true
                checked: root.currentSection === "explore"
                onTriggered: root.showSection("explore")
            },
            Kirigami.Action {
                text: "Installed"
                icon.name: "view-list-icons"
                checkable: true
                checked: root.currentSection === "installed"
                onTriggered: root.showSection("installed")
            },
            Kirigami.Action {
                text: root.status.total > 0 ? "Updates (" + root.status.total + ")" : "Updates"
                icon.name: root.status.total > 0 ? "update-medium" : "update-none"
                checkable: true
                checked: root.currentSection === "updates"
                onTriggered: root.showSection("updates")
            },
            Kirigami.Action { separator: true },
            Kirigami.Action {
                text: "Add AppImage…"
                icon.name: "list-add"
                onTriggered: appImageDialog.open()
            },
            Kirigami.Action {
                text: "Settings"
                icon.name: "configure"
                checkable: true
                checked: root.currentSection === "settings"
                onTriggered: root.showSection("settings")
            }
        ]
    }

    Component { id: crumbsComponent; Breadcrumbs {} }
    readonly property Component breadcrumbs: crumbsComponent
    Component { id: explorePage; ExplorePage {} }
    Component { id: searchPage; SearchPage {} }
    Component { id: categoryPage; CategoryPage {} }
    Component { id: detailsPage; DetailsPage {} }
    Component { id: installedPage; InstalledPage {} }
    Component { id: updatesPage; UpdatesPage {} }
    Component { id: settingsPage; SettingsPage {} }

    // A fresh dialog for every job: a job started from the previous one's
    // "after" callback would reopen it mid close-transition, which leaves
    // its footer (the Close button) where the old, taller layout had it.
    Component { id: jobDialog; JobDialog {} }
    QtObject {
        id: job
        function start(title, kind, source, id, after) {
            if (root.backend.busy) {
                root.showPassiveNotification("Another operation is still running")
                return
            }
            const d = jobDialog.createObject(root)
            d.closed.connect(() => d.destroy())
            d.start(title, kind, source, id, after)
        }
    }

    Connections {
        target: root.backend
        function onCategoryLoaded(id, json) {
            if (id !== root.pendingCategory) return
            root.pendingCategory = ""
            root.pageStack.layers.push(categoryPage, { categoryId: id, title: root.pendingCategoryLabel, apps: JSON.parse(json) })
        }
    }

    Timer {
        id: detailsLater
        interval: 1500
        onTriggered: root.openDetails(root.startDetails.split(":")[0], root.startDetails.split(":").slice(1).join(":"))
    }

    FileDialog {
        id: appImageDialog
        title: "Choose an AppImage"
        nameFilters: ["AppImages (*.AppImage *.appimage)", "All files (*)"]
        onAccepted: {
            const path = decodeURIComponent(selectedFile.toString().replace("file://", ""))
            root.openFile(path)
        }
    }

    DropArea {
        anchors.fill: parent
        keys: ["text/uri-list"]
        onDropped: drop => {
            for (const u of drop.urls) {
                const p = decodeURIComponent(u.toString().replace("file://", ""))
                if (backend.isAppImage(p)) {
                    root.openFile(p)
                    return
                }
            }
            root.showPassiveNotification("Only AppImage files can be dropped here")
        }
    }

    Kirigami.PromptDialog {
        id: removeDialog
        property var pkg: null
        property var after: null
        title: pkg ? "Remove " + pkg.name + "?" : ""
        subtitle: "The application and the data it installed system-wide will be removed. Your personal files are kept."
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: [
            Kirigami.Action {
                text: "Remove"
                icon.name: "edit-delete"
                onTriggered: {
                    removeDialog.close()
                    job.start("Removing " + removeDialog.pkg.name, "remove", removeDialog.pkg.source, removeDialog.pkg.id, removeDialog.after)
                }
            }
        ]
    }

    Kirigami.Dialog {
        id: pkgbuildDialog
        property string base: ""
        property var onConfirm: null
        property string text: "Loading…"
        title: "Review PKGBUILD — " + base
        padding: Kirigami.Units.largeSpacing
        preferredWidth: Kirigami.Units.gridUnit * 40
        preferredHeight: Kirigami.Units.gridUnit * 30
        function open(b, confirm) {
            base = b
            onConfirm = confirm
            text = "Loading…"
            backend.fetchPkgbuild(b)
            visible = true
        }
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: [
            Kirigami.Action {
                visible: pkgbuildDialog.onConfirm !== null
                text: "Build and Install"
                icon.name: "run-build-install"
                onTriggered: { pkgbuildDialog.close(); if (pkgbuildDialog.onConfirm) pkgbuildDialog.onConfirm() }
            }
        ]
        ColumnLayout {
            spacing: Kirigami.Units.largeSpacing
            Kirigami.InlineMessage {
                Layout.fillWidth: true
                visible: true
                type: Kirigami.MessageType.Warning
                text: "AUR packages are user produced content. Check the PKGBUILD before building."
            }
            QQC2.ScrollView {
                Layout.fillWidth: true
                Layout.fillHeight: true
                QQC2.TextArea {
                    readOnly: true
                    font.family: "monospace"
                    text: pkgbuildDialog.text
                }
            }
        }
        Connections {
            target: root.backend
            function onPkgbuildLoaded(base, text, ok) {
                if (base === pkgbuildDialog.base) pkgbuildDialog.text = text
            }
        }
    }

    Kirigami.InlineMessage {
        id: banner
        parent: root.overlay
        width: Math.min(parent.width - Kirigami.Units.gridUnit * 2, Kirigami.Units.gridUnit * 40)
        x: (parent.width - width) / 2
        y: parent.height - height - Kirigami.Units.largeSpacing
        z: 100
        position: Kirigami.InlineMessage.Footer
        visible: root.env.reboot !== null || (!root.env.appstreamOk && root.env.appstreamPackage !== null && !dismissed)
        property bool dismissed: false
        showCloseButton: true
        onVisibleChanged: if (!visible && root.env.reboot === null) dismissed = true
        type: root.env.reboot !== null ? Kirigami.MessageType.Warning : Kirigami.MessageType.Information
        text: root.env.reboot !== null
              ? "Restart recommended — " + root.env.reboot
              : "Install “" + root.env.appstreamPackage + "” to show icons and screenshots for system packages."
        actions: [
            Kirigami.Action {
                visible: root.env.reboot === null
                text: "Install"
                onTriggered: job.start("Installing Application Data", "install", "native", root.env.appstreamPackage, () => root.refreshStatus())
            }
        ]
    }

    // Stay in sync with the tray and other windows: whatever changes the
    // shared status (a check, an update, updates applied outside Haul)
    // shows here within two seconds.
    property string statusStamp: backend.statusStamp()
    Timer {
        interval: 2000
        running: true
        repeat: true
        onTriggered: {
            const s = root.backend.statusStamp()
            if (s !== root.statusStamp) {
                root.statusStamp = s
                root.status = JSON.parse(root.backend.status())
            }
        }
    }

    Component.onCompleted: {
        if (startPage === "updates" || startPage === "installed" || startPage === "settings") showSection(startPage)
        else showSection("explore")
        if (startSearch !== "") search(startSearch)
        if (startCategory !== "") openCategory(startCategory, startCategory.charAt(0).toUpperCase() + startCategory.slice(1))
        if (startJob !== "") job.start(startJob, "demo", "", "", () => {})
        if (startOpen !== "") openFile(startOpen)
        // After a category, open details a moment later, like a real click.
        if (startDetails.indexOf(":") > 0) {
            if (startCategory !== "") detailsLater.start()
            else openDetails(startDetails.split(":")[0], startDetails.split(":").slice(1).join(":"))
        }
    }
}
