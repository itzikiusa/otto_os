#!/usr/bin/env python3
"""Measure clean restart latency on a disposable profile. Never signal an installed daemon."""
import argparse
import contextlib
import http.client
import os
from pathlib import Path
import re
import socket
import sqlite3
import statistics
import subprocess
import tempfile
import time


def now():
    return time.monotonic_ns() / 1_000_000


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def ready(child, port):
    until = now() + 30_000
    while child.poll() is None and now() < until:
        try:
            with contextlib.closing(http.client.HTTPConnection("127.0.0.1", port, timeout=2)) as conn:
                conn.request("GET", "/api/v1/health")
                response = conn.getresponse()
                response.read()
                if response.status == 200:
                    return now()
        except OSError:
            pass
        time.sleep(0.002)
    raise RuntimeError("test daemon did not reach health")


def measure(binary, profile, env, port, settle):
    with tempfile.TemporaryFile() as log:
        start = now()
        with subprocess.Popen([binary], env=env, cwd=profile, stdout=log, stderr=log) as child:
            try:
                up = ready(child, port)
                with contextlib.closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as conn:
                    conn.request("GET", "/api/v1/meta")
                    response = conn.getresponse()
                    response.read()
                    if response.status != 200:
                        raise RuntimeError("test daemon could not return metadata")
                meta = now()
                time.sleep(settle)
            finally:
                stop = now()
                if child.poll() is None:
                    child.terminate()
                child.wait(timeout=35)
                end = now()
        log.seek(0)
        output = log.read().decode(errors="replace")
        phases = re.search(r"boot: ready in (\d+) ms \(([^)]+)\)", output)
        if child.returncode or not phases:
            raise RuntimeError(output[-1200:])
        return round(up - start, 1), round(end - stop, 1), round(meta - up, 1), phases[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--runs", type=int, default=10)
    parser.add_argument("--settle", type=float, default=1.5, help="seconds idle before each stop")
    parser.add_argument("--mib", type=int, default=110, help="MiB of synthetic data")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    port = free_port()
    if port == 7700 or args.runs < 1 or not 0 <= args.mib <= 1024:
        parser.error("invalid port, runs or size")
    with tempfile.TemporaryDirectory(prefix="otto-restart-") as d:
        home = Path(d)
        profile = home / "data"
        profile.mkdir()
        env = dict(PATH=os.environ["PATH"], HOME=d, OTTO_DATA_DIR=str(profile), OTTO_PORT=str(port),
                   OTTO_SECRETS="file", OTTO_SECRETS_ALLOW_PLAINTEXT="1", OTTO_E2E="1",
                   OTTO_SELF_IMPROVE="0", OTTO_CLI_UPDATE="0", OTTO_PLUGINS_HOME=str(home / "plugins"),
                   OTTO_TAILSCALE_CLI=str(home / "no-tailscale"), RUST_LOG="info,sqlx=warn")
        first, _, _, _ = measure(binary, profile, env, port, args.settle)
        with contextlib.closing(sqlite3.connect(profile / "otto.db")) as db:
            db.execute("CREATE TABLE benchmark_padding(payload BLOB)")
            db.executemany("INSERT INTO benchmark_padding VALUES(zeroblob(?))", [(1024**2,)] * args.mib)
            db.commit()
        print(f"New profile {first} ms. Existing profile with {args.mib} MiB padding, all times in ms.")
        _, previous_stop, _, _ = measure(binary, profile, env, port, args.settle)
        totals, starts, metas = [], [], []
        for _ in range(args.runs):
            startup, stop, meta, phases = measure(binary, profile, env, port, args.settle)
            totals.append(previous_stop + startup)
            starts.append(startup)
            metas.append(totals[-1] + meta)
            print(f"stop={previous_stop} start={startup} total={totals[-1]:.1f} meta={meta} {phases}", flush=True)
            previous_stop = stop
        print(f"Median start={statistics.median(starts):.1f} restart={statistics.median(totals):.1f} "
              f"through metadata={statistics.median(metas):.1f} max restart={max(totals):.1f}")


if __name__ == "__main__":
    main()
