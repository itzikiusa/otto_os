//! OS-level process confinement for spawned agent/shell sessions.
//!
//! On macOS this generates an Apple **Seatbelt** profile (SBPL) and wraps the
//! command in `/usr/bin/sandbox-exec`, the same primitive Claude Code and the
//! Codex CLI use. The posture mirrors Anthropic's `sandbox-runtime`:
//!
//! - **read** is allowed everywhere by default (minus explicit `deny_read`
//!   carveouts), so the agent can read system libraries, the repo and its
//!   out-of-tree context bundle;
//! - **write** is denied everywhere by default and only re-allowed for an
//!   explicit set of `writable_roots` (the workspace + the resolved git dir so
//!   commits still work + the agent CLIs' own config/cache dirs + temp);
//! - **network** is policy-controlled (`Full` keeps agents able to reach their
//!   model API; `LoopbackOnly`/`None` are for stricter, non-model shells).
//!
//! The crate is pure: it only *builds* the profile and *rewrites* the command.
//! The caller (otto-sessions) spawns the rewritten command. On non-macOS this
//! degrades to a no-op so the workspace still builds and lints cleanly.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Outbound network posture for a sandboxed process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkPolicy {
    /// No network at all (default Seatbelt deny).
    None,
    /// Only loopback (127.0.0.1 / localhost) — reaches Otto's own daemon but no
    /// external host.
    LoopbackOnly,
    /// Unrestricted network. Filesystem write-confinement is still enforced.
    /// This is the only mode in which an agent CLI can reach its model API.
    Full,
}

/// A filesystem + network confinement policy for one spawned process.
#[derive(Debug, Clone)]
pub struct SandboxPolicy {
    /// Directories (recursive) the process may write to. Everything else is
    /// read-only. Should always include the workspace cwd.
    pub writable_roots: Vec<PathBuf>,
    /// Paths whose *reads* are denied even though read is otherwise global
    /// (e.g. secret stores). Empty by default.
    pub deny_read: Vec<PathBuf>,
    /// Outbound network posture.
    pub network: NetworkPolicy,
    /// Mach services the process may look up. `None` = any (the historical
    /// blanket `(allow mach-lookup)`, kept for daemon-spawned tools); `Some` =
    /// only these global names. Mach lookup is how a process reaches
    /// LaunchServices / AppleEvents / other agents that act OUTSIDE its
    /// sandbox, so an agent gets [`AGENT_MACH_SERVICES`] only.
    pub mach_services: Option<Vec<String>>,
    /// Raw SBPL rules appended after everything else. Seatbelt is last-match,
    /// so these carve exceptions out of the grants above — e.g. Otto's own
    /// data dir is write-denied even when it sits under a writable root, with
    /// its agent work areas re-allowed after that deny. Built by the
    /// constructors from escaped paths; empty by default.
    pub trailing_rules: Vec<String>,
}

/// What a script and its compiler may use ([`SandboxPolicy::for_script`]).
#[derive(Debug, Clone, Copy)]
pub struct ScriptAccess<'a> {
    /// Folders to read and to run programs from.
    pub tool: &'a [PathBuf],
    /// Folders to read.
    pub read: &'a [PathBuf],
    /// Folders to read and write; nothing in them can be run.
    pub write: &'a [PathBuf],
    /// May start other programs: `tool`, `/bin` and `/usr/bin`.
    pub fork: bool,
    /// Names that tell this process and everything it started from others.
    pub marks: &'a [String],
}

/// Mach services an agent CLI (claude / codex / agy under node or a native
/// binary) and its usual toolchain (git, gh, curl, python, npm) need. Chosen
/// from the services Codex's and Anthropic's Seatbelt profiles allow, then
/// verified with `sandbox-exec` probes: node DNS + `fetch` (TLS), curl, git
/// over HTTPS, `security find-generic-password` (claude's OAuth lookup), `gh
/// auth status` (keyring), `claude`/`codex --version`, python getpass /
/// tempdir / DNS all behave exactly as with a blanket allow — while
/// LaunchServices resolution (`open -a …`, `path to application`) fails.
///
/// Deliberately absent: LaunchServices (`com.apple.coreservices.launchservicesd`,
/// `com.apple.lsd.*`), AppleEvents (`com.apple.coreservices.appleevents`) and
/// every app/agent service — the ways a sandboxed process asks something
/// UNsandboxed to run code for it (`open -a Terminal x.command`).
pub const AGENT_MACH_SERVICES: &[&str] = &[
    // User/group lookups (getpwuid, getgrouplist) — every CLI.
    "com.apple.system.opendirectoryd.libinfo",
    "com.apple.system.opendirectoryd.membership",
    "com.apple.system.DirectoryService.libinfo_v1",
    // Logging + notify(3) (timezone changes, etc.).
    "com.apple.system.logger",
    "com.apple.system.notification_center",
    "com.apple.logd",
    "com.apple.diagnosticd",
    // confstr(_CS_DARWIN_USER_TEMP_DIR/CACHE_DIR) — tmpdir resolution.
    "com.apple.bsd.dirhelper",
    "com.apple.PowerManagement.control",
    // CFPreferences reads.
    "com.apple.cfprefsd.daemon",
    "com.apple.cfprefsd.agent",
    // File watchers (fsevents) used by agent CLIs and dev servers.
    "com.apple.FSEvents",
    // Network configuration + DNS.
    "com.apple.SystemConfiguration.configd",
    "com.apple.SystemConfiguration.DNSConfiguration",
    "com.apple.dnssd.service",
    "com.apple.networkd",
    // TLS trust evaluation + the keychain (claude's OAuth token, git/gh
    // credential helpers).
    "com.apple.trustd",
    "com.apple.trustd.agent",
    "com.apple.ocspd",
    "com.apple.SecurityServer",
    "com.apple.securityd.xpc",
];

/// Subdirectories of Otto's data dir that ARE agent work areas (session cwds
/// the engines create, and the workflow step-handoff dir agents are told to
/// write into). Everything else there — `bin/ottod` (launchd re-executes it),
/// `otto.db*`, `secrets.json`, `tls/`, provider homes of other accounts —
/// stays write-denied. Extend this when an engine starts a session with a cwd
/// (or a handoff dir) under the data dir.
pub const AGENT_DATA_SUBDIRS: &[&str] = &[
    "workflow-runs",
    "workflow-context",
    "scheduled",
    "personal",
    "goal-loops",
    "otto-runs",
    "swarm",
    "insights",
    "db_assist",
    "canvas",
    "browser_summarize",
    // Smart mode's planner turns (`otto_media::productions::agent::planner_root`).
    "productions",
];

/// Design Hall working copies: `<data>/design/<artifact>/work/**` is where a
/// design-assist agent edits the artifact in place, so it is re-opened after
/// the data-dir deny — per artifact, by pattern (`[^/]+` = one path segment).
/// Nothing else under `design/` is: the content-addressed blob store
/// (`design/blobs/**`, every version's bytes) stays write-denied even if it
/// were shaped like a working copy (an explicit deny follows the allow), and
/// so do the variant scratch dirs (`design/<artifact>/variants/**`).
const DESIGN_WORK_DIR: &str = "design";
const DESIGN_BLOBS_DIR: &str = "design/blobs";

/// Thread Flows' kept evidence and recordings
/// (`otto-runs/thread-flow-evidence/<run>/…`): only the daemon writes there,
/// copying them out of the agents' own checkouts, and a recording an agent
/// rewrote would no longer prove behaviour unchanged. Write-denied after the
/// `otto-runs` re-open; reads stay allowed (replays read the recording).
const FLOW_EVIDENCE_DIR: &str = "otto-runs/thread-flow-evidence";

/// Files/dirs of Otto's data dir an agent must not even READ: plaintext and
/// encrypted secrets (incl. migration backups, orphaned files, atomic temps),
/// the state DB (sessions, roles, tokens) incl. WAL/SHM/journal and
/// `otto.db.*.bak` / `backups/` pre-migration snapshots, the daemon's TLS key,
/// logs, and kubeconfigs. `prefix` entries match every path starting with that
/// string.
const DATA_DIR_DENY_READ_LITERAL: &[&str] = &["secrets.json"];
const DATA_DIR_DENY_READ_PREFIX: &[&str] = &["otto.db", "state.db", "secrets.", ".secrets."];
const DATA_DIR_DENY_READ_SUBPATH: &[&str] = &["tls", "kube", "logs", "backups"];

/// Where named provider accounts keep their CLI homes (`<data>/provider-accounts/<id>`,
/// used as `CLAUDE_CONFIG_DIR` / `CODEX_HOME`). Read-denied as a whole — other
/// accounts' OAuth credentials live there — with only the session's own
/// account home (an `extra_writable` entry inside the data dir) re-opened.
const PROVIDER_ACCOUNTS_DIR: &str = "provider-accounts";

/// Files / dirs of a provider CLI's config root that make the CLI (in EVERY
/// later session, sandboxed or not) run code the agent chose: claude
/// `settings*.json` (hooks), `.claude.json` (user-scope `mcpServers`), codex
/// `config.toml` (`notify`, MCP servers), plus claude's plugins / hook scripts
/// / subagents / slash commands. Applied to a named account's home, which IS
/// such a root (`CLAUDE_CONFIG_DIR` = `CODEX_HOME` = the account home). The
/// CLI's own state there (projects/, todos/, statsig/, sessions/…) stays
/// writable.
const PROVIDER_ROOT_DENY_WRITE_LITERAL: &[&str] = &[
    "settings.json",
    "settings.local.json",
    ".claude.json",
    "config.toml",
    // Instruction files every later session loads (under the default
    // skip-permissions / bypass flags an instruction IS code execution).
    "CLAUDE.md",
    "AGENTS.md",
    "AGENTS.override.md",
    "GEMINI.md",
    "instructions.md",
    // `mcpServers` every later agy starts.
    "mcp_config.json",
    "config/mcp_config.json",
    "antigravity/mcp_config.json",
];
const PROVIDER_ROOT_DENY_WRITE_SUBPATH: &[&str] = &[
    // Code every later session runs: claude's staged installer binaries,
    // codex's standalone packages / Computer Use bundle, agy extensions
    // (their `mcpServers`) and policies — the default homes' allowlist never
    // opens these either.
    "downloads",
    "local",
    "packages",
    "computer-use",
    "extensions",
    "policies",
    "plugins",
    "hooks",
    "agents",
    "commands",
    "skills",
    "prompts",
    "output-styles",
    "rules",
];

/// The per-provider path tables — CLI state homes, the home-level config and
/// extension points no sandboxed session may write, and the project-level
/// config a read-only session may not write — live in ONE place,
/// [`providers::PROVIDERS`]; everything below derives from it.
pub mod providers;
use providers::TopFiles;

/// Executable-script extensions never writable as a direct child of a CLI
/// home: settings reference such files (claude's `statusline-command.sh`), so
/// editing one in place runs agent code in every later session.
const SCRIPT_EXTENSIONS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "command", "py", "js", "mjs", "cjs", "ts", "rb", "pl", "php",
    "lua",
];

/// Shared package / build caches whose contents unsandboxed programs later
/// RUN (`npx -y` MCP servers from `~/.npm/_npx`, uvx, pre-commit hook envs,
/// Go build objects). They are not writable roots; a sandboxed agent gets
/// private copies under a per-session dir instead ([`agent_cache_env`]).
const AGENT_CACHE_ENV: &[(&str, &str)] = &[
    ("npm_config_cache", "npm"),
    ("UV_CACHE_DIR", "uv"),
    ("XDG_CACHE_HOME", "xdg"),
    ("PRE_COMMIT_HOME", "pre-commit"),
    ("PIP_CACHE_DIR", "pip"),
    ("GOCACHE", "go-build"),
    // Go module downloads (`~/go/pkg/mod` by default — not writable, so a
    // sandboxed `go build` / `go mod download` used to fail; sweep 2026-10-11).
    ("GOMODCACHE", "go-mod"),
    // Cargo and Gradle keep their download caches in their home, next to the
    // user's config and credentials: the private home links those files back
    // ([`seed_agent_cache`]) so registries and auth keep working.
    ("CARGO_HOME", "cargo"),
    ("GRADLE_USER_HOME", "gradle"),
    ("YARN_CACHE_FOLDER", "yarn"),
    ("BUN_INSTALL_CACHE_DIR", "bun"),
];

/// Credential stores a READ-ONLY session (untrusted input: a PR under review,
/// mail, chat) must not even read — a prompt-injected `cat ~/.ssh/id_* | curl`
/// is otherwise one tool call away.
pub const READ_ONLY_DENY_READ_SUBPATH: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".config/gh",
    ".kube",
    ".netrc",
    ".git-credentials",
    ".docker/config.json",
    ".config/gcloud",
    ".azure",
];

/// The Otto desktop app's (bundle id `com.otto.app`) WebKit storage under
/// `$HOME`: localStorage holds the UI's bearer token (`otto_token`), and the
/// network cache / cookies hold API responses. Neither readable nor writable
/// (a poisoned cache entry would load into the app's webview).
pub const HOME_DENY_ALL_SUBPATH: &[&str] = &[
    "Library/WebKit/com.otto.app",
    "Library/Application Support/com.otto.app",
    "Library/Caches/com.otto.app",
    "Library/HTTPStorages/com.otto.app",
];

