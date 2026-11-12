#!/usr/bin/env python3
"""Run native Team -> agent -> returned report with no model/network requests."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

PROVIDER = r'''#!/usr/bin/env python3
import json,sys,uuid
def send(value): print(json.dumps(value),flush=True)
for line in sys.stdin:
 v=json.loads(line); method=v.get('method')
 if method=='initialize': send({'id':v['id'],'result':{}})
 elif method in ('thread/start','thread/resume'):
  thread=v.get('params',{}).get('threadId') or 'team-'+str(uuid.uuid4())
  send({'id':v['id'],'result':{'thread':{'id':thread,'turns':[]}}})
 elif method=='model/list':
  send({'id':v['id'],'result':{'data':[{'id':'gpt-6.1-sol','model':'gpt-6.1-sol','displayName':'Fixture model','isDefault':True}]}})
 elif method=='turn/start':
  prompt=''.join(p.get('text','') for p in v['params']['input'])
  if '[Agent result: session ' in prompt:
   assert 'Concrete teammate finding' in prompt
   answer='Integrated team result'
  elif 'Recent conversation context (reference only):' in prompt:
   assert 'TEAM_MAIN_REQUEST' in prompt
   answer='Concrete teammate finding'
  else:
   assert 'TEAM_MAIN_REQUEST' in prompt
   answer='Main baseline'
  send({'id':v['id'],'result':{'turn':{'id':'turn-'+str(uuid.uuid4())}}})
  send({'method':'item/agentMessage/delta','params':{'itemId':'answer','delta':answer}})
  send({'method':'turn/completed','params':{'turn':{'status':'completed'}}})
  break
 elif 'id' in v: send({'id':v['id'],'result':{}})
'''


def main():
    if len(sys.argv) != 2:
        raise SystemExit("Usage: test-native-team.py GPUI_TEST_BINARY")
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="monocode-team-") as directory:
        fixture = Path(directory) / "team-smoke-provider"
        fixture.write_text(PROVIDER)
        fixture.chmod(0o700)
        environment = {key: value for key, value in os.environ.items()
                       if not key.startswith("MONOCODE_TASK_")}
        environment["MONOCODE_CODEX_BINARY"] = str(fixture)
        subprocess.run([
            str(binary),
            "shell::team::tests::team_review_returns_to_lead_without_consuming_its_draft",
            "--ignored", "--exact", "--test-threads=1",
        ], env=environment, check=True, timeout=90)


if __name__ == "__main__":
    main()
