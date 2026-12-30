.pragma library

var _spec = null;
if (typeof require === "function") {
  _spec = require("./StatusSpec.js");
}

function _getSpec(specArg) {
  return specArg || _spec;
}

function createInitialState() {
  return {
    visible: false,
    status_known: false,
    state: "IDLE",
    mode: null,
    utterance_id: null,
    profile: null,
    app_id: null,
    sensitive: false,
    output: "",
    rms: 0.0,
    chunk_current: 0,
    chunk_total: 1,
    active_notices: [],
    outcome_view: null,
    fallback_badge: false,
    copy: "",
    detail: "",
    icon: "info",
    accent: "#4589ff",
    show_waveform: false,
    show_progress: false,
    live_text: "",
    live_utterance_id: null,
    live_last_segment: null
  };
}

function resolveOutput(eventOutput, connectedOutputs) {
  var list = Array.isArray(connectedOutputs) ? connectedOutputs : [];
  if (eventOutput && typeof eventOutput === "string" && eventOutput.length > 0) {
    if (list.length === 0 || list.indexOf(eventOutput) !== -1) {
      return eventOutput;
    }
  }
  return list.length > 0 ? list[0] : "";
}

function cloneModel(m) {
  return {
    visible: m.visible,
    status_known: m.status_known === true,
    state: m.state,
    mode: m.mode,
    utterance_id: m.utterance_id,
    profile: m.profile,
    app_id: m.app_id,
    sensitive: m.sensitive,
    output: m.output,
    rms: m.rms,
    chunk_current: m.chunk_current,
    chunk_total: m.chunk_total,
    active_notices: m.active_notices.slice(),
    outcome_view: m.outcome_view ? Object.assign({}, m.outcome_view) : null,
    fallback_badge: m.fallback_badge,
    copy: m.copy,
    detail: m.detail,
    icon: m.icon,
    accent: m.accent,
    show_waveform: m.show_waveform,
    show_progress: m.show_progress,
    live_text: m.live_text || "",
    live_utterance_id: (m.live_utterance_id === undefined ? null : m.live_utterance_id),
    live_last_segment: (m.live_last_segment === undefined ? null : m.live_last_segment)
  };
}

function applyPresentation(next, spec) {
  var warm = next.active_notices.find(function(n) { return n.code === "COLD_WARMUP"; });
  next.detail = warm ? warm.copy : "";
  if (next.outcome_view) {
    next.visible = true;
    next.copy = next.outcome_view.copy;
    next.icon = next.outcome_view.icon;
    next.accent = next.outcome_view.accent;
    next.fallback_badge = next.outcome_view.fallback_used === true;
    next.show_waveform = false;
    next.show_progress = false;
    return;
  }
  var st = spec.lookupState(next.state, next.mode, next.chunk_current, next.chunk_total);
  if (st) {
    next.visible = true;
    next.copy = st.copy;
    next.icon = st.icon;
    next.accent = st.accent;
    next.fallback_badge = false;
    next.show_waveform = (next.state === "LISTENING_PTT" || next.state === "LISTENING_TOGGLE");
    next.show_progress = (next.state === "TRANSCRIBING" || next.state === "FORMATTING" || next.state === "STAGING_DISPATCH");
    return;
  }
  next.fallback_badge = false;
  next.show_waveform = false;
  next.show_progress = false;
  if (next.active_notices.length > 0) {
    var top = next.active_notices[next.active_notices.length - 1];
    next.visible = true;
    next.copy = top.copy;
    if (top.code === "COLD_WARMUP") next.detail = "";
    next.icon = top.icon;
    next.accent = top.accent;
  } else {
    next.visible = false;
    next.copy = "";
  }
}

