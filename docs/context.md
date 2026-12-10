# Living Project Context

Keep this file under ~100 lines. Read before starting work; update when architecture, active focus, or decisions change; prune closed-spec clutter.

## Active Focus

- Parent spec: [#1](https://github.com/Bongbetic/vold/issues/1)
- Active tickets: #4 and #6–#21 open. #2, #3 and #5 closed after checks and independent review.
- Current milestone / goal: M1, core offline pipeline. Workspace, M1 contracts, capture and cleanup landed. Offline model provisioning is next. ASR awaits an original-generation checkpoint with verified provenance.

## Architecture Snapshot

- Rust workspace has vold, vold-contract and vold-asr packages. Shared wire types and M1 interfaces landed in #2. SRS v3.6: [SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md](<SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md>).
- Planned architecture: Rust daemon and CLI, local ASR/LLM workers, DMS/Quickshell overlay. See SRS §§2–4, 6 and 8.
- Cargo checks pass on the scaffold. Native PipeWire, CUDA/ORT, model artifacts and llama-server UDS still require qualification.

## Decision Log (ADRs)

- 2026-12-10: CUDA is the primary GPU backend. Vulkan may be an alternative build backend; SRS runtime failure behavior is preserved.
- 2026-12-10: Use Herdr with Codex roles and an enabled advisor for architecture consultation and failure escalation.
- 2026-12-10: Owner approved AS-11: ignore permanently mapped DMS bar/dock namespaces only after OQ-05 measurements, accepting the focused ignored-surface risk. Never ignore password prompts.
- 2026-12-10: Owner approved AS-12: terminal multiline delivery is paste-only, flattening line breaks if paste is unavailable, and accepted the non-bracketed-paste shell risk.

- 2026-12-10: The orchestrator consults the configured advisor for routine scope, dependency and implementation decisions and proceeds under owner delegation. Escalate consequential changes and explicit owner gates.

- 2026-12-10: Owner confirmed SRS v3.6 requires the original NVIDIA Parakeet TDT 0.6B English model generation. Exact checkpoint and ONNX export provenance remain open.

- 2026-12-10: Run one implementer at a time. Close settled panes after preserving their handoffs and commits; start independent reviewer and advisor panes only as needed.

## Known Gotchas

<!-- One line per active gotcha, linking its lesson file: - <gotcha>: docs/learnings/<slug>.md. The detail (root cause, evidence, fix, prevention) lives in docs/learnings/, not here; link only the lessons that matter now. -->
