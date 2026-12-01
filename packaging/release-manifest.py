#!/usr/bin/env python3
"""Release metadata for .github/workflows/release.yml (run from the repo root).

  check-version <tag>            tag v<semver> must equal the three version files; prints it
  notes <version>                a final X.Y.Z: CHANGELOG.md's whole "### What's new in X.Y.Z" body;
                                 a candidate X.Y.Z-rc.N: only its "#### X.Y.Z-rc.N" part of it
  latest-json <v> <sig> <url>    the updater manifest (tauri-plugin-updater format)
  check-release-config           refuse the TEST signing identity / TEST update key
  identity                       the release signing identity name
  requirement <identifier>       codesign -R requirement: identifier + accepted teams / leaf certs
"""
import base64
from datetime import datetime, timezone
import json
from pathlib import Path
import re
import sys
import tomllib
from urllib.parse import urlparse

DESKTOP = Path("apps/desktop/src-tauri")
SEMVER = re.compile(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?")
# The hosts a release asset URL may point at (the app checks the same list).
ASSET_HOSTS = {"github.com"}


# The throwaway TEST values the repo carries until the owner's real ones
# replace them (updater/mod.rs refuses the same): the update key by its key id
# and by its key itself (the line after the comment), and the certificate leaf.
TEST_UPDATE_KEY_IDS = {"287DEA2ED05D88F2"}
TEST_UPDATE_KEYS = {"RWTyiF3QLup9KFyJGN8hznaMtX/zcuCEU/GZgVSIqZ5XDDir1/SNLm8G"}
TEST_LEAVES = {"e2fd4736e55446f39c4151e258a6f260b1ae40cc"}


def fail(msg):
    sys.exit(f"release-manifest: {msg}")


def check_version(tag):
    if not tag.startswith("v") or not SEMVER.fullmatch(tag[1:]):
        fail(f"tag {tag!r} is not v<semver>")
    want = tag[1:]
    found = {
        "crates/ottod/Cargo.toml": tomllib.loads(Path("crates/ottod/Cargo.toml").read_text())["package"]["version"],
        f"{DESKTOP}/Cargo.toml": tomllib.loads((DESKTOP / "Cargo.toml").read_text())["package"]["version"],
        f"{DESKTOP}/tauri.conf.json": json.loads((DESKTOP / "tauri.conf.json").read_text())["version"],
    }
    wrong = [f"{f} has {v}" for f, v in found.items() if v != want]
    if wrong:
        fail(f"tag {tag} does not match: " + "; ".join(wrong))
    return want


def notes(version):
    base = version.split("-")[0]
    m = re.search(rf"^### What's new in {re.escape(base)}\n(.*?)(?=^#{{1,3}} |\Z)",
                  Path("CHANGELOG.md").read_text(), re.M | re.S)
    if not m or not m.group(1).strip():
        fail(f"CHANGELOG.md has no \"### What's new in {base}\" section")
    if version == base:
        return m.group(1).strip() + "\n"
    # A candidate ships only what it adds: its own part, never the section
    # (that repeated every earlier candidate's text in each release).
    part = re.search(rf"^#### {re.escape(version)}\n(.*?)(?=^#{{1,4}} |\Z)", m.group(1), re.M | re.S)
    if not part or not part.group(1).strip():
        fail(f"CHANGELOG.md's \"### What's new in {base}\" section has no \"#### {version}\" part"
             " (every release candidate needs its own)")
    return part.group(1).strip() + "\n"


def latest_json(version, sig_file, url):
    u = urlparse(url)
    if u.scheme != "https" or u.hostname not in ASSET_HOSTS:
        fail(f"asset URL must be https on {sorted(ASSET_HOSTS)}: {url}")
    return json.dumps({
        "version": version,
        "notes": notes(version).strip(),
        "pub_date": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "platforms": {"darwin-aarch64": {"signature": Path(sig_file).read_text().strip(), "url": url}},
    }, indent=2)


def check_release_config():
    if identity().get("test") is not False:
        fail(f"{DESKTOP}/release-identity.json is the TEST identity (\"test\": true): "
             "put the release certificate there first (docs/RELEASE.md)")
    leaves, teams = identity().get("acceptedLeaves", []), identity().get("acceptedTeams", [])
    # The installed app drops any other form (updater/mod.rs `signers`).
    if not leaves + teams or not all(re.fullmatch(r"[0-9a-fA-F]{40}", h) for h in leaves) \
            or not all(re.fullmatch(r"[0-9A-Z]{10}", t) for t in teams):
        fail(f"{DESKTOP}/release-identity.json needs acceptedTeams (10-character Team IDs) "
             "and/or acceptedLeaves (40 hex digits)")
    if any(leaf.lower() in TEST_LEAVES for leaf in leaves):
        fail(f"{DESKTOP}/release-identity.json accepts the TEST certificate: "
             "list only the release certificate's leaf (docs/RELEASE.md)")
    pubkey = json.loads((DESKTOP / "tauri.conf.json").read_text())["plugins"]["updater"]["pubkey"]
    lines = [ln.strip() for ln in base64.b64decode(pubkey).decode().splitlines() if ln.strip()]
    key_id = lines[0].rsplit(" ", 1)[-1] if lines else ""
    if key_id in TEST_UPDATE_KEY_IDS or any(ln in TEST_UPDATE_KEYS for ln in lines[1:]):
        fail(f"{DESKTOP}/tauri.conf.json carries the TEST update key: "
             "put the release key's .pub there first (docs/RELEASE.md)")


def identity():
    return json.loads((DESKTOP / "release-identity.json").read_text())


def requirement(identifier):
    """The same rule the installed app builds (updater/mod.rs `signers`)."""
    ident = identity()
    signers = [f'certificate leaf = H"{h}"' for h in ident.get("acceptedLeaves", [])]
    signers += ["(anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists "
                "and certificate leaf[field.1.2.840.113635.100.6.1.13] exists "
                f'and certificate leaf[subject.OU] = "{team}")' for team in ident.get("acceptedTeams", [])]
    return f'identifier "{identifier}" and ({" or ".join(signers)})'


def main(argv):
    cmd, args = (argv[0], argv[1:]) if argv else ("", [])
    if cmd == "check-version" and len(args) == 1:
        print(check_version(args[0]))
    elif cmd == "notes" and len(args) == 1:
        sys.stdout.write(notes(args[0]))
    elif cmd == "latest-json" and len(args) == 3:
        print(latest_json(*args))
    elif cmd == "check-release-config" and not args:
        check_release_config()
    elif cmd == "identity" and not args:
        print(identity()["signingIdentity"])
    elif cmd == "requirement" and len(args) == 1:
        print(requirement(args[0]))
    else:
        fail(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
