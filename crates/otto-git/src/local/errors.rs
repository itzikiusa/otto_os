//! How a failed `git` invocation maps to an [`Error`]: a local refusal is a
//! 409 the user can act on, a rejected push a 409 with a next step, anything
//! else an `Upstream` 502 with an auth hint when credentials failed. Split out
//! of `local.rs`; re-exported there so `crate::local::upstream_err` & co. keep
//! resolving.

use crate::output_noise::is_noise_line;
use otto_core::{Error, Result};

/// `Ok` when a failed `git diff HEAD` only means HEAD is unborn (no commits
/// yet) — the one failure the `Working` target falls back from. Anything else
/// (corrupt index, missing object) is the error, never an empty diff.
pub(crate) fn unborn_or_err(stderr: &str, stdout: &[u8], code: Option<i32>) -> Result<()> {
    // No path: "ambiguous argument 'HEAD': unknown revision"; with `-- <path>`:
    // "bad revision 'HEAD'". A HEAD naming a MISSING object ("bad object
    // HEAD") is corruption, not an empty repository.
    const UNBORN: [&str; 3] = [
        "ambiguous argument 'HEAD'",
        "unknown revision",
        "bad revision 'HEAD'",
    ];
    if UNBORN.iter().any(|m| stderr.contains(m)) {
        return Ok(());
    }
    Err(upstream_err(stderr, &String::from_utf8_lossy(stdout), code))
}

/// True when git's own message says the LOCAL repository refused the operation
/// — a dirty tree, an unconfigured upstream, divergent branches, an unfinished
/// merge. Nothing is wrong with the remote (git usually never even dialled it),
/// so these must NOT surface as `Error::Upstream`/502: the UI reports a 502 as
/// "the git provider is unavailable" and raises a global outage banner, which
/// for "please commit your changes before you merge" is simply untrue.
///
/// Matched on git's stable porcelain wording; anything unrecognised keeps the
/// conservative 502 (a genuine network/auth failure looks like nothing here).
pub(crate) fn local_refusal(msg: &str) -> bool {
    const MARKERS: [&str; 34] = [
        "local changes to the following files would be overwritten",
        "would be overwritten by",
        "please commit your changes or stash them",
        "you have unstaged changes",
        "cannot pull with rebase",
        "need to specify how to reconcile divergent branches",
        "there is no tracking information for the current branch",
        "you have not concluded your merge",
        "fix conflicts and run",
        "refusing to merge unrelated histories",
        "not something we can merge",
        "no such ref was fetched",
        // Unresolved index / mid-operation refusals (merge onto a conflicted
        // index, a second cherry-pick, …).
        "you need to resolve your current index first",
        "you have unmerged files",
        "unmerged files",
        "cherry-pick or revert is already in progress",
        "a rebase is in progress",
        "no rebase in progress",
        // A bad/unknown ref is the caller's input, not a provider outage.
        "did not match any file",
        // `checkout <name> --` of a name that is no revision.
        "invalid reference",
        // Nothing to do — e.g. `commit` with an empty index.
        "nothing to commit",
        // A concurrent git process holds the index lock — transient, retryable.
        "index.lock",
        "another git process seems to be running",
        // `pull --ff-only` on a diverged branch — the caller's choice of mode,
        // not an outage.
        "not possible to fast-forward",
        // Push/pull on a detached HEAD, or pushing an unborn branch (no
        // commit yet) — nothing was sent anywhere.
        "you are not currently on a branch",
        "src refspec",
        // Unborn branch (no first commit) — stash/log have nothing to act on.
        "you do not have the initial commit yet",
        "does not have any commits yet",
        // A conflicted path handed to restore/unstage — resolve it first.
        "is unmerged",
        // Branch create/rename/delete refusals: a bad or taken name, or a
        // branch another worktree has checked out.
        "is not a valid branch name",
        "already exists",
        "used by worktree",
        // Publish on a repo with no remote — nothing was dialled.
        "no configured push destination",
        // A cherry-pick/revert whose change is already in HEAD.
        "is now empty",
    ];
    let lc = msg.to_ascii_lowercase();
    MARKERS.iter().any(|m| lc.contains(m))
}

