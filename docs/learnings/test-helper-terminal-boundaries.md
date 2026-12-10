# Test helper deadlines and terminal results together

- applies: crates/vold/src/**, crates/vold-asr/src/**
- status: active
- updated: 2026-12-10

## Root cause
Tests covered missing progress and malformed data separately. They did not exercise valid-looking output that arrived too late or came from a failed helper.

## Evidence
Ticket #3's data review required tests at the actual capture supervisor and controller before closing the late-output and failed-exit cases.

## Fix
The owner verifies deadlines, framed payload length and successful child exit before accepting audio. It retains reap authority independently of later triggers.

## Prevention
Use complete_helper_audio_requires_timely_successful_exit_before_a_lease as a pattern. Include an on-time success control and literal failures for valid-looking late or unsuccessful responses.
