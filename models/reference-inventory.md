# Reference inventory (incomplete; not installable)

Production acceptance is blocked until the complete independent inventory is available. These are evidence, not an accepted production manifest. No digest is inferred from an install source.

- Silero VAD v5.1.2: upstream commit `6478567951ae5c9979ad7b234185b5515f4be7a1`, `src/silero_vad/data/silero_vad.onnx`; SHA-256 `2623a2953f6ff3d2c1e61740c6cdb7168133479b267dfef114a4a3cc5bdd788f`. [Upstream](https://github.com/snakers4/silero-vad/tree/6478567951ae5c9979ad7b234185b5515f4be7a1).
- ONNX Runtime CPU 1.22.0: `libonnxruntime.so.1.22.0`, SHA-256 `3da6146e14e7b8aaec625dde11d6114c7457c87a5f93d744897da8781e35c673`; upstream archive SHA-256 `8344d55f93d5bc5021ce342db50f62079daf39aaafb5d311a451846228be49b3`. [Release](https://github.com/microsoft/onnxruntime/releases/tag/v1.22.0). CPU is not the required CUDA provider.
- Qwen2.5-0.5B-Instruct Q4_K_M: `qwen2.5-0.5b-instruct-q4_k_m.gguf`, revision `9217f5db79a29953eb74d5343926648285ec7e67`, SHA-256 `74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db`. [Publisher metadata](https://huggingface.co/api/models/Qwen/Qwen2.5-0.5B-Instruct-GGUF/revision/9217f5db79a29953eb74d5343926648285ec7e67?blobs=true).

The three locally staged CPU files were rehashed against these values on 2026-12-10. Model weights are not included in the repository.

Required from artifact/runtime owners: authorized Parakeet TDT 0.6B v1 English checkpoint or qualified export, immutable provenance, license, exporter recipe and hashes of every consumed graph, external data, vocabulary and config; exact ORT CUDA provider and CUDA/cuDNN identities and hashes; exact llama-server build and dependency hashes. Do not substitute v2. The production parser intentionally rejects every profile until a complete independent reference inventory can be enforced.
