#!/usr/bin/env python3
"""Time the final macOS link, retaining no arguments."""
import os
from pathlib import Path
import subprocess
import sys
import time

start = time.monotonic()
result = subprocess.run(["/usr/bin/cc", *sys.argv[1:]])
if result.returncode == 0:
    Path(os.environ["OTTO_LINK_SECONDS"]).write_text(f"{time.monotonic() - start:.3f}")
sys.exit(result.returncode)
