//! Where agent transcripts live (architecture-6-01): the ONE answer the usage
//! tailer, the History index, per-session resolution, improvement evidence and
//! the session manager share, so a new provider root (another Claude config
//! dir, a subscription account kind) is added here once instead of in five
//! places that already disagreed.
//!
//! Precedence, for both [`TranscriptRoots::discover`] (every root the daemon
//! scans) and [`TranscriptRoots::for_session`] (the roots one session's CLI
//! wrote to):
//!   1. `OTTO_TRANSCRIPT_ROOTS=<claude projects>:<codex sessions>` — exactly
//!      those two directories;
//!   2. the isolated e2e daemon ([`isolated`]) — the per-daemon fixture dirs
//!      `<data_dir>/e2e-transcripts/{claude,codex}`; the real home is never
//!      read;
//!   3. the defaults — `~/.claude/projects`, every `~/.claude-*/projects`,
//!      `~/.config/claude/projects`, `$CODEX_HOME/sessions` (else
//!      `~/.codex/sessions`) — plus, for `discover`, each subscription
//!      account's `<data_dir>/provider-accounts/<id>/{projects,sessions}`; for
//!      `for_session`, the session's own account home replaces the defaults.
//!
//! Everything here is blocking filesystem work (a few `read_dir`s): async
//! callers run it off the runtime.

use std::path::{Path, PathBuf};

/// The one `OTTO_E2E` predicate (re-exported so transcript consumers need no
/// direct otto-core import for it).
pub use otto_core::e2e::isolated;

/// `OTTO_TRANSCRIPT_ROOTS` — an explicit `<claude>:<codex>` pair.
pub const ROOTS_ENV: &str = "OTTO_TRANSCRIPT_ROOTS";

/// The isolated daemon's fixture tree (`claude/`, `codex/` beneath it). The
/// usage tailer also uses it as the "home" for its native (Grok/Antigravity)
/// roots, so an e2e daemon has one fixture location, not two.
pub fn isolated_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("e2e-transcripts")
}

/// Claude's per-project directory name for a session cwd — THE one encoder
/// (architecture-6w1-01; the session manager, the PTY runner, improvement
/// evidence and the turn runner all used to carry their own copy). Every
/// non-ASCII-alphanumeric character becomes `-` (claude's real convention:
/// spaces, `@`, `+`, `(` … not just `/`, `.`, `_`), so `/Users/dev/project`
/// → `-Users-dev-project` and the leading `/` yields the leading `-`.
pub fn encode_cwd(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// `<home>/.claude/projects` — the default Claude root under `home` (the
/// first of [`TranscriptRoots::for_session`]'s local defaults). Callers that
/// check one home (session pruning) use this instead of spelling the layout.
pub fn default_claude_root(home: &Path) -> PathBuf {
    home.join(".claude").join("projects")
}

/// Why a root is in the set — the usage tailer skips pre-existing history
/// only under the roots it always read ([`RootKind::Default`]); roots added
/// later backfill at their true timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootKind {
    /// `~/.claude/projects`, the Codex sessions root, an explicit override or
    /// the isolated fixture dir.
    Default,
    /// Another local Claude config dir (`~/.claude-*`, `~/.config/claude`).
    Extra,
    /// A subscription account home under `<data_dir>/provider-accounts`.
    Account,
}

/// One transcript directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub dir: PathBuf,
    /// The provider label usage rows carry (`claude`, `claude-work` for
    /// `~/.claude-work`, `codex`).
    pub label: String,
    pub kind: RootKind,
}

impl Root {
    fn new(dir: PathBuf, label: &str, kind: RootKind) -> Self {
        Self {
            dir,
            label: label.to_string(),
            kind,
        }
    }
}

/// Claude project roots, Codex sessions roots, and Antigravity (`agy`) brain
/// roots, in precedence order (the first of each is the "primary" one).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TranscriptRoots {
    pub claude: Vec<Root>,
    pub codex: Vec<Root>,
    pub agy: Vec<Root>,
}

/// The process-environment inputs to root discovery, captured once so tests
/// (and the usage tailer, which must not read the environment in isolated
/// test daemons) can inject them.
#[derive(Debug, Clone, Default)]
pub struct RootsEnv {
    /// Raw `OTTO_TRANSCRIPT_ROOTS`.
    pub explicit: Option<String>,
    /// [`isolated`].
    pub isolated: bool,
    /// `$CODEX_HOME` (non-empty).
    pub codex_home: Option<PathBuf>,
}

