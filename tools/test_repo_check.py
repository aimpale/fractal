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
from unittest import mock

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
    def test_adopted_generated_project_cannot_lose_canonical_source(self) -> None:
        self.append("NEXT.md", "\n<!-- GENERATED from repo/project.json; edit canonical data -->\n")
        result = self.run_check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("canonical source missing", result.stdout)

    def test_present_canonical_is_validated_by_local_gate(self) -> None:
        self.write("project.json", '{"schema":"false-satisfied-project"}')
        result = self.run_check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("unsupported project schema", result.stdout)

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
        return subprocess.run(
            [sys.executable, "-B", "-X", "utf8", str(CHECKER), "--root", str(self.root), *extra_args],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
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

    def outside_fixture(self, name: str, text: str) -> Path:
        """Owned stand-in only; no real auth/private namespace is inspected."""
        tmp = tempfile.TemporaryDirectory(prefix="repo-check-owned-outside-")
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / name
        path.write_text(text, encoding="utf-8")
        return path

    def checked_without_opening(self, module, forbidden: Path, action):
        opened = []
        original = module._file_guard.read_regular_bytes

        def checked(path, limit, expected=None):
            opened.append(os.path.normcase(os.fspath(path)))
            self.assertNotEqual(os.path.normcase(os.fspath(path)),
                                os.path.normcase(str(forbidden)),
                                "unsafe target reached the content reader")
            return original(path, limit, expected=expected)

        with mock.patch.object(module._file_guard, "read_regular_bytes", checked):
            result = module.Result()
            action(result)
        self.assertTrue(result.errors, "unsafe input was accepted")
        self.assertNotIn(os.path.normcase(str(forbidden)), opened)
        return result

    def test_absolute_drive_unc_and_device_links_are_refused_without_reads(self) -> None:
        outside = self.outside_fixture("fixture.md", "# OWNED ONLY\n")
        targets = [outside.as_posix(), "C:/owned-fake-protected/fixture.md",
                   "C:fixture.md", "//owned-fake-host/share/fixture.md",
                   "\\\\owned-fake-host\\share\\fixture.md",
                   "\\\\?\\C:\\owned-fake-protected\\fixture.md",
                   "/owned-fake-protected/fixture.md", "file:///owned-fake/fixture.md"]
        module = load_checker()
        for target in targets:
            with self.subTest(target=target):
                self.write("README.md", f"[unsafe]({target}#owned-only)\n")
                result = self.checked_without_opening(
                    module, outside,
                    lambda result: module.check_links(str(self.root), "README.md", result))
                self.assertEqual(result.checked_anchors, 0)

    def test_protected_link_components_are_refused_before_stat_or_read(self) -> None:
        module = load_checker()
        for namespace in (".codex", ".codex-arch", "private", "auth", "skills",
                          "Fractal-data", ".git", "credentials"):
            with self.subTest(namespace=namespace):
                target = self.root / namespace / "owned-only.md"
                self.write(f"{namespace}/owned-only.md", "# OWNED ONLY\n")
                self.write("README.md", f"[unsafe]({namespace}/owned-only.md#owned-only)\n")
                original = module.os.lstat

                def inspected(path, *args, **kwargs):
                    self.assertFalse(Path(path).is_relative_to(self.root / namespace),
                                     "protected namespace reached metadata inspection")
                    return original(path, *args, **kwargs)

                with mock.patch.object(module.os, "lstat", inspected):
                    result = self.checked_without_opening(
                        module, target,
                        lambda result: module.check_links(str(self.root), "README.md", result))
                self.assertTrue(any("protected" in error for error in result.errors))

    def test_anchor_hardlink_to_owned_outside_is_rejected_before_read(self) -> None:
        outside = self.outside_fixture("fixture.md", "# OWNED ONLY\n")
        alias = self.root / "alias.md"
        os.link(outside, alias)
        self.write("README.md", "[unsafe](alias.md#owned-only)\n")
        module = load_checker()
        result = self.checked_without_opening(
            module, alias,
            lambda result: module.check_links(str(self.root), "README.md", result))
        self.assertTrue(any("hardlinked" in error for error in result.errors))

    def test_explicit_hash_manifest_hardlink_is_rejected_before_read(self) -> None:
        outside = self.outside_fixture("manifest.txt", "a" * 64 + " 10 missing.txt\n")
        alias = self.root / "manifest.txt"
        os.link(outside, alias)
        module = load_checker()
        result = self.checked_without_opening(
            module, alias,
            lambda result: module.check_hashes(str(self.root), result, ["manifest.txt"]))
        self.assertEqual(result.checked_hashes, 0)

    def test_protected_and_absolute_hash_inputs_are_rejected_without_read(self) -> None:
        outside = self.outside_fixture("manifest.txt", "a" * 64 + " 10 missing.txt\n")
        self.write("auth/manifest.txt", "a" * 64 + " 10 missing.txt\n")
        module = load_checker()
        for target in (str(outside), "auth/manifest.txt", "C:manifest.txt",
                       "//owned-fake-host/manifest.txt", "../manifest.txt"):
            with self.subTest(target=target):
                result = self.checked_without_opening(
                    module, self.root / "auth/manifest.txt",
                    lambda result: module.check_hashes(str(self.root), result, [target]))
                self.assertEqual(result.checked_hashes, 0)

    def test_document_sources_task_and_entry_routes_share_the_read_guard(self) -> None:
        module = load_checker()
        actions = {
            "NEXT.md": lambda result: module.check_active_task(str(self.root), result),
            "tasks/active.md": lambda result: module.check_active_task(str(self.root), result),
            "AGENTS.md": lambda result: module.check_entry_routes(str(self.root), result),
            "window/README.md": lambda result: module.check_module_readmes(str(self.root), result),
            "tools/README.md": lambda result: module.check_links(str(self.root), "tools/README.md", result),
        }
        for rel, action in actions.items():
            with self.subTest(rel=rel):
                path = self.root / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                original = path.read_bytes() if path.exists() else None
                outside = self.outside_fixture("owned-only.md", "# OWNED ONLY\n")
                if path.exists():
                    path.unlink()
                os.link(outside, path)
                try:
                    result = self.checked_without_opening(module, path, action)
                    self.assertTrue(any("hardlinked" in error for error in result.errors))
                finally:
                    path.unlink()
                    if original is not None:
                        path.write_bytes(original)

    def test_directory_cannot_be_read_as_a_document_or_hash_manifest(self) -> None:
        module = load_checker()
        directory = self.root / "directory.md"
        directory.mkdir()
        self.write("README.md", "[unsafe](directory.md#heading)\n")
        for action in (
            lambda result: module.check_links(str(self.root), "README.md", result),
            lambda result: module.check_hashes(str(self.root), result, ["directory.md"]),
        ):
            result = self.checked_without_opening(module, directory, action)
            self.assertTrue(any("regular file" in error for error in result.errors))

    def test_parent_relative_local_links_and_external_history_remain_supported(self) -> None:
        self.append("method/sol.md", "\n[parent](../PRODUCT.md#product)\n"
                    "[dir](..)\n[external](https://example.invalid/auth/never-fetched.md#x)\n")
        self.write("..notes.md", "# LOCAL NOTES\n")
        self.append("README.md", "\n[dot prefix](..notes.md#local-notes)\n")
        self.assert_clean()

    def test_manifest_records_remain_syntax_only_without_target_access(self) -> None:
        outside = self.outside_fixture("owned-only.md", "# OWNED ONLY\n")
        self.write("manifest.txt", "a" * 64 + f" 10 {outside.as_posix()}\n")
        module = load_checker()
        original_stat = module.os.lstat

        def inspected(path, *args, **kwargs):
            self.assertNotEqual(os.path.normcase(os.fspath(path)),
                                os.path.normcase(str(outside)))
            return original_stat(path, *args, **kwargs)

        with mock.patch.object(module.os, "lstat", inspected):
            result = module.Result()
            module.check_hashes(str(self.root), result, ["manifest.txt"])
        self.assertEqual(result.errors, [])
        self.assertEqual(result.checked_hashes, 1)

    def test_protected_root_is_rejected_before_metadata_or_content_access(self) -> None:
        module = load_checker()
        protected = self.root / "auth"
        self.write("auth/README.md", "# OWNED ONLY\n")
        with mock.patch.object(module.os, "lstat",
                               side_effect=AssertionError("protected root was inspected")):
            with self.assertRaisesRegex(module.SourceBoundaryError, "protected"):
                module.Sources(str(protected))

    def test_real_descriptor_is_verified_before_any_content_read(self) -> None:
        module = load_checker()
        outside = self.outside_fixture("owned-only.md", "# OWNED ONLY\n")
        source = self.root / "README.md"
        original_open = module.os.open

        def switched(path, flags, *args, **kwargs):
            if os.path.normcase(os.fspath(path)) == os.path.normcase(str(source)):
                return original_open(outside, flags, *args, **kwargs)
            return original_open(path, flags, *args, **kwargs)

        with mock.patch.object(module.os, "open", switched), mock.patch.object(
                module.os, "read", side_effect=AssertionError("unverified descriptor was read")):
            result = module.Result()
            module.check_links(str(self.root), "README.md", result)
        self.assertTrue(any("path_changed" in error for error in result.errors))

    def test_validated_file_identity_is_bound_before_content_reader(self) -> None:
        module = load_checker()
        source = self.root / "README.md"
        outside = self.outside_fixture("owned-only.md", "# OWNED ONLY\n")
        original = module._file_guard.read_regular_bytes

        def changed(path, limit, expected=None):
            # A directory replacement between chain validation and the reader
            # would change this same path's lstat identity in exactly this way.
            with mock.patch.object(module._file_guard.os, "lstat", return_value=outside.stat()):
                return original(path, limit, expected=expected)

        with mock.patch.object(module._file_guard, "read_regular_bytes", changed), mock.patch.object(
                module.os, "read", side_effect=AssertionError("replaced path contents were read")):
            result = module.Result()
            module.check_links(str(self.root), "README.md", result)
        self.assertTrue(any("path_changed" in error for error in result.errors))

    @unittest.skipUnless(os.name == "nt", "junction fixture is Windows-specific")
    def test_junction_sources_targets_modules_and_root_are_refused(self) -> None:
        module = load_checker()
        outside = self.outside_fixture("owned-only.md", "# OWNED ONLY\n")
        (outside.parent / "manifest.txt").write_text("a" * 64 + " 10 missing.txt\n", encoding="utf-8")
        (outside.parent / "README.md").write_text("# OWNED ONLY\n", encoding="utf-8")
        link = self.root / "alias"
        made = subprocess.run(["cmd", "/c", "mklink", "/J", str(link), str(outside.parent)],
                              capture_output=True, check=False)
        self.assertEqual(made.returncode, 0, "owned junction fixture could not be created")
        self.addCleanup(lambda: os.rmdir(link) if os.path.lexists(link) else None)
        self.write("README.md", "[unsafe](alias/owned-only.md#owned-only)\n")
        for action, forbidden in (
            (lambda result: module.check_links(str(self.root), "README.md", result), link / "owned-only.md"),
            (lambda result: module.check_links(str(self.root), "alias/README.md", result), link / "README.md"),
            (lambda result: module.check_hashes(str(self.root), result, ["alias/manifest.txt"]), link / "manifest.txt"),
        ):
            result = self.checked_without_opening(module, forbidden, action)
            self.assertTrue(any("reparse" in error for error in result.errors))
        (outside.parent / "nested").mkdir()
        (outside.parent / "nested/README.md").write_text("# OWNED ONLY\n", encoding="utf-8")
        for root in (link, link / "nested"):
            with self.subTest(root=str(root)):
                root_result = self.run_check(("--root", str(root)))
                self.assertEqual(root_result.returncode, 2)
                self.assertIn("reparse", root_result.stdout)

    @unittest.skipUnless(os.name == "nt", "junction fixture is Windows-specific")
    def test_in_root_module_junction_is_not_followed(self) -> None:
        target = self.root / "owned-target"
        target.mkdir()
        (target / "README.md").write_text("# OWNED ONLY\n", encoding="utf-8")
        link = self.root / "mem"
        made = subprocess.run(["cmd", "/c", "mklink", "/J", str(link), str(target)],
                              capture_output=True, check=False)
        self.assertEqual(made.returncode, 0, "owned junction fixture could not be created")
        self.addCleanup(lambda: os.rmdir(link) if os.path.lexists(link) else None)
        self.assert_violation("reparse point")


if __name__ == "__main__":
    unittest.main()
