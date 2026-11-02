#!/usr/bin/env python3
"""Copy installed Monocode into a NEW custom data directory; never modify source.

Uses SQLite online backups (including committed WAL data) rather than raw DB
copies. The companion core helper exports webview preferences and transfers the
mobile identity through the OS keyring without printing credentials.
"""
import argparse
import datetime
import json
import os
from pathlib import Path
import shutil
import sqlite3
import stat
import subprocess


def readonly(path):
    connection = sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)
    connection.execute("PRAGMA busy_timeout=5000")
    return connection


def backup_database(source, target):
    if target.exists():
        raise FileExistsError(target)
    target.touch(mode=0o600, exist_ok=False)
    source_db = readonly(source)
    target_db = sqlite3.connect(target)
    try:
        source_db.backup(target_db, pages=256, sleep=0.05)
        if target_db.execute("PRAGMA quick_check").fetchone()[0] != "ok":
            raise RuntimeError("SQLite backup failed integrity check")
    finally:
        source_db.close()
        target_db.close()


def is_database(path):
    with path.open("rb") as handle:
        return handle.read(16) == b"SQLite format 3\x00"


def copy_tree(source, target, report):
    target.mkdir(mode=0o700, exist_ok=True)
    for path in sorted(source.iterdir()):
        name = path.name
        if name.endswith(("-wal", "-shm", "-journal", ".lock")) or name == "LOCK":
            report["transient_files_skipped"] += 1
            continue
        out = target / name
        info = path.lstat()
        if stat.S_ISLNK(info.st_mode):
            out.symlink_to(os.readlink(path))
            report["symlinks_preserved"] += 1
        elif stat.S_ISDIR(info.st_mode):
            copy_tree(path, out, report)
        elif stat.S_ISREG(info.st_mode):
            if is_database(path):
                backup_database(path, out)
                report["sqlite_snapshots"] += 1
            else:
                # Do not use copy2: private directories, data and credentials
                # should not inherit permissive source modes.
                with path.open("rb") as src, out.open("xb") as dst:
                    shutil.copyfileobj(src, dst)
                out.chmod(0o700 if info.st_mode & 0o111 else 0o600)
                report["files_copied"] += 1
        else:
            report["transient_files_skipped"] += 1


def merge_workbench(source, target):
    """Keep custom chats and their stable IDs; refuse ambiguous collisions."""
    original = readonly(source)
    destination = sqlite3.connect(target)
    try:
        source_columns = [row[1] for row in original.execute("PRAGMA table_info(sessions)")]
        target_columns = {row[1] for row in destination.execute("PRAGMA table_info(sessions)")}
        if not set(source_columns) <= target_columns:
            raise RuntimeError("Workbench session schema has unsupported columns")
        names = ",".join('"' + name.replace('"', '""') + '"' for name in source_columns)
        id_column = source_columns.index("id")
        count = 0
        with destination:
            for row in original.execute("SELECT " + names + " FROM sessions"):
                existing = destination.execute(
                    "SELECT " + names + " FROM sessions WHERE id=?", (row[id_column],)
                ).fetchone()
                if existing is not None:
                    if existing != row:
                        raise RuntimeError("Conversation ID collision; both originals remain untouched")
                    continue
                destination.execute(
                    "INSERT INTO sessions (" + names + ") VALUES (" + ",".join("?" for _ in row) + ")",
                    row,
                )
                count += 1
        return count
    finally:
        original.close()
        destination.close()


def migrate(source, workbench, destination, helper):
    source, workbench, destination = (p.expanduser().resolve() for p in (source, workbench, destination))
    for existing in (source, workbench):
        if not (existing / "monocode.db").is_file():
            raise ValueError("Missing source database: " + str(existing))
        if destination == existing or existing in destination.parents or destination in existing.parents:
            raise ValueError("Source and destination must be separate directories")
    if destination.exists():
        raise FileExistsError("Destination already exists; refusing to overwrite: " + str(destination))
    helper = helper.resolve(strict=True)
    # No destructive operations or automatic cleanup on failure. The marker and
    # report explain incomplete migrations; originals remain independently usable.
    destination.mkdir(mode=0o700, parents=True)
    marker = destination / "MIGRATION-INCOMPLETE"
    marker.write_text("Do not launch this data directory until migration completes.\n")
    backups = destination / "migration-backups"
    backups.mkdir(mode=0o700)
    report = dict(version=1, created=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                  files_copied=0, sqlite_snapshots=0, transient_files_skipped=0, symlinks_preserved=0)
    backup_database(source / "monocode.db", backups / "installed-monocode.db")
    backup_database(workbench / "monocode.db", backups / "workbench-monocode.db")
    copy_tree(source, destination, report)
    report["workbench_chats_added"] = merge_workbench(backups / "workbench-monocode.db", destination / "monocode.db")
    for name in ("monocode.db.gpui.sqlite3", "session-search.sqlite3"):
        path = workbench / name
        if path.exists():
            if (destination / name).exists():
                raise RuntimeError("Native metadata exists in both stores; explicit reconciliation required")
            backup_database(path, destination / name)
    subprocess.run([str(helper), "preferences", str(source), str(destination)], check=True)
    subprocess.run([str(helper), "mobile-keychain", str(source), str(destination)], check=True)
    subprocess.run([str(helper), "verify", str(source), str(destination)], check=True)
    report["complete"] = True
    (destination / "migration-report.json").write_text(json.dumps(report, indent=2) + "\n")
    marker.unlink()
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", required=True, type=Path)
    parser.add_argument("--workbench", required=True, type=Path)
    parser.add_argument("--destination", required=True, type=Path)
    parser.add_argument("--helper", required=True, type=Path)
    args = parser.parse_args()
    migrate(args.source, args.workbench, args.destination, args.helper)