/// Local failures that are the person's setup, never the remote's (G-051):
/// a 409 with the next step instead of a 502 "provider unavailable".
const LOCAL_FAILURES: [(&str, &str); 4] = [
    (
        "please tell me who you are",
        "set your name and email (git config user.name and user.email), then commit again",
    ),
    (
        "gpg failed to sign the data",
        "commit signing failed: unlock your signing key or check user.signingkey, then commit again",
    ),
    (
        "is not fully merged",
        "the branch has commits no other branch has; delete it with force to drop them",
    ),
    ("no such path", "the file does not exist in that revision"),
];

/// Stable prefix of the 409 a non-fast-forward push rejection maps to. The UI
/// matches on it to offer "Pull" / "Force push with lease…" instead of a dead
/// end — keep it in sync with `ui/src/modules/git/push-errors.ts`.
pub const PUSH_REJECTED: &str = "push rejected: the remote branch has commits yours doesn't";
/// Stable prefix of the 409 a refused force-with-lease maps to.
pub const PUSH_LEASE_REFUSED: &str = "force push refused: the remote branch moved";

/// Map a failed `git push` to an error the caller can act on. A rejection
/// because the remote has commits we don't (`fetch first` / `non-fast-forward`)
/// or a refused lease (`stale info` / `remote ref updated since checkout`) is
/// a LOCAL-state 409 — nothing is wrong with the provider, and calling it a 502
/// told the user the remote was down when the fix is "pull first". Everything
/// else (auth, network, hook/protected-branch refusals) goes through
/// [`upstream_err`].
pub(crate) fn push_err(stderr: &str, stdout: &str, code: Option<i32>) -> Error {
    let rejected = stderr
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("! [rejected]"));
    if let Some(line) = rejected {
        if line.contains("(stale info)") || line.contains("(remote ref updated since checkout)") {
            return Error::Conflict(format!(
                "{PUSH_LEASE_REFUSED} since you last fetched and integrated it — fetch, review \
                 the new commits, then try again ({line})"
            ));
        }
        if line.contains("(fetch first)") || line.contains("(non-fast-forward)") {
            return Error::Conflict(format!(
                "{PUSH_REJECTED} — pull to bring them in, then push again ({line})"
            ));
        }
    }
    // `--recurse-submodules=check` (G-103): git lists the paths under this line.
    if let Some((_, rest)) = stderr.split_once("not be found on any remote:") {
        let paths: Vec<&str> = rest
            .lines()
            .map(str::trim)
            .skip_while(|l| l.is_empty())
            .take_while(|l| !l.is_empty())
            .collect();
        return Error::Conflict(format!(
            "push refused: submodule {} points at a commit that is not on its remote — push the submodule first, then push again",
            paths.join(", ")
        ));
    }
    upstream_err(stderr, stdout, code)
}

/// A failed LOCAL write (commit, merge…): when git's message matches nothing
/// known — typically a hook that refused — the person gets git's whole
/// output (the last [`WRITE_ERR_LINES`] lines) as a 409, not one line under
/// a 502 (G-138).
pub(crate) fn local_write_err(stderr: &str, stdout: &str, code: Option<i32>, verb: &str) -> Error {
    match upstream_err(stderr, stdout, code) {
        Error::Upstream(_) => {
            let lines: Vec<&str> = stderr
                .lines()
                .chain(stdout.lines())
                .filter(|l| !l.trim().is_empty())
                .collect();
            let cut = lines.len().saturating_sub(WRITE_ERR_LINES);
            let more = match cut {
                0 => String::new(),
                n => format!("… {n} earlier lines not shown\n"),
            };
            Error::Conflict(format!(
                "git {verb} failed (exit {}):\n{more}{}",
                code.map_or_else(|| "?".to_string(), |c| c.to_string()),
                lines[cut..].join("\n")
            ))
        }
        e => e,
    }
}

/// Lines of output [`local_write_err`] keeps (a lint hook's report).
const WRITE_ERR_LINES: usize = 200;

