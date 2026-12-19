# V.O.L.D v1 Combined Release Gate Evidence (`#21`)

- **Date:** 2026-12-19
- **Release Revision:** `12387e6920987f1f3e377d6eb2778d3aefaabc89` (`bong/spec-1`)
- **Owner Release Approval:** `owner_release_approved: true` (`2026-12-19`)
- **Privacy (R4):** Zero raw transcripts, clipboard contents, window titles, or raw keystrokes are stored here.
- **Verifier Status:** **PASS** (`./acceptance/release/verify.sh --verify-evidence` → `release_pass: true`, `oq05_pass: true`, `m1_passed: 6`, `m2_passed: 83`, `m3_passed: 5`).

## Combined Gates

| Gate | Revision | Evidence | Result |
| --- | --- | --- | --- |
| `OQ-05` / `OQ-04` Desktop Probe (`#11`) | `513ddaa` | [desktop-probe/evidence.json](../desktop-probe/evidence.json) | **PASS** (`ext_data_control_v1`, `Q-004b` fallback) |
| `M1` Reference CUDA (`#9`) | `12387e6` | [m1/README.md](../m1/README.md) (private bundle SHA-256 `ff1fab6a...`) | **PASS** (`6/6`, `130/130` golden, `331/331` completion, `0` outbound packets) |
| `M2` Desktop Delivery & Privacy (`#18`) | `0121545` (carried) | [m2/evidence.json](../m2/evidence.json) | **PASS** (`83/83`; `AT-41` owner-accepted floor under `OQ-03`/`Q-002`) |
| `M3` Carbon `VoldStatusBar` (`#20`/`#21`) | `12387e6` | [m3/evidence.json](../m3/evidence.json) | **PASS** (`5/5`, prototype SHA-256 `23fd070f...`) |

## Carried Revision Rationale

- `0121545499672a0e85e833a6fa56393757049ad6` (`M2`): M2 desktop delivery, privacy, and `AT-07b` live evidence were verified at `0121545` (with `AT-41` floor owner-accepted under `OQ-03`/`Q-002` at `a6c79b9`). Subsequent commit `12387e6` modified only `crates/vold/src/cleanup/engine.rs` routing/prompt logic and M1 harness/corpus files; full Rust workspace tests and M2 desktop integration tests passed at `12387e6`.

## Withdrawn IDs (SRS v3.6)

- `AT-06e`, `AT-06j`, `AT-37`, `AT-45a`, `AT-51` — rationales recorded verbatim in [`evidence.json`](evidence.json).
