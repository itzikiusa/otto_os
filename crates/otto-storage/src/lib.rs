//! otto-storage — Settings → Storage: what Otto keeps on disk, per category,
//! and the clean-ups that are safe to offer (docs/features/storage.md).
//!
//! The host hands it a [`StorageCtx`]; the `/admin/storage*` handlers (auth
//! checks) stay in otto-server's `storage.rs`.
//!
//! Sizes are measured only when the Storage page asks (`GET /admin/storage`):
//! the walk and SQLite's `dbstat` read run off the async runtime and the
//! result is cached until the page asks for a refresh or something is cleaned.
//! Nothing here runs at start-up or for any other page.
//!
//! A clean-up is "older than N days" and has one code path: `clean` with
//! `apply = false` is the preview the person confirms, `apply = true` deletes
//! what the same selection finds. Nothing is deleted except on that explicit
//! action or by an automatic retention the person switched on (setting
//! `storage_retention`, off for every category by default). Categories without
//! safe deletion semantics are shown size-only ([`Clean::No`]).
//!
//! **Adding a category** is one [`CATEGORIES`] entry. A cache that lives in
//! a folder of the data dir needs only `sources: &[Source::Paths(&["<dir>"])]`
//! and `clean: Clean::OldEntries` to be measured and cleaned by age.

mod ch;
mod files;
mod ops;

use chrono::Utc;
use otto_core::auth::BoxFuture;
use otto_core::{Error, Result};
use otto_state::audit::NewAuditEntry;
use otto_state::DbPool;
use otto_usage::ClickHouse;
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

pub use ops::{cached_report, clean_confirmed, report, run_retention, set_retention};

/// What the host (otto-server) hands Storage.
pub trait StorageCtx: Send + Sync {
    fn pool(&self) -> &DbPool;
    /// Otto's data dir.
    fn data_dir(&self) -> &Path;
    /// The usage store, when it is running.
    fn clickhouse(&self) -> Option<Arc<ClickHouse>>;
    /// Best-effort audit append.
    fn audit(&self, entry: NewAuditEntry) -> BoxFuture<'_, ()>;
    /// A clean-up removed something: tell open Storage pages.
    fn changed(&self) {}
}

/// Where a category's bytes are.
pub enum Source {
    /// `otto.db` tables whose names start with one of these.
    Tables(&'static [&'static str]),
    /// ClickHouse tables whose `database.table` starts with one of these.
    ChTables(&'static [&'static str]),
    /// Files or folders, relative to the data dir.
    Paths(&'static [&'static str]),
    /// What no other category of that store claims.
    Rest(Store),
    /// Top-level data-dir files whose names start with one of these (size
    /// only: loose copies a person or an incident left behind).
    Loose(&'static [&'static str]),
    /// One part per `<provider>/<project>` bundle under the agent context
    /// root (`~/.otto/context`), outside the data dir.
    AgentContext,
    /// Otto's own `otto-*` entries in the system temp dir.
    OttoTemp,
}

pub enum Store {
    Db,
    ClickHouse,
    Files,
}

/// What "clean older than N days" does for a category.
#[derive(PartialEq, Eq)]
pub enum Clean {
    /// Size only: no deletion here is safe enough to offer.
    No,
    /// Finished code reviews (`otto_state::storage::review_steps`).
    Reviews,
    /// Finished Thread Flow runs whose worktrees are gone, with their evidence.
    Flows,
    /// Whole ClickHouse partitions of the category's tables whose newest row
    /// is older than the window.
    ChPartitions,
    /// Entries of the category's folders (or its files) with nothing inside
    /// modified within the window.
    OldEntries,
}

pub struct Category {
    pub id: &'static str,
    pub label: &'static str,
    /// `database` (otto.db), `usage` (the ClickHouse store), `files` (the
    /// data dir) or `outside` (Otto's folders outside the data dir, size only).
    pub group: &'static str,
    pub hint: &'static str,
    pub sources: &'static [Source],
    pub clean: Clean,
}

