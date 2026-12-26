.pragma library

var TOKENS = {
  surface: "#262626",
  border: "#393939",
  textPrimary: "#f4f4f4",
  textSecondary: "#c6c6c6",
  accentListening: "#4589ff",
  accentCommand: "#a56eff",
  accentProcessing: "#33b1ff",
  supportSuccess: "#42be65",
  supportWarning: "#f1c21b",
  supportError: "#fa4d56",
  fontSans: "IBM Plex Sans",
  fontMono: "IBM Plex Mono",
  fontSizePx: 12,
  minHeightPx: 36,
  maxWidthPx: 420,
  padX: 16,
  padY: 8,
  gapPx: 12,
  bottomMarginPx: 24,
  leftAccentPx: 3,
  progressHeightPx: 2,
  enterMs: 150,
  exitMs: 110,
  waveformHz: 30
};

var TRANSIENTS = {
  SPEECH_PAUSED: { copy: "Speech paused. Check V.O.L.D.", icon: "warning", accent: "#fa4d56", destination: "none", duration_ms: 5000 },
  CLEANUP_PAUSED: { copy: "Cleanup paused. Check V.O.L.D.", icon: "warning", accent: "#f1c21b", destination: "none", duration_ms: 5000 },
  COLD_WARMUP: { copy: "Warming up...", icon: "info", accent: "#33b1ff", destination: "none", duration_ms: null },
  MAX_UTTERANCE_WARNING: { copy: "Recording limit approaching", icon: "warning", accent: "#f1c21b", destination: "none", duration_ms: 2000 },
  BUSY: { copy: "Busy", icon: "warning", accent: "#f1c21b", destination: "none", duration_ms: 1500 }
};

