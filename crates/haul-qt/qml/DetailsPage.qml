import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

Kirigami.ScrollablePage {
    id: page
    // Pages parked off-screen in single-column mode would show through the sidebar.
    titleDelegate: applicationWindow().breadcrumbs
    property string pkgSource: ""
    property string pkgId: ""
    property var pkg: null
    property string error: ""
    title: pkg ? pkg.name : "Details"

    function load(source, id) {
        pkgSource = source
        pkgId = id
        pkg = null
        error = ""
        applicationWindow().backend.loadDetails(source, id)
    }
    function reload() { load(pkgSource, pkgId) }
    function extra(key) {
        const r = pkg ? pkg.extraRows.find(x => x.key === key) : undefined
        return r ? r.value : ""
    }
    Component.onCompleted: applicationWindow().backend.loadDetails(pkgSource, pkgId)
    Connections {
        target: applicationWindow().backend
        function onDetailsLoaded(json) {
            const p = JSON.parse(json)
            if (p.id === page.pkgId && p.source === page.pkgSource) page.pkg = p
        }
        function onDetailsFailed(message) { if (page.pkg === null) page.error = message }
    }

    ColumnLayout {
        spacing: Kirigami.Units.largeSpacing * 2

        QQC2.BusyIndicator { visible: page.pkg === null && page.error === ""; running: visible; Layout.alignment: Qt.AlignHCenter }
        Kirigami.PlaceholderMessage {
            visible: page.error !== ""
            Layout.fillWidth: true
            icon.name: "dialog-error"
            text: "Could not load details"
            explanation: page.error
        }

        // Header
        RowLayout {
            visible: page.pkg !== null
            Layout.fillWidth: true
            spacing: Kirigami.Units.gridUnit
            Kirigami.Icon {
                source: page.pkg ? page.pkg.iconSource : ""
                fallback: "package-x-generic"
                Layout.preferredWidth: Kirigami.Units.iconSizes.enormous
                Layout.preferredHeight: Kirigami.Units.iconSizes.enormous
            }
            ColumnLayout {
                Layout.fillWidth: true
                Kirigami.Heading { text: page.pkg ? page.pkg.name : ""; level: 1; font.pointSize: Kirigami.Theme.defaultFont.pointSize * 2; font.weight: Font.Bold; wrapMode: Text.Wrap; Layout.fillWidth: true }
                QQC2.Label { visible: page.pkg && page.pkg.developer; text: page.pkg && page.pkg.developer ? page.pkg.developer : ""; opacity: 0.7 }
                QQC2.Label { text: page.pkg ? page.pkg.summary : ""; wrapMode: Text.Wrap; Layout.fillWidth: true }
                Flow {
                    spacing: Kirigami.Units.smallSpacing
                    Layout.fillWidth: true
                    Badge {
                        text: page.pkg ? applicationWindow().sourceLabel(page.pkg.source) + (page.pkg.origin ? " · " + page.pkg.origin : "") : ""
                        tint: page.pkg ? applicationWindow().sourceColor(page.pkg.source) : "gray"
                    }
                    Badge { visible: page.pkg && page.pkg.selfInstalled; text: "Installed"; tint: "#2ec27e" }
                    Badge { visible: page.extra("Verified") !== ""; text: "✓ Verified"; tint: "#2ec27e" }
                }
            }
            ColumnLayout {
                Layout.alignment: Qt.AlignVCenter
                QQC2.Label { text: "Version"; opacity: 0.7; visible: altBox.visible; font.pointSize: Kirigami.Theme.defaultFont.pointSize * 0.88 }
                QQC2.ComboBox {
                    id: altBox
                    visible: page.pkg !== null && page.pkg.alternatives.length > 0
                    Layout.preferredWidth: Kirigami.Units.gridUnit * 14
                    model: page.pkg ? [applicationWindow().sourceLabel(page.pkg.source) + " (" + (page.pkg.origin || "-") + ")"]
                                       .concat(page.pkg.alternatives.map(a => applicationWindow().sourceLabel(a.source) + " (" + a.origin + ")" + (a.installed ? " — installed" : "")))
                                  : []
                    onActivated: index => {
                        if (index > 0) {
                            const a = page.pkg.alternatives[index - 1]
                            page.load(a.source, a.id)
                        }
                    }
                }
                RowLayout {
                    QQC2.Button {
                        visible: page.pkg && page.pkg.selfInstalled && page.pkg.is_app
                        text: "Launch"
                        icon.name: "media-playback-start"
                        highlighted: true
                        onClicked: {
                            let c = []
                            if (page.pkg.appstream_id) c.push(page.pkg.appstream_id)
                            if (page.pkg.source === "appimage") c.unshift(page.pkg.id)
                            else c.push(page.pkg.id)
                            if (!applicationWindow().backend.launch(JSON.stringify(c)))
                                applicationWindow().showPassiveNotification("Could not find a launcher for this application")
                        }
                    }
                    QQC2.Button {
                        visible: page.pkg && page.pkg.selfInstalled
                        text: "Remove"
                        icon.name: "edit-delete"
                        onClicked: applicationWindow().remove(page.pkg, () => page.reload())
                    }
                    QQC2.Button {
                        visible: page.pkg && !page.pkg.selfInstalled && page.pkg.source !== "appimage"
                        text: "Install"
                        icon.name: "download"
                        highlighted: true
                        onClicked: applicationWindow().install(page.pkg, () => page.reload())
                    }
                }
            }
        }

        // Screenshots
        ListView {
            id: shots
            visible: page.pkg !== null && page.pkg.screenshots.length > 0
            Layout.fillWidth: true
            Layout.preferredHeight: Kirigami.Units.gridUnit * 20
            orientation: ListView.Horizontal
            snapMode: ListView.SnapOneItem
            highlightRangeMode: ListView.StrictlyEnforceRange
            clip: true
            spacing: Kirigami.Units.largeSpacing
            model: page.pkg ? page.pkg.screenshots.slice(0, 8) : []
            delegate: Image {
                width: shots.width
                height: shots.height
                source: modelData.url
                fillMode: Image.PreserveAspectFit
                asynchronous: true
                cache: true
                QQC2.BusyIndicator { anchors.centerIn: parent; running: parent.status === Image.Loading; visible: running }
            }
        }
        QQC2.PageIndicator {
            visible: shots.visible && shots.count > 1
            count: shots.count
            currentIndex: shots.currentIndex
            interactive: true
            onCurrentIndexChanged: shots.currentIndex = currentIndex
            Layout.alignment: Qt.AlignHCenter
        }

        QQC2.Label {
            visible: page.pkg !== null && page.pkg.description !== "" && page.pkg.description !== page.pkg.summary
            text: page.pkg ? page.pkg.description : ""
            wrapMode: Text.Wrap
            Layout.fillWidth: true
            textFormat: Text.PlainText
        }

        Kirigami.FormLayout {
            visible: page.pkg !== null
            Layout.fillWidth: true
            Item { Kirigami.FormData.isSection: true; Kirigami.FormData.label: "Details" }
            QQC2.Label { Kirigami.FormData.label: "Version:"; text: page.pkg ? page.pkg.version : ""; visible: text !== "" }
            QQC2.Label {
                Kirigami.FormData.label: "Installed version:"
                text: page.pkg && page.pkg.installed_version && page.pkg.installed_version !== page.pkg.version ? page.pkg.installed_version : ""
                visible: text !== ""
            }
            QQC2.Label { Kirigami.FormData.label: "Package:"; text: page.pkg ? page.pkg.id : "" }
            QQC2.Label { Kirigami.FormData.label: "Download size:"; text: page.pkg && page.pkg.downloadSize ? page.pkg.downloadSize : ""; visible: text !== "" }
            QQC2.Label { Kirigami.FormData.label: "Installed size:"; text: page.pkg && page.pkg.installedSize ? page.pkg.installedSize : ""; visible: text !== "" }
            QQC2.Label { Kirigami.FormData.label: "License:"; text: page.pkg && page.pkg.license ? page.pkg.license : ""; visible: text !== ""; wrapMode: Text.Wrap }
            Kirigami.UrlButton { Kirigami.FormData.label: "Homepage:"; url: page.pkg && page.pkg.homepage ? page.pkg.homepage : ""; visible: url !== "" }
            Repeater {
                model: page.pkg ? page.pkg.extraRows.filter(r => r.key !== "Verified" && r.key !== "Update URL") : []
                QQC2.Label {
                    Kirigami.FormData.label: modelData.key + ":"
                    text: modelData.value
                    wrapMode: Text.Wrap
                    Layout.maximumWidth: Kirigami.Units.gridUnit * 30
                }
            }
        }

        QQC2.Button {
            visible: page.pkg !== null && page.pkg.source === "aur"
            text: "View PKGBUILD"
            icon.name: "document-preview"
            onClicked: applicationWindow().pkgbuildViewer(page.extra("Package base") || page.pkg.id)
        }

        ColumnLayout {
            visible: page.pkg !== null && page.pkg.source === "appimage"
            Layout.fillWidth: true
            Kirigami.Heading { text: "Updates"; level: 3 }
            QQC2.Label {
                text: "A GitHub, GitLab, Codeberg or Forgejo release download link (use * for the changing part of the file name), or a direct download URL. Leave empty to use the update information built into the AppImage. Shared with Gear Lever."
                wrapMode: Text.Wrap
                opacity: 0.7
                Layout.fillWidth: true
            }
            RowLayout {
                QQC2.TextField {
                    id: updSrc
                    Layout.fillWidth: true
                    text: page.extra("Update URL")
                    placeholderText: "https://github.com/owner/repo/releases/download/latest/App-*-x86_64.AppImage"
                }
                QQC2.Button {
                    text: "Save"
                    onClicked: {
                        const err = applicationWindow().backend.setAppImageUpdateSource(page.pkg.id, updSrc.text)
                        applicationWindow().showPassiveNotification(err === "" ? "Update source saved" : err)
                    }
                }
            }
        }
    }
}