/// A one-line next step for a remote op that failed on CREDENTIALS, appended
/// to the error so "fatal: Authentication failed for …" says where to fix it.
/// `None` for anything that isn't recognisably an auth failure.
fn auth_hint(full_lc: &str) -> Option<&'static str> {
    // Causes git's message names exactly (G-036): each gets its own next step
    // instead of the generic "check the token".
    const CAUSES: [(&str, &str); 5] = [
        (
            "saml sso",
            "the organization enforces SAML single sign-on — authorize the token for it on the forge (token settings → Configure SSO), then retry",
        ),
        (
            "without `workflow` scope",
            "the token lacks the workflow scope needed to change .github/workflows — add it in the forge's token settings, then retry",
        ),
        (
            "protected branch hook declined",
            "the branch is protected on the remote — push to another branch and open a pull request",
        ),
        (
            "write access to repository not granted",
            "the account can read this repository but not write to it — ask for write access or push to a fork",
        ),
        (
            "the requested url returned error: 403",
            "the remote refused the account (no write access, or the token lacks a scope) — check the repository's git account token: Settings → Git Accounts",
        ),
    ];
    if let Some((_, hint)) = CAUSES.iter().find(|(m, _)| full_lc.contains(m)) {
        return Some(hint);
    }
    const HTTPS: [&str; 5] = [
        "authentication failed",
        "could not read username",
        "could not read password",
        "the requested url returned error: 401",
        "the requested url returned error: 403",
    ];
    if full_lc.contains("permission denied (publickey")
        || full_lc.contains("host key verification failed")
    {
        return Some(
            "SSH authentication failed — check that your SSH agent has a key this remote accepts \
             (`ssh-add -l`) and that the host is in known_hosts",
        );
    }
    if HTTPS.iter().any(|m| full_lc.contains(m)) {
        return Some(
            "authentication failed — check the repository's git account token (Settings → Git \
             Accounts: Test, expiry and write scope)",
        );
    }
    None
}

/// A `git fetch` failure that only means "the host doesn't publish this
/// ref" (try the next one) — as opposed to auth / network / repo errors.
pub(crate) fn is_missing_remote_ref(stderr: &str) -> bool {
    let lc = stderr.to_ascii_lowercase();
    lc.contains("couldn't find remote ref") || lc.contains("could not find remote ref")
}

