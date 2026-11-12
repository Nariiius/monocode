#!/usr/bin/env python3
"""Prepare a private, per-build copy of the user's setup; print its directory name.

Invoked only for local macOS Preview bundles when a main profile exists.
Original main and earlier Preview profiles are never changed.
"""
import argparse
import datetime
import importlib.util
import json
import os
import plistlib
from pathlib import Path
import re
import subprocess
import sys
import uuid


def installed_profile(support, bundle):
    """Retain the exact directory that determines WebKit's signed-in store."""
    plist = bundle / "Contents/Info.plist"
    if not plist.is_file():
        return ""
    name = plistlib.loads(plist.read_bytes()).get("MonocodeDevelopmentDirectory", "")
    if not isinstance(name, str) or not re.fullmatch(r"Monocode Preview[A-Za-z0-9 ._-]*", name):
        raise ValueError("Installed Preview has an invalid private data directory")
    profile = support / name
    if (profile / "MIGRATION-INCOMPLETE").exists():
        raise RuntimeError("Installed Preview setup is incomplete; refusing to reset it")
    if not (profile / "monocode.db").is_file():
        raise RuntimeError("Installed Preview database is missing; refusing to reset it")
    return name


def running_preview(support):
    """Use the profile actually open, including an older executable after update."""
    rows = subprocess.run(["ps", "-eo", "pid=,comm="], text=True, capture_output=True, check=True).stdout
    profiles = []
    for row in rows.splitlines():
        pieces = row.strip().split(None, 1)
        if len(pieces) != 2 or "/Monocode Preview.app/Contents/MacOS/monocode-gpui" not in pieces[1]:
            continue
        output = subprocess.run(["lsof", "-a", "-p", pieces[0], "-d", "txt", "-Fn"], text=True, capture_output=True).stdout
        for line in output.splitlines():
            if line.startswith("n") and line.endswith("/monocode.db-shm"):
                directory = Path(line[1:]).parent
                if directory.parent == support and directory.name.startswith("Monocode Preview"):
                    profiles.append(directory)
    return max(profiles, key=lambda p: (p / "monocode.db").stat().st_mtime, default=None)


def prepare(source, prior, support, helper, build_label):
    source, support = source.resolve(), support.resolve()
    prior = prior.resolve() if prior is not None else None
    if (source / "MIGRATION-INCOMPLETE").exists():
        raise RuntimeError("Main profile migration is incomplete")
    if not (source / "monocode.db").is_file():
        raise ValueError("Main profile database is unavailable")
    spec = importlib.util.spec_from_file_location("preview_seed", Path(__file__).with_name("seed-preview-data.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%d-%H%M%S")
    label = re.sub(r"[^A-Za-z0-9._-]", "-", build_label)[:32]
    name = f"Monocode Preview {label}-{stamp}-{uuid.uuid4().hex[:6]}"
    destination = support / name
    module.seed_preview(source, destination, prior)
    marker = destination / "MIGRATION-INCOMPLETE"
    marker.write_text("Finalizing Preview credentials and verification.\n")
    # Credentials remain in memory/Keychain; helper output is counts only.
    for mode in ("preview-keychain", "verify"):
        result = subprocess.run([str(helper), mode, str(source), str(destination)], text=True, capture_output=True)
        if result.returncode:
            raise RuntimeError(f"Preview {mode} failed: {result.stderr.strip()}")
        print(result.stdout.strip(), file=sys.stderr)
    marker.unlink()
    report = {"source": str(source), "previous_preview": str(prior) if prior else None,
              "directory": name, "created_at": stamp, "build": build_label}
    registry = support / "Monocode Preview Builds"
    registry.mkdir(mode=0o700, parents=True, exist_ok=True)
    temporary = registry / f".latest-{uuid.uuid4().hex}.json"
    temporary.write_text(json.dumps(report, indent=2) + "\n")
    temporary.chmod(0o600)
    temporary.replace(registry / "latest.json")
    return name


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path)
    parser.add_argument("--support", type=Path, required=True)
    parser.add_argument("--helper", type=Path)
    parser.add_argument("--label")
    parser.add_argument("--reuse-installed", type=Path)
    args = parser.parse_args()
    if args.reuse_installed is not None:
        print(installed_profile(args.support, args.reuse_installed))
        return
    if args.source is None or args.helper is None or args.label is None:
        parser.error("fresh setup requires --source, --helper and --label")
    prior = running_preview(args.support)
    if prior is None:
        registry = args.support / "Monocode Preview Builds/latest.json"
        if registry.exists():
            entry = json.loads(registry.read_text()).get("directory", "")
            if re.fullmatch(r"Monocode Preview [A-Za-z0-9 ._-]+", entry):
                candidate = args.support / entry
                if (candidate / "monocode.db").is_file():
                    prior = candidate
        if prior is None and (args.support / "Monocode Preview/monocode.db").is_file():
            prior = args.support / "Monocode Preview"
    print(prepare(args.source, prior, args.support, args.helper.resolve(strict=True), args.label))


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        print(f"Preview setup copy failed: {error}", file=sys.stderr)
        sys.exit(1)
