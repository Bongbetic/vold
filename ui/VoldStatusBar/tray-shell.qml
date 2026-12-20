import QtQuick
import Quickshell
import Quickshell.Io
import Quickshell.Wayland
import "StatusSpec.js" as Spec
import "EventReducer.js" as Reducer

ShellRoot {
    id: root

    property bool dashboardOpen: false
    property string socketPath: (Quickshell.env("XDG_RUNTIME_DIR") || "/tmp") + "/vold/events.sock"
    property var model: Reducer.createInitialState()
    property var badge: Reducer.barBadge(root.model)

    VoldStatusBar {}

    Socket {
        id: eventsSocket
        path: root.socketPath
        connected: true
        parser: SplitParser {
            onRead: line => {
                if (!line || line.trim().length === 0) return;
                try {
                    var parsed = JSON.parse(line);
                    var res = Reducer.applyEvent(root.model, parsed, [], Spec);
                    root.model = res.model;
                    root.badge = Reducer.barBadge(root.model);
                } catch (err) {}
            }
        }
        onError: {
            connected = false;
        }
    }

    Timer {
        id: reconnectTimer
        interval: 1500
        repeat: true
        running: !eventsSocket.connected
        onTriggered: {
            if (!eventsSocket.connected) eventsSocket.connected = true;
        }
    }

    PanelWindow {
        id: pillWindow
        visible: true
        color: "transparent"

        WlrLayershell.namespace: "vold-tray-pill"
        WlrLayershell.layer: WlrLayer.Top
        WlrLayershell.keyboardFocus: WlrKeyboardFocus.None
        WlrLayershell.exclusionMode: ExclusionMode.Ignore
        focusable: false

        anchors {
            top: true
            right: true
        }
        margins {
            top: 8
            right: 12
        }

        implicitWidth: pillRow.implicitWidth + 20
        implicitHeight: 28

        Rectangle {
            anchors.fill: parent
            color: "#262626"
            border.color: root.badge.dotColor
            border.width: 1

            Row {
                id: pillRow
                anchors.centerIn: parent
                spacing: 6

                Image {
                    source: Qt.resolvedUrl("assets/vold-symbol.svg")
                    width: 15
                    height: 15
                    sourceSize: Qt.size(30, 30)
                    smooth: true
                    anchors.verticalCenter: parent.verticalCenter
                }

                Rectangle {
                    width: 8
                    height: 8
                    radius: 4
                    color: root.badge.dotColor
                    anchors.verticalCenter: parent.verticalCenter
                }

                Text {
                    text: root.badge.label
                    color: "#f4f4f4"
                    font.family: Spec.TOKENS.fontMono
                    font.pixelSize: 11
                    anchors.verticalCenter: parent.verticalCenter
                }
            }

            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                onClicked: root.dashboardOpen = !root.dashboardOpen
            }
        }
    }

    FloatingWindow {
        id: dashWin
        title: "V.O.L.D. Dashboard"
        implicitWidth: 1080
        implicitHeight: 680
        minimumSize: Qt.size(760, 520)
        color: "#161616"
        visible: root.dashboardOpen
        onVisibleChanged: root.dashboardOpen = visible

        VoldDashboardContent {
            anchors.fill: parent
        }
    }
}
