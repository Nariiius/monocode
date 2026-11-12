"""Private JSONL adapter to the selected local Jupyter kernel. No shell/eval RPC."""
import json, sys, threading, queue, time
lock = threading.Lock()
def emit(value):
    with lock:
        print(json.dumps(value), flush=True)
try:
    from jupyter_client import KernelManager
    from jupyter_client.kernelspec import KernelSpecManager
except ImportError:
    emit({"type":"error", "error":"Jupyter is not installed in this Python environment. Install jupyter_client and ipykernel in your selected environment, then restart."})
    sys.exit(1)
try:
    specs = KernelSpecManager().find_kernel_specs()
    emit({"type":"environments", "kernels":list(specs)})
    km = KernelManager(kernel_name=sys.argv[1] if len(sys.argv)>1 else "python3")
    km.start_kernel()
    kc = km.client()
    kc.start_channels()
    kc.wait_for_ready(timeout=30)
except Exception as e:
    emit({"type":"error", "error":str(e)})
    sys.exit(1)
jobs = queue.Queue()
def run():
    while True:
        job = jobs.get()
        if job is None: return
        ident = job.get("id")
        try:
            request = kc.execute(job.get("code", ""), stop_on_error=True, allow_stdin=False)
            emit({"type":"running", "id":ident})
            while True:
                message = kc.get_iopub_msg(timeout=3600)
                if message.get("parent_header", {}).get("msg_id") != request: continue
                kind, content = message["msg_type"], message["content"]
                if kind == "status" and content.get("execution_state") == "idle": break
                if kind in ("stream", "display_data", "execute_result", "error", "clear_output", "execute_input"):
                    emit({"type":"output", "id":ident, "kind":kind, "content":content})
            emit({"type":"finished", "id":ident})
        except Exception as e:
            emit({"type":"error", "id":ident, "error":str(e)})
threading.Thread(target=run, daemon=True).start()
emit({"type":"ready", "kernel":km.kernel_name})
try:
    for line in sys.stdin:
        command = json.loads(line)
        if command.get("command") == "execute": jobs.put(command)
        elif command.get("command") == "interrupt": km.interrupt_kernel()
        elif command.get("command") == "restart":
            km.interrupt_kernel()
            while not jobs.empty():
                try: jobs.get_nowait()
                except queue.Empty: break
            km.restart_kernel(now=True)
            emit({"type":"ready", "kernel":km.kernel_name})
        elif command.get("command") == "shutdown": break
finally:
    kc.stop_channels()
    km.shutdown_kernel(now=True)