function applyEvent(model, event, connectedOutputs, specArg) {
  var spec = _getSpec(specArg);
  if (!event || typeof event !== "object" || typeof event.event !== "string") {
    return { model: model, outcome_duration_ms: null, notice_duration_ms: null };
  }
  var next = cloneModel(model);
  var outcomeDurationMs = null;
  var noticeDurationMs = null;

  switch (event.event) {
    case "state_snapshot":
    case "state_changed": {
      if (event.event === "state_snapshot") next.status_known = true;
      next.state = event.state || "IDLE";
      next.mode = event.mode || null;
      next.utterance_id = (event.utterance_id === undefined || event.utterance_id === null) ? null : event.utterance_id;
      next.profile = event.profile || null;
      next.sensitive = Boolean(event.sensitive);
      // Defense-in-depth (`R4`, SRS §8.3): never retain app_id when sensitive.
      next.app_id = next.sensitive ? null : (event.app_id || null);
      if (event.output !== undefined) {
        next.output = resolveOutput(event.output, connectedOutputs);
      }
      if (event.event === "state_snapshot" || next.state !== "IDLE") {
        next.outcome_view = null;
      }
      if (next.state === "LISTENING_PTT" || next.state === "LISTENING_TOGGLE" || next.state === "IDLE") {
        next.chunk_current = 0;
        next.chunk_total = 1;
      }
      if (next.state !== "LISTENING_PTT" && next.state !== "LISTENING_TOGGLE" &&
          next.state !== "LISTENING_CMD_DRAFT" && next.state !== "LISTENING_CMD_CLIP") {
        next.rms = 0.0;
      }
      // Live text (§8): cleared on sensitive, idle, or utterance change.
      if (next.sensitive || next.state === "IDLE" ||
          (next.live_utterance_id !== null && next.live_utterance_id !== next.utterance_id)) {
        next.live_text = "";
        next.live_utterance_id = null;
        next.live_last_segment = null;
      }
      applyPresentation(next, spec);
      break;
    }
    case "audio_level": {
      if (next.utterance_id !== null && event.utterance_id === next.utterance_id) {
        var rms = Number(event.rms);
        if (isFinite(rms)) {
          next.rms = Math.max(0.0, Math.min(1.0, rms));
        }
      }
      break;
    }
    case "partial_transcript": {
      var pUid = Number(event.utterance_id);
      var pSeg = Number(event.segment_id);
      var pText = typeof event.text === "string" ? event.text : "";
      if (!next.sensitive && pText.length > 0 && isFinite(pUid) && isFinite(pSeg) &&
          (next.utterance_id === null || pUid === next.utterance_id) &&
          (next.live_utterance_id === null || pUid === next.live_utterance_id) &&
          (next.live_last_segment === null || pSeg > next.live_last_segment)) {
        if (next.live_text.length > 0 && next.live_text.charAt(next.live_text.length - 1) !== " ") {
          next.live_text += " ";
        }
        next.live_text += pText;
        next.live_utterance_id = pUid;
        next.live_last_segment = pSeg;
      }
      break;
    }
    case "chunk_progress": {
      if (next.utterance_id === null || event.utterance_id === next.utterance_id) {
        next.chunk_current = Number(event.current_chunk) || 0;
        next.chunk_total = Number(event.total_chunks) || 1;
        applyPresentation(next, spec);
      }
      break;
    }
    case "transient_notice": {
      var nSpec = spec.lookupTransient(event.code);
      if (nSpec) {
        var uid = (event.utterance_id === undefined || event.utterance_id === null) ? null : event.utterance_id;
        next.active_notices = next.active_notices.filter(function(n) {
          return !(n.code === event.code && n.utterance_id === uid);
        });
        // A burst of timed warnings must never evict persistent readiness.
        if (next.active_notices.length >= 8) {
          var oldest = next.active_notices.findIndex(function(n) {
            return !(n.code === "COLD_WARMUP" && n.utterance_id === 0);
          });
          next.active_notices.splice(oldest, 1);
        }
        next.active_notices.push({
          code: event.code,
          utterance_id: uid,
          expires: nSpec.duration_ms ? Date.now() + nSpec.duration_ms : null,
          copy: nSpec.copy,
          icon: nSpec.icon,
          accent: nSpec.accent,
          duration_ms: (event.duration_ms === undefined) ? nSpec.duration_ms : event.duration_ms
        });
        if (event.output !== undefined) {
          next.output = resolveOutput(event.output, connectedOutputs);
        }
        noticeDurationMs = nSpec.duration_ms;
        applyPresentation(next, spec);
      }
      break;
    }
    case "transient_cleared": {
      next.active_notices = next.active_notices.filter(function(n) {
        return !(n.code === event.code && n.utterance_id === event.utterance_id);
      });
      applyPresentation(next, spec);
      break;
    }
    case "utterance_completed": {
      var oSpec = spec.lookupOutcome(event.outcome);
      if (oSpec) {
        var compUid = (event.utterance_id === undefined || event.utterance_id === null) ? null : event.utterance_id;
        // SRS §8.3 / AT-47: independently drop every open notice for this utterance_id.
        if (compUid !== null) {
          next.active_notices = next.active_notices.filter(function(n) {
            return n.utterance_id !== compUid;
          });
        }
        next.state = "IDLE";
        next.mode = null;
        next.utterance_id = null;
        next.live_text = "";
        next.live_utterance_id = null;
        next.live_last_segment = null;
        next.rms = 0.0;
        next.chunk_current = 0;
        next.chunk_total = 1;
        next.output = resolveOutput(event.output, connectedOutputs);
        next.outcome_view = {
          code: event.outcome,
          copy: oSpec.copy,
          icon: oSpec.icon,
          accent: oSpec.accent,
          destination: oSpec.destination,
          duration_ms: oSpec.duration_ms,
          fallback_used: event.fallback_used === true,
          fallback_reason: event.fallback_reason || null
        };
        outcomeDurationMs = oSpec.duration_ms;
        applyPresentation(next, spec);
      }
      break;
    }
  }

  return {
    model: next,
    outcome_duration_ms: outcomeDurationMs,
    notice_duration_ms: noticeDurationMs
  };
}

