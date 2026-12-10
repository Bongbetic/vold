#!/usr/bin/env python3
"""Herdr TUI multi-pane orchestrator and failure/Advisor escalation manager."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any
from uuid import uuid4

SCRIPT_VERSION = 6
SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from bong_common import (
    DEFAULT_CONFIG_PATH,
    DEFAULT_STATE_PATH,
    DEFAULT_WORKER_TIMEOUT_MS,
    TRACKED_ROLES,
    RouteUnavailableError,
    _state_lock,
    add_common_args,
    dispatch_record_path,
    emit,
    error_detail,
    find_repo_root,
    harness_flags,
    harness_route,
    harness_version,
    load_config,
    load_state,
    resolve_repo_path,
    resolve_runtime,
    reviewer_pane_required,
    role_settings,
    run_cmd,
    runtime_mode,
    save_state,
    update_state,
    validate_id,
    write_dispatch_record,
)

FAILURE_HISTORY_LIMIT = 5
# Failures counted per ticket for the learn step (close-wave lesson candidates); the newest reasons are kept.
LESSON_EVIDENCE_KEY = "lesson_evidence"
LESSON_EVIDENCE_LIMIT = 10
HERDR_FREE_MODES = ("subagents", "single")  # Modes in which no Herdr pane is needed.
TAIL_LINES = 40
ADVISOR_LOG_TAIL_LINES = 400
MAX_UNANSWERED_ADVISOR_ATTEMPTS = 2
_TIMEOUT_WORD = re.compile(r"\btimeout\b|timed out", re.IGNORECASE)
_TICKET_WORKTREE = re.compile(r"ticket-([0-9]+)")
_TICKET_IN_NAME = re.compile(r"[a-z]+-([0-9]+)")
HOST_RUN_ROLES = ("worker", "reviewer", "researcher", "advisor")


class HerdrStartError(RouteUnavailableError):
    """herdr agent start failed after the pane was split.

    start_failed (route unavailable, next_action ask_user): the pane was closed, or closing it failed; the
    message says which.
    start_unconfirmed (route unconfirmed, next_action observe_pane): a worker's or reviewer's start could not be
    confirmed and its pane is kept and tracked; the agent may be running, so observe it before asking the user.
    """

    def __init__(
        self, message: str, role: str = "", kept_pane: str = "", dispatch_record_error: str | None = None
    ) -> None:
        # Set when the best-effort dispatch record of the kept pane could not be written; the error is unchanged.
        self.dispatch_record_error = dispatch_record_error
        if kept_pane:
            super().__init__(
                message,
                "start_unconfirmed",
                role,
                route="unconfirmed",
                next_action="observe_pane",
                hint=(
                    f"The pane is kept and tracked. Run bong_herdr.py observe {kept_pane} to read it without "
                    "sending input; ask the user only if the agent did not start. No other harness or model is "
                    "substituted."
                ),
            )
        else:
            super().__init__(message, "start_failed", role)

    def payload(self) -> dict[str, Any]:
        out = super().payload()
        if self.dispatch_record_error is not None:
            out.update(dispatch_record_written=False, dispatch_record_error=self.dispatch_record_error)
        return out


class HerdrPromptError(RuntimeError):
    """herdr agent prompt failed, or stalled: a failure other than a timeout."""


class HerdrReadError(RuntimeError):
    """The prompt was accepted; reading the agent state or pane output afterwards failed."""


class HumanDecisionRequiredError(RuntimeError):
    """A ticket reached the point where a human must decide, and no approval is recorded for it."""

    def __init__(self, ticket_id: str, decision: dict[str, Any], action: str) -> None:
        super().__init__(
            f"Ticket #{ticket_id} needs a human decision before {action}: {decision['reason']}. "
            "Ask the user (Retry, Release or Abandon) and record the answer first."
        )
        self.ticket_id = ticket_id
        self.decision = decision

    def payload(self) -> dict[str, Any]:
        return {
            "error": str(self),
            "status": "human_decision_required",
            "ticket_id": self.ticket_id,
            "decision": decision_fields(self.decision),
            "next_action": "ask_user",
            "hint": (
                "Open the decision with bong_flow.py decision-open <parent> <key> <revision> --question "
                "\"<question>\", ask the user, then record approve (Retry or Release) or reject (Abandon) with "
                "decision-answer. An approval lifts this refusal for this revision only."
            ),
        }


def _ticket_worktree(root: Path, cwd: str | Path | None) -> tuple[Path, str] | None:
    """(worktree root, ticket) when cwd is at or under <root>/.bong/worktrees/ticket-<T>, else None."""
    if not cwd:
        return None
    try:
        worktrees = (root / ".bong" / "worktrees").resolve()
        rel = Path(cwd).resolve().relative_to(worktrees)
    except (OSError, RuntimeError, TypeError, ValueError):
        return None
    match = _TICKET_WORKTREE.fullmatch(rel.parts[0]) if rel.parts else None
    return (worktrees / rel.parts[0], match.group(1)) if match else None


def _worktree_ticket(root: Path, cwd: str | Path | None) -> str | None:
    """The ticket whose worktree contains cwd, else None."""
    found = _ticket_worktree(root, cwd)
    return found[1] if found else None


def _writer_key(root: Path, cwd: str | Path) -> Path:
    """What two workers must not share: the ticket worktree containing cwd, else cwd itself."""
    found = _ticket_worktree(root, cwd)
    return found[0] if found else Path(cwd).resolve()


def _dispatch_ticket(root: Path, cwd: Path, agent_name: str) -> str | None:
    """The ticket a pane works on: its ticket worktree, else a <role>-<T> agent name."""
    match = _TICKET_IN_NAME.fullmatch(agent_name)
    return _worktree_ticket(root, cwd) or (match.group(1) if match else None)


def build_agent_args(
    kind: str,
    model: str | None = None,
    effort: str | None = None,
    extra_args: list[str] | None = None,
) -> list[str]:
    """Translate role (kind, model, effort, extra_args) into CLI flags.

    A setting the harness has no flag for is left out (harness_route reports it as dropped). An unknown kind
    with a model or effort raises ValueError: there is no verified flag to guess.
    """
    flags, _dropped, unmapped = harness_flags(kind, model, effort, extra_args)
    if unmapped:
        raise ValueError(
            f"harness {kind!r} has no verified flag mapping for {' and '.join(unmapped)}; "
            "only extra_args are passed to it"
        )
    return flags


def _parse_json_output(stdout: str) -> dict[str, Any]:
    text = (stdout or "").strip()
    if not text:
        return {}
    return json.loads(text)


def _extract_agent_state(payload: dict[str, Any]) -> str:
    result = payload.get("result") if isinstance(payload.get("result"), dict) else payload
    if isinstance(result, dict):
        agent_obj = result.get("agent") if isinstance(result.get("agent"), dict) else result
        for key in ("agent_status", "state", "status"):
            val = agent_obj.get(key)
            if isinstance(val, str) and val.strip():
                return val.strip().lower()
    return "unknown"


def _herdr_resource(payload: dict[str, Any], kind: str) -> dict[str, Any]:
    result = payload.get("result") if isinstance(payload.get("result"), dict) else payload
    return result.get(kind) if isinstance(result.get(kind), dict) else result


def _extract_pane_id(payload: dict[str, Any]) -> str:
    pane = _herdr_resource(payload, "pane")
    pid = pane.get("pane_id") or pane.get("id")
    if isinstance(pid, str) and pid.strip():
        return pid.strip()
    raise ValueError(f"Could not extract pane_id from herdr output: {payload!r}")


def _choose_split_direction(layout_payload: dict[str, Any]) -> str:
    result = layout_payload.get("result") if isinstance(layout_payload.get("result"), dict) else layout_payload
    if isinstance(result, dict):
        target = result.get("layout") if isinstance(result.get("layout"), dict) else result
        if isinstance(target.get("pane"), dict):
            target = target["pane"]
        cols = target.get("cols") or target.get("width")
        rows = target.get("rows") or target.get("height")
        if isinstance(cols, (int, float)) and isinstance(rows, (int, float)) and rows > 0:
            # Terminal cells are ~2x taller than wide, so cols >= rows * 2 feels wider visually.
            return "right" if cols >= rows * 2 else "down"
    return "right"


def check_herdr_env(repo_root: Path, mode: str = "herdr") -> dict[str, Any]:
    """Verify running inside Herdr (HERDR_ENV=1) and query herdr status. The error names the runtime mode."""
    if os.environ.get("HERDR_ENV", "") != "1":
        raise RuntimeError(
            f"Not running inside a Herdr-managed pane (HERDR_ENV != 1) with runtime.mode '{mode}'. "
            "Launch inside Herdr or set runtime.mode to 'subagents' or 'single'."
        )
    proc = run_cmd(["herdr", "status"], cwd=repo_root)
    return {
        "herdr_env": True,
        "workspace_id": os.environ.get("HERDR_WORKSPACE_ID", ""),
        "tab_id": os.environ.get("HERDR_TAB_ID", ""),
        "pane_id": os.environ.get("HERDR_PANE_ID", ""),
        "status_output": proc.stdout.strip(),
    }


def check_runtime(config: dict[str, Any] | None, repo_root: Path) -> dict[str, Any]:
    """check: Herdr is needed only in herdr mode. With no config file, the Herdr check runs as before."""
    mode = runtime_mode(config) if config is not None else "herdr"
    if mode in HERDR_FREE_MODES:
        return {"status": "ok", "herdr": "not required", "mode": mode}
    return check_herdr_env(repo_root, mode)


def _resolve_role_config(config: dict[str, Any], role: str) -> tuple[dict[str, Any], str]:
    """(settings, source role). A reviewer without roles.reviewer uses roles.worker (source "worker")."""
    settings, source = role_settings(config, role)
    if settings is None:
        raise ValueError(f"Role '{role}' is not defined in config.roles.")
    return settings, source


def _advisor_cfg(config: dict[str, Any]) -> dict[str, Any]:
    roles = config.get("roles")
    if roles is None:
        return {}
    if not isinstance(roles, dict):
        raise ValueError("roles must be an object")
    advisor = roles.get("advisor")
    if advisor is None:
        return {}
    if not isinstance(advisor, dict):
        raise ValueError("roles.advisor must be an object")
    return advisor


def _advisor_thresholds(config: dict[str, Any]) -> tuple[int, int]:
    """Return validated (trigger_after_failures, max_post_advisor_retries)."""
    advisor_cfg = _advisor_cfg(config)
    trigger_after = advisor_cfg.get("trigger_after_failures", 3)
    if isinstance(trigger_after, bool) or not isinstance(trigger_after, int) or trigger_after < 1:
        raise ValueError(f"roles.advisor.trigger_after_failures must be an integer >= 1 (got {trigger_after!r})")
    max_post = advisor_cfg.get("max_post_advisor_retries", 2)
    if isinstance(max_post, bool) or not isinstance(max_post, int) or max_post < 0:
        raise ValueError(f"roles.advisor.max_post_advisor_retries must be an integer >= 0 (got {max_post!r})")
    return trigger_after, max_post


def advisor_enabled(config: dict[str, Any]) -> bool:
    """The only reader of roles.advisor.enabled. Only JSON true enables it; a missing key, "true" or 1 do not."""
    return _advisor_cfg(config).get("enabled", False) is True


def worker_timeout_ms(config: dict[str, Any], timeout_ms: int | None = None) -> int:
    """Wait for a worker reply: the --timeout value when given, else runtime.worker_timeout_ms, else the default."""
    if timeout_ms is not None:
        if isinstance(timeout_ms, bool) or not isinstance(timeout_ms, int) or timeout_ms < 1:
            raise ValueError(f"--timeout must be an integer >= 1 (got {timeout_ms!r})")
        return timeout_ms
    runtime = config.get("runtime") or {}
    if "worker_timeout_ms" not in runtime:
        return DEFAULT_WORKER_TIMEOUT_MS
    value = runtime["worker_timeout_ms"]
    if isinstance(value, bool) or not isinstance(value, int) or value < 1:
        raise ValueError(f"runtime.worker_timeout_ms must be an integer >= 1 (got {value!r})")
    return value


def _new_ticket() -> dict[str, Any]:
    return {
        "consecutive_failures": 0,
        "advisor_consultations": 0,
        "post_advisor_failures": 0,
        "advisor_attempts_unanswered": 0,
        "history": [],
    }


def _ticket_entry(state: dict[str, Any], key: str) -> dict[str, Any]:
    """Return a copy of the ticket record, with defaults for keys an older state file lacks."""
    return {**_new_ticket(), **(state["tickets"].get(key) or {})}


def _failure_history(entry: dict[str, Any]) -> list[Any]:
    history = entry.get("history")
    return list(history) if isinstance(history, list) else []


def _log_tail(log_text: str) -> str:
    """The last ADVISOR_LOG_TAIL_LINES lines of a failure log, after a line that says how many were cut."""
    lines = log_text.splitlines()
    cut = len(lines) - ADVISOR_LOG_TAIL_LINES
    if cut <= 0:
        return log_text
    kept = "\n".join(lines[cut:])
    return f"[{cut} lines cut; the last {ADVISOR_LOG_TAIL_LINES} lines follow]\n{kept}\n"


def _advisor_brief(ticket_id: str, entry: dict[str, Any], log_text: str, handoff_path: Path) -> str:
    """The Advisor brief file: ticket, failure history and the log tail."""
    history = "\n".join(
        f"- {item.get('timestamp', '')}: {item.get('reason', '')}"
        for item in _failure_history(entry)
        if isinstance(item, dict)
    )
    return (
        f"Advisor consultation for ticket #{ticket_id} after {entry['consecutive_failures']} consecutive failures.\n"
        "Inspect the failure log below, current git diff, and docs/context.md.\n"
        "Do NOT implement production edits yourself. Write a concrete root-cause diagnosis and step-by-step "
        f"fix plan to {handoff_path} and reply with the path.\n\n"
        f"--- FAILURE HISTORY ---\n{history}\n\n"
        f"--- FAILURE LOG ---\n{_log_tail(log_text)}"
    )


def _herdr_consult_prompt(ticket_id: str, entry: dict[str, Any], brief_path: Path, handoff_path: Path) -> str:
    """Short prompt for a Herdr Advisor pane. The brief file holds the log, so the command argument stays small."""
    return (
        f"Advisor consultation for ticket #{ticket_id} after {entry['consecutive_failures']} consecutive failures. "
        f"Read the brief at {brief_path}; it holds the failure history and the tail of the failure log. "
        "Also inspect the current git diff and docs/context.md. "
        "Do NOT implement production edits yourself. Write a concrete root-cause diagnosis and step-by-step fix plan "
        f"to {handoff_path} and reply with the path."
    )


def _close_pane(pane_id: str, root: Path) -> str:
    """Close a Herdr pane. Return "" when it closed, otherwise why it did not close."""
    try:
        proc = run_cmd(["herdr", "pane", "close", pane_id], cwd=root, check=False)
    except (OSError, RuntimeError) as exc:
        return str(exc)
    if proc.returncode == 0 or _herdr_error_code(proc) == "pane_not_found":
        return ""
    detail = error_detail(proc)
    return f"exit {proc.returncode}" + (f": {detail}" if detail else "")


def _require_reusable_pane(agent_name: str, existing: dict[str, Any], role: str, target_cwd: Path) -> None:
    """Raise when a live tracked pane was recorded for another role or working directory."""
    recorded_role = existing.get("role")
    recorded_cwd = existing.get("cwd")
    same_dir = isinstance(recorded_cwd, str) and Path(recorded_cwd).resolve() == target_cwd
    if recorded_role == role and same_dir:
        return
    raise RuntimeError(
        f"Pane {existing['pane_id']} already runs agent {agent_name!r} with role {recorded_role!r} and cwd "
        f"{recorded_cwd!r}; this request needs role {role!r} and cwd {str(target_cwd)!r}. "
        f"Run `stop --name {agent_name}` first or use another --name."
    )


def _herdr_error_code(proc: subprocess.CompletedProcess[str]) -> str:
    for output in (proc.stderr, proc.stdout):
        try:
            error = json.loads(output or "{}").get("error", {})
            if isinstance(error, dict) and isinstance(error.get("code"), str):
                return error["code"]
        except (ValueError, AttributeError):
            pass
    return ""


def _worker_probe(name: str, record: dict[str, Any], root: Path) -> tuple[str, str]:
    """Read the named agent and verify it belongs to the recorded pane."""
    pane_id = record["pane_id"]
    if record.get("socket") and record["socket"] != os.environ.get("HERDR_SOCKET_PATH"):
        return "unknown", "The worker was recorded in a different Herdr session."
    try:
        probe = run_cmd(["herdr", "agent", "get", name], cwd=root, check=False)
        if probe.returncode:
            if _herdr_error_code(probe) == "agent_not_found":
                pane = run_cmd(["herdr", "pane", "get", pane_id], cwd=root, check=False)
                if pane.returncode and _herdr_error_code(pane) == "pane_not_found":
                    return "missing", f"Tracked pane {pane_id} is gone."
            return "unknown", error_detail(probe) or "Could not verify the named worker."
        payload = _parse_json_output(probe.stdout)
        agent = _herdr_resource(payload, "agent")
        actual_pane = agent.get("pane_id") or _extract_pane_id(payload)
        if actual_pane != pane_id:
            return "unknown", f"Herdr reports {name} in pane {actual_pane}; expected {pane_id}."
        if record.get("terminal_id") and agent.get("terminal_id") != record["terminal_id"]:
            return "unknown", f"Herdr reports a different terminal for tracked pane {pane_id}."
        actual_cwd = agent.get("cwd")
        if actual_cwd and Path(actual_cwd).resolve() != Path(record["cwd"]).resolve():
            return "unknown", f"Herdr reports {name} in {actual_cwd}; expected {record['cwd']}."
        return _extract_agent_state(payload), ""
    except (AttributeError, KeyError, OSError, RuntimeError, TypeError, ValueError) as exc:
        return "unknown", str(exc)


def _duplicate_worker(
    state: dict[str, Any], agent_name: str, target_cwd: Path, root: Path
) -> tuple[str, dict[str, Any], str] | None:
    """Another tracked worker for the same worktree that is not confirmed gone: (name, record, lifecycle).

    The worktree is the key: it is what two workers would both write to, whatever their pane names. A cwd
    inside a ticket worktree counts as that worktree.
    """
    key = _writer_key(root, target_cwd)
    for other, record in state["panes"].items():
        if other == agent_name or not isinstance(record, dict) or record.get("role") != "worker":
            continue
        recorded_cwd = record.get("cwd")
        if not record.get("pane_id") or not isinstance(recorded_cwd, str):
            continue
        if _writer_key(root, recorded_cwd) != key:
            continue
        lifecycle, _detail = _worker_probe(other, record, root)
        if lifecycle != "missing":
            return other, record, lifecycle
    return None


def _dispatch_record(
    run_id: str,
    ticket: str | None,
    agent_name: str,
    role: str,
    source: str,
    role_cfg: dict[str, Any],
    route: dict[str, Any],
    argv: list[str],
    version: str,
    pane_id: str,
    cwd: Path,
    start: str,
) -> dict[str, Any]:
    """Durable record of one Herdr dispatch. The effective model and effort stay unverified: Herdr confirms
    that the agent started, not which model it runs."""
    binary = route["binary"]
    return {
        "run_id": run_id,
        "source": "herdr_spawn",
        "timestamp": datetime.now(timezone.utc).isoformat(),
        "ticket": ticket,
        "agent": agent_name,
        "role": role,
        "settings_from": f"roles.{source}",
        "requested": {
            "agent": role_cfg.get("agent", ""),
            "model": role_cfg.get("model", ""),
            "effort": role_cfg.get("effort", ""),
            "extra_args": role_cfg.get("extra_args", []),
        },
        "flags": route["flags"],
        "dropped": route["dropped"],
        "argv": argv,
        "harness": {"binary": binary, "path": shutil.which(binary) or "", "version": version},
        "pane_id": pane_id,
        "cwd": str(cwd),
        "start": start,
        "effective": {"model": "unverified", "effort": "unverified"},
    }


def spawn_agent_pane(
    config: dict[str, Any],
    role: str,
    name: str | None = None,
    cwd: Path | None = None,
    state_path: str = DEFAULT_STATE_PATH,
    repo_root: Path | None = None,
) -> dict[str, Any]:
    """Spawn (or reuse) a Herdr sibling pane running the configured role agent.

    Only in runtime.mode herdr: other modes run on the host model and never launch a harness. An unavailable
    route (unknown harness with model/effort, harness binary not on PATH) raises RouteUnavailableError before
    any pane is split or state is written; no other harness or model is substituted. A reviewer without
    roles.reviewer runs with roles.worker settings.

    A new worker is refused while another tracked worker for the same worktree is not confirmed gone, and
    for a ticket at the human-escalation point without a recorded approval. Each new pane gets a durable
    dispatch record in .bong/handoffs.
    """
    root = repo_root or find_repo_root()
    mode = runtime_mode(config)
    if mode != "herdr":
        raise RuntimeError(
            f"spawn runs only in runtime.mode 'herdr' (runtime.mode is {mode!r}); in {mode!r} mode the work runs "
            "on the host agent's model and no harness is launched."
        )
    check_herdr_env(root, mode)
    role_cfg, source = _resolve_role_config(config, role)
    if role == "advisor" and not advisor_enabled(config):
        raise RuntimeError("Advisor role is disabled in .bong/config.json.")

    agent_name = (name or role).strip().lower()
    target_cwd = (cwd or root).resolve()
    kind = str(role_cfg.get("agent", "")).strip()
    if not kind:
        raise ValueError(f"Role '{role}' missing 'agent' kind in config.roles.")
    route = harness_route(source, role_cfg)
    if route.get("reason") == "unknown_harness_settings":
        raise RouteUnavailableError(route["error"], route["reason"], role)
    agent_flags = route["flags"]
    ticket = _dispatch_ticket(root, target_cwd, agent_name)
    # Read outside the state lock; only verified harnesses are run, with a short timeout.
    version = harness_version(route["binary"]) if route["route"] == "available" else "unknown"

    lock_path = resolve_repo_path(state_path, root).with_suffix(".lock")
    with _state_lock(lock_path):
        state = load_state(state_path, root)

        # Reuse existing tracked pane if still alive in Herdr.
        existing = state["panes"].get(agent_name)
        if isinstance(existing, dict) and existing.get("pane_id"):
            if role in TRACKED_ROLES or existing.get("role") in TRACKED_ROLES:
                _require_reusable_pane(agent_name, existing, role, target_cwd)
                lifecycle, detail = _worker_probe(agent_name, existing, root)
                result = {
                    "status": "reused" if lifecycle in {"idle", "done", "working", "blocked"} else "unknown",
                    "mode": mode,
                    "agent": agent_name,
                    "role": role,
                    "pane_id": existing["pane_id"],
                    "lifecycle": lifecycle,
                    "cwd": existing["cwd"],
                }
                if lifecycle == "missing":
                    result["status"] = "failed"
                if detail:
                    result["message"] = detail
                return result
            probe = run_cmd(["herdr", "agent", "get", agent_name], cwd=root, check=False)
            if probe.returncode == 0:
                info = _parse_json_output(probe.stdout)
                lifecycle = _extract_agent_state(info)
                if lifecycle in {"idle", "done", "working", "blocked"}:
                    _require_reusable_pane(agent_name, existing, role, target_cwd)
                    return {
                        "status": "reused",
                        "mode": mode,
                        "agent": agent_name,
                        "role": role,
                        "pane_id": existing["pane_id"],
                        "lifecycle": lifecycle,
                        "cwd": existing.get("cwd", str(target_cwd)),
                    }

        if role == "worker":
            if duplicate := _duplicate_worker(state, agent_name, target_cwd, root):
                other, other_record, lifecycle = duplicate
                raise RuntimeError(
                    f"Worktree {str(target_cwd)!r} already has worker {other!r} in pane {other_record['pane_id']} "
                    f"(lifecycle {lifecycle}); one live worker per worktree. Use --name {other} to reuse it, or "
                    f"confirm its writer stopped and run `stop --name {other}` (add --forget for a stale "
                    "registration) before starting another."
                )
            if ticket is not None:
                require_human_decision(config, state, ticket, "a worker starts")

        if route["route"] == "unavailable":  # binary_missing: checked here so a live tracked pane is still reused.
            raise RouteUnavailableError(route["error"], route["reason"], role)

        caller_pane = os.environ.get("HERDR_PANE_ID", "")
        pane_target = ["--pane", caller_pane] if caller_pane else ["--current"]
        layout_proc = run_cmd(["herdr", "pane", "layout", *pane_target], cwd=root, check=False)
        layout_json = _parse_json_output(layout_proc.stdout) if layout_proc.returncode == 0 else {}
        direction = _choose_split_direction(layout_json)

        split_proc = run_cmd(
            ["herdr", "pane", "split", *pane_target, "--direction", direction, "--cwd", str(target_cwd), "--no-focus"],
            cwd=root,
        )
        split = _parse_json_output(split_proc.stdout)
        pane_id = _extract_pane_id(split)

        run_id = uuid4().hex
        dispatch_path = dispatch_record_path(root, run_id, ticket)
        record = {
            "pane_id": pane_id,
            "role": role,
            "kind": kind,
            "model": role_cfg.get("model", ""),
            "effort": role_cfg.get("effort", ""),
            "cwd": str(target_cwd),
            "run_id": run_id,
            "dispatch_record": str(dispatch_path),
        }
        if ticket is not None:
            record["ticket"] = ticket
        tracked = role in TRACKED_ROLES
        if tracked:
            record["attempt"] = None
            if socket := os.environ.get("HERDR_SOCKET_PATH"):
                record["socket"] = socket
            if terminal_id := _herdr_resource(split, "pane").get("terminal_id"):
                record["terminal_id"] = terminal_id
            state["panes"][agent_name] = record
            save_state(state, state_path, root)

        start_cmd = ["herdr", "agent", "start", agent_name, "--kind", kind, "--pane", pane_id]
        if agent_flags:
            start_cmd.append("--")
            start_cmd.extend(agent_flags)

        def write_record(start: str) -> str | None:
            """Best effort: the agent may already be running, so a write failure is reported, never raised."""
            try:
                write_dispatch_record(
                    root,
                    _dispatch_record(
                        run_id, ticket, agent_name, role, source, role_cfg, route, start_cmd, version, pane_id,
                        target_cwd, start,
                    ),
                )
            except (OSError, TypeError, ValueError) as exc:
                return f"{type(exc).__name__}: {exc}"
            return None

        try:
            started = run_cmd(start_cmd, cwd=root)
        except (OSError, RuntimeError) as exc:
            if tracked:
                record_error = write_record("unconfirmed")
                raise HerdrStartError(
                    f"Could not confirm start of {agent_name!r} in pane {pane_id}: {exc}. Observe the tracked pane.",
                    role,
                    kept_pane=agent_name,
                    dispatch_record_error=record_error,
                ) from exc
            close_error = _close_pane(pane_id, root)
            closed = "closed: yes" if not close_error else f"closed: no, {close_error}"
            raise HerdrStartError(
                f"herdr agent start failed for {agent_name!r} (pane {pane_id} {closed}): {exc}", role
            ) from exc
        if tracked and not record.get("terminal_id"):
            try:
                terminal_id = _herdr_resource(_parse_json_output(started.stdout), "agent").get("terminal_id")
            except (AttributeError, ValueError):
                terminal_id = None
            if terminal_id:
                record["terminal_id"] = terminal_id
                save_state(state, state_path, root)
        elif not tracked:
            state["panes"][agent_name] = record
            save_state(state, state_path, root)
        record_error = write_record("confirmed")  # After the pane is in state, so stop can always find it.

    result = {
        "status": "spawned",
        "mode": mode,
        "agent": agent_name,
        "role": role,
        "kind": kind,
        "pane_id": pane_id,
        "direction": direction,
        "cwd": str(target_cwd),
        "flags": agent_flags,
        "dropped": route["dropped"],
        "run_id": run_id,
        "dispatch_record": str(dispatch_path),
    }
    if source != role:
        result["settings_from"] = f"roles.{source}"
    if record_error is not None:
        # The agent started; only its record is missing. dispatch_record names the path that was not written.
        result.update(dispatch_record_written=False, dispatch_record_error=record_error)
    return result


def _names_timeout(proc: subprocess.CompletedProcess[str]) -> bool:
    """True when a failed herdr call reports a timeout in its output."""
    return bool(_TIMEOUT_WORD.search(f"{proc.stdout or ''}\n{proc.stderr or ''}"))


def _command_failed(cmd: list[str], proc: subprocess.CompletedProcess[str]) -> RuntimeError:
    """The same error run_cmd raises for a failed command."""
    detail = error_detail(proc)
    return RuntimeError(f"Command failed ({proc.returncode}): {' '.join(cmd)}\n{detail}")


def _agent_lifecycle(agent_name: str, root: Path) -> str:
    """Lifecycle state herdr reports for an agent (herdr agent get)."""
    proc = run_cmd(["herdr", "agent", "get", agent_name], cwd=root)
    return _extract_agent_state(_parse_json_output(proc.stdout))


def _blocked_result(agent_name: str, mode: str, root: Path) -> dict[str, Any]:
    """Blocked status with the prompt text. A full-screen prompt drawn on the alternate screen never reaches
    scrollback, so an empty or failed recent read falls back to the visible screen."""
    output = ""
    for source in ("recent-unwrapped", "visible"):
        read_proc = run_cmd(
            ["herdr", "agent", "read", agent_name, "--source", source, "--lines", "80"],
            cwd=root,
            check=False,
        )
        output = (read_proc.stdout or "") if read_proc.returncode == 0 else ""
        if output.strip():
            break
    return {
        "status": "blocked",
        "mode": mode,
        "agent": agent_name,
        "message": "Target agent is waiting at an approval or question prompt. Surface to human before sending input.",
        "terminal_output": output,
    }


def _worker_handoff(path: str) -> tuple[bytes, int | None]:
    if not path:
        return b"", None
    try:
        target = Path(path)
        data = target.read_bytes()
        return data, target.stat().st_mtime_ns
    except FileNotFoundError:
        return b"", None


def _worker_observation(
    name: str, record: dict[str, Any], root: Path, mode: str, lifecycle: str, detail: str,
) -> dict[str, Any]:
    result = {"agent": name, "mode": mode, "pane_id": record["pane_id"], "cwd": record["cwd"], "lifecycle": lifecycle}
    if lifecycle == "blocked":
        return {**result, **_blocked_result(name, mode, root)}
    if lifecycle == "working":
        return {**result, "status": "working"}
    if lifecycle not in {"idle", "done", "missing"}:
        return {**result, "status": "unknown", "message": detail or "Herdr cannot determine the worker lifecycle."}

    attempt = record.get("attempt")
    if attempt is None:
        if lifecycle == "missing":
            return {**result, "status": "failed", "message": detail}
        if "attempt" not in record:
            return {**result, "status": "unknown", "message": "This older worker record has no submission history."}
        return {**result, "status": "ready"}
    handoff = attempt["handoff"]
    data, mtime_ns = _worker_handoff(handoff)
    prev_mtime_ns = attempt.get("previous_handoff_mtime_ns")
    fresh = bool(data.strip()) and (
        hashlib.sha256(data).hexdigest() != attempt["previous_handoff"]
        or (isinstance(prev_mtime_ns, int) and mtime_ns is not None and mtime_ns > prev_mtime_ns)
    )
    if fresh:
        return {
            **result,
            "status": "ok",
            "handoff_path": handoff,
            "handoff_content": data.decode("utf-8", errors="replace"),
        }
    if lifecycle == "missing" or attempt["phase"] in {"accepted", "working"}:
        if not handoff and lifecycle != "missing" and attempt["phase"] == "accepted":
            return {**result, "status": "ok", "handoff_path": "", "handoff_content": ""}
        return {**result, "status": "failed", "message": detail or "Worker settled without a current handoff."}
    return {**result, "status": "unknown", "message": "Submission was not confirmed and no current handoff exists."}


def observe_worker(
    name: str, config: dict[str, Any], cwd: Path | None, state_path: str, root: Path,
) -> dict[str, Any]:
    """Observe a tracked worker or reviewer without submitting input or changing its recorded state."""
    mode = runtime_mode(config)
    check_herdr_env(root, mode)
    name = name.strip().lower()
    record = load_state(state_path, root)["panes"].get(name)
    if not isinstance(record, dict) or record.get("role") not in TRACKED_ROLES or not record.get("pane_id"):
        raise RuntimeError(f"No tracked worker named {name!r}.")
    if cwd is not None:
        _require_reusable_pane(name, record, record["role"], cwd.resolve())
    return _worker_observation(name, record, root, mode, *_worker_probe(name, record, root))


def _ask_tracked_worker(
    name: str, prompt: str, handoff: Path | None, wait_ms: int, root: Path, mode: str,
    state_path: str, cwd: Path | None, retry: bool, force: bool = False, config: dict[str, Any] | None = None,
) -> dict[str, Any] | None:
    """Prompt a tracked worker or reviewer pane; None when name is not a tracked pane (and no --cwd or --retry).

    With config, a brief to a worker whose worktree is a ticket at the human-escalation point is refused
    (HumanDecisionRequiredError) unless the user's approval is recorded. Observing is never refused.
    """
    if force and not retry:
        raise ValueError("--force requires --retry.")
    lock = resolve_repo_path(state_path, root).with_suffix(".lock")
    with _state_lock(lock):
        state = load_state(state_path, root)
        record = state["panes"].get(name)
        if not isinstance(record, dict) or record.get("role") not in TRACKED_ROLES or not record.get("pane_id"):
            if cwd is not None or retry:
                raise RuntimeError(f"No tracked worker named {name!r}.")
            return None
        if cwd is not None:
            _require_reusable_pane(name, record, record["role"], cwd.resolve())
        lifecycle, detail = _worker_probe(name, record, root)
        observed = _worker_observation(name, record, root, mode, lifecycle, detail)
        retryable = {"ok", "failed", "unknown"} if force else {"ok", "failed"}
        if lifecycle not in {"idle", "done"} or (
            observed["status"] != "ready" and not (retry and observed["status"] in retryable)
        ):
            return observed
        if config is not None and record["role"] == "worker":
            if (ticket := _worktree_ticket(root, record.get("cwd"))) is not None:
                require_human_decision(config, state, ticket, "a worker is briefed")
        previous = (record.get("attempt") or {}).get("handoff")
        if cwd is not None and handoff is None and not previous:
            raise ValueError("Tracked worker dispatch requires --handoff.")
        target = str(resolve_repo_path(handoff, root).resolve()) if handoff is not None else previous or ""
        prev_data, prev_mtime_ns = _worker_handoff(target)
        attempt = {
            "id": uuid4().hex,
            "phase": "pending",
            "handoff": target,
            "previous_handoff": hashlib.sha256(prev_data).hexdigest(),
            "previous_handoff_mtime_ns": prev_mtime_ns,
        }
        record["attempt"] = attempt
        save_state(state, state_path, root)

    prompt_cmd = ["herdr", "agent", "prompt", name, prompt, "--wait", "--timeout", str(wait_ms)]
    try:
        response = run_cmd(prompt_cmd, cwd=root, check=False)
    except (OSError, RuntimeError) as exc:
        response = subprocess.CompletedProcess(prompt_cmd, 1, stdout="", stderr=str(exc))
    lifecycle, detail = _worker_probe(name, record, root)
    phase = "accepted" if response.returncode == 0 else "working" if lifecycle == "working" else "pending"
    with _state_lock(lock):
        state = load_state(state_path, root)
        current = state["panes"].get(name) or {}
        if (current.get("attempt") or {}).get("id") == attempt["id"]:
            current["attempt"]["phase"] = phase
            save_state(state, state_path, root)
    attempt["phase"] = phase
    observed = _worker_observation(name, record, root, mode, lifecycle, detail)
    if response.returncode != 0:
        observed["prompt_error"] = error_detail(response)
        if _names_timeout(response):
            observed["timeout_ms_used"] = wait_ms
    return observed


def ask_agent_pane(
    agent_name: str,
    prompt_text: str,
    handoff_path: Path | None = None,
    timeout_ms: int | None = None,
    repo_root: Path | None = None,
    mode: str = "herdr",
    state_path: str = DEFAULT_STATE_PATH,
    cwd: Path | None = None,
    retry: bool = False,
    force: bool = False,
    config: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Send prompt to an active Herdr agent pane after guarding against blocked UI state.

    config enables the failure cap for tracked workers (the ask command passes it).

    timeout_ms None means DEFAULT_WORKER_TIMEOUT_MS; callers resolve runtime.worker_timeout_ms first.
    A timeout from herdr returns status "timeout" with the last TAIL_LINES lines of the pane.
    A pane blocked before or after the prompt returns status "blocked": no answer came back.
    """
    if force and not retry:
        raise ValueError("--force requires --retry.")
    root = repo_root or find_repo_root()
    check_herdr_env(root, mode)
    agent_name = agent_name.strip().lower()
    wait_ms = DEFAULT_WORKER_TIMEOUT_MS if timeout_ms is None else timeout_ms

    tracked = _ask_tracked_worker(
        agent_name, prompt_text, handoff_path, wait_ms, root, mode, state_path, cwd, retry, force, config
    )
    if tracked is not None:
        return tracked

    if _agent_lifecycle(agent_name, root) == "blocked":
        return _blocked_result(agent_name, mode, root)

    prompt_cmd = ["herdr", "agent", "prompt", agent_name, prompt_text, "--wait", "--timeout", str(wait_ms)]
    prompt_proc = run_cmd(prompt_cmd, cwd=root, check=False)
    if prompt_proc.returncode != 0:
        if not _names_timeout(prompt_proc):
            raise HerdrPromptError(str(_command_failed(prompt_cmd, prompt_proc)))
        tail_proc = run_cmd(
            ["herdr", "agent", "read", agent_name, "--source", "recent-unwrapped", "--lines", str(TAIL_LINES)],
            cwd=root,
            check=False,
        )
        return {
            "status": "timeout",
            "mode": mode,
            "agent": agent_name,
            "timeout_ms_used": wait_ms,
            "tail": tail_proc.stdout,
        }

    # --wait also returns on blocked, so a dialog reached after the prompt is not an answer.
    try:
        if _agent_lifecycle(agent_name, root) == "blocked":
            return _blocked_result(agent_name, mode, root)
        read_proc = run_cmd(
            ["herdr", "agent", "read", agent_name, "--source", "recent-unwrapped", "--lines", "160"],
            cwd=root,
        )
    except (OSError, RuntimeError, ValueError) as exc:
        raise HerdrReadError(str(exc)) from exc

    handoff_content = ""
    if handoff_path is not None and handoff_path.exists():
        handoff_content = handoff_path.read_text(encoding="utf-8", errors="replace")

    return {
        "status": "ok",
        "mode": mode,
        "agent": agent_name,
        "terminal_output": read_proc.stdout,
        "handoff_path": str(handoff_path) if handoff_path else "",
        "handoff_content": handoff_content,
    }


