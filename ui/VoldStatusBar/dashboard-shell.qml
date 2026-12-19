import QtQuick
import Quickshell

ShellRoot {
    FloatingWindow {
        id: win
        title: "V.O.L.D. Dashboard"
        implicitWidth: 1080
        implicitHeight: 680
        minimumSize: Qt.size(760, 520)
        color: "#161616"
        visible: true

        VoldDashboardContent {
            anchors.fill: parent
        }
    }
}
