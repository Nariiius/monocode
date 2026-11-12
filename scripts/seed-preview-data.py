#!/usr/bin/env python3
"""Build an isolated Monocode Preview data directory from main data and prior Preview work.

Copies installed main Monocode configuration, provider settings/accounts, chats,
projects, appearance, and files into a fresh isolated preview snapshot. Merges
prior preview-only work (chats, sidecar metadata, attachments) without losing
preview work or mutating any source directory. Colliding chat IDs are preserved
with a new UUID for the prior preview version without silent overwrite.
"""

import argparse
import datetime
from contextlib import closing
import json
import hashlib
import re
import os
from pathlib import Path
import shutil
import sqlite3
import stat
import uuid


def readonly(path):
    connection = sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)
    connection.execute("PRAGMA busy_timeout=5000")
    return connection


def is_database(path):
    try:
        with path.open("rb") as handle:
            return handle.read(16) == b"SQLite format 3\x00"
    except (OSError, IOError):
        return False


def backup_database(source, target):
    if target.exists():
        raise FileExistsError(f"Target database already exists: {target}")
    target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    target.touch(mode=0o600, exist_ok=False)
    source_db = readonly(source)
    target_db = sqlite3.connect(target)
    try:
        source_db.backup(target_db, pages=256, sleep=0.05)
        res = target_db.execute("PRAGMA quick_check").fetchone()
        if not res or res[0] != "ok":
            raise RuntimeError("SQLite backup failed integrity check")
    finally:
        source_db.close()
        target_db.close()
    target.chmod(0o600)


def copy_tree(source, target, report, skip_names=None):
    if skip_names is None:
        skip_names = set()
    target.mkdir(mode=0o700, exist_ok=True)
    for path in sorted(source.iterdir()):
        name = path.name
        # Runtime capabilities belong only to the process/profile that issued
        # them. A Preview must obtain its own explicit automation grant.
        if (name == "agent-access.json" and ("browser" in path.parts or "computer-use" in path.parts)) or (
            name.startswith("client-") and name.endswith(".token") and "computer-use" in path.parts
        ):
            report["transient_files_skipped"] += 1
            continue
        # An isolated Chromium extension engine must start its own process and
        # DevTools transport. Never inherit a live source browser's rendezvous
        # files or singleton sockets, including dangling symlinks.
        if "browser" in path.parts and name in (
            "DevToolsActivePort", "SingletonLock", "SingletonSocket", "SingletonCookie"
        ):
            report["transient_files_skipped"] += 1
            continue
        if name == "usage-history.sqlite-checkpoints.json" or name in skip_names:
            report["transient_files_skipped"] += 1
            continue
        if name.endswith(("-wal", "-shm", "-journal", ".lock")) or name == "LOCK":
            report["transient_files_skipped"] += 1
            continue
        # Skip search caches, usage caches, disposable migration backups
        if name in ("session-search.sqlite3", "session-search.sqlite3-wal", "session-search.sqlite3-shm",
                    "migration-backups", "Cache", "CachedData", "GPUCache", "logs"):
            report["transient_files_skipped"] += 1
            continue

        out = target / name
        info = path.lstat()
        if stat.S_ISLNK(info.st_mode):
            out.symlink_to(os.readlink(path))
            report["symlinks_preserved"] += 1
        elif stat.S_ISDIR(info.st_mode):
            copy_tree(path, out, report, skip_names)
        elif stat.S_ISREG(info.st_mode):
            if is_database(path):
                backup_database(path, out)
                report["sqlite_snapshots"] += 1
            else:
                with path.open("rb") as src, out.open("xb") as dst:
                    shutil.copyfileobj(src, dst)
                out.chmod(0o700 if info.st_mode & 0o111 else 0o600)
                report["files_copied"] += 1
        else:
            report["transient_files_skipped"] += 1


def rewrite_paths(value, before, after, key=""):
    """Rewrite structured paths (including encoded JSON), preserving human text."""
    if isinstance(value, dict):
        return {k: rewrite_paths(v, before, after, k) for k, v in value.items()}
    if isinstance(value, list):
        return [rewrite_paths(v, before, after, key) for v in value]
    if not isinstance(value, str):
        return value
    if key in {"text", "body", "content", "prompt", "brief", "objective", "fork_context", "input", "output"}:
        return value
    if value == before or value.startswith(before + "/"):
        return after + value[len(before):]
    try:
        parsed = json.loads(value)
    except (ValueError, TypeError):
        return value
    if isinstance(parsed, (dict, list)):
        changed = rewrite_paths(parsed, before, after)
        return json.dumps(changed, ensure_ascii=False) if changed != parsed else value
    return value


