"""Prepare and verify self-contained Mac apps. Never execute a submitted program."""
import hashlib
import json
import os
import plistlib
from pathlib import Path
import re
import shutil
import stat
import subprocess as sp
import zipfile

OWNER = "itzikiusa"
OWNER_ID = 37109688
HOST = OWNER + "/otto_os"
HOST_ID = 1269162099
ENV_ID = 28597561065
TEAM = "NSKUVJ8W7A"
BRANCH = "apple-distribution"
LIMIT = 2_000_000_000
MAX_FILES = 30000
APPNAME = r"[a-zA-Z0-9][a-zA-Z0-9+_. -]{0,90}\.app"
IDENTIFIER = r"[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)+"
EXECUTABLE = r"[a-zA-Z0-9][a-zA-Z0-9+_. -]{0,99}"
REVISION = r"[a-f0-9]{40}"
CODE = "/usr/bin/codesign"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def command(*argv):
    """Do not print paths, file contents, tool diagnostics or signed URLs in a public run."""
    result = sp.run(argv, cwd="/", stdin=sp.DEVNULL, stdout=sp.PIPE, stderr=sp.PIPE,
                    env={"HOME": os.environ["HOME"], "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
                         "LC_ALL": "C", "TMPDIR": os.environ.get("TMPDIR", "/tmp")})
    require(result.returncode == 0, Path(argv[0]).name + " failed")
    return result.stdout


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for b in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(b)
    return h.hexdigest()


def identifier(path, signed=False):
    data = sp.run([CODE, "-dvvv", path], stdout=sp.DEVNULL, stderr=sp.PIPE, cwd="/")
    require(data.returncode == 0, "unable to read signature")
    lines = data.stderr.decode().splitlines()
    ids = [s[11:] for s in lines if s.startswith("Identifier=")]
    require(len(ids) == 1 and re.fullmatch(IDENTIFIER, ids[0]), "invalid program identifier")
    if signed:
        require("TeamIdentifier=" + TEAM in lines and any(s.startswith("Timestamp=") for s in lines)
                and any("(runtime)" in s for s in lines), "timestamp, team or hardened runtime missing")
    else:
        require("Signature=adhoc" in lines, "expected a development build with an ad hoc signature")
    return ids[0]


def validate_signature(target, bundle, signed):
    require(identifier(target, signed) == bundle, "incorrect executable identifier")
    requirement = 'identifier "' + bundle + '"'
    if signed:
        requirement += (" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists"
                        " and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"
                        ' and certificate leaf[subject.OU] = "' + TEAM + '"')
    command(CODE, "--verify", "--strict", "-R=" + requirement, target)
    raw = command(CODE, "--display", "--entitlements", "-", target)
    require(not raw or plistlib.loads(raw) == {}, "entitlements require separate review")


def check_path(value, signed=False):
    parts = value.split("/")
    require(2 <= len(parts) <= 40 and all(p not in ("", ".", "..") and p.isprintable()
            and not p.startswith("._") and not p.endswith(" ") and not p.startswith(".")
            and "\\" not in p and ":" not in p for p in parts), "unsupported file path")
    require(re.fullmatch(APPNAME, parts[0]) and parts[1] == "Contents", "unexpected archive root")
    if signed and parts[2:] == ["CodeResources"]:
        return  # Apple's stapled ticket lives beside the signature directory.
    require(len(parts) >= 3 and parts[2] in ("MacOS", "Resources", "Info.plist", "_CodeSignature", "PkgInfo"),
            "only standalone app bundles with native helpers are supported")
    require(not any(p.lower().endswith((".app", ".xpc", ".appex", ".framework", ".plugin", ".kext"))
                    for p in parts[1:]), "nested code needs a separate signing policy")
    if parts[2] == "MacOS":
        require(len(parts) == 4 and re.fullmatch(EXECUTABLE, parts[-1]), "unexpected executable path")
    if parts[2] == "_CodeSignature":
        require(parts[3:] == ["CodeResources"], "unexpected signature files")


def regular(app, signed=False):
    require(app.is_absolute() and app.is_dir() and not app.is_symlink()
            and re.fullmatch(APPNAME, app.name), "invalid app path")
    files = []
    total = 0
    for entry in app.rglob("*"):
        statinfo = entry.lstat()
        if stat.S_ISDIR(statinfo.st_mode):
            continue
        require(stat.S_ISREG(statinfo.st_mode) and statinfo.st_nlink == 1, "links or special files unsupported")
        name = entry.relative_to(app.parent).as_posix()
        check_path(name, signed)
        native = name.split("/")[2] == "MacOS"
        require(bool(statinfo.st_mode & 0o111) == native and not (statinfo.st_mode & 0o7000),
                "unexpected executable permissions")
        with entry.open("rb") as f:
            magic = f.read(4)
        require((magic.hex() in ("cffaedfe", "feedfacf", "cafebabe", "cafebabf")) == native,
                "unexpected native code placement")
        total += statinfo.st_size
        files.append(entry)
        require(total < LIMIT and len(files) <= MAX_FILES, "application too large")
    return sorted(files)


