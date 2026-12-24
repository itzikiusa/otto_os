//! A finished run's pull request: the run's own changes, committed on a new
//! branch cut from the checkout's HEAD in a temporary worktree. The
//! person's checkout is never committed in or switched.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Utc;
use otto_core::{Error, Result, api::CreatePrReq, domain::User};

use crate::api::FlowsCtx;
use crate::engine::{FINAL_TREE, RepoCheckpoint, at, split_stamp, written_blobs};
use crate::token_opt::{apply_patch, blobs, clip, git, remove_worktree};
use crate::types::*;

struct Plan {
    preview: FlowPullRequestPreview,
    /// An own-branch run: `root` is where Git runs and the branch is the head.
    own: bool,
    run: ThreadFlowRun,
    rel: String,
    root: PathBuf,
    base: String,
    end: String,
}

/// What a pull request of run `id` would hold, before anything is sent.
pub(crate) async fn preview(
    ctx: &dyn FlowsCtx,
    user: &User,
    id: &str,
    req: &FlowPullRequestReq,
) -> Result<FlowPullRequestPreview> {
    Ok(plan(ctx, user, id, req).await?.preview)
}

/// A repository a run changed, and whether `user` can open its pull request.
#[derive(Debug, Clone, PartialEq)]
pub struct RepoPullRequest {
    /// Its folder in the flow folder; empty when the flow folder is inside it.
    pub repo: String,
    pub name: String,
    /// It has its pull request.
    pub opened: bool,
    /// Why it cannot get one, in plain words.
    pub reason: Option<String>,
}

/// Every repository run `id` changed, the picked one first; a run's only
/// repository always. Local reads only.
pub(crate) async fn repositories(
    ctx: &dyn FlowsCtx,
    user: &User,
    id: &str,
) -> Result<Vec<RepoPullRequest>> {
    let store = &ctx.flows().store;
    let repo: RepoCheckpoint = (store.checkpoint(id, "repo").await?)
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    let run = store.run(id).await?;
    let mut rels: Vec<String> = repo.branches().into_iter().map(|b| b.repo).collect();
    let rest = repo.repos.keys().filter(|rel| !rels.contains(rel));
    rels.extend(rest.cloned().collect::<Vec<_>>());
    let mut out = Vec::new();
    for rel in rels {
        let state = &repo.repos[&rel];
        let checkout = PathBuf::from(state.checkout.as_ref().unwrap_or(&state.root));
        let opened = run.pull_requests.iter().any(|pr| pr.repo == rel);
        let mut reason = None;
        if repo.only().is_none() && !opened {
            match (&state.branch, &state.base_sha) {
                (Some(branch), Some(base)) => {
                    let tip = format!("refs/heads/{branch}");
                    match git(&checkout, &["diff", "--name-only", base, &tip, "--"]).await {
                        Ok(files) if files.is_empty() => continue,
                        Ok(_) => {}
                        Err(_) => {
                            reason = Some(format!("The run's branch {branch} no longer exists"));
                        }
                    }
                }
                _ => {
                    let wrote = store.checkpoint(id, &written_blobs(&rel)).await?;
                    if wrote.is_none_or(|w| w.as_object().is_none_or(|w| w.is_empty())) {
                        continue;
                    }
                }
            }
        }
        if !opened && reason.is_none() {
            reason = blocker(ctx, user, &checkout).await?;
        }
        let name = (checkout.file_name())
            .map_or_else(|| rel.clone(), |name| name.to_string_lossy().into_owned());
        out.push(RepoPullRequest {
            repo: rel,
            name,
            opened,
            reason,
        });
    }
    Ok(out)
}

