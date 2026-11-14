#!/usr/bin/env python3
"""Exercise Monocode-owned goal continuation with a hermetic Pi RPC process."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

PROVIDER = r'''#!/usr/bin/env python3
import json,re,sys
from pathlib import Path
def send(value): print(json.dumps(value),flush=True)
for line in sys.stdin:
    request=json.loads(line)
    command=request.get('type')
    response={'type':'response','command':command,'id':request.get('id'),'success':True,'data':{}}
    if command=='get_state':
        response['data']={'sessionId':'host-goal-session','goal':None,'model':{'provider':'fixture','id':'model','contextWindow':200000}}
    elif command=='get_commands':
        response['data']={'commands':[]}
    elif command=='get_available_models':
        response['data']={'models':[]}
    elif command=='set_model':
        response['data']={'provider':request['provider'],'id':request['modelId']}
    elif command=='set_thinking_level':
        pass
    elif command=='prompt':
        text=request['message']
        assert 'Finish the hermetic objective' in text
        assert not text.startswith('/goal'), 'Provider has no native /goal API'
        goal_id=re.search(r'Goal ID: ([^\n]+)',text).group(1)
        saved=Path('goal-id')
        if saved.exists(): assert saved.read_text()==goal_id
        else: saved.write_text(goal_id)
        counter=Path('turn-count')
        turn=int(counter.read_text())+1 if counter.exists() else 1
        assert turn<=3, 'Controller did not stop after completion'
        counter.write_text(str(turn))
        if turn==2: assert 'Controller feedback' in text, 'Missing-report repair was not supplied'
        if turn==3: assert 'Second step verified' in text, 'Prior progress was lost'
        send(response)
        send({'type':'message_start','message':{'role':'assistant'}})
        if turn==1:
            answer='Inspected the fixture; more work remains.'
        else:
            answer='MONOCODE_GOAL_RESULT '+json.dumps({
                'goal_id':goal_id,'status':'complete' if turn==3 else 'continue',
                'progress':'All fixture steps verified' if turn==3 else 'Second step verified',
                'evidence':['Hermetic fixture verification passed']})
        send({'type':'message_update','assistantMessageEvent':{'type':'text_delta','delta':answer}})
        send({'type':'message_end','message':{'role':'assistant','stopReason':'stop'}})
        send({'type':'agent_end'})
        continue
    elif command=='get_session_stats':
        send(response)
        break
    else:
        raise AssertionError('Unexpected RPC operation: '+str(command))
    send(response)
'''

def main():
    if len(sys.argv) != 2:
        raise SystemExit("Usage: test-native-goal.py GPUI_TEST_BINARY")
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="monocode-host-goal-") as directory:
        fixture = Path(directory) / "goal-smoke-provider"
        fixture.write_text(PROVIDER)
        fixture.chmod(0o700)
        environment = dict(os.environ)
        environment["MONOCODE_PI_BINARY"] = str(fixture)
        subprocess.run([
            str(binary),
            "conversation::goal::tests::provider_without_native_goal_is_driven_until_complete",
            "--ignored", "--exact", "--test-threads=1",
        ], env=environment, check=True, timeout=60)

if __name__ == "__main__":
    main()
