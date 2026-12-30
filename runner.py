"""Owner-only GitHub runner entry points. Never execute the submitted application."""
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import time
import zipfile

import broker
from bundles import TEAM, apply, command, describe, digest, manifest, require, set_modes


def check(folder):
    stage, expected = broker.tag_parts(os.environ["GITHUB_REF_NAME"])
    require(digest(folder / "request.zip") == expected, "input digest changed")
    with zipfile.ZipFile(folder / "request.zip") as z:
        data = manifest(json.loads(z.read("request.json")))
    require(data == json.loads((folder / "approved.json").read_bytes()), "wrong manifest")
    return data["apps"]


def sign(folder, keychain):
    listing = command("/usr/bin/security", "find-identity", "-v", "-p", "codesigning", keychain)
    pattern = r'^\s*\d+\)\s+([0-9a-fA-F]{40}) "Developer ID Application: [^"\n]+ \(' + TEAM + r'\)"$'
    hashes = re.findall(pattern, listing.decode(), flags=re.MULTILINE)
    require(len(hashes) == 1, "expected one valid Developer ID Application identity from the approved team")
    for app in check(folder):
        target = folder / "apps" / app["name"]
        require(describe(target) == app, "input identity changed")
        apply(target, app, ["--timestamp", "--keychain", keychain, "--sign", hashes[0]])
        require(describe(target, signed=True) == app, "incorrect signature")
    command("/usr/bin/ditto", "-c", "-k", "--norsrc", "--noextattr", "--noacl",
            folder / "apps", folder / "notarize.zip")
    print("Verified hardened runtime, team, identifiers and timestamps")


def notarize(folder, key):
    check(folder)
    print("Sending signed apps to Apple and waiting for notarization", flush=True)
    data = command("/usr/bin/xcrun", "notarytool", "submit", folder / "notarize.zip",
                   "--key", key, "--key-id", os.environ["NOTARY_ID"], "--issuer", os.environ["NOTARY_ISSUER"],
                   "--output-format", "json", "--wait", "--timeout", "100m")
    result = json.loads(data)
    require(result["status"] == "Accepted", "Apple did not accept this submission")
    print("Apple accepted the signed apps")


def staple(folder):
    signed = folder / "signed"
    signed.mkdir()
    proof = folder / "proof"
    proof.mkdir()
    with zipfile.ZipFile(folder / "signed.zip", "x", compression=zipfile.ZIP_STORED) as full:
        for app in check(folder):
            target = folder / "apps" / app["name"]
            for delay in (0, 10, 20, 30, 60, 90):
                if delay:
                    time.sleep(delay)
                try:
                    command("/usr/bin/xcrun", "stapler", "staple", target)
                    break
                except ValueError:
                    pass
            command("/usr/bin/xcrun", "stapler", "validate", target)
            set_modes(target)
            require(describe(target, signed=True) == app, "stapling changed identity")
            result = signed / (target.stem + ".zip")
            command("/usr/bin/ditto", "-c", "-k", "--norsrc", "--noextattr", "--noacl",
                    "--keepParent", target, result)
            command("/usr/bin/ditto", "-x", "-k", result, proof)
            unpacked = proof / target.name
            require(describe(unpacked, signed=True) == app, "zip roundtrip changed identity")
            command("/usr/bin/xcrun", "stapler", "validate", unpacked)
            full.write(result, result.name)
    print("Verified the stapled applications after extraction")


def main():
    os.umask(0o077)
    require(os.environ["GITHUB_ACTIONS"] == "true" and os.environ["RUNNER_OS"] == "macOS", "runner only")
    root = Path(os.environ["RUNNER_TEMP"])
    folder = root / "job"
    action = sys.argv[1]
    if action == "fetch":
        broker.runner(folder)
    elif action == "sign":
        sign(folder, root / "apple-signing.keychain-db")
    elif action == "notarize":
        notarize(folder, root / "notary.p8")
    elif action == "staple":
        staple(folder)
    elif action == "return":
        broker.runner(folder, True)
    else:
        raise ValueError("unknown action")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, RuntimeError) as error:
        # Only our constant diagnostics appear in public CI logs.
        if type(error) in (RuntimeError, ValueError) and len(str(error)) < 96 and "\n" not in str(error):
            print("Release stopped.", str(error), file=sys.stderr)
        sys.exit(1)
    except Exception as error:
        sys.exit("Release stopped. " + type(error).__name__)
