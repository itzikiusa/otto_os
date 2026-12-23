#!/usr/bin/env python3
"""usage: serve.py PROGRAM ROUTES.tsv TRUTH.json FRAMEWORK VERSION HOW [routes_to_truth.py options]

Starts PROGRAM with PORT set to a free loopback port (it writes ROUTES.tsv itself before it listens),
waits until it answers, runs routes_to_truth.py against it and stops it."""
import os
import shlex
import socket
import subprocess
import sys
import time

here = os.path.dirname(os.path.abspath(__file__))
with socket.socket() as s:
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
server = subprocess.Popen(shlex.split(sys.argv[1]), env={**os.environ, "PORT": str(port), "HOST": "127.0.0.1"}, start_new_session=True)
try:
    for _ in range(int(os.environ.get("SERVE_WAIT", "60")) * 5):
        if server.poll() is not None:
            sys.exit(f"the server stopped with {server.returncode}")
        try:
            socket.create_connection(("127.0.0.1", port), 1).close()
            break
        except OSError:
            time.sleep(0.2)
    else:
        sys.exit("the server does not answer")
    before = os.environ.get("SERVE_LIST")
    if before:
        subprocess.check_call(before, shell=True, env={**os.environ, "PORT": str(port)})
    code = subprocess.call([sys.executable, os.path.join(here, "routes_to_truth.py"), *sys.argv[2:], "--base", f"http://127.0.0.1:{port}"])
    if code == 0 and os.environ.get("PROVE"):
        # The list was written by hand: the running program has to confirm it.
        code = subprocess.call([sys.executable, os.path.join(here, "prove.py"), sys.argv[3], f"http://127.0.0.1:{port}"])
finally:
    try:
        os.killpg(server.pid, 9)
    except ProcessLookupError:
        pass
sys.exit(code)
