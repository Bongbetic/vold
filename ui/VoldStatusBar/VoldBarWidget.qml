import QtQuick
import QtQuick.Layouts
import Quickshell
import Quickshell.Io
import qs.Common
import qs.Services
import qs.DCommon.Widgets
import qs.Modules.Plugins
import "StatusSpec.js" as Spec
import "EventReducer.js" as Reducer

PluginComponent {
    id: root

    layerNamespacePlugin: "vold-bar-widget"

    property string socketPath: (Quickshell.env("XDG_RUNTIME_DIR") || "/tmp") + "/vold/events.sock"
    property var model: Reducer.createInitialState()
    property var badge: Reducer.barBadge(root.model)
    property string vramText: "CUDA RTX"
    property string profileText: "default"

    function handleLine(line) {
        if (!line || line.trim().length === 0) return;
        try {
            var parsed = JSON.parse(line);
            var res = Reducer.applyEvent(root.model, parsed, [], Spec);
            root.model = res.model;
            root.badge = Reducer.barBadge(root.model);
            if (root.model.profile && root.model.profile.length > 0) {
                root.profileText = root.model.profile;
            }
        } catch (err) {
            return;
        }
    }

    function refreshTelemetry() {
        if (!telemetryProc.running) {
            telemetryProc.running = true;
        }
    }

    function runCmd(args) {
        Quickshell.execDetached(args);
    }

    Socket {
        id: eventsSocket
        path: root.socketPath
        connected: true
        parser: SplitParser {
            onRead: line => root.handleLine(line)
        }
        onConnectedChanged: {
            if (connected) {
                root.refreshTelemetry();
            }
        }
    }

    Timer {
        id: reconnectTimer
        interval: 1500
        repeat: true
        running: !eventsSocket.connected
        onTriggered: {
            if (!eventsSocket.connected) {
                eventsSocket.connected = true;
            }
        }
    }

    Process {
        id: telemetryProc
        command: ["voldctl", "telemetry"]
        stdout: StdioCollector {
            onStreamFinished: {
                try {
                    var parsed = JSON.parse(text);
                    if (parsed && parsed.data && parsed.data.gpu) {
                        var g = parsed.data.gpu;
                        root.vramText = (g.used_mib / 1024.0).toFixed(1) + " / " + (g.total_mib / 1024.0).toFixed(1) + " GiB";
                    }
                } catch (err) {}
            }
        }
    }

    horizontalBarPill: Component {
        RowLayout {
            spacing: 6
            Image {
                source: Qt.resolvedUrl("assets/vold-symbol.svg")
                Layout.preferredWidth: 15
                Layout.preferredHeight: 15
                sourceSize: Qt.size(30, 30)
                smooth: true
                Layout.alignment: Qt.AlignVCenter
            }
            Rectangle {
                Layout.preferredWidth: 8
                Layout.preferredHeight: 8
                radius: 4
                color: root.badge.dotColor
                Layout.alignment: Qt.AlignVCenter
            }
            Text {
                text: root.badge.label
                color: "#f4f4f4"
                font.family: Spec.TOKENS.fontMono
                font.pixelSize: 11
                Layout.alignment: Qt.AlignVCenter
            }
        }
    }

    verticalBarPill: Component {
        Column {
            spacing: 4
            Image {
                source: Qt.resolvedUrl("assets/vold-symbol.svg")
                width: 16
                height: 16
                sourceSize: Qt.size(32, 32)
                smooth: true
                anchors.horizontalCenter: parent.horizontalCenter
            }
            Rectangle {
                width: 8
                height: 8
                radius: 4
                color: root.badge.dotColor
                anchors.horizontalCenter: parent.horizontalCenter
            }
        }
    }

    popoutWidth: 292
    popoutContent: Component {
        PopoutComponent {
            id: pop
            headerText: "V.O.L.D. Daemon"
            detailsText: "Profile: " + root.profileText + " · " + root.badge.chip
            showCloseButton: false

            Component.onCompleted: root.refreshTelemetry()

            Column {
                width: parent.width
                spacing: 8

                Rectangle {
                    width: parent.width
                    height: 1
                    color: "#393939"
                }

                GridLayout {
                    width: parent.width
                    columns: 2
                    columnSpacing: 6
                    rowSpacing: 6

                    Rectangle {
                        Layout.fillWidth: true
                        height: 30
                        color: "#0f62fe"
                        Text {
                            anchors.centerIn: parent
                            text: "● Dictate"
                            color: "#ffffff"
                            font.family: Spec.TOKENS.fontSans
                            font.pixelSize: 12
                            font.weight: Font.Medium
                        }
                        MouseArea {
                            anchors.fill: parent
                            onClicked: root.runCmd(["voldctl", "toggle"])
                        }
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        height: 30
                        color: "#262626"
                        border.color: "#393939"
                        border.width: 1
                        Text {
                            anchors.centerIn: parent
                            text: "⌘ Command"
                            color: "#f4f4f4"
                            font.family: Spec.TOKENS.fontSans
                            font.pixelSize: 12
                        }
                        MouseArea {
                            anchors.fill: parent
                            onClicked: root.runCmd(["voldctl", "command", "--draft"])
                        }
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        height: 30
                        color: "#262626"
                        border.color: "#393939"
                        border.width: 1
                        Text {
                            anchors.centerIn: parent
                            text: "■ Cancel"
                            color: "#f4f4f4"
                            font.family: Spec.TOKENS.fontSans
                            font.pixelSize: 12
                        }
                        MouseArea {
                            anchors.fill: parent
                            onClicked: root.runCmd(["voldctl", "cancel"])
                        }
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        height: 30
                        color: "#262626"
                        border.color: "#4589ff"
                        border.width: 1
                        Text {
                            anchors.centerIn: parent
                            text: "Dashboard"
                            color: "#f4f4f4"
                            font.family: Spec.TOKENS.fontSans
                            font.pixelSize: 12
                        }
                        MouseArea {
                            anchors.fill: parent
                            onClicked: root.runCmd(["vold-dashboard"])
                        }
                    }
                }

                RowLayout {
                    width: parent.width
                    Text {
                        text: "VRAM: " + root.vramText
                        color: "#c6c6c6"
                        font.family: Spec.TOKENS.fontMono
                        font.pixelSize: 11
                        Layout.fillWidth: true
                        elide: Text.ElideRight
                    }
                    Text {
                        text: root.badge.chip
                        color: root.badge.dotColor
                        font.family: Spec.TOKENS.fontMono
                        font.pixelSize: 11
                    }
                }

                GridLayout {
                    width: parent.width
                    columns: 2
                    columnSpacing: 6

                    Rectangle {
                        Layout.fillWidth: true
                        height: 26
                        color: "#1f1f1f"
                        border.color: "#393939"
                        border.width: 1
                        Text {
                            anchors.centerIn: parent
                            text: "Run Doctor"
                            color: "#c6c6c6"
                            font.family: Spec.TOKENS.fontSans
                            font.pixelSize: 11
                        }
                        MouseArea {
                            anchors.fill: parent
                            onClicked: root.runCmd(["voldctl", "doctor"])
                        }
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        height: 26
                        color: "#1f1f1f"
                        border.color: "#393939"
                        border.width: 1
                        Text {
                            anchors.centerIn: parent
                            text: "Restart Service"
                            color: "#c6c6c6"
                            font.family: Spec.TOKENS.fontSans
                            font.pixelSize: 11
                        }
                        MouseArea {
                            anchors.fill: parent
                            onClicked: root.runCmd(["sv", "restart", Quickshell.env("HOME") + "/.local/service/vold"])
                        }
                    }
                }

                Rectangle {
                    width: parent.width
                    height: 1
                    color: "#393939"
                }

                RowLayout {
                    anchors.horizontalCenter: parent.horizontalCenter
                    spacing: 5
                    Text {
                        text: "by"
                        color: "#8d8d8d"
                        font.family: Spec.TOKENS.fontSans
                        font.pixelSize: 10
                        Layout.alignment: Qt.AlignVCenter
                    }
                    Image {
                        source: Qt.resolvedUrl("assets/wordmark-dark.png")
                        Layout.preferredHeight: 13
                        fillMode: Image.PreserveAspectFit
                        smooth: true
                        opacity: 0.8
                        Layout.alignment: Qt.AlignVCenter
                    }
                }
            }
        }
    }
}
