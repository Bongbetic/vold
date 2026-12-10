# Living Project Context

Keep this file under ~100 lines. Read before starting work; update when architecture, active focus, or decisions change; prune closed-spec clutter.

## Active Focus

- Parent spec: [#1](https://github.com/Bongbetic/vold/issues/1)
- Active tickets: #2–#21 open. [#2](https://github.com/Bongbetic/vold/issues/2) is unblocked.
- Current milestone / goal: M1, core offline pipeline. Plan published; implementation pending.

## Architecture Snapshot

- Source repository is documentation-only. SRS v3.6: [SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md](<SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md>).
- Planned architecture: Rust daemon and CLI, local ASR/LLM workers, DMS/Quickshell overlay. See SRS §§2–4, 6 and 8.
- Cargo verification commands are configured; manifests and source are pending.

## Decision Log (ADRs)

- 2026-12-10: CUDA is the primary GPU backend. Vulkan may be an alternative build backend; SRS runtime failure behavior is preserved.
- 2026-12-10: Use Herdr with Codex roles and an enabled advisor for architecture consultation and failure escalation.
- 2026-12-10: Owner approved AS-11: ignore permanently mapped DMS bar/dock namespaces only after OQ-05 measurements, accepting the focused ignored-surface risk. Never ignore password prompts.
- 2026-12-10: Owner approved AS-12: terminal multiline delivery is paste-only, flattening line breaks if paste is unavailable, and accepted the non-bracketed-paste shell risk.

## Known Gotchas

<!-- One line per active gotcha, linking its lesson file: - <gotcha>: docs/learnings/<slug>.md. The detail (root cause, evidence, fix, prevention) lives in docs/learnings/, not here; link only the lessons that matter now. -->
