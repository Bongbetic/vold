import QtQuick
import QtQuick.Layouts
import Quickshell
import Quickshell.Io
import qs.Common
import qs.Modules.Plugins
import qs.Modules.DDash
import "StatusSpec.js" as Spec
import "EventReducer.js" as Reducer

DashCardComponent {
    id: root

    property string stateText: "UNKNOWN"
    property string stateColor: "#8d8d8d"
    property string modelText: "Unknown"
    property string vramText: "—"
    property string countsText: "—"
    property string pttText: "—"

    function refresh() {
        if (!telProc.running) {
            telProc.expired = false;
            readLimit.restart();
            telProc.running = true;
        }
    }

    Component.onCompleted: refresh()

    Timer {
        interval: 8000
        running: true
        repeat: true
        onTriggered: root.refresh()
    }

    function clearStatus() {
        root.stateText = "UNKNOWN";
        root.stateColor = "#8d8d8d";
        root.modelText = "Unknown";
        root.vramText = "—";
        root.countsText = "—";
        root.pttText = "—";
    }
    Timer {
        id: readLimit
        interval: 3500
        onTriggered: { telProc.expired = true; telProc.running = false; root.clearStatus(); }
    }
    Process {
        id: telProc
        property bool expired: false
        onExited: code => { readLimit.stop(); if (code !== 0) root.clearStatus(); }
        command: ["voldctl", "telemetry"]
        stdout: StdioCollector {
            onStreamFinished: {
                root.clearStatus();
                if (telProc.expired) return;
                try {
                    var parsed = JSON.parse(text);
                    if (!parsed || !parsed.data) return;
                    var d = parsed.data;
                    var h = d.health;
                    if (!h || !h.phase || typeof h.session !== "boolean") return;
                    var state = Reducer.applyEvent(Reducer.createInitialState(), {event:"state_snapshot", state:h.phase}, [], Spec).model;
                    var badge = Reducer.barBadge(state);
                    root.stateText = !h.session ? "OFFLINE" : h.asr === "paused" ? "PAUSED" : h.asr === "retrying" ? "RETRYING" : badge.chip;
                    root.stateColor = !h.session || h.asr === "paused" ? "#ff8389" : h.asr === "retrying" ? "#f1c21b" : badge.dotColor;
                    root.modelText = h.model_profile || "Unknown";
                    root.countsText = (d.dict_count || 0) + " / " + (d.snippet_count || 0) + " entries";
                    root.pttText = d.ptt_key || "—";
                    if (d.gpu) {
                        root.vramText = (d.gpu.used_mib / 1024.0).toFixed(1) + " / " + (d.gpu.total_mib / 1024.0).toFixed(1) + " GiB";
                    }
                } catch (err) {}
            }
        }
    }

    Rectangle {
        anchors.fill: parent
        color: "#262626"
        border.color: "#393939"
        border.width: 1

        Rectangle {
            anchors.left: parent.left
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: 3
            color: root.stateColor
        }

        ColumnLayout {
            anchors.fill: parent
            anchors.leftMargin: 15
            anchors.rightMargin: 12
            anchors.topMargin: 12
            anchors.bottomMargin: 12
            spacing: 8

            RowLayout {
                Layout.fillWidth: true
                spacing: 8
                Image {
                    source: Qt.resolvedUrl("assets/vold-symbol.svg")
                    Layout.preferredWidth: 18
                    Layout.preferredHeight: 18
                    sourceSize: Qt.size(36, 36)
                    smooth: true
                    Layout.alignment: Qt.AlignVCenter
                }
                Text {
                    text: "V.O.L.D. Dictation"
                    color: "#f4f4f4"
                    font.family: Spec.TOKENS.fontSans
                    font.pixelSize: 13
                    font.weight: Font.DemiBold
                    Layout.fillWidth: true
                    elide: Text.ElideRight
                }
                Rectangle {
                    color: "#161616"
                    border.color: root.stateColor
                    border.width: 1
                    implicitWidth: chipLabel.implicitWidth + 12
                    implicitHeight: chipLabel.implicitHeight + 4
                    Text {
                        id: chipLabel
                        anchors.centerIn: parent
                        text: root.stateText
                        color: root.stateColor
                        font.family: Spec.TOKENS.fontMono
                        font.pixelSize: 10
                    }
                }
            }

            GridLayout {
                Layout.fillWidth: true
                columns: 2
                columnSpacing: 10
                rowSpacing: 6

                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 1
                    Text { text: "MODEL"; color: "#8d8d8d"; font.pixelSize: 10; font.family: Spec.TOKENS.fontSans; Layout.fillWidth: true; elide: Text.ElideRight }
                    Text { text: root.modelText; color: "#c6c6c6"; font.pixelSize: 11; font.family: Spec.TOKENS.fontMono; Layout.fillWidth: true; elide: Text.ElideRight }
                }
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 1
                    Text { text: "VRAM"; color: "#8d8d8d"; font.pixelSize: 10; font.family: Spec.TOKENS.fontSans; Layout.fillWidth: true; elide: Text.ElideRight }
                    Text { text: root.vramText; color: "#c6c6c6"; font.pixelSize: 11; font.family: Spec.TOKENS.fontMono; Layout.fillWidth: true; elide: Text.ElideRight }
                }
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 1
                    Text { text: "DICT / SNIPPETS"; color: "#8d8d8d"; font.pixelSize: 10; font.family: Spec.TOKENS.fontSans; Layout.fillWidth: true; elide: Text.ElideRight }
                    Text { text: root.countsText; color: "#c6c6c6"; font.pixelSize: 11; font.family: Spec.TOKENS.fontMono; Layout.fillWidth: true; elide: Text.ElideRight }
                }
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 1
                    Text { text: "PTT KEY"; color: "#8d8d8d"; font.pixelSize: 10; font.family: Spec.TOKENS.fontSans; Layout.fillWidth: true; elide: Text.ElideRight }
                    Text { text: root.pttText; color: "#c6c6c6"; font.pixelSize: 11; font.family: Spec.TOKENS.fontMono; Layout.fillWidth: true; elide: Text.ElideRight }
                }
            }

            Item { Layout.fillHeight: true }

            RowLayout {
                Layout.fillWidth: true
                Item { Layout.fillWidth: true }
                Image {
                    source: Qt.resolvedUrl("assets/wordmark-dark.png")
                    Layout.preferredHeight: 11
                    fillMode: Image.PreserveAspectFit
                    smooth: true
                    opacity: 0.75
                }
            }

            Flow {
                Layout.fillWidth: true
                spacing: 6

                Rectangle {
                    color: "#0f62fe"
                    width: 68
                    height: 28
                    Text { anchors.centerIn: parent; text: "Dictate"; color: "#fff"; font.pixelSize: 11 }
                    MouseArea { anchors.fill: parent; onClicked: Quickshell.execDetached(["voldctl", "toggle"]) }
                }
                Rectangle {
                    color: "#1f1f1f"
                    border.color: "#393939"
                    border.width: 1
                    width: 74
                    height: 28
                    Text { anchors.centerIn: parent; text: "Command"; color: "#f4f4f4"; font.pixelSize: 11 }
                    MouseArea { anchors.fill: parent; onClicked: Quickshell.execDetached(["voldctl", "command", "--draft"]) }
                }
                Rectangle {
                    color: "#1f1f1f"
                    border.color: "#4589ff"
                    border.width: 1
                    width: 88
                    height: 28
                    Text { anchors.centerIn: parent; text: "Dashboard →"; color: "#f4f4f4"; font.pixelSize: 11 }
                    MouseArea { anchors.fill: parent; onClicked: Quickshell.execDetached(["vold-dashboard"]) }
                }
            }
        }
    }
}