def _escalation_flags(
    entry: dict[str, Any],
    enabled: bool,
    trigger_after: int,
    max_post_retries: int,
) -> dict[str, bool]:
    """Advisor and human flags for a ticket record.

    Human escalation is required at the post-Advisor cap and after MAX_UNANSWERED_ADVISOR_ATTEMPTS
    consultations the Advisor did not answer. With the Advisor disabled it is required past trigger_after failures.
    """
    consulted = entry["advisor_consultations"] > 0
    unanswered_cap = entry["advisor_attempts_unanswered"] >= MAX_UNANSWERED_ADVISOR_ATTEMPTS
    if not enabled:
        human = unanswered_cap or entry["consecutive_failures"] > trigger_after
        return {"advisor_required": False, "human_escalation_required": human}
    post_cap = consulted and entry["post_advisor_failures"] >= max_post_retries
    return {
        "advisor_required": entry["consecutive_failures"] > trigger_after and not consulted and not unanswered_cap,
        "human_escalation_required": post_cap or unanswered_cap,
    }


def _human_reason(entry: dict[str, Any], enabled: bool, trigger_after: int, max_post_retries: int) -> str:
    if entry["advisor_attempts_unanswered"] >= MAX_UNANSWERED_ADVISOR_ATTEMPTS:
        return f"got no Advisor answer {MAX_UNANSWERED_ADVISOR_ATTEMPTS} times"
    if enabled and entry["advisor_consultations"] > 0:
        return f"reached max post-Advisor retries ({max_post_retries})"
    return f"failed {entry['consecutive_failures']} times, more than trigger_after_failures ({trigger_after})"


