//! The calls otto-factory makes into a run beyond [`FlowsService`]'s public
//! surface: the pull-request preview/create the `/thread-flows` route runs,
//! the start route's checkout confinement, and the run's changed files with
//! line counts (the same file set a pull request would carry).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use otto_core::{Id, Result, domain::User};

use crate::api::FlowsCtx;
use crate::engine::{FINAL_TREE, RepoCheckpoint, split_stamp, written_blobs};
use crate::plan::{Layers, Settings};
use crate::service::FlowsService;
use crate::token_opt::git;
use crate::types::*;

pub use crate::api::{Reach, refused_folder};
pub use crate::plan::step_roles;
pub use crate::service::{INTERRUPTED, StartBy};

/// What `POST /thread-flows/{run}/pull-request` with `dry_run` returns.
pub async fn pull_request_preview(
    ctx: &dyn FlowsCtx,
    user: &User,
    run: &str,
    req: &FlowPullRequestReq,
) -> Result<FlowPullRequestPreview> {
    crate::pull_request::preview(ctx, user, run, req).await
}

/// Open the run's pull request (the route without `dry_run`).
pub async fn open_pull_request(
    ctx: &dyn FlowsCtx,
    user: &User,
    run: &str,
    req: &FlowPullRequestReq,
) -> Result<FlowPullRequest> {
    crate::pull_request::create(ctx, user, run, req).await
}

/// The start route's rule: `cwd`, canonical, inside workspace `wid`'s folder
/// or what `reach` adds to it.
pub async fn checkout_scope(
    service: &FlowsService,
    wid: &Id,
    cwd: &str,
    reach: &Reach<'_>,
) -> Result<String> {
    crate::api::checkout_scope(&service.store.pool, wid, cwd, reach).await
}

/// The resume route's rule for `run` (its folder is still where it started).
pub async fn resume_scope(service: &FlowsService, run: &ThreadFlowRun) -> Result<()> {
    crate::api::resume_scope(service, run).await
}

/// What a run's branch would start from for base branch `name` in `cwd`'s
/// repository: the name itself, or `origin`'s when only that has it. `None`
/// when the repository knows no such branch (nor tag or commit).
pub async fn base_of(cwd: &str, name: &str) -> Option<String> {
    for base in [name.to_string(), format!("refs/remotes/origin/{name}")] {
        let found = crate::branch::resolve_base(Path::new(cwd), Some(&base)).await;
        if found.is_ok() {
            return Some(base);
        }
    }
    None
}

/// The flow `id` (or its shortcut) as workspace `wid` sees it.
pub async fn flow(service: &FlowsService, wid: &Id, id: &str) -> Result<FlowPreset> {
    service.seed_presets().await?;
    crate::presets::resolve(&service.store, Some(wid), id).await
}

/// The flow and the settings a start with `layers` would run, through the
/// start's own resolution (models not looked up yet: see [`team`]).
pub async fn plan(
    service: &FlowsService,
    wid: &Id,
    flow: &str,
    layers: &Layers,
    by: &StartBy,
) -> Result<(FlowPreset, FlowPresetConfig)> {
    service.seed_presets().await?;
    let settings = Settings::Layers(Box::new(layers.clone()));
    let reach = Reach {
        registered: by.human,
        picked: by.picked.as_deref(),
    };
    crate::plan::resolve(service, wid, flow, settings, by.person, &reach).await
}

/// A partial flow configuration checked by itself, over an ordinary flow: a
/// setting saved for later must name real keys and valid values.
pub fn check_settings(patch: &serde_json::Value) -> Result<()> {
    let base = (crate::presets::builtins().into_iter())
        .find(|p| p.id == "feature-implementation")
        .map(|p| p.config)
        .unwrap_or_default();
    let layers = Layers {
        item: patch.clone(),
        ..Layers::default()
    };
    crate::plan::fold(&base, &layers).map(|_| ())
}

/// The start's own refusals that need no run: its size, and a Moonshot over
/// several repositories.
pub async fn check_start(
    service: &FlowsService,
    req: &StartThreadFlowReq,
    config: &FlowPresetConfig,
) -> Result<()> {
    crate::service::start_size(req)?;
    crate::plan::measurable(service, Path::new(&req.cwd), config).await
}