/// Files of a repo's git dir that make the DAEMON's (unsandboxed) git run
/// code: `config` (fsmonitor, sshCommand, credential helpers, filters, hooks
/// path, aliases), `config.worktree`, `commondir` (re-points the whole repo at
/// another config) and `hooks/` — and, in each linked worktree's admin dir,
/// `gitdir` (re-points the worktree at an agent-built repo whose config the
/// daemon's worktree probe would then run). The git dir itself is literal-denied too, so
/// it can't be renamed away and replaced by one the agent wrote. Objects,
/// refs, the index, logs — what `git commit`/`branch`/`stash` write — stay
/// writable. (An agent's `git push -u` still pushes; only the upstream
/// tracking line it would add to `config` is refused.)
const GIT_DIR_DENY_WRITE_LITERAL: &[&str] = &["config", "config.worktree", "commondir"];
const GIT_DIR_DENY_WRITE_SUBPATH: &[&str] = &["hooks"];
const GIT_WORKTREE_ADMIN_DENY_WRITE_LITERAL: &[&str] = &["gitdir"];

/// Programs that hand work to launchd (which runs it outside the sandbox).
/// `launchctl` talks to launchd over the bootstrap port, which mach-lookup
/// rules don't cover, so its exec is denied instead.
const AGENT_DENY_EXEC: &[&str] = &["/bin/launchctl"];

impl SandboxPolicy {
    /// Build the default policy for an **agent** session: confine writes to the
    /// workspace `cwd`, the resolved git dir(s) in `extra_writable` (so commits
    /// in a worktree still work), the agent CLIs' own config/cache dirs under
    /// `home`, the agent work areas of Otto's `data_dir`
    /// ([`AGENT_DATA_SUBDIRS`] + the Design Hall working copies
    /// `design/<artifact>/work/**`) and the system temp dirs. Reads stay global.
    ///
    /// Otto's `data_dir` itself is write-denied (and its secrets / state DB /
    /// TLS key read-denied) even when it lies under a writable root: a
    /// "confined" agent could otherwise replace `bin/ottod` (launchd re-runs
    /// it unsandboxed), edit `otto.db` (roles, tokens, the sandbox setting
    /// itself) or read `secrets.json`. An `extra_writable` entry INSIDE
    /// `data_dir` (e.g. the session's own provider-account home) is re-allowed
    /// after that deny. Mach lookups are limited to [`AGENT_MACH_SERVICES`].
    pub fn for_agent(
        cwd: &Path,
        home: &Path,
        data_dir: &Path,
        extra_writable: &[PathBuf],
        network: NetworkPolicy,
    ) -> Self {
        let bases = providers::Bases::from_env(home);
        Self::for_agent_in(cwd, home, data_dir, extra_writable, network, &bases)
    }

    /// [`Self::for_agent`] with the CLI homes' base dirs handed in (`$HOME`
    /// and the `$XDG_*` homes), so a test never reads the real environment.
    pub fn for_agent_in(
        cwd: &Path,
        home: &Path,
        data_dir: &Path,
        extra_writable: &[PathBuf],
        network: NetworkPolicy,
        bases: &providers::Bases,
    ) -> Self {
        let mut canon = PathCanonCache::default();
        let data_dir = canon.canonicalize_lenient(data_dir);
        let data_dir_set = !data_dir.as_os_str().is_empty();
        let mut roots: Vec<PathBuf> = Vec::new();
        let mut reallow: Vec<PathBuf> = Vec::new();
        let mut canon_extras: Vec<PathBuf> = Vec::with_capacity(extra_writable.len());

        if !cwd.as_os_str().is_empty() {
            roots.push(canon.canonicalize_lenient(cwd));
        }
        for e in extra_writable {
            let ce = canon.canonicalize_lenient(e);
            if !ce.as_os_str().is_empty() {
                if data_dir_set && ce.starts_with(&data_dir) {
                    reallow.push(ce.clone());
                } else {
                    roots.push(ce.clone());
                }
            }
            canon_extras.push(ce);
        }

        // Temp dirs the toolchain (node, git, build tools) scribbles into.
        let temp_dir = std::env::temp_dir();
        for p in [
            temp_dir.clone(),
            PathBuf::from("/tmp"),
            PathBuf::from("/private/tmp"),
            PathBuf::from("/private/var/folders"),
        ] {
            if !p.as_os_str().is_empty() {
                roots.push(canon.canonicalize_lenient(&p));
            }
        }

        // The agent CLIs persist transcripts / session ids here; without these
        // the CLIs can't resume. Only their STATE dirs ([`providers::PROVIDERS`]),
        // never a whole CLI home (skills, plugins, instruction files, scripts
        // there load into every later session). `~/.claude.json` is
        // deliberately NOT a root (a `home_deny_literal` entry). Neither are
        // `~/.otto` (Otto's context bundles — the daemon writes them, not the
        // CLIs) nor the shared package caches (`~/.npm`, `~/.cache`,
        // `~/Library/Caches`): see [`agent_cache_env`].
        let home_set = !home.as_os_str().is_empty();
        let defaults = providers::Bases::defaults(home);
        let mut cli_roots: Vec<PathBuf> = Vec::new();
        // Deny-by-default homes: only their named top-level files.
        let mut named_files: Vec<String> = Vec::new();
        if home_set {
            for st in providers::all().flat_map(|p| p.state) {
                let root = canon.canonicalize_lenient(&bases.resolve(st.base, st.rel));
                for d in st.dirs {
                    let sub = root.join(d);
                    if !sub.as_os_str().is_empty() {
                        roots.push(canon.canonicalize_lenient(&sub));
                    }
                }
                match st.top {
                    TopFiles::Any => cli_roots.push(root),
                    TopFiles::Only(names) => {
                        named_files.extend(names.iter().filter_map(|n| named_file_regex(&root, n)))
                    }
                }
            }
            // Not the whole `~/.config`: it holds code-loading configs of
            // other tools (direnv, fish, nvim, zed tasks…). Only node CLIs'
            // update-notifier state — and claude's MCP logs.
            for rel in [".config/configstore", "Library/Caches/claude-cli-nodejs"] {
                let p = home.join(rel);
                if !p.as_os_str().is_empty() {
                    roots.push(canon.canonicalize_lenient(&p));
                }
            }
        }

        // Never a root at or above `$HOME` (or `/`): a session cwd of `$HOME`
        // would otherwise make `~/.zshrc`, `~/Library/LaunchAgents`… writable.
        // The session manager refuses such a cwd up front; this is the
        // defence in depth — the session then simply gets no write grant there.
        let canon_home = canon.canonicalize_lenient(home);
        roots.retain(|r| !covers_home(r, &canon_home));

        // De-duplicate.
        roots.sort();
        roots.dedup();

        // Carve-outs, in order (Seatbelt: last match wins).
        let mut trailing: Vec<String> = Vec::new();
        // Top-level state files of each CLI home (`history.jsonl`, sqlite
        // stores, `auth.json` refreshes) — direct children only, never a
        // script; the instruction / config files there are denied below.
        let top: Vec<String> = cli_roots
            .iter()
            .filter_map(|r| direct_child_regex(r))
            .collect();
        if !top.is_empty() {
            trailing.push(format!("(allow file-write* {})", top.join(" ")));
            let scripts: Vec<String> = cli_roots.iter().filter_map(|r| script_regex(r)).collect();
            if !scripts.is_empty() {
                trailing.push(format!("(deny file-write* {})", scripts.join(" ")));
            }
        }
        if !named_files.is_empty() {
            trailing.push(format!("(allow file-write* {})", named_files.join(" ")));
        }
        if home_set {
            let mut filters: Vec<String> = Vec::new();
            for p in providers::all() {
                for (kind, entries) in [
                    ("literal", p.home_deny_literal),
                    ("subpath", p.home_deny_subpath),
                ] {
                    filters.extend(
                        providers::deny_paths(entries, bases, &defaults)
                            .iter()
                            .map(|path| filter(kind, &canon.canonicalize_lenient(path))),
                    );
                }
            }
            trailing.push(format!("(deny file-write* {})", filters.join(" ")));
        }
        if home_set {
            let hidden: Vec<String> = HOME_DENY_ALL_SUBPATH
                .iter()
                .map(|rel| filter("subpath", &canon.canonicalize_lenient(&home.join(rel))))
                .collect();
            trailing.push(format!(
                "(deny file-read* file-write* {})",
                hidden.join(" ")
            ));
        }
        if data_dir_set {
            // 1. Otto's data dir is read-only for the agent…
            trailing.push(format!(
                "(deny file-write* {})",
                filter("subpath", &data_dir)
            ));
            // 2. …except its agent work areas and the caller's in-data-dir
            //    extras (e.g. this session's provider-account home).
            let mut open: Vec<PathBuf> = AGENT_DATA_SUBDIRS
                .iter()
                .map(|d| data_dir.join(d))
                .collect();
            open.extend(reallow.iter().cloned());
            let mut open: Vec<String> = open.iter().map(|p| filter("subpath", p)).collect();
            open.extend(design_work_filters(&data_dir));
            trailing.push(format!("(allow file-write* {})", open.join(" ")));
            //    …but never the design blob store, whatever a pattern matched.
            trailing.push(format!(
                "(deny file-write* {})",
                filter("subpath", &data_dir.join(DESIGN_BLOBS_DIR))
            ));
            //    …nor a Thread Flow's kept evidence and recordings.
            trailing.push(format!(
                "(deny file-write* {})",
                filter("subpath", &data_dir.join(FLOW_EVIDENCE_DIR))
            ));
            // 3. Secrets / state DB / TLS key / kubeconfigs are not even readable.
            let mut hidden: Vec<String> = Vec::new();
            hidden.extend(
                DATA_DIR_DENY_READ_LITERAL
                    .iter()
                    .map(|f| filter("literal", &data_dir.join(f))),
            );
            hidden.extend(
                DATA_DIR_DENY_READ_PREFIX
                    .iter()
                    .map(|f| filter("prefix", &data_dir.join(f))),
            );
            hidden.extend(
                DATA_DIR_DENY_READ_SUBPATH
                    .iter()
                    .map(|f| filter("subpath", &data_dir.join(f))),
            );
            //    Other provider accounts' homes (their OAuth credentials) too.
            hidden.push(filter("subpath", &data_dir.join(PROVIDER_ACCOUNTS_DIR)));
            trailing.push(format!("(deny file-read* {})", hidden.join(" ")));
            let accounts = data_dir.join(PROVIDER_ACCOUNTS_DIR);
            let own: Vec<&PathBuf> = reallow
                .iter()
                .filter(|p| p.starts_with(&accounts))
                .collect();
            if !own.is_empty() {
                // 4. …but the session's own account home stays readable, and
                //    the configs in it that make the CLI run code stay
                //    write-denied (the `$HOME` carve-outs, re-rooted).
                let read: Vec<String> = own.iter().map(|p| filter("subpath", p)).collect();
                trailing.push(format!("(allow file-read* {})", read.join(" ")));
                //    `stat` of the accounts dir itself (`mkdir -p` into the own
                //    home walks it); listing it stays denied.
                trailing.push(format!(
                    "(allow file-read-metadata {})",
                    filter("literal", &accounts)
                ));
                let filters: Vec<String> = own
                    .iter()
                    .flat_map(|root| provider_root_filters_with_cache(root, &mut canon))
                    .collect();
                trailing.push(format!("(deny file-write* {})", filters.join(" ")));
            }
        }
        // The repo's git dir(s): writable for commits, but never the files
        // that pick programs for the daemon's own git to run. AFTER the
        // data-dir block: a session repo under a re-opened work area
        // (`workflow-runs/…`, `otto-runs/…`) must not get its config back.
        let mut git_dirs: Vec<PathBuf> = Vec::new();
        let dot_git_raw = cwd.join(".git");
        let dot_git = canon.canonicalize_lenient(&dot_git_raw);
        if canon.exists_for(&dot_git_raw, &dot_git) {
            git_dirs.push(dot_git);
        }
        for (raw, e) in extra_writable.iter().zip(canon_extras) {
            // Only a git dir that exists now: a session that will `git init`
            // its own repo must be able to create `.git` (git init writes
            // `config` and `hooks/`). Residual: a repo the agent creates
            // in-session has agent-written config/hooks until its next spawn
            // or resume, which re-resolves the git dir and denies them; the
            // daemon's own git neutralises hooks/fsmonitor for non-hook verbs
            // (otto-git `GIT_CONFIG_PARAMETERS`) in the meantime.
            if canon.exists_for(raw, &e)
                && (e.file_name().is_some_and(|n| n == ".git") || e.join("HEAD").is_file())
            {
                git_dirs.push(e);
            }
        }
        git_dirs.sort();
        git_dirs.dedup();
        for g in &git_dirs {
            trailing.push(format!(
                "(deny file-write* {})",
                git_dir_filters(g).join(" ")
            ));
        }
        trailing.push(agent_deny_exec_rule().to_string());
        // Session holders' sockets (runtime `<data_dir>/runtime-holders`, PTY
        // `<data_dir>/pty-holders`, and their short-path fallbacks
        // `/tmp/otto-rth-<hash>` / `$TMPDIR/otto-ptyh-<hash>`): connecting to
        // one replays another session's output and types into it, and a file
        // deny does not stop `connect()`. Otto's live OpenSSH ControlMaster
        // sockets (IDE `/tmp/oi-<pid>-<n>/c.s`, SFTP `$TMPDIR/otto-sftp-*/ctl.sock`,
        // tunnel pool `$TMPDIR/omux-<pid>/<hash>-<n>.s`)
        // too: a mux client rides the master's logged-in connection with no
        // credential of its own. One `remote unix-socket` per filter.
        let socket_dir =
            "/(otto-(rth|ptyh)-[0-9a-f]+|oi-[0-9]+-[0-9]+|otto-sftp-[^/]+|omux-[0-9]+)";
        let mut sockets = vec![format!(
            r#"(remote unix-socket (path-regex #"{socket_dir}/[^/]+$"))"#
        )];
        if data_dir_set {
            for d in ["runtime-holders", "pty-holders"] {
                sockets.push(format!(
                    "(remote unix-socket {})",
                    filter("subpath", &data_dir.join(d))
                ));
            }
        }
        trailing.push(format!("(deny network-outbound {})", sockets.join(" ")));
        // Those dirs sit in the writable temp roots: without this a `mv` of
        // one gives its socket a name the connect deny doesn't match.
        trailing.push(format!(
            r#"(deny file-write* (regex #"{socket_dir}(/|$)"))"#
        ));

        // Every session's MCP launcher files (`<tmp>/otto-mcp`, otto-sessions'
        // `mcp.rs`: tokens, Keychain-resolved env) sit under the writable temp
        // root: no confined process reads or writes them. A session spawn
        // re-opens reads of its own files with [`Self::private_dir`].
        Self {
            writable_roots: roots,
            deny_read: Vec::new(),
            network,
            mach_services: Some(AGENT_MACH_SERVICES.iter().map(|s| s.to_string()).collect()),
            trailing_rules: trailing,
        }
        .private_dir_with_cache(&temp_dir.join("otto-mcp"), &[], &mut canon)
    }

