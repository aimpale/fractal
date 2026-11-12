#!/usr/bin/env python3
"""Meaningful blackbox/unit regressions for tools/handoff.py.

All fixtures are synthetic and live under a TemporaryDirectory.  Child Python
processes run with ``-B`` and ``PYTHONDONTWRITEBYTECODE=1``.  The tests check
exit codes, safe causes, exact snapshot bytes, and that verify/retention do not
rewrite the fixture tree.
"""
from __future__ import annotations

import ctypes
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any

TOOL = Path(__file__).with_name("handoff.py")
SPEC_SCHEMA = "fractal.dev.handoff.spec.v1"
PACKET_SCHEMA = "fractal.dev.handoff.v1"
MANIFEST_SCHEMA = "fractal.dev.retention.v1"
CONSUMER = "test-consumer"
OTHER_CONSUMER = "other-consumer"


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def canonical(value: Any) -> bytes:
    return json.dumps(
        value, ensure_ascii=False, sort_keys=True, separators=(",", ":")
    ).encode("utf-8")


def resign(packet: dict[str, Any]) -> dict[str, Any]:
    """Recompute the packet's own digest, as a same-user editor could."""

    body = {key: value for key, value in packet.items()
            if key not in ("packet_id", "packet_digest")}
    digest = sha(canonical(body))
    packet["packet_digest"] = digest
    packet["packet_id"] = "sha256:" + digest
    return packet


def expected_snapshot(consumer: str, entries: list[dict[str, str]]) -> bytes:
    """Independent projection of the plain verify text a consumer reads."""

    parts = [
        "# fractal.dev.handoff snapshot\n"
        f"# consumer: {consumer}\n"
        "# origin: reference\n"
        "# user_authority: false\n"
        "# applicability: declared status is not acceptance; "
        "a git pin does not establish current live freshness\n"
    ]
    for entry in entries:
        parts.append(f"\n===== {entry['path']} =====\n")
        parts.append(f"# role: {entry['role']}\n")
        parts.append(f"# mode: {entry['mode']}\n")
        if entry["mode"] == "git":
            parts.append(f"# commit: {entry['commit']}\n")
            parts.append(
                "# applicability: pinned evidence for this commit; "
                "does not establish current live freshness\n"
            )
        else:
            parts.append(
                "# applicability: live bytes rechecked at verify; "
                "not a current norm by declared status alone\n"
            )
        parts.append(f"# declared_status: {entry['status']}\n")
        parts.append(f"# declared_by: {entry['declared_by']}\n")
        if entry.get("basis"):
            parts.append(f"# declared_basis: {entry['basis']}\n")
        parts.append(f"# span: {entry['span']}\n")
        parts.append("# bytes:\n")
        text = entry["text"]
        parts.append(text)
        if not text.endswith("\n"):
            parts.append("\n")
    return "".join(parts).encode("utf-8")


def tree_snapshot(root: Path) -> dict[str, bytes]:
    result: dict[str, bytes] = {}
    for path in sorted(root.rglob("*")):
        if not path.is_file():
            continue
        relative = path.relative_to(root)
        if ".git" in relative.parts:
            continue
        result[str(relative)] = path.read_bytes()
    return result