impl RootsEnv {
    pub fn from_process() -> Self {
        Self {
            explicit: std::env::var(ROOTS_ENV)
                .ok()
                .filter(|v| !v.trim().is_empty()),
            isolated: isolated(),
            codex_home: std::env::var_os("CODEX_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
        }
    }

    /// The explicit pair (plus optional 3rd `agy` segment) or the isolated
    /// fixture dirs, when either applies.
    fn overridden(&self, data_dir: Option<&Path>) -> Option<TranscriptRoots> {
        if let Some(raw) = &self.explicit {
            let mut parts = raw.split(':').map(str::trim).filter(|p| !p.is_empty());
            if let (Some(c), Some(x)) = (parts.next(), parts.next()) {
                let mut roots = TranscriptRoots::pair(PathBuf::from(c), PathBuf::from(x));
                if let Some(a) = parts.next() {
                    roots.agy = vec![Root::new(PathBuf::from(a), "agy", RootKind::Default)];
                }
                return Some(roots);
            }
            tracing::warn!(
                "{ROOTS_ENV} must be `<claude root>:<codex root>[:<agy root>]`; ignoring"
            );
        }
        if self.isolated {
            // No data dir to anchor the fixture on: an empty set, never the
            // real home.
            let Some(data_dir) = data_dir else {
                return Some(TranscriptRoots::default());
            };
            let base = isolated_dir(data_dir);
            let _ = std::fs::create_dir_all(base.join("claude"));
            let _ = std::fs::create_dir_all(base.join("codex"));
            let _ = std::fs::create_dir_all(base.join("agy"));
            return Some(TranscriptRoots {
                claude: vec![Root::new(base.join("claude"), "claude", RootKind::Default)],
                codex: vec![Root::new(base.join("codex"), "codex", RootKind::Default)],
                agy: vec![Root::new(base.join("agy"), "agy", RootKind::Default)],
            });
        }
        None
    }

    /// The local defaults under `home` (no account homes). `config_dirs`:
    /// also list every `~/.claude-*/projects` (one `read_dir` of the home) —
    /// the scan wants them; one session's CLI wrote to the default dir.
    fn defaults(&self, home: &Path, config_dirs: bool) -> TranscriptRoots {
        let mut claude = vec![Root::new(
            default_claude_root(home),
            "claude",
            RootKind::Default,
        )];
        let listed = if config_dirs {
            read_subdirs(home)
        } else {
            Vec::new()
        };
        let mut extra: Vec<Root> = listed
            .into_iter()
            .filter_map(|dir| {
                let name = dir.file_name()?.to_str()?.to_string();
                let projects = dir.join("projects");
                (name.starts_with(".claude-") && is_claude_config_dir(&dir))
                    .then(|| Root::new(projects, name.trim_start_matches('.'), RootKind::Extra))
            })
            .collect();
        extra.sort_by(|a, b| a.dir.cmp(&b.dir));
        claude.extend(extra);
        claude.push(Root::new(
            home.join(".config").join("claude").join("projects"),
            "claude",
            RootKind::Extra,
        ));
        let agy = vec![
            Root::new(
                home.join(".gemini").join("antigravity-cli").join("brain"),
                "agy",
                RootKind::Default,
            ),
            Root::new(
                home.join(".gemini").join("antigravity").join("brain"),
                "agy",
                RootKind::Default,
            ),
            Root::new(
                home.join(".gemini").join("antigravity-ide").join("brain"),
                "agy",
                RootKind::Extra,
            ),
            Root::new(
                home.join(".gemini").join("antigravity-acp").join("brain"),
                "agy",
                RootKind::Extra,
            ),
            Root::new(
                home.join(".gemini")
                    .join("antigravity-backup")
                    .join("brain"),
                "agy",
                RootKind::Extra,
            ),
            Root::new(
                home.join(".config").join("antigravity").join("brain"),
                "agy",
                RootKind::Extra,
            ),
        ];
        TranscriptRoots {
            claude,
            codex: vec![Root::new(
                self.default_codex_root(home),
                "codex",
                RootKind::Default,
            )],
            agy,
        }
    }

    /// `$CODEX_HOME/sessions`, else `<home>/.codex/sessions` — where a Codex
    /// CLI started without a subscription account writes rollouts.
    pub fn default_codex_root(&self, home: &Path) -> PathBuf {
        self.codex_home
            .clone()
            .unwrap_or_else(|| home.join(".codex"))
            .join("sessions")
    }

    /// [`TranscriptRoots::discover`] against these inputs.
    pub fn discover(&self, home: &Path, data_dir: &Path) -> TranscriptRoots {
        if let Some(roots) = self.overridden(Some(data_dir)) {
            return roots;
        }
        let mut roots = self.defaults(home, true);
        let mut accounts = read_subdirs(&data_dir.join("provider-accounts"));
        accounts.sort();
        for account in accounts {
            let (projects, sessions, brain) = (
                account.join("projects"),
                account.join("sessions"),
                account.join("brain"),
            );
            if projects.is_dir() {
                roots
                    .claude
                    .push(Root::new(projects, "claude", RootKind::Account));
            }
            if sessions.is_dir() {
                roots
                    .codex
                    .push(Root::new(sessions, "codex", RootKind::Account));
            }
            // Native usage can precede the first JSONL mirror. Keep the
            // account root discoverable as soon as its SQLite store exists.
            if brain.is_dir() || account.join("conversations").is_dir() {
                roots.agy.push(Root::new(brain, "agy", RootKind::Account));
            }
            let gemini_brain = account
                .join(".gemini")
                .join("antigravity-cli")
                .join("brain");
            if gemini_brain.is_dir() || gemini_brain.with_file_name("conversations").is_dir() {
                roots
                    .agy
                    .push(Root::new(gemini_brain, "agy", RootKind::Account));
            }
        }
        roots.dedup();
        roots
    }

    /// Whether `OTTO_TRANSCRIPT_ROOTS` or `OTTO_E2E_ISOLATED` overrides real
    /// home discovery.
    pub fn is_overridden(&self, data_dir: Option<&Path>) -> bool {
        self.overridden(data_dir).is_some()
    }

    /// [`TranscriptRoots::for_session`] against these inputs. `accounts_root`
    /// is `<data_dir>/provider-accounts` (None: the caller has no accounts, so
    /// an `account_id` resolves to nothing rather than to the defaults).
    pub fn for_session(
        &self,
        meta: &serde_json::Value,
        home: &Path,
        accounts_root: Option<&Path>,
        data_dir: Option<&Path>,
    ) -> TranscriptRoots {
        if let Some(roots) = self.overridden(data_dir) {
            return roots;
        }
        match meta.get("account_id").and_then(|v| v.as_str()) {
            Some(id) => match (accounts_root, otto_core::paths::safe_component(id)) {
                (Some(root), Some(id)) => {
                    let home = root.join(id);
                    TranscriptRoots {
                        claude: vec![Root::new(
                            home.join("projects"),
                            "claude",
                            RootKind::Account,
                        )],
                        codex: vec![Root::new(home.join("sessions"), "codex", RootKind::Account)],
                        agy: vec![
                            Root::new(home.join("brain"), "agy", RootKind::Account),
                            Root::new(
                                home.join(".gemini").join("antigravity-cli").join("brain"),
                                "agy",
                                RootKind::Account,
                            ),
                        ],
                    }
                }
                // An invalid id never falls back to another tree.
                _ => TranscriptRoots::default(),
            },
            None => self.defaults(home, false),
        }
    }
}

impl TranscriptRoots {
    /// Every root the daemon scans (usage tailer, History index), from the
    /// process environment. See the module docs for the precedence.
    pub fn discover(home: &Path, data_dir: &Path) -> Self {
        RootsEnv::from_process().discover(home, data_dir)
    }

