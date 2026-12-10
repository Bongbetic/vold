#!/usr/bin/env python3
"""Shared helpers for bong-skills scripts (config, state, remotes, path matching)."""

from __future__ import annotations

import argparse
import contextlib
import fnmatch
import json
import os
import re
import shlex
import shutil
import subprocess
from collections.abc import Callable, Iterator
from functools import lru_cache
from pathlib import Path
from typing import Any
from urllib.parse import urlparse

try:
    import fcntl
except ImportError:  # Non-POSIX platform: state updates run unlocked.
    fcntl = None

SCRIPT_VERSION = 6

def _installed_version() -> int:
    """Report v6 only when every capability-bearing script was upgraded together."""
    for name in ("bong_flow.py", "bong_tracker.py", "bong_worktree.py", "bong_herdr.py"):
        try:
            text = (Path(__file__).resolve().parent / name).read_text(encoding="utf-8")
        except OSError:
            return 5
        match = re.search(r"(?m)^SCRIPT_VERSION = (\d+)\s*$", text)
        if not match or int(match.group(1)) < 6:
            return 5
    return 6


BONG_VERSION = _installed_version()
DEFAULT_CONFIG_PATH = ".bong/config.json"
DEFAULT_STATE_PATH = ".bong/state.json"
DEFAULT_WORKER_TIMEOUT_MS = 1800000
CONFIG_PLATFORMS = ("github", "gitea", "gitlab")
CONFIG_RUNTIME_MODES = ("herdr", "subagents", "single")
# Verified harness flags per role setting. A harness or setting missing here has no flag: the setting is
# reported as dropped (known harness) or refused (unknown harness), never guessed.
# Checked against the --help of the interactive command Herdr starts, per CLI version:
#   claude 2.1.339: --model, --effort
#   codex 0.174.0: -m, -c key=value (model_reasoning_effort)
#   pi 1.7.0: --model <pattern>, --thinking <level> (off, minimal, low, medium, high, xhigh, max)
#   opencode 2.3.2: no model or effort flag on the interactive command (-m exists only under `run` and `mini`),
#     so both are dropped; a user who needs a flag passes it through extra_args.
# Recheck an entry before relying on it with another version of that CLI.
HARNESS_ADAPTERS: dict[str, dict[str, Callable[[str], list[str]]]] = {
    "claude": {"model": lambda v: ["--model", v], "effort": lambda v: ["--effort", v]},
    "codex": {"model": lambda v: ["-m", v], "effort": lambda v: ["-c", f"model_reasoning_effort={v}"]},
    "opencode": {},
    "pi": {"model": lambda v: ["--model", v], "effort": lambda v: ["--thinking", v]},
}
# Harnesses whose version flag was checked to print a version and exit without starting a session. Any other
# harness is never run for its version: an unknown flag could open an interactive session.
HARNESS_VERSION_ARGS: dict[str, list[str]] = {
    "claude": ["--version"],
    "codex": ["--version"],
    "opencode": ["--version"],
    "pi": ["--version"],
}
HARNESS_VERSION_TIMEOUT_S = 3.0
# Roles whose panes are tracked like a worker's: recorded before the agent starts, kept on an unconfirmed
# start, and prompted through attempt tracking (ask, observe, --retry).
TRACKED_ROLES = ("worker", "reviewer")
# Roles that may run without their own roles.<name> entry, and the role whose settings they then use.
INHERITED_ROLES = {"reviewer": "worker"}
DISPATCH_SCHEMA = 1
# Machine-readable fields of an unavailable route: the orchestrator asks the user, never substitutes.
ROUTE_NEXT_ACTION = "ask_user"
ROUTE_ASK_HINT = (
    "No other harness or model is substituted. Ask the user how to proceed; record the question and "
    "answer with bong_flow.py decision-open and decision-answer."
)
_ID_PATTERN = re.compile(r"#?[0-9]+")

EXCLUSIVE_GROUPS: dict[str, tuple[str, ...]] = {
    "js-manifest": ("package.json", "package-lock.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb"),
    "py-manifest": ("pyproject.toml", "poetry.lock", "uv.lock", "setup.py", "setup.cfg"),
    "rust-manifest": ("Cargo.toml", "Cargo.lock"),
    "go-manifest": ("go.mod", "go.sum"),
    "ruby-manifest": ("Gemfile", "Gemfile.lock"),
    "php-manifest": ("composer.json", "composer.lock"),
    "bong-config": (".bong/config.json",),
}

EXCLUSIVE_PREFIXES = (
    "migrations/",
    "prisma/migrations/",
    "alembic/versions/",
    "db/migrate/",
)


def _git_common_dir(cwd: Path) -> Path | None:
    """Absolute common git directory seen from cwd; None when git cannot say.

    --path-format needs git 2.31. An older git rejects the flag or echoes it, so the flagged answer counts
    only as one absolute line; otherwise the plain form is read and a relative answer is resolved against cwd.
    """
    for flags in (["--path-format=absolute"], []):
        try:
            proc = subprocess.run(
                ["git", "rev-parse", *flags, "--git-common-dir"], cwd=cwd, capture_output=True, text=True, check=False
            )
        except OSError:
            return None
        lines = proc.stdout.splitlines() if proc.returncode == 0 else []
        if len(lines) != 1 or not lines[0].strip():
            continue
        text = lines[0].strip()
        if flags and not Path(text).is_absolute():
            continue
        return (cwd / text).resolve()
    return None


def find_repo_root(start: Path | None = None) -> Path:
    """Return the main checkout's root for the repository containing start (default: cwd).

    A linked worktree (for example .bong/worktrees/ticket-7) resolves to the main checkout, whose .git
    directory is the common git directory. Without git, or for a bare repository, the nearest ancestor
    containing .git is used, or the directory itself.
    """
    cur = (start or Path.cwd()).resolve()
    common = _git_common_dir(cur)
    if common is not None and common.name == ".git":
        return common.parent
    for candidate in (cur, *cur.parents):
        if (candidate / ".git").exists():
            return candidate
    return cur


def resolve_repo_path(path_value: str | Path, repo_root: Path | None = None) -> Path:
    """Resolve relative paths against repo_root."""
    p = Path(path_value)
    if p.is_absolute():
        return p
    root = repo_root or find_repo_root()
    return (root / p).resolve()


def load_json(path: Path, default: Any = None) -> Any:
    """Load JSON file or return default when absent."""
    if not path.exists():
        if default is not None:
            return default
        raise FileNotFoundError(f"Missing required JSON file: {path}")
    return json.loads(path.read_text(encoding="utf-8"))


def save_json_atomic(path: Path, data: Any) -> None:
    """Write JSON atomically using a temporary sibling file."""
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    tmp_path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    os.replace(tmp_path, path)


