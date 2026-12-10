#!/usr/bin/env python3
"""Git worktree manager for conflict-free parallel wave execution."""

from __future__ import annotations

import argparse
import json
import re
import shlex
import subprocess
import sys
from pathlib import Path
from typing import Any

SCRIPT_VERSION = 6
SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from bong_common import (
    DEFAULT_CONFIG_PATH,
    add_common_args,
    emit,
    error_detail,
    find_repo_root,
    load_config,
    normalize_pattern,
    pattern_matches_file,
    run_cmd,
    save_json_atomic,
    validate_config,
    validate_id,
)

# Files only the user changes. A ticket may change one only when Touches names its exact path.
PROTECTED_FILES = ("docs/rules.md", "docs/principles.md", "AGENTS.md", "CLAUDE.md", ".bong/config.json")
# Directories that hold the gate and its rules; a changed path under one is protected like a protected file.
PROTECTED_PREFIXES = (".bong/scripts/", ".bong/refs/")
# A check that runs longer than this is a failed check (exit 124) unless runtime.check_timeout_s says otherwise.
DEFAULT_CHECK_TIMEOUT_S = 1800
CHECK_TAIL_LINES = 20
_FULL_SHA = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")


class WorktreeError(RuntimeError):
    """A refused operation: a message, a machine-readable status and extra fields for the JSON error."""

    def __init__(self, message: str, status: str, **fields: Any) -> None:
        super().__init__(message)
        self.status = status
        self.fields = fields


def _spec_branch(parent_id: str | int) -> str:
    return f"bong/spec-{validate_id(parent_id)}"


def _ticket_branch(ticket_id: str | int) -> str:
    return f"bong/ticket-{validate_id(ticket_id)}"


def _ticket_worktree(repo_root: Path, ticket_id: str | int) -> Path:
    return repo_root / ".bong" / "worktrees" / f"ticket-{validate_id(ticket_id)}"


def _spec_worktree(repo_root: Path, parent_id: str | int) -> Path:
    return repo_root / ".bong" / "worktrees" / f"spec-{validate_id(parent_id)}"


def _branch_exists(repo_root: Path, branch: str) -> bool:
    proc = run_cmd(["git", "show-ref", "--verify", "--quiet", f"refs/heads/{branch}"], cwd=repo_root, check=False)
    return proc.returncode == 0


def _default_base_branch(repo_root: Path, config_path: str) -> str:
    try:
        cfg = load_config(config_path, repo_root=repo_root)
        branch = str((cfg.get("remote") or {}).get("branch", "")).strip()
    except FileNotFoundError:
        branch = ""
    if branch:
        if _branch_exists(repo_root, branch):
            return f"refs/heads/{branch}"
        tracking_ref = f"refs/remotes/origin/{branch}"
        proc = run_cmd(["git", "show-ref", "--verify", "--quiet", tracking_ref], cwd=repo_root, check=False)
        if proc.returncode == 0:
            return tracking_ref
        raise RuntimeError(f"Configured base {branch!r} is missing locally and at origin/{branch}; fetch origin or pass --base.")
    proc = run_cmd(["git", "rev-parse", "--abbrev-ref", "HEAD"], cwd=repo_root, check=False)
    cur = proc.stdout.strip() if proc.returncode == 0 else "HEAD"
    return cur or "HEAD"


def prepare_spec(parent_id: str, base_branch: str | None, config_path: str, repo_root: Path) -> dict[str, Any]:
    """Create integration branch bong/spec-<parent_id> if missing."""
    pid = validate_id(parent_id)
    branch = _spec_branch(pid)
    if _branch_exists(repo_root, branch):
        return {"parent_id": pid, "branch": branch, "status": "existing"}

    base = base_branch or _default_base_branch(repo_root, config_path)
    run_cmd(["git", "branch", branch, base], cwd=repo_root)
    return {"parent_id": pid, "branch": branch, "base": base, "status": "created"}