/// The data-dir entries that belong to the database and the usage store, so
/// "Other files" never counts them.
const DB_FILES: [&str; 3] = ["otto.db", "otto.db-wal", "otto.db-shm"];
const CH_DIR: &str = "clickhouse";
const FLOW_EVIDENCE: &str = "otto-runs/thread-flow-evidence";
const FLOW_WORKTREES: &str = "otto-runs/thread-flow-worktrees";
/// Name prefixes of loose database copies in the data dir. `otto.db.` never
/// matches the live `otto.db`, `otto.db-wal` or `otto.db-shm`.
const LOOSE_COPIES: [&str; 2] = ["otto.db.", "usage-codex-reconcile-backup"];
/// The prefix of Otto's entries in the system temp dir.
const TEMP_PREFIX: &str = "otto-";

pub const CATEGORIES: &[Category] = &[
    // ── otto.db ──
    Category {
        id: "reviews",
        label: "Code reviews",
        group: "database",
        hint: "Reviews, their findings, and the prompts and diffs kept for retries. Cleaning removes finished \
               reviews older than the window; a review a finding still points at keeps its row and loses only \
               its retry data.",
        sources: &[Source::Tables(&["pr_review", "review_", "finding_events", "repo_rules"])],
        clean: Clean::Reviews,
    },
    Category {
        id: "flows",
        label: "Thread Flows",
        group: "database",
        hint: "Flow runs with their steps, agents, checks and evidence files. Cleaning removes finished runs \
               older than the window whose worktrees are already gone.",
        sources: &[Source::Tables(&["thread_flow_"]), Source::Paths(&[FLOW_EVIDENCE, FLOW_WORKTREES])],
        clean: Clean::Flows,
    },
    Category {
        id: "runs",
        label: "Run history",
        group: "database",
        hint: "Workflow, goal-loop and agent runs. Set a run-history window under Backup & restore.",
        sources: &[
            Source::Tables(&["otto_run", "swarm_", "goal_loop", "workflow_run"]),
            Source::Paths(&["workflow-context", "workflow-runs", "goal-loops"]),
        ],
        clean: Clean::No,
    },
    Category {
        id: "improvements",
        label: "Self-improvement",
        group: "database",
        hint: "Self-improvement runs and their edits. Old finished runs are pruned automatically.",
        sources: &[Source::Tables(&["improvement_"])],
        clean: Clean::No,
    },
    Category {
        id: "vault-index",
        label: "Vault index",
        group: "database",
        hint: "The search index of your vaults and code. The notes themselves live in your vault folders.",
        sources: &[Source::Tables(&["vault_", "code_repos", "code_symbols", "code_nodes", "code_edges"])],
        clean: Clean::No,
    },
    Category {
        id: "memories",
        label: "Memories",
        group: "database",
        hint: "What agents remember for your workspaces.",
        sources: &[Source::Tables(&["memor", "governed_imports"])],
        clean: Clean::No,
    },
    Category {
        id: "activity",
        label: "Activity trail",
        group: "database",
        hint: "Agent activity. Trimmed automatically to the newest entries per session.",
        sources: &[Source::Tables(&["agent_trail", "agent_tasks"])],
        clean: Clean::No,
    },
    Category {
        id: "event-logs",
        label: "Audit & event logs",
        group: "database",
        hint: "Audit log, tool calls, work events and notifications. Pruned automatically by age.",
        sources: &[Source::Tables(&["work_events", "mcp_tool_calls", "mcp_call_log", "audit_log", "notifications"])],
        clean: Clean::No,
    },
    Category {
        id: "ci-builds",
        label: "CI/CD build history",
        group: "database",
        hint: "Build facts cached from Jenkins for History and Find builds. Jenkins keeps the builds; Otto \
               reads them again when needed.",
        sources: &[Source::Tables(&["jenkins_build_facts", "jenkins_job_facts"])],
        clean: Clean::No,
    },
    Category {
        id: "db-other",
        label: "Other tables",
        group: "database",
        hint: "Sessions, settings, connections and everything else in the database.",
        sources: &[Source::Rest(Store::Db)],
        clean: Clean::No,
    },
    // ── usage store (ClickHouse) ──
    Category {
        id: "usage",
        label: "Usage history",
        group: "usage",
        hint: "Token usage events and machine metrics. Cleaning drops whole months older than the window; \
               the daily totals the dashboards use stay.",
        sources: &[
            Source::ChTables(&["default.usage_events", "default.system_metrics"]),
            Source::Paths(&["usage-ingestion.sqlite3"]),
        ],
        clean: Clean::ChPartitions,
    },
    Category {
        id: "k8s-monitoring",
        label: "Kubernetes monitoring",
        group: "usage",
        hint: "Samples from monitored clusters. Each cluster also keeps its own retention in its monitoring \
               settings.",
        sources: &[Source::ChTables(&["default.k8s_"])],
        clean: Clean::ChPartitions,
    },
    Category {
        id: "telemetry",
        label: "Telemetry",
        group: "usage",
        hint: "Otto's own performance data, kept on this Mac.",
        sources: &[Source::ChTables(&["otto_telemetry."]), Source::Paths(&["telemetry"])],
        clean: Clean::ChPartitions,
    },
    Category {
        id: "usage-other",
        label: "Usage store files",
        group: "usage",
        hint: "Daily usage totals, the store's metadata and its console log (capped).",
        sources: &[Source::Rest(Store::ClickHouse)],
        clean: Clean::No,
    },
    // ── outside the data dir (size only) ──
    Category {
        id: "agent-context",
        label: "Agent context folders",
        group: "outside",
        hint: "The skills and instructions Otto hands each agent, one folder per provider and project in \
               ~/.otto/context. A Codex folder also holds anything Codex made there (worktrees, sessions). \
               Otto removes a folder on its own only when its project folder is gone, it has been unused for \
               the grace window and it holds no agent history; delete others in Finder.",
        sources: &[Source::AgentContext],
        clean: Clean::No,
    },
    Category {
        id: "otto-temp",
        label: "Otto temp folders",
        group: "outside",
        hint: "Otto's otto-* entries in the system temp folder: scratch space of sessions, reviews and test \
               runs. macOS clears the temp folder on its own schedule.",
        sources: &[Source::OttoTemp],
        clean: Clean::No,
    },
    // ── files ──
    Category {
        id: "db-copies",
        label: "Loose database copies",
        group: "files",
        hint: "Copies of otto.db or the usage data made by hand or while recovering from a problem. Otto never \
               removes them; delete one in Finder once you are sure you no longer need it.",
        sources: &[Source::Loose(&LOOSE_COPIES)],
        clean: Clean::No,
    },
    Category {
        id: "backups",
        label: "Database snapshots",
        group: "files",
        hint: "Copies of otto.db taken before upgrades. Otto keeps the newest few on its own.",
        sources: &[Source::Paths(&["backups"])],
        clean: Clean::OldEntries,
    },
    Category {
        id: "caches",
        label: "Caches",
        group: "files",
        hint: "Build outputs, downloads and scratch space. Everything here is recreated when needed.",
        sources: &[Source::Paths(&[
            "ide-build-cache",
            "tmp",
            "browser/ephemeral-udd",
            "browser/ephemeral-headed-udd",
            "browser_summarize",
            "jupyter-runtime",
            // Compiled scripts of the API client; it keeps both small itself.
            "api-client-scripts/compiled",
            "api-client-scripts/go-build",
        ])],
        clean: Clean::OldEntries,
    },
    Category {
        id: "logs",
        label: "Logs",
        group: "files",
        hint: "Log files. A file still being written to is never older than the window.",
        sources: &[Source::Paths(&["logs", "lightpanda.log", "lightpanda.log.1"])],
        clean: Clean::OldEntries,
    },
    Category {
        id: "toolchains",
        label: "Toolchains & SDKs",
        group: "files",
        hint: "Language runtimes and SDKs the IDE installed. Remove one from the IDE's SDK manager.",
        sources: &[Source::Paths(&["toolchains", "android-sdk"])],
        clean: Clean::No,
    },
    Category {
        id: "binaries",
        label: "Tools & binaries",
        group: "files",
        hint: "ClickHouse, kubectl, the AWS CLI, the browser engine and other tools Otto downloaded.",
        sources: &[Source::Paths(&["bin", "browser/chromium"])],
        clean: Clean::No,
    },
    Category {
        id: "design",
        label: "Design assets",
        group: "files",
        hint: "Design Hall versions. Auto-tidy under Backup & restore thins out old autosaves.",
        sources: &[Source::Paths(&["design"])],
        clean: Clean::No,
    },
    Category {
        id: "provider-accounts",
        label: "Provider accounts",
        group: "files",
        hint: "Sign-ins of extra agent accounts.",
        sources: &[Source::Paths(&["provider-accounts"])],
        clean: Clean::No,
    },
    Category {
        id: "updates",
        label: "Updates",
        group: "files",
        hint: "The staged update and the copy kept for rollback, managed by the updater.",
        sources: &[Source::Paths(&["updates", "updater.json"])],
        clean: Clean::No,
    },
    Category {
        id: "ci-env-git",
        label: "CI/CD deploy repositories",
        group: "files",
        hint: "Narrow git copies of the deploy repositories the Environments tab reads. A repository not \
               fetched into within the window is removed and fetched again when the tab next needs it.",
        sources: &[Source::Paths(&[otto_jenkins::envs::git::CACHE_DIR])],
        clean: Clean::OldEntries,
    },
    Category {
        id: "ci-logs",
        label: "CI/CD build logs",
        group: "files",
        hint: "Jenkins consoles and GitHub Actions job logs the build page has read, with their parsed \
               outlines (each capped at 1 GB, oldest builds first). A log not fetched within the window is \
               removed and read again when it is next opened.",
        sources: &[Source::Paths(&[otto_jenkins::joblog::cache::DIR, otto_gha::log::DIR])],
        clean: Clean::OldEntries,
    },
    Category {
        id: "ci-kept",
        label: "CI/CD saved answers",
        group: "files",
        hint: "What the CI/CD pages read from Jenkins (job trees, builds, stages, tests), kept so a page \
               opened before shows at once (capped at 256 MB, oldest first). A copy not read again within \
               the window is removed and read from Jenkins when it is next opened.",
        sources: &[Source::Paths(&[otto_jenkins::kept::DIR])],
        clean: Clean::OldEntries,
    },
    Category {
        id: "files-other",
        label: "Other files",
        group: "files",
        hint: "Everything else in Otto's data folder: workspaces' files, attachments, browser profiles, \
               canvas scenes, reports.",
        sources: &[Source::Rest(Store::Files)],
        clean: Clean::No,
    },
];