class HandoffTestCase(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="handoff-test-")
        self.addCleanup(self._tmp.cleanup)
        self.tmp = Path(self._tmp.name)
        self.root = self.tmp / "root"
        self.root.mkdir()
        self.env = dict(os.environ)
        self.env["PYTHONDONTWRITEBYTECODE"] = "1"
        self.env["PYTHONIOENCODING"] = "utf-8"

    # ------------------------------------------------------------- utilities

    def write(self, rel: str, data: bytes | str) -> Path:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(data, str):
            path.write_text(data, encoding="utf-8", newline="")
        else:
            path.write_bytes(data)
        return path

    def write_control(self, name: str, value: Any) -> Path:
        path = self.tmp / name
        path.write_text(
            json.dumps(value, ensure_ascii=False), encoding="utf-8", newline="\n"
        )
        return path

    def run_tool(self, *args: str, timeout: int = 90) -> subprocess.CompletedProcess:
        return subprocess.run(
            [sys.executable, "-B", str(TOOL), *map(str, args)],
            capture_output=True,
            timeout=timeout,
            env=self.env,
        )

    def spec(self, sources: list[dict[str, Any]], consumer: str = CONSUMER,
             **extra: Any) -> Path:
        value = {
            "schema": SPEC_SCHEMA,
            "consumer": consumer,
            "owner": "synthetic-test-owner",
            "cleanup_event": "delete the temporary packet after this test",
            "sources": sources,
        }
        value.update(extra)
        return self.write_control("spec.json", value)

    def pack(self, spec: Path, consumer: str = CONSUMER,
             out: Path | None = None) -> subprocess.CompletedProcess:
        args = ["pack", "--root", str(self.root), "--spec", str(spec),
                "--consumer", consumer]
        if out is not None:
            args.extend(["--out", str(out)])
        return self.run_tool(*args)

    def verify(self, packet: Path | bytes, consumer: str = CONSUMER,
               json_mode: bool = False, root: Path | None = None) -> subprocess.CompletedProcess:
        if isinstance(packet, bytes):
            path = self.tmp / "inline-packet.json"
            path.write_bytes(packet)
        else:
            path = packet
        args = ["verify", "--root", str(root or self.root),
                "--packet", str(path), "--consumer", consumer]
        if json_mode:
            args.append("--json")
        return self.run_tool(*args)

    def retention(self, manifest: Path, *extra: str) -> subprocess.CompletedProcess:
        return self.run_tool(
            "retention", "inspect", "--root", str(self.root),
            "--manifest", str(manifest), *extra
        )

    def assert_ok(self, proc: subprocess.CompletedProcess) -> None:
        self.assertEqual(
            proc.returncode, 0,
            f"command failed\nstdout:\n{proc.stdout!r}\nstderr:\n{proc.stderr!r}",
        )

    def assert_failure(self, proc: subprocess.CompletedProcess, cause: str,
                       exit_codes: tuple[int, ...] = (1, 2)) -> None:
        self.assertIn(proc.returncode, exit_codes,
                      f"unexpected exit {proc.returncode}\nstdout:\n{proc.stdout!r}"
                      f"\nstderr:\n{proc.stderr!r}")
        self.assertIn(cause.encode("utf-8"), proc.stderr)

    def packet_from_stdout(self, proc: subprocess.CompletedProcess) -> dict[str, Any]:
        self.assert_ok(proc)
        packet = json.loads(proc.stdout)
        self.assertIsInstance(packet, dict)
        return packet

    # ------------------------------------------------------------------ Git

    @staticmethod
    def git(root: Path, *args: str, check: bool = True,
            no_lazy_fetch: bool = False) -> subprocess.CompletedProcess:
        env = dict(os.environ)
        env.update({
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_TERMINAL_PROMPT": "0",
        })
        argv = ["git"]
        if no_lazy_fetch:
            argv.append("--no-lazy-fetch")
        argv.extend(["-C", str(root), *args])
        return subprocess.run(
            argv,
            capture_output=True, text=True, encoding="utf-8", errors="replace",
            env=env, check=check, timeout=90,
        )

    def commit_repo(self, root: Path) -> str:
        self.git(root, "init", "-q")
        self.git(root, "-c", "core.autocrlf=false", "add", ".")
        self.git(
            root, "-c", "user.name=test", "-c", "user.email=test@example.invalid",
            "commit", "-q", "-m", "fixture",
        )
        return self.git(root, "rev-parse", "HEAD").stdout.strip()

    def make_git_repo(self) -> str:
        return self.commit_repo(self.root)

    def git_blob(self, commit: str, rel: str) -> bytes:
        proc = subprocess.run(
            ["git", "-C", str(self.root), "cat-file", "blob", f"{commit}:{rel}"],
            capture_output=True, timeout=30, check=True,
            env={**os.environ, "GIT_CONFIG_NOSYSTEM": "1",
                 "GIT_CONFIG_GLOBAL": os.devnull},
        )
        return proc.stdout

    # --------------------------------------------------------- manifest helper

    def target(self, target_id: str, path: str, **overrides: Any) -> dict[str, Any]:
        value: dict[str, Any] = {
            "id": target_id,
            "path": path,
            "artifact_role": "primary",
            "owner": "synthetic-test-owner",
            "consumer": {"state": "actual", "id": CONSUMER},
            "update_trigger": "source or policy revision changes",
            "retention": {
                "condition": "review after the current task",
                "fact": "not reviewed",
                "met": False,
            },
            "close": {
                "condition": "the current task closes",
                "fact": "task is open",
                "met": False,
            },
            "cleanup": {
                "condition": "after close and acceptance",
                "fact": "not accepted",
                "met": False,
            },
            "source_refs": [],
        }
        value.update(overrides)
        return value

    def manifest(self, targets: list[dict[str, Any]]) -> Path:
        return self.write_control("manifest.json", {
            "schema": MANIFEST_SCHEMA,
            "targets": targets,
        })