def decision_fields(decision: dict[str, Any]) -> dict[str, Any]:
    return {key: decision[key] for key in ("key", "revision", "question")}


def _approved(state: dict[str, Any], key: str, revision: str) -> bool:
    """True when some spec's current decision under key is approved for exactly this revision."""
    by_spec = state.get("decisions")
    for spec in by_spec.values() if isinstance(by_spec, dict) else ():
        record = spec.get(key) if isinstance(spec, dict) else None
        current = record.get("current") if isinstance(record, dict) else None
        if isinstance(current, dict) and current.get("revision") == revision and current.get("answer") == "approve":
            return True
    return False


def human_decision(config: dict[str, Any], state: dict[str, Any], ticket_id: str | int) -> dict[str, Any] | None:
    """The human decision a ticket needs, or None when its failures are below the human-escalation point.

    key escalation-<T>; revision binds the failure record (count and a hash of counters and history), so an
    approval covers only the escalation it answered: a later failure, or a reset and new failures, need a new one.
    approved is True when the decision is recorded as approve for that revision under any spec.
    """
    key = validate_id(ticket_id)
    if not isinstance(state.get("tickets"), dict) or key not in state["tickets"]:
        return None
    entry = _ticket_entry(state, key)
    enabled = advisor_enabled(config)
    trigger_after, max_post_retries = _advisor_thresholds(config)
    if not _escalation_flags(entry, enabled, trigger_after, max_post_retries)["human_escalation_required"]:
        return None
    digest = hashlib.sha256(json.dumps(entry, sort_keys=True).encode("utf-8")).hexdigest()[:12]
    decision_key = f"escalation-{key}"
    revision = f"failures-{entry['consecutive_failures']}-{digest}"
    reason = _human_reason(entry, enabled, trigger_after, max_post_retries)
    return {
        "key": decision_key,
        "revision": revision,
        "question": (
            f"Ticket #{key} {reason}. Approve to let a worker continue (Retry or Release); reject to Abandon."
        ),
        "reason": reason,
        "approved": _approved(state, decision_key, revision),
    }


