//! The calls otto-factory makes into a run beyond [`FlowsService`]'s public
//! surface: the pull-request preview/create the `/thread-flows` route runs,
//! the start route's checkout confinement, and the run's changed files with
//! line counts (the same file set a pull request would carry).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Fixes a task's own checks, and again its review, may each ask for.
pub const TASK_FIX_ROUNDS: u32 = crate::engine::tasks::MAX_TASK_FIXES;

use otto_core::{Error, Id, Result, domain::User};

use crate::api::FlowsCtx;
use crate::engine::{FINAL_TREE, RepoCheckpoint, split_stamp, written_blobs};
use crate::plan::{Layers, Settings};
use crate::service::FlowsService;
use crate::token_opt::git;
use crate::types::*;

pub use crate::api::{Reach, refused_folder};
pub use crate::factory_work::{
    MAX_ASSET_BYTES, TaskChanges, asset_type, file_bytes, working, working_bytes, working_patch,
};
pub use crate::plan::step_roles;
pub use crate::service::{INTERRUPTED, RepoCandidate, StartBy};

/// What `POST /thread-flows/{run}/pull-request` with `dry_run` returns.
pub async fn pull_request_preview(
    ctx: &dyn FlowsCtx,
    user: &User,
    run: &str,
    req: &FlowPullRequestReq,
) -> Result<FlowPullRequestPreview> {
    crate::pull_request::preview(ctx, user, run, req).await
}

pub use crate::pull_request::RepoPullRequest;

/// The repositories `run` changed, and whether `user` can open a pull
/// request of each. Empty: the folder is not in Git, or nothing changed.
pub async fn pull_requests(
    ctx: &dyn FlowsCtx,
    user: &User,
    run: &str,
) -> Result<Vec<RepoPullRequest>> {
    crate::pull_request::repositories(ctx, user, run).await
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

/// Refuse an account `owner` may not run under, in a run's settings …
pub async fn check_accounts(
    service: &FlowsService,
    owner: &Id,
    config: &FlowPresetConfig,
) -> Result<()> {
    crate::plan::check_accounts(service, owner, &mut config.clone()).await
}

/// … or in one role's pick.
pub async fn check_account(
    service: &FlowsService,
    owner: &Id,
    role: &FlowRoleAssignment,
) -> Result<()> {
    service.executor.check_account(owner, role).await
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

/// The lighter model a start gives an empty collector, when there is one.
pub async fn light_collector(
    service: &FlowsService,
    wid: &Id,
    roles: &FlowRoles,
) -> Option<FlowRoleAssignment> {
    crate::plan::collector(service, wid, &roles.planner).await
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

/// What an answer the engine offers does, for the person choosing.
pub fn option_effect(option: &str) -> Option<&'static str> {
    use crate::engine::{review, tasks};
    Some(match option {
        review::FIX_MORE => "Runs one more round of fixes and reviews it again",
        review::ACCEPT => {
            "Nobody fixes it; it is listed under known issues in the result and the pull request"
        }
        tasks::ALLOW_FILES => {
            "Adds the file to the task; its change is reviewed and checked like the rest"
        }
        tasks::RETRY_WITHOUT => {
            "Throws this attempt away and builds the task again inside its own files"
        }
        _ => return None,
    })
}

/// Whether the plan of a run with `config` may name more repositories.
pub fn picks_repos(config: &FlowPresetConfig) -> bool {
    crate::engine::repos::picks(config)
}

/// `command` as run in the repository checked out in `folder` itself.
pub fn out_of_folder<'a>(folder: &str, command: &'a str) -> &'a str {
    let rest = (command.strip_prefix("cd "))
        .and_then(|c| c.strip_prefix(folder))
        .and_then(|c| c.trim_start().strip_prefix("&&"));
    rest.map_or(command, str::trim_start)
}

/// Where the runs' own worktrees are.
pub fn worktrees_dir(service: &FlowsService) -> &Path {
    &service.worktrees
}

/// How long a run is expected to work; `None` when a budget says how long it
/// may.
pub fn expected_secs(config: &FlowPresetConfig) -> Option<u64> {
    config.expected_secs()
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

/// The run's changes, from its starting trees. A run on its own branch:
/// everything on that branch, to the end tree it recorded, or to the branch
/// itself when it has none (it still works, failed or was stopped). A run in
/// the person's checkout: the files its integrations wrote, to its end tree
/// or, while it works, the checkout. With a folder per repository every path
/// starts with it.
#[derive(Debug, Clone)]
pub struct RunChanges {
    /// Where Git runs (in the first repository of several).
    pub root: PathBuf,
    pub(crate) parts: Vec<Part>,
    pub files: Vec<ChangedFile>,
    /// Every repository of the run, also one without a finished change.
    pub repos: Vec<RunRepo>,
}

/// One repository of a run, and what is finished in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRepo {
    /// Its folder in the flow folder; empty when the flow folder is inside it.
    pub rel: String,
    pub files: usize,
    pub additions: u64,
    pub deletions: u64,
}