def create_ticket_worktree(parent_id: str, ticket_id: str, repo_root: Path) -> dict[str, Any]:
    """Create isolated worktree .bong/worktrees/ticket-<id> branched from bong/spec-<parent>."""
    pid = validate_id(parent_id)
    tid = validate_id(ticket_id)
    spec_br = _spec_branch(pid)
    if not _branch_exists(repo_root, spec_br):
        raise RuntimeError(f"Spec integration branch '{spec_br}' missing; run prepare-spec first.")

    t_br = _ticket_branch(tid)
    wt_path = _ticket_worktree(repo_root, tid)

    if wt_path.exists():
        problem = _existing_ticket_problem(repo_root, wt_path, t_br)
        if problem:
            raise WorktreeError(problem, status="ticket_worktree_invalid")
        return {
            "parent_id": pid,
            "ticket_id": tid,
            "branch": t_br,
            "worktree_path": str(wt_path),
            "status": "existing",
        }

    wt_path.parent.mkdir(parents=True, exist_ok=True)
    if _branch_exists(repo_root, t_br):
        run_cmd(["git", "worktree", "add", str(wt_path), t_br], cwd=repo_root)
    else:
        run_cmd(["git", "worktree", "add", "-b", t_br, str(wt_path), spec_br], cwd=repo_root)

    return {
        "parent_id": pid,
        "ticket_id": tid,
        "branch": t_br,
        "worktree_path": str(wt_path),
        "status": "created",
    }


def _porcelain_paths(output: str) -> list[str]:
    """Paths named by `git status --porcelain -z`; a rename or copy record is followed by its source path."""
    fields = output.split("\0")
    paths: list[str] = []
    pos = 0
    while pos < len(fields):
        record = fields[pos]
        pos += 1
        if len(record) <= 3:
            continue
        paths.append(record[3:])
        if set(record[:2]) & {"R", "C"} and pos < len(fields):
            paths.append(fields[pos])
            pos += 1
    return paths


def _touched_paths(spec_br: str, t_br: str, wt_path: Path, repo_root: Path) -> list[str]:
    """Every path changed on the ticket: committed against the spec branch, plus uncommitted and untracked."""
    committed = run_cmd(
        ["git", "diff", "--name-only", "-z", "--no-renames", f"{spec_br}...{t_br}"], cwd=repo_root
    ).stdout
    paths = [p for p in committed.split("\0") if p]
    if wt_path.exists():
        paths.extend(_porcelain_paths(run_cmd(["git", "status", "--porcelain", "-z", "-uall"], cwd=wt_path).stdout))
    return list(dict.fromkeys(paths))


def _is_protected(path: str) -> bool:
    return path in PROTECTED_FILES or path.startswith(PROTECTED_PREFIXES)


def verify_touches(
    parent_id: str,
    ticket_id: str,
    touches: list[str],
    repo_root: Path,
) -> dict[str, Any]:
    """Verify all committed + uncommitted changes in ticket branch/worktree match Touches."""
    if not touches:
        raise ValueError("Provide at least one --touches pattern to verify.")

    tid = validate_id(ticket_id)
    spec_br = _spec_branch(parent_id)
    t_br = _ticket_branch(tid)
    wt_path = _ticket_worktree(repo_root, tid)

    changed_files = _touched_paths(spec_br, t_br, wt_path, repo_root)
    violations = [f for f in changed_files if not any(pattern_matches_file(pat, f) for pat in touches)]
    literal_entries = {normalize_pattern(pat) for pat in touches}
    protected = [f for f in changed_files if _is_protected(f) and f not in literal_entries]

    if violations or protected:
        parts = []
        if violations:
            parts.append(f"outside declared Touches ({', '.join(touches)}): {', '.join(violations)}")
        if protected:
            parts.append(f"protected files not named literally in Touches: {', '.join(protected)}")
        raise WorktreeError(
            f"Ticket #{tid} changed " + "; ".join(parts),
            status="fail",
            violations=violations,
            protected_violations=protected,
        )

    return {
        "ticket_id": tid,
        "touches": touches,
        "changed_files": changed_files,
        "violations": [],
        "protected_violations": [],
        "status": "ok",
    }


