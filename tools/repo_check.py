#!/usr/bin/env python3
"""Local repository check for the Fractal repo — DSH-06.

Runs on the standard library only (no pip packages, no dsh, no network). It is
the local gate; GitHub workflows, pull requests and the former PR template are
not inputs and are not required.

It checks formal, deterministic things:

* relative Markdown links in the *active* documents resolve to existing targets;
* local anchors (#fragment) of those links resolve to a heading in the target;
* the required active inputs exist and are not empty — including PRODUCT,
  DEPENDENCIES, the design catalogue entry, the submission form and the current
  method subdocuments;
* existing product modules expose a non-empty README that joins the active link
  scan: window, mem, graph, control and control/examples. A missing module does
  not require a README; an existing module with no/empty README is a finding;
* NEXT declares the active task explicitly with one row
  `| Активное поручение | ... |`: either a local `tasks/<file>` or `нет`
  (regular none). A declared task must exist, be non-empty and joins the active
  route; pinned/frozen issued history never becomes active and needs no local
  copy. A missing or ambiguous declaration is an error, never a silent green;
* AGENTS, README and the submission form visibly link to the canonical
  conditional entry section (presence of a route, not evidence of reading or
  compliance);
* every hash record in an *explicitly named* hash manifest is formally a SHA256
  (64 hex characters, optional size, then a path). Historical
  `reports/*/hashes/*.txt` and `reports/*/restore/expected-SHA256.txt` files are
  not discovered or required; pass `--hash-manifest RELPATH` to assign one.
  These are syntax checks, never byte verification of the named targets.

What it does NOT check: whether a document is true, complete or accepted, whether
a Windows configuration works, or whether a pinned external address still serves
the same content. Fenced code blocks, inline code, external URLs, historical
reports, historical task texts and frozen reference snapshots are not an active
route and are intentionally out of scope.

Exit codes: 0 clean, 1 violations found, 2 usage/repository problem.
"""
from __future__ import annotations

import argparse
import importlib.util
import ntpath
import os
import posixpath
import re
import stat
import sys

ACTIVE_DOCS = [
    "AGENTS.md",
    "DEPENDENCIES.md",
    "MEMORY.md",
    "NEXT.md",
    "OBLIGATIONS.md",
    "PARTICIPANTS.md",
    "PRODUCT.md",
    "README.md",
    "SOURCES.md",
    "design/README.md",
    "method/README.md",
    "method/local-acceptance.md",
    "method/session-policy.md",
    "method/sol.md",
    "method/submission.md",
]
REQUIRED_NONEMPTY = [
    "AGENTS.md",
    "DEPENDENCIES.md",
    "MEMORY.md",
    "NEXT.md",
    "OBLIGATIONS.md",
    "PARTICIPANTS.md",
    "PRODUCT.md",
    "README.md",
    "SOURCES.md",
    "design/README.md",
    "method/README.md",
    "method/local-acceptance.md",
    "method/session-policy.md",
    "method/sol.md",
    "method/submission.md",
]
# Directories that are history or frozen snapshots, not an active route.
# Link checking runs over ACTIVE_DOCS plus the one task *declared* active in
# NEXT.md (`| Активное поручение | ... |`). Every other file under tasks/ stays
# historical: a pinned URL to an issued task does not require a local copy, and
# the directory alone is not a reason to treat a task as an active route.
ACTIVE_ROW_RE = re.compile(r"^\|\s*Активное поручение\s*\|\s*(.*?)\s*\|\s*$", re.MULTILINE)
TASK_REF_RE = re.compile(r"`?(tasks/[A-Za-z0-9._-]+\.[A-Za-z0-9]+)`?")
TASK_LINK_RE = re.compile(r"\[[^\]]*\]\((tasks/[A-Za-z0-9._-]+\.[A-Za-z0-9]+)\)")
ACTIVE_NONE = {"нет", "none", "—"}
# Module READMEs are conditional: a module that exists must have a non-empty
# README, and that README joins the same active link/anchor scan. The directory
# itself is never used to activate historical reports, tasks or archives.
MODULE_READMES = (
    ("execution", "execution/README.md"),
    ("window", "window/README.md"),
    ("mem", "mem/README.md"),
    ("graph", "graph/README.md"),
    ("control", "control/README.md"),
    ("control/examples", "control/examples/README.md"),
)
# Tooling instructions join coverage once written; older worktrees need no copy.
OPTIONAL_ACTIVE_DOCS = ("tools/README.md", "PROJECT.md")
LINK_RE = re.compile(r"\[[^\]]*\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)")
HEADING_RE = re.compile(r"^(#{1,6})\s+(.*)$", re.MULTILINE)
FENCE_RE = re.compile(r"```.*?```", re.DOTALL)
INLINE_CODE_RE = re.compile(r"`[^`]*`")
CODE_SPAN_RE = re.compile(r"(?<!`)(?P<ticks>`+)(?!`).*?(?<!`)(?P=ticks)(?!`)", re.DOTALL)
FENCE_START_RE = re.compile(r"^[ ]{0,3}(`{3,}|~{3,})(.*)$")
HTML_CODE_RE = re.compile(
    r"<(code|pre|script|style)\b[^>]*>.*?(?:</\1\s*>|\Z)", re.IGNORECASE | re.DOTALL,
)
ENTRY_ROUTE_DOCS = ("AGENTS.md", "README.md", "method/submission.md")
ENTRY_TARGET = "method/README.md"
ENTRY_ANCHOR = "обязательный-вход-по-условию"
SHA256_LINE_RE = re.compile(r"^([0-9A-Fa-f]{64})\s+(\d+)?\s*(\S.*)?$")


