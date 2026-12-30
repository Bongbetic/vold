# Watchdog table (plan D4, ticket T3)

One row per blocking wait in production code: `site | deadline source |
cancel/reap action | outcome | test`. New waits without a row fail review.
Deadlines/evidence are content-free; no transcript text appears here.

| Site | Deadline source | Cancel / reap | Outcome | Test |
| --- | --- | --- | --- | --- |
| ASR transcribe (`supervision/asr.rs`, `vold-asr`) | `asr.transcribe_timeout_base_ms` (3000) + `transcribe_timeout_per_audio_sec_ms` (100) per audio second (`config.rs` validate > 0) | cooperative `AtomicBool` cancel, then `ManagedAsr::force_reap` after grace | `AsrTimeout`/`AsrCrashed`, breaker `record_crash`, next utterance unaffected | `managed_stage_timeout_can_reap_restart_and_deliver_next_utterance` (`crates/vold/tests/pipeline.rs`) |
| ASR warmup / prewarm | `asr.warmup_timeout_ms` (10000) | same reap path; breaker-open press/prewarm spawns nothing | `CudaUnavailable`/`Timeout` fault cleared when no utterance active (no poison) | prewarm tests in `crates/vold/tests/pipeline.rs` |
| ASR warm-on-press (T7.1) | warmup timeout above | breaker-closed check before spawn (`DaemonPipeline::warm_on_press`) | no-op when breaker open | `warm_on_press_*` pipeline tests |
| llama-server HTTP (Stage 2) | dictation budgets 1.5 s (<5 s) / 3.5 s (≤15 s) / 6 s per chunk; only a token-verified chunk plan may extend (`cleanup/engine.rs`) | `CancellationHandle` latch | rules fallback with `FallbackReason`, never blocks final delivery beyond budget | `crates/vold/tests/cleanup.rs` |
| llama spawn/health polls | 50 ms connect polls bounded by caller `Deadline` (`supervision/llama.rs`) | `WorkerRecovery` backoff 1 s..30 s, breaker opens after 5 exits/60 s | breaker open → rules-only dictation until explicit reset | llama supervision tests in `crates/vold/tests/pipeline.rs` |
| Worker child wait/kill | `CANCEL_GRACE` 500 ms cooperative, then force reap at shutdown deadline (`bin/vold.rs`) | SIGTERM → grace → `force_reap` (SIGTERM-ignoring child still reaped) | clean shutdown, no zombies | `shutdown_gives_cooperative_cleanup_grace_before_force_reap`, `shutdown_forces_reap_when_cleanup_misses_grace`, `registry_force_reaps_sigterm_ignoring_child` (`bin/vold.rs` tests) |
| Desktop fault injection (T3.5) | per-site deadlines above | fake Wayland/Niri peers stall or drop; daemon must fail/reattach bounded, never hang or replay | `DATA_CONTROL_UNAVAILABLE` / session reattach | `acceptance/recovery/desktop_faults.py` (`test_wayland_timeout`, `test_wayland_peer_stalls_handshake_bounded`, `test_external_supervisor`), `niri_client_disconnect_and_reattach_restores_session` (`crates/vold/tests/session.rs`) |
| Teach focus verify + selection read | 150 ms total (`daemon.rs::learn_with_focus_clock`), 60 s candidate window | no reap needed; candidate retained on retryable failure, taken only on success/terminal expiry | `LEARN_CONTEXT`/`LEARN_SELECTION` with detailed `teach_last_code`; `teach_context_deadline_count` counter | `failed_learn_attempt_preserves_candidate_for_retry_within_window`, `disabled_learn_attempt_does_not_consume_candidate` |
| Clipboard snapshot/primary reads (delivery) | remaining caller deadline; bounded `O_NONBLOCK` poll for restorable snapshot | restore-or-clear staged clipboard on failure (`REQ-INJ-04`) | `TargetLostDiscarded` (never `PasteDispatched` on paste error) | `crates/vold/tests/delivery.rs`, desktop integration tests |
| Wayland data-control transfers | transfer cap 8 concurrent; fd set `O_NONBLOCK` | cancel tokens per source; lock-poison recovery via `into_inner()` (T3 audit) | paste aborted fail-closed, clipboard restored/cleared | `crates/vold/tests/delivery.rs` |
| PipeWire capture start/finish | `START_TIMEOUT`/`FINISH_TIMEOUT` 500 ms (`capture/pipewire_process.rs`) | source cancel; PCM lease scrubbed on every path | `CaptureFailed`/`NoSpeech`/`DeviceDisconnected` | `crates/vold/tests/capture.rs` |
| Niri session connect/read | `privacy.layer_poll_interval_ms` (50) event poll; connect on blocking thread with channel result | session reattach on drop; never replay discarded speech | `DeviceDisconnected`/`MicUnavailable` degraded, then recovery | `crates/vold/tests/session.rs`, recovery tests |
| SQLite (store) | `busy_timeout` 10 ms, WAL (`store/sqlite.rs`) | typed `StoreError`; Teach save is one transaction | `LEARN_STORAGE` / recoverable store errors, no partial Teach | `crates/vold/tests/store.rs`, daemon Teach tests |
| Control socket (`ctl.sock`) | 1 s read timeout per `poll_once`; bounded frame size | per-connection deadline, server loop continues | malformed/oversized request rejected, daemon survives | `crates/vold/tests/ipc.rs` |
| Events socket (`events.sock`) | 50 ms write timeout (`ipc/events.rs`) | slow consumer dropped, broadcaster continues | event loss only for that consumer | `crates/vold/tests/ipc.rs` |
| Daemon main-loop stall | 500 ms iteration budget (`DesktopDaemon::note_loop_iteration`, called from `tick_capture_limit`) | detection only — no self-kill (runit restarts) | content-free `stall_count`/`last_stall_ms` in status health | `loop_stall_detector_records_content_free_bucket` |
| Segment partial ASR queue (T5) | per-segment deadline = `asr_base` + per-second × segment seconds, pump-owned | final request cancels in-flight + queued partials (`reclaim_live_partial_blocking` in `finish_stage`); overflow drops oldest (cap 2); cold worker skips | partial dropped (counted), final never waits behind queued partials | `final_request_preempts_pending_partials`, `partial_queue_overflow_drops_oldest_and_counts`, `live_segment_pump_transcribes_during_recording_and_final_preempts` |
| Live segment capture tap (T4) | `max_segment_sec` force-close; tap window drained/scrubbed per closed segment | flag off → tap never polled (`poll_closed_live_segments` gated in `bin/vold.rs`) | final path byte-identical when disabled | segmenter tests in `crates/vold/tests/capture.rs`, `silero_incremental_segmenter_matches_batch_speech_frames` (incremental/batch exact parity) |

