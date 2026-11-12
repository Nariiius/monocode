"""Hermetic local-kernel smoke test. Pass a disposable venv's Python path."""
import json, os, pathlib, queue, subprocess, sys, tempfile, threading, time
python = sys.argv[1]
worker = pathlib.Path(__file__).resolve().parents[1] / "crates/monocode-core/src/documents/kernel.py"
with tempfile.TemporaryDirectory(prefix="monocode-kernel-") as directory:
    env = dict(os.environ, JUPYTER_CONFIG_DIR=directory, JUPYTER_DATA_DIR=directory, JUPYTER_RUNTIME_DIR=directory)
    child = subprocess.Popen([python, "-u", "-c", worker.read_text(), "python3"], cwd=directory, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    events = queue.Queue()
    def read():
        for line in child.stdout:
            try: events.put(json.loads(line))
            except ValueError: pass
    threading.Thread(target=read, daemon=True).start()
    def send(**value):
        child.stdin.write(json.dumps(value) + "\n")
        child.stdin.flush()
    def until(predicate, timeout=45):
        end = time.monotonic() + timeout
        found = []
        while time.monotonic() < end:
            value = events.get(timeout=max(.01, end-time.monotonic()))
            found.append(value)
            if value.get("type") == "error": raise AssertionError(value)
            if predicate(value): return found
        raise AssertionError(found)
    try:
        until(lambda v: v.get("type") == "ready")
        send(command="execute", id="first", code="value = 41\nprint('stored')")
        until(lambda v: v.get("type") == "finished" and v.get("id") == "first")
        send(command="execute", id="second", code="value + 1")
        output = until(lambda v: v.get("type") == "finished" and v.get("id") == "second")
        assert any(v.get("content", {}).get("data", {}).get("text/plain") == "42" for v in output), output
        send(command="execute", id="interrupt", code="import time\ntime.sleep(60)")
        until(lambda v: v.get("type") == "running" and v.get("id") == "interrupt")
        time.sleep(.3)
        send(command="interrupt")
        output = until(lambda v: v.get("type") == "finished" and v.get("id") == "interrupt", timeout=15)
        assert any(v.get("kind") == "error" and v.get("content", {}).get("ename") == "KeyboardInterrupt" for v in output), output
        send(command="shutdown")
        child.wait(timeout=15)
        assert child.returncode == 0, child.stderr.read()
        print("PASS: persistent Python state, execution output, interrupt and shutdown")
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()