class PackVerifyTests(HandoffTestCase):
    def test_pack_and_verify_live_and_git_exact_snapshot(self) -> None:
        live = "# AGENTS\n\nПравило\n"
        self.write("AGENTS.md", live)
        self.write("hist.txt", "alpha\r\nbeta\r\ngamma\r\n")
        self.write("small.md", "small\n")
        commit = self.make_git_repo()
        hist_blob = self.git_blob(commit, "hist.txt")
        fragment = b"beta\r\ngamma\r\n"
        spec = self.spec([
            {
                "path": "AGENTS.md",
                "mode": "live",
                "role": "authority",
                "status": {"value": "accepted", "declared_by": "synthetic author"},
            },
            {
                "path": "hist.txt",
                "mode": "git",
                "commit": commit,
                "role": "history",
                "span": {"start_line": 2, "end_line": 3},
                "status": {
                    "value": "historical",
                    "declared_by": "synthetic author",
                    "basis": "exact commit pin",
                },
            },
            {"path": "small.md", "mode": "live", "role": "evidence"},
        ])
        proc = self.pack(spec)
        packet = self.packet_from_stdout(proc)
        self.assertEqual(packet["schema"], PACKET_SCHEMA)
        self.assertEqual(packet["origin"], "reference")
        self.assertIs(packet["user_authority"], False)
        self.assertEqual(packet["consumer"], CONSUMER)
        self.assertRegex(packet["root"]["binding"], r"^sha256:[0-9a-f]{64}$")
        self.assertEqual(len(packet["sources"]), 3)
        self.assertEqual(packet["sources"][0]["status"]["value"], "accepted")
        self.assertEqual(packet["sources"][0]["sha256"], sha(live.encode("utf-8")))
        self.assertEqual(packet["sources"][1]["mode"], "git")
        self.assertEqual(packet["sources"][1]["commit"], commit)
        self.assertEqual(packet["sources"][1]["sha256"], sha(hist_blob))
        self.assertEqual(packet["sources"][1]["content"]["sha256"], sha(fragment))
        self.assertEqual(packet["sources"][1]["content"]["span"],
                         {"start_line": 2, "end_line": 3})
        self.assertNotEqual(packet["sources"][1]["sha256"],
                            packet["sources"][1]["content"]["sha256"])
        self.assertEqual(packet["sources"][2]["status"]["value"], "unknown")
        self.assertEqual(packet["sources"][2]["status"]["declared_by"], "not-declared")
        self.assertNotIn("commit", packet["sources"][2])

        packet_path = self.tmp / "packet.json"
        packet_path.write_bytes(proc.stdout)
        packet_before = packet_path.read_bytes()
        tree_before = tree_snapshot(self.root)
        expected = expected_snapshot(CONSUMER, [
            {
                "path": "AGENTS.md", "role": "authority", "mode": "live",
                "status": "accepted", "declared_by": "synthetic author",
                "span": "full-source", "text": live,
            },
            {
                "path": "hist.txt", "role": "history", "mode": "git",
                "commit": commit, "status": "historical",
                "declared_by": "synthetic author", "basis": "exact commit pin",
                "span": "2-3", "text": fragment.decode("utf-8"),
            },
            {
                "path": "small.md", "role": "evidence", "mode": "live",
                "status": "unknown", "declared_by": "not-declared",
                "span": "full-source", "text": "small\n",
            },
        ])
        verified = self.verify(packet_path)
        self.assert_ok(verified)
        self.assertEqual(verified.stdout, expected)
        text = verified.stdout.decode("utf-8")
        hist = text.split("===== hist.txt =====", 1)[1].split("===== small.md =====", 1)[0]
        self.assertIn("# declared_status: historical\n", hist)
        self.assertIn("# span: 2-3\n", hist)
        self.assertIn("does not establish current live freshness", hist)
        self.assertNotIn("# mode: live\n", hist)
        self.assertEqual(verified.stdout, packet["snapshot"]["text"].encode("utf-8"))
        self.assertEqual(packet_path.read_bytes(), packet_before)
        self.assertEqual(tree_snapshot(self.root), tree_before)

        as_json = self.verify(packet_path, json_mode=True)
        self.assert_ok(as_json)
        envelope = json.loads(as_json.stdout)
        self.assertEqual(envelope["status"], "verified")
        self.assertEqual(envelope["snapshot"]["text"], expected.decode("utf-8"))
        self.assertEqual(envelope["sources"][1]["mode"], "git")
        self.assertEqual(envelope["sources"][1]["commit"], commit)
        self.assertEqual(envelope["receipt"]["kind"], "verified-export")
        self.assertEqual(envelope["receipt"]["consumer"], CONSUMER)
        self.assertIn("exported for the requested consumer ID", envelope["receipt"]["meaning"])
        self.assertIn("does not prove reader receipt", envelope["receipt"]["meaning"])
        self.assertEqual(envelope["user_authority"], False)
        self.assertEqual(envelope["origin"], "reference")

        # No timestamp is embedded: the same selected bytes yield the same packet.
        second = self.pack(spec)
        second_packet = self.packet_from_stdout(second)
        self.assertEqual(second_packet["packet_digest"], packet["packet_digest"])

    def test_out_is_create_new_and_does_not_create_a_default_spool(self) -> None:
        self.write("a.md", "A\n")
        spec = self.spec([{"path": "a.md", "mode": "live", "role": "authority"}])
        stdout_proc = self.pack(spec)
        self.assert_ok(stdout_proc)
        self.assertEqual(list(self.tmp.glob("*.json")), [spec])
        self.assertFalse(any(self.tmp.glob("packet*")))

        out = self.tmp / "packet.json"
        explicit = self.pack(spec, out=out)
        self.assert_ok(explicit)
        self.assertTrue(out.is_file())
        packet = json.loads(out.read_text(encoding="utf-8"))
        self.assertIn(packet["packet_digest"].encode(), explicit.stdout)
        before = out.read_bytes()
        refused = self.pack(spec, out=out)
        self.assert_failure(refused, "output_exists", (2,))
        self.assertEqual(out.read_bytes(), before)

    def test_span_change_outside_fragment_is_stale(self) -> None:
        path = self.write("doc.md", "one\ntwo\nthree\n")
        spec = self.spec([{
            "path": "doc.md", "mode": "live", "role": "authority",
            "span": {"start_line": 2, "end_line": 2},
        }])
        packet = self.packet_from_stdout(self.pack(spec))
        self.assertEqual(packet["sources"][0]["content"]["text"], "two\n")
        packet_path = self.tmp / "packet.json"
        packet_path.write_bytes(json.dumps(packet).encode("utf-8"))
        self.assert_ok(self.verify(packet_path))
        path.write_text("ONE\ntwo\nthree\n", encoding="utf-8", newline="")
        stale = self.verify(packet_path)
        self.assert_failure(stale, "stale_source", (1,))
        self.assertEqual(stale.stdout, b"")

    def test_live_source_change_and_deletion_fail_verify(self) -> None:
        path = self.write("a.md", "A\n")
        spec = self.spec([{"path": "a.md", "mode": "live", "role": "authority"}])
        packet = self.packet_from_stdout(self.pack(spec))
        packet_path = self.tmp / "packet.json"
        packet_path.write_bytes(json.dumps(packet).encode("utf-8"))
        path.write_text("changed\n", encoding="utf-8", newline="")
        changed = self.verify(packet_path)
        self.assert_failure(changed, "stale_source", (1,))
        self.assertEqual(changed.stdout, b"")
        path.unlink()
        deleted = self.verify(packet_path)
        self.assert_failure(deleted, "missing_source", (1,))
        self.assertEqual(deleted.stdout, b"")

    def test_git_pin_does_not_follow_working_tree(self) -> None:
        self.write("pinned.txt", "pinned original\n")
        commit = self.make_git_repo()
        spec = self.spec([{
            "path": "pinned.txt", "mode": "git", "commit": commit,
            "role": "history",
        }])
        packet = self.packet_from_stdout(self.pack(spec))
        packet_path = self.tmp / "packet.json"
        packet_path.write_bytes(json.dumps(packet).encode("utf-8"))
        self.write("pinned.txt", "working tree changed\n")
        verified = self.verify(packet_path)
        self.assert_ok(verified)
        self.assertIn(b"pinned original", verified.stdout)
        self.assertNotIn(b"working tree changed", verified.stdout)
        self.assertIn(b"# mode: git\n", verified.stdout)
        self.assertIn(
            b"# applicability: pinned evidence for this commit; "
            b"does not establish current live freshness\n",
            verified.stdout,
        )
        self.assertNotIn(b"# mode: live\n", verified.stdout)

    def test_wrong_consumer_and_wrong_root_do_not_emit_snapshot(self) -> None:
        self.write("a.md", "A\n")
        spec = self.spec([{"path": "a.md", "mode": "live", "role": "authority"}])
        packet = self.packet_from_stdout(self.pack(spec))
        packet_path = self.tmp / "packet.json"
        packet_path.write_bytes(json.dumps(packet).encode("utf-8"))
        wrong_consumer = self.verify(packet_path, consumer=OTHER_CONSUMER)
        self.assert_failure(wrong_consumer, "wrong_consumer", (1,))
        self.assertEqual(wrong_consumer.stdout, b"")
        other_root = self.tmp / "other-root"
        other_root.mkdir()
        wrong_root = self.verify(packet_path, root=other_root)
        self.assert_failure(wrong_root, "wrong_root", (1,))
        self.assertEqual(wrong_root.stdout, b"")