function expireNotices(model, spec, now) {
  var live = model.active_notices.filter(function(n) { return !n.expires || n.expires > now; });
  if (live.length === model.active_notices.length) return model;
  var next = cloneModel(model);
  next.active_notices = live;
  applyPresentation(next, spec);
  return next;
}

function dismissOutcome(model, specArg) {
  var next = cloneModel(model);
  next.outcome_view = null;
  applyPresentation(next, _getSpec(specArg));
  return next;
}

function barBadge(model) {
  if (!model || typeof model !== "object") {
    return { label: "V.O.L.D. · UNKNOWN", dotColor: "#8d8d8d", chip: "UNKNOWN", accent: "#8d8d8d" };
  }
  if (!model.status_known) {
    return { label: "V.O.L.D. · UNKNOWN", dotColor: "#8d8d8d", chip: "UNKNOWN", accent: "#8d8d8d" };
  }
  if (model.outcome_view && model.outcome_view.accent === "#fa4d56") {
    return { label: "V.O.L.D. · ERR", dotColor: "#fa4d56", chip: "ERROR", accent: "#fa4d56" };
  }
  switch (model.state) {
    case "LISTENING_PTT":
    case "LISTENING_TOGGLE":
      return { label: "V.O.L.D. · REC", dotColor: "#4589ff", chip: "LISTENING", accent: "#4589ff" };
    case "LISTENING_CMD_DRAFT":
    case "LISTENING_CMD_CLIP":
      return { label: "V.O.L.D. · CMD", dotColor: "#a56eff", chip: "COMMAND", accent: "#a56eff" };
    case "TRANSCRIBING":
    case "FORMATTING":
    case "STAGING_DISPATCH":
    case "TYPING_IN_PROGRESS":
      return { label: "V.O.L.D. · RUN", dotColor: "#33b1ff", chip: "PROCESSING", accent: "#33b1ff" };
    default:
      if (model.active_notices && model.active_notices.some(function(n) { return n.code === "COLD_WARMUP"; })) {
        return { label: "V.O.L.D. · WARMING", dotColor: "#33b1ff", chip: "WARMING", accent: "#33b1ff" };
      }
      return { label: "V.O.L.D. · IDLE", dotColor: "#42be65", chip: "IDLE", accent: "#42be65" };
  }
}

if (typeof module !== "undefined" && module.exports) {
  module.exports = {
    createInitialState: createInitialState,
    resolveOutput: resolveOutput,
    applyEvent: applyEvent,
    dismissOutcome: dismissOutcome,
    expireNotices: expireNotices,
    barBadge: barBadge
  };
}
