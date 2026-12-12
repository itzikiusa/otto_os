#!/usr/bin/env python3
"""Summarize a release run with gh. The explicit retry option applies to one unstarted job."""
import argparse
from datetime import datetime, timezone
import json
import os
import re
import subprocess
import time

BUILD_JOBS = {
    "Tagged commit is on main with green CI",
    "Build ottod (arm64, release)",
    "Build desktop shell (Tauri, arm64)",
    "Build Otto.app (arm64, unsigned)",
}
PROTECTED = {"Sign and package", "Draft release"}
FAILED = {"failure", "timed_out"}
RUNNER_REASON = re.compile(
    r"(?:job was not (?:acquired|picked up) by (?:a |any )?(?:hosted )?runner|"
    r"no (?:hosted |available |matching )?runners? (?:available|matched|matching|were available)|"
    r"timed out waiting for (?:a |an available )?(?:hosted )?runner)", re.I,
)


def stamp(value):
    return datetime.fromisoformat(value.replace("Z", "+00:00")) if value else None


def summary(run, jobs, now):
    rows = [f"### Release run {run['id']} · attempt {run['run_attempt']} · {run.get('conclusion') or run['status']}",
            "", "| Job | Queue | Started (UTC) | Active step or state | Last progress (UTC) | Warning |",
            "| --- | --- | --- | --- | --- | --- |"]
    for job in jobs:
        state = job.get("conclusion") or job["status"]
        steps = job.get("steps") or []
        active = next((s for s in steps if s["status"] == "in_progress"), None)
        created = stamp(job.get("created_at"))
        if not created and job["name"] in BUILD_JOBS and job["name"] != "Build Otto.app (arm64, unsigned)":
            # Only the three independent jobs are runnable at workflow start.
            created = stamp(run.get("run_started_at") or run.get("created_at"))
        started = stamp(job.get("started_at")) if steps or job.get("runner_id") else None
        finished = stamp(job.get("completed_at"))
        elapsed = started or finished or now
        queue = max(0, int((elapsed - created).total_seconds())) if created else None
        progress = max(filter(None, [created, started, finished, *(
            stamp(s.get(k)) for s in steps for k in ("started_at", "completed_at"))]), default=None)
        warning = ""
        if state == "queued" and not started and queue is not None and queue >= 600:
            warning = "runner wait ≥10m"
        if active and (begin := stamp(active.get("started_at"))):
            duration = (now - begin).total_seconds()
            if "notarize" in active["name"].lower() and duration >= 4500:
                warning = "notarization ≥75m"
            elif "build" in active["name"].lower() and duration >= 2700:
                warning = "build ≥45m"
        queued = f"{queue//60}m {queue%60}s" if queue is not None and state not in ("skipped", "waiting") else "—"
        cells = [job["name"], queued, started.strftime("%H:%M:%S") if started else "—",
                 active["name"] if active else state, progress.strftime("%H:%M:%S") if progress else "—", warning]
        rows.append("| " + " | ".join(str(c).replace("|", "/").replace("\n", " ") for c in cells) + " |")
    return "\n".join(rows)


def candidate(run, jobs):
    if (run.get("path") != ".github/workflows/release.yml" or run.get("event") != "push"
            or run["status"] != "completed" or run["conclusion"] not in FAILED
            or run["run_attempt"] != 1 or not re.fullmatch(r"v\d+\.\d+\.\d+(?:-[\w.]+)?", run["head_branch"])):
        return None
    # Reject incomplete snapshots and any changed workflow topology. A retry of
    # a single job includes its dependents, so those must never have run.
    if len(jobs) != len(BUILD_JOBS | PROTECTED) or {j["name"] for j in jobs} != BUILD_JOBS | PROTECTED:
        return None
    failed = []
    for job in jobs:
        if (job["status"] != "completed" or job["head_sha"] != run["head_sha"]
                or job["run_id"] != run["id"] or job["run_attempt"] != 1):
            return None
        if job["name"] in PROTECTED and (job["conclusion"] != "skipped" or job.get("steps")):
            return None
        if job["conclusion"] in FAILED:
            failed.append(job)
        elif job["conclusion"] not in ("success", "skipped"):
            return None
    if len(failed) != 1:
        return None
    job = failed[0]
    if job.get("steps") or job.get("runner_id") or job.get("runner_name"):
        return None
    if job["name"] in ("Build ottod (arm64, release)", "Build desktop shell (Tauri, arm64)"):
        if any(j["name"] == "Build Otto.app (arm64, unsigned)" and j["conclusion"] != "skipped" for j in jobs):
            return None
    return job


