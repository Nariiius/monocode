#!/usr/bin/env python3
"""Exercise saved /btw Retry through the real transport, without inference."""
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
    elif method=='thread/start':
        params=request['params']
        assert params['model']=='gpt-6.1-sol', 'Harness prefix leaked into model'
        assert params['ephemeral'] is True
        assert params['sandbox']=='read-only'
        assert params['approvalPolicy']=='never'
        send({'id':request['id'],'result':{'thread':{'id':'isolated-side-thread'}}})
    elif method=='thread/resume':
        raise AssertionError('Side questions must never resume the parent')
    elif method=='turn/start':
        params=request['params']
        assert params['threadId']=='isolated-side-thread'
        assert params['model']=='gpt-6.1-sol'
        assert params['effort']=='xhigh'
        prompt=''.join(part.get('text','') for part in params['input'])
        assert prompt.count('user: Side question')==1, 'Retry duplicated the question'
        assert 'User: main' in prompt
        Path('accepted-side-question').write_text('gpt-6.1-sol\n')
        send({'id':request['id'],'result':{'turn':{'id':'side-turn'}}})
        send({'method':'item/agentMessage/delta','params':{'itemId':'answer','delta':'Side answer'}})
        send({'method':'turn/completed','params':{'turn':{'status':'completed'}}})
        break
    elif 'id' in request:
        send({'id':request['id'],'result':{}})
'''


def main():
    if len(sys.argv) != 2:
        raise SystemExit("Usage: test-native-btw.py GPUI_TEST_BINARY")
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="monocode-side-test-") as directory:
        fixture = Path(directory) / "side-smoke-provider"
        fixture.write_text(PROVIDER)
        fixture.chmod(0o700)
        environment = dict(os.environ)
        environment["MONOCODE_CODEX_BINARY"] = str(fixture)
        subprocess.run([
            str(binary),
            "conversation::btw::tests::restored_side_question_retries_with_native_model_and_isolated_context",
            "--ignored", "--exact", "--test-threads=1",
        ], env=environment, check=True, timeout=60)


if __name__ == "__main__":
    main()