    /// The roots one session's CLI wrote to: its subscription account home
    /// (`meta.account_id`), else the local defaults (`~/.claude/projects`,
    /// `~/.config/claude/projects`, the Codex sessions root — other accounts
    /// and `~/.claude-*` dirs are never searched; no directory listing), from
    /// the process environment and `$HOME`.
    pub fn for_session(meta: &serde_json::Value, data_dir: &Path) -> Self {
        RootsEnv::from_process().for_session(
            meta,
            &home_dir(),
            Some(&data_dir.join("provider-accounts")),
            Some(data_dir),
        )
    }

    fn pair(claude: PathBuf, codex: PathBuf) -> Self {
        Self {
            claude: vec![Root::new(claude, "claude", RootKind::Default)],
            codex: vec![Root::new(codex, "codex", RootKind::Default)],
            agy: Vec::new(),
        }
    }

    fn dedup(&mut self) {
        for list in [&mut self.claude, &mut self.codex, &mut self.agy] {
            let mut seen = std::collections::HashSet::new();
            list.retain(|r| seen.insert(r.dir.clone()));
        }
    }

    pub fn claude_dirs(&self) -> impl Iterator<Item = &Path> {
        self.claude.iter().map(|r| r.dir.as_path())
    }

    pub fn codex_dirs(&self) -> impl Iterator<Item = &Path> {
        self.codex.iter().map(|r| r.dir.as_path())
    }