def retry(repo_api, run, jobs):
    job = candidate(run, jobs)
    if job is None:
        return False
    match = re.search(r"/check-runs/(\d+)$", job.get("check_run_url") or "")
    if not match:
        return False
    check = f"check-runs/{match[1]}"
    details = repo_api(check)
    if details.get("head_sha") != run["head_sha"] or details.get("conclusion") not in FAILED:
        return False
    output = details.get("output") or {}
    reasons = [output.get("title"), output.get("summary")]
    if output.get("annotations_count"):
        reasons.extend(row.get("message") for row in repo_api(check + "/annotations"))
    if not any(RUNNER_REASON.search(text or "") for text in reasons):
        return False
    ref = repo_api("git/ref/tags/" + run["head_branch"])["object"]
    if ref["type"] == "tag":
        ref = repo_api("git/tags/" + ref["sha"])["object"]
    if ref["type"] != "commit" or ref["sha"] != run["head_sha"]:
        return False
    # Refetch immediately before the only possible POST. Never use a whole-run
    # rerun or a broad failed-jobs retry, and never retry a failed POST.
    current, live_jobs = snapshot(repo_api, run["id"])
    fresh = candidate(current, live_jobs)
    if (fresh is None or fresh["id"] != job["id"] or current["head_sha"] != run["head_sha"]
            or current["head_branch"] != run["head_branch"]):
        return False
    repo_api(f"actions/jobs/{job['id']}/rerun", post=True)
    return True


def snapshot(api, run_id):
    path = f"actions/runs/{run_id}"
    run = api(path)
    result = api(f"{path}/attempts/{run['run_attempt']}/jobs?per_page=100")
    if run["id"] != run_id or len(result["jobs"]) != result["total_count"]:
        raise ValueError("Incomplete workflow response")
    return run, result["jobs"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repo", help="OWNER/REPO")
    parser.add_argument("run", type=int)
    parser.add_argument("--retry-runner", action="store_true", help="allow one verified pre-build runner retry")
    parser.add_argument("--watch", action="store_true", help="refresh every minute until completed")
    args = parser.parse_args()
    if not re.fullmatch(r"[\w.-]+/[\w.-]+", args.repo) or ".." in args.repo:
        parser.error("Expected OWNER/REPO")

    def api(path, post=False):
        command = ["gh", "api", f"repos/{args.repo}/{path}"]
        if post:
            command += ["--method", "POST"]
        payload = subprocess.check_output(command, timeout=45)
        return json.loads(payload) if payload.strip() else None

    retried = False
    retry_started = None
    while True:
        run, jobs = snapshot(api, args.run)
        report = summary(run, jobs, datetime.now(timezone.utc))
        print(report, flush=True)
        done = run["status"] == "completed"
        if retry_started is not None and run["run_attempt"] == 1 and done:
            # The POST can return before the Actions API exposes attempt two.
            if time.monotonic() - retry_started >= 300:
                parser.error("Retry accepted but no new attempt was visible after five minutes")
            done = False
        if done and args.retry_runner and not retried and retry(api, run, jobs):
            print("Requested a single runner retry. Signing and publication still require their normal gates.")
            retried = True
            retry_started = time.monotonic()
            done = False
        if done or not args.watch:
            if path := os.getenv("GITHUB_STEP_SUMMARY"):
                with open(path, "a") as out:
                    print(report, file=out)
            if args.watch and run.get("conclusion") != "success":
                raise SystemExit(1)
            break
        time.sleep(60)


if __name__ == "__main__":
    main()
