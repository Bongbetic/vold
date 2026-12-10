# Shut down test listeners before asserting socket reclaim

- applies: crates/vold/src/supervision/**, acceptance/m1/**
- status: active
- updated: 2026-12-11

## Root cause

Closing one listening socket descriptor can leave the endpoint live while another descriptor refers to the same socket. Concurrent fork and exec made this observable in a test.

## Evidence

Ticket #7's workspace gate failed at the final stale-socket reclaim assertion. Retaining a duplicate listener reproduced the failure deterministically.

## Fix

Verify that reclaim preserves the live listener. Then explicitly shut down the test listener before checking that the now-stale socket can be reclaimed.

## Prevention

Use the retained-duplicate regression in `failed_llama_reclaim_preserves_live_and_changed_sockets` as a pattern. Preserve production's refusal to remove live, replaced or wrongly permissioned sockets.
