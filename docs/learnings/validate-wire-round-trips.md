# Validate wire producer and consumer round trips

- applies: crates/vold-contract/**, crates/vold/src/**, crates/vold-asr/src/**
- status: active
- updated: 2026-12-10

## Root cause
Canonical examples covered valid payloads but missed contradictory field combinations and values that changed representation during serialization.

## Evidence
Ticket #2 needed five review fixes for nullable fields, routing, completion accounting and non-finite audio levels.

## Fix
Validate field relationships at the shared construction and decoding boundary. Reject non-finite RMS before serialization.

## Prevention
Use the literal regression fixtures in crates/vold-contract/tests/contracts.rs as examples. For each new adapter, test both directions and vary one required field or field relationship at a time.