var OUTCOMES = {
  PASTE_DISPATCHED: { copy: "Text sent.", icon: "check", accent: "#42be65", destination: "window_paste", duration_ms: 1200 },
  TYPED_DIRECTLY: { copy: "Typed directly.", icon: "check", accent: "#42be65", destination: "window_keys", duration_ms: 1200 },
  COMMAND_COPIED: { copy: "Command result copied.", icon: "copy", accent: "#42be65", destination: "clipboard", duration_ms: 2500 },
  CANCELLED: { copy: "Cancelled.", icon: "stop", accent: "#c6c6c6", destination: "discarded", duration_ms: 1500 },
  NO_SPEECH: { copy: "No speech detected.", icon: "info", accent: "#c6c6c6", destination: "none", duration_ms: 1500 },
  DISPATCH_ABORTED_CLIPBOARD_CHANGED: { copy: "Clipboard changed. Paste aborted.", icon: "warning", accent: "#f1c21b", destination: "discarded", duration_ms: 3500 },
  COMMAND_ABORTED_CLIPBOARD_CHANGED: { copy: "Clipboard changed. Result discarded.", icon: "warning", accent: "#f1c21b", destination: "discarded", duration_ms: 4000 },
  COMMAND_EMPTY_CLIPBOARD: { copy: "Clipboard is empty.", icon: "warning", accent: "#f1c21b", destination: "none", duration_ms: 3000 },
  COMMAND_NON_TEXT_CLIPBOARD: { copy: "Clipboard has no text.", icon: "warning", accent: "#f1c21b", destination: "none", duration_ms: 3000 },
  COMMAND_BLOCKED_SENSITIVE_CLIPBOARD: { copy: "Secret clipboard blocked.", icon: "shield", accent: "#fa4d56", destination: "none", duration_ms: 3500 },
  PRIVACY_ABORTED_POST_STAGE: { copy: "Window became private. Paste aborted.", icon: "shield", accent: "#fa4d56", destination: "discarded", duration_ms: 4000 },
  TARGET_LOST_DISCARDED: { copy: "Target lost focus. Dictation discarded.", icon: "warning", accent: "#f1c21b", destination: "discarded", duration_ms: 4000 },
  TARGET_LOST_ABORTED_POST_STAGE: { copy: "Target lost focus. Paste aborted.", icon: "warning", accent: "#f1c21b", destination: "discarded", duration_ms: 4000 },
  FOCUS_CHANGED_COPIED: { copy: "Focus changed. Text copied.", icon: "copy", accent: "#f1c21b", destination: "clipboard", duration_ms: 3500 },
  RECOVERY_BLOCKED_RICH_CLIPBOARD: { copy: "Rich clipboard protected. Text discarded.", icon: "shield", accent: "#f1c21b", destination: "discarded", duration_ms: 4000 },
  FOCUS_CHANGED_DISCARDED: { copy: "Private dictation discarded.", icon: "shield", accent: "#fa4d56", destination: "discarded", duration_ms: 4000 },
  PARTIAL_TYPING_ABORTED: { copy: "Focus lost. Partial text typed.", icon: "error", accent: "#fa4d56", destination: "partial_keys", duration_ms: 4500 },
  PARTIAL_TYPING_CANCELLED: { copy: "Cancelled. Partial text typed.", icon: "stop", accent: "#f1c21b", destination: "partial_keys", duration_ms: 3500 },
  COMMAND_TIMEOUT: { copy: "Command timed out. Clipboard unchanged.", icon: "error", accent: "#fa4d56", destination: "none", duration_ms: 4500 },
  COMMAND_INVALID_OUTPUT: { copy: "Command failed. Clipboard unchanged.", icon: "error", accent: "#fa4d56", destination: "none", duration_ms: 4500 },
  SELECTION_TOO_LARGE: { copy: "Input too large. Unchanged.", icon: "error", accent: "#fa4d56", destination: "none", duration_ms: 4000 },
  PRIVACY_BLOCKED: { copy: "Blocked in private window.", icon: "shield", accent: "#fa4d56", destination: "none", duration_ms: 3500 },
  PRIVACY_NO_DIRECT_BACKEND: { copy: "Private typing unavailable. Discarded.", icon: "shield", accent: "#fa4d56", destination: "discarded", duration_ms: 4000 },
  MIC_UNAVAILABLE: { copy: "Microphone unavailable.", icon: "error", accent: "#fa4d56", destination: "none", duration_ms: 3500 },
  DEVICE_DISCONNECTED: { copy: "Input device lost. Aborted.", icon: "error", accent: "#fa4d56", destination: "discarded", duration_ms: 3500 },
  TRANSCRIPTION_FAILED: { copy: "Transcription failed. Try again.", icon: "error", accent: "#fa4d56", destination: "discarded", duration_ms: 4000 },
  CLEANUP_FAILED: { copy: "Formatting failed. Nothing sent.", icon: "error", accent: "#fa4d56", destination: "discarded", duration_ms: 4000 },
  CAPTURE_FAILED: { copy: "Audio capture failed. Try again.", icon: "error", accent: "#fa4d56", destination: "discarded", duration_ms: 4000 },
  ASR_CRASH: { copy: "Speech engine crashed. Restarting.", icon: "error", accent: "#fa4d56", destination: "discarded", duration_ms: 4000 },
  ASR_TIMEOUT: { copy: "Speech engine timed out. Restarting.", icon: "error", accent: "#fa4d56", destination: "discarded", duration_ms: 4000 },
  CUDA_UNAVAILABLE: { copy: "GPU unavailable. Check CUDA.", icon: "error", accent: "#fa4d56", destination: "discarded", duration_ms: 4500 },
  LLM_UNAVAILABLE: { copy: "Language model offline. Command aborted.", icon: "error", accent: "#fa4d56", destination: "none", duration_ms: 4500 },
  NO_TARGET_WINDOW: { copy: "No target window. Not started.", icon: "warning", accent: "#f1c21b", destination: "none", duration_ms: 3000 }
};

function lookupState(state, mode, chunkCurrent, chunkTotal) {
  if (state === "LISTENING_PTT" || state === "LISTENING_TOGGLE") {
    return { copy: "Listening", icon: "mic_dot", accent: "#4589ff", destination: "none", duration_ms: null };
  }
  if (state === "LISTENING_CMD_DRAFT" || state === "LISTENING_CMD_CLIP") {
    return { copy: "Command", icon: "terminal", accent: "#a56eff", destination: "none", duration_ms: null };
  }
  if (state === "TRANSCRIBING" || state === "FORMATTING" || state === "STAGING_DISPATCH" || state === "TYPING_IN_PROGRESS") {
    var copy = (chunkTotal && chunkTotal > 1 && chunkCurrent > 0)
      ? ("Formatting " + chunkCurrent + "/" + chunkTotal + "...")
      : "Processing...";
    return { copy: copy, icon: "spinner", accent: "#33b1ff", destination: "none", duration_ms: null };
  }
  return null;
}

function lookupTransient(code) {
  return TRANSIENTS[code] || null;
}

function lookupOutcome(outcome) {
  return OUTCOMES[outcome] || null;
}

if (typeof module !== "undefined" && module.exports) {
  module.exports = {
    TOKENS: TOKENS,
    TRANSIENTS: TRANSIENTS,
    OUTCOMES: OUTCOMES,
    lookupState: lookupState,
    lookupTransient: lookupTransient,
    lookupOutcome: lookupOutcome
  };
}
