#!/usr/bin/env python3
"""Offline unit and integration tests for prepare-preview-build.py."""

import importlib.util
import json
import os
import plistlib
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "prepare_preview", Path(__file__).with_name("prepare-preview-build.py")
)
prep = importlib.util.module_from_spec(spec)
spec.loader.exec_module(prep)

SCHEMA_SQL = """
PRAGMA journal_mode=WAL;
CREATE TABLE IF NOT EXISTS sessions (
  id TEXT PRIMARY KEY,
  cwd TEXT NOT NULL,
  harness TEXT NOT NULL,
  model TEXT NOT NULL,
  model_settings TEXT NOT NULL DEFAULT '{}',
  runtime_mode TEXT NOT NULL,
  title TEXT NOT NULL,
  blocks_json TEXT NOT NULL DEFAULT '[]',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
"""


def init_main_profile(path):
    path.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(path / "monocode.db")
    try:
        conn.executescript(SCHEMA_SQL)
        conn.execute(
            "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, created_at, updated_at) "
            "VALUES ('s1', '/proj', 'codex', 'gpt-4', 'default', 'Init Chat', 1, 1)"
        )
        conn.commit()
        # Perform a read or keep WAL files open to represent realistic live state
        conn.execute("SELECT count(*) FROM sessions").fetchone()
    finally:
        # Keep WAL in place by not checkpointing/truncating
        conn.close()
    # Open and close readonly connection so initial wal/shm exist
    ro = sqlite3.connect((path / "monocode.db").resolve().as_uri() + "?mode=ro", uri=True)
    ro.execute("SELECT count(*) FROM sessions").fetchone()
    ro.close()


def create_fake_helper(script_path, fail_mode=None):
    script_path.parent.mkdir(parents=True, exist_ok=True)
    body = [
        "#!/usr/bin/env python3",
        "import sys",
        "from pathlib import Path",
        "mode = sys.argv[1]",
        "source = Path(sys.argv[2])",
        "dest = Path(sys.argv[3])",
        f"fail_mode = {repr(fail_mode)}",
        "if mode == fail_mode:",
        "    sys.stderr.write(f'Intentional failure in {mode}\\n')",
        "    sys.exit(1)",
        "log_path = dest.parent / 'helper.log'",
        "with log_path.open('a') as f:",
        "    f.write(f'{mode}:{source.name}:{dest.name}\\n')",
        "sys.stdout.write(f'OK {mode}\\n')",
    ]
    script_path.write_text("\n".join(body) + "\n")
    script_path.chmod(0o755)


