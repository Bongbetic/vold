import QtQuick
import QtQuick.Layouts
import Quickshell
import Quickshell.Io
import Quickshell.Wayland
import "StatusSpec.js" as Spec
import "EventReducer.js" as Reducer

Item {
    id: root

    property string pluginId: "voldStatusBar"
    property var pluginService: null
    property string socketPath: (Quickshell.env("XDG_RUNTIME_DIR") || "/tmp") + "/vold/events.sock"
    property bool reducedMotion: Quickshell.env("VOLD_REDUCED_MOTION") === "1"
    property real textScale: 1.0
    property var model: Reducer.createInitialState()
    property real spinAngle: 0

    function connectedOutputNames() {
        var names = [];
        for (var i = 0; i < Quickshell.screens.length; i++) {
            names.push(Quickshell.screens[i].name);
        }
        return names;
    }

    function targetScreen() {
        var desired = root.model.output;
        for (var i = 0; i < Quickshell.screens.length; i++) {
            if (Quickshell.screens[i].name === desired) {
                return Quickshell.screens[i];
            }
        }
        return Quickshell.screens.length > 0 ? Quickshell.screens[0] : null;
    }

    function handleLine(line) {
        if (!line || line.trim().length === 0) return;
        var parsed = null;
        try {
            parsed = JSON.parse(line);
        } catch (err) {
            return;
        }
        var res = Reducer.applyEvent(root.model, parsed, root.connectedOutputNames(), Spec);
        root.model = res.model;
        if (res.outcome_duration_ms !== null && res.outcome_duration_ms > 0) {
            outcomeTimer.interval = res.outcome_duration_ms;
            outcomeTimer.restart();
        }
    }

    Socket {
        id: eventsSocket
        path: root.socketPath
        connected: true
        parser: SplitParser {
            onRead: line => root.handleLine(line)
        }
    }

    Timer {
        id: reconnectTimer
        interval: 1000
        repeat: true
        running: !eventsSocket.connected
        onTriggered: {
            if (!eventsSocket.connected) {
                eventsSocket.connected = true;
            }
        }
    }

    Timer {
        id: outcomeTimer
        interval: 1500
        repeat: false
        onTriggered: {
            root.model = Reducer.dismissOutcome(root.model, Spec);
        }
    }

    Timer {
        id: animTimer
        interval: 33
        repeat: true
        running: root.model.visible && !root.reducedMotion && (root.model.show_waveform || root.model.show_progress)
        onTriggered: {
            root.spinAngle = (root.spinAngle + 14) % 360;
        }
    }

    PanelWindow {
        id: overlay
        screen: root.targetScreen()
        visible: root.model.visible || container.opacity > 0.01
        color: "transparent"

        WlrLayershell.namespace: "vold-overlay"
        WlrLayershell.layer: WlrLayer.Overlay
        WlrLayershell.keyboardFocus: WlrKeyboardFocus.None
        WlrLayershell.exclusionMode: ExclusionMode.Ignore
        focusable: false

        // Click-through pointer pass-through (AT-12).
        mask: Region {}

        anchors {
            bottom: true
        }
        margins {
            bottom: Spec.TOKENS.bottomMarginPx
        }

        implicitWidth: Math.min(Spec.TOKENS.maxWidthPx, Math.max(160, contentRow.implicitWidth + Spec.TOKENS.padX * 2 + Spec.TOKENS.leftAccentPx))
        implicitHeight: Math.max(Spec.TOKENS.minHeightPx, contentRow.implicitHeight + Spec.TOKENS.padY * 2)

        Rectangle {
            id: container
            anchors.fill: parent
            color: Spec.TOKENS.surface
            border.color: Spec.TOKENS.border
            border.width: 1
            radius: 0
            opacity: root.model.visible ? 1.0 : 0.0

            Behavior on opacity {
                enabled: !root.reducedMotion
                NumberAnimation {
                    duration: root.model.visible ? Spec.TOKENS.enterMs : Spec.TOKENS.exitMs
                    easing.type: Easing.BezierSpline
                    easing.bezierCurve: root.model.visible ? [0.2, 0.0, 0.38, 0.9, 1.0, 1.0] : [0.2, 0.0, 1.0, 0.9, 1.0, 1.0]
                }
            }

            // 3px Carbon status left accent bar.
            Rectangle {
                anchors.left: parent.left
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                width: Spec.TOKENS.leftAccentPx
                color: root.model.accent
            }

            RowLayout {
                id: contentRow
                anchors.fill: parent
                anchors.leftMargin: Spec.TOKENS.padX + Spec.TOKENS.leftAccentPx
                anchors.rightMargin: Spec.TOKENS.padX
                anchors.topMargin: Spec.TOKENS.padY
                anchors.bottomMargin: Spec.TOKENS.padY
                spacing: Spec.TOKENS.gapPx

                // Status indicator / icon.
                Item {
                    Layout.preferredWidth: 14
                    Layout.preferredHeight: 14
                    Rectangle {
                        anchors.centerIn: parent
                        width: root.model.icon === "mic_dot" ? 10 : 12
                        height: root.model.icon === "mic_dot" ? 10 : 12
                        radius: (root.model.icon === "mic_dot" || root.model.icon === "spinner") ? 6 : 0
                        color: root.model.icon === "mic_dot" ? Spec.TOKENS.supportError : (root.model.icon === "spinner" ? "transparent" : root.model.accent)
                        border.width: root.model.icon === "spinner" ? 2 : 0
                        border.color: root.model.accent
                        rotation: root.model.icon === "spinner" && !root.reducedMotion ? root.spinAngle : 0
                    }
                }

                // Outcome / state copy — NEVER elided; wraps up to 2 lines at 150% scale.
                Text {
                    id: copyText
                    Layout.fillWidth: true
                    text: root.model.copy
                    color: Spec.TOKENS.textPrimary
                    font.family: Spec.TOKENS.fontSans
                    font.pixelSize: Math.round(Spec.TOKENS.fontSizePx * root.textScale)
                    font.weight: Font.Medium
                    wrapMode: Text.WordWrap
                    maximumLineCount: 2
                }

                // Live 30 Hz RMS waveform (replaced by static level bar under reducedMotion).
                Row {
                    id: waveformRow
                    visible: root.model.show_waveform && !root.reducedMotion
                    spacing: 2
                    Layout.preferredHeight: 16
                    Repeater {
                        model: 5
                        Rectangle {
                            width: 2
                            height: Math.max(4, Math.min(16, Math.round(4 + (root.model.rms * 12) * (0.6 + 0.4 * Math.abs(Math.sin(root.spinAngle * 0.05 + index))))))
                            color: Spec.TOKENS.accentListening
                            y: (waveformRow.height - height) / 2
                        }
                    }
                }

                Rectangle {
                    visible: root.model.show_waveform && root.reducedMotion
                    Layout.preferredWidth: 32
                    Layout.preferredHeight: 4
                    Layout.alignment: Qt.AlignVCenter
                    width: 32
                    height: 4
                    color: Spec.TOKENS.border
                    Rectangle {
                        anchors.left: parent.left
                        anchors.top: parent.top
                        anchors.bottom: parent.bottom
                        width: parent.width * Math.max(0.2, Math.min(1.0, root.model.rms))
                        color: Spec.TOKENS.accentListening
                    }
                }

                // Metadata (elides first).
                Text {
                    visible: !root.model.outcome_view && root.model.profile !== null && root.model.profile.length > 0 && root.model.show_waveform
                    Layout.maximumWidth: 96
                    text: root.model.profile || ""
                    color: Spec.TOKENS.textSecondary
                    font.family: Spec.TOKENS.fontMono
                    font.pixelSize: Math.round(Spec.TOKENS.fontSizePx * root.textScale)
                    elide: Text.ElideRight
                }

                // Secondary Fallback badge strictly when fallback_used === true.
                Rectangle {
                    visible: root.model.fallback_badge
                    color: "transparent"
                    border.width: 1
                    border.color: Spec.TOKENS.supportWarning
                    implicitWidth: fbLabel.implicitWidth + 10
                    implicitHeight: fbLabel.implicitHeight + 4
                    Text {
                        id: fbLabel
                        anchors.centerIn: parent
                        text: "Fallback"
                        color: Spec.TOKENS.supportWarning
                        font.family: Spec.TOKENS.fontMono
                        font.pixelSize: Math.round(11 * root.textScale)
                    }
                }
            }

            // 2px bottom indeterminate progress bar during processing.
            Rectangle {
                visible: root.model.show_progress
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: Spec.TOKENS.progressHeightPx
                color: Spec.TOKENS.border
                clip: true
                Rectangle {
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom
                    width: root.reducedMotion ? parent.width : parent.width * 0.38
                    x: root.reducedMotion ? 0 : ((root.spinAngle / 360.0) * (parent.width + width) - width)
                    color: Spec.TOKENS.accentProcessing
                }
            }
        }
    }
}