class Result:
    def __init__(self) -> None:
        self.errors = []
        self.checked_links = 0
        self.checked_anchors = 0
        self.checked_hashes = 0

    def error(self, where: str, message: str) -> None:
        self.errors.append(f"{where}: {message}")


def _load_file_guard():
    # Use the sibling stdlib-only reader without depending on cwd/sys.path.
    path = os.path.join(os.path.dirname(__file__), "handoff.py")
    spec = importlib.util.spec_from_file_location("_repo_check_file_guard", path)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


_file_guard = _load_file_guard()


class SourceBoundaryError(Exception):
    def __init__(self, cause: str) -> None:
        super().__init__(cause)
        self.cause = cause


def _component(part: str) -> None:
    if (not part or part in (".", "..") or ":" in part
            or any(ord(ch) < 32 for ch in part) or part.endswith((" ", "."))
            or part.split(".", 1)[0].upper() in _file_guard.RESERVED_NAMES):
        raise SourceBoundaryError("invalid path component")
    if part.casefold() in _file_guard.PROTECTED_COMPONENTS:
        raise SourceBoundaryError("protected namespace")


def _relative(rel: str) -> list[str]:
    if (not isinstance(rel, str) or not rel or "\\" in rel
            or rel.startswith("/") or ntpath.splitdrive(rel)[0]):
        raise SourceBoundaryError("path must be repository-relative")
    parts = rel.split("/")
    for part in parts:
        _component(part)
    return parts


def _link_path(here: str, target: str) -> str:
    # Check Windows drives/UNC on every platform; C: is never an external URI.
    if (not target or ntpath.splitdrive(target)[0]
            or target.startswith(("/", "\\")) or "\\" in target):
        raise SourceBoundaryError("link must be repository-relative")
    for part in target.split("/"):
        if part not in (".", ".."):
            _component(part)
    resolved = posixpath.normpath(posixpath.join(here, target))
    if resolved == ".." or resolved.startswith("../"):
        raise SourceBoundaryError("link escapes the repository")
    if resolved != ".":
        _relative(resolved)
    return resolved