pub fn category(id: &str) -> Option<&'static Category> {
    CATEGORIES.iter().find(|c| c.id == id)
}

/// `GET /admin/storage`.
#[derive(Debug, Clone, Serialize)]
pub struct StorageReport {
    pub computed_at: String,
    /// A clean-up ran after this measurement (only a `cached` read answers
    /// with such a report; a plain one measures again).
    pub outdated: bool,
    /// Everything under the data dir.
    pub data_dir_bytes: u64,
    /// `otto.db` with its WAL, and the part of it that is free pages.
    pub db_file_bytes: u64,
    pub db_free_bytes: u64,
    /// The ClickHouse folder.
    pub usage_store_bytes: u64,
    /// Why the usage store's table sizes are missing (store not installed,
    /// query failed); its folder is then counted under "Usage store files".
    pub usage_store_note: Option<String>,
    pub categories: Vec<CategoryUsage>,
}

/// What an open page can follow without a measurement.
#[derive(Debug, Clone, Serialize)]
pub struct CachedReport {
    /// Category id → days of automatic clean-up; 0 or absent = off.
    pub retention: HashMap<String, u32>,
    /// The last measurement, however old. `None` when nothing was measured
    /// since the daemon started or a measurement is running.
    pub report: Option<StorageReport>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategoryUsage {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub hint: &'static str,
    pub bytes: u64,
    /// The largest pieces (tables, folders), largest first; at most `MAX_PARTS`.
    pub parts: Vec<Part>,
    pub cleanable: bool,
    /// Automatic retention in days (0 = off).
    pub retention_days: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Part {
    pub label: String,
    pub bytes: u64,
}

const MAX_PARTS: usize = 12;

/// What a clean-up removes (preview) or removed (applied).
#[derive(Debug, Clone, Serialize)]
pub struct CleanReport {
    pub category: &'static str,
    pub older_than_days: u32,
    pub applied: bool,
    pub items: Vec<Gone>,
    pub total_bytes: u64,
    /// After rows were deleted: `reclaimed` (free pages given back now) or
    /// `next_restart` (an offline compaction runs at the next daemon start).
    pub compaction: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gone {
    /// `rows` (what = table), `partition` (`db.table · partition`),
    /// `folder` or `file` (what = path in the data dir).
    pub kind: &'static str,
    pub what: String,
    /// Rows, or files inside a folder.
    pub count: u64,
    pub bytes: u64,
}

/// Measure everything (on demand only — see the module docs).
/// Leaves a parked ClickHouse server asleep; explicit `?refresh=true` passes
/// `wake_ch = true` via [`measure_with_wake`].
pub async fn measure(ctx: &dyn StorageCtx) -> Result<StorageReport> {
    measure_with_wake(ctx, false).await
}

pub(crate) async fn measure_with_wake(
    ctx: &dyn StorageCtx,
    wake_ch: bool,
) -> Result<StorageReport> {
    let dir = ctx.data_dir().to_path_buf();
    let db_fut = async {
        tokio::try_join!(
            otto_state::storage::table_bytes(ctx.pool()),
            otto_state::maintenance::stats(ctx.pool()),
        )
    };
    let ch_fut = ch::table_bytes(ctx, wake_ch);
    let fs_fut = tokio::task::spawn_blocking(move || {
        let mut fs = files::measure(&dir, &claimed_paths());
        let now = std::time::SystemTime::now();
        fs.context = files::measure_context(&context_root(), now);
        fs.temp = files::measure_prefixed(&std::env::temp_dir(), TEMP_PREFIX);
        fs
    });

    let (db_res, (ch_tables, usage_store_note), fs_res) = tokio::join!(db_fut, ch_fut, fs_fut);
    let (tables, stats) = db_res?;
    let fs = fs_res.map_err(|e| Error::Internal(format!("storage measure task: {e}")))?;
    let tables: Vec<(String, u64)> = tables
        .into_iter()
        .map(|t| (t.table, t.bytes.max(0) as u64))
        .collect();
    let top = |name: &str| {
        fs.top
            .iter()
            .find(|(n, _)| n == name)
            .map_or(0, |(_, b)| *b)
    };
    Ok(StorageReport {
        computed_at: otto_state::convert::fmt(Utc::now()),
        outdated: false,
        data_dir_bytes: fs.top.iter().map(|(_, b)| b).sum(),
        db_file_bytes: DB_FILES.iter().map(|f| top(f)).sum(),
        db_free_bytes: stats.free_bytes().max(0) as u64,
        usage_store_bytes: top(CH_DIR),
        usage_store_note,
        categories: assemble(&tables, &ch_tables, &fs),
    })
}

/// The agent context root. Mirrors `otto_context::materialize::
/// default_context_root` (otto-storage does not depend on otto-context).
fn context_root() -> std::path::PathBuf {
    if let Some(root) = std::env::var_os("OTTO_CONTEXT_ROOT").filter(|r| !r.is_empty()) {
        return root.into();
    }
    match std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        Some(home) => Path::new(&home).join(".otto").join("context"),
        None => std::env::temp_dir().join("otto").join("context"),
    }
}

/// Whether a top-level data-dir entry is a loose copy some category claims.
fn loose(name: &str) -> bool {
    CATEGORIES.iter().flat_map(|c| c.sources).any(|s| match s {
        Source::Loose(ps) => ps.iter().any(|p| name.starts_with(p)),
        _ => false,
    })
}

fn claimed_paths() -> Vec<&'static str> {
    CATEGORIES
        .iter()
        .flat_map(|c| c.sources)
        .filter_map(|s| match s {
            Source::Paths(p) => Some(*p),
            _ => None,
        })
        .flatten()
        .copied()
        .collect()
}

fn claims(sources: impl Iterator<Item = &'static Source>, name: &str, ch: bool) -> bool {
    sources.into_iter().any(|s| match s {
        Source::Tables(p) if !ch => p.iter().any(|p| name.starts_with(p)),
        Source::ChTables(p) if ch => p.iter().any(|p| name.starts_with(p)),
        _ => false,
    })
}

/// Every category's parts from the raw measurements (pure, so testable).
fn assemble(
    tables: &[(String, u64)],
    ch_tables: &[(String, u64)],
    fs: &files::FsSizes,
) -> Vec<CategoryUsage> {
    let all = || CATEGORIES.iter().flat_map(|c| c.sources.iter());
    let path_bytes = |p: &str| fs.paths.get(p).copied().unwrap_or(0);
    let part = |label: &str, bytes: u64| Part {
        label: label.to_string(),
        bytes,
    };
    CATEGORIES
        .iter()
        .map(|c| {
            let mut parts: Vec<Part> = Vec::new();
            for s in c.sources {
                match s {
                    Source::Tables(_) => parts.extend(
                        tables
                            .iter()
                            .filter(|(t, _)| claims(std::iter::once(s), t, false))
                            .map(|(t, b)| part(t, *b)),
                    ),
                    Source::ChTables(_) => parts.extend(
                        ch_tables
                            .iter()
                            .filter(|(t, _)| claims(std::iter::once(s), t, true))
                            .map(|(t, b)| part(t, *b)),
                    ),
                    Source::Paths(ps) => parts.extend(ps.iter().map(|p| part(p, path_bytes(p)))),
                    Source::Loose(ps) => parts.extend(
                        fs.top
                            .iter()
                            .filter(|(n, _)| ps.iter().any(|p| n.starts_with(p)))
                            .map(|(n, b)| part(n, *b)),
                    ),
                    Source::AgentContext => {
                        parts.extend(fs.context.iter().map(|(n, b)| part(n, *b)))
                    }
                    Source::OttoTemp => parts.extend(fs.temp.iter().map(|(n, b)| part(n, *b))),
                    Source::Rest(Store::Db) => parts.extend(
                        tables
                            .iter()
                            .filter(|(t, _)| !claims(all(), t, false))
                            .map(|(t, b)| part(t, *b)),
                    ),
                    Source::Rest(Store::ClickHouse) => {
                        parts.extend(
                            ch_tables
                                .iter()
                                .filter(|(t, _)| !claims(all(), t, true))
                                .map(|(t, b)| part(t, *b)),
                        );
                        let tables: u64 = ch_tables.iter().map(|(_, b)| b).sum();
                        let dir = fs
                            .top
                            .iter()
                            .find(|(n, _)| n == CH_DIR)
                            .map_or(0, |(_, b)| *b);
                        parts.push(part("server files", dir.saturating_sub(tables)));
                    }
                    Source::Rest(Store::Files) => {
                        let claimed = claimed_paths();
                        parts.extend(
                            fs.top
                                .iter()
                                .filter(|(n, _)| {
                                    n != CH_DIR && !DB_FILES.contains(&n.as_str()) && !loose(n)
                                })
                                .map(|(n, b)| {
                                    let inner: u64 = claimed
                                        .iter()
                                        .filter(|p| {
                                            **p == n
                                                || p.strip_prefix(n.as_str())
                                                    .is_some_and(|r| r.starts_with('/'))
                                        })
                                        .map(|p| path_bytes(p))
                                        .sum();
                                    part(n, b.saturating_sub(inner))
                                }),
                        );
                    }
                }
            }
            parts.retain(|p| p.bytes > 0);
            parts.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.label.cmp(&b.label)));
            let bytes = parts.iter().map(|p| p.bytes).sum();
            parts.truncate(MAX_PARTS);
            CategoryUsage {
                id: c.id,
                label: c.label,
                group: c.group,
                hint: c.hint,
                bytes,
                parts,
                cleanable: c.clean != Clean::No,
                retention_days: 0,
            }
        })
        .collect()
}

