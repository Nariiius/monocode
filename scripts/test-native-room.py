#!/usr/bin/env python3
"""Exercise shared rooms with Codex and OMP's real adapters, without model requests."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

PROVIDER = r'''#!/usr/bin/env python3
import json,sys,uuid
def send(value): print(json.dumps(value),flush=True)
omp='--mode' in sys.argv
model={'provider':'openrouter','id':'free','name':'Free Models Router','contextWindow':200000}
for line in sys.stdin:
 v=json.loads(line); method=v.get('method'); kind=v.get('type'); ident=v.get('id')
 if omp:
  data={}
  if kind=='get_state': data={'sessionId':'omp-fixture','model':model,'todoPhases':[]}
  elif kind=='get_available_models': data={'models':[model]}
  elif kind=='set_model': data=model
  elif kind=='prompt':
   delegated=v['message'].rsplit('END ROOM CONTEXT',1)[-1].strip().endswith('ROOM_DELEGATED_QUESTION')
   addressed='ROOM_ADDRESSED' in v['message'] or delegated
   if addressed:
    assert '--no-tools' not in sys.argv
   else:
    assert '--no-tools' in sys.argv and '--no-extensions' in sys.argv
   assert 'plum' in v['message']
   send({'type':'response','id':ident,'command':kind,'success':True})
   send({'type':'message_start','message':{'role':'assistant'}})
   reply='ROOM_DELEGATED_REPLY plum' if delegated else ('ROOM_ADDRESSED plum' if addressed else 'plum')
   send({'type':'message_update','assistantMessageEvent':{'type':'text_delta','delta':reply}})
   send({'type':'agent_end','messages':[]})
   send({'type':'session_settled'})
   continue
  send({'type':'response','id':ident,'command':kind,'success':True,'data':data})
 elif method=='initialize': send({'id':ident,'result':{}})
 elif method in ('thread/start','thread/resume'):
  send({'id':ident,'result':{'thread':{'id':v.get('params',{}).get('threadId') or 'codex-'+str(uuid.uuid4()),'turns':[]}}})
 elif method=='model/list':
  send({'id':ident,'result':{'data':[{'id':'gpt-6-luna','model':'gpt-6-luna','displayName':'GPT-6-Luna','isDefault':True,'supportedReasoningEfforts':[{'reasoningEffort':'low','description':'low'}],'defaultReasoningEffort':'low'}]}})
 elif method=='turn/start':
  prompt=''.join(p.get('text','') for p in v['params']['input'])
  current=prompt.rsplit('END ROOM CONTEXT',1)[-1]
  if 'answered the work you handed over:' in current and 'ROOM_DELEGATED_REPLY plum' in current:
   answer='ROOM_DELEGATION_COMPLETE plum'
  elif current.strip().splitlines()[-1].startswith('ROOM_DELEGATE '):
   target=current.strip().splitlines()[-1].split()[-1]
   answer='MONOCODE_HANDOFF '+json.dumps({'agent':target,'message':'ROOM_DELEGATED_QUESTION'})
  elif 'ROOM_RETURNED' in prompt:
   assert 'plum' in prompt and 'ROOM_ADDRESSED' in prompt
   answer='ROOM_RETURNED plum'
  elif 'ROOM_INTEGRATED' in prompt:
   assert 'plum' in prompt and 'Agent exchanges since your last catch-up' in prompt
   answer='ROOM_INTEGRATED plum'
  else:
   assert 'ROOM_BASELINE' in prompt
   answer='ROOM_BASELINE'
  send({'id':ident,'result':{'turn':{'id':'turn-'+str(uuid.uuid4())}}})
  send({'method':'item/agentMessage/delta','params':{'itemId':'answer','delta':answer}})
  send({'method':'turn/completed','params':{'turn':{'status':'completed'}}})
 elif ident is not None: send({'id':ident,'result':{}})
'''

def main():
    if len(sys.argv) not in (2, 3) or (len(sys.argv) == 3 and sys.argv[2] != "--live"):
        raise SystemExit("Usage: test-native-room.py GPUI_TEST_BINARY [--live]")
    live = len(sys.argv) == 3
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="monocode-room-provider-") as directory:
        fixture = Path(directory) / "room-smoke-provider"
        fixture.write_text(PROVIDER)
        fixture.chmod(0o700)
        environment = {key: value for key, value in os.environ.items()
                       if not key.startswith("MONOCODE_TASK_") and key != "MONOCODE_ROOM_LIVE"}
        if live:
            environment["MONOCODE_ROOM_LIVE"] = "1"
            environment["MONOCODE_ROOM_TEST_EXE"] = str(binary.parents[1] / "monocode-gpui")
        else:
            environment["MONOCODE_CODEX_BINARY"] = str(fixture)
            environment["MONOCODE_OMP_BINARY"] = str(fixture)
        result = subprocess.run([str(binary), "conversation::room::tests::shared_room_round_trip",
                        "--ignored", "--exact", "--test-threads=1"],
                       env=environment, capture_output=True, text=True, timeout=240 if live else 120)
        print(result.stdout, end="")
        print(result.stderr, end="", file=sys.stderr)
        result.check_returncode()
        if "1 passed" not in result.stdout:
            raise SystemExit("Room round-trip test was not executed")

if __name__ == "__main__":
    main()