/// Why the repository at `checkout` cannot get a pull request; `None` when
/// it can.
async fn blocker(ctx: &dyn FlowsCtx, user: &User, checkout: &Path) -> Result<Option<String>> {
    let why = |text: &str| Ok(Some(text.to_string()));
    if git(checkout, &["remote", "get-url", "origin"])
        .await
        .is_err()
    {
        return why("The repository has no remote named origin to send a pull request to");
    }
    let (Some(host), Some(found)) = (ctx.git(), ctx.flow_repo(user, checkout).await?) else {
        return why("The repository is not registered in Otto, or you cannot edit it");
    };
    let row = host.store().get_repo(&found.id).await?;
    let Some(provider) = row.provider else {
        return why("Its remote is not on a service Otto opens pull requests on");
    };
    let accounts = host.store().list_accounts(&user.id).await?;
    if row.git_account_id.is_none() && !accounts.iter().any(|a| a.provider == provider) {
        return why("No Git account is connected for its remote; add one in Settings");
    }
    Ok(None)
}

async fn plan(ctx: &dyn FlowsCtx, user: &User, id: &str, req: &FlowPullRequestReq) -> Result<Plan> {
    let store = &ctx.flows().store;
    let snap = store.snapshot(id).await?;
    let repo: RepoCheckpoint = store
        .checkpoint(id, "repo")
        .await?
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    if repo.repos.is_empty() {
        return Err(Error::Conflict(
            "this flow did not run in a Git repository".into(),
        ));
    }
    // The repositories the run wrote to, each with what it wrote there.
    let mut wrote = BTreeMap::new();
    for rel in repo.repos.keys() {
        if let Some(written) = store.checkpoint(id, &written_blobs(rel)).await? {
            wrote.insert(
                rel.clone(),
                serde_json::from_value::<BTreeMap<String, String>>(written)?,
            );
        }
    }
    let rel = (req.repo.clone().filter(|r| !r.is_empty()))
        .or_else(|| repo.only().map(str::to_string))
        .unwrap_or_default();
    let Some(state) = repo.repos.get(&rel) else {
        let mut names = String::new();
        for (idx, key) in repo.repos.keys().enumerate() {
            if idx > 0 {
                names.push_str(", ");
            }
            names.push_str(key);
        }
        return Err(Error::Invalid(format!(
            "name the repository of this pull request, one of: {names}"
        )));
    };
    if let (Some(branch), Some(checkout)) = (&state.branch, &state.checkout) {
        return branch_plan(ctx, user, &repo, &rel, branch, checkout, snap.run, req).await;
    }
    let (root, base, clean_head) = (
        PathBuf::from(&state.root),
        state.baseline.clone(),
        &state.clean_head,
    );
    // Never the live checkout: it holds whatever else changed since.
    let Some(end) = store.checkpoint(id, FINAL_TREE).await? else {
        return Err(Error::Conflict("this run has no recorded end tree".into()));
    };
    let end: String = serde_json::from_value(end)?;
    let Some(end) = split_stamp(&end).remove(&rel) else {
        return Err(Error::Conflict("this run has no recorded end tree".into()));
    };
    // Only what the run's integrations wrote, never other edits in the checkout.
    let written: BTreeMap<String, String> = match wrote.get(&rel) {
        Some(written) => written.clone(),
        None if rel.is_empty() && snap.tasks.iter().any(|t| t.status == TaskStatus::Done) => {
            return Err(Error::Conflict(
                "this run's tasks landed before Otto recorded the files they wrote".into(),
            ));
        }
        None => BTreeMap::new(),
    };
    let paths: Vec<String> = written.keys().cloned().collect();
    let files = changed(&root, &base, &end, &paths).await?;
    // A changed file mixes the person's edits with the run's when its start
    // already differed from HEAD, or when its end is not what the run last
    // wrote there (the person edited it afterwards, or the run built on
    // their edit).
    let mut blocked = match clean_head {
        Some(head) => changed(&root, head, &base, &files).await?,
        None => Vec::new(),
    };
    let ended = blobs(&root, &end, &files).await?;
    blocked.extend(
        files
            .iter()
            .filter(|f| written.get(*f) != Some(&ended.get(*f).cloned().unwrap_or_default()))
            .cloned(),
    );
    blocked.sort();
    blocked.dedup();
    let found = ctx.flow_repo(user, &root).await?;
    let given = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let target = given(&req.target_branch)
        .or_else(|| found.as_ref().map(|r| r.default_branch.clone()))
        .unwrap_or_else(|| "main".into());
    let title = given(&req.title).unwrap_or_else(|| headline(&snap.run.title));
    let ahead = ahead(&root, &target).await;
    let head = String::from_utf8_lossy(&git(&root, &["rev-parse", "HEAD"]).await?)
        .trim()
        .to_string();
    let preview = FlowPullRequestPreview {
        repo: rel.clone(),
        repos: (wrote.iter())
            .filter(|(_, written)| !written.is_empty())
            .map(|(rel, _)| rel.clone())
            .collect(),
        repo_id: found.as_ref().map(|r| r.id.clone()),
        repository: found.map(|r| r.name),
        target_missing: ahead.is_none(),
        commits_ahead: ahead.unwrap_or_default(),
        head,
        target_branch: target,
        branch: branch_name(&snap.run),
        commit_message: title.clone(),
        description: given(&req.description).unwrap_or_else(|| describe(&snap.run)),
        title,
        draft: req.draft.unwrap_or(false),
        files,
        blocked_files: blocked,
    };
    Ok(Plan {
        preview,
        own: false,
        run: snap.run,
        rel,
        root,
        base,
        end,
    })
}

