#!/usr/bin/env python3
"""Issue-tracker bridge for bong-skills (GitHub gh, Gitea gt v2+, GitLab glab)."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import uuid
from collections import defaultdict, deque
from collections.abc import Callable
from pathlib import Path
from typing import Any
from urllib.parse import quote

SCRIPT_VERSION = 6
SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from bong_common import (
    DEFAULT_CONFIG_PATH,
    DEFAULT_STATE_PATH,
    add_common_args,
    emit,
    error_detail,
    fenced_lines,
    find_repo_root,
    has_unwrapped_shell_syntax,
    lens_label,
    load_config,
    load_json,
    load_state,
    masked_lines,
    matches_no_path,
    normalize_remote_url,
    REVIEW_LENS_LABEL_PREFIX,
    REVIEW_LENSES,
    ordered_lenses,
    parse_review_depth,
    paths_conflict,
    resolve_repo_path,
    review_floor_lenses,
    run_cmd,
    ticket_head_sha,
    validate_config,
    validate_id,
)

STANDARD_LABELS: list[tuple[str, str, str]] = [
    ("spec", "1d76db", "Parent specification issue"),
    ("ticket", "5319e7", "Child implementation ticket"),
    ("prototype", "d4c5f9", "UI prototype gate blocking production UI"),
    ("needs-triage", "fbca04", "New issue pending triage"),
    ("needs-grilling", "f9d0c4", "Ambiguous ticket needing user decisions"),
    ("needs-human", "d93f0b", "Human-in-the-loop step required"),
    ("ready-for-agent", "0e8a16", "Scoped, unblocked, and verified ready for Worker"),
    ("in-progress", "0052cc", "Currently assigned to a Worker"),
    ("in-review", "bfd4f2", "Pending independent bong-review"),
    ("blocked", "b60205", "Blocked on dependency or failure cap"),
    ("advisor-consulted", "c2e0c6", "Advisor consulted after >3 failures"),
    ("awaiting-merge", "c5def5", "Spec branch pushed; pull request waits for a person to merge"),
    # One per review lens. publish-plan sets them from the approved plan; start-ticket refuses a ticket whose issue
    # drops a labelled lens until the user approves the lowering.
    *(
        (lens_label(lens), "e99695", f"Review lens {lens} approved with the plan; lowering needs the user")
        for lens in REVIEW_LENSES
    ),
]
STANDARD_LABEL_NAMES = frozenset(name for name, _, _ in STANDARD_LABELS)
# The label publish_plan puts on every parent spec issue. The pack never puts it on a child ticket.
PARENT_SPEC_LABEL = "spec"
PARENT_SPEC_REFUSAL = "issue #{number} is a parent spec; a person closes it by merging the pull request"

# Ticket heading as parse_plan_markdown and the marker code read it; group 1 is the ticket id.
TICKET_HEADING_RE = re.compile(r"^###\s+Ticket\s+([A-Za-z0-9._-]+):\s+(.+?)\s*$")
# Plan title heading; group 1 is the title. Anchors the parent marker.
PARENT_HEADING_RE = re.compile(r"^#\s+(.+?)\s*$")
# Looser than TICKET_HEADING_RE: a level-2 to level-6 heading that starts like a ticket. Group 1 or 2 holds
# the id when the heading names one. _near_miss_indexes decides which candidates are reported.
LOOSE_TICKET_HEADING_RE = re.compile(r"^\s*#{2,6}\s*(?:ticket\b(?:\s+(T\d+)\b)?|(T\d+)\b)", re.IGNORECASE)
# Field values that mean "no value" for Verification (Touches is already filtered by the parser).
EMPTY_FIELD_VALUES = frozenset({"", "none", "-", "n/a"})

WORKFLOW_STATE_LABELS = frozenset(
    {
        "spec",
        "ready-for-agent",
        "needs-human",
        "needs-grilling",
        "needs-triage",
        "in-progress",
        "in-review",
    }
)

# One ticket carries exactly one of these at a time; ticket-state swaps them.
TICKET_STATE_LABELS: tuple[str, ...] = (
    "ready-for-agent",
    "in-progress",
    "in-review",
    "blocked",
    "needs-human",
    "needs-grilling",
)

READY_STATE = "ready-for-agent"
# States of a ticket already cleared for a worker; the CLI moves a ticket into in-progress or in-review only from one.
IN_FLIGHT_STATES = frozenset({READY_STATE, "in-progress", "in-review"})

# An open issue carrying any of these is already in the workflow, so list-triage skips it.
TRIAGE_SKIP_LABELS = WORKFLOW_STATE_LABELS | frozenset(TICKET_STATE_LABELS)

GITHUB_ISSUE_LIMIT = 5000
GITEA_PAGE_SIZE = 200
GITEA_COMMENT_LIMIT = 1000
GITLAB_PAGE_SIZE = 100


def get_remote_spec(config: dict[str, Any]) -> tuple[str, str, str, str]:
    """Return (platform, cli, repo, remote_url) from config."""
    remote = config.get("remote") or {}
    platform = str(remote.get("platform", "")).strip().lower()
    if platform not in {"github", "gitea", "gitlab"}:
        raise ValueError(f"Unsupported or missing remote.platform in config: {platform!r}")
    default_cli = {"github": "gh", "gitea": "gt", "gitlab": "glab"}[platform]
    cli = str(remote.get("cli") or default_cli).strip()
    repo = str(remote.get("repo", "")).strip()
    url = str(remote.get("url", "")).strip()
    return platform, cli, repo, url


def verify_remote_lock(config: dict[str, Any], repo_root: Path | None = None) -> dict[str, str]:
    """Ensure local git origin matches locked remote config."""
    root = repo_root or find_repo_root()
    platform, cli, repo, locked_url = get_remote_spec(config)
    proc = run_cmd(["git", "remote", "get-url", "origin"], cwd=root, check=False)
    if proc.returncode != 0 or not proc.stdout.strip():
        raise RuntimeError("Missing git 'origin' remote; cannot verify remote lock.")

    actual_url = proc.stdout.strip()
    actual_norm = normalize_remote_url(actual_url)
    expected_norm = normalize_remote_url(locked_url)

    if expected_norm:
        if actual_norm != expected_norm:
            raise RuntimeError(
                f"Remote lock mismatch: origin is '{actual_url}' ({actual_norm}), "
                f"expected '{locked_url}' ({expected_norm})."
            )
    elif not repo:
        raise RuntimeError("Config remote.url and remote.repo are both empty; cannot verify remote lock.")

    actual_path = actual_norm.partition("/")[2]
    repo_path = repo.lower().strip("/").removesuffix(".git")
    # Only a relative project path may omit the host. A URL must match the full remote identity.
    is_relative = bool(repo_path) and ":" not in repo_path and "/" in repo_path
    if platform in {"github", "gitea"} and repo_path.count("/") != 1:
        is_relative = False
    if is_relative:
        if expected_norm and platform in {"gitea", "gitlab"}:
            relative_path = actual_path == repo_path or actual_path.endswith(f"/{repo_path}")
        else:
            relative_path = actual_path == repo_path
    else:
        relative_path = False
    if repo and not (relative_path or actual_norm in (repo_path, normalize_remote_url(repo))):
        raise RuntimeError(
            f"Remote lock mismatch: origin '{actual_url}' does not target configured remote.repo '{repo}'."
        )

    return {
        "platform": platform,
        "cli": cli,
        "repo": repo,
        "origin": actual_url,
        "normalized_origin": actual_norm,
    }


def verify_tracker_auth(config: dict[str, Any], repo_root: Path | None = None) -> dict[str, Any]:
    """Verify locked remote AND tracker CLI authentication."""
    lock_info = verify_remote_lock(config, repo_root=repo_root)
    cli = lock_info["cli"]
    proc = run_cmd([cli, "auth", "status"], cwd=repo_root or find_repo_root(), check=False)
    if proc.returncode != 0:
        detail = error_detail(proc)
        raise RuntimeError(f"Tracker CLI '{cli} auth status' failed:\n{detail}")
    return {"status": "ok", **lock_info}


def build_label_create_cmd(platform: str, cli: str, repo: str, name: str, color: str, desc: str) -> list[str]:
    """Build idempotent label creation command for gh, gt, or glab."""
    if platform == "github":
        cmd = [cli, "label", "create", name, "--color", color, "--description", desc, "--force"]
        if repo:
            cmd.extend(["-R", repo])
        return cmd
    if platform == "gitea":
        cmd = [cli, "label", "create", name, "--no-input", "-c", color, "-d", desc, "-f"]
        if repo:
            cmd.extend(["-R", repo])
        return cmd
    if platform == "gitlab":
        cmd = [cli, "label", "create", "-n", name, "-c", f"#{color}", "-d", desc]
        if repo:
            cmd.extend(["-R", repo])
        return cmd
    raise ValueError(f"Unsupported platform: {platform}")


def ensure_labels(config: dict[str, Any], repo_root: Path | None = None) -> list[str]:
    """Ensure standard workflow labels exist on the locked tracker."""
    root = repo_root or find_repo_root()
    verify_remote_lock(config, root)
    platform, cli, repo, _ = get_remote_spec(config)
    ensured: list[str] = []
    for name, color, desc in STANDARD_LABELS:
        cmd = build_label_create_cmd(platform, cli, repo, name, color, desc)
        proc = run_cmd(cmd, cwd=root, check=False)
        if proc.returncode != 0:
            msg = (proc.stderr or proc.stdout or "").lower()
            if "already exists" not in msg and "has already been taken" not in msg:
                raise RuntimeError(f"Failed creating label '{name}': {error_detail(proc)}")
        ensured.append(name)
    return ensured


def parse_csv_items(raw: str) -> list[str]:
    """Split comma-separated items, ignoring 'none' or '-'."""
    cleaned = raw.strip()
    if not cleaned or cleaned.lower() in {"none", "n/a", "-"}:
        return []
    out: list[str] = []
    for part in re.split(r"[,\s]+", cleaned):
        item = part.strip().strip("`")
        if item and item.lower() not in {"none", "n/a", "-"}:
            out.append(item)
    return out


_fenced_lines = fenced_lines
_masked_lines = masked_lines


def parse_plan_markdown(text: str) -> dict[str, Any]:
    """Parse structured spec plan markdown into parent metadata and ordered tickets.

    Headings, markers and field lines inside fenced code blocks are not read. A fenced block inside a ticket
    stays part of that ticket's body.
    """
    lines = text.splitlines()
    masked = _masked_lines(lines)
    title = ""
    parent_issue: int | None = None

    for line in masked:
        if not title and line.startswith("# "):
            title = line[2:].strip()
        m_parent = re.search(r"<!--\s*bong-parent:\s*#?(\d+)\s*-->", line)
        if m_parent:
            parent_issue = int(m_parent.group(1))

    if not title:
        raise ValueError("Plan markdown must start with a '# <Title>' heading.")

    ticket_indices: list[tuple[int, str, str]] = []
    for idx, line in enumerate(masked):
        m = TICKET_HEADING_RE.match(line)
        if m:
            ticket_indices.append((idx, m.group(1).strip(), m.group(2).strip()))

    if not ticket_indices:
        raise ValueError("No '### Ticket <ID>: <Title>' sections found in plan.")

    tickets: list[dict[str, Any]] = []
    first_ticket_line = ticket_indices[0][0]
    spec_body = "\n".join(lines[:first_ticket_line]).strip()

    for pos, (start_idx, tid, ttitle) in enumerate(ticket_indices):
        end_idx = ticket_indices[pos + 1][0] if pos + 1 < len(ticket_indices) else len(lines)
        block_lines = lines[start_idx + 1 : end_idx]
        block_masked = masked[start_idx + 1 : end_idx]
        block_text = "\n".join(block_lines).strip()

        issue_num: int | None = None
        m_issue = re.search(r"<!--\s*bong-issue:\s*#?(\d+)\s*-->", "\n".join(block_masked))
        if m_issue:
            issue_num = int(m_issue.group(1))

        labels: list[str] = []
        blocked_by: list[str] = []
        touches: list[str] = []
        verification = ""
        field_lines: dict[str, int] = {}  # 1-based file line of each field that is present

        for lineno, bl in enumerate(block_masked, start=start_idx + 2):
            stripped = bl.strip()
            m_lbl = re.match(r"^(?:-\s*)?Labels:\s*(.+)$", stripped, re.IGNORECASE)
            if m_lbl:
                labels = parse_csv_items(m_lbl.group(1))
                field_lines["labels"] = lineno
                continue
            m_blk = re.match(r"^(?:-\s*)?Blocked\s*by:\s*(.+)$", stripped, re.IGNORECASE)
            if m_blk:
                blocked_by = parse_csv_items(m_blk.group(1))
                field_lines["blocked_by"] = lineno
                continue
            m_tch = re.match(r"^(?:-\s*)?Touches:\s*(.+)$", stripped, re.IGNORECASE)
            if m_tch:
                touches = [p.strip().strip("`") for p in m_tch.group(1).split(",") if p.strip() and p.strip().lower() not in {"none", "-"}]
                field_lines["touches"] = lineno
                continue
            m_ver = re.match(r"^(?:-\s*)?Verification:\s*(.+)$", stripped, re.IGNORECASE)
            if m_ver:
                verification = m_ver.group(1).strip()
                field_lines["verification"] = lineno
                continue
            if re.match(r"^(?:-\s*)?Review depth:", stripped, re.IGNORECASE):
                field_lines.setdefault("review_depth", lineno)

        explicit_labels = list(labels)
        if "ticket" not in labels:
            labels.append("ticket")

        tickets.append(
            {
                "id": tid,
                "title": ttitle,
                "header_line": start_idx,
                "issue_number": issue_num,
                "labels": labels,
                "explicit_labels": explicit_labels,
                "blocked_by": blocked_by,
                "touches": touches,
                "verification": verification,
                "field_lines": field_lines,
                "raw_body": block_text,
            }
        )

    return {
        "title": title,
        "parent_issue": parent_issue,
        "spec_body": spec_body,
        "tickets": tickets,
    }


def _order_tickets(tickets: list[dict[str, Any]]) -> tuple[list[dict[str, Any]], list[str]]:
    """Order tickets by their symbolic blockers. Return the ordered tickets and the ids left over.

    Blockers that name no ticket of this plan are ignored here; topological_sort_tickets rejects the unknown ones.
    The ids left over are the tickets of a cycle and the tickets that wait on one.
    """
    by_id = {t["id"]: t for t in tickets}
    order_index = {t["id"]: i for i, t in enumerate(tickets)}
    in_degree: dict[str, int] = {t["id"]: 0 for t in tickets}
    dependents: dict[str, list[str]] = defaultdict(list)

    for ticket in tickets:
        tid = ticket["id"]
        for dep in ticket.get("blocked_by", []):
            if dep in by_id:
                dependents[dep].append(tid)
                in_degree[tid] += 1

    ready = deque(sorted([tid for tid, deg in in_degree.items() if deg == 0], key=lambda x: order_index[x]))
    sorted_list: list[dict[str, Any]] = []
    while ready:
        cur = ready.popleft()
        sorted_list.append(by_id[cur])
        for nxt in dependents[cur]:
            in_degree[nxt] -= 1
            if in_degree[nxt] == 0:
                ready.append(nxt)
                ready = deque(sorted(ready, key=lambda x: order_index[x]))

    stuck = [tid for tid, deg in in_degree.items() if deg > 0]
    return sorted_list, stuck


def topological_sort_tickets(tickets: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Sort tickets so symbolic blockers always precede dependents; detect cycles."""
    known = {t["id"] for t in tickets}
    for ticket in tickets:
        for dep in ticket.get("blocked_by", []):
            # An issue number is an existing issue outside this plan; any other name must be a ticket of it.
            if dep not in known and not dep.lstrip("#").isdigit():
                raise ValueError(f"Ticket '{ticket['id']}' declares unknown symbolic blocker '{dep}'.")

    sorted_list, stuck = _order_tickets(tickets)
    if len(sorted_list) != len(tickets):
        raise ValueError(f"Dependency cycle detected among tickets: {', '.join(stuck)}")
    return sorted_list


