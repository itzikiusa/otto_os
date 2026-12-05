# Otto contributor instructions

- Protect real sessions, databases, repositories and workspace files. Use isolated fixtures for tests. Inspect user-owned files before editing them and preserve unrelated changes. Get explicit approval for destructive Git, data deletion, publication and operations on remote or production systems.
- Preserve daemon loopback defaults. Store credentials in the platform secret store and keep only references in SQLite. Keep migrations compatible with the preceding build, including CHECK constraints, defaults, and data preserved by a table rebuild.
- For wire changes, update the relevant [contract](docs/contracts/) and [UI type](ui/src/lib/api/types/) together. Review payloads, errors, optional fields and older clients.
- Keep the UI consistent with the [design guidelines](docs/design/guidelines/README.md). Use shared page chrome and controls. Prefer one main action and put infrequent controls in overflow. Design loading, empty, failure and loaded states. Keep agent work attributed and reviewable. An outward action presents the destination, content and audience before confirmation.
- Review changed surfaces in light and dark, with a keyboard, and at relevant narrow widths. Make coordinate-positioned popups clamp and scroll. Test with enough items to overflow. Attach the visual evidence when requesting UI review.
- Keep Cargo target directories separate across worktrees. Coordinate heavy invocations and preserve existing build caches. Report which verification ran and any failure or skip.

Run `scripts/check.sh` for the scoped gate and `scripts/check.sh --dry-run` to see its scope. To check the message after committing, run the same scoped gate or `python3 scripts/check-branch.py "$(git merge-base HEAD main)"`. For UI-only feedback use `npm --prefix ui run check`. Packaging and deployment are documented in [the release runbook](docs/RELEASE.md).
