import http.server, sys, os, urllib.parse
root = sys.argv[1]
class H(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *a, **k): super().__init__(*a, directory=root, **k)
    def do_POST(self):
        q = urllib.parse.urlparse(self.path)
        name = urllib.parse.parse_qs(q.query).get('name', ['x'])[0]
        name = ''.join(c for c in name if c.isalnum() or c in '-_')
        body = self.rfile.read(int(self.headers.get('Content-Length', 0)))
        open(os.path.join(root, 'report-' + name + '.json'), 'wb').write(body)
        self.send_response(200); self.send_header('Content-Length', '2'); self.end_headers(); self.wfile.write(b'ok')
    def log_message(self, *a): pass
http.server.ThreadingHTTPServer(('127.0.0.1', 8765), H).serve_forever()