def _stat(path: str):
    try:
        value = os.lstat(path)
    except FileNotFoundError as exc:
        raise SourceBoundaryError("missing path") from exc
    except OSError as exc:
        raise SourceBoundaryError("unreadable path") from exc
    if (stat.S_ISLNK(value.st_mode)
            or getattr(value, "st_file_attributes", 0)
            & getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0)):
        raise SourceBoundaryError("reparse point")
    return value


class Sources:
    """Repository-local input boundary; contents only through a verified FD.

    This is the same cooperating-file model as handoff, not an OS sandbox
    against hostile concurrent directory replacement.
    """
    def __init__(self, root: str) -> None:
        raw = os.fspath(root)
        if raw.startswith(("\\\\", "//")):
            raise SourceBoundaryError("UNC/device root is unsupported")
        self.root = os.path.abspath(raw)
        drive, tail = os.path.splitdrive(self.root)
        parts = [part for part in tail.split(os.sep) if part]
        if not parts:
            raise SourceBoundaryError("root is too broad")
        current = drive + os.sep
        # Reject the whole lexical namespace before inspecting any component.
        for part in parts:
            _component(part)
        for part in parts:
            current = os.path.join(current, part)
            if not stat.S_ISDIR(_stat(current).st_mode):
                raise SourceBoundaryError("root chain is not a directory")

    def inspect(self, rel: str):
        parts = [] if rel == "." else _relative(rel)
        # Re-check the root as well as children for every read/probe.
        Sources(self.root)
        current = self.root
        value = _stat(current)
        for index, part in enumerate(parts):
            current = os.path.join(current, part)
            value = _stat(current)
            if index < len(parts) - 1 and not stat.S_ISDIR(value.st_mode):
                raise SourceBoundaryError("non-directory path component")
        if stat.S_ISREG(value.st_mode):
            if value.st_nlink != 1:
                raise SourceBoundaryError("hardlinked file")
        elif not stat.S_ISDIR(value.st_mode):
            raise SourceBoundaryError("not a regular file or directory")
        return value

    def read_text(self, rel: str) -> str:
        value = self.inspect(rel)
        if not stat.S_ISREG(value.st_mode):
            raise SourceBoundaryError("not a regular file")
        path = os.path.join(self.root, *_relative(rel))
        try:
            # Preserve the old read-all semantics, bounded by this file's
            # observed size; no unrelated handoff packet-size policy is added.
            data = _file_guard.read_regular_bytes(path, value.st_size, expected=value)
        except _file_guard.HandoffError as exc:
            raise SourceBoundaryError(exc.cause) from exc
        self.inspect(rel)
        return data.decode("utf-8", errors="replace")


def _input_error(result: Result, rel: str, error: SourceBoundaryError,
                 missing: str) -> None:
    result.error(rel, missing if error.cause == "missing path"
                 else f"repository input refused: {error.cause}")


def read_text(root: str, rel: str, result: Result, missing: str,
              where: str | None = None) -> str | None:
    try:
        return Sources(root).read_text(rel)
    except SourceBoundaryError as exc:
        _input_error(result, where or rel, exc, missing)
        return None


def inspect_input(root: str, rel: str, result: Result, missing: str | None = None,
                  where: str | None = None):
    try:
        return Sources(root).inspect(rel)
    except SourceBoundaryError as exc:
        if exc.cause != "missing path" or missing is not None:
            _input_error(result, where or rel, exc, missing or "missing input")
        return None