def load_config(config_path: str | Path = DEFAULT_CONFIG_PATH, repo_root: Path | None = None) -> dict[str, Any]:
    """Load and validate presence of .bong/config.json."""
    resolved = resolve_repo_path(config_path, repo_root)
    if not resolved.exists():
        raise FileNotFoundError(
            f"Config not found at {resolved}. Run setup-bong-skills first to create .bong/config.json."
        )
    data = json.loads(resolved.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise ValueError(f"Invalid config format in {resolved}: expected JSON object")
    return data


def load_state(state_path: str | Path = DEFAULT_STATE_PATH, repo_root: Path | None = None) -> dict[str, Any]:
    """Load ephemeral runtime state (.bong/state.json) with defaults."""
    resolved = resolve_repo_path(state_path, repo_root)
    default = {"panes": {}, "tickets": {}}
    data = load_json(resolved, default=default)
    if not isinstance(data, dict):
        return default
    data.setdefault("panes", {})
    data.setdefault("tickets", {})
    return data


def save_state(state: dict[str, Any], state_path: str | Path = DEFAULT_STATE_PATH, repo_root: Path | None = None) -> None:
    """Persist ephemeral runtime state atomically."""
    resolved = resolve_repo_path(state_path, repo_root)
    save_json_atomic(resolved, state)


@contextlib.contextmanager
def _state_lock(lock_path: Path) -> Iterator[None]:
    """Hold an exclusive flock on lock_path. The lock file is never deleted; without fcntl this does nothing."""
    if fcntl is None:
        yield
        return
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    fd = os.open(lock_path, os.O_RDWR | os.O_CREAT, 0o644)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        try:
            yield
        finally:
            fcntl.flock(fd, fcntl.LOCK_UN)
    finally:
        os.close(fd)



@contextlib.contextmanager
def operation_lock(lock_path: Path) -> Iterator[None]:
    """Serialize repository operations across processes on POSIX and Windows."""
    if fcntl is not None:
        with _state_lock(lock_path):
            yield
        return
    try:
        import errno
        import msvcrt
        import time
    except ImportError as exc:
        raise RuntimeError("operation locking is unavailable on this platform") from exc
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    fd = os.open(lock_path, os.O_RDWR | os.O_CREAT, 0o644)
    try:
        if os.fstat(fd).st_size == 0:
            os.write(fd, b"0")
        while True:
            os.lseek(fd, 0, os.SEEK_SET)
            try:
                msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
                break
            except OSError as exc:
                if exc.errno not in (errno.EACCES, errno.EAGAIN, errno.EDEADLK):
                    raise
                time.sleep(0.05)
        try:
            yield
        finally:
            os.lseek(fd, 0, os.SEEK_SET)
            msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
    finally:
        os.close(fd)


def update_state(
    mutate: Callable[[dict[str, Any]], dict[str, Any] | None],
    state_path: str | Path = DEFAULT_STATE_PATH,
    repo_root: Path | None = None,
) -> dict[str, Any]:
    """Load the state under an exclusive lock, apply mutate, save atomically and return the saved state.

    mutate receives the loaded state. A dict it returns becomes the new state; otherwise the
    mutated state is saved. If mutate raises, nothing is saved. The lock file sits next to the
    state file with a .lock suffix (.bong/state.json -> .bong/state.lock).
    """
    resolved = resolve_repo_path(state_path, repo_root)
    with _state_lock(resolved.with_suffix(".lock")):
        state = load_state(resolved, repo_root)
        result = mutate(state)
        new_state = result if isinstance(result, dict) else state
        save_state(new_state, resolved, repo_root)
    return new_state


def run_cmd(
    cmd: list[str],
    cwd: Path | str | None = None,
    input_text: str | None = None,
    check: bool = True,
) -> subprocess.CompletedProcess[str]:
    """Execute a subprocess capturing UTF-8 text output."""
    proc = subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        input=input_text,
        text=True,
        capture_output=True,
    )
    if check and proc.returncode != 0:
        joined = " ".join(cmd)
        raise RuntimeError(f"Command failed ({proc.returncode}): {joined}\n{error_detail(proc)}")
    return proc


# Lines that open a help text, matched against a whole stripped line. Usage also takes a tail after its colon.
_HELP_HEADING_RE = re.compile(
    r"(?:usage(?::.*)?|flags:?|inherited flags|options:?|commands:?|available commands:|global flags:|name:?)",
    re.IGNORECASE,
)
_ERROR_WORD_RE = re.compile(r"\berror\b", re.IGNORECASE)


def error_detail(proc: subprocess.CompletedProcess[str]) -> str:
    """The failed command's stderr (stdout when stderr is empty), without a help text the CLI appended.

    Some CLIs print their help after an error, and some print it before the error. Output with no help heading
    is returned whole, so git and check output keep every line. Otherwise the first paragraph before the first
    heading is returned. When that paragraph does not contain the word error, the first later paragraph before
    the heading that does is added below it on a new line. When nothing precedes the first heading, the last
    paragraph that contains the word error is returned; when none does, the last paragraph of the output is
    returned.
    """
    text = (proc.stderr or proc.stdout or "").strip()
    lines = text.splitlines()
    heading = next((i for i, line in enumerate(lines) if _HELP_HEADING_RE.fullmatch(line.strip())), None)
    if heading is None:
        return text
    before = _paragraphs(lines[:heading])
    if before:
        return _first_and_error(before)
    return _last_error_paragraph(_paragraphs(lines))


def _paragraphs(lines: list[str]) -> list[str]:
    """The blank-line separated paragraphs of lines, each stripped, with no empty paragraph."""
    paragraphs: list[str] = []
    current: list[str] = []
    for line in lines + [""]:
        if line.strip():
            current.append(line)
        elif current:
            paragraphs.append("\n".join(current).strip())
            current = []
    return paragraphs


def _first_and_error(paragraphs: list[str]) -> str:
    """The first paragraph, with the first later paragraph that contains the word error added on a new line.

    A first paragraph that contains the word error is returned alone, so no paragraph is repeated.
    """
    first = paragraphs[0]
    if _ERROR_WORD_RE.search(first):
        return first
    for later in paragraphs[1:]:
        if _ERROR_WORD_RE.search(later):
            return f"{first}\n{later}"
    return first


def _last_error_paragraph(paragraphs: list[str]) -> str:
    """The last paragraph that contains the word error, or the last paragraph when none does."""
    for paragraph in reversed(paragraphs):
        if _ERROR_WORD_RE.search(paragraph):
            return paragraph
    return paragraphs[-1]


def normalize_remote_url(url: str) -> str:
    """Normalize network remotes to 'host/owner/repo' and retain exact local paths."""
    raw = url.strip()
    if not raw:
        return ""

    scp_match = re.match(r"^(?:[^@]+@)?([^:/]+):(.+)$", raw)
    if "://" not in raw and scp_match:
        host = scp_match.group(1).lower()
        path = scp_match.group(2).strip("/").removesuffix(".git")
        return f"{host}/{path.lower()}"

    parsed = urlparse(raw)
    host = (parsed.hostname or "").lower()
    path = parsed.path.strip("/").removesuffix(".git").lower()
    if host and path:
        port = parsed.port
        default_port = {"http": 80, "https": 443, "ssh": 22, "git": 9418}.get(parsed.scheme)
        if port is not None and port != default_port:
            host = f"[{host}]:{port}" if ":" in host else f"{host}:{port}"
        return f"{host}/{path}"
    return f"local:{raw.rstrip('/')}"


