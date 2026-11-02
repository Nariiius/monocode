"""Offline migration regression tests; never read personal Monocode data."""
import importlib.util
from pathlib import Path
import sqlite3
import tempfile
import unittest

spec = importlib.util.spec_from_file_location(
    "migration", Path(__file__).with_name("migrate-custom-data.py")
)
migration = importlib.util.module_from_spec(spec)
spec.loader.exec_module(migration)


class MigrationTests(unittest.TestCase):
    def test_wal_snapshot_and_merge_keep_sources_unchanged_and_refuse_collisions(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source, target, workbench = (root / name for name in ("source.db", "target.db", "workbench.db"))
            connection = sqlite3.connect(source)
            self.addCleanup(connection.close)
            connection.executescript('PRAGMA journal_mode=WAL; CREATE TABLE sessions(id TEXT PRIMARY KEY,title TEXT); INSERT INTO sessions VALUES ("a","committed WAL");')
            migration.backup_database(source, target)
            with sqlite3.connect(workbench) as db:
                db.executescript('CREATE TABLE sessions(id TEXT PRIMARY KEY,title TEXT); INSERT INTO sessions VALUES ("b","custom chat");')
            self.assertEqual(migration.merge_workbench(workbench, target), 1)
            self.assertEqual(migration.merge_workbench(workbench, target), 0)
            with sqlite3.connect(workbench) as db:
                db.execute('UPDATE sessions SET title="changed"')
            with self.assertRaises(RuntimeError):
                migration.merge_workbench(workbench, target)
            with sqlite3.connect(target) as db:
                self.assertEqual(db.execute('SELECT * FROM sessions ORDER BY id').fetchall(), [("a", "committed WAL"), ("b", "custom chat")])
            self.assertEqual(connection.execute('SELECT count(*) FROM sessions').fetchone()[0], 1)
            with self.assertRaises(FileExistsError):
                migration.backup_database(source, target)

    def test_directory_copy_preserves_links_and_executables_but_not_locks_or_open_wal(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source, target = root / "source", root / "target"
            source.mkdir()
            (source / "config.json").write_text('{"fixture":true}')
            (source / "program").write_text("fixture")
            (source / "program").chmod(0o755)
            (source / "auth.lock").touch()
            (source / "link").symlink_to("config.json")
            connection = sqlite3.connect(source / "live.db")
            self.addCleanup(connection.close)
            connection.executescript("PRAGMA journal_mode=WAL; CREATE TABLE data(value); INSERT INTO data VALUES (1);")
            report = dict(files_copied=0, sqlite_snapshots=0, transient_files_skipped=0, symlinks_preserved=0)
            migration.copy_tree(source, target, report)
            self.assertTrue((target / "link").is_symlink())
            self.assertFalse((target / "auth.lock").exists())
            self.assertFalse((target / "live.db-wal").exists())
            self.assertEqual((target / "config.json").stat().st_mode & 0o777, 0o600)
            self.assertEqual((target / "program").stat().st_mode & 0o777, 0o700)
            with sqlite3.connect(target / "live.db") as db:
                self.assertEqual(db.execute("SELECT value FROM data").fetchone()[0], 1)


if __name__ == "__main__":
    unittest.main()
