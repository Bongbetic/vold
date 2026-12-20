# Project Rules

Project-specific constraints and verification commands. Precedence is defined in [`AGENTS.md`](../AGENTS.md).

## 1. Project Overview & End-to-End Journeys

Source of truth: [SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md](<SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md>). V.O.L.D is an offline-first, native English voice dictation, cleanup and command daemon for Void Linux with Niri and DMS. See SRS §1 for journeys, scope and non-goals.

## 2. Tech Stack & Pinned Versions

Rust and Cargo for the daemon and CLI, PipeWire for capture, Silero VAD v5 via ONNX Runtime, NVIDIA Parakeet TDT 0.6B via ONNX Runtime CUDA EP, Qwen2.5-0.5B-Instruct Q4_K_M via llama-server, SQLite WAL, and DMS/Quickshell QML. See SRS §§2–3 for approved constraints and model escalation. Confirm library APIs with Context7 when implementing; versions not yet pinned in manifests.

## 3. Architecture & Boundaries

Follow SRS §§2–4 and §8: the Rust daemon owns utterance state, worker supervision and dispatch. The CLI uses the control contract; the ASR and LLM workers use their respective socket contracts; the overlay consumes events. Preserve the specified compute split, including Stage 2 CPU default. CUDA is the primary GPU backend. Vulkan may be an alternative build backend while preserving SRS runtime failure behavior.

## 4. Layout

Repository currently contains the SRS and workflow scaffold. Source and test layout will be established by the implementation plan.

## 5. Environment Contract

Session environment: WAYLAND_DISPLAY, NIRI_SOCKET, XDG_RUNTIME_DIR. Target host: Void Linux x86_64 glibc, Niri, DMS, PipeWire/WirePlumber, NVIDIA CUDA, user runit supervision. See SRS §§1–2 and §8.

- Dev start: none yet.
- Seed / setup: offline model provisioning per SRS §3; implementation pending.

Check commands live only in `.bong/config.json` under `checks`.

## 6. Conventions

Use the SRS requirement IDs, outcome codes and IPC schemas. Verify behavior against the acceptance matrix in §10.

## 7. Domain Invariants

Follow the state machine, focus lock, privacy latch, clipboard precedence, snippet literalness, worker deadlines, and file ownership invariants in SRS §§2–4 and §7.

## 8. Orchestration & Human-in-the-Loop Boundaries

Tracker: private Bongbetic/vold, main. Mark owner sign-offs identified in the SRS and privileged host setup requiring a person as needs-human. Ask the advisor before finalizing consequential architecture decisions; automatic failure escalation uses the configured advisor threshold.

## 9. Rules

One rule per line: `- R<n> [must|should] <rule text> | applies: <glob>[, <glob>] | check: <command>`.
Optional: `applies` (none = every ticket), `check` (passes on exit 0). Max 30 rules, 160 characters each. Only the user changes this file; agents propose, the user decides.

- R1 [must] Follow SRS v3.6 requirements and acceptance criteria.
- R2 [must] Make zero outbound network calls at runtime.
- R3 [must] Preserve SRS focus-lock and privacy-latch invariants.
- R4 [must] Never log raw keystrokes or transcript text.
- R5 [must] Enforce the socket and file permissions specified in the SRS.
- R6 [must] Consult the advisor before finalizing consequential architectural decisions.
- R7 [must] Prioritize CUDA for GPU acceleration; allow Vulkan as an alternative build backend while preserving SRS runtime failure behavior.
- R8 [must] Keep UI elements inside containers with no overlapping or out-of-bounds boxes at supported sizes and scales. | applies: ui/**