def describe(app, signed=False):
    files = regular(app, signed)
    plist = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    bundle = plist["CFBundleIdentifier"]
    main = plist["CFBundleExecutable"]
    version = plist["CFBundleShortVersionString"]
    require(plist["CFBundlePackageType"] == "APPL" and re.fullmatch(IDENTIFIER, bundle)
            and re.fullmatch(EXECUTABLE, main) and re.fullmatch(r"\d+(?:\.\d+){0,3}", version),
            "invalid bundle metadata")
    bin_dir = app / "Contents/MacOS"
    require(bin_dir / main in files, "missing executable")
    helpers = {}
    for path in files:
        if path.parent == bin_dir and path.name != main:
            identity = identifier(path, signed)
            require(identity != bundle and identity not in helpers.values(), "duplicate helper identifier")
            validate_signature(path, identity, signed)
            helpers[path.name] = identity
    validate_signature(app, bundle, signed)
    command(CODE, "--verify", "--deep", "--strict", app)
    return dict(name=app.name, bundle=bundle, main=main, version=version, helpers=helpers)


def apply(app, info, args):
    for name, identity in info["helpers"].items():
        command(CODE, "--force", "--options", "runtime", "--identifier", identity,
                *args, app / "Contents/MacOS" / name)
    command(CODE, "--force", "--options", "runtime", "--identifier", info["bundle"], *args, app)
    set_modes(app)


def set_modes(app):
    """Only adjust files inside a validated staging copy."""
    app.chmod(0o755)
    for entry in app.rglob("*"):
        require(not entry.is_symlink(), "unexpected symlink")
        entry.chmod(0o755 if entry.is_dir() or entry.parent == app / "Contents/MacOS" else 0o644)


def prepare(source, destination):
    """Strip debug paths from a private copy. The original and its signatures stay unchanged."""
    info = describe(source)
    app = destination / source.name
    shutil.copytree(source, app, symlinks=True, copy_function=shutil.copy)
    regular(app)
    for name in [info["main"], *info["helpers"]]:
        target = app / "Contents/MacOS" / name
        command(CODE, "--remove-signature", target)
        command("/usr/bin/xcrun", "strip", "-S", target)
        target.chmod(0o755)
        with target.open("rb") as f:
            buf = b""
            for block in iter(lambda: f.read(1024 * 1024), b""):
                buf = buf[-32:] + block
                require(b"/Users/" not in buf and b"/private/var/folders/" not in buf, "local build paths remain")
    apply(app, info, ["--timestamp=none", "--sign", "-"])
    require(describe(app) == info, "preparation changed bundle identity")
    return info


def manifest(m):
    require(isinstance(m, dict) and set(m) == {"source", "repository_id", "revision", "apps"}
            and re.fullmatch(OWNER + r"/[a-zA-Z0-9_.-]+", m["source"])
            and type(m["repository_id"]) is int and m["repository_id"] > 0
            and re.fullmatch(REVISION, m["revision"]), "invalid request origin")
    require(isinstance(m["apps"], list) and 1 <= len(m["apps"]) <= 10, "unexpected application count")
    names = [a["name"] for a in m["apps"]]
    require(all(re.fullmatch(APPNAME, n) for n in names) and len(set(n.casefold() for n in names)) == len(names)
            and len(set(a["bundle"] for a in m["apps"])) == len(names), "duplicate or invalid application")
    return m


def pack(directory, m, output):
    manifest(m)
    with zipfile.ZipFile(output, "x", compression=zipfile.ZIP_DEFLATED) as z:
        z.writestr("request.json", json.dumps(m, sort_keys=True))
        for info in m["apps"]:
            for item in regular(directory / info["name"]):
                z.write(item, item.relative_to(directory))
    require(output.stat().st_size < LIMIT, "request is too large")
    return digest(output)


def unpack(path, dest):
    require(path.stat().st_size < LIMIT, "request is too large")
    dest.mkdir(mode=0o700)
    with zipfile.ZipFile(path) as z:
        entries = z.infolist()
        require(len(entries) <= MAX_FILES and sum(i.file_size for i in entries) < LIMIT
                and z.getinfo("request.json").file_size <= 64 * 1024, "invalid archive size")
        names = [i.filename.casefold() for i in entries]
        require(len(names) == len(set(names)), "duplicate path")
        meta = manifest(json.loads(z.read("request.json")))
        roots = [a["name"] for a in meta["apps"]]
        for f in entries:
            if f.filename == "request.json":
                continue
            check_path(f.filename)
            require(f.filename.split("/")[0] in roots and stat.S_ISREG(f.external_attr >> 16),
                    "unexpected input file type")
            to = dest / f.filename
            to.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            with z.open(f) as src, to.open("xb") as out:
                shutil.copyfileobj(src, out, length=1024 * 1024)
            to.chmod(0o755 if f.filename.split("/")[2] == "MacOS" else 0o644)
    for spec in meta["apps"]:
        set_modes(dest / spec["name"])
        require(describe(dest / spec["name"]) == spec, "request does not match payload")
    return meta