/// Open the pull request and record it on the run.
pub(crate) async fn create(
    ctx: &dyn FlowsCtx,
    user: &User,
    id: &str,
    req: &FlowPullRequestReq,
) -> Result<FlowPullRequest> {
    // One at a time per run: two presses (desktop and phone) must not share
    // the checkout below or both open a pull request (G-438).
    static OPENING: otto_core::keyed_lock::KeyedLocks<String> =
        otto_core::keyed_lock::KeyedLocks::new();
    let _one = OPENING.lock(id).await;
    let Plan {
        preview: p,
        own,
        run,
        rel,
        root,
        base,
        end,
    } = plan(ctx, user, id, req).await?;
    let refuse = |why: String| Err(Error::Conflict(why));
    if run.status != RunStatus::Completed {
        return refuse("only a finished flow can open a pull request".into());
    }
    if run.pull_requests.iter().any(|pr| pr.repo == rel) {
        return refuse(if rel.is_empty() {
            "this flow already has a pull request".into()
        } else {
            format!("this flow already has a pull request for {rel}")
        });
    }
    let Some(repo_id) = p.repo_id.clone() else {
        return refuse("the folder's repository is not registered in Otto".into());
    };
    if p.files.is_empty() {
        return refuse("the flow wrote no files".into());
    }
    if p.target_missing {
        return refuse(format!(
            "the target branch {} is neither on origin nor local",
            p.target_branch
        ));
    }
    if req.head.as_deref().is_some_and(|head| head != p.head) {
        return refuse("HEAD moved since the preview; review the pull request again".into());
    }
    if !p.blocked_files.is_empty() {
        return refuse(format!(
            "these files mix your own edits with the flow's; open the pull request by hand: {}",
            clip(&p.blocked_files.join(", "), 1000)
        ));
    }
    if own {
        // The run's branch is the pull request's head as it is: push it.
        let pr = CreatePrReq {
            title: p.title.clone(),
            description: p.description.clone(),
            source_branch: p.branch.clone(),
            target_branch: p.target_branch.clone(),
            draft: Some(p.draft),
            reviewers: None,
        };
        let pushed = format!("refs/remotes/origin/{}", p.branch);
        let replace = git(&root, &["rev-parse", "--verify", "-q", &pushed])
            .await
            .is_ok();
        let (number, url) = ctx
            .open_flow_pr(user, &repo_id, &root, &pr, replace)
            .await?;
        let row = FlowPullRequest {
            repo: rel,
            repo_id,
            number,
            url,
            branch: p.branch,
            title: p.title,
            draft: p.draft,
            created_at: Utc::now(),
        };
        ctx.flows()
            .store
            .change(id, |snap, _| {
                snap.run.pull_requests.push(row.clone());
                Ok(())
            })
            .await?;
        return Ok(row);
    }
    let path = at(&ctx.flows().worktrees.join(id).join("pull-request"), &rel);
    let checkout = path
        .to_str()
        .ok_or_else(|| Error::Internal("worktree path is not UTF-8".into()))?;
    if path.is_dir() {
        let _ = remove_worktree(&root, &path).await;
    }
    tokio::fs::create_dir_all(path.parent().unwrap_or(&path))
        .await
        .map_err(|e| Error::Internal(e.to_string()))?;
    git(
        &root,
        &[
            "worktree", "add", "-q", "-B", &p.branch, "--", checkout, &p.head,
        ],
    )
    .await?;
    let opened = async {
        let mut diff = vec![
            "diff",
            "--binary",
            "--full-index",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            &base,
            &end,
            "--",
        ];
        diff.extend(p.files.iter().map(String::as_str));
        let patch = git(&root, &diff).await?;
        apply_patch(&path, &["--index"], patch).await?;
        git(
            &path,
            &["commit", "--no-verify", "-q", "-m", &p.commit_message],
        )
        .await?;
        let pr = CreatePrReq {
            title: p.title.clone(),
            description: p.description.clone(),
            source_branch: p.branch.clone(),
            target_branch: p.target_branch.clone(),
            draft: Some(p.draft),
            reviewers: None,
        };
        // A retry after the push landed but the pull request did not.
        let pushed = format!("refs/remotes/origin/{}", p.branch);
        let replace = git(&root, &["rev-parse", "--verify", "-q", &pushed])
            .await
            .is_ok();
        ctx.open_flow_pr(user, &repo_id, &path, &pr, replace).await
    }
    .await;
    // Record the pull request before the slow cleanup: a request dropped
    // during the removal must not leave a forge PR the run never knew (G-438).
    let recorded = match opened {
        Ok((number, url)) => {
            let row = FlowPullRequest {
                repo: rel,
                repo_id,
                number,
                url,
                branch: p.branch,
                title: p.title,
                draft: p.draft,
                created_at: Utc::now(),
            };
            ctx.flows()
                .store
                .change(id, |snap, _| {
                    snap.run.pull_requests.push(row.clone());
                    Ok(())
                })
                .await
                .map(|_| row)
        }
        Err(error) => Err(error),
    };
    // The branch stays; only the temporary checkout goes.
    if let Err(error) = remove_worktree(&root, &path).await {
        tracing::warn!(%error, "removing the pull-request worktree");
    }
    recorded
}

