# UI Design Contract

Status: pending

<!-- pending: template value until a prototype is approved. active: set by bong-prototype when it locks the approved prototype here. none: set by setup-bong-skills for a project with no GUI. -->

## Approved Prototype

<!-- Path to approved prototype(s) (e.g., `.bong/prototypes/app-shell.html`) and approval date. -->

## Design Tokens

SRS §6 in [SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md](<SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md>) specifies Carbon v11 Gray 100 tokens and IBM Plex typography.

## Components & Layout Patterns

VoldStatusBar: bottom-center layer-shell overlay, click-through, non-focusable, 24px bottom margin, 36px minimum height, 420px maximum width, 8px 16px padding and 12px gap. See SRS §6.

## Required Interactive States

Follow SRS §§5–6 for listening, processing, outcomes, fallback, motion and display routing.

## Responsive Breakpoints & Accessibility

Target WCAG 2.2 AA where applicable to the non-interactive overlay. Support multiple outputs, reduced motion, and 150% text scaling. The SRS specifies a 420px maximum width; no viewport breakpoint is specified.
