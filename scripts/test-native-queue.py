#!/usr/bin/env python3
"""Run the real conversation queue against a hermetic CLI, without inference.

Build the GPUI test binary first, then pass its path as the only argument.
"""
import os
from pathlib import Path
import subprocess
import sys
import tempfile


PROVIDER = r'''#!/usr/bin/env python3
import json,sys
from pathlib import Path
def send(value): print(json.dumps(value),flush=True)
for line in sys.stdin:
    request=json.loads(line)
    method=request.get('method')
    if method=='initialize': send({'id':request['id'],'result':{}})
    elif method in ('thread/start','thread/resume'):
        send({'id':request['id'],'result':{'thread':{'id':'queue-smoke-thread'}}})
    elif method=='turn/start':
        text=''.join(part.get('text','') for part in request['params']['input'])
        assert text in ('first prompt','billion?'), 'Unexpected inference input'
        with Path('accepted-prompts').open('a') as output: output.write(text+'\n')
        send({'id':request['id'],'result':{'turn':{'id':'turn-'+text}}})
        send({'method':'item/agentMessage/delta','params':{'itemId':'answer','delta':'Done'}})
        send({'method':'turn/completed','params':{'turn':{'status':'completed'}}})
        break
    elif 'id' in request:
        send({'id':request['id'],'result':{}})
'''


def main():
    if len(sys.argv) != 2:
        raise SystemExit("Usage: test-native-queue.py GPUI_TEST_BINARY")
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="monocode-queue-test-") as directory:
        fixture = Path(directory) / "queue-smoke-provider"
        fixture.write_text(PROVIDER)
        fixture.chmod(0o700)
        environment = dict(os.environ)
        environment["MONOCODE_CODEX_BINARY"] = str(fixture)
        subprocess.run([
            str(binary),
            "conversation::follow_up::tests::queued_prompt_runs_after_normal_completion_without_resume",
            "--ignored", "--exact", "--test-threads=1",
        ], env=environment, check=True, timeout=60)


if __name__ == "__main__":
    main()