def _blocker_cycles(tickets: list[dict[str, Any]], stuck: list[str]) -> list[list[str]]:
    """One list per distinct cycle among the stuck tickets, each starting at its earliest ticket in the plan.

    Every stuck ticket waits on another stuck ticket, so following blockers from any of them must come back to a
    ticket already on the path. The ticket list from that repeat on is the cycle.
    """
    by_id = {t["id"]: t for t in tickets}
    order_index = {t["id"]: i for i, t in enumerate(tickets)}
    waiting = set(stuck)
    cycles: list[list[str]] = []
    seen: set[frozenset[str]] = set()
    for start in stuck:
        path = [start]
        while True:
            nxt = next(dep for dep in by_id[path[-1]].get("blocked_by", []) if dep in waiting)
            if nxt in path:
                break
            path.append(nxt)
        cycle = path[path.index(nxt):]
        if frozenset(cycle) in seen:
            continue
        seen.add(frozenset(cycle))
        first = cycle.index(min(cycle, key=order_index.__getitem__))
        cycles.append(cycle[first:] + cycle[:first])
    return cycles


def parse_created_issue_number(platform: str, stdout: str) -> int:
    """Extract created issue number from gh/gt/glab CLI output."""
    text = stdout.strip()
    if platform == "gitea":
        try:
            payload = json.loads(text)
            if isinstance(payload, dict) and "number" in payload:
                return int(payload["number"])
        except json.JSONDecodeError:
            pass
    m_url = re.search(r"/issues(?:/|-/)?(\d+)\b", text)
    if m_url:
        return int(m_url.group(1))
    m_hash = re.search(r"#(\d+)\b", text)
    if m_hash:
        return int(m_hash.group(1))
    m_num = re.search(r"\b(\d+)\b", text)
    if m_num:
        return int(m_num.group(1))
    raise ValueError(f"Unable to parse issue number from {platform} CLI output: {text!r}")


def build_create_issue_cmd(
    platform: str,
    cli: str,
    repo: str,
    title: str,
    labels: list[str],
    parent_num: int | str | None = None,
    blocked_by_nums: list[int | str] | None = None,
    body_text: str | None = None,
) -> tuple[list[str], str | None]:
    """Return (command, stdin_text) to create an issue on gh, gt, or glab.

    parent_num and blocked_by_nums take a placeholder such as "<parent>" or "<T1>" in dry-run output.
    """
    blockers = [str(n) for n in (blocked_by_nums or [])]
    if platform == "gitea":
        cmd = [cli, "issue", "create", "--no-input", "--title", title, "--body-file", "-", "--json", "number,url"]
        if repo:
            cmd.extend(["-R", repo])
        for lbl in labels:
            cmd.extend(["--label", lbl])
        if blockers:
            cmd.extend(["--blocked-by", ",".join(blockers)])
        return cmd, body_text or ""

    if platform == "github":
        cmd = [cli, "issue", "create", "--title", title, "--body-file", "-"]
        if repo:
            cmd.extend(["-R", repo])
        for lbl in labels:
            cmd.extend(["--label", lbl])
        if parent_num is not None:
            cmd.extend(["--parent", str(parent_num)])
        if blockers:
            cmd.extend(["--blocked-by", ",".join(blockers)])
        return cmd, body_text or ""

    if platform == "gitlab":
        cmd = [cli, "issue", "create", "--title", title, "--description", body_text or "", "--yes"]
        if repo:
            cmd.extend(["-R", repo])
        if labels:
            cmd.extend(["--label", ",".join(labels)])
        return cmd, None

    raise ValueError(f"Unsupported platform: {platform}")


def _link_gitlab_blockers(cli: str, repo: str, issue_num: int, blocker_nums: list[int], cwd: Path) -> str:
    """Link each blocker to the issue with glab. Return "none", "linked", "skipped: ..." or "failed: ..."."""
    if not blocker_nums:
        return "none"
    if not repo:
        return "skipped: remote.repo is not set"
    encoded_repo = quote(repo, safe="")
    failures: list[str] = []
    for b_num in blocker_nums:
        proc = run_cmd(
            [
                cli,
                "api",
                "--method",
                "POST",
                f"projects/{encoded_repo}/issues/{issue_num}/links",
                "-f",
                f"target_project_id={repo}",
                "-f",
                f"target_issue_iid={b_num}",
                "-f",
                "link_type=is_blocked_by",
            ],
            cwd=cwd,
            check=False,
        )
        if proc.returncode != 0:
            detail = " ".join(error_detail(proc).split()) or "no output"
            if "already exists" in detail.lower() or "already been taken" in detail.lower():
                continue
            failures.append(f"#{b_num}: exit {proc.returncode}: {detail}")
    if failures:
        return "failed: " + "; ".join(failures)
    return "linked"


def _insert_marker_after_heading(plan_path: Path, heading_re: re.Pattern[str], key: str, marker: str) -> None:
    """Insert marker on the line after the heading whose heading_re group 1 equals key, unless marker is present.

    The file is re-read and scanned on every call, so earlier inserts do not shift the search. Fenced lines are
    skipped, so a marker never lands in a code block.
    """
    lines = plan_path.read_text(encoding="utf-8").splitlines()
    masked = _masked_lines(lines)
    if any(marker in line for line in masked):
        return
    for i, line in enumerate(masked):
        m = heading_re.match(line)
        if m and m.group(1) == key:
            lines.insert(i + 1, marker)
            fd, tmp = tempfile.mkstemp(dir=plan_path.parent, prefix=f".{plan_path.name}.")
            try:
                with os.fdopen(fd, "w", encoding="utf-8") as output:
                    output.write("\n".join(lines) + "\n")
                    output.flush()
                    os.fsync(output.fileno())
                os.chmod(tmp, plan_path.stat().st_mode)
                os.replace(tmp, plan_path)
            finally:
                if os.path.exists(tmp):
                    os.unlink(tmp)
            return
    raise ValueError(f"Could not find the heading for {key!r} in {plan_path}")


def _remove_pending_marker(plan_path: Path, key: str) -> None:
    marker = f"<!-- bong-pending: {key} -->"
    lines = plan_path.read_text(encoding="utf-8").splitlines()
    masked = _masked_lines(lines)
    if marker not in masked:
        return
    fd, tmp = tempfile.mkstemp(dir=plan_path.parent, prefix=f".{plan_path.name}.")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as output:
            output.write("\n".join(line for line, visible in zip(lines, masked) if visible != marker) + "\n")
            output.flush()
            os.fsync(output.fileno())
        os.chmod(tmp, plan_path.stat().st_mode)
        os.replace(tmp, plan_path)
    finally:
        if os.path.exists(tmp):
            os.unlink(tmp)


def format_ticket_issue_body(
    ticket: dict[str, Any],
    parent_num: int | str,
    blocker_nums: list[int | str],
) -> str:
    """Build canonical issue body preserving Parent, Blocked by, and Touches headers."""
    lines: list[str] = [f"Parent: #{parent_num}"]
    if blocker_nums:
        lines.append("Blocked by: " + ", ".join(f"#{n}" for n in blocker_nums))
    else:
        lines.append("Blocked by: none")
    if ticket.get("touches"):
        lines.append("Touches: " + ", ".join(ticket["touches"]))

    raw_lines = ticket["raw_body"].splitlines()
    # Strip duplicate metadata lines already rendered at top or marker comments. Lines in a fenced block are body text.
    cleaned_lines = []
    for line, inside_fence in zip(raw_lines, _fenced_lines(raw_lines)):
        s = line.strip()
        is_marker = re.match(r"^<!--\s*bong-issue:.*-->$", s)
        is_field = re.match(r"^(?:-\s*)?(?:Parent|Blocked\s*by|Touches|Labels):\s*", s, re.IGNORECASE)
        if not inside_fence and (is_marker or is_field):
            continue
        cleaned_lines.append(line)
    body_rest = "\n".join(cleaned_lines).strip()
    if body_rest:
        lines.append("")
        lines.append(body_rest)
    return "\n".join(lines).strip() + "\n"


def _finding(ticket_id: str | None, line: int | None, code: str, message: str) -> dict[str, Any]:
    return {"ticket": ticket_id, "line": line, "code": code, "message": message}


def _section(text: str, name: str) -> str:
    """Read a Markdown heading or bold section, ignoring fenced headings."""
    lines = text.splitlines()
    masked = _masked_lines(lines)
    heading = re.compile(r"^\s*(?:#{1,6}\s+|\*\*)" + re.escape(name) + r"\s*(?:\*\*)?\s*:?[ \t]*$", re.I)
    boundary = re.compile(r"^\s*(?:#{1,6}\s+|\*\*[^*]+\*\*\s*$)")
    for i, line in enumerate(masked):
        if heading.match(line):
            end = next((j for j in range(i + 1, len(lines)) if boundary.match(masked[j])), len(lines))
            return "\n".join(lines[i + 1:end]).strip()
    return ""


def plan_e2e_command(text: str) -> str:
    """Return the single command in the plan's end-to-end section."""
    section = _section(text, "End-to-End Verification")
    lines = [line.strip().removeprefix("- ").strip().strip('`') for line in section.splitlines()
             if line.strip() and not line.strip().startswith('```')]
    if len(lines) != 1:
        return ""
    command = lines[0]
    if command.lower() in EMPTY_FIELD_VALUES | {"...", "…"} or re.search(r"<[^<>]+>|(?<!\S)(?:\.\.\.|…)(?!\S)", command):
        return ""
    return command


def _plan_has_title(lines: list[str]) -> bool:
    """Same rule as parse_plan_markdown: the first '# ' line with text after it, outside fenced blocks."""
    return any(line.startswith("# ") and line[2:].strip() for line in _masked_lines(lines))


def _near_miss_indexes(lines: list[str]) -> list[int]:
    """0-based indexes of ticket-looking headings that TICKET_HEADING_RE rejects; fenced lines are skipped.

    A candidate is reported when it names a ticket id (anywhere), or when it sits at or after the first
    heading that parses, or when no heading parses. Above that point, an id-less heading such as
    '### Ticket state' is spec text, so it is not reported.
    """
    masked = _masked_lines(lines)
    first_ticket = next((idx for idx, line in enumerate(masked) if TICKET_HEADING_RE.match(line)), None)
    found: list[int] = []
    for idx, line in enumerate(masked):
        m = LOOSE_TICKET_HEADING_RE.match(line)
        if not m or TICKET_HEADING_RE.match(line):
            continue
        names_id = m.group(1) or m.group(2)
        if names_id or first_ticket is None or idx >= first_ticket:
            found.append(idx)
    return found


def _duplicate_id_errors(tickets: list[dict[str, Any]]) -> list[dict[str, Any]]:
    first_line: dict[str, int] = {}
    out: list[dict[str, Any]] = []
    for ticket in tickets:
        tid = ticket["id"]
        line = ticket["header_line"] + 1
        if tid in first_line:
            out.append(
                _finding(tid, line, "duplicate-id", f"duplicate ticket id {tid}; first defined on line {first_line[tid]}")
            )
        else:
            first_line[tid] = line
    return out


def _ticket_errors(ticket: dict[str, Any], ids: set[str]) -> list[dict[str, Any]]:
    """Errors for one ticket. Blocker rule mirrors topological_sort_tickets, so a lint-clean plan cannot fail publish on it."""
    tid = ticket["id"]
    header = ticket["header_line"] + 1
    field_lines = ticket["field_lines"]
    out: list[dict[str, Any]] = []
    for label in ticket["labels"]:
        if label.startswith(REVIEW_LENS_LABEL_PREFIX) and label in STANDARD_LABEL_NAMES:
            out.append(
                _finding(
                    tid,
                    field_lines.get("labels", header),
                    "review-label",
                    f"label '{label}' records an approved review lens and is set by publish-plan from the "
                    "'Review depth:' line; remove it from Labels and declare the lens there",
                )
            )
        elif label not in STANDARD_LABEL_NAMES:
            out.append(
                _finding(tid, field_lines.get("labels", header), "unknown-label", f"unknown label '{label}'; not a standard label")
            )
    state_labels = [label for label in ticket["labels"] if label in TICKET_STATE_LABELS]
    if len(state_labels) > 1:
        out.append(
            _finding(
                tid,
                field_lines.get("labels", header),
                "multiple-state-labels",
                f"ticket has multiple workflow state labels ({', '.join(state_labels)}); keep only one",
            )
        )
    elif not state_labels and "needs-triage" not in ticket["labels"]:
        out.append(
            _finding(
                tid,
                field_lines.get("labels", header),
                "missing-state-label",
                "ticket has no workflow state label (e.g. ready-for-agent, needs-human, needs-grilling)",
            )
        )
    for ref in ticket["blocked_by"]:
        if ref in ids or ref.lstrip("#").isdigit():
            continue
        out.append(
            _finding(
                tid,
                field_lines.get("blocked_by", header),
                "unknown-blocker",
                f"blocked by '{ref}', which is not a ticket in this plan and not an issue number",
            )
        )
    for entry in ticket["touches"]:
        if re.search(r"\s", entry):
            out.append(
                _finding(
                    tid,
                    field_lines.get("touches", header),
                    "touches-spaces",
                    f"Touches entry '{entry}' contains spaces; separate Touches entries with commas",
                )
            )
        elif entry != "." and matches_no_path(entry):
            out.append(
                _finding(
                    tid,
                    field_lines.get("touches", header),
                    "invalid-touches",
                    f"Touches entry {entry!r} matches no path; name real paths or globs",
                )
            )
    _, depth_error = parse_review_depth(ticket["raw_body"])
    if depth_error:
        out.append(_finding(tid, field_lines.get("review_depth", header), "bad-review-depth", depth_error))
    if "ready-for-agent" not in ticket["labels"]:
        return out
    if "blocked_by" not in field_lines:
        out.append(_finding(tid, header, "missing-blockers", "ready-for-agent ticket must explicitly declare Blocked by (or none)"))
    for name, code in (("Scope", "missing-scope"), ("Out of Scope", "missing-out-of-scope")):
        section = _section(ticket["raw_body"], name)
        content = re.sub(r"(?m)^\s*[-*]\s*", "", section).strip()
        if content.lower() in EMPTY_FIELD_VALUES or content in {"...", "…"}:
            out.append(_finding(tid, header, code, f"ready-for-agent ticket needs a meaningful {name} section"))
    if not ticket["touches"]:
        out.append(
            _finding(tid, field_lines.get("touches", header), "missing-touches", "ready-for-agent ticket has no Touches entry")
        )
    masked_body = "\n".join(_masked_lines(_section(ticket["raw_body"], "Acceptance Criteria").splitlines()))
    criteria = re.findall(r"^[ \t]*-[ \t]*\[ \][ \t]*(.*)$", masked_body, re.MULTILINE)
    if not criteria or any(not criterion.strip() or criterion.strip() in {"...", "…"} for criterion in criteria):
        out.append(
            _finding(tid, header, "missing-acceptance", "ready-for-agent ticket has no '- [ ]' acceptance criterion")
        )
    if ticket["verification"].strip().lower() in EMPTY_FIELD_VALUES:
        out.append(
            _finding(tid, field_lines.get("verification", header), "missing-verification", "ready-for-agent ticket has no Verification command")
        )
    return out


