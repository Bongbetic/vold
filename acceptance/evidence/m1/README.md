# M1 Reference CUDA Acceptance Evidence (`#9` / T8)

- **Date:** 2026-12-19
- **Verified Revision:** `12387e6920987f1f3e377d6eb2778d3aefaabc89` (`bong/spec-1`)
- **Reference Host:** Void Linux `x86_64` glibc, AMD Ryzen 5 7535HS, NVIDIA GeForce RTX 2050 (`4,096 MiB`, `GPU-ca5f5667-b197-87f3-541b-493a5e0a876c`)
- **Network Isolation:** UID-preserving isolated network namespace (`sudo -n unshare --net -- setpriv`), `AT-22a` outbound packets = `0`
- **Model Profile (`OQ-01`):** `1.5B-cuda` (Parakeet TDT 0.6B English v2 FP16 + Qwen2.5-1.5B-Instruct Q4_K_M, `-ngl 999`; qualified via source-bound `prior_cpu` accuracy failure on unchanged fixtures)
- **Private Evidence Bundle:** `.bong/handoffs/m1-final-12387e6/evidence.json` (mode `0600`, gitignored; SHA-256 `ff1fab6ac056a3133b9946799016d7f5d407bad54bd026d7e8d9e5c8f81367d4`)
- **Frozen Executables:** `~/.cache/vold-m1-final-bin/` (`ext4` NVMe; preserves exact `st_dev` matching for `vold-asr::native::verify_system_mappings`)
- **Privacy (R4):** Zero raw transcripts, clipboard contents, window titles, or raw keystrokes are committed here.
- **Verifier Status:** **PASS** (`./acceptance/m1/verify.sh --verify` → `reference_pass: true`, `status: "verified"`, `oq01_resolved: true`, `unresolved_dispositions: []`).

## Golden Accuracy & Overall Completion

- **Golden (`130/130` delivered, `accuracy_pass: true`, `completion_pass: true`):**
  - Raw WER: `32 / 781` (`4.1%`, `0` missing)
  - `negation`: `20/20` (gate `≥20`)
  - `number`: `20/20` (gate `≥20`)
  - `identifier`: `20/20` (gate `≥20`)
  - `literal_like`: `20/20` (gate `≥19`)
  - `self_correction`: `18/20` (gate `≥18`)
  - `code`: `10/10` (gate `≥9`)
  - `prompt`: `10/10` (gate `≥9`)
  - `document`: `10/10` (gate `≥9`)
- **Overall Dictation Completion:** **`331 / 331` (`100.0%`)** — `warm: 280/280`, `controlled_cold: 50/50`, `actual_idle: 1/1`.

## Latency & Memory Measurements (`OQ-03`)

| Metric | Measured | Provisional Target | Disposition |
| --- | ---: | ---: | --- |
| Warm Short (`n=50`) p50 / p95 | `149.4 ms` / `171.9 ms` | `≤1,050` / `≤1,750 ms` | Within target (accepted) |
| Warm Medium (`n=50`) p50 / p95 | `562.6 ms` / `647.5 ms` | `≤2,450` / `≤3,950 ms` | Within target (accepted) |
| Warm Long (`n=50`) p50 / p95 | `1,145.7 ms` / `1,287.0 ms` | `N×6,000 − 50 ms` (`0/50` misses) | Within target (accepted) |
| Warm Long Chunk (`n=50`) p50 / p95 | `628.0 ms` / `639.3 ms` | — | Accepted |
| Warm Command (`n=50`) p50 / p95 | `195.4 ms` / `247.7 ms` | `≤4,450` / `≤8,450 ms` | Within target (accepted) |
| Controlled Cold Short (`n=50`) p50 / p95 | `479.7 ms` / `497.9 ms` | `≤3,950 ms` | Within target (accepted) |
| Actual Idle Short (`≥600 s`, `n=1`) | `502.1 ms` | `≤3,950 ms` | Within target (accepted) |
| Device VRAM sampled peak | `2,796.6 MB` (`2,796,552,192 B`) | `≤3,200 MB` | Within target (accepted) |
| Owned / Concurrent worker VRAM peak | `2,764.0 MB` (`2,764,046,336 B`) | — | Accepted |
| Active tree RSS sampled peak | `4,137.2 MB` (`4,137,222,144 B`) | `≤2,200 MB` | **Owner accepted (`2026-12-19`)** |
| Paced root RSS sampled peak | `48.9 MB` (`48,889,856 B`) | — | Accepted |
| Idle daemon RSS (`≥600 s`) | `49.9 MB` (`49,876,992 B`) | `<30 MB` | **Owner accepted (`2026-12-19`)** |
| Idle tree RSS (`≥600 s`, warm Parakeet) | `1,620.1 MB` (`1,620,082,688 B`) | `≤150 MB` | **Owner accepted (`2026-12-19`)** |

All 20 `OQ-03` dispositions are individually bound by `measurement_digest` in the private `evidence.json` (`owner: "soubarna"`).

## Functional Gates

- **`AT-22a` (offline isolation):** PASS (`0` outbound packets; `offline-models.json` `install=0`, `verify=0`, `model_profile="cuda"`).
- **`AT-33` (Rule-Cleaner safety):** PASS on all observed Stage 2 inputs.
- **`AT-34c` (LLM unavailable fallback):** PASS (`at34c_token_count = 450`, `0` socket requests).
- **`AT-43a` (length truncation rejection):** PASS.
- **`AT-49` (ASR timeout & clean recovery):** PASS (`request_to_terminal = 3,953 ms`, `asr_stage = 3,954 ms`, both `≤4,000 ms`).
