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
        if (!eventsSocket.connected) return;
        try {
            var parsed = JSON.parse(line);
            if (!root.validWire(line)) throw new Error("invalid wire integer");
            if (!root.validEvent(parsed)) throw new Error("invalid event");
            if (parsed.event === "state_snapshot" && typeof parsed.state === "string") { snapshotTimer.stop(); if (root.recoveryRefreshPending) { root.recoveryRefreshPending = false; root.refreshTelemetry(); } }
            var res = Reducer.applyEvent(root.model, parsed, [], Spec);
            root.model = res.model;
            root.badge = Reducer.barBadge(root.model);
            if (root.model.profile && root.model.profile.length > 0) {
                root.profileText = root.model.profile;
            }
        } catch (err) {
            root.clearActivity();
            eventsSocket.connected = false;
            return;
        }
    }

    function refreshTelemetry() {
        root.startRead(telemetryProc, telemetryProcDeadline);
    }

    function runCmd(args) {
        Quickshell.execDetached(args);
    }

    property bool recoveryRefreshPending: false
    property int refreshEpoch: 0
    function startRead(proc, deadline) {
        if (!proc.running) {
            proc.epoch = root.refreshEpoch;
            deadline.restart();
            proc.running = true;
        }
    }
    function cancelReads() {
        root.refreshEpoch++;
        telemetryProcDeadline.stop();
        if (telemetryProc.running) telemetryProc.running = false;
        root.vramText = "CUDA RTX";
        root.profileText = "default";
    }

    Timer {
        id: telemetryProcDeadline
        interval: 5000
        onTriggered: { root.vramText = "CUDA RTX"; telemetryProc.epoch = -1; if (telemetryProc.running) telemetryProc.running = false; }
    }

    // Check integer tokens before JSON.parse rounds large wire values.
    function validWire(line) {
        var i = 0;
        var keys = Object.create(null);
        while (i < line.length) {
            if (line.charCodeAt(i) !== 34) { i++; continue; }
            var start = i++;
            while (i < line.length) {
                var c = line.charCodeAt(i++);
                if (c === 92) { i++; continue; }
                if (c === 34) break;
            }
            var token = line.slice(start, i);
            var j = i;
            while (j < line.length && /\s/.test(line[j])) j++;
            if (line.charCodeAt(j) !== 58) continue;
            var key = JSON.parse(token);
            if (Object.prototype.hasOwnProperty.call(keys, key)) return false;
            keys[key] = true;
            if (["utterance_id", "duration_ms", "current_chunk", "total_chunks", "fallback_chunks"].indexOf(key) < 0) continue;
            j++;
            while (j < line.length && /\s/.test(line[j])) j++;
            var end = j;
            while (end < line.length && !/\s/.test(line[end]) && line.charCodeAt(end) !== 44 && line.charCodeAt(end) !== 125) end++;
            var value = line.slice(j, end);
            if (value !== "null") {
                if (!/^(0|[1-9][0-9]*)$/.test(value)) return false;
                var max = key === "utterance_id" ? "18446744073709551615" : "4294967295";
                if (value.length > max.length || (value.length === max.length && value > max)) return false;
            }
            i = end;
        }
        return true;
    }

    function validEvent(e) {
        function uint(v, max) { return typeof v === "number" && isFinite(v) && v >= 0 && Math.floor(v) === v && v <= max; }
        function optional(v, predicate) { return v === null || predicate(v); }
        function str(v) { return typeof v === "string"; }
        function id(v) { return uint(v, 18446744073709551616); }
        function u32(v) { return uint(v, 4294967295); }
        function one(v, values) { return values.indexOf(v) !== -1; }
        if (!e || typeof e !== "object" || Array.isArray(e)) return false;
        var fields, valid = false;
        if (e.event === "state_snapshot" || e.event === "state_changed") {
            fields = ["event", "state", "mode", "utterance_id", "profile", "app_id", "sensitive", "output"];
            valid = one(e.state, ["IDLE", "LISTENING_PTT", "LISTENING_TOGGLE", "LISTENING_CMD_DRAFT", "LISTENING_CMD_CLIP", "TRANSCRIBING", "FORMATTING", "STAGING_DISPATCH", "TYPING_IN_PROGRESS", "COMMAND_COPIED"]) &&
                optional(e.mode, function(v) { return one(v, ["ptt", "toggle", "command_draft", "command_clip"]); }) && optional(e.utterance_id, id) && optional(e.profile, str) && optional(e.app_id, str) && typeof e.sensitive === "boolean" && str(e.output) &&
                !(e.sensitive && e.app_id !== null) && !(e.state === "IDLE" && (e.mode !== null || e.utterance_id !== null || e.profile !== null || e.app_id !== null));
        } else if (e.event === "audio_level") {
            fields = ["event", "utterance_id", "rms"]; valid = id(e.utterance_id) && typeof e.rms === "number" && isFinite(e.rms);
        } else if (e.event === "chunk_progress") {
            fields = ["event", "utterance_id", "current_chunk", "total_chunks"]; valid = id(e.utterance_id) && u32(e.current_chunk) && u32(e.total_chunks) && e.current_chunk > 0 && e.current_chunk <= e.total_chunks;
        } else if (e.event === "transient_notice") {
            fields = ["event", "code", "utterance_id", "duration_ms", "output"];
            var notice = typeof e.code === "string" && Object.prototype.hasOwnProperty.call(Spec.TRANSIENTS, e.code) ? Spec.TRANSIENTS[e.code] : null; valid = !!notice && optional(e.utterance_id, id) && e.duration_ms === notice.duration_ms && str(e.output);
        } else if (e.event === "transient_cleared") {
            fields = ["event", "code", "utterance_id"]; valid = typeof e.code === "string" && Object.prototype.hasOwnProperty.call(Spec.TRANSIENTS, e.code) && id(e.utterance_id);
        } else if (e.event === "utterance_completed") {
            fields = ["event", "utterance_id", "outcome", "destination", "fallback_used", "fallback_reason", "fallback_chunks", "total_chunks", "output", "duration_ms"];
            var outcome = typeof e.outcome === "string" && Object.prototype.hasOwnProperty.call(Spec.OUTCOMES, e.outcome) ? Spec.OUTCOMES[e.outcome] : null;
            var commandOnly = ["COMMAND_COPIED", "COMMAND_ABORTED_CLIPBOARD_CHANGED", "COMMAND_EMPTY_CLIPBOARD", "COMMAND_NON_TEXT_CLIPBOARD", "COMMAND_BLOCKED_SENSITIVE_CLIPBOARD", "COMMAND_TIMEOUT", "COMMAND_INVALID_OUTPUT", "SELECTION_TOO_LARGE", "PRIVACY_BLOCKED", "LLM_UNAVAILABLE", "NO_TARGET_WINDOW"];
            valid = !!outcome && optional(e.utterance_id, id) && ((e.outcome === "NO_TARGET_WINDOW") === (e.utterance_id === null)) && e.destination === outcome.destination && e.duration_ms === outcome.duration_ms && typeof e.fallback_used === "boolean" && optional(e.fallback_reason, function(v) { return one(v, ["timeout", "sentinel_error", "invalid_output", "truncated", "llm_unavailable"]); }) && u32(e.fallback_chunks) && u32(e.total_chunks) && e.total_chunks > 0 && e.fallback_chunks <= e.total_chunks && e.fallback_used === (e.fallback_chunks > 0) && e.fallback_used === (e.fallback_reason !== null) && !(one(e.outcome, commandOnly) && (e.fallback_used || e.total_chunks !== 1)) && str(e.output);
        } else return false;
        return valid && Object.keys(e).length === fields.length && fields.every(function(k) { return Object.prototype.hasOwnProperty.call(e, k); });
    }

    function clearActivity() {
        root.recoveryRefreshPending = true;
        root.cancelReads();
        root.model = Reducer.createInitialState();
        root.badge = Reducer.barBadge(root.model);
    }

    Timer {
        id: snapshotTimer
        interval: 5000
        onTriggered: {
            root.clearActivity();
            eventsSocket.connected = false;
        }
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
                root.recoveryRefreshPending = false;
                snapshotTimer.restart();
                root.refreshTelemetry();
            } else {
                snapshotTimer.stop();
                root.clearActivity();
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
        property int epoch: -1
        onExited: telemetryProcDeadline.stop()
        command: ["voldctl", "telemetry"]
        stdout: StdioCollector {
            onStreamFinished: {
                if (telemetryProc.epoch !== root.refreshEpoch) return;
                root.vramText = "CUDA RTX";
                try {
                    var parsed = JSON.parse(text);
                    if (parsed && parsed.data && parsed.data.gpu && typeof parsed.data.gpu.used_mib === "number" && isFinite(parsed.data.gpu.used_mib) && typeof parsed.data.gpu.total_mib === "number" && isFinite(parsed.data.gpu.total_mib)) {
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
