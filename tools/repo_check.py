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
import os
import re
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
    ("window", "window/README.md"),
    ("mem", "mem/README.md"),
    ("graph", "graph/README.md"),
    ("control", "control/README.md"),
    ("control/examples", "control/examples/README.md"),
)
# Tooling instructions join coverage once written; older worktrees need no copy.
OPTIONAL_ACTIVE_DOCS = ("tools/README.md",)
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


def read_text(path: str) -> str:
    with open(path, "r", encoding="utf-8", errors="replace") as fh:
        return fh.read()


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
    path = os.path.join(root, rel_doc)
    text = strip_code(read_text(path))
    here = os.path.dirname(rel_doc)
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
            if frag and frag not in anchors_of(read_text(path)):
                result.error(f"{rel_doc}:{line}", f"anchor not found: {target}")
            continue
        path_part, _, frag = target.partition("#")
        path_part = path_part.split("?", 1)[0]
        if not path_part:
            continue
        result.checked_links += 1
        resolved = os.path.normpath(os.path.join(here, path_part))
        if resolved.startswith(".."):
            result.error(f"{rel_doc}:{line}", f"link escapes the repository: {target}")
            continue
        absolute = os.path.join(root, resolved)
        if not os.path.exists(absolute):
            result.error(f"{rel_doc}:{line}", f"missing target: {target}")
            continue
        if frag:
            result.checked_anchors += 1
            if os.path.isfile(absolute) and absolute.lower().endswith(".md"):
                if frag not in anchors_of(read_text(absolute)):
                    result.error(f"{rel_doc}:{line}", f"anchor not found: {target}")


def check_entry_routes(root: str, result: Result) -> None:
    """Require visible inline Markdown routes; reading is not attested.

    check_links validates each route's target and anchor through ACTIVE_DOCS.
    Comments and code examples cannot stand in for a user-visible entry link.
    """
    for rel_doc in ENTRY_ROUTE_DOCS:
        path = os.path.join(root, rel_doc)
        if not os.path.isfile(path):
            result.error(rel_doc, "conditional entry route input is missing")
            continue
        text = strip_code(read_text(path))
        here = os.path.dirname(rel_doc)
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
            resolved = os.path.normpath(os.path.join(here, path_part))
            if resolved == os.path.normpath(ENTRY_TARGET):
                found = True
                break
        if not found:
            result.error(
                rel_doc,
                f"missing visible relative entry link to {ENTRY_TARGET}#{ENTRY_ANCHOR}",
            )


def check_required(root: str, result: Result) -> None:
    for rel in REQUIRED_NONEMPTY:
        path = os.path.join(root, rel)
        if not os.path.exists(path):
            result.error(rel, "required input is missing")
        elif os.path.getsize(path) < 200:
            result.error(rel, f"required input is suspiciously small ({os.path.getsize(path)} bytes)")


def active_module_readmes(root: str) -> list[str]:
    """Return READMEs required by modules that actually exist.

    A minimal fixture without a module must not need that module's README. If
    the module directory exists, however, its README is an active formal input,
    not an optional historical file.
    """
    return [
        rel for module, rel in MODULE_READMES
        if os.path.isdir(os.path.join(root, module))
    ]


def check_module_readmes(root: str, result: Result) -> None:
    for rel in active_module_readmes(root):
        path = os.path.join(root, rel)
        if not os.path.exists(path):
            result.error(rel, "module README is missing")
        elif not os.path.isfile(path):
            result.error(rel, "module README is not a regular file")
        elif not read_text(path).strip():
            result.error(rel, "module README is empty")


def check_active_task(root: str, result: Result) -> list:
    """Return the single declared active task (or [] for an explicit none).

    The declaration is one row in NEXT.md; pinned issued history elsewhere in
    the card is not consulted. Missing, repeated or unrecognised declarations
    are violations: an omitted declaration must not become a silent green.
    """
    path = os.path.join(root, "NEXT.md")
    if not os.path.exists(path):
        result.error("NEXT.md", "active card is missing")
        return []
    text = FENCE_RE.sub("", read_text(path))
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
    target = os.path.join(root, rel)
    if not os.path.isfile(target):
        result.error(rel, "declared active task does not exist")
        return []
    if not read_text(target).strip():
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
        path = os.path.join(root, *parts)
        if not os.path.isfile(path):
            result.error(rel, "explicit hash manifest is missing")
            continue
        for number, line in enumerate(read_text(path).splitlines(), start=1):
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
    root = os.path.abspath(args.root)
    if not os.path.isdir(root):
        print(f"repo-check: root is not a directory: {root}")
        return 2
    if not os.path.exists(os.path.join(root, "AGENTS.md")) and not os.path.exists(os.path.join(root, "README.md")):
        print(f"repo-check: {root} does not look like the repository root (no AGENTS.md/README.md)")
        return 2

    result = Result()
    active_tasks = check_active_task(root, result)
    documents = list(ACTIVE_DOCS)
    for rel in OPTIONAL_ACTIVE_DOCS:
        if os.path.isfile(os.path.join(root, rel)) and rel not in documents:
            documents.append(rel)
    for rel in active_module_readmes(root):
        if rel not in documents:
            documents.append(rel)
    for rel in active_tasks:
        if rel not in documents:
            documents.append(rel)
    for rel in documents:
        if os.path.exists(os.path.join(root, rel)):
            check_links(root, rel, result)
    check_entry_routes(root, result)
    check_required(root, result)
    check_module_readmes(root, result)
    check_hashes(root, result, args.hash_manifest)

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

