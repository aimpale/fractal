#!/usr/bin/env python3
"""Compact isolated regressions for tools/repo_check.py.

Every case builds a throwaway repository under tempfile.TemporaryDirectory and
runs the checker as a subprocess. The fixture has no .github directory, no
network use and no third-party packages. Cases assert real exit codes and the
specific violation, not only that some error was printed.
"""
from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

CHECKER = Path(__file__).with_name("repo_check.py")
PAD = ("fixture padding " * 20) + "\n"
ENTRY = "[entry](method/README.md#обязательный-вход-по-условию)"
EXPANDED_DOCS = (
    "PRODUCT.md",
    "DEPENDENCIES.md",
    "design/README.md",
    "method/local-acceptance.md",
    "method/session-policy.md",
    "method/sol.md",
    "method/submission.md",
)
BASE_FILES = {
    "AGENTS.md": f"# AGENTS\n\n{ENTRY}\n\n{PAD}",
    "CONTEXT.md": f"# CONTEXT\n\n{PAD}",
    "DEPENDENCIES.md": f"# DEPENDENCIES\n\n[method](method/README.md)\n\n{PAD}",
    "MIGRATION-REVIEW.md": f"# MIGRATION\n\n{PAD}",
    "NEXT.md": f"# NEXT\n\n| Активное поручение | tasks/active.md |\n\n{PAD}",
    "OBLIGATIONS.md": f"# OBLIGATIONS\n\n{PAD}",
    "PARTICIPANTS.md": f"# PARTICIPANTS\n\n{PAD}",
    "PRODUCT.md": (
        "# PRODUCT\n\n[external](https://example.invalid/not-fetched)\n\n" + PAD
    ),
    "PROPOSAL.md": f"# PROPOSAL\n\n{PAD}",
    "README.md": f"# README\n\n{ENTRY}\n\n{PAD}",
    "RECON.md": f"# RECON\n\n{PAD}",
    "SOURCES.md": f"# SOURCES\n\n{PAD}",
    "design/README.md": f"# DESIGN\n\n{PAD}",
    "method/README.md": f"# METHOD\n\n## Обязательный вход по условию\n\n{PAD}",
    "method/local-acceptance.md": f"# LOCAL ACCEPTANCE\n\n{PAD}",
    "method/session-policy.md": f"# SESSION POLICY\n\n{PAD}",
    "method/sol.md": f"# SOL\n\n{PAD}",
    "method/submission.md": (
        "# SUBMISSION\n\n[entry](README.md#обязательный-вход-по-условию)\n\n" + PAD
    ),
    "tasks/active.md": f"# ACTIVE TASK\n\n{PAD}",
    "reports/fixture/restore/expected-SHA256.txt": (
        "a" * 64 + " 123 reports/fixture.txt\n"
    ),
}


class RepoCheckTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="repo-check-test-")
        self.root = Path(self._tmp.name)
        self.write_base()

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def write(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8", newline="\n")

    def read(self, rel: str) -> str:
        return (self.root / rel).read_text(encoding="utf-8")

    def write_base(self) -> None:
        for rel, text in BASE_FILES.items():
            self.write(rel, text)

    def append(self, rel: str, text: str) -> None:
        self.write(rel, self.read(rel) + text)

    def run_check(self) -> subprocess.CompletedProcess:
        env = dict(os.environ)
        env["PYTHONIOENCODING"] = "utf-8"
        return subprocess.run(
            [sys.executable, str(CHECKER), "--root", str(self.root)],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            env=env,
            timeout=60,
            check=False,
        )

    def assert_clean(self) -> None:
        proc = self.run_check()
        self.assertEqual(
            proc.returncode,
            0,
            f"checker rejected a clean fixture\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}",
        )
        self.assertIn("repo-check: ok", proc.stdout)

    def assert_violation(self, message: str) -> subprocess.CompletedProcess:
        proc = self.run_check()
        self.assertEqual(
            proc.returncode,
            1,
            f"checker did not reject the fixture\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}",
        )
        self.assertIn(message, proc.stdout)
        return proc

    def test_clean_local_fixture_without_github_passes(self) -> None:
        self.assertFalse((self.root / ".github").exists())
        self.assert_clean()

    def test_github_files_are_not_required_or_active(self) -> None:
        self.write(
            ".github/pull_request_template.md",
            "# old template\n\n[broken](missing-pr-target.md)\n",
        )
        self.write(
            ".github/workflows/repo-check.yml",
            "not: [a valid workflow\n",
        )
        self.assert_clean()

    def test_missing_expanded_required_inputs_fail(self) -> None:
        for rel in EXPANDED_DOCS:
            with self.subTest(rel=rel):
                self.write_base()
                (self.root / rel).unlink()
                self.assert_violation(f"{rel}: required input is missing")

    def test_broken_relative_link_in_expanded_documents_fails(self) -> None:
        for rel in EXPANDED_DOCS:
            with self.subTest(rel=rel):
                self.write_base()
                self.append(rel, "\n[broken](missing-relative.md)\n")
                proc = self.assert_violation("missing target: missing-relative.md")
                self.assertIn(f"{rel}:", proc.stdout)

    def test_broken_anchor_in_expanded_documents_fails(self) -> None:
        for rel in EXPANDED_DOCS:
            with self.subTest(rel=rel):
                self.write_base()
                self.append(rel, "\n[broken anchor](#missing-anchor)\n")
                proc = self.assert_violation("anchor not found: #missing-anchor")
                self.assertIn(f"{rel}:", proc.stdout)

    def test_missing_active_declaration_fails(self) -> None:
        self.write("NEXT.md", f"# NEXT\n\n{PAD}")
        self.assert_violation("no explicit active task declaration")

    def test_ambiguous_active_declaration_fails(self) -> None:
        rows = (
            "| Активное поручение | tasks/active.md |\n"
            "| Активное поручение | tasks/active.md |\n"
        )
        self.write("NEXT.md", f"# NEXT\n\n{rows}\n{PAD}")
        self.assert_violation("ambiguous active task declaration")

    def test_missing_declared_task_fails(self) -> None:
        self.write(
            "NEXT.md",
            f"# NEXT\n\n| Активное поручение | tasks/not-there.md |\n\n{PAD}",
        )
        self.assert_violation("tasks/not-there.md: declared active task does not exist")

    def test_empty_declared_task_fails(self) -> None:
        self.write("tasks/active.md", "\n")
        self.assert_violation("tasks/active.md: active task is empty")

    def test_corrupted_hash_record_fails(self) -> None:
        self.write(
            "reports/fixture/restore/expected-SHA256.txt",
            "not-a-hash\n",
        )
        self.assert_violation("hash record is not '<64 hex> [size] <path>'")

    def test_missing_hash_manifest_fails(self) -> None:
        (self.root / "reports/fixture/restore/expected-SHA256.txt").unlink()
        self.assert_violation("no active hash manifest found")

    def test_missing_submission_entry_route_fails(self) -> None:
        self.write("method/submission.md", f"# SUBMISSION\n\n{PAD}")
        self.assert_violation(
            "method/submission.md: missing visible relative entry link to "
            "method/README.md#обязательный-вход-по-условию"
        )

    def test_historical_task_links_are_not_active(self) -> None:
        self.write(
            "tasks/history.md",
            "# OLD TASK\n\n[old](missing-history-target.md)\n",
        )
        self.assert_clean()


if __name__ == "__main__":
    unittest.main()
