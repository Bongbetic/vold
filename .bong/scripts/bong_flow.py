#!/usr/bin/env python3
"""Composite workflow commands for bong-skills: preflight, resume, start, gate, land and close a wave.

Each command calls the functions of bong_common, bong_tracker, bong_herdr and bong_worktree in one step,
so a skill makes one call where it used to make several.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import re
import shlex
import shutil
import subprocess
import sys
import uuid
from collections.abc import Callable
from pathlib import Path
from typing import Any

SCRIPT_VERSION = 6
SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

# Check the complete installation before imports can fail on a partial upgrade.
if __name__ == "__main__" and "preflight" in sys.argv[1:]:
    incomplete = []
    for _name in ("bong_flow.py", "bong_common.py", "bong_tracker.py", "bong_worktree.py", "bong_herdr.py"):
        try:
            _source = (SCRIPT_DIR / _name).read_text(encoding="utf-8")
            _match = re.search(r"(?m)^SCRIPT_VERSION = (\d+)\s*$", _source)
            if not _match or int(_match.group(1)) < SCRIPT_VERSION:
                incomplete.append(_name)
            compile(_source, _name, "exec")
        except (OSError, SyntaxError, UnicodeError):
            incomplete.append(_name)
    if not incomplete:
        try:
            import importlib
            for _module in ("bong_common", "bong_herdr", "bong_tracker", "bong_worktree"):
                importlib.import_module(_module)
            import ast
            _tree = ast.parse(Path(__file__).read_text(encoding="utf-8"))
            for _node in _tree.body:
                if isinstance(_node, ast.ImportFrom) and _node.module == "bong_common":
                    for _alias in _node.names:
                        getattr(sys.modules["bong_common"], _alias.name)
        except Exception:
            incomplete.append(_module + ".py")
    if incomplete:
        try:
            _need = int(sys.argv[sys.argv.index("--need") + 1])
        except (ValueError, IndexError):
            _need = SCRIPT_VERSION
        print(json.dumps({"status": "fail", "version": 5, "need": _need, "checks": [{"name": "version", "status": "fail", "detail": "Incomplete script upgrade (" + ", ".join(incomplete) + "); run setup-bong-skills to upgrade all scripts and references."}], "warnings": [], "runtime": None}))
        sys.exit(1)

import bong_common
import bong_herdr
import bong_tracker
import bong_worktree
from bong_common import (
    BONG_VERSION,
    DEFAULT_CONFIG_PATH,
    DEFAULT_STATE_PATH,
    HANDOFFS_DIR,
    add_common_args,
    checks_evidence_path,
    checks_problems,
    emit,
    evidence_problems,
    find_repo_root,
    has_unwrapped_shell_syntax,
    label_lenses,
    lens_label,
    load_config,
    load_state,
    masked_lines,
    matches_no_path,
    ordered_lenses,
    parse_review_depth,
    parse_review_evidence,
    patterns_overlap,
    resolve_runtime,
    review_evidence_path,
    review_criteria_problems,
    review_floor_lenses,
    review_head_matches,
    reviewer_pane_required,
    run_cmd,
    worker_handoff_path,
    save_json_atomic,
    ticket_head_sha,
    update_state,
    validate_config,
    validate_id,
)

HUMAN_STATES = frozenset({"needs-human", "needs-grilling", "blocked"})
START_STATES = frozenset({"ready-for-agent", "in-progress", "in-review"})
WARNED_PATHS = ("AGENTS.md", "docs/rules.md", ".bong/scripts", ".bong/config.json")
OPTIONAL_WARNED_PATHS = ("docs/principles.md", "docs/design.md", ".bong/refs")
OK_STATUSES = frozenset({"ok", "pass", "merged"})
_DECISION_KEY_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}")
_DECISION_REVISION_RE = re.compile(r"[^\s\x00-\x1f\x7f]{1,128}")
_DECISION_ID_RE = re.compile(r"[0-9a-f]{32}")
EMPTY_VERIFICATION = frozenset({"", "none", "-", "n/a"})
RULES_RELPATH = "docs/rules.md"
RULE_LIMIT = 30
RULE_TEXT_LIMIT = 160
RULE_LEVELS = ("must", "should")
# Configured checks that run only at the end of a spec (run-checks --spec with no --exclude), not at a gate or wave.
END_ONLY_CHECKS = ("e2e",)
LANDED_NOTE = (
    "landed, but its evidence files are missing or invalid, and a landed ticket cannot be gated again; "
    "ticket-close --verified --no-evidence refuses until the user approves the decision it names: open it, "
    "ask the user, record the answer, then rerun the close"
)
ESCALATION_NOTE = (
    "at the human-escalation point with no recorded approval, so land-ticket refuses it; open this row's decision "
    "with decision-open, ask the user (Retry, Release or Abandon) and record the answer with decision-answer"
)
# How far a reviewer dispatch record's timestamp may lie after the review file's mtime (coarse file system clocks).
REVIEW_RECORD_SLACK_S = 2.0
GATE_NO_RUN_REASON = "no verification ran: every configured check is none and the ticket has no Verification command"
CLOSE_NO_RUN_REASON = "no verification ran: every configured check is none; pass a command with --cmd"
_VERIFICATION_RE = re.compile(r"^[ \t]*(?:-[ \t]*)?Verification:[ \t]*(.*?)[ \t]*$", re.IGNORECASE | re.MULTILINE)
_CRITERION_RE = re.compile(r"^[ \t]*-[ \t]*\[[ xX]\][ \t]*(.+?)[ \t]*$", re.MULTILINE)
_RULES_HEADING_RE = re.compile(r"^##\s+(?:\d+\.\s+)?rules$", re.IGNORECASE)
_RULE_HEAD_RE = re.compile(r"^(\S+)\s+\[([^\]]*)\]\s*(.*)$")
_RULE_ID_RE = re.compile(r"R[0-9]+")
_APPLIES_MARK = " | applies:"
_CHECK_MARK = " | check:"
# Lessons: one file per lesson, docs/learnings/<slug>.md, read back into the worker brief by start-ticket.
LEARNINGS_RELDIR = "docs/learnings"
LESSON_BYTE_LIMIT = 1500  # three lessons stay small in a worker brief
LESSON_BRIEF_LIMIT = 3
LESSON_STATUSES = ("active", "stale")
LESSON_FIELDS = ("applies", "status", "updated", "retire when")
LESSON_REQUIRED_FIELDS = ("applies", "status", "updated")
LESSON_SECTIONS = ("root cause", "evidence", "fix", "prevention")
_LESSON_SLUG_RE = re.compile(r"[a-z0-9]+(?:-[a-z0-9]+)*")
_LESSON_FIELD_RE = re.compile(r"^-\s+([A-Za-z][A-Za-z ]*?)\s*:\s*(.*)$")
_LESSON_DATE_RE = re.compile(r"\d{4}-\d{2}-\d{2}")
PYTHON_MIN = (3, 10)
CONTEXT7_DEFAULT_CMD = "npx ctx7@latest"  # the default in references/context7.md
# Hint and home page for each external tool that preflight names when it is missing.
TOOL_HINTS: dict[str, tuple[str, str]] = {
    "python": ("Python 3.10 or later", "https://www.python.org"),
    "git": ("", "https://git-scm.com"),
    "gh": ("GitHub CLI", "https://cli.github.com"),
    "gt": ("Gitea CLI, version 2 or later", "https://gitea.com/gitea/cli"),
    "glab": ("GitLab CLI", "https://gitlab.com/gitlab-org/cli"),
    "herdr": ("", "https://herdr.dev"),
    "npx": ("Node.js", "https://nodejs.org"),
    "node": ("Node.js", "https://nodejs.org"),
}


def _num(value: str) -> int:
    return int(validate_id(value))


def _one_line(text: str) -> str:
    return " ".join(str(text).split())


def _issue_body(issue: dict[str, Any]) -> str:
    return str(issue.get("body") or issue.get("description") or "")


def _workflow_state(labels: set[str]) -> str:
    """The one workflow state label a ticket carries, or 'none'."""
    for label in bong_tracker.TICKET_STATE_LABELS:
        if label in labels:
            return label
    return "none"


def parse_verification(body: str) -> str:
    """Command on the body's Verification line; '' when the line is absent or says none, -, n/a."""
    masked = "\n".join(masked_lines(body.splitlines()))
    match = _VERIFICATION_RE.search(masked)
    if match is None:
        return ""
    value = match.group(1).strip()
    if len(value) >= 2 and value[0] == value[-1] == "`":
        value = value[1:-1].strip()
    return "" if value.lower() in EMPTY_VERIFICATION else value


def parse_acceptance_criteria(body: str) -> list[str]:
    """Text of every '- [ ]' and '- [x]' checkbox line in the body outside fenced blocks, in order."""
    masked = "\n".join(masked_lines(body.splitlines()))
    return [match.group(1) for match in _CRITERION_RE.finditer(masked)]


def _error(line: int, code: str, message: str) -> dict[str, Any]:
    return {"line": line, "code": code, "message": message}


def _visible_lines(text: str) -> list[str]:
    """Each line with its HTML comment text removed; a line inside a comment becomes empty."""
    visible: list[str] = []
    in_comment = False
    for line in text.splitlines():
        kept = ""
        rest = line
        while True:
            if in_comment:
                end = rest.find("-->")
                if end < 0:
                    break
                rest = rest[end + len("-->"):]
                in_comment = False
                continue
            start = rest.find("<!--")
            if start < 0:
                kept += rest
                break
            kept += rest[:start]
            rest = rest[start + len("<!--"):]
            in_comment = True
        visible.append(kept)
    return visible


def _globs(text: str) -> list[str]:
    return [glob.strip() for glob in text.split(",") if glob.strip()]


_BAD_RULE_DELIM_RE = re.compile(r"\|\s*(?:applies|check):", re.IGNORECASE)
_BAD_CHECK_DELIM_RE = re.compile(r"\|\s*check:", re.IGNORECASE)


def _malformed_reason(
    match: re.Match[str] | None,
    has_applies: bool,
    applies: list[str],
    has_check: bool,
    check: str,
    text_part: str,
    applies_text: str,
) -> str:
    """Why a rule line cannot be read, or '' when it can."""
    if has_check and _APPLIES_MARK in check:
        return "applies must come before check"
    if _BAD_RULE_DELIM_RE.search(text_part) or (has_applies and _BAD_CHECK_DELIM_RE.search(applies_text)):
        return "use ' | applies: ...' and ' | check: ...' with one space on each side of '|'"
    if has_check and not check:
        return "check names no command"
    if has_applies and not applies:
        return "applies names no glob"
    if match is None:
        return "expected '- R<n> [must|should] <text>'"
    if not match.group(3).strip():
        return "rule text is empty"
    return ""


def _field_errors(
    line: int, rule_id: str, level: str, text: str, applies: list[str], check: str
) -> list[dict[str, Any]]:
    found: list[dict[str, Any]] = []
    if not _RULE_ID_RE.fullmatch(rule_id):
        found.append(_error(line, "bad-id", f"rule id {rule_id!r} must be R followed by digits"))
    if level not in RULE_LEVELS:
        found.append(_error(line, "bad-level", f"rule {rule_id} level {level!r} must be must or should"))
    if len(text) > RULE_TEXT_LIMIT:
        message = f"rule {rule_id} text is {len(text)} characters; the limit is {RULE_TEXT_LIMIT}"
        found.append(_error(line, "text-too-long", message))
    for glob in applies:
        if matches_no_path(glob):
            found.append(_error(line, "bad-applies", f"rule {rule_id} applies glob {glob!r} matches no path"))
    if check:
        try:
            shlex.split(check)
        except ValueError as exc:
            found.append(_error(line, "bad-check", f"rule {rule_id} check cannot be parsed: {exc}"))
    return found


def _parse_rule_line(body: str, line: int, errors: list[dict[str, Any]]) -> dict[str, Any] | None:
    """One rule from the text after '- '. A line that cannot be read adds a malformed-rule error and gives None."""
    head, has_check, check_text = body.partition(_CHECK_MARK)
    text_part, has_applies, applies_text = head.partition(_APPLIES_MARK)
    applies = _globs(applies_text)
    check = check_text.strip()
    match = _RULE_HEAD_RE.match(text_part.strip())
    reason = _malformed_reason(
        match, bool(has_applies), applies, bool(has_check), check, text_part, applies_text
    )
    if reason or match is None:
        errors.append(_error(line, "malformed-rule", f"{reason}: {body.strip()}"))
        return None
    rule_id, level, text = match.group(1), match.group(2), match.group(3).strip()
    errors.extend(_field_errors(line, rule_id, level, text, applies, check))
    return {"id": rule_id, "level": level, "text": text, "applies": applies, "check": check, "line": line}


def _duplicate_errors(rules: list[dict[str, Any]]) -> list[dict[str, Any]]:
    first_line: dict[str, int] = {}
    found: list[dict[str, Any]] = []
    for rule in rules:
        rule_id, line = rule["id"], rule["line"]
        if rule_id in first_line:
            message = f"rule {rule_id} is already defined on line {first_line[rule_id]}; line {line} repeats it"
            found.append(_error(line, "duplicate-id", message))
        else:
            first_line[rule_id] = line
    return found


def parse_rules(text: str) -> dict[str, Any]:
    """Rules of every '## Rules' section, with the errors and warnings found. HTML comments are ignored."""
    rules: list[dict[str, Any]] = []
    errors: list[dict[str, Any]] = []
    in_rules = False
    for line_no, line in enumerate(_visible_lines(text), start=1):
        stripped = line.strip()
        if stripped.startswith("## "):
            in_rules = _RULES_HEADING_RE.match(stripped) is not None
        elif in_rules and stripped.startswith("- "):
            rule = _parse_rule_line(stripped[2:], line_no, errors)
            if rule is not None:
                rules.append(rule)
    errors.extend(_duplicate_errors(rules))
    if len(rules) > RULE_LIMIT:
        message = f"{len(rules)} rules; the limit is {RULE_LIMIT}"
        errors.append(_error(rules[RULE_LIMIT]["line"], "too-many-rules", message))
    message = "a check on a should rule is not enforced; only must checks run"
    warnings: list[dict[str, Any]] = []
    for rule in rules:
        if rule["level"] == "should" and rule["check"]:
            warnings.append(_error(rule["line"], "should-with-check", f"rule {rule['id']}: {message}"))
        if rule["check"] and has_unwrapped_shell_syntax(rule["check"]):
            warnings.append(
                _error(
                    rule["line"],
                    "shell-syntax-check",
                    f"rule {rule['id']}: check contains shell operators without sh -c; wrap it in sh -c '...'",
                )
            )
    errors.sort(key=lambda item: item["line"])
    return {"rules": rules, "errors": errors, "warnings": warnings}