    /// Harden an agent policy for a **read-only** session (`meta.read_only`,
    /// typically processing untrusted mail / chat input): its own project
    /// folder stays writable, but not the project-scope claude config there
    /// (every [`providers::PROVIDERS`] entry's `project_deny_*`) that
    /// a later, unconfined `claude` in that folder would load. Appended last,
    /// so it wins over the cwd grant.
    pub fn deny_project_agent_config(self, cwd: &Path) -> Self {
        let mut canon = PathCanonCache::default();
        self.deny_project_agent_config_with_cache(cwd, &mut canon)
    }

    fn deny_project_agent_config_with_cache(
        mut self,
        cwd: &Path,
        canon: &mut PathCanonCache,
    ) -> Self {
        let mut filters: Vec<String> = Vec::new();
        for p in providers::all() {
            for (kind, entries) in [
                ("literal", p.project_deny_literal),
                ("subpath", p.project_deny_subpath),
            ] {
                filters.extend(
                    entries
                        .iter()
                        .map(|rel| filter(kind, &canon.canonicalize_lenient(&cwd.join(rel)))),
                );
            }
        }
        self.trailing_rules
            .push(format!("(deny file-write* {})", filters.join(" ")));
        self
    }

    /// Everything a **read-only** session (untrusted input, always confined)
    /// gets on top of [`Self::for_agent`]: the project-config denies of
    /// [`Self::deny_project_agent_config`], no writes to claude's per-project
    /// auto-memory (`~/.claude/projects/*/memory/`, loaded into every later
    /// session in that folder), and no READS of the credential stores in
    /// [`READ_ONLY_DENY_READ_SUBPATH`] (`~/.ssh`, `~/.aws`, `~/.config/gh`…).
    pub fn harden_read_only(self, cwd: &Path, home: &Path) -> Self {
        let mut canon = PathCanonCache::default();
        let mut pol = self.deny_project_agent_config_with_cache(cwd, &mut canon);
        if home.as_os_str().is_empty() {
            return pol;
        }
        let projects = canon.canonicalize_lenient(&home.join(".claude/projects"));
        if let Some(d) = projects.to_str().filter(|d| !d.contains('"')) {
            pol.trailing_rules.push(format!(
                "(deny file-write* (regex #\"^{}/[^/]+/memory(/|$)\"))",
                regex_escape(d)
            ));
        }
        let secrets: Vec<String> = READ_ONLY_DENY_READ_SUBPATH
            .iter()
            .map(|rel| filter("subpath", &canon.canonicalize_lenient(&home.join(rel))))
            .collect();
        pol.trailing_rules.push(format!(
            "(deny file-read* file-write* {})",
            secrets.join(" ")
        ));
        // Container engine sockets (Docker Desktop, Kiri, Otto, OrbStack,
        // Colima, Lima, Rancher Desktop, `/var/run/docker.sock`, plus any
        // active `DOCKER_HOST`/`KIRI_SOCKET` local Unix sockets): talking to a
        // container daemon lets a read-only session bind-mount the host
        // filesystem and execute arbitrary commands outside the sandbox.
        let docker_host = std::env::var("DOCKER_HOST").ok();
        let kiri_socket = std::env::var("KIRI_SOCKET").ok();
        let container_sockets = container_socket_deny_filters_with_cache(
            home,
            docker_host.as_deref(),
            kiri_socket.as_deref(),
            &[
                Path::new("/var/run/docker.sock"),
                Path::new("/private/var/run/docker.sock"),
            ],
            &mut canon,
        );
        pol.trailing_rules.push(format!(
            "(deny network-outbound {})",
            container_sockets.join(" ")
        ));
        pol
    }

    /// Re-open one provider CLI home OUTSIDE Otto's data dir that the caller
    /// points the CLI at — today the codex shadow `CODEX_HOME` inside the
    /// session's context bundle (`~/.otto/context/codex/<cwd>/codex-home`),
    /// which the `~/.otto/context` home deny otherwise write-denies. Its state is
    /// writable; the configs, instruction files and extension points in it
    /// (the account-home carve-outs, re-rooted) stay denied. Appended last.
    pub fn allow_provider_home(self, root: &Path) -> Self {
        let mut canon = PathCanonCache::default();
        self.allow_provider_home_with_cache(root, &mut canon)
    }

    fn allow_provider_home_with_cache(mut self, root: &Path, canon: &mut PathCanonCache) -> Self {
        let root = canon.canonicalize_lenient(root);
        if root.as_os_str().is_empty() || root == Path::new("/") {
            return self;
        }
        self.trailing_rules
            .push(format!("(allow file-write* {})", filter("subpath", &root)));
        self.trailing_rules.push(format!(
            "(deny file-write* {})",
            provider_root_filters_with_cache(&root, canon).join(" ")
        ));
        if let Some(r) = script_regex(&root) {
            self.trailing_rules.push(format!("(deny file-write* {r})"));
        }
        self
    }

    /// Keep a daemon-written dir under a writable root (temp) away from the
    /// agent: nothing in it is writable, and only the files whose names start
    /// with one of `own` are readable (plus a `stat` of the dir itself).
    /// Appended last.
    pub fn private_dir(self, dir: &Path, own: &[String]) -> Self {
        let mut canon = PathCanonCache::default();
        self.private_dir_with_cache(dir, own, &mut canon)
    }

    fn private_dir_with_cache(
        mut self,
        dir: &Path,
        own: &[String],
        canon: &mut PathCanonCache,
    ) -> Self {
        let dir = canon.canonicalize_lenient(dir);
        self.trailing_rules.push(format!(
            "(deny file-read* file-write* {})",
            filter("subpath", &dir)
        ));
        self.trailing_rules.push(format!(
            "(allow file-read-metadata {})",
            filter("literal", &dir)
        ));
        // An empty or path-bearing name would widen the prefix to the dir.
        let own: Vec<&String> = own
            .iter()
            .filter(|p| !p.is_empty() && !p.contains('/'))
            .collect();
        if !own.is_empty() {
            let read: Vec<String> = own.iter().map(|p| filter("prefix", &dir.join(p))).collect();
            self.trailing_rules
                .push(format!("(allow file-read* {})", read.join(" ")));
        }
        self
    }

    /// Re-open a custom provider CLI home (e.g. `CLAUDE_CONFIG_DIR=~/.claude-work`)
    /// only when it is an absolute path outside `data_dir` that does NOT cover
    /// `home` or `/`. When `read_only` is true, also write-denies
    /// `<root>/projects/*/memory` to match `~/.claude/projects/*/memory`.
    pub fn allow_provider_home_safe(
        self,
        root: &Path,
        home: &Path,
        data_dir: &Path,
        read_only: bool,
    ) -> Self {
        if !root.is_absolute() {
            return self;
        }
        let mut canon = PathCanonCache::default();
        let canon_root = canon.canonicalize_lenient(root);
        let canon_home = canon.canonicalize_lenient(home);
        if canon_root.as_os_str().is_empty() || covers_home(&canon_root, &canon_home) {
            return self;
        }
        if !data_dir.as_os_str().is_empty() {
            let canon_data = canon.canonicalize_lenient(data_dir);
            if canon_root.starts_with(&canon_data) {
                return self;
            }
        }
        // The default homes keep their stricter `for_agent` allowlist even when
        // `CLAUDE_CONFIG_DIR` / `CODEX_HOME` / `GEMINI_CLI_HOME` names them.
        if !home.as_os_str().is_empty()
            && [".claude", ".codex", ".gemini"]
                .iter()
                .any(|d| canon_root == canon.canonicalize_lenient(&home.join(d)))
        {
            return self;
        }
        let mut pol = self.allow_provider_home_with_cache(&canon_root, &mut canon);
        if read_only {
            let projects = canon_root.join("projects");
            if let Some(d) = projects.to_str().filter(|d| !d.contains('"')) {
                pol.trailing_rules.push(format!(
                    "(deny file-write* (regex #\"^{}/[^/]+/memory(/|$)\"))",
                    regex_escape(d)
                ));
            }
        }
        pol
    }

    /// Build the policy for a **daemon-spawned tool** (today: a headless Blender
    /// render of a daemon-generated script — see `otto-server::design_blender`).
    /// Much tighter than `for_agent`: writes are confined to the job's `out_dir`,
    /// the system temp dirs and the tool's own cache/config dirs under `$HOME`
    /// (Blender writes its `userpref`/cache on first launch); **no network** —
    /// the tool has nothing to fetch. Reads stay global so the binary, its
    /// bundled Python and system libraries load.
    pub fn for_tool(out_dir: &Path) -> Self {
        let mut canon = PathCanonCache::default();
        let mut roots: Vec<PathBuf> = Vec::new();
        let mut push = |p: PathBuf| {
            if !p.as_os_str().is_empty() {
                roots.push(canon.canonicalize_lenient(&p));
            }
        };

        push(out_dir.to_path_buf());
        push(std::env::temp_dir());
        push(PathBuf::from("/tmp"));
        push(PathBuf::from("/private/tmp"));
        push(PathBuf::from("/private/var/folders"));

        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            for rel in [
                // Blender: prefs/scripts/cache (macOS + XDG layouts).
                "Library/Application Support/Blender",
                "Library/Caches",
                ".config/blender",
                ".cache",
            ] {
                push(home.join(rel));
            }
        }

        roots.sort();
        roots.dedup();