def normalize_pattern(pattern: str) -> str:
    """Normalize a file path or glob pattern to clean POSIX form."""
    cleaned = pattern.strip().replace("\\", "/")
    while cleaned.startswith("./"):
        cleaned = cleaned[2:]
    cleaned = cleaned.lstrip("/")
    if cleaned.endswith("/") and not cleaned.endswith("**/"):
        cleaned = cleaned + "**"
    return cleaned


def _split_segments(pattern: str) -> tuple[str, ...]:
    norm = normalize_pattern(pattern)
    if not norm:
        return ()
    parts = [p for p in norm.split("/") if p and p != "."]
    collapsed: list[str] = []
    for part in parts:
        if part == "**" and collapsed and collapsed[-1] == "**":
            continue
        collapsed.append(part)
    return tuple(collapsed)


_FENCE_RE = re.compile(r"(`{3,}|~{3,})")


def fenced_lines(lines: list[str]) -> list[bool]:
    """For each line, whether it sits inside a fenced code block, fence lines included.

    A fence opens on a line that starts with three or more backticks or tildes, and closes on the next line that
    repeats that opening run exactly. A shorter or longer fence line inside it is content.
    """
    flags: list[bool] = []
    fence = ""
    for line in lines:
        stripped = line.strip()
        if not fence:
            m = _FENCE_RE.match(stripped)
            fence = m.group(1) if m else ""
            flags.append(m is not None)
            continue
        flags.append(True)
        if stripped == fence:
            fence = ""
    return flags


def masked_lines(lines: list[str]) -> list[str]:
    """The lines with every fenced line blanked, so headings and fields are read from prose only; indexes are kept."""
    return ["" if inside else line for line, inside in zip(lines, fenced_lines(lines))]


_SHELL_WRAPPERS = (
    ("sh", "-c"),
    ("bash", "-c"),
    ("/bin/sh", "-c"),
    ("/bin/bash", "-c"),
)
_SHELL_OPS = frozenset({"&&", "||", "|", ";", ">", ">>", "<", "<<"})


def has_unwrapped_shell_syntax(cmd: str) -> bool:
    """True when cmd is not wrapped in sh/bash -c and contains unquoted shell operators."""
    text = cmd.strip()
    if len(text) >= 2 and text[0] == text[-1] == "`":
        text = text[1:-1].strip()
    if not text:
        return False
    try:
        tokens = shlex.split(text)
    except ValueError:
        return False
    if tuple(tokens[:2]) in _SHELL_WRAPPERS or (
        len(tokens) >= 3 and tokens[0] == "env" and tuple(tokens[1:3]) in _SHELL_WRAPPERS
    ):
        return False
    lexer = shlex.shlex(text, posix=False, punctuation_chars=True)
    lexer.whitespace_split = True
    try:
        return any(tok in _SHELL_OPS for tok in lexer)
    except ValueError:
        return False


def _segments_intersect_single(seg_a: str, seg_b: str) -> bool:
    """Check whether two single path segments (no '/') can match a common string."""
    if seg_a == seg_b:
        return True
    if "*" not in seg_a and "?" not in seg_a and "[" not in seg_a:
        return fnmatch.fnmatchcase(seg_a, seg_b)
    if "*" not in seg_b and "?" not in seg_b and "[" not in seg_b:
        return fnmatch.fnmatchcase(seg_b, seg_a)

    # Both contain wildcards: conservatively check fixed prefix/suffix literals and extension.
    if "." in seg_a and "." in seg_b:
        ext_a = seg_a.rsplit(".", 1)[-1]
        ext_b = seg_b.rsplit(".", 1)[-1]
        if (
            "*" not in ext_a
            and "?" not in ext_a
            and "[" not in ext_a
            and "*" not in ext_b
            and "?" not in ext_b
            and "[" not in ext_b
            and ext_a != ext_b
        ):
            return False
    return True


def _segments_overlap(segs_a: tuple[str, ...], segs_b: tuple[str, ...]) -> bool:
    """Return True if two normalized segment tuples can match at least one common path."""

    @lru_cache(maxsize=None)
    def _dp(i: int, j: int) -> bool:
        if i == len(segs_a) and j == len(segs_b):
            return True
        if i < len(segs_a) and segs_a[i] == "**":
            if _dp(i + 1, j):
                return True
            if j < len(segs_b) and _dp(i, j + 1):
                return True
            return False
        if j < len(segs_b) and segs_b[j] == "**":
            if _dp(i, j + 1):
                return True
            if i < len(segs_a) and _dp(i + 1, j):
                return True
            return False
        if i == len(segs_a) or j == len(segs_b):
            return False
        if _segments_intersect_single(segs_a[i], segs_b[j]):
            return _dp(i + 1, j + 1)
        return False

    return _dp(0, 0)


def matches_no_path(pattern: str) -> bool:
    """True for a Touches entry that normalises to no path segment ('/', './', blank, '.'). Only '**' matches all."""
    return not _split_segments(pattern)


def _expand_dir_variants(pattern: str) -> list[tuple[str, ...]]:
    segs = _split_segments(pattern)
    if not segs:
        return []
    variants = [segs]
    # A bare directory name (including dot-directories like .github) without extension or wildcards may represent dir/**.
    if segs and segs[-1] != "**" and "*" not in segs[-1] and "?" not in segs[-1] and "." not in segs[-1].lstrip("."):
        variants.append(segs + ("**",))
    return variants


def pattern_matches_file(pattern: str, filepath: str) -> bool:
    """Return True if filepath is covered by pattern (supports **, *, and directory prefixes)."""
    file_segs = _split_segments(filepath)
    if not file_segs:
        return False
    for pat_segs in _expand_dir_variants(pattern):
        if _segments_overlap(pat_segs, file_segs):
            return True
    return False


def patterns_overlap(pat_a: str, pat_b: str) -> bool:
    """Return True if two Touches patterns can intersect on any path."""
    vars_a = _expand_dir_variants(pat_a)
    vars_b = _expand_dir_variants(pat_b)
    for sa in vars_a:
        for sb in vars_b:
            if _segments_overlap(sa, sb):
                return True
    return False


def exclusive_group(pattern: str) -> str | None:
    """Return exclusive lock group if pattern targets a manifest or migration chain."""
    norm = normalize_pattern(pattern)
    for group, paths in EXCLUSIVE_GROUPS.items():
        if any(patterns_overlap(norm, p) for p in paths):
            return group
    for prefix in EXCLUSIVE_PREFIXES:
        if patterns_overlap(norm, prefix + "**"):
            return f"migrations:{prefix}"
    return None


def paths_conflict(touches_a: list[str] | tuple[str, ...], touches_b: list[str] | tuple[str, ...]) -> bool:
    """Return True if two ticket Touches lists can conflict during parallel execution.

    A Touches entry that matches no path cannot be checked for overlap, so a ticket that has one conflicts
    with every other ticket: two tickets must never run in parallel on files they might share.
    """
    if any(matches_no_path(p) for p in (*touches_a, *touches_b)):
        return True
    list_a = [normalize_pattern(p) for p in touches_a]
    list_b = [normalize_pattern(p) for p in touches_b]

    if not list_a or not list_b:
        return True

    for pat_a in list_a:
        group_a = exclusive_group(pat_a)
        for pat_b in list_b:
            if patterns_overlap(pat_a, pat_b):
                return True
            if group_a is not None and group_a == exclusive_group(pat_b):
                return True

    return False