def _checked_out_worktrees(repo_root: Path) -> dict[Path, str]:
    """Map each worktree path (resolved) to its checked-out branch name; empty when detached."""
    proc = run_cmd(["git", "worktree", "list", "--porcelain"], cwd=repo_root)
    checkouts: dict[Path, str] = {}
    current: Path | None = None
    for line in proc.stdout.splitlines():
        if line.startswith("worktree "):
            current = Path(line[len("worktree "):]).resolve()
            checkouts[current] = ""
        elif line.startswith("branch refs/heads/") and current is not None:
            checkouts[current] = line[len("branch refs/heads/"):]
    return checkouts


def _checked_out_on(checkouts: dict[Path, str], wt_path: Path, branch: str) -> bool:
    """True when wt_path is a worktree of this repository with branch checked out."""
    return checkouts.get(wt_path.resolve()) == branch


def _existing_ticket_problem(repo_root: Path, wt_path: Path, t_br: str) -> str:
    """Why an existing ticket path is not a worktree on t_br; '' when it is one.

    git keeps listing a worktree whose directory was deleted, so the .git file must exist as well.
    """
    checkouts = _checked_out_worktrees(repo_root)
    if _checked_out_on(checkouts, wt_path, t_br) and (wt_path / ".git").exists():
        return ""
    branch = checkouts.get(wt_path.resolve())
    if branch is None:
        what = "is not a git worktree of this repository"
    elif branch == t_br:
        what = "is a leftover of a removed worktree (no .git file)"
    elif branch:
        what = f"is a worktree on branch {branch}"
    else:
        what = "is a worktree with a detached HEAD"
    return f"Ticket worktree {wt_path} {what}, but it must be a worktree on {t_br}: remove it, then retry."


def _ensure_spec_worktree(repo_root: Path, parent_id: str, config_path: str) -> Path:
    """Return .bong/worktrees/spec-<parent>, creating the spec branch and worktree when missing."""
    pid = validate_id(parent_id)
    spec_br = _spec_branch(pid)
    spec_wt = _spec_worktree(repo_root, pid)
    if not _branch_exists(repo_root, spec_br):
        prepare_spec(pid, None, config_path, repo_root)

    checkouts = _checked_out_worktrees(repo_root)
    if spec_wt.exists():
        if not _checked_out_on(checkouts, spec_wt, spec_br):
            raise WorktreeError(
                f"{spec_wt} exists but is not a worktree on {spec_br}; move it aside, then retry.",
                status="spec_worktree_invalid",
            )
        return spec_wt

    holder = next((path for path, branch in checkouts.items() if branch == spec_br), None)
    if holder is not None:
        where = "the main checkout" if holder == repo_root.resolve() else str(holder)
        raise WorktreeError(
            f"Spec branch {spec_br} is checked out in {where}; git cannot add a worktree for it. "
            "Switch that checkout to another branch by hand, then retry.",
            status="spec_branch_checked_out",
        )
    spec_wt.parent.mkdir(parents=True, exist_ok=True)
    run_cmd(["git", "worktree", "add", str(spec_wt), spec_br], cwd=repo_root)
    return spec_wt


def _merge_failure(
    spec_wt: Path, t_br: str, spec_br: str, merge_proc: subprocess.CompletedProcess[str]
) -> WorktreeError:
    """Classify a failed merge: a conflict (aborted here) or a refusal that git reported without conflicts."""
    conflict_files = [
        p
        for p in run_cmd(["git", "diff", "--name-only", "-z", "--diff-filter=U"], cwd=spec_wt).stdout.split("\0")
        if p
    ]
    detail = error_detail(merge_proc) or (
        f"git merge exited with status {merge_proc.returncode}"
    )
    if not conflict_files:
        return WorktreeError(f"Merge of {t_br} into {spec_br} failed: {detail}", status="merge_failed")
    run_cmd(["git", "merge", "--abort"], cwd=spec_wt, check=False)
    return WorktreeError(
        f"Merge conflict merging {t_br} into {spec_br}. Conflicting files: {', '.join(conflict_files)}\n{detail}",
        status="conflict",
        conflict_files=conflict_files,
    )