## Panic audit (T3.2)

Re-audit command (production sites outside `#[cfg(test)]` modules):

```sh
grep -rn 'unwrap()\|expect(\|panic!(\|assert!(\|unreachable!(' \
  crates/vold/src crates/vold-asr/src --include='*.rs' \
  | grep -v '#\[cfg(test)\]'
```

Classification at audit time (2026-12-30, base v1.3.4 + T1/T3 changes):

- **Converted to recoverable (fallible):**
  - `capture/accounting.rs::submission` — `assert!` on the data path became
    fail-closed `Submission::NoSpeech`.
  - `delivery/wayland.rs` transfer-map `Mutex::lock().unwrap()` (3 sites) —
    poison now recovered with `into_inner()`; map operations stay safe.
- **Infallible-by-invariant (kept, with the invariant):**
  - `daemon.rs` `Event::redacted(...).expect(..)` / response builders —
    events are constructed internally from validated values, so
    `try_from` cannot fail; a failure here is a programming error.
  - `pipeline/daemon.rs` `expect("capture owner")` — capture is installed
    by `open`/`open_native` before any call site can run.
  - `cleanup/rules.rs` `core_bounds(..).unwrap()` / `output.last().unwrap()` —
    inputs are non-empty whitespace-split words by construction.
  - `cleanup/engine.rs` chunked-result `expect` and `speech_tag`
    `unreachable!()` — chunk list is non-empty by the `while begin < len`
    loop; tag loop always finds a free candidate.
  - `capture/session.rs` asserts — constructor/state-machine preconditions
    checked at entry (P4).
  - `capture/pcm.rs` `expect("file present")` — file is held for the whole
    lease lifetime by the guard type.
  - `pipewire_process.rs` header `try_into().unwrap()` — slice length is a
    compile-time constant (8 bytes).
  - `config.rs` profile `find(..).unwrap()` — profiles are built from the
    same static table being searched.
  - `policy/rules.rs` static regex, lock-name `CString`s, ASR worker
    `HOME`/launch-dir env expects in `vold-asr` mains — literal/validated
    launcher environment; failure is a launch-contract violation.
  - `bin/voldctl.rs` models `unreachable!()` — exhaustive over the parsed
    subcommand set handled above it.
- Test-only `unwrap`/`assert` (in `#[cfg(test)]` modules, including
  `ipc/control.rs` and `ipc/events.rs` test sections) are out of scope.