    pub fn agy_dirs(&self) -> impl Iterator<Item = &Path> {
        self.agy.iter().map(|r| r.dir.as_path())
    }

    /// Every directory, Claude roots first.
    pub fn all_dirs(&self) -> impl Iterator<Item = &Path> {
        self.claude_dirs()
            .chain(self.codex_dirs())
            .chain(self.agy_dirs())
    }

    /// Where one Claude session's transcript lives: the first existing
    /// `<root>/<encode_cwd(cwd)>/<psid>.jsonl` across the Claude roots, else
    /// the primary root's expected path (the CLI has not flushed yet). `None`
    /// only when there is no Claude root at all (an isolated daemon without
    /// a data dir, an invalid account id). Blocking (`is_file` per root).
    #[allow(clippy::disallowed_methods)] // sync helper: blocking by contract — async callers offload it
    pub fn claude_session_file(&self, cwd: &str, psid: &str) -> Option<PathBuf> {
        let rel = Path::new(&encode_cwd(cwd)).join(format!("{psid}.jsonl"));
        let mut candidates = self.claude_dirs().map(|dir| dir.join(&rel));
        let first = candidates.next()?;
        if first.is_file() {
            return Some(first);
        }
        Some(candidates.find(|p| p.is_file()).unwrap_or(first))
    }

    /// The Claude root `file` lives under, if any.
    pub fn claude_root_of(&self, file: &Path) -> Option<&Root> {
        self.claude.iter().find(|r| file.starts_with(&r.dir))
    }

    /// Prepend `<config_dir>/projects` as the primary Claude root for a custom
    /// Claude-family provider (e.g. `claudework` -> `~/.claude-work/projects`).
    pub fn with_custom_claude_config_dir(mut self, label: &str, config_dir: &Path) -> Self {
        let projects = config_dir.join("projects");
        self.claude
            .insert(0, Root::new(projects, label, RootKind::Extra));
        self.dedup();
        self
    }
}

/// Whether `~/.claude-*` is a valid Claude Code config directory: either it
/// already wrote session transcripts (`projects/`) or it holds login/config
/// state (`.claude.json` / `.credentials.json`).
#[allow(clippy::disallowed_methods)] // sync helper: root discovery is blocking by contract
pub fn is_claude_config_dir(dir: &Path) -> bool {
    dir.join("projects").is_dir()
        || dir.join(".claude.json").is_file()
        || dir.join(".credentials.json").is_file()
}

/// Resolve an Antigravity (`agy`) transcript under `brain_root` for
/// `session_id`: prefers non-empty `<sid>/.system_generated/logs/transcript_full.jsonl`
/// over `transcript.jsonl`, falling back to `<sid>.jsonl` (flat E2E fixtures).
#[allow(clippy::disallowed_methods)] // sync helper: blocking by contract — async callers offload it
pub fn agy_transcript_path_under(brain_root: &Path, session_id: &str) -> Option<PathBuf> {
    let sid = otto_core::paths::safe_component(session_id)?;
    let logs = brain_root.join(sid).join(".system_generated").join("logs");
    let full = logs.join("transcript_full.jsonl");
    let compact = logs.join("transcript.jsonl");
    if full.is_file() {
        let non_empty = std::fs::metadata(&full).is_ok_and(|m| m.len() > 0);
        if non_empty || !compact.is_file() {
            return Some(full);
        }
    }
    if compact.is_file() {
        return Some(compact);
    }
    let flat = brain_root.join(format!("{sid}.jsonl"));
    if flat.is_file() {
        return Some(flat);
    }
    None
}

/// `$HOME` (the root of `~/.claude`), falling back to `/` when unset.
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// The folder with OpenCode's database: `$OTTO_OPENCODE_DATA_DIR`, else its own
/// default. The isolated e2e daemon never reads the real one.
pub fn opencode_data_dir() -> Option<PathBuf> {
    let var = |name: &str| {
        let value = std::env::var(name).ok()?;
        let value = value.trim();
        (!value.is_empty()).then(|| PathBuf::from(value))
    };
    if let Some(dir) = var("OTTO_OPENCODE_DATA_DIR") {
        return Some(dir);
    }
    if otto_core::e2e::isolated() {
        return None;
    }
    let share = var("XDG_DATA_HOME").or_else(|| Some(var("HOME")?.join(".local/share")))?;
    Some(share.join("opencode"))
}

/// Immediate subdirectories of `dir` (empty on any error).
#[allow(clippy::disallowed_methods)] // sync helper: root discovery is blocking by contract — async callers offload it
fn read_subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rollout(root: &Path) -> PathBuf {
        let day = root.join("2026/10/23");
        std::fs::create_dir_all(&day).unwrap();
        let file = day.join("rollout-2026-10-23T10-00-00-abc.jsonl");
        std::fs::write(&file, b"{}\n").unwrap();
        file
    }