def _check_expected_head(repo_root: Path, t_br: str, expected_head: str) -> None:
    """Raise head_moved when the ticket branch no longer points at the commit the caller checked."""
    branch_head = run_cmd(["git", "rev-parse", t_br], cwd=repo_root).stdout.strip()
    if branch_head != expected_head:
        raise WorktreeError(
            f"Ticket branch {t_br} moved from {expected_head[:12]} to {branch_head[:12]} after its "
            "evidence was checked; rerun gate-ticket",
            status="head_moved",
            expected_head=expected_head,
            branch_head=branch_head,
        )


def merge_ticket(
    parent_id: str,
    ticket_id: str,
    repo_root: Path,
    config_path: str = DEFAULT_CONFIG_PATH,
    expected_head: str | None = None,
) -> dict[str, Any]:
    """Merge clean ticket branch into bong/spec-<parent_id>, always inside the spec worktree.

    expected_head, a full commit sha, is the head the caller checked. The merge takes that commit, and
    a branch that has moved away from it is refused with status head_moved.
    """
    pid = validate_id(parent_id)
    tid = validate_id(ticket_id)
    if expected_head is not None and not _FULL_SHA.fullmatch(expected_head):
        raise ValueError(f"invalid expected_head {expected_head!r}: expected a full commit sha")
    spec_br = _spec_branch(pid)
    t_br = _ticket_branch(tid)
    wt_path = _ticket_worktree(repo_root, tid)

    if not _branch_exists(repo_root, t_br):
        raise WorktreeError(
            f"Ticket branch {t_br} does not exist; create the ticket worktree first.",
            status="ticket_branch_missing",
        )
    if wt_path.exists():
        dirty_wt = run_cmd(["git", "status", "--porcelain"], cwd=wt_path).stdout.strip()
        if dirty_wt:
            raise WorktreeError(
                f"Ticket worktree {wt_path} has uncommitted changes; commit or discard before merge.",
                status="ticket_dirty",
            )
    if expected_head is not None:
        _check_expected_head(repo_root, t_br, expected_head)

    spec_wt = _ensure_spec_worktree(repo_root, pid, config_path)
    merge_target = expected_head or t_br
    merge_proc = run_cmd(
        ["git", "merge", "--no-ff", "--no-edit", merge_target, "-m", f"Merge ticket #{tid} into {spec_br}"],
        cwd=spec_wt,
        check=False,
    )
    if merge_proc.returncode != 0:
        raise _merge_failure(spec_wt, t_br, spec_br, merge_proc)

    return {
        "parent_id": pid,
        "ticket_id": tid,
        "merged_branch": t_br,
        "target_branch": spec_br,
        "merge_cwd": str(spec_wt),
        "status": "merged",
    }


def _is_branch_merged(repo_root: Path, branch: str, parent_id: str | None = None) -> bool:
    """Return True if branch is an ancestor of HEAD, bong/spec-<parent>, or any bong/spec-* branch."""
    targets = ["HEAD"]
    if parent_id is not None:
        targets.append(_spec_branch(parent_id))
    else:
        refs = run_cmd(
            ["git", "for-each-ref", "--format=%(refname:short)", "refs/heads/bong/spec-*"],
            cwd=repo_root,
            check=False,
        )
        for line in refs.stdout.splitlines():
            if line.strip():
                targets.append(line.strip())

    for target in targets:
        if not _branch_exists(repo_root, target) and target != "HEAD":
            continue
        proc = run_cmd(["git", "merge-base", "--is-ancestor", branch, target], cwd=repo_root, check=False)
        if proc.returncode == 0:
            return True
    return False


def cleanup_ticket(
    ticket_id: str,
    repo_root: Path,
    parent_id: str | None = None,
    force: bool = False,
) -> dict[str, Any]:
    """Remove ticket worktree and delete ticket branch once merged into spec or HEAD."""
    tid = validate_id(ticket_id)
    pid = validate_id(parent_id) if parent_id is not None else None
    wt_path = _ticket_worktree(repo_root, tid)
    t_br = _ticket_branch(tid)

    if _branch_exists(repo_root, t_br) and not force and not _is_branch_merged(repo_root, t_br, parent_id=pid):
        raise WorktreeError(
            f"Could not delete branch {t_br}: not merged into spec branch or HEAD (use --force). "
            f"Worktree {wt_path} kept.",
            status="not_merged",
        )

    removed_wt = False
    if wt_path.exists():
        cmd = ["git", "worktree", "remove"]
        if force:
            cmd.append("--force")
        cmd.append(str(wt_path))
        run_cmd(cmd, cwd=repo_root)
        removed_wt = True

    deleted_branch = False
    if _branch_exists(repo_root, t_br):
        run_cmd(["git", "branch", "-D", t_br], cwd=repo_root)
        deleted_branch = True

    return {
        "ticket_id": tid,
        "worktree_removed": removed_wt,
        "branch_deleted": deleted_branch,
    }