def _is_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _optional_object(parent: dict[str, Any], key: str, problems: list[str]) -> dict[str, Any]:
    """Return parent[key] if it is an object, {} if absent, and record a problem otherwise."""
    if key not in parent:
        return {}
    value = parent[key]
    if not isinstance(value, dict):
        problems.append(f"{key} must be an object")
        return {}
    return value


def _check_min_int(section: dict[str, Any], dotted: str, minimum: int, problems: list[str]) -> None:
    """Record a problem when section[last segment of dotted], if present, is not an int >= minimum."""
    key = dotted.rsplit(".", 1)[-1]
    if key not in section:
        return
    value = section[key]
    if not _is_int(value) or value < minimum:
        problems.append(f"{dotted} must be an integer >= {minimum} (got {value!r})")


def runtime_mode(config: dict[str, Any]) -> str:
    """Normalised runtime.mode: herdr, subagents or single. A missing mode means subagents, as in validate_config."""
    raw = (config.get("runtime") or {}).get("mode", "subagents")
    mode = raw.lower() if isinstance(raw, str) else None
    if mode not in CONFIG_RUNTIME_MODES:
        raise ValueError(f"runtime.mode must be one of {', '.join(CONFIG_RUNTIME_MODES)} (got {raw!r})")
    return mode


class RouteUnavailableError(RuntimeError):
    """A role's harness cannot run as configured. The orchestrator asks the user; nothing is substituted."""

    def __init__(
        self,
        message: str,
        reason: str,
        role: str = "",
        next_action: str = ROUTE_NEXT_ACTION,
        hint: str = ROUTE_ASK_HINT,
        route: str = "unavailable",
    ) -> None:
        super().__init__(message)
        self.reason = reason
        self.role = role
        self.next_action = next_action
        self.hint = hint
        self.route = route  # "unconfirmed" when the agent may be running in a kept pane.

    def payload(self) -> dict[str, Any]:
        return {
            "error": str(self),
            "route": self.route,
            "reason": self.reason,
            "role": self.role,
            "next_action": self.next_action,
            "hint": self.hint,
        }


def _is_set(value: Any) -> bool:
    """A role setting counts as set when it is not None and not blank; "" means the harness default."""
    return value is not None and bool(str(value).strip())


def _unmapped_settings(role: dict[str, Any]) -> list[str]:
    """model/effort set on a role whose agent has no verified flag mapping (empty for a mapped agent)."""
    if str(role.get("agent") or "").strip().lower() in HARNESS_ADAPTERS:
        return []
    return [setting for setting in ("model", "effort") if _is_set(role.get(setting))]


def _unmapped_message(role: str, kind: str, unmapped: list[str]) -> str:
    settings = " and ".join(unmapped)
    # Suggest only harnesses that map every unmapped setting (opencode maps none).
    mapped = [name for name, adapter in HARNESS_ADAPTERS.items() if all(s in adapter for s in unmapped)]
    return (
        f"roles.{role}: harness {kind!r} has no verified flag mapping for {settings}; clear "
        f"{' and '.join(f'roles.{role}.{s}' for s in unmapped)} (extra_args are passed as given) "
        f"or use one of {', '.join(mapped)}"
    )


def harness_flags(
    kind: str,
    model: Any = None,
    effort: Any = None,
    extra_args: Any = None,
) -> tuple[list[str], list[str], list[str]]:
    """(flags, dropped, unmapped) for a harness kind.

    dropped: settings a known harness has no flag for. unmapped: settings given to a harness with no verified
    mapping. Neither is ever turned into a guessed flag. Raises ValueError on a malformed effort or extra_args.
    """
    if effort is not None and not isinstance(effort, str):
        raise ValueError(f"effort must be a string (got {effort!r})")
    if extra_args is not None:
        if not isinstance(extra_args, list) or not all(isinstance(item, str) for item in extra_args):
            raise ValueError(f"extra_args must be a list of strings (got {extra_args!r})")
    adapter = HARNESS_ADAPTERS.get((kind or "").strip().lower())
    flags: list[str] = []
    dropped: list[str] = []
    unmapped: list[str] = []
    for setting, value in (("model", model), ("effort", effort)):
        if not _is_set(value):
            continue
        if adapter is None:
            unmapped.append(setting)
        elif setting in adapter:
            flags.extend(adapter[setting](str(value)))
        else:
            dropped.append(setting)
    flags.extend(item for item in extra_args or [] if item.strip())
    return flags, dropped, unmapped


def harness_on_path(binary: str) -> bool:
    """True when the harness executable is on PATH. herdr agent start --kind names the canonical executable."""
    return bool(binary) and shutil.which(binary) is not None


def harness_route(role: str, role_cfg: dict[str, Any]) -> dict[str, Any]:
    """What Herdr mode would run for a role: binary, flags, dropped settings, and whether the route is available.

    An unavailable route carries reason (unknown_harness_settings or binary_missing) and error.
    """
    kind = str(role_cfg.get("agent") or "").strip()
    binary = kind.lower()
    flags, dropped, unmapped = harness_flags(
        kind, role_cfg.get("model"), role_cfg.get("effort"), role_cfg.get("extra_args")
    )
    route: dict[str, Any] = {
        "binary": binary,
        "binary_on_path": harness_on_path(binary),
        "flags": flags,
        "dropped": dropped,
        "route": "available",
    }
    if unmapped:
        route.update(route="unavailable", reason="unknown_harness_settings", error=_unmapped_message(role, kind, unmapped))
    elif not route["binary_on_path"]:
        route.update(
            route="unavailable",
            reason="binary_missing",
            error=f"roles.{role}: harness binary {binary!r} is not on PATH; Herdr cannot start it",
        )
    return route


def harness_version(binary: str, timeout_s: float = HARNESS_VERSION_TIMEOUT_S) -> str:
    """The harness's own version line, or "unknown". Never fails and never starts an agent session.

    Only harnesses in HARNESS_VERSION_ARGS are run, with stdin closed and a short timeout. A missing binary,
    a non-zero exit, empty output, a timeout or any OS error gives "unknown".
    """
    args = HARNESS_VERSION_ARGS.get((binary or "").strip().lower())
    path = shutil.which(binary) if args and binary else None
    if not args or not path:
        return "unknown"
    try:
        proc = subprocess.run(
            [path, *args], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=timeout_s
        )
    except (OSError, subprocess.SubprocessError, ValueError):
        return "unknown"
    lines = [line.strip() for line in (proc.stdout or "").splitlines() if line.strip()]
    if proc.returncode != 0 or not lines:
        return "unknown"
    return lines[0][:200]


def role_settings(config: dict[str, Any], role: str) -> tuple[dict[str, Any] | None, str]:
    """(settings, source role) for a role. A reviewer without roles.reviewer uses roles.worker.

    settings is None when neither the role nor the role it inherits from is configured.
    """
    roles = config.get("roles") if isinstance(config.get("roles"), dict) else {}
    own = roles.get(role)
    if isinstance(own, dict):
        return own, role
    parent = INHERITED_ROLES.get(role)
    if parent and role not in roles and isinstance(roles.get(parent), dict):
        return roles[parent], parent
    return None, role