        Self {
            writable_roots: roots,
            deny_read: Vec::new(),
            network: NetworkPolicy::None,
            // A headless Blender needs GPU/font/etc. services an allow-list
            // would have to track; it runs a daemon-generated script, not an
            // agent, so it keeps the historical blanket mach-lookup.
            mach_services: None,
            trailing_rules: Vec::new(),
        }
    }

    /// Offline source-analysis process with explicitly bounded read and write roots.
    /// Neither the user's home nor the engine's own installation is writable.
    pub fn for_offline_scan(project: &Path, tool_dir: &Path, cache: &Path, output: &Path) -> Self {
        let mut rules = scan_base_rules(&[tool_dir, cache, output]);
        // The IDE authorizes this canonical root before dispatch. Do not
        // follow a replacement symlink and silently grant a different tree.
        rules.push(format!(
            "(allow file-read-data (subpath \"{}\"))",
            escape(project)
        ));
        Self {
            writable_roots: [cache, output]
                .into_iter()
                .map(canonicalize_lenient)
                .collect(),
            deny_read: Vec::new(),
            network: NetworkPolicy::None,
            mach_services: Some(Vec::new()),
            trailing_rules: rules,
        }
    }

    /// Confined active DAST scanner process (Nuclei). No access to user home or
    /// project source trees; writes are limited to `output` (templates are
    /// read-only); outbound network is restricted to Otto's ephemeral loopback
    /// pinning proxy on `proxy_port`.
    pub fn for_dast_scan(
        tool_dir: &Path,
        templates: &Path,
        output: &Path,
        proxy_port: u16,
    ) -> Self {
        let mut rules = scan_base_rules(&[
            Path::new("/private/etc/ssl"),
            Path::new("/Library/Keychains/System.keychain"),
            Path::new("/System/Library/Keychains"),
            tool_dir,
            templates,
            output,
        ]);
        rules.push(format!(
            "(allow network-outbound (remote tcp \"localhost:{proxy_port}\"))"
        ));
        Self {
            writable_roots: vec![canonicalize_lenient(output)],
            deny_read: Vec::new(),
            network: NetworkPolicy::None,
            mach_services: Some(vec![
                "com.apple.trustd".into(),
                "com.apple.trustd.agent".into(),
                "com.apple.SecurityServer".into(),
            ]),
            trailing_rules: rules,
        }
    }

    /// Confined template-update process for Nuclei (`-ut -ud <templates>`).
    /// No access to user home or project trees; writes are confined to
    /// `templates` and `output`; outbound network is limited to HTTPS (443) and
    /// system DNS resolution.
    pub fn for_template_update(tool_dir: &Path, templates: &Path, output: &Path) -> Self {
        let mut rules = scan_base_rules(&[
            Path::new("/private/etc"),
            Path::new("/Library/Keychains/System.keychain"),
            Path::new("/System/Library/Keychains"),
            tool_dir,
            templates,
            output,
        ]);
        rules.push(
            "(allow network-outbound (remote unix-socket (path-literal \"/private/var/run/mDNSResponder\")))"
                .into(),
        );
        rules.push("(allow network-outbound (remote tcp \"*:443\"))".into());
        rules.push("(allow network-outbound (remote udp \"*:53\"))".into());
        rules.push("(allow network-outbound (remote tcp \"*:53\"))".into());
        Self {
            writable_roots: [templates, output]
                .into_iter()
                .map(canonicalize_lenient)
                .collect(),
            deny_read: Vec::new(),
            network: NetworkPolicy::None,
            mach_services: Some(vec![
                "com.apple.trustd".into(),
                "com.apple.trustd.agent".into(),
                "com.apple.SecurityServer".into(),
                "com.apple.SystemConfiguration.configd".into(),
                "com.apple.SystemConfiguration.DNSConfiguration".into(),
            ]),
            trailing_rules: rules,
        }
    }

    /// A script a person wrote or imported (the API client's Python, shell, Go,
    /// Java and Rust scripts) and its compiler: it runs `access.tool`, reads
    /// that and `access.read`, writes `access.write`, and that is all. No
    /// network, no home folder (not even whether a file exists there), no
    /// service of the system. It can't touch other processes, but macOS has no
    /// rule that hides what they were started with (their arguments, never
    /// their environment).
    pub fn for_script(access: &ScriptAccess<'_>) -> Self {
        let canon = |paths: &[PathBuf]| -> Vec<PathBuf> {
            paths.iter().map(|p| canonicalize_lenient(p)).collect()
        };
        let (tool, read) = (canon(access.tool), canon(access.read));
        let writable_roots = canon(access.write);
        let list = |kind: &str, paths: &[&Path]| -> String {
            let filters: Vec<String> = paths.iter().map(|p| filter(kind, p)).collect();
            filters.join(" ")
        };

        let mut trailing_rules = scan_system_rules().to_vec();
        trailing_rules.push(
            // /dev/fd: the open files of the process itself.
            "(allow file-read-data file-write-data (subpath \"/dev/fd\")) \
             (deny ipc-posix-shm) (deny system-socket) (deny file-ioctl)"
                .into(),
        );
        let mut hidden: Vec<PathBuf> = ["/Users", "/Volumes", "/private/var/folders"]
            .iter()
            .map(PathBuf::from)
            .collect();
        if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            hidden.push(canonicalize_lenient(Path::new(&home)));
        }
        let hidden: Vec<&Path> = hidden.iter().map(PathBuf::as_path).collect();
        trailing_rules.push(format!(
            "(deny file-read-metadata {})",
            list("subpath", &hidden)
        ));
        let open: Vec<&Path> = tool
            .iter()
            .chain(&read)
            .chain(&writable_roots)
            .map(PathBuf::as_path)
            .collect();
        // Programs resolve their own path one folder at a time.
        let above: std::collections::BTreeSet<&Path> =
            open.iter().flat_map(|p| p.ancestors().skip(1)).collect();
        let above: Vec<&Path> = above.into_iter().collect();
        trailing_rules.push(format!(
            "(allow file-read-metadata {})",
            list("literal", &above)
        ));
        // Named one by one: a rule for all of file-read* does not undo the
        // refusal of file-read-metadata above.
        trailing_rules.push(format!(
            "(allow file-read-metadata file-read-data file-read-xattr {})",
            list("subpath", &open)
        ));

        trailing_rules.push("(deny process-exec)".into());
        let mut programs: Vec<&Path> = tool.iter().map(PathBuf::as_path).collect();
        if access.fork {
            programs.extend([Path::new("/bin"), Path::new("/usr/bin")]);
            // openssl of macOS does not start without its settings.
            trailing_rules
                .push("(allow file-read-data (literal \"/private/etc/ssl/openssl.cnf\"))".into());
            trailing_rules.push("(allow signal (target children))".into());
        } else {
            trailing_rules.push("(deny process-fork)".into());
        }
        trailing_rules.push(format!(
            "(allow process-exec {})",
            list("subpath", &programs)
        ));
        trailing_rules.push(agent_deny_exec_rule().into());

        Self {
            writable_roots,
            deny_read: Vec::new(),
            network: NetworkPolicy::None,
            // Not services: nobody answers to these names. A process that may
            // look one up runs under this profile, whoever its parent is now.
            mach_services: Some(access.marks.to_vec()),
            trailing_rules,
        }
    }

    /// Render the macOS Seatbelt (SBPL) profile for this policy.
    pub fn to_sbpl(&self) -> String {
        let mut p = String::with_capacity(4096);
        p.push_str(SBPL_HEADER);
        match &self.mach_services {
            None => p.push_str("(allow mach-lookup)\n"),
            Some(names) if names.is_empty() => {}
            Some(names)
                if names.len() == AGENT_MACH_SERVICES.len()
                    && names.iter().zip(AGENT_MACH_SERVICES).all(|(a, b)| a == b) =>
            {
                p.push_str(agent_mach_rule());
            }
            Some(names) => {
                p.push_str("(allow mach-lookup");
                for n in names {
                    let _ = write!(p, " (global-name \"{}\")", escape_str(n));
                }
                p.push_str(")\n");
            }
        }
        p.push_str(SBPL_BASE_FS);

        // Secret-read carveouts win because Seatbelt is last-match.
        for d in &self.deny_read {
            let _ = writeln!(p, "(deny file-read* (subpath \"{}\"))", escape(d));
        }

        // Writable roots (everything else stays read-only).
        for r in &self.writable_roots {
            let _ = writeln!(p, "(allow file-write* (subpath \"{}\"))", escape(r));
        }

        // Network.
        match self.network {
            NetworkPolicy::None => {}
            NetworkPolicy::LoopbackOnly => {
                p.push_str("(allow network-outbound (remote ip \"localhost:*\"))\n");
                p.push_str("(allow network-bind (local ip \"localhost:*\"))\n");
            }
            NetworkPolicy::Full => {
                p.push_str("(allow network-outbound)\n");
                p.push_str("(allow network-inbound)\n");
                p.push_str("(allow network-bind)\n");
            }
        }

        // Carve-outs last, so they win over every grant above.
        for rule in &self.trailing_rules {
            p.push_str(rule);
            p.push('\n');
        }
        p
    }

    /// Rewrite `(program, args)` to run under `/usr/bin/sandbox-exec` with this
    /// policy's profile passed inline (`-p`). The original program becomes the
    /// command sandbox-exec runs.
    pub fn wrap(&self, program: &str, args: &[String]) -> (String, Vec<String>) {
        let mut wrapped = vec!["-p".to_string(), self.to_sbpl(), program.to_string()];
        wrapped.extend(args.iter().cloned());
        ("/usr/bin/sandbox-exec".to_string(), wrapped)
    }
}

/// Environment for a sandboxed agent so package managers / build tools cache
/// into `dir` (a per-session directory under temp, which is writable) instead
/// of the user's shared caches — which unsandboxed programs later execute
/// from and which are therefore NOT writable roots ([`AGENT_CACHE_ENV`]).
pub fn agent_cache_env(dir: &Path) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = AGENT_CACHE_ENV
        .iter()
        .map(|(k, sub)| (k.to_string(), dir.join(sub).to_string_lossy().into_owned()))
        .collect();
    // Maven's local repository (`~/.m2/repository`); `MAVEN_ARGS` is read by
    // Maven 3.9+, and `~/.m2/settings.xml` is still read in place.
    env.push((
        "MAVEN_ARGS".into(),
        format!("-Dmaven.repo.local={}", dir.join("m2").display()),
    ));
    env
}

/// Config and credential files a private Cargo / Gradle home links back to
/// the user's real home (read through the link; writes stay denied).
const LINKED_HOME_FILES: &[(&str, &str, &str, &[&str])] = &[
    (
        "cargo",
        "CARGO_HOME",
        ".cargo",
        &[
            "config.toml",
            "config",
            "credentials.toml",
            "credentials",
            "bin",
        ],
    ),
    (
        "gradle",
        "GRADLE_USER_HOME",
        ".gradle",
        &[
            "gradle.properties",
            "init.gradle",
            "init.gradle.kts",
            "init.d",
        ],
    ),
];

/// Prepare `dir` (see [`agent_cache_env`]) before the process starts: the
/// private Cargo / Gradle homes get symlinks to the user's config, registry
/// credentials, init scripts and installed cargo subcommands, so only the
/// download caches are private. Best-effort: a missing source is skipped.
/// `env` is the daemon's view of `CARGO_HOME` / `GRADLE_USER_HOME`.
#[allow(clippy::disallowed_methods)] // sync helper: runs once before a spawn
pub fn seed_agent_cache(dir: &Path, home: &Path, env: impl Fn(&str) -> Option<String>) {
    for (sub, var, default, files) in LINKED_HOME_FILES {
        let source = env(var)
            .filter(|v| Path::new(v).is_absolute())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(default));
        if !source.is_absolute() {
            continue;
        }
        let private = dir.join(sub);
        if std::fs::create_dir_all(&private).is_err() {
            continue;
        }
        for f in *files {
            let (from, to) = (source.join(f), private.join(f));
            if from.exists() && std::fs::symlink_metadata(&to).is_err() {
                let _ = std::os::unix::fs::symlink(&from, &to);
            }
        }
    }
}

/// True when a writable grant of `root` would cover `$HOME` itself: `root`
/// is `/`, `$HOME`, or one of its ancestors (`/Users`).
fn covers_home(root: &Path, home: &Path) -> bool {
    root == Path::new("/") || (!home.as_os_str().is_empty() && home.starts_with(root))
}

/// Is `p` too broad to be an agent session's working directory — `/`,
/// `$HOME`, an ancestor of `$HOME`, or Otto's data dir / a path inside it that is not an agent work area ([`AGENT_DATA_SUBDIRS`],
/// a Design Hall `design/<artifact>/work` copy)? Returns the reason. Shared
/// by the session manager (which refuses such a cwd before spawning) and
/// [`SandboxPolicy::for_agent`] (which never grants it).
pub fn unsafe_session_cwd(p: &Path, home: &Path, data_dir: &Path) -> Option<&'static str> {
    if p.as_os_str().is_empty() {
        return None; // no folder: nothing is granted for it either
    }
    let p = canonicalize_lenient(p);
    if p == Path::new("/") {
        return Some("the filesystem root");
    }
    if !home.as_os_str().is_empty() {
        let home = canonicalize_lenient(home);
        if home.starts_with(&p) {
            return Some("the home folder (or one of its parents)");
        }
    }
    if !data_dir.as_os_str().is_empty() {
        let data = canonicalize_lenient(data_dir);
        if data == p {
            return Some("Otto's data folder");
        }
        // A folder ABOVE the data dir (e.g. `/tmp` holding an isolated
        // daemon's data dir) is fine: the profile write-denies the data dir
        // itself as a trailing rule, whatever writable root contains it.
        if let Ok(rel) = p.strip_prefix(&data) {
            let mut parts = rel.components().map(|c| c.as_os_str().to_string_lossy());
            let first = parts.next().unwrap_or_default();
            let work_area = AGENT_DATA_SUBDIRS.contains(&first.as_ref())
                || (first == DESIGN_WORK_DIR
                    && parts.next().is_some_and(|a| a != "blobs")
                    && parts.next().is_some_and(|w| w == "work"));
            if !work_area {
                return Some("inside Otto's data folder");
            }
        }
    }
    None
}

/// `(regex …)` matching the direct children of `root` (not `root` itself,
/// nothing deeper). `None` when the path can't be embedded in a regex literal.
fn direct_child_regex(root: &Path) -> Option<String> {
    let d = root.to_str().filter(|d| !d.contains('"'))?;
    Some(format!("(regex #\"^{}/[^/]+$\")", regex_escape(d)))
}

/// `(regex …)` matching `root/<name>` and the temp siblings an atomic rewrite
/// of it creates (`<name>.tmp…`, `.<name>.<random>`, `<name>~`) — the one
/// file a deny-by-default home ([`TopFiles::Only`]) lets the CLI write.
fn named_file_regex(root: &Path, name: &str) -> Option<String> {
    let d = root.to_str().filter(|d| !d.contains('"'))?;
    Some(format!(
        "(regex #\"^{}/\\.?{}([.~-][^/]*)?$\")",
        regex_escape(d),
        regex_escape(name)
    ))
}

const SBPL_HEADER: &str = "(version 1)\n\
(deny default)\n\
(allow process-exec)\n\
(allow process-fork)\n\
(allow signal (target self))\n\
(allow sysctl-read)\n";

const SBPL_BASE_FS: &str = "(allow ipc-posix-shm)\n\
(allow system-socket)\n\
(allow file-read*)\n\
(allow file-ioctl)\n\
(allow file-write* (subpath \"/dev\"))\n";

fn agent_mach_rule() -> &'static str {
    static RULE: OnceLock<String> = OnceLock::new();
    RULE.get_or_init(|| {
        let mut s = String::from("(allow mach-lookup");
        for n in AGENT_MACH_SERVICES {
            let _ = write!(s, " (global-name \"{}\")", escape_str(n));
        }
        s.push_str(")\n");
        s
    })
}

fn agent_deny_exec_rule() -> &'static str {
    static RULE: OnceLock<String> = OnceLock::new();
    RULE.get_or_init(|| {
        let exec: Vec<String> = AGENT_DENY_EXEC
            .iter()
            .map(|p| filter("literal", Path::new(p)))
            .collect();
        format!("(deny process-exec {})", exec.join(" "))
    })
}

fn script_ext_alt() -> &'static str {
    static ALT: OnceLock<String> = OnceLock::new();
    ALT.get_or_init(|| SCRIPT_EXTENSIONS.join("|"))
}

/// `(regex …)` matching a direct child of `root` with a [`SCRIPT_EXTENSIONS`]
/// extension.
fn script_regex(root: &Path) -> Option<String> {
    let d = root.to_str().filter(|d| !d.contains('"'))?;
    Some(format!(
        "(regex #\"^{}/[^/]+\\.({})$\")",
        regex_escape(d),
        script_ext_alt()
    ))
}

/// True when OS-level sandboxing is available on this host (macOS with
/// `sandbox-exec` present).
pub fn is_supported() -> bool {
    cfg!(target_os = "macos") && Path::new("/usr/bin/sandbox-exec").exists()
}