def cleanup_spec(parent_id: str, repo_root: Path, force: bool = False) -> dict[str, Any]:
    """Remove temporary spec worktree (keeps bong/spec-<parent> branch for final PR)."""
    pid = validate_id(parent_id)
    spec_wt = _spec_worktree(repo_root, pid)
    removed = False
    if spec_wt.exists():
        cmd = ["git", "worktree", "remove"]
        if force:
            cmd.append("--force")
        cmd.append(str(spec_wt))
        run_cmd(cmd, cwd=repo_root)
        removed = True
    return {"parent_id": pid, "spec_worktree_removed": removed}


def list_worktree_status(repo_root: Path) -> dict[str, Any]:
    """Parse git worktree list --porcelain filtered to .bong/worktrees."""
    proc = run_cmd(["git", "worktree", "list", "--porcelain"], cwd=repo_root)
    entries: list[dict[str, str]] = []
    cur: dict[str, str] = {}
    for line in proc.stdout.splitlines():
        if not line.strip():
            if cur:
                entries.append(cur)
                cur = {}
            continue
        key, _, val = line.partition(" ")
        cur[key] = val.strip()
    if cur:
        entries.append(cur)

    wt_dir = (repo_root / ".bong" / "worktrees").resolve()
    bong_worktrees = [
        e for e in entries if wt_dir in Path(e.get("worktree", "")).resolve().parents
    ]
    return {"worktrees": bong_worktrees, "all_worktree_count": len(entries)}


def _check_entries(config: dict[str, Any]) -> list[tuple[str, str]]:
    """Each checks.* entry in config order as (name, command); an empty or 'none' value gives an empty command."""
    checks = config.get("checks")
    if checks is None:
        return []
    if not isinstance(checks, dict):
        raise ValueError("checks must be an object mapping check names to command strings")
    entries: list[tuple[str, str]] = []
    for name, value in checks.items():
        if value is None:
            entries.append((name, ""))
        elif isinstance(value, str):
            cmd = value.strip()
            entries.append((name, "" if cmd.lower() == "none" else cmd))
        else:
            raise ValueError(f"checks.{name} must be a command string or 'none' (got {value!r})")
    return entries


def _committed_check_entries(repo_root: Path, head: str, config_path: str) -> list[tuple[str, str]]:
    """Read checks from the selected config at the exact commit being verified."""
    path = Path(config_path)
    paths = [Path(DEFAULT_CONFIG_PATH)]
    try:
        relative = (path if path.is_absolute() else repo_root / path).resolve().relative_to(repo_root.resolve())
        if relative not in paths:
            paths.append(relative)
    except ValueError:
        pass  # An external override has no committed counterpart.
    entries: list[tuple[str, str]] = []
    for relative in paths:
        result = run_cmd(["git", "show", f"{head}:{relative.as_posix()}"], cwd=repo_root, check=False)
        if result.returncode:
            if relative == Path(DEFAULT_CONFIG_PATH):
                history = run_cmd(["git", "log", "--all", "--format=%H", "-1", "--", relative.as_posix()], cwd=repo_root, check=False)
                if history.returncode or history.stdout.strip():
                    raise ValueError(f"Previously tracked config {relative} is missing from spec commit {head}; restore and commit it, then rerun final checks.")
            continue  # A local-only override still contributes its local commands.
        try:
            config = json.loads(result.stdout)
            if not isinstance(config, dict):
                raise ValueError("expected a JSON object")
            entries.extend(_check_entries(config))
        except ValueError as exc:
            raise ValueError(f"Invalid config {relative} in spec commit {head}: {exc}; fix and commit it, then rerun final checks.") from exc
    return entries