impl RunRepo {
    fn of(rel: &str, files: &[ChangedFile]) -> Self {
        Self {
            rel: rel.into(),
            files: files.len(),
            additions: files.iter().map(|f| f.additions).sum(),
            deletions: files.iter().map(|f| f.deletions).sum(),
        }
    }
}

/// One repository of a [`RunChanges`].
#[derive(Debug, Clone)]
pub(crate) struct Part {
    /// Its folder in the flow folder; empty when the flow folder is inside it.
    pub(crate) rel: String,
    /// Where Git runs. For an own branch the person's checkout, whose files
    /// are not the run's: its own worktree goes away when it settles.
    pub(crate) root: PathBuf,
    pub(crate) base: String,
    pub(crate) end: Option<String>,
}

impl Part {
    /// `path` (of the run) in this repository.
    pub(crate) fn own<'a>(&self, path: &'a str) -> Option<&'a str> {
        if self.rel.is_empty() {
            return Some(path);
        }
        path.strip_prefix(self.rel.as_str())?.strip_prefix('/')
    }

    /// `path` of this repository in the run.
    pub(crate) fn shown(&self, path: &str) -> String {
        match self.rel.as_str() {
            "" => path.to_string(),
            rel => format!("{rel}/{path}"),
        }
    }
}

/// `None` when the run has not looked at its repository yet; an error says
/// why its files cannot be listed.
pub async fn changes(service: &FlowsService, run: &str) -> Result<Option<RunChanges>> {
    let store = &service.store;
    let repo: RepoCheckpoint = match store.checkpoint(run, "repo").await? {
        Some(value) => serde_json::from_value(value)?,
        None => return Ok(None),
    };
    if repo.repos.is_empty() {
        return Err(Error::Conflict(
            "the folder is not in Git, so there is nothing to compare its files with".into(),
        ));
    }
    let mut recorded = match store.checkpoint(run, FINAL_TREE).await? {
        Some(value) => split_stamp(&serde_json::from_value::<String>(value)?),
        None => BTreeMap::new(),
    };
    let (mut parts, mut files, mut repos) = (Vec::new(), Vec::new(), Vec::new());
    for (rel, state) in &repo.repos {
        let (Some(branch), Some(checkout)) = (&state.branch, &state.checkout) else {
            continue;
        };
        let root = [checkout, &state.root]
            .into_iter()
            .map(PathBuf::from)
            .find(|dir| dir.join(".git").exists())
            .ok_or_else(|| Error::Conflict(format!("the repository {checkout} is not there")))?;
        let end = end_of(&root, recorded.remove(rel), branch).await?;
        let part = Part {
            rel: rel.clone(),
            root,
            base: state.baseline.clone(),
            end: Some(end),
        };
        let changed = numstat(&part.root, &part.base, part.end.as_deref(), &[]).await?;
        repos.push(RunRepo::of(rel, &changed));
        files.extend(changed.into_iter().map(|f| ChangedFile {
            path: part.shown(&f.path),
            ..f
        }));
        parts.push(part);
    }
    if let Some(first) = parts.first() {
        return Ok(Some(RunChanges {
            root: first.root.clone(),
            parts,
            files,
            repos,
        }));
    }
    let Some(state) = repo.one() else {
        return Err(Error::Conflict(
            "this run works in several repositories; compare each one's branch in Git".into(),
        ));
    };
    let recorded = recorded.remove("");
    let base = state.baseline.clone();
    let written: BTreeMap<String, String> = match store.checkpoint(run, &written_blobs("")).await? {
        Some(value) => serde_json::from_value(value)?,
        None => BTreeMap::new(),
    };
    let root = PathBuf::from(&state.root);
    let paths: Vec<String> = written.into_keys().collect();
    let files = match paths.is_empty() {
        true => Vec::new(),
        false => numstat(&root, &base, recorded.as_deref(), &paths).await?,
    };
    let part = Part {
        rel: String::new(),
        root: root.clone(),
        base,
        end: recorded,
    };
    Ok(Some(RunChanges {
        root,
        parts: vec![part],
        repos: vec![RunRepo::of("", &files)],
        files,
    }))
}

