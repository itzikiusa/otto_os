"""Fingerprint the exact post-Vite files shipped by each macOS build."""
import hashlib
import json
from pathlib import Path
import sys


def fingerprint(root):
    files = {}
    for entry in sorted(root.rglob("*")):
        if entry.is_symlink() or not (entry.is_file() or entry.is_dir()):
            sys.exit(f"unsupported UI entry {entry}")
        if entry.is_file():
            with entry.open("rb") as stream:
                files[entry.relative_to(root).as_posix()] = hashlib.file_digest(stream, "sha256").hexdigest()
    if "index.html" not in files:
        sys.exit(f"missing UI entry point in {root}")
    return files


def compare(directory):
    daemon, app = [json.loads((directory / f"{name}.json").read_text()) for name in ("ottod", "app")]
    if "index.html" not in daemon or "index.html" not in app:
        sys.exit("missing UI entry point")
    differences = [key for key in sorted(daemon.keys() | app.keys()) if daemon.get(key) != app.get(key)]
    if differences:
        for path in differences:
            why = "missing from daemon" if path not in daemon else "missing from shell" if path not in app else "content differs"
            print(f"UI mismatch ({why}): {path!r}", file=sys.stderr)
        sys.exit("Refusing to assemble two different UIs")
    print(f"Matched {len(app)} UI paths and SHA-256 digests")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "record":
        Path(sys.argv[3]).write_text(json.dumps(fingerprint(Path(sys.argv[2])), indent=2))
    elif len(sys.argv) == 3 and sys.argv[1] == "compare":
        compare(Path(sys.argv[2]))
    else:
        sys.exit("release-ui.py record <dist> <manifest> | compare <manifest directory>")
