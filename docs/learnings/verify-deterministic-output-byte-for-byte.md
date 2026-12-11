# Verify deterministic output byte for byte

- applies: acceptance/m1/**, acceptance/fixtures/golden/**
- status: active
- updated: 2026-12-11

## Root cause
Token counts and lexical matching missed changes to punctuation, identifiers and proposition scope. Two identical runs can repeat the same corruption.

## Evidence
Two ticket #8 reviews blocked AT-33 scoring. It could accept changing `1/2` to `1:2`, dropping the hyphen from `flag-`, or inserting words before a protected negation.

## Fix
Compute expected bytes independently from the observed input by applying only the permitted transformations. Compare both runs with that result and match production Unicode numeric and whitespace semantics.

## Prevention
Keep the literal corruption regressions and the full public Stage 2 fixture in `acceptance/m1/test_harness.py`. Use permitted transformations as positive controls and keep coverage for Unicode boundaries.