def _check_timeout_s(config: dict[str, Any]) -> int:
    """runtime.check_timeout_s when it is a positive int (not a bool), else DEFAULT_CHECK_TIMEOUT_S."""
    runtime = config.get("runtime")
    value = runtime.get("check_timeout_s") if isinstance(runtime, dict) else None
    if isinstance(value, int) and not isinstance(value, bool) and value >= 1:
        return value
    return DEFAULT_CHECK_TIMEOUT_S


def _select_checks(
    entries: list[tuple[str, str]], only: list[str] | None, exclude: list[str] | None = None
) -> list[tuple[str, str]]:
    """Configured checks that have a command, limited to the --only names when given, minus the exclude names."""
    if only:
        valid = [name for name, _ in entries]
        unknown = [name for name in only if name not in valid]
        if unknown:
            raise ValueError(
                f"unknown check name(s) for --only: {', '.join(unknown)}; "
                f"valid names: {', '.join(valid) or '(none configured)'}"
            )
    skipped = set(exclude or [])
    return [
        (name, cmd)
        for name, cmd in entries
        if cmd and (not only or name in only) and name not in skipped
    ]


def _failed_check(name: str, cmd: str, exit_code: int, reason: str) -> dict[str, Any]:
    return {"name": name, "cmd": cmd, "exit": exit_code, "tail": [reason]}


def _run_one(name: str, cmd: str, cwd: Path, timeout: int) -> dict[str, Any]:
    """Run one check without a shell. A command that cannot run is a failed check, not an exception."""
    try:
        args = shlex.split(cmd)
    except ValueError as exc:
        return _failed_check(name, cmd, 127, f"cannot split command: {exc}")
    if not args:
        return _failed_check(name, cmd, 127, "empty command")
    try:
        proc = subprocess.run(
            args, cwd=cwd, capture_output=True, text=True, errors="replace", timeout=timeout
        )
    except FileNotFoundError:
        return _failed_check(name, cmd, 127, f"command not found: {args[0]}")
    except OSError as exc:
        return _failed_check(name, cmd, 126, f"cannot run {args[0]}: {exc.strerror or exc}")
    except subprocess.TimeoutExpired:
        return _failed_check(name, cmd, 124, f"timed out after {timeout} seconds")
    lines = proc.stdout.splitlines() + proc.stderr.splitlines()
    tail = lines[-CHECK_TAIL_LINES:] if proc.returncode != 0 else []
    return {"name": name, "cmd": cmd, "exit": proc.returncode, "tail": tail}


def _extra_check_name(index: int) -> str:
    return "ticket" if index == 0 else f"ticket-{index + 1}"


def _existing_ticket_worktree(repo_root: Path, ticket_id: str) -> Path:
    wt_path = _ticket_worktree(repo_root, ticket_id)
    if not wt_path.is_dir():
        raise WorktreeError(
            f"Ticket worktree {wt_path} does not exist; create it with create-ticket first.",
            status="ticket_worktree_missing",
        )
    return wt_path


def _checks_record(
    label: str, head_sha: str, results: list[dict[str, Any]], dirty: bool, gate: bool = False
) -> dict[str, Any]:
    """The evidence object: pass only when something ran and every exit code is 0."""
    passed = bool(results) and all(result["exit"] == 0 for result in results)
    record: dict[str, Any] = {
        "ticket": label,
        "head_sha": head_sha,
        "status": "pass" if passed else "fail",
        "results": results,
        "dirty": dirty,
        "gate": gate,
    }
    if not results:
        record["reason"] = "no verification ran"
    return record


