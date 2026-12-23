# Release checklist

Two ways to make an Otto build (macOS only; there is no Makefile):

- **Published release (CI).** A `v<version>` tag builds, signs and drafts a
  GitHub Release with the DMG and the in-app updater's files
  (`.github/workflows/release.yml`). This is what people download and what
  installed release builds update to. One-time setup and the one-step release
  are below.
- **Local build** with your own certificate: the gated checklist from
  [§0](#0-pre-flight) on (`packaging/deploy.sh` chains it). A local build never
  updates itself.

## Published releases

### What the workflow does

Only a pushed `v*` tag starts it. Every job checks out exactly the tagged
commit, and nothing reads or writes a cache.

1. **ci-gate.** The tag must be `v<semver>` and exist. Its commit must be on
   `main`, with a green `ci.yml` push run there.
2. **build** (no secrets in this job: it runs the npm and cargo build).
   - The tag must equal the version in `crates/ottod/Cargo.toml`,
     `apps/desktop/src-tauri/Cargo.toml` and `desktop.json`.
   - `CHANGELOG.md` must have a `### What's new in <X.Y.Z>` section. A candidate
     `X.Y.Z-rc.N` also needs its own `#### X.Y.Z-rc.N` part inside it, newest
     first: its release text and the update dialog show only that part (a
     final `X.Y.Z` shows the whole section). A missing part fails the build.
   - Both macOS jobs check the tag and notes before compiling. Each builds the
     UI, then one compiles `ottod` with `embed-ui` while the other builds the
     Rune desktop shell with Cargo. The shell job assembles the app with
     `packaging/build-desktop.py --profile dist --shell-only`. Assembly
     compares every bundled frontend file and SHA-256 digest against the
     frontend embedded in the daemon, installs `ottod` into the app, and checks
     both arm64 executables and the Info.plist. Neither job includes Kiri.
   - The standalone Rust signer in `packaging/signer` keeps the archive format
     and signed version comment compatible with existing installations.
     Its tests use a disposable key and the installed updater verifier.
3. **sign** runs in the GitHub Environment `release`. It waits for your approval
   and is the only job that sees the secrets. Its token is read-only.
   - It builds the signer with Cargo’s locked dependencies before loading any keys. It imports the
     Developer ID `.p12` into a throwaway keychain.
   - `release-artifacts.sh bundle`
     ([source](../packaging/release-artifacts.sh)):
     1. signs with `sign.sh` (hardened runtime, Apple's secure timestamp);
     2. checks the app, `ottod` (and `kiri`) each against its own identifier and
        the accepted Developer ID team in
        `apps/desktop/src-tauri/release-identity.json`;
     3. has Apple notarize the app and staples the ticket to it;
     4. packs `Otto_<v>_aarch64.app.tar.gz` from the stapled app with no
        AppleDouble files, and proves its signature survives a literal
        extraction;
     5. makes the DMG, signs it, has Apple notarize it and staples it; writes
        its `.sha256` and the notes.
   - It deletes the keychain, the `.p12` and the notary key, also on failure.
   - `release-artifacts.sh update` signs the archive with the update key,
     bound to `<v>`, and writes `latest.json`. The two private keys are never
     on the runner at the same time.
   - A disposable client checks those files against the release public key.
     It rejects a partial copy and a changed signature, downloads a fresh
     local copy and checks the staged bundle version. The probe only writes
     under a temporary directory and never launches an app.
4. **publish** creates a **draft** release with those five files. It is the
   only job with a write token, and it has no secrets and no checkout. A `-rc`
   version becomes a prerelease draft.

Nothing reaches anyone until you **publish** the draft. Installed apps read
`https://github.com/itzikiusa/otto_os/releases/latest/download/latest.json`,
which resolves only to the newest published release that is not a prerelease.
A copy with **Settings ▸ Updates ▸ Include release candidates** on reads the
newest published release of any kind instead (GitHub's API list), so a
published pre-release reaches those copies and no others.

### Watch a release and investigate waits

From the repository root with Python 3.13 and an authenticated GitHub CLI,
run `python3.13 packaging/release-monitor.py itzikiusa/otto_os RUN_ID --watch`.
The table refreshes every minute. Omit `--watch` for a single summary.
It shows queuing time, start time, the current step and the last recorded
step transition. A quiet log during compilation need not indicate a stall.
Warnings begin at 10 minutes in the runner queue, 45 minutes in a build step
and 75 minutes in the combined signing and notarization step.

Add `--retry-runner` to permit **one** job retry if the initial run concluded
with a confirmed runner allocation failure before any steps ran. The monitor
checks the tag and commit again first. It refuses to replay started jobs,
approval waits, signing or publication. GitHub schedules previously skipped
dependents through the usual checks and approval. The default command only
reads GitHub.

The daemon job publishes wall time, peak process RSS, final link duration and
the five most expensive dependencies in the job summary and the
`otto-daemon-profile` artifact. To compare three downloaded profiles, run
`python3.13 packaging/release-profile.py compare a.json b.json c.json`.
The commit and runner image must match and all three attempts must differ.

To repeat the offline update probe, put the downloaded `latest.json` and
its matching `.app.tar.gz` in one directory. From the matching tagged checkout
run `python3.13 -I packaging/release-update-probe.py DIST_DIR itzikiusa/otto_os VERSION`
with the numeric version (omit the leading `v`) and Node on PATH.

### One-time setup (owner)

The private files live in `~/otto-release/` on the owner's Mac, with a backup
in his password manager. They never go into the repository.

1. **Signing certificate**: a *Developer ID Application* certificate of the
   Apple Developer team. Only the Account Holder can create one.

   ```bash
   cd ~/otto-release && umask 077
   openssl req -new -newkey rsa:2048 -nodes -keyout developer-id-application.key \
     -out developer-id-application.certSigningRequest -subj "/CN=Otto Developer ID Application"
   # developer.apple.com ▸ Certificates ▸ + ▸ Developer ID Application ▸ G2 Sub-CA:
   # upload the request (Apple accepts each request file once) and download
   # developerID_application.cer into this folder. Then:
   # The .p12 carries Apple's intermediate too, so the chain is complete
   # wherever it is imported:
   curl -fsSO https://www.apple.com/certificateauthority/DeveloperIDG2CA.cer
   openssl x509 -inform DER -in DeveloperIDG2CA.cer -out g2.pem
   openssl x509 -inform DER -in developerID_application.cer -out cert.pem
   openssl pkcs12 -export -inkey developer-id-application.key -in cert.pem -certfile g2.pem \
     -keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES -macalg sha1 \
     -out developer-id-application.p12      # asks for a password; keep it
   ```

   - To sign on this Mac as well, import it:
     `security import developer-id-application.p12 -k ~/Library/Keychains/login.keychain-db -T /usr/bin/codesign`.
   - The certificate expires; the current one on 2027-12-26. Installed apps
     accept the team, not one certificate, so a renewed certificate needs only
     new `OTTO_SIGN_P12_BASE64` and `OTTO_SIGN_P12_PASSWORD` secrets (and
     `signingIdentity`, if the name changed).

2. **Notary key**: App Store Connect ▸ Users and Access ▸ Integrations ▸ App
   Store Connect API ▸ Team Keys ▸ **+**, access *Developer*. Download
   `AuthKey_<KEY ID>.p8` (Apple offers it once) and note the Issuer ID. To
   notarize from this Mac too:

   ```bash
   xcrun notarytool store-credentials otto-notary \
     --key ~/otto-release/AuthKey_<KEY ID>.p8 --key-id <KEY ID> --issuer <ISSUER ID>
   ```

3. **Update key** (the Minisign signer asks for a password)

   ```bash
   cargo run --locked --release --manifest-path packaging/signer/Cargo.toml -- generate ~/otto-release/otto-update.key
   ```

   Generate this pair only for a new distribution. An existing deployment must
   retain the original update key and password. The release job maps the
   existing GitHub secret names to `OTTO_UPDATE_PRIVATE_KEY` and
   `OTTO_UPDATE_KEY_PASSWORD`. Losing the key requires a manual DMG install.

4. **The public halves are in the repository**:
   - `apps/desktop/src-tauri/desktop.json` → `plugins.updater.pubkey` = the
     content of `~/otto-release/otto-update.key.pub`.
   - `apps/desktop/src-tauri/release-identity.json` → `"test": false`,
     `"signingIdentity"` = the certificate's full name,
     `"acceptedTeams": ["<TEAM ID>"]`.
   - Installed apps refuse an update signed by any other team. To move to
     another team, first ship a release that lists both.
   - A build from the throwaway TEST values (`make-cert.sh`, the TEST update
     key) is refused by every release job
     (`release-manifest.py check-release-config`) and never installs an update.

5. **GitHub Environment, secrets and tag protection** (`gh` as the repository
   admin):

   ```bash
   R=itzikiusa/otto_os
   gh api -X PUT repos/$R/environments/release --input - <<JSON
   {"reviewers":[{"type":"User","id":$(gh api user --jq .id)}],
    "deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}
   JSON
   gh api -X POST repos/$R/environments/release/deployment-branch-policies -f name='v*' -f type=tag
   base64 -i ~/otto-release/developer-id-application.p12 | gh secret set OTTO_SIGN_P12_BASE64 --repo $R --env release
   gh secret set OTTO_SIGN_P12_PASSWORD --repo $R --env release            # paste the .p12 password
   base64 -i ~/otto-release/AuthKey_<KEY ID>.p8 | gh secret set OTTO_NOTARY_KEY_BASE64 --repo $R --env release
   gh secret set OTTO_NOTARY_KEY_ID --repo $R --env release --body '<KEY ID>'
   gh secret set OTTO_NOTARY_ISSUER --repo $R --env release --body '<ISSUER ID>'
   gh secret set TAURI_SIGNING_PRIVATE_KEY --repo $R --env release < ~/otto-release/otto-update.key
   gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --repo $R --env release  # paste the key password
   # Only admins may create, move or delete v* tags:
   gh api -X POST repos/$R/rulesets --input - <<'JSON'
   {"name":"release tags","target":"tag","enforcement":"active",
    "conditions":{"ref_name":{"include":["refs/tags/v*"],"exclude":[]}},
    "rules":[{"type":"creation"},{"type":"update"},{"type":"deletion"}],
    "bypass_actors":[{"actor_id":5,"actor_type":"RepositoryRole","bypass_mode":"always"}]}
   JSON
   ```

   - The rolling `latest` prerelease from the retired monthly workflow is no
     longer updated. Delete it when you like:
     `gh release delete latest --repo $R --cleanup-tag`.

### Releasing a version (one step)

1. Bump the version and add `### What's new in <version>` to `CHANGELOG.md` in the
   release PR, as usual (§0) — for a candidate, a `#### <version>` part at the
   top of that section with only what it adds. Merge it.
2. Tag the merged commit and push the tag:

   ```bash
   git fetch origin && git tag v0.6.1 origin/main && git push origin v0.6.1
   ```

3. In **Actions ▸ Release**, approve the `release` deployment. The run waits
   for it after the build, about an hour after the tag; signing and Apple's
   two notarizations then take from ten minutes to an hour.
4. Open the draft.
   - Check the notes and attach the tour film by hand.
   - Optionally check an asset: `spctl -a -vv Otto.app` should say
     `source=Notarized Developer ID`.
   - Click **Publish**.
5. Check what installed apps will see:
   `curl -sL https://github.com/itzikiusa/otto_os/releases/latest/download/latest.json | jq .version`.

A failed or wrong draft:
- `gh release delete v0.6.1 --repo itzikiusa/otto_os --yes` deletes the draft
  and keeps the tag.
- A flaky failure: **Re-run all jobs** on that run. This builds the same commit.
- A fix in the code needs a new commit, and therefore a new tag. Tag the next
  version, or move the tag as admin:
  `git push origin :refs/tags/v0.6.1`, then tag the fixed commit and push.
  There is no manual "Run workflow". A run always builds the commit the tag
  points to.

The updater code first shipped in 0.6.0, but the DMGs of 0.6.0 and earlier
were built and signed locally and never update themselves. The first release
this workflow publishes (0.6.1 in the examples here) is the first that does;
the first real update is therefore the one after it.

### Before relying on updates: the clean-Mac check (owner, once)

The updater's unit tests run on throwaway bundles in temp folders; these steps
need a Mac (or a macOS VM) that has never had Otto, under a normal user
account. Use release candidates built by the workflow, e.g. `0.6.1-rc.1`,
`0.6.1-rc.2` and `0.6.1-rc.3`.

A candidate stays a **pre-release**, which is how the workflow drafts a `-rc`
version: publish the draft as it is
(`gh release edit v0.6.1-rc.4 --repo itzikiusa/otto_os --draft=false`).
GitHub never counts a pre-release as "latest", so only copies with
**Settings ▸ Updates ▸ Include release candidates** on are offered it. Turn
that on on the test Mac. Every copy, with the switch on or off, moves to
0.6.1 when it is published, since 0.6.1 > 0.6.1-rc.N.

0.6.1-rc.2 has no such switch and looks only at `/releases/latest`. To move
a copy of it on, publish the next candidate as the Latest release once, and
set it back when that copy has updated:

```bash
gh release edit v0.6.1-rc.3 --repo itzikiusa/otto_os --draft=false --prerelease=false --latest
gh release edit v0.6.1-rc.3 --repo itzikiusa/otto_os --prerelease
```

This is safe only **before 0.6.1 itself is published**: no other installed
copy has the updater until then. Once 0.6.1 is out, never mark a candidate
Latest; every installed copy would update to it.

1. Download the rc.1 DMG with Safari, drag Otto to /Applications, open it:
   macOS must ask only its usual "downloaded from the Internet" question, with
   no Privacy & Security step.
2. Use what needs a permission once: paste from the clipboard history
   (Accessibility), take a snip (Screen Recording), dictate (Microphone), save a
   secret (one Keychain "Always Allow" for `ottod`).
3. Start a shell session, a Threads conversation mid-turn and an SSH terminal.
4. Publish rc.2 (above). Within 30 min (or Otto ▸ Check for
   Updates…) the sidebar shows the update. Download it; the restart dialog must list the SSH terminal as
   ending and the shell and thread as kept. With **Install updates
   automatically** on, the download starts by itself and, once verified,
   **Restart to update to rc.2** appears by the account chip and as
   **Otto ▸ Restart to Update to …** under Check for Updates…; both name what
   keeps running and ask once before the restart.
5. Restart to update. Check:
   - no "Background Items Added" banner blocks it, and no App Management
     prompt ("Otto wants to modify apps") appears;
   - Otto comes back on rc.2 (Otto ▸ About) within about 2 minutes, the shell
     and thread are still there, the turn continued;
   - no permission and no Keychain prompt is asked again;
   - `~/Library/Application Support/Otto/updates/previous/Otto.app` is rc.1 and
     `xattr -l /Applications/Otto.app` shows no `com.apple.quarantine`.
6. Failure path: publish an rc.3 whose daemon exits at start.
   The update must roll back to rc.2 by itself, say "failed and was undone", and not offer
   rc.3 again.
7. A standard (non-admin) account: the update row says the account can't
   replace apps in /Applications and offers the DMG; nothing is downloaded.
8. Leave the Keychain prompt of step 2 unanswered during an update: the
   finisher must still see the new version (it reads only `/api/v1/meta`).

## Local build

> The commands below use macOS (Apple Silicon or Intel), Rust stable, Node 26.13.0 or newer, Python 3.13, and a
> one-time signing identity (`packaging/make-cert.sh`). The standalone Rune
> workspace remains at `apps/desktop/src-tauri` for build path compatibility.
> Its `desktop.json` specifies the version, app identifier, icon and minimum macOS version.

## 0. Pre-flight

- [ ] On a clean tree (`git status` shows nothing unexpected) and the right branch.
- [ ] In the release PR, refresh the CVE list the security scanner ships with
      (`crates/otto-security/data/cve-packages.json.gz`), so new CVEs are matched offline:

      ```sh
      gh release download --repo CVEProject/cvelistV5 --pattern '*_all_CVEs_at_midnight.zip.zip' -D /tmp/cve
      python3 scripts/build-cve-packages.py /tmp/cve/*_all_CVEs_at_midnight.zip.zip
      cargo test -p otto-security --lib cve_packages
      ```

- [ ] For a new version, update the three shipping version fields in
      `crates/ottod/Cargo.toml` (`[package].version`),
      `apps/desktop/src-tauri/Cargo.toml`, and
      `apps/desktop/src-tauri/desktop.json` (`version`).
      From the repository root, set `TAG` to the intended full tag including the
      leading `v`. Check the version, review the extracted notes and validate
      the signing configuration before packaging.

      ```sh
      python3.13 -I packaging/release-manifest.py check-version "${TAG:?Set TAG first}" &&
        python3.13 -I packaging/release-manifest.py notes "${TAG#v}" &&
        python3.13 -I packaging/release-manifest.py check-release-config
      ```

      Signed artifacts and the published updater feed require separate checks.
- [ ] `docs/contracts/*.md` and `ui/src/lib/api/types.ts` are in sync (no drift).

## 1. Verify (gates — all must pass)

```bash
# Rust workspace (daemon crates + ottod)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check --workspace
cargo test --workspace

# UI type-check
cd ui && npm ci && npm run check && cd ..
```

- [ ] `cargo fmt --all --check` clean
- [ ] `cargo clippy … -D warnings` clean
- [ ] `cargo check --workspace` clean
- [ ] `cargo test --workspace` green
- [ ] `npm run check` clean (svelte-check + tsc)

## 2. Build artifacts

```bash
# 1. Frontend → ui/dist
cd ui && npm run build && cd ..

# 2. Use the same static OpenSSL archives as the macOS release job.
export OPENSSL_DIR="$(brew --prefix openssl@3)"
export OPENSSL_STATIC=1 OPENSSL_ROOT_DIR="$OPENSSL_DIR"
cargo build --locked --release -p ottod --features embed-ui
#   `embed-ui` bakes ui/dist into the binary so the daemon serves the SPA
#   same-origin — https://<host>/ returns the app (hash-router deep links /
#   refresh / back all resolve correctly). REQUIRED for remote / phone access
#   over HTTP or a Cloudflare Tunnel; without it those requests get the
#   "UI not embedded" placeholder while /api/v1/health still reports ok, so a
#   redeploy that drops the feature breaks sharing with no obvious symptom.
#   A desktop-only build can omit this flag. The Rune shell loads the
#   frontend from Contents/Resources/ui inside the application bundle.
#   Build order matters: step 1 (npm run build → ui/dist) MUST run first,
#   because rust-embed reads ui/dist at compile time.
#   See docs/remote-access-runbook.md for exposure (Cloudflare Tunnel) + PWA install.
#   `packaging/deploy.sh` does all of this with embed-ui on by default.

# 3. Build the Rune desktop executable and assemble the unsigned app.
python3 packaging/build-desktop.py --profile release
app=apps/desktop/src-tauri/target/release/bundle/macos/Otto.app
python3 packaging/build-desktop.py --check-assembly "$app"
plutil -lint "$app/Contents/Info.plist"
for binary in otto-desktop ottod; do
  deps="$(otool -L "$app/Contents/MacOS/$binary")" || exit 1
  if printf '%s\n' "$deps" | grep -E '/opt/homebrew/|/usr/local/'; then
    echo "$binary depends on a developer machine library" >&2
    exit 1
  fi
done
```

- [ ] Rebuild `ui/dist` before compiling `ottod`.
- [ ] Confirm the app includes both executables and the frontend.
- [ ] Verify both executables can load without Homebrew.
- [ ] Check the version, identifier, icon, `otto://` handler and microphone
      and speech usage descriptions in the assembled Info.plist.

## 3. Sign (macOS requires it)

Signing with the **same** stable identity each time keeps macOS TCC approvals
(network, accessibility, …) persistent across rebuilds. `sign.sh` also ensures
the cert is **trusted for code signing**, which is what keeps login-keychain
"Always Allow" grants from re-prompting on every rebuild — see
[`packaging/README.md`](../packaging/README.md).

```bash
# One-time, if not already created (also trusts the cert for code signing):
packaging/make-cert.sh

# Sign the app and the standalone ottod (path the sidecar copy came from):
packaging/sign.sh apps/desktop/src-tauri/target/release/bundle/macos/Otto.app target/release/ottod
```

- [ ] Signing identity `Otto Dev Signing` present
      (`security find-identity -p codesigning`)
- [ ] Cert trusted for code signing
      (`security dump-trust-settings | grep -i "Otto Dev Signing"`)
- [ ] `packaging/sign.sh` reports the bundle + sidecar signed
- [ ] `codesign -dv <Otto.app>` shows the expected Identifier/Authority

> **Shortcut:** steps 2–5 (build → sign → install → relaunch → verify) are
> chained in [`packaging/deploy.sh`](../packaging/deploy.sh) — run that for a
> one-command local redeploy.

## 4. DMG

Create the DMG from the signed app. The local deploy script runs this step
when passed `--dmg`.

```bash
packaging/dmg.sh apps/desktop/src-tauri/target/release/bundle/macos/Otto.app Otto.dmg
```

- [ ] DMG created and opens; dragging to `/Applications` installs cleanly

## 5. Install & smoke test

Install with `ditto` (it preserves the signature). The app self-deploys the
`ottod` daemon under the `com.otto.daemon` launchd agent on launch.

```bash
app=apps/desktop/src-tauri/target/release/bundle/macos/Otto.app
if [ -e /Applications/Otto.app ] || [ -L /Applications/Otto.app ]; then
  echo "Otto is already installed. Use packaging/deploy.sh for a local update."
elif codesign --verify --strict "$app"; then
  ditto "$app" /Applications/Otto.app && open /Applications/Otto.app
fi
```

> If the app was already running, **quit it first** (`osascript -e 'quit app
> "Otto"'`) and re-`open` — the daemon is redeployed only at app start.

- [ ] First run prompts for a root password and workspace setup.
- [ ] The daemon is live on loopback:
      `curl -s localhost:7700/api/v1/health` → `{"ok":true}`.
- [ ] The freshly deployed `~/Library/Application Support/Otto/bin/ottod` matches
      the bundled `Contents/MacOS/ottod` (a new `ottod` pid is running).
- [ ] Open a session (claude/codex/shell), a git repo, and a DB connection — no
      crashes; no permission prompts that should have been auto-trusted.

### Rolling back

A bad local deploy rolls back automatically when verification fails. To roll
back by hand, follow
[packaging/README.md — Recovery](../packaging/README.md#recovery-rolling-back-a-bad-deploy). Roll back
the app and the daemon together: the app's supervisor reinstalls its bundled
`ottod` at every launch, so restoring `bin/ottod.prev` alone does not stick
while a newer app is installed.

Before rolling back below 0.3.0, close and delete any Muse threads: a 0.2.x
daemon can't read a Muse thread row, and its Threads list then fails to load.
Builds from 0.3.0 on skip (and log) a thread row with a provider they don't
know.

## Walkthrough videos (separate from the DMG)

The in-app Walkthroughs page streams its MP4s from the rolling GitHub release
tagged **`walkthroughs`** (`https://github.com/itzikiusa/otto_os/releases/download/walkthroughs/<Id>.mp4`);
they are **not** in `ui/dist`, `ottod`, or `Otto.app` (that was ~135 MB in each).
Only when the videos were re-rendered (`marketing/videos/`):

```bash
packaging/publish-walkthroughs.sh   # 720p re-encode → gh release upload --clobber
```

- [ ] `curl -sI -r 0-1023 https://github.com/itzikiusa/otto_os/releases/download/walkthroughs/Intro.mp4`
      → `302`, then `206` with `Accept-Ranges: bytes` from the CDN.
- [ ] The release stays a **pre-release** so it never becomes "Latest".
- [ ] `ui/dist/` contains no `walkthroughs/` directory (`du -sh ui/dist` ≈ 22 MB).

## 6. Publish (only when explicitly approved)

- [ ] Publishing is the CI flow in [Published releases](#published-releases):
      push the `v<version>` tag, approve, review the draft, Publish. A locally
      signed DMG is signed with your own certificate, so installed release
      builds would refuse it as an update; once the workflow has published
      its first release, don't attach one to a release. (The releases up to
      0.6.0 carry a locally built DMG.)

---

**Background daemon (optional, for a standalone install):**
`packaging/com.otto.daemon.plist` is the `launchd` template that runs `ottod`
on port `7700`. Both it and the plist the app's supervisor installs set
`ProcessType=Interactive`: launchd's default (and `Background`) throttles CPU
and I/O for the daemon and every PTY child it spawns, which shows up as
keystroke-echo lag. Verify with
`launchctl print gui/$UID/com.otto.daemon | grep -i 'process type'`.
Both also set `ExitTimeOut=30` (ottod caps its HTTP drain at ~3 s and bounds
each teardown step, so launchd never has to SIGKILL a stopping daemon) and send
stdout/stderr to `~/Library/Logs/Otto/ottod.{stdout,stderr}.log` — panics land
there (and in `ottod.log`, with a backtrace). Under launchd only warnings and
errors are mirrored to stderr; `ottod.log.*` keeps the newest 30 daily files.
