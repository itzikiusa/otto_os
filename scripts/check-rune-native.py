#!/usr/bin/env python3
"""Exercise isolated Rune windows on macOS, without launching Otto or ottod.

Build with cargo build --manifest-path apps/desktop/src-tauri/Cargo.toml
--locked --examples. The SPA and media probes have their own fixture runners.
"""

import hashlib
import http.server
import os
from pathlib import Path
import platform
import ssl
import subprocess
import sys
import tempfile
import threading


EXAMPLES = Path(__file__).resolve().parents[1] / 'apps/desktop/src-tauri/target/debug/examples'


def run(name, *args):
    binary = EXAMPLES / f'{name}_probe'
    if not binary.is_file():
        sys.exit(f'Build the native examples first. Missing {binary}')
    print(f'Running {name}', flush=True)
    with tempfile.TemporaryDirectory(prefix='otto-rune-') as home:
        env = dict(os.environ, HOME=home, OTTO_HOME=home, OTTO_DATA_DIR=home,
                   OTTO_E2E_REQUIRE_FAKES='1', OTTO_SECRETS='file')
        subprocess.run([binary, *args], cwd=home, env=env, timeout=60, check=True)


class Health(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != '/api/v1/health':
            self.send_error(404)
            return
        body = b'{"ok":true}'
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def pair():
    # Present a throwaway certificate on an ephemeral loopback listener. The
    # example uses Otto's actual WebKit certificate and page-commit callbacks.
    with tempfile.TemporaryDirectory(prefix='otto-pair-') as scratch:
        cert = Path(scratch) / 'cert.pem'
        key = Path(scratch) / 'key.pem'
        subprocess.run(['openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-sha256',
                        '-days', '1', '-nodes', '-subj', '/CN=127.0.0.1',
                        '-keyout', key, '-out', cert], check=True, cwd=scratch,
                       stderr=subprocess.PIPE)
        pin = hashlib.sha256(ssl.PEM_cert_to_DER_cert(cert.read_text())).hexdigest()
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(cert, key)
        with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Health) as server:
            server.socket = context.wrap_socket(server.socket, server_side=True)
            worker = threading.Thread(target=server.serve_forever, daemon=True)
            worker.start()
            try:
                run('remote_pair', f'https://127.0.0.1:{server.server_port}', pin)
            finally:
                server.shutdown()
                worker.join()


if __name__ == '__main__':
    if sys.platform != 'darwin':
        sys.exit('Native desktop probes require macOS.')
    for example in ('bridge', 'pane_reparent', 'pane_lifecycle', 'host_room_native', 'visibility'):
        run(example)
    if int(platform.mac_ver()[0].split('.')[0]) >= 14:
        run('remote_profile')
    else:
        print('Skipping persistent remote profiles which require macOS 14.')
    pair()
    print('Rune native probes passed.')
