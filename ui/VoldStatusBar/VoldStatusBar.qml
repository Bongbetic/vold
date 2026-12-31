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
        if (!eventsSocket.connected) return;
        var parsed = null;
        try {
            parsed = JSON.parse(line);
            if (!root.validWire(line)) throw new Error("invalid wire integer");
            if (!root.validEvent(parsed)) throw new Error("invalid event");
            if (parsed.event === "state_snapshot" && typeof parsed.state === "string") snapshotTimer.stop();
        } catch (err) {
            root.clearActivity();
            eventsSocket.connected = false;
            return;
        }
        var res = Reducer.applyEvent(root.model, parsed, root.connectedOutputNames(), Spec);
        root.model = res.model;
        if (res.outcome_duration_ms !== null && res.outcome_duration_ms > 0) {
            outcomeTimer.interval = res.outcome_duration_ms;
            outcomeTimer.restart();
        }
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
        outcomeTimer.stop();
    }

    Timer {
        interval: 100
        repeat: true
        running: root.model.active_notices.some(n => !!n.expires)
        onTriggered: root.model = Reducer.expireNotices(root.model, Spec, Date.now())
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
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 2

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

                    // Live transcript (T6): transient, provisional, recording-only.
                    // Shown at full strength in the modal card with the
                    // Listening/Warming-up copy above it. Shows the newest
                    // three lines: maximumLineCount would keep the oldest.
                    Item {
                        id: liveClip
                        Layout.fillWidth: true
                        visible: (root.model.live_text || "").length > 0
                        clip: true
                        implicitWidth: liveText.implicitWidth
                        implicitHeight: liveText.lineCount > 0 ? Math.ceil(liveText.contentHeight / liveText.lineCount * Math.min(3, liveText.lineCount)) : 0

                        Text {
                            id: liveText
                            width: liveClip.width
                            anchors.bottom: parent.bottom
                            text: "live · " + (root.model.live_text || "")
                            color: Spec.TOKENS.textPrimary
                            font.family: Spec.TOKENS.fontSans
                            font.pixelSize: Math.round(Spec.TOKENS.fontSizePx * root.textScale)
                            wrapMode: Text.WordWrap
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: text.length > 0
                        text: root.model.detail
                        color: Spec.TRANSIENTS.COLD_WARMUP.accent
                        font.family: Spec.TOKENS.fontSans
                        font.pixelSize: Math.round(Spec.TOKENS.fontSizePx * root.textScale)
                        wrapMode: Text.WordWrap
                    }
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
                    readonly property var latest: root.model.active_notices[root.model.active_notices.length - 1]
                    visible: !root.model.outcome_view && (root.model.show_waveform || root.model.show_progress) && text.length > 0
                    Layout.maximumWidth: 96
                    text: latest && latest.code !== "COLD_WARMUP" ? latest.copy : root.model.profile || ""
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