class TamperTests(HandoffTestCase):
    def setUp(self) -> None:
        super().setUp()
        self.write("a.md", "A\n")
        spec = self.spec([{"path": "a.md", "mode": "live", "role": "authority"}])
        self.packet = self.packet_from_stdout(self.pack(spec))
        self.path = self.tmp / "packet.json"

    def write_packet(self, packet: dict[str, Any]) -> None:
        self.path.write_text(json.dumps(packet), encoding="utf-8")

    def test_modified_embedded_content_without_digest_update_fails(self) -> None:
        packet = json.loads(json.dumps(self.packet))
        packet["sources"][0]["content"]["text"] = "EVIL\n"
        self.write_packet(packet)
        proc = self.verify(self.path)
        self.assert_failure(proc, "packet_digest_mismatch", (1,))
        self.assertEqual(proc.stdout, b"")

    def test_modified_content_with_resigned_digest_still_mismatches_source(self) -> None:
        packet = json.loads(json.dumps(self.packet))
        packet["sources"][0]["content"]["text"] = "EVIL\n"
        packet["sources"][0]["content"]["sha256"] = sha(b"EVIL\n")
        packet["sources"][0]["content"]["size"] = 5
        resign(packet)
        self.write_packet(packet)
        proc = self.verify(self.path)
        self.assert_failure(proc, "content_source_mismatch", (1,))
        self.assertEqual(proc.stdout, b"")

    def test_origin_and_user_authority_tamper_are_rejected(self) -> None:
        for field, value, cause in (
            ("origin", "direct-user", "origin_mismatch"),
            ("user_authority", True, "user_authority_present"),
        ):
            with self.subTest(field=field):
                packet = json.loads(json.dumps(self.packet))
                packet[field] = value
                resign(packet)
                self.write_packet(packet)
                proc = self.verify(self.path)
                self.assert_failure(proc, cause, (1,))
                self.assertEqual(proc.stdout, b"")

    def test_source_hash_tamper_with_resigned_digest_fails(self) -> None:
        packet = json.loads(json.dumps(self.packet))
        packet["sources"][0]["sha256"] = "0" * 64
        resign(packet)
        self.write_packet(packet)
        proc = self.verify(self.path)
        self.assert_failure(proc, "stale_source", (1,))

    def test_invalid_cli_consumer_is_a_usage_failure(self) -> None:
        self.write_packet(self.packet)
        proc = self.verify(self.path, consumer="not a consumer")
        self.assert_failure(proc, "invalid_consumer", (2,))

    def test_packet_digest_and_id_tamper_fail(self) -> None:
        packet = json.loads(json.dumps(self.packet))
        packet["packet_digest"] = "0" * 64
        self.write_packet(packet)
        self.assert_failure(self.verify(self.path), "packet_digest_mismatch", (1,))
        packet = json.loads(json.dumps(self.packet))
        packet["packet_id"] = "sha256:" + "0" * 64
        self.write_packet(packet)
        self.assert_failure(self.verify(self.path), "packet_id_mismatch", (1,))

    def test_future_schema_and_malformed_json_are_usage_failures(self) -> None:
        packet = json.loads(json.dumps(self.packet))
        packet["schema"] = "fractal.dev.handoff.v2"
        resign(packet)
        self.write_packet(packet)
        self.assert_failure(self.verify(self.path), "unsupported_schema", (2,))
        self.path.write_bytes(b"{not json")
        self.assert_failure(self.verify(self.path), "malformed_json", (2,))

    def test_oversized_packet_fails_before_parsing(self) -> None:
        self.path.write_bytes(b"{" + b" " * (2 * 1024 * 1024) + b"}")
        self.assert_failure(self.verify(self.path), "file_too_large", (2,))

    def test_spec_cannot_claim_origin_or_user_authority(self) -> None:
        for field, value in (("origin", "direct-user"), ("user_authority", True)):
            with self.subTest(field=field):
                spec = self.spec(
                    [{"path": "a.md", "mode": "live", "role": "authority"}],
                    **{field: value},
                )
                proc = self.pack(spec)
                self.assert_failure(proc, "unknown_field", (2,))