def require_human_decision(config: dict[str, Any], state: dict[str, Any], ticket_id: str | int, action: str) -> None:
    """Raise HumanDecisionRequiredError when the ticket is at the human-escalation point without an approval."""
    decision = human_decision(config, state, ticket_id)
    if decision is not None and not decision["approved"]:
        raise HumanDecisionRequiredError(validate_id(ticket_id), decision, action)


def _note_lesson_evidence(state: dict[str, Any], key: str, reason: str) -> None:
    """Count a failure under state["lesson_evidence"], which close-wave reads for lesson candidates.

    It sits outside the ticket record, so reset-failures (a human Retry) does not erase it and the escalation
    revision, a hash of the ticket record, does not change. close-wave drops it when it closes the ticket.
    """
    store = state.get(LESSON_EVIDENCE_KEY)
    if not isinstance(store, dict):
        store = state[LESSON_EVIDENCE_KEY] = {}
    entry = store.get(key)
    entry = entry if isinstance(entry, dict) else {}
    count = entry.get("failures")
    count = count if isinstance(count, int) and not isinstance(count, bool) else 0
    reasons = entry.get("reasons")
    reasons = [item for item in reasons if isinstance(item, str)] if isinstance(reasons, list) else []
    store[key] = {"failures": count + 1, "reasons": (reasons + [reason])[-LESSON_EVIDENCE_LIMIT:]}


