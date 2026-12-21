import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Quickshell
import Quickshell.Io
import "StatusSpec.js" as Spec
import "EventReducer.js" as Reducer

Rectangle {
    id: root

    color: "#1f1f1f"
    border.color: "#393939"
    border.width: 1

    property string socketPath: (Quickshell.env("XDG_RUNTIME_DIR") || "/tmp") + "/vold/events.sock"
    property string activeTab: "overview"
    property string selectedProfile: "code"
    property bool dirty: false
    property string toastText: ""
    property string toastColor: "#42be65"
    property var model: Reducer.createInitialState()
    property var badge: Reducer.barBadge(root.model)

    property var doctorChecks: []
    property bool doctorOnline: false
    property string dataControlName: "unknown"
    property string vramText: "—"
    property string gpuName: "NVIDIA CUDA"
    property string modelProfileText: "Parakeet TDT 0.6B + Qwen2.5 1.5B CUDA"
    property var outcomesList: []
    property var dictEntries: []
    property var snippetEntries: []
    property string dictFilter: ""
    property string snipFilter: ""
    property string dictError: ""
    property string snipError: ""
    property string keydTrigger: "rightalt"
    property bool reducedMotion: false

    // Live editable copy of ~/.config/vold/config.toml
    property var cfg: null
    property string cfgPath: "~/.config/vold/config.toml"
    property int cfgVersion: 0

    readonly property var navItems: [
        { id: "overview", label: "Overview" },
        { id: "hotkeys", label: "Hotkeys & Input" },
        { id: "dictionary", label: "Dictionary" },
        { id: "snippets", label: "Snippets" },
        { id: "profiles", label: "Profiles & Format" },
        { id: "pipeline", label: "Audio, LLM & Paste" },
        { id: "privacy", label: "Privacy & Launcher" }
    ]

    function showToast(msg, colorHex) {
        root.toastText = msg;
        root.toastColor = colorHex || "#42be65";
        toastTimer.restart();
    }

    function markDirty() {
        root.dirty = true;
    }

    function splitCsv(s) {
        return String(s || "")
            .split(",")
            .map(function(x) { return x.trim(); })
            .filter(function(x) { return x.length > 0; });
    }

    function joinCsv(arr) {
        return Array.isArray(arr) ? arr.join(", ") : "";
    }

    function cloneObj(o) {
        return JSON.parse(JSON.stringify(o || {}));
    }

    function refreshAll() {
        root.startRead(doctorProc, doctorProcDeadline);
        root.startRead(telemetryProc, telemetryProcDeadline);
        root.startRead(outcomesProc, outcomesProcDeadline);
        root.startRead(dictListProc, dictListProcDeadline);
        root.startRead(snipListProc, snipListProcDeadline);
        if (!root.dirty) root.startRead(cfgGetProc, cfgGetProcDeadline);
    }

    function saveConfig() {
        if (!root.cfg) return;
        cfgSetProc.command = [
            "sh", "-c",
            "printf '%s' \"$1\" | voldctl config set --stdin",
            "sh", JSON.stringify(root.cfg)
        ];
        cfgSetProc.running = true;
    }

    function revertConfig() {
        root.dirty = false;
        root.startRead(cfgGetProc, cfgGetProcDeadline);
        showToast("Reverted unsaved changes", "#f1c21b");
    }

    function restartService() {
        Quickshell.execDetached(["sv", "restart", Quickshell.env("HOME") + "/.local/service/vold"]);
        showToast("Restarting vold service…", "#33b1ff");
        delayedRefresh.restart();
    }

    function addDictEntry(spoken, canonical, ci) {
        var s = String(spoken || "").trim();
        var c = String(canonical || "").trim();
        if (s.length === 0 || c.length === 0) {
            root.dictError = "Both spoken phrase and canonical text are required.";
            return false;
        }
        root.dictError = "";
        var args = ci
            ? ["voldctl", "dict", "add", s, c]
            : ["voldctl", "dict", "add", "--exact", s, c];
        dictMutProc.command = args;
        dictMutProc.running = true;
        return true;
    }

    function removeDictEntry(spoken) {
        dictMutProc.command = ["voldctl", "dict", "remove", spoken];
        dictMutProc.running = true;
    }

    function addSnippetEntry(trigger, body) {
        var t = String(trigger || "").trim();
        var b = String(body || "");
        if (t.length === 0 || b.trim().length === 0) {
            root.snipError = "Both trigger phrase and literal body are required.";
            return false;
        }
        root.snipError = "";
        snipMutProc.command = ["voldctl", "snippet", "add", t, b];
        snipMutProc.running = true;
        return true;
    }

    function toggleSnippetEntry(trigger, enabled) {
        snipMutProc.command = ["voldctl", "snippet", enabled ? "enable" : "disable", trigger];
        snipMutProc.running = true;
    }

    function removeSnippetEntry(trigger) {
        snipMutProc.command = ["voldctl", "snippet", "remove", trigger];
        snipMutProc.running = true;
    }

    function hasLauncherAllowlist() {
        if (!root.cfg || !root.cfg.privacy || !Array.isArray(root.cfg.privacy.layer_allow_namespaces)) {
            return false;
        }
        var ns = root.cfg.privacy.layer_allow_namespaces;
        return ns.indexOf("dms:launcher") !== -1 || ns.indexOf("dms:spotlight") !== -1;
    }

    function setLauncherAllowlist(enabled) {
        if (!root.cfg) return;
        var next = cloneObj(root.cfg);
        var cur = Array.isArray(next.privacy.layer_allow_namespaces)
            ? next.privacy.layer_allow_namespaces.filter(function(x) { return x !== "dms:launcher" && x !== "dms:spotlight"; })
            : [];
        if (enabled) {
            cur.push("dms:launcher");
            cur.push("dms:spotlight");
        }
        next.privacy.layer_allow_namespaces = cur;
        root.cfg = next;
        root.cfgVersion++;
        root.markDirty();
    }

    function updateCfg(mutator) {
        if (!root.cfg) return;
        var next = cloneObj(root.cfg);
        mutator(next);
        root.cfg = next;
        root.cfgVersion++;
        root.markDirty();
    }

    Component.onCompleted: refreshAll()

    Timer { id: toastTimer; interval: 2800; onTriggered: root.toastText = "" }
    Timer { id: delayedRefresh; interval: 1800; onTriggered: root.refreshAll() }
    Timer { id: pollTimer; interval: 6000; running: true; repeat: true; onTriggered: {
        root.startRead(telemetryProc, telemetryProcDeadline);
        root.startRead(outcomesProc, outcomesProcDeadline);
    }}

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
        doctorProcDeadline.stop();
        if (doctorProc.running) doctorProc.running = false;
        telemetryProcDeadline.stop();
        if (telemetryProc.running) telemetryProc.running = false;
        outcomesProcDeadline.stop();
        if (outcomesProc.running) outcomesProc.running = false;
        dictListProcDeadline.stop();
        if (dictListProc.running) dictListProc.running = false;
        snipListProcDeadline.stop();
        if (snipListProc.running) snipListProc.running = false;
        cfgGetProcDeadline.stop();
        if (cfgGetProc.running) cfgGetProc.running = false;
        root.doctorOnline = false;
        root.doctorChecks = [];
        root.dataControlName = "unknown";
        root.vramText = "—";
        root.gpuName = "NVIDIA CUDA";
        root.modelProfileText = "Parakeet TDT 0.6B + Qwen2.5 1.5B CUDA";
        root.outcomesList = [];
        root.dictEntries = [];
        root.snippetEntries = [];
    }

    Timer {
        id: doctorProcDeadline
        interval: 5000
        onTriggered: { root.doctorOnline = false; root.doctorChecks = []; root.dataControlName = "unknown"; doctorProc.epoch = -1; if (doctorProc.running) doctorProc.running = false; }
    }
    Timer {
        id: telemetryProcDeadline
        interval: 5000
        onTriggered: { root.vramText = "—"; root.gpuName = "NVIDIA CUDA"; root.modelProfileText = "Parakeet TDT 0.6B + Qwen2.5 1.5B CUDA"; telemetryProc.epoch = -1; if (telemetryProc.running) telemetryProc.running = false; }
    }
    Timer {
        id: outcomesProcDeadline
        interval: 5000
        onTriggered: { root.outcomesList = []; outcomesProc.epoch = -1; if (outcomesProc.running) outcomesProc.running = false; }
    }
    Timer {
        id: dictListProcDeadline
        interval: 5000
        onTriggered: { root.dictEntries = []; dictListProc.epoch = -1; if (dictListProc.running) dictListProc.running = false; }
    }
    Timer {
        id: snipListProcDeadline
        interval: 5000
        onTriggered: { root.snippetEntries = []; snipListProc.epoch = -1; if (snipListProc.running) snipListProc.running = false; }
    }
    Timer {
        id: cfgGetProcDeadline
        interval: 5000
        onTriggered: { if (!root.dirty) { root.cfg = null; root.cfgPath = "~/.config/vold/config.toml"; root.reducedMotion = false; } cfgGetProc.epoch = -1; if (cfgGetProc.running) cfgGetProc.running = false; }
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
            onRead: line => {
                if (!eventsSocket.connected) return;
                        try {
                    var parsed = JSON.parse(line);
            if (!root.validWire(line)) throw new Error("invalid wire integer");
            if (!root.validEvent(parsed)) throw new Error("invalid event");
            if (parsed.event === "state_snapshot" && typeof parsed.state === "string") { snapshotTimer.stop(); if (root.recoveryRefreshPending) { root.recoveryRefreshPending = false; root.refreshAll(); } }
                    var res = Reducer.applyEvent(root.model, parsed, [], Spec);
                    root.model = res.model;
                    root.badge = Reducer.barBadge(root.model);
                } catch (err) { root.clearActivity(); eventsSocket.connected = false; }
            }
        }
        onConnectedChanged: {
            if (connected) { root.recoveryRefreshPending = false; snapshotTimer.restart(); root.refreshAll(); }
            else { snapshotTimer.stop(); root.clearActivity(); }
        }
    }

    Timer {
        id: reconnectTimer
        interval: 1500
        repeat: true
        running: !eventsSocket.connected
        onTriggered: { if (!eventsSocket.connected) eventsSocket.connected = true; }
    }

    Timer {
        id: waveTimer
        interval: 60
        repeat: true
        running: !root.reducedMotion && root.activeTab === "overview" && root.model.show_waveform
        property real phase: 0
        onTriggered: phase += 0.35
    }

    Process {
        id: doctorProc
        property int epoch: -1
        onExited: doctorProcDeadline.stop()
        command: ["voldctl", "doctor", "--json"]
        stdout: StdioCollector {
            onStreamFinished: {
                if (doctorProc.epoch !== root.refreshEpoch) return;
                root.doctorOnline = false; root.doctorChecks = []; root.dataControlName = "unknown";
                try {
                    var d = JSON.parse(text);
                    root.doctorChecks = Array.isArray(d.checks) ? d.checks : [];
                    root.doctorOnline = d.daemon_online === true;
                    root.dataControlName = d.data_control || "unknown";
                } catch (err) {}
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
                root.vramText = "—"; root.gpuName = "NVIDIA CUDA"; root.modelProfileText = "Parakeet TDT 0.6B + Qwen2.5 1.5B CUDA";
                try {
                    var p = JSON.parse(text);
                    if (p && p.data) {
                        var d = p.data;
                        root.modelProfileText = d.model_profile || root.modelProfileText;
                        if (d.gpu && typeof d.gpu.used_mib === "number" && isFinite(d.gpu.used_mib) && typeof d.gpu.total_mib === "number" && isFinite(d.gpu.total_mib)) {
                            root.gpuName = d.gpu.name || "NVIDIA CUDA";
                            root.vramText = (d.gpu.used_mib / 1024.0).toFixed(1) + " / " + (d.gpu.total_mib / 1024.0).toFixed(1) + " GiB";
                        }
                    }
                } catch (err) {}
            }
        }
    }

    Process {
        id: outcomesProc
        property int epoch: -1
        onExited: outcomesProcDeadline.stop()
        command: ["voldctl", "outcomes", "list", "--limit", "12"]
        stdout: StdioCollector {
            onStreamFinished: {
                if (outcomesProc.epoch !== root.refreshEpoch) return;
                root.outcomesList = [];
                try {
                    var p = JSON.parse(text);
                    if (p && p.data && Array.isArray(p.data.entries)) {
                        root.outcomesList = p.data.entries;
                    }
                } catch (err) {}
            }
        }
    }

    Process {
        id: dictListProc
        property int epoch: -1
        onExited: dictListProcDeadline.stop()
        command: ["voldctl", "dict", "list"]
        stdout: StdioCollector {
            onStreamFinished: {
                if (dictListProc.epoch !== root.refreshEpoch) return;
                root.dictEntries = [];
                try {
                    var p = JSON.parse(text);
                    if (p && p.data && Array.isArray(p.data.entries)) {
                        root.dictEntries = p.data.entries;
                    }
                } catch (err) {}
            }
        }
    }

    Process {
        id: snipListProc
        property int epoch: -1
        onExited: snipListProcDeadline.stop()
        command: ["voldctl", "snippet", "list"]
        stdout: StdioCollector {
            onStreamFinished: {
                if (snipListProc.epoch !== root.refreshEpoch) return;
                root.snippetEntries = [];
                try {
                    var p = JSON.parse(text);
                    if (p && p.data && Array.isArray(p.data.entries)) {
                        root.snippetEntries = p.data.entries;
                    }
                } catch (err) {}
            }
        }
    }

    Process {
        id: cfgGetProc
        property int epoch: -1
        onExited: cfgGetProcDeadline.stop()
        command: ["voldctl", "config", "get"]
        stdout: StdioCollector {
            onStreamFinished: {
                if (cfgGetProc.epoch !== root.refreshEpoch || root.dirty) return;
                if (!root.dirty) { root.cfg = null; root.cfgPath = "~/.config/vold/config.toml"; root.reducedMotion = false; }
                try {
                    var p = JSON.parse(text);
                    if (p && p.data && p.data.config && typeof p.data.config === "object" && !Array.isArray(p.data.config)) {
                        root.cfg = p.data.config;
                        root.cfgPath = p.data.path || "~/.config/vold/config.toml";
                        root.reducedMotion = Boolean(root.cfg.ui && root.cfg.ui.reduced_motion);
                        root.cfgVersion++;
                    }
                } catch (err) {}
            }
        }
    }

    Process {
        id: cfgSetProc
        stdout: StdioCollector {
            onStreamFinished: {
                try {
                    var p = JSON.parse(text);
                    if (p && p.ok) {
                        root.dirty = false;
                        root.showToast("Saved (0600) & restarting vold…", "#42be65");
                        root.restartService();
                    } else {
                        root.showToast((p && p.message) ? p.message : "Config save failed", "#fa4d56");
                    }
                } catch (err) {
                    root.showToast("Config save failed", "#fa4d56");
                }
            }
        }
    }

    Process {
        id: dictMutProc
        onExited: (code) => {
            if (code === 0) {
                root.showToast("Dictionary updated", "#42be65");
            } else {
                root.dictError = "Dictionary operation failed (exit " + code + ")";
            }
            root.startRead(dictListProc, dictListProcDeadline);
        }
    }

    Process {
        id: snipMutProc
        onExited: (code) => {
            if (code === 0) {
                root.showToast("Snippets updated", "#42be65");
            } else {
                root.snipError = "Snippet operation failed (exit " + code + ")";
            }
            root.startRead(snipListProc, snipListProcDeadline);
        }
    }

    component CarbonButton: Rectangle {
        property string label: ""
        property bool primary: false
        property bool danger: false
        property bool activeState: false
        signal clicked()
        implicitWidth: btnTxt.implicitWidth + 20
        implicitHeight: 30
        color: primary ? "#0f62fe" : (activeState ? "#2f2f2f" : "#262626")
        border.color: primary ? "#0f62fe" : (danger ? "#fa4d56" : (activeState ? "#4589ff" : "#393939"))
        border.width: 1
        Text {
            id: btnTxt
            anchors.centerIn: parent
            text: parent.label
            color: parent.danger ? "#ff8389" : "#f4f4f4"
            font.family: Spec.TOKENS.fontSans
            font.pixelSize: 12
            font.weight: parent.primary ? Font.Medium : Font.Normal
        }
        MouseArea {
            anchors.fill: parent
            cursorShape: Qt.PointingHandCursor
            onClicked: parent.clicked()
        }
    }

    component CarbonInput: TextField {
        color: "#f4f4f4"
        placeholderTextColor: "#8d8d8d"
        font.family: Spec.TOKENS.fontMono
        font.pixelSize: 12
        background: Rectangle {
            color: "#161616"
            border.color: parent.activeFocus ? "#4589ff" : "#525252"
            border.width: 1
        }
    }

    RowLayout {
        anchors.fill: parent
        spacing: 0

        // Left navigation rail (210px)
        Rectangle {
            Layout.preferredWidth: 210
            Layout.fillHeight: true
            color: "#191919"
            border.color: "#393939"
            border.width: 0

            Rectangle {
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                width: 1
                color: "#393939"
            }

            ColumnLayout {
                anchors.fill: parent
                anchors.topMargin: 14
                spacing: 2

                RowLayout {
                    Layout.fillWidth: true
                    Layout.leftMargin: 16
                    Layout.rightMargin: 16
                    Layout.bottomMargin: 12
                    spacing: 10
                    Image {
                        source: Qt.resolvedUrl("assets/vold-symbol.svg")
                        Layout.preferredWidth: 28
                        Layout.preferredHeight: 28
                        sourceSize: Qt.size(56, 56)
                        smooth: true
                        Layout.alignment: Qt.AlignVCenter
                    }
                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 2
                        Text {
                            text: "V.O.L.D. v1.1.3"
                            color: "#f4f4f4"
                            font.family: Spec.TOKENS.fontSans
                            font.pixelSize: 14
                            font.weight: Font.Bold
                            Layout.fillWidth: true
                            elide: Text.ElideRight
                        }
                        Text {
                            text: "Void Oriented Linux Dictation"
                            color: "#8d8d8d"
                            font.family: Spec.TOKENS.fontMono
                            font.pixelSize: 10
                            Layout.fillWidth: true
                            elide: Text.ElideRight
                        }
                    }
                }

                Rectangle { Layout.fillWidth: true; height: 1; color: "#393939"; Layout.bottomMargin: 6 }

                Repeater {
                    model: root.navItems
                    delegate: Rectangle {
                        Layout.fillWidth: true
                        height: 36
                        color: root.activeTab === modelData.id ? "#262626" : "transparent"

                        Rectangle {
                            anchors.left: parent.left
                            anchors.top: parent.top
                            anchors.bottom: parent.bottom
                            width: 3
                            color: root.activeTab === modelData.id ? "#4589ff" : "transparent"
                        }

                        RowLayout {
                            anchors.fill: parent
                            anchors.leftMargin: 16
                            anchors.rightMargin: 14
                            Text {
                                text: modelData.label
                                color: root.activeTab === modelData.id ? "#f4f4f4" : "#c6c6c6"
                                font.family: Spec.TOKENS.fontSans
                                font.pixelSize: 12
                                font.weight: root.activeTab === modelData.id ? Font.Medium : Font.Normal
                                Layout.fillWidth: true
                            }
                            Text {
                                text: modelData.id === "dictionary" ? String(root.dictEntries.length)
                                    : (modelData.id === "snippets" ? String(root.snippetEntries.length)
                                    : (modelData.id === "overview" ? (root.doctorChecks.filter(c => c.ok).length + "/" + root.doctorChecks.length) : ""))
                                color: "#8d8d8d"
                                font.family: Spec.TOKENS.fontMono
                                font.pixelSize: 11
                            }
                        }

                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: root.activeTab = modelData.id
                        }
                    }
                }

                Item { Layout.fillHeight: true }

                Rectangle {
                    Layout.fillWidth: true
                    Layout.margins: 12
                    height: 32
                    color: "#262626"
                    border.color: root.badge.dotColor
                    border.width: 1
                    RowLayout {
                        anchors.centerIn: parent
                        spacing: 6
                        Rectangle { Layout.preferredWidth: 8; Layout.preferredHeight: 8; radius: 4; color: root.badge.dotColor; Layout.alignment: Qt.AlignVCenter }
                        Text { text: root.badge.label; color: "#f4f4f4"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 11; Layout.alignment: Qt.AlignVCenter }
                    }
                }

                Rectangle { Layout.fillWidth: true; height: 1; color: "#393939" }

                Column {
                    Layout.fillWidth: true
                    Layout.leftMargin: 16
                    Layout.rightMargin: 16
                    Layout.topMargin: 8
                    Layout.bottomMargin: 12
                    spacing: 4
                    Text {
                        text: "Built by"
                        color: "#8d8d8d"
                        font.family: Spec.TOKENS.fontSans
                        font.pixelSize: 10
                    }
                    Image {
                        source: Qt.resolvedUrl("assets/wordmark-dark.png")
                        height: 16
                        fillMode: Image.PreserveAspectFit
                        smooth: true
                        opacity: 0.85
                    }
                }
            }
        }

        // Main pane
        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 0

            // Header
            Rectangle {
                Layout.fillWidth: true
                height: 58
                color: "#262626"

                Rectangle {
                    anchors.left: parent.left; anchors.right: parent.right; anchors.bottom: parent.bottom
                    height: 1; color: "#393939"
                }

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 20
                    anchors.rightMargin: 20
                    spacing: 10

                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 2
                        Text {
                            text: (root.navItems.find(x => x.id === root.activeTab) || { label: "Overview" }).label
                            color: "#f4f4f4"
                            font.family: Spec.TOKENS.fontSans
                            font.pixelSize: 16
                            font.weight: Font.DemiBold
                            Layout.fillWidth: true
                            elide: Text.ElideRight
                        }
                        Text {
                            text: root.activeTab === "overview" ? "Live daemon health, GPU VRAM, RMS input monitor & redacted outcomes"
                                : root.activeTab === "hotkeys" ? "Push-to-talk key, device match, generated keyd & Niri snippets"
                                : root.activeTab === "dictionary" ? "Custom spoken-to-canonical replacements via daemon SQLite IPC"
                                : root.activeTab === "snippets" ? "Exact literal expansions triggered by voice (bypass LLM rewrite)"
                                : root.activeTab === "profiles" ? "Per-application formatting rules & title regex matching"
                                : root.activeTab === "pipeline" ? "CUDA hardware, VAD threshold, Qwen LLM & clipboard delivery"
                                : "Privacy latches (R3), DMS launcher dictation allowlist & reduced motion"
                            color: "#c6c6c6"
                            font.family: Spec.TOKENS.fontSans
                            font.pixelSize: 11
                            Layout.fillWidth: true
                            elide: Text.ElideRight
                        }
                    }

                    Rectangle {
                        visible: root.toastText.length > 0
                        color: "#161616"
                        border.color: root.toastColor
                        border.width: 1
                        implicitWidth: toastLbl.implicitWidth + 16
                        implicitHeight: 26
                        Text {
                            id: toastLbl
                            anchors.centerIn: parent
                            text: root.toastText
                            color: root.toastColor
                            font.family: Spec.TOKENS.fontMono
                            font.pixelSize: 11
                        }
                    }

                    CarbonButton { label: "Run Doctor"; onClicked: { root.refreshAll(); root.showToast("Doctor refreshed", "#42be65"); } }
                    CarbonButton { label: "Restart Daemon"; onClicked: root.restartService() }
                }
            }

            // Scrollable tab content
            ScrollView {
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                contentWidth: availableWidth

                Item {
                    width: parent.width
                    implicitHeight: contentCol.implicitHeight + 32

                    ColumnLayout {
                        id: contentCol
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.leftMargin: 20
                        anchors.rightMargin: 20
                        anchors.topMargin: 16
                        spacing: 14

                    // --- TAB 1: OVERVIEW ---
                    ColumnLayout {
                        visible: root.activeTab === "overview"
                        Layout.fillWidth: true
                        spacing: 14

                        GridLayout {
                            Layout.fillWidth: true
                            columns: root.width < 880 ? 2 : 4
                            columnSpacing: 10
                            rowSpacing: 10

                            Repeater {
                                model: [
                                    { label: "DAEMON", value: root.doctorOnline ? "ONLINE" : "OFFLINE", sub: "runsv · /usr/bin/vold", accent: root.doctorOnline ? "#42be65" : "#fa4d56" },
                                    { label: "GPU VRAM", value: root.vramText, sub: root.gpuName, accent: "#4589ff" },
                                    { label: "MODELS", value: "39/39", sub: "Parakeet + Qwen 1.5B", accent: "#a56eff" },
                                    { label: "AUDIO RMS", value: root.model.rms.toFixed(2), sub: "live events.sock stream", accent: "#4589ff" }
                                ]
                                delegate: Rectangle {
                                    Layout.fillWidth: true
                                    height: 82
                                    color: "#262626"
                                    border.color: "#393939"
                                    border.width: 1
                                    clip: true
                                    Rectangle { anchors.left: parent.left; anchors.top: parent.top; anchors.bottom: parent.bottom; width: 3; color: modelData.accent }
                                    ColumnLayout {
                                        anchors.fill: parent
                                        anchors.leftMargin: 14
                                        anchors.rightMargin: 12
                                        anchors.topMargin: 12
                                        anchors.bottomMargin: 12
                                        spacing: 4
                                        Text { text: modelData.label; color: "#8d8d8d"; font.pixelSize: 10; font.family: Spec.TOKENS.fontSans; Layout.fillWidth: true; elide: Text.ElideRight }
                                        Text { text: modelData.value; color: "#f4f4f4"; font.pixelSize: 18; font.weight: Font.Bold; font.family: Spec.TOKENS.fontMono; Layout.fillWidth: true; elide: Text.ElideRight }
                                        Text { text: modelData.sub; color: "#c6c6c6"; font.pixelSize: 11; font.family: Spec.TOKENS.fontMono; Layout.fillWidth: true; elide: Text.ElideRight }
                                    }
                                }
                            }
                        }

                        // Live 18-bar waveform monitor
                        Rectangle {
                            Layout.fillWidth: true
                            height: 84
                            color: "#262626"
                            border.color: "#393939"
                            border.width: 1
                            Rectangle { anchors.left: parent.left; anchors.top: parent.top; anchors.bottom: parent.bottom; width: 3; color: "#4589ff" }

                            ColumnLayout {
                                anchors.fill: parent
                                anchors.leftMargin: 16
                                anchors.rightMargin: 16
                                anchors.topMargin: 10
                                anchors.bottomMargin: 10
                                RowLayout {
                                    Layout.fillWidth: true
                                    Text { text: "Live Input Waveform Monitor"; color: "#f4f4f4"; font.weight: Font.DemiBold; font.pixelSize: 12; Layout.fillWidth: true }
                                    Text { text: "audio_level · 30 Hz"; color: "#4589ff"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 11 }
                                }
                                RowLayout {
                                    Layout.fillWidth: true
                                    Layout.preferredHeight: 30
                                    spacing: 4
                                    Repeater {
                                        model: 18
                                        Rectangle {
                                            Layout.preferredWidth: 8
                                            Layout.preferredHeight: Math.max(4, Math.min(28, Math.round(4 + (root.model.rms * 24) * (0.55 + 0.45 * Math.abs(Math.sin(waveTimer.phase + index * 0.65))))))
                                            color: "#4589ff"
                                            Layout.alignment: Qt.AlignVCenter
                                        }
                                    }
                                    Item { Layout.fillWidth: true }
                                }
                            }
                        }

                        GridLayout {
                            Layout.fillWidth: true
                            columns: root.width < 920 ? 1 : 2
                            columnSpacing: 12
                            rowSpacing: 12

                            Rectangle {
                                Layout.fillWidth: true
                                Layout.minimumHeight: 200
                                Layout.alignment: Qt.AlignTop
                                implicitHeight: Math.max(200, docCol.implicitHeight + 28)
                                clip: true
                                color: "#262626"
                                border.color: "#393939"
                                border.width: 1
                                ColumnLayout {
                                    id: docCol
                                    anchors.left: parent.left
                                    anchors.right: parent.right
                                    anchors.top: parent.top
                                    anchors.margins: 14
                                    spacing: 6
                                    Text { text: "DOCTOR HEALTH MATRIX"; color: "#8d8d8d"; font.pixelSize: 11; Layout.fillWidth: true; elide: Text.ElideRight }
                                    Repeater {
                                        model: root.doctorChecks
                                        delegate: RowLayout {
                                            Layout.fillWidth: true
                                            Text { text: modelData.name + " (" + modelData.detail + ")"; color: "#f4f4f4"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 11; Layout.fillWidth: true; elide: Text.ElideRight }
                                            Text { text: modelData.ok ? "OK" : "FAIL"; color: modelData.ok ? "#42be65" : "#fa4d56"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 11 }
                                        }
                                    }
                                }
                            }

                            Rectangle {
                                Layout.fillWidth: true
                                Layout.minimumHeight: 200
                                Layout.alignment: Qt.AlignTop
                                implicitHeight: Math.max(200, outCol.implicitHeight + 28)
                                clip: true
                                color: "#262626"
                                border.color: "#393939"
                                border.width: 1
                                ColumnLayout {
                                    id: outCol
                                    anchors.left: parent.left
                                    anchors.right: parent.right
                                    anchors.top: parent.top
                                    anchors.margins: 14
                                    spacing: 6
                                    Text { text: "RECENT OUTCOMES (REDACTED · R4)"; color: "#8d8d8d"; font.pixelSize: 11; Layout.fillWidth: true; elide: Text.ElideRight }
                                    Text {
                                        visible: root.outcomesList.length === 0
                                        text: "No recent utterances recorded in this daemon session."
                                        color: "#8d8d8d"
                                        font.pixelSize: 12
                                        Layout.fillWidth: true
                                        wrapMode: Text.WordWrap
                                    }
                                    Repeater {
                                        model: root.outcomesList
                                        delegate: RowLayout {
                                            Layout.fillWidth: true
                                            Text { text: "#" + (modelData.utterance_id || "—"); color: "#c6c6c6"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 11; Layout.preferredWidth: 40 }
                                            Text { text: String(modelData.mode || "—"); color: "#c6c6c6"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 11; Layout.preferredWidth: 72; elide: Text.ElideRight }
                                            Text { text: String(modelData.outcome || "—"); color: modelData.outcome === "PASTE_DISPATCHED" ? "#42be65" : "#f1c21b"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 11; Layout.fillWidth: true; elide: Text.ElideRight }
                                            Text { text: modelData.latency_ms !== null && modelData.latency_ms !== undefined ? (modelData.latency_ms + " ms") : "—"; color: "#8d8d8d"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 11 }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // --- TAB 2: HOTKEYS & INPUT ---
                    GridLayout {
                        visible: root.activeTab === "hotkeys" && root.cfg !== null
                        Layout.fillWidth: true
                        columns: root.width < 920 ? 1 : 2
                        columnSpacing: 12
                        rowSpacing: 12
                        Rectangle {
                            Layout.fillWidth: true
                            implicitHeight: hkCol.implicitHeight + 28
                            color: "#262626"; border.color: "#393939"; border.width: 1
                            ColumnLayout {
                                id: hkCol
                                anchors.fill: parent; anchors.margins: 14; spacing: 10
                                Text { text: "PTT KEY (evdev)"; color: "#8d8d8d"; font.pixelSize: 10 }
                                CarbonInput {
                                    Layout.fillWidth: true
                                    text: root.cfg ? root.cfg.general.ptt_key : ""
                                    onTextEdited: root.updateCfg(c => { c.general.ptt_key = text; })
                                }
                                Text { text: "PTT DEVICE MATCH"; color: "#8d8d8d"; font.pixelSize: 10 }
                                CarbonInput {
                                    Layout.fillWidth: true
                                    text: root.cfg ? root.cfg.general.ptt_device_match : ""
                                    onTextEdited: root.updateCfg(c => { c.general.ptt_device_match = text; })
                                }
                                Text { text: "MAX UTTERANCE (sec) / IDLE UNLOAD (sec)"; color: "#8d8d8d"; font.pixelSize: 10 }
                                RowLayout {
                                    Layout.fillWidth: true; spacing: 8
                                    CarbonInput {
                                        Layout.fillWidth: true
                                        text: root.cfg ? String(root.cfg.general.max_utterance_sec) : "120"
                                        onTextEdited: { var n = parseInt(text); if (isFinite(n)) root.updateCfg(c => { c.general.max_utterance_sec = n; }); }
                                    }
                                    CarbonInput {
                                        Layout.fillWidth: true
                                        text: root.cfg ? String(root.cfg.general.idle_unload_sec) : "600"
                                        onTextEdited: { var n = parseInt(text); if (isFinite(n)) root.updateCfg(c => { c.general.idle_unload_sec = n; }); }
                                    }
                                }
                                Text { text: "KEYD TRIGGER PREVIEW"; color: "#8d8d8d"; font.pixelSize: 10 }
                                Flow {
                                    Layout.fillWidth: true
                                    spacing: 6
                                    Repeater {
                                        model: ["rightalt", "capslock", "rightcontrol", "f13"]
                                        CarbonButton { label: modelData; activeState: root.keydTrigger === modelData; onClicked: root.keydTrigger = modelData }
                                    }
                                }
                            }
                        }
                        Rectangle {
                            Layout.fillWidth: true
                            implicitHeight: snipCol.implicitHeight + 28
                            color: "#262626"; border.color: "#393939"; border.width: 1
                            ColumnLayout {
                                id: snipCol
                                anchors.fill: parent; anchors.margins: 14; spacing: 8
                                Text { text: "GENERATED /etc/keyd/default.conf (READ-ONLY)"; color: "#8d8d8d"; font.pixelSize: 10 }
                                Rectangle {
                                    Layout.fillWidth: true; implicitHeight: kdTxt.implicitHeight + 16; color: "#111"; border.color: "#393939"; border.width: 1; clip: true
                                    Text {
                                        id: kdTxt; anchors.left: parent.left; anchors.right: parent.right; anchors.top: parent.top; anchors.margins: 8
                                        text: "[ids]\n*\n\n[main]\n" + root.keydTrigger + " = f13"
                                        color: "#d6e4ff"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 11; wrapMode: Text.WrapAnywhere
                                    }
                                }
                                Text { text: "Apply keyd changes with: sudo sv restart keyd"; color: "#c6c6c6"; font.pixelSize: 11; font.family: Spec.TOKENS.fontMono; Layout.fillWidth: true; wrapMode: Text.WordWrap }
                                Text { text: "NIRI BINDS (~/.config/niri/vold.kdl)"; color: "#8d8d8d"; font.pixelSize: 10 }
                                Rectangle {
                                    Layout.fillWidth: true; implicitHeight: nrTxt.implicitHeight + 16; color: "#111"; border.color: "#393939"; border.width: 1; clip: true
                                    Text {
                                        id: nrTxt; anchors.left: parent.left; anchors.right: parent.right; anchors.top: parent.top; anchors.margins: 8
                                        text: "Mod+Shift+V { spawn \"voldctl\" \"toggle\"; }\nMod+Alt+V   { spawn \"voldctl\" \"command\" \"--draft\"; }\nMod+Alt+C   { spawn \"voldctl\" \"command\" \"--from-clipboard\"; }\nMod+Escape  { spawn \"voldctl\" \"cancel\"; }"
                                        color: "#d6e4ff"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 11; wrapMode: Text.WrapAnywhere
                                    }
                                }
                            }
                        }
                    }

                    // --- TAB 3: DICTIONARY ---
                    ColumnLayout {
                        visible: root.activeTab === "dictionary"
                        Layout.fillWidth: true
                        spacing: 12
                        Rectangle {
                            visible: root.dictError.length > 0
                            Layout.fillWidth: true; implicitHeight: dictErrTxt.implicitHeight + 16; color: "#2d1618"; border.color: "#fa4d56"; border.width: 1
                            Text { id: dictErrTxt; anchors.left: parent.left; anchors.right: parent.right; anchors.top: parent.top; anchors.margins: 8; text: root.dictError; color: "#ff8389"; font.pixelSize: 12; wrapMode: Text.WordWrap }
                        }
                        Rectangle {
                            Layout.fillWidth: true; implicitHeight: dAddCol.implicitHeight + 24; color: "#262626"; border.color: "#393939"; border.width: 1
                            ColumnLayout {
                                id: dAddCol; anchors.fill: parent; anchors.margins: 12; spacing: 8
                                RowLayout {
                                    Layout.fillWidth: true; spacing: 8
                                    CarbonInput { id: dictSpokenIn; Layout.fillWidth: true; placeholderText: "Spoken phrase (e.g. kuber netes)" }
                                    CarbonInput { id: dictCanonIn; Layout.fillWidth: true; placeholderText: "Canonical text (e.g. Kubernetes)" }
                                    CarbonButton {
                                        label: "+ Add Entry"; primary: true
                                        onClicked: {
                                            if (root.addDictEntry(dictSpokenIn.text, dictCanonIn.text, dictCiChk.checked)) {
                                                dictSpokenIn.text = ""; dictCanonIn.text = "";
                                            }
                                        }
                                    }
                                }
                                CheckBox { id: dictCiChk; Layout.fillWidth: true; checked: true; text: "Case-insensitive match"; contentItem: Text { text: parent.text; color: "#c6c6c6"; font.pixelSize: 12; leftPadding: parent.indicator.width + 6; verticalAlignment: Text.AlignVCenter; wrapMode: Text.WordWrap } }
                            }
                        }
                        Rectangle {
                            Layout.fillWidth: true; implicitHeight: dListCol.implicitHeight + 24; color: "#262626"; border.color: "#393939"; border.width: 1
                            ColumnLayout {
                                id: dListCol; anchors.fill: parent; anchors.margins: 12; spacing: 8
                                CarbonInput { Layout.fillWidth: true; Layout.maximumWidth: 280; placeholderText: "Filter dictionary…"; onTextChanged: root.dictFilter = text.toLowerCase() }
                                Text {
                                    visible: root.dictEntries.length === 0
                                    text: "No dictionary entries yet. Add a spoken phrase above."
                                    color: "#8d8d8d"; font.pixelSize: 12
                                }
                                Repeater {
                                    model: root.dictEntries.filter(function(e) {
                                        return root.dictFilter.length === 0 ||
                                            String(e.spoken_norm || "").toLowerCase().indexOf(root.dictFilter) !== -1 ||
                                            String(e.canonical || "").toLowerCase().indexOf(root.dictFilter) !== -1;
                                    })
                                    delegate: RowLayout {
                                        Layout.fillWidth: true; spacing: 10
                                        Text { text: modelData.spoken_norm; color: "#c6c6c6"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 12; Layout.preferredWidth: 180; elide: Text.ElideRight }
                                        Text { text: modelData.canonical; color: "#f4f4f4"; font.weight: Font.Medium; font.pixelSize: 12; Layout.fillWidth: true; elide: Text.ElideRight }
                                        Text { text: modelData.case_insensitive ? "CI" : "EXACT"; color: "#78a9ff"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 10 }
                                        CarbonButton { label: "Remove"; danger: true; onClicked: root.removeDictEntry(modelData.spoken_norm) }
                                    }
                                }
                            }
                        }
                    }

                    // --- TAB 4: SNIPPETS ---
                    ColumnLayout {
                        visible: root.activeTab === "snippets"
                        Layout.fillWidth: true
                        spacing: 12
                        Rectangle {
                            visible: root.snipError.length > 0
                            Layout.fillWidth: true; implicitHeight: snipErrTxt.implicitHeight + 16; color: "#2d1618"; border.color: "#fa4d56"; border.width: 1
                            Text { id: snipErrTxt; anchors.left: parent.left; anchors.right: parent.right; anchors.top: parent.top; anchors.margins: 8; text: root.snipError; color: "#ff8389"; font.pixelSize: 12; wrapMode: Text.WordWrap }
                        }
                        Rectangle {
                            Layout.fillWidth: true; implicitHeight: sAddCol.implicitHeight + 24; color: "#262626"; border.color: "#393939"; border.width: 1
                            ColumnLayout {
                                id: sAddCol; anchors.fill: parent; anchors.margins: 12; spacing: 8
                                RowLayout {
                                    Layout.fillWidth: true; spacing: 8
                                    CarbonInput { id: snipTrigIn; Layout.fillWidth: true; placeholderText: "Voice trigger (e.g. deploy checklist)" }
                                    CarbonButton {
                                        label: "+ Add Snippet"; primary: true
                                        onClicked: {
                                            if (root.addSnippetEntry(snipTrigIn.text, snipBodyIn.text)) {
                                                snipTrigIn.text = ""; snipBodyIn.text = "";
                                            }
                                        }
                                    }
                                }
                                TextArea {
                                    id: snipBodyIn; Layout.fillWidth: true; Layout.preferredHeight: 68
                                    placeholderText: "Exact literal text to insert…"
                                    color: "#f4f4f4"; placeholderTextColor: "#8d8d8d"
                                    font.family: Spec.TOKENS.fontMono; font.pixelSize: 12
                                    background: Rectangle { color: "#161616"; border.color: parent.activeFocus ? "#4589ff" : "#525252"; border.width: 1 }
                                }
                            }
                        }
                        Rectangle {
                            Layout.fillWidth: true; implicitHeight: sListCol.implicitHeight + 24; color: "#262626"; border.color: "#393939"; border.width: 1
                            ColumnLayout {
                                id: sListCol; anchors.fill: parent; anchors.margins: 12; spacing: 8
                                CarbonInput { Layout.fillWidth: true; Layout.maximumWidth: 280; placeholderText: "Filter snippets…"; onTextChanged: root.snipFilter = text.toLowerCase() }
                                Text {
                                    visible: root.snippetEntries.length === 0
                                    text: "No snippets configured yet. Create a literal trigger above."
                                    color: "#8d8d8d"; font.pixelSize: 12
                                }
                                Repeater {
                                    model: root.snippetEntries.filter(function(s) {
                                        return root.snipFilter.length === 0 ||
                                            String(s.trigger_norm || "").toLowerCase().indexOf(root.snipFilter) !== -1 ||
                                            String(s.body || "").toLowerCase().indexOf(root.snipFilter) !== -1;
                                    })
                                    delegate: RowLayout {
                                        Layout.fillWidth: true; spacing: 10
                                        CheckBox { checked: modelData.enabled === true; onToggled: root.toggleSnippetEntry(modelData.trigger_norm, checked) }
                                        Text { text: modelData.trigger_norm; color: "#f4f4f4"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 12; Layout.preferredWidth: 160; elide: Text.ElideRight }
                                        Text { text: String(modelData.body || "").replace(/\n/g, " ↵ "); color: "#c6c6c6"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 11; Layout.fillWidth: true; elide: Text.ElideRight }
                                        CarbonButton { label: "Remove"; danger: true; onClicked: root.removeSnippetEntry(modelData.trigger_norm) }
                                    }
                                }
                            }
                        }
                    }

                    // --- TAB 5: PROFILES & FORMAT ---
                    ColumnLayout {
                        visible: root.activeTab === "profiles" && root.cfg !== null
                        Layout.fillWidth: true; spacing: 12
                        Flow {
                            Layout.fillWidth: true
                            spacing: 6
                            Repeater {
                                model: ["code", "prompt", "document", "default"]
                                CarbonButton { label: "profiles." + modelData; activeState: root.selectedProfile === modelData; onClicked: root.selectedProfile = modelData }
                            }
                        }
                        GridLayout {
                            Layout.fillWidth: true; columns: root.width < 920 ? 1 : 2; columnSpacing: 12; rowSpacing: 12
                            Rectangle {
                                Layout.fillWidth: true; implicitHeight: pmCol.implicitHeight + 28; color: "#262626"; border.color: "#393939"; border.width: 1
                                ColumnLayout {
                                    id: pmCol; anchors.fill: parent; anchors.margins: 14; spacing: 8
                                    Text { text: "MATCH_APP_IDS (comma-separated)"; color: "#8d8d8d"; font.pixelSize: 10 }
                                    CarbonInput {
                                        Layout.fillWidth: true
                                        text: root.cfg ? root.joinCsv(root.cfg.profiles[root.selectedProfile].match_app_ids) : ""
                                        onTextEdited: root.updateCfg(c => { c.profiles[root.selectedProfile].match_app_ids = root.splitCsv(text); })
                                    }
                                    Text { text: "TITLE_SCOPE_APP_IDS"; color: "#8d8d8d"; font.pixelSize: 10 }
                                    CarbonInput {
                                        Layout.fillWidth: true
                                        text: root.cfg ? root.joinCsv(root.cfg.profiles[root.selectedProfile].title_scope_app_ids) : ""
                                        onTextEdited: root.updateCfg(c => { c.profiles[root.selectedProfile].title_scope_app_ids = root.splitCsv(text); })
                                    }
                                    Text { text: "MATCH_TITLE_REGEX"; color: "#8d8d8d"; font.pixelSize: 10 }
                                    CarbonInput {
                                        Layout.fillWidth: true
                                        text: root.cfg ? root.joinCsv(root.cfg.profiles[root.selectedProfile].match_title_regex) : ""
                                        onTextEdited: root.updateCfg(c => { c.profiles[root.selectedProfile].match_title_regex = root.splitCsv(text); })
                                    }
                                }
                            }
                            Rectangle {
                                Layout.fillWidth: true; implicitHeight: pfCol.implicitHeight + 28; color: "#262626"; border.color: "#393939"; border.width: 1
                                ColumnLayout {
                                    id: pfCol; anchors.fill: parent; anchors.margins: 14; spacing: 4
                                    Text { text: "FORMATTING RULES"; color: "#8d8d8d"; font.pixelSize: 10 }
                                    Repeater {
                                        model: [
                                            { k: "capitalize_sentences", l: "Capitalize sentences" },
                                            { k: "terminal_punctuation", l: "Add terminal punctuation" },
                                            { k: "allow_newlines", l: "Allow dictated newlines" },
                                            { k: "allow_snippet_newlines", l: "Allow snippet newlines" },
                                            { k: "ascii_punctuation", l: "Force ASCII punctuation" },
                                            { k: "trailing_space", l: "Append trailing space" }
                                        ]
                                        delegate: CheckBox {
                                            Layout.fillWidth: true
                                            text: modelData.l
                                            checked: root.cfg ? Boolean(root.cfg.profiles[root.selectedProfile][modelData.k]) : false
                                            onToggled: root.updateCfg(c => { c.profiles[root.selectedProfile][modelData.k] = checked; })
                                            contentItem: Text { text: parent.text; color: "#f4f4f4"; font.pixelSize: 12; leftPadding: parent.indicator.width + 8; verticalAlignment: Text.AlignVCenter; wrapMode: Text.WordWrap }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // --- TAB 6: AUDIO, LLM & PASTE ---
                    GridLayout {
                        visible: root.activeTab === "pipeline" && root.cfg !== null
                        Layout.fillWidth: true; columns: root.width < 980 ? 2 : 3; columnSpacing: 12; rowSpacing: 12
                        Rectangle {
                            Layout.fillWidth: true; implicitHeight: p1Col.implicitHeight + 28; color: "#262626"; border.color: "#393939"; border.width: 1
                            ColumnLayout {
                                id: p1Col; anchors.fill: parent; anchors.margins: 14; spacing: 8
                                Text { text: "HARDWARE & ASR"; color: "#8d8d8d"; font.pixelSize: 10 }
                                Text { text: "CUDA Device"; color: "#c6c6c6"; font.pixelSize: 11 }
                                CarbonInput { Layout.fillWidth: true; text: root.cfg ? root.cfg.hardware.cuda_device : "0"; onTextEdited: root.updateCfg(c => { c.hardware.cuda_device = text; }) }
                                Text { text: "VAD Threshold (0.0 – 1.0)"; color: "#c6c6c6"; font.pixelSize: 11 }
                                CarbonInput { Layout.fillWidth: true; text: root.cfg ? String(root.cfg.asr.vad_threshold) : "0.5"; onTextEdited: { var n = parseFloat(text); if (isFinite(n)) root.updateCfg(c => { c.asr.vad_threshold = n; }); } }
                                Text { text: "Warmup Timeout (ms)"; color: "#c6c6c6"; font.pixelSize: 11 }
                                CarbonInput { Layout.fillWidth: true; text: root.cfg ? String(root.cfg.asr.warmup_timeout_ms) : "10000"; onTextEdited: { var n = parseInt(text); if (isFinite(n)) root.updateCfg(c => { c.asr.warmup_timeout_ms = n; }); } }
                            }
                        }
                        Rectangle {
                            Layout.fillWidth: true; implicitHeight: p2Col.implicitHeight + 28; color: "#262626"; border.color: "#393939"; border.width: 1
                            ColumnLayout {
                                id: p2Col; anchors.fill: parent; anchors.margins: 14; spacing: 8
                                Text { text: "CLEANUP LLM (QWEN 1.5B)"; color: "#8d8d8d"; font.pixelSize: 10 }
                                CheckBox {
                                    Layout.fillWidth: true
                                    text: "Enable LLM cleanup"
                                    checked: root.cfg ? Boolean(root.cfg.cleanup_llm.enabled) : true
                                    onToggled: root.updateCfg(c => { c.cleanup_llm.enabled = checked; })
                                    contentItem: Text { text: parent.text; color: "#f4f4f4"; font.pixelSize: 12; leftPadding: parent.indicator.width + 6; verticalAlignment: Text.AlignVCenter; wrapMode: Text.WordWrap }
                                }
                                Text { text: "Context (n_ctx)"; color: "#c6c6c6"; font.pixelSize: 11 }
                                CarbonInput { Layout.fillWidth: true; text: root.cfg ? String(root.cfg.cleanup_llm.n_ctx) : "1024"; onTextEdited: { var n = parseInt(text); if (isFinite(n)) root.updateCfg(c => { c.cleanup_llm.n_ctx = n; }); } }
                                Text { text: "Temperature (0.0 – 2.0)"; color: "#c6c6c6"; font.pixelSize: 11 }
                                CarbonInput { Layout.fillWidth: true; text: root.cfg ? String(root.cfg.cleanup_llm.temperature) : "0.05"; onTextEdited: { var n = parseFloat(text); if (isFinite(n)) root.updateCfg(c => { c.cleanup_llm.temperature = n; }); } }
                            }
                        }
                        Rectangle {
                            Layout.fillWidth: true; implicitHeight: p3Col.implicitHeight + 28; color: "#262626"; border.color: "#393939"; border.width: 1
                            ColumnLayout {
                                id: p3Col; anchors.fill: parent; anchors.margins: 14; spacing: 8
                                Text { text: "INJECTION & CLIPBOARD"; color: "#8d8d8d"; font.pixelSize: 10 }
                                Flow {
                                    Layout.fillWidth: true
                                    spacing: 6
                                    Repeater {
                                        model: ["clipboard_paste", "direct_type"]
                                        CarbonButton { label: modelData; activeState: root.cfg && root.cfg.injection.strategy === modelData; onClicked: root.updateCfg(c => { c.injection.strategy = modelData; }) }
                                    }
                                }
                                Text { text: "Paste Settle (ms) / Restore Delay (ms)"; color: "#c6c6c6"; font.pixelSize: 11 }
                                RowLayout {
                                    Layout.fillWidth: true; spacing: 6
                                    CarbonInput { Layout.fillWidth: true; text: root.cfg ? String(root.cfg.injection.paste_settle_ms) : "20"; onTextEdited: { var n = parseInt(text); if (isFinite(n)) root.updateCfg(c => { c.injection.paste_settle_ms = n; }); } }
                                    CarbonInput { Layout.fillWidth: true; text: root.cfg ? String(root.cfg.injection.restore_delay_ms) : "300"; onTextEdited: { var n = parseInt(text); if (isFinite(n)) root.updateCfg(c => { c.injection.restore_delay_ms = n; }); } }
                                }
                                CheckBox {
                                    Layout.fillWidth: true
                                    text: "Allow rich clipboard overwrite"
                                    checked: root.cfg ? Boolean(root.cfg.injection.allow_rich_clipboard_overwrite) : false
                                    onToggled: root.updateCfg(c => { c.injection.allow_rich_clipboard_overwrite = checked; })
                                    contentItem: Text { text: parent.text; color: "#f4f4f4"; font.pixelSize: 11; leftPadding: parent.indicator.width + 6; verticalAlignment: Text.AlignVCenter; wrapMode: Text.WordWrap }
                                }
                            }
                        }
                    }

                    // --- TAB 7: PRIVACY & LAUNCHER ---
                    GridLayout {
                        visible: root.activeTab === "privacy" && root.cfg !== null
                        Layout.fillWidth: true; columns: root.width < 920 ? 1 : 2; columnSpacing: 12; rowSpacing: 12
                        Rectangle {
                            Layout.fillWidth: true; implicitHeight: pr1.implicitHeight + 28; color: "#262626"; border.color: "#393939"; border.width: 1
                            Rectangle { anchors.left: parent.left; anchors.top: parent.top; anchors.bottom: parent.bottom; width: 3; color: "#f1c21b" }
                            ColumnLayout {
                                id: pr1; anchors.fill: parent; anchors.leftMargin: 16; anchors.rightMargin: 14; anchors.topMargin: 14; anchors.bottomMargin: 14; spacing: 8
                                Text { text: "PRIVACY LATCHES (R3)"; color: "#8d8d8d"; font.pixelSize: 10 }
                                CheckBox {
                                    Layout.fillWidth: true
                                    text: "Enable local history (off by default)"
                                    checked: root.cfg ? Boolean(root.cfg.general.history_enabled) : false
                                    onToggled: root.updateCfg(c => { c.general.history_enabled = checked; })
                                    contentItem: Text { text: parent.text; color: "#f4f4f4"; font.pixelSize: 12; leftPadding: parent.indicator.width + 6; verticalAlignment: Text.AlignVCenter; wrapMode: Text.WordWrap }
                                }
                                Text { text: "BLACKLIST_APP_IDS"; color: "#8d8d8d"; font.pixelSize: 10 }
                                CarbonInput { Layout.fillWidth: true; text: root.cfg ? root.joinCsv(root.cfg.privacy.blacklist_app_ids) : ""; onTextEdited: root.updateCfg(c => { c.privacy.blacklist_app_ids = root.splitCsv(text); }) }
                                Text { text: "BLACKLIST_TITLE_REGEX"; color: "#8d8d8d"; font.pixelSize: 10 }
                                CarbonInput { Layout.fillWidth: true; text: root.cfg ? root.joinCsv(root.cfg.privacy.blacklist_title_regex) : ""; onTextEdited: root.updateCfg(c => { c.privacy.blacklist_title_regex = root.splitCsv(text); }) }
                                Text { text: "SECRET_CLIPBOARD_MIMES"; color: "#8d8d8d"; font.pixelSize: 10 }
                                CarbonInput { Layout.fillWidth: true; text: root.cfg ? root.joinCsv(root.cfg.privacy.secret_clipboard_mimes) : ""; onTextEdited: root.updateCfg(c => { c.privacy.secret_clipboard_mimes = root.splitCsv(text); }) }
                            }
                        }
                        Rectangle {
                            Layout.fillWidth: true; implicitHeight: pr2.implicitHeight + 28; color: "#262626"; border.color: "#393939"; border.width: 1
                            Rectangle { anchors.left: parent.left; anchors.top: parent.top; anchors.bottom: parent.bottom; width: 3; color: "#a56eff" }
                            ColumnLayout {
                                id: pr2; anchors.fill: parent; anchors.leftMargin: 16; anchors.rightMargin: 14; anchors.topMargin: 14; anchors.bottomMargin: 14; spacing: 8
                                Text { text: "LAUNCHER & ACCESSIBILITY"; color: "#8d8d8d"; font.pixelSize: 10 }
                                CheckBox {
                                    Layout.fillWidth: true
                                    text: "Allow dictation into DMS Launcher (dms:launcher, dms:spotlight)"
                                    checked: root.hasLauncherAllowlist()
                                    onToggled: root.setLauncherAllowlist(checked)
                                    contentItem: Text { text: parent.text; color: "#f4f4f4"; font.pixelSize: 12; leftPadding: parent.indicator.width + 6; verticalAlignment: Text.AlignVCenter; wrapMode: Text.WordWrap }
                                }
                                Text { text: "LAYER_ALLOW_NAMESPACES"; color: "#8d8d8d"; font.pixelSize: 10 }
                                CarbonInput { Layout.fillWidth: true; text: root.cfg ? root.joinCsv(root.cfg.privacy.layer_allow_namespaces) : ""; onTextEdited: root.updateCfg(c => { c.privacy.layer_allow_namespaces = root.splitCsv(text); }) }
                                Text { text: "LAYER_IGNORE_NAMESPACES"; color: "#8d8d8d"; font.pixelSize: 10 }
                                CarbonInput { Layout.fillWidth: true; text: root.cfg ? root.joinCsv(root.cfg.privacy.layer_ignore_namespaces) : ""; onTextEdited: root.updateCfg(c => { c.privacy.layer_ignore_namespaces = root.splitCsv(text); }) }
                                CheckBox {
                                    Layout.fillWidth: true
                                    text: "ui.reduced_motion (static level bar)"
                                    checked: root.cfg ? Boolean(root.cfg.ui.reduced_motion) : false
                                    onToggled: { root.reducedMotion = checked; root.updateCfg(c => { c.ui.reduced_motion = checked; }); }
                                    contentItem: Text { text: parent.text; color: "#f4f4f4"; font.pixelSize: 12; leftPadding: parent.indicator.width + 6; verticalAlignment: Text.AlignVCenter; wrapMode: Text.WordWrap }
                                }
                            }
                        }
                    }

                    }
                }
            }

            // Sticky footer
            Rectangle {
                Layout.fillWidth: true
                height: 46
                color: "#191919"
                Rectangle { anchors.left: parent.left; anchors.right: parent.right; anchors.top: parent.top; height: 1; color: "#393939" }

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 20
                    anchors.rightMargin: 20
                    spacing: 10
                    Text {
                        text: root.dirty ? "● Unsaved changes — click Save & Restart Daemon" : ("Config clean · " + root.cfgPath + " (0600)")
                        color: root.dirty ? "#f1c21b" : "#c6c6c6"
                        font.family: Spec.TOKENS.fontMono
                        font.pixelSize: 11
                        Layout.fillWidth: true
                        elide: Text.ElideRight
                    }
                    CarbonButton { label: "Revert"; onClicked: root.revertConfig() }
                    CarbonButton { label: "Save & Restart Daemon"; primary: true; onClicked: root.saveConfig() }
                }
            }
        }
    }
}