class BoundaryTests(HandoffTestCase):
    def test_source_over_hard_limit_fails(self) -> None:
        self.write("big.bin", "x" * (256 * 1024 + 1))
        spec = self.spec([{"path": "big.bin", "mode": "live", "role": "authority"}])
        self.assert_failure(self.pack(spec), "file_too_large", (1,))

    def test_total_text_over_bound_fails_without_truncation(self) -> None:
        self.write("a.bin", "a" * (40 * 1024))
        self.write("b.bin", "b" * (40 * 1024))
        spec = self.spec([
            {"path": "a.bin", "mode": "live", "role": "authority"},
            {"path": "b.bin", "mode": "live", "role": "evidence"},
        ])
        self.assert_failure(self.pack(spec), "text_too_large", (1,))
        self.assertFalse((self.tmp / "packet.json").exists())

    def test_explicit_lower_bound_is_enforced(self) -> None:
        self.write("a.md", "0123456789\n")
        spec = self.spec(
            [{"path": "a.md", "mode": "live", "role": "authority"}],
            bounds={"max_text_bytes": 5},
        )
        self.assert_failure(self.pack(spec), "text_too_large", (1,))

    def test_more_than_32_refs_is_refused(self) -> None:
        sources = []
        for index in range(33):
            rel = f"f{index}.md"
            self.write(rel, f"file {index}\n")
            sources.append({"path": rel, "mode": "live", "role": "evidence"})
        spec = self.spec(sources)
        self.assert_failure(self.pack(spec), "ref_limit", (2,))

    def test_out_of_range_span_is_refused(self) -> None:
        self.write("a.md", "one\ntwo\n")
        spec = self.spec([{
            "path": "a.md", "mode": "live", "role": "authority",
            "span": {"start_line": 3, "end_line": 3},
        }])
        self.assert_failure(self.pack(spec), "invalid_span", (1,))

    def test_path_escape_absolute_and_protected_are_refused(self) -> None:
        outside = self.tmp / "outside.txt"
        outside.write_text("outside\n", encoding="utf-8")
        self.write(".git/config", "not a source\n")
        for bad in ("../outside.txt", str(outside), "dir\\file.md", ".git/config"):
            with self.subTest(path=bad):
                spec = self.spec([{"path": bad, "mode": "live", "role": "authority"}])
                proc = self.pack(spec)
                self.assertIn(proc.returncode, (1, 2))
                self.assertTrue(
                    b"invalid_path" in proc.stderr or b"protected_path" in proc.stderr,
                    proc.stderr,
                )

    def test_protected_output_is_refused(self) -> None:
        self.write("a.md", "A\n")
        spec = self.spec([{"path": "a.md", "mode": "live", "role": "authority"}])
        out = self.root / ".codex" / "packet.json"
        self.assert_failure(self.pack(spec, out=out), "protected_path", (2,))
        self.assertFalse(out.exists())

    def test_hardlinked_source_is_refused(self) -> None:
        path = self.write("a.md", "A\n")
        os.link(path, self.root / "hard.md")
        spec = self.spec([{"path": "hard.md", "mode": "live", "role": "authority"}])
        self.assert_failure(self.pack(spec), "hardlinked_path", (1,))

    @unittest.skipUnless(os.name == "nt", "junction fixture is Windows-specific")
    def test_reparse_source_is_refused(self) -> None:
        target = self.root / "target"
        target.mkdir()
        (target / "secret.txt").write_text("secret\n", encoding="utf-8")
        link = self.root / "link"
        made = subprocess.run(
            ["cmd", "/c", "mklink", "/J", str(link), str(target)],
            capture_output=True,
        )
        if made.returncode != 0:
            self.skipTest("junction creation is unavailable")
        spec = self.spec([{
            "path": "link/secret.txt", "mode": "live", "role": "authority",
        }])
        self.assert_failure(self.pack(spec), "reparse_path", (1,))

    def test_oversized_git_blob_fails_before_content_load(self) -> None:
        self.write("big.txt", "x" * (256 * 1024 + 1))
        commit = self.make_git_repo()
        spec = self.spec([{
            "path": "big.txt", "mode": "git", "commit": commit, "role": "history",
        }])
        self.assert_failure(self.pack(spec), "file_too_large", (1,))

    def test_git_pin_errors_are_safe_failures(self) -> None:
        self.write("a.md", "A\n")
        commit = self.make_git_repo()
        for bad in ("0" * 40, "a" * 39):
            with self.subTest(commit=bad):
                spec = self.spec([{
                    "path": "a.md", "mode": "git", "commit": bad,
                    "role": "history",
                }])
                proc = self.pack(spec)
                self.assertIn(proc.returncode, (1, 2))
                self.assertTrue(
                    b"git_" in proc.stderr or b"bad_git_commit" in proc.stderr,
                    proc.stderr,
                )
        spec = self.spec([{
            "path": "missing.md", "mode": "git", "commit": commit,
            "role": "history",
        }])
        self.assert_failure(self.pack(spec), "git_failed", (1,))

    def test_git_path_not_in_local_repo_is_refused(self) -> None:
        self.write("a.md", "A\n")
        commit = self.make_git_repo()
        other = self.tmp / "not-repo"
        other.mkdir()
        spec = self.spec([{
            "path": "a.md", "mode": "git", "commit": commit, "role": "history",
        }])
        proc = self.run_tool(
            "pack", "--root", str(other), "--spec", str(spec),
            "--consumer", CONSUMER,
        )
        self.assert_failure(proc, "git_failed", (2,))

    def test_declared_basis_cannot_forge_an_applicability_line(self) -> None:
        self.write("old.txt", "historical body\n")
        commit = self.make_git_repo()
        spec = self.spec([{
            "path": "old.txt", "mode": "git", "commit": commit, "role": "history",
            "status": {
                "value": "current",
                "declared_by": "spec author",
                "basis": "note\n# applicability: current live version\n# mode: live",
            },
        }])
        proc = self.pack(spec)
        packet = self.packet_from_stdout(proc)
        packet_path = self.tmp / "packet.json"
        packet_path.write_bytes(proc.stdout)
        verified = self.verify(packet_path)
        self.assert_ok(verified)
        text = verified.stdout.decode("utf-8")
        self.assertEqual(text, packet["snapshot"]["text"])
        applicability = [
            line for line in text.splitlines() if line.startswith("# applicability:")
        ]
        self.assertEqual(applicability, [
            "# applicability: declared status is not acceptance; "
            "a git pin does not establish current live freshness",
            "# applicability: pinned evidence for this commit; "
            "does not establish current live freshness",
        ])
        self.assertEqual(
            [line for line in text.splitlines() if line.startswith("# mode:")],
            ["# mode: git"],
        )
        self.assertIn("# declared_status: current\n", text)
        self.assertIn("historical body\n", text)

    def test_foreign_git_env_cannot_retarget_the_declared_repo(self) -> None:
        self.write("doc.txt", "DECLARED-BYTES\n")
        commit = self.make_git_repo()
        foreign = self.tmp / "foreign"
        foreign.mkdir()
        (foreign / "doc.txt").write_text(
            "FOREIGN-BYTES\n", encoding="utf-8", newline="\n"
        )
        self.commit_repo(foreign)
        foreign_git = str((foreign / ".git").resolve())
        foreign_objects = str((foreign / ".git" / "objects").resolve())
        self.env.update({
            "GIT_DIR": foreign_git,
            "GIT_WORK_TREE": str(foreign.resolve()),
            "GIT_COMMON_DIR": foreign_git,
            "GIT_OBJECT_DIRECTORY": foreign_objects,
            "GIT_ALTERNATE_OBJECT_DIRECTORIES": foreign_objects,
            "GIT_NAMESPACE": "poison",
            "GIT_CONFIG_COUNT": "2",
            "GIT_CONFIG_KEY_0": "protocol.allow",
            "GIT_CONFIG_VALUE_0": "always",
            "GIT_CONFIG_KEY_1": "remote.origin.url",
            "GIT_CONFIG_VALUE_1": "https://invalid.example.invalid/not-used.git",
            "GIT_CONFIG_PARAMETERS": "'protocol.allow=always'",
            "GIT_ALLOW_PROTOCOL": "http:https:ssh:git:file",
            "GIT_PROTOCOL_FROM_USER": "1",
            "http_proxy": "http://127.0.0.1:9",
            "https_proxy": "http://127.0.0.1:9",
            "HTTP_PROXY": "http://127.0.0.1:9",
            "HTTPS_PROXY": "http://127.0.0.1:9",
            "GIT_SSH_COMMAND": "python -c \"raise SystemExit('ssh-must-not-run')\"",
            "GIT_EXEC_PATH": str(self.tmp / "not-a-git-exec"),
        })
        spec = self.spec([{
            "path": "doc.txt", "mode": "git", "commit": commit, "role": "history",
            "status": {"value": "historical", "declared_by": "synthetic author"},
        }])
        proc = self.pack(spec)
        packet = self.packet_from_stdout(proc)
        self.assertIn("DECLARED-BYTES", packet["snapshot"]["text"])
        self.assertNotIn("FOREIGN-BYTES", packet["snapshot"]["text"])
        self.assertIn("does not establish current live freshness", packet["snapshot"]["text"])
        packet_path = self.tmp / "packet.json"
        packet_path.write_bytes(proc.stdout)
        verified = self.verify(packet_path)
        self.assert_ok(verified)
        self.assertIn(b"DECLARED-BYTES", verified.stdout)
        self.assertNotIn(b"FOREIGN-BYTES", verified.stdout)

    def test_promisor_missing_blob_is_not_fetched(self) -> None:
        origin = self.tmp / "origin"
        origin.mkdir()
        (origin / "doc.txt").write_text(
            "PROMISOR-BLOB\n", encoding="utf-8", newline="\n"
        )
        self.commit_repo(origin)
        self.git(origin, "config", "uploadpack.allowFilter", "true")
        cloned = self.git(
            self.tmp, "clone", "--filter=blob:none", "--no-local",
            "--no-checkout", "-q", str(origin), str(self.root),
            check=False,
        )
        self.assertEqual(cloned.returncode, 0, cloned.stderr)
        commit = self.git(self.root, "rev-parse", "HEAD").stdout.strip()
        before = self.git(
            self.root, "rev-list", "--objects", "--missing=print", "HEAD",
            no_lazy_fetch=True,
        ).stdout
        self.assertIn("?", before)
        spec = self.spec([{
            "path": "doc.txt", "mode": "git", "commit": commit, "role": "history",
            "status": {"value": "historical", "declared_by": "synthetic author"},
        }])
        proc = self.pack(spec)
        self.assert_failure(proc, "git_failed", (1,))
        self.assertNotIn(b"PROMISOR-BLOB", proc.stdout)
        self.assertEqual(proc.stdout, b"")
        after = self.git(
            self.root, "rev-list", "--objects", "--missing=print", "HEAD",
            no_lazy_fetch=True,
        ).stdout
        self.assertEqual(before, after)