/// What an own-branch run ended on: the tree it recorded while Git still has
/// it, else its branch. Never what the person has checked out.
async fn end_of(root: &Path, recorded: Option<String>, branch: &str) -> Result<String> {
    if let Some(tree) = recorded {
        let spec = format!("{tree}^{{tree}}");
        if git(root, &["cat-file", "-e", &spec]).await.is_ok() {
            return Ok(tree);
        }
    }
    let spec = format!("refs/heads/{branch}^{{commit}}");
    let tip = git(root, &["rev-parse", "--verify", "-q", &spec])
        .await
        .map_err(|_| Error::Conflict(format!("the run's branch {branch} no longer exists")))?;
    Ok(String::from_utf8_lossy(&tip).trim().to_string())
}

/// The unified diff of one file of `changes` (it must be one of its files).
pub async fn file_patch(changes: &RunChanges, path: &str) -> Result<Option<String>> {
    if !changes.files.iter().any(|f| f.path == path) {
        return Ok(None);
    }
    let found = (changes.parts.iter()).find_map(|part| Some((part, part.own(path)?)));
    let Some((part, path)) = found else {
        return Ok(None);
    };
    let mut args = vec!["diff", "--no-color", "--no-renames", &part.base];
    args.extend(part.end.as_deref());
    args.extend(["--", path]);
    let out = git(&part.root, &args).await?;
    Ok(Some(String::from_utf8_lossy(&out).into_owned()))
}

/// Files larger than this are not read for an excerpt.
pub const MAX_EXCERPT_BYTES: u64 = 2 * 1024 * 1024;

/// The text of `paths` as the run left them; one that is not there, or too
/// large, is left out. `None` = the run works in the checkout: read it there.
pub async fn end_texts(
    changes: &RunChanges,
    paths: &[String],
) -> Result<Option<std::collections::HashMap<String, String>>> {
    let mut texts = std::collections::HashMap::new();
    for part in &changes.parts {
        let Some(end) = &part.end else {
            return Ok(None);
        };
        let own: Vec<&str> = paths.iter().filter_map(|p| part.own(p)).collect();
        if !own.is_empty() {
            texts.extend(texts_at(part, end, &own).await?);
        }
    }
    Ok(Some(texts))
}

/// The text of `paths` of one repository at tree `end`, by the run's paths.
async fn texts_at(
    part: &Part,
    end: &str,
    paths: &[&str],
) -> Result<std::collections::HashMap<String, String>> {
    let mut texts = std::collections::HashMap::new();
    let mut args = vec!["ls-tree", "-r", "-l", "-z", "--full-tree", end, "--"];
    args.extend(paths);
    let rows = git(&part.root, &args).await?;
    for row in String::from_utf8_lossy(&rows).split_terminator('\0') {
        // "<mode> <type> <blob> <size>\t<path>"
        let Some((meta, path)) = row.split_once('\t') else {
            continue;
        };
        let meta: Vec<&str> = meta.split_whitespace().collect();
        let [_, "blob", blob, size] = meta[..] else {
            continue;
        };
        if size.parse().is_ok_and(|n: u64| n <= MAX_EXCERPT_BYTES) {
            let bytes = git(&part.root, &["cat-file", "blob", blob]).await?;
            let text = String::from_utf8_lossy(&bytes).into_owned();
            texts.insert(part.shown(path), text);
        }
    }
    Ok(texts)
}

/// The files that differ from tree `base` to `end` (the working tree without
/// one), only `paths` when there are any. A rename is a deleted and an added
/// file.
async fn numstat(
    root: &Path,
    base: &str,
    end: Option<&str>,
    paths: &[String],
) -> Result<Vec<ChangedFile>> {
    let run = |mode: &'static str| {
        let mut args = vec!["diff", mode, "-z", "--no-renames", base];
        args.extend(end);
        args.push("--");
        args.extend(paths.iter().map(String::as_str));
        async move { git(root, &args).await }
    };
    let (stats, names) = (run("--numstat").await?, run("--name-status").await?);
    let mut files = listed(&stats, &names);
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

/// The files of `git diff --numstat -z` with the letters of the same diff's
/// `--name-status -z`.
pub(crate) fn listed(stats: &[u8], names: &[u8]) -> Vec<ChangedFile> {
    let stats = String::from_utf8_lossy(stats);
    let names = String::from_utf8_lossy(names);
    let mut status: BTreeMap<String, char> = BTreeMap::new();
    let mut parts = names.split_terminator('\0');
    while let (Some(letter), Some(path)) = (parts.next(), parts.next()) {
        status.insert(path.into(), letter.chars().next().unwrap_or('M'));
    }
    stats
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
        .collect()
}