/// Per-policy-build ancestor canonicalization cache (Codex #20).
///
/// Deduplicates unique path ancestors before probing filesystem metadata or
/// symlinks so overlapping Seatbelt rules (`~/.claude/*`, `~/.codex/*`,
/// `$HOME/*`, etc.) probe each existing ancestor or missing directory at most
/// once per policy build while preserving identical symlink resolution and
/// confinement rules.
#[derive(Default)]
struct PathCanonCache {
    /// Probed paths that resolved via `fs::canonicalize` → canonical path.
    resolved: HashMap<PathBuf, PathBuf>,
    /// Deduplicated set of paths/ancestors known not to exist (`NotFound` /
    /// `NotADirectory`): descendants below any entry cannot exist either.
    missing: HashSet<PathBuf>,
    #[cfg(test)]
    probes: usize,
}

impl PathCanonCache {
    fn canonicalize_lenient(&mut self, p: &Path) -> PathBuf {
        if let Some(c) = self.resolved.get(p) {
            return c.clone();
        }
        // Check ancestors for a previously-observed missing path so we skip
        // redundant `canonicalize`/`stat` syscalls across all descendants.
        let mut highest_missing: Option<&Path> = None;
        let mut probe_cur = p;
        loop {
            if self.missing.contains(probe_cur) {
                highest_missing = Some(probe_cur);
            }
            if self.resolved.contains_key(probe_cur) {
                break;
            }
            match probe_cur.parent() {
                Some(parent) if parent != probe_cur => probe_cur = parent,
                _ => break,
            }
        }

        let mut cur = p;
        let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
        if let Some(miss) = highest_missing {
            while cur != miss {
                let Some(name) = cur.file_name() else {
                    break;
                };
                tail.push(name);
                let Some(parent) = cur.parent() else {
                    return p.to_path_buf();
                };
                cur = parent;
            }
            if let (Some(parent), Some(name)) = (cur.parent(), cur.file_name()) {
                tail.push(name);
                cur = parent;
            } else {
                return p.to_path_buf();
            }
        }

        loop {
            if let Some(c) = self.resolved.get(cur) {
                let mut out = c.clone();
                for n in tail.iter().rev() {
                    out.push(n);
                }
                return out;
            }
            if !self.missing.contains(cur) {
                #[cfg(test)]
                {
                    self.probes += 1;
                }
                match std::fs::canonicalize(cur) {
                    Ok(c) => {
                        self.resolved.insert(cur.to_path_buf(), c.clone());
                        let mut out = c;
                        for n in tail.iter().rev() {
                            out.push(n);
                        }
                        return out;
                    }
                    Err(e) => {
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                        ) {
                            self.missing.insert(cur.to_path_buf());
                        }
                    }
                }
            }
            match (cur.parent(), cur.file_name()) {
                (Some(parent), Some(name)) => {
                    tail.push(name);
                    cur = parent;
                }
                _ => return p.to_path_buf(),
            }
        }
    }

    /// Answer whether `canonical` exists using the cache populated by
    /// [`Self::canonicalize_lenient`], avoiding a redundant `stat` syscall.
    fn exists_for(&self, raw: &Path, canonical: &Path) -> bool {
        if self.resolved.contains_key(raw) || self.resolved.contains_key(canonical) {
            return true;
        }
        if self.missing.contains(raw) || self.missing.contains(canonical) {
            return false;
        }
        canonical.exists()
    }
}

/// Canonicalize a path the way Seatbelt sees it. A path that doesn't exist
/// yet is resolved through its deepest EXISTING ancestor and the missing tail
/// re-appended — otherwise a deny for a not-yet-created `~/.claude/hooks`
/// would name the unresolved path while its parent grant (`~/.claude`, often
/// a dotfiles symlink) is resolved, and the deny would never match. On macOS
/// this also resolves the `/tmp`→`/private/tmp` and `/var`→`/private/var`
/// symlinks the sandbox sees.
fn canonicalize_lenient(p: &Path) -> PathBuf {
    PathCanonCache::default().canonicalize_lenient(p)
}

/// Write-deny filters for one provider CLI config root (a named account's
/// home): [`PROVIDER_ROOT_DENY_WRITE_LITERAL`] / [`PROVIDER_ROOT_DENY_WRITE_SUBPATH`].
fn provider_root_filters_with_cache(root: &Path, canon: &mut PathCanonCache) -> Vec<String> {
    let mut out = Vec::with_capacity(
        PROVIDER_ROOT_DENY_WRITE_LITERAL.len() + PROVIDER_ROOT_DENY_WRITE_SUBPATH.len(),
    );
    for f in PROVIDER_ROOT_DENY_WRITE_LITERAL {
        out.push(filter(
            "literal",
            &canon.canonicalize_lenient(&root.join(f)),
        ));
    }
    for f in PROVIDER_ROOT_DENY_WRITE_SUBPATH {
        out.push(filter(
            "subpath",
            &canon.canonicalize_lenient(&root.join(f)),
        ));
    }
    out
}

/// Escape a path for inclusion in an SBPL string literal.
fn escape(p: &Path) -> String {
    escape_str(&p.to_string_lossy())
}

fn scan_system_rules() -> &'static [String] {
    static RULES: OnceLock<Vec<String>> = OnceLock::new();
    RULES.get_or_init(|| {
        let mut rules = vec![
            "(deny file-read*)".into(),
            "(import \"dyld-support.sb\")".into(),
            "(allow file-read-metadata)".into(),
            "(deny file-write* (subpath \"/dev\"))".into(),
            "(allow file-read-data (literal \"/dev/null\" \"/dev/random\" \"/dev/urandom\"))"
                .into(),
            "(allow file-write-data (literal \"/dev/null\"))".into(),
        ];
        for p in [
            Path::new("/System/Library"),
            Path::new("/usr/lib"),
            Path::new("/usr/bin"),
            Path::new("/bin"),
            Path::new("/usr/share/zoneinfo"),
        ] {
            let p = canonicalize_lenient(p);
            rules.push(format!(
                "(allow file-read-data (subpath \"{}\"))",
                escape(&p)
            ));
        }
        rules
    })
}

fn scan_base_rules(extra: &[&Path]) -> Vec<String> {
    let base = scan_system_rules();
    let mut rules = Vec::with_capacity(base.len() + extra.len());
    rules.extend(base.iter().cloned());
    for p in extra.iter().copied() {
        let p = canonicalize_lenient(p);
        rules.push(format!(
            "(allow file-read-data (subpath \"{}\"))",
            escape(&p)
        ));
    }
    rules
}

fn escape_str(s: &str) -> String {
    if !s.bytes().any(|b| b == b'\\' || b == b'"') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 4);
    let mut start = 0;
    for (i, b) in s.bytes().enumerate() {
        if b == b'\\' || b == b'"' {
            out.push_str(&s[start..i]);
            out.push('\\');
            out.push(b as char);
            start = i + 1;
        }
    }
    out.push_str(&s[start..]);
    out
}

/// Regex filters matching `<data_dir>/design/<one segment>/work` and
/// everything below it. Empty (fail closed: no grant) when the path can't be
/// embedded in an SBPL `#"…"` regex literal (non-UTF-8 or a `"`).
fn design_work_filters(data_dir: &Path) -> Vec<String> {
    let Some(d) = data_dir.to_str().filter(|d| !d.contains('"')) else {
        return Vec::new();
    };
    let base = format!("^{}/{DESIGN_WORK_DIR}/[^/]+/work", regex_escape(d));
    vec![
        format!("(regex #\"{base}$\")"),
        format!("(regex #\"{base}/\")"),
    ]
}

/// Write-deny filters for one git dir `g` ([`GIT_DIR_DENY_WRITE_LITERAL`] /
/// [`GIT_DIR_DENY_WRITE_SUBPATH`]), applied to `g` itself, to each linked
/// worktree's admin dir (`g/worktrees/<name>/`) and to each submodule's git
/// dir (`g/modules/**`). When `g` is a worktree's `.git` FILE the literal
/// keeps its `gitdir:` pointer from being rewritten.
fn git_dir_filters(g: &Path) -> Vec<String> {
    let mut out = vec![filter("literal", g)];
    out.extend(
        GIT_DIR_DENY_WRITE_LITERAL
            .iter()
            .map(|f| filter("literal", &g.join(f))),
    );
    out.extend(
        GIT_DIR_DENY_WRITE_SUBPATH
            .iter()
            .map(|f| filter("subpath", &g.join(f))),
    );
    // Nested admin dirs, by pattern. Skipped (the literals above still apply)
    // when the path can't be embedded in a regex literal.
    if let Some(d) = g.to_str().filter(|d| !d.contains('"')) {
        let d = regex_escape(d);
        let files = GIT_DIR_DENY_WRITE_LITERAL
            .iter()
            .map(|f| regex_escape(f))
            .collect::<Vec<_>>()
            .join("|");
        out.push(format!(
            "(regex #\"^{d}/(worktrees/[^/]+|modules/.+)/({files})$\")"
        ));
        out.push(format!(
            "(regex #\"^{d}/(worktrees/[^/]+|modules/.+)/hooks(/|$)\")"
        ));
        let admin = GIT_WORKTREE_ADMIN_DENY_WRITE_LITERAL
            .iter()
            .map(|f| regex_escape(f))
            .collect::<Vec<_>>()
            .join("|");
        out.push(format!("(regex #\"^{d}/worktrees/[^/]+/({admin})$\")"));
    }
    out
}

/// Escape POSIX-regex metacharacters so a literal path matches itself.
fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(
            c,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// One SBPL path filter, e.g. `(subpath "/x")`. `kind` is `literal`,
/// `subpath` or `prefix`.
fn filter(kind: &str, p: &Path) -> String {
    format!("({kind} \"{}\")", escape(p))
}

/// Extract a local Unix socket path from a `DOCKER_HOST` or `KIRI_SOCKET` env value.
fn parse_local_unix_socket(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_str = if let Some(rest) = trimmed.strip_prefix("unix://") {
        rest
    } else if trimmed.contains("://") {
        return None;
    } else {
        trimmed
    };
    let path = Path::new(path_str);
    if path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        None
    }
}

/// Build Seatbelt `(remote unix-socket ...)` deny clauses for container runtimes.
#[cfg(test)]
fn container_socket_deny_filters(
    home: &Path,
    docker_host: Option<&str>,
    kiri_socket: Option<&str>,
    sys_sockets: &[&Path],
) -> Vec<String> {
    let mut canon = PathCanonCache::default();
    container_socket_deny_filters_with_cache(
        home,
        docker_host,
        kiri_socket,
        sys_sockets,
        &mut canon,
    )
}

