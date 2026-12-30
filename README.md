# Apple distribution for itzikiusa

This isolated signing tool uses the existing Developer ID Application certificate and App Store Connect notary credentials in Otto’s protected `release` environment. It can sign standalone Mac applications from private and public repositories owned by the same GitHub account. Projects do not receive Otto’s credentials. The signer does not use Otto’s update key.

The signer runs on a dedicated `apple-distribution` branch in Otto. A request adds a single empty commit containing an unpublished draft ID and a SHA-256 digest. Only the originating project creates a release tag or publishes a release. The signing tool never creates a tag, changes Otto’s default branch, or signs an Otto update.

## Before activation

This checkout alone gives no access to signing. The owner needs to review the signer files, the branch protections and the change in release environment scope before deployment.

1. In `itzikiusa/otto_os`, restrict creation and updates of exactly `refs/heads/apple-distribution` to user ID `37109688`. In a second active rule with no bypass, block deletion and force pushes for that branch. Keep all existing protections on other refs.
2. Publish the reviewed signer tree only to that branch. Its creation does not run the signing job. Do not merge it into the application branch. Verify the tree, rules and branch head on GitHub.
3. Add exactly the branch `apple-distribution` to the existing `release` environment’s deployment policy. Keep the existing tag policy and sole required reviewer. This makes that branch eligible for the environment’s secrets after owner approval. It must be trusted as much as the ordinary release workflow.
4. Keep one request in flight at a time. Verify the trigger actor, request digest, empty diff and parent tree before allowing an environment deployment. A new request invalidates any unapproved older request. Each request must start a fresh run. To stop accepting requests, remove only this branch from the environment policy.

## Prepare a request on a Mac

Use an owner-controlled checkout of the signer, Python 3, the GitHub CLI signed in to github.com as the owner and Xcode command line tools. Use only release builds you have reviewed. The client checks the claimed repository and commit. The owner is responsible for establishing that the submitted binaries came from that source.

```sh
git clone --depth 1 --single-branch --no-tags --branch apple-distribution git@github.com:itzikiusa/otto_os.git apple-distribution
cd apple-distribution
umask 077
work=$(mktemp -d)
request="$work/request"
repo=itzikiusa/example
revision=$(git -C "$project" rev-parse HEAD)
python3 -B broker.py prepare "$request" "$repo" "$revision" "$project/Example.app"
```

Set `project` to a trusted local checkout of the app repository. Additional app paths may follow the first one. Inspect the copies in `$request/prepared`, test them and record the printed SHA-256. The client strips debug symbols from copies and verifies their identifiers. It leaves the originals unchanged. Do not submit private keys, provisioning material, customer data or unrelated files.

The supported format is a self-contained ad hoc signed `.app` with a conventional bundle ID, an executable and optional separately signed native helpers under `Contents/MacOS`. Each binary needs a distinct reverse-DNS identifier. Entitlements, plug-ins, embedded frameworks, symlinks, installers, nested bundles and scripts need a separate reviewed policy. The limit is ten apps and less than 2 GB per transfer. The signer never runs the submitted binaries.

## Submit and review

```sh
python3 -B broker.py submit "$request"
gh run list --repo itzikiusa/otto_os --branch apple-distribution --event push --limit 10
```

Only the repository owner can submit. The client creates a temporary, unpublished draft in the signing host, transfers the ZIP and advances the dedicated branch. GitHub requires a draft name in the `tag_name` field. The client never creates that Git ref. The empty commit, digest and workflow run are public. Anyone granted push access to Otto could access drafts. Keep access restricted and remove staging data after verification. Never publish the transfer draft.

Review the request digest and compare the run’s head commit with `$request/request-commit`. Each request needs its own approval. Approve the pending deployment through GitHub, or use the following explicit owner command with the reviewed run ID and digest.

```sh
python3 -B broker.py approve "$request" "$run_id" "$reviewed_sha256"
gh run watch "$run_id" --repo itzikiusa/otto_os --exit-status
python3 -B broker.py collect "$request" "$run_id"
```

GitHub must record an approval by the owner’s numeric ID in the designated environment. A tag, fork, different actor, changed tree, altered digest, wrong branch, rerun or missing approval fails closed. The runner checks out the request’s parent. It checks each signature, submits the apps to Apple and staples the tickets. The workflow token needs contents write permission for the two transfers into and out of the unpublished draft. The certificate and notary key are available only in separate steps on the disposable runner. No signing material goes to the client or the submitting repository.

## Finish

The signed archives and extracted apps are in `$request/signed`. The client checks the GitHub digest, Developer ID team, executable identifiers, hardened runtime, timestamp, stapled tickets and Gatekeeper. Review the final binaries, copy the ZIPs to the intended release, and verify the published bytes. The client never creates a public release.

```sh
python3 -B broker.py retire "$request"
```

This removes only that verified temporary transfer draft. A failed run leaves the draft for owner inspection. Run `python3 -B -m unittest` and `actionlint .github/workflows/apple-sign.yml` before introducing a new signer version.
