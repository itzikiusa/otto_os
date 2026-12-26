"""Pages for browser_page.m, on 127.0.0.1 only: plain on 38471, TLS on 38472.

usage: server.py <folder with cert.pem and key.pem>
"""

import base64
import http.server
import ssl
import sys
import threading
import time

SIGNED_IN = "Basic " + base64.b64encode(b"sam:pw").decode()

PAGES = {
    "/child": "<title>child</title><script>opener && opener.postMessage('hi ' + !!opener, '*')</script>",
    "/tall": "<title>tall</title><body style='height:6000px'><input id=i>needle in text</body>",
    "/spoof": "<title>spoof</title>made up<script>const go = () => { location.href = 'http://localhost:38471/slow' }</script>",
    "/links": "<title>links</title><a id=file href=/file.zip>file</a><a id=nothing href=/204>nothing</a><a id=slow href=http://localhost:38471/slow>slow</a>",
    # What React does: every keystroke is written back into the value attribute.
    "/react": "<title>react</title><input id=i><div id=e contenteditable></div>"
              "<script>i.oninput = () => i.setAttribute('value', i.value)</script>",
    # An editor that takes each keystroke out of a hidden field into its own model.
    "/editor": "<title>editor</title><textarea id=i></textarea><script>i.oninput = () => { i.value = '' }</script>",
    # Draws its own text: there is no field for the keys to go to.
    "/canvas": "<title>canvas</title><body><canvas id=c></canvas><script>var drawn = ''; onkeydown = e => { drawn += e.key }</script>",
    "/busy": "<title>busy</title><script>const spin = () => setTimeout(() => { for (;;); }, 50)</script>",
    "/title": "<title>x</title><script>document.title = 'bad \\ud800 title'</script>",
    "/auto": "<title>auto</title><script>window.r = String(window.open('/child'))</script>",
}
HOME = "<title>home</title><link rel=icon href=/icon.png>home<script>onmessage = e => window.msg = e.data</script>"


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, body, status=200, kind="text/html", headers=()):
        data = body.encode() if isinstance(body, str) else body
        self.send_response(status)
        self.send_header("Content-Type", kind)
        for name, value in headers:
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/auth":
            if self.headers.get("Authorization") == SIGNED_IN:
                self.answer("<title>in</title>welcome")
            else:
                self.answer("<title>no</title>denied", 401, headers=[("WWW-Authenticate", 'Basic realm="Lab"')])
        elif path == "/file.zip":
            self.answer(b"x" * 70000, kind="application/zip")
        elif path == "/slow":
            # Long enough that no check ever sees it arrive.
            time.sleep(20)
            self.answer("<title>slow</title>slow")
        elif path == "/204":
            self.send_response(204)
            self.end_headers()
        elif path == "/drip.bin":
            # Two of these run side by side in one check.
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Length", "40000")
            self.end_headers()
            for _ in range(4):
                self.wfile.write(b"y" * 10000)
                self.wfile.flush()
                time.sleep(0.3)
        elif path == "/report":
            self.answer("a,b", kind="text/csv", headers=[("Content-Disposition", 'attachment; filename="report.csv"')])
        elif path == "/icon.png":
            self.answer(b"\x89PNG" + b"0" * 50, kind="image/png")
        else:
            self.answer(PAGES.get(path, HOME))


def serve(port, folder=None):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
    if folder:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(f"{folder}/cert.pem", f"{folder}/key.pem")
        server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()


serve(38471)
serve(38472, sys.argv[1])
print("ready", flush=True)
threading.Event().wait()