def rebase_app_paths(destination, source):
    """Rebase app-owned references, preserving human chat/note text."""
    before, after = str(source.resolve()), str(destination.resolve())
    rewrite = lambda value: rewrite_paths(value, before, after)
    for filename in ("monocode.db", "monocode.db.gpui.sqlite3"):
        path = destination / filename
        if not path.is_file():
            continue
        connection = sqlite3.connect(path)
        try:
            with connection:
                for table in ("sessions", "mono_blocks", "settings", "workspace_snapshot"):
                    columns = list(connection.execute(f'PRAGMA table_info("{table}")'))
                    json_cols = [row[1] for row in columns if row[1] in ("blocks_json", "queued_messages_json", "block_json", "value", "snapshot_json", "model_settings")]
                    for column in json_cols:
                        for row_id, value in connection.execute(f'SELECT rowid,"{column}" FROM "{table}"').fetchall():
                            if not isinstance(value, str):
                                continue
                            new = rewrite(value)
                            if new != value:
                                connection.execute(f'UPDATE "{table}" SET "{column}"=? WHERE rowid=?', (new, row_id))
        finally:
            connection.close()
    for filename in ("desktop-preferences.snapshot.json", "monocode.db.gpui.json"):
        path = destination / filename
        if path.is_file():
            parsed = json.loads(path.read_text())
            path.write_text(json.dumps(rewrite(parsed), ensure_ascii=False) + "\n")