def reviewer_pane_required(config: dict[str, Any]) -> bool:
    """True in runtime.mode herdr with roles.reviewer set: the review then runs only in a spawn reviewer pane."""
    roles = config.get("roles") if isinstance(config.get("roles"), dict) else {}
    return runtime_mode(config) == "herdr" and isinstance(roles.get("reviewer"), dict)


def _advisor_off(name: str, role: dict[str, Any]) -> bool:
    return name == "advisor" and role.get("enabled") is not True


def resolve_runtime(config: dict[str, Any]) -> dict[str, Any]:
    """What each configured role requests and what takes effect in the configured runtime mode.

    Only herdr mode launches a harness and applies agent/model/effort/extra_args. In subagents and single
    mode every role runs on the host agent's own model. A reviewer without roles.reviewer is listed with
    inherited true and settings_from roles.worker; its warnings are the worker's and are not repeated. In
    herdr mode such a reviewer is a host subagent (applied false, runs_on host), and the worker-settings pane
    used only when the host has no subagents is under fallback_pane. A configured reviewer always reviews in
    its own pane.
    """
    mode = runtime_mode(config)
    applied = mode == "herdr"
    roles = config.get("roles") if isinstance(config.get("roles"), dict) else {}
    out: dict[str, Any] = {}
    warnings: list[str] = []
    active: list[dict[str, Any]] = []
    entries: list[tuple[str, Any, str]] = [(name, role, name) for name, role in roles.items()]
    for name in INHERITED_ROLES:
        settings, source = role_settings(config, name)
        if settings is not None and source != name:
            entries.append((name, settings, source))
    for name, role, source in entries:
        if not isinstance(role, dict):
            continue
        if source != name:
            requested = {
                "agent": role.get("agent", ""),
                "model": role.get("model", ""),
                "effort": role.get("effort", ""),
                "extra_args": role.get("extra_args", []),
            }
            entry = {
                **requested,
                "inherited": True,
                "settings_from": f"roles.{source}",
                "note": f"roles.{name} is not set; the {name} uses the roles.{source} settings",
            }
            if applied:
                # The review runs in a host reviewer subagent on the host model; the worker's harness runs it
                # only in the fallback pane, when the host has no subagents. Never shown as what reviews.
                route = harness_route(source, role)
                entry.update(
                    applied=False,
                    runs_on="host",
                    fallback_pane={"when": "the host has no subagents", **route},
                )
                entry["note"] = (
                    f"roles.{name} is not set: the review runs in a host reviewer subagent on the host agent's "
                    f"model; only when the host has no subagents does bong_herdr.py spawn {name} start a pane "
                    f"with the roles.{source} settings (fallback_pane)"
                )
            else:
                entry.update(applied=False, runs_on="host")
                entry["note"] += f"; it runs on the host agent's model in {mode} mode"
            out[name] = entry
            continue
        requested = {
            "agent": role.get("agent", ""),
            "model": role.get("model", ""),
            "effort": role.get("effort", ""),
            "extra_args": role.get("extra_args", []),
        }
        if _advisor_off(name, role):
            out[name] = {**requested, "enabled": False, "applied": False, "note": "the Advisor is off"}
            continue
        active.append(role)
        if not applied:
            out[name] = {
                **requested,
                "applied": False,
                "runs_on": "host",
                "note": f"runs on the host agent's model; agent, model, effort and extra_args are not applied in {mode} mode",
            }
            if unmapped := _unmapped_settings(role):
                warnings.append(
                    f"{_unmapped_message(name, str(role.get('agent')).strip(), unmapped)}; no effect in {mode} mode, "
                    "but herdr mode would refuse it (config validation and spawn)"
                )
            continue
        route = harness_route(name, role)
        out[name] = {**requested, "applied": route["route"] == "available", "runs_on": "harness", **route}
        if name in INHERITED_ROLES:
            out[name]["note"] = f"the review always runs in a pane started with bong_herdr.py spawn {name}"
        if name == "orchestrator":
            out[name]["note"] = (
                "applies only to an orchestrator started with bong_herdr.py spawn orchestrator; "
                "the running session keeps its own model"
            )
        for setting in route["dropped"]:
            warnings.append(
                f"roles.{name}: harness {requested['agent']!r} has no flag for {setting}; "
                f"{setting} {requested[setting]!r} is not applied"
            )
        if route["route"] == "unavailable":
            warnings.append(route["error"])
    for name in INHERITED_ROLES:
        if isinstance(out.get(name), dict) and "inherited" not in out[name]:
            out[name].update(inherited=False, settings_from=f"roles.{name}")
    if not applied:
        agents = sorted({str(role.get("agent") or "").strip().lower() for role in active})
        models = sorted({str(role.get("model") or "").strip() or "(default)" for role in active})
        differ = [
            f"{label} ({', '.join(values)})" for label, values in (("harnesses", agents), ("models", models)) if len(values) > 1
        ]
        if differ:
            warnings.append(
                f"runtime.mode is {mode!r}: every role runs on the host agent's model, so the roles' different "
                f"{' and '.join(differ)} are not applied; use herdr mode to run them, or make the roles match"
            )
    return {
        "mode": mode,
        "herdr_env": os.environ.get("HERDR_ENV", "") == "1",
        "role_settings_applied": applied,
        "roles": out,
        "warnings": warnings,
    }


# Review depth. A ticket is reviewed at standard depth unless its issue body declares
# 'Review depth: deep (<lens>, ...)' or config review.deep_paths matches its Touches; deep adds specialist lenses.
REVIEW_LENSES = ("security", "data", "api", "money")
_REVIEW_DEPTH_RE = re.compile(r"^[ \t]*(?:-[ \t]*)?Review depth:[ \t]*(.*?)[ \t]*$", re.IGNORECASE | re.MULTILINE)
_DEEP_VALUE_RE = re.compile(r"deep[ \t]*\((.*)\)", re.IGNORECASE)
_LENS_ITEM = re.compile(r"([a-z]+) (ok|fail)")
_DEPTH_FORMAT = f"'standard' or 'deep (<lens>, ...)' with lenses from {', '.join(REVIEW_LENSES)}"


def ordered_lenses(lenses: Any) -> list[str]:
    """The known lenses among lenses, once each, in REVIEW_LENSES order."""
    chosen = set(lenses)
    return [lens for lens in REVIEW_LENSES if lens in chosen]


# publish-plan puts one review-<lens> label on a ticket per lens approved with the plan. The label is the durable
# record of the approved depth: it lives in the tracker, so it survives a fresh clone, and ticket-edit cannot drop it.
REVIEW_LENS_LABEL_PREFIX = "review-"


def lens_label(lens: str) -> str:
    """The tracker label that records an approved lens."""
    return f"{REVIEW_LENS_LABEL_PREFIX}{lens}"


def label_lenses(labels: Any) -> list[str]:
    """The approved lenses that review-<lens> labels record, in REVIEW_LENSES order."""
    return ordered_lenses(
        label[len(REVIEW_LENS_LABEL_PREFIX):]
        for label in labels
        if isinstance(label, str) and label.startswith(REVIEW_LENS_LABEL_PREFIX)
    )


