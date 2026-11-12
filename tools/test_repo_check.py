#!/usr/bin/env python3
"""Compact isolated regressions for tools/repo_check.py.

Every case builds a throwaway repository under tempfile.TemporaryDirectory and
runs the checker as a subprocess. The fixture has no .github directory, no
network use and no third-party packages. Cases assert real exit codes and the
specific violation, not only that some error was printed.
"""
from __future__ import annotations

import importlib.util
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

CHECKER = Path(__file__).with_name("repo_check.py")


def load_checker():
    spec = importlib.util.spec_from_file_location("repo_check_under_test", CHECKER)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


PAD = ("fixture padding " * 20) + "\n"
ENTRY = "[entry](method/README.md#обязательный-вход-по-условию)"
EXPANDED_DOCS = (
    "PRODUCT.md",
    "MEMORY.md",
    "DEPENDENCIES.md",
    "design/README.md",
    "method/local-acceptance.md",
    "method/session-policy.md",
    "method/sol.md",
    "method/submission.md",
)
BASE_FILES = {
    "AGENTS.md": f"# AGENTS\n\n{ENTRY}\n\n{PAD}",
    "DEPENDENCIES.md": f"# DEPENDENCIES\n\n[method](method/README.md)\n\n{PAD}",
    "MIGRATION-REVIEW.md": f"# MIGRATION\n\n{PAD}",
    "MEMORY.md": f"# MEMORY\n\n[product](PRODUCT.md)\n\n{PAD}",
    "NEXT.md": f"# NEXT\n\n| Активное поручение | tasks/active.md |\n\n{PAD}",
    "OBLIGATIONS.md": f"# OBLIGATIONS\n\n{PAD}",
    "PARTICIPANTS.md": f"# PARTICIPANTS\n\n{PAD}",
    "PRODUCT.md": (
        "# PRODUCT\n\n[external](https://example.invalid/not-fetched)\n\n" + PAD
    ),
    "README.md": f"# README\n\n{ENTRY}\n\n{PAD}",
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

    def run_check(self, extra_args: tuple[str, ...] = ()) -> subprocess.CompletedProcess:
        env = dict(os.environ)
        env["PYTHONIOENCODING"] = "utf-8"
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        return subprocess.run(
            [sys.executable, "-B", str(CHECKER), "--root", str(self.root), *extra_args],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            env=env,
            timeout=60,
            check=False,
        )

    def assert_clean(self, extra_args: tuple[str, ...] = ()) -> None:
        proc = self.run_check(extra_args)
        self.assertEqual(
            proc.returncode,
            0,
            f"checker rejected a clean fixture\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}",
        )
        self.assertIn("repo-check: ok", proc.stdout)

    def assert_violation(
        self, message: str, extra_args: tuple[str, ...] = ()
    ) -> subprocess.CompletedProcess:
        proc = self.run_check(extra_args)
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

    def test_no_hash_manifests_are_required(self) -> None:
        self.assertFalse((self.root / "reports").exists())
        self.assert_clean()

    def test_historical_hash_and_doc_failures_are_out_of_scope(self) -> None:
        self.write("reports/old/hashes/bad.txt", "not-a-hash\n")
        self.write("reports/old/doc.md", "# OLD\n\n[broken](missing.md)\n")
        self.assert_clean()

    def test_explicit_missing_hash_manifest_fails(self) -> None:
        self.assert_violation(
            "reports/old/hashes/missing.txt: explicit hash manifest is missing",
            ("--hash-manifest", "reports/old/hashes/missing.txt"),
        )

    def test_explicit_malformed_hash_manifest_fails(self) -> None:
        self.write("reports/old/hashes/bad.txt", "not-a-hash\n")
        self.assert_violation(
            "hash record is not '<64 hex> [size] <path>'",
            ("--hash-manifest", "reports/old/hashes/bad.txt"),
        )

    def test_explicit_valid_hash_manifest_is_syntax_only(self) -> None:
        self.write(
            "reports/old/hashes/ok.txt",
            "a" * 64 + " 123 reports/not-present.txt\n",
        )
        self.assert_clean(("--hash-manifest", "reports/old/hashes/ok.txt"))

    def test_check_hashes_api_default_and_opt_in(self) -> None:
        module = load_checker()
        result = module.Result()
        module.check_hashes(str(self.root), result)
        self.assertEqual(result.errors, [])
        self.assertEqual(result.checked_hashes, 0)
        self.write("reports/old/hashes/bad.txt", "not-a-hash\n")
        result = module.Result()
        module.check_hashes(
            str(self.root), result, ["reports/old/hashes/bad.txt"]
        )
        self.assertEqual(result.checked_hashes, 1)
        self.assertTrue(any("hash record" in error for error in result.errors))

    def test_module_readmes_are_optional_when_module_is_absent(self) -> None:
        self.assert_clean()

    def test_broken_link_in_existing_module_readme_fails(self) -> None:
        self.write(
            "window/README.md",
            f"# WINDOW\n\n[broken](missing-window.md)\n\n{PAD}",
        )
        proc = self.assert_violation("missing target: missing-window.md")
        self.assertIn("window/README.md:", proc.stdout)

    def test_existing_tools_instructions_join_active_link_checks(self) -> None:
        self.write(
            "tools/README.md",
            "# Tools\n\n[broken](missing-tool-instructions.md)\n",
        )
        proc = self.assert_violation("missing target: missing-tool-instructions.md")
        self.assertIn("tools/README.md:", proc.stdout)

    def test_missing_readme_in_existing_module_fails(self) -> None:
        (self.root / "mem").mkdir()
        (self.root / "mem" / "src.rs").write_text("fn main() {}\n", encoding="utf-8")
        self.assert_violation("mem/README.md: module README is missing")

    def test_empty_module_readme_fails(self) -> None:
        self.write("graph/README.md", "\n")
        self.assert_violation("graph/README.md: module README is empty")

    def test_control_examples_readme_is_conditional(self) -> None:
        self.write("control/README.md", f"# CONTROL\n\n{PAD}")
        self.assert_clean()
        (self.root / "control/examples").mkdir()
        self.assert_violation("control/examples/README.md: module README is missing")
        self.write("control/examples/README.md", f"# EXAMPLES\n\n{PAD}")
        self.assert_clean()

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