def pause_mono_schedules(destination):
    """Pause cloned schedulers, retaining identities, definitions and run history."""
    desktop_ids = set()
    snapshot = destination / "desktop-preferences.snapshot.json"
    if snapshot.is_file():
        values = json.loads(snapshot.read_text()).get("values", {})
        roster = json.loads(values.get("monocode:mono-roster", "[]"))
        desktop_ids = {m["id"] for m in roster if isinstance(m, dict) and isinstance(m.get("id"), str)}
    # Desktop reconciliation imports identity fields only. A native entry with
    # heartbeatMinutes=0 prevents a desktop-only Mono acquiring the default timer.
    legacy_path = destination / "monocode.db.gpui.json"
    legacy = json.loads(legacy_path.read_text()) if legacy_path.is_file() else {}
    for filename, table in (("monocode.db", "native_settings"),
                            ("monocode.db.gpui.sqlite3", "settings")):
        path = destination / filename
        if not path.is_file() and not ((desktop_ids or "mono-roster" in legacy) and table == "settings"):
            continue
        with closing(sqlite3.connect(path)) as connection, connection:
            if table == "settings":
                connection.execute("CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
                if connection.execute("PRAGMA user_version").fetchone()[0] == 0:
                    # Mirror the app's one-time legacy import, including every
                    # unrelated key, before marking this sidecar initialized.
                    connection.executemany("INSERT OR IGNORE INTO settings (key,value) VALUES (?,?)", legacy.items())
                    connection.execute("PRAGMA user_version=1")
            tables = {r[0] for r in connection.execute("SELECT name FROM sqlite_master WHERE type='table'")}
            if table not in tables:
                continue
            row = connection.execute(f"SELECT value FROM {table} WHERE key='mono-roster'").fetchone()
            roster = json.loads(row[0]) if row else {"monos": []}
            if not isinstance(roster, dict) or not isinstance(roster.get("monos", []), list):
                raise ValueError("Cannot pause malformed Preview Mono roster")
            monos = roster.setdefault("monos", [])
            # A baseline without a local identity represents a deliberate native
            # deletion. Do not resurrect it merely to disable its timer.
            deleted = {m.get("id") for m in (roster.get("desktop_source") or []) if isinstance(m, dict)} - {m.get("id") for m in monos if isinstance(m, dict)}
            if table == "settings":
                present = {m.get("id") for m in monos if isinstance(m, dict)}
                monos.extend({"id": identity} for identity in sorted(desktop_ids - present - deleted))
            for mono in monos:
                if not isinstance(mono, dict):
                    raise ValueError("Cannot pause malformed Preview Mono identity")
                mono["heartbeatMinutes"] = 0
            if row or monos:
                connection.execute(f"INSERT OR REPLACE INTO {table} (key,value) VALUES ('mono-roster',?)", (json.dumps(roster),))
    root = destination / "monos"
    if root.is_dir():
        for path in root.glob("*/habits.json"):
            if path.is_symlink() or not path.is_file():
                raise ValueError("Cannot pause non-regular Preview habits file")
            habits = json.loads(path.read_text().strip() or "[]")
            if not isinstance(habits, list) or any(not isinstance(h, dict) for h in habits):
                raise ValueError("Cannot pause malformed Preview habits")
            for habit in habits:
                habit["enabled"] = False
                habit["runRequested"] = False
                habit["runningSince"] = None
                habit.pop("runNowRequestedAt", None)
            path.write_text(json.dumps(habits, ensure_ascii=False, indent=2) + "\n")


def session_handle(session):
    return max(1, int.from_bytes(hashlib.sha256(str(session).encode()).digest()[:8], "little") & ((1 << 53) - 1))


def session_fingerprints(directory):
    connection = readonly(directory / "monocode.db")
    try:
        columns = [row[1] for row in connection.execute("PRAGMA table_info(sessions)")]
        id_at = columns.index("id")
        return {str(row[id_at]): fingerprint(row, directory) for row in connection.execute("SELECT * FROM sessions")}
    finally:
        connection.close()


def fingerprint(row, directory):
    normalized = [value.replace(str(directory), "<APP_ROOT>") if isinstance(value, str) else value for value in row]
    return hashlib.sha256(json.dumps(normalized, ensure_ascii=False, default=str).encode()).hexdigest()


def folder_name(session_id):
    """Mirror Monocode's thread folder naming convention."""
    if not session_id:
        return ""
    plain = (
        not session_id.startswith(".")
        and not session_id.startswith("x-")
        and all(c.isalnum() or c in "-_" for c in session_id)
    )
    if plain:
        return session_id
    hex_str = "".join(f"{b:02x}" for b in session_id.encode("utf-8"))
    return f"x-{hex_str}"


def copy_thread_directory(src_threads_root, dst_threads_root, old_id, new_id=None):
    if not src_threads_root.is_dir():
        return
    old_folder = folder_name(old_id)
    new_folder = folder_name(new_id if new_id else old_id)
    src_dir = src_threads_root / old_folder
    if src_dir.is_dir():
        dst_dir = dst_threads_root / new_folder
        dst_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
        # copy files inside src_dir
        for item in src_dir.rglob("*"):
            rel = item.relative_to(src_dir)
            target = dst_dir / rel
            if item.is_dir():
                target.mkdir(mode=0o700, exist_ok=True)
            elif item.is_file():
                target.parent.mkdir(mode=0o700, exist_ok=True)
                if not target.exists():
                    shutil.copy2(item, target)
                    target.chmod(0o600)


def copy_composer_messages(src_root, dst_root, old_id, new_id=None):
    src_dir = src_root / "composer-messages" / str(old_id)
    if src_dir.is_dir():
        dst_dir = dst_root / "composer-messages" / str(new_id if new_id else old_id)
        dst_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
        for item in src_dir.rglob("*"):
            rel = item.relative_to(src_dir)
            target = dst_dir / rel
            if item.is_dir():
                target.mkdir(mode=0o700, exist_ok=True)
            elif item.is_file():
                target.parent.mkdir(mode=0o700, exist_ok=True)
                if not target.exists():
                    shutil.copy2(item, target)
                    target.chmod(0o600)


def merge_preview_chats(destination, preview_source, report):
    """Merge prior Preview-only chats and sidecars into destination.

    Main chats/settings remain authoritative. If a chat ID in preview_source
    differs from destination, create a new local UUID for the preview version,
    preserving provider binding, account, and attachments.
    """
    dest_db_path = destination / "monocode.db"
    prev_db_path = preview_source / "monocode.db"
    if not prev_db_path.is_file() or not dest_db_path.is_file():
        return

    dest_threads = destination / "monocode.db.threads"
    prev_threads = preview_source / "monocode.db.threads"

    prev_conn = readonly(prev_db_path)
    prev_conn.execute("BEGIN")
    previous_report = preview_source / "seed-report.json"
    baselines = json.loads(previous_report.read_text()).get("main_fingerprints", {}) if previous_report.is_file() else {}
    dest_conn = sqlite3.connect(dest_db_path)
    try:
        prev_tables = {r[0] for r in prev_conn.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        dest_tables = {r[0] for r in dest_conn.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        if "sessions" not in prev_tables or "sessions" not in dest_tables:
            return

        prev_cols = [row[1] for row in prev_conn.execute("PRAGMA table_info(sessions)")]
        dest_cols = [row[1] for row in dest_conn.execute("PRAGMA table_info(sessions)")]
        shared_cols = [c for c in prev_cols if c in dest_cols]
        id_idx = shared_cols.index("id")

        col_str = ",".join(f'"{c}"' for c in shared_cols)
        placeholders = ",".join("?" for _ in shared_cols)

        # Related tables keyed by session_id / id
        has_mono_blocks = "mono_blocks" in prev_tables and "mono_blocks" in dest_tables
        has_mono_turns = "mono_turns" in prev_tables and "mono_turns" in dest_tables
        has_mono_transcripts = "mono_transcripts" in prev_tables and "mono_transcripts" in dest_tables
        has_reminders = "session_reminders" in prev_tables and "session_reminders" in dest_tables

        with dest_conn:
            for row in prev_conn.execute(f"SELECT {col_str} FROM sessions"):
                row_id = row[id_idx]
                dest_row = dest_conn.execute(f"SELECT {col_str} FROM sessions WHERE id=?", (row_id,)).fetchone()
                if dest_row is not None and baselines.get(str(row_id)) == fingerprint(row, preview_source):
                    continue  # unchanged prior copy: refresh it from main, not a new fork
                if dest_row is None:
                    # Purely Preview-only chat: copy as-is
                    dest_conn.execute(f"INSERT INTO sessions ({col_str}) VALUES ({placeholders})", row)
                    copy_thread_directory(prev_threads, dest_threads, row_id)
                    copy_composer_messages(preview_source, destination, session_handle(row_id))
                    report["preview_only_chats_merged"] += 1
                    target_id = row_id
                else:
                    if fingerprint(dest_row, destination) == fingerprint(row, preview_source):
                        # Identical session: skip, main already has it
                        continue
                    # Divergent same-ID chat! Do NOT overwrite main.
                    # Preserve preview version under a fresh local chat UUID.
                    new_id = str(uuid.uuid4())
                    row_list = list(row)
                    row_list[id_idx] = new_id

                    # Also update title or prefix if appropriate or preserve title verbatim
                    dest_conn.execute(f"INSERT INTO sessions ({col_str}) VALUES ({placeholders})", row_list)
                    copy_thread_directory(prev_threads, dest_threads, row_id, new_id)
                    copy_composer_messages(preview_source, destination, session_handle(row_id), session_handle(new_id))
                    report["session_id_map"][str(row_id)] = new_id
                    # Attachment references must follow the collision's new thread folder.
                    for column in ("blocks_json", "queued_messages_json"):
                        if column in shared_cols:
                            value = row_list[shared_cols.index(column)]
                            if isinstance(value, str):
                                value = rewrite_paths(value, str(preview_source / "monocode.db.threads" / folder_name(row_id)), str(destination / "monocode.db.threads" / folder_name(new_id)))
                                value = rewrite_paths(value, str(preview_source / "composer-messages" / str(session_handle(row_id))), str(destination / "composer-messages" / str(session_handle(new_id))))
                                dest_conn.execute(f'UPDATE sessions SET "{column}"=? WHERE id=?', (value, new_id))
                    report["chat_collisions_preserved_under_new_uuid"] += 1
                    report["collision_details"].append({
                        "original_id": str(row_id),
                        "assigned_id": new_id
                    })
                    target_id = new_id

                # Copy related records for target_id
                if has_mono_blocks:
                    b_cols = [r[1] for r in prev_conn.execute("PRAGMA table_info(mono_blocks)")]
                    d_b_cols = [r[1] for r in dest_conn.execute("PRAGMA table_info(mono_blocks)")]
                    shared_b = [c for c in b_cols if c in d_b_cols]
                    s_b_str = ",".join(f'"{c}"' for c in shared_b)
                    p_b_str = ",".join("?" for _ in shared_b)
                    sid_b_idx = shared_b.index("session_id")
                    for b_row in prev_conn.execute(f"SELECT {s_b_str} FROM mono_blocks WHERE session_id=?", (row_id,)):
                        b_list = list(b_row)
                        b_list[sid_b_idx] = target_id
                        if target_id != row_id and "block_json" in shared_b:
                            index = shared_b.index("block_json")
                            for old_path, new_path in (
                                (preview_source / "monocode.db.threads" / folder_name(row_id), destination / "monocode.db.threads" / folder_name(target_id)),
                                (preview_source / "composer-messages" / str(session_handle(row_id)), destination / "composer-messages" / str(session_handle(target_id))),
                            ):
                                b_list[index] = rewrite_paths(b_list[index], str(old_path), str(new_path))
                        dest_conn.execute(f"INSERT OR REPLACE INTO mono_blocks ({s_b_str}) VALUES ({p_b_str})", b_list)

                if has_mono_turns:
                    for t_row in prev_conn.execute("SELECT seq FROM mono_turns WHERE session_id=?", (row_id,)):
                        dest_conn.execute("INSERT OR IGNORE INTO mono_turns (session_id, seq) VALUES (?, ?)", (target_id, t_row[0]))

                if has_mono_transcripts:
                    dest_conn.execute("INSERT OR IGNORE INTO mono_transcripts (session_id) VALUES (?)", (target_id,))

                if has_reminders:
                    r_cols = [r[1] for r in prev_conn.execute("PRAGMA table_info(session_reminders)")]
                    d_r_cols = [r[1] for r in dest_conn.execute("PRAGMA table_info(session_reminders)")]
                    shared_r = [c for c in r_cols if c in d_r_cols]
                    s_r_str = ",".join(f'"{c}"' for c in shared_r)
                    p_r_str = ",".join("?" for _ in shared_r)
                    sid_r_idx = shared_r.index("session_id")
                    for r_row in prev_conn.execute(f"SELECT {s_r_str} FROM session_reminders WHERE session_id=?", (row_id,)):
                        r_list = list(r_row)
                        r_list[sid_r_idx] = target_id
                        dest_conn.execute(f"INSERT OR REPLACE INTO session_reminders ({s_r_str}) VALUES ({p_r_str})", r_list)
    finally:
        prev_conn.close()
        dest_conn.close()

    # Rebase any paths inside newly merged chats that came from preview_source
    rebase_app_paths(destination, preview_source)


def merge_preview_sidecars(destination, preview_source, report):
    """Merge preview-only sidecar settings without overwriting main settings."""
    dest_sidecar = destination / "monocode.db.gpui.sqlite3"
    prev_sidecar = preview_source / "monocode.db.gpui.sqlite3"

    if prev_sidecar.is_file():
        if not dest_sidecar.exists():
            backup_database(prev_sidecar, dest_sidecar)
            report["preview_sidecar_copied"] = True
        else:
            prev_conn = readonly(prev_sidecar)
            dest_conn = sqlite3.connect(dest_sidecar)
            try:
                with dest_conn:
                    for k, v in prev_conn.execute("SELECT key, value FROM settings"):
                        for old, new in report["session_id_map"].items():
                            old_handle, new_handle = session_handle(old), session_handle(new)
                            changed_key = re.sub(r"(?<=:)" + str(old_handle) + r"(?=:|$)", str(new_handle), k)
                            if changed_key != k:
                                v = rewrite_paths(v, str(preview_source / "composer-messages" / str(old_handle)), str(destination / "composer-messages" / str(new_handle)))
                                v = rewrite_paths(v, str(preview_source / "monocode.db.threads" / folder_name(old)), str(destination / "monocode.db.threads" / folder_name(new)))
                            k = changed_key
                        # Only insert if key does not exist in destination (main authoritative)
                        exists = dest_conn.execute("SELECT 1 FROM settings WHERE key=?", (k,)).fetchone()
                        if not exists:
                            dest_conn.execute("INSERT INTO settings (key, value) VALUES (?, ?)", (k, v))
                            report["preview_settings_merged"] += 1
            finally:
                prev_conn.close()
                dest_conn.close()


def merge_preview_accounts_and_files(destination, preview_source, report):
    """Preserve Preview-only provider accounts and other safe files."""
    prev_accounts = preview_source / "provider-accounts"
    dest_accounts = destination / "provider-accounts"
    if prev_accounts.is_dir():
        for provider_dir in prev_accounts.iterdir():
            if not provider_dir.is_dir():
                continue
            provider_name = provider_dir.name
            target_prov = dest_accounts / provider_name
            target_prov.mkdir(mode=0o700, parents=True, exist_ok=True)
            for acc in provider_dir.iterdir():
                acc_target = target_prov / acc.name
                if not acc_target.exists():
                    if acc.is_dir():
                        copy_tree(acc, acc_target, report)
                    else:
                        shutil.copy2(acc, acc_target)
                    report["preview_accounts_preserved"] += 1


def merge_preview_usage(destination, previous):
    source = previous / "usage-history.sqlite"
    target = destination / "usage-history.sqlite"
    if not source.is_file():
        return
    if not target.exists():
        backup_database(source, target)
        return
    incoming, output = readonly(source), sqlite3.connect(target)
    try:
        with output:
            for table in ("usage_receipts", "receipt_provenance", "price_overrides"):
                columns = [r[1] for r in output.execute(f'PRAGMA table_info("{table}")')]
                available = {r[1] for r in incoming.execute(f'PRAGMA table_info("{table}")')}
                shared = [c for c in columns if c in available]
                if not shared:
                    continue
                names = ",".join('"' + c + '"' for c in shared)
                for row in incoming.execute(f'SELECT {names} FROM "{table}"'):
                    output.execute(f'INSERT OR IGNORE INTO "{table}" ({names}) VALUES ({",".join("?" for _ in shared)})', row)
    finally:
        incoming.close()
        output.close()


def rebase_usage_namespaces(destination, sources):
    ledger = destination / "usage-history.sqlite"
    if not ledger.is_file():
        return
    def namespace(harness, root):
        key = json.dumps([harness, str(root.resolve())], separators=(",", ":"), ensure_ascii=False).encode()
        return f"{harness}:{hashlib.sha256(key).hexdigest()}"
    connection = sqlite3.connect(ledger)
    try:
        tables = {r[0] for r in connection.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        if not {"usage_receipts", "receipt_provenance"} <= tables:
            return
        with connection:
            for source in sources:
                if source is None:
                    continue
                profiles = source / "provider-accounts"
                if not profiles.is_dir():
                    continue
                for harness in profiles.iterdir():
                    if not harness.is_dir():
                        continue
                    for profile in harness.iterdir():
                        target = destination / "provider-accounts" / harness.name / profile.name
                        if not profile.is_dir() or not target.is_dir():
                            continue
                        old, new = namespace(harness.name, profile), namespace(harness.name, target)
                        if old == new:
                            continue
                        prefix = f"native:{old}:"
                        for (receipt,) in connection.execute("SELECT id FROM usage_receipts WHERE substr(id,1,?)=?", (len(prefix), prefix)).fetchall():
                            changed = f"native:{new}:" + receipt[len(prefix):]
                            if connection.execute("SELECT 1 FROM usage_receipts WHERE id=?", (changed,)).fetchone():
                                connection.execute("DELETE FROM receipt_provenance WHERE receipt_id=?", (receipt,))
                                connection.execute("DELETE FROM usage_receipts WHERE id=?", (receipt,))
                            else:
                                connection.execute("UPDATE usage_receipts SET id=? WHERE id=?", (changed, receipt))
                                connection.execute("UPDATE receipt_provenance SET receipt_id=? WHERE receipt_id=?", (changed, receipt))
                        for column in ("source_session_id", "client_request_id"):
                            before = ("native:" if column == "client_request_id" else "") + old + ":"
                            after = ("native:" if column == "client_request_id" else "") + new + ":"
                            connection.execute(f'UPDATE receipt_provenance SET "{column}"=? || substr("{column}",?) WHERE substr("{column}",1,?)=?', (after, len(before)+1, len(before), before))
    finally:
        connection.close()


def seed_preview(main_source, destination, prior_preview=None):
    main_source = main_source.expanduser().resolve()
    destination = destination.expanduser().resolve()
    if prior_preview is not None:
        prior_preview = prior_preview.expanduser().resolve()

    # Overlapping path rejection
    for src in filter(None, (main_source, prior_preview)):
        if destination == src or src in destination.parents or destination in src.parents:
            raise ValueError(f"Destination and source paths must not overlap: {destination} vs {src}")

    if not (main_source / "monocode.db").is_file():
        raise ValueError(f"Missing main monocode.db in source: {main_source}")

    if destination.exists():
        raise FileExistsError(f"Destination directory already exists: {destination}")

    # Create destination with private permissions 0700
    destination.mkdir(mode=0o700, parents=True)
    marker = destination / "MIGRATION-INCOMPLETE"
    marker.write_text("Do not launch this preview directory until seeding completes.\n")

    report = {
        "version": 1,
        "created": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "files_copied": 0,
        "sqlite_snapshots": 0,
        "transient_files_skipped": 0,
        "symlinks_preserved": 0,
        "preview_only_chats_merged": 0,
        "chat_collisions_preserved_under_new_uuid": 0,
        "collision_details": [],
        "preview_settings_merged": 0,
        "preview_accounts_preserved": 0,
        "session_id_map": {},
        "complete": False
    }

    try:
        # Step 1: Snapshot main data into destination
        copy_tree(main_source, destination, report)

        # Step 2: Rebase app-owned paths in destination
        rebase_app_paths(destination, main_source)

        report["main_fingerprints"] = session_fingerprints(destination)

        # Step 3: If prior preview exists, merge preview-only chats and state
        if prior_preview is not None and prior_preview.is_dir():
            merge_preview_chats(destination, prior_preview, report)
            merge_preview_sidecars(destination, prior_preview, report)
            merge_preview_accounts_and_files(destination, prior_preview, report)
            merge_preview_usage(destination, prior_preview)
            rebase_app_paths(destination, prior_preview)
        rebase_usage_namespaces(destination, (main_source, prior_preview))

        # Cloned transport ownership and automatic schedules are not live in a
        # Preview. Keep definitions and queued messages, without replaying work.
        connection = sqlite3.connect(destination / "monocode.db")
        try:
            with connection:
                tables = {r[0] for r in connection.execute("SELECT name FROM sqlite_master WHERE type='table'")}
                if "in_flight_sessions" in tables:
                    connection.execute("DELETE FROM in_flight_sessions")
                if "automations" in tables:
                    columns = {r[1] for r in connection.execute("PRAGMA table_info(automations)")}
                    if "enabled" in columns:
                        connection.execute("UPDATE automations SET enabled=0")
        finally:
            connection.close()

        pause_mono_schedules(destination)

        # Verify database integrity before removing marker
        dest_db = destination / "monocode.db"
        if dest_db.is_file():
            conn = sqlite3.connect(dest_db)
            try:
                check = conn.execute("PRAGMA quick_check").fetchone()
                if not check or check[0] != "ok":
                    raise RuntimeError("Destination monocode.db failed quick_check")
            finally:
                conn.close()

        report["complete"] = True
        report_path = destination / "seed-report.json"
        report_path.write_text(json.dumps(report, indent=2) + "\n")
        report_path.chmod(0o600)

        # Remove marker on verified completion
        marker.unlink()
        return report
    except Exception:
        # Leave marker intact on failure
        raise


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--main-source", required=True, type=Path, help="Main Monocode data directory")
    parser.add_argument("--destination", required=True, type=Path, help="New isolated destination preview directory")
    parser.add_argument("--prior-preview", type=Path, default=None, help="Optional prior Monocode Preview directory")
    args = parser.parse_args()

    report = seed_preview(args.main_source, args.destination, args.prior_preview)
    # Print counts and summary only, never credentials or secrets
    safe_summary = {k: v for k, v in report.items() if not isinstance(v, dict) and k != "collision_details"}
    safe_summary["collision_count"] = len(report.get("collision_details", []))
    print(json.dumps(safe_summary, indent=2))


if __name__ == "__main__":
    main()