def parse_review_depth_value(value: str) -> tuple[list[str], str]:
    """The lenses a 'Review depth:' value names and '', or [] and why the value cannot be read.

    'standard' names no lens. 'deep (security, data)' names those lenses; deep needs at least one known lens.
    """
    text = value.strip().strip("`").strip()
    if text.lower() == "standard":
        return [], ""
    if text.lower() == "deep":
        return [], f"Review depth deep names no lens; write {_DEPTH_FORMAT}"
    match = _DEEP_VALUE_RE.fullmatch(text)
    if match is None:
        return [], f"Review depth {text!r} cannot be read; write {_DEPTH_FORMAT}"
    names = [item.strip().lower() for item in match.group(1).split(",") if item.strip()]
    if not names:
        return [], f"Review depth deep names no lens; write {_DEPTH_FORMAT}"
    unknown = [name for name in names if name not in REVIEW_LENSES]
    if unknown:
        return [], f"Review depth names unknown lens(es) {', '.join(unknown)}; use {', '.join(REVIEW_LENSES)}"
    return ordered_lenses(names), ""


def parse_review_depth(body: str) -> tuple[list[str], str]:
    """The lenses declared on a body's 'Review depth:' line outside fenced blocks, and '' or the reason it is bad.

    No line means standard: no lens and no error. More than one line is an error.
    """
    masked = "\n".join(masked_lines(body.splitlines()))
    found = list(_REVIEW_DEPTH_RE.finditer(masked))
    if not found:
        return [], ""
    if len(found) > 1:
        return [], "the ticket has more than one 'Review depth:' line; keep one"
    return parse_review_depth_value(found[0].group(1))


def review_floor_lenses(config: dict[str, Any], touches: list[str] | tuple[str, ...]) -> list[str]:
    """Lenses config review.deep_paths adds to a ticket: those of each entry whose paths overlap its Touches."""
    review = config.get("review") if isinstance(config, dict) else None
    entries = review.get("deep_paths") if isinstance(review, dict) else None
    found: list[str] = []
    for entry in entries if isinstance(entries, list) else ():
        paths = entry.get("paths") if isinstance(entry, dict) else None
        lenses = entry.get("lenses") if isinstance(entry, dict) else None
        if not isinstance(paths, list) or not isinstance(lenses, list):
            continue
        if any(isinstance(glob, str) and patterns_overlap(glob, touch) for glob in paths for touch in touches):
            found.extend(lenses)
    return ordered_lenses(found)


def _check_deep_paths(entries: Any, problems: list[str]) -> None:
    """Problems of review.deep_paths: a list of {"paths": [<glob>, ...], "lenses": [<lens>, ...]} objects."""
    if not isinstance(entries, list):
        problems.append('review.deep_paths must be a list of {"paths": [...], "lenses": [...]} objects')
        return
    for index, entry in enumerate(entries):
        where = f"review.deep_paths[{index}]"
        if not isinstance(entry, dict):
            problems.append(f"{where} must be an object")
            continue
        paths = entry.get("paths")
        if not isinstance(paths, list) or not paths or not all(isinstance(p, str) and p.strip() for p in paths):
            problems.append(f"{where}.paths must be a non-empty list of globs")
        else:
            problems.extend(f"{where}.paths entry {p!r} matches no path" for p in paths if matches_no_path(p))
        lenses = entry.get("lenses")
        if not isinstance(lenses, list) or not lenses or not all(isinstance(lens, str) for lens in lenses):
            problems.append(f"{where}.lenses must be a non-empty list of lenses ({', '.join(REVIEW_LENSES)})")
        elif unknown := [lens for lens in lenses if lens not in REVIEW_LENSES]:
            problems.append(
                f"{where}.lenses names unknown lens(es) {', '.join(unknown)}; use {', '.join(REVIEW_LENSES)}"
            )


def validate_config(config: Any) -> None:
    """Raise one ValueError that lists every problem found in a config dict.

    Unknown keys are ignored, so older configs that still carry removed keys pass.
    """
    if not isinstance(config, dict):
        raise ValueError(f"config must be a JSON object, got {type(config).__name__}")
    problems: list[str] = []

    remote = config.get("remote")
    if not isinstance(remote, dict):
        problems.append("remote must be an object")
    else:
        platform = remote.get("platform")
        normalized = platform.strip().lower() if isinstance(platform, str) else None
        if normalized not in CONFIG_PLATFORMS:
            problems.append(
                f"remote.platform must be one of {', '.join(CONFIG_PLATFORMS)} (got {platform!r})"
            )
        if "branch" in remote:
            branch = remote["branch"]
            if not isinstance(branch, str) or not branch.strip():
                problems.append(f"remote.branch must be a non-empty string (got {branch!r})")

    context7 = _optional_object(config, "context7", problems)
    if "enabled" in context7 and not isinstance(context7["enabled"], bool):
        problems.append(f"context7.enabled must be a boolean (got {context7['enabled']!r})")
    if "cmd" in context7 and not isinstance(context7["cmd"], str):
        problems.append(f"context7.cmd must be a string (got {context7['cmd']!r})")

    checks = _optional_object(config, "checks", problems)
    for check_name, check_cmd in checks.items():
        if check_cmd is not None and not isinstance(check_cmd, str):
            problems.append(f"checks.{check_name} must be a command string or null (got {check_cmd!r})")

    runtime = _optional_object(config, "runtime", problems)
    # Unknown-harness model/effort is refused only in herdr mode; elsewhere it has no effect and
    # resolve_runtime warns instead.
    herdr_mode = isinstance(runtime.get("mode"), str) and runtime["mode"].lower() == "herdr"
    if "mode" in runtime:
        mode = runtime["mode"]
        normalized_mode = mode.lower() if isinstance(mode, str) else None
        if normalized_mode not in CONFIG_RUNTIME_MODES:
            problems.append(
                f"runtime.mode must be one of {', '.join(CONFIG_RUNTIME_MODES)} (got {mode!r})"
            )
    _check_min_int(runtime, "runtime.max_parallel_workers", 1, problems)
    _check_min_int(runtime, "runtime.worker_timeout_ms", 1, problems)
    _check_min_int(runtime, "runtime.check_timeout_s", 1, problems)

    roles = _optional_object(config, "roles", problems)
    for name, role in roles.items():
        if not isinstance(role, dict):
            problems.append(f"roles.{name} must be an object")
            continue
        if "effort" in role and role["effort"] is not None and not isinstance(role["effort"], str):
            problems.append(f"roles.{name}.effort must be a string (got {role['effort']!r})")
        if "extra_args" in role:
            extra_args = role["extra_args"]
            if not isinstance(extra_args, list) or not all(isinstance(item, str) for item in extra_args):
                problems.append(f"roles.{name}.extra_args must be a list of strings (got {extra_args!r})")
        if _advisor_off(name, role):
            continue  # The advisor needs an agent only when it is enabled.
        agent = role.get("agent")
        if not isinstance(agent, str) or not agent.strip():
            problems.append(f"roles.{name}.agent must be a non-empty string")
        elif herdr_mode and (unmapped := _unmapped_settings(role)):
            problems.append(_unmapped_message(name, agent.strip(), unmapped))

    advisor = roles.get("advisor")
    if isinstance(advisor, dict):
        _check_min_int(advisor, "roles.advisor.trigger_after_failures", 1, problems)
        _check_min_int(advisor, "roles.advisor.max_post_advisor_retries", 0, problems)

    review = _optional_object(config, "review", problems)
    if "deep_paths" in review:
        _check_deep_paths(review["deep_paths"], problems)

    if problems:
        raise ValueError("invalid config: " + "; ".join(problems))