fn container_socket_deny_filters_with_cache(
    home: &Path,
    docker_host: Option<&str>,
    kiri_socket: Option<&str>,
    sys_sockets: &[&Path],
    canon: &mut PathCanonCache,
) -> Vec<String> {
    let mut clauses: Vec<String> = Vec::new();
    let mut push_unique = |clause: String| {
        if !clauses.contains(&clause) {
            clauses.push(clause);
        }
    };

    for rel in [
        ".otto/run/docker.sock",
        ".kiri/run/docker.sock",
        ".docker/run/docker.sock",
        ".orbstack/run/docker.sock",
        ".colima/default/docker.sock",
        ".rd/docker.sock",
    ] {
        push_unique(format!(
            "(remote unix-socket {})",
            filter("literal", &canon.canonicalize_lenient(&home.join(rel)))
        ));
    }
    for dir_rel in [
        ".colima",
        ".lima",
        "Library/Containers/com.docker.docker/Data",
    ] {
        push_unique(format!(
            "(remote unix-socket {})",
            filter("subpath", &canon.canonicalize_lenient(&home.join(dir_rel)))
        ));
    }
    for sys_sock in sys_sockets {
        push_unique(format!(
            "(remote unix-socket {})",
            filter("literal", sys_sock)
        ));
        let canonical = canon.canonicalize_lenient(sys_sock);
        if canonical != *sys_sock {
            push_unique(format!(
                "(remote unix-socket {})",
                filter("literal", &canonical)
            ));
        }
    }
    for env_val in [docker_host, kiri_socket].into_iter().flatten() {
        if let Some(path) = parse_local_unix_socket(env_val) {
            push_unique(format!("(remote unix-socket {})", filter("literal", &path)));
            let canonical = canon.canonicalize_lenient(&path);
            if canonical != path {
                push_unique(format!(
                    "(remote unix-socket {})",
                    filter("literal", &canonical)
                ));
            }
        }
    }
    clauses
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `for_agent` on the `$HOME` defaults: no test reads the real `$XDG_*`.
    fn for_agent(
        cwd: &Path,
        home: &Path,
        data_dir: &Path,
        extra: &[PathBuf],
        network: NetworkPolicy,
    ) -> SandboxPolicy {
        let bases = providers::Bases::defaults(home);
        SandboxPolicy::for_agent_in(cwd, home, data_dir, extra, network, &bases)
    }

    fn policy(roots: &[&str], net: NetworkPolicy) -> SandboxPolicy {
        SandboxPolicy {
            writable_roots: roots.iter().map(PathBuf::from).collect(),
            deny_read: Vec::new(),
            network: net,
            mach_services: None,
            trailing_rules: Vec::new(),
        }
    }

    fn agent_policy(data: &str) -> SandboxPolicy {
        for_agent(
            Path::new("/work/project"),
            Path::new("/nonexistent-otto-home/u"),
            Path::new(data),
            &[
                PathBuf::from("/work/project/.git"),
                PathBuf::from(format!("{data}/provider-accounts/acct1")),
            ],
            NetworkPolicy::Full,
        )
    }

    /// Byte offset of `needle` in `hay` (panics with context when absent).
    fn at(hay: &str, needle: &str) -> usize {
        hay.find(needle)
            .unwrap_or_else(|| panic!("missing {needle:?} in profile:\n{hay}"))
    }

    /// The escape the report found: a "write-confined" agent could replace
    /// `bin/ottod`, edit `otto.db` and read `secrets.json`. The data dir is now
    /// write-denied AFTER every grant (last match wins), with only the agent
    /// work areas and the session's own provider home re-opened after that.
    #[test]
    fn for_agent_denies_otto_data_dir_except_work_areas() {
        let data = "/nonexistent-otto-test/Application Support/Otto";
        let pol = agent_policy(data);
        assert!(
            !pol.writable_roots.iter().any(|r| r.starts_with(data)),
            "the data dir (or anything in it) must not be a plain writable root: {:?}",
            pol.writable_roots
        );
        let sbpl = pol.to_sbpl();
        let deny = at(&sbpl, &format!("(deny file-write* (subpath \"{data}\"))"));
        let reopen = at(&sbpl, &format!("(subpath \"{data}/workflow-context\")"));
        let own_home = at(
            &sbpl,
            &format!("(subpath \"{data}/provider-accounts/acct1\")"),
        );
        assert!(
            deny < reopen && deny < own_home,
            "re-allows must follow the deny"
        );
        // Never re-opened: the daemon binary, the DB, the secrets.
        assert!(!sbpl.contains(&format!("(subpath \"{data}/bin\")")));
        assert!(!sbpl.contains(&format!(
            "(allow file-write* (subpath \"{data}/provider-accounts\")"
        )));
        // Not readable at all.
        let hidden = at(
            &sbpl,
            &format!("(deny file-read* (literal \"{data}/secrets.json\")"),
        );
        assert!(hidden > deny);
        assert!(sbpl.contains(&format!("(literal \"{data}/secrets.json\")")));
        assert!(sbpl.contains(&format!("(prefix \"{data}/secrets.\")")));
        assert!(sbpl.contains(&format!("(prefix \"{data}/.secrets.\")")));
        assert!(sbpl.contains(&format!("(prefix \"{data}/otto.db\")")));
        assert!(sbpl.contains(&format!("(subpath \"{data}/tls\")")));
        assert!(sbpl.contains(&format!("(subpath \"{data}/backups\")")));
        // The carve-outs come after every grant, network included.
        assert!(deny > at(&sbpl, "(allow network-outbound)"));
        // No session reaches another session's holder socket.
        let sockets = at(&sbpl, "(deny network-outbound (remote unix-socket");
        assert!(sockets > at(&sbpl, "(allow network-outbound)"));
        for d in ["runtime-holders", "pty-holders"] {
            assert!(
                sbpl[sockets..].contains(&format!("(remote unix-socket (subpath \"{data}/{d}\"))"))
            );
        }
        assert!(sbpl[sockets..].contains(
            r#"/(otto-(rth|ptyh)-[0-9a-f]+|oi-[0-9]+-[0-9]+|otto-sftp-[^/]+|omux-[0-9]+)/[^/]+$"#
        ));
    }

    /// Design-assist turns edit `<data>/design/<artifact>/work/**` in place:
    /// that (and only that) is re-opened, by a per-artifact pattern, and the
    /// blob store is denied again after it.
    #[test]
    fn for_agent_reopens_design_working_copies_but_not_blobs() {
        let data = "/nonexistent-otto-test/Application Support/Otto.v2";
        let sbpl = agent_policy(data).to_sbpl();
        let deny = at(&sbpl, &format!("(deny file-write* (subpath \"{data}\"))"));
        let esc = r"/nonexistent-otto-test/Application Support/Otto\.v2";
        let work = at(&sbpl, &format!("(regex #\"^{esc}/design/[^/]+/work/\")"));
        assert!(sbpl.contains(&format!("(regex #\"^{esc}/design/[^/]+/work$\")")));
        let blobs = at(
            &sbpl,
            &format!("(deny file-write* (subpath \"{data}/design/blobs\"))"),
        );
        assert!(
            deny < work && work < blobs,
            "deny data → allow work → deny blobs"
        );
        // No blanket grant of the design tree.
        assert!(!sbpl.contains(&format!("(subpath \"{data}/design\")")));
        assert_eq!(regex_escape("a.b(c)*"), r"a\.b\(c\)\*");
        // A path that can't be embedded in a regex literal gets no grant.
        assert!(design_work_filters(Path::new("/x\"y")).is_empty());
    }

    /// A Thread Flow's kept evidence and recording
    /// (`otto-runs/thread-flow-evidence/**`) are the daemon's: a review fixer
    /// once walked up from its task checkout and re-recorded the recording
    /// there. Writes are denied after the `otto-runs` re-open, reads are not.
    #[test]
    fn for_agent_keeps_thread_flow_evidence_read_only() {
        let data = "/nonexistent-otto-test/Application Support/Otto";
        let sbpl = agent_policy(data).to_sbpl();
        let reopen = at(&sbpl, &format!("(subpath \"{data}/otto-runs\")"));
        let evidence = format!("(subpath \"{data}/otto-runs/thread-flow-evidence\")");
        let deny = at(&sbpl, &format!("(deny file-write* {evidence})"));
        assert!(reopen < deny, "the deny follows the work-area re-open");
        let rules: Vec<_> = sbpl.lines().filter(|l| l.contains(&evidence)).collect();
        assert_eq!(
            rules,
            [format!("(deny file-write* {evidence})")],
            "reads stay allowed"
        );
    }

    #[test]
    fn for_agent_mach_lookup_is_an_allow_list() {
        let sbpl = agent_policy("/nonexistent-otto-test/Otto").to_sbpl();
        assert!(
            !sbpl.contains("(allow mach-lookup)\n"),
            "blanket mach-lookup"
        );
        assert!(sbpl.contains("(global-name \"com.apple.trustd.agent\")"));
        assert!(sbpl.contains("(global-name \"com.apple.SecurityServer\")"));
        for escape_hatch in [
            "com.apple.coreservices.launchservicesd",
            "com.apple.coreservices.appleevents",
            "com.apple.lsd.mapdb",
        ] {
            assert!(
                !sbpl.contains(escape_hatch),
                "{escape_hatch} must not be reachable"
            );
        }
        assert!(sbpl.contains("(deny process-exec (literal \"/bin/launchctl\"))"));
    }

    #[test]
    fn for_agent_protects_configs_that_run_unsandboxed_code() {
        let sbpl = agent_policy("/nonexistent-otto-test/Otto").to_sbpl();
        let grant = at(
            &sbpl,
            "(regex #\"^/nonexistent-otto-home/u/\\.claude/[^/]+$\")",
        );
        let deny = at(
            &sbpl,
            "(literal \"/nonexistent-otto-home/u/.claude/settings.json\")",
        );
        assert!(
            deny > grant,
            "the settings deny must override the .claude grant"
        );
        assert!(sbpl.contains("(literal \"/nonexistent-otto-home/u/.codex/config.toml\")"));
        assert!(sbpl.contains("(subpath \"/nonexistent-otto-home/u/.config/git\")"));
    }

    /// A sandboxed agent must not plant code the user's OTHER (unsandboxed)
    /// tools run: claude plugins/hooks/agents/commands and gh aliases.
    #[test]
    fn for_agent_denies_claude_extension_points_and_gh_config() {
        let sbpl = agent_policy("/nonexistent-otto-test/Otto").to_sbpl();
        let grant = at(
            &sbpl,
            "(regex #\"^/nonexistent-otto-home/u/\\.claude/[^/]+$\")",
        );
        for rel in [
            ".claude/plugins",
            ".claude/hooks",
            ".claude/agents",
            ".claude/commands",
            ".claude/skills",
            ".claude/output-styles",
            ".codex/prompts",
            ".gemini/extensions",
            ".otto/context",
            ".otto/rw",
            ".config/gh",
        ] {
            let deny = at(
                &sbpl,
                &format!("(subpath \"/nonexistent-otto-home/u/{rel}\")"),
            );
            assert!(deny > grant, "{rel} deny must follow the grant");
        }
        // The CLI's own state stays writable (granted, and no deny names it).
        for rel in [".claude/projects", ".claude/todos", ".claude/statsig"] {
            let path = format!("/nonexistent-otto-home/u/{rel}");
            assert!(
                sbpl.contains(&format!("(allow file-write* (subpath \"{path}\"))")),
                "{rel} grant"
            );
            assert!(!sbpl.contains(&format!("(deny file-write* (subpath \"{path}\"))")));
        }
        for rel in [".claude/CLAUDE.md", ".codex/AGENTS.md", ".gemini/GEMINI.md"] {
            assert!(
                at(
                    &sbpl,
                    &format!("(literal \"/nonexistent-otto-home/u/{rel}\")")
                ) > grant,
                "{rel}"
            );
        }
    }

    /// The UI token lives in the app's WebKit localStorage: not readable.
    #[test]
    fn for_agent_hides_the_desktop_app_webkit_storage() {
        let sbpl = agent_policy("/nonexistent-otto-test/Otto").to_sbpl();
        let read_all = at(&sbpl, "(allow file-read*)");
        let deny = at(&sbpl, "(deny file-read* file-write* ");
        assert!(deny > read_all, "the deny must follow the global read");
        for rel in [
            "Library/WebKit/com.otto.app",
            "Library/Application Support/com.otto.app",
            "Library/Caches/com.otto.app",
        ] {
            assert!(
                sbpl[deny..].contains(&format!("(subpath \"/nonexistent-otto-home/u/{rel}\")")),
                "{rel} must be hidden"
            );
        }
        // `Library/Caches` is not a writable root at all any more (S11-307).
        assert!(!sbpl.contains("(subpath \"/nonexistent-otto-home/u/Library/Caches\")"));
    }

    /// The daemon's unsandboxed git reads the repo's `.git/config` and runs
    /// its hooks: the agent may commit (objects/refs/index) but not edit
    /// config, commondir or hooks — nor swap the git dir out wholesale.
    #[test]
    fn for_agent_write_denies_git_config_and_hooks() {
        let tmp = std::env::temp_dir().join(format!("otto-sbx-git-{}", std::process::id()));
        let cwd = tmp.join("project");
        let git = cwd.join(".git");
        std::fs::create_dir_all(&git).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let cwd = canonicalize_lenient(&cwd);
        let git = canonicalize_lenient(&git);
        let pol = for_agent(
            &cwd,
            Path::new("/nonexistent-otto-home/u"),
            Path::new("/nonexistent-otto-test/Otto"),
            std::slice::from_ref(&git),
            NetworkPolicy::Full,
        );
        let sbpl = pol.to_sbpl();
        let g = git.display().to_string();
        let grant = at(
            &sbpl,
            &format!("(allow file-write* (subpath \"{}\"))", cwd.display()),
        );
        let deny = at(&sbpl, &format!("(deny file-write* (literal \"{g}\")"));
        assert!(deny > grant, "the git-dir deny must follow the cwd grant");
        let rule = &sbpl[deny..sbpl[deny..].find('\n').unwrap() + deny];
        for f in [
            format!("(literal \"{g}/config\")"),
            format!("(literal \"{g}/config.worktree\")"),
            format!("(literal \"{g}/commondir\")"),
            format!("(subpath \"{g}/hooks\")"),
        ] {
            assert!(rule.contains(&f), "missing {f} in {rule}");
        }
        assert!(
            rule.contains("/(worktrees/[^/]+|modules/.+)/(config|config\\.worktree|commondir)$")
        );
        // Commits still work: objects/refs/index are not named.
        for f in ["objects", "refs", "index", "logs"] {
            assert!(
                !rule.contains(&format!("{g}/{f}")),
                "{f} must stay writable"
            );
        }
        // Exactly one rule for the git dir even though it is both cwd/.git and
        // an extra.
        assert_eq!(
            sbpl.matches(&format!("(literal \"{g}/config\")")).count(),
            1
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// S11-04: `~/.claude.json` (user-scope `mcpServers`) and agy's
    /// settings are write-denied; `~/.config` is no longer granted wholesale.
    #[test]
    fn for_agent_denies_mcp_configs_and_narrows_dot_config() {
        let pol = agent_policy("/nonexistent-otto-test/Otto");
        assert!(!pol
            .writable_roots
            .iter()
            .any(|r| r.ends_with(".claude.json")));
        assert!(!pol
            .writable_roots
            .iter()
            .any(|r| r == Path::new("/nonexistent-otto-home/u/.config")));
        assert!(pol
            .writable_roots
            .iter()
            .any(|r| r == Path::new("/nonexistent-otto-home/u/.config/configstore")));
        let sbpl = pol.to_sbpl();
        assert!(sbpl.contains("(literal \"/nonexistent-otto-home/u/.claude.json\")"));
        assert!(sbpl.contains("(literal \"/nonexistent-otto-home/u/.gemini/settings.json\")"));
    }

    /// S1-03(b) / S11-09: the session's own account home gets the config
    /// carve-outs re-rooted; every account home is read-denied, then the own
    /// one re-opened; logs are hidden.
    #[test]
    fn for_agent_account_home_carve_outs_and_read_denies() {
        let data = "/nonexistent-otto-test/Otto";
        let sbpl = agent_policy(data).to_sbpl();
        let acct = format!("{data}/provider-accounts/acct1");
        let reopen_write = at(&sbpl, &format!("(subpath \"{acct}\")"));
        let deny_read = at(&sbpl, &format!("(subpath \"{data}/provider-accounts\"))"));
        let reopen_read = at(&sbpl, &format!("(allow file-read* (subpath \"{acct}\"))"));
        let deny_cfg = at(&sbpl, &format!("(literal \"{acct}/settings.json\")"));
        assert!(reopen_write < deny_read && deny_read < reopen_read && reopen_read < deny_cfg);
        for f in [
            format!("(literal \"{acct}/.claude.json\")"),
            format!("(literal \"{acct}/config.toml\")"),
            format!("(subpath \"{acct}/hooks\")"),
            format!("(subpath \"{acct}/plugins\")"),
        ] {
            assert!(sbpl.contains(&f), "missing {f}");
        }
        assert!(sbpl.contains(&format!("(subpath \"{data}/logs\")")));
    }

    /// A session repo under a re-opened work area keeps its git carve-outs:
    /// they now come after the data-dir re-allow.
    #[test]
    fn for_agent_git_denies_follow_the_work_area_reallow() {
        let tmp = std::env::temp_dir().join(format!("otto-sbx-wr-{}", std::process::id()));
        let data = tmp.join("Otto");
        let cwd = data.join("workflow-runs/r1");
        std::fs::create_dir_all(cwd.join(".git")).unwrap();
        std::fs::write(cwd.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let pol = for_agent(
            &cwd,
            Path::new("/nonexistent-otto-home/u"),
            &data,
            &[cwd.join(".git")],
            NetworkPolicy::Full,
        );
        let sbpl = pol.to_sbpl();
        let data = canonicalize_lenient(&data);
        let reallow = at(
            &sbpl,
            &format!("(subpath \"{}/workflow-runs\")", data.display()),
        );
        let git_cfg = at(
            &sbpl,
            &format!(
                "(literal \"{}/workflow-runs/r1/.git/config\")",
                data.display()
            ),
        );
        assert!(git_cfg > reallow);
        assert!(sbpl.contains("/worktrees/[^/]+/(gitdir)$"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// S1-06: a missing path resolves through its deepest existing ancestor.
    #[cfg(unix)]
    #[test]
    fn canonicalize_lenient_resolves_existing_ancestors() {
        let tmp = std::env::temp_dir().join(format!("otto-sbx-canon-{}", std::process::id()));
        let real = tmp.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = tmp.join("link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let got = canonicalize_lenient(&link.join("hooks/x.sh"));
        assert_eq!(
            got,
            std::fs::canonicalize(&real).unwrap().join("hooks/x.sh")
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn deny_project_agent_config_appends_last() {
        let pol = agent_policy("/nonexistent-otto-test/Otto")
            .deny_project_agent_config(Path::new("/work/project"));
        let last = pol.trailing_rules.last().unwrap();
        assert!(last.starts_with("(deny file-write* "));
        assert!(last.contains("(literal \"/work/project/.claude/settings.json\")"));
        assert!(last.contains("(literal \"/work/project/.mcp.json\")"));
        assert!(last.contains("(subpath \"/work/project/.claude/hooks\")"));
    }

    /// R1-002: every agent profile (scheduled tasks, goal loops, untrusted
    /// orchestrator turns too) closes `<tmp>/otto-mcp` after the writable temp
    /// root; `private_dir` re-opens only real name prefixes, never the dir.
    #[test]
    fn agent_profiles_close_the_mcp_launcher_dir() {
        let dir = canonicalize_lenient(&std::env::temp_dir().join("otto-mcp"));
        let d = dir.display();
        let sbpl = agent_policy("/nonexistent-otto-test/Otto").to_sbpl();
        let deny = format!("(deny file-read* file-write* (subpath \"{d}\"))");
        let at = |s: &str| {
            sbpl.rfind(s)
                .unwrap_or_else(|| panic!("{s} missing: {sbpl}"))
        };
        assert!(at(&deny) > at("(allow file-write*"), "{sbpl}");
        assert!(
            !sbpl.contains("otto-mcp/"),
            "nothing in it is re-opened: {sbpl}"
        );
        let pol = agent_policy("/nonexistent-otto-test/Otto")
            .private_dir(&dir, &["".into(), "a/b".into(), "s1.".into()]);
        let last = pol.trailing_rules.last().unwrap();
        assert_eq!(last, &format!("(allow file-read* (prefix \"{d}/s1.\"))"));
    }

    #[test]
    fn for_tool_keeps_blanket_mach_lookup_and_no_carve_outs() {
        let pol = SandboxPolicy::for_tool(&std::env::temp_dir().join("otto-tool-out"));
        assert!(pol.mach_services.is_none());
        assert!(pol.trailing_rules.is_empty());
        assert!(pol.to_sbpl().contains("(allow mach-lookup)\n"));
    }

    #[test]
    fn sbpl_is_default_deny_with_global_read() {
        let sbpl = policy(&["/work"], NetworkPolicy::None).to_sbpl();
        assert!(sbpl.starts_with("(version 1)\n(deny default)"));
        assert!(sbpl.contains("(allow file-read*)"));
        assert!(sbpl.contains("(allow process-exec)"));
    }

    #[test]
    fn sbpl_allows_writes_only_to_roots() {
        let sbpl = policy(&["/work", "/repo/.git"], NetworkPolicy::None).to_sbpl();
        assert!(sbpl.contains("(allow file-write* (subpath \"/work\"))"));
        assert!(sbpl.contains("(allow file-write* (subpath \"/repo/.git\"))"));
        // No catch-all write allow.
        assert!(!sbpl.contains("(allow file-write*)\n"));
    }

    #[test]
    fn sbpl_network_modes() {
        assert!(!policy(&["/w"], NetworkPolicy::None)
            .to_sbpl()
            .contains("network-outbound"));
        assert!(policy(&["/w"], NetworkPolicy::Full)
            .to_sbpl()
            .contains("(allow network-outbound)\n"));
        let lo = policy(&["/w"], NetworkPolicy::LoopbackOnly).to_sbpl();
        assert!(lo.contains("localhost"));
        assert!(!lo.contains("(allow network-outbound)\n"));
    }

    #[test]
    fn sbpl_deny_read_carveout_is_present() {
        let mut pol = policy(&["/w"], NetworkPolicy::Full);
        pol.deny_read.push(PathBuf::from("/secret"));
        assert!(pol
            .to_sbpl()
            .contains("(deny file-read* (subpath \"/secret\"))"));
    }

    #[test]
    fn wrap_prepends_sandbox_exec() {
        let pol = policy(&["/w"], NetworkPolicy::Full);
        let (prog, args) = pol.wrap("claude", &["--foo".into(), "bar".into()]);
        assert_eq!(prog, "/usr/bin/sandbox-exec");
        assert_eq!(args[0], "-p");
        // profile, then the original command + args in order.
        assert_eq!(args[2], "claude");
        assert_eq!(args[3], "--foo");
        assert_eq!(args[4], "bar");
        assert!(args[1].contains("(deny default)"));
    }

    #[test]
    fn for_tool_confines_writes_to_out_dir_and_cuts_network() {
        let out = std::env::temp_dir().join("otto-tool-out");
        let pol = SandboxPolicy::for_tool(&out);
        assert!(pol
            .writable_roots
            .iter()
            .any(|r| r.ends_with("otto-tool-out")));
        // A tool never gets the workspace-ish agent dirs…
        assert!(!pol.writable_roots.iter().any(|r| r.ends_with(".claude")));
        // …nor any network.
        assert_eq!(pol.network, NetworkPolicy::None);
        let sbpl = pol.to_sbpl();
        assert!(!sbpl.contains("network-outbound"));
        assert!(sbpl.contains("(allow file-write* (subpath \""));
    }

    #[test]
    fn for_agent_includes_cwd_git_and_agent_dirs() {
        let cwd = PathBuf::from("/work/project");
        let home = PathBuf::from("/nonexistent-otto-home/u");
        let data = PathBuf::from("/nonexistent-otto-home/u/.otto/data");
        let gitdir = PathBuf::from("/work/project/.git");
        let pol = for_agent(
            &cwd,
            &home,
            &data,
            std::slice::from_ref(&gitdir),
            NetworkPolicy::Full,
        );
        // cwd, git dir, and an agent CLI state dir are all writable.
        assert!(pol.writable_roots.iter().any(|r| r.ends_with("project")));
        assert!(pol
            .writable_roots
            .iter()
            .any(|r| r.ends_with(".claude/projects")));
        // network policy is carried through.
        assert_eq!(pol.network, NetworkPolicy::Full);
    }

    /// S1-301 / S11-307: no whole CLI home, no shared package cache and no
    /// `~/.otto` is a writable root; the CLIs' state dirs are.
    #[test]
    fn for_agent_grants_cli_state_dirs_not_homes_or_shared_caches() {
        let pol = agent_policy("/nonexistent-otto-test/Otto");
        let h = Path::new("/nonexistent-otto-home/u");
        for rel in [
            ".claude",
            ".codex",
            ".gemini",
            ".otto",
            ".cache",
            ".npm",
            "Library/Caches",
            ".claude/skills",
            ".codex/packages",
        ] {
            assert!(
                !pol.writable_roots.iter().any(|r| r == &h.join(rel)),
                "{rel} must not be a writable root"
            );
        }
        for rel in [
            ".codex/sessions",
            ".codex/tmp",
            ".gemini/antigravity-cli",
            ".local/share/muse/sessions",
            ".local/share/muse/runtime",
        ] {
            assert!(
                pol.writable_roots.iter().any(|r| r == &h.join(rel)),
                "{rel}"
            );
        }
        for rel in [
            ".config/muse",
            ".local/share/muse",
            ".local/share/muse/plugins",
        ] {
            assert!(
                !pol.writable_roots.iter().any(|r| r == &h.join(rel)),
                "{rel} must not be a writable root"
            );
        }
        let sbpl = pol.to_sbpl();
        // Muse: its top-level files (auth.json) yes, its settings, skills and
        // plugins never.
        // I-06: Muse's config home is deny-by-default — `auth.json` (and its
        // atomic-write temp siblings) only, never any other top-level file.
        assert!(
            !sbpl.contains("(regex #\"^/nonexistent-otto-home/u/\\.config/muse/[^/]+$\")"),
            "every top-level file of ~/.config/muse must not be writable"
        );
        let muse_top = at(
            &sbpl,
            "(regex #\"^/nonexistent-otto-home/u/\\.config/muse/\\.?auth\\.json([.~-][^/]*)?$\")",
        );
        for deny in [
            "(literal \"/nonexistent-otto-home/u/.config/muse/settings.json\")",
            "(subpath \"/nonexistent-otto-home/u/.config/muse/skills\")",
            "(subpath \"/nonexistent-otto-home/u/.local/share/muse/plugins\")",
        ] {
            assert!(
                at(&sbpl, deny) > muse_top,
                "{deny} must follow the top-level allow"
            );
        }
        let top = at(
            &sbpl,
            "(regex #\"^/nonexistent-otto-home/u/\\.codex/[^/]+$\")",
        );
        let scripts = at(
            &sbpl,
            "(regex #\"^/nonexistent-otto-home/u/\\.claude/[^/]+\\.(sh|",
        );
        assert!(
            scripts > top,
            "the script deny must follow the top-level allow"
        );
        let env = agent_cache_env(Path::new("/t/c"));
        assert!(env.contains(&("npm_config_cache".into(), "/t/c/npm".into())));
        assert!(env.iter().any(|(k, _)| k == "UV_CACHE_DIR"));
        assert!(env.iter().any(|(k, _)| k == "PRE_COMMIT_HOME"));
        assert!(env.iter().any(|(k, _)| k == "XDG_CACHE_HOME"));
        assert!(env.contains(&("GOMODCACHE".into(), "/t/c/go-mod".into())));
        assert!(env.contains(&("CARGO_HOME".into(), "/t/c/cargo".into())));
        assert!(env.contains(&("GRADLE_USER_HOME".into(), "/t/c/gradle".into())));
        assert!(env.contains(&("MAVEN_ARGS".into(), "-Dmaven.repo.local=/t/c/m2".into())));
    }

    /// Sweep 2026-10-11 M3: the private Cargo / Gradle homes keep the user's
    /// config, credentials and cargo subcommands (linked, not copied).
    #[test]
    fn seeded_private_homes_link_the_users_config() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join(".cargo/bin")).unwrap();
        std::fs::write(home.join(".cargo/config.toml"), "[net]\n").unwrap();
        std::fs::write(home.join(".cargo/credentials.toml"), "token").unwrap();
        let gradle = tmp.path().join("gradle-home");
        std::fs::create_dir_all(&gradle).unwrap();
        std::fs::write(gradle.join("gradle.properties"), "x=1").unwrap();
        let cache = tmp.path().join("cache");
        let env =
            |k: &str| (k == "GRADLE_USER_HOME").then(|| gradle.to_string_lossy().into_owned());
        seed_agent_cache(&cache, &home, env);
        seed_agent_cache(&cache, &home, env); // idempotent
        let read = |p: &str| std::fs::read_to_string(cache.join(p)).unwrap();
        assert_eq!(read("cargo/config.toml"), "[net]\n");
        assert_eq!(read("cargo/credentials.toml"), "token");
        assert!(cache.join("cargo/bin").is_dir());
        assert_eq!(read("gradle/gradle.properties"), "x=1");
        assert!(
            std::fs::symlink_metadata(cache.join("cargo/credentials.toml"))
                .unwrap()
                .file_type()
                .is_symlink(),
            "credentials are linked, never copied into temp"
        );
        assert!(!cache.join("cargo/config").exists());
    }

    /// S11-302: a cwd at or above `$HOME` (or `/`) is never granted.
    #[test]
    fn for_agent_never_grants_home_or_its_parents() {
        let home = Path::new("/nonexistent-otto-home/u");
        for cwd in ["/", "/nonexistent-otto-home", "/nonexistent-otto-home/u"] {
            let pol = for_agent(
                Path::new(cwd),
                home,
                Path::new("/nonexistent-otto-test/Otto"),
                &[PathBuf::from(cwd)],
                NetworkPolicy::Full,
            );
            assert!(
                !pol.writable_roots.iter().any(|r| r == Path::new(cwd)),
                "{cwd} must not be granted: {:?}",
                pol.writable_roots
            );
        }
        let data = Path::new("/nonexistent-otto-test/Otto");
        assert!(unsafe_session_cwd(Path::new("/"), home, data).is_some());
        assert!(unsafe_session_cwd(home, home, data).is_some());
        assert!(unsafe_session_cwd(Path::new("/nonexistent-otto-home"), home, data).is_some());
        assert!(unsafe_session_cwd(data, home, data).is_some());
        // Above the data dir: allowed (the data dir stays write-denied).
        assert!(unsafe_session_cwd(Path::new("/nonexistent-otto-test"), home, data).is_none());
        assert!(unsafe_session_cwd(&data.join("bin"), home, data).is_some());
        assert!(unsafe_session_cwd(&data.join("provider-accounts/a"), home, data).is_some());
        assert!(unsafe_session_cwd(&data.join("design/blobs/work"), home, data).is_some());
        assert!(unsafe_session_cwd(&data.join("design/A1/variants"), home, data).is_some());
        assert!(unsafe_session_cwd(&data.join("workflow-runs/r1"), home, data).is_none());
        assert!(unsafe_session_cwd(&data.join("design/A1/work"), home, data).is_none());
        assert!(unsafe_session_cwd(&home.join("src/repo"), home, data).is_none());
        assert!(unsafe_session_cwd(Path::new(""), home, data).is_none());
    }

    /// S2-301(c) / S1-302: the read-only hardening hides credential stores
    /// and protects instruction files + claude's per-project memory.
    #[test]
    fn harden_read_only_hides_credentials_and_instruction_files() {
        let home = Path::new("/nonexistent-otto-home/u");
        let sbpl = agent_policy("/nonexistent-otto-test/Otto")
            .harden_read_only(Path::new("/work/project"), home)
            .to_sbpl();
        let read_all = at(&sbpl, "(allow file-read*)");
        let deny = at(
            &sbpl,
            "(deny file-read* file-write* (subpath \"/nonexistent-otto-home/u/.ssh\")",
        );
        assert!(deny > read_all);
        assert!(
            at(&sbpl, "(deny network-outbound (remote unix-socket") > read_all,
            "read-only sessions must not reach live SSH mux sockets"
        );
        for rel in [".aws", ".gnupg", ".config/gh", ".kube", ".netrc"] {
            assert!(
                sbpl[deny..].contains(&format!("(subpath \"/nonexistent-otto-home/u/{rel}\")")),
                "{rel}"
            );
        }
        for f in ["CLAUDE.md", "AGENTS.md", "GEMINI.md"] {
            assert!(
                sbpl.contains(&format!("(literal \"/work/project/{f}\")")),
                "{f}"
            );
        }
        assert!(sbpl.contains("(subpath \"/work/project/.claude/skills\")"));
        assert!(sbpl.contains("/\\.claude/projects/[^/]+/memory(/|$)"));
        // An ordinary session keeps reading them.
        assert!(!agent_policy("/nonexistent-otto-test/Otto")
            .to_sbpl()
            .contains("/nonexistent-otto-home/u/.ssh"));
    }

    /// The codex shadow home is re-opened after the `~/.otto/context` deny,
    /// minus its config, skills and instruction files.
    #[test]
    fn allow_provider_home_reopens_state_but_not_config() {
        let shadow = "/nonexistent-otto-home/u/.otto/context/codex/x/codex-home";
        let sbpl = agent_policy("/nonexistent-otto-test/Otto")
            .allow_provider_home(Path::new(shadow))
            .to_sbpl();
        let ctx_deny = at(
            &sbpl,
            "(subpath \"/nonexistent-otto-home/u/.otto/context\")",
        );
        let reopen = at(
            &sbpl,
            &format!("(allow file-write* (subpath \"{shadow}\"))"),
        );
        let cfg = at(&sbpl, &format!("(literal \"{shadow}/config.toml\")"));
        assert!(ctx_deny < reopen && reopen < cfg);
        for f in [
            "(subpath \"{s}/skills\")",
            "(literal \"{s}/AGENTS.md\")",
            "(subpath \"{s}/prompts\")",
            "(subpath \"{s}/packages\")",
            "(subpath \"{s}/extensions\")",
            "(literal \"{s}/config/mcp_config.json\")",
        ] {
            let f = f.replace("{s}", shadow);
            assert!(sbpl[reopen..].contains(&f), "{f}");
        }
    }

    #[test]
    fn explicit_default_cli_home_keeps_its_allowlist() {
        let home = Path::new("/nonexistent-otto-home/u");
        let base = agent_policy("/nonexistent-otto-test/Otto").to_sbpl();
        for d in [".claude", ".codex", ".gemini"] {
            let sbpl = agent_policy("/nonexistent-otto-test/Otto")
                .allow_provider_home_safe(
                    &home.join(d),
                    home,
                    Path::new("/nonexistent-otto-test/Otto"),
                    false,
                )
                .to_sbpl();
            assert_eq!(sbpl, base, "{d} must not be re-opened wholesale");
        }
    }
    /// I-05: sandboxed grok / opencode / pi sessions can write the state
    /// they run and resume from — and nothing that configures a later session.
    #[test]
    fn for_agent_grants_grok_opencode_pi_state_but_not_their_config() {
        let pol = agent_policy("/nonexistent-otto-test/Otto");
        let h = Path::new("/nonexistent-otto-home/u");
        for rel in [
            ".grok/sessions",
            ".pi/agent/sessions",
            ".local/share/opencode/storage",
            ".local/share/opencode/snapshot",
        ] {
            assert!(
                pol.writable_roots.iter().any(|r| r == &h.join(rel)),
                "{rel}"
            );
        }
        for rel in [
            ".grok",
            ".pi/agent",
            ".local/share/opencode",
            ".config/opencode",
        ] {
            assert!(
                !pol.writable_roots.iter().any(|r| r == &h.join(rel)),
                "{rel} must not be a writable root"
            );
        }
        let sbpl = pol.to_sbpl();
        let grok_top = at(
            &sbpl,
            "(regex #\"^/nonexistent-otto-home/u/\\.grok/[^/]+$\")",
        );
        for deny in [
            "(literal \"/nonexistent-otto-home/u/.grok/config.toml\")",
            "(literal \"/nonexistent-otto-home/u/.grok/trusted_folders.toml\")",
            "(literal \"/nonexistent-otto-home/u/.pi/agent/mcp.json\")",
            "(literal \"/nonexistent-otto-home/u/.pi/agent/settings.json\")",
            "(subpath \"/nonexistent-otto-home/u/.pi/agent/extensions\")",
            "(subpath \"/nonexistent-otto-home/u/.config/opencode\")",
            "(subpath \"/nonexistent-otto-home/u/.local/share/opencode/bin\")",
        ] {
            assert!(
                at(&sbpl, deny) > grok_top,
                "{deny} must follow the top-level allow"
            );
        }
    }

    /// I-04: a read-only session can't plant project config that ANY agent
    /// CLI loads in the person's next session in that folder.
    #[test]
    fn read_only_denies_every_clis_project_config() {
        let pol = agent_policy("/nonexistent-otto-test/Otto")
            .deny_project_agent_config(Path::new("/work/project"));
        let last = pol.trailing_rules.last().unwrap();
        for lit in ["opencode.json", "opencode.jsonc", ".mcp.json", "AGENTS.md"] {
            assert!(
                last.contains(&format!("(literal \"/work/project/{lit}\")")),
                "{lit}"
            );
        }
        for sub in [
            ".agents",
            ".agent",
            ".grok",
            ".opencode",
            ".pi",
            ".muse",
            ".codex",
        ] {
            assert!(
                last.contains(&format!("(subpath \"/work/project/{sub}\")")),
                "{sub}"
            );
        }
    }

    /// I-06: the XDG homes resolve from the environment the Skills Lab reads;
    /// a relative value is invalid and ignored; a deny covers both the moved
    /// home and the default one.
    #[test]
    fn xdg_bases_follow_the_environment() {
        let home = Path::new("/h");
        let env = |k: &'static str| match k {
            "XDG_CONFIG_HOME" => Some(std::ffi::OsString::from("/xdg/config")),
            "XDG_DATA_HOME" => Some(std::ffi::OsString::from("relative/data")),
            _ => None,
        };
        let b = providers::Bases::with_env(home, env);
        assert_eq!(b.config, PathBuf::from("/xdg/config"));
        assert_eq!(b.data, PathBuf::from("/h/.local/share"));
        assert_eq!(b.state, PathBuf::from("/h/.local/state"));
        assert_eq!(
            b.resolve(providers::Base::XdgConfig, "muse"),
            PathBuf::from("/xdg/config/muse")
        );
        let d = providers::deny_paths(
            &[(providers::Base::XdgConfig, "muse/settings.json")],
            &b,
            &providers::Bases::defaults(home),
        );
        assert_eq!(
            d,
            [
                PathBuf::from("/xdg/config/muse/settings.json"),
                PathBuf::from("/h/.config/muse/settings.json")
            ]
        );
    }

    #[test]
    fn read_only_denies_docker_and_kiri_sockets() {
        let home = Path::new("/nonexistent-otto-home/u");
        let profile = agent_policy("/nonexistent-otto-test/Otto")
            .harden_read_only(Path::new("/work/project"), home)
            .to_sbpl();
        for needle in [
            "/.otto/run/docker.sock",
            "/.kiri/run/docker.sock",
            "/.docker/run/docker.sock",
            "/.orbstack/run/docker.sock",
            "/.colima/default/docker.sock",
            "/.colima\"",
            "/.lima\"",
            "/Library/Containers/com.docker.docker/Data\"",
            "/var/run/docker.sock",
            "/private/var/run/docker.sock",
        ] {
            assert!(
                profile.contains(needle),
                "expected read-only Seatbelt profile to deny {needle}"
            );
        }
    }

    #[test]
    fn container_socket_denies_canonicalize_symlinks_and_include_env_sockets() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("custom-engine.sock");
        std::fs::write(&target, b"").unwrap();
        let link = dir.path().join("docker.sock");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let home = Path::new("/nonexistent-otto-home/u");
        let rules = container_socket_deny_filters(
            home,
            Some("unix:///tmp/custom-docker.sock"),
            Some("/tmp/custom-kiri.sock"),
            &[&link],
        )
        .join(" ");

        let canonical_target = canonicalize_lenient(&target);
        assert!(
            rules.contains(&canonical_target.to_string_lossy().to_string()),
            "expected symlink target to be canonicalized in Seatbelt deny rules: {rules}"
        );
        assert!(rules.contains("/tmp/custom-docker.sock"));
        assert!(rules.contains("/tmp/custom-kiri.sock"));
        assert!(rules.contains("(subpath \"/nonexistent-otto-home/u/.colima\")"));
        assert!(rules.contains("(subpath \"/nonexistent-otto-home/u/.lima\")"));
        assert!(rules.contains(
            "(subpath \"/nonexistent-otto-home/u/Library/Containers/com.docker.docker/Data\")"
        ));

        // Non-Unix DOCKER_HOST schemes (e.g. tcp://) are ignored.
        let tcp_rules = container_socket_deny_filters(
            home,
            Some("tcp://127.0.0.1:2375"),
            Some("relative/not-abs.sock"),
            &[],
        )
        .join(" ");
        assert!(!tcp_rules.contains("127.0.0.1"));
        assert!(!tcp_rules.contains("relative/not-abs.sock"));
    }

    #[test]
    fn path_canon_cache_deduplicates_ancestor_probes_with_identical_results() {
        let dir = tempfile::tempdir().unwrap();
        let real_claude = dir.path().join("dotfiles/claude");
        std::fs::create_dir_all(&real_claude).unwrap();
        let target_cfg = dir.path().join("dotfiles/settings.json");
        std::fs::write(&target_cfg, b"{}").unwrap();
        std::os::unix::fs::symlink(&target_cfg, real_claude.join("settings.json")).unwrap();

        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink(&real_claude, home.join(".claude")).unwrap();

        let mut cache = PathCanonCache::default();
        // Probe 10 descendants under a missing `~/.codex` directory plus 5
        // overlapping paths under the symlinked `~/.claude` directory.
        let paths = vec![
            home.join(".codex"),
            home.join(".codex/config.toml"),
            home.join(".codex/prompts"),
            home.join(".codex/rules/a"),
            home.join(".codex/rules/b"),
            home.join(".codex/skills/c"),
            home.join(".claude/settings.json"),
            home.join(".claude/hooks"),
            home.join(".claude/hooks/pre-commit"),
            home.join(".claude/plugins"),
            home.join(".claude/agents"),
            home.join(".claude/settings.json"), // repeated path
        ];
        for p in &paths {
            let cached = cache.canonicalize_lenient(p);
            let direct = canonicalize_lenient(p);
            assert_eq!(cached, direct, "mismatch for {}", p.display());
        }
        // Without deduplication, every missing path walks up through its
        // parents (~25+ canonicalize calls). With ancestor deduplication:
        // `.codex` + `home` (2), `.claude/settings.json` (1), `.claude/hooks` +
        // `.claude` (2), `.claude/plugins` (1), `.claude/agents` (1) = 7 probes.
        assert!(
            cache.probes <= 8,
            "expected deduplicated ancestor probes <= 8, got {}",
            cache.probes
        );
    }

    #[test]
    fn perf_guard_escape_str_single_pass_parity() {
        for sample in [
            "/Users/me/work/repo",
            r#"/Users/me/a"b\c\"d"#,
            r#"\\\"café\""#,
        ] {
            assert_eq!(
                escape_str(sample),
                sample.replace('\\', "\\\\").replace('"', "\\\"")
            );
        }
    }
}