    fn holds(roots: &[Root], file: &Path) -> bool {
        roots.iter().any(|r| file.starts_with(&r.dir))
    }

    #[test]
    fn encode_cwd_matches_claudes_project_dir_names() {
        // `/`, `.`, `_`, spaces and other punctuation all become `-`; ASCII
        // letters and digits survive. The literal is what the three encoders
        // this replaced (`lifecycle::claude_project_dir_name`,
        // `claude_pty::project_dir`, the manager's codex/claude resolver)
        // produced for the same input.
        assert_eq!(
            encode_cwd("/Users/dev/my_proj.v2/a b@c+d"),
            "-Users-dev-my-proj-v2-a-b-c-d"
        );
        assert_eq!(encode_cwd("/tmp/otto ws"), "-tmp-otto-ws");
        // Non-ASCII letters are not "alphanumeric" to claude either.
        assert_eq!(encode_cwd("/home/é"), "-home--");
    }

    #[test]
    fn claude_session_file_prefers_an_existing_file_in_a_later_root() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        let roots = TranscriptRoots {
            claude: vec![
                Root::new(a.clone(), "claude", RootKind::Default),
                Root::new(b.clone(), "claude", RootKind::Extra),
            ],
            codex: vec![],
            agy: vec![],
        };
        // Nothing on disk yet: the primary root's expected path.
        let expected = a.join("-w-p").join("s1.jsonl");
        assert_eq!(roots.claude_session_file("/w/p", "s1"), Some(expected));
        // The CLI wrote under the second root: that file wins.
        let found = b.join("-w-p").join("s1.jsonl");
        std::fs::create_dir_all(found.parent().unwrap()).unwrap();
        std::fs::write(&found, b"{}\n").unwrap();
        assert_eq!(roots.claude_session_file("/w/p", "s1"), Some(found));
        assert_eq!(
            TranscriptRoots::default().claude_session_file("/w/p", "s1"),
            None
        );
    }

    #[test]
    fn codex_rollouts_under_an_account_and_codex_home_are_both_found() {
        let tmp = tempfile::tempdir().unwrap();
        let (home, data) = (tmp.path().join("home"), tmp.path().join("data"));
        let codex_home = tmp.path().join("custom-codex");
        let in_account = rollout(&data.join("provider-accounts/acct-1/sessions"));
        let in_codex_home = rollout(&codex_home.join("sessions"));
        let env = RootsEnv {
            codex_home: Some(codex_home.clone()),
            ..RootsEnv::default()
        };

        let all = env.discover(&home, &data);
        assert!(holds(&all.codex, &in_account), "{all:?}");
        assert!(holds(&all.codex, &in_codex_home), "{all:?}");
        assert_eq!(all.codex[0].kind, RootKind::Default);
        assert!(all.codex.iter().any(|r| r.kind == RootKind::Account));

        let accounts = data.join("provider-accounts");
        let mine = env.for_session(
            &serde_json::json!({"account_id": "acct-1"}),
            &home,
            Some(&accounts),
            Some(&data),
        );
        assert!(holds(&mine.codex, &in_account));
        assert!(!holds(&mine.codex, &in_codex_home), "another tree leaked");
        let local = env.for_session(&serde_json::json!({}), &home, Some(&accounts), Some(&data));
        assert!(holds(&local.codex, &in_codex_home));
        assert!(
            !holds(&local.codex, &in_account),
            "other accounts are not searched"
        );
        // A traversal id resolves to nothing, never to the defaults.
        let bad = env.for_session(
            &serde_json::json!({"account_id": "../x"}),
            &home,
            Some(&accounts),
            Some(&data),
        );
        assert_eq!(bad, TranscriptRoots::default());
    }

    #[test]
    fn claude_config_dirs_and_accounts_are_labelled() {
        let tmp = tempfile::tempdir().unwrap();
        let (home, data) = (tmp.path().join("home"), tmp.path().join("data"));
        std::fs::create_dir_all(home.join(".claude-work/projects")).unwrap();
        std::fs::create_dir_all(home.join(".claude-empty")).unwrap();
        std::fs::create_dir_all(data.join("provider-accounts/a/projects")).unwrap();
        let roots = RootsEnv::default().discover(&home, &data);
        let labels: Vec<_> = roots
            .claude
            .iter()
            .map(|r| (r.label.as_str(), r.kind))
            .collect();
        assert_eq!(
            labels,
            vec![
                ("claude", RootKind::Default),
                ("claude-work", RootKind::Extra),
                ("claude", RootKind::Extra),
                ("claude", RootKind::Account),
            ]
        );
        assert_eq!(roots.claude[0].dir, home.join(".claude/projects"));
        assert_eq!(roots.codex[0].dir, home.join(".codex/sessions"));

        // Freshly logged-in `~/.claude-fresh` with `.claude.json` or `.credentials.json`
        // is recognized before its first session creates `projects/`.
        std::fs::create_dir_all(home.join(".claude-fresh")).unwrap();
        std::fs::write(home.join(".claude-fresh/.credentials.json"), b"{}").unwrap();
        let fresh_roots = RootsEnv::default().discover(&home, &data);
        assert!(
            fresh_roots
                .claude
                .iter()
                .any(|r| r.label == "claude-fresh" && r.dir == home.join(".claude-fresh/projects")),
            "{fresh_roots:?}"
        );
    }

    #[test]
    fn the_explicit_pair_wins_over_isolation_and_accounts() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(data.join("provider-accounts/a/sessions")).unwrap();
        let env = RootsEnv {
            explicit: Some("/a/claude:/b/codex".into()),
            isolated: true,
            codex_home: Some("/c".into()),
        };
        let expect = TranscriptRoots::pair("/a/claude".into(), "/b/codex".into());
        assert_eq!(env.discover(tmp.path(), &data), expect);
        let meta = serde_json::json!({"account_id": "a"});
        assert_eq!(
            env.for_session(&meta, tmp.path(), None, Some(&data)),
            expect
        );
    }

    #[test]
    fn isolated_mode_never_reads_the_real_home() {
        let tmp = tempfile::tempdir().unwrap();
        let (home, data) = (tmp.path().join("home"), tmp.path().join("data"));
        std::fs::create_dir_all(home.join(".claude/projects/-p")).unwrap();
        std::fs::create_dir_all(home.join(".claude-work/projects")).unwrap();
        std::fs::create_dir_all(data.join("provider-accounts/a/projects")).unwrap();
        let env = RootsEnv {
            isolated: true,
            codex_home: Some(home.join(".codex")),
            ..RootsEnv::default()
        };
        let fixture = isolated_dir(&data);
        for roots in [
            env.discover(&home, &data),
            env.for_session(&serde_json::json!({}), &home, None, Some(&data)),
            env.for_session(
                &serde_json::json!({"account_id": "a"}),
                &home,
                None,
                Some(&data),
            ),
        ] {
            assert!(
                roots.all_dirs().all(|d| d.starts_with(&fixture)),
                "{roots:?}"
            );
            assert_eq!(roots.claude.len(), 1);
            assert_eq!(roots.codex.len(), 1);
            assert_eq!(roots.agy.len(), 1);
        }
        assert!(
            fixture.join("claude").is_dir()
                && fixture.join("codex").is_dir()
                && fixture.join("agy").is_dir()
        );
        // No data dir to anchor on: nothing, still not the home.
        let none = env.for_session(&serde_json::json!({}), &home, None, None);
        assert_eq!(none, TranscriptRoots::default());
    }
}
