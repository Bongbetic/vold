import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Quickshell
import Quickshell.Io
import "StatusSpec.js" as Spec
import "EventReducer.js" as Reducer

Rectangle {
    id: root

    color: "#161616"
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

    property var healthData: null
    property string healthError: "Waiting for daemon status"
    property double healthReceivedAt: 0
    property string confirmAction: ""
    property string lastInstanceBeforeRestart: ""
    property string verification: ""
    property int resetBefore: 0
    property bool actionBusy: false
    property string vramText: "—"
    property string gpuName: "Unavailable"
    property var outcomesList: []
    property bool legacyLimit: false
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
        { id: "teach", label: "Teach" },
        { id: "diagnostics", label: "Diagnostics" },
        { id: "hotkeys", label: "Hotkeys & Input" },
        { id: "dictionary", label: "Dictionary" },
        { id: "snippets", label: "Snippets" },
        { id: "profiles", label: "Profiles & Format" },
        { id: "pipeline", label: "Audio, LLM & Paste" },
        { id: "privacy", label: "Privacy & Launcher" }
    ]

    readonly property bool online: !!healthData && healthData.session && model.status_known
    readonly property bool paused: !!healthData && healthData.asr === "paused"
    readonly property bool listening: model.status_known && model.state.indexOf("LISTENING_") === 0
    readonly property bool processing: ["TRANSCRIBING","FORMATTING","STAGING_DISPATCH","TYPING_IN_PROGRESS"].indexOf(model.state) >= 0
    property double currentTime: Date.now()
    property var samples: []
    readonly property int ageMs: Math.max(0, currentTime - healthReceivedAt)
    readonly property string elapsedLabel: {
        var t = Math.floor(((healthData ? healthData.elapsed_ms : 0) + (healthData ? ageMs : 0)) / 1000);
        return String(Math.floor(t / 60)).padStart(2,"0") + ":" + String(t % 60).padStart(2,"0");
    }
    readonly property string headline: {
        if (listening) return "Listening";
        if (processing) return model.copy || "Processing";
        if (!healthData) return "Checking service";
        if (!online) return "Reconnecting to the desktop";
        if (paused) return "Speech engine paused";
        if (healthData.asr === "retrying") return "Restarting speech engine";
        if (healthData.asr === "warming") return "Warming up";
        if (healthData.asr === "unavailable" || healthData.asr === "unknown") return "Speech engine unavailable";
        if (healthData.capture === "unavailable") return "Check your microphone";
        if (model.outcome_view) return model.copy;
        return "Ready for dictation";
    }
    readonly property string explanation: {
        if (!healthData) return healthError;
        if (!online) return "Waiting for a fresh desktop connection. No pending paste will be replayed.";
        if (listening || processing) return model.active_notices.length ? model.active_notices[model.active_notices.length-1].copy : "";
        if (paused) return "Automatic retries have stopped. Check diagnostics, then reset to try again. Discarded audio cannot be replayed.";
        if (healthData.asr === "retrying") return "Retry in " + Math.max(0,Math.ceil((healthData.retry_ms - ageMs)/1000)) + " s. Dictate again when the engine is ready.";
        if (healthData.asr === "warming") return "You can start speaking while the model loads.";
        if (healthData.capture === "unavailable") return "Check the default audio source and try another recording.";
        if (["paused","retrying","unavailable"].indexOf(healthData.cleanup) >= 0) return "Text cleanup is offline. Dictation uses local rules until it recovers.";
        if (healthData.asr === "cold") return "The speech model will load when you start speaking.";
        return "Use your dictation shortcut in the window where you want the text.";
    }
    readonly property var parts: [
        ["Desktop session", online ? "connected" : healthData ? "offline" : "unknown"],
        ["Microphone", healthData ? healthData.capture : "unknown"],
        ["Speech engine", healthData ? healthData.asr : "unknown"],
        ["Text cleanup", healthData ? healthData.cleanup : "unknown"]
    ]
    readonly property string failureCopy: {
        if (!healthData) return "Unknown";
        if (!healthData.last_failure) return "None this session";
        return ({transcription:"Transcription failed",asr_busy:"Speech engine busy",pipeline_unavailable:"Processing unavailable",pipeline_lost:"Processing stopped",pipeline_io:"Processing interrupted",asr_io:"Speech worker communication failed",warmup:"Speech engine warm-up failed",invalid_graph_output:"Invalid speech model output",invalid_audio:"Invalid audio features",graph_failed:"Speech model execution failed",pcm_path:"Audio path unavailable",pcm_storage:"Could not store temporary audio",pcm_read:"Could not read temporary audio",vad:"Speech detection failed",invalid_buffer:"Invalid audio buffer",capture_state:"Recording interrupted",inference_timeout:"Processing timed out",empty_transcript:"No transcription returned",no_speech:"No speech detected",capture:"Audio input unavailable",session:"Lost desktop connection",asr_timeout:"Speech engine timed out",asr_crash:"Speech engine stopped",cuda:"GPU unavailable",cleanup:"Formatting failed",command:"Command failed",typing:"Typing interrupted",clipboard:"Could not publish clipboard"})[healthData.last_failure] || "Processing interrupted";
    }
    readonly property var teachResult: {
        var code = healthData ? healthData.last_teach : null;
        var result = ({
            saved:["Saved","The next matching dictation will use your corrections."],
            undone:["Last Teach undone","Restored the lessons from before your last Teach."],
            disabled:["Learning is off","Turn learning on and save your settings before dictating."],
            expired:["The 60 seconds elapsed","Start a new dictation. Correct and select it before the minute ends."],
            context:["Teach unavailable","Stay in the same eligible editor throughout the correction."],
            selection:["No new selection received","Some editors do not share selected text. Try a new dictation in another editor."],
            ambiguous:["Edit unclear","Keep unchanged words around and between edits. Select the full corrected paste."],
            unsupported:["Use Dictionary for this edit","Teach accepts up to eight separate edits. Keep each phrase to eight words or fewer."],
            storage:["Could not save","Local storage was busy or unavailable. Try a new dictation after checking storage."],
            unavailable:["No recent paste","Start a fresh dictation. Each paste allows one Teach attempt."]
        })[code] || ["No attempt yet","Your latest Teach result will appear here."];
        return result.concat([!code ? "#8d8d8d" : code === "saved" || code === "undone" ? "#42be65" : "#f1c21b"]);
    }
    function titleCase(value) { return value.charAt(0).toUpperCase() + value.slice(1); }
    function modeLabel(value) { return ({ptt:"Push to talk",toggle:"Toggle",command_draft:"Draft",command_clip:"Clipboard"})[String(value).toLowerCase()] || ""; }
    function outcomeCopy(item) {
        var spec = Spec.lookupOutcome(item.outcome);
        if (item.reason === "asr_busy") return "Speech engine busy. Try again.";
        if (item.fallback_used && item.outcome === "PASTE_DISPATCHED") return "Text sent with local rules";
        return spec ? spec.copy : "Outcome unavailable";
    }
    onActiveTabChanged: { confirmAction = ""; contentScroll.contentItem.contentY = 0; }
    onConfirmActionChanged: if (confirmAction) contentScroll.contentItem.contentY = 0
    Timer {
        interval: 250
        running: root.listening || root.processing || (!!root.healthData && root.healthData.retry_ms > 0)
        repeat: true
        onTriggered: root.currentTime = Date.now()
    }
    Timer {
        id: outcomeTimer
        onTriggered: { root.model = Reducer.dismissOutcome(root.model, Spec); root.badge = Reducer.barBadge(root.model); }
    }
    component Body: Text {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        color: "#c6c6c6"
        font.family: Spec.TOKENS.fontSans
        font.pixelSize: 14
        wrapMode: Text.Wrap
        textFormat: Text.PlainText
    }
    component Heading: Body {
        Layout.minimumHeight: 44
        verticalAlignment: Text.AlignVCenter
        color: "#f4f4f4"
        font.pixelSize: 18
        font.weight: Font.Medium
    }
    component Line: Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: "#393939" }
    component Step: RowLayout {
        property string number
        property string title
        property string detail
        Layout.fillWidth: true
        spacing: 12
        Text { Layout.alignment: Qt.AlignTop; text: parent.number; font.family: Spec.TOKENS.fontMono; font.pixelSize: 13; color: "#78a9ff" }
        ColumnLayout {
            Layout.fillWidth: true
            Body { text: parent.parent.title; font.pixelSize: 15; color: "#f4f4f4"; font.weight: Font.Medium }
            Body { text: parent.parent.detail }
        }
    }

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
        root.startRead(statusProc, statusProcDeadline);
        root.startRead(telemetryProc, telemetryProcDeadline);
        root.startRead(outcomesProc, outcomesProcDeadline);
        root.startRead(dictListProc, dictListProcDeadline);
        root.startRead(snipListProc, snipListProcDeadline);
        if (!root.dirty) root.startRead(cfgGetProc, cfgGetProcDeadline);
    }

    function saveConfig() {
        if (!root.cfg || cfgSetProc.running) return;
        var limit = root.cfg.general.max_utterance_sec;
        if (!Number.isInteger(limit) || limit < 5 || limit > 120) {
            root.showToast("Choose a recording limit of 5–120 seconds.", "#fa4d56");
            return;
        }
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
        root.requestAction("restart");
    }

    function validHealth(h) {
        function boundedString(v, max) { return typeof v === "string" && v.length > 0 && v.length <= max; }
        function integer(v, max) { return typeof v === "number" && isFinite(v) && Math.floor(v) === v && v >= 0 && v <= max; }
        function one(v, options) { return options.indexOf(v) !== -1; }
        if (!h || typeof h !== "object" || Array.isArray(h)) return false;
        return boundedString(h.instance_id, 128) && typeof h.session === "boolean" &&
            one(h.capture, ["ready", "recording", "unavailable", "unknown"]) &&
            one(h.asr, ["ready", "cold", "warming", "retrying", "paused", "unavailable", "unknown", "disabled"]) &&
            one(h.cleanup, ["ready", "cold", "warming", "retrying", "paused", "unavailable", "unknown", "disabled"]) &&
            boundedString(h.phase, 48) && integer(h.elapsed_ms, 86400000) && integer(h.retry_ms, 86400000) &&
            (h.last_failure === null || boundedString(h.last_failure, 96)) &&
            typeof h.learning_enabled === "boolean" &&
            (h.last_teach === null || one(h.last_teach, ["saved", "undone", "disabled", "expired", "selection", "context", "ambiguous", "unsupported", "storage", "unavailable"])) &&
            typeof h.can_undo === "boolean" && typeof h.reset_pending === "boolean" &&
            integer(h.reset_count, 1000000) &&
            (h.model_profile === null || boundedString(h.model_profile, 128));
    }

    function isDisruptiveActionAllowed() {
        return !root.actionBusy && !root.verification && !!root.healthData && root.healthData.phase === "IDLE" && root.model.status_known && root.model.state === "IDLE";
    }

    function requestAction(kind) {
        if (["restart", "reset", "undo"].indexOf(kind) !== -1 && !root.isDisruptiveActionAllowed()) {
            root.showToast("Finish the current recording before recovery actions", "#f1c21b");
            return;
        }
        if (["stop", "cancel"].indexOf(kind) !== -1 && !root.model.visible) return;
        root.confirmAction = kind;
    }

    function runConfirmedAction() {
        var kind = root.confirmAction;
        root.confirmAction = "";
        root.submit(kind);
    }
    function submit(kind) {
        if (!kind || actionProc.running) return;
        if (["restart", "reset", "undo"].indexOf(kind) !== -1 && !root.isDisruptiveActionAllowed()) {
            root.showToast("Action unavailable while V.O.L.D. is busy", "#f1c21b");
            return;
        }
        root.actionBusy = true;
        root.resetBefore = root.healthData ? root.healthData.reset_count : 0;
        root.lastInstanceBeforeRestart = root.healthData ? root.healthData.instance_id : "";
        if (kind === "restart") {
            actionProc.command = ["sv", "restart", Quickshell.env("HOME") + "/.local/service/vold"];
        } else if (kind === "reset") {
            actionProc.command = ["voldctl", "doctor", "--json"];
        } else if (kind === "undo") {
            actionProc.command = ["voldctl", "learn", "--undo"];
        } else {
            actionProc.command = ["voldctl", kind];
        }
        actionProc.action = kind;
        actionProcDeadline.restart();
        actionProc.running = true;
    }

    function acceptStatus(payload) {
        var h = payload && payload.data ? payload.data.health : null;
        if (!root.validHealth(h)) {
            root.healthData = null;
            root.healthError = "Status unavailable or incomplete";
            return;
        }
        root.healthData = h;
        root.healthError = "";
        root.healthReceivedAt = Date.now();
        healthExpiry.restart();
        if (!root.verification) return;
        var same = h.instance_id === root.lastInstanceBeforeRestart;
        var ready = h.session && ["ready","cold"].indexOf(h.asr) >= 0 &&
            ["ready","cold","disabled"].indexOf(h.cleanup) >= 0 && !h.reset_pending;
        var confirmed = root.verification === "restart" ? !same && ready :
            root.verification === "reset" ? same && ready && h.reset_count > root.resetBefore :
            same && h.last_teach === "undone" && !h.can_undo;
        if (confirmed) {
            restartVerifyDeadline.stop();
            root.showToast(root.verification === "undo" ? "Last Teach undone" : "Service and workers ready", "#42be65");
            root.verification = "";
        }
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
        if (dictMutProc.running) return false;
        dictMutProc.command = args;
        dictMutProc.running = true;
        return true;
    }

    function removeDictEntry(spoken) {
        if (dictMutProc.running) return false;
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
        if (snipMutProc.running) return false;
        snipMutProc.command = ["voldctl", "snippet", "add", t, b];
        snipMutProc.running = true;
        return true;
    }

    function toggleSnippetEntry(trigger, enabled) {
        if (snipMutProc.running) return false;
        snipMutProc.command = ["voldctl", "snippet", enabled ? "enable" : "disable", trigger];
        snipMutProc.running = true;
    }

    function removeSnippetEntry(trigger) {
        if (snipMutProc.running) return false;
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
    Timer { interval: 1200; repeat: true; running: true; onTriggered: root.startRead(statusProc,statusProcDeadline) }
    Timer { id: pollTimer; interval: 6000; running: true; repeat: true; onTriggered: {
        root.startRead(statusProc, statusProcDeadline);
        root.startRead(telemetryProc, telemetryProcDeadline);
        root.startRead(outcomesProc, outcomesProcDeadline);
    }}
    Timer { id: restartVerifyDeadline; interval: 20000; onTriggered: { root.verification = ""; root.showToast("Could not verify recovery", "#f1c21b"); } }
    Timer { id: healthExpiry; interval: 14000; onTriggered: { root.healthData = null; root.healthError = "Status is stale; waiting for a fresh reply"; } }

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
        statusProcDeadline.stop();
        if (statusProc.running) statusProc.running = false;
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
        root.healthData = null;
        root.healthError = "Waiting for daemon status";
        root.vramText = "—";
        root.gpuName = "Unavailable";
        root.outcomesList = [];
        root.dictEntries = [];
        root.snippetEntries = [];
    }

    Timer {
        id: statusProcDeadline
        interval: 2500
        onTriggered: { root.healthData = null; root.healthError = "Status request timed out"; statusProc.epoch = -1; if (statusProc.running) statusProc.running = false; }
    }
    Timer {
        id: telemetryProcDeadline
        interval: 5000
        onTriggered: { root.vramText = "—"; root.gpuName = "Unavailable"; telemetryProc.epoch = -1; if (telemetryProc.running) telemetryProc.running = false; }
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
        root.recoveryRefreshPending = true;
        root.cancelReads();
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
                    if (res.outcome_duration_ms > 0) {
                        outcomeTimer.interval = res.outcome_duration_ms;
                        outcomeTimer.restart();
                        root.startRead(outcomesProc, outcomesProcDeadline);
                    }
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
        onTriggered: root.samples = root.samples.slice(-300).concat([root.model.rms])
        onRunningChanged: if (!running) root.samples = []
    }

    Process {
        id: statusProc
        property int epoch: -1
        onExited: (code) => {
            statusProcDeadline.stop();
            if (statusProc.epoch !== root.refreshEpoch) return;
            if (code !== 0) { root.healthData = null; root.healthError = "Daemon status unavailable"; }
        }
        command: ["voldctl", "status"]
        stdout: StdioCollector {
            onStreamFinished: {
                if (statusProc.epoch !== root.refreshEpoch) return;
                try {
                    root.acceptStatus(JSON.parse(text));
                } catch (err) { root.healthData = null; root.healthError = "Status response could not be read"; }
            }
        }
    }

    Timer {
        id: actionProcDeadline
        interval: 10000
        onTriggered: {
            if (actionProc.running) actionProc.running = false;
            root.actionBusy = false;
            root.showToast("Action timed out; check Diagnostics", "#fa4d56");
        }
    }

    Process {
        id: actionProc
        property string action: ""
        onExited: (code) => {
            actionProcDeadline.stop();
            root.actionBusy = false;
            if (code !== 0) {
                root.showToast(actionProc.action === "restart" ? "Restart failed" : (actionProc.action === "reset" ? "Reset failed" : (actionProc.action === "undo" ? "Undo failed" : "V.O.L.D. action failed")), "#fa4d56");
                root.refreshAll();
                return;
            }
            if (["restart","reset","undo"].indexOf(actionProc.action) >= 0) {
                root.verification = actionProc.action;
                restartVerifyDeadline.restart();
                root.showToast("Verifying result…", "#33b1ff");
            } else {
                root.showToast("Request sent", "#33b1ff");
            }
            root.refreshAll();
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
                root.vramText = "—"; root.gpuName = "Unavailable";
                try {
                    var p = JSON.parse(text);
                    if (p && p.data) {
                        var d = p.data;
                        if (d.gpu && typeof d.gpu.used_mib === "number" && isFinite(d.gpu.used_mib) && typeof d.gpu.total_mib === "number" && isFinite(d.gpu.total_mib)) {
                            root.gpuName = typeof d.gpu.name === "string" ? d.gpu.name : "Unknown GPU";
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
                        root.legacyLimit = p.data.legacy_max_utterance_sec > 120;
                        root.cfgPath = p.data.path || "~/.config/vold/config.toml";
                        root.reducedMotion = Boolean(root.cfg.ui && root.cfg.ui.reduced_motion);
                        root.cfgVersion++;
                    }
                } catch (err) {}
            }
        }
    }

    Timer {
        interval: 10000
        running: cfgSetProc.running || snipMutProc.running || dictMutProc.running
        onTriggered: {
            if (cfgSetProc.running) cfgSetProc.running = false;
            if (snipMutProc.running) snipMutProc.running = false;
            if (dictMutProc.running) dictMutProc.running = false;
            root.showToast("Save timed out. Check your entries.", "#f1c21b");
        }
    }
    Process {
        id: cfgSetProc
        stdout: StdioCollector {
            onStreamFinished: {
                try {
                    var p = JSON.parse(text);
                    if (p && p.ok && cfgSetProc.command[4] === JSON.stringify(root.cfg)) {
                        root.dirty = false;
                        root.legacyLimit = false;
                        root.showToast("Settings saved. Restart to apply.", "#42be65");
                        if (root.isDisruptiveActionAllowed()) root.restartService();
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
                if (command[2] === "add" && command[3] === dictSpokenIn.text.trim() && command[4] === dictCanonIn.text.trim()) {
                    dictSpokenIn.text = "";
                    dictCanonIn.text = "";
                }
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
                if (command[2] === "add" && command[3] === snipTrigIn.text.trim() && command[4] === snipBodyIn.text.trim()) {
                    snipTrigIn.text = "";
                    snipBodyIn.text = "";
                }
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
        opacity: enabled ? 1 : 0.5
        activeFocusOnTab: true
        Accessible.role: Accessible.Button
        Accessible.name: label
        Keys.onReturnPressed: clicked()
        Keys.onSpacePressed: clicked()
        signal clicked()
        implicitWidth: btnTxt.implicitWidth + 20
        implicitHeight: 36
        color: primary ? "#0f62fe" : (activeState ? "#2f2f2f" : "#262626")
        border.color: activeFocus ? "#f4f4f4" : primary ? "#0f62fe" : (danger ? "#fa4d56" : (activeState ? "#4589ff" : "#393939"))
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
            enabled: parent.enabled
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
            color: "#262626"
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
                            text: "V.O.L.D."
                            Accessible.name: "V.O.L.D. v1.3.7"
                            color: "#f4f4f4"
                            font.family: Spec.TOKENS.fontSans
                            font.pixelSize: 14
                            font.weight: Font.Bold
                            Layout.fillWidth: true
                            elide: Text.ElideRight
                        }
                        Text {
                            Accessible.name: "Void Oriented Linux Dictation"
                            text: "v1.3.7"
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
                        height: root.height < 600 ? 33 : 44
                        activeFocusOnTab: true
                        Keys.onReturnPressed: root.activeTab = modelData.id
                        Keys.onSpacePressed: root.activeTab = modelData.id
                        border.color: activeFocus ? "#f4f4f4" : "transparent"
                        color: root.activeTab === modelData.id ? "#393939" : "transparent"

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
                                elide: Text.ElideRight
                                color: root.activeTab === modelData.id ? "#f4f4f4" : "#c6c6c6"
                                font.family: Spec.TOKENS.fontSans
                                font.pixelSize: 14
                                font.weight: root.activeTab === modelData.id ? Font.Medium : Font.Normal
                                Layout.fillWidth: true
                            }
                            Text {
                                text: modelData.id === "dictionary" ? String(root.dictEntries.length)
                                    : (modelData.id === "snippets" ? String(root.snippetEntries.length)
                                    : (modelData.id === "overview" ? ((root.healthData ? (root.online ? "LIVE" : "OFF") : "?")) : ""))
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
                    visible: root.height >= 620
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
                height: 70
                color: "#161616"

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
                            font.pixelSize: 26
                            font.weight: Font.Normal
                            Layout.fillWidth: true
                            elide: Text.ElideRight
                        }
                        Text {
                            visible: ["overview","diagnostics","teach"].indexOf(root.activeTab) < 0
                            text: root.activeTab === "overview" ? "Recording, daemon status and redacted recent outcomes"
                                : root.activeTab === "diagnostics" ? "Capture, recognition, cleanup and recovery state"
                                : root.activeTab === "teach" ? "Private correction learning and one-step undo"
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

                    Body { visible: !root.toastText; Layout.fillWidth: false; text: "On-device only"; font.pixelSize: 13 }
                }
            }

            // Scrollable tab content
            ScrollView {
                id: contentScroll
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

                    Rectangle {
                        visible: root.confirmAction.length > 0
                        Layout.fillWidth: true
                        implicitHeight: confirmColumn.implicitHeight + 28
                        color: "#2a2a2a"
                        border.color: root.confirmAction === "restart" ? "#fa4d56" : "#f1c21b"
                        border.width: 1
                        ColumnLayout {
                            id: confirmColumn
                            anchors.fill: parent
                            anchors.margins: 14
                            spacing: 8
                            Text {
                                text: root.confirmAction === "restart" ? "Confirm restart"
                                    : root.confirmAction === "reset" ? "Confirm reset"
                                    : root.confirmAction === "undo" ? "Confirm undo"
                                    : root.confirmAction === "stop" ? "Confirm stop"
                                    : "Confirm cancel"
                                color: "#f4f4f4"; font.pixelSize: 14; font.weight: Font.DemiBold
                                font.family: Spec.TOKENS.fontSans; textFormat: Text.PlainText
                            }
                            Text {
                                text: root.confirmAction === "restart" ? "Restart V.O.L.D. and verify a new daemon instance. Current audio will be discarded."
                                    : root.confirmAction === "reset" ? "Clear the paused retry breaker and check worker health. This does not replay discarded audio."
                                    : root.confirmAction === "undo" ? "Undo every correction saved by the last Teach, including any overwritten lessons."
                                    : root.confirmAction === "stop" ? "Stop the current recording and submit through the existing focus checks."
                                    : "Cancel the current recording. Its audio will be discarded."
                                color: "#c6c6c6"; font.pixelSize: 12; wrapMode: Text.WordWrap
                                Layout.fillWidth: true; font.family: Spec.TOKENS.fontSans; textFormat: Text.PlainText
                            }
                            Flow {
                                Layout.fillWidth: true
                                spacing: 8
                                CarbonButton { label: "Cancel"; onClicked: root.confirmAction = "" }
                                CarbonButton {
                                    label: root.confirmAction === "restart" ? "Confirm restart"
                                        : root.confirmAction === "reset" ? "Confirm reset"
                                        : root.confirmAction === "undo" ? "Confirm undo"
                                        : root.confirmAction === "stop" ? "Confirm stop" : "Confirm cancel"
                                    primary: true
                                    danger: root.confirmAction === "restart"
                                    onClicked: root.runConfirmedAction()
                                }
                            }
                        }
                    }

                    // --- OVERVIEW ---
                    ColumnLayout {
                        visible: root.activeTab === "overview"
                        Layout.fillWidth: true
                        spacing: 24
                        Rectangle {
                            Layout.fillWidth: true
                            implicitHeight: hero.implicitHeight + 44
                            color: "#262626"
                            Rectangle { height: parent.height; width: 3; color: root.paused ? "#fa4d56" : root.listening ? "#4589ff" : root.online ? "#42be65" : "#8d8d8d" }
                            ColumnLayout {
                                id: hero
                                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 22 }
                                spacing: 16
                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: 12
                                    Rectangle { implicitWidth: 11; implicitHeight: 11; radius: 6; color: root.paused ? "#fa4d56" : root.listening ? "#4589ff" : root.online ? "#42be65" : "#8d8d8d" }
                                    Body { text: root.headline; font.pixelSize: root.width < 900 ? 22 : 28; color: "#f4f4f4" }
                                    Text {
                                        visible: root.listening || root.processing
                                        text: root.elapsedLabel
                                        font.family: Spec.TOKENS.fontMono
                                        font.pixelSize: 22
                                        color: "#f4f4f4"
                                    }
                                }
                                Body { visible: text.length > 0; text: root.explanation }
                                Row {
                                    id: levels
                                    visible: root.listening && !root.reducedMotion
                                    Layout.fillWidth: true
                                    Layout.preferredHeight: 82
                                    spacing: 3
                                    Repeater {
                                        model: Math.max(1,Math.floor(levels.width/6))
                                        Rectangle {
                                            width: 3
                                            height: Math.max(4, Math.min(80, 110 * (root.samples[root.samples.length - levels.children.length + index + 1] || 0)))
                                            y: (82 - height) / 2
                                            radius: 1
                                            color: index % 4 === 0 ? "#33b1ff" : "#4589ff"
                                        }
                                    }
                                }
                                ProgressBar { visible: root.listening && root.reducedMotion; value: root.model.rms; Layout.fillWidth: true }
                                Line {}
                                RowLayout {
                                    Layout.fillWidth: true
                                    Body {
                                        visible: !root.paused
                                        text: root.listening ? "Microphone  ·  " + Math.round(root.model.rms * 100) + "%" : root.processing ? "Processing on this device" : "On-device dictation"
                                    }
                                    CarbonButton { visible: root.paused; label: "Run Doctor & reset"; primary: true; enabled: root.isDisruptiveActionAllowed(); onClicked: root.requestAction("reset") }
                                    CarbonButton { visible: !root.listening && !root.processing; label: "View diagnostics  →"; onClicked: root.activeTab = "diagnostics" }
                                    CarbonButton { visible: root.listening || root.processing; label: "Cancel"; enabled: !root.actionBusy; onClicked: root.submit("cancel") }
                                    CarbonButton { visible: root.listening; label: "Stop & send"; primary: true; enabled: !root.actionBusy; onClicked: root.submit("stop") }
                                }
                            }
                        }
                        GridLayout {
                            Layout.fillWidth: true
                            columns: root.width < 910 ? 1 : 2
                            columnSpacing: 28
                            rowSpacing: 20
                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.alignment: Qt.AlignTop
                                Layout.preferredWidth: 430
                                spacing: 0
                                RowLayout {
                                    Heading { text: "Recent activity" }
                                    Body { Layout.fillWidth: false; text: "Total time"; font.pixelSize: 12 }
                                }
                                Line {}
                                Body {
                                    visible: !root.outcomesList.length
                                    text: root.online ? "Your next result will appear here." : "Waiting for session activity."
                                    Layout.topMargin: 14
                                }
                                Repeater {
                                    model: root.outcomesList.slice(0,4)
                                    ColumnLayout {
                                        Layout.fillWidth: true
                                        spacing: 0
                                        RowLayout {
                                            Layout.fillWidth: true
                                            Layout.minimumHeight: 46
                                            property var outcome: Spec.lookupOutcome(modelData.outcome)
                                            Text { text: parent.outcome && parent.outcome.icon === "check" ? "✓" : "•"; font.pixelSize: 18; color: parent.outcome ? parent.outcome.accent : "#c6c6c6" }
                                            Body { text: root.outcomeCopy(modelData); color: "#f4f4f4"; font.pixelSize: 13 }
                                            Body { Layout.fillWidth: false; text: root.modeLabel(modelData.mode); font.pixelSize: 12 }
                                            Body { Layout.fillWidth: false; text: typeof modelData.latency_ms === "number" ? (modelData.latency_ms/1000).toFixed(1)+" s" : "—"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 12 }
                                        }
                                        Line {}
                                    }
                                }
                                Body { Layout.topMargin: 14; text: "This session only. No transcript text."; font.pixelSize: 12; color: "#a8a8a8" }
                            }
                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.alignment: Qt.AlignTop
                                Layout.preferredWidth: 320
                                spacing: 0
                                RowLayout {
                                    Heading { text: "System health" }
                                    CarbonButton { label: "Details  →"; onClicked: root.activeTab = "diagnostics" }
                                }
                                Line {}
                                Repeater {
                                    model: root.parts
                                    ColumnLayout {
                                        Layout.fillWidth: true
                                        spacing: 0
                                        RowLayout {
                                            Layout.fillWidth: true
                                            Layout.minimumHeight: 46
                                            Body { text: modelData[0]; color: "#f4f4f4" }
                                            Text { text: "●"; color: ["ready","connected"].indexOf(modelData[1])>=0 ? "#42be65" : ["unavailable","paused","offline"].indexOf(modelData[1])>=0 ? "#ff8389" : "#78a9ff" }
                                            Body { Layout.fillWidth: false; text: root.titleCase(modelData[1]); font.pixelSize: 13 }
                                        }
                                        Line {}
                                    }
                                }
                            }
                        }
                    }

                    // --- DIAGNOSTICS ---
                    ColumnLayout {
                        visible: root.activeTab === "diagnostics"
                        Layout.fillWidth: true
                        spacing: 12
                        Heading { text: root.headline }
                        Body { text: root.explanation; visible: text.length > 0 }
                        Line {}
                        Repeater {
                            model: root.parts.concat([
                                ["Model profile",root.healthData && root.healthData.model_profile || "Unavailable"],
                                ["Graphics processor",root.gpuName + "  ·  " + root.vramText],
                                ["Last failure",root.failureCopy],
                                ["Daemon instance",root.healthData ? root.healthData.instance_id : "Unavailable"],
                                ["Crash protection",root.healthData ? (root.healthData.reset_pending ? "Reset pending" : "5 failures in 60 seconds pause retries") : "Unknown"]
                            ])
                            RowLayout {
                                Layout.fillWidth: true
                                Body { text: modelData[0]; Layout.preferredWidth: 164; Layout.fillWidth: false }
                                Body { text: modelData[1]; color: "#f4f4f4"; horizontalAlignment: Text.AlignRight }
                            }
                        }
                        Line {}
                        Body { text: "Discarded audio is never replayed. If only text cleanup is unavailable, dictation continues with local rules. Commands require the cleanup model." }
                        Flow {
                            Layout.fillWidth: true
                            spacing: 10
                            CarbonButton { label: "Run Doctor & reset"; enabled: root.isDisruptiveActionAllowed(); onClicked: root.requestAction("reset") }
                            CarbonButton { label: "Restart service"; danger: true; enabled: root.isDisruptiveActionAllowed(); onClicked: root.requestAction("restart") }
                        }
                    }

                    // --- TEACH ---
                    ColumnLayout {
                        visible: root.activeTab === "teach"
                        Layout.fillWidth: true
                        spacing: 20
                        Rectangle {
                            Layout.fillWidth: true
                            implicitHeight: optIn.implicitHeight + 32
                            color: "#262626"
                            RowLayout {
                                id: optIn
                                anchors.fill: parent
                                anchors.margins: 16
                                ColumnLayout {
                                    Body { text: "Learn from corrections"; font.pixelSize: 16; font.weight: Font.Medium; color: "#f4f4f4" }
                                    Body { text: "Only when you use the Teach shortcut in your editor." }
                                }
                                Text { text: !root.cfg ? "Unknown" : optSwitch.checked ? "On" : "Off"; color: "#f4f4f4" }
                                Switch {
                                    id: optSwitch
                                    enabled: !!root.cfg
                                    checked: !!(root.cfg && root.cfg.learning && root.cfg.learning.enabled)
                                    Accessible.name: "Learn from corrections"
                                    onToggled: root.updateCfg(c => { if (!c.learning) c.learning = {}; c.learning.enabled = checked; })
                                    indicator: Rectangle {
                                        implicitWidth: 44; implicitHeight: 24; radius: 12
                                        color: optSwitch.checked ? "#198038" : "#525252"
                                        border.color: optSwitch.activeFocus ? "white" : "transparent"
                                        Rectangle { x: optSwitch.checked ? 23 : 3; y: 3; width: 18; height: 18; radius: 9; color: "white" }
                                    }
                                }
                            }
                        }
                        GridLayout {
                            Layout.fillWidth: true
                            columns: root.width < 910 ? 1 : 2
                            columnSpacing: 28
                            rowSpacing: 20
                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.preferredWidth: 420
                                Layout.alignment: Qt.AlignTop
                                spacing: 10
                                Heading { text: "Teach corrections" }
                                Line {}
                                Step { number: "01"; title: "Correct up to eight phrases"; detail: "Leave unchanged words before, between and after edits." }
                                Rectangle {
                                    Layout.fillWidth: true
                                    Layout.leftMargin: 32
                                    implicitHeight: example.implicitHeight + 26
                                    color: "#262626"
                                    ColumnLayout {
                                        id: example
                                        anchors.fill: parent
                                        anchors.margins: 13
                                        spacing: 6
                                        Body { text: "EXAMPLE"; font.family: Spec.TOKENS.fontMono; font.pixelSize: 11 }
                                        Body { textFormat: Text.RichText; text: "Before &nbsp; Open <font color='#ff8389'><s>cash</s></font> and <font color='#ff8389'><s>male</s></font> folders." }
                                        Body { textFormat: Text.RichText; text: "Select &nbsp; <span style='background-color:#0043ce;color:white'>Open <b>cache</b> and <b>mail</b> folders.</span>"; Accessible.name: "Full corrected passage" }
                                    }
                                }
                                Line {}
                                Step { number: "02"; title: "Select the whole corrected passage"; detail: "Select just the text V.O.L.D. pasted, including your edits. Stay in the same window." }
                                Line {}
                                Step { number: "03"; title: "Press the shortcut within 60 seconds"; detail: "The timer starts when the text is pasted." }
                                Body { Layout.leftMargin: 32; font.family: Spec.TOKENS.fontMono; color: "#f4f4f4"; text: "Super + Alt + T   ·   Example binding" }
                            }
                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.preferredWidth: 330
                                Layout.alignment: Qt.AlignTop
                                spacing: 10
                                Heading { text: "Last attempt" }
                                Rectangle {
                                    Layout.fillWidth: true
                                    implicitHeight: lesson.implicitHeight + 34
                                    color: "#262626"
                                    Rectangle { width: 3; height: parent.height; color: root.teachResult[2] }
                                    ColumnLayout {
                                        id: lesson
                                        anchors.fill: parent
                                        anchors.margins: 17
                                        spacing: 10
                                        Body { text: root.teachResult[0]; font.pixelSize: 18; color: "#f4f4f4"; font.weight: Font.Medium }
                                        Body { text: root.teachResult[1] }
                                        CarbonButton { visible: !!root.healthData && root.healthData.can_undo; label: "Undo last Teach"; enabled: root.isDisruptiveActionAllowed(); onClicked: root.requestAction("undo") }
                                    }
                                }
                                Body { text: "Use Dictionary for changes at the start or end, or if your editor cannot share selected text." }
                                CarbonButton { label: "Open Dictionary  →"; onClicked: root.activeTab = "dictionary" }
                                Line {}
                                Body { text: "Selection is never shown here."; color: "#a8a8a8"; font.pixelSize: 12 }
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
                                Text { text: root.legacyLimit ? "LIMIT REDUCED TO 120s / IDLE UNLOAD (sec)" : "MAX UTTERANCE (5–120s) / IDLE UNLOAD (sec)"; color: "#8d8d8d"; font.pixelSize: 10 }
                                RowLayout {
                                    Layout.fillWidth: true; spacing: 8
                                    CarbonInput {
                                        Layout.fillWidth: true
                                        text: root.cfg ? String(root.cfg.general.max_utterance_sec) : "120"
                                        onTextEdited: { var n = /^\d+$/.test(text) ? Number(text) : 0; root.updateCfg(c => { c.general.max_utterance_sec = n; }); }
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
                                            root.addDictEntry(dictSpokenIn.text, dictCanonIn.text, dictCiChk.checked);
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
                                            root.addSnippetEntry(snipTrigIn.text, snipBodyIn.text);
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
                        Rectangle {
                            Layout.fillWidth: true; implicitHeight: ltCol.implicitHeight + 28; color: "#262626"; border.color: "#393939"; border.width: 1
                            ColumnLayout {
                                id: ltCol; anchors.fill: parent; anchors.margins: 14; spacing: 8
                                Text { text: "LIVE TRANSCRIPT"; color: "#8d8d8d"; font.pixelSize: 10 }
                                CheckBox {
                                    Layout.fillWidth: true
                                    text: "Show live transcription while recording"
                                    checked: root.cfg && root.cfg.live_transcript ? Boolean(root.cfg.live_transcript.enabled) : false
                                    onToggled: root.updateCfg(c => { if (!c.live_transcript) c.live_transcript = {}; c.live_transcript.enabled = checked; })
                                    contentItem: Text { text: parent.text; color: "#f4f4f4"; font.pixelSize: 12; leftPadding: parent.indicator.width + 6; verticalAlignment: Text.AlignVCenter; wrapMode: Text.WordWrap }
                                }
                                Text { text: "Provisional segment text in the status bar while you speak. Display only: never saved, logged, or delivered. Save settings, then restart the service, to apply."; color: "#8d8d8d"; font.pixelSize: 11; wrapMode: Text.WordWrap; Layout.fillWidth: true }
                                Text { text: "Silence hangover (ms)"; color: "#c6c6c6"; font.pixelSize: 11 }
                                CarbonInput { Layout.fillWidth: true; text: root.cfg && root.cfg.live_transcript ? String(root.cfg.live_transcript.silence_hangover_ms) : "700"; onTextEdited: { var n = parseInt(text); if (isFinite(n)) root.updateCfg(c => { if (!c.live_transcript) c.live_transcript = {}; c.live_transcript.silence_hangover_ms = n; }); } }
                                Text { text: "Max segment (seconds)"; color: "#c6c6c6"; font.pixelSize: 11 }
                                CarbonInput { Layout.fillWidth: true; text: root.cfg && root.cfg.live_transcript ? String(root.cfg.live_transcript.max_segment_sec) : "15"; onTextEdited: { var n = parseInt(text); if (isFinite(n)) root.updateCfg(c => { if (!c.live_transcript) c.live_transcript = {}; c.live_transcript.max_segment_sec = n; }); } }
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
                visible: root.dirty
                Layout.fillWidth: true
                height: 46
                color: "#262626"
                Rectangle { anchors.left: parent.left; anchors.right: parent.right; anchors.top: parent.top; height: 1; color: "#393939" }

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 20
                    anchors.rightMargin: 20
                    spacing: 10
                    Text {
                        text: root.dirty ? "Unsaved changes" : ("Config clean · " + root.cfgPath + " (0600)")
                        color: root.dirty ? "#f1c21b" : "#c6c6c6"
                        font.family: Spec.TOKENS.fontMono
                        font.pixelSize: 11
                        Layout.fillWidth: true
                        elide: Text.ElideRight
                    }
                    CarbonButton { label: "Revert"; onClicked: root.revertConfig() }
                    CarbonButton { label: "Save settings"; primary: true; onClicked: root.saveConfig() }
                }
            }
        }
    }
}
