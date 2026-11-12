#!/usr/bin/env python3
"""Bounded, verifiable dev handoff packets and a read-only retention inspector.

This is development automation for a cooperating same-user technical consumer,
not a product CLI, model loop, native transport or authority mechanism.

The module has three commands:

* ``pack`` reads only the explicit refs selected by a JSON SPEC, binds each
  source to its actual raw-byte SHA-256 and size, and writes one deterministic
  ``fractal.dev.handoff.v1`` packet to stdout or to a new ``--out`` file.
* ``verify`` re-checks the packet, the expected consumer, the root binding, the
  embedded bytes and the live sources immediately before consumption.  On
  success it prints the exact verified snapshot text (or the same bytes inside
  a versioned JSON envelope).  That text carries each source's role, declared
  status, basis, span and whether current live freshness was checked.
  It never rebuilds a packet silently.
* ``retention inspect`` explains the lifecycle facts the author declared for an
  explicit target list.  It is strictly read-only: no delete, move, rebuild,
  prune, checkpoint, kill or recursive directory measurement.

Standard library only.  It does not execute source files or packet/manifest
text, use the network, or read protected namespaces.  A packet hash binds bytes,
not truth, acceptance, authority or completeness; the consumer ID is a
same-user cooperating binding, not cryptographic authentication.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import posixpath
import re
import stat
import subprocess
import sys
import threading
from typing import Any, Iterable

TOOL = "fractal-dev-handoff/1"
PACKET_SCHEMA = "fractal.dev.handoff.v1"
SPEC_SCHEMA = "fractal.dev.handoff.spec.v1"
VERIFY_SCHEMA = "fractal.dev.handoff.verify.v1"
MANIFEST_SCHEMA = "fractal.dev.retention.v1"
REPORT_SCHEMA = "fractal.dev.retention.report.v1"

HARD_MAX_REFS = 32
HARD_MAX_SOURCE_BYTES = 256 * 1024
HARD_MAX_TEXT_BYTES = 64 * 1024
HARD_MAX_PACKET_BYTES = 2 * 1024 * 1024
HARD_MAX_SPEC_BYTES = 256 * 1024
HARD_MAX_MANIFEST_BYTES = 512 * 1024
HARD_MAX_OMISSIONS = 64
HARD_MAX_UNKNOWNS = 32
HARD_MAX_TARGETS = 256
HARD_MAX_REFS_PER_TARGET = 64

HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
HEX64_ANY_CASE_RE = re.compile(r"^[0-9A-Fa-f]{64}$")
GIT_COMMIT_RE = re.compile(r"^[0-9a-f]{40}$")
CONSUMER_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._:/@+-]{0,127}$")
TOKEN_RE = re.compile(r"^[a-z][a-z0-9._-]{0,31}$")
TARGET_ID_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$")
DRIVE_RE = re.compile(r"^[A-Za-z]:$")
RESERVED_NAMES = {
    "CON", "PRN", "AUX", "NUL",
    *(f"COM{i}" for i in range(1, 10)),
    *(f"LPT{i}" for i in range(1, 10)),
}
PROTECTED_COMPONENTS = {
    ".git", ".codex", ".codex-arch", ".ssh", ".aws", ".gnupg",
    "private", "auth", "skills", "credentials", "secrets",
    "fractal-data", "fractal_data", "homes",
}
ROLES = {"primary", "evidence", "derived", "runtime"}
CONSUMER_STATES = {"actual", "none", "unknown"}
ACCESS_VALUES = {"read", "denied"}
EXPECTED_TYPES = {"file", "directory"}
GUARANTEE = (
    "SHA-256 binds the exact selected bytes. It does not establish truth, "
    "acceptance, authority, completeness or usefulness. live refs are checked "
    "at pack and verify time; git refs are pinned evidence for the named "
    "commit, not a claim that they are the current live version."
)
SNAPSHOT_HEADER = (
    "# fractal.dev.handoff snapshot\n"
    "# consumer: {consumer}\n"
    "# origin: reference\n"
    "# user_authority: false\n"
    "# applicability: declared status is not acceptance; "
    "a git pin does not establish current live freshness\n"
)

SPEC_KEYS = {
    "schema", "consumer", "task", "revision", "owner", "cleanup_event",
    "bounds", "sources", "omissions", "unknowns",
}
SPEC_REQUIRED = {
    "schema", "consumer", "owner", "cleanup_event", "sources",
}
SPEC_SOURCE_KEYS = {"path", "mode", "commit", "role", "status", "span"}
STATUS_KEYS = {"value", "declared_by", "basis"}
SPAN_KEYS = {"start_line", "end_line"}
BOUNDS_KEYS = {"max_refs", "max_source_bytes", "max_text_bytes"}
OMISSION_KEYS = {"path", "reason"}

PACKET_KEYS = {
    "schema", "tool", "packet_id", "packet_digest", "origin",
    "user_authority", "consumer", "task", "revision", "root", "bounds",
    "sources", "coverage", "snapshot", "guarantee", "owner", "cleanup_event",
}
PACKET_REQUIRED = PACKET_KEYS
SOURCE_KEYS = {"path", "mode", "commit", "role", "status", "sha256", "size", "content"}
SOURCE_REQUIRED = {"path", "mode", "role", "status", "sha256", "size", "content"}
CONTENT_KEYS = {"sha256", "size", "text", "span"}
CONTENT_REQUIRED = {"sha256", "size", "text"}
COVERAGE_KEYS = {
    "selected_count", "included_bytes", "scope", "omissions", "unknowns", "note",
}
COVERAGE_REQUIRED = {"selected_count", "included_bytes", "scope", "omissions", "unknowns"}
ROOT_KEYS = {"binding"}
SNAPSHOT_KEYS = {"sha256", "size", "text"}
SNAPSHOT_REQUIRED = {"sha256", "size", "text"}

MANIFEST_KEYS = {"schema", "targets", "notes"}
TARGET_KEYS = {
    "id", "path", "artifact_role", "owner", "consumer", "source_refs",
    "update_trigger", "retention", "close", "cleanup", "known_state",
    "declared_size", "access", "expected_type",
}
TARGET_REQUIRED = {
    "id", "path", "artifact_role", "owner", "consumer", "update_trigger",
    "retention", "close", "cleanup",
}
CONSUMER_KEYS = {"state", "id", "task"}
SOURCE_REF_KEYS = {"path", "sha256", "version"}
CONDITION_KEYS = {"condition", "fact", "met"}
CONDITION_REQUIRED = {"condition"}
KNOWN_STATE_KEYS = {"blocked", "failed", "note"}


class HandoffError(Exception):
    """A safe, deliberate command failure."""

    exit_code = 2

    def __init__(self, cause: str, message: str) -> None:
        super().__init__(message)
        self.cause = cause
        self.message = message


class UsageError(HandoffError):
    """Invalid invocation, input or unsupported schema (exit 2)."""

    exit_code = 2


class Violation(HandoffError):
    """A bounded/verification/staleness violation (exit 1)."""

    exit_code = 1


class _DuplicateKey(Exception):
    pass


# ---------------------------------------------------------------- small helpers


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _canonical(value: Any) -> bytes:
    try:
        text = json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
        return text.encode("utf-8")
    except (TypeError, ValueError, UnicodeEncodeError) as exc:
        raise UsageError("unencodable_json", "a value is not valid UTF-8 JSON") from exc


def _json_pretty(value: Any) -> bytes:
    try:
        text = json.dumps(value, ensure_ascii=False, sort_keys=True, indent=2)
        return (text + "\n").encode("utf-8")
    except (TypeError, ValueError, UnicodeEncodeError) as exc:
        raise UsageError("unencodable_json", "a value is not valid UTF-8 JSON") from exc


def _utf8(value: str, label: str, error_cls: type[HandoffError] = UsageError) -> bytes:
    try:
        return value.encode("utf-8")
    except UnicodeEncodeError as exc:
        raise error_cls("invalid_utf8", f"{label} is not valid UTF-8 text") from exc


def _decode_utf8(value: bytes, label: str, error_cls: type[HandoffError] = UsageError) -> str:
    try:
        return value.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise error_cls("invalid_utf8", f"{label} is not valid UTF-8 text") from exc


def _no_duplicate_keys(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise _DuplicateKey(key)
        result[key] = value
    return result


def _reject_json_constant(value: str) -> None:
    raise ValueError(f"non-standard JSON constant: {value}")


def _load_json(data: bytes, label: str, schema: str | None = None) -> dict[str, Any]:
    try:
        value = json.loads(
            data.decode("utf-8"),
            object_pairs_hook=_no_duplicate_keys,
            parse_constant=_reject_json_constant,
        )
    except UnicodeDecodeError as exc:
        raise UsageError("invalid_utf8", f"{label} is not valid UTF-8 JSON") from exc
    except _DuplicateKey as exc:
        raise UsageError("duplicate_json_key", f"{label} repeats a JSON object key") from exc
    except json.JSONDecodeError as exc:
        raise UsageError(
            "malformed_json", f"{label} is not valid JSON (line {exc.lineno})"
        ) from exc
    except ValueError as exc:
        raise UsageError("malformed_json", f"{label} is not valid JSON") from exc
    if not isinstance(value, dict):
        raise UsageError("invalid_json_root", f"{label} must be a JSON object")
    if schema is not None and value.get("schema") != schema:
        raise UsageError("unsupported_schema", f"{label} has an unsupported schema")
    return value


def _check_mapping(
    value: Any,
    label: str,
    allowed: set[str],
    required: Iterable[str],
    error_cls: type[HandoffError] = UsageError,
) -> dict[str, Any]:
    if not isinstance(value, dict):
        raise error_cls("invalid_field", f"{label} must be a JSON object")
    extra = sorted(set(value) - allowed)
    if extra:
        raise error_cls("unknown_field", f"{label} contains an unknown field: {extra[0]}")
    missing = [key for key in required if key not in value]
    if missing:
        raise error_cls("missing_field", f"{label} is missing field: {missing[0]}")
    return value


def _safe_text(
    value: Any,
    label: str,
    max_len: int = 500,
    error_cls: type[HandoffError] = UsageError,
) -> str:
    if not isinstance(value, str) or not value.strip() or len(value) > max_len:
        raise error_cls("invalid_field", f"{label} must be a non-empty string")
    if any(ord(ch) < 32 and ch not in "\n\t" for ch in value):
        raise error_cls("invalid_field", f"{label} contains a control character")
    return value


def _optional_text(
    value: Any,
    label: str,
    max_len: int = 500,
    error_cls: type[HandoffError] = UsageError,
) -> str | None:
    if value is None:
        return None
    return _safe_text(value, label, max_len, error_cls)


def _consumer_id(value: Any, label: str = "consumer", error_cls: type[HandoffError] = UsageError) -> str:
    if not isinstance(value, str) or not CONSUMER_RE.fullmatch(value):
        raise error_cls("invalid_consumer", f"{label} is not a valid consumer ID")
    return value


def _token(value: Any, label: str, error_cls: type[HandoffError] = UsageError) -> str:
    if not isinstance(value, str) or not TOKEN_RE.fullmatch(value):
        raise error_cls("invalid_field", f"{label} is not a valid declared token")
    return value


def _int_field(
    value: Any,
    label: str,
    error_cls: type[HandoffError] = UsageError,
    minimum: int = 0,
) -> int:
    if type(value) is not int or value < minimum:
        raise error_cls("invalid_field", f"{label} must be an integer >= {minimum}")
    return value


def _hex64(
    value: Any,
    label: str,
    error_cls: type[HandoffError] = UsageError,
    lowercase_only: bool = False,
) -> str:
    pattern = HEX64_RE if lowercase_only else HEX64_ANY_CASE_RE
    if not isinstance(value, str) or not pattern.fullmatch(value):
        raise error_cls("invalid_hash", f"{label} must be a SHA-256 hex digest")
    return value.lower()


def _bool_or_null(value: Any, label: str, error_cls: type[HandoffError] = UsageError) -> bool | None:
    if value is None or type(value) is bool:
        return value
    raise error_cls("invalid_field", f"{label} must be true, false or null")


def _check_component(part: str, error_cls: type[HandoffError], *, protect: bool) -> bool:
    if not part or part in (".", ".."):
        raise error_cls("invalid_path", "a path contains an empty, '.' or '..' component")
    if ":" in part:
        raise error_cls("invalid_path", "a path contains an alternate-stream or drive separator")
    if any(ord(ch) < 32 for ch in part):
        raise error_cls("invalid_path", "a path contains a control character")
    if part.endswith((" ", ".")):
        raise error_cls("invalid_path", "a path component ends in a space or dot")
    if part.split(".", 1)[0].upper() in RESERVED_NAMES:
        raise error_cls("invalid_path", "a path uses a reserved Windows device name")
    protected = part.casefold() in PROTECTED_COMPONENTS
    if protected and protect:
        raise error_cls("protected_path", "a path refers to a protected namespace")
    return protected


def _split_abs(path: str, error_cls: type[HandoffError] = UsageError) -> tuple[str, list[str]]:
    if not isinstance(path, str) or not path:
        raise error_cls("invalid_path", "a path must be a non-empty string")
    if path.startswith(("\\\\", "//")):
        raise error_cls("invalid_path", "UNC and device paths are not supported")
    drive, rest = os.path.splitdrive(path)
    if not drive or not DRIVE_RE.fullmatch(drive):
        raise error_cls("invalid_path", "a path must be a local drive path")
    if rest.startswith(("\\\\?\\", "\\\\.\\")):
        raise error_cls("invalid_path", "extended/device path prefixes are not supported")
    parts = [part for part in re.split(r"[\\/]", rest) if part]
    if not parts:
        raise error_cls("invalid_path", "the drive root is too broad a path")
    return drive, parts


def _shape_check_abs(path: str, error_cls: type[HandoffError] = UsageError) -> tuple[str, list[str]]:
    drive, parts = _split_abs(path, error_cls)
    for part in parts:
        _check_component(part, error_cls, protect=True)
    return drive, parts


def _parse_relative(
    rel: Any,
    error_cls: type[HandoffError] = UsageError,
) -> tuple[list[str], bool]:
    if not isinstance(rel, str) or not rel or len(rel) > 1024:
        raise error_cls("invalid_path", "a repo-relative path must be a non-empty string")
    if rel.startswith(("/", "\\")) or "\\" in rel:
        raise error_cls("invalid_path", "a repo-relative path must use forward slashes and no root")
    if os.path.splitdrive(rel)[0]:
        raise error_cls("invalid_path", "a repo-relative path must not contain a drive")
    parts = rel.split("/")
    if any(not part for part in parts):
        raise error_cls("invalid_path", "a repo-relative path has an empty component")
    protected = False
    for part in parts:
        protected = _check_component(part, error_cls, protect=False) or protected
    if posixpath.normpath(rel) != rel:
        raise error_cls("invalid_path", "a repo-relative path is not normalised")
    return parts, protected


def _relative_parts(rel: Any, error_cls: type[HandoffError] = UsageError) -> list[str]:
    parts, protected = _parse_relative(rel, error_cls)
    if protected:
        raise error_cls("protected_path", "a path refers to a protected namespace")
    return parts


def _absolute_contained(root_abs: str, parts: list[str], error_cls: type[HandoffError]) -> str:
    target = os.path.normpath(os.path.join(root_abs, *parts))
    root_norm = os.path.normpath(root_abs)
    try:
        common = os.path.commonpath([root_norm, target])
    except ValueError as exc:
        raise error_cls("path_escape", "a path escapes the declared root") from exc
    if os.path.normcase(common) != os.path.normcase(root_norm):
        raise error_cls("path_escape", "a path escapes the declared root")
    relative = os.path.relpath(target, root_norm)
    if relative == os.pardir or relative.startswith(os.pardir + os.sep):
        raise error_cls("path_escape", "a path escapes the declared root")
    return target


def _is_reparse(st: os.stat_result) -> bool:
    attributes = getattr(st, "st_file_attributes", 0)
    reparse_flag = getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0)
    return bool(attributes & reparse_flag) or stat.S_ISLNK(st.st_mode)


def _same_file(a: os.stat_result, b: os.stat_result) -> bool:
    if a.st_dev != b.st_dev or a.st_size != b.st_size or a.st_mtime_ns != b.st_mtime_ns:
        return False
    if a.st_ino and b.st_ino and a.st_ino != b.st_ino:
        return False
    return True


def _check_chain_abs(
    abs_path: str,
    error_cls: type[HandoffError] = UsageError,
    label: str = "path",
) -> None:
    drive, parts = _shape_check_abs(abs_path, error_cls)
    current = drive + os.sep
    for part in parts:
        current = os.path.join(current, part)
        try:
            st = os.lstat(current)
        except FileNotFoundError as exc:
            raise error_cls("missing_path", f"{label} is missing") from exc
        except PermissionError as exc:
            raise error_cls("unreadable_path", f"{label} is not readable") from exc
        except OSError as exc:
            raise error_cls("unreadable_path", f"{label} cannot be inspected") from exc
        if _is_reparse(st):
            raise error_cls("reparse_path", f"{label} contains a reparse point")


def _stable_read(
    abs_path: str,
    limit: int,
    label: str,
    error_cls: type[HandoffError],
    expected: os.stat_result | None = None,
) -> bytes:
    """Read at most ``limit`` bytes from one regular, verified file."""

    try:
        before = os.lstat(abs_path)
    except FileNotFoundError as exc:
        raise error_cls("missing_path", f"{label} is missing") from exc
    except PermissionError as exc:
        raise error_cls("unreadable_path", f"{label} is not readable") from exc
    except OSError as exc:
        raise error_cls("unreadable_path", f"{label} cannot be inspected") from exc
    if expected is not None and not _same_file(expected, before):
        raise error_cls("path_changed", f"{label} changed after path validation")
    if _is_reparse(before):
        raise error_cls("reparse_path", f"{label} is a reparse point")
    if not stat.S_ISREG(before.st_mode):
        raise error_cls("not_a_file", f"{label} is not a regular file")
    if before.st_nlink != 1:
        raise error_cls("hardlinked_path", f"{label} is a hardlinked file")
    if before.st_size > limit:
        raise error_cls("file_too_large", f"{label} exceeds the {limit} byte limit")
    flags = os.O_RDONLY | getattr(os, "O_BINARY", 0) | getattr(os, "O_NOFOLLOW", 0)
    try:
        fd = os.open(abs_path, flags)
    except FileNotFoundError as exc:
        raise error_cls("path_changed", f"{label} disappeared while being opened") from exc
    except PermissionError as exc:
        raise error_cls("unreadable_path", f"{label} is not readable") from exc
    except OSError as exc:
        raise error_cls("unreadable_path", f"{label} cannot be opened") from exc
    chunks: list[bytes] = []
    total = 0
    try:
        opened = os.fstat(fd)
        if _is_reparse(opened) or not stat.S_ISREG(opened.st_mode) or opened.st_nlink != 1:
            raise error_cls("path_changed", f"{label} changed while being opened")
        if (opened.st_dev, opened.st_ino) != (before.st_dev, before.st_ino):
            raise error_cls("path_changed", f"{label} changed while being opened")
        if opened.st_size != before.st_size:
            raise error_cls("path_changed", f"{label} changed while being opened")
        while True:
            remaining = limit + 1 - total
            try:
                chunk = os.read(fd, min(65536, remaining))
            except OSError as exc:
                raise error_cls("unreadable_path", f"{label} cannot be read") from exc
            if not chunk:
                break
            total += len(chunk)
            if total > limit:
                raise error_cls("file_too_large", f"{label} exceeds the {limit} byte limit")
            chunks.append(chunk)
        after_fd = os.fstat(fd)
    finally:
        os.close(fd)
    try:
        after = os.lstat(abs_path)
    except OSError as exc:
        raise error_cls("path_changed", f"{label} changed while being read") from exc
    if not _same_file(before, after) or not _same_file(before, after_fd):
        raise error_cls("path_changed", f"{label} changed while being read")
    data = b"".join(chunks)
    if len(data) != before.st_size or len(data) != after_fd.st_size:
        raise error_cls("path_changed", f"{label} changed while being read")
    return data


def _read_control(path: str, limit: int, label: str) -> tuple[str, bytes]:
    abs_path = os.path.abspath(os.fspath(path))
    _check_chain_abs(abs_path, UsageError, label)
    return abs_path, _stable_read(abs_path, limit, label, UsageError)


def read_regular_bytes(abs_path: str, limit: int,
                       expected: os.stat_result | None = None) -> bytes:
    """Read a stable, single-link regular file through its verified descriptor.

    The caller must validate its root and path chain first. This primitive does
    not assign a root or allow access to a namespace on the caller's behalf.
    ``expected`` binds that validation to the file opened before content reads.
    """
    return _stable_read(abs_path, limit, "repository source", Violation, expected)


def _validate_root(root: str) -> str:
    try:
        abs_path = os.path.abspath(os.fspath(root))
    except (TypeError, ValueError) as exc:
        raise UsageError("invalid_root", "root must be a filesystem path") from exc
    _check_chain_abs(abs_path, UsageError, "root")
    try:
        st = os.lstat(abs_path)
    except OSError as exc:
        raise UsageError("invalid_root", "root cannot be inspected") from exc
    if _is_reparse(st) or not stat.S_ISDIR(st.st_mode):
        raise UsageError("invalid_root", "root must be a real directory")
    return abs_path


def _root_binding(root_abs: str) -> str:
    try:
        raw = os.fsencode(os.path.normcase(os.path.normpath(os.path.realpath(root_abs))))
    except (TypeError, UnicodeEncodeError) as exc:
        raise UsageError("invalid_root", "root cannot be bound to a stable byte string") from exc
    return "sha256:" + _sha256(raw)


def _read_live_source(root_abs: str, rel: str, limit: int) -> bytes:
    parts = _relative_parts(rel, Violation)
    abs_path = _absolute_contained(root_abs, parts, Violation)
    current = root_abs
    for index, part in enumerate(parts):
        current = os.path.join(current, part)
        try:
            st = os.lstat(current)
        except FileNotFoundError as exc:
            raise Violation("missing_source", f"source is missing: {rel}") from exc
        except PermissionError as exc:
            raise Violation("unreadable_source", f"source is not readable: {rel}") from exc
        except OSError as exc:
            raise Violation("unreadable_source", f"source cannot be inspected: {rel}") from exc
        if _is_reparse(st):
            raise Violation("reparse_path", f"source is a reparse point: {rel}")
        if index < len(parts) - 1 and not stat.S_ISDIR(st.st_mode):
            raise Violation("invalid_path", f"source path has a non-directory component: {rel}")
    return _stable_read(abs_path, limit, f"source {rel}", Violation)


def _byte_lines(data: bytes) -> list[bytes]:
    lines: list[bytes] = []
    start = 0
    for index, value in enumerate(data):
        if value == 10:
            lines.append(data[start:index + 1])
            start = index + 1
    if start < len(data):
        lines.append(data[start:])
    return lines


def _extract_span(data: bytes, span: dict[str, int], label: str) -> bytes:
    lines = _byte_lines(data)
    start = span["start_line"]
    end = span["end_line"]
    if start < 1 or end < start or end > len(lines):
        raise Violation(
            "invalid_span",
            f"explicit line span for {label} is outside the {len(lines)}-line source",
        )
    return b"".join(lines[start - 1:end])


def _snapshot_field(value: str) -> str:
    """Collapse line breaks so a declared field cannot forge a tool line."""

    return "".join(" " if character in "\r\n" else character for character in value)


def _source_text(source: dict[str, Any]) -> str:
    if "content_text" in source:
        return source["content_text"]
    return source["content"]["text"]


def _source_span_label(source: dict[str, Any]) -> str:
    if "content_text" in source:
        span = source.get("span")
    else:
        span = (source.get("content") or {}).get("span")
    if not span:
        return "full-source"
    return f"{int(span['start_line'])}-{int(span['end_line'])}"


def _snapshot_text(consumer: str, sources: list[dict[str, Any]]) -> str:
    """Project the bytes a default text consumer actually reads.

    Role, declared status, basis, span and applicability are in this text.
    A git pin stays labeled as pinned evidence even when its declared status
    says ``current``; opening the JSON envelope is not required to see that.
    """

    parts = [SNAPSHOT_HEADER.format(consumer=_snapshot_field(consumer))]
    for source in sources:
        parts.append(f"\n===== {_snapshot_field(source['path'])} =====\n")
        parts.append(f"# role: {_snapshot_field(source['role'])}\n")
        parts.append(f"# mode: {source['mode']}\n")
        if source["mode"] == "git":
            parts.append(f"# commit: {source['commit']}\n")
            parts.append(
                "# applicability: pinned evidence for this commit; "
                "does not establish current live freshness\n"
            )
        else:
            parts.append(
                "# applicability: live bytes rechecked at verify; "
                "not a current norm by declared status alone\n"
            )
        status = source["status"]
        parts.append(f"# declared_status: {_snapshot_field(status['value'])}\n")
        parts.append(f"# declared_by: {_snapshot_field(status['declared_by'])}\n")
        basis = status.get("basis")
        if basis:
            parts.append(f"# declared_basis: {_snapshot_field(basis)}\n")
        parts.append(f"# span: {_source_span_label(source)}\n")
        parts.append("# bytes:\n")
        text = _source_text(source)
        parts.append(text)
        if not text.endswith("\n"):
            parts.append("\n")
    return "".join(parts)


# -------------------------------------------------------------------- Git bytes


# Parent variables that retarget a repository or inject config. They are not
# copied into the Git child. GIT_DIR / GIT_WORK_TREE / GIT_OBJECT_DIRECTORY /
# GIT_ALTERNATE_OBJECT_DIRECTORIES select another object store; GIT_CONFIG_COUNT
# and GIT_CONFIG_PARAMETERS override config; GIT_ALLOW_PROTOCOL can re-enable
# transports. This is an explicit child environment, not an OS sandbox.
_GIT_ENV_PASSTHROUGH = (
    "PATH", "PATHEXT", "SYSTEMROOT", "WINDIR", "SYSTEMDRIVE", "TEMP", "TMP",
)


def _git_child_env() -> dict[str, str]:
    env: dict[str, str] = {}
    for key in _GIT_ENV_PASSTHROUGH:
        value = os.environ.get(key)
        if value:
            env[key] = value
    env.update({
        "GIT_TERMINAL_PROMPT": "0",
        "GIT_OPTIONAL_LOCKS": "0",
        "GIT_NO_REPLACE_OBJECTS": "1",
        # promisor-remote.c returns before any lazy fetch when this is set.
        # The command-line flag below independently disables lazy fetching.
        "GIT_NO_LAZY_FETCH": "1",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_CONFIG_COUNT": "0",
        "GIT_PROTOCOL_FROM_USER": "0",
        "LC_ALL": "C",
    })
    return env


def _git_bounded(
    root_abs: str,
    args: list[str],
    limit: int,
    error_cls: type[HandoffError],
) -> bytes:
    """Run one fixed local Git argv and read its stdout with a hard limit.

    ``--no-lazy-fetch`` and ``protocol.allow=never`` apply even when the
    declared repository itself is a promisor/partial clone. ``-c`` overrides
    config-file and ``GIT_CONFIG_*`` values for this command.
    """

    argv = [
        "git",
        "--no-replace-objects",
        "--no-lazy-fetch",
        "-c", "protocol.allow=never",
        "-C", root_abs,
        *args,
    ]
    env = _git_child_env()
    try:
        proc = subprocess.Popen(
            argv,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            env=env,
        )
    except FileNotFoundError as exc:
        raise UsageError("git_unavailable", "git is not available") from exc
    except OSError as exc:
        raise error_cls("git_unavailable", "git could not be started") from exc

    data = bytearray()
    exceeded = threading.Event()

    def reader() -> None:
        assert proc.stdout is not None
        descriptor = proc.stdout.fileno()
        while True:
            try:
                chunk = os.read(descriptor, 65536)
            except OSError:
                break
            if not chunk:
                break
            if len(data) + len(chunk) > limit:
                exceeded.set()
                try:
                    proc.kill()
                except OSError:
                    pass
                break
            data.extend(chunk)

    thread = threading.Thread(target=reader, daemon=True)
    thread.start()
    try:
        try:
            returncode = proc.wait(timeout=30)
        except subprocess.TimeoutExpired:
            proc.kill()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass
            raise error_cls("git_timeout", "git did not finish within the time limit")
    finally:
        thread.join(timeout=5)
        if proc.stdout is not None:
            proc.stdout.close()
        if proc.poll() is None:
            proc.kill()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass
    if thread.is_alive():
        raise error_cls("git_timeout", "git output could not be drained")
    if exceeded.is_set():
        raise error_cls("git_output_too_large", "git output exceeded the bounded limit")
    if returncode != 0:
        raise error_cls("git_failed", "git could not resolve the declared pin")
    return bytes(data)


def _git_repo_check(root_abs: str) -> None:
    output = _git_bounded(root_abs, ["rev-parse", "--show-toplevel"], 8192, UsageError)
    try:
        top = os.fsdecode(output.strip())
    except (UnicodeDecodeError, ValueError) as exc:
        raise UsageError("git_repo_invalid", "git did not return a usable repository root") from exc
    if not top:
        raise UsageError("git_repo_invalid", "git did not return a repository root")
    if (os.path.normcase(os.path.realpath(top))
            != os.path.normcase(os.path.realpath(root_abs))):
        raise UsageError(
            "git_repo_mismatch",
            "the declared root is not the top level of the local Git repository",
        )


def _read_git_blob(root_abs: str, commit: str, rel: str, limit: int) -> bytes:
    if not isinstance(commit, str) or not GIT_COMMIT_RE.fullmatch(commit):
        raise Violation("bad_git_commit", "a git source needs an exact 40-hex commit")
    _relative_parts(rel, Violation)
    _git_repo_check(root_abs)
    obj = f"{commit}:{rel}"
    kind = _git_bounded(root_abs, ["cat-file", "-t", obj], 64, Violation).strip()
    if kind != b"blob":
        raise Violation("git_not_blob", f"git pin is not a blob: {rel}")
    size_output = _git_bounded(root_abs, ["cat-file", "-s", obj], 64, Violation).strip()
    if not size_output.isdigit():
        raise Violation("git_bad_size", f"git did not return a blob size for {rel}")
    size = int(size_output)
    if size > limit:
        raise Violation("file_too_large", f"source {rel} exceeds the {limit} byte limit")
    blob = _git_bounded(root_abs, ["cat-file", "blob", obj], size, Violation)
    if len(blob) != size:
        raise Violation("git_blob_mismatch", f"git returned an unexpected byte count for {rel}")
    return blob


# --------------------------------------------------------------- schema parsing


def _parse_bounds(
    raw: Any,
    error_cls: type[HandoffError],
    *,
    require_all: bool = False,
) -> dict[str, int]:
    defaults = {
        "max_refs": HARD_MAX_REFS,
        "max_source_bytes": HARD_MAX_SOURCE_BYTES,
        "max_text_bytes": HARD_MAX_TEXT_BYTES,
    }
    caps = {
        "max_refs": HARD_MAX_REFS,
        "max_source_bytes": HARD_MAX_SOURCE_BYTES,
        "max_text_bytes": HARD_MAX_TEXT_BYTES,
    }
    if raw is None:
        return defaults
    _check_mapping(raw, "bounds", BOUNDS_KEYS, BOUNDS_KEYS if require_all else set(), error_cls)
    result: dict[str, int] = {}
    for key, cap in caps.items():
        value = raw.get(key, defaults[key])
        value = _int_field(value, f"bounds.{key}", error_cls, minimum=1)
        if value > cap:
            raise error_cls("invalid_bound", f"bounds.{key} exceeds the hard limit")
        result[key] = value
    return result


def _parse_status(raw: Any, error_cls: type[HandoffError]) -> dict[str, str]:
    if raw is None:
        return {"value": "unknown", "declared_by": "not-declared"}
    _check_mapping(raw, "source status", STATUS_KEYS, {"value", "declared_by"}, error_cls)
    status = {
        "value": _token(raw["value"], "source status value", error_cls),
        "declared_by": _safe_text(raw["declared_by"], "source status declarer", 200, error_cls),
    }
    if "basis" in raw:
        status["basis"] = _safe_text(raw["basis"], "source status basis", 500, error_cls)
    return status


def _parse_span(raw: Any, error_cls: type[HandoffError]) -> dict[str, int] | None:
    if raw is None:
        return None
    _check_mapping(raw, "line span", SPAN_KEYS, SPAN_KEYS, error_cls)
    start = _int_field(raw["start_line"], "span.start_line", error_cls, minimum=1)
    end = _int_field(raw["end_line"], "span.end_line", error_cls, minimum=1)
    if end < start:
        raise error_cls("invalid_span", "span.end_line must not precede span.start_line")
    return {"start_line": start, "end_line": end}


def _parse_omissions(raw: Any, error_cls: type[HandoffError]) -> list[dict[str, str]]:
    if raw is None:
        return []
    if not isinstance(raw, list) or len(raw) > HARD_MAX_OMISSIONS:
        raise error_cls("invalid_omissions", "omissions must be a bounded list")
    result: list[dict[str, str]] = []
    for index, item in enumerate(raw):
        _check_mapping(item, f"omissions[{index}]", OMISSION_KEYS, OMISSION_KEYS, error_cls)
        _parse_relative(item["path"], error_cls)
        result.append({
            "path": _safe_text(item["path"], f"omissions[{index}].path", 1024, error_cls),
            "reason": _safe_text(item["reason"], f"omissions[{index}].reason", 300, error_cls),
        })
    return result


def _parse_unknowns(raw: Any, error_cls: type[HandoffError]) -> list[str]:
    if raw is None:
        return []
    if not isinstance(raw, list) or len(raw) > HARD_MAX_UNKNOWNS:
        raise error_cls("invalid_unknowns", "unknowns must be a bounded list")
    return [
        _safe_text(item, f"unknowns[{index}]", 300, error_cls)
        for index, item in enumerate(raw)
    ]


def _validate_spec(spec: dict[str, Any]) -> dict[str, Any]:
    _check_mapping(spec, "spec", SPEC_KEYS, SPEC_REQUIRED, UsageError)
    if spec.get("schema") != SPEC_SCHEMA:
        raise UsageError("unsupported_schema", "spec has an unsupported schema")
    consumer = _consumer_id(spec["consumer"], "spec consumer")
    owner = _safe_text(spec["owner"], "spec owner", 300)
    cleanup_event = _safe_text(spec["cleanup_event"], "spec cleanup_event", 500)
    task = _optional_text(spec.get("task"), "spec task", 200)
    revision = _optional_text(spec.get("revision"), "spec revision", 200)
    bounds = _parse_bounds(spec.get("bounds"), UsageError)
    raw_sources = spec["sources"]
    if not isinstance(raw_sources, list) or not raw_sources:
        raise UsageError("invalid_sources", "spec.sources must be a non-empty list")
    if len(raw_sources) > bounds["max_refs"]:
        raise UsageError("ref_limit", "spec selects more refs than its max_refs bound")
    sources: list[dict[str, Any]] = []
    seen: set[tuple[Any, ...]] = set()
    live_casefold: set[str] = set()
    for index, raw in enumerate(raw_sources):
        label = f"spec.sources[{index}]"
        _check_mapping(raw, label, SPEC_SOURCE_KEYS, {"path", "mode", "role"}, UsageError)
        path = _safe_text(raw["path"], f"{label}.path", 1024)
        _relative_parts(path, UsageError)
        mode = raw["mode"]
        if mode == "live":
            if "commit" in raw:
                raise UsageError("invalid_source", f"{label} must not set commit for live mode")
            commit = None
        elif mode == "git":
            commit = raw.get("commit")
            if not isinstance(commit, str) or not GIT_COMMIT_RE.fullmatch(commit):
                raise UsageError("bad_git_commit", f"{label} needs an exact 40-hex commit")
        else:
            raise UsageError("unsupported_mode", f"{label}.mode must be live or git")
        role = _safe_text(raw["role"], f"{label}.role", 80)
        status = _parse_status(raw.get("status"), UsageError)
        span = _parse_span(raw.get("span"), UsageError)
        key = (mode, path, commit, None if span is None else (span["start_line"], span["end_line"]))
        if key in seen:
            raise UsageError("duplicate_source", f"{label} repeats an earlier source selection")
        seen.add(key)
        if mode == "live":
            folded = path.casefold()
            if folded in live_casefold:
                raise UsageError("duplicate_source", f"{label} is ambiguous on a case-insensitive root")
            live_casefold.add(folded)
        sources.append({
            "path": path,
            "mode": mode,
            "commit": commit,
            "role": role,
            "status": status,
            "span": span,
        })
    omissions = _parse_omissions(spec.get("omissions"), UsageError)
    unknowns = _parse_unknowns(spec.get("unknowns"), UsageError)
    return {
        "consumer": consumer,
        "task": task,
        "revision": revision,
        "owner": owner,
        "cleanup_event": cleanup_event,
        "bounds": bounds,
        "sources": sources,
        "omissions": omissions,
        "unknowns": unknowns,
    }


def _pack(root_abs: str, spec: dict[str, Any]) -> dict[str, Any]:
    bounds = spec["bounds"]
    sources: list[dict[str, Any]] = []
    total_text = 0
    for selected in spec["sources"]:
        path = selected["path"]
        if selected["mode"] == "live":
            raw = _read_live_source(root_abs, path, bounds["max_source_bytes"])
        else:
            raw = _read_git_blob(
                root_abs, selected["commit"], path, bounds["max_source_bytes"]
            )
        _decode_utf8(raw, f"source {path}", Violation)
        if selected["span"] is None:
            content_bytes = raw
            span = None
        else:
            span = selected["span"]
            content_bytes = _extract_span(raw, span, path)
        total_text += len(content_bytes)
        if total_text > bounds["max_text_bytes"]:
            raise Violation(
                "text_too_large",
                f"included text exceeds the {bounds['max_text_bytes']} byte bound",
            )
        content_text = _decode_utf8(content_bytes, f"content for {path}", Violation)
        content: dict[str, Any] = {
            "sha256": _sha256(content_bytes),
            "size": len(content_bytes),
            "text": content_text,
        }
        if span is not None:
            content["span"] = span
        source: dict[str, Any] = {
            "path": path,
            "mode": selected["mode"],
            "role": selected["role"],
            "status": selected["status"],
            "sha256": _sha256(raw),
            "size": len(raw),
            "content": content,
        }
        if selected["mode"] == "git":
            source["commit"] = selected["commit"]
        sources.append(source)

    # Every live source is checked again after the selection was assembled; a
    # change between the first and second read refuses the packet.
    for selected, source in zip(spec["sources"], sources):
        if selected["mode"] != "live":
            continue
        again = _read_live_source(root_abs, selected["path"], bounds["max_source_bytes"])
        if len(again) != source["size"] or _sha256(again) != source["sha256"]:
            raise Violation(
                "stale_source", f"live source changed while packing: {selected['path']}"
            )

    snapshot_text = _snapshot_text(spec["consumer"], sources)
    snapshot_bytes = _utf8(snapshot_text, "snapshot", Violation)
    packet: dict[str, Any] = {
        "schema": PACKET_SCHEMA,
        "tool": TOOL,
        "origin": "reference",
        "user_authority": False,
        "consumer": spec["consumer"],
        "task": spec["task"],
        "revision": spec["revision"],
        "root": {"binding": _root_binding(root_abs)},
        "bounds": bounds,
        "sources": sources,
        "coverage": {
            "selected_count": len(sources),
            "included_bytes": total_text,
            "scope": "only the explicit refs in this packet",
            "omissions": spec["omissions"],
            "unknowns": spec["unknowns"],
            "note": (
                "No repository-wide discovery or completeness claim is made. "
                "Git refs are pinned evidence; they do not establish current live freshness."
            ),
        },
        "snapshot": {
            "sha256": _sha256(snapshot_bytes),
            "size": len(snapshot_bytes),
            "text": snapshot_text,
        },
        "guarantee": GUARANTEE,
        "owner": spec["owner"],
        "cleanup_event": spec["cleanup_event"],
    }
    body = {key: value for key, value in packet.items()
            if key not in ("packet_id", "packet_digest")}
    digest = _sha256(_canonical(body))
    packet["packet_digest"] = digest
    packet["packet_id"] = "sha256:" + digest
    if len(_json_pretty(packet)) > HARD_MAX_PACKET_BYTES:
        raise Violation("packet_too_large", "packet exceeds the packet byte bound")
    return packet


# --------------------------------------------------------------------- verify


def _packet_source(
    raw: Any,
    index: int,
    bounds: dict[str, int],
) -> dict[str, Any]:
    label = f"packet.sources[{index}]"
    _check_mapping(raw, label, SOURCE_KEYS, SOURCE_REQUIRED, Violation)
    path = _safe_text(raw["path"], f"{label}.path", 1024, Violation)
    _relative_parts(path, Violation)
    mode = raw["mode"]
    if mode == "live":
        if "commit" in raw:
            raise Violation("invalid_source", f"{label} must not carry a commit in live mode")
        commit = None
    elif mode == "git":
        commit = raw.get("commit")
        if not isinstance(commit, str) or not GIT_COMMIT_RE.fullmatch(commit):
            raise Violation("bad_git_commit", f"{label} has no exact 40-hex commit")
    else:
        raise Violation("unsupported_mode", f"{label}.mode must be live or git")
    role = _safe_text(raw["role"], f"{label}.role", 80, Violation)
    status = _parse_status(raw["status"], Violation)
    source_size = _int_field(raw["size"], f"{label}.size", Violation, minimum=0)
    if source_size > bounds["max_source_bytes"]:
        raise Violation("file_too_large", f"{label} exceeds the packet source bound")
    source_sha = _hex64(raw["sha256"], f"{label}.sha256", Violation, lowercase_only=True)
    content = _check_mapping(raw["content"], f"{label}.content", CONTENT_KEYS, CONTENT_REQUIRED, Violation)
    content_text = content["text"]
    if not isinstance(content_text, str):
        raise Violation("invalid_field", f"{label}.content.text must be a string")
    content_bytes = _utf8(content_text, f"{label}.content.text", Violation)
    content_size = _int_field(content["size"], f"{label}.content.size", Violation, minimum=0)
    if content_size != len(content_bytes):
        raise Violation("content_size_mismatch", f"{label}.content.size does not match its text")
    content_sha = _hex64(content["sha256"], f"{label}.content.sha256", Violation, lowercase_only=True)
    if _sha256(content_bytes) != content_sha:
        raise Violation("content_hash_mismatch", f"{label}.content hash does not match its text")
    span = _parse_span(content.get("span"), Violation)
    return {
        "path": path,
        "mode": mode,
        "commit": commit,
        "role": role,
        "status": status,
        "source_size": source_size,
        "source_sha256": source_sha,
        "content_bytes": content_bytes,
        "content_text": content_text,
        "content_size": content_size,
        "content_sha256": content_sha,
        "span": span,
    }


def _verify(root_abs: str, packet: dict[str, Any], consumer: str) -> dict[str, Any]:
    _check_mapping(packet, "packet", PACKET_KEYS, PACKET_REQUIRED, UsageError)
    if packet.get("schema") != PACKET_SCHEMA:
        raise UsageError("unsupported_schema", "packet has an unsupported schema")
    digest = _hex64(packet["packet_digest"], "packet_digest", UsageError, lowercase_only=True)
    packet_id = packet["packet_id"]
    body = {key: value for key, value in packet.items()
            if key not in ("packet_id", "packet_digest")}
    if _sha256(_canonical(body)) != digest:
        raise Violation("packet_digest_mismatch", "packet digest does not match its content")
    if packet_id != "sha256:" + digest:
        raise Violation("packet_id_mismatch", "packet ID does not match its digest")
    if packet.get("origin") != "reference":
        raise Violation("origin_mismatch", "packet origin is not reference")
    if packet.get("user_authority") is not False:
        raise Violation("user_authority_present", "packet claims user authority")
    expected_consumer = _consumer_id(consumer, "requested consumer", Violation)
    if packet["consumer"] != expected_consumer:
        raise Violation("wrong_consumer", "packet is bound to a different consumer")
    _check_mapping(packet["root"], "packet.root", ROOT_KEYS, ROOT_KEYS, Violation)
    if packet["root"]["binding"] != _root_binding(root_abs):
        raise Violation("wrong_root", "packet is bound to a different root")
    bounds = _parse_bounds(packet["bounds"], UsageError, require_all=True)
    _safe_text(packet["tool"], "packet.tool", 100, Violation)
    _safe_text(packet["guarantee"], "packet.guarantee", 1000, Violation)
    _safe_text(packet["owner"], "packet.owner", 300, Violation)
    _safe_text(packet["cleanup_event"], "packet.cleanup_event", 500, Violation)
    _optional_text(packet.get("task"), "packet.task", 200, Violation)
    _optional_text(packet.get("revision"), "packet.revision", 200, Violation)
    raw_sources = packet["sources"]
    if not isinstance(raw_sources, list) or not raw_sources:
        raise Violation("invalid_sources", "packet.sources must be a non-empty list")
    if len(raw_sources) > bounds["max_refs"]:
        raise Violation("ref_limit", "packet has more refs than its bound")
    sources: list[dict[str, Any]] = []
    total_text = 0
    for index, raw in enumerate(raw_sources):
        source = _packet_source(raw, index, bounds)
        total_text += source["content_size"]
        if total_text > bounds["max_text_bytes"]:
            raise Violation("text_too_large", "packet text exceeds its bound")
        if source["mode"] == "live":
            actual = _read_live_source(
                root_abs, source["path"], bounds["max_source_bytes"]
            )
            if len(actual) != source["source_size"] or _sha256(actual) != source["source_sha256"]:
                raise Violation(
                    "stale_source", f"live source changed since pack: {source['path']}"
                )
        else:
            actual = _read_git_blob(
                root_abs, source["commit"], source["path"], bounds["max_source_bytes"]
            )
            if len(actual) != source["source_size"] or _sha256(actual) != source["source_sha256"]:
                raise Violation(
                    "git_source_mismatch", f"git source does not match its pin: {source['path']}"
                )
        if source["span"] is None:
            if actual != source["content_bytes"]:
                raise Violation(
                    "content_source_mismatch",
                    f"embedded content does not equal the source: {source['path']}",
                )
        else:
            fragment = _extract_span(actual, source["span"], source["path"])
            if fragment != source["content_bytes"]:
                raise Violation(
                    "content_span_mismatch",
                    f"embedded content does not equal the declared span: {source['path']}",
                )
        sources.append(source)

    # A second freshness pass catches a live change that happened while the
    # rest of the packet was being verified.
    for source in sources:
        if source["mode"] != "live":
            continue
        again = _read_live_source(root_abs, source["path"], bounds["max_source_bytes"])
        if len(again) != source["source_size"] or _sha256(again) != source["source_sha256"]:
            raise Violation(
                "stale_source", f"live source changed during verify: {source['path']}"
            )

    coverage = _check_mapping(
        packet["coverage"], "packet.coverage", COVERAGE_KEYS, COVERAGE_REQUIRED, Violation
    )
    if _int_field(coverage["selected_count"], "coverage.selected_count", Violation) != len(sources):
        raise Violation("coverage_mismatch", "coverage.selected_count does not match sources")
    if _int_field(coverage["included_bytes"], "coverage.included_bytes", Violation) != total_text:
        raise Violation("coverage_mismatch", "coverage.included_bytes does not match sources")
    _safe_text(coverage["scope"], "coverage.scope", 300, Violation)
    _parse_omissions(coverage["omissions"], Violation)
    _parse_unknowns(coverage["unknowns"], Violation)

    snapshot = _check_mapping(
        packet["snapshot"], "packet.snapshot", SNAPSHOT_KEYS, SNAPSHOT_REQUIRED, Violation
    )
    if not isinstance(snapshot["text"], str):
        raise Violation("invalid_field", "packet.snapshot.text must be a string")
    expected_snapshot = _snapshot_text(packet["consumer"], sources)
    if snapshot["text"] != expected_snapshot:
        raise Violation("snapshot_mismatch", "snapshot text does not match the verified sources")
    snapshot_bytes = _utf8(snapshot["text"], "packet.snapshot.text", Violation)
    if _int_field(snapshot["size"], "packet.snapshot.size", Violation) != len(snapshot_bytes):
        raise Violation("snapshot_size_mismatch", "snapshot size does not match its text")
    snapshot_sha = _hex64(
        snapshot["sha256"], "packet.snapshot.sha256", Violation, lowercase_only=True
    )
    if _sha256(snapshot_bytes) != snapshot_sha:
        raise Violation("snapshot_hash_mismatch", "snapshot hash does not match its text")
    if len(_json_pretty(packet)) > HARD_MAX_PACKET_BYTES:
        raise Violation("packet_too_large", "packet exceeds the packet byte bound")
    return {
        "packet": packet,
        "sources": sources,
        "snapshot_text": snapshot["text"],
        "snapshot_sha256": snapshot_sha,
        "total_text": total_text,
    }


# ------------------------------------------------------------------- retention


def _condition(raw: Any, label: str) -> dict[str, Any]:
    _check_mapping(raw, label, CONDITION_KEYS, CONDITION_REQUIRED, UsageError)
    result: dict[str, Any] = {
        "condition": _safe_text(raw["condition"], f"{label}.condition", 500),
        "fact": None,
        "met": None,
    }
    if "fact" in raw and raw["fact"] is not None:
        result["fact"] = _safe_text(raw["fact"], f"{label}.fact", 500)
    if "met" in raw:
        result["met"] = _bool_or_null(raw["met"], f"{label}.met")
    return result


def _parse_consumer(raw: Any, label: str) -> dict[str, Any]:
    _check_mapping(raw, label, CONSUMER_KEYS, {"state"}, UsageError)
    state = raw["state"]
    if state not in CONSUMER_STATES:
        raise UsageError("invalid_consumer_state", f"{label}.state is not recognised")
    consumer_id = _optional_text(raw.get("id"), f"{label}.id", 200) if "id" in raw else None
    task = _optional_text(raw.get("task"), f"{label}.task", 200) if "task" in raw else None
    if state == "actual" and not consumer_id:
        raise UsageError("invalid_consumer_state", f"{label}.id is required for an actual consumer")
    return {"state": state, "id": consumer_id, "task": task}


def _parse_source_refs(raw: Any, label: str) -> list[dict[str, Any]]:
    if raw is None:
        return []
    if not isinstance(raw, list) or len(raw) > HARD_MAX_REFS_PER_TARGET:
        raise UsageError("invalid_source_refs", f"{label} must be a bounded list")
    refs: list[dict[str, Any]] = []
    for index, item in enumerate(raw):
        ref_label = f"{label}[{index}]"
        _check_mapping(item, ref_label, SOURCE_REF_KEYS, {"path"}, UsageError)
        path = _safe_text(item["path"], f"{ref_label}.path", 1024)
        _, protected = _parse_relative(path, UsageError)
        sha = None
        if "sha256" in item and item["sha256"] is not None:
            sha = _hex64(item["sha256"], f"{ref_label}.sha256", UsageError)
        version = None
        if "version" in item and item["version"] is not None:
            version = _safe_text(item["version"], f"{ref_label}.version", 200)
        refs.append({
            "path": path,
            "sha256": sha,
            "version": version,
            "protected": protected,
        })
    return refs


def _parse_manifest(manifest: dict[str, Any]) -> list[dict[str, Any]]:
    _check_mapping(manifest, "manifest", MANIFEST_KEYS, {"schema", "targets"}, UsageError)
    if manifest.get("schema") != MANIFEST_SCHEMA:
        raise UsageError("unsupported_schema", "manifest has an unsupported schema")
    if "notes" in manifest:
        _safe_text(manifest["notes"], "manifest.notes", 1000)
    raw_targets = manifest["targets"]
    if not isinstance(raw_targets, list) or not raw_targets:
        raise UsageError("invalid_targets", "manifest.targets must be a non-empty list")
    if len(raw_targets) > HARD_MAX_TARGETS:
        raise UsageError("target_limit", "manifest has too many targets")
    targets: list[dict[str, Any]] = []
    seen_ids: set[str] = set()
    seen_paths: set[str] = set()
    for index, raw in enumerate(raw_targets):
        label = f"targets[{index}]"
        _check_mapping(raw, label, TARGET_KEYS, TARGET_REQUIRED, UsageError)
        target_id = raw["id"]
        if not isinstance(target_id, str) or not TARGET_ID_RE.fullmatch(target_id):
            raise UsageError("invalid_target_id", f"{label}.id is not valid")
        if target_id in seen_ids:
            raise UsageError("duplicate_target_id", f"{label}.id is repeated")
        seen_ids.add(target_id)
        path = _safe_text(raw["path"], f"{label}.path", 1024)
        _, protected = _parse_relative(path, UsageError)
        folded = path.casefold()
        if folded in seen_paths:
            raise UsageError("duplicate_target_path", f"{label}.path is ambiguous or repeated")
        seen_paths.add(folded)
        role = raw["artifact_role"]
        if role not in ROLES:
            raise UsageError("invalid_role", f"{label}.artifact_role is not recognised")
        owner = _safe_text(raw["owner"], f"{label}.owner", 300)
        consumer = _parse_consumer(raw["consumer"], f"{label}.consumer")
        refs = _parse_source_refs(raw.get("source_refs"), f"{label}.source_refs")
        if role == "derived" and not refs:
            raise UsageError("missing_source_refs", f"{label} is derived but has no source refs")
        update_trigger = _safe_text(raw["update_trigger"], f"{label}.update_trigger", 500)
        retention = _condition(raw["retention"], f"{label}.retention")
        close = _condition(raw["close"], f"{label}.close")
        cleanup = _condition(raw["cleanup"], f"{label}.cleanup")
        known_state: dict[str, Any] = {"blocked": None, "failed": None, "note": None}
        if "known_state" in raw:
            state = _check_mapping(
                raw["known_state"], f"{label}.known_state", KNOWN_STATE_KEYS, set(), UsageError
            )
            if "blocked" in state:
                known_state["blocked"] = _bool_or_null(state["blocked"], f"{label}.known_state.blocked")
            if "failed" in state:
                known_state["failed"] = _bool_or_null(state["failed"], f"{label}.known_state.failed")
            if "note" in state and state["note"] is not None:
                known_state["note"] = _safe_text(state["note"], f"{label}.known_state.note", 500)
        declared_size = None
        if "declared_size" in raw and raw["declared_size"] is not None:
            declared_size = _int_field(raw["declared_size"], f"{label}.declared_size", UsageError)
        access = "read"
        if "access" in raw:
            if raw["access"] not in ACCESS_VALUES:
                raise UsageError("invalid_access", f"{label}.access is not recognised")
            access = raw["access"]
        expected_type = None
        if "expected_type" in raw:
            if raw["expected_type"] not in EXPECTED_TYPES:
                raise UsageError("invalid_type", f"{label}.expected_type is not recognised")
            expected_type = raw["expected_type"]
        targets.append({
            "id": target_id,
            "path": path,
            "artifact_role": role,
            "owner": owner,
            "consumer": consumer,
            "source_refs": refs,
            "update_trigger": update_trigger,
            "retention": retention,
            "close": close,
            "cleanup": cleanup,
            "known_state": known_state,
            "declared_size": declared_size,
            "access": access,
            "expected_type": expected_type,
            "protected": protected,
        })
    return targets


def _source_state(root_abs: str, ref: dict[str, Any]) -> dict[str, Any]:
    path = ref["path"]
    result: dict[str, Any] = {
        "path": path,
        "expected_sha256": ref["sha256"],
        "version": ref["version"],
        "state": "unknown",
        "reason": None,
    }
    try:
        _parts, protected = _parse_relative(path, UsageError)
    except UsageError:
        result["reason"] = "invalid_source_path"
        return result
    if protected or ref.get("protected"):
        result["reason"] = "protected_source"
        return result
    if ref["sha256"] is None:
        result["reason"] = "no_byte_pin"
        return result
    try:
        data = _read_live_source(root_abs, path, HARD_MAX_SOURCE_BYTES)
    except Violation as exc:
        if exc.cause in ("missing_source", "stale_source"):
            result["state"] = "stale"
            result["reason"] = exc.cause
        else:
            result["reason"] = exc.cause
        return result
    if _sha256(data) == ref["sha256"]:
        result["state"] = "current"
    else:
        result["state"] = "stale"
        result["reason"] = "hash_mismatch"
    return result


def _inspect_target(root_abs: str, target: dict[str, Any]) -> dict[str, Any]:
    report: dict[str, Any] = {
        "id": target["id"],
        "path": target["path"],
        "artifact_role": target["artifact_role"],
        "owner": target["owner"],
        "consumer": target["consumer"],
        "update_trigger": target["update_trigger"],
        "declared_size": target["declared_size"],
        "expected_type": target["expected_type"],
        "known_state": target["known_state"],
        "presence": {"state": "unknown", "type": None, "reason": None},
        "observed": None,
        "sources": [],
        "source_freshness": "not-applicable",
        "conditions": {
            "retention": target["retention"],
            "close": target["close"],
            "cleanup": target["cleanup"],
        },
        "findings": [],
        "decision": "unknown",
        "reasons": [],
    }
    if target["access"] == "denied" or target["protected"]:
        report["presence"] = {
            "state": "denied",
            "type": None,
            "reason": "declared_denied" if target["access"] == "denied" else "protected_namespace",
        }
        report["reasons"].append(report["presence"]["reason"])
        return report

    parts, _ = _parse_relative(target["path"], UsageError)
    _absolute_contained(root_abs, parts, UsageError)
    current = root_abs
    presence = "present"
    observed_type: str | None = None
    final_stat: os.stat_result | None = None
    for index, part in enumerate(parts):
        current = os.path.join(current, part)
        try:
            st = os.lstat(current)
        except FileNotFoundError:
            presence = "missing"
            break
        except NotADirectoryError:
            presence = "unreadable"
            report["presence"] = {
                "state": presence, "type": None, "reason": "path_component_not_directory",
            }
            report["reasons"].append("path_component_not_directory")
            return report
        except PermissionError:
            presence = "unreadable"
            report["presence"] = {
                "state": presence, "type": None, "reason": "permission_denied",
            }
            report["reasons"].append("permission_denied")
            return report
        except OSError:
            presence = "unreadable"
            report["presence"] = {
                "state": presence, "type": None, "reason": "metadata_unavailable",
            }
            report["reasons"].append("metadata_unavailable")
            return report
        if _is_reparse(st):
            report["presence"] = {
                "state": "denied", "type": None, "reason": "reparse_point",
            }
            report["reasons"].append("reparse_point")
            return report
        if index < len(parts) - 1 and not stat.S_ISDIR(st.st_mode):
            report["presence"] = {
                "state": "unreadable", "type": None, "reason": "path_component_not_directory",
            }
            report["reasons"].append("path_component_not_directory")
            return report
        if index == len(parts) - 1:
            final_stat = st

    if presence == "missing" or final_stat is None:
        report["presence"] = {"state": "missing", "type": None, "reason": "not_found"}
        report["reasons"].append("missing")
    else:
        mode = final_stat.st_mode
        if stat.S_ISREG(mode):
            observed_type = "file"
        elif stat.S_ISDIR(mode):
            observed_type = "directory"
        else:
            observed_type = "other"
        observed: dict[str, Any] = {"type": observed_type}
        if observed_type == "file":
            observed["size"] = final_stat.st_size
            observed["mtime_ns"] = final_stat.st_mtime_ns
        report["observed"] = observed
        report["presence"] = {"state": "present", "type": observed_type, "reason": None}
        if target["expected_type"] is not None and target["expected_type"] != observed_type:
            report["findings"].append("declared_type_mismatch")
            report["reasons"].append("declared_type_mismatch")
        if (target["declared_size"] is not None and observed_type == "file"
                and target["declared_size"] != final_stat.st_size):
            report["findings"].append("observed_size_differs_from_declared")
            report["reasons"].append("observed_size_differs_from_declared")
        if observed_type == "file":
            if final_stat.st_nlink != 1:
                report["presence"] = {
                    "state": "denied", "type": "file", "reason": "hardlinked_target",
                }
                report["reasons"].append("hardlinked_target")
            else:
                try:
                    flags = (
                        os.O_RDONLY
                        | getattr(os, "O_BINARY", 0)
                        | getattr(os, "O_NOFOLLOW", 0)
                    )
                    descriptor = os.open(current, flags)
                except PermissionError:
                    report["presence"] = {
                        "state": "unreadable", "type": "file", "reason": "permission_denied",
                    }
                    report["reasons"].append("permission_denied")
                except FileNotFoundError:
                    report["presence"] = {
                        "state": "unreadable", "type": "file", "reason": "path_changed",
                    }
                    report["reasons"].append("path_changed")
                except OSError:
                    report["presence"] = {
                        "state": "unreadable", "type": "file", "reason": "open_failed",
                    }
                    report["reasons"].append("open_failed")
                else:
                    try:
                        opened = os.fstat(descriptor)
                        if (_is_reparse(opened) or not stat.S_ISREG(opened.st_mode)
                                or (opened.st_dev, opened.st_ino)
                                != (final_stat.st_dev, final_stat.st_ino)):
                            report["presence"] = {
                                "state": "unreadable", "type": "file", "reason": "path_changed",
                            }
                            report["reasons"].append("path_changed")
                    finally:
                        os.close(descriptor)

    if target["source_refs"]:
        report["sources"] = [_source_state(root_abs, ref) for ref in target["source_refs"]]
        states = {source["state"] for source in report["sources"]}
        if "stale" in states:
            report["source_freshness"] = "stale"
        elif "unknown" in states:
            report["source_freshness"] = "unknown"
        else:
            report["source_freshness"] = "current"

    conditions = report["conditions"]
    due = [name for name in ("retention", "close", "cleanup")
           if conditions[name]["met"] is True]
    unknown_conditions = [name for name in ("retention", "close", "cleanup")
                          if conditions[name]["met"] is None]
    report["reasons"].extend(f"{name}_condition_met" for name in due)
    report["reasons"].extend(f"{name}_condition_unknown" for name in unknown_conditions)
    if target["known_state"]["blocked"] is True:
        report["reasons"].append("known_blocked")
    if target["known_state"]["failed"] is True:
        report["reasons"].append("known_failed")

    presence_state = report["presence"]["state"]
    known_bad = (
        target["known_state"]["blocked"] is True
        or target["known_state"]["failed"] is True
    )
    if presence_state != "present":
        report["decision"] = "unknown"
        if presence_state not in ("missing", "unreadable", "denied"):
            report["reasons"].append("presence_unknown")
    elif known_bad:
        report["decision"] = "unknown"
    elif report["source_freshness"] == "stale":
        report["decision"] = "review_due"
        report["reasons"].append("source_stale")
    elif due:
        report["decision"] = "review_due"
    elif report["findings"]:
        report["decision"] = "review_due"
    elif (report["source_freshness"] == "unknown"
          or unknown_conditions
          or target["consumer"]["state"] != "actual"):
        report["decision"] = "unknown"
        if target["consumer"]["state"] != "actual":
            report["reasons"].append("consumer_" + target["consumer"]["state"])
    else:
        report["decision"] = "keep_live"
    # Keep a stable, de-duplicated reason list.
    report["reasons"] = list(dict.fromkeys(report["reasons"]))
    return report


def _retention_report(
    root_abs: str,
    manifest_abs: str,
    targets: list[dict[str, Any]],
    selected: list[dict[str, Any]],
) -> dict[str, Any]:
    reports = [_inspect_target(root_abs, target) for target in selected]
    counts: dict[str, int] = {}
    for report in reports:
        state = report["presence"]["state"]
        counts[state] = counts.get(state, 0) + 1
    return {
        "schema": REPORT_SCHEMA,
        "tool": TOOL,
        "root": {"binding": _root_binding(root_abs)},
        "manifest": {"name": os.path.basename(manifest_abs)},
        "targets": reports,
        "coverage": {
            "scope": "explicit manifest targets under the declared root",
            "targets_total": len(targets),
            "targets_selected": len(selected),
            "presence_counts": counts,
            "target_content_read": False,
            "directory_children_read": False,
            "recursive_size": False,
            "actions": "none",
            "note": (
                "Read-only inspection of declared metadata and named sources. "
                "No delete, move, rebuild, prune, checkpoint, kill or recursive inventory."
            ),
        },
    }


# ------------------------------------------------------------------------ CLI


def _write_new_file(path: str, data: bytes) -> str:
    abs_path = os.path.abspath(os.fspath(path))
    _shape_check_abs(abs_path, UsageError)
    parent = os.path.dirname(abs_path)
    _check_chain_abs(parent, UsageError, "output directory")
    if not os.path.isdir(parent):
        raise UsageError("invalid_output", "output parent is not a directory")
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
    try:
        descriptor = os.open(abs_path, flags, 0o600)
    except FileExistsError as exc:
        raise UsageError("output_exists", "output already exists; refusing to overwrite") from exc
    except PermissionError as exc:
        raise UsageError("output_unwritable", "output cannot be created") from exc
    except OSError as exc:
        raise UsageError("output_unwritable", "output cannot be created") from exc
    created = True
    try:
        view = memoryview(data)
        while view:
            written = os.write(descriptor, view)
            if written <= 0:
                raise OSError("short write")
            view = view[written:]
        os.fsync(descriptor)
    except OSError as exc:
        os.close(descriptor)
        descriptor = -1
        if created:
            try:
                os.unlink(abs_path)
            except OSError:
                pass
        raise UsageError("output_write_failed", "output could not be written") from exc
    finally:
        if descriptor >= 0:
            os.close(descriptor)
    return abs_path


def _cmd_pack(args: argparse.Namespace) -> int:
    root_abs = _validate_root(args.root)
    _, spec_bytes = _read_control(args.spec, HARD_MAX_SPEC_BYTES, "spec")
    spec = _validate_spec(_load_json(spec_bytes, "spec", SPEC_SCHEMA))
    requested_consumer = _consumer_id(args.consumer, "requested consumer")
    if requested_consumer != spec["consumer"]:
        raise UsageError("consumer_mismatch", "spec and --consumer name different consumers")
    packet = _pack(root_abs, spec)
    packet_bytes = _json_pretty(packet)
    if len(packet_bytes) > HARD_MAX_PACKET_BYTES:
        raise Violation("packet_too_large", "packet exceeds the packet byte bound")
    if args.out:
        output = _write_new_file(args.out, packet_bytes)
        print(
            f"handoff: packed {len(packet['sources'])} sources; "
            f"digest {packet['packet_digest']}; wrote {os.path.basename(output)}"
        )
    else:
        sys.stdout.buffer.write(packet_bytes)
        sys.stdout.buffer.flush()
    return 0


def _cmd_verify(args: argparse.Namespace) -> int:
    root_abs = _validate_root(args.root)
    _, packet_bytes = _read_control(args.packet, HARD_MAX_PACKET_BYTES, "packet")
    packet = _load_json(packet_bytes, "packet", PACKET_SCHEMA)
    requested_consumer = _consumer_id(args.consumer, "requested consumer")
    result = _verify(root_abs, packet, requested_consumer)
    if args.json:
        envelope = {
            "schema": VERIFY_SCHEMA,
            "tool": TOOL,
            "status": "verified",
            "packet_id": result["packet"]["packet_id"],
            "packet_digest": result["packet"]["packet_digest"],
            "consumer": result["packet"]["consumer"],
            "origin": result["packet"]["origin"],
            "user_authority": result["packet"]["user_authority"],
            "root": result["packet"]["root"],
            "sources": [
                {
                    "path": source["path"],
                    "mode": source["mode"],
                    "commit": source["commit"],
                    "role": source["role"],
                    "status": source["status"],
                    "sha256": source["source_sha256"],
                    "size": source["source_size"],
                    "content_sha256": source["content_sha256"],
                    "content_size": source["content_size"],
                    "span": source["span"],
                }
                for source in result["sources"]
            ],
            "snapshot": {
                "sha256": result["snapshot_sha256"],
                "size": len(_utf8(result["snapshot_text"], "snapshot", Violation)),
                "text": result["snapshot_text"],
            },
            "receipt": {
                "kind": "verified-export",
                "consumer": result["packet"]["consumer"],
                "meaning": (
                    "Verified snapshot bytes exported for the requested consumer ID. "
                    "This does not prove reader receipt, reading, understanding, application or usefulness."
                ),
            },
        }
        sys.stdout.buffer.write(_json_pretty(envelope))
    else:
        sys.stdout.buffer.write(_utf8(result["snapshot_text"], "snapshot", Violation))
    sys.stdout.buffer.flush()
    return 0


def _cmd_retention(args: argparse.Namespace) -> int:
    root_abs = _validate_root(args.root)
    manifest_abs, manifest_bytes = _read_control(
        args.manifest, HARD_MAX_MANIFEST_BYTES, "manifest"
    )
    manifest = _load_json(manifest_bytes, "manifest", MANIFEST_SCHEMA)
    targets = _parse_manifest(manifest)
    if args.target:
        by_id = {target["id"]: target for target in targets}
        selected: list[dict[str, Any]] = []
        for target_id in args.target:
            if target_id not in by_id:
                raise UsageError("unknown_target", f"manifest has no target with ID {target_id}")
            selected.append(by_id[target_id])
    else:
        selected = targets
    report = _retention_report(root_abs, manifest_abs, targets, selected)
    if args.json:
        sys.stdout.buffer.write(_json_pretty(report))
    else:
        lines = [
            f"retention: {len(report['targets'])} target(s) inspected; no changes"
        ]
        for item in report["targets"]:
            presence = item["presence"]
            lines.append(
                f"{item['id']} {item['path']}: {presence['state']}/"
                f"{presence['type'] or 'unknown'}; "
                f"sources={item['source_freshness']}; decision={item['decision']}"
                + (f" ({', '.join(item['reasons'])})" if item["reasons"] else "")
            )
        sys.stdout.buffer.write(("\n".join(lines) + "\n").encode("utf-8"))
        sys.stdout.buffer.flush()
    return 0


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="handoff.py",
        description="Bounded verifiable handoff packets and read-only retention inspection",
    )
    commands = parser.add_subparsers(dest="command", required=True)
    pack = commands.add_parser("pack", help="pack explicit sources into a new packet")
    pack.add_argument("--root", required=True)
    pack.add_argument("--spec", required=True)
    pack.add_argument("--consumer", required=True)
    pack.add_argument("--out")
    pack.set_defaults(handler=_cmd_pack)
    verify = commands.add_parser("verify", help="verify a packet and emit its exact snapshot")
    verify.add_argument("--root", required=True)
    verify.add_argument("--packet", required=True)
    verify.add_argument("--consumer", required=True)
    verify.add_argument("--json", action="store_true")
    verify.set_defaults(handler=_cmd_verify)
    retention = commands.add_parser("retention", help="read-only lifecycle inspection")
    retention_commands = retention.add_subparsers(dest="retention_command", required=True)
    inspect = retention_commands.add_parser("inspect", help="inspect an explicit manifest")
    inspect.add_argument("--root", required=True)
    inspect.add_argument("--manifest", required=True)
    inspect.add_argument("--target", action="append", default=[])
    inspect.add_argument("--json", action="store_true")
    inspect.set_defaults(handler=_cmd_retention)
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = _build_parser()
    try:
        args = parser.parse_args(argv)
        return int(args.handler(args))
    except HandoffError as exc:
        print(f"handoff: {exc.cause}: {exc.message}", file=sys.stderr)
        return exc.exit_code
    except BrokenPipeError:
        return 1
    except KeyboardInterrupt:
        return 130
    except Exception as exc:  # fail closed without a raw traceback
        print(f"handoff: internal-error: {type(exc).__name__}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    sys.exit(main())