def load_rules(repo_root: Path) -> dict[str, Any]:
    """Parsed <repo_root>/docs/rules.md, the main checkout's file. Without the file there are no rules."""
    path = repo_root / RULES_RELPATH
    if not path.is_file():
        return parse_rules("")
    return parse_rules(path.read_text(encoding="utf-8", errors="replace"))


def _rule_globs_cover(applies: list[str], touches: list[str]) -> bool:
    """True when a rule's globs and the Touches can match a common path.

    Plain glob overlap, not paths_conflict: its exclusive groups would make a rule on package-lock.json
    apply to a ticket that touches yarn.lock.
    """
    return any(patterns_overlap(glob, touch) for glob in applies for touch in touches)


def applying_rules(rules: list[dict[str, Any]], touches: list[str]) -> list[dict[str, Any]]:
    """The rules that apply to Touches: every rule without applies, and each rule whose globs cover a path."""
    return [rule for rule in rules if not rule["applies"] or _rule_globs_cover(rule["applies"], touches)]


def _applying_must(parsed: dict[str, Any], touches: list[str]) -> list[dict[str, Any]]:
    must = [rule for rule in parsed["rules"] if rule["level"] == "must"]
    return applying_rules(must, touches)


def _ticket_applying_must(
    config: dict[str, Any], repo_root: Path, ticket: int, parsed: dict[str, Any]
) -> list[dict[str, Any]]:
    """Must rules that apply to a ticket. Its issue is read only when the rules file has a must rule."""
    if not any(rule["level"] == "must" for rule in parsed["rules"]):
        return []
    issue = bong_tracker.ticket_view(config, repo_root, str(ticket))
    return _applying_must(parsed, bong_tracker._extract_touches_from_issue(issue))


def _issue_brief(issue: dict[str, Any], config: dict[str, Any]) -> dict[str, Any]:
    """The review brief as it appears in the issue, plus its parsed gate inputs.

    A deep or unreadable review depth adds a "review" entry (_review_entry). A standard brief has none, so its
    review_context is the one it had before review depth existed.
    """
    body = _issue_body(issue)
    brief: dict[str, Any] = {
        "title": issue.get("title", ""),
        "body": body,
        "touches": bong_tracker._extract_touches_from_issue(issue),
        "verification": parse_verification(body),
    }
    if issue.get("parent") is not None:
        brief["parent"] = bong_tracker._extract_parent_from_issue(issue)
    review = _review_entry(body, brief["touches"], config)
    if review is not None:
        brief["review"] = review
    return brief


def _review_entry(body: str, touches: list[str], config: dict[str, Any]) -> dict[str, Any] | None:
    """None for a standard review; {"depth": "deep", "lenses": [...]} with the lenses the issue declares plus those
    config review.deep_paths adds (it only raises); {"depth": "invalid", "error": ...} when the declaration cannot
    be read, which start-ticket, gate-ticket and land-ticket refuse instead of reading it as standard."""
    declared, error = parse_review_depth(body)
    if error:
        return {"depth": "invalid", "error": error}
    lenses = ordered_lenses([*declared, *review_floor_lenses(config, touches)])
    return {"depth": "deep", "lenses": lenses} if lenses else None


def _review_lenses(brief: Any) -> list[str]:
    """The specialist lenses a brief requires; [] for a standard brief."""
    review = brief.get("review") if isinstance(brief, dict) else None
    lenses = review.get("lenses") if isinstance(review, dict) else None
    return ordered_lenses(lens for lens in lenses if isinstance(lens, str)) if isinstance(lenses, list) else []


def _review_depth_error(brief: dict[str, Any]) -> str:
    """Why the brief's review depth cannot be read; '' when it can."""
    review = brief.get("review")
    if isinstance(review, dict) and review.get("depth") == "invalid":
        return f"{review.get('error', 'the review depth cannot be read')}; fix the issue's Review depth line"
    return ""


def _depth_fields(brief: dict[str, Any]) -> dict[str, Any]:
    """review_depth and review_lenses as start-ticket, gate-ticket and resume return them."""
    lenses = _review_lenses(brief)
    return {"review_depth": "deep" if lenses else "standard", "review_lenses": lenses}


def _wrong_parent_reason(issue: dict[str, Any], parent: int) -> str:
    """Why an issue that names another parent is refused under parent; '' when it names none, or parent."""
    named = bong_tracker._extract_parent_from_issue(issue)
    if named is None or named == parent:
        return ""
    return f"ticket #{bong_tracker._issue_num(issue)} belongs to spec #{named}, not #{parent}"


def _closed_reason(issue: dict[str, Any], ticket: int) -> str:
    """Why start-ticket must not start a closed issue; '' when the issue is open."""
    if bong_tracker._issue_state(issue) != "closed":
        return ""
    return f"ticket #{ticket} is closed; start-ticket works on open tickets only"


def _landed_in_spec(repo_root: Path, ticket: int, parent: int) -> bool:
    """True when land-ticket merged the ticket's head into bong/spec-<parent>.

    land-ticket merges with --no-ff, so a landed head is the second parent of a merge commit on the spec branch.
    A ticket with no work yet has no such merge, even when the spec branch has moved past its start point.
    """
    head = _head_or_none(repo_root, ticket)
    if head is None:
        return False
    spec = bong_worktree._spec_branch(parent)
    log = run_cmd(["git", "log", "--merges", "--format=%P", spec], cwd=repo_root, check=False)
    return any(head in line.split()[1:] for line in log.stdout.splitlines())


