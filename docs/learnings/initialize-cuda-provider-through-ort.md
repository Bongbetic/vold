# Initialize the CUDA provider through ONNX Runtime

- applies: crates/vold-asr/src/**, crates/vold/src/supervision/**, acceptance/m1/**
- status: active
- updated: 2026-12-11

## Root cause

ONNX Runtime installs its provider host before loading the CUDA provider. Eager loading the CUDA library runs static initializers before the host is present.

## Evidence

Ticket #4 warmup crashed on the pinned CUDA provider after the preceding 20 libraries loaded successfully. The pinned production worker passed on the same RTX 2050 after the load order was corrected.

## Fix

Keep the CUDA provider in the verified private loader directory and let ONNX Runtime load it during provider initialization. Check the mapped device and inode against the held descriptor and enforce the pinned graph placement before reporting readiness.

## Prevention

Run the existing `cuda_provider_must_be_mapped_before_readiness` regression and the production worker fixture when changing the loader. The regression covers absence and substitution. The hardware fixture covers actual host initialization.