def run_checks(
    parent_id: str | int,
    ticket_id: str | int | None,
    repo_root: Path,
    config_path: str = DEFAULT_CONFIG_PATH,
    only: list[str] | None = None,
    extra_cmds: list[str] | None = None,
    spec: bool = False,
    named_cmds: list[tuple[str, str]] | None = None,
    exclude: list[str] | None = None,
    gate: bool = False,
    record_fields: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Run the configured checks, then named_cmds, then extra_cmds, in a ticket or spec worktree.

    exclude names configured checks to skip; named_cmds and extra_cmds always run. Ticket mode runs in
    .bong/worktrees/ticket-<ticket_id>. spec=True (ticket_id None) runs in
    .bong/worktrees/spec-<parent_id>, created when missing. The evidence object is written under
    <repo_root>/.bong/handoffs and returned with its path in "evidence_path". gate=True marks the record
    as written by gate-ticket; only bong_flow.gate_ticket passes it. record_fields are keys added to the
    evidence object, such as the brief and rule ids gate-ticket records.
    """
    pid = validate_id(parent_id)
    if spec and ticket_id is not None:
        raise ValueError("Give a ticket id or --spec, not both.")
    if not spec and ticket_id is None:
        raise ValueError("Give a ticket id, or --spec to run the spec worktree.")
    tid = None if spec else validate_id(ticket_id)

    config = load_config(config_path, repo_root=repo_root)
    configured = _select_checks(_check_entries(config), None if spec else only, exclude)
    extras = [(_extra_check_name(i), cmd) for i, cmd in enumerate(extra_cmds or [])]
    selected = configured + list(named_cmds or []) + extras

    if spec:
        # Validate selectors against both configurations before creating a worktree.
        if only and _branch_exists(repo_root, _spec_branch(pid)):
            branch_head = run_cmd(["git", "rev-parse", f"refs/heads/{_spec_branch(pid)}"], cwd=repo_root).stdout.strip()
            _select_checks(_check_entries(config) + _committed_check_entries(repo_root, branch_head, config_path), only, exclude)
        cwd = _ensure_spec_worktree(repo_root, pid, config_path)
        label, stem = f"spec-{pid}", f"spec-{pid}"
    else:
        cwd = _existing_ticket_worktree(repo_root, tid)
        label, stem = tid, f"ticket-{tid}"

    head_sha = run_cmd(["git", "rev-parse", "HEAD"], cwd=cwd).stdout.strip()
    if spec:
        entries = _check_entries(config) + _committed_check_entries(repo_root, head_sha, config_path)
        configured = _select_checks(entries, only, exclude)
        seen: set[tuple[str, str]] = set()
        unique: list[tuple[str, str]] = []
        for entry in configured:
            if entry not in seen:
                unique.append(entry)
                seen.add(entry)
        configured = unique
        selected = configured + list(named_cmds or []) + extras
    dirty = bool(run_cmd(["git", "status", "--porcelain"], cwd=cwd).stdout.strip())
    timeout = _check_timeout_s(config)
    results = [_run_one(name, cmd, cwd, timeout) for name, cmd in selected]
    if spec:
        end_head = run_cmd(["git", "rev-parse", "HEAD"], cwd=cwd).stdout.strip()
        dirty = dirty or bool(run_cmd(["git", "status", "--porcelain"], cwd=cwd).stdout.strip()) or end_head != head_sha
    record = _checks_record(label, head_sha, results, dirty, gate)
    record.update(record_fields or {})
    if spec and not only and not exclude:
        record["kind"] = "final"
    evidence_path = repo_root / ".bong" / "handoffs" / f"{stem}-checks.json"
    save_json_atomic(evidence_path, record)
    return {**record, "evidence_path": str(evidence_path)}


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="bong-skills isolated git worktree manager")
    add_common_args(parser)
    parser.add_argument("--config", default=DEFAULT_CONFIG_PATH, help="Path to .bong/config.json")
    sub = parser.add_subparsers(dest="command", required=True)

    p_prep = sub.add_parser("prepare-spec", help="Create or ensure bong/spec-<parent_id> branch")
    p_prep.add_argument("parent_id", help="Parent spec issue number")
    p_prep.add_argument(
        "--base", default=None,
        help="Base ref (defaults to the local or origin-tracking remote.branch, or HEAD if unconfigured)",
    )

    p_crt = sub.add_parser("create-ticket", help="Create isolated worktree for a child ticket")
    p_crt.add_argument("parent_id", help="Parent spec issue number")
    p_crt.add_argument("ticket_id", help="Child ticket issue number")

    p_ver = sub.add_parser("verify-touches", help="Verify ticket changes stay within Touches patterns")
    p_ver.add_argument("parent_id", help="Parent spec issue number")
    p_ver.add_argument("ticket_id", help="Child ticket issue number")
    p_ver.add_argument("--touches", nargs="+", required=True, help="Allowed path/glob patterns")

    p_mrg = sub.add_parser("merge-ticket", help="Merge ticket branch cleanly into bong/spec-<parent_id>")
    p_mrg.add_argument("parent_id", help="Parent spec issue number")
    p_mrg.add_argument("ticket_id", help="Child ticket issue number")

    p_cln = sub.add_parser("cleanup", help="Remove ticket worktree and delete ticket branch")
    p_cln.add_argument("ticket_id", help="Child ticket issue number")
    p_cln.add_argument("--parent", default=None, help="Parent spec issue number for merge verification")
    p_cln.add_argument("--force", action="store_true", help="Force removal of worktree and branch")

    p_clns = sub.add_parser("cleanup-spec", help="Remove temporary spec worktree")
    p_clns.add_argument("parent_id", help="Parent spec issue number")
    p_clns.add_argument("--force", action="store_true", help="Force removal")

    p_chk = sub.add_parser("run-checks", help="Run configured checks and --cmd, write the checks evidence file")
    p_chk.add_argument("parent_id", help="Parent spec issue number")
    p_chk.add_argument("ticket_id", nargs="?", default=None, help="Child ticket issue number (omit with --spec)")
    p_chk.add_argument("--spec", action="store_true", help="Run in the spec worktree instead of a ticket worktree")
    p_chk.add_argument("--only", nargs="+", default=None, metavar="NAME", help="Run only these configured checks")
    p_chk.add_argument(
        "--exclude", nargs="+", default=None, metavar="NAME", help="Skip these configured checks (e.g. e2e)"
    )
    p_chk.add_argument(
        "--cmd", action="append", default=None, metavar="COMMAND",
        help="Extra command run after the checks (repeatable)",
    )

    sub.add_parser("status", help="List active .bong/worktrees entries")
    return parser


def _check_config(config_path: str, repo_root: Path) -> None:
    """Validate .bong/config.json when it exists; worktree commands also work without one."""
    try:
        config = load_config(config_path, repo_root=repo_root)
    except FileNotFoundError:
        return
    validate_config(config)


def _error_payload(exc: Exception) -> dict[str, Any]:
    payload: dict[str, Any] = {"error": str(exc)}
    if isinstance(exc, WorktreeError):
        payload["status"] = exc.status
        payload.update(exc.fields)
    return payload


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    repo_root = find_repo_root()
    try:
        _check_config(args.config, repo_root)
        if args.command == "prepare-spec":
            out = prepare_spec(args.parent_id, args.base, args.config, repo_root)
        elif args.command == "create-ticket":
            out = create_ticket_worktree(args.parent_id, args.ticket_id, repo_root)
        elif args.command == "verify-touches":
            out = verify_touches(args.parent_id, args.ticket_id, args.touches, repo_root)
        elif args.command == "merge-ticket":
            out = merge_ticket(args.parent_id, args.ticket_id, repo_root, config_path=args.config)
        elif args.command == "cleanup":
            out = cleanup_ticket(args.ticket_id, repo_root, parent_id=args.parent, force=args.force)
        elif args.command == "cleanup-spec":
            out = cleanup_spec(args.parent_id, repo_root, force=args.force)
        elif args.command == "run-checks":
            out = run_checks(
                args.parent_id,
                args.ticket_id,
                repo_root,
                config_path=args.config,
                only=args.only,
                extra_cmds=args.cmd,
                spec=args.spec,
                exclude=args.exclude,
            )
            emit(out, pretty=args.pretty)
            return 0 if out["status"] == "pass" else 1
        elif args.command == "status":
            out = list_worktree_status(repo_root)
        else:
            parser.error(f"Unknown command: {args.command}")
            return 2

        emit(out, pretty=args.pretty)
        return 0
    except Exception as exc:
        print(json.dumps(_error_payload(exc), separators=(",", ":"), ensure_ascii=False), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