def record_failure(
    config: dict[str, Any],
    ticket_id: str | int,
    reason: str,
    state_path: str = DEFAULT_STATE_PATH,
    repo_root: Path | None = None,
) -> dict[str, Any]:
    """Record a failed attempt on ticket_id and return Advisor / Human escalation flags."""
    root = repo_root or find_repo_root()
    key = validate_id(ticket_id)

    enabled = advisor_enabled(config)
    trigger_after, max_post_retries = _advisor_thresholds(config)
    text = reason.strip()

    def apply_failure(locked: dict[str, Any]) -> None:
        entry = _ticket_entry(locked, key)
        entry["consecutive_failures"] += 1
        if entry["advisor_consultations"] > 0:
            entry["post_advisor_failures"] += 1
        stamp = {"timestamp": datetime.now(timezone.utc).isoformat(), "reason": text}
        entry["history"] = (_failure_history(entry) + [stamp])[-FAILURE_HISTORY_LIMIT:]
        locked["tickets"][key] = entry
        _note_lesson_evidence(locked, key, text)

    saved = update_state(apply_failure, state_path=state_path, repo_root=root)
    entry = _ticket_entry(saved, key)

    out = {
        "ticket_id": key,
        "consecutive_failures": entry["consecutive_failures"],
        "trigger_after_failures": trigger_after,
        "advisor_enabled": enabled,
        "advisor_consultations": entry["advisor_consultations"],
        "post_advisor_failures": entry["post_advisor_failures"],
        "max_post_advisor_retries": max_post_retries,
        **_escalation_flags(entry, enabled, trigger_after, max_post_retries),
    }
    if decision := human_decision(config, saved, key):
        out["decision"] = decision_fields(decision)
    return out


