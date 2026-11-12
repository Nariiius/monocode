#!/usr/bin/env python3
"""Rebuild the Freebuff validation fix from the pinned public source checkout."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--source', type=Path, required=True)
parser.add_argument('--output', type=Path, required=True)
args = parser.parse_args()
patch_dir = Path(__file__).resolve().parent
source = args.source.resolve()
output = args.output.resolve()
commit = 'e45a0d2'
work = Path(tempfile.mkdtemp(prefix='monocode-freebuff-build-')) / 'source'
subprocess.run(['git', 'worktree', 'add', '--detach', str(work), commit], cwd=source, check=True)
subprocess.run(['git', 'apply', str(patch_dir / 'closed-agent-graph-validation.patch')], cwd=work, check=True)
subprocess.run(['bun', 'install', '--ignore-scripts'], cwd=work, check=True)
environment = dict(os.environ)
environment.update(json.loads((patch_dir / 'public-build-env.json').read_text()))
environment['FREEBUFF_CONFIG_DIR'] = str(work.parent / 'test-profile')
subprocess.run(['bun', 'run', '--cwd', 'cli', 'prebuild:agents'], cwd=work, env=environment, check=True)
subprocess.run(['bun', 'test', 'cli/src/hooks/__tests__/use-agent-validation.test.ts',
                'cli/src/__tests__/bundled-agents-validation.test.ts', 'sdk/src/__tests__/validate-agents.test.ts'],
               cwd=work, env=environment, check=True)
subprocess.run(['bun', 'freebuff/cli/build.ts', '0.2.36+monocode.1'], cwd=work, env=environment, check=True)
output.mkdir(parents=True, exist_ok=True)
for name in ('freebuff', 'tree-sitter.wasm'):
    shutil.copy2(work / 'cli/bin' / name, output / name)
subprocess.run(['codesign', '--force', '--sign', '-', str(output / 'freebuff')], check=True)
subprocess.run(['codesign', '--verify', '--strict', str(output / 'freebuff')], check=True)
print(f'Built {output / "freebuff"}; retained source at {work}')
