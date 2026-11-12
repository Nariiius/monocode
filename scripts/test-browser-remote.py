"""Smoke the native remote adapter against disposable headless Chrome only."""
import http.server, os, pathlib, subprocess, tempfile, threading, time
root=pathlib.Path(__file__).resolve().parents[1]
fixture=b'''<!doctype html><title>Remote fixture</title><input id="name"><button id="apply" onclick="document.querySelector('output').textContent=document.querySelector('#name').value">Apply</button><output></output>'''
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200);self.send_header('Content-Type','text/html');self.end_headers();self.wfile.write(fixture)
    def log_message(self,*args): pass
subprocess.run(['cargo','build','--locked','--manifest-path','crates/monocode-gpui/Cargo.toml','-p','monocode-core','--example','browser_remote_smoke','--profile','native-dev'],cwd=root,check=True)
chrome='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
with tempfile.TemporaryDirectory(prefix='monocode-remote-smoke-') as profile:
    server=http.server.ThreadingHTTPServer(('127.0.0.1',0),Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    process=subprocess.Popen([chrome,'--headless=new','--no-first-run','--no-default-browser-check','--remote-debugging-port=0','--user-data-dir='+profile,'about:blank'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
    try:
        port_file=pathlib.Path(profile)/'DevToolsActivePort'
        deadline=time.monotonic()+20
        while not port_file.exists():
            if process.poll() is not None or time.monotonic()>deadline: raise RuntimeError('Disposable Chrome did not start')
            time.sleep(.05)
        lines=port_file.read_text().splitlines()
        endpoint='ws://127.0.0.1:'+lines[0]+lines[1]
        subprocess.run([str(root/'crates/monocode-gpui/target/native-dev/examples/browser_remote_smoke'),endpoint,'http://127.0.0.1:'+str(server.server_port)],cwd=root,check=True,timeout=90)
    finally:
        server.shutdown();process.terminate()
        try: process.wait(timeout=5)
        except subprocess.TimeoutExpired: process.kill();process.wait()