def reset_failures(
    ticket_id: str | int,
    state_path: str = DEFAULT_STATE_PATH,
    repo_root: Path | None = None,
    config: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Clear failure tracking state for a ticket.

    With config (the reset-failures command), a ticket at the human-escalation point is reset only when the
    user's approval is recorded (HumanDecisionRequiredError otherwise). close-wave resets a closed ticket
    without config.
    """
    root = repo_root or find_repo_root()
    key = validate_id(ticket_id)
    existed = False

    def forget(locked: dict[str, Any]) -> None:
        nonlocal existed
        if config is not None:
            require_human_decision(config, locked, key, "its failures are reset")
        existed = key in locked["tickets"]
        locked["tickets"].pop(key, None)

    update_state(forget, state_path=state_path, repo_root=root)
    return {"ticket_id": key, "reset": True, "had_history": existed}


def _human_escalation_result(
    config: dict[str, Any], state: dict[str, Any], key: str, entry: dict[str, Any], max_post_retries: int
) -> dict[str, Any]:
    if entry["advisor_consultations"] > 0 and entry["post_advisor_failures"] >= max_post_retries:
        reason = f"reached max post-Advisor retries ({max_post_retries})"
    else:
        reason = f"got no Advisor answer {MAX_UNANSWERED_ADVISOR_ATTEMPTS} times"
    result = {
        "status": "human_escalation_required",
        "ticket_id": key,
        "message": f"Ticket #{key} {reason}. Stop autonomous retries and escalate to the user.",
        "advisor_required": False,
        "human_escalation_required": True,
    }
    if decision := human_decision(config, state, key):
        result["decision"] = decision_fields(decision)
    return result


def _already_consulted_result(key: str, entry: dict[str, Any], max_post_retries: int) -> dict[str, Any]:
    return {
        "status": "already_consulted",
        "ticket_id": key,
        "consecutive_failures": entry["consecutive_failures"],
        "advisor_consultations": entry["advisor_consultations"],
        "post_advisor_failures": entry["post_advisor_failures"],
        "max_post_advisor_retries": max_post_retries,
        "advisor_required": False,
        "human_escalation_required": False,
        "message": (
            f"Ticket #{key} already has an answered Advisor consultation; not consulting again. "
            "Use --force to consult again."
        ),
    }


def _one_line(exc: Exception) -> str:
    return " ".join(str(exc).split())


def _handoff_text(path: Path) -> str:
    """The Advisor's handoff text, or "" when the file is missing or cannot be read."""
    try:
        return path.read_text(encoding="utf-8")
    except OSError:
        return ""


def _error_result(key: str, mode: str, exc: Exception, paths: dict[str, str]) -> dict[str, Any]:
    return {"status": "error", "mode": mode, "ticket_id": key, "error": _one_line(exc), **paths}


def _consult_herdr_advisor(
    config: dict[str, Any],
    key: str,
    entry: dict[str, Any],
    brief_path: Path,
    out_handoff: Path,
    wait_ms: int,
    state_path: str,
    root: Path,
    mode: str,
) -> tuple[dict[str, Any], bool]:
    """Start the Advisor pane, send it the brief prompt and return (result, answered).

    Counted as unanswered: a failed agent start (HerdrStartError), a failed or stalled prompt
    (HerdrPromptError), and a read failure after an accepted prompt when no handoff text exists
    (HerdrReadError). A read failure with handoff text is answered. Setup errors (Herdr environment,
    pane reuse, role, config, pane split) are not caught here: they raise as before.
    """
    paths = {"brief_path": str(brief_path), "handoff_path": str(out_handoff)}
    try:
        spawn_info = spawn_agent_pane(config, "advisor", name="advisor", cwd=root, state_path=state_path, repo_root=root)
    except HerdrStartError as exc:
        route = {k: v for k, v in exc.payload().items() if k in ("route", "reason", "next_action")}
        return {**_error_result(key, mode, exc, paths), **route}, False
    prompt = _herdr_consult_prompt(key, entry, brief_path, out_handoff)
    try:
        ask_res = ask_agent_pane("advisor", prompt, handoff_path=out_handoff, timeout_ms=wait_ms, repo_root=root)
    except HerdrPromptError as exc:
        return _error_result(key, mode, exc, paths), False
    except HerdrReadError as exc:
        handoff = _handoff_text(out_handoff)
        if not handoff.strip():
            return _error_result(key, mode, exc, paths), False
        response = {
            "status": "ok",
            "mode": mode,
            "agent": "advisor",
            "terminal_output": "",
            "handoff_path": str(out_handoff),
            "handoff_content": handoff,
            "read_error": _one_line(exc),
        }
        return {"status": "escalated", "mode": mode, "ticket_id": key, "spawn": spawn_info, "response": response, **paths}, True
    answered = ask_res["status"] == "ok"
    result = {
        "status": "escalated" if answered else ask_res["status"],
        "mode": mode,
        "ticket_id": key,
        "spawn": spawn_info,
        "response": ask_res,
        **paths,
    }
    return result, answered


def escalate_to_advisor(
    config: dict[str, Any],
    ticket_id: str | int,
    log_file: Path,
    handoff_path: Path | None = None,
    timeout_ms: int | None = None,
    force: bool = False,
    state_path: str = DEFAULT_STATE_PATH,
    repo_root: Path | None = None,
) -> dict[str, Any]:
    """Consult Advisor role after >3 failures (lazy Herdr spawn or handoff brief).

    In herdr mode a failed agent start, a failed or stalled prompt, or a read failure with no handoff text
    returns status "error" (exit 1) and counts as an unanswered attempt. Setup errors raise as before.
    """
    root = repo_root or find_repo_root()
    key = validate_id(ticket_id)
    if not advisor_enabled(config):
        raise RuntimeError("Advisor role is disabled in .bong/config.json.")
    mode = runtime_mode(config)
    wait_ms = worker_timeout_ms(config, timeout_ms)

    advisor_cfg = _advisor_cfg(config)
    trigger_after, max_post_retries = _advisor_thresholds(config)
    out_handoff = handoff_path or (root / ".bong" / "handoffs" / f"ticket-{key}-advisor.md")
    brief_path = root / ".bong" / "handoffs" / f"ticket-{key}-advisor-brief.md"
    log_text = log_file.read_text(encoding="utf-8") if log_file.exists() else ""

    if mode in HERDR_FREE_MODES:
        # subagents and single need no Herdr pane; check, write brief and record atomically under state.lock.
        early_result: dict[str, Any] | None = None

        def escalate_free(locked: dict[str, Any]) -> None:
            nonlocal early_result
            entry = _ticket_entry(locked, key)
            if not force and entry["consecutive_failures"] <= trigger_after:
                raise RuntimeError(
                    f"Ticket #{key} has {entry['consecutive_failures']} failures; "
                    f"Advisor triggers only after >{trigger_after} failures."
                )
            flags = _escalation_flags(entry, True, trigger_after, max_post_retries)
            if flags["human_escalation_required"]:
                early_result = _human_escalation_result(config, locked, key, entry, max_post_retries)
                return
            if entry["advisor_consultations"] > 0 and not force:
                early_result = _already_consulted_result(key, entry, max_post_retries)
                return
            out_handoff.parent.mkdir(parents=True, exist_ok=True)
            brief_path.parent.mkdir(parents=True, exist_ok=True)
            brief_path.write_text(_advisor_brief(key, entry, log_text, out_handoff), encoding="utf-8")
            entry["advisor_consultations"] += 1
            entry["post_advisor_failures"] = 0
            locked["tickets"][key] = entry

        saved = update_state(escalate_free, state_path=state_path, repo_root=root)
        if early_result is not None:
            return early_result
        entry = _ticket_entry(saved, key)
        result = {
            "status": "brief_ready",
            "mode": mode,
            "ticket_id": key,
            "advisor_role": advisor_cfg,
            "brief_path": str(brief_path),
            "handoff_path": str(out_handoff),
        }
        result.update(_escalation_flags(entry, True, trigger_after, max_post_retries))
        return result

    check_herdr_env(root, mode)
    ticket_lock = root / ".bong" / "handoffs" / f".escalate-{key}.lock"
    # Check thresholds before creating the handoffs directory so invalid threshold/setup calls write nothing.
    initial_entry = _ticket_entry(load_state(state_path, root), key)
    if not force and initial_entry["consecutive_failures"] <= trigger_after:
        raise RuntimeError(
            f"Ticket #{key} has {initial_entry['consecutive_failures']} failures; "
            f"Advisor triggers only after >{trigger_after} failures."
        )
    with _state_lock(ticket_lock):
        current_state = load_state(state_path, root)
        entry = _ticket_entry(current_state, key)
        if not force and entry["consecutive_failures"] <= trigger_after:
            raise RuntimeError(
                f"Ticket #{key} has {entry['consecutive_failures']} failures; "
                f"Advisor triggers only after >{trigger_after} failures."
            )
        flags = _escalation_flags(entry, True, trigger_after, max_post_retries)
        if flags["human_escalation_required"]:
            return _human_escalation_result(config, current_state, key, entry, max_post_retries)
        if entry["advisor_consultations"] > 0 and not force:
            return _already_consulted_result(key, entry, max_post_retries)

        out_handoff.parent.mkdir(parents=True, exist_ok=True)
        brief_path.parent.mkdir(parents=True, exist_ok=True)
        brief_path.write_text(_advisor_brief(key, entry, log_text, out_handoff), encoding="utf-8")

        result, answered = _consult_herdr_advisor(
            config, key, entry, brief_path, out_handoff, wait_ms, state_path, root, mode
        )

        def record_outcome(locked: dict[str, Any]) -> None:
            recorded = _ticket_entry(locked, key)
            if answered:
                recorded["advisor_consultations"] += 1
                recorded["post_advisor_failures"] = 0
            else:
                recorded["advisor_attempts_unanswered"] += 1
            locked["tickets"][key] = recorded

        saved = update_state(record_outcome, state_path=state_path, repo_root=root)
        entry = _ticket_entry(saved, key)
        result.update(_escalation_flags(entry, True, trigger_after, max_post_retries))
        if result["status"] == "error":
            result["advisor_attempts_unanswered"] = entry["advisor_attempts_unanswered"]
        return result


def record_host_run(
    config: dict[str, Any],
    ticket_id: str | int,
    role: str,
    host_run_id: str,
    cwd: Path | None = None,
    reported_model: str | None = None,
    repo_root: Path | None = None,
    state_path: str = DEFAULT_STATE_PATH,
) -> dict[str, Any]:
    """Write the durable dispatch record of a host subagent run (any mode; no Herdr pane).

    A host subagent runs on the host agent's model, so the role settings are listed as requested and not
    applied. effective.model stays "unverified"; a model the subagent reported about itself is kept apart in
    effective.reported_model and is not verified.

    Refused, with nothing written: a reviewer in runtime.mode herdr with roles.reviewer set (that review runs
    only in a spawn reviewer pane), and a worker on a ticket at the human-escalation point without a recorded
    approval (HumanDecisionRequiredError, as spawn worker).
    """
    root = repo_root or find_repo_root()
    key = validate_id(ticket_id)
    if role not in HOST_RUN_ROLES:
        raise ValueError(f"role must be one of {', '.join(HOST_RUN_ROLES)} (got {role!r})")
    run_handle = (host_run_id or "").strip()
    if not run_handle:
        raise ValueError("--host-run-id must not be empty")
    if role == "reviewer" and reviewer_pane_required(config):
        raise RuntimeError(
            f"In runtime.mode 'herdr' with roles.reviewer set, the review of ticket #{key} runs only in a reviewer "
            f"pane: bong_herdr.py spawn reviewer --name reviewer-{key} --cwd <main checkout>. A host reviewer "
            "subagent does not run the configured reviewer, so its run is not recorded, and land-ticket refuses "
            "a review without a reviewer pane on record. Stop the subagent; if the pane cannot start, ask the user."
        )
    if role == "worker":
        require_human_decision(config, load_state(state_path, root), key, "a worker starts")
    settings, source = role_settings(config, role)
    settings = settings or {}
    run_id = uuid4().hex
    reported = (reported_model or "").strip()
    record = {
        "run_id": run_id,
        "source": "host",
        "timestamp": datetime.now(timezone.utc).isoformat(),
        "ticket": key,
        "role": role,
        "mode": runtime_mode(config),
        "host_run_id": run_handle,
        "cwd": str(cwd.resolve()) if cwd is not None else "",
        "settings_from": f"roles.{source}",
        "requested": {
            "agent": settings.get("agent", ""),
            "model": settings.get("model", ""),
            "effort": settings.get("effort", ""),
            "extra_args": settings.get("extra_args", []),
        },
        "applied": False,
        "runs_on": "host",
        "effective": {
            "model": "unverified",
            "effort": "unverified",
            "reported_model": reported or None,
            "reported_by": "subagent" if reported else None,
        },
    }
    path = write_dispatch_record(root, record)
    return {"status": "recorded", "ticket_id": key, "run_id": run_id, "dispatch_record": str(path)}


def stop_panes(
    name: str | None = None,
    stop_all: bool = False,
    forget: bool = False,
    state_path: str = DEFAULT_STATE_PATH,
    repo_root: Path | None = None,
) -> dict[str, Any]:
    """Close only Herdr panes recorded in .bong/state.json.

    A record stays when its pane did not close. With forget=True, stale records whose Herdr session or
    terminal cannot be verified are dropped from state without closing an unverified pane.
    """
    root = repo_root or find_repo_root()
    panes = load_state(state_path, root)["panes"]

    if not stop_all and not name:
        raise ValueError("Specify --name <agent> or --all.")

    targets = list(panes.keys()) if stop_all else [name.strip().lower()]  # type: ignore[union-attr]
    closed: list[dict[str, str]] = []
    forgotten: list[dict[str, str]] = []
    failed: list[dict[str, str]] = []
    for agent_name in targets:
        rec = panes.get(agent_name)
        if not isinstance(rec, dict) or not rec.get("pane_id"):
            continue
        pane_id = rec["pane_id"]
        if rec.get("socket") and rec["socket"] != os.environ.get("HERDR_SOCKET_PATH"):
            if forget:
                forgotten.append({"agent": agent_name, "pane_id": pane_id, "reason": "Tracked in a different Herdr session."})
            else:
                failed.append({"agent": agent_name, "pane_id": pane_id, "error": "Tracked in a different Herdr session."})
            continue
        if terminal_id := rec.get("terminal_id"):
            probe = run_cmd(["herdr", "pane", "get", pane_id], cwd=root, check=False)
            if probe.returncode and _herdr_error_code(probe) == "pane_not_found":
                closed.append({"agent": agent_name, "pane_id": pane_id})
                continue
            try:
                actual_id = _herdr_resource(_parse_json_output(probe.stdout), "pane").get("terminal_id")
            except (AttributeError, ValueError):
                actual_id = None
            if probe.returncode or actual_id != terminal_id:
                if forget:
                    forgotten.append({"agent": agent_name, "pane_id": pane_id, "reason": "Could not verify the tracked terminal."})
                else:
                    failed.append({"agent": agent_name, "pane_id": pane_id, "error": "Could not verify the tracked terminal."})
                continue
        close_error = _close_pane(pane_id, root)
        if close_error:
            failed.append({"agent": agent_name, "pane_id": pane_id, "error": close_error})
        else:
            closed.append({"agent": agent_name, "pane_id": pane_id})

    to_drop = closed + forgotten

    def drop_records(locked: dict[str, Any]) -> None:
        for item in to_drop:
            rec = locked["panes"].get(item["agent"])
            if isinstance(rec, dict) and rec.get("pane_id") == item["pane_id"]:
                locked["panes"].pop(item["agent"], None)

    update_state(drop_records, state_path=state_path, repo_root=root)
    out: dict[str, Any] = {"closed": closed, "failed": failed}
    if forget or forgotten:
        out["forgotten"] = forgotten
    return out


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="bong-skills Herdr TUI and Advisor escalation CLI")
    add_common_args(parser)
    parser.add_argument("--config", default=DEFAULT_CONFIG_PATH, help="Path to .bong/config.json")
    parser.add_argument("--state", default=DEFAULT_STATE_PATH, help="Path to .bong/state.json")
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("check", help="Check HERDR_ENV=1 and Herdr session status; with a config, show the resolved runtime")

    p_spawn = sub.add_parser("spawn", help="Spawn or reuse a Herdr sibling pane for a configured role (herdr mode only)")
    p_spawn.add_argument("role", choices=["orchestrator", "worker", "reviewer", "researcher", "advisor"])
    p_spawn.add_argument("--name", default=None, help="Unique Herdr agent name (defaults to role)")
    p_spawn.add_argument("--cwd", default=None, help="Working directory for the pane")

    p_ask = sub.add_parser("ask", help="Prompt a live Herdr agent pane and wait for settled output")
    p_ask.add_argument("name", help="Live Herdr agent name")
    p_ask.add_argument("--prompt", default=None, help="Prompt text")
    p_ask.add_argument("--prompt-file", default=None, help="File containing prompt text")
    p_ask.add_argument("--handoff", default=None, help="Expected handoff markdown path to read")
    p_ask.add_argument("--cwd", type=Path, help="Require a tracked worker for this worktree")
    p_ask.add_argument("--retry", action="store_true", help="Send a new brief after the tracked worker settles")
    p_ask.add_argument(
        "--force",
        action="store_true",
        help="With --retry, re-brief a tracked worker in unknown status only when confirmed idle or done",
    )
    p_ask.add_argument(
        "--timeout",
        type=int,
        default=None,
        help="Wait timeout in milliseconds (default: runtime.worker_timeout_ms, else 1800000)",
    )

    p_observe = sub.add_parser("observe", help="Read a tracked worker's lifecycle and current handoff")
    p_observe.add_argument("name", help="Tracked Herdr worker name")
    p_observe.add_argument("--cwd", type=Path, help="Require this worktree to match the tracked worker")

    p_rec = sub.add_parser("record-failure", help="Record a consecutive ticket failure")
    p_rec.add_argument("ticket_id", help="Ticket issue number")
    p_rec.add_argument("--reason", required=True, help="Failure summary")

    p_rst = sub.add_parser(
        "reset-failures", help="Clear failure counter for a ticket (at the human cap only with a recorded approval)"
    )
    p_rst.add_argument("ticket_id", help="Ticket issue number")

    p_host = sub.add_parser(
        "record-host-run", help="Write the dispatch record of a host subagent run (any mode, no Herdr pane)"
    )
    p_host.add_argument("ticket_id", help="Ticket issue number")
    p_host.add_argument("--role", required=True, choices=list(HOST_RUN_ROLES), help="Role the subagent runs")
    p_host.add_argument("--host-run-id", required=True, help="Run ID the host returned for the subagent")
    p_host.add_argument("--cwd", type=Path, default=None, help="Worktree the subagent works in")
    p_host.add_argument(
        "--reported-model",
        default=None,
        help="Model the subagent reported about itself; stored as reported, not verified",
    )

    p_esc = sub.add_parser("escalate", help="Escalate ticket to Advisor after >3 consecutive failures")
    p_esc.add_argument("ticket_id", help="Ticket issue number")
    p_esc.add_argument("--log-file", required=True, help="File with failure logs and diff")
    p_esc.add_argument("--handoff", default=None, help="Output path for Advisor plan")
    p_esc.add_argument(
        "--timeout",
        type=int,
        default=None,
        help="Wait timeout in milliseconds (default: runtime.worker_timeout_ms, else 1800000)",
    )
    p_esc.add_argument("--force", action="store_true", help="Escalate even below threshold")

    sub.add_parser("status", help="Show tracked Herdr panes and ticket failure counts")

    p_stop = sub.add_parser("stop", help="Close tracked Herdr panes created by bong-skills")
    p_stop.add_argument("--name", default=None, help="Specific agent pane to close")
    p_stop.add_argument("--all", action="store_true", help="Close all tracked panes")
    p_stop.add_argument(
        "--forget",
        action="store_true",
        help="Drop stale registrations when session or terminal cannot be verified without closing unverified panes",
    )

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    repo_root = find_repo_root()
    try:
        if args.command == "check":
            config_file = resolve_repo_path(args.config, repo_root)
            config = load_config(args.config, repo_root=repo_root) if config_file.exists() else None
            out = check_runtime(config, repo_root)
            if config is not None:
                out["runtime"] = resolve_runtime(config)
        elif args.command == "status":
            out = load_state(args.state, repo_root)
        elif args.command == "stop":
            out = stop_panes(
                name=args.name,
                stop_all=args.all,
                forget=args.forget,
                state_path=args.state,
                repo_root=repo_root,
            )
            emit(out, pretty=args.pretty)
            return 1 if out["failed"] else 0
        else:
            config = load_config(args.config, repo_root=repo_root)
            if args.command == "spawn":
                cwd = Path(args.cwd).resolve() if args.cwd else None
                out = spawn_agent_pane(
                    config,
                    args.role,
                    name=args.name,
                    cwd=cwd,
                    state_path=args.state,
                    repo_root=repo_root,
                )
            elif args.command == "ask":
                prompt = args.prompt
                if prompt is None and args.prompt_file:
                    prompt = Path(args.prompt_file).read_text(encoding="utf-8")
                if not prompt:
                    raise ValueError("Provide --prompt or --prompt-file.")
                handoff = Path(args.handoff) if args.handoff else None
                out = ask_agent_pane(
                    args.name,
                    prompt,
                    handoff_path=handoff,
                    timeout_ms=worker_timeout_ms(config, args.timeout),
                    repo_root=repo_root,
                    mode=runtime_mode(config),
                    state_path=args.state,
                    cwd=args.cwd,
                    retry=args.retry,
                    force=args.force,
                    config=config,
                )
            elif args.command == "reset-failures":
                out = reset_failures(args.ticket_id, state_path=args.state, repo_root=repo_root, config=config)
            elif args.command == "record-host-run":
                out = record_host_run(
                    config,
                    args.ticket_id,
                    args.role,
                    args.host_run_id,
                    cwd=args.cwd,
                    reported_model=args.reported_model,
                    repo_root=repo_root,
                    state_path=args.state,
                )
            elif args.command == "observe":
                out = observe_worker(args.name, config, args.cwd, args.state, repo_root)
            elif args.command == "record-failure":
                out = record_failure(
                    config,
                    args.ticket_id,
                    args.reason,
                    state_path=args.state,
                    repo_root=repo_root,
                )
            elif args.command == "escalate":
                handoff = Path(args.handoff) if args.handoff else None
                out = escalate_to_advisor(
                    config,
                    args.ticket_id,
                    Path(args.log_file),
                    handoff_path=handoff,
                    timeout_ms=args.timeout,
                    force=args.force,
                    state_path=args.state,
                    repo_root=repo_root,
                )
            else:
                parser.error(f"Unknown command: {args.command}")
                return 2

        emit(out, pretty=args.pretty)
        failed_status = (
            (args.command == "escalate" and out["status"] in {"already_consulted", "error"})
            or (args.command in {"spawn", "ask"} and out.get("status") in {"failed", "unknown"})
        )
        return 1 if failed_status else 0
    except (RouteUnavailableError, HumanDecisionRequiredError) as exc:
        print(json.dumps(exc.payload()), file=sys.stderr)
        return 1
    except Exception as exc:
        print(json.dumps({"error": str(exc)}), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
