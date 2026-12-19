import QtQuick
import QtQuick.Layouts
import Quickshell
import qs.Common
import qs.Modules.Plugins

PluginSettings {
    id: root

    pluginId: "voldStatusBar"

    ColumnLayout {
        width: parent.width
        spacing: 12

        StringSetting {
            settingKey: "trigger"
            label: "Launcher Trigger Prefix"
            description: "Type this prefix in the DMS Launcher to open V.O.L.D. quick actions, snippets, and dictionary terms."
            defaultValue: "v"
        }

        Rectangle {
            Layout.fillWidth: true
            height: 36
            color: "#0f62fe"
            Text {
                anchors.centerIn: parent
                text: "Open Full V.O.L.D. Dashboard"
                color: "#ffffff"
                font.pixelSize: 13
                font.weight: Font.Medium
            }
            MouseArea {
                anchors.fill: parent
                onClicked: Quickshell.execDetached(["vold-dashboard"])
            }
        }
    }
}
