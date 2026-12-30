"""One explicit owner-approved request per empty commit on a dedicated branch."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess as sp
import time
import zipfile

from bundles import (BRANCH, ENV_ID, HOST, HOST_ID, LIMIT, OWNER, OWNER_ID, REVISION,
                     describe, digest, manifest, pack, prepare, require, unpack, command)


def gh(*args, payload=None, dest=None):
    cmd = ["gh", *args]
    if payload is not None:
        cmd += ["--input", "-"]
    result = sp.run(cmd, input=None if payload is None else json.dumps(payload).encode(),
                    stdout=dest or sp.PIPE, stderr=sp.PIPE)
    if result.returncode:
        codes = re.findall(rb"HTTP (\d+)", result.stderr)
        raise RuntimeError("GitHub " + args[0] + " request failed" +
                           (" (" + codes[-1].decode() + ")" if codes else ""))
    return result.stdout


def api(route, method="GET", payload=None):
    data = gh("api", "--method", method, route, payload=payload)
    return json.loads(data) if data else None


def host(path):
    return "repos/" + HOST + "/" + path


def current():
    branch = api(host("branches/" + BRANCH))
    sha = branch["commit"]["sha"]
    require(branch["name"] == BRANCH and branch["protected"] is True and re.fullmatch(REVISION, sha),
            "signing branch missing or unprotected")
    return sha


def check_rules():
    # Require both the owner-only writer rule and independent, non-bypassable
    # deletion/force-push protections. A ref name alone is not a trust boundary.
    rules = api(host("rules/branches/" + BRANCH))
    required = {"creation", "update", "deletion", "non_fast_forward"}
    for rid in {r["ruleset_id"] for r in rules if r["type"] in required}:
        rule = api(host("rulesets/" + str(rid)))
        if rule["target"] != "branch" or rule["enforcement"] != "active":
            continue
        actors = rule.get("bypass_actors")
        types = {r["type"] for r in rule["rules"]}
        if actors == [dict(actor_type="User", actor_id=OWNER_ID, bypass_mode="always")]:
            required -= types & {"creation", "update"}
        elif actors == []:
            required -= types & {"deletion", "non_fast_forward"}
    require(not required, "owner-only signing branch protection required")


def git_commit(sha):
    require(re.fullmatch(REVISION, sha), "bad commit ID")
    commit = api(host("git/commits/" + sha))
    require(commit["sha"] == sha and re.fullmatch(REVISION, commit["tree"]["sha"]), "wrong signer commit")
    return commit


def local_tree():
    root = Path(__file__).resolve().parent
    require(not command("/usr/bin/git", "-C", root, "status", "--porcelain", "--untracked-files=no"),
            "local signer checkout has changes")
    return command("/usr/bin/git", "-C", root, "rev-parse", "HEAD^{tree}").decode().strip()


def owner():
    account = api("user")
    require(account["id"] == OWNER_ID and account["login"] == OWNER, "owner authentication required")
    base = api("repos/" + HOST)
    require(base["id"] == HOST_ID and base["owner"]["id"] == OWNER_ID and base["permissions"]["admin"],
            "wrong signing host")
    env = api(host("environments/release"))
    reviewers = [v for rule in env["protection_rules"] if rule["type"] == "required_reviewers"
                 for v in rule["reviewers"]]
    require(env["id"] == ENV_ID and [(r["type"], r["reviewer"]["id"]) for r in reviewers] == [("User", OWNER_ID)],
            "expected the owner as the only release reviewer")
    require(env["deployment_branch_policy"]["custom_branch_policies"], "release ref protection missing")
    policies = api(host("environments/release/deployment-branch-policies"))["branch_policies"]
    require(any(r["type"] == "branch" and r["name"] == BRANCH for r in policies),
            "the dedicated signing branch is not enabled")
    check_rules()
    base = current()
    require(git_commit(base)["tree"]["sha"] == local_tree(), "signer tree differs from the reviewed client")
    return base


def validate_source(data):
    manifest(data)
    repo = "repos/" + data["source"]
    record = api(repo)
    require(record["owner"]["id"] == OWNER_ID and record["id"] == data["repository_id"]
            and record["full_name"] == data["source"] and record["permissions"]["admin"],
            "repository is not administered and owned by this account")
    require(api(repo + "/commits/" + data["revision"])["sha"] == data["revision"], "incorrect source commit")


def request_message(stage, sha):
    require(type(stage) is int and 0 < stage < 10**18 and re.fullmatch("[a-f0-9]{64}", sha),
            "invalid release or digest")
    return "Apple signing request " + str(stage) + "\n\nSHA-256 " + sha


def request_parts(message):
    m = re.fullmatch(r"Apple signing request ([1-9][0-9]{0,17})\n\nSHA-256 ([a-f0-9]{64})", message)
    require(m, "unexpected signing request")
    return int(m.group(1)), m.group(2)


def verified_request(request, base):
    require(request != base, "request must be a new commit")
    info = git_commit(request)
    require([x["sha"] for x in info["parents"]] == [base], "invalid request parent")
    require(info["tree"]["sha"] == git_commit(base)["tree"]["sha"], "signing request changed files")
    return request_parts(info["message"])


def request_push(base, stage, sha, folder):
    """An empty commit binds the digest to a push without adding a tag or exposing the source."""
    require(current() == base, "signing branch advanced")
    identity = dict(name=OWNER, email=str(OWNER_ID) + "+" + OWNER + "@users.noreply.github.com")
    new = api(host("git/commits"), "POST", dict(message=request_message(stage, sha),
              tree=git_commit(base)["tree"]["sha"], parents=[base], author=identity, committer=identity))
    request = new["sha"]
    require(verified_request(request, base) == (stage, sha), "request commit differs")
    with (folder / "request-commit").open("x") as f:
        f.write(request)
    # A competing update from the same base cannot be overwritten by this push.
    changed = api(host("git/refs/heads/" + BRANCH), "PATCH", dict(sha=request, force=False))
    require(changed["ref"] == "refs/heads/" + BRANCH and changed["object"]["sha"] == request,
            "wrong request commit")
    return request


def draft_tag(sha):
    return "apple-staging-" + sha[:32]


def verify_stage(record, stage, sha, target):
    require(record["id"] == stage and record["draft"] is True
            and record["tag_name"] == draft_tag(sha) and record["author"]["id"] == OWNER_ID
            and record["target_commitish"] == target and record["name"] == "Temporary Apple signing transfer",
            "wrong private transfer")
    items = {i["name"]: i for i in record["assets"]}
    require(len(items) == len(record["assets"]) and set(items) <= {"request.zip", "signed.zip"},
            "unexpected transfer contents")
    for item in items.values():
        require(item["state"] == "uploaded" and 0 < item["size"] < LIMIT, "incomplete transfer")
    if "request.zip" in items:
        req = items["request.zip"]
        require(req["digest"] == "sha256:" + sha and req["uploader"]["id"] == OWNER_ID,
                "request differs from owner-approved digest")
    return items


def stage_assets(stage, sha, target):
    return verify_stage(api(host("releases/" + str(stage))), stage, sha, target)


def download(asset, path):
    with path.open("xb") as f:
        gh("api", host("releases/assets/" + str(asset["id"])), "-H", "Accept: application/octet-stream", dest=f)
    require(path.stat().st_size == asset["size"] and "sha256:" + digest(path) == asset["digest"],
            "download verification failed")


def upload(path, stage, sha, target):
    active = stage_assets(stage, sha, target)
    require(path.is_file() and not path.is_symlink() and path.name not in active
            and path.name in ("request.zip", "signed.zip"), "refusing to replace an asset")
    gh("release", "upload", draft_tag(sha), str(path), "--repo", HOST)
    assets = stage_assets(stage, sha, target)
    require(assets[path.name]["digest"] == "sha256:" + digest(path), "upload did not verify")


def approved(rows):
    for row in reversed(rows):
        if any(e["name"] == "release" and e["id"] == ENV_ID for e in row["environments"]):
            return row["state"] == "approved" and row["user"]["id"] == OWNER_ID
    return False


def event_request():
    """Check the exact ref and original push event, including in steps without API access."""
    require(os.environ["GITHUB_REPOSITORY_ID"] == str(HOST_ID)
            and os.environ["GITHUB_REPOSITORY"] == HOST
            and os.environ["GITHUB_ACTOR_ID"] == str(OWNER_ID)
            and os.environ["GITHUB_TRIGGERING_ACTOR"] == OWNER
            and os.environ["GITHUB_EVENT_NAME"] == "push" and os.environ["GITHUB_REF_TYPE"] == "branch"
            and os.environ["GITHUB_REF"] == "refs/heads/" + BRANCH and os.environ["GITHUB_RUN_ATTEMPT"] == "1"
            and os.environ["GITHUB_REF_PROTECTED"] == "true", "unapproved event")
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_bytes())
    require(event["ref"] == os.environ["GITHUB_REF"] and event["created"] is False
            and event["forced"] is False and event["deleted"] is False
            and event["after"] == os.environ["GITHUB_SHA"] == event["head_commit"]["id"]
            and re.fullmatch(REVISION, event["before"]) and re.fullmatch(REVISION, event["after"])
            and event["sender"]["id"] == OWNER_ID, "invalid request event")
    stage, sha = request_parts(event["head_commit"]["message"])
    return event["before"], event["after"], stage, sha


def runner(folder, publish=False):
    target, request, stage, sha = event_request()
    require(current() == request and verified_request(request, target) == (stage, sha), "signer changed")
    require(command("/usr/bin/git", "-C", Path(__file__).resolve().parent, "rev-parse", "HEAD")
            .decode().strip() == target, "signer checkout must be the request parent")
    run = str(int(os.environ["GITHUB_RUN_ID"]))
    for delay in (0, 2, 4, 8, 12):
        if delay:
            time.sleep(delay)
        if approved(api(host("actions/runs/" + run + "/approvals"))):
            break
    else:
        raise RuntimeError("missing owner review for this job")
    assets = stage_assets(stage, sha, target)
    require(set(assets) == {"request.zip"}, "only an owner request is expected")
    if publish:
        upload(folder / "signed.zip", stage, sha, target)
        print("Verified private return transfer")
    else:
        folder.mkdir(mode=0o700)
        download(assets["request.zip"], folder / "request.zip")
        data = unpack(folder / "request.zip", folder / "apps")
        (folder / "approved.json").write_text(json.dumps(data))
        print("Owner approval and request verified for", len(data["apps"]), "app(s)")


def submit(folder):
    target = owner()
    package = folder / "request.zip"
    sha = digest(package)
    with zipfile.ZipFile(package) as z:
        data = manifest(json.loads(z.read("request.json")))
    validate_source(data)
    require(not (folder / "request-state.json").exists(), "a transfer exists here")
    entry = api(host("releases"), "POST", dict(tag_name=draft_tag(sha), draft=True, prerelease=True,
                target_commitish=target, name="Temporary Apple signing transfer",
                body="Owner-only staging. Never publish this transfer."))
    stage = entry["id"]
    with (folder / "request-state.json").open("x") as f:
        json.dump(dict(stage=stage, sha=sha, base=target), f)
    require(not verify_stage(entry, stage, sha, target), "new transfer is not empty")
    print("Private transfer", stage, "signer", target, flush=True)
    upload(package, stage, sha, target)
    print("Requested", request_push(target, stage, sha, folder))


def state_for(folder, *, pending=False):
    s = json.loads((folder / "request-state.json").read_text())
    s["request"] = (folder / "request-commit").read_text()
    head = owner()
    if pending:
        require(head == s["request"], "a newer signing request exists")
    require(digest(folder / "request.zip") == s["sha"], "changed client input")
    require(git_commit(s["base"])["tree"]["sha"] == local_tree(), "unexpected request signer")
    require(verified_request(s["request"], s["base"]) == (s["stage"], s["sha"]), "request mismatch")
    with zipfile.ZipFile(folder / "request.zip") as z:
        data = manifest(json.loads(z.read("request.json")))
    validate_source(data)
    return s, data


def check_run(run, request):
    require(run["event"] == "push" and run["head_sha"] == request and run["head_branch"] == BRANCH
            and run["run_attempt"] == 1
            and run["repository"]["id"] == HOST_ID and run["actor"]["id"] == OWNER_ID
            and run["triggering_actor"]["id"] == OWNER_ID and run["path"] == ".github/workflows/apple-sign.yml",
            "wrong run, trigger or actor")


def approve(folder, run_id, expected):
    s, data = state_for(folder, pending=True)
    require(expected == s["sha"] and run_id > 0, "provide the digest you reviewed")
    require(set(stage_assets(s["stage"], s["sha"], s["base"])) == {"request.zip"}, "unexpected inputs")
    route = host("actions/runs/" + str(run_id))
    check_run(api(route), s["request"])
    pending = api(route + "/pending_deployments")
    require(len(pending) == 1 and pending[0]["environment"]["id"] == ENV_ID
            and pending[0]["current_user_can_approve"] is True, "not awaiting the owner")
    api(route + "/pending_deployments", "POST", dict(environment_ids=[ENV_ID], state="approved",
        comment="Reviewed request SHA-256 " + expected))
    print("Owner approved", len(data["apps"]), "app(s) from", data["source"])


def collect(folder, run_id):
    s, data = state_for(folder)
    route = host("actions/runs/" + str(run_id))
    run = api(route)
    check_run(run, s["request"])
    require(run["conclusion"] == "success" and approved(api(route + "/approvals")), "incomplete approved run")
    assets = stage_assets(s["stage"], s["sha"], s["base"])
    require(set(assets) == {"request.zip","signed.zip"}, "incomplete transfer")
    archive = folder / "signed.zip"
    if not archive.exists():
        download(assets[archive.name], archive)
    require("sha256:" + digest(archive) == assets["signed.zip"]["digest"], "incorrect signed archive")
    out = folder / "signed"
    out.mkdir(mode=0o700)
    with zipfile.ZipFile(archive) as z:
        names = [a["name"][:-4] + ".zip" for a in data["apps"]]
        require(sorted(z.namelist()) == sorted(names) and sum(i.file_size for i in z.infolist()) < LIMIT,
                "unexpected response")
        for name, app in zip(names, data["apps"]):
            path = out / name
            with z.open(name) as source, path.open("xb") as f:
                import shutil
                shutil.copyfileobj(source, f)
            command("/usr/bin/ditto", "-x", "-k", path, out)
            installed = out / app["name"]
            require(describe(installed, signed=True) == app, "returned application identity changed")
            command("/usr/bin/xcrun", "stapler", "validate", installed)
            command("/usr/sbin/spctl", "--assess", "--type", "execute", installed)
            print(digest(path), name)
    with (folder / "verified.json").open("x") as f:
        json.dump(dict(signed=digest(archive), run=run_id, input=s["sha"]), f)


def retire(folder):
    s, data = state_for(folder)
    proof = json.loads((folder / "verified.json").read_text())
    assets = stage_assets(s["stage"], s["sha"], s["base"])
    require(proof["input"] == s["sha"] and set(assets) == {"request.zip","signed.zip"}
            and proof["signed"] == digest(folder / "signed.zip")
            and assets["signed.zip"]["digest"] == "sha256:" + proof["signed"],
            "only remove this exact verified temporary transfer")
    api(host("releases/" + str(s["stage"])), "DELETE")
    print("Retired verified private transfer", s["stage"])


def main():
    os.umask(0o077)
    cli = argparse.ArgumentParser(description=__doc__)
    choices = cli.add_subparsers(dest="action", required=True)
    for name in ("prepare", "submit", "approve", "collect", "retire"):
        sub = choices.add_parser(name)
        sub.add_argument("folder", type=Path)
        if name == "prepare":
            sub.add_argument("source")
            sub.add_argument("revision")
            sub.add_argument("apps", type=Path, nargs="+")
        if name in ("approve","collect"):
            sub.add_argument("run_id", type=int)
        if name == "approve":
            sub.add_argument("sha256")
    args = cli.parse_args()
    folder = args.folder.absolute()
    if args.action == "prepare":
        require(re.fullmatch(OWNER + r"/[a-zA-Z0-9_.-]+", args.source), "owner repository required")
        source = api("repos/" + args.source)
        folder.mkdir(mode=0o700)
        apps = folder / "prepared"
        apps.mkdir(mode=0o700)
        specs = [prepare(app.absolute(), apps) for app in args.apps]
        data = manifest(dict(source=args.source, repository_id=source["id"], revision=args.revision, apps=specs))
        validate_source(data)
        print(json.dumps(data, indent=2))
        print("SHA-256", pack(apps, data, folder / "request.zip"))
    else:
        require(folder.is_dir() and not folder.is_symlink() and folder.stat().st_uid == os.getuid()
                and not folder.stat().st_mode & 0o077, "expected a private working directory")
        if args.action == "approve":
            approve(folder, args.run_id, args.sha256)
        elif args.action == "collect":
            collect(folder, args.run_id)
        elif args.action == "submit":
            submit(folder)
        else:
            retire(folder)


if __name__ == "__main__":
    main()