pub(crate) fn upstream_err(stderr: &str, stdout: &str, code: Option<i32>) -> Error {
    // Among the meaningful (non-noise) lines, prefer one that actually names the
    // failure — git scatters the real reason ("! [remote rejected] …", "error:
    // failed to push …") after benign chatter like "To <url>".
    let meaningful: Vec<&str> = stderr
        .lines()
        .chain(stdout.lines())
        .map(str::trim)
        .filter(|&l| !is_noise_line(l))
        .collect();
    let pick = meaningful
        .iter()
        .copied()
        .find(|l| {
            let lc = l.to_ascii_lowercase();
            lc.contains("rejected")
                || lc.starts_with("error:")
                || lc.starts_with("fatal:")
                || lc.starts_with("remote:")
        })
        .or_else(|| meaningful.first().copied())
        .unwrap_or("git failed with no output");
    // Classify BEFORE wrapping: a local refusal is a 409 the user can act on
    // ("stash your changes"), not a 502 that accuses the remote of being down.
    // Scan every meaningful line, not just `pick` — git prints the reason
    // ("Please commit your changes…") on a different line from the "error:" it
    // leads with.
    let full = meaningful.join("\n");
    if full.contains("not a git repository") {
        return Error::NotFound(format!(
            "not a Git repository any more — the folder has no .git (moved or deleted?): {pick}"
        ));
    }
    let lc = full.to_ascii_lowercase();
    if let Some((_, next)) = LOCAL_FAILURES.iter().find(|(m, _)| lc.contains(m)) {
        return Error::Conflict(format!("{pick} — {next}"));
    }
    if local_refusal(&full) {
        // git lists the files after "…would be overwritten by checkout:".
        let files: Vec<&str> = stderr
            .lines()
            .filter_map(|l| l.strip_prefix('\t'))
            .take(10)
            .collect();
        if pick.ends_with(':') && !files.is_empty() {
            return Error::Conflict(format!("{pick} {}", files.join(", ")));
        }
        return Error::Conflict(pick.to_string());
    }
    if full.contains("Operation too slow") {
        return Error::Upstream(format!(
            "connection stalled: the remote sent nothing for {}s (network or VPN down?)",
            super::stall_secs()
        ));
    }
    let hint = auth_hint(&full.to_ascii_lowercase())
        .map(|h| format!(" — {h}"))
        .unwrap_or_default();
    Error::Upstream(format!(
        "git exited {}: {}{hint}",
        code.map_or_else(|| "?".to_string(), |c| c.to_string()),
        pick
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unborn_head_falls_back() {
        let unborn =
            "fatal: ambiguous argument 'HEAD': unknown revision or path not in the working tree.";
        assert!(unborn_or_err(unborn, b"", Some(128)).is_ok());
        assert!(unborn_or_err("fatal: bad revision 'HEAD'", b"", Some(128)).is_ok());
        for broken in ["fatal: bad object HEAD", "fatal: index file corrupt"] {
            let err = unborn_or_err(broken, b"", Some(128)).unwrap_err();
            assert!(
                err.to_string()
                    .contains(broken.trim_start_matches("fatal: ")),
                "{err}"
            );
        }
    }

    /// G-051: identity, signing, unmerged-branch and missing-path failures
    /// are 409s with a next step, never a 502.
    #[test]
    fn local_setup_failures_are_conflicts_with_a_next_step() {
        for (stderr, next) in [
            ("Author identity unknown\n\n*** Please tell me who you are.\n\nRun\n\n  git config --global user.email", "user.email"),
            ("error: gpg failed to sign the data\nfatal: failed to write commit object", "signing"),
            ("error: the branch 'x' is not fully merged.\nIf you are sure you want to delete it", "force"),
            ("fatal: no such path 'gone.txt' in HEAD", "revision"),
        ] {
            let err = upstream_err(stderr, "", Some(128));
            assert!(matches!(&err, Error::Conflict(m) if m.contains(next)), "{stderr}: {err:?}");
        }
    }

    /// G-036: forge refusals with a named cause get that cause's next step.
    #[test]
    fn named_remote_refusals_get_their_own_next_step() {
        for (stderr, want) in [
            ("remote: The 'acme' organization has enabled or enforced SAML SSO. To access\nfatal: unable to access", "SAML"),
            ("! [remote rejected] main -> main (refusing to allow a Personal Access Token to create or update workflow `.github/workflows/ci.yml` without `workflow` scope)", "workflow scope"),
            ("remote: error: GH006: Protected branch update failed\n! [remote rejected] main -> main (protected branch hook declined)", "protected"),
            ("remote: Write access to repository not granted.\nfatal: unable to access", "write access"),
            ("fatal: unable to access 'https://x/r.git/': The requested URL returned error: 403", "no write access"),
            ("fatal: Authentication failed for 'https://x/r.git/'", "Git Accounts"),
        ] {
            let err = upstream_err(stderr, "", Some(128)).to_string();
            assert!(err.contains(want), "{stderr}: {err}");
        }
    }

    /// Branch-dialog and publish refusals are the user's input or local
    /// setup, never a 502 "provider outage" (git's own wording, 2.46).
    #[test]
    fn branch_and_publish_refusals_are_conflicts() {
        for stderr in [
            "fatal: 'bad..name' is not a valid branch name\nhint: See `man git check-ref-format`",
            "fatal: a branch named 'x' already exists",
            "error: cannot delete branch 'x' used by worktree at '/tmp/w'",
            "fatal: No configured push destination.\nEither specify the URL",
            "The previous cherry-pick is now empty, possibly due to conflict resolution.",
        ] {
            let err = upstream_err(stderr, "", Some(128));
            assert!(matches!(err, Error::Conflict(_)), "{stderr}: {err:?}");
        }
    }
}
