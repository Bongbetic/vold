# Sync first-install directory entries

- applies: crates/vold/src/**, crates/vold/tests/**
- status: active
- updated: 2026-12-10

## Root cause
Installers can sync a committed file or generation while leaving newly created ancestor directory entries unsynced.

## Evidence
#6 passed its gate and failed data review because an interrupted first install could lose config or data directory entries after reported success.

## Fix
Sync the containing directories for new links before publishing the manifest or reporting success. A retry also syncs an existing link if an earlier sync failed.

## Prevention
Use the initialization retry regression in `crates/vold/tests/models.rs` when adding another durable first-install path. Assert the same visible state after an injected sync failure and retry.