class PreparePreviewBuildTests(unittest.TestCase):

    def test_updates_retain_the_installed_profile_without_copying_or_resetting_it(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            support = root / "support"
            name = "Monocode Preview signed-in"
            init_main_profile(support / name)
            bundle = root / "Monocode Preview.app"
            info = bundle / "Contents/Info.plist"
            info.parent.mkdir(parents=True)
            info.write_bytes(plistlib.dumps({"MonocodeDevelopmentDirectory": name}))
            before = (support / name / "monocode.db").read_bytes()
            for _ in range(2):
                self.assertEqual(prep.installed_profile(support, bundle), name)
            self.assertEqual((support / name / "monocode.db").read_bytes(), before)
            self.assertEqual(list(support.iterdir()), [support / name])
            (support / name / "MIGRATION-INCOMPLETE").touch()
            with self.assertRaisesRegex(RuntimeError, "refusing to reset"):
                prep.installed_profile(support, bundle)

    def test_profile_reuse_rejects_main_and_path_traversal(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            bundle = root / "Preview.app"
            info = bundle / "Contents/Info.plist"
            info.parent.mkdir(parents=True)
            for name in ["Monocode Development", "../Monocode Preview", "Monocode Preview/other"]:
                info.write_bytes(plistlib.dumps({"MonocodeDevelopmentDirectory": name}))
                with self.assertRaises(ValueError):
                    prep.installed_profile(root, bundle)

    def test_fresh_destination_per_build_and_fake_helper_invocations(self):
        """Prepare generates a unique fresh destination per build and invokes helper in both modes."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            support = root / "Application Support"
            support.mkdir(parents=True)
            source = support / "Monocode Development"
            init_main_profile(source)

            helper = root / "bin" / "helper.py"
            create_fake_helper(helper)

            # Build 1
            name1 = prep.prepare(source, None, support, helper, "test-build-1")
            dest1 = support / name1
            self.assertTrue(dest1.is_dir())
            self.assertFalse((dest1 / "MIGRATION-INCOMPLETE").exists())
            self.assertTrue((dest1 / "monocode.db").is_file())

            # Build 2
            name2 = prep.prepare(source, None, support, helper, "test-build-2")
            dest2 = support / name2
            self.assertTrue(dest2.is_dir())
            self.assertNotEqual(name1, name2)

            # Verify helper was called with preview-keychain then verify for both builds
            log_entries = (support / "helper.log").read_text().strip().splitlines()
            self.assertEqual(
                log_entries,
                [
                    f"preview-keychain:{source.name}:{name1}",
                    f"verify:{source.name}:{name1}",
                    f"preview-keychain:{source.name}:{name2}",
                    f"verify:{source.name}:{name2}",
                ]
            )

    def test_incomplete_marker_remains_on_helper_failure_and_registry_not_written(self):
        """If helper fails in preview-keychain or verify, MIGRATION-INCOMPLETE remains and registry is not updated."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            support = root / "Application Support"
            support.mkdir(parents=True)
            source = support / "Monocode Development"
            init_main_profile(source)

            registry = support / "Monocode Preview Builds" / "latest.json"

            # Fail in verify mode
            helper_fail_verify = root / "bin" / "helper_fail_verify.py"
            create_fake_helper(helper_fail_verify, fail_mode="verify")

            with self.assertRaises(RuntimeError) as ctx:
                prep.prepare(source, None, support, helper_fail_verify, "failing-build")
            self.assertIn("verify", str(ctx.exception))

            # Registry must NOT exist
            self.assertFalse(registry.exists())

            # Find destination directory
            preview_dirs = [d for d in support.iterdir() if d.name.startswith("Monocode Preview failing-build")]
            self.assertEqual(len(preview_dirs), 1)
            failed_dest = preview_dirs[0]
            # MIGRATION-INCOMPLETE must remain intact
            marker = failed_dest / "MIGRATION-INCOMPLETE"
            self.assertTrue(marker.is_file())
            self.assertIn("Finalizing Preview credentials", marker.read_text())

    def test_source_remains_unchanged(self):
        """Source profile is untouched during prepare(...)."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            support = root / "Application Support"
            support.mkdir(parents=True)
            source = support / "Monocode Development"
            init_main_profile(source)

            helper = root / "bin" / "helper.py"
            create_fake_helper(helper)

            src_before = {p.name: p.stat().st_size for p in source.iterdir()}

            name = prep.prepare(source, None, support, helper, "clean-source-check")
            dest = support / name
            self.assertTrue(dest.is_dir())

            src_after = {p.name: p.stat().st_size for p in source.iterdir()}
            self.assertEqual(src_before, src_after)

    def test_latest_registry_updated_only_on_success(self):
        """Registry 'latest.json' is updated with metadata on success only."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            support = root / "Application Support"
            support.mkdir(parents=True)
            source = support / "Monocode Development"
            init_main_profile(source)

            helper = root / "bin" / "helper.py"
            create_fake_helper(helper)

            prior_dir = support / "Monocode Preview Prior"
            init_main_profile(prior_dir)

            registry_file = support / "Monocode Preview Builds" / "latest.json"
            self.assertFalse(registry_file.exists())

            name = prep.prepare(source, prior_dir, support, helper, "success-build")
            self.assertTrue(registry_file.is_file())
            self.assertEqual(registry_file.stat().st_mode & 0o777, 0o600)

            registry_data = json.loads(registry_file.read_text())
            self.assertEqual(registry_data["directory"], name)
            self.assertEqual(registry_data["source"], str(source.resolve()))
            self.assertEqual(registry_data["previous_preview"], str(prior_dir.resolve()))
            self.assertEqual(registry_data["build"], "success-build")

    def test_source_migration_incomplete_rejected(self):
        """Prepare aborts immediately if source has MIGRATION-INCOMPLETE."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            support = root / "Application Support"
            support.mkdir(parents=True)
            source = support / "Monocode Development"
            init_main_profile(source)
            (source / "MIGRATION-INCOMPLETE").write_text("Interrupted main migration\n")

            helper = root / "bin" / "helper.py"
            create_fake_helper(helper)

            with self.assertRaises(RuntimeError) as ctx:
                prep.prepare(source, None, support, helper, "should-fail")
            self.assertIn("Main profile migration is incomplete", str(ctx.exception))

    def test_running_preview_path_detection_mock(self):
        """Test running_preview discovers active preview directory from simulated ps and lsof output."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            support = root / "Application Support"
            support.mkdir(parents=True)

            active_preview = support / "Monocode Preview Active"
            active_preview.mkdir()
            (active_preview / "monocode.db").touch()
            (active_preview / "monocode.db-shm").touch()

            # Mock subprocess.run for ps and lsof
            def fake_subprocess_run(cmd, *args, **kwargs):
                class Completed:
                    def __init__(self, stdout, returncode=0):
                        self.stdout = stdout
                        self.returncode = returncode
                if cmd[0] == "ps":
                    # Output pid and process comm
                    return Completed(" 12345 /Applications/Monocode Preview.app/Contents/MacOS/monocode-gpui\n 99999 /usr/bin/python3\n")
                elif cmd[0] == "lsof":
                    # Output txt file descriptors with shm path
                    shm_line = f"n{str(active_preview)}/monocode.db-shm\n"
                    return Completed(f"p12345\n{shm_line}")
                raise AssertionError(f"Unexpected command: {cmd}")

            with patch("subprocess.run", side_effect=fake_subprocess_run):
                found = prep.running_preview(support)
                self.assertEqual(found, active_preview)

    def test_running_preview_returns_none_when_no_process(self):
        """running_preview returns None when no preview process is running."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            support = root / "Application Support"
            support.mkdir(parents=True)

            def fake_subprocess_run(cmd, *args, **kwargs):
                class Completed:
                    def __init__(self, stdout, returncode=0):
                        self.stdout = stdout
                        self.returncode = returncode
                if cmd[0] == "ps":
                    return Completed(" 99999 /usr/bin/python3\n")
                raise AssertionError(f"Unexpected command: {cmd}")

            with patch("subprocess.run", side_effect=fake_subprocess_run):
                found = prep.running_preview(support)
                self.assertIsNone(found)


if __name__ == "__main__":
    unittest.main()
