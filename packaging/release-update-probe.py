"""Offline release smoke test. Only temporary copies are staged, never launched."""
import argparse
from base64 import b64decode, b64encode
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import tarfile
from tempfile import TemporaryDirectory


def decode(text):
    return b64decode(text.strip(), validate=True)


def verify(archive, public, signature, version, scratch):
    # Same prehashed Minisign format as the locked Tauri signer. Verify both
    # Ed25519 signatures, including the trusted version comment, via Node's
    # built-in crypto (already on the signing runner). No installed packages.
    key = decode(decode(public).splitlines()[1])
    _, raw, comment, global_sig = decode(signature).splitlines()
    packet = decode(raw)
    if (len(key) != 42 or key[:2] != b"Ed" or len(packet) != 74 or packet[:2] != b"ED"
            or packet[2:10] != key[2:10] or not comment.startswith(b"trusted comment: ")
            or not comment.endswith(b"\tversion:" + version.encode())):
        return False
    with archive.open("rb") as stream:
        digest = hashlib.file_digest(stream, "blake2b").digest()
    # Only public values, no private key and no shell expansion.
    result = subprocess.run(["node", "-e", """
        const {createPublicKey, verify} = require('node:crypto');
        const [x, hash, sig, binding, globalSig] = process.argv.slice(1);
        const key = createPublicKey({format: 'jwk', key: {kty: 'OKP', crv: 'Ed25519',
          x: Buffer.from(x, 'hex').toString('base64url')}});
        const check = (message, signature) =>
          verify(null, Buffer.from(message, 'hex'), key, Buffer.from(signature, 'hex'));
        process.exit(check(hash, sig) && check(binding, globalSig) ? 0 : 10);
    """, key[10:].hex(), digest.hex(), packet[10:].hex(),
        (packet[10:] + comment[len(b"trusted comment: "):]).hex(), decode(global_sig).hex()], cwd=scratch)
    if result.returncode not in (0, 10):
        raise RuntimeError("Ed25519 verifier failed")
    return result.returncode == 0


def probe(dist, repo, version, previous, public):
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?", version):
        raise ValueError("invalid target version")
    if tuple(map(int, previous.split("."))) >= tuple(map(int, version.split("-")[0].split("."))):
        raise ValueError("expected an earlier stable client")
    metadata = json.loads((dist / "latest.json").read_text())
    platform = metadata["platforms"]["darwin-aarch64"]
    name = f"Otto_{version}_aarch64.app.tar.gz"
    url = f"https://github.com/{repo}/releases/download/v{version}/{name}"
    if metadata["version"] != version or platform["url"] != url:
        raise ValueError("metadata does not identify this release")
    source = dist / name
    size = source.stat().st_size
    if not 0 < size <= 512 * 1024 * 1024:
        raise ValueError("archive outside updater limits")
    signature = platform["signature"]
    with TemporaryDirectory(prefix="otto-release-probe-") as tmp:
        root = Path(tmp)
        active = root / "Otto.app"
        info = Path("Contents/Info.plist")
        (active / info).parent.mkdir(parents=True)
        (active / info).write_bytes(plistlib.dumps({"CFBundleShortVersionString": previous}))
        download = root / "download.part"

        def current():
            return plistlib.loads((active / info).read_bytes())["CFBundleShortVersionString"]

        def install(sig):
            if not verify(download, public, sig, version, root):
                return False
            with tarfile.open(download) as archive:
                archive.extractall(root / "stage", filter="data")
            staged = root / "stage/Otto.app"
            if plistlib.loads((staged / info).read_bytes())["CFBundleShortVersionString"] != version:
                raise ValueError("staged version does not match metadata")
            active.rename(root / "previous.app")
            os.replace(staged, active)
            return True

        with source.open("rb") as stream:
            download.write_bytes(stream.read(min(size // 2, 65536)))
        if install(signature) or current() != previous:
            raise ValueError("partial download altered previous version")
        # Start fresh after the interruption, then inject a bad signature.
        shutil.copyfile(source, download)
        lines = decode(signature).splitlines()
        packet = bytearray(decode(lines[1]))
        packet[-1] ^= 1
        lines[1] = b64encode(packet)
        invalid = b64encode(b"\n".join(lines))
        if install(invalid) or current() != previous:
            raise ValueError("invalid signature altered previous version")
        if not install(signature) or current() != version:
            raise ValueError("valid recovery failed")
        print(f"Disposable update {previous} → {version}: partial and invalid refused, fresh download staged")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dist", type=Path)
    parser.add_argument("repo")
    parser.add_argument("version")
    args = parser.parse_args()
    config = json.loads(Path("apps/desktop/src-tauri/tauri.conf.json").read_text())
    versions = re.findall(r"^### What's new in (\d+\.\d+\.\d+)$", Path("CHANGELOG.md").read_text(), re.M)
    previous = versions[versions.index(args.version.split("-")[0]) + 1]
    probe(args.dist, args.repo, args.version, previous, config["plugins"]["updater"]["pubkey"])
