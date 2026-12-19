import QtQuick
import qs.Modules.Plugins
import qs.Modules.DDash

DashTabComponent {
    id: root

    implicitWidth: 980
    implicitHeight: 620

    VoldDashboardContent {
        anchors.fill: parent
    }
}
