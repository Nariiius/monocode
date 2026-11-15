#!/usr/bin/env python3
"""Exercise Codex chat -> edit -> resend -> native fork without inference."""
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
 v=json.loads(line); method=v.get('method')
 if method=='initialize': send({'id':v['id'],'result':{}})
 elif method in ('thread/start','thread/resume'):
  send({'id':v['id'],'result':{'thread':{'id':'workflow-source','turns':[]}}})
 elif method=='turn/start':
  prompt=''.join(part.get('text','') for part in v['params']['input'])
  edited='EDITED_REQUEST' in prompt or 'PHONE_REPLACEMENT' in prompt
  assert edited or 'ORIGINAL_REQUEST' in prompt
  if edited: assert Path('reverted').is_file(), 'Edited prompt sent without a confirmed rewind'
  turn='edited-turn' if edited else 'original-turn'
  send({'id':v['id'],'result':{'turn':{'id':turn}}})
  send({'method':'item/started','params':{'item':{'type':'commandExecution','id':'tool','command':'printf fixture','status':'inProgress'}}})
  send({'method':'item/completed','params':{'item':{'type':'commandExecution','id':'tool','command':'printf fixture','aggregatedOutput':'fixture','exitCode':0,'status':'completed'}}})
  send({'method':'item/agentMessage/delta','params':{'itemId':'answer','delta':'Fixture answer'}})
  send({'method':'turn/completed','params':{'turn':{'status':'completed'}}})
  break
 elif method=='thread/revert':
  assert v['params']['threadId']=='workflow-source'
  assert v['params']['beforeTurnId']=='original-turn'
  Path('reverted').write_text('confirmed')
  send({'id':v['id'],'result':{}})
  break
 elif method=='thread/fork':
  assert v['params']['threadId']=='workflow-source'
  assert Path('reverted').is_file()
  send({'id':v['id'],'result':{'thread':{'id':'workflow-child'}}})
  break
 elif 'id' in v: send({'id':v['id'],'result':{}})
'''

def main():
    if len(sys.argv) != 2:
        raise SystemExit("Usage: test-native-codex-workflows.py GPUI_TEST_BINARY")
    binary = Path(sys.argv[1]).resolve(strict=True)
    tests = [
        "mobile_edit_rewinds_and_resubmits_through_the_native_provider",
        "completed_codex_chat_edits_resends_and_forks_using_the_shared_store",
        "retry_rewinds_the_backend_and_resubmits_the_original_request",
    ]
    for test in tests:
        with tempfile.TemporaryDirectory(prefix="monocode-codex-workflow-") as directory:
            fixture = Path(directory) / "codex-workflow-provider"
            fixture.write_text(PROVIDER)
            fixture.chmod(0o700)
            environment = dict(os.environ)
            environment["MONOCODE_CODEX_BINARY"] = str(fixture)
            subprocess.run([
                str(binary), "conversation::edit_last_turn::tests::" + test,
                "--ignored", "--exact", "--test-threads=1",
            ], env=environment, check=True, timeout=60)

if __name__ == "__main__":
    main()