/// Files that differ between trees `a` and `b` within `paths`.
async fn changed(root: &Path, a: &str, b: &str, paths: &[String]) -> Result<Vec<String>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["diff", "--name-only", "-z", "--no-renames", a, b, "--"];
    args.extend(paths.iter().map(String::as_str));
    let out = git(root, &args).await?;
    Ok(String::from_utf8_lossy(&out)
        .split_terminator('\0')
        .map(str::to_string)
        .collect())
}

/// HEAD's commits the target branch lacks (they become part of the PR);
/// `None` when the target is neither on origin nor local.
async fn ahead(root: &Path, target: &str) -> Option<Vec<String>> {
    for base in [
        format!("refs/remotes/origin/{target}"),
        format!("refs/heads/{target}"),
    ] {
        let range = format!("{base}..HEAD");
        if let Ok(out) = git(root, &["log", "--format=%h %s", "-n", "50", &range, "--"]).await {
            return Some(
                String::from_utf8_lossy(&out)
                    .lines()
                    .map(str::to_string)
                    .collect(),
            );
        }
    }
    None
}

/// A run's title as a pull request's: a request is a sentence, a title has no
/// full stop.
fn headline(title: &str) -> String {
    let t = title.trim_end();
    match t.strip_suffix('.') {
        Some(cut) if !cut.ends_with('.') => cut.to_string(),
        _ => t.to_string(),
    }
}

/// `flow/<title slug>-<run id tail>`.
fn branch_name(run: &ThreadFlowRun) -> String {
    let mut slug = String::new();
    for c in run.title.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let tail = &run.id[run.id.ceil_char_boundary(run.id.len().saturating_sub(6))..];
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() { "run" } else { slug };
    format!("flow/{slug}-{}", tail.to_lowercase())
}

