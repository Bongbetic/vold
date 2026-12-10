# Parakeet English v2 qualification

The owner approved qualifying the exact English v2 checkpoint for T3/#4 and T5/#6 while retaining the SRS v3.6 acceptance criteria and CUDA-first architecture. The Sherpa FP16 export is the candidate. CC BY 4.0 applies. NVIDIA supplies the checkpoint and Sherpa supplies the conversion. [Owner decision](../context.md)

## Artifact identity

| Artifact | Immutable revision or source | Verified SHA-256 |
|---|---|---|
| NVIDIA `parakeet-tdt-0.6b-v2.nemo` | `9101a7459da6186ac917a875916081d0e1189232` | `d99e39955c9d3d0350d8fb7c75e40c64a2b2eaeb003883d7c941fd2e8747b28c` |
| Sherpa `encoder.fp16.onnx` | `a6cc4e24ed264a93a17575dad416dacc4238497a` | `bb1cc16e8223472b36bd637e2f77725d62b9895eaf609fec6cc91183e2753e38` |
| Sherpa `decoder.fp16.onnx` | same Sherpa revision | `45b04b71eb29dddeeb560e13a515291615bc541f8f5e9e336004956c0ce1a538` |
| Sherpa `joiner.fp16.onnx` | same Sherpa revision | `5d9d840eff9a3f3724ebce6d84c52038ee4664a08955c5a69d277f2d9733f9b1` |
| Sherpa `tokens.txt` | same Sherpa revision | `ec182b70dd42113aff6c5372c75cac58c952443eb22322f57bbd7f53977d497d` |