def _checks_record_or_none(repo_root: Path, ticket: int) -> dict[str, Any] | None:
    """The checks evidence record of a ticket; None when the file is missing, unreadable or not a JSON object."""
    try:
        record = json.loads(checks_evidence_path(repo_root, ticket).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return record if isinstance(record, dict) else None


def _record_time(stamp: Any) -> float | None:
    """POSIX time of a dispatch record's ISO timestamp; None when it is missing or cannot be read."""
    try:
        parsed = datetime.datetime.fromisoformat(stamp) if isinstance(stamp, str) else None
    except ValueError:
        return None
    if parsed is None:
        return None
    return (parsed if parsed.tzinfo else parsed.replace(tzinfo=datetime.timezone.utc)).timestamp()


def _reviewer_dispatch_problems(config: dict[str, Any], repo_root: Path, ticket: int) -> list[str]:
    """Why land-ticket finds no configured reviewer pane behind the review file; [] when it does or needs none.

    Only in runtime.mode herdr with roles.reviewer set. It looks for a dispatch record ticket-<T>-dispatch-*.json
    that spawn wrote for a reviewer pane of this ticket with the roles.reviewer settings (start confirmed or
    unconfirmed), timestamped no later than the review file's last write. The record is not bound to a head or a
    gate, so a reused pane started before the last fix counts. It proves that a configured reviewer pane was started
    for the ticket (or its start was issued and left unconfirmed) before the review file was last written, not that
    this pane wrote the file. A missing review file is left to evidence_problems.
    """
    if not reviewer_pane_required(config):
        return []
    review = review_evidence_path(repo_root, ticket)
    try:
        written = review.stat().st_mtime
    except OSError:
        return []
    for path in sorted((repo_root / HANDOFFS_DIR).glob(f"ticket-{ticket}-dispatch-*.json")):
        try:
            record = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            continue
        if not isinstance(record, dict):
            continue
        identity = (record.get("source"), record.get("role"), record.get("ticket"), record.get("settings_from"))
        if identity != ("herdr_spawn", "reviewer", str(ticket), "roles.reviewer"):
            continue
        started = _record_time(record.get("timestamp"))
        if started is not None and started <= written + REVIEW_RECORD_SLACK_S:
            return []
    return [
        f"runtime.mode is herdr with roles.reviewer set, so the review must come from a reviewer pane, but no "
        f"reviewer dispatch record for ticket #{ticket} (ticket-{ticket}-dispatch-*.json from spawn reviewer "
        f"--name reviewer-{ticket}, with the roles.reviewer settings) was written before "
        f"{HANDOFFS_DIR}/{review.name}; spawn reviewer-{ticket}, have it review, then land again"
    ]


def _review_context(ticket: int, brief: dict[str, Any], definitions: list[dict[str, Any]]) -> str:
    payload = json.dumps([ticket, brief, definitions], sort_keys=True, ensure_ascii=True)
    return hashlib.sha256(payload.encode("ascii")).hexdigest()


def _rule_definitions(applied: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Applicable mandatory definitions in stable order, independent of their positions in docs/rules.md."""
    return sorted((_public_rule(rule) for rule in applied), key=lambda rule: rule["id"])


def _gate_fields(ticket: int, live: dict[str, Any], applied: list[dict[str, Any]],
                 repo_root: Path | None = None) -> dict[str, Any]:
    # Bind the exact committed design, not the moving spec commit. Unrelated spec commits remain valid.
    live = dict(live)
    if repo_root is not None:
        parent = live.get("parent") or bong_tracker._extract_parent_from_issue({"body": live.get("body", "")})
        if parent is not None:
            result = run_cmd(["git", "rev-parse", "--verify", f"bong/spec-{parent}:docs/design.md"],
                             cwd=repo_root, check=False)
            live["design_blob"] = result.stdout.strip() if result.returncode == 0 else "missing"
    definitions = _rule_definitions(applied)
    return {
        "brief": live,
        "rules": [rule["id"] for rule in applied],
        "rule_definitions": definitions,
        "review_context": _review_context(ticket, live, definitions),
    }


def _checks_input_problems(
    repo_root: Path, ticket: int, live: dict[str, Any], applied: list[dict[str, Any]]
) -> list[str]:
    record = _checks_record_or_none(repo_root, ticket)
    if record is None or record.get("gate") is not True:
        return []
    expected = _gate_fields(ticket, live, applied, repo_root)
    recorded_brief = record.get("brief")
    if not isinstance(recorded_brief, dict) or {k: v for k, v in recorded_brief.items() if k != "design_blob"} != live:
        return ["checks ran under another ticket brief; rerun gate-ticket"]
    if recorded_brief.get("design_blob") != expected["brief"].get("design_blob"):
        return ["spec design changed or was not recorded; rerun gate-ticket"]
    if record.get("rule_definitions") != expected["rule_definitions"]:
        return ["mandatory rule definitions changed or were not recorded; rerun gate-ticket"]
    if record.get("review_context") != expected["review_context"]:
        return ["checks have no matching review context; rerun gate-ticket"]
    return []


def _historical_rule_definitions(record: dict[str, Any]) -> list[dict[str, Any]] | None:
    definitions = record.get("rule_definitions")
    if not isinstance(definitions, list) or any(
        not isinstance(rule, dict)
        or not isinstance(rule.get("id"), str)
        or not isinstance(rule.get("check"), str)
        or not isinstance(rule.get("applies"), list)
        or not all(isinstance(glob, str) for glob in rule["applies"])
        for rule in definitions
    ):
        return None
    return definitions


def _brief_record(state_path: str, repo_root: Path, ticket: int) -> dict[str, Any] | None:
    """The brief start-ticket recorded for a ticket; None when there is no record."""
    briefs = load_state(state_path, repo_root).get("briefs")
    entry = briefs.get(str(ticket)) if isinstance(briefs, dict) else None
    return entry if isinstance(entry, dict) else None


def _brief_changed(record: dict[str, Any], live: dict[str, Any]) -> bool:
    # Older start records covered only Touches and Verification.
    return any(live.get(key) != value for key, value in record.items())


def _brief_change_reason(parent: int, ticket: int) -> str:
    return (
        "the ticket brief changed since start-ticket; "
        f"rerun start-ticket {parent} {ticket} --refresh to accept the change"
    )


def _record_brief(
    state_path: str, repo_root: Path, ticket: int, live: dict[str, Any], refresh: bool
) -> None:
    """Store the brief, extending a compatible legacy start record on upgrade."""
    key = str(ticket)

    def store(state: dict[str, Any]) -> None:
        briefs = state.get("briefs")
        if not isinstance(briefs, dict):
            briefs = state["briefs"] = {}
        record = briefs.get(key)
        if refresh or not isinstance(record, dict) or (
            live.keys() - record.keys() and not _brief_changed(record, live)
        ):
            briefs[key] = live

    update_state(store, state_path=state_path, repo_root=repo_root)


def _forget_brief(state_path: str, repo_root: Path, ticket: int) -> None:
    """Drop a closed ticket's brief record and its lesson evidence in one state update."""

    def drop(state: dict[str, Any]) -> None:
        for name in ("briefs", bong_herdr.LESSON_EVIDENCE_KEY):
            store = state.get(name)
            if isinstance(store, dict):
                store.pop(str(ticket), None)

    update_state(drop, state_path=state_path, repo_root=repo_root)


def _first_rules_error(parsed: dict[str, Any]) -> str:
    first = parsed["errors"][0]
    return f"{RULES_RELPATH} line {first['line']}: {first['message']}"


def _rules_file_problems(parsed: dict[str, Any]) -> list[str]:
    return [_first_rules_error(parsed)] if parsed["errors"] else []


def _rule_check_cmds(applied: list[dict[str, Any]]) -> list[tuple[str, str]]:
    """(name, command) for each applying must rule with a check. The name is rule:<id>."""
    return [(f"rule:{rule['id']}", rule["check"]) for rule in applied if rule["check"]]


def _failed_rule_ids(failed: list[dict[str, Any]]) -> list[str]:
    return [item["name"][len("rule:"):] for item in failed if item["name"].startswith("rule:")]


def _check_exit_codes(repo_root: Path, ticket: int) -> dict[str, list[Any]] | None:
    """Exit codes of each named result in a ticket's checks evidence; None when that file cannot be read."""
    try:
        record = json.loads(checks_evidence_path(repo_root, ticket).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    results = record.get("results") if isinstance(record, dict) else None
    if not isinstance(results, list):
        return None
    codes: dict[str, list[Any]] = {}
    for item in results:
        if isinstance(item, dict) and isinstance(item.get("name"), str):
            codes.setdefault(item["name"], []).append(item.get("exit"))
    return codes


def _rule_result_problems(repo_root: Path, ticket: int, applied: list[dict[str, Any]]) -> list[str]:
    """A must rule with a check needs a passing rule:<id> result. No result means the rule was added after the
    gate; a result that did not exit 0 means the gate ran it and it failed, so the rule break needs fixing."""
    checked = [rule["id"] for rule in applied if rule["check"]]
    codes = _check_exit_codes(repo_root, ticket) if checked else {}
    if codes is None:
        return []  # evidence_problems already reports an unreadable checks file
    name = f"{HANDOFFS_DIR}/{checks_evidence_path(repo_root, ticket).name}"
    problems = []
    for rule_id in checked:
        exits = codes.get(f"rule:{rule_id}")
        if exits is None:
            problems.append(
                f"checks file {name} has no passing rule:{rule_id} result; the rules changed after the gate ran, "
                "rerun gate-ticket"
            )
        elif 0 not in exits:
            problems.append(
                f"checks file {name} has a failing rule:{rule_id} result; fix the rule break, then rerun gate-ticket"
            )
    return problems


def _checks_need_gate(
    repo_root: Path, ticket: int, head: str | None, applied: list[dict[str, Any]], live: dict[str, Any]
) -> bool:
    """True when the checks evidence is missing, stale, not valid at head or ran under another brief.

    Only running the gate again fixes these, so resume sends the ticket to the gate.
    """
    if head is None:
        return True
    return bool(
        checks_problems(repo_root, ticket, head)
        or _rule_result_problems(repo_root, ticket, applied)
        or _checks_input_problems(repo_root, ticket, live, applied)
    )


def _ticket_evidence_problems(
    repo_root: Path, ticket: int, head: str, parsed: dict[str, Any],
    applied: list[dict[str, Any]], review_context: str | None = None, lenses: list[str] | tuple[str, ...] = (),
) -> list[str]:
    """Everything that blocks landing or closing a ticket at head. lenses: those a deep review must show."""
    return (
        _rules_file_problems(parsed)
        + evidence_problems(repo_root, ticket, head, [rule["id"] for rule in applied], review_context, lenses)
        + _rule_result_problems(repo_root, ticket, applied)
    )



def _gated_review_criteria(body: str) -> list[str]:
    """Acceptance section checkbox text, with indented continuation lines joined by spaces."""
    lines = masked_lines(bong_tracker._section(body, "Acceptance Criteria").splitlines())
    criteria: list[str] = []
    for line in lines:
        match = re.match(r"\s*-\s*\[[ xX]\]\s*(.*)", line)
        if match:
            criteria.append(match.group(1).strip())
        elif criteria and re.match(r"\s{2,}\S", line):
            criteria[-1] += " " + line.strip()
    placeholders = {"...", "…", "none", "n/a", "todo", "tbd", "-"}
    return criteria if all(c and c.lower() not in placeholders for c in criteria) else []

def _new_review_criteria_problems(repo_root: Path, ticket: int) -> list[str]:
    record = _checks_record_or_none(repo_root, ticket) or {}
    brief = record.get("brief")
    if not isinstance(brief, dict) or not isinstance(brief.get("body"), str):
        return ["checks are missing the gated brief needed for criterion evidence"]
    return review_criteria_problems(repo_root, ticket, _gated_review_criteria(brief["body"]))

def _historical_evidence_problems(
    repo_root: Path, ticket: int, head: str, parsed: dict[str, Any], applied: list[dict[str, Any]],
    live: dict[str, Any] | None = None,
) -> list[str]:
    """Validate evidence against the gate inputs in force when an already merged ticket landed.

    The review depth comes from the recorded brief. Legacy evidence has none, so the live brief's lenses bind it.
    """
    record = _checks_record_or_none(repo_root, ticket) or {}
    definitions = _historical_rule_definitions(record)
    if "rule_definitions" in record or "review_context" in record:
        brief = record.get("brief")
        if definitions is None or not isinstance(brief, dict):
            return ["checks are missing the historical brief or mandatory rule definitions"]
        context = _review_context(ticket, brief, definitions)
        if record.get("review_context") != context:
            return ["checks have no matching historical review context"]
        return _ticket_evidence_problems(repo_root, ticket, head, parsed, definitions, context, _review_lenses(brief))

    # Already merged legacy tickets have no definition snapshot. Preserve their original close path.
    listed = record.get("rules")
    if isinstance(listed, list):
        applied = [rule for rule in applied if rule["id"] in listed]
    depth_error = _review_depth_error(live) if live is not None else ""
    if depth_error:
        return [depth_error]
    return _ticket_evidence_problems(repo_root, ticket, head, parsed, applied, None, _review_lenses(live))


def _load_valid_config(config_path: str, repo_root: Path) -> dict[str, Any]:
    config = load_config(config_path, repo_root=repo_root)
    validate_config(config)
    return config


def _check(name: str, status: str, detail: str) -> dict[str, str]:
    return {"name": name, "status": status, "detail": detail}


def _load_config_check(config_path: str, repo_root: Path) -> tuple[dict[str, Any] | None, dict[str, str]]:
    """The config dict (None when it cannot be read) and the config check."""
    try:
        config = load_config(config_path, repo_root=repo_root)
    except (OSError, ValueError) as exc:
        return None, _check("config", "fail", str(exc))
    try:
        validate_config(config)
    except ValueError as exc:
        return config, _check("config", "fail", str(exc))
    return config, _check("config", "ok", f"{config_path} is valid")


def _guarded(name: str, probe: Callable[[], str]) -> dict[str, str]:
    """Run one check; a failure is reported as that check's detail, so the other checks still run."""
    try:
        return _check(name, "ok", probe())
    except (OSError, RuntimeError, ValueError) as exc:
        return _check(name, "fail", str(exc))


def _remote_detail(config: dict[str, Any], repo_root: Path) -> str:
    info = bong_tracker.verify_remote_lock(config, repo_root=repo_root)
    return f"origin matches {info['normalized_origin']}"


def _auth_detail(config: dict[str, Any], repo_root: Path) -> str:
    info = bong_tracker.verify_tracker_auth(config, repo_root=repo_root)
    return f"{info['cli']} auth status ok"


def _herdr_detail(config: dict[str, Any], repo_root: Path) -> str:
    result = bong_herdr.check_runtime(config, repo_root)
    if result.get("herdr") == "not required":
        return f"not required in {result.get('mode')} mode"
    return "Herdr session reachable"


def _version_check(need: int) -> dict[str, str]:
    if BONG_VERSION < need:
        return _check(
            "version",
            "fail",
            f"scripts are version {BONG_VERSION}, this skill needs {need}; run setup-bong-skills to upgrade",
        )
    return _check("version", "ok", f"scripts version {BONG_VERSION}")


def _is_committed(repo_root: Path, rel: str) -> bool:
    tracked = run_cmd(["git", "ls-files", "--error-unmatch", "--", rel], cwd=repo_root, check=False)
    if tracked.returncode != 0:
        return False
    return not run_cmd(["git", "status", "--porcelain", "--", rel], cwd=repo_root, check=False).stdout.strip()


def _path_warnings(repo_root: Path) -> list[str]:
    warnings: list[str] = []
    for rel in WARNED_PATHS:
        if not (repo_root / rel).exists():
            warnings.append(f"{rel} is missing")
        elif _on_path("git") and not _is_committed(repo_root, rel):
            warnings.append(
                f"{rel} is not committed; ticket worktrees are cut from committed history and will not have it"
            )
    for rel in OPTIONAL_WARNED_PATHS:
        if (repo_root / rel).exists() and _on_path("git") and not _is_committed(repo_root, rel):
            warnings.append(
                f"{rel} is not committed; ticket worktrees are cut from committed history and will not have it"
            )
    return warnings


def _rules_check(repo_root: Path) -> dict[str, str]:
    try:
        parsed = load_rules(repo_root)
    except OSError as exc:
        return _check("rules", "fail", str(exc))
    if parsed["errors"]:
        return _check("rules", "fail", f"{_first_rules_error(parsed)} ({len(parsed['errors'])} error(s))")
    return _check("rules", "ok", f"{len(parsed['rules'])} rules")


def _running_python() -> tuple[int, int]:
    """Major and minor version of the interpreter running the checks. Tests patch this, not sys.version_info."""
    return sys.version_info[0], sys.version_info[1]


def _on_path(tool: str) -> bool:
    return shutil.which(tool) is not None


def _tool_info(tool: str) -> str:
    """Hint and home page of a tool from TOOL_HINTS, comma-separated; empty for a tool with no entry."""
    hint, url = TOOL_HINTS.get(tool, ("", ""))
    return ", ".join(part for part in (hint, url) if part)


def _missing_item(tool: str, extra: str = "") -> str:
    """One missing tool for the tools row, for example 'gh (GitHub CLI, https://cli.github.com)'."""
    info = ", ".join(part for part in (_tool_info(tool), extra) if part)
    return f"{tool} ({info})" if info else tool


def _tools_check(config: dict[str, Any] | None) -> dict[str, str]:
    """Python 3.10 or later and git; with a valid config also the tracker CLI, and Herdr in herdr mode."""
    found: list[str] = []
    missing: list[str] = []
    major, minor = _running_python()
    if (major, minor) < PYTHON_MIN:
        missing.append(_missing_item("python", f"running {major}.{minor}"))
    else:
        found.append(f"python {major}.{minor}")
    tools = ["git"]
    if config is not None:
        tools.append(bong_tracker.get_remote_spec(config)[1])
        if bong_herdr.runtime_mode(config) == "herdr":
            tools.append("herdr")
    for tool in tools:
        if _on_path(tool):
            found.append(tool)
        else:
            missing.append(_missing_item(tool))
    if missing:
        return _check("tools", "fail", "missing: " + "; ".join(missing))
    return _check("tools", "ok", ", ".join(found))


def _needs_tools(name: str, tools: tuple[str, ...], probe: Callable[[], str]) -> dict[str, str]:
    """Run a check that calls external commands, or skip it and name the first of them that is not on PATH."""
    for tool in tools:
        if not _on_path(tool):
            return _check(name, "skipped", f"needs {tool}")
    return _guarded(name, probe)


def _tracker_cli(config: dict[str, Any]) -> str | None:
    """Tracker CLI of the locked platform, named as the tracker script names it; None when the config cannot say."""
    try:
        return bong_tracker.get_remote_spec(config)[1]
    except ValueError:
        return None


def _herdr_mode(config: dict[str, Any]) -> str | None:
    """Runtime mode of the config; None when the config cannot say, so the Herdr check reports that itself."""
    try:
        return bong_herdr.runtime_mode(config)
    except ValueError:
        return None


def _context7_warnings(config: dict[str, Any]) -> list[str]:
    """Warn when Context7 is on but the first word of its command is not on PATH. A warning only: a fallback exists."""
    context7 = config.get("context7")
    if not isinstance(context7, dict) or context7.get("enabled") is not True:
        return []
    cmd = str(context7.get("cmd") or "").strip() or CONTEXT7_DEFAULT_CMD
    try:
        words = shlex.split(cmd)
    except ValueError as exc:
        return [f"context7.cmd is not a valid command line: {exc}"]
    tool = words[0] if words else ""
    if not tool:
        return ["context7.cmd names no command"]
    if _on_path(tool):
        return []
    info = _tool_info(tool)
    suffix = f" ({info})" if info else ""
    return [f"Context7 is on but {tool} is not installed{suffix}; agents will read installed sources instead"]


def preflight(need: int, config_path: str, repo_root: Path) -> dict[str, Any]:
    """Start-up checks for a skill: scripts version, external tools (tools row), config, rules, remote lock,
    tracker auth and Herdr. A check whose tool is not on PATH is skipped and names that tool.

    runtime (None without a valid config) shows, per role, what is requested and what takes effect in the mode.
    """
    config, config_check = _load_config_check(config_path, repo_root)
    valid_config = config if config_check["status"] == "ok" else None
    checks = [_version_check(need), _tools_check(valid_config), config_check, _rules_check(repo_root)]
    if config is None:
        checks.extend(_check(name, "skipped", "needs a readable config") for name in ("remote", "auth", "herdr"))
    else:
        checks.append(_needs_tools("remote", ("git",), lambda: _remote_detail(config, repo_root)))
        cli = _tracker_cli(config)
        checks.append(
            _needs_tools("auth", ("git",) if cli is None else ("git", cli), lambda: _auth_detail(config, repo_root))
        )
        herdr_tools = ("herdr",) if _herdr_mode(config) == "herdr" else ()
        checks.append(_needs_tools("herdr", herdr_tools, lambda: _herdr_detail(config, repo_root)))
    failed = any(check["status"] == "fail" for check in checks)
    warnings = _path_warnings(repo_root)
    runtime = None
    if valid_config is not None:
        warnings += _context7_warnings(valid_config)
        if not str((valid_config.get("remote") or {}).get("branch", "")).strip():
            warnings.append("remote.branch is empty; finish-spec needs the base branch name")
        runtime = resolve_runtime(valid_config)
        warnings += runtime["warnings"]
    return {
        "status": "fail" if failed else "ok",
        "version": BONG_VERSION,
        "need": need,
        "checks": checks,
        "warnings": warnings,
        "runtime": runtime,
    }


def _rev_count(repo_root: Path, base: str, head: str) -> int:
    proc = run_cmd(["git", "rev-list", "--count", f"{base}..{head}"], cwd=repo_root, check=False)
    return int(proc.stdout.strip()) if proc.returncode == 0 and proc.stdout.strip() else 0


def _is_ancestor(repo_root: Path, ancestor: str, descendant: str) -> bool:
    proc = run_cmd(["git", "merge-base", "--is-ancestor", ancestor, descendant], cwd=repo_root, check=False)
    return proc.returncode == 0


def _evidence_head(repo_root: Path, ticket: int) -> str | None:
    """head_sha in the ticket's checks evidence file; None when the file is missing or unreadable."""
    try:
        record = json.loads(checks_evidence_path(repo_root, ticket).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    head = record.get("head_sha") if isinstance(record, dict) else None
    return head if isinstance(head, str) else None


def _worktree_facts(repo_root: Path, ticket: int, parent: int) -> dict[str, Any]:
    """exists, dirty, ahead and merged for the ticket worktree and branch.

    merged: the ticket branch is in the spec branch and gate evidence valid at the branch head exists, so a
    fresh or reopened branch with an old checks file is not merged, and a direct run-checks is not gate evidence.
    """
    wt = bong_worktree._ticket_worktree(repo_root, ticket)
    t_br = bong_worktree._ticket_branch(ticket)
    s_br = bong_worktree._spec_branch(parent)
    exists = wt.is_dir()
    dirty = exists and bool(run_cmd(["git", "status", "--porcelain"], cwd=wt, check=False).stdout.strip())
    both = bong_worktree._branch_exists(repo_root, t_br) and bong_worktree._branch_exists(repo_root, s_br)
    ahead = _rev_count(repo_root, s_br, t_br) if both else 0
    branch_head = _head_or_none(repo_root, ticket) if both else None
    merged = (
        both
        and branch_head is not None
        and _is_ancestor(repo_root, t_br, s_br)
        and not checks_problems(repo_root, ticket, branch_head)
    )
    return {"exists": exists, "dirty": dirty, "ahead": ahead, "merged": merged}


def _head_or_none(repo_root: Path, ticket: int) -> str | None:
    try:
        return ticket_head_sha(repo_root, ticket)
    except RuntimeError:
        return None


def _checks_failed_for(
    repo_root: Path, ticket: int, head: str | None, live: dict[str, Any], applied: list[dict[str, Any]]
) -> bool:
    """True when gate-ticket already recorded a failing checks result at head under the current brief."""
    if head is None:
        return False
    record = _checks_record_or_none(repo_root, ticket)
    if record is None:
        return False
    return (
        record.get("gate") is True
        and record.get("head_sha") == head
        and record.get("status") == "fail"
        and record.get("review_context") == _gate_fields(ticket, live, applied, repo_root)["review_context"]
    )


def _review_blocked_for(repo_root: Path, ticket: int, head: str | None, review_context: str) -> bool:
    """True when the review file for the current head says BLOCKED."""
    path = review_evidence_path(repo_root, ticket)
    if head is None or not path.is_file():
        return False
    parsed = parse_review_evidence(path.read_text(encoding="utf-8", errors="replace"))
    return (
        not parsed["problems"]
        and parsed["verdict"] == "BLOCKED"
        and review_head_matches(parsed["head"], head)
        and parsed["context"] == review_context
    )


def _blocker_closed(num: int, by_num: dict[int, dict[str, Any]], config: dict[str, Any], repo_root: Path) -> bool:
    """A blocker outside the fetched issues is looked up by number; one that cannot be found counts as open."""
    issue = by_num.get(num)
    if issue is None:
        try:
            issue = bong_tracker.ticket_view(config, repo_root, str(num))
        except (RuntimeError, ValueError, OSError):
            return False
    return bong_tracker._issue_state(issue) == "closed"


def _blockers_closed(
    issue: dict[str, Any], by_num: dict[int, dict[str, Any]], config: dict[str, Any], repo_root: Path
) -> bool:
    return not issue.get("_bong_external_blockers") and all(
        _blocker_closed(num, by_num, config, repo_root)
        for num in bong_tracker._extract_blockers_from_issue(issue)
    )


def next_action(facts: dict[str, Any]) -> str:
    """Suggested action for one ticket from its facts; the first matching rule wins."""
    state = facts["state"]
    if state == "needs-human" and not facts["blockers_closed"]:
        return "wait"
    if state in HUMAN_STATES:
        return "human"
    if facts.get("landed", False):
        return "close" if facts.get("landed_evidence_ok", False) else "human"
    if facts["merged"]:
        return "close"
    if state in ("ready-for-agent", "in-progress", "in-review") and not facts["blockers_closed"]:
        return "wait"
    if state == "in-review":
        if facts["evidence_ok"]:
            return "land"
        if facts.get("checks_stale", False):
            return "gate"
        return "dispatch" if facts["review_blocked"] else "review"
    if state == "in-progress":
        if not facts["worktree_exists"]:
            return "release"
        if facts["review_blocked"] or facts.get("checks_failed", False):
            return "dispatch"
        if not facts["dirty"] and facts["ahead"] > 0:
            return "gate"
        return "dispatch"
    if state == "ready-for-agent":
        return "dispatch" if facts["blockers_closed"] else "wait"
    return "human"


def _ticket_facts(
    config: dict[str, Any],
    repo_root: Path,
    parent: int,
    issue: dict[str, Any],
    by_num: dict[int, dict[str, Any]],
    parsed: dict[str, Any],
) -> dict[str, Any]:
    number = bong_tracker._issue_num(issue)
    labels = bong_tracker._extract_labels(issue)
    states = labels.intersection(bong_tracker.TICKET_STATE_LABELS)
    state = "needs-grilling" if "needs-triage" in labels else (next(iter(states)) if len(states) == 1 else "ambiguous")
    worktree = _worktree_facts(repo_root, number, parent)
    facts: dict[str, Any] = {
        "state": state,
        "merged": worktree["merged"],
        "worktree": worktree,
        "evidence_ok": False,
        "review_blocked": False,
        "checks_failed": False,
        "checks_stale": False,
        "landed": False,
        "landed_evidence_ok": False,
        "worktree_exists": worktree["exists"],
        "dirty": worktree["dirty"],
        "ahead": worktree["ahead"],
        "blockers_closed": False,
    }
    if state in ("in-review", "in-progress"):
        head = _head_or_none(repo_root, number)
        live = _issue_brief(issue, config)
        applied = _applying_must(parsed, live["touches"])
        context = _gate_fields(number, live, applied, repo_root)["review_context"]
        facts["review_blocked"] = _review_blocked_for(repo_root, number, head, context)
        if state == "in-progress":
            facts["checks_failed"] = _checks_failed_for(repo_root, number, head, live, applied)
        if state == "in-review":
            facts["evidence_ok"] = head is not None and not (
                _review_depth_error(live)
                or _ticket_evidence_problems(repo_root, number, head, parsed, applied, context, _review_lenses(live))
                or _new_review_criteria_problems(repo_root, number)
                or _checks_input_problems(repo_root, number, live, applied)
                or _reviewer_dispatch_problems(config, repo_root, number)
            )
            facts["checks_stale"] = _checks_need_gate(repo_root, number, head, applied, live)
            facts["review_inputs"] = {
                "head_sha": head,
                "review_path": str(review_evidence_path(repo_root, number)),
                "review_rules": [rule["id"] for rule in applied],
                "review_context": context,
                **_depth_fields(live),
            }
    if state in ("ready-for-agent", "in-progress", "in-review", "needs-human"):
        facts["blockers_closed"] = not issue.get("_bong_blocker_error") and _blockers_closed(issue, by_num, config, repo_root)
    facts["landed"] = _landed_in_spec(repo_root, number, parent)
    if facts["landed"]:
        head = _head_or_none(repo_root, number)
        applied = _applying_must(parsed, bong_tracker._extract_touches_from_issue(issue))
        facts["landed_evidence_ok"] = head is not None and not _historical_evidence_problems(
            repo_root, number, head, parsed, applied, _issue_brief(issue, config)
        )
    return facts


def _failure_count(state_data: dict[str, Any], number: int) -> int:
    entry = state_data["tickets"].get(str(number))
    value = entry.get("consecutive_failures", 0) if isinstance(entry, dict) else 0
    return value if isinstance(value, int) else 0


def _spec_decisions(state: dict[str, Any], parent: int, *, create: bool = False) -> dict[str, Any]:
    if not isinstance(state, dict):
        raise ValueError("decision state must be a JSON object")
    by_spec = state.setdefault("decisions", {}) if create else state.get("decisions", {})
    if not isinstance(by_spec, dict):
        raise ValueError("state decisions must be an object")
    spec = by_spec.setdefault(str(parent), {}) if create else by_spec.get(str(parent), {})
    if not isinstance(spec, dict):
        raise ValueError(f"state decisions for spec #{parent} must be an object")
    return spec


def current_decision(state: dict[str, Any], parent: int, key: str) -> dict[str, Any] | None:
    """Return the current decision or None if the key is absent. Refuse corrupt records."""
    spec = _spec_decisions(state, parent)
    if key not in spec:
        return None
    record = spec[key]
    current = record.get("current") if isinstance(record, dict) else None
    prefix = f"Malformed decision {key!r} for spec #{parent}"
    if not isinstance(current, dict):
        raise ValueError(f"{prefix}: expected a current decision object")
    if current.get("key") != key:
        raise ValueError(f"{prefix}: invalid current key")
    decision_id = current.get("id")
    if not isinstance(decision_id, str) or not _DECISION_ID_RE.fullmatch(decision_id):
        raise ValueError(f"{prefix}: invalid current ID")
    revision = current.get("revision")
    if not isinstance(revision, str) or not _DECISION_REVISION_RE.fullmatch(revision):
        raise ValueError(f"{prefix}: invalid current revision")
    question = current.get("question")
    if not isinstance(question, str) or not question.strip():
        raise ValueError(f"{prefix}: invalid current question")
    if "answer" not in current or current["answer"] not in (None, "approve", "reject"):
        raise ValueError(f"{prefix}: invalid current answer")
    return current


def _decision_identity(parent: int, key: str, revision: str) -> None:
    if parent < 1:
        raise ValueError("decision parent must be a positive spec issue number")
    if not _DECISION_KEY_RE.fullmatch(key):
        raise ValueError("decision key must have 1 to 128 letters, digits or ._:/- and start with a letter or digit")
    if not _DECISION_REVISION_RE.fullmatch(revision):
        raise ValueError("decision revision must have 1 to 128 characters without spaces or control characters")


def _validate_decision_id(decision_id: str) -> None:
    if not _DECISION_ID_RE.fullmatch(decision_id):
        raise ValueError("decision ID must be copied from the current decision")


def decision_open(
    repo_root: Path, state_path: str, parent: int, key: str, revision: str, question: str,
    replaces: str | None = None,
) -> dict[str, Any]:
    """Open a decision or recover the current decision with the same question and revision."""
    _decision_identity(parent, key, revision)
    if replaces is not None:
        _validate_decision_id(replaces)
    if not question.strip():
        raise ValueError("decision question must not be empty")

    def store(state: dict[str, Any]) -> None:
        current = current_decision(state, parent, key)
        spec = _spec_decisions(state, parent, create=True)
        record = spec.setdefault(key, {"current": None, "history": []})
        history = record["history"]
        if current is not None:
            if any(row["revision"] == revision and row["question"] != question for row in [current, *history]):
                raise ValueError(f"decision {key} already uses revision {revision} for a different question")
            previous_id = history[-1]["id"] if history else None
            if current["revision"] == revision and replaces in (None, previous_id):
                return
        expected = current["id"] if current is not None else None
        if replaces != expected:
            if expected is None:
                raise ValueError(f"decision {key} is new; omit --replaces")
            raise ValueError(f"decision {key} has current ID {expected}; use --replaces {expected} to supersede it")
        if current is not None:
            history.append(current)
        record["current"] = {
            "id": uuid.uuid4().hex,
            "key": key,
            "revision": revision,
            "question": question,
            "answer": None,
        }

    state = update_state(store, state_path=state_path, repo_root=repo_root)
    return {"status": "ok", "decision": current_decision(state, parent, key)}


def decision_answer(
    repo_root: Path, state_path: str, parent: int, key: str, revision: str, decision_id: str, answer: str,
) -> dict[str, Any]:
    """Record the explicit answer for the current revision once."""
    _decision_identity(parent, key, revision)
    _validate_decision_id(decision_id)
    if answer not in ("approve", "reject"):
        raise ValueError("decision answer must be approve or reject")

    def store(state: dict[str, Any]) -> None:
        current = current_decision(state, parent, key)
        if current is None:
            raise ValueError(f"decision {key} is not open for spec #{parent}")
        if current["revision"] != revision or current["id"] != decision_id:
            raise ValueError(
                f"decision {key} is at revision {current['revision']} with ID {current['id']}; "
                "answer its current question"
            )
        if current["answer"] is not None and current["answer"] != answer:
            raise ValueError(f"decision {key} revision {revision} already has answer {current['answer']}")
        current["answer"] = answer

    state = update_state(store, state_path=state_path, repo_root=repo_root)
    return {"status": "ok", "decision": current_decision(state, parent, key)}


def resume(config: dict[str, Any], repo_root: Path, parent: int, state_path: str) -> dict[str, Any]:
    """One row per open child of parent with its state, worktree facts, failure count and action."""
    issues = bong_tracker.list_issues(config, repo_root)
    by_num = {bong_tracker._issue_num(issue): issue for issue in issues}
    children = [
        issue
        for issue in issues
        if bong_tracker._extract_parent_from_issue(issue) == parent and bong_tracker._issue_state(issue) != "closed"
    ]
    state_data = load_state(state_path, repo_root)
    parsed = load_rules(repo_root)
    rows: list[dict[str, Any]] = []
    platform, _, _, _ = bong_tracker.get_remote_spec(config)
    for issue in sorted(children, key=bong_tracker._issue_num):
        labels = bong_tracker._extract_labels(issue)
        if (labels.intersection({"ready-for-agent", "in-progress", "in-review", "needs-human"})
                and (platform == "gitlab" or ("blockedBy" not in issue and "blocked_by" not in issue))):
            try:
                latest = bong_tracker.ticket_view(config, repo_root, str(bong_tracker._issue_num(issue)))
                if bong_tracker._issue_state(latest) == "closed" or bong_tracker._extract_parent_from_issue(latest) != parent:
                    issue = {**issue, "_bong_blocker_error": "ticket closed or moved during resume"}
                else:
                    issue = latest
            except (RuntimeError, ValueError, OSError) as exc:
                issue = {**issue, "_bong_blocker_error": _one_line(exc)}
        facts = _ticket_facts(config, repo_root, parent, issue, by_num, parsed)
        number = bong_tracker._issue_num(issue)
        row = {
            "number": number,
            "title": issue.get("title", ""),
            "state": facts["state"],
            "worktree": facts["worktree"],
            "failures": _failure_count(state_data, number),
            "action": next_action(facts),
        }
        if facts["state"] in {"ambiguous", "needs-grilling"}:
            row["note"] = "Resolve conflicting workflow labels or triage this ticket before continuing."
        if issue.get("_bong_blocker_error"):
            row["note"] = "Cannot read native blockers: " + issue["_bong_blocker_error"]
        if row["action"] == "review":
            row.update(facts["review_inputs"])
        if decision := bong_herdr.human_decision(config, state_data, number):
            row["decision"] = {**bong_herdr.decision_fields(decision), "approved": decision["approved"]}
            if row["action"] == "land" and not decision["approved"]:
                # land-ticket refuses this ticket until the user decides, so the row routes to the decision.
                row["action"] = "human"
                row["note"] = ESCALATION_NOTE
        if facts["landed"] and not facts["landed_evidence_ok"]:
            row["note"] = LANDED_NOTE
        rows.append(row)
    summary: dict[str, int] = {}
    for row in rows:
        summary[row["action"]] = summary.get(row["action"], 0) + 1
    current = [current_decision(state_data, parent, key) for key in sorted(_spec_decisions(state_data, parent))]
    return {"parent": parent, "tickets": rows, "summary": summary, "decisions": current}


def _depth_lowering(
    state_path: str,
    repo_root: Path,
    parent: int,
    ticket: int,
    live: dict[str, Any],
    approved: list[str],
    refresh: bool,
) -> dict[str, Any] | None:
    """The refusal of a start that would drop an approved lens; None when nothing drops.

    The baseline is the lenses approved with the plan (approved: the issue's review-<lens> labels, which
    publish-plan sets) and, for --refresh, the lenses of the recorded brief. Review depth is approved with the plan,
    so lowering it needs the user's approval, recorded as decision review-depth-<T> for exactly this change (from
    the baseline lenses to the current ones). One baseline gives one decision for one lowering.
    """
    recorded = _review_lenses(_brief_record(state_path, repo_root, ticket)) if refresh else []
    before, after = ordered_lenses([*approved, *recorded]), _review_lenses(live)
    dropped = [lens for lens in before if lens not in after]
    if not dropped:
        return None
    key = f"review-depth-{ticket}"
    revision = f"lenses-{'+'.join(before)}-to-{'+'.join(after) or 'none'}"
    now = f"deep ({', '.join(after)})" if after else "standard"
    origin = "has a deep review approved with the plan" if approved else "was started with a deep review"
    question = (
        f"Ticket #{ticket} {origin} ({', '.join(before)}); its brief now asks for {now}, "
        f"dropping {', '.join(dropped)}. Approve to lower the review depth; reject to keep it."
    )
    if bong_herdr._approved(load_state(state_path, repo_root), key, revision):
        return None
    action = "the refresh" if refresh else "starting the ticket"
    labels = [lens_label(lens) for lens in dropped if lens in approved]
    record = f" (recorded at publish as label(s) {', '.join(labels)})" if labels else ""
    return {
        "status": "fail",
        "ticket": ticket,
        "parent": parent,
        "stage": "review-depth",
        "reason": (
            f"{action} would lower the review depth of ticket #{ticket} (dropping {', '.join(dropped)}){record}; "
            "review depth is approved with the plan, so only the user may lower it. Restore the issue's "
            "Review depth line or the config review.deep_paths entry, or open decision "
            f"{key} revision {revision} with decision-open, ask the user and record the answer; "
            f"approve lets start-ticket{' --refresh' if refresh else ''} continue"
        ),
        "decision": {"key": key, "revision": revision, "question": question},
    }


def _human_decision_refusal(
    config: dict[str, Any], state_path: str, repo_root: Path, ticket: int, before: str, command: str
) -> dict[str, Any] | None:
    """The stage human-decision refusal for a ticket at the human-escalation point without a recorded approval."""
    decision = bong_herdr.human_decision(config, load_state(state_path, repo_root), ticket)
    if decision is None or decision["approved"]:
        return None
    return {
        "status": "fail",
        "ticket": ticket,
        "stage": "human-decision",
        "reason": (
            f"ticket #{ticket} {decision['reason']}; a human must decide (Retry, Release or Abandon) before "
            f"{before}. Open decision {decision['key']} revision {decision['revision']} with "
            f"decision-open, ask the user and record the answer; approve lets {command} continue"
        ),
        "decision": bong_herdr.decision_fields(decision),
    }


def _start_refusal(state: str, touches: list[str]) -> str:
    if state not in START_STATES:
        return f"ticket state is {state}; start-ticket needs ready-for-agent, in-progress or in-review"
    if not touches:
        return "ticket has no Touches; add the paths it may change before starting it"
    for entry in touches:
        if matches_no_path(entry):
            return (
                f"Touches entry {entry!r} matches no path; "
                "fix the issue's Touches so every entry names real paths or globs"
            )
    return ""


def _claim_paths(repo_root: Path) -> tuple[Path, Path]:
    common = Path(run_cmd(["git", "rev-parse", "--git-common-dir"], cwd=repo_root).stdout.strip())
    if not common.is_absolute():
        common = repo_root / common
    return common / "bong-start.lock", common / "bong-start-claims.json"


def _read_claims(path: Path) -> dict[str, Any]:
    if not path.exists():
        return {}
    data = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise ValueError("invalid start claims file")
    return data


def _claim_start(
    config: dict[str, Any], repo_root: Path, issue: dict[str, Any], ticket: int, from_wave: bool = False
) -> str:
    """Reserve capacity and paths while holding the repository-wide start lock."""
    _, path = _claim_paths(repo_root)
    claims = _read_claims(path)
    if from_wave and (str(ticket) in claims or _workflow_state(bong_tracker._extract_labels(issue)) != "ready-for-agent"):
        return f"ticket #{ticket} is already claimed or no longer ready; use resume or release to recover"
    issues = bong_tracker.list_issues(config, repo_root, state="open")
    by_num = {bong_tracker._issue_num(item): item for item in issues}
    by_num[ticket] = issue
    if not _blockers_closed(issue, by_num, config, repo_root):
        return "ticket has open or unresolved blockers"
    # A claim survives a failed tracker update or a process interruption. Explicit release clears it.
    for key in list(claims):
        current = by_num.get(int(key))
        if current is None:
            try:
                current = bong_tracker.ticket_view(config, repo_root, key)
            except (RuntimeError, ValueError, OSError):
                continue  # An unreadable reservation remains protected.
        if bong_tracker._issue_state(current) == "closed":
            del claims[key]
    active = bong_tracker.active_reservations(list(by_num.values()), claims, bong_tracker.issue_lookup(config, repo_root))
    existing = active.pop(str(ticket), None)
    touches = bong_tracker._extract_touches_from_issue(issue)
    for key, item in active.items():
        if bong_common.paths_conflict(touches, item["touches"]):
            return f"Touches conflict with active ticket #{key}"
    limit = int(config.get("runtime", {}).get("max_parallel_workers", 3))
    if (existing is None or not existing["working"]) and sum(
        item["working"] for item in active.values()
    ) >= limit:
        return f"worker capacity reached ({limit})"
    previous = claims.get(str(ticket), {}).get("touches", [])
    claims[str(ticket)] = {"touches": list(dict.fromkeys(previous + touches))}
    save_json_atomic(path, claims)
    return ""


def start_ticket(
    config: dict[str, Any], repo_root: Path, parent: int, ticket: int, config_path: str,
    state_path: str = DEFAULT_STATE_PATH, refresh: bool = False, from_wave: bool = False,
) -> dict[str, Any]:
    # A separate lock avoids nesting the state lock used by brief recording and decisions.
    try:
        lock, _ = _claim_paths(repo_root)
        with bong_common.operation_lock(lock):
            return _start_ticket_locked(config, repo_root, parent, ticket, config_path, state_path, refresh, from_wave)
    except (RuntimeError, ValueError, OSError) as exc:
        return {"status": "fail", "ticket": ticket, "parent": parent, "reason": _one_line(exc)}


def _start_ticket_locked(
    config: dict[str, Any],
    repo_root: Path,
    parent: int,
    ticket: int,
    config_path: str,
    state_path: str = DEFAULT_STATE_PATH,
    refresh: bool = False,
    from_wave: bool = False,
) -> dict[str, Any]:
    """Create the ticket worktree, record its brief, set in-progress and return the brief.

    The record is what gate-ticket and land-ticket compare the live issue with. refresh replaces it.
    A closed issue is refused first, before any write, refresh included.
    """
    issue = bong_tracker.ticket_view(config, repo_root, str(ticket))
    closed = _closed_reason(issue, ticket)
    if closed:
        return {"status": "fail", "ticket": ticket, "parent": parent, "reason": closed}
    wrong = _wrong_parent_reason(issue, parent)
    if wrong:
        return {"status": "fail", "ticket": ticket, "parent": parent, "reason": wrong}
    labels = bong_tracker._extract_labels(issue)
    states = labels.intersection(bong_tracker.TICKET_STATE_LABELS)
    if len(states) != 1 or "needs-triage" in labels:
        return {"status": "fail", "ticket": ticket, "parent": parent, "reason": "ticket needs exactly one workflow state and no needs-triage label"}
    touches = bong_tracker._extract_touches_from_issue(issue)
    refusal = _start_refusal(next(iter(states)), touches)
    if refusal:
        return {"status": "fail", "ticket": ticket, "parent": parent, "reason": refusal}
    parsed = load_rules(repo_root)
    if parsed["errors"]:
        return {"status": "fail", "ticket": ticket, "parent": parent, "reason": _first_rules_error(parsed)}
    applied = _applying_must(parsed, touches)
    live = _issue_brief(issue, config)
    recorded = _brief_record(state_path, repo_root, ticket)
    if not refresh and recorded is not None and _brief_changed(recorded, live):
        return {"status": "fail", "ticket": ticket, "parent": parent, "stage": "ticket-changed", "reason": _brief_change_reason(parent, ticket)}
    depth_error = _review_depth_error(live)
    if depth_error:
        return {"status": "fail", "ticket": ticket, "parent": parent, "stage": "review-depth", "reason": depth_error}
    approved = label_lenses(bong_tracker._extract_labels(issue))
    lowering = _depth_lowering(state_path, repo_root, parent, ticket, live, approved, refresh)
    if lowering is not None:
        return lowering
    escalation = _human_decision_refusal(config, state_path, repo_root, ticket, "a worker starts", "start-ticket")
    if escalation is not None:
        return {**escalation, "parent": parent}

    refusal = _claim_start(config, repo_root, issue, ticket, from_wave)
    if refusal:
        return {"status": "fail", "ticket": ticket, "parent": parent, "reason": refusal}

    recovery = f"reservation retained; rerun start-ticket or release-ticket {ticket} --to blocked"
    try:
        bong_worktree.prepare_spec(str(parent), None, config_path, repo_root)
        wt = bong_worktree.create_ticket_worktree(str(parent), str(ticket), repo_root)
    except bong_worktree.WorktreeError as err:
        return {"status": err.status, "ticket": ticket, "parent": parent, "error": f"{err}; {recovery}"}
    except (RuntimeError, ValueError, OSError) as err:
        return {"status": "fail", "ticket": ticket, "parent": parent, "reason": f"{_one_line(err)}; {recovery}"}
    base = {
        "ticket": ticket,
        "parent": parent,
        "title": issue.get("title", ""),
        "worktree_path": wt["worktree_path"],
        "branch": wt["branch"],
    }
    body, verification = live["body"], live["verification"]
    _record_brief(state_path, repo_root, ticket, live, refresh)
    # A lowering the user approved: drop the labels of the lenses it removed, so the tracker records the depth now
    # approved and a fresh clone, which has no recorded decision, does not refuse it again.
    lowered = [lens_label(lens) for lens in approved if lens not in _review_lenses(live)]
    try:
        if lowered:
            bong_tracker.ticket_label(config, repo_root, str(ticket), [], lowered)
        bong_tracker.ticket_state(config, repo_root, str(ticket), "in-progress")
    except (RuntimeError, ValueError, OSError) as exc:
        return {"status": "fail", "stage": "label", "error": f"{_one_line(exc)}; {recovery}", **base}

    handoff = worker_handoff_path(repo_root, ticket)
    handoff.parent.mkdir(parents=True, exist_ok=True)
    lessons, lesson_warnings = _brief_lessons(repo_root, parent, touches)
    out = {
        "status": "ok",
        **base,
        "touches": touches,
        "verification": verification,
        "acceptance_criteria": parse_acceptance_criteria(body),
        "body": body,
        "handoff_path": str(handoff.resolve()),
        "rules": [{"id": rule["id"], "text": rule["text"]} for rule in applied],
        "learnings": lessons,
        **_depth_fields(live),
    }
    if lesson_warnings:
        out["learnings_warnings"] = lesson_warnings
    if refresh:
        _, path = _claim_paths(repo_root)
        claims = _read_claims(path)
        claims[str(ticket)] = {"touches": touches}
        save_json_atomic(path, claims)
    return out


def _failed_results(record: dict[str, Any]) -> list[dict[str, Any]]:
    return [
        {"name": result["name"], "exit": result["exit"], "tail": result["tail"]}
        for result in record["results"]
        if result["exit"] != 0
    ]


def _checks_reason(record: dict[str, Any], failed: list[dict[str, Any]], no_run_reason: str) -> str:
    if failed:
        return "failed check(s): " + ", ".join(result["name"] for result in failed)
    if not record["results"]:
        return no_run_reason
    return str(record.get("reason", "checks did not pass"))


def _gate_fail(
    config: dict[str, Any],
    repo_root: Path,
    state_path: str,
    ticket: int,
    stage: str,
    reason: str,
    **extra: Any,
) -> dict[str, Any]:
    """Record the failure (the label stays in-progress) and return the fail object with the escalation flags."""
    text = _one_line(reason)
    failure = bong_herdr.record_failure(
        config, str(ticket), f"{stage}: {text}", state_path=state_path, repo_root=repo_root
    )
    return {"status": "fail", "ticket": ticket, "stage": stage, "reason": text, **extra, "failure": failure}


def _dirty(wt: Path) -> bool:
    return bool(run_cmd(["git", "status", "--porcelain"], cwd=wt).stdout.strip())


def _mark_checks_dirty(repo_root: Path, ticket: int) -> None:
    """Set dirty: true in the ticket's checks evidence, so a pass that changed the worktree is never landable."""
    path = checks_evidence_path(repo_root, ticket)
    try:
        record = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return
    if isinstance(record, dict):
        record["dirty"] = True
        save_json_atomic(path, record)


def _worktree_position(wt: Path) -> tuple[str, str]:
    """HEAD commit of a worktree and the branch it is on ('' when HEAD is detached)."""
    head = run_cmd(["git", "rev-parse", "HEAD"], cwd=wt).stdout.strip()
    name = run_cmd(["git", "rev-parse", "--abbrev-ref", "HEAD"], cwd=wt).stdout.strip()
    return head, "" if name == "HEAD" else name


def _worktree_not_on_ticket_reason(wt: Path, t_br: str, wt_head: str, wt_branch: str, branch_head: str) -> str:
    where = f"branch {wt_branch}" if wt_branch else "a detached HEAD"
    return (
        f"ticket worktree {wt} is at {wt_head[:12]} on {where}, not at the head of {t_br} "
        f"({branch_head[:12]}); check out {t_br} there, then rerun gate-ticket"
    )


def _gate_state_problem(issue: dict[str, Any], ticket: int) -> str:
    labels = bong_tracker._extract_labels(issue)
    states = labels.intersection(bong_tracker.TICKET_STATE_LABELS)
    if bong_tracker._issue_state(issue) == "closed" or states not in ({"in-progress"}, {"in-review"}) or "needs-triage" in labels:
        return f"ticket #{ticket} must be open and in-progress or in-review alone, without needs-triage"
    return ""


def gate_ticket(
    config: dict[str, Any],
    repo_root: Path,
    parent: int,
    ticket: int,
    config_path: str,
    state_path: str,
) -> dict[str, Any]:
    """Verify Touches, require a commit, run the checks and the issue's Verification; pass sets in-review."""
    issue = bong_tracker.ticket_view(config, repo_root, str(ticket))
    wrong = _wrong_parent_reason(issue, parent)
    if wrong:
        return {"status": "fail", "ticket": ticket, "stage": "wrong-parent", "reason": wrong}
    state_problem = _gate_state_problem(issue, ticket)
    if state_problem:
        return {"status": "fail", "ticket": ticket, "stage": "state", "reason": state_problem}
    if not _blockers_closed(issue, {}, config, repo_root):
        return {"status": "fail", "ticket": ticket, "stage": "state", "reason": "ticket has open or unresolved blockers"}
    # Past the human-escalation point no further attempt is made until the user decides, so a gate run here means
    # a worker went on without the decision. Refused before any check runs, and no failure is recorded: that would
    # change the escalation revision the user is asked about.
    escalation = _human_decision_refusal(
        config, state_path, repo_root, ticket, "another attempt is gated", "gate-ticket"
    )
    if escalation is not None:
        return escalation
    live = _issue_brief(issue, config)
    touches, verification = live["touches"], live["verification"]
    wt = bong_worktree._ticket_worktree(repo_root, ticket)
    ctx = {"config": config, "repo_root": repo_root, "state_path": state_path, "ticket": ticket}

    started_brief = _brief_record(state_path, repo_root, ticket)
    if started_brief is not None and _brief_changed(started_brief, live):
        return {
            "status": "fail",
            "ticket": ticket,
            "stage": "ticket-changed",
            "reason": _brief_change_reason(parent, ticket),
            "changed_fields": [key for key, value in started_brief.items() if live.get(key) != value],
            "recorded": {"touches": started_brief.get("touches"), "verification": started_brief.get("verification")},
            "current": {"touches": touches, "verification": verification},
        }
    depth_error = _review_depth_error(live)
    if depth_error:
        return {"status": "fail", "ticket": ticket, "stage": "review-depth", "reason": depth_error}
    if not wt.is_dir():
        reason = f"ticket worktree {wt} does not exist; run start-ticket first"
        return {"status": "fail", "ticket": ticket, "stage": "worktree", "reason": _one_line(reason)}
    t_br = bong_worktree._ticket_branch(ticket)
    branch_head = _head_or_none(repo_root, ticket)
    if branch_head is None:
        reason = f"ticket branch {t_br} does not exist; the worktree {wt} cannot be checked against it"
        return {"status": "fail", "ticket": ticket, "stage": "worktree", "reason": _one_line(reason)}
    wt_head, wt_branch = _worktree_position(wt)
    if wt_head != branch_head:
        reason = _worktree_not_on_ticket_reason(wt, t_br, wt_head, wt_branch, branch_head)
        return {"status": "fail", "ticket": ticket, "stage": "worktree", "reason": _one_line(reason)}
    if not touches:
        return {
            "status": "fail",
            "ticket": ticket,
            "stage": "touches",
            "reason": "the issue has no Touches",
            "violations": [],
            "protected_violations": [],
        }
    parsed = load_rules(repo_root)
    if parsed["errors"]:
        return {"status": "fail", "ticket": ticket, "stage": "rules", "reason": _one_line(_first_rules_error(parsed))}
    applied = _applying_must(parsed, touches)
    try:
        bong_worktree.verify_touches(parent, ticket, touches, repo_root)
    except bong_worktree.WorktreeError as err:
        return _gate_fail(
            **ctx,
            stage="touches",
            reason=str(err),
            violations=err.fields["violations"],
            protected_violations=err.fields["protected_violations"],
        )
    if _dirty(wt):
        return _gate_fail(
            **ctx,
            stage="uncommitted",
            reason="ticket worktree has uncommitted changes; commit them, then rerun gate-ticket",
        )

    if _rev_count(repo_root, bong_worktree._spec_branch(parent), bong_worktree._ticket_branch(ticket)) == 0:
        if _landed_in_spec(repo_root, ticket, parent):
            reason = f"ticket #{ticket} is already merged into bong/spec-{parent}; close it with close-wave"
            return {"status": "fail", "ticket": ticket, "stage": "landed", "reason": reason}
        reason = "ticket branch has no commits; nothing to review"
        return _gate_fail(**ctx, stage="no-commits", reason=reason)

    fields = _gate_fields(ticket, live, applied, repo_root)
    record = bong_worktree.run_checks(
        parent,
        ticket,
        repo_root,
        config_path=config_path,
        extra_cmds=[verification] if verification else None,
        named_cmds=_rule_check_cmds(applied),
        exclude=list(END_ONLY_CHECKS),
        gate=True,
        record_fields=fields,
    )
    if record["status"] != "pass":
        failed = _failed_results(record)
        reason = _checks_reason(record, failed, GATE_NO_RUN_REASON)
        if not failed and not record["results"]:
            return {
                "status": "fail",
                "ticket": ticket,
                "stage": "checks",
                "reason": _one_line(reason),
                "failed": failed,
                "failed_rules": [],
            }
        return _gate_fail(
            **ctx,
            stage="checks",
            reason=reason,
            failed=failed,
            failed_rules=_failed_rule_ids(failed),
        )

    if _dirty(wt):
        _mark_checks_dirty(repo_root, ticket)
        reason = f"a check changed files in the worktree {wt}; commit or discard them, then rerun gate-ticket"
        return _gate_fail(**ctx, stage="uncommitted", reason=reason)

    try:
        latest = bong_tracker.ticket_view(config, repo_root, str(ticket))
    except (RuntimeError, ValueError, OSError) as exc:
        return {"status": "fail", "ticket": ticket, "stage": "state", "reason": _one_line(exc)}
    state_problem = _gate_state_problem(latest, ticket)
    if state_problem:
        return {"status": "fail", "ticket": ticket, "stage": "state", "reason": state_problem}
    if bong_tracker._extract_parent_from_issue(latest) != bong_tracker._extract_parent_from_issue(issue) or _issue_brief(latest, config) != live:
        return {"status": "fail", "ticket": ticket, "stage": "ticket-changed", "reason": "ticket changed during checks; rerun gate-ticket"}
    if not _blockers_closed(latest, {}, config, repo_root):
        return {"status": "fail", "ticket": ticket, "stage": "state", "reason": "ticket has open or unresolved blockers"}
    escalation = _human_decision_refusal(config, state_path, repo_root, ticket, "another attempt is gated", "gate-ticket")
    if escalation is not None:
        return escalation
    if started_brief is not None and live.keys() - started_brief.keys():
        _record_brief(state_path, repo_root, ticket, live, refresh=False)
    try:
        bong_tracker.ticket_state(config, repo_root, str(ticket), "in-review")
    except (RuntimeError, ValueError, OSError) as exc:
        return {
            "status": "fail",
            "ticket": ticket,
            "stage": "label",
            "error": _one_line(exc),
            "head_sha": record["head_sha"],
        }
    return {
        "status": "pass",
        "ticket": ticket,
        "head_sha": record["head_sha"],
        "evidence_path": record["evidence_path"],
        "review_path": str(review_evidence_path(repo_root, ticket)),
        "review_rules": fields["rules"],
        "review_context": fields["review_context"],
        **_depth_fields(live),
    }


def land_ticket(
    config: dict[str, Any],
    repo_root: Path,
    parent: int,
    ticket: int,
    config_path: str,
    state_path: str = DEFAULT_STATE_PATH,
) -> dict[str, Any]:
    """Merge the ticket into the spec worktree when its Touches, evidence and rules are valid at head.

    The merge takes the head the evidence was checked against, so a commit made after that is refused.
    A live issue whose brief differ from the start-ticket record is refused too.
    Never closes.
    """
    parsed = load_rules(repo_root)
    try:
        issue = bong_tracker.ticket_view(config, repo_root, str(ticket))
    except (RuntimeError, ValueError, OSError) as exc:
        reason = f"cannot read ticket #{ticket} for its Touches: {_one_line(exc)}"
        return {"status": "refused", "ticket": ticket, "problems": [reason]}
    wrong = _wrong_parent_reason(issue, parent)
    if wrong:
        return {"status": "refused", "ticket": ticket, "problems": [wrong]}
    # Past the human-escalation point nothing moves the ticket forward until the user decides, so a PASS review
    # of the same commit does not land it either. Refused before the merge, so nothing is merged, labelled or
    # recorded; the shape stays land-ticket's own (refused, problems) with the decision to open.
    escalation = _human_decision_refusal(config, state_path, repo_root, ticket, "it lands", "land-ticket")
    if escalation is not None:
        return {
            "status": "refused",
            "ticket": ticket,
            "stage": escalation["stage"],
            "problems": [escalation["reason"]],
            "decision": escalation["decision"],
        }
    live = _issue_brief(issue, config)
    touches = live["touches"]
    record = _brief_record(state_path, repo_root, ticket)
    if record is not None and _brief_changed(record, live):
        return {"status": "refused", "ticket": ticket, "problems": [_brief_change_reason(parent, ticket)]}
    depth_error = _review_depth_error(live)
    if depth_error:
        return {"status": "refused", "ticket": ticket, "problems": [depth_error]}
    if not touches:
        return {"status": "refused", "ticket": ticket, "problems": ["the issue has no Touches"]}
    try:
        bong_worktree.verify_touches(str(parent), str(ticket), touches, repo_root)
    except bong_worktree.WorktreeError as err:
        return {"status": "refused", "ticket": ticket, "problems": [str(err)]}
    head = ticket_head_sha(repo_root, ticket)
    applied = _applying_must(parsed, touches)
    problems = _checks_input_problems(repo_root, ticket, live, applied) + _ticket_evidence_problems(
        repo_root, ticket, head, parsed, applied, _gate_fields(ticket, live, applied, repo_root)["review_context"],
        _review_lenses(live),
    ) + _new_review_criteria_problems(repo_root, ticket) + _reviewer_dispatch_problems(config, repo_root, ticket)
    if problems:
        return {"status": "refused", "ticket": ticket, "problems": problems}
    # Re-read immediately before merge: evidence does not authorize landing a closed or moved ticket.
    try:
        latest = bong_tracker.ticket_view(config, repo_root, str(ticket))
    except (RuntimeError, ValueError, OSError) as exc:
        return {"status": "refused", "ticket": ticket, "problems": [f"cannot read ticket #{ticket}: {_one_line(exc)}"]}
    if bong_tracker._issue_state(latest) == "closed":
        return {"status": "refused", "ticket": ticket, "problems": [f"ticket #{ticket} is closed"]}
    wrong = _wrong_parent_reason(latest, parent)
    if wrong or bong_tracker._extract_parent_from_issue(latest) != bong_tracker._extract_parent_from_issue(issue):
        return {"status": "refused", "ticket": ticket, "problems": [wrong or "ticket parent changed before landing"]}
    latest_brief = _issue_brief(latest, config)
    if latest_brief != live:
        return {"status": "refused", "ticket": ticket, "problems": ["ticket brief changed before landing; rerun gate-ticket"]}
    if not _blockers_closed(latest, {}, config, repo_root):
        return {"status": "refused", "ticket": ticket, "problems": ["ticket has open or unresolved blockers"]}
    labels = bong_tracker._extract_labels(latest)
    states = labels.intersection(bong_tracker.TICKET_STATE_LABELS)
    if states != {"in-review"} or "needs-triage" in labels:
        state = ", ".join(sorted(states)) or "none"
        return {"status": "refused", "ticket": ticket, "problems": [f"ticket #{ticket} state is {state}; land-ticket needs in-review alone"]}
    try:
        return bong_worktree.merge_ticket(
            str(parent), str(ticket), repo_root, config_path=config_path, expected_head=head
        )
    except bong_worktree.WorktreeError as err:
        return {"status": err.status, "ticket": ticket, "error": str(err), **err.fields}


def _not_closable(
    config: dict[str, Any], repo_root: Path, parent: int, ticket: int, parsed: dict[str, Any], spec_head: str
) -> str:
    """Why close-wave must not close a ticket; '' when it may. spec_head is the commit the spec checks ran on."""
    t_br = bong_worktree._ticket_branch(ticket)
    s_br = bong_worktree._spec_branch(parent)
    if not bong_worktree._branch_exists(repo_root, t_br):
        return f"branch {t_br} does not exist; nothing to verify"
    try:
        issue = bong_tracker.ticket_view(config, repo_root, str(ticket))
    except (RuntimeError, ValueError, OSError) as exc:
        return f"cannot read ticket #{ticket} for its Touches: {_one_line(exc)}"
    wrong = _wrong_parent_reason(issue, parent)
    if wrong:
        return wrong
    if not _is_ancestor(repo_root, t_br, s_br):
        return f"branch {t_br} is not merged into {s_br}"
    head = ticket_head_sha(repo_root, ticket)
    if not _is_ancestor(repo_root, head, spec_head):
        return "merged after the spec checks ran; run close-wave again"
    applied = _applying_must(parsed, bong_tracker._extract_touches_from_issue(issue))
    live = _issue_brief(issue, config)
    return "; ".join(_historical_evidence_problems(repo_root, ticket, head, parsed, applied, live))


def _spec_dirty(spec_wt: Path, after_checks: bool) -> dict[str, Any]:
    """The close-wave refusal for a spec worktree with uncommitted changes, before or after the spec checks."""
    if after_checks:
        reason = (
            f"a spec check changed files in the spec worktree {spec_wt}; commit or discard them there, "
            "and run the check in its verify mode (not one that writes files), then rerun close-wave"
        )
    else:
        reason = f"spec worktree {spec_wt} has uncommitted changes; commit or discard them there, then rerun close-wave"
    return {"status": "fail", "stage": "spec-dirty", "worktree": str(spec_wt), "reason": reason}


def _cleanup_closed(repo_root: Path, parent: int, ticket: int, state_path: str) -> str:
    """Remove the closed ticket's worktree, reset its failures and drop its brief record. Returns '' or the error."""
    error = ""
    try:
        bong_worktree.cleanup_ticket(str(ticket), repo_root, parent_id=str(parent))
    except RuntimeError as exc:
        error = f"closed, but cleanup failed: {_one_line(exc)}"
    bong_herdr.reset_failures(str(ticket), state_path=state_path, repo_root=repo_root)
    _forget_brief(state_path, repo_root, ticket)
    return error


def _lesson_candidate(evidence: Any, ticket: int) -> dict[str, Any] | None:
    """A ticket that failed (a gate failure or a recorded failure such as a BLOCKED review) before it passed.

    blocked_review is true when a recorded reason starts with 'review:', the reason bong-orchestrate records for
    a BLOCKED verdict. None for a ticket with no recorded failure.
    """
    entry = evidence.get(str(ticket)) if isinstance(evidence, dict) else None
    failures = entry.get("failures") if isinstance(entry, dict) else None
    if not isinstance(failures, int) or isinstance(failures, bool) or failures < 1:
        return None
    reasons = entry.get("reasons")
    reasons = [item for item in reasons if isinstance(item, str)] if isinstance(reasons, list) else []
    return {
        "ticket": ticket,
        "failures": failures,
        "blocked_review": any(reason.startswith("review:") for reason in reasons),
        "reasons": reasons,
    }


def _spec_changed_files(repo_root: Path, parent: int, config_path: str) -> list[str]:
    """Files changed on bong/spec-<parent> relative to the configured base branch (or empty if unknown)."""
    spec_br = bong_worktree._spec_branch(parent)
    base = bong_worktree._default_base_branch(repo_root, config_path)
    if not base or base == spec_br:
        return []
    proc = run_cmd(["git", "diff", "--name-only", "-z", f"{base}...{spec_br}"], cwd=repo_root, check=False)
    if proc.returncode != 0:
        return []
    return [p for p in proc.stdout.split("\0") if p]


def _wave_bound_rule_ids(repo_root: Path, tickets: list[int]) -> set[str] | None:
    """Union of rule ids recorded at gate time across tickets; None if any ticket lacks a recorded rules list."""
    bound: set[str] = set()
    for ticket in tickets:
        record = _checks_record_or_none(repo_root, ticket)
        listed = record.get("rules") if record is not None else None
        if not isinstance(listed, list):
            return None
        bound.update(str(rid) for rid in listed)
    return bound


def _spec_rule_check_cmds(
    repo_root: Path, parent: int, tickets: list[int], parsed: dict[str, Any], config_path: str
) -> list[tuple[str, str]]:
    """Applying must rule check commands for the merged spec branch, scoped to rules in force for the wave."""
    must_rules = [rule for rule in parsed["rules"] if rule["level"] == "must" and rule["check"]]
    if not must_rules:
        return []
    changed = _spec_changed_files(repo_root, parent, config_path)
    applying = applying_rules(must_rules, changed)
    bound_ids = _wave_bound_rule_ids(repo_root, tickets)
    if bound_ids is not None:
        applying = [rule for rule in applying if rule["id"] in bound_ids]
    return _rule_check_cmds(applying)


def close_wave(
    config: dict[str, Any],
    repo_root: Path,
    parent: int,
    tickets: list[int],
    config_path: str,
    state_path: str,
    extra_cmds: list[str] | None = None,
) -> dict[str, Any]:
    """Run the spec checks once; on pass close each merged ticket with valid evidence, clean up and reset."""
    parsed = load_rules(repo_root)
    if parsed["errors"]:
        return {"status": "fail", "stage": "rules", "reason": _first_rules_error(parsed)}
    spec_wt = bong_worktree._ensure_spec_worktree(repo_root, str(parent), config_path)
    if _dirty(spec_wt):
        return _spec_dirty(spec_wt, after_checks=False)
    spec = bong_worktree.run_checks(
        parent,
        None,
        repo_root,
        config_path=config_path,
        spec=True,
        exclude=list(END_ONLY_CHECKS),
        named_cmds=_spec_rule_check_cmds(repo_root, parent, tickets, parsed, config_path),
        extra_cmds=extra_cmds,
    )
    if spec["dirty"]:
        return _spec_dirty(spec_wt, after_checks=True)
    if spec["status"] != "pass":
        failed = _failed_results(spec)
        reason = _checks_reason(spec, failed, CLOSE_NO_RUN_REASON)
        return {"status": "fail", "stage": "spec-checks", "failed": failed, "reason": reason}
    if _dirty(spec_wt):
        return _spec_dirty(spec_wt, after_checks=True)

    closed: list[int] = []
    skipped: list[dict[str, Any]] = []
    close_errors: list[dict[str, Any]] = []
    candidates: list[dict[str, Any]] = []
    # Read before the loop: closing a ticket resets its failures and drops its lesson evidence.
    evidence = load_state(state_path, repo_root).get(bong_herdr.LESSON_EVIDENCE_KEY)
    comment_tail = f"spec checks pass at {spec['head_sha'][:12]}."
    for ticket in tickets:
        reason = _not_closable(config, repo_root, parent, ticket, parsed, spec["head_sha"])
        if reason:
            skipped.append({"ticket": ticket, "reason": reason})
            continue
        comment = f"Closed by close-wave: ticket head {ticket_head_sha(repo_root, ticket)[:12]}, {comment_tail}"
        try:
            close_result = bong_tracker.ticket_close(
                config, repo_root, str(ticket), True, comment_text=comment, parent=parent, config_path=config_path
            )
        except (RuntimeError, ValueError, OSError) as exc:
            close_errors.append({"ticket": ticket, "error": f"close failed: {_one_line(exc)}"})
            continue
        closed.append(ticket)
        candidate = _lesson_candidate(evidence, ticket)
        if candidate is not None:
            candidates.append(candidate)
        if close_result.get("labels") == "failed":
            label_error = _one_line(close_result.get("labels_error", ""))
            fix = f"remove them with: python3 .bong/scripts/bong_tracker.py ticket-label {ticket} --remove in-review"
            close_errors.append(
                {"ticket": ticket, "error": f"closed, but its state labels were not removed: {label_error}; {fix}"}
            )
        cleanup_error = _cleanup_closed(repo_root, parent, ticket, state_path)
        if cleanup_error:
            close_errors.append({"ticket": ticket, "error": cleanup_error})

    status = "ok" if not skipped and not close_errors else "partial"
    return {
        "status": status,
        "closed": closed,
        "skipped": skipped,
        "close_errors": close_errors,
        "spec_checks": "pass",
        "lesson_candidates": candidates,
    }


# ticket-state sets these only on a ticket already cleared for a worker, so their label alone shows that.
IN_FLIGHT_RELEASE_STATES = frozenset({"in-progress", "in-review"})


def release_ticket(
    config: dict[str, Any], repo_root: Path, ticket: int, to: str, reason: str | None,
    state_path: str = DEFAULT_STATE_PATH,
) -> dict[str, Any]:
    lock, path = _claim_paths(repo_root)
    with bong_common.operation_lock(lock):
        result = _release_ticket_locked(config, repo_root, ticket, to, reason, state_path)
        if result.get("status") == "ok":
            claims = _read_claims(path)
            claims.pop(str(ticket), None)
            save_json_atomic(path, claims)
        return result


def _release_ticket_locked(
    config: dict[str, Any],
    repo_root: Path,
    ticket: int,
    to: str,
    reason: str | None,
    state_path: str = DEFAULT_STATE_PATH,
) -> dict[str, Any]:
    """Move a stuck ticket to ready-for-agent or blocked. The worktree and branch stay.

    An in-progress or in-review ticket, or a blocked one that start-ticket started (a recorded brief), goes back to
    ready-for-agent on the user's Release choice or the resume release action without a ready-<T> decision. Any
    other ticket needs that decision, as ticket-state ready-for-agent does: anyone can set blocked, so a blocked
    label alone does not show that the ticket was ever cleared for a worker.
    """
    approved = False
    if to == bong_tracker.READY_STATE:
        state = _workflow_state(bong_tracker._extract_labels(bong_tracker.ticket_view(config, repo_root, str(ticket))))
        started = _brief_record(state_path, repo_root, ticket) is not None
        approved = state in IN_FLIGHT_RELEASE_STATES or (state == "blocked" and started)
    try:
        bong_tracker.ticket_state(config, repo_root, str(ticket), to, state_path=state_path, approved=approved)
    except bong_tracker.DecisionRequiredError as exc:
        return {"status": "refused", "ticket": ticket, "problems": exc.problems, "decision": exc.decision}
    if reason:
        bong_tracker.ticket_comment(config, repo_root, str(ticket), reason)
    return {"status": "ok", "ticket": ticket, "state": to}


def _public_rule(rule: dict[str, Any]) -> dict[str, Any]:
    return {key: rule[key] for key in ("id", "level", "text", "applies", "check")}


def rules_listing(repo_root: Path, touches: list[str] | None, lint: bool) -> dict[str, Any]:
    """The rules of docs/rules.md, only those that apply to touches when given; lint reports errors instead."""
    parsed = load_rules(repo_root)
    if lint:
        status = "fail" if parsed["errors"] else "ok"
        return {
            "status": status,
            "count": len(parsed["rules"]),
            "errors": parsed["errors"],
            "warnings": parsed["warnings"],
        }
    listed = parsed["rules"] if touches is None else applying_rules(parsed["rules"], touches)
    return {"count": len(listed), "rules": [_public_rule(rule) for rule in listed]}


def _lesson_error(path: str, line: int, code: str, message: str) -> dict[str, Any]:
    return {"file": path, **_error(line, code, message)}


def _lesson_title_key(title: str) -> str:
    """The slug a title reduces to; two lessons with the same key are the same lesson written twice."""
    return "-".join(re.findall(r"[a-z0-9]+", title.lower()))


def _lesson_field_errors(path: str, fields: dict[str, tuple[int, str]]) -> list[dict[str, Any]]:
    found: list[dict[str, Any]] = []
    for name in LESSON_REQUIRED_FIELDS:
        if name not in fields:
            found.append(_lesson_error(path, 1, "missing-field", f"no '- {name}: ...' line"))
    if "applies" in fields:
        line, value = fields["applies"]
        globs = _globs(value)
        if not globs:
            found.append(_lesson_error(path, line, "bad-applies", "applies names no glob"))
        for glob in globs:
            if matches_no_path(glob):
                found.append(_lesson_error(path, line, "bad-applies", f"applies glob {glob!r} matches no path"))
    if "status" in fields and fields["status"][1] not in LESSON_STATUSES:
        line, value = fields["status"]
        found.append(_lesson_error(path, line, "bad-status", f"status {value!r} must be active or stale"))
    if "updated" in fields:
        line, value = fields["updated"]
        try:
            valid = bool(_LESSON_DATE_RE.fullmatch(value)) and bool(datetime.date.fromisoformat(value))
        except ValueError:
            valid = False
        if not valid:
            found.append(_lesson_error(path, line, "bad-updated", f"updated {value!r} must be a date YYYY-MM-DD"))
    if "retire when" in fields and not fields["retire when"][1]:
        found.append(_lesson_error(path, fields["retire when"][0], "bad-field", "retire when is empty"))
    return found


def parse_lesson(slug: str, text: str, path: str) -> dict[str, Any]:
    """One lesson file: '# title', '- key: value' fields, then the four '## ' sections. HTML comments are ignored.

    Returns {"lesson": dict or None, "errors": [...]}; a file with any error gives no lesson.
    """
    errors: list[dict[str, Any]] = []
    size = len(text.encode("utf-8"))
    if size > LESSON_BYTE_LIMIT:
        errors.append(_lesson_error(path, 1, "too-large", f"{size} bytes; the limit is {LESSON_BYTE_LIMIT}"))
    if not _LESSON_SLUG_RE.fullmatch(slug):
        errors.append(_lesson_error(path, 1, "bad-slug", f"file name {slug!r} must be lower-case words joined by -"))
    title = ""
    fields: dict[str, tuple[int, str]] = {}
    sections: dict[str, list[str]] = {}
    current: str | None = None
    for line_no, line in enumerate(_visible_lines(text), start=1):
        stripped = line.strip()
        if not title:
            if not stripped:
                continue
            if not stripped.startswith("# ") or not stripped[2:].strip():
                errors.append(_lesson_error(path, line_no, "missing-title", "the first line must be '# <title>'"))
                return {"lesson": None, "errors": errors}
            title = stripped[2:].strip()
            continue
        if stripped.startswith("## "):
            current = stripped[3:].strip().lower()
            if current not in LESSON_SECTIONS:
                errors.append(_lesson_error(path, line_no, "unknown-section", f"unknown section {stripped[3:]!r}"))
            elif current in sections:
                errors.append(_lesson_error(path, line_no, "duplicate-section", f"section {stripped[3:]!r} repeats"))
            sections.setdefault(current, [])
            continue
        if current is not None:
            if stripped:
                sections[current].append(stripped)
            continue
        if not stripped:
            continue
        match = _LESSON_FIELD_RE.match(stripped)
        name = match.group(1).lower() if match else ""
        if name not in LESSON_FIELDS:
            errors.append(_lesson_error(path, line_no, "bad-field", f"expected '- <field>: <value>': {stripped}"))
        elif name in fields:
            errors.append(_lesson_error(path, line_no, "bad-field", f"field {name!r} repeats"))
        else:
            fields[name] = (line_no, match.group(2).strip())
    if not title:
        errors.append(_lesson_error(path, 1, "missing-title", "the file is empty"))
        return {"lesson": None, "errors": errors}
    errors.extend(_lesson_field_errors(path, fields))
    for name in LESSON_SECTIONS:
        if not sections.get(name):
            message = f"section '## {name.capitalize()}' is missing or empty"
            errors.append(_lesson_error(path, 1, "missing-section", message))
    if errors:
        errors.sort(key=lambda item: item["line"])
        return {"lesson": None, "errors": errors}
    lesson = {
        "slug": slug,
        "title": title,
        "path": path,
        "applies": _globs(fields["applies"][1]),
        "status": fields["status"][1],
        "updated": fields["updated"][1],
        "retire_when": fields.get("retire when", (0, ""))[1],
        **{name.replace(" ", "_"): " ".join(sections[name]) for name in LESSON_SECTIONS},
    }
    return {"lesson": lesson, "errors": []}


def _checkout_lesson_files(repo_root: Path) -> dict[str, tuple[str, str]]:
    """slug -> (path, text) for each docs/learnings/*.md in the main checkout's working tree."""
    folder = repo_root / LEARNINGS_RELDIR
    if not folder.is_dir():
        return {}
    return {
        path.stem: (f"{LEARNINGS_RELDIR}/{path.name}", path.read_text(encoding="utf-8", errors="replace"))
        for path in sorted(folder.glob("*.md"))
        if path.is_file()
    }


def _branch_lesson_files(repo_root: Path, branch: str) -> dict[str, tuple[str, str]] | None:
    """slug -> (branch:path, text) for each docs/learnings/*.md committed on branch; None when the branch is absent.

    ls-tree on refs/heads/<branch> doubles as the branch check, so a tag or remote ref of that name never counts.
    """
    ref = f"refs/heads/{branch}"
    listing = run_cmd(["git", "ls-tree", "-z", ref, "--", f"{LEARNINGS_RELDIR}/"], cwd=repo_root, check=False)
    if listing.returncode != 0:
        return None
    found: dict[str, tuple[str, str]] = {}
    for item in listing.stdout.split("\0"):
        meta, _, rel = item.partition("\t")
        if meta.split(" ")[1:2] != ["blob"] or not rel.endswith(".md"):
            continue
        # Bytes, decoded like a checkout file, so one file in another encoding does not hide the other lessons.
        shown = subprocess.run(["git", "show", f"{ref}:{rel}"], cwd=repo_root, capture_output=True, check=False)
        if shown.returncode == 0:
            found[Path(rel).stem] = (f"{branch}:{rel}", shown.stdout.decode("utf-8", errors="replace"))
    return found


def load_lessons(repo_root: Path, parent: int | None) -> dict[str, Any]:
    """Every lesson visible to a ticket of spec parent, with the format errors found.

    Lessons come from the main checkout's docs/learnings/ (lessons of merged specs) and, with a parent whose
    branch exists, from docs/learnings/ committed on bong/spec-<parent>, where the Orchestrator writes them
    during the spec. The spec branch copy of a slug wins. A file with an error gives no lesson.
    """
    files = _checkout_lesson_files(repo_root)
    sources = [LEARNINGS_RELDIR]
    if parent is not None:
        branch = bong_worktree._spec_branch(parent)
        committed = _branch_lesson_files(repo_root, branch)
        if committed is not None:
            files.update(committed)
            sources.append(f"{branch}:{LEARNINGS_RELDIR}")
    lessons: list[dict[str, Any]] = []
    errors: list[dict[str, Any]] = []
    first_by_key: dict[str, str] = {}
    for slug in sorted(files):
        path, text = files[slug]
        parsed = parse_lesson(slug, text, path)
        errors.extend(parsed["errors"])
        lesson = parsed["lesson"]
        if lesson is None:
            continue
        key = _lesson_title_key(lesson["title"])
        if key in first_by_key:
            message = f"same title slug {key!r} as {first_by_key[key]}; update that lesson instead"
            errors.append(_lesson_error(path, 1, "duplicate-slug", message))
            continue
        first_by_key[key] = path
        lessons.append(lesson)
    return {"lessons": lessons, "errors": errors, "sources": sources}


def _lesson_order(lesson: dict[str, Any]) -> tuple[int, int, str]:
    """Active before stale, then the most recently updated, then by slug."""
    updated = datetime.date.fromisoformat(lesson["updated"]).toordinal()
    return (0 if lesson["status"] == "active" else 1, -updated, lesson["slug"])


def matching_lessons(lessons: list[dict[str, Any]], touches: list[str] | None) -> list[dict[str, Any]]:
    """The lessons whose applies globs overlap the Touches (all when touches is None), in _lesson_order."""
    listed = [lesson for lesson in lessons if touches is None or _rule_globs_cover(lesson["applies"], touches)]
    return sorted(listed, key=_lesson_order)


def _error_line(item: dict[str, Any]) -> str:
    return f"{item['file']} line {item['line']}: {item['message']}"


def _brief_lessons(repo_root: Path, parent: int, touches: list[str]) -> tuple[list[dict[str, Any]], list[str]]:
    """Up to LESSON_BRIEF_LIMIT active lessons for the worker brief, and a warning per unreadable lesson file.

    Lessons are advice: they never fail start-ticket and are not part of the recorded brief or review context.
    """
    try:
        loaded = load_lessons(repo_root, parent)
    except (OSError, RuntimeError, ValueError) as exc:
        return [], [f"lessons not read: {_one_line(exc)}"]
    active = [lesson for lesson in loaded["lessons"] if lesson["status"] == "active"]
    chosen = matching_lessons(active, touches)[:LESSON_BRIEF_LIMIT]
    brief = [{key: value for key, value in lesson.items() if key != "status"} for lesson in chosen]
    seen: set[str] = set()
    warnings: list[str] = []
    for item in loaded["errors"]:
        if item["file"] not in seen:
            seen.add(item["file"])
            warnings.append(f"skipped lesson {_error_line(item)}")
    return brief, warnings


def learnings_listing(repo_root: Path, parent: int | None, touches: list[str] | None, lint: bool) -> dict[str, Any]:
    """The lessons of docs/learnings/ (and bong/spec-<parent>), only those that overlap touches when given."""
    loaded = load_lessons(repo_root, parent)
    if lint:
        status = "fail" if loaded["errors"] else "ok"
        return {
            "status": status,
            "count": len(loaded["lessons"]),
            "sources": loaded["sources"],
            "errors": loaded["errors"],
            "warnings": [],
        }
    listed = matching_lessons(loaded["lessons"], touches)
    out: dict[str, Any] = {"count": len(listed), "sources": loaded["sources"], "learnings": listed}
    if loaded["errors"]:
        out["warnings"] = [f"skipped lesson {_error_line(item)}" for item in loaded["errors"]]
    return out


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="bong-skills composite workflow commands")
    add_common_args(parser)
    parser.add_argument("--config", default=DEFAULT_CONFIG_PATH, help="Path to .bong/config.json")
    parser.add_argument("--state", default=DEFAULT_STATE_PATH, help="Path to .bong/state.json")
    sub = parser.add_subparsers(dest="command", required=True)

    p_pre = sub.add_parser(
        "preflight", help="Check scripts version, external tools, config, remote, tracker auth and Herdr"
    )
    p_pre.add_argument("--need", type=int, required=True, help="Scripts version the calling skill needs")

    p_res = sub.add_parser("resume", help="One suggested action per open child ticket of a parent")
    p_res.add_argument("--parent", required=True, help="Parent spec issue number")

    p_dec_open = sub.add_parser("decision-open", help="Record the exact question for a revision of a human decision")
    p_dec_answer = sub.add_parser("decision-answer", help="Record an explicit human answer for the current revision")
    for p_decision in (p_dec_open, p_dec_answer):
        p_decision.add_argument("parent", help="Parent spec issue number")
        p_decision.add_argument("key", help="Stable decision key within the spec")
        p_decision.add_argument("revision", help="Fingerprint of the inputs to the decision")
    p_dec_open.add_argument("--question", required=True, help="Exact question shown to the human")
    p_dec_open.add_argument("--replaces", help="Current decision ID being replaced")
    p_dec_answer.add_argument("--id", required=True, help="Decision ID shown with the question")
    p_dec_answer.add_argument("--answer", required=True, choices=("approve", "reject"), help="Explicit human answer")

    for name, help_text in (
        ("start-ticket", "Create the ticket worktree, set in-progress and return the worker brief"),
        ("gate-ticket", "Check Touches, a clean commit and the checks; pass sets in-review"),
        ("land-ticket", "Merge a ticket with valid evidence into the spec worktree (never closes)"),
    ):
        p_ticket = sub.add_parser(name, help=help_text)
        p_ticket.add_argument("parent", help="Parent spec issue number")
        p_ticket.add_argument("ticket", help="Child ticket issue number")
        if name == "start-ticket":
            start_mode = p_ticket.add_mutually_exclusive_group()
            start_mode.add_argument("--from-wave", action="store_true", help="Claim a ready wave ticket for a new worker")
            start_mode.add_argument(
                "--refresh",
                action="store_true",
                help=(
                    "Replace the recorded brief with the issue's current one; lowering the review depth "
                    "needs the user's approval (decision review-depth-<ticket>)"
                ),
            )

    p_close = sub.add_parser("close-wave", help="Run the spec checks, then close the merged tickets")
    p_close.add_argument("parent", help="Parent spec issue number")
    p_close.add_argument("tickets", nargs="+", help="Child ticket issue numbers of the wave")
    p_close.add_argument(
        "--cmd", action="append", default=None, metavar="COMMAND",
        help="Extra command run with the spec checks (repeatable)",
    )

    p_rel = sub.add_parser("release-ticket", help="Move a stuck ticket to ready-for-agent or blocked")
    p_rel.add_argument("ticket", help="Child ticket issue number")
    p_rel.add_argument("--to", required=True, choices=["ready-for-agent", "blocked"])
    p_rel.add_argument("--reason", default=None, help="Comment to post on the ticket")

    p_rules = sub.add_parser("rules", help="List the project rules in docs/rules.md, or lint them")
    p_rules.add_argument(
        "--touches", nargs="+", default=None, metavar="PATTERN", help="Only the rules that apply to these Touches"
    )
    p_rules.add_argument("--lint", action="store_true", help="Report rule errors and warnings; fails on any error")

    p_learn = sub.add_parser("learnings", help="List the lessons in docs/learnings/, or lint them")
    p_learn.add_argument(
        "--touches", nargs="+", default=None, metavar="PATTERN", help="Only the lessons whose applies globs overlap"
    )
    p_learn.add_argument("--parent", default=None, help="Also read the lessons committed on bong/spec-<parent>")
    p_learn.add_argument("--lint", action="store_true", help="Report lesson format errors; fails on any error")
    return parser


def _run(args: argparse.Namespace, repo_root: Path) -> dict[str, Any]:
    if args.command == "preflight":
        return preflight(args.need, args.config, repo_root)
    if args.command == "rules":
        return rules_listing(repo_root, args.touches, args.lint)
    if args.command == "learnings":
        parent = None if args.parent is None else _num(args.parent)
        return learnings_listing(repo_root, parent, args.touches, args.lint)
    if args.command == "decision-open":
        return decision_open(repo_root, args.state, _num(args.parent), args.key, args.revision, args.question, args.replaces)
    if args.command == "decision-answer":
        return decision_answer(repo_root, args.state, _num(args.parent), args.key, args.revision, args.id, args.answer)
    config = _load_valid_config(args.config, repo_root)
    if args.command == "release-ticket":
        return release_ticket(config, repo_root, _num(args.ticket), args.to, args.reason, args.state)
    parent = _num(args.parent)
    if args.command == "resume":
        return resume(config, repo_root, parent, args.state)
    if args.command == "close-wave":
        tickets = [_num(item) for item in args.tickets]
        return close_wave(config, repo_root, parent, tickets, args.config, args.state, extra_cmds=args.cmd)
    ticket = _num(args.ticket)
    if args.command == "start-ticket":
        return start_ticket(
            config, repo_root, parent, ticket, args.config, state_path=args.state, refresh=args.refresh,
            from_wave=args.from_wave,
        )
    if args.command == "gate-ticket":
        return gate_ticket(config, repo_root, parent, ticket, args.config, args.state)
    return land_ticket(config, repo_root, parent, ticket, args.config, state_path=args.state)


def _exit_code(out: dict[str, Any]) -> int:
    """The one place that maps a result to an exit code: only ok, pass and merged succeed."""
    return 0 if out.get("status", "ok") in OK_STATUSES else 1


def _error_payload(exc: Exception) -> dict[str, Any]:
    payload: dict[str, Any] = {"error": str(exc)}
    if isinstance(exc, bong_worktree.WorktreeError):
        payload["status"] = exc.status
        payload.update(exc.fields)
    return payload


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    repo_root = find_repo_root()
    try:
        out = _run(args, repo_root)
    except Exception as exc:
        print(json.dumps(_error_payload(exc), separators=(",", ":"), ensure_ascii=False), file=sys.stderr)
        return 1
    emit(out, pretty=args.pretty)
    return _exit_code(out)


if __name__ == "__main__":
    raise SystemExit(main())