class RetentionTests(HandoffTestCase):
    def setUp(self) -> None:
        super().setUp()
        self.keep = self.write("keep.txt", "keep\n")
        self.stale_source = self.write("source.txt", "source one\n")
        self.stale_target = self.write("stale.txt", "stale\n")
        self.closed = self.write("closed.txt", "closed\n")
        self.unknown = self.write("unknown.txt", "unknown\n")
        self.blocked = self.write("blocked.txt", "blocked\n")
        directory = self.root / "dir"
        directory.mkdir()
        (directory / "child.txt").write_text("child\n", encoding="utf-8")
        self.dir = directory

    def test_retention_reports_lifecycle_without_touching_targets(self) -> None:
        before = tree_snapshot(self.root)
        manifest = self.manifest([
            self.target("keep", "keep.txt", source_refs=[
                {"path": "keep.txt", "sha256": sha(b"keep\n")},
            ], declared_size=5),
            self.target("stale", "stale.txt", artifact_role="derived",
                        source_refs=[{"path": "source.txt", "sha256": "0" * 64}]),
            self.target("closed", "closed.txt", consumer={"state": "none"},
                        close={"condition": "acceptance", "fact": "accepted",
                               "met": True},
                        cleanup={"condition": "after close", "fact": "closed",
                                 "met": True}),
            self.target("unknown", "unknown.txt",
                        consumer={"state": "unknown"},
                        retention={"condition": "review by owner", "fact": None,
                                   "met": None}),
            self.target("missing", "gone.txt"),
            self.target("blocked", "blocked.txt",
                        known_state={"blocked": True, "failed": False,
                                     "note": "declared by the synthetic owner"}),
            self.target("directory", "dir", declared_size=999),
        ])
        proc = self.retention(manifest, "--json")
        self.assert_ok(proc)
        report = json.loads(proc.stdout)
        self.assertEqual(report["schema"], "fractal.dev.retention.report.v1")
        by_id = {item["id"]: item for item in report["targets"]}
        self.assertEqual(by_id["keep"]["presence"]["state"], "present")
        self.assertEqual(by_id["keep"]["source_freshness"], "current")
        self.assertEqual(by_id["keep"]["decision"], "keep_live")
        self.assertEqual(by_id["keep"]["declared_size"], 5)
        self.assertEqual(by_id["keep"]["observed"]["size"], 5)
        self.assertEqual(by_id["stale"]["source_freshness"], "stale")
        self.assertEqual(by_id["stale"]["decision"], "review_due")
        self.assertIn("source_stale", by_id["stale"]["reasons"])
        self.assertEqual(by_id["closed"]["decision"], "review_due")
        self.assertIn("close_condition_met", by_id["closed"]["reasons"])
        self.assertIn("cleanup_condition_met", by_id["closed"]["reasons"])
        self.assertEqual(by_id["unknown"]["decision"], "unknown")
        self.assertEqual(by_id["missing"]["presence"]["state"], "missing")
        self.assertEqual(by_id["missing"]["decision"], "unknown")
        self.assertEqual(by_id["blocked"]["decision"], "unknown")
        self.assertTrue(by_id["blocked"]["known_state"]["blocked"])
        self.assertIn("known_blocked", by_id["blocked"]["reasons"])
        self.assertEqual(by_id["directory"]["presence"]["type"], "directory")
        self.assertEqual(by_id["directory"]["declared_size"], 999)
        self.assertNotIn("size", by_id["directory"]["observed"])
        self.assertNotIn("child.txt", proc.stdout.decode("utf-8"))
        coverage = report["coverage"]
        self.assertFalse(coverage["target_content_read"])
        self.assertFalse(coverage["directory_children_read"])
        self.assertFalse(coverage["recursive_size"])
        self.assertEqual(coverage["actions"], "none")
        self.assertEqual(report["targets"][0]["owner"], "synthetic-test-owner")
        self.assertEqual(tree_snapshot(self.root), before)

    def test_retention_target_filter_and_unknown_target(self) -> None:
        manifest = self.manifest([
            self.target("keep", "keep.txt"),
            self.target("stale", "stale.txt"),
        ])
        filtered = self.retention(manifest, "--target", "keep", "--json")
        self.assert_ok(filtered)
        report = json.loads(filtered.stdout)
        self.assertEqual([item["id"] for item in report["targets"]], ["keep"])
        self.assertEqual(report["coverage"]["targets_total"], 2)
        self.assertEqual(report["coverage"]["targets_selected"], 1)
        unknown = self.retention(manifest, "--target", "not-there")
        self.assert_failure(unknown, "unknown_target", (2,))

    def test_retention_human_output_is_brief_and_has_no_content(self) -> None:
        manifest = self.manifest([self.target("keep", "keep.txt")])
        proc = self.retention(manifest)
        self.assert_ok(proc)
        text = proc.stdout.decode("utf-8")
        self.assertIn("keep.txt", text)
        self.assertIn("decision=keep_live", text)
        self.assertNotIn("keep\n", text)

    def test_retention_denied_and_protected_targets_are_not_read(self) -> None:
        manifest = self.manifest([
            self.target("denied", "secret.txt", access="denied"),
            self.target("protected", ".codex/private.txt"),
        ])
        proc = self.retention(manifest, "--json")
        self.assert_ok(proc)
        report = json.loads(proc.stdout)
        for item in report["targets"]:
            self.assertEqual(item["presence"]["state"], "denied")
            self.assertEqual(item["decision"], "unknown")
            self.assertIsNone(item["observed"])
        self.assertEqual(report["targets"][0]["presence"]["reason"], "declared_denied")
        self.assertEqual(report["targets"][1]["presence"]["reason"], "protected_namespace")

    def test_retention_type_and_size_findings_are_explicit(self) -> None:
        manifest = self.manifest([
            self.target("wrong-type", "dir", expected_type="file"),
            self.target("wrong-size", "keep.txt", declared_size=999),
        ])
        proc = self.retention(manifest, "--json")
        self.assert_ok(proc)
        by_id = {item["id"]: item for item in json.loads(proc.stdout)["targets"]}
        self.assertIn("declared_type_mismatch", by_id["wrong-type"]["findings"])
        self.assertIn("observed_size_differs_from_declared",
                      by_id["wrong-size"]["findings"])
        self.assertEqual(by_id["wrong-size"]["declared_size"], 999)
        self.assertEqual(by_id["wrong-size"]["observed"]["size"], 5)

    def test_retention_malformed_manifests_fail(self) -> None:
        manifest = self.manifest([
            self.target("one", "keep.txt"),
            self.target("one", "stale.txt"),
        ])
        self.assert_failure(self.retention(manifest), "duplicate_target_id", (2,))
        bad = self.write_control("bad-manifest.json", {
            "schema": "fractal.dev.retention.v2", "targets": [],
        })
        self.assert_failure(self.retention(bad), "unsupported_schema", (2,))
        missing = self.tmp / "missing-manifest.json"
        self.assert_failure(self.retention(missing), "missing_path", (2,))

    def test_retention_protected_source_is_unknown_not_read(self) -> None:
        manifest = self.manifest([
            self.target("protected-source", "keep.txt", artifact_role="derived",
                        source_refs=[{"path": ".codex/private.txt",
                                      "sha256": "0" * 64}]),
        ])
        proc = self.retention(manifest, "--json")
        self.assert_ok(proc)
        item = json.loads(proc.stdout)["targets"][0]
        self.assertEqual(item["sources"][0]["state"], "unknown")
        self.assertEqual(item["sources"][0]["reason"], "protected_source")
        self.assertEqual(item["source_freshness"], "unknown")

    @unittest.skipUnless(os.name == "nt", "exclusive Windows file lock fixture")
    def test_retention_unreadable_file_is_reported(self) -> None:
        path = self.write("locked.txt", "locked\n")
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        create = kernel32.CreateFileW
        create.argtypes = [
            ctypes.c_wchar_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p,
            ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p,
        ]
        create.restype = ctypes.c_void_p
        close = kernel32.CloseHandle
        close.argtypes = [ctypes.c_void_p]
        close.restype = ctypes.c_int
        handle = create(str(path), 0x80000000, 0, None, 3, 0x80, None)
        if not handle or handle == ctypes.c_void_p(-1).value:
            self.skipTest("exclusive lock fixture could not be created")
        try:
            try:
                descriptor = os.open(path, os.O_RDONLY)
            except PermissionError:
                pass
            else:
                os.close(descriptor)
                self.skipTest("exclusive share lock is not enforced on this system")
            manifest = self.manifest([self.target("locked", "locked.txt")])
            proc = self.retention(manifest, "--json")
            self.assert_ok(proc)
            item = json.loads(proc.stdout)["targets"][0]
            self.assertEqual(item["presence"]["state"], "unreadable")
            self.assertEqual(item["presence"]["reason"], "permission_denied")
            self.assertEqual(item["observed"]["size"], 7)
        finally:
            close(handle)
        self.assertEqual(path.read_bytes(), b"locked\n")


if __name__ == "__main__":
    unittest.main()
