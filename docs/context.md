# Living Project Context

Keep this file under ~100 lines. Read before starting work; update when architecture, active focus, or decisions change; prune closed-spec clutter.

## Active Focus

- Parent spec: none
- Active tickets: none
- Current milestone / goal: Workflow setup verified; implementation has not started.

## Architecture Snapshot

- Source repository is documentation-only. SRS v3.6: [SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md](<SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md>).
- Planned architecture: Rust daemon and CLI, local ASR/LLM workers, DMS/Quickshell overlay. See SRS §§2–4, 6 and 8.
- Cargo verification commands are configured; manifests and source are pending.

## Decision Log (ADRs)

- 2026-12-10: CUDA is the primary GPU backend. Vulkan may be an alternative build backend; SRS runtime failure behavior is preserved.
- 2026-12-10: Use Herdr with Codex roles and an enabled advisor for architecture consultation and failure escalation.

## Known Gotchas

<!-- One line per active gotcha, linking its lesson file: - <gotcha>: docs/learnings/<slug>.md. The detail (root cause, evidence, fix, prevention) lives in docs/learnings/, not here; link only the lessons that matter now. -->
