import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

// Page title as a breadcrumb trail (Explore › Programming › Blender):
// the section page, then each open layer. Used as every page's
// titleDelegate, so the toolbar keeps its back button and page actions.
// Earlier crumbs jump straight back to that page.
RowLayout {
    id: crumbs
    readonly property var stack: applicationWindow().pageStack
    readonly property var layers: stack.layers
    // [{ page, layer }] — layer -1 is the section page under the layers.
    readonly property var trail: {
        const t = [{ page: stack.currentItem, layer: -1 }]
        for (let i = 1; i < layers.depth; i++) t.push({ page: layers.get(i), layer: i })
        return t
    }
    spacing: 0
    clip: true

    function jump(entry) {
        if (entry.layer < 0) layers.pop(layers.get(0))
        else layers.pop(entry.page)
    }

    Repeater {
        model: crumbs.trail.length
        RowLayout {
            id: crumb
            required property int index
            readonly property var entry: crumbs.trail[index]
            readonly property bool last: index === crumbs.trail.length - 1
            spacing: 0

            Kirigami.Icon {
                visible: crumb.index > 0
                source: LayoutMirroring.enabled ? "go-previous-symbolic" : "go-next-symbolic"
                implicitWidth: Kirigami.Units.iconSizes.small
                implicitHeight: Kirigami.Units.iconSizes.small
                opacity: 0.6
                Layout.leftMargin: Kirigami.Units.smallSpacing
                Layout.rightMargin: Kirigami.Units.smallSpacing
            }
            QQC2.ToolButton {
                visible: !crumb.last
                text: crumb.entry && crumb.entry.page ? crumb.entry.page.title : ""
                QQC2.ToolTip.text: "Back to " + text
                QQC2.ToolTip.visible: hovered
                QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
                onClicked: crumbs.jump(crumb.entry)
            }
            Kirigami.Heading {
                visible: crumb.last
                level: 1
                text: crumb.entry && crumb.entry.page ? crumb.entry.page.title : ""
                elide: Text.ElideRight
                Layout.maximumWidth: Kirigami.Units.gridUnit * 20
            }
        }
    }
}