def strip_code(text: str) -> str:
    """Exclude comments and code from the supported Markdown link/heading scan."""
    visible = []
    fence = None
    in_comment = False
    for line in text.splitlines(keepends=True):
        marker = FENCE_START_RE.match(line.rstrip("\r\n"))
        if fence:
            if (marker and marker.group(1)[0] == fence[0]
                    and len(marker.group(1)) >= fence[1] and not marker.group(2).strip()):
                fence = None
            visible.append("\n")
            continue
        parts = []
        rest = line
        while rest:
            if in_comment:
                end = rest.find("-->")
                if end < 0:
                    break
                rest = rest[end + 3:]
                in_comment = False
            else:
                start = rest.find("<!--")
                if start < 0:
                    parts.append(rest)
                    break
                parts.append(rest[:start])
                rest = rest[start + 4:]
                in_comment = True
        line = "".join(parts)
        marker = FENCE_START_RE.match(line.rstrip("\r\n"))
        if marker:
            fence = (marker.group(1)[0], len(marker.group(1)))
        if marker or line.startswith(("    ", "\t")):
            visible.append("\n")
        else:
            visible.append(line if line.endswith("\n") else line + "\n")
    return CODE_SPAN_RE.sub("", HTML_CODE_RE.sub("", "".join(visible)))


def slug(heading: str) -> str:
    text = heading.strip()
    text = re.sub(r"!\[[^\]]*\]\([^)]*\)", "", text)
    text = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", text)
    text = text.replace("`", "").replace("*", "")
    text = text.lower()
    text = re.sub(r"[^\w\s-]", "", text, flags=re.UNICODE)
    text = text.strip()
    # GitHub turns every whitespace character into one hyphen (double spaces stay double).
    return re.sub(r"\s", "-", text)


def anchors_of(text: str) -> set:
    return {slug(m.group(2)) for m in HEADING_RE.finditer(strip_code(text))}


def check_links(root: str, rel_doc: str, result: Result) -> None:
    raw = read_text(root, rel_doc, result, "document is missing")
    if raw is None:
        return
    text = strip_code(raw)
    here = posixpath.dirname(rel_doc)
    for match in LINK_RE.finditer(text):
        target = match.group(1).strip()
        line = text.count("\n", 0, match.start()) + 1
        if not target:
            continue
        if re.match(r"^(https?:|mailto:|tel:)", target, re.IGNORECASE):
            continue
        if target.startswith("#"):
            result.checked_anchors += 1
            frag = target[1:]
            if frag and frag not in anchors_of(raw):
                result.error(f"{rel_doc}:{line}", f"anchor not found: {target}")
            continue
        path_part, _, frag = target.partition("#")
        path_part = path_part.split("?", 1)[0]
        if not path_part:
            continue
        result.checked_links += 1
        try:
            resolved = _link_path(here, path_part)
        except SourceBoundaryError as exc:
            result.error(f"{rel_doc}:{line}", f"{exc.cause}: {target}")
            continue
        entry = inspect_input(root, resolved, result, f"missing target: {target}",
                              where=f"{rel_doc}:{line}")
        if entry is None:
            continue
        if frag:
            result.checked_anchors += 1
            if resolved.lower().endswith(".md"):
                target_text = read_text(root, resolved, result, f"missing target: {target}",
                                        where=f"{rel_doc}:{line}")
                if target_text is not None and frag not in anchors_of(target_text):
                    result.error(f"{rel_doc}:{line}", f"anchor not found: {target}")


def check_entry_routes(root: str, result: Result) -> None:
    """Require visible inline Markdown routes; reading is not attested.

    check_links validates each route's target and anchor through ACTIVE_DOCS.
    Comments and code examples cannot stand in for a user-visible entry link.
    """
    for rel_doc in ENTRY_ROUTE_DOCS:
        raw = read_text(root, rel_doc, result, "conditional entry route input is missing")
        if raw is None:
            continue
        text = strip_code(raw)
        here = posixpath.dirname(rel_doc)
        found = False
        for match in LINK_RE.finditer(text):
            # An image or an empty label is not a visible navigation link.
            if match.start() and text[match.start() - 1] == "!":
                continue
            preceding = text[:match.start()]
            if (len(preceding) - len(preceding.rstrip("\\"))) % 2:
                continue
            label = match.group(0).split("]", 1)[0][1:].strip()
            if not label:
                continue
            target = match.group(1)
            path_part, separator, fragment = target.partition("#")
            if (not separator or fragment != ENTRY_ANCHOR
                    or re.match(r"^[A-Za-z][A-Za-z0-9+.-]*:", path_part)
                    or path_part.startswith(("/", "\\"))):
                continue
            path_part = path_part.split("?", 1)[0]
            try:
                resolved = _link_path(here, path_part)
            except SourceBoundaryError:
                continue
            if resolved == ENTRY_TARGET:
                found = True
                break
        if not found:
            result.error(
                rel_doc,
                f"missing visible relative entry link to {ENTRY_TARGET}#{ENTRY_ANCHOR}",
            )