/// A start's attachments checked and decoded: `(name, mime, bytes)`.
pub async fn decode_attachments(
    items: Vec<otto_core::agent_runtime::PromptImage>,
) -> Result<Vec<(Option<String>, String, Vec<u8>)>> {
    crate::service::decode_attachments(items).await
}

/// One role of a run as a start would fill it.
#[derive(Debug, Clone)]
pub struct Pick {
    pub assignment: FlowRoleAssignment,
    /// How people read the provider and the model.
    pub provider_name: String,
    pub model_label: Option<String>,
    /// Why a start would refuse this pick.
    pub problem: Option<String>,
}

/// `role` looked up as a start does (provider and model filled in).
pub async fn pick(service: &FlowsService, wid: &Id, role: &FlowRoleAssignment) -> Pick {
    let (assignment, problem) = match service.executor.resolve(wid, role).await {
        Ok(assignment) => (assignment, None),
        Err(error) => (role.clone(), Some(error.public_message())),
    };
    let (provider_name, model_label) = service.executor.describe(&assignment).await;
    Pick {
        assignment,
        provider_name,
        model_label,
        problem,
    }
}

/// What a folder is to a run.
#[derive(Debug, Clone, Default)]
pub struct FolderFacts {
    /// The Git work tree that holds it.
    pub root: Option<String>,
    /// Outside Git: the repositories in it, relative to it.
    pub nested: Vec<String>,
}

pub async fn folder_facts(service: &FlowsService, cwd: &str) -> Result<FolderFacts> {
    let cwd = Path::new(cwd);
    let root = crate::token_opt::git_root(cwd).await?;
    let nested = match root {
        Some(_) => Vec::new(),
        None => crate::token_opt::nested_roots(cwd, &service.worktrees).await?,
    };
    Ok(FolderFacts { root, nested })
}

/// The engine's limits right now; `None` where there is none or it is not
/// known.
#[derive(Debug, Clone, Default)]
pub struct EngineLimits {
    /// Agents at work in the workspace's runs.
    pub open_agents: Option<u64>,
    /// Agents one run may keep open in its thread.
    pub max_linked_open: Option<u64>,
    /// Heavy builds and tests at once, across every run.
    pub heavy_slots: u64,
    pub free_disk_gb: Option<f64>,
    pub ram_percent: Option<f64>,
}

/// Agents one run may keep open in its thread; `None` = no limit.
pub async fn linked_limit(service: &FlowsService) -> Option<usize> {
    Some(service.executor.linked_capacity().await.max(1)).filter(|n| *n != usize::MAX)
}

pub async fn limits_now(service: &FlowsService, wid: &Id, root: &str) -> EngineLimits {
    let floor = FlowPresetConfig::default();
    let sample = crate::watchdog::sample(root, &service.worktrees, &floor)
        .await
        .ok();
    EngineLimits {
        open_agents: (service.store.open_agents(wid).await.ok()).map(|n| n.max(0) as u64),
        max_linked_open: linked_limit(service).await.map(|n| n as u64),
        heavy_slots: 1,
        free_disk_gb: sample.as_ref().map(|s| s.free_disk_gb),
        ram_percent: sample.as_ref().map(|s| s.ram_used_pct),
    }
}

/// The workspace's runs with no Factory item, newest first.
pub async fn runs_without_item(
    service: &FlowsService,
    wid: &Id,
    limit: u32,
) -> Result<Vec<ThreadFlowRun>> {
    service.initialize().await?;
    service.store.runs_without_item(wid, limit).await
}

/// Where Factory keeps a waiting item's attachments: never in the database,
/// and under the evidence folder, which a confined agent cannot write to.
pub fn attachments_dir(service: &FlowsService) -> PathBuf {
    service.evidence.join(crate::service::WAITING_ITEMS)
}

/// The run's time and token budgets as the engine applies them (`None` =
/// none).
pub fn budgets(config: &FlowPresetConfig) -> (Option<u64>, Option<u64>) {
    let some = |n: u64| (n > 0).then_some(n);
    (
        some(config.run_budget_secs()),
        some(config.run_budget_tokens()),
    )
}

/// The flows workspace `wid` can run, by id.
pub async fn flow_names(
    service: &FlowsService,
    wid: &Id,
) -> Result<std::collections::HashMap<Id, String>> {
    service.seed_presets().await?;
    let flows = crate::presets::list(&service.store, Some(wid)).await?;
    Ok(flows.into_iter().map(|p| (p.id, p.name)).collect())
}

