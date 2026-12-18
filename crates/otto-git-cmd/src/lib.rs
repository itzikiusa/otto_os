//! The hardened `git` command builder: every `git` the daemon spawns outside
//! `otto_git::LocalGit` starts here. A leaf crate (tokio `process` only) so a
//! crate that merely runs git does not depend on otto-git.

use std::process::Stdio;
use tokio::process::Command;

/// `GIT_CONFIG_PARAMETERS` every daemon git runs with (otto-git's `LocalGit`
/// explains each key next to its hook-verb variant):
/// - `core.fsmonitor=false` — repo config can't name a monitor program;
/// - `core.hooksPath=/dev/null` — no repo hook runs;
/// - `protocol.ext.allow=never` — forbid `ext::` arbitrary-command transports.
/// - `gc.auto=0` / `maintenance.auto=false` — no auto-gc or maintenance child
///   runs inside a spawn's budget and holds its locks (G-039).
/// - `core.precomposeUnicode=true` — macOS APFS/HFS+ NFD paths match NFC
///   queries from the UI and web clients consistently.
pub const HARDENED_GIT_CONFIG: &str = "'core.fsmonitor=false' 'core.hooksPath=/dev/null' \
     'protocol.ext.allow=never' 'gc.auto=0' 'maintenance.auto=false' 'core.precomposeUnicode=true'";

/// Inherited variables that would point a daemon git at another repository,
/// index or config, or make it trace (G-037): a daemon started from a shell
/// inside a repo, a hook or an IDE terminal can carry them. Removed before
/// Otto sets its own (askpass sets `GIT_CONFIG_COUNT` afterwards).
const SCRUBBED_GIT_ENV: [&str; 12] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CURL_VERBOSE",
    "GIT_EXTERNAL_DIFF",
];

/// Remove [`SCRUBBED_GIT_ENV`] plus any inherited `GIT_TRACE*` and
/// `GIT_CONFIG_KEY_*` / `GIT_CONFIG_VALUE_*` from `cmd`'s environment.
pub fn scrub_inherited_env(cmd: &mut std::process::Command) {
    for k in SCRUBBED_GIT_ENV {
        cmd.env_remove(k);
    }
    for (k, _) in std::env::vars_os() {
        let Some(k) = k.to_str() else { continue };
        if ["GIT_TRACE", "GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"]
            .iter()
            .any(|p| k.starts_with(p))
        {
            cmd.env_remove(k);
        }
    }
}

/// A `git` command for code OUTSIDE `otto_git::LocalGit` (rev-parse probes,
/// goal-loop evidence, skill-eval scratch repos, plugin clones…) with the same
/// hardening every daemon git gets: repo config can't pick a program for it
/// to run ([`HARDENED_GIT_CONFIG`]: fsmonitor off, hooks off), no pager, no
/// credential prompt, stdin closed, killed when dropped. Prefer `LocalGit`
/// (output cap + timeouts) where it fits; spawning a bare
/// `Command::new("git")` outside otto-git / otto-git-cmd is refused by a guard
/// test (`otto-server` `no_bare_git_spawns`).
pub fn hardened_command() -> Command {
    let mut cmd = Command::new("git");
    harden(cmd.as_std_mut());
    cmd.kill_on_drop(true);
    cmd
}

/// [`hardened_command`] for synchronous callers.
pub fn hardened_std_command() -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    harden(&mut cmd);
    cmd
}

/// Apply the hardening env (+ closed stdin) to an existing command.
pub fn harden(cmd: &mut std::process::Command) {
    scrub_inherited_env(cmd);
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_PARAMETERS", HARDENED_GIT_CONFIG)
        .env("GIT_PAGER", "cat")
        .stdin(Stdio::null());
    #[cfg(test)]
    test_hermetic(cmd);
}

/// Unit tests run git against throwaway fixtures: the developer's own
/// `~/.gitconfig` / system config (a `url.*.insteadOf` rewrite, a signing
/// key, a default branch) must not leak in — CI has none, so a laptop with,
/// say, a Bitbucket `insteadOf` failed tests CI passes. Callers apply it from
/// their own `#[cfg(test)]` code (a `cfg(test)` here would only cover THIS
/// crate's tests); production spawns keep the user's config.
///
/// It also drops what the developer's shell may carry and CI lacks — any
/// inherited `GIT_*` (a stray `GIT_DIR` points every fixture at another
/// repo), `SSH_*` and proxy variable — unless the caller set it on `cmd`
/// (G-573).
pub fn test_hermetic(cmd: &mut std::process::Command) {
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    cmd.env("GIT_CONFIG_GLOBAL", null)
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for key in inherited_leaks(cmd, std::env::vars_os().map(|(k, _)| k)) {
        cmd.env_remove(key);
    }
}

