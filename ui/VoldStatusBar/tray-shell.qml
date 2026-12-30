import QtQuick
import QtQuick.Layouts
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
                } else if (e.event === "partial_transcript") {
            fields = ["event", "utterance_id", "segment_id", "text", "final_segment"]; valid = id(e.utterance_id) && u32(e.segment_id) && str(e.text) && e.text.length <= 8192 && typeof e.final_segment === "boolean";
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
        root.model = Reducer.createInitialState();
        root.badge = Reducer.barBadge(root.model);
    }

    Timer {
        interval: 100
        repeat: true
        running: root.model.active_notices.some(n => !!n.expires)
        onTriggered: root.model = Reducer.expireNotices(root.model, Spec, Date.now())
    }

    Timer {
        id: outcomeTimer
        onTriggered: { root.model = Reducer.dismissOutcome(root.model, Spec); root.badge = Reducer.barBadge(root.model); }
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
        onConnectedChanged: { if (connected) snapshotTimer.restart(); else { snapshotTimer.stop(); root.clearActivity(); } }
        parser: SplitParser {
            onRead: line => {
                if (!eventsSocket.connected) return;
                        try {
                    var parsed = JSON.parse(line);
            if (!root.validWire(line)) throw new Error("invalid wire integer");
            if (!root.validEvent(parsed)) throw new Error("invalid event");
            if (parsed.event === "state_snapshot" && typeof parsed.state === "string") snapshotTimer.stop();
                    var res = Reducer.applyEvent(root.model, parsed, [], Spec);
                    root.model = res.model;
            if (res.outcome_duration_ms > 0) {
                outcomeTimer.interval = res.outcome_duration_ms;
                outcomeTimer.restart();
            }
                    root.badge = Reducer.barBadge(root.model);
                } catch (err) { root.clearActivity(); eventsSocket.connected = false; }
            }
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

            RowLayout {
                id: pillRow
                anchors.centerIn: parent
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

        Loader {
            anchors.fill: parent
            active: dashWin.visible
            sourceComponent: Component { VoldDashboardContent {} }
        }
    }
}
