import QtQuick
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami

Rectangle {
    property alias text: label.text
    property color tint: Kirigami.Theme.highlightColor
    radius: height / 2
    color: Qt.rgba(tint.r, tint.g, tint.b, 0.32)
    implicitWidth: label.implicitWidth + Kirigami.Units.largeSpacing * 2
    implicitHeight: label.implicitHeight + Kirigami.Units.smallSpacing
    QQC2.Label {
        id: label
        anchors.centerIn: parent
        font.pointSize: Kirigami.Theme.defaultFont.pointSize * 0.88
        font.weight: Font.DemiBold
    }
}
