# Human decisions

Use `python3 .bong/scripts/bong_flow.py resume --parent <N>` and its `decisions` rows to recover the current question, revision, ID and answer for each key. Keep the same local state file across sessions. An answer of `null` is pending. A timeout or recommendation supplies no consent.

```bash
python3 .bong/scripts/bong_flow.py decision-open <N> <key> <revision> --question "<exact question>"
python3 .bong/scripts/bong_flow.py decision-answer <N> <key> <revision> --id <decision-id> --answer approve
```

Open before asking. Ask only for a pending decision, using the host question tool or numbered chat. Record `approve` or `reject` only from the user, with the ID captured when asking. Retry interrupted commands with the same arguments. Reuse a matching saved answer. When inputs change, open the new revision with `--replaces <current-id>`. Replace a rejection for the same revision only if the user explicitly asks to reconsider. Keep credentials out of decision records.

## Ticket approvals

`ticket-close <T> --verified --no-evidence` on a ticket without the `prototype` label, and `ticket-state <T> ready-for-agent`, refuse until the user approves. The refusal carries a `decision` object: key `human-<T>` (close) or `ready-<T>` (ready), a revision the script computes from the ticket's number, title and body, a `question`, and the `parent` to use as `<N>` (the ticket's own number when it has no parent spec). Open it with these fields unchanged, show the user the ticket as it reads now, record their answer and rerun the command. An edit to the ticket's title or body changes the revision, so an earlier approval no longer counts. `release-ticket <T> --to ready-for-agent` needs the same `ready-<T>` decision unless the ticket is `in-progress` or `in-review`, or `blocked` after `start-ticket` started it.

## Prototype approval

For a prototype gate with a parent spec, use `prototype-<T>`. Bind the revision to exactly what the user sees. For a self-contained preview use `git hash-object --no-filters -- <file>`. For a committed preview use the full commit ID only when it fixes the route and its dependencies. Ask whether the user approves that exact preview. Record `Approve` as `approve` and either `Iterate` or `New direction` as `reject`. Recheck the fingerprint before using a saved approval. Record the preview path in the Approved Prototype section of `docs/design.md` as `Preview: <path>`. For a committed route also record `Preview commit: <full-commit-id>`. Close checks the current preview against the recorded decision. For a dynamic preview without a fingerprintable file, close returns a `prototype-manual-<T>` decision bound to the locked design blob; show the user the exact preview and design, then record their approval and retry.
