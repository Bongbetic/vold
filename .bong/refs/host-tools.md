# Host tools: question and task-list tools

Built-in tools each install target offers for a structured question to the user and for a task list. Checked 2026-12-07 against each host's own documentation or source repository. Names are exact.

| Host | Question tool | Limits | Task-list tool | Source |
|---|---|---|---|---|
| Claude Code | `AskUserQuestion` | 1-4 questions, 2-4 options, header max 12 characters, "Other" row, multi-select. Not available in subagents | `TaskCreate`, `TaskGet`, `TaskList`, `TaskUpdate`. On by default only on Opus 4.7, Sonnet 4.6, Haiku 4.5 and earlier; else set `CLAUDE_CODE_ENABLE_TODO_TOOLS=1`. Older name: `TodoWrite` | Question: https://code.claude.com/docs/en/agent-sdk/user-input . Tasks: https://code.claude.com/docs/en/tools-reference |
| OpenAI Codex CLI | `request_user_input` | 1-3 questions, 2-3 options, header max 12 characters, free-form "Other" added by the client. Root thread only. Only in modes set at runtime | `update_plan`. At most one step `in_progress` | Question: https://github.com/openai/codex/blob/main/codex-rs/core/src/tools/handlers/request_user_input_spec.rs . Tasks: https://developers.openai.com/cookbook/examples/gpt-5/codex_prompting_guide.md |
| Cursor (agent / CLI) | none found (docs say "ask question tool"; no identifier) | none found | none found (to-do lists exist; no tool name) | Question: https://cursor.com/changelog/2-4 . Tasks: https://cursor.com/changelog/1-2 |
| OpenCode | `question` | none found. Multi-select via `multiple`; free-form answer always available | `todowrite`. Experimental, off by default: set `todo` to `true` under `experimental` | Question: https://opencode.ai/docs/tools/ . Tasks: https://opencode.ai/docs/config/ |
| Gemini CLI | `ask_user` | 1-4 questions; choice type needs 2-4 options; header max 16 characters; types: choice, text, yes/no | `write_todos`. One `in_progress` at a time. Experimental `tracker_*` tools need `experimental.taskTracker` | Question: https://geminicli.com/docs/tools/ask-user/ . Tasks: https://geminicli.com/docs/tools/todos/ |
| Amp | `ask_user_choice` (built-in since September 2026) | none found | none found (to-do list removed January 2026) | Question: https://ampcode.com/news/neo . Tasks: https://ampcode.com/news/todos-are-done |

Limits are per host. Do not copy one host's limit into another host's text.
"None found" or a missing tool means the tool is not in this session's tool list. Check the list before you fall back.

## Fallback rules

- Only the Orchestrator asks the user. Workers never ask and never own the task list.
- Put the detected or recommended value first. Free text comes through the tool's own "Other" choice where one exists.
- Open-ended items (product journeys, domain invariants) stay as plain chat questions.
- No question tool, or a non-interactive run: ask a numbered question in chat. Taking a stated default (recorded in `docs/context.md`) applies only to non-approval setup/grilling preferences, never to approval gates (silence never approves).
- No task-list tool: keep a checklist in `.bong/handoffs/tasks.md`.
- Tracker labels are the source of truth. The task list is a mirror of them.