def validate_id(value: Any) -> str:
    """Return the digits of a ticket or issue id.

    Accepts an int or a string of ASCII digits with an optional leading '#' and surrounding
    whitespace. Anything else (paths, separators, signs, decimals, bools, empty) raises ValueError.
    """
    if isinstance(value, bool) or not isinstance(value, (int, str)):
        raise ValueError(f"invalid id {value!r}: expected digits with an optional leading '#'")
    text = str(int(value)) if isinstance(value, int) else value.strip()
    if not _ID_PATTERN.fullmatch(text):
        raise ValueError(f"invalid id {value!r}: expected digits with an optional leading '#'")
    return text.removeprefix("#")


HANDOFFS_DIR = ".bong/handoffs"
_VERDICT_LINES = {"Verdict: PASS": "PASS", "Verdict: BLOCKED": "BLOCKED"}
_HEAD_LINE = re.compile(r"Head: ([0-9a-fA-F]{7,64})")
_CONTEXT_LINE = re.compile(r"Context: ([0-9a-f]{64})")
_RULE_ITEM = re.compile(r"(R[0-9]+) (ok|fail)")
_REVIEW_HEAD_MIN_CHARS = 7


def checks_evidence_path(repo_root: Path, ticket_id: str | int) -> Path:
    """Path of the checks evidence file for a ticket (written by run-checks)."""
    return repo_root / HANDOFFS_DIR / f"ticket-{validate_id(ticket_id)}-checks.json"


def worker_handoff_path(repo_root: Path, ticket_id: str | int) -> Path:
    """Path of the worker's handoff file for a ticket, in the main checkout's handoffs directory."""
    return repo_root / HANDOFFS_DIR / f"ticket-{validate_id(ticket_id)}-worker.md"


def review_evidence_path(repo_root: Path, ticket_id: str | int) -> Path:
    """Path of the review verdict file a reviewer writes for a ticket."""
    return repo_root / HANDOFFS_DIR / f"ticket-{validate_id(ticket_id)}-review.md"


def dispatch_record_path(repo_root: Path, run_id: str, ticket_id: str | int | None = None) -> Path:
    """Durable record of one dispatch: ticket-<T>-dispatch-<run_id>.json, or dispatch-<run_id>.json without a ticket."""
    if not re.fullmatch(r"[0-9a-f]{32}", run_id):
        raise ValueError(f"invalid run id {run_id!r}")
    stem = f"ticket-{validate_id(ticket_id)}-dispatch" if ticket_id is not None else "dispatch"
    return repo_root / HANDOFFS_DIR / f"{stem}-{run_id}.json"


def write_dispatch_record(repo_root: Path, record: dict[str, Any]) -> Path:
    """Write a dispatch record. effective.model is "unverified" unless the caller confirmed it; never the request."""
    path = dispatch_record_path(repo_root, record["run_id"], record.get("ticket"))
    save_json_atomic(path, {"schema": DISPATCH_SCHEMA, **record})
    return path


def _parse_rules_line(line: str, problems: list[str]) -> dict[str, str] | None:
    """Rule id to ok/fail from a 'Rules:' line; None and a problem when the line is missing or malformed."""
    if line == "Rules: none":
        return {}
    if not line.startswith("Rules:"):
        problems.append("no 'Rules:' line")
        return None
    rules: dict[str, str] = {}
    for item in line[len("Rules:"):].split(","):
        match = _RULE_ITEM.fullmatch(item.strip())
        if match is None:
            problems.append("the 'Rules:' line is malformed; expected 'Rules: none' or 'Rules: R1 ok, R4 fail'")
            return None
        rule_id, outcome = match.group(1), match.group(2)
        if rule_id in rules:
            problems.append(f"rule id {rule_id} listed twice on the Rules line")
            if rules[rule_id] == "fail":
                outcome = "fail"
        rules[rule_id] = outcome
    return rules


def parse_review_evidence(text: str) -> dict[str, Any]:
    """Read the review header: verdict, head SHA, rules and gate context.

    Returns verdict ("PASS", "BLOCKED" or None), head (lower-case sha or None), rules (rule id to
    "ok"/"fail", {} for 'Rules: none', None when the line is missing or malformed) and problems, one
    plain sentence per format problem.
    """
    lines = [line.strip() for line in text.splitlines() if line.strip()][:4]
    lines += [""] * (4 - len(lines))
    problems: list[str] = []

    verdict = _VERDICT_LINES.get(lines[0])
    if verdict is None:
        problems.append("line 1 is not 'Verdict: PASS' or 'Verdict: BLOCKED'")

    head_match = _HEAD_LINE.fullmatch(lines[1])
    head = head_match.group(1).lower() if head_match else None
    if head is None:
        problems.append("line 2 is not 'Head: <sha>'")

    rules = _parse_rules_line(lines[2], problems)
    context_match = _CONTEXT_LINE.fullmatch(lines[3])
    context = context_match.group(1) if context_match else None
    return {"verdict": verdict, "head": head, "rules": rules, "context": context, "problems": problems}


def parse_review_lenses(text: str) -> tuple[dict[str, str] | None, list[str]]:
    """Lens to "ok"/"fail" from the 'Lenses:' line of a deep review, and its problems.

    The line follows the header: it is the fifth non-empty line after a 'Context:' line, else the fourth (legacy
    evidence without a Context line). None when the line is missing or malformed. parse_review_evidence reads the
    header unchanged.
    """
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    index = 4 if len(lines) > 3 and lines[3].startswith("Context:") else 3
    line = lines[index] if len(lines) > index else ""
    if not line.startswith("Lenses:"):
        return None, [
            "no 'Lenses: <lens> ok|fail, ...' line right after the header; "
            "a deep review lists every required lens there"
        ]
    lenses: dict[str, str] = {}
    problems: list[str] = []
    for item in line[len("Lenses:"):].split(","):
        match = _LENS_ITEM.fullmatch(item.strip())
        if match is None or match.group(1) not in REVIEW_LENSES:
            return None, [
                "the 'Lenses:' line is malformed; expected 'Lenses: security ok, data fail' "
                f"with lenses from {', '.join(REVIEW_LENSES)}"
            ]
        lens, outcome = match.group(1), match.group(2)
        if lens in lenses:
            problems.append(f"lens {lens} listed twice on the Lenses line")
            if lenses[lens] == "fail":
                outcome = "fail"
        lenses[lens] = outcome
    return lenses, problems


