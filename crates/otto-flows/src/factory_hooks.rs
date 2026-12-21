//! The calls otto-factory makes into a run beyond [`FlowsService`]'s public
//! surface: the pull-request preview/create the `/thread-flows` route runs,
//! the start route's checkout confinement, and the run's changed files with
//! line counts (the same file set a pull request would carry).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use otto_core::{Id, Result, domain::User};

use crate::api::FlowsCtx;
use crate::engine::{FINAL_TREE, RepoCheckpoint, split_stamp, written_blobs};
use crate::service::FlowsService;
use crate::token_opt::git;
use crate::types::{FlowPullRequest, FlowPullRequestPreview, FlowPullRequestReq};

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

/// The start route's rule: `cwd`, canonical, inside workspace `wid`'s folder.
pub async fn checkout_scope(service: &FlowsService, wid: &Id, cwd: &str) -> Result<String> {
    crate::api::checkout_scope(&service.store.pool, wid, cwd).await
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
