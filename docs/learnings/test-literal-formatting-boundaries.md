# Test protected text around formatter delimiters

- applies: crates/vold/src/cleanup/**, crates/vold/src/**, crates/vold/tests/**
- status: active
- updated: 2026-12-10

## Root cause
Formatter fixtures tested normal delimiters but omitted compound neighbors, leaving token and marker transformations ambiguous.

## Evidence
Ticket #5 review found protected-token changes, partial sentinel expansion, and filler comma handling on only one side.

## Fix
Validate whole issued marker spans and preserve protected token bytes. Remove only one permitted adjoining comma.

## Prevention
For each format boundary, use the same representative content with a delimiter before, after and on both sides. Assert exact bytes through both the usual path and fallback, with ordinary punctuation as a positive control.
