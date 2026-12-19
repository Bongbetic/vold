import QtQuick
import Quickshell
import Quickshell.Io
import qs.Services

Item {
    id: root

    property var pluginService: null
    property string trigger: "v"
    property var cachedSnippets: []
    property var cachedDict: []

    signal itemsChanged()

    Component.onCompleted: {
        if (pluginService) {
            trigger = pluginService.loadPluginData("voldStatusBar", "trigger", "v");
        }
        refreshCache();
    }

    function refreshCache() {
        if (!snipProc.running) snipProc.running = true;
        if (!dictProc.running) dictProc.running = true;
    }

    Process {
        id: snipProc
        command: ["voldctl", "snippet", "list"]
        stdout: StdioCollector {
            onStreamFinished: {
                try {
                    var parsed = JSON.parse(text);
                    if (parsed && parsed.data && Array.isArray(parsed.data.entries)) {
                        root.cachedSnippets = parsed.data.entries;
                        root.itemsChanged();
                    }
                } catch (err) {}
            }
        }
    }

    Process {
        id: dictProc
        command: ["voldctl", "dict", "list"]
        stdout: StdioCollector {
            onStreamFinished: {
                try {
                    var parsed = JSON.parse(text);
                    if (parsed && parsed.data && Array.isArray(parsed.data.entries)) {
                        root.cachedDict = parsed.data.entries;
                        root.itemsChanged();
                    }
                } catch (err) {}
            }
        }
    }

    function getItems(query) {
        var baseItems = [
            {
                name: "Start / Stop Dictation",
                icon: "material:mic",
                comment: "voldctl toggle",
                action: "cmd:voldctl:toggle",
                categories: ["V.O.L.D."]
            },
            {
                name: "Voice Command (--draft)",
                icon: "material:terminal",
                comment: "Generate new text from spoken instruction",
                action: "cmd:voldctl:command:--draft",
                categories: ["V.O.L.D."]
            },
            {
                name: "Voice Command (--from-clipboard)",
                icon: "material:content_paste",
                comment: "Transform clipboard text using voice instruction",
                action: "cmd:voldctl:command:--from-clipboard",
                categories: ["V.O.L.D."]
            },
            {
                name: "Cancel Active Utterance",
                icon: "material:stop",
                comment: "voldctl cancel",
                action: "cmd:voldctl:cancel",
                categories: ["V.O.L.D."]
            },
            {
                name: "Open V.O.L.D. Dashboard",
                icon: "material:tune",
                comment: "Configure hotkeys, dictionary, snippets, profiles & privacy",
                action: "cmd:vold-dashboard",
                categories: ["V.O.L.D."]
            },
            {
                name: "Run Doctor",
                icon: "material:health_and_safety",
                comment: "Verify Wayland, Niri, PipeWire, CUDA, models & daemon",
                action: "cmd:voldctl:doctor",
                categories: ["V.O.L.D."]
            },
            {
                name: "Restart V.O.L.D. Service",
                icon: "material:restart_alt",
                comment: "sv restart ~/.local/service/vold",
                action: "restart",
                categories: ["V.O.L.D."]
            }
        ];

        for (var i = 0; i < root.cachedSnippets.length; i++) {
            var s = root.cachedSnippets[i];
            if (!s.enabled) continue;
            baseItems.push({
                name: "Snippet: " + s.trigger_norm,
                icon: "material:short_text",
                comment: String(s.body || "").replace(/\n/g, " ↵ "),
                action: "copy:" + String(s.body || ""),
                categories: ["V.O.L.D. Snippets"]
            });
        }

        for (var j = 0; j < root.cachedDict.length; j++) {
            var d = root.cachedDict[j];
            baseItems.push({
                name: "Dict: " + d.spoken_norm + " → " + d.canonical,
                icon: "material:spellcheck",
                comment: d.case_insensitive ? "Case-insensitive replacement" : "Exact case replacement",
                action: "copy:" + String(d.canonical || ""),
                categories: ["V.O.L.D. Dictionary"]
            });
        }

        var q = String(query || "").trim().toLowerCase();
        if (q.length === 0) return baseItems;
        return baseItems.filter(function(item) {
            return item.name.toLowerCase().indexOf(q) !== -1 ||
                   item.comment.toLowerCase().indexOf(q) !== -1;
        });
    }

    function executeItem(item) {
        if (!item || !item.action) return;
        var act = String(item.action);
        if (act === "restart") {
            Quickshell.execDetached(["sv", "restart", Quickshell.env("HOME") + "/.local/service/vold"]);
            return;
        }
        if (act.indexOf("copy:") === 0) {
            Quickshell.execDetached(["dms", "cl", "copy", act.slice(5)]);
            return;
        }
        if (act.indexOf("cmd:") === 0) {
            var parts = act.slice(4).split(":");
            Quickshell.execDetached(parts);
            return;
        }
    }

    onTriggerChanged: {
        if (pluginService) {
            pluginService.savePluginData("voldStatusBar", "trigger", trigger);
        }
    }
}
