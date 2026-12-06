"""Loopback-only package for the existing personal WebView2 acceptance."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread


@contextmanager
def updater_fixture():
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, _format, *args):
            pass

        def do_GET(self):
            requests.append(self.path)
            if self.path != '/f32-updater-fixture':
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header('Content-Length', '4')
            self.end_headers()
            self.wfile.write(b'test')

    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server.server_port, requests
        finally:
            server.shutdown()
            thread.join(timeout=5)


def updater_resource(page, port):
    return page.evaluate('port => window.__TAURI__.core.invoke("smoke_personal_update_resource", {port})', port)


def invoke_installer(page, rid):
    return page.evaluate('''async rid => {
      const core = window.__TAURI__.core;
      const events = [];
      const onEvent = new core.Channel(event => events.push(event));
      try {
        await core.invoke('plugin:updater|download_and_install', {rid, onEvent, timeout: 5000});
        return { error: null, events };
      } catch (error) {
        return { error: String(error), events };
      }
    }''', rid)
