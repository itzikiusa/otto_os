"""One explicit owner-approved request per protected tag. No keys in the client."""
import argparse
import io
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import time
import zipfile

from bundles import (ANCHOR, ENV_ID, HOST, HOST_ID, LIMIT, OWNER, OWNER_ID, REVISION,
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


def anchor():
    r = api(host("git/ref/tags/" + ANCHOR))
    require(r["object"]["type"] == "commit" and re.fullmatch(REVISION, r["object"]["sha"]), "invalid signer tag")
    return r["object"]["sha"]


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
    return anchor()


def validate_source(data):
    manifest(data)
    repo = "repos/" + data["source"]
    record = api(repo)
    require(record["owner"]["id"] == OWNER_ID and record["id"] == data["repository_id"]
            and record["full_name"] == data["source"] and record["permissions"]["admin"],
            "repository is not administered and owned by this account")
    require(api(repo + "/commits/" + data["revision"])["sha"] == data["revision"], "incorrect source commit")


def tag_for(stage, sha):
    require(type(stage) is int and stage > 0 and re.fullmatch("[a-f0-9]{64}", sha), "invalid release or digest")
    return "v-apple-sign-" + str(stage) + "-" + sha


def tag_parts(tag):
    m = re.fullmatch(r"v-apple-sign-([1-9]\d{0,17})-([a-f0-9]{64})", tag)
    require(m, "unexpected signing ref")
    return int(m.group(1)), m.group(2)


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


def runner(folder, publish=False):
    require(os.environ["GITHUB_REPOSITORY_ID"] == str(HOST_ID)
            and os.environ["GITHUB_REPOSITORY"] == HOST
            and os.environ["GITHUB_ACTOR_ID"] == str(OWNER_ID)
            and os.environ["GITHUB_TRIGGERING_ACTOR"] == OWNER
            and os.environ["GITHUB_EVENT_NAME"] == "push" and os.environ["GITHUB_REF_TYPE"] == "tag"
            and os.environ["GITHUB_REF_PROTECTED"] == "true", "unapproved event")
    target, tag = os.environ["GITHUB_SHA"], os.environ["GITHUB_REF_NAME"]
    stage, sha = tag_parts(tag)
    require(anchor() == target == api(host("git/ref/tags/" + tag))["object"]["sha"], "signer changed")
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
    tag = tag_for(stage, sha)
    with (folder / "request-state.json").open("x") as f:
        json.dump(dict(stage=stage, sha=sha, signer=target), f)
    require(not verify_stage(entry, stage, sha, target), "new transfer is not empty")
    print("Private transfer", stage, "signer", target, flush=True)
    upload(package, stage, sha, target)
    created = api(host("git/refs"), "POST", dict(ref="refs/tags/" + tag, sha=target))
    require(created["object"]["sha"] == target, "unexpected request commit")
    print("Requested", tag)


def state_for(folder):
    s = json.loads((folder / "request-state.json").read_text())
    require(s["signer"] == owner() and digest(folder / "request.zip") == s["sha"], "changed client input")
    with zipfile.ZipFile(folder / "request.zip") as z:
        data = manifest(json.loads(z.read("request.json")))
    validate_source(data)
    return s, data


def check_run(run, tag, target):
    require(run["event"] == "push" and run["head_sha"] == target and run["head_branch"] == tag
            and run["repository"]["id"] == HOST_ID and run["actor"]["id"] == OWNER_ID
            and run["triggering_actor"]["id"] == OWNER_ID and run["path"] == ".github/workflows/apple-sign.yml",
            "wrong run, trigger or actor")


def approve(folder, run_id, expected):
    s, data = state_for(folder)
    tag = tag_for(s["stage"], s["sha"])
    require(expected == s["sha"] and run_id > 0, "provide the digest you reviewed")
    require(set(stage_assets(s["stage"], s["sha"], s["signer"])) == {"request.zip"}, "unexpected inputs")
    route = host("actions/runs/" + str(run_id))
    check_run(api(route), tag, s["signer"])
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
    check_run(run, tag_for(s["stage"], s["sha"]), s["signer"])
    require(run["conclusion"] == "success" and approved(api(route + "/approvals")), "incomplete approved run")
    assets = stage_assets(s["stage"], s["sha"], s["signer"])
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
    assets = stage_assets(s["stage"], s["sha"], s["signer"])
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