def _lens_problems(name: str, text: str, required_lenses: tuple[str, ...] | list[str]) -> list[str]:
    """Why a deep review does not show every required lens applied with an ok result."""
    lenses, found = parse_review_lenses(text)
    problems = [f"review file {name}: {problem}" for problem in found]
    if lenses is None:
        return problems
    for lens in ordered_lenses(lenses):
        if lenses[lens] == "fail":
            problems.append(f"review file {name} marks lens {lens} as fail")
    for lens in required_lenses:
        if lens not in lenses:
            problems.append(f"review file {name} does not list required lens {lens}")
    return problems


def review_head_matches(review_head: str | None, head_sha: str) -> bool:
    """True when the review's Head equals head_sha, or is a prefix of it of at least 7 characters."""
    if not review_head or not head_sha:
        return False
    if review_head == head_sha:
        return True
    return len(review_head) >= _REVIEW_HEAD_MIN_CHARS and head_sha.startswith(review_head)


def _short_sha(sha: Any) -> str:
    return str(sha)[:12] if sha else "none"


def _evidence_name(path: Path) -> str:
    return f"{HANDOFFS_DIR}/{path.name}"


def _checks_problems(path: Path, head_sha: str) -> list[str]:
    name = _evidence_name(path)
    if not path.is_file():
        return [f"checks file {name} is missing"]
    try:
        record = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return [f"checks file {name} is not valid JSON"]
    if not isinstance(record, dict):
        return [f"checks file {name} is not a JSON object"]

    problems: list[str] = []
    if record.get("status") != "pass":
        problems.append(f"checks file {name} has status {record.get('status')!r}, not 'pass'")
    checks_head = record.get("head_sha")
    if checks_head != head_sha:
        problems.append(
            f"checks file {name} is stale: head {_short_sha(checks_head)} is not {_short_sha(head_sha)}"
        )
    if record.get("gate") is not True:
        problems.append(f"checks file {name} was not written by gate-ticket; rerun gate-ticket")
    if record.get("dirty") is True:
        problems.append(f"checks file {name} ran on uncommitted changes; commit, then rerun gate-ticket")
    return problems


def _review_problems(
    path: Path,
    head_sha: str,
    required_rules: tuple[str, ...] | list[str],
    review_context: str | None,
    required_lenses: tuple[str, ...] | list[str] = (),
) -> list[str]:
    name = _evidence_name(path)
    if not path.is_file():
        return [f"review file {name} is missing"]
    text = path.read_text(encoding="utf-8", errors="replace")
    lens_problems = _lens_problems(name, text, required_lenses) if required_lenses else []
    parsed = parse_review_evidence(text)
    problems = [f"review file {name}: {problem}" for problem in parsed["problems"]]
    if parsed["verdict"] is not None and parsed["verdict"] != "PASS":
        problems.append(f"review file {name} verdict is {parsed['verdict']}, not PASS")
    if parsed["head"] is not None and not review_head_matches(parsed["head"], head_sha):
        problems.append(
            f"review file {name} is stale: Head {_short_sha(parsed['head'])} is not {_short_sha(head_sha)}"
        )
    if review_context is not None and parsed["context"] != review_context:
        problems.append(f"review file {name} needs a fresh review for the gate's brief and mandatory rule definitions")

    rules = parsed["rules"]
    if rules is None:
        problems.append(f"review file {name} has no usable Rules: line")
        return problems + lens_problems
    for rule_id, outcome in sorted(rules.items()):
        if outcome == "fail":
            problems.append(f"review file {name} marks rule {rule_id} as fail")
    for rule_id in required_rules:
        if rule_id not in rules:
            problems.append(f"review file {name} does not list required rule {rule_id}")
    return problems + lens_problems


def review_criteria_problems(repo_root: Path, ticket_id: str | int, criteria: list[str]) -> list[str]:
    """Require a concrete command and result for every criterion from the gated brief."""
    path = review_evidence_path(repo_root, ticket_id)
    name = _evidence_name(path)
    if not path.is_file():
        return [f"review file {name} is missing criterion evidence"]
    text = path.read_text(encoding="utf-8", errors="replace")
    match = re.search(r"(?m)^Evidence:\s*$", text)
    if not match:
        return [f"review file {name} is missing an Evidence: section"]
    section = text[match.end():]
    section = re.split(r"(?m)^[A-Za-z][A-Za-z ]*:\s*$", section, maxsplit=1)[0]
    problems = []
    if not criteria:
        return [f"review file {name} cannot be validated: gated brief has no acceptance criteria"]
    placeholders = {"none", "n/a", "na", "todo", "tbd", "pass", "passed", "ok", "yes", "-", "...", "…"}
    lines = [line.strip() for line in section.splitlines()]
    for criterion in criteria:
        prefix = f"- Criterion: {criterion} | Command: "
        entries = [line[len(prefix):].rsplit(" | Result: ", 1) for line in lines if line.startswith(prefix)]
        if len(entries) != 1 or len(entries[0]) != 2:
            problems.append(f"review file {name} needs exactly one evidence row for criterion {criterion!r}")
        elif any(not value.strip() or value.strip().lower() in placeholders or re.fullmatch(r"<[^<>]+>", value.strip()) for value in entries[0]):
            problems.append(f"review file {name} needs a specific command and observed result for criterion {criterion!r}")
    return problems

def checks_problems(repo_root: Path, ticket_id: str | int, head_sha: str) -> list[str]:
    """Reasons the checks evidence file for a ticket is not valid at head_sha; the review file is not read.

    An empty list means the checks evidence is valid. Only the gate writes this file, so these reasons are
    fixed by running gate-ticket again.
    """
    return _checks_problems(checks_evidence_path(repo_root, validate_id(ticket_id)), head_sha)


def evidence_problems(
    repo_root: Path,
    ticket_id: str | int,
    head_sha: str,
    required_rules: tuple[str, ...] | list[str] = (),
    review_context: str | None = None,
    required_lenses: tuple[str, ...] | list[str] = (),
) -> list[str]:
    """Reasons the evidence for a ticket is not acceptable at head_sha. An empty list means acceptable.

    required_lenses is empty for a standard review; a deep review must list each one with ok on its Lenses line.
    """
    tid = validate_id(ticket_id)
    return _checks_problems(checks_evidence_path(repo_root, tid), head_sha) + _review_problems(
        review_evidence_path(repo_root, tid), head_sha, required_rules, review_context, required_lenses
    )


def ticket_head_sha(repo_root: Path, ticket_id: str | int) -> str:
    """Commit at the head of bong/ticket-<id>. Raises RuntimeError when the branch is missing."""
    tid = validate_id(ticket_id)
    return run_cmd(["git", "rev-parse", f"bong/ticket-{tid}"], cwd=repo_root).stdout.strip()


def emit(obj: Any, pretty: bool = False) -> None:
    """Print obj as JSON on stdout: compact by default, indented by two spaces when pretty is True."""
    if pretty:
        print(json.dumps(obj, indent=2, ensure_ascii=False))
    else:
        print(json.dumps(obj, separators=(",", ":"), ensure_ascii=False))


def add_common_args(parser: argparse.ArgumentParser) -> None:
    """Add the flags every CLI accepts: --pretty (indented JSON) and --version."""
    parser.add_argument("--pretty", action="store_true", help="Indent JSON output")
    parser.add_argument("--version", action="version", version=f"bong-skills {BONG_VERSION}")