/// The `parent` variables [`test_hermetic`] drops: git, ssh and proxy
/// settings `cmd` does not set itself.
fn inherited_leaks(
    cmd: &std::process::Command,
    parent: impl Iterator<Item = std::ffi::OsString>,
) -> Vec<std::ffi::OsString> {
    parent
        .filter(|k| {
            let s = k.to_string_lossy().to_ascii_uppercase();
            s.starts_with("GIT_") || s.starts_with("SSH_") || s.ends_with("_PROXY")
        })
        .filter(|k| !cmd.get_envs().any(|(set, _)| set == k))
        .collect()
}

/// `git` for test FIXTURES (building and inspecting throwaway repos), with
/// [`test_hermetic`] applied, no credential prompt and only the `file`
/// transport, so a fixture can never reach the network. Fixture code uses
/// this instead of a bare `Command::new("git")`.
pub fn test_git() -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "file");
    test_hermetic(&mut cmd);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(cmd: &std::process::Command, key: &str) -> Option<String> {
        cmd.get_envs()
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
    }

    #[test]
    fn both_builders_carry_the_hardened_env() {
        let tokio_cmd = hardened_command();
        let std_cmd = hardened_std_command();
        for cmd in [tokio_cmd.as_std(), &std_cmd] {
            let cfg = env_of(cmd, "GIT_CONFIG_PARAMETERS");
            assert_eq!(cfg.as_deref(), Some(HARDENED_GIT_CONFIG));
            assert!(cfg
                .as_deref()
                .is_some_and(|v| v.contains("'protocol.ext.allow=never'")));
            assert_eq!(env_of(cmd, "GIT_TERMINAL_PROMPT").as_deref(), Some("0"));
            assert_eq!(env_of(cmd, "GIT_PAGER").as_deref(), Some("cat"));
        }
    }

    #[test]
    fn hermetic_drops_inherited_git_ssh_and_proxy_vars_the_caller_did_not_set() {
        let mut cmd = std::process::Command::new("git");
        cmd.env("GIT_INDEX_FILE", "/tmp/idx");
        let parent = [
            "GIT_DIR",
            "GIT_INDEX_FILE",
            "SSH_AUTH_SOCK",
            "https_proxy",
            "ALL_PROXY",
            "HOME",
            "PATH",
        ]
        .map(std::ffi::OsString::from);
        let dropped = inherited_leaks(&cmd, parent.into_iter());
        assert_eq!(
            dropped,
            ["GIT_DIR", "SSH_AUTH_SOCK", "https_proxy", "ALL_PROXY"]
        );
        let fixture = test_git();
        assert_eq!(
            env_of(&fixture, "GIT_ALLOW_PROTOCOL").as_deref(),
            Some("file")
        );
        assert_eq!(
            env_of(&fixture, "GIT_TERMINAL_PROMPT").as_deref(),
            Some("0")
        );
    }

    #[test]
    fn inherited_repo_location_is_scrubbed() {
        let cmd = hardened_std_command();
        let removed = |k: &str| cmd.get_envs().any(|(n, v)| n == k && v.is_none());
        for k in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_CONFIG_COUNT",
        ] {
            assert!(removed(k), "{k} is not removed");
        }
        assert!(HARDENED_GIT_CONFIG.contains("'gc.auto=0'"));
    }

    #[test]
    fn hermetic_drops_user_and_system_config() {
        let mut cmd = std::process::Command::new("git");
        test_hermetic(&mut cmd);
        assert_eq!(env_of(&cmd, "GIT_CONFIG_NOSYSTEM").as_deref(), Some("1"));
        assert!(env_of(&cmd, "GIT_CONFIG_GLOBAL").is_some());
    }

    #[test]
    fn hardened_config_precomposes_macos_unicode() {
        assert!(HARDENED_GIT_CONFIG.contains("'core.precomposeUnicode=true'"));
    }
}