def _ticket_warnings(ticket: dict[str, Any]) -> list[dict[str, Any]]:
    tid = ticket["id"]
    header = ticket["header_line"] + 1
    field_lines = ticket["field_lines"]
    out: list[dict[str, Any]] = []
    if ticket["explicit_labels"] and "ticket" not in ticket["explicit_labels"]:
        out.append(
            _finding(tid, field_lines.get("labels", header), "missing-ticket-label", "labels given without the 'ticket' label")
        )
    if any(entry in {"**", "."} for entry in ticket["touches"]):
        out.append(
            _finding(
                tid,
                field_lines.get("touches", header),
                "broad-touches",
                "Touches is '**' or '.', which covers the whole repository; name the paths",
            )
        )
    ver = ticket["verification"].strip()
    if ver.lower() not in EMPTY_FIELD_VALUES and has_unwrapped_shell_syntax(ver):
        out.append(
            _finding(
                tid,
                field_lines.get("verification", header),
                "shell-syntax-verification",
                "Verification contains shell operators without sh -c; wrap it in sh -c '...'",
            )
        )
    return out


def _cycle_errors(tickets: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """One blocker-cycle finding per cycle of Blocked by links, naming its tickets in the order they block each other."""
    by_id = {t["id"]: t for t in tickets}
    _, stuck = _order_tickets(tickets)
    out: list[dict[str, Any]] = []
    for cycle in _blocker_cycles(tickets, stuck):
        ticket = by_id[cycle[0]]
        links = [f"{tid} is blocked by {cycle[(i + 1) % len(cycle)]}" for i, tid in enumerate(cycle)]
        message = f"blocker cycle: {', '.join(links)}; the tickets cannot be ordered for publishing"
        line = ticket["field_lines"].get("blocked_by", ticket["header_line"] + 1)
        out.append(_finding(cycle[0], line, "blocker-cycle", message))
    return out


def lint_plan(source: Path | str) -> dict[str, Any]:
    """Check a plan before publishing. A Path is read from disk; a str is the plan text.

    Returns {"status": "ok" | "fail", "tickets": count, "errors": [...], "warnings": [...]}.
    Each finding is {"ticket", "line", "code", "message"}; warnings never change the status.
    """
    text = source.read_text(encoding="utf-8") if isinstance(source, Path) else source
    lines = text.splitlines()
    errors: list[dict[str, Any]] = []
    warnings: list[dict[str, Any]] = []

    has_title = _plan_has_title(lines)
    if not has_title:
        errors.append(_finding(None, None, "no-title", "plan has no '# <Title>' heading"))
    tickets: list[dict[str, Any]] = []
    if has_title and any(TICKET_HEADING_RE.match(line) for line in _masked_lines(lines)):
        parsed = parse_plan_markdown(text)
        tickets = parsed["tickets"]
        if not plan_e2e_command(parsed["spec_body"]):
            errors.append(_finding(None, None, "missing-e2e", "plan needs one End-to-End Verification command"))
    elif has_title:
        errors.append(_finding(None, None, "no-tickets", "plan has no '### Ticket <ID>: <Title>' section"))

    duplicates = _duplicate_id_errors(tickets)
    errors.extend(duplicates)
    ids = {t["id"] for t in tickets}
    for ticket in tickets:
        errors.extend(_ticket_errors(ticket, ids))
        warnings.extend(_ticket_warnings(ticket))
    if not duplicates:
        # With a repeated id the blocker graph is ambiguous; the duplicate-id error is the one to fix first.
        errors.extend(_cycle_errors(tickets))
    for idx in _near_miss_indexes(lines):
        errors.append(
            _finding(
                None,
                idx + 1,
                "near-miss-heading",
                f"'{lines[idx].strip()}' looks like a ticket heading but does not parse as "
                "'### Ticket <ID>: <Title>', so the ticket would be skipped",
            )
        )
    return {
        "status": "fail" if errors else "ok",
        "tickets": len(tickets),
        "errors": errors,
        "warnings": warnings,
    }


class PlanLintError(ValueError):
    """publish_plan refused a plan with lint errors; result is the lint_plan object. Nothing was created."""

    def __init__(self, result: dict[str, Any]) -> None:
        super().__init__(f"plan lint failed with {len(result['errors'])} error(s)")
        self.result = result


def approved_lens_labels(ticket: dict[str, Any], config: dict[str, Any]) -> list[str]:
    """review-<lens> labels for the lenses a plan ticket is approved with: those its 'Review depth:' line declares and
    those config review.deep_paths adds for its Touches. A standard ticket gets none."""
    declared, error = parse_review_depth(ticket["raw_body"])
    lenses = ordered_lenses([*([] if error else declared), *review_floor_lenses(config, ticket["touches"])])
    return [lens_label(lens) for lens in lenses]


def publish_plan(
    plan_path: Path, config: dict[str, Any], repo_root: Path, dry_run: bool = False, lint: bool = True,
) -> dict[str, Any]:
    if dry_run:
        return _publish_plan(plan_path, config, repo_root, dry_run, lint)
    lock_dir = repo_root / ".bong" / "handoffs"
    lock_dir.mkdir(parents=True, exist_ok=True)
    lock_name = hashlib.sha256(str(plan_path.resolve()).encode()).hexdigest()
    from bong_common import operation_lock

    with operation_lock(lock_dir / f"publish-{lock_name}.lock"):
        return _publish_plan(plan_path, config, repo_root, dry_run, lint)


def _publish_plan(
    plan_path: Path,
    config: dict[str, Any],
    repo_root: Path,
    dry_run: bool = False,
    lint: bool = True,
) -> dict[str, Any]:
    """Publish a structured plan markdown file as parent spec + child tickets.

    With lint (the default), lint_plan runs first and any error raises PlanLintError before a command runs.
    With dry_run, no command runs: a parent without a marker is shown as "<parent>" with its creation command
    first (parent_cmd), and a blocker without an issue number yet is shown as "<T1>".
    """
    if lint:
        result = lint_plan(plan_path)
        if result["status"] == "fail":
            raise PlanLintError(result)
    verify_remote_lock(config, repo_root)
    platform, cli, repo, _ = get_remote_spec(config)
    parsed = parse_plan_markdown(plan_path.read_text(encoding="utf-8"))
    ordered_tickets = topological_sort_tickets(parsed["tickets"])
    if any(t["id"] == "parent" for t in ordered_tickets):
        raise ValueError("Ticket ID 'parent' is reserved for the publication identity; rename it before publishing.")

    plan_text = plan_path.read_text(encoding="utf-8")
    key_match = re.search(r"(?m)^<!-- bong-publication-id: ([0-9a-f]{32}) -->$", "\n".join(_masked_lines(plan_text.splitlines())))
    plan_key = key_match.group(1) if key_match else uuid.uuid4().hex
    if not key_match and not dry_run:
        _insert_marker_after_heading(plan_path, PARENT_HEADING_RE, parsed["title"], f"<!-- bong-publication-id: {plan_key} -->")
    def identity(key: str) -> str:
        return f"<!-- bong-publication: {plan_key}:{key} -->"

    remote_issues = [] if dry_run else list_issues(config, repo_root, state="all")
    def validate_reference(number: int, key: str, title: str, parent: int | str | None = None) -> None:
        issue = next((i for i in remote_issues if _issue_num(i) == number), None)
        if issue is None:
            raise RuntimeError(f"Plan references issue #{number}, but it is not visible; inspect the tracker and restore the correct marker before retrying.")
        body = _masked_issue_body(issue)
        markers = re.findall(r"(?m)^<!-- bong-publication: ([0-9a-f]{32}):([A-Za-z0-9._-]+) -->$", body)
        if (issue.get("title") != title or (parent is not None and _extract_parent_from_issue(issue) != parent)
                or (markers and markers != [(plan_key, key)])):
            raise RuntimeError(f"Plan reference #{number} has a different title, parent or publication identity; inspect it and restore the correct marker.")

    if not dry_run and parsed["parent_issue"] is not None:
        validate_reference(parsed["parent_issue"], "parent", parsed["title"])
    if not dry_run:
        for ticket in ordered_tickets:
            if ticket.get("issue_number") is not None:
                if parsed["parent_issue"] is None:
                    raise RuntimeError("Plan references a child without a parent marker; inspect the tracker and restore the parent marker first.")
                validate_reference(ticket["issue_number"], ticket["id"], f"[{ticket['id']}] {ticket['title']}", parsed["parent_issue"])
    def recover(key: str, expected_title: str, parent: int | str | None = None) -> int | None:
        marker = identity(key)
        matches = [issue for issue in remote_issues if marker in _masked_issue_body(issue).splitlines()]
        if len(matches) > 1:
            raise RuntimeError(f"Multiple remote issues carry publication identity {key}; resolve duplicates before retrying.")
        if matches and (matches[0].get("title") != expected_title or
                        (parent is not None and _extract_parent_from_issue(matches[0]) != parent)):
            raise RuntimeError(f"Remote publication identity {key} has an unexpected title or parent; inspect it before retrying.")
        return _issue_num(matches[0]) if matches else None

    def refuse_legacy_collision(title: str, parent: int | str | None = None) -> None:
        candidates = [issue for issue in remote_issues if issue.get("title") == title and
                      not re.search(r"(?m)^<!-- bong-publication: [0-9a-f]{32}:[^ ]+ -->$", _masked_issue_body(issue)) and
                      (parent is None or _extract_parent_from_issue(issue) == parent)]
        if candidates:
            raise RuntimeError(f"An issue named {title!r} may belong to an earlier publication without an identity; inspect it and add its marker before retrying.")

    id_to_num: dict[str, int] = {
        t["id"]: t["issue_number"] for t in ordered_tickets if t.get("issue_number") is not None
    }

    plan_ids = {t["id"] for t in ordered_tickets}

    parent_num: int | str | None = parsed["parent_issue"]
    if parent_num is None and not dry_run:
        parent_num = recover("parent", parsed["title"])
        if parent_num is not None:
            _insert_marker_after_heading(plan_path, PARENT_HEADING_RE, parsed["title"], f"<!-- bong-parent: #{parent_num} -->")
            _remove_pending_marker(plan_path, "parent")
    created_parent = False
    parent_cmd: list[str] | None = None
    if parent_num is None:
        if not dry_run:
            refuse_legacy_collision(parsed["title"])
        cmd, stdin_text = build_create_issue_cmd(
            platform=platform,
            cli=cli,
            repo=repo,
            title=parsed["title"],
            labels=[PARENT_SPEC_LABEL],
            body_text=identity("parent") + "\n<!-- bong-expected-tickets: " + json.dumps([t["id"] for t in ordered_tickets], separators=(",", ":")) + " -->\n\n" + parsed["spec_body"],
        )
        if dry_run:
            parent_num = "<parent>"
            parent_cmd = cmd
        else:
            if "<!-- bong-pending: parent -->" in _masked_lines(plan_path.read_text(encoding="utf-8").splitlines()):
                raise RuntimeError("Parent creation was interrupted and its remote result is not visible; inspect the tracker before retrying.")
            _insert_marker_after_heading(plan_path, PARENT_HEADING_RE, parsed["title"], "<!-- bong-pending: parent -->")
            proc = run_cmd(cmd, cwd=repo_root, input_text=stdin_text)
            parent_num = parse_created_issue_number(platform, proc.stdout)
            _insert_marker_after_heading(
                plan_path, PARENT_HEADING_RE, parsed["title"], f"<!-- bong-parent: #{parent_num} -->"
            )
            _remove_pending_marker(plan_path, "parent")
            created_parent = True

    if not dry_run and not created_parent:
        parent_issue = next((i for i in remote_issues if _issue_num(i) == int(parent_num)), None)
        if parent_issue is not None:
            body = _masked_issue_body(parent_issue)
            manifests = re.findall(r"(?m)^<!-- bong-expected-tickets: (.*?) -->$", body)
            if manifests:
                try:
                    expected = json.loads(manifests[0]) if len(manifests) == 1 else None
                except ValueError:
                    expected = None
                if expected != [t["id"] for t in ordered_tickets]:
                    raise RuntimeError("Parent ticket manifest differs from the plan; inspect the parent and restore the approved plan before retrying.")
            elif identity("parent") in body.splitlines():
                raise RuntimeError("Parent publication manifest is missing; restore the approved ticket IDs on the parent before retrying.")

    results: list[dict[str, Any]] = []
    warnings: list[str] = []
    for ticket in ordered_tickets:
        tid = ticket["id"]
        if ticket.get("issue_number") is None and not dry_run:
            recovered = recover(tid, f"[{tid}] {ticket['title']}", parent_num)
            if recovered is not None:
                ticket["issue_number"] = recovered
                id_to_num[tid] = recovered
                _insert_marker_after_heading(plan_path, TICKET_HEADING_RE, tid, f"<!-- bong-issue: #{recovered} -->")
                _remove_pending_marker(plan_path, tid)
        if ticket.get("issue_number") is not None:
            existing = {"id": tid, "issue_number": ticket["issue_number"], "status": "existing"}
            if platform == "gitlab" and not dry_run:
                blockers = [id_to_num[d] if d in id_to_num else int(d.lstrip("#")) for d in ticket.get("blocked_by", [])]
                existing["blocker_links"] = _link_gitlab_blockers(cli, repo, ticket["issue_number"], blockers, repo_root)
                if existing["blocker_links"] not in ("linked", "none"):
                    warnings.append(f"ticket {tid} (#{ticket['issue_number']}): blocker link {existing['blocker_links']}")
            results.append(existing)
            continue

        if not dry_run:
            refuse_legacy_collision(f"[{tid}] {ticket['title']}", parent_num)

        blocker_nums: list[int | str] = []
        for dep in ticket.get("blocked_by", []):
            dep_clean = dep.lstrip("#")
            if dep in id_to_num:
                blocker_nums.append(id_to_num[dep])
            elif dry_run and dep in plan_ids:
                # Dry run creates nothing, so a ticket of this plan without an issue number yet is a placeholder.
                blocker_nums.append(f"<{dep}>")
            elif dep_clean.isdigit():
                blocker_nums.append(int(dep_clean))

        body_text = format_ticket_issue_body(ticket, parent_num, blocker_nums) + "\n" + identity(tid) + "\n"
        review_labels = approved_lens_labels(ticket, config)
        cmd, stdin_text = build_create_issue_cmd(
            platform=platform,
            cli=cli,
            repo=repo,
            title=f"[{tid}] {ticket['title']}",
            labels=[*ticket["labels"], *(label for label in review_labels if label not in ticket["labels"])],
            parent_num=parent_num,
            blocked_by_nums=blocker_nums,
            body_text=body_text,
        )
        if dry_run:
            results.append({"id": tid, "cmd": cmd, "blocked_by": blocker_nums, "status": "dry-run"})
            continue

        if f"<!-- bong-pending: {tid} -->" in _masked_lines(plan_path.read_text(encoding="utf-8").splitlines()):
            raise RuntimeError(f"Ticket {tid} creation was interrupted and its remote result is not visible; inspect the tracker before retrying.")
        _insert_marker_after_heading(plan_path, TICKET_HEADING_RE, tid, f"<!-- bong-pending: {tid} -->")
        proc = run_cmd(cmd, cwd=repo_root, input_text=stdin_text)
        issue_num = parse_created_issue_number(platform, proc.stdout)
        if platform == "gitlab":
            link_status = _link_gitlab_blockers(cli, repo, issue_num, blocker_nums, repo_root)
        else:
            link_status = "linked" if blocker_nums else "none"
        id_to_num[tid] = issue_num
        _insert_marker_after_heading(plan_path, TICKET_HEADING_RE, tid, f"<!-- bong-issue: #{issue_num} -->")
        _remove_pending_marker(plan_path, tid)
        created = {
            "id": tid,
            "issue_number": issue_num,
            "blocked_by": blocker_nums,
            "blocker_links": link_status,
            "status": "created",
        }
        if review_labels:
            created["review_labels"] = review_labels
        results.append(created)
        if link_status not in ("linked", "none"):
            warnings.append(f"ticket {tid} (#{issue_num}): blocker link {link_status}")

    out: dict[str, Any] = {}
    if parent_cmd is not None:
        out["parent_cmd"] = parent_cmd
    out.update(
        {"parent_issue": parent_num, "parent_created": created_parent, "tickets": results, "warnings": warnings}
    )
    return out


def _extract_labels(issue: dict[str, Any]) -> set[str]:
    raw_labels = issue.get("labels") or []
    out: set[str] = set()
    for lbl in raw_labels:
        if isinstance(lbl, str):
            out.add(lbl.strip())
        elif isinstance(lbl, dict) and "name" in lbl:
            out.add(str(lbl["name"]).strip())
    return out


def _masked_issue_body(issue: dict[str, Any]) -> str:
    raw = str(issue.get("body") or issue.get("description") or "")
    return "\n".join(_masked_lines(raw.splitlines()))


def _extract_parent_from_issue(issue: dict[str, Any]) -> int | None:
    parent_obj = issue.get("parent")
    if isinstance(parent_obj, dict) and "number" in parent_obj:
        return int(parent_obj["number"])
    if isinstance(parent_obj, int):
        return parent_obj
    body = _masked_issue_body(issue)
    m = re.search(r"^(?:-\s*)?Parent:\s*#?(\d+)\b", body, re.MULTILINE | re.IGNORECASE)
    return int(m.group(1)) if m else None


def _extract_blockers_from_issue(issue: dict[str, Any]) -> list[int]:
    blockers: list[int] = []
    for key in ("blockedBy", "blocked_by"):
        for item in issue.get(key) or []:
            if isinstance(item, dict) and "number" in item:
                blockers.append(int(item["number"]))
            elif isinstance(item, int):
                blockers.append(item)
    body = _masked_issue_body(issue)
    m = re.search(r"^(?:-\s*)?Blocked\s*by:\s*(.+)$", body, re.MULTILINE | re.IGNORECASE)
    if m:
        for tok in parse_csv_items(m.group(1)):
            num_str = tok.lstrip("#")
            if num_str.isdigit():
                val = int(num_str)
                if val not in blockers:
                    blockers.append(val)
    return blockers


def _extract_touches_from_issue(issue: dict[str, Any]) -> list[str]:
    body = _masked_issue_body(issue)
    m = re.search(r"^(?:-\s*)?Touches:\s*(.+)$", body, re.MULTILINE | re.IGNORECASE)
    if not m:
        return []
    return [
        p.strip().strip("`")
        for p in m.group(1).split(",")
        if p.strip() and p.strip().lower() not in {"none", "-"}
    ]


def _issue_num(issue: dict[str, Any]) -> int:
    return int(issue.get("number") if issue.get("number") is not None else issue["iid"])


def _issue_state(issue: dict[str, Any]) -> str:
    return str(issue.get("state", "open")).strip().lower()


BlockerLookup = Callable[[int], dict[str, Any] | None]


def _wave_entry(iss: dict[str, Any], full: bool) -> dict[str, Any]:
    """Return one ready-wave row. Brief rows carry blockers; full rows add blocked_by and body."""
    blockers = _extract_blockers_from_issue(iss)
    entry: dict[str, Any] = {
        "number": _issue_num(iss),
        "title": iss.get("title", ""),
        "labels": sorted(_extract_labels(iss)),
        "touches": _extract_touches_from_issue(iss),
        "blockers": blockers,
    }
    if full:
        entry["blocked_by"] = blockers
        entry["body"] = str(iss.get("body") or iss.get("description") or "")
    return entry


def _blocker_issue(
    b_num: int,
    by_num: dict[int, dict[str, Any] | None],
    lookup: BlockerLookup | None,
) -> dict[str, Any] | None:
    """Return a blocker from the fetched issues, else look it up once by number (None when not found)."""
    if b_num not in by_num:
        by_num[b_num] = lookup(b_num) if lookup is not None else None
    return by_num[b_num]


def _publication_problem(parent_issue: dict[str, Any] | None, children: list[dict[str, Any]]) -> str:
    """Reconcile a published parent's durable ticket identities; unmarked parents are legacy."""
    if parent_issue is None:
        return ""
    body = _masked_issue_body(parent_issue)
    if not body.strip():
        return "Parent issue has an empty body; inspect and restore the approved spec before completion."
    identities = re.findall(r"(?m)^<!-- bong-publication: ([0-9a-f]{32}):parent -->$", body)
    manifests = re.findall(r"(?m)^<!-- bong-expected-tickets: (.*?) -->$", body)
    if not identities and not manifests and "<!-- bong-publication:" not in body and "<!-- bong-expected-tickets:" not in body:
        return ""  # Legacy parents cannot be reconciled against a publication manifest.
    recovery = "Inspect the parent and tracker; restore its approved manifest and resume publish-plan with the original plan."
    if len(identities) != 1 or len(manifests) != 1:
        return f"Invalid or missing parent publication identity or ticket manifest. {recovery}"
    try:
        expected = json.loads(manifests[0])
    except ValueError:
        expected = None
    if (not isinstance(expected, list) or not expected or
            any(not isinstance(t, str) or t == "parent" or not re.fullmatch(r"[A-Za-z0-9._-]+", t) for t in expected) or
            len(set(expected)) != len(expected)):
        return f"Invalid or empty parent ticket manifest. {recovery}"
    key = identities[0]
    found = []
    for child in children:
        markers = re.findall(r"(?m)^<!-- bong-publication: ([0-9a-f]{32}):([A-Za-z0-9._-]+) -->$", _masked_issue_body(child))
        if not markers:
            continue  # Later corrective tickets still have to close, but do not satisfy the manifest.
        if len(markers) != 1 or markers[0][0] != key:
            return f"A child has a missing or mismatched publication identity. {recovery}"
        found.append(markers[0][1])
    if sorted(found) != sorted(expected):
        return f"Published children do not match the parent manifest (expected {expected}, found {found}). {recovery}"
    return ""


def active_reservations(
    issues: list[dict[str, Any]], claims: dict[str, Any], lookup: BlockerLookup | None = None,
) -> dict[str, dict[str, Any]]:
    """Project global path holds and worker use, retaining unreadable pending claims."""
    by_num = {_issue_num(issue): issue for issue in issues}
    active: dict[str, dict[str, Any]] = {}
    for number, issue in by_num.items():
        states = _extract_labels(issue).intersection(TICKET_STATE_LABELS)
        if _issue_state(issue) != "closed" and states.intersection({"in-progress", "in-review", "blocked"}):
            active[str(number)] = {"touches": _extract_touches_from_issue(issue), "working": "in-progress" in states}
    for key, claim in claims.items():
        issue = _blocker_issue(int(key), by_num, lookup)
        if issue is not None and _issue_state(issue) == "closed":
            continue
        states = _extract_labels(issue).intersection(TICKET_STATE_LABELS) if issue is not None else set()
        working = states not in ({"in-review"}, {"blocked"})
        item = active.setdefault(key, {"touches": [], "working": working})
        item["touches"] = list(set(item["touches"] + claim.get("touches", [])))
        item["working"] = item["working"] or working
    return active


def compute_ready_wave(
    all_issues: list[dict[str, Any]],
    parent_id: int,
    max_workers: int = 3,
    lookup: BlockerLookup | None = None,
    full: bool = False,
    claims: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Compute maximal conflict-free parallel wave for a parent spec issue.

    lookup fetches a blocker that is not among all_issues; a blocker it cannot find counts as open.
    """
    by_num: dict[int, dict[str, Any] | None] = {_issue_num(iss): iss for iss in all_issues}
    children = [iss for iss in all_issues if _extract_parent_from_issue(iss) == parent_id]
    publication_problem = _publication_problem(by_num.get(parent_id), children)
    open_children = [iss for iss in children if _issue_state(iss) != "closed"]

    needs_human: list[dict[str, Any]] = []
    needs_grilling: list[dict[str, Any]] = []
    in_progress: list[dict[str, Any]] = []
    in_review: list[dict[str, Any]] = []
    blocked: list[dict[str, Any]] = []
    not_ready: list[dict[str, Any]] = []
    waiting_on_blockers: list[dict[str, Any]] = []
    ready_candidates: list[dict[str, Any]] = []
    unresolved: set[int] = set()

    for iss in sorted(open_children, key=_issue_num):
        labels = _extract_labels(iss)
        entry = _wave_entry(iss, full)

        states = labels.intersection(TICKET_STATE_LABELS)
        if "needs-grilling" in labels or "needs-triage" in labels:
            needs_grilling.append(entry)
            continue
        if len(states) != 1:
            not_ready.append(entry)
            continue
        if "in-progress" in labels:
            in_progress.append(entry)
            continue
        if "in-review" in labels:
            in_review.append(entry)
            continue
        if "blocked" in labels:
            blocked.append(entry)
            continue
        if not labels.intersection({"ready-for-agent", "needs-human"}):
            not_ready.append(entry)
            continue

        open_blockers = []
        human_blockers = []
        for b_num in entry["blockers"]:
            b_iss = _blocker_issue(b_num, by_num, lookup)
            if b_iss is None:
                unresolved.add(b_num)
            if b_iss is None or _issue_state(b_iss) != "closed":
                open_blockers.append(b_num)
                if b_iss is not None and "needs-human" in _extract_labels(b_iss):
                    human_blockers.append(b_num)

        external_blockers = iss.get("_bong_external_blockers") or []
        if open_blockers or external_blockers:
            entry["open_blockers"] = open_blockers
            if external_blockers:
                entry["external_blockers"] = external_blockers
            if human_blockers:
                entry["blocked_by_human"] = human_blockers
            waiting_on_blockers.append(entry)
            continue

        if "needs-human" in labels:
            needs_human.append(entry)
        else:
            ready_candidates.append(entry)

    wave: list[dict[str, Any]] = []
    deferred_conflicts: list[dict[str, Any]] = []
    deferred_capacity: list[dict[str, Any]] = []

    # Tickets that are in progress, in review or blocked hold their Touches locks, so a new wave cannot collide with them.
    active = active_reservations(all_issues, claims or {}, lookup)
    active_touches = [item["touches"] for item in active.values()]
    active_workers = sum(item["working"] for item in active.values())

    for cand in ready_candidates:
        conflicts_with_active = str(cand["number"]) in active or any(paths_conflict(cand["touches"], t) for t in active_touches)
        conflicts_with_wave = any(paths_conflict(cand["touches"], picked["touches"]) for picked in wave)
        if conflicts_with_active or conflicts_with_wave:
            deferred_conflicts.append(cand)
        elif active_workers + len(wave) >= max_workers:
            deferred_capacity.append(cand)
        else:
            wave.append(cand)

    stalled = bool(open_children) and not any((wave, in_progress, in_review, needs_human, needs_grilling, not_ready))

    return {
        "parent": parent_id,
        "all_children_closed": len(children) > 0 and len(open_children) == 0 and not publication_problem,
        "publication_problem": publication_problem,
        "total_children": len(children),
        "open_children": len(open_children),
        "max_workers": max_workers,
        "stalled": stalled,
        "wave": wave,
        "deferred_conflicts": deferred_conflicts,
        "deferred_capacity": deferred_capacity,
        "waiting_on_blockers": waiting_on_blockers,
        "unresolved_blockers": sorted(unresolved),
        "needs_human": needs_human,
        "needs_grilling": needs_grilling,
        "in_progress": in_progress,
        "in_review": in_review,
        "blocked": blocked,
        "not_ready": not_ready,
    }


def _collect_issue_pages(
    fetch_page: Callable[[int], list[dict[str, Any]]],
    limit: int | None,
) -> list[dict[str, Any]]:
    """Fetch pages 1, 2, ... until a page adds no new issue or limit is reached; keep at most limit issues.

    A page shorter than the requested size does not stop the walk, because a server may cap the page size
    below the one asked for. The no-new-issue stop also covers a CLI whose --all flag returns every issue
    on each call.
    """
    seen: dict[int, dict[str, Any]] = {}
    page = 1
    while limit is None or len(seen) < limit:
        fresh = [iss for iss in fetch_page(page) if _issue_num(iss) not in seen]
        if not fresh:
            break
        for iss in fresh:
            seen[_issue_num(iss)] = iss
        page += 1
    return list(seen.values())[:limit]


def list_issues(config: dict[str, Any], repo_root: Path, state: str = "all", limit: int | None = None) -> list[dict[str, Any]]:
    """Fetch every issue for the state from gh, gt, or glab; limit, when given, caps the count."""
    platform, cli, repo, _ = get_remote_spec(config)
    if platform == "github":
        fields = "number,title,body,state,labels,blockedBy,parent,url"
        cap = GITHUB_ISSUE_LIMIT if limit is None else limit
        cmd = [cli, "issue", "list", "--state", state, "--limit", str(cap), "--json", fields]
        if repo:
            cmd.extend(["-R", repo])
        proc = run_cmd(cmd, cwd=repo_root)
        issues = json.loads(proc.stdout or "[]")
        if limit is None and len(issues) >= cap:
            raise RuntimeError(f"gh issue list returned {cap} issues, the fetch limit; the result may be truncated.")
        return issues

    if platform == "gitea":
        fields = "number,title,body,state,labels,url"

        def fetch_gitea(page: int) -> list[dict[str, Any]]:
            cmd = [
                cli, "issue", "list", "--no-input", "--state", state,
                "--limit", str(GITEA_PAGE_SIZE), "--page", str(page), "--json", fields,
            ]
            if repo:
                cmd.extend(["-R", repo])
            return json.loads(run_cmd(cmd, cwd=repo_root).stdout or "[]")

        return _collect_issue_pages(fetch_gitea, limit)

    if platform == "gitlab":

        def fetch_gitlab(page: int) -> list[dict[str, Any]]:
            cmd = [cli, "issue", "list", "--output", "json", "--per-page", str(GITLAB_PAGE_SIZE), "--page", str(page)]
            if state == "all":
                cmd.append("--all")
            elif state == "closed":
                cmd.append("--closed")
            if repo:
                cmd.extend(["-R", repo])
            return json.loads(run_cmd(cmd, cwd=repo_root).stdout or "[]")

        return _collect_issue_pages(fetch_gitlab, limit)

    raise ValueError(f"Unsupported platform: {platform}")


def list_triage_issues(all_issues: list[dict[str, Any]], parent: int | None = None) -> list[dict[str, Any]]:
    """Filter open issues needing triage or grilling."""
    out: list[dict[str, Any]] = []
    for iss in all_issues:
        if _issue_state(iss) == "closed" or (parent is not None and _extract_parent_from_issue(iss) != parent):
            continue
        labels = _extract_labels(iss)
        if "needs-triage" in labels or "needs-grilling" in labels or not (labels & TRIAGE_SKIP_LABELS):
            out.append(
                {
                    "number": _issue_num(iss),
                    "title": iss.get("title", ""),
                    "labels": sorted(labels),
                    "url": iss.get("url") or iss.get("web_url", ""),
                }
            )
    return sorted(out, key=lambda x: x["number"])


def ticket_view(config: dict[str, Any], repo_root: Path, ticket_id: str) -> dict[str, Any]:
    """Fetch single issue details JSON."""
    platform, cli, repo, _ = get_remote_spec(config)
    tid = ticket_id.lstrip("#")
    if platform == "github":
        cmd = [cli, "issue", "view", tid, "--json", "number,title,body,state,labels,blockedBy,parent,comments,url"]
    elif platform == "gitea":
        cmd = [cli, "issue", "view", tid, "--no-input", "--json", "number,title,body,state,labels,blocked_by,comments,url"]
    else:
        cmd = [cli, "issue", "view", tid, "--comments", "--output", "json"]
    if repo:
        cmd.extend(["-R", repo])
    proc = run_cmd(cmd, cwd=repo_root)
    issue = json.loads(proc.stdout or "{}")
    if platform == "gitlab":
        project = str(issue.get("project_id") or repo or normalize_remote_url(get_remote_spec(config)[3]).partition("/")[2])
        if not project:
            raise ValueError("Cannot identify GitLab project for native blockers")
        links: list[dict[str, Any]] = []
        seen: set[tuple[Any, ...]] = set()
        page = 1
        while True:
            endpoint = f"projects/{quote(project, safe='')}/issues/{tid}/links?per_page=100&page={page}"
            response = run_cmd([cli, "api", endpoint], cwd=repo_root)
            batch = json.loads(response.stdout or "[]")
            if not isinstance(batch, list):
                raise ValueError("GitLab issue links response is not a list")
            fresh = []
            for link in batch:
                if not isinstance(link, dict):
                    raise ValueError("Invalid GitLab issue link")
                key = (link.get("issue_link_id"), link.get("project_id"), link.get("iid"), link.get("link_type"))
                if key not in seen:
                    seen.add(key)
                    fresh.append(link)
            if not fresh:
                break
            links.extend(fresh)
            page += 1
        local = []
        external = []
        for link in links:
            if not isinstance(link, dict) or link.get("link_type") != "is_blocked_by":
                continue
            project_id = issue.get("project_id")
            same_project = project_id is not None and link.get("project_id") == project_id
            if project_id is None:
                from urllib.parse import urlparse
                url_path = urlparse(str(link.get("web_url", ""))).path.strip("/")
                same_project = url_path.startswith(project.strip("/") + "/-/issues/")
            if same_project and str(link.get("iid", "")).isdigit():
                local.append(int(link["iid"]))
            elif str(link.get("state", "")).lower() != "closed":
                external.append(link.get("web_url") or f"project {link.get('project_id')} issue {link.get('iid')}")
        issue["blocked_by"] = list(issue.get("blocked_by") or []) + local
        issue["_bong_external_blockers"] = external
    return issue


def ticket_comments(config: dict[str, Any], repo_root: Path, ticket_id: str) -> list[dict[str, Any]]:
    """Comments of one issue on Gitea, where `issue view --json comments` gives only a count."""
    _, cli, repo, _ = get_remote_spec(config)
    tid = ticket_id.lstrip("#")
    cmd = [
        cli, "issue", "comment", "list", tid, "--no-input",
        "--limit", str(GITEA_COMMENT_LIMIT), "--json", "author,body,created_at,url",
    ]
    if repo:
        cmd.extend(["-R", repo])
    proc = run_cmd(cmd, cwd=repo_root)
    comments = json.loads(proc.stdout or "[]")
    if not isinstance(comments, list):
        raise ValueError(f"comment list for issue #{tid} is not a JSON list")
    return comments


def _add_gitea_comments(config: dict[str, Any], repo_root: Path, tid: str, raw: dict[str, Any]) -> None:
    """Replace the view's comment count with the comment list; a failed listing keeps the view and says why."""
    try:
        raw["comments"] = ticket_comments(config, repo_root, tid)
    except (RuntimeError, ValueError) as exc:
        raw["comments_error"] = f"could not list the comments of issue #{tid}: {exc}"


def ticket_brief(issue: dict[str, Any]) -> dict[str, Any]:
    """Return the default ticket-view row: no body or comments."""
    brief: dict[str, Any] = {
        "number": _issue_num(issue),
        "title": issue.get("title", ""),
        "labels": sorted(_extract_labels(issue)),
        "touches": _extract_touches_from_issue(issue),
        "blockers": _extract_blockers_from_issue(issue),
    }
    if "state" in issue:
        brief["state"] = issue["state"]
    return brief


def issue_lookup(config: dict[str, Any], repo_root: Path) -> BlockerLookup:
    """Return a lookup that fetches one issue by number, or None when the tracker cannot find it."""

    def lookup(num: int) -> dict[str, Any] | None:
        try:
            return ticket_view(config, repo_root, str(num))
        except (RuntimeError, ValueError):
            return None

    return lookup


def build_label_edit_cmd(
    platform: str,
    cli: str,
    repo: str,
    tid: str,
    add_labels: list[str],
    remove_labels: list[str],
) -> list[str]:
    """Build the one-call label edit on an issue for gh, gt, or glab."""
    if platform == "github":
        cmd = [cli, "issue", "edit", tid]
        for lbl in add_labels:
            cmd.extend(["--add-label", lbl])
        for lbl in remove_labels:
            cmd.extend(["--remove-label", lbl])
    elif platform == "gitea":
        cmd = [cli, "issue", "edit", tid, "--no-input"]
        for lbl in add_labels:
            cmd.extend(["--add-label", lbl])
        for lbl in remove_labels:
            cmd.extend(["--remove-label", lbl])
    elif platform == "gitlab":
        cmd = [cli, "issue", "update", tid]
        if add_labels:
            cmd.extend(["--label", ",".join(add_labels)])
        if remove_labels:
            cmd.extend(["--unlabel", ",".join(remove_labels)])
    else:
        raise ValueError(f"Unsupported platform: {platform}")
    if repo:
        cmd.extend(["-R", repo])
    return cmd


def ticket_label(
    config: dict[str, Any],
    repo_root: Path,
    ticket_id: str,
    add_labels: list[str],
    remove_labels: list[str],
) -> dict[str, Any]:
    """Add or remove labels on an issue."""
    verify_remote_lock(config, repo_root)
    platform, cli, repo, _ = get_remote_spec(config)
    tid = ticket_id.lstrip("#")
    if not add_labels and not remove_labels:
        raise ValueError("Provide at least one --add or --remove label.")

    run_cmd(build_label_edit_cmd(platform, cli, repo, tid, add_labels, remove_labels), cwd=repo_root)
    return {"ticket": int(tid), "added": add_labels, "removed": remove_labels}


def ticket_state(
    config: dict[str, Any],
    repo_root: Path,
    ticket_id: str,
    state: str,
    *,
    state_path: str = DEFAULT_STATE_PATH,
    approved: bool = False,
) -> dict[str, Any]:
    """Set one workflow state label and remove the other state labels and needs-triage in one edit call.

    ready-for-agent sends the issue text to a worker, so it needs the user's approved decision ready-<T> for the
    ticket as it reads now (require_ticket_decision). approved is for internal callers that already hold the
    user's approval, such as release-ticket; the CLI never passes it.
    """
    if state not in TICKET_STATE_LABELS:
        raise ValueError(f"Unknown ticket state {state!r}; expected one of {', '.join(TICKET_STATE_LABELS)}.")
    tid = validate_id(ticket_id)
    if state == READY_STATE and not approved:
        verify_remote_lock(config, repo_root)
        issue = ticket_view(config, repo_root, tid)
        question = (
            f"Mark ticket #{tid} ready-for-agent, so a worker gets its body as ticket-view {tid} --full shows it "
            "and its Verification command runs at the gate?"
        )
        require_ticket_decision(
            repo_root, state_path, tid, issue, READY_DECISION, question, "ticket-state ready-for-agent"
        )
    # A ticket that has a state has been triaged, so needs-triage goes in the same edit.
    others = [lbl for lbl in TICKET_STATE_LABELS if lbl != state] + ["needs-triage"]
    ticket_label(config, repo_root, tid, [state], others)
    return {"status": "ok", "issue": tid, "state": state}


def _read_text_arg(body: str | None, body_file: str | None) -> str:
    if body is not None:
        return body
    if body_file is not None:
        return Path(body_file).read_text(encoding="utf-8")
    return ""


def build_issue_edit_cmd(
    platform: str,
    cli: str,
    repo: str,
    tid: str,
    title: str | None = None,
    body_text: str | None = None,
) -> tuple[list[str], str | None]:
    """Return (command, stdin_text) to edit an issue's title and/or body on gh, gt, or glab."""
    if platform == "github":
        cmd = [cli, "issue", "edit", tid]
        stdin_text = body_text
        if title is not None:
            cmd.extend(["--title", title])
        if body_text is not None:
            cmd.extend(["--body-file", "-"])
    elif platform == "gitea":
        cmd = [cli, "issue", "edit", tid, "--no-input"]
        stdin_text = body_text
        if title is not None:
            cmd.extend(["--title", title])
        if body_text is not None:
            cmd.extend(["--body-file", "-"])
    elif platform == "gitlab":
        cmd = [cli, "issue", "update", tid]
        stdin_text = None
        if title is not None:
            cmd.extend(["--title", title])
        if body_text is not None:
            cmd.extend(["--description", body_text])
    else:
        raise ValueError(f"Unsupported platform: {platform}")
    if repo:
        cmd.extend(["-R", repo])
    return cmd, stdin_text


def ticket_edit(
    config: dict[str, Any],
    repo_root: Path,
    ticket_id: str,
    title: str | None = None,
    body_text: str | None = None,
) -> dict[str, Any]:
    """Update an issue's title and/or body on the locked tracker."""
    tid = validate_id(ticket_id)
    if title is None and body_text is None:
        raise ValueError("Provide --title, --body, or --body-file.")
    if title is not None and not title.strip():
        raise ValueError("--title must not be empty.")
    verify_remote_lock(config, repo_root)
    platform, cli, repo, _ = get_remote_spec(config)
    if body_text is not None:
        old = _masked_issue_body(ticket_view(config, repo_root, tid))
        managed = re.findall(r"(?m)^<!-- bong-(?:publication|expected-tickets): .*? -->$", old)
        incoming = re.findall(r"(?m)^<!-- bong-(?:publication|expected-tickets): .*? -->$", "\n".join(_masked_lines(body_text.splitlines())))
        restored = (len(managed) == 1 and re.fullmatch(r"<!-- bong-publication: [0-9a-f]{32}:parent -->", managed[0])
                    and len(incoming) == 2 and incoming[0] == managed[0]
                    and incoming[1].startswith("<!-- bong-expected-tickets: "))
        if restored:
            try:
                ids = json.loads(incoming[1][len("<!-- bong-expected-tickets: "):-4])
            except ValueError:
                ids = None
            if not isinstance(ids, list) or not ids or any(not isinstance(t, str) or t == "parent" or not re.fullmatch(r"[A-Za-z0-9._-]+", t) for t in ids) or len(set(ids)) != len(ids):
                raise ValueError("The restored parent manifest must contain the approved nonempty list of unique ticket IDs.")
        restored_child = (not managed and len(incoming) == 1 and
                          re.fullmatch(r"<!-- bong-publication: [0-9a-f]{32}:(?!parent -->)[A-Za-z0-9._-]+ -->", incoming[0]))
        if incoming and incoming != managed and not restored and not restored_child:
            raise ValueError("Publication identity and manifest are managed metadata; preserve the existing markers when editing.")
        if managed and not incoming:
            body_text = "\n".join(managed) + "\n\n" + body_text
    cmd, stdin_text = build_issue_edit_cmd(platform, cli, repo, tid, title=title, body_text=body_text)
    run_cmd(cmd, cwd=repo_root, input_text=stdin_text)
    return {"ticket": int(tid), "edited": True}


def ticket_comment(config: dict[str, Any], repo_root: Path, ticket_id: str, body_text: str) -> dict[str, Any]:
    """Post a comment to an issue."""
    verify_remote_lock(config, repo_root)
    platform, cli, repo, _ = get_remote_spec(config)
    tid = ticket_id.lstrip("#")
    if platform == "github":
        cmd = [cli, "issue", "comment", tid, "--body-file", "-"]
        if repo:
            cmd.extend(["-R", repo])
        run_cmd(cmd, cwd=repo_root, input_text=body_text)
    elif platform == "gitea":
        cmd = [cli, "issue", "comment", tid, "--no-input", "--body-file", "-"]
        if repo:
            cmd.extend(["-R", repo])
        run_cmd(cmd, cwd=repo_root, input_text=body_text)
    else:
        cmd = [cli, "issue", "note", tid, "--message", body_text]
        if repo:
            cmd.extend(["-R", repo])
        run_cmd(cmd, cwd=repo_root)
    return {"ticket": int(tid), "commented": True}


class EvidenceError(ValueError):
    """ticket_close refused: the ticket's evidence files or rule results do not pass at its head."""

    def __init__(self, ticket: str, problems: list[str]) -> None:
        super().__init__(f"Refusing to close ticket #{ticket}: " + "; ".join(problems))
        self.ticket = ticket
        self.problems = problems


class DecisionRequiredError(EvidenceError):
    """A command refused until the user approves decision (key, revision, question) under spec parent."""

    def __init__(self, ticket: str, problems: list[str], decision: dict[str, Any]) -> None:
        super().__init__(ticket, problems)
        self.decision = decision


# Decision keys and revision prefixes the tracker computes and enforces itself, per ticket.
CLOSE_DECISION = ("human", "close")
READY_DECISION = ("ready", "ready")


def ticket_revision(prefix: str, tid: str, issue: dict[str, Any]) -> str:
    """<prefix>-<12 hex>: a hash of the ticket number, title and raw body, so an edit voids an earlier approval."""
    body = str(issue.get("body") or issue.get("description") or "")
    inputs = [int(tid), str(issue.get("title") or ""), body]
    return f"{prefix}-{hashlib.sha256(json.dumps(inputs, ensure_ascii=True).encode('ascii')).hexdigest()[:12]}"


def require_ticket_decision(
    repo_root: Path,
    state_path: str,
    tid: str,
    issue: dict[str, Any],
    kind: tuple[str, str],
    question: str,
    command: str,
) -> None:
    """Raise DecisionRequiredError unless decision <key>-<tid> is approved for the live ticket's revision.

    The decision is looked up under any spec, as bong_herdr._approved does. The refusal names the spec to open it
    under: the ticket's parent, or the ticket's own number when it has none.
    """
    from bong_herdr import _approved

    key, revision = f"{kind[0]}-{tid}", ticket_revision(kind[1], tid, issue)
    if _approved(load_state(state_path, repo_root), key, revision):
        return
    parent = _extract_parent_from_issue(issue) or int(tid)
    problem = (
        f"{command} needs the user's recorded approval for ticket #{tid} as it reads now. Open decision {key} "
        f"revision {revision} under spec #{parent} with decision-open, ask the user and record the answer; "
        f"approve lets {command} continue"
    )
    raise DecisionRequiredError(
        tid, [problem], {"parent": parent, "key": key, "revision": revision, "question": question}
    )


def _rule_evidence_problems(
    config: dict[str, Any], repo_root: Path, tid: str, head: str, issue: dict[str, Any] | None = None
) -> list[str]:
    """Problems that block closing a ticket at head: the rules file, the evidence files and the rule results.

    This is the check land-ticket and close-wave make (bong_flow), read from the main checkout's rules. Only the
    must rules the ticket's gate ran under bind the rule results. The issue, when read, gives the review depth of
    legacy evidence that recorded no brief.
    """
    # bong_flow imports this module when it loads, so it is imported here, when both are loaded.
    import bong_flow

    parsed = bong_flow.load_rules(repo_root)
    try:
        applied = bong_flow._ticket_applying_must(config, repo_root, int(tid), parsed)
    except (RuntimeError, ValueError, OSError) as exc:
        return [f"cannot read ticket #{tid} for its Touches: {bong_flow._one_line(exc)}"]
    live = bong_flow._issue_brief(issue, config) if issue is not None else None
    return bong_flow._historical_evidence_problems(repo_root, int(tid), head, parsed, applied, live)


def _in_spec_branch(repo_root: Path, head: str, branch: str | None = None) -> bool:
    """True when the commit is in branch (bong/spec-<N>) or, without one, in any local bong/spec-* branch."""
    pattern = branch or "bong/spec-*"
    return bool(run_cmd(["git", "branch", "--list", pattern, "--contains", head], cwd=repo_root).stdout.strip())


def _is_parent_spec(issue: dict[str, Any]) -> bool:
    return PARENT_SPEC_LABEL in _extract_labels(issue)


def _issue_or_error(config: dict[str, Any], repo_root: Path, tid: str) -> tuple[dict[str, Any] | None, str]:
    """The issue a close acts on, or None with the reason it could not be read."""
    try:
        return ticket_view(config, repo_root, tid), ""
    except (RuntimeError, ValueError, OSError) as exc:
        return None, str(exc)


def _landing_spec_branch(
    tid: str, parent: str | int | None, issue: dict[str, Any] | None, read_error: str
) -> str | None:
    """The bong/spec-<P> a ticket must be landed in to close: P from the caller, else from its issue; None if neither.

    Only close_wave passes a parent, after bong_flow._not_closable has checked that the issue names it. The CLI
    never does, so it reads the parent from the issue, which an unreadable issue refuses.
    """
    if parent is not None:
        return f"bong/spec-{validate_id(parent)}"
    if issue is None:
        raise EvidenceError(tid, [f"cannot read ticket #{tid} for its parent: {read_error}"])
    named = _extract_parent_from_issue(issue)
    return None if named is None else f"bong/spec-{named}"


def _check_ticket_evidence(
    config: dict[str, Any],
    repo_root: Path,
    tid: str,
    parent: str | int | None,
    issue: dict[str, Any] | None,
    read_error: str,
) -> str:
    """Return the head of bong/ticket-<tid> when its evidence, rule results and landing pass; raise EvidenceError."""
    branch = f"bong/ticket-{tid}"
    if not _ref_exists(repo_root, f"refs/heads/{branch}"):
        raise EvidenceError(
            tid,
            [f"ticket branch {branch} was not found; a ticket without code needs --no-evidence \"<reason>\""],
        )
    head = ticket_head_sha(repo_root, tid)
    problems = _rule_evidence_problems(config, repo_root, tid, head, issue)
    if problems:
        raise EvidenceError(tid, problems)
    spec = _landing_spec_branch(tid, parent, issue, read_error)
    if spec is None and not _in_spec_branch(repo_root, head):
        raise EvidenceError(tid, ["ticket branch is not merged into its spec branch; run land-ticket"])
    if spec is not None and not _in_spec_branch(repo_root, head, spec):
        raise EvidenceError(tid, [f"ticket branch bong/ticket-{tid} is not merged into {spec}; run land-ticket"])
    return head


def _clear_state_labels(config: dict[str, Any], repo_root: Path, tid: str) -> dict[str, str]:
    """Remove every workflow state label and needs-triage from a closed issue in one edit, and report the outcome.

    The ticket is already closed when this runs, so a failed edit is reported ("labels": "failed") and not raised.
    The caller has already verified the remote lock.
    """
    platform, cli, repo, _ = get_remote_spec(config)
    cmd = build_label_edit_cmd(platform, cli, repo, tid, [], [*TICKET_STATE_LABELS, "needs-triage"])
    try:
        run_cmd(cmd, cwd=repo_root)
    except (RuntimeError, OSError) as exc:
        return {"labels": "failed", "labels_error": str(exc)}
    return {"labels": "cleared"}


def _open_prototype_dependents(
    issues: list[dict[str, Any]], ticket: int, parent: int | None,
) -> list[int]:
    """Find direct and indirect open dependents in the prototype's spec."""
    downstream: dict[int, list[int]] = defaultdict(list)
    for issue in issues:
        if _issue_state(issue) == "closed" or _extract_parent_from_issue(issue) != parent:
            continue
        number = _issue_num(issue)
        for blocker in _extract_blockers_from_issue(issue):
            downstream[blocker].append(number)
    affected = {ticket}
    pending = deque([ticket])
    while pending:
        for number in downstream.get(pending.popleft(), []):
            if number not in affected:
                affected.add(number)
                pending.append(number)
    return sorted(affected - {ticket})


def _design_blob(path: Path, checkout: Path) -> str:
    """Hash the file as Git would stage it at docs/design.md, including line-ending conversion."""
    result = run_cmd(
        ["git", "hash-object", "--path=docs/design.md", "--", str(path)],
        cwd=checkout,
    )
    return result.stdout.strip()


def _verify_prototype_design(
    config: dict[str, Any],
    repo_root: Path,
    tid: str,
    issue: dict[str, Any],
    approved_design: str | None,
    config_path: str,
) -> dict[str, Any]:
    """Check approved design against the committed UI base and already-existing dependent worktrees."""
    from bong_worktree import (
        _branch_exists,
        _checked_out_worktrees,
        _default_base_branch,
        _spec_branch,
        _spec_worktree,
        _ticket_branch,
        _ticket_worktree,
    )

    design_path = "docs/design.md"
    approved = repo_root / (approved_design if approved_design is not None else design_path)
    if not approved.is_file():
        raise EvidenceError(tid, [f"Approved design file {approved} is missing; supply it with --approved-design."])
    approved_bytes = approved.read_bytes()
    design = approved_bytes.decode("utf-8")
    header_lines: list[str] = []
    for line in _masked_lines(design.splitlines()):
        if re.match(r"\s*##\s+", line):
            break
        header_lines.append(line)
    status_lines = [line.strip() for line in header_lines if re.match(r"\s*Status\s*:", line, re.I)]
    if status_lines != ["Status: active"]:
        raise EvidenceError(tid, [f"Approved design {approved} must contain exactly one explicit Status: active line."])
    hashed = subprocess.run(
        ["git", "hash-object", "--path=docs/design.md", "--stdin"],
        cwd=repo_root,
        input=approved_bytes,
        capture_output=True,
    )
    if hashed.returncode != 0:
        raise EvidenceError(tid, [f"Cannot hash approved design {approved}: {hashed.stderr.decode(errors='replace').strip()}"])
    blob = hashed.stdout.decode("ascii").strip()

    parent = _extract_parent_from_issue(issue)
    spec_branch = _spec_branch(parent) if parent is not None else None
    active_spec = spec_branch is not None and _branch_exists(repo_root, spec_branch)
    base = f"refs/heads/{spec_branch}" if active_spec else _default_base_branch(repo_root, config_path)
    refs = [base]
    branches = {spec_branch} if active_spec else set()
    checkouts = _checked_out_worktrees(repo_root)
    problems = []
    if parent is not None:
        spec_path = _spec_worktree(repo_root, parent).resolve()
        if (spec_path.exists() or spec_path in checkouts) and (
            checkouts.get(spec_path) != spec_branch or not (spec_path / ".git").exists()
        ):
            problems.append(f"{spec_path} must check out {spec_branch}; restore that worktree before closing the prototype.")
    issues = list_issues(config, repo_root, state="open")
    if get_remote_spec(config)[0] in {"gitea", "gitlab"}:
        # List responses can omit native links, including a parent used to select candidates.
        hydrated = []
        for candidate in issues:
            number = _issue_num(candidate)
            if number == int(tid):
                hydrated.append(issue)
                continue
            candidate_parent = _extract_parent_from_issue(candidate)
            if candidate_parent is not None and candidate_parent != parent:
                continue
            try:
                full = ticket_view(config, repo_root, str(number))
            except (RuntimeError, ValueError, OSError) as exc:
                raise EvidenceError(tid, [f"Cannot inspect native dependencies for ticket #{number}: {exc}"]) from exc
            hydrated.append(full)
        issues = hydrated
    for dependent in _open_prototype_dependents(issues, int(tid), parent):
        branch = _ticket_branch(dependent)
        path = _ticket_worktree(repo_root, dependent).resolve()
        if _branch_exists(repo_root, branch):
            refs.append(f"refs/heads/{branch}")
            branches.add(branch)
        if (path.exists() or path in checkouts) and (
            checkouts.get(path) != branch or not (path / ".git").exists()
        ):
            problems.append(f"{path} must check out {branch}; restore that worktree before closing the prototype.")

    for ref in refs:
        source = f"{ref}:{design_path}"
        committed = run_cmd(["git", "rev-parse", "--verify", source], cwd=repo_root, check=False)
        if committed.returncode != 0:
            problems.append(f"{source} is missing; commit or integrate the approved design on {ref}.")
        elif committed.stdout.strip() != blob:
            problems.append(f"{source} differs from the approved design; integrate the approved design on {ref}.")

    worktrees = []
    for checkout, branch in sorted(checkouts.items()):
        if branch not in branches:
            continue
        path = checkout / design_path
        worktrees.append(str(checkout))
        if not path.is_file() or path.is_symlink():
            problems.append(f"{path} is missing or not a regular file; restore the approved design in this worktree.")
        elif _design_blob(path, checkout) != blob:
            problems.append(f"{path} differs from the approved design; update this worktree.")
    if problems:
        raise EvidenceError(tid, problems)
    return {"blob": blob, "refs": refs, "worktrees": worktrees}


def _require_prototype_approval(repo_root: Path, state_path: str, tid: str, issue: dict[str, Any],
                                approved_design: str | None, blob: str) -> None:
    """Bind a saved preview decision to the current preview, or explicitly approve a manual design snapshot."""
    from bong_flow import current_decision

    parent = _extract_parent_from_issue(issue) or int(tid)
    state = load_state(state_path, repo_root)
    current = current_decision(state, parent, f"prototype-{tid}")
    text = (repo_root / (approved_design or "docs/design.md")).read_text(encoding="utf-8")
    section = re.sub(r"<!--.*?-->", "", _section(text, "Approved Prototype"), flags=re.DOTALL)
    section = "\n".join(_masked_lines(section.splitlines()))
    paths = re.findall(r"(?:`|(?<![\w/]))(\.bong/prototypes/[^`\s)]+)", section)
    explicit = re.search(r"(?im)^\s*(?:-\s*)?Preview:\s*`?([^`\s]+)", section)
    if explicit:
        paths.insert(0, explicit.group(1))
    paths = list(dict.fromkeys(paths))
    if len(paths) > 1:
        raise EvidenceError(tid, ["Record exactly one preview entry point so its approval can be verified."])
    if current is not None or paths:
        if not paths:
            raise EvidenceError(tid, ["Record the approved preview path in the Approved Prototype section before closing."])
        preview = (repo_root / paths[0]).resolve()
        if not preview.is_file() or not preview.is_relative_to(repo_root.resolve()):
            raise EvidenceError(tid, [f"Approved preview {paths[0]} is missing or outside the repository; restore it before closing."])
        revision = run_cmd(["git", "hash-object", "--no-filters", "--", str(preview)], cwd=repo_root).stdout.strip()
        commit = re.search(r"(?im)^\s*(?:-\s*)?Preview commit:\s*`?([0-9a-f]{40,64})`?\s*$", section)
        if commit:
            revision = run_cmd(["git", "rev-parse", "--verify", f"{commit.group(1)}^{{commit}}"], cwd=repo_root).stdout.strip()
            # Verify the entry point itself, including ignored paths, and every tracked dependency.
            rel = str(preview.relative_to(repo_root.resolve()))
            entry = run_cmd(["git", "rev-parse", "--verify", f"{revision}:{rel}"], cwd=repo_root, check=False)
            if entry.returncode or entry.stdout.strip() != run_cmd(
                ["git", "hash-object", "--", str(preview)], cwd=repo_root
            ).stdout.strip():
                raise EvidenceError(tid, ["Preview entry point is absent from or differs from the approved commit."])
            excludes = [":(exclude)docs/design.md", ":(exclude)docs/context.md"]
            diff = run_cmd(["git", "diff", "--quiet", revision, "--", ".", *excludes],
                           cwd=repo_root, check=False)
            untracked = run_cmd(["git", "ls-files", "--others", "--exclude-standard", "--", ".", *excludes, ":(exclude).bong/**"],
                                cwd=repo_root, check=False)
            if diff.returncode != 0 or untracked.returncode != 0 or untracked.stdout.strip():
                raise EvidenceError(tid, ["Preview implementation or dependencies differ from the approved commit; approve a new revision."])

        if current is None or current["revision"] != revision or current["answer"] != "approve":
            raise EvidenceError(tid, [f"prototype-{tid} needs the user's approval of current preview revision {revision}; open or replace the decision and record approval."])
        return

    key, revision = f"prototype-manual-{tid}", f"design-{blob}"
    question = f"Approve the manual or dynamic prototype for ticket #{tid} and its locked docs/design.md blob {blob}?"
    decision = current_decision(state, parent, key)
    if decision is None or decision["revision"] != revision or decision["answer"] != "approve":
        raise DecisionRequiredError(tid, [f"Manual prototype approval requires decision {key} revision {revision}."],
                                    {"parent": parent, "key": key, "revision": revision, "question": question})


def ticket_close(
    config: dict[str, Any],
    repo_root: Path,
    ticket_id: str,
    verified: bool,
    comment_text: str = "",
    no_evidence: str | None = None,
    parent: str | int | None = None,
    approved_design: str | None = None,
    config_path: str = DEFAULT_CONFIG_PATH,
    state_path: str = DEFAULT_STATE_PATH,
) -> dict[str, Any]:
    """Close an issue ONLY when --verified is asserted and its evidence passes, or no_evidence gives a reason.

    parent is the spec whose branch must contain the ticket head. Only close_wave passes it, and it has already
    checked that the issue names that parent (bong_flow._not_closable); without it, the issue's parent is read.

    no_evidence on a prototype ticket rests on the approved design check. On any other ticket it needs the user's
    approved decision human-<T> for the ticket's current revision (require_ticket_decision).

    The close command runs first; a failed close leaves no label edit and no comment. Then one label edit removes
    every workflow state label and needs-triage, and the closing comment goes last. A failed label edit is reported
    in the result ("labels": "failed", with "labels_error") and not raised. A failed comment is reported in the
    result ("comment": "failed") and not raised. The ticket is already closed by then, and a raise would make the
    caller retry the close.
    """
    if not verified:
        raise ValueError("Refusing to close ticket without --verified flag after passing checks and bong-review.")
    tid = validate_id(ticket_id)
    reason = None
    if no_evidence is not None:
        reason = no_evidence.strip()
        if not reason:
            raise ValueError(f"--no-evidence needs a non-empty reason; got {no_evidence!r}.")
    verify_remote_lock(config, repo_root)
    platform, cli, repo, _ = get_remote_spec(config)
    issue, read_error = _issue_or_error(config, repo_root, tid)
    if issue is None:
        raise EvidenceError(tid, [f"cannot read ticket #{tid}: {read_error}"])
    if _is_parent_spec(issue):
        raise EvidenceError(tid, [PARENT_SPEC_REFUSAL.format(number=tid)])

    design = None
    if "prototype" in _extract_labels(issue):
        try:
            design = _verify_prototype_design(config, repo_root, tid, issue, approved_design, config_path)
            _require_prototype_approval(repo_root, state_path, tid, issue, approved_design, design["blob"])
        except EvidenceError:
            raise
        except (RuntimeError, ValueError, OSError) as exc:
            raise EvidenceError(tid, [f"Cannot verify approved design: {exc}"]) from exc
    elif approved_design is not None:
        raise EvidenceError(tid, ["--approved-design only applies to prototype tickets."])
    elif reason is not None:
        # Outside the prototype gate, only the user can say a ticket is done without evidence.
        # The question carries no tracker text: it is passed on a command line and shown to the user as is.
        question = (
            f"Close ticket #{tid}, as ticket-view {tid} --full shows it, as verified without evidence files? "
            "Approve only if its work is done and checked another way: a human step, a duplicate, a fix in "
            "another commit, or a landed merge whose evidence is missing."
        )
        require_ticket_decision(
            repo_root, state_path, tid, issue, CLOSE_DECISION, question, "ticket-close --no-evidence"
        )

    if reason is None:
        evidence: dict[str, Any] = {
            "evidence": "checked",
            "head_sha": _check_ticket_evidence(config, repo_root, tid, parent, issue, read_error),
        }
    else:
        evidence = {"evidence": "skipped"}

    if platform == "github":
        cmd = [cli, "issue", "close", tid]
    elif platform == "gitea":
        cmd = [cli, "issue", "close", tid, "--no-input"]
    else:
        cmd = [cli, "issue", "close", tid]
    if repo:
        cmd.extend(["-R", repo])
    run_cmd(cmd, cwd=repo_root)

    result: dict[str, Any] = {"ticket": int(tid), "closed": True, "verified": True, **evidence}
    result.update(_clear_state_labels(config, repo_root, tid))
    lines = [comment_text] if comment_text else []
    if reason is not None:
        lines.append(f"Closed without evidence files: {reason}")
    if design is not None:
        result["prototype_design"] = design
        refs = ", ".join(design["refs"])
        worktrees = f" and {len(design['worktrees'])} checked-out worktree(s)" if design["worktrees"] else ""
        lines.append(f"Verified approved docs/design.md (blob {design['blob']}) on {refs}{worktrees}.")
    body = "\n".join(lines)
    if not body:
        return {**result, "comment": "none"}
    try:
        ticket_comment(config, repo_root, tid, body)
    except Exception as exc:
        return {**result, "comment": "failed", "comment_error": str(exc)}
    return {**result, "comment": "posted"}


def build_pr_create_cmd(
    platform: str,
    cli: str,
    repo: str,
    base: str,
    head: str,
    title: str,
    body_file: str,
    body_text: str,
    draft: bool,
) -> list[str]:
    """Build the command that opens a pull request (gh, gt) or merge request (glab) from head into base.

    gh and gt read the body from body_file. glab gets the text in --description, because no body-file
    flag is known for it.
    """
    if platform == "github":
        cmd = [cli, "pr", "create", "--base", base, "--head", head, "--title", title, "--body-file", body_file]
    elif platform == "gitea":
        cmd = [
            cli, "pr", "create", "--base", base, "--head", head, "--title", title,
            "--body-file", body_file, "--no-input",
        ]
    elif platform == "gitlab":
        # Unverified: glab is not installed on the machine these flags were written on. They follow the glab
        # documentation for `glab mr create`; check them against `glab mr create --help` before relying on them.
        cmd = [
            cli, "mr", "create", "--source-branch", head, "--target-branch", base, "--title", title,
            "--description", body_text, "--yes",
        ]
    else:
        raise ValueError(f"Unsupported platform: {platform}")
    if draft:
        cmd.append("--draft")
    if repo:
        cmd.extend(["-R", repo])
    return cmd


FINISH_SPEC_LABEL = "awaiting-merge"


def _remote_base(config: dict[str, Any]) -> str:
    base = str((config.get("remote") or {}).get("branch", "")).strip()
    if not base:
        raise ValueError("Config remote.branch is missing; finish-spec needs the base branch a spec merges into.")
    return base


def _ref_exists(repo_root: Path, ref: str) -> bool:
    return run_cmd(["git", "show-ref", "--verify", "--quiet", ref], cwd=repo_root, check=False).returncode == 0


def _base_ref(repo_root: Path, base: str) -> str:
    """origin/<base> when that remote-tracking ref exists, else the local branch <base>."""
    if _ref_exists(repo_root, f"refs/remotes/origin/{base}"):
        return f"origin/{base}"
    if _ref_exists(repo_root, f"refs/heads/{base}"):
        return base
    raise RuntimeError(f"Base branch {base!r} not found as origin/{base} or as a local branch.")


def _spec_children(config: dict[str, Any], repo_root: Path, parent: int) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """Return (open, closed) child issues of the parent, from one listing of every issue."""
    children = [iss for iss in list_issues(config, repo_root, state="all") if _extract_parent_from_issue(iss) == parent]
    closed = [iss for iss in children if _issue_state(iss) == "closed"]
    still_open = [iss for iss in children if _issue_state(iss) != "closed"]
    return still_open, closed


def _pr_body(parent: int, closed_children: list[dict[str, Any]]) -> str:
    lines = [f"Closes #{parent}", ""]
    lines.extend(f"- #{_issue_num(iss)} {iss.get('title', '')}" for iss in sorted(closed_children, key=_issue_num))
    return "\n".join(lines).rstrip() + "\n"


def _pr_title(config: dict[str, Any], repo_root: Path, parent: str, title: str | None) -> str:
    if title is not None:
        if not title.strip():
            raise ValueError("--title must not be empty.")
        return title.strip()
    parent_title = str(ticket_view(config, repo_root, parent).get("title") or "").strip()
    if not parent_title:
        raise ValueError(f"Parent issue #{parent} has no title; pass --title.")
    return parent_title


def _last_url(stdout: str) -> str:
    urls = [line.strip() for line in stdout.splitlines() if line.strip().startswith("http")]
    return urls[-1] if urls else ""


def _create_pr(
    platform: str,
    cli: str,
    repo: str,
    base: str,
    head: str,
    title: str,
    body: str,
    draft: bool,
    repo_root: Path,
) -> tuple[str, str]:
    """Open the request. Return (pr, url): pr is the URL, "exists" when it was already open, or "created" when no URL was printed."""
    with tempfile.NamedTemporaryFile("w", encoding="utf-8", suffix=".md", delete=False) as handle:
        handle.write(body)
        body_path = handle.name
    try:
        cmd = build_pr_create_cmd(platform, cli, repo, base, head, title, body_path, body, draft)
        proc = run_cmd(cmd, cwd=repo_root, check=False)
    finally:
        Path(body_path).unlink(missing_ok=True)
    if proc.returncode != 0:
        if "already exists" in f"{proc.stdout or ''}\n{proc.stderr or ''}".lower():
            return "exists", ""
        detail = error_detail(proc)
        raise RuntimeError(f"Pull request create failed ({proc.returncode}): {' '.join(cmd)}\n{detail}")
    url = _last_url(proc.stdout or "")
    return (url or "created"), url


def _finish_comment(branch: str, pr: str, url: str) -> str:
    if pr == "skipped":
        return f"Spec branch {branch} pushed; no pull request opened (--no-pr)."
    if url:
        return f"Spec branch {branch} pushed; pull request {url} waits for a person to merge."
    return f"Spec branch {branch} pushed; its pull request waits for a person to merge."


def _publish_approval(
    head: str, branch: str, base: str, lock: dict[str, str], no_pr: bool,
    draft: bool, title: str | None, body: str,
) -> dict[str, str]:
    destination = lock["normalized_origin"]
    operation = "push only" if no_pr else f"open a {'draft ' if draft else ''}pull request into {base}"
    question = f"Publish {branch} at {head} to {destination} ({operation})?"
    inputs = [head, branch, base, destination, lock["platform"], lock["repo"], no_pr, draft, title, body]
    revision = hashlib.sha256(json.dumps(inputs, ensure_ascii=True).encode("ascii")).hexdigest()
    return {"key": "publish", "head_sha": head, "revision": revision, "question": question}


def finish_spec(
    config: dict[str, Any],
    repo_root: Path,
    parent_id: str | int,
    no_pr: bool = False,
    dry_run: bool = False,
    title: str | None = None,
    draft: bool = False,
    approval: str | None = None,
    no_approval: bool = False,
    state_path: str = DEFAULT_STATE_PATH,
    config_path: str = DEFAULT_CONFIG_PATH,
) -> dict[str, Any]:
    """Push bong/spec-<parent> and open a pull request into remote.branch; the parent gets awaiting-merge and stays open.

    Nothing here closes the parent. The merge of the pull request closes it through the body's "Closes #<parent>".
    A refusal (an open child, no commits ahead of the base, or missing publication approval) pushes nothing.
    Pass approval=<revision> matching a recorded approved publish decision, or no_approval=True for manual CLI runs.
    dry_run runs only the read-only steps. The parent gets a comment only when this run opened the pull request
    (with no_pr, when the parent did not yet carry awaiting-merge), so a rerun posts nothing new; the result's
    "comment" says "posted" or "skipped".
    """
    if approval is not None and no_approval:
        raise ValueError("Cannot combine --approval with --no-approval.")
    parent = validate_id(parent_id)
    base = _remote_base(config)
    lock = verify_remote_lock(config, repo_root)
    platform, cli, repo, _ = get_remote_spec(config)
    branch = f"bong/spec-{parent}"
    branch_ref = f"refs/heads/{branch}"
    head_result = run_cmd(["git", "rev-parse", "--verify", branch_ref], cwd=repo_root, check=False)
    if head_result.returncode != 0:
        raise RuntimeError(f"Local branch {branch} not found; run the spec's ticket merges first, then finish spec #{parent}.")
    head = head_result.stdout.strip()

    open_children, closed_children = _spec_children(config, repo_root, int(parent))
    parent_issue = ticket_view(config, repo_root, parent)
    problem = _publication_problem(parent_issue, open_children + closed_children)
    if problem:
        return {"status": "refused", "reason": problem}
    if not open_children and not closed_children:
        return {"status": "refused", "reason": "No child tickets found; inspect the tracker and resume publication before finishing."}
    if open_children:
        return {"status": "refused", "open_children": sorted(_issue_num(iss) for iss in open_children)}

    base_ref = _base_ref(repo_root, base)
    ahead = int(run_cmd(["git", "rev-list", "--count", f"{base_ref}..{head}"], cwd=repo_root).stdout.strip())
    if ahead == 0:
        return {"status": "refused", "reason": f"spec branch has no commits ahead of {base}"}
    from bong_worktree import _check_entries, _committed_check_entries

    e2e = plan_e2e_command(str(parent_issue.get("body") or parent_issue.get("description") or ""))
    evidence = load_json(repo_root / ".bong" / "handoffs" / f"spec-{parent}-checks.json", default={})
    try:
        required = {cmd for _, cmd in _check_entries(config) + _committed_check_entries(repo_root, head, config_path) if cmd}
    except ValueError as exc:
        return {"status": "refused", "reason": str(exc)}
    required.add(e2e)
    results = evidence.get("results", []) if isinstance(evidence, dict) else []
    passed = {r.get("cmd") for r in results if isinstance(r, dict) and isinstance(r.get("cmd"), str) and type(r.get("exit")) is int and r.get("exit") == 0} if isinstance(results, list) else set()
    if (not e2e or not isinstance(evidence, dict) or not isinstance(results, list) or evidence.get("kind") != "final"
            or evidence.get("status") != "pass" or evidence.get("head_sha") != head
            or evidence.get("dirty") is not False or not required <= passed
            or any(not isinstance(r, dict) or type(r.get("exit")) is not int or r.get("exit") != 0 for r in results)):
        return {"status": "refused", "reason": "Missing or stale passing final spec checks; run all configured checks and the parent End-to-End Verification command on the clean spec HEAD."}
    worktrees = run_cmd(["git", "worktree", "list", "--porcelain"], cwd=repo_root).stdout
    for entry in worktrees.split("\n\n"):
        if f"branch {branch_ref}" in entry.splitlines():
            path = next((line[9:] for line in entry.splitlines() if line.startswith("worktree ")), "")
            if not path or run_cmd(["git", "status", "--porcelain"], cwd=Path(path)).stdout.strip():
                return {"status": "refused", "reason": "Spec worktree has uncommitted changes; clean it and rerun final checks."}
    warnings: list[str] = []
    if _ref_exists(repo_root, f"refs/remotes/origin/{base}"):
        behind = int(
            run_cmd(["git", "rev-list", "--count", f"{head}..origin/{base}"], cwd=repo_root).stdout.strip()
        )
        if behind > 0:
            warnings.append(
                f"spec branch {branch} is {behind} commit(s) behind origin/{base}; "
                f"rebase or merge origin/{base} before merging the PR"
            )

    body = _pr_body(int(parent), closed_children)
    push_urls = run_cmd(["git", "remote", "get-url", "--push", "--all", "origin"], cwd=repo_root).stdout.splitlines()
    if not push_urls or any(normalize_remote_url(url) != lock["normalized_origin"] for url in push_urls):
        raise RuntimeError("Remote lock mismatch: origin push URLs must target the locked repository.")
    label_cmd = build_label_edit_cmd(platform, cli, repo, parent, [FINISH_SPEC_LABEL], [])
    pr_title = None if no_pr else _pr_title(config, repo_root, parent, title)
    approval_details = _publish_approval(head, branch, base, lock, no_pr, draft, pr_title, body)
    pinned_push = ["git", "push", "--no-follow-tags", "--recurse-submodules=no", "origin", f"{head}:{branch_ref}"]

    if dry_run:
        commands = [pinned_push]
        if not no_pr:
            commands.append(build_pr_create_cmd(platform, cli, repo, base, branch, pr_title, "<body-file>", body, draft))
        commands.append(label_cmd)
        dry_out: dict[str, Any] = {"status": "dry-run", "commands": commands, "body": body, "approval": approval_details}
        if warnings:
            dry_out["warnings"] = warnings
        return dry_out

    if not no_approval:
        from bong_flow import current_decision

        state = load_json(resolve_repo_path(state_path, repo_root), default={})
        if not isinstance(state, dict):
            raise ValueError("Publication decision state must be a JSON object.")
        decision = current_decision(state, int(parent), approval_details["key"])
        revision = approval_details["revision"]
        if (
            approval is None
            or decision is None
            or decision["answer"] != "approve"
            or decision["revision"] != revision
            or decision["question"] != approval_details["question"]
            or approval != revision
        ):
            return {
                "status": "refused",
                "reason": "Publication approval is missing, rejected, pending or stale; rerun finish-spec --dry-run (or pass --no-approval for manual runs).",
                "approval": approval_details,
            }
    run_cmd(pinned_push, cwd=repo_root)
    if _ref_exists(repo_root, f"refs/remotes/origin/{branch}") and _ref_exists(repo_root, branch_ref):
        run_cmd(["git", "branch", f"--set-upstream-to=origin/{branch}", branch], cwd=repo_root)
    pr, url = "skipped", ""
    if no_pr:
        # Read the labels before the label step adds awaiting-merge, or every run would look already labelled.
        announce = FINISH_SPEC_LABEL not in _extract_labels(ticket_view(config, repo_root, parent))
    else:
        pr, url = _create_pr(platform, cli, repo, base, branch, pr_title, body, draft, repo_root)
        announce = pr != "exists"
    ticket_label(config, repo_root, parent, [FINISH_SPEC_LABEL], [])
    if announce:
        ticket_comment(config, repo_root, parent, _finish_comment(branch, pr, url))
    out: dict[str, Any] = {
        "status": "ok",
        "parent": parent,
        "branch": branch,
        "base": base,
        "pushed": True,
        "pr": pr,
        "label": FINISH_SPEC_LABEL,
        "comment": "posted" if announce else "skipped",
    }
    if warnings:
        out["warnings"] = warnings
    return out


def _max_workers_arg(text: str) -> int:
    """argparse type for --max-workers: an integer of at least 1."""
    try:
        value = int(text)
    except ValueError:
        raise argparse.ArgumentTypeError(f"expected an integer >= 1, got {text!r}") from None
    if value < 1:
        raise argparse.ArgumentTypeError(f"expected an integer >= 1, got {text!r}")
    return value


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="bong-skills issue tracker CLI (gh / gt / glab)")
    parser.add_argument("--config", default=DEFAULT_CONFIG_PATH, help="Path to .bong/config.json")
    parser.add_argument("--state", default=DEFAULT_STATE_PATH, help="Path to .bong/state.json")
    add_common_args(parser)
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("verify", help="Verify git origin remote lock and tracker CLI authentication")
    sub.add_parser("ensure-labels", help="Create or update standard bong-skills labels")

    p_pub = sub.add_parser("publish-plan", help="Publish a spec plan markdown file as parent + child issues")
    p_pub.add_argument("plan_path", help="Path to docs/plans/YYYY-MM-DD-topic.md")
    p_pub.add_argument("--dry-run", action="store_true", help="Print commands without creating issues")
    p_pub.add_argument("--no-lint", action="store_true", help="Skip the plan lint that stops publishing on errors")

    p_lint = sub.add_parser("lint-plan", help="Check a spec plan markdown file for publish errors; runs no tracker command")
    p_lint.add_argument("plan_path", help="Path to docs/plans/YYYY-MM-DD-topic.md")

    p_wave = sub.add_parser("ready-wave", help="Compute next conflict-free parallel ticket wave for a parent spec")
    p_wave.add_argument("--parent", type=int, required=True, help="Parent spec issue number")
    p_wave.add_argument("--max-workers", type=_max_workers_arg, default=None, help="Override runtime.max_parallel_workers")
    p_wave.add_argument("--full", action="store_true", help="Add each ticket's blocked_by and body")

    p_triage = sub.add_parser("list-triage", help="List open issues needing triage or grilling")
    triage_scope = p_triage.add_mutually_exclusive_group()
    triage_scope.add_argument("--parent", help="Only list children of this spec issue")
    triage_scope.add_argument("--ticket", help="Only list this issue")

    p_view = sub.add_parser("ticket-view", help="View issue brief as JSON; --full adds body and comments")
    p_view.add_argument("ticket_id", help="Issue number")
    p_view.add_argument("--full", action="store_true", help="Output the full issue with body and comments")

    p_lbl = sub.add_parser("ticket-label", help="Add/remove labels on an issue")
    p_lbl.add_argument("ticket_id", help="Issue number")
    p_lbl.add_argument("--add", nargs="*", default=[], help="Labels to add")
    p_lbl.add_argument("--remove", nargs="*", default=[], help="Labels to remove")

    p_state = sub.add_parser("ticket-state", help="Set one workflow state label and remove the other state labels")
    p_state.add_argument("ticket_id", help="Issue number")
    # dest differs from the global --state (the state file path), which a positional "state" would overwrite.
    p_state.add_argument(
        "workflow_state", metavar="state", choices=TICKET_STATE_LABELS, help="Workflow state label to set"
    )

    p_cmt = sub.add_parser("ticket-comment", help="Add a comment to an issue")
    p_cmt.add_argument("ticket_id", help="Issue number")
    body_source = p_cmt.add_mutually_exclusive_group()
    body_source.add_argument("--body", default=None, help="Comment body text")
    body_source.add_argument("--body-file", default=None, help="File containing comment body")

    p_edt = sub.add_parser("ticket-edit", help="Edit an issue's title and/or body")
    p_edt.add_argument("ticket_id", help="Issue number")
    p_edt.add_argument("--title", default=None, help="New issue title")
    edit_body = p_edt.add_mutually_exclusive_group()
    edit_body.add_argument("--body", default=None, help="New issue body text")
    edit_body.add_argument("--body-file", default=None, help="File containing new issue body")

    p_cls = sub.add_parser(
        "ticket-close",
        help="Close a verified ticket: needs --verified and passing evidence files, or --no-evidence \"<reason>\"",
    )
    p_cls.add_argument("ticket_id", help="Issue number")
    p_cls.add_argument("--verified", action="store_true", help="Confirm checks and bong-review passed")
    comment_source = p_cls.add_mutually_exclusive_group()
    comment_source.add_argument("--comment", default=None, help="Optional closing comment")
    comment_source.add_argument("--comment-file", default=None, help="File containing closing comment")
    p_cls.add_argument(
        "--no-evidence",
        default=None,
        metavar="<reason>",
        help=(
            "Close without evidence files (prototype or needs-human tickets); the reason goes in the closing comment. "
            "Outside a prototype it needs the user's approved decision human-<T>"
        ),
    )
    p_cls.add_argument(
        "--approved-design",
        metavar="FILE",
        help="Approved prototype design to verify before closing; defaults to the main checkout's docs/design.md",
    )

    p_fin = sub.add_parser(
        "finish-spec",
        help="Push bong/spec-<parent>, open a pull request into remote.branch, label the parent awaiting-merge",
    )
    p_fin.add_argument("parent", help="Parent spec issue number")
    p_fin.add_argument("--no-pr", action="store_true", help="Push and label only; open no pull request")
    p_fin.add_argument("--dry-run", action="store_true", help="Print the commands and the body without running them")
    approval_mode = p_fin.add_mutually_exclusive_group()
    approval_mode.add_argument("--approval", metavar="REVISION", help="Require the matching recorded publication approval")
    approval_mode.add_argument(
        "--no-approval",
        action="store_true",
        help="Skip publication approval check (manual CLI runs only)",
    )
    p_fin.add_argument("--title", default=None, help="Pull request title; default is the parent issue title")
    p_fin.add_argument("--draft", action="store_true", help="Open the pull request as a draft")

    return parser


def _plan_file_arg(raw: str, repo_root: Path) -> Path:
    plan_file = Path(raw)
    return plan_file if plan_file.is_absolute() else (repo_root / plan_file).resolve()


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    repo_root = find_repo_root()
    try:
        if args.command == "lint-plan":
            # Local check only: no config and no tracker command are needed.
            result = lint_plan(_plan_file_arg(args.plan_path, repo_root))
            emit(result, pretty=args.pretty)
            return 0 if result["status"] == "ok" else 1
        config = load_config(args.config, repo_root=repo_root)
        validate_config(config)
        if args.command == "verify":
            out = verify_tracker_auth(config, repo_root)
        elif args.command == "ensure-labels":
            out = {"ensured_labels": ensure_labels(config, repo_root)}
        elif args.command == "publish-plan":
            try:
                out = publish_plan(
                    _plan_file_arg(args.plan_path, repo_root),
                    config,
                    repo_root,
                    dry_run=args.dry_run,
                    lint=not args.no_lint,
                )
            except PlanLintError as exc:
                emit(exc.result, pretty=args.pretty)
                return 1
        elif args.command == "ready-wave":
            parent = int(validate_id(args.parent))
            verify_remote_lock(config, repo_root)
            runtime_cfg = config.get("runtime") or {}
            max_workers = (
                args.max_workers if args.max_workers is not None else int(runtime_cfg.get("max_parallel_workers", 3))
            )
            issues = list_issues(config, repo_root, state="all")
            # Native dependency fields are not present in every platform list response.
            platform, _, _, _ = get_remote_spec(config)
            for index, issue in enumerate(issues):
                if (_extract_parent_from_issue(issue) == parent and _issue_state(issue) != "closed"
                        and "ready-for-agent" in _extract_labels(issue)
                        and (platform == "gitlab" or ("blockedBy" not in issue and "blocked_by" not in issue))):
                    issues[index] = ticket_view(config, repo_root, str(_issue_num(issue)))
            import bong_flow
            _, claims_path = bong_flow._claim_paths(repo_root)
            claims = bong_flow._read_claims(claims_path)
            out = compute_ready_wave(
                issues,
                parent,
                max_workers=max_workers,
                lookup=issue_lookup(config, repo_root),
                full=args.full,
                claims=claims,
            )
        elif args.command == "list-triage":
            parent = int(validate_id(args.parent)) if args.parent is not None else None
            ticket = validate_id(args.ticket) if args.ticket is not None else None
            verify_remote_lock(config, repo_root)
            issues = [ticket_view(config, repo_root, ticket)] if ticket else list_issues(config, repo_root, state="open")
            out = {"triage": list_triage_issues(issues, parent)}
        elif args.command == "ticket-view":
            tid = validate_id(args.ticket_id)
            verify_remote_lock(config, repo_root)
            raw = ticket_view(config, repo_root, tid)
            if args.full and get_remote_spec(config)[0] == "gitea":
                _add_gitea_comments(config, repo_root, tid, raw)
            out = raw if args.full else ticket_brief(raw)
        elif args.command == "ticket-label":
            tid = validate_id(args.ticket_id)
            lens_labels = [label for label in args.remove if label in {lens_label(lens) for lens in REVIEW_LENSES}]
            if lens_labels:
                raise ValueError(
                    f"ticket-label does not remove {', '.join(lens_labels)}: a review-<lens> label records review "
                    "depth approved with the plan. Only the user lowers it: start-ticket refuses the lowered ticket "
                    f"with decision review-depth-{tid}, and removes the label itself once the user approves."
                )
            state_labels = [label for label in args.add if label in TICKET_STATE_LABELS]
            if state_labels:
                raise ValueError(
                    f"ticket-label does not add {', '.join(state_labels)}: a workflow state is set with "
                    f"ticket-state {tid} <state>, which keeps one state at a time and asks for the user's "
                    "approval where a state needs it."
                )
            out = ticket_label(config, repo_root, tid, args.add, args.remove)
        elif args.command == "ticket-state":
            tid = validate_id(args.ticket_id)
            if args.workflow_state in IN_FLIGHT_STATES - {READY_STATE}:
                # in-progress and in-review belong to tickets already cleared for a worker; anything else is
                # marked ready-for-agent first, which needs the user's approval.
                verify_remote_lock(config, repo_root)
                labels = _extract_labels(ticket_view(config, repo_root, tid))
                if not labels & IN_FLIGHT_STATES:
                    current = ", ".join(sorted(labels & set(TICKET_STATE_LABELS))) or "no state"
                    raise ValueError(
                        f"ticket #{tid} has {current}; ticket-state sets {args.workflow_state} only on a ticket "
                        f"that is ready-for-agent, in-progress or in-review. Mark it ready first: ticket-state "
                        f"{tid} ready-for-agent, which needs the user's approval."
                    )
            out = ticket_state(config, repo_root, tid, args.workflow_state, state_path=args.state)
        elif args.command == "ticket-comment":
            tid = validate_id(args.ticket_id)
            text = _read_text_arg(args.body, args.body_file)
            if not text.strip():
                raise ValueError("Provide --body or --body-file with non-empty text.")
            out = ticket_comment(config, repo_root, tid, text)
        elif args.command == "ticket-edit":
            tid = validate_id(args.ticket_id)
            body_text = (
                _read_text_arg(args.body, args.body_file)
                if args.body is not None or args.body_file is not None
                else None
            )
            out = ticket_edit(config, repo_root, tid, title=args.title, body_text=body_text)
        elif args.command == "ticket-close":
            tid = validate_id(args.ticket_id)
            text = _read_text_arg(args.comment, args.comment_file)
            out = ticket_close(
                config, repo_root, tid, args.verified, comment_text=text, no_evidence=args.no_evidence,
                approved_design=args.approved_design, config_path=args.config, state_path=args.state,
            )
        elif args.command == "finish-spec":
            result = finish_spec(
                config,
                repo_root,
                args.parent,
                no_pr=args.no_pr,
                dry_run=args.dry_run,
                title=args.title,
                draft=args.draft,
                approval=args.approval,
                no_approval=args.no_approval,
                state_path=args.state,
                config_path=args.config,
            )
            emit(result, pretty=args.pretty)
            return 0 if result["status"] in ("ok", "dry-run") else 1
        else:
            parser.error(f"Unknown command: {args.command}")
            return 2

        emit(out, pretty=args.pretty)
        return 0
    except DecisionRequiredError as exc:
        refusal = {"status": "refused", "ticket": exc.ticket, "problems": exc.problems, "decision": exc.decision}
        emit(refusal, pretty=args.pretty)
        return 1
    except EvidenceError as exc:
        emit({"status": "refused", "ticket": exc.ticket, "problems": exc.problems}, pretty=args.pretty)
        return 1
    except Exception as exc:
        print(json.dumps({"error": str(exc)}), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