def check_required(root: str, result: Result) -> None:
    for rel in REQUIRED_NONEMPTY:
        entry = inspect_input(root, rel, result, "required input is missing")
        if entry is None:
            continue
        if not stat.S_ISREG(entry.st_mode):
            result.error(rel, "required input is not a regular file")
        elif entry.st_size < 200:
            result.error(rel, f"required input is suspiciously small ({entry.st_size} bytes)")


def active_module_readmes(root: str, result: Result | None = None) -> list[str]:
    """Return READMEs required by modules that actually exist.

    A minimal fixture without a module must not need that module's README. If
    the module directory exists, however, its README is an active formal input,
    not an optional historical file.
    """
    result = result if result is not None else Result()
    return [rel for module, rel in MODULE_READMES
            if (entry := inspect_input(root, module, result)) is not None
            and stat.S_ISDIR(entry.st_mode)]


def check_module_readmes(root: str, result: Result) -> None:
    for rel in active_module_readmes(root, result):
        text = read_text(root, rel, result, "module README is missing")
        if text is not None and not text.strip():
            result.error(rel, "module README is empty")


def check_active_task(root: str, result: Result) -> list:
    """Return the single declared active task (or [] for an explicit none).

    The declaration is one row in NEXT.md; pinned issued history elsewhere in
    the card is not consulted. Missing, repeated or unrecognised declarations
    are violations: an omitted declaration must not become a silent green.
    """
    raw_text = read_text(root, "NEXT.md", result, "active card is missing")
    if raw_text is None:
        return []
    text = FENCE_RE.sub("", raw_text)
    rows = ACTIVE_ROW_RE.findall(text)
    if not rows:
        result.error("NEXT.md", "no explicit active task declaration ('| Активное поручение | ... |')")
        return []
    if len(rows) > 1:
        result.error("NEXT.md", "ambiguous active task declaration: more than one row")
        return []
    raw = rows[0].strip()
    if raw.lower() in ACTIVE_NONE:
        return []
    link = TASK_LINK_RE.fullmatch(raw)
    plain = TASK_REF_RE.fullmatch(raw)
    if link:
        rel = link.group(1)
    elif plain:
        rel = plain.group(1)
    else:
        result.error("NEXT.md", f"unrecognized active task declaration: {raw}")
        return []
    task_text = read_text(root, rel, result, "declared active task does not exist")
    if task_text is None:
        return []
    if not task_text.strip():
        result.error(rel, "active task is empty")
    return [rel]


