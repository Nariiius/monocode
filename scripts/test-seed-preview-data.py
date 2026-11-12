#!/usr/bin/env python3
"""Offline unit and integration tests for seed-preview-data.py."""

import datetime
from contextlib import closing
import importlib.util
import json
import os
from pathlib import Path
import sqlite3
import tempfile
import unittest

spec = importlib.util.spec_from_file_location(
    "seed_preview", Path(__file__).with_name("seed-preview-data.py")
)
seed = importlib.util.module_from_spec(spec)
spec.loader.exec_module(seed)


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
  provider_session_id TEXT,
  blocks_json TEXT NOT NULL DEFAULT '[]',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  branch TEXT,
  context_used INTEGER,
  context_window INTEGER,
  archived INTEGER NOT NULL DEFAULT 0,
  worktree_cwd TEXT,
  has_user_message INTEGER NOT NULL DEFAULT 0,
  pinned INTEGER NOT NULL DEFAULT 0,
  linked_work_item_json TEXT,
  provider_account_id TEXT,
  worktree_removed INTEGER NOT NULL DEFAULT 0,
  is_draft INTEGER NOT NULL DEFAULT 0,
  automation_id TEXT,
  queued_messages_json TEXT NOT NULL DEFAULT '[]',
  queue_status TEXT,
  sidebar_hidden INTEGER NOT NULL DEFAULT 0,
  inbox_ask TEXT
);
CREATE TABLE IF NOT EXISTS mono_blocks (
  session_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  block_id TEXT,
  block_json TEXT,
  search_text TEXT,
  is_user INTEGER,
  is_draft INTEGER,
  PRIMARY KEY(session_id, seq)
);
CREATE TABLE IF NOT EXISTS mono_turns (
  session_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  PRIMARY KEY(session_id, seq)
);
CREATE TABLE IF NOT EXISTS mono_transcripts (
  session_id TEXT PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS session_reminders (
  session_id TEXT PRIMARY KEY,
  due_at INTEGER NOT NULL,
  fired_at INTEGER
);
CREATE TABLE IF NOT EXISTS notes (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  body TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS automations (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  cron TEXT
);
CREATE TABLE IF NOT EXISTS in_flight_sessions (
  session_id TEXT PRIMARY KEY,
  claimed_at INTEGER NOT NULL
);
"""

SIDECAR_SQL = """
PRAGMA journal_mode=WAL;
CREATE TABLE IF NOT EXISTS settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
"""

USAGE_SQL = """
PRAGMA journal_mode=WAL;
CREATE TABLE IF NOT EXISTS usage_receipts (
  id TEXT PRIMARY KEY,
  session_id TEXT,
  project TEXT,
  provider TEXT NOT NULL,
  account_id TEXT,
  model TEXT NOT NULL,
  model_id TEXT,
  started_at INTEGER,
  completed_at INTEGER,
  duration_ms INTEGER NOT NULL,
  input_tokens INTEGER NOT NULL,
  output_tokens INTEGER NOT NULL,
  cache_read_tokens INTEGER NOT NULL,
  cache_write_tokens INTEGER NOT NULL,
  cost_usd REAL,
  cost_kind TEXT,
  automatic_cost_usd REAL,
  created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS price_overrides (
  provider TEXT NOT NULL,
  account_id TEXT NOT NULL DEFAULT '',
  model TEXT NOT NULL,
  input_per_million REAL,
  output_per_million REAL,
  cache_read_per_million REAL,
  cache_write_per_million REAL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (provider, account_id, model)
);
CREATE TABLE IF NOT EXISTS receipt_provenance (
  receipt_id TEXT PRIMARY KEY,
  source_session_id TEXT,
  source_turn_id TEXT,
  provider_turn_id TEXT,
  client_request_id TEXT,
  is_copy INTEGER NOT NULL DEFAULT 0,
  cost_kind TEXT,
  created_at INTEGER NOT NULL
);
"""


def init_db(path):
    conn = sqlite3.connect(path)
    try:
        conn.executescript(SCHEMA_SQL)
    finally:
        conn.close()


def init_sidecar(path):
    conn = sqlite3.connect(path)
    try:
        conn.executescript(SIDECAR_SQL)
    finally:
        conn.close()


def init_usage(path):
    conn = sqlite3.connect(path)
    try:
        conn.executescript(USAGE_SQL)
    finally:
        conn.close()


class SeedPreviewDataTests(unittest.TestCase):

    def test_wal_snapshot_leaves_source_intact_and_captures_wal_data(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            db_path = main_src / "monocode.db"

            conn = sqlite3.connect(db_path)
            try:
                conn.executescript(SCHEMA_SQL)
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, created_at, updated_at) "
                    "VALUES ('s1', '/project', 'claude', 'claude-3-5', 'default', 'WAL Chat', 100, 200)"
                )
                conn.commit()

                dest = root / "dest"
                report = seed.seed_preview(main_src, dest)
                self.assertTrue(report["complete"])
                self.assertFalse((dest / "MIGRATION-INCOMPLETE").exists())
                self.assertTrue((dest / "monocode.db").is_file())

                with closing(sqlite3.connect(dest / "monocode.db")) as dest_conn, dest_conn:
                    row = dest_conn.execute("SELECT id, title FROM sessions WHERE id='s1'").fetchone()
                    self.assertEqual(row, ("s1", "WAL Chat"))

                source_row = conn.execute("SELECT count(*) FROM sessions").fetchone()[0]
                self.assertEqual(source_row, 1)
            finally:
                conn.close()

    def test_overlapping_paths_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")

            with self.assertRaises(ValueError):
                seed.seed_preview(main_src, main_src)

            with self.assertRaises(ValueError):
                seed.seed_preview(main_src, main_src / "nested_dest")

            with self.assertRaises(ValueError):
                seed.seed_preview(main_src, root)

    def test_destination_already_exists_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")

            dest = root / "dest"
            dest.mkdir()
            with self.assertRaises(FileExistsError):
                seed.seed_preview(main_src, dest)

    def test_private_modes_and_transient_skipping(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")

            (main_src / "app.lock").touch()
            (main_src / "session-search.sqlite3").touch()
            (main_src / "usage-history.sqlite").touch()
            (main_src / "migration-backups").mkdir()
            (main_src / "migration-backups" / "old.db").touch()
            browser = main_src / "browser" / "project"
            browser.mkdir(parents=True)
            (browser / "agent-access.json").write_text('{"token":"runtime-only"}')
            (browser / "profiles.json").write_text('[]')
            chromium = browser / "chromium" / "profile"
            chromium.mkdir(parents=True)
            (chromium / "DevToolsActivePort").write_text('12345\n/devtools/browser/private')
            (chromium / "SingletonLock").symlink_to('/private/nonexistent-browser-lock')
            (chromium / "SingletonSocket").symlink_to('/private/nonexistent-browser-socket')
            (chromium / "SingletonCookie").write_text('private-cookie')
            (chromium / "Preferences").write_text('{"extensions": {}}')
            computer = main_src / "computer-use"
            computer.mkdir()
            (computer / "client-fixture.token").write_text("runtime-only")
            (computer / "agent-access.json").write_text('{"endpoint":"/tmp/runtime-only.sock","token_file":"client-fixture.token"}')
            (computer / "workflow.json").write_text('{}')

            config_file = main_src / "config.json"
            config_file.write_text('{"main": true}')

            exec_file = main_src / "run.sh"
            exec_file.write_text("#!/bin/sh\n")
            exec_file.chmod(0o755)

            dest = root / "dest"
            seed.seed_preview(main_src, dest)

            self.assertEqual(dest.stat().st_mode & 0o777, 0o700)
            self.assertFalse((dest / "app.lock").exists())
            self.assertFalse((dest / "session-search.sqlite3").exists())
            # usage-history.sqlite is preserved
            self.assertTrue((dest / "usage-history.sqlite").exists())
            self.assertFalse((dest / "migration-backups").exists())
            self.assertFalse((dest / "browser/project/agent-access.json").exists())
            self.assertFalse((dest / "computer-use/client-fixture.token").exists())
            self.assertFalse((dest / "computer-use/agent-access.json").exists())
            self.assertTrue((dest / "browser/project/profiles.json").exists())
            for name in ("DevToolsActivePort", "SingletonLock", "SingletonSocket", "SingletonCookie"):
                copied = dest / "browser/project/chromium/profile" / name
                self.assertFalse(os.path.lexists(copied), name)
                self.assertTrue(os.path.lexists(chromium / name), "source kept")
            self.assertTrue((dest / "browser/project/chromium/profile/Preferences").is_file())
            self.assertTrue((dest / "computer-use/workflow.json").exists())

            self.assertEqual((dest / "config.json").stat().st_mode & 0o777, 0o600)
            self.assertEqual((dest / "run.sh").stat().st_mode & 0o777, 0o700)

    def test_preview_only_sessions_and_sidecars_merged(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")
            init_sidecar(main_src / "monocode.db.gpui.sqlite3")

            with closing(sqlite3.connect(main_src / "monocode.db")) as conn, conn:
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, created_at, updated_at) "
                    "VALUES ('main-s1', '/project', 'codex', 'gpt-4', 'default', 'Main Chat', 10, 20)"
                )
            with closing(sqlite3.connect(main_src / "monocode.db.gpui.sqlite3")) as conn, conn:
                conn.execute("INSERT INTO settings (key, value) VALUES ('workspace_theme', 'dark')")

            prior_prev = root / "prior_preview"
            prior_prev.mkdir()
            init_db(prior_prev / "monocode.db")
            init_sidecar(prior_prev / "monocode.db.gpui.sqlite3")

            with closing(sqlite3.connect(prior_prev / "monocode.db")) as conn, conn:
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, created_at, updated_at) "
                    "VALUES ('prev-s1', '/project', 'claude', 'claude-3', 'default', 'Preview Only Chat', 30, 40)"
                )
                conn.execute(
                    "INSERT INTO mono_blocks (session_id, seq, block_id, block_json) "
                    "VALUES ('prev-s1', 0, 'b1', '{\"role\":\"user\"}')"
                )
            with closing(sqlite3.connect(prior_prev / "monocode.db.gpui.sqlite3")) as conn, conn:
                conn.execute("INSERT INTO settings (key, value) VALUES ('workspace_theme', 'light')")
                conn.execute("INSERT INTO settings (key, value) VALUES ('preview_flag', 'enabled')")

            prev_threads = prior_prev / "monocode.db.threads" / "prev-s1" / "attachments"
            prev_threads.mkdir(parents=True)
            (prev_threads / "shot.png").write_bytes(b"preview_image_bytes")

            dest = root / "dest"
            report = seed.seed_preview(main_src, dest, prior_preview=prior_prev)
            self.assertEqual(report["preview_only_chats_merged"], 1)

            with closing(sqlite3.connect(dest / "monocode.db")) as conn, conn:
                sessions = conn.execute("SELECT id, title FROM sessions ORDER BY id").fetchall()
                self.assertEqual(
                    sessions,
                    [("main-s1", "Main Chat"), ("prev-s1", "Preview Only Chat")]
                )
                blocks = conn.execute("SELECT session_id, block_id FROM mono_blocks").fetchall()
                self.assertEqual(blocks, [("prev-s1", "b1")])

            with closing(sqlite3.connect(dest / "monocode.db.gpui.sqlite3")) as conn, conn:
                settings_dict = dict(conn.execute("SELECT key, value FROM settings").fetchall())
                self.assertEqual(settings_dict.get("workspace_theme"), "dark")
                self.assertEqual(settings_dict.get("preview_flag"), "enabled")

            dest_attach = dest / "monocode.db.threads" / "prev-s1" / "attachments" / "shot.png"
            self.assertTrue(dest_attach.is_file())
            self.assertEqual(dest_attach.read_bytes(), b"preview_image_bytes")

    def test_collision_preservation_under_new_uuid(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")

            with closing(sqlite3.connect(main_src / "monocode.db")) as conn, conn:
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, created_at, updated_at, provider_account_id) "
                    "VALUES ('chat-shared', '/main-proj', 'codex', 'gpt-5', 'default', 'Main Chat Title', 100, 200, 'acc-main')"
                )

            prior_prev = root / "prior_prev"
            prior_prev.mkdir()
            init_db(prior_prev / "monocode.db")
            with closing(sqlite3.connect(prior_prev / "monocode.db")) as conn, conn:
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, created_at, updated_at, provider_account_id) "
                    "VALUES ('chat-shared', '/prev-proj', 'claude', 'claude-3-opus', 'default', 'Preview Diverged Title', 100, 250, 'acc-preview')"
                )
                conn.execute(
                    "INSERT INTO mono_blocks (session_id, seq, block_id, block_json) "
                    "VALUES ('chat-shared', 0, 'blk-1', '{\"text\":\"diverged\"}')"
                )

            prev_att = prior_prev / "monocode.db.threads" / "chat-shared" / "attachments"
            prev_att.mkdir(parents=True)
            (prev_att / "diverged.txt").write_text("diverged preview content")

            dest = root / "dest"
            report = seed.seed_preview(main_src, dest, prior_preview=prior_prev)
            self.assertEqual(report["chat_collisions_preserved_under_new_uuid"], 1)

            with closing(sqlite3.connect(dest / "monocode.db")) as conn, conn:
                main_row = conn.execute(
                    "SELECT id, cwd, harness, title, provider_account_id FROM sessions WHERE id='chat-shared'"
                ).fetchone()
                self.assertEqual(main_row, ("chat-shared", "/main-proj", "codex", "Main Chat Title", "acc-main"))

                other_rows = conn.execute(
                    "SELECT id, cwd, harness, title, provider_account_id FROM sessions WHERE id != 'chat-shared'"
                ).fetchall()
                self.assertEqual(len(other_rows), 1)
                new_id, new_cwd, new_harness, new_title, new_acc = other_rows[0]
                self.assertNotEqual(new_id, "chat-shared")
                self.assertEqual(new_cwd, "/prev-proj")
                self.assertEqual(new_harness, "claude")
                self.assertEqual(new_title, "Preview Diverged Title")
                self.assertEqual(new_acc, "acc-preview")

                blocks = conn.execute("SELECT session_id, block_id FROM mono_blocks").fetchall()
                self.assertEqual(blocks, [(new_id, "blk-1")])

            dest_att = dest / "monocode.db.threads" / new_id / "attachments" / "diverged.txt"
            self.assertTrue(dest_att.is_file())
            self.assertEqual(dest_att.read_text(), "diverged preview content")

    def test_rebase_app_owned_paths_preserves_external_projects(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")

            main_str = str(main_src.resolve())
            app_att_path = f"{main_str}/monocode.db.threads/s1/attachments/file.png"
            external_proj = "/Users/developer/my-projects/repo"

            with closing(sqlite3.connect(main_src / "monocode.db")) as conn, conn:
                blocks = json.dumps([{"role": "user", "attachments": [{"path": app_att_path}]}])
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, blocks_json, created_at, updated_at) "
                    "VALUES ('s1', ?, 'codex', 'gpt-4', 'default', 'Rebase Test', ?, 10, 20)",
                    (external_proj, blocks)
                )

            dest = root / "dest"
            seed.seed_preview(main_src, dest)
            dest_str = str(dest.resolve())

            with closing(sqlite3.connect(dest / "monocode.db")) as conn, conn:
                cwd, blocks_json = conn.execute("SELECT cwd, blocks_json FROM sessions WHERE id='s1'").fetchone()
                self.assertEqual(cwd, external_proj)
                parsed = json.loads(blocks_json)
                rebased_path = parsed[0]["attachments"][0]["path"]
                self.assertTrue(rebased_path.startswith(dest_str))
                self.assertFalse(rebased_path.startswith(main_str))
                self.assertEqual(rebased_path, f"{dest_str}/monocode.db.threads/s1/attachments/file.png")

    def test_repeated_snapshots_produce_clean_independent_snapshots(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")

            with closing(sqlite3.connect(main_src / "monocode.db")) as conn, conn:
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, created_at, updated_at) "
                    "VALUES ('s1', '/p', 'codex', 'gpt', 'default', 'Chat 1', 1, 2)"
                )

            dest1 = root / "dest1"
            seed.seed_preview(main_src, dest1)
            self.assertTrue((dest1 / "monocode.db").is_file())

            with closing(sqlite3.connect(dest1 / "monocode.db")) as conn, conn:
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, created_at, updated_at) "
                    "VALUES ('prev-1', '/p', 'claude', 'opus', 'default', 'Preview Chat', 3, 4)"
                )

            dest2 = root / "dest2"
            report = seed.seed_preview(main_src, dest2, prior_preview=dest1)
            self.assertTrue(report["complete"])

            with closing(sqlite3.connect(dest2 / "monocode.db")) as conn, conn:
                ids = [r[0] for r in conn.execute("SELECT id FROM sessions ORDER BY id").fetchall()]
                self.assertEqual(ids, ["prev-1", "s1"])

    def test_structured_attachment_paths_rebased_vs_human_prompt_preserved(self):
        """Structured attachment paths are rebased to dest while human prompt text is untouched."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")

            main_str = str(main_src.resolve())
            app_att_path = f"{main_str}/monocode.db.threads/s1/attachments/snippet.py"
            human_text = f"Look at my main profile logs in {main_str}/logs/debug.txt for error 404"
            prompt_text = f"Please refer to {main_str}/config.json directly"

            blocks_obj = [
                {
                    "role": "user",
                    "content": human_text,
                    "prompt": prompt_text,
                    "text": f"raw text with {main_str}",
                    "attachments": [{"path": app_att_path}],
                }
            ]

            with closing(sqlite3.connect(main_src / "monocode.db")) as conn, conn:
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, blocks_json, created_at, updated_at) "
                    "VALUES ('s1', '/home/user/code', 'codex', 'gpt-4', 'default', 'Prompt Preservation Test', ?, 1, 2)",
                    (json.dumps(blocks_obj),)
                )

            dest = root / "dest"
            seed.seed_preview(main_src, dest)
            dest_str = str(dest.resolve())

            with closing(sqlite3.connect(dest / "monocode.db")) as conn, conn:
                blocks_raw = conn.execute("SELECT blocks_json FROM sessions WHERE id='s1'").fetchone()[0]
                parsed = json.loads(blocks_raw)[0]
                # Attachment path rebased to dest
                self.assertEqual(parsed["attachments"][0]["path"], f"{dest_str}/monocode.db.threads/s1/attachments/snippet.py")
                # Human prompt / content / text fields preserved verbatim
                self.assertEqual(parsed["content"], human_text)
                self.assertEqual(parsed["prompt"], prompt_text)
                self.assertEqual(parsed["text"], f"raw text with {main_str}")

    def test_collision_mono_blocks_composer_messages_and_sidecar_handle_keys(self):
        """Collision re-indexes mono_blocks, composer-messages numeric folder, and sidecar handle keys."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")
            init_sidecar(main_src / "monocode.db.gpui.sqlite3")

            with closing(sqlite3.connect(main_src / "monocode.db")) as conn, conn:
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, created_at, updated_at) "
                    "VALUES ('colliding-s1', '/proj', 'codex', 'gpt-4', 'default', 'Main Chat', 10, 20)"
                )

            prior_prev = root / "prior_preview"
            prior_prev.mkdir()
            init_db(prior_prev / "monocode.db")
            init_sidecar(prior_prev / "monocode.db.gpui.sqlite3")

            with closing(sqlite3.connect(prior_prev / "monocode.db")) as conn, conn:
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, created_at, updated_at) "
                    "VALUES ('colliding-s1', '/proj-prior', 'claude', 'claude-3', 'default', 'Prior Preview Chat', 10, 25)"
                )
                conn.execute(
                    "INSERT INTO mono_blocks (session_id, seq, block_id, block_json) "
                    "VALUES ('colliding-s1', 0, 'b-prev', '{\"role\":\"assistant\",\"content\":\"prev\"}')"
                )

            old_handle = seed.session_handle("colliding-s1")
            prev_composer = prior_prev / "composer-messages" / str(old_handle)
            prev_composer.mkdir(parents=True)
            (prev_composer / "draft.json").write_text('{"draft": "unsent"}')

            with closing(sqlite3.connect(prior_prev / "monocode.db.gpui.sqlite3")) as conn, conn:
                conn.execute(
                    "INSERT INTO settings (key, value) VALUES (?, ?)",
                    (f"composer_draft:{old_handle}", f'{str(prior_prev.resolve())}/composer-messages/{old_handle}/draft.json')
                )

            dest = root / "dest"
            report = seed.seed_preview(main_src, dest, prior_preview=prior_prev)
            self.assertEqual(report["chat_collisions_preserved_under_new_uuid"], 1)

            new_id = report["session_id_map"]["colliding-s1"]
            self.assertNotEqual(new_id, "colliding-s1")
            new_handle = seed.session_handle(new_id)

            with closing(sqlite3.connect(dest / "monocode.db")) as conn, conn:
                blocks = conn.execute("SELECT session_id, block_id FROM mono_blocks WHERE block_id='b-prev'").fetchall()
                self.assertEqual(blocks, [(new_id, "b-prev")])

            dest_composer = dest / "composer-messages" / str(new_handle) / "draft.json"
            self.assertTrue(dest_composer.is_file())
            self.assertEqual(dest_composer.read_text(), '{"draft": "unsent"}')

            with closing(sqlite3.connect(dest / "monocode.db.gpui.sqlite3")) as conn, conn:
                sidecar_rows = dict(conn.execute("SELECT key, value FROM settings").fetchall())
                expected_key = f"composer_draft:{new_handle}"
                self.assertIn(expected_key, sidecar_rows)
                self.assertEqual(sidecar_rows[expected_key], str(dest.resolve() / "composer-messages" / str(new_handle) / "draft.json"))

    def test_three_way_merge_unchanged_prior_copy_refreshed_from_main(self):
        """Unchanged prior copy is refreshed from main without creating duplicate or fork."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")

            with closing(sqlite3.connect(main_src / "monocode.db")) as conn, conn:
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, created_at, updated_at) "
                    "VALUES ('session-1', '/proj', 'codex', 'gpt-4', 'default', 'Original Title', 10, 20)"
                )

            prev_dir = root / "prev"
            prev_report = seed.seed_preview(main_src, prev_dir)
            self.assertTrue(prev_report["complete"])

            with closing(sqlite3.connect(main_src / "monocode.db")) as conn, conn:
                conn.execute(
                    "UPDATE sessions SET title='Updated In Main', updated_at=30 WHERE id='session-1'"
                )

            dest = root / "dest"
            report = seed.seed_preview(main_src, dest, prior_preview=prev_dir)
            self.assertTrue(report["complete"])
            self.assertEqual(report["chat_collisions_preserved_under_new_uuid"], 0)
            self.assertEqual(report["preview_only_chats_merged"], 0)

            with closing(sqlite3.connect(dest / "monocode.db")) as conn, conn:
                rows = conn.execute("SELECT id, title, updated_at FROM sessions").fetchall()
                self.assertEqual(len(rows), 1)
                self.assertEqual(rows[0], ("session-1", "Updated In Main", 30))

    def test_automations_paused_only_in_destination(self):
        """Automations are paused and in-flight sessions cleared in destination; source intact."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")

            with closing(sqlite3.connect(main_src / "monocode.db")) as conn, conn:
                conn.execute("INSERT INTO automations (id, name, enabled, cron) VALUES ('a1', 'Daily Check', 1, '0 9 * * *')")
                conn.execute("INSERT INTO in_flight_sessions (session_id, claimed_at) VALUES ('s1', 1234567)")

            dest = root / "dest"
            seed.seed_preview(main_src, dest)

            with closing(sqlite3.connect(dest / "monocode.db")) as conn, conn:
                auto = conn.execute("SELECT id, enabled FROM automations WHERE id='a1'").fetchone()
                self.assertEqual(auto, ("a1", 0))
                in_flight_count = conn.execute("SELECT count(*) FROM in_flight_sessions").fetchone()[0]
                self.assertEqual(in_flight_count, 0)

            with closing(sqlite3.connect(main_src / "monocode.db")) as conn, conn:
                src_auto = conn.execute("SELECT id, enabled FROM automations WHERE id='a1'").fetchone()
                self.assertEqual(src_auto, ("a1", 1))
                src_in_flight = conn.execute("SELECT count(*) FROM in_flight_sessions").fetchone()[0]
                self.assertEqual(src_in_flight, 1)

    def test_mono_schedules_pause_without_losing_definitions_or_desktop_identity(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main = root / "main"
            main.mkdir()
            init_db(main / "monocode.db")
            init_sidecar(main / "monocode.db.gpui.sqlite3")
            roster = {"monos": [{"id": "native", "name": "Keep name", "heartbeatMinutes": 30,
                                  "outbox": [{"text": "Keep queued message"}]}],
                      "desktop_source": [{"id": "deleted"}], "hidden_sessions": [7]}
            with closing(sqlite3.connect(main / "monocode.db.gpui.sqlite3")) as connection, connection:
                connection.execute("INSERT INTO settings VALUES ('mono-roster',?)", (json.dumps(roster),))
            snapshot = {"version": 1, "values": {"monocode:mono-roster": json.dumps([
                {"id": "desktop-only", "name": "Desktop identity"}, {"id": "deleted"}])}}
            (main / "desktop-preferences.snapshot.json").write_text(json.dumps(snapshot))
            habit = {"id": "daily", "name": "Keep habit", "instructions": "Keep instructions",
                     "enabled": True, "runRequested": True, "runNowRequestedAt": 123,
                     "runningSince": 100, "nextRunAt": 999,
                     "schedule": {"scheduleKind": "daily"}, "runs": [{"at": 90, "outcome": "ok"}]}
            habits_path = main / "monos/native/habits.json"
            habits_path.parent.mkdir(parents=True)
            habits_path.write_text(json.dumps([habit]))
            original = {p.relative_to(main): p.read_bytes() for p in main.rglob("*.json")}
            destination = root / "preview"
            seed.seed_preview(main, destination)
            with closing(sqlite3.connect(destination / "monocode.db.gpui.sqlite3")) as connection, connection:
                paused = json.loads(connection.execute("SELECT value FROM settings WHERE key='mono-roster'").fetchone()[0])
            self.assertEqual({m["id"]: m["heartbeatMinutes"] for m in paused["monos"]},
                             {"native": 0, "desktop-only": 0})
            self.assertEqual(paused["monos"][0]["outbox"], roster["monos"][0]["outbox"])
            self.assertEqual(paused["hidden_sessions"], [7])
            actual = json.loads((destination / "monos/native/habits.json").read_text())[0]
            expected = dict(habit, enabled=False, runRequested=False, runningSince=None)
            expected.pop("runNowRequestedAt")
            self.assertEqual(actual, expected)
            for relative, contents in original.items():
                self.assertEqual((main / relative).read_bytes(), contents)
            with closing(sqlite3.connect(main / "monocode.db.gpui.sqlite3")) as connection, connection:
                self.assertEqual(json.loads(connection.execute("SELECT value FROM settings WHERE key='mono-roster'").fetchone()[0]), roster)

    def test_desktop_only_pausing_initializes_sidecar_without_losing_legacy_settings(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main = root / "main"
            main.mkdir()
            init_db(main / "monocode.db")
            (main / "desktop-preferences.snapshot.json").write_text(json.dumps({
                "version": 1, "values": {"monocode:mono-roster": '[{"id":"desktop"}]'}}))
            (main / "monocode.db.gpui.json").write_text(json.dumps({"unrelated": "keep"}))
            destination = root / "preview"
            seed.seed_preview(main, destination)
            with closing(sqlite3.connect(destination / "monocode.db.gpui.sqlite3")) as connection, connection:
                self.assertEqual(connection.execute("PRAGMA user_version").fetchone()[0], 1)
                settings = dict(connection.execute("SELECT key,value FROM settings"))
            self.assertEqual(settings["unrelated"], "keep")
            self.assertEqual(json.loads(settings["mono-roster"])["monos"], [{"id": "desktop", "heartbeatMinutes": 0}])
            self.assertFalse((main / "monocode.db.gpui.sqlite3").exists())

    def test_usage_ledger_custom_rates_live_receipts_and_namespace_rebasing(self):
        """Usage ledger merges receipts, price_overrides, and rebases namespaces without mutating sources."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")
            init_usage(main_src / "usage-history.sqlite")

            main_profile = main_src / "provider-accounts" / "openai" / "work"
            main_profile.mkdir(parents=True)
            (main_profile / "credentials.json").write_text('{"api_key": "main-key"}')

            def make_ns(harness, path):
                key = json.dumps([harness, str(path.resolve())], separators=(",", ":"), ensure_ascii=False).encode()
                import hashlib
                return f"{harness}:{hashlib.sha256(key).hexdigest()}"

            main_ns = make_ns("openai", main_profile)
            main_receipt_id = f"native:{main_ns}:r1"

            with closing(sqlite3.connect(main_src / "usage-history.sqlite")) as conn, conn:
                conn.execute(
                    "INSERT INTO usage_receipts (id, provider, model, duration_ms, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, created_at) "
                    "VALUES (?, 'openai', 'gpt-4', 100, 50, 25, 0, 0, 1000)",
                    (main_receipt_id,)
                )
                conn.execute(
                    "INSERT INTO receipt_provenance (receipt_id, source_session_id, client_request_id, is_copy, created_at) "
                    "VALUES (?, ?, ?, 0, 1000)",
                    (main_receipt_id, f"{main_ns}:s1", f"native:{main_ns}:req1")
                )
                conn.execute(
                    "INSERT INTO price_overrides (provider, account_id, model, input_per_million, output_per_million, cache_read_per_million, cache_write_per_million, updated_at) "
                    "VALUES ('openai', 'work', 'gpt-4', 30.0, 60.0, 3.75, 15.0, 500)"
                )

            prior_prev = root / "prior_preview"
            prior_prev.mkdir()
            init_db(prior_prev / "monocode.db")
            init_usage(prior_prev / "usage-history.sqlite")

            prev_profile = prior_prev / "provider-accounts" / "anthropic" / "preview_profile"
            prev_profile.mkdir(parents=True)
            (prev_profile / "token.json").write_text('{"token": "prev-token"}')

            prev_ns = make_ns("anthropic", prev_profile)
            prev_receipt_id = f"native:{prev_ns}:r2"

            with closing(sqlite3.connect(prior_prev / "usage-history.sqlite")) as conn, conn:
                conn.execute(
                    "INSERT INTO usage_receipts (id, provider, model, duration_ms, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, created_at) "
                    "VALUES (?, 'anthropic', 'claude-3', 200, 80, 40, 10, 5, 2000)",
                    (prev_receipt_id,)
                )
                conn.execute(
                    "INSERT INTO receipt_provenance (receipt_id, source_session_id, client_request_id, is_copy, created_at) "
                    "VALUES (?, ?, ?, 0, 2000)",
                    (prev_receipt_id, f"{prev_ns}:s2", f"native:{prev_ns}:req2")
                )
                conn.execute(
                    "INSERT INTO price_overrides (provider, account_id, model, input_per_million, output_per_million, cache_read_per_million, cache_write_per_million, updated_at) "
                    "VALUES ('anthropic', 'preview_profile', 'claude-3', 15.0, 75.0, 1.5, 3.75, 600)"
                )

            dest = root / "dest"
            report = seed.seed_preview(main_src, dest, prior_preview=prior_prev)
            self.assertTrue(report["complete"])

            dest_main_profile = dest / "provider-accounts" / "openai" / "work"
            dest_prev_profile = dest / "provider-accounts" / "anthropic" / "preview_profile"
            self.assertTrue(dest_main_profile.is_dir())
            self.assertTrue(dest_prev_profile.is_dir())

            dest_main_ns = make_ns("openai", dest_main_profile)
            dest_prev_ns = make_ns("anthropic", dest_prev_profile)

            with closing(sqlite3.connect(dest / "usage-history.sqlite")) as conn, conn:
                receipt_ids = [r[0] for r in conn.execute("SELECT id FROM usage_receipts ORDER BY id").fetchall()]
                self.assertIn(f"native:{dest_main_ns}:r1", receipt_ids)
                self.assertIn(f"native:{dest_prev_ns}:r2", receipt_ids)

                rates = conn.execute("SELECT provider, account_id, model, input_per_million FROM price_overrides ORDER BY provider").fetchall()
                self.assertEqual(len(rates), 2)
                self.assertEqual(rates[0], ("anthropic", "preview_profile", "claude-3", 15.0))
                self.assertEqual(rates[1], ("openai", "work", "gpt-4", 30.0))

                prov_records = conn.execute("SELECT receipt_id, source_session_id, client_request_id FROM receipt_provenance ORDER BY receipt_id").fetchall()
                self.assertEqual(len(prov_records), 2)
                self.assertEqual(prov_records[1], (f"native:{dest_main_ns}:r1", f"{dest_main_ns}:s1", f"native:{dest_main_ns}:req1"))
                self.assertEqual(prov_records[0], (f"native:{dest_prev_ns}:r2", f"{dest_prev_ns}:s2", f"native:{dest_prev_ns}:req2"))

            # Verify sources unchanged
            with closing(sqlite3.connect(main_src / "usage-history.sqlite")) as conn, conn:
                src_ids = [r[0] for r in conn.execute("SELECT id FROM usage_receipts").fetchall()]
                self.assertEqual(src_ids, [main_receipt_id])
            with closing(sqlite3.connect(prior_prev / "usage-history.sqlite")) as conn, conn:
                prev_ids = [r[0] for r in conn.execute("SELECT id FROM usage_receipts").fetchall()]
                self.assertEqual(prev_ids, [prev_receipt_id])

    def test_source_remains_unchanged_including_wal(self):
        """Source directory remains completely unchanged including active WAL data."""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            main_src = root / "main"
            main_src.mkdir()
            init_db(main_src / "monocode.db")

            conn = sqlite3.connect(main_src / "monocode.db")
            try:
                conn.execute(
                    "INSERT INTO sessions (id, cwd, harness, model, runtime_mode, title, created_at, updated_at) "
                    "VALUES ('wal-stay', '/proj', 'codex', 'gpt-4', 'default', 'WAL Source Check', 1, 1)"
                )
                conn.commit()

                main_before = {p.name: p.stat().st_size for p in main_src.iterdir()}

                dest = root / "dest"
                seed.seed_preview(main_src, dest)

                main_after = {p.name: p.stat().st_size for p in main_src.iterdir()}
                self.assertEqual(set(main_before.keys()), set(main_after.keys()))

                source_count = conn.execute("SELECT count(*) FROM sessions WHERE id='wal-stay'").fetchone()[0]
                self.assertEqual(source_count, 1)
            finally:
                conn.close()


if __name__ == "__main__":
    unittest.main()