/// The PR description drafted from the run: its goal and its final report.
fn describe(run: &ThreadFlowRun) -> String {
    let goal = run.goal.as_deref().unwrap_or(&run.prompt);
    let report = run.summary_markdown.as_deref().unwrap_or_default();
    format!(
        "{}\n\n{}",
        clip(goal.trim(), 2_000),
        clip(report.trim(), 12_000)
    )
    .trim()
    .to_string()
}

/// The pull request of an own-branch run's repository `rel`: its branch as
/// it is (head = the branch's tip), the files the branch changed since its
/// base. Works after the run ended and its worktree went away.
#[allow(clippy::too_many_arguments)]
async fn branch_plan(
    ctx: &dyn FlowsCtx,
    user: &User,
    repo: &RepoCheckpoint,
    rel: &str,
    branch: &str,
    checkout: &str,
    run: ThreadFlowRun,
    req: &FlowPullRequestReq,
) -> Result<Plan> {
    // The repository's own checkout: the run's worktree goes away when the
    // run settles, maybe while this request pushes.
    let root = PathBuf::from(checkout);
    let state = &repo.repos[rel];
    let base = state.base_sha.clone().unwrap_or_default();
    let tip = git(
        &root,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}^{{commit}}"),
        ],
    )
    .await
    .map_err(|_| Error::Conflict(format!("the flow's branch {branch} no longer exists")))?;
    let head = String::from_utf8_lossy(&tip).trim().to_string();
    let files = git(
        &root,
        &[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            &base,
            &head,
            "--",
        ],
    )
    .await?;
    let files: Vec<String> = String::from_utf8_lossy(&files)
        .split_terminator('\0')
        .map(str::to_string)
        .collect();
    let found = ctx.flow_repo(user, Path::new(checkout)).await?;
    let given = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let target = given(&req.target_branch)
        .or_else(|| found.as_ref().map(|r| r.default_branch.clone()))
        .unwrap_or_else(|| "main".into());
    let title = given(&req.title).unwrap_or_else(|| headline(&run.title));
    let ahead = ahead_of(&root, &target, &head).await;
    let preview = FlowPullRequestPreview {
        repo: rel.to_string(),
        repos: repo.branches().into_iter().map(|b| b.repo).collect(),
        repo_id: found.as_ref().map(|r| r.id.clone()),
        repository: found.map(|r| r.name),
        target_missing: ahead.is_none(),
        commits_ahead: ahead.unwrap_or_default(),
        head,
        target_branch: target,
        branch: branch.to_string(),
        commit_message: title.clone(),
        description: given(&req.description).unwrap_or_else(|| describe(&run)),
        title,
        draft: req.draft.unwrap_or(false),
        files,
        blocked_files: Vec::new(),
    };
    Ok(Plan {
        preview,
        own: true,
        run,
        rel: rel.to_string(),
        root,
        base,
        end: String::new(),
    })
}

/// `tip`'s commits the target branch lacks; `None` when the target is
/// neither on origin nor local.
async fn ahead_of(root: &Path, target: &str, tip: &str) -> Option<Vec<String>> {
    for base in [
        format!("refs/remotes/origin/{target}"),
        format!("refs/heads/{target}"),
    ] {
        let range = format!("{base}..{tip}");
        if let Ok(out) = git(root, &["log", "--format=%h %s", "-n", "50", &range, "--"]).await {
            return Some(
                String::from_utf8_lossy(&out)
                    .lines()
                    .map(str::to_string)
                    .collect(),
            );
        }
    }
    None
}

#[cfg(test)]
mod headline_tests {
    use super::headline;

    #[test]
    fn a_title_loses_its_full_stop_and_nothing_else() {
        assert_eq!(headline("Add a --json flag. "), "Add a --json flag");
        assert_eq!(headline("Wait for it..."), "Wait for it...");
        assert_eq!(headline("Is it done?"), "Is it done?");
    }
}
