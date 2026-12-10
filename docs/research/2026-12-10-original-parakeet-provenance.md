# Original Parakeet TDT 0.6B checkpoint availability

The owner confirmed that SRS v3.6 requires the original NVIDIA TDT 0.6B English generation. Research on 2026-12-10 found no publicly verifiable checkpoint or ONNX export for that generation.

- NVIDIA’s original public Parakeet family announcement lists 0.6B and 1.1B models with CTC and RNNT decoders. [NVIDIA Parakeet family announcement](https://developer.nvidia.com/blog/pushing-the-boundaries-of-speech-recognition-with-nemo-parakeet-asr-models/)
- NVIDIA’s checkpoint catalog lists English TDT 0.6B v2, multilingual TDT 0.6B v3, and English TDT 1.1B as distinct models. Its feature announcement identifies the published English 0.6B checkpoint as v2. [NeMo checkpoint catalog](https://docs.nvidia.com/nemo/speech/nightly/asr/asr_checkpoints.html) · [NVIDIA English v2 announcement](https://developer.nvidia.com/blog/nvidia-speech-ai-models-deliver-industry-leading-accuracy-and-performance/)
- NVIDIA’s NGC collection lists v2 and v3 artifacts. Hugging Face’s NVIDIA model APIs returned HTTP 401 for the unversioned and `-v1` 0.6B TDT IDs and HTTP 200 for `-v2`. A 401 alone cannot distinguish an unavailable repository from a private repository. The public v2 history starts at `0b6bf8d6df5bba480f5c020ad0d58137f3e39df5` on 2025-04-15. [NGC collection](https://catalog.ngc.nvidia.com/orgs/nvidia/-/collections/parakeet-tdt-0.6b/-) · [Public v2 history](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v2/commits/main)
- The independent parakeet.cpp release matrix identifies the unversioned 0.6B TDT generation as unpublished. Its reproducible conversions use public v2 or v3 assets. [Parity and checkpoint matrix](https://github.com/mudler/parakeet.cpp/blob/master/docs/parity.md)

Ticket #4 remains open pending an authorized original checkpoint with source, immutable revision, license and digest, or its verifiably derived ONNX export. The CUDA and all acceptance requirements remain in force.
