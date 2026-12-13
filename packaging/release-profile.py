"""Record the cold daemon build only. Keep linker arguments, paths and environment local."""
import json
import os
from pathlib import Path
import resource
import subprocess
import sys
import time


def run_timed(command):
    start = time.monotonic()
    result = subprocess.run(command)
    if result.returncode:
        sys.exit(result.returncode)
    return round(time.monotonic() - start, 3)


def expensive_crates(report):
    # Read the literal data array, never execute the Cargo HTML/JS.
    text = report.read_text().partition("const UNIT_DATA = ")[2].lstrip()
    units = json.JSONDecoder().raw_decode(text)[0]
    crates = {}
    for unit in units:
        if unit["name"] != "ottod":
            key = f'{unit["name"]} {unit["version"]}'
            crates[key] = crates.get(key, 0) + unit["duration"]
    return sorted(((k, round(v, 3)) for k, v in crates.items()), key=lambda pair: -pair[1])[:5]


def record(out, cargo):
    # cargo rustc passes arguments after -- to the final binary only. The
    # wrapper times the same cc driver rustc uses by default on macOS.
    linker = Path(__file__).with_name("release-linker.py").resolve()
    link_time = out.with_suffix(".link-seconds")
    os.environ["OTTO_LINK_SECONDS"] = str(link_time)
    elapsed = run_timed([*cargo, "-C", f"linker={linker}"])
    rss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    report = {
        "commit": os.environ["GITHUB_SHA"],
        "runner": [os.environ.get(k, "") for k in ("RUNNER_OS", "RUNNER_ARCH", "ImageOS", "ImageVersion")],
        "run": f"{os.environ['GITHUB_RUN_ID']}.{os.environ['GITHUB_RUN_ATTEMPT']}",
        "wall_seconds": elapsed,
        "peak_child_mib": round(rss / (1024 * 1024 if sys.platform == "darwin" else 1024), 1),
        "link_seconds": float(link_time.read_text()),
        "dependencies_seconds": expensive_crates(Path("target/cargo-timings/cargo-timing.html")),
    }
    out.write_text(json.dumps(report, indent=2))
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
        print(render(report), file=summary)


def render(report):
    deps = ", ".join(f"{name} ({seconds}s)" for name, seconds in report["dependencies_seconds"])
    return (f"### Cold daemon build {report['run']}\n\n"
            f"Wall {report['wall_seconds']}s · link {report['link_seconds']}s · "
            f"peak process RSS {report['peak_child_mib']} MiB\n\nLargest dependency times by crate · {deps}\n")


def compare(paths):
    reports = [json.loads(Path(path).read_text()) for path in paths]
    if len({r["run"] for r in reports}) != 3:
        sys.exit("Need three distinct builds")
    if any(r["commit"] != reports[0]["commit"] or r["runner"] != reports[0]["runner"] for r in reports):
        sys.exit("Compare only the same commit and runner image")
    for report in reports:
        print(render(report))


if __name__ == "__main__":
    if len(sys.argv) == 5 and sys.argv[1] == "compare":
        compare(sys.argv[2:])
    elif len(sys.argv) > 4 and sys.argv[1] == "record" and sys.argv[3:5] == ["cargo", "rustc"]:
        record(Path(sys.argv[2]), sys.argv[3:])
    else:
        sys.exit("release-profile.py record <output.json> cargo rustc --timings ... -- ... | compare <a> <b> <c>")