/// Setting key: `{ "<category id>": <days> }`; a missing or zero entry is off.
pub const RETENTION_SETTING: &str = "storage_retention";

pub async fn retention(ctx: &dyn StorageCtx) -> HashMap<String, u32> {
    otto_state::SettingsRepo::new(ctx.pool().clone())
        .get(RETENTION_SETTING)
        .await
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// Bounds of "older than N days".
pub const MIN_DAYS: u32 = 1;
pub const MAX_DAYS: u32 = 3650;

/// Find (and with `apply`, delete) what of `cat` is older than `days`.
pub async fn clean(
    ctx: &dyn StorageCtx,
    cat: &'static Category,
    days: u32,
    apply: bool,
) -> Result<CleanReport> {
    if !(MIN_DAYS..=MAX_DAYS).contains(&days) {
        return Err(Error::Invalid(format!(
            "older_than_days must be {MIN_DAYS}..={MAX_DAYS}"
        )));
    }
    let cutoff = Utc::now() - chrono::Duration::days(i64::from(days));
    let cut = otto_state::convert::fmt(cutoff);
    let pool = ctx.pool();
    let rows = |v: Vec<otto_state::storage::RowsGone>| -> Vec<Gone> {
        v.into_iter()
            .map(|g| Gone {
                kind: "rows",
                what: g.table,
                count: g.rows,
                bytes: g.bytes,
            })
            .collect()
    };
    let items = match cat.clean {
        Clean::No => {
            return Err(Error::Invalid(format!("{} is shown size-only", cat.label)));
        }
        Clean::Reviews => rows(
            otto_state::storage::run_steps(pool, &otto_state::storage::review_steps(), &cut, apply)
                .await?,
        ),
        Clean::Flows => {
            let ids = otto_state::storage::finished_flow_runs(pool, &cut).await?;
            let dir = ctx.data_dir().to_path_buf();
            // A run whose worktree is still on disk waits for the flows' own
            // clean-up (it removes worktrees through git).
            let (ids, folders) = blocking(move || files::flow_folders(&dir, ids)).await?;
            let bind = serde_json::to_string(&ids).map_err(|e| Error::Internal(e.to_string()))?;
            let mut items = rows(
                otto_state::storage::run_steps(
                    pool,
                    &otto_state::storage::flow_steps(),
                    &bind,
                    apply,
                )
                .await?,
            );
            let removed = if apply {
                let dir = ctx.data_dir().to_path_buf();
                blocking(move || files::remove(&dir, folders, None)).await?
            } else {
                folders
            };
            items.extend(removed);
            items
        }
        Clean::ChPartitions => ch::partitions(ctx, ch_prefixes(cat), days, apply).await?,
        Clean::OldEntries => {
            // The CI caches' owners: no deploy repository is fetched while
            // the clean-up runs, and no build stays in memory over removed files.
            let _fetches = match cat.id {
                "ci-env-git" => Some(otto_jenkins::envs::git::LOCK.write().await),
                _ => None,
            };
            let logs = cat.id == "ci-logs";
            let dir = ctx.data_dir().to_path_buf();
            let paths = paths_of(cat);
            let since = std::time::SystemTime::from(cutoff);
            blocking(move || {
                let mut found = files::old_entries(&dir, &paths, since);
                if apply {
                    found = files::remove(&dir, found, Some(since));
                    if logs {
                        otto_jenkins::joblog::cache::forget_removed();
                    }
                }
                found
            })
            .await?
        }
    };
    let compaction = if apply && items.iter().any(|g| g.kind == "rows") {
        Some(give_back(ctx).await)
    } else {
        None
    };
    Ok(CleanReport {
        category: cat.id,
        older_than_days: days,
        applied: apply,
        total_bytes: items.iter().map(|g| g.bytes).sum(),
        items,
        compaction,
    })
}

fn paths_of(cat: &Category) -> Vec<&'static str> {
    cat.sources
        .iter()
        .filter_map(|s| match s {
            Source::Paths(p) => Some(*p),
            _ => None,
        })
        .flatten()
        .copied()
        .collect()
}

fn ch_prefixes(cat: &Category) -> Vec<&'static str> {
    cat.sources
        .iter()
        .filter_map(|s| match s {
            Source::ChTables(p) => Some(*p),
            _ => None,
        })
        .flatten()
        .copied()
        .collect()
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Internal(format!("storage task: {e}")))
}

/// Give the space of deleted rows back with the existing compaction: free
/// pages now on a compacted (incremental) file, otherwise the offline
/// compaction at the next daemon start (no write stall now).
async fn give_back(ctx: &dyn StorageCtx) -> &'static str {
    let incremental = otto_state::maintenance::stats(ctx.pool())
        .await
        .is_ok_and(|s| s.auto_vacuum == 2);
    if incremental {
        if let Err(e) = otto_state::maintenance::hourly(ctx.pool()).await {
            tracing::warn!("storage: giving free pages back failed: {e}");
        }
        return "reclaimed";
    }
    let db = ctx.data_dir().join("otto.db");
    match blocking(move || otto_state::maintenance::request_compaction(&db)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) | Err(e) => tracing::warn!("storage: scheduling the compaction failed: {e}"),
    }
    "next_restart"
}

#[cfg(test)]
mod tests;