def check_hashes(root: str, result: Result, manifests=None) -> None:
    """Check syntax of explicitly designated hash manifests only.

    No manifest is required by default. Historical ``reports/`` files are not
    discovered by directory glob and are not active merely because they exist.
    Pass one relative path or a sequence of relative paths to opt in. These
    checks validate record syntax; they do not hash the named target files.
    """
    if manifests is None:
        return
    if isinstance(manifests, str):
        manifests = [manifests]
    for raw in manifests:
        rel = str(raw).replace("\\", "/")
        parts = rel.split("/")
        if (not rel or rel.startswith("/") or re.match(r"^[A-Za-z]:", rel)
                or any(part in ("", ".", "..") for part in parts)):
            result.error(str(raw), "explicit hash manifest must be a repo-relative path")
            continue
        text = read_text(root, rel, result, "explicit hash manifest is missing")
        if text is None:
            continue
        for number, line in enumerate(text.splitlines(), start=1):
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            result.checked_hashes += 1
            m = SHA256_LINE_RE.match(line.strip())
            if not m:
                result.error(f"{rel}:{number}", "hash record is not '<64 hex> [size] <path>'")
                continue
            if m.group(2) is not None and not m.group(2).isdigit():
                result.error(f"{rel}:{number}", "size field is not a number")
            if m.group(3) is None:
                result.error(f"{rel}:{number}", "hash record has no path")


def check_project_truth(root: str, result: Result) -> None:
    """Enforce the adopted source/view relation without running data as code.

    Older checkouts and minimal fixtures without adoption remain supported.
    Once a generated entry exists, removing its canonical data is a violation.
    The generator is a trusted sibling of this checker, never a path from JSON.
    """
    present = inspect_input(root, "project.json", result)
    if present is None:
        entry = read_text(root, "NEXT.md", result, "active card is missing")
        if entry and "<!-- GENERATED from repo/project.json;" in entry:
            result.error("project.json", "canonical source missing from adopted generated project")
        return
    try:
        path = os.path.join(os.path.dirname(__file__), "project_truth.py")
        spec = importlib.util.spec_from_file_location("_repo_check_project_truth", path)
        module = importlib.util.module_from_spec(spec)
        assert spec.loader is not None
        spec.loader.exec_module(module)
        checked = module.run(root)
        if not checked["ok"]:
            result.error("project.json", "generated publication drift: " + str(checked))
    except (OSError, ValueError, TypeError, UnicodeError) as exc:
        result.error("project.json", "canonical validation failed: " + str(exc))


def main() -> int:
    parser = argparse.ArgumentParser(description="Cheap formal check of the Fractal repo")
    parser.add_argument("--root", default=os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
                        help="repository root (default: parent of this script's directory)")
    parser.add_argument("--quiet", action="store_true", help="only print the final summary")
    parser.add_argument(
        "--hash-manifest", action="append", default=[], metavar="RELPATH",
        help="explicit historical hash manifest to syntax-check (repeatable)",
    )
    args = parser.parse_args()
    try:
        root = Sources(args.root).root
    except SourceBoundaryError as exc:
        print(f"repo-check: root refused: {exc.cause}")
        return 2
    if not any(os.path.lexists(os.path.join(root, rel)) for rel in ("AGENTS.md", "README.md")):
        print(f"repo-check: {root} does not look like the repository root (no AGENTS.md/README.md)")
        return 2

    result = Result()
    active_tasks = check_active_task(root, result)
    documents = list(ACTIVE_DOCS)
    for rel in OPTIONAL_ACTIVE_DOCS:
        if inspect_input(root, rel, result) is not None and rel not in documents:
            documents.append(rel)
    for rel in active_module_readmes(root, result):
        if rel not in documents:
            documents.append(rel)
    for rel in active_tasks:
        if rel not in documents:
            documents.append(rel)
    for rel in documents:
        if inspect_input(root, rel, result) is not None:
            check_links(root, rel, result)
    check_entry_routes(root, result)
    check_required(root, result)
    check_module_readmes(root, result)
    check_hashes(root, result, args.hash_manifest)
    check_project_truth(root, result)

    if result.errors:
        print(f"repo-check: {len(result.errors)} violation(s)")
        for line in result.errors:
            print("  " + line)
        return 1
    if not args.quiet:
        print(f"repo-check: ok — {len(documents)} active documents, "
              f"{result.checked_links} relative links, {result.checked_anchors} anchors, "
              f"{result.checked_hashes} hash records checked")
    return 0


if __name__ == "__main__":
    sys.exit(main())