All local graph and checkpoint bytes were checked against publisher metadata. The token list is a revision-pinned Git blob and its hash covers the retrieved raw file. The historical Sherpa exporter selected `nvidia/parakeet-tdt-0.6b-v2` without a revision. NVIDIA’s publisher history establishes that the May 1 weight commit was current when Sherpa published on May 6. The original export job provides no signed attestation binding its input digest. The exporter split the encoder, predictor and joiner graphs and converted internals to FP16 with unchanged I/O types. [NVIDIA checkpoint](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v2/blob/9101a7459da6186ac917a875916081d0e1189232/parakeet-tdt-0.6b-v2.nemo) · [Sherpa artifact inventory](https://huggingface.co/api/models/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-fp16/tree/a6cc4e24ed264a93a17575dad416dacc4238497a?expand=true) · [Sherpa exporter PR](https://github.com/k2-fsa/sherpa-onnx/pull/2180)

All three graphs use IR 8 and ONNX opset 17, with no external tensor data. The encoder consumes 128-channel FP32 log-mel features and INT64 length. The recurrent predictor uses INT32 tokens and lengths and two FP32 states shaped `[2,1,640]`. The joiner separates 1,025 token/blank scores from five duration scores `{0,1,2,3,4}`. Greedy decoding updates predictor state only on nonblank tokens and bounds repeated emission without advancing time. Use the valid encoder length and the NVIDIA frontend as the numerical reference.

The independent architecture advisor reconstructed `tokens.txt` byte for byte and matched all 7 predictor and 6 joiner initializers after the export transformations. A direct-name pass matched 347 of 612 encoder initializers. A follow-up compared all 612 encoder initializers against checkpoint values after historical export transforms and FP16 rounding: 347 matched by direct name, 217 by transpose, and 47 after convolution/batch-normalization folding. The remaining folded bias matched 1,023 out of 1,024 values, with the last one differing by one FP16 step (absolute error less than 0.000001). The ONNX producer reports PyTorch 2.7.0; its legacy exporter folds batch normalization into convolution before FP16 conversion. This is weight-level corroboration, not a byte-for-byte graph rebuild or signed exporter attestation. [PyTorch 2.7.0 ONNX fold implementation](https://github.com/pytorch/pytorch/blob/v2.7.0/torch/csrc/jit/passes/onnx/eval_peephole.cpp#L57-L105) A separate check by the orchestrator matched the decoder embedding and all six joiner initializers after FP16 conversion. The checkpoint's f32 window and mel filterbank hashes were independently confirmed as `7f26d47d05919cf2a1a323072ff6c7da0ef35fd3472c5147d100e47ef84112cd` and `621d722a4bb3d53cbece1297b7c2058a359d37b52ae6bd45d902fe4427a415d4`.

## Runtime and reference host

The candidate Rust path uses `ort` and `ort-sys` `2.0.0-rc.10` with ONNX Runtime C API 22. Native probe files were extracted from the official Microsoft `onnxruntime-linux-x64-gpu-1.22.0.tgz` with local SHA-256 `2a19dbfa403672ec27378c3d40a68f793ac7a6327712cd0e8240a86be2b10c55`. The release API supplies the asset identity and size. Its digest field is empty. The candidate CUDA 12.8 Update 1 user-space stack uses cuDNN `9.8.0.87`. The NVIDIA wheels were checked against the publisher SHA-256 values before extraction. [Microsoft release asset](https://api.github.com/repos/microsoft/onnxruntime/releases/assets/253300386) · [Microsoft CUDA EP matrix](https://onnxruntime.ai/docs/execution-providers/CUDA-ExecutionProvider.html) · [NVIDIA CUDA release notes](https://docs.nvidia.com/cuda/archive/12.8.1/cuda-toolkit-release-notes/index.html)

| Native Microsoft library | SHA-256 |
|---|---|
| `libonnxruntime.so.1.22.0` | `5ede9537894434c221de73323aa1f644967afeed6569fd570ea356a366e98ecd` |
| `libonnxruntime_providers_cuda.so` | `937e28f8d3fca43c77be9afa6795b6b600fe5bc6c97ba4e513fe05f0ee22a546` |
| `libonnxruntime_providers_shared.so` | `ebbfc73b7da61d56eba58cb3eb76caa6dcba8b3026f1d75626bb580ffe3cb69b` |

On the Void glibc host, `cuInit`, CUDA primary-context creation, and `cuMemGetInfo_v2` succeeded on an RTX 2050 with 3,953,721,344 reported usable bytes. NVML still reports a mismatch between the loaded `595.112.07` kernel module and installed `620.85.02` driver userspace. The host CPU identifies as Ryzen 5 7535HS, while the SRS names Ryzen 7 7535HS. GPU probe results apply to this observed host. SRS reference sign-off stays open. No privileged change or reboot occurred.

Before the owner reboot, Void has kernel `7.3.8_1` installed and its on-disk NVIDIA module is `620.85.02`. The `7.3.7_1` on-disk module also reports that version. The actual mapped `libcuda.so.620.85.02` hashes to `c53c4a75bb119ff8c32098992d3bdbabec1e53ce9caed5c9d6e78a71840ab392`; `libnvidia-ml.so.620.85.02` hashes to `9338cf6d392c5c51e94e0fcccbeb2d61914029867c46b24347311a48093faf98`. Host glibc reports 2.41. Recheck these identities and NVML capability after the owner reboots.

## Isolated diagnostic runs

The exact native Microsoft C API 22 library initialized the decoder and joiner with CPU EP fallback disabled. Encoder initialization failed with `session.disable_cpu_ep_fallback=1` because ORT assigned bookkeeping nodes to its CPU execution provider. An independent diagnostic using the pinned ORT GPU 1.22.0 Python binding and the same CUDA/cuDNN payloads reproduced the strict initialization error. Each probe ran in an isolated network namespace.

Six publicly sourced LibriSpeech clean/test clips (`6930-75918-0000` through `6930-75918-0005`) provided 190 reference words. With ORT default optimizations enabled, the CUDA diagnostic made 190 word edits, with the first clip producing only blanks. With `ORT_DISABLE_ALL`, the same graphs and audio produced one edit across 190 words (0.53% WER). The recovered diagnostic observed exactly 706 encoder CPU-assigned nodes with integer or boolean tensors only, and no CPU-assigned decoder or joiner compute. The owner approved this verified bookkeeping policy. The production session must validate the complete actual assignment set and reject any unexpected assignment. [LibriSpeech](https://huggingface.co/datasets/openslr/librispeech_asr)

The recovered six-clip diagnostic observed 1,594,425,344 bytes (1,594.4 MB) at the highest device-wide CUDA memory sample, against a 124,321,792-byte baseline. This is a sampled lower bound from 301 successful observations, with gaps and sampler-context overhead. It is not an exact peak or the full SRS benchmark. Exact process/accounting and reference pipeline evidence remain pending. The owner will perform a manual reboot when the current work is safely checkpointed.

A separate 120-second repeated public-audio stress fixture completed the same diagnostic inference in 9,149 ms, emitted 330 words, and reached a sampled device-wide maximum of 1,774,518,272 bytes (1,774.5 MB) from 1,760 observations. It exercised the maximum default utterance shape and recorded the same 706 integer/boolean CPU bookkeeping assignments. No known full-length reference transcription was scored for this artificial repeated clip. Model qualification and exact peak measurement remain pending.

## NVIDIA runtime container and payload digests

| Distribution or extracted DSO | Version | SHA-256 |
|---|---|---|
| [nvidia-cuda-runtime-cu12](https://pypi.org/pypi/nvidia-cuda-runtime-cu12/12.8.90/json) | 12.8.90 | `adade8dcbd0edf427b7204d480d6066d33902cab2a4707dcfc48a2d0fd44ab90` |
| `libcudart.so.12` | 12.8.90 | `c3a75b33af334a3486d197dbd1584a2985183ba4688d237a2be5f2f679329920` |
| [nvidia-cublas-cu12](https://pypi.org/pypi/nvidia-cublas-cu12/12.8.4.1/json) | 12.8.4.1 | `8ac4e771d5a348c551b2a426eda6193c19aa630236b418086020df5ba9667142` |
| `libcublas.so.12` | 12.8.4.1 | `031ce6c2cbfbb9468f040527cab5c599069ce5609e73e28f87503881063eac21` |
| `libcublasLt.so.12` | 12.8.4.1 | `10b5e6631cf8115c661eb895ed1533826308b58f7956466f53d236a40c9b622c` |
| `libnvblas.so.12` | 12.8.4.1 | `9d244820d32966f0af47afe6c9ee6f34b230fafe87ea0141dc71241a5d2b340c` |
| [nvidia-cufft-cu12](https://pypi.org/pypi/nvidia-cufft-cu12/11.3.3.83/json) | 11.3.3.83 | `4d2dd21ec0b88cf61b62e6b43564355e5222e4a3fb394cac0db101f2dd0d4f74` |
| `libcufft.so.11` | 11.3.3.83 | `5c912146449614f9d73ebd1a5cb604242da6b819d94ba5b4a99272a0649f3761` |
| `libcufftw.so.11` | 11.3.3.83 | `0fe4db0533c317e21ef73aa6529ec5fafc6edea80aafcff103eb58f00512b8ea` |
| [nvidia-cudnn-cu12](https://pypi.org/pypi/nvidia-cudnn-cu12/9.8.0.87/json) | 9.8.0.87 | `d6b02cd0e3e24aa31d0193a8c39fec239354360d7d81055edddb69f35d53a4c8` |
| `libcudnn.so.9` | 9.8.0.87 | `72f74476dcdc074b9d56f8c5cf576ceff6a595989832b9b0798478dc48a4ffcd` |
| `libcudnn_adv.so.9` | 9.8.0.87 | `c7f2859225c2fc2992235d3a2504f641fa8ec83a1996a354b07609db8208a746` |
| `libcudnn_cnn.so.9` | 9.8.0.87 | `3d1643d323d9dba75236d5b9a7741a5b6606ea6ffbcf0a6268c0c6e6d4cb3dd4` |
| `libcudnn_engines_precompiled.so.9` | 9.8.0.87 | `4ab4bb62c6291d0a3650feb583e62693bdc6a5023352dbc64231187b2ec9cfdc` |
| `libcudnn_engines_runtime_compiled.so.9` | 9.8.0.87 | `20aab41f9c36e846ba4ccc6e59b67251becfbf992e87d281ffaadbf4f24f32c5` |
| `libcudnn_graph.so.9` | 9.8.0.87 | `7b2abeb742ad5b737aeb50185481168b325ab443c87b66de3ceece6431e0e771` |
| `libcudnn_heuristic.so.9` | 9.8.0.87 | `6ad33b511a6f9b880c9c13018a669a6d818cddf6842700f5403906fa97eb5279` |
| `libcudnn_ops.so.9` | 9.8.0.87 | `e822b34d447d2c83f275d2e1e6373a88c19dcadd7a7d289ed27d8ec52a210323` |
| [nvidia-nvjitlink-cu12](https://pypi.org/pypi/nvidia-nvjitlink-cu12/12.8.93/json) | 12.8.93 | `81ff63371a7ebd6e6451970684f916be2eab07321b73c9d244dc2b4da7f73b88` |
| `libnvJitLink.so.12` | 12.8.93 | `0369e6867d44b800437de4e146d72c65afc6c75adf677a15c2ecd8e6a7ac135f` |
| [nvidia-curand-cu12](https://pypi.org/pypi/nvidia-curand-cu12/10.3.9.90/json) | 10.3.9.90 | `b32331d4f4df5d6eefa0554c565b626c7216f87a06a4f56fab27c3b68a830ec9` |
| `libcurand.so.10` | 10.3.9.90 | `f9bea038a2703b721571fd45a299a898141fd8cb264a5912635c95116f5960fe` |
| [nvidia-cuda-nvrtc-cu12](https://pypi.org/pypi/nvidia-cuda-nvrtc-cu12/12.8.93/json) | 12.8.93 | `a7756528852ef889772a84c6cd89d41dfa74667e24cca16bb31f8f061e3e9994` |
| `libnvrtc-builtins.alt.so.12.8` | 12.8.93 | `9e971f2dcced2628f327ddb037d02c41b834f2c3dbfbff03c9d2c3177f1b9b6d` |
| `libnvrtc-builtins.so.12.8` | 12.8.93 | `eccaa824230ee7858a94a3055cb01f1cb634df05d313880d0bdcf195161fcb4e` |
| `libnvrtc.alt.so.12` | 12.8.93 | `d8260dbfdba5820d0e710dd00f4370285d5ebe18c7d98ba2a6737deedf48d3eb` |
| `libnvrtc.so.12` | 12.8.93 | `43731e24cd89e3749826304f304e8aa11fbecf1188715271b1f5018d6212b5e6` |

## Native placement guard evidence

Using the exact native ORT 1.22.0 C API 22 build with optimizations disabled, all three sessions initialized and reported the same partition observed in the diagnostic binding. Predictor and joiner were all CUDA, respectively 20 and 15 nodes. Encoder had 706 CPU and 2,177 CUDA nodes. Every CPU node identity matched the pinned original graph and its ordered observed tensor types were exclusively `int64` and `bool`. Static ancestry traversal of the CPU inputs reached only shape extraction, fixed constants or valid lengths, and rejected learned initializers and data-derived signal ancestors. This validates the scope of the owner's bookkeeping exception. The complete sorted native provider/op/name partition digest is `b83af563169b722988c3cd7fdcb3ca6f54b34dae36ab1aff33a11e2f9580042c`; the reviewed CPU port/provenance evidence digest is `3cee896e769b0fceef0f2fd4ae158f6d4f7613de33bb7d74fb10a3ae3d47b768`. The native probe established the partition during session creation. Rust worker execution and placement-policy enforcement remain subject to its own tests.

The existing native Silero silence and synthetic speech tests passed using this same GPU-capable ORT core, with `CUDA_VISIBLE_DEVICES` empty and explicit CPU VAD session. This permits a single pinned native ORT core across the two isolated processes.

The Rust ASR test at `46c655c` rehashed the pinned artifacts and then exited with SIGSEGV. GDB identified `ort::logging::custom_logger` as the crash site. `ort` rc.10 passes an environment callback pointer to a movable builder field, so `cd0560a` removes that environment callback and retains the session-bound collector. Workspace checks passed. The isolated native test at `cd0560a` reported CUDA placement or initialization failure and then aborted with allocator corruption during teardown. The production executable remains fail-closed and the ticket remains open. Re-run on the matching driver after the owner reboot and investigate the guarded Rust session lifecycle independently of the successful native C and Python diagnostic results.

After reboot, kernel `7.3.8_1` loaded NVIDIA `620.85.02` and NVML recognized the RTX 2050. Accounting is disabled. The isolated `cd0560a` test still failed CUDA placement or initialization with exit 101, without the previous teardown abort. Rehashing the entire staged 35-entry candidate inventory succeeded. The advisor identified a likely placement-collector defect: ORT's mixed-placement warning follows the exact encoder partition and is rejected as an invalid record. The fix must preserve the full partition digest, strict predictor and joiner checks, and redacted diagnostics.

## CPU cleanup runtime relocation

The existing local `llama-server` build used source commit `e2d2c0d6aa9b996d5d3a3c1d5e24c8c19728bb3d`, CPU AVX2 without accelerator offload. Its eight executable/library files initially embedded a build-directory RUNPATH. A private copy of every file was relocated with `patchelf 0.19.1 --set-rpath '$ORIGIN'`, resolving all private dependencies within the copied directory and system libraries from Void. The two existing optional real-Qwen tests both passed against the relocated worker on a mode 0600 UDS in a 0700 directory, in a network namespace with zero received/transmitted packets. The weights were unchanged. [llama.cpp source](https://github.com/ggml-org/llama.cpp/tree/e2d2c0d6aa9b996d5d3a3c1d5e24c8c19728bb3d)

| Relocated file | SHA-256 |
|---|---|
| `libggml-base.so.0` | `3b20fdd1c70762744bbdaad5c3b1bc2023d423846c22e5e86a27a61efdf96089` |
| `libggml-cpu.so.0` | `754175822950c1667fd48278d8428eb5feccc842a1eb47930ed8d0d3ae276378` |
| `libggml.so.0` | `0ee9ead6ad2c29a8f05e3bf22c2e0f33d20ed62fbc267b33136258ecad255b1b` |
| `libllama-common.so.0` | `8ab2f9f7ae7515712f092eeaf6f511768a178d56c8e5854646a713fd1a1c745e` |
| `libllama-server-impl.so` | `65d828e673711bab83b10bcfd14006a276aec164c3ac78c39bd22701b0b5108e` |
| `libllama.so.0` | `fc7961ce7be9ebd192f57149e63768a4063e2bafa27e718653c9e6450b01e67c` |
| `libmtmd.so.0` | `5df76c0f2177d05d03306d8315fd1bfda05f0d383e74de6557594ce0656c611c` |
| `llama-server` | `e307a96ff4d51728b0073424827a720c9c4955e48a3abac727051b850b4bd3ea` |

The 35-entry candidate model/runtime inventory and local installation source were staged under `.bong/handoffs/parakeet-qualification/`, independently of production user paths. Candidate manifest digest `0da1b4860db4a56641ff333a43121d385756429d5b059d1a4917c7b9e9f6087b`. Installation into the trusted generation and a real-worker smoke passed, as detailed below. Integrated reference acceptance remains pending.

## Production Rust worker on the RTX 2050

The local offline installer installed all 35 hash-pinned files into a private synthetic per-user model store. The release ASR worker at `0813a843cd03f020b21508cc7a6d4589d9e745c5` passed guarded initialization, warmup, one public fixture transcription, unload, and rewarm against that store. ORT initializes its CUDA provider after establishing the provider host. The worker verifies the mapped CUDA provider against its held file descriptor before declaring readiness and retains the exact reviewed placement digest: encoder 706 approved integer/boolean bookkeeping nodes on CPU and 2,177 nodes on CUDA, predictor 20 and joiner 15 nodes all on CUDA. No alternate inference provider is permitted.

On this Void host (kernel `7.3.8_1`, NVIDIA `620.85.02`, RTX 2050 with 4,096 MiB reported VRAM), six public LibriSpeech clean clips produced 1 edit in 190 words (0.53% WER). A warm 120-second repeated-audio stress input returned 330 words in 944 ms. The fixture has no independent long-form reference score. Initial warmup was 7,102 ms; rewarm after unload was 1,600 ms. The process and device NVML sampling intervals targeted 20 ms. The maximum observed device usage was 1,796 MiB (752 samples, 48 MiB baseline), and the maximum observed worker usage was 1,742 MiB (443 samples). Both maxima reproduced the earlier production run. Accounting was disabled, so these are sampled lower bounds rather than exact device or process high-water measurements.

The worker ran under its normal host UID, with its verified runtime and a syscall filter denying non-Unix socket creation. In the separate production regression trace, only deliberate IPv4 and IPv6 self-probes attempted non-Unix creation; both were denied. The ASR socket was mode 0600. This worker-only evidence is not integrated AT-22a or OQ-03 evidence. The stage pipeline, full accuracy corpus, isolation evidence for both workers, and owner-approved M1 targets remain separate gates.

### Driver-accounted worker peak

On 2026-12-11 the owner temporarily enabled NVIDIA process accounting on the RTX 2050. The production worker at commit `0813a843cd03f020b21508cc7a6d4589d9e745c5` ran the same six clips, 120-second input, unload and rewarm under the UNIX-only socket restriction. It produced 1 edit in 190 reference words. The 120-second warm request took 923 ms and returned 330 words.

After reaping worker PID `24835`, NVML reported a lifetime allocation peak of **1,826,619,392 bytes (1,742 MiB)** and 9,548 ms of active context time. The `nvidia-smi` accounted-process query returned the same maximum. The release worker SHA-256 was `5bbcdb58c5e40d6d1a3a8fb5a549f5a438dcee7d53e8856826237a39df3ffd5b`. The full GPU reached an observed maximum of 1,796 MiB in 728 samples, with a 48 MiB baseline. The worker peak applies to this standalone process. Integrated M1 latency and memory acceptance remain under OQ-03. [NVIDIA driver accounting fields](https://docs.nvidia.com/deploy/nvml-api/620/api/structnvmlAccountingStats__t.html)