/// One file the run changed: `status` is `A`, `M`, `D` (git's letters).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
    pub status: char,
}

/// The run's changes in its (single) repository: the files its integrations
/// wrote, compared from the run's starting tree to its recorded end tree, or
/// to the working tree while it has none yet.
#[derive(Debug, Clone)]
pub struct RunChanges {
    pub root: PathBuf,
    pub base: String,
    end: Option<String>,
    pub files: Vec<ChangedFile>,
}

/// `None` when the run has no Git repository recorded (yet) or spans several.
pub async fn changes(service: &FlowsService, run: &str) -> Result<Option<RunChanges>> {
    let store = &service.store;
    let repo: RepoCheckpoint = match store.checkpoint(run, "repo").await? {
        Some(value) => serde_json::from_value(value)?,
        None => return Ok(None),
    };
    let Some(state) = repo.repos.get("").filter(|_| repo.repos.len() == 1) else {
        return Ok(None);
    };
    let written: BTreeMap<String, String> = match store.checkpoint(run, &written_blobs("")).await? {
        Some(value) => serde_json::from_value(value)?,
        None => BTreeMap::new(),
    };
    let end = match store.checkpoint(run, FINAL_TREE).await? {
        Some(value) => split_stamp(&serde_json::from_value::<String>(value)?).remove(""),
        None => None,
    };
    let root = PathBuf::from(&state.root);
    let paths: Vec<String> = written.into_keys().collect();
    let files = numstat(&root, &state.baseline, end.as_deref(), &paths).await?;
    Ok(Some(RunChanges {
        root,
        base: state.baseline.clone(),
        end,
        files,
    }))
}

/// The unified diff of one file of `changes` (it must be one of its files).
pub async fn file_patch(changes: &RunChanges, path: &str) -> Result<Option<String>> {
    if !changes.files.iter().any(|f| f.path == path) {
        return Ok(None);
    }
    let mut args = vec!["diff", "--no-color", "--no-renames", &changes.base];
    args.extend(changes.end.as_deref());
    args.extend(["--", path]);
    let out = git(&changes.root, &args).await?;
    Ok(Some(String::from_utf8_lossy(&out).into_owned()))
}

async fn numstat(
    root: &Path,
    base: &str,
    end: Option<&str>,
    paths: &[String],
) -> Result<Vec<ChangedFile>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let run = |mode: &'static str| {
        let mut args = vec!["diff", mode, "-z", "--no-renames", base];
        args.extend(end);
        args.push("--");
        args.extend(paths.iter().map(String::as_str));
        async move { git(root, &args).await }
    };
    let stats = String::from_utf8_lossy(&run("--numstat").await?).into_owned();
    let names = String::from_utf8_lossy(&run("--name-status").await?).into_owned();
    let mut status: BTreeMap<String, char> = BTreeMap::new();
    let mut parts = names.split_terminator('\0');
    while let (Some(letter), Some(path)) = (parts.next(), parts.next()) {
        status.insert(path.into(), letter.chars().next().unwrap_or('M'));
    }
    let mut files: Vec<ChangedFile> = stats
        .split_terminator('\0')
        .filter_map(|line| {
            let mut cols = line.splitn(3, '\t');
            let (add, del, path) = (cols.next()?, cols.next()?, cols.next()?);
            Some(ChangedFile {
                additions: add.parse().unwrap_or(0),
                deletions: del.parse().unwrap_or(0),
                status: status.get(path).copied().unwrap_or('M'),
                path: path.into(),
            })
        })
        .collect();
    // Against the working tree, a file the run created is still untracked
    // and git leaves it out: count its lines.
    if end.is_none() {
        for path in paths {
            if files.iter().any(|f| &f.path == path) {
                continue;
            }
            let Ok(text) = tokio::fs::read_to_string(root.join(path)).await else {
                continue;
            };
            let tracked = git(root, &["ls-files", "--error-unmatch", "--", path]).await;
            if tracked.is_err() {
                files.push(ChangedFile {
                    path: path.clone(),
                    additions: text.lines().count() as u64,
                    deletions: 0,
                    status: 'A',
                });
            }
        }
    }
    Ok(files)
}
