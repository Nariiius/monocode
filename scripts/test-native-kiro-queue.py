#!/usr/bin/env python3
"""Verify reordered Kiro follow-ups over a the same hermetic ACP session."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

PROVIDER = r'''#!/usr/bin/env python3
import json,os,sys
from pathlib import Path
def send(value): print(json.dumps(value),flush=True)
for line in sys.stdin:
    request=json.loads(line)
    method=request.get('method')
    result={}
    if method=='initialize':
        result={'protocolVersion':1,'agentCapabilities':{'loadSession':True}}
    elif method in ('session/new','session/load'):
        if method=='session/load': assert request['params']['sessionId']=='kiro-queue-session'
        with Path('session-routes').open('a') as output: output.write(method+'\n')
        result={'sessionId':'kiro-queue-session','configOptions':[]}
    elif method in ('session/set_config_option','session/set_mode','session/set_model'):
        pass
    elif method=='session/prompt':
        assert request['params']['sessionId']=='kiro-queue-session'
        text=''.join(part.get('text','') for part in request['params']['prompt']).strip().splitlines()[-1]
        assert text in ('first','second','third','fourth'), 'Unexpected prompt: '+text
        with Path('accepted-prompts').open('a') as output: output.write(text+'\n')
        with Path('prompt-processes').open('a') as output: output.write(str(os.getpid())+'\n')
        send({'jsonrpc':'2.0','method':'session/update','params':{
            'sessionId':'kiro-queue-session','update':{
                'sessionUpdate':'agent_message_chunk','content':{'type':'text','text':'Completed '+text}}}})
        result={'stopReason':'end_turn'}
    elif method=='session/cancel':
        continue
    else:
        raise AssertionError('Unexpected Kiro operation: '+str(method))
    if 'id' in request: send({'jsonrpc':'2.0','id':request['id'],'result':result})
'''

def main():
    if len(sys.argv) != 2:
        raise SystemExit("Usage: test-native-kiro-queue.py GPUI_TEST_BINARY")
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="monocode-kiro-queue-") as directory:
        fixture = Path(directory) / "kiro-queue-provider"
        fixture.write_text(PROVIDER)
        fixture.chmod(0o700)
        environment = dict(os.environ)
        environment["MONOCODE_KIRO_BINARY"] = str(fixture)
        subprocess.run([
            str(binary),
            "conversation::follow_up::tests::kiro_runs_reordered_queue_in_the_same_session",
            "--ignored", "--exact", "--test-threads=1",
        ], env=environment, check=True, timeout=60)

if __name__ == "__main__":
    main()
