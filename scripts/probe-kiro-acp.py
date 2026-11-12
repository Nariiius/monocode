#!/usr/bin/env python3
"""Probe Kiro's V3 ACP connection without sending prompts or starting login."""
import argparse
import json
from pathlib import Path
import queue
import subprocess
import threading
import time


def probe(binary, cwd, session=False):
    process = subprocess.Popen(
        [binary, 'acp', '--agent-engine=v3', '--auth-method=cli'],
        cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, text=True,
    )
    inbox = queue.Queue()

    def read():
        for line in process.stdout:
            try:
                inbox.put(json.loads(line))
            except json.JSONDecodeError:
                continue
        inbox.put(None)

    threading.Thread(target=read, daemon=True).start()

    def request(identifier, method, params):
        process.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': identifier,
                                       'method': method, 'params': params}) + '\n')
        process.stdin.flush()
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            response = inbox.get(timeout=max(0.01, deadline - time.monotonic()))
            if response is None:
                raise RuntimeError('Kiro exited before answering')
            if response.get('method') and 'id' in response:
                process.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': response['id'],
                    'error': {'code': -32601, 'message': 'Probe does not implement client methods'}}) + '\n')
                process.stdin.flush()
            elif response.get('id') == identifier:
                return response
        raise RuntimeError('Kiro ACP request timed out')

    try:
        response = request(1, 'initialize', {
            'protocolVersion': 1,
            'clientInfo': {'name': 'monocode', 'version': '0.16.0'},
            'clientCapabilities': {'fs': {'readTextFile': False, 'writeTextFile': False},
                                   'terminal': False},
        })
        if response.get('error'):
            raise RuntimeError(response['error'].get('message', 'ACP initialization failed'))
        result = response['result']
        report = {'connected': True, 'protocolVersion': result.get('protocolVersion'),
                  'agent': result.get('agentInfo'),
                  'authMethods': [method.get('id') for method in result.get('authMethods', [])]}
        if session:
            response = request(2, 'session/new', {'cwd': str(Path(cwd).resolve()), 'mcpServers': []})
            if response.get('error'):
                report['sessionError'] = response['error'].get('message', 'Session creation failed')
                report['sessionErrorCode'] = response['error'].get('code')
            else:
                report['sessionCreated'] = True
                report['configOptions'] = [
                    {'id': option['id'], 'name': option.get('name'), 'type': option.get('type')}
                    for option in response['result'].get('configOptions', [])
                ]
        return report
    finally:
        process.terminate()
        try:
            process.wait(timeout=3)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
        process.stdin.close()
        process.stdout.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', default='kiro-cli')
    parser.add_argument('--cwd', default=str(Path.cwd()))
    parser.add_argument('--session', action='store_true', help='Also test session creation; requires Kiro login')
    args = parser.parse_args()
    try:
        result = probe(args.binary, args.cwd, args.session)
    except (OSError, RuntimeError, queue.Empty) as error:
        print(json.dumps({'connected': False, 'error': str(error) or 'Timed out'}))
        return 1
    print(json.dumps(result, indent=2))
    return 0 if 'sessionError' not in result else 2


if __name__ == '__main__':
    raise SystemExit(main())
