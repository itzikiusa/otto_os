//! A finished run's pull request: the run's own changes (or a coherent
//! dependency-closed subset of completed tasks), committed on a new branch
//! cut from the checkout's HEAD in a temporary worktree. The person's
//! checkout — including any excluded tasks' work — is never committed in or
//! switched.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use otto_core::{Error, Id, Result, api::CreatePrReq, domain::User};

use crate::api::FlowsCtx;
use crate::engine::{
    FINAL_TREE, HELD_OUT_BASELINE_KEY, HELD_OUT_SUBDIR, INTEGRATION_JOURNAL, REPLAY_BASELINE_KEY,
    RepoCheckpoint, at, is_replay_check, split_stamp, validate_evidence_binding,
    verify_recording_dir_against_fingerprint, written_blobs,
};
use crate::token_opt::{apply_patch, blobs, clip, git, remove_worktree};
use crate::types::*;

#[derive(Debug, Clone)]
pub(crate) struct TaskPatchSlice {
    pub(crate) base_tree: String,
    pub(crate) end_tree: String,
    pub(crate) paths: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct SubsetValidation {
    pub(crate) selected_task_ids: Vec<Id>,
    pub(crate) excluded_task_ids: Vec<Id>,
    pub(crate) missing_dependencies: Vec<MissingTaskDependency>,
    pub(crate) error: Option<String>,
    pub(crate) slices: Vec<TaskPatchSlice>,
}

struct Plan {
    preview: FlowPullRequestPreview,
    run: ThreadFlowRun,
    rel: String,
    root: PathBuf,
    base: String,
    end: String,
    subset_slices: Option<Vec<TaskPatchSlice>>,
}

/// Validate a requested subset of completed tasks for dependency closure
/// (`depends_on` prerequisites and sequential same-file write dependencies in
/// the integration journal) and build their ordered isolated patch slices.
pub(crate) fn validate_task_subset(
    tasks: &[ThreadFlowTask],
    journal: &[TaskIntegrationRecord],
    rel: &str,
    requested: &[Id],
) -> Result<SubsetValidation> {
    let mut selected = Vec::new();
    let mut selected_set = HashSet::new();
    for tid in requested {
        let trimmed = tid.trim();
        if trimmed.is_empty() {
            continue;
        }
        if selected_set.insert(trimmed.to_string()) {
            selected.push(trimmed.to_string());
        }
    }
    if selected.is_empty() {
        return Ok(SubsetValidation {
            selected_task_ids: Vec::new(),
            excluded_task_ids: tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Done)
                .map(|t| t.id.clone())
                .collect(),
            missing_dependencies: Vec::new(),
            error: Some("select at least one completed task for the pull request".into()),
            slices: Vec::new(),
        });
    }

    let by_id: HashMap<&str, &ThreadFlowTask> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut incomplete = Vec::new();
    for tid in &selected {
        let Some(task) = by_id.get(tid.as_str()) else {
            return Err(Error::Invalid(format!("unknown task id '{tid}'")));
        };
        if task.status != TaskStatus::Done {
            incomplete.push(format!(
                "'{}' ({}) has status {:?}",
                task.title, task.id, task.status
            ));
        }
    }

    let mut missing = Vec::new();
    let mut seen_missing = HashSet::new();
    // 1. Transitive `depends_on` dependency closure check.
    for tid in &selected {
        let Some(root_task) = by_id.get(tid.as_str()) else {
            continue;
        };
        let mut stack: Vec<&str> = root_task.depends_on.iter().map(String::as_str).collect();
        let mut visited = HashSet::new();
        while let Some(dep_id) = stack.pop() {
            if !visited.insert(dep_id) {
                continue;
            }
            if !selected_set.contains(dep_id) {
                let dep_title = by_id
                    .get(dep_id)
                    .map(|t| t.title.clone())
                    .unwrap_or_else(|| dep_id.to_string());
                if seen_missing.insert((root_task.id.clone(), dep_id.to_string())) {
                    missing.push(MissingTaskDependency {
                        task_id: root_task.id.clone(),
                        task_title: root_task.title.clone(),
                        missing_dep_id: dep_id.to_string(),
                        missing_dep_title: dep_title.clone(),
                        reason: format!(
                            "task '{}' depends on '{}' ({dep_id}), which was omitted from the subset",
                            root_task.title, dep_title
                        ),
                    });
                }
            }
            if let Some(dep_task) = by_id.get(dep_id) {
                for next in &dep_task.depends_on {
                    stack.push(next.as_str());
                }
            }
        }
    }

    // 2. Write-order coherence check across landed journal slices in `rel`:
    // if a selected task modified a path previously edited by an omitted task,
    // the selected task's patch was built on top of the omitted task's edits.
    let mut landed: Vec<&TaskIntegrationRecord> = journal
        .iter()
        .filter(|r| r.repo_rel == rel && r.state == TaskIntegrationState::Landed)
        .collect();
    landed.sort_by_key(|r| r.seq);

    let mut prior_writers: HashMap<&str, Vec<&TaskIntegrationRecord>> = HashMap::new();
    let mut slices = Vec::new();
    for rec in &landed {
        if selected_set.contains(&rec.task_id) {
            for path in &rec.paths {
                if let Some(writers) = prior_writers.get(path.as_str()) {
                    for writer in writers {
                        if !selected_set.contains(&writer.task_id)
                            && seen_missing.insert((rec.task_id.clone(), writer.task_id.clone()))
                        {
                            missing.push(MissingTaskDependency {
                                task_id: rec.task_id.clone(),
                                task_title: rec.task_title.clone(),
                                missing_dep_id: writer.task_id.clone(),
                                missing_dep_title: writer.task_title.clone(),
                                reason: format!(
                                    "task '{}' modified '{path}' after omitted task '{}' ({})",
                                    rec.task_title, writer.task_title, writer.task_id
                                ),
                            });
                        }
                    }
                }
            }
            slices.push(TaskPatchSlice {
                base_tree: rec.worker_base_tree.clone(),
                end_tree: rec.worker_end_tree.clone(),
                paths: rec.paths.clone(),
            });
        }
        for path in &rec.paths {
            prior_writers.entry(path.as_str()).or_default().push(rec);
        }
    }

    let excluded_task_ids: Vec<Id> = tasks
        .iter()
        .filter(|t| t.status == TaskStatus::Done && !selected_set.contains(&t.id))
        .map(|t| t.id.clone())
        .collect();

    let error = if !incomplete.is_empty() {
        Some(format!(
            "cannot open pull request subset with incomplete task(s): {}",
            incomplete.join("; ")
        ))
    } else if !missing.is_empty() {
        let reasons: Vec<&str> = missing.iter().map(|m| m.reason.as_str()).collect();
        Some(format!(
            "incoherent task subset — missing prerequisite task(s): {}",
            reasons.join("; ")
        ))
    } else {
        None
    };

    Ok(SubsetValidation {
        selected_task_ids: selected,
        excluded_task_ids,
        missing_dependencies: missing,
        error,
        slices,
    })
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
    let rel = req.repo.clone().unwrap_or_default();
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
    let (root, base, clean_head) = (
        PathBuf::from(&state.root),
        state.baseline.clone(),
        &state.clean_head,
    );
    // Never the live checkout: it holds whatever else changed since.
    let Some(end_val) = store.checkpoint(id, FINAL_TREE).await? else {
        return Err(Error::Conflict("this run has no recorded end tree".into()));
    };
    let end_stamp: String = serde_json::from_value(end_val)?;
    let Some(end) = split_stamp(&end_stamp).remove(&rel) else {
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

    let (
        files,
        selected_task_ids,
        excluded_task_ids,
        missing_dependencies,
        subset_error,
        subset_slices,
        branch,
    ) = if let Some(requested_tasks) = req.task_ids.as_deref() {
        let journal: Vec<TaskIntegrationRecord> = store
            .checkpoint(id, INTEGRATION_JOURNAL)
            .await?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        let validation = validate_task_subset(&snap.tasks, &journal, &rel, requested_tasks)?;
        let mut subset_paths = BTreeSet::new();
        for slice in &validation.slices {
            for p in &slice.paths {
                subset_paths.insert(p.clone());
            }
        }
        let subset_files: Vec<String> = subset_paths.into_iter().collect();
        let branch = branch_name_for_subset(&snap.run, &validation.selected_task_ids);
        (
            subset_files,
            validation.selected_task_ids,
            validation.excluded_task_ids,
            validation.missing_dependencies,
            validation.error,
            Some(validation.slices),
            branch,
        )
    } else {
        let paths: Vec<String> = written.keys().cloned().collect();
        let files = changed(&root, &base, &end, &paths).await?;
        (
            files,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            None,
            branch_name(&snap.run),
        )
    };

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
    let title = given(&req.title).unwrap_or_else(|| snap.run.title.clone());
    let ahead = ahead(&root, &target).await;
    let head = String::from_utf8_lossy(&git(&root, &["rev-parse", "HEAD"]).await?)
        .trim()
        .to_string();
    // OT-06.01: Revalidate passed verification claims against the proposed PR
    // tree, current check inputs, and current on-disk kept replay/held-out
    // fingerprints so post-completion drift invalidates affected claims while
    // preserving independent proven claims.
    let mut stale_claims = Vec::new();
    let mut proven_claims = Vec::new();
    let replay_fp: Option<ReplayBaselineFingerprint> = store
        .checkpoint(id, REPLAY_BASELINE_KEY)
        .await?
        .map(serde_json::from_value)
        .transpose()?;
    let held_out_fp: Option<ReplayBaselineFingerprint> = store
        .checkpoint(id, HELD_OUT_BASELINE_KEY)
        .await?
        .map(serde_json::from_value)
        .transpose()?;
    let current_base = repo.baseline();
    let recording_dir = ctx.flows().recording(id);
    let replay_disk_check = match &replay_fp {
        Some(fp) => Some(
            verify_recording_dir_against_fingerprint(
                &recording_dir,
                "cases.jsonl",
                current_base.as_deref(),
                fp,
            )
            .await,
        ),
        None => None,
    };
    let held_out_disk_check = match &held_out_fp {
        Some(fp) => Some(
            verify_recording_dir_against_fingerprint(
                &recording_dir.join(HELD_OUT_SUBDIR),
                "held-out.jsonl",
                current_base.as_deref(),
                fp,
            )
            .await,
        ),
        None => None,
    };
    let is_changed_subset = subset_slices.is_some() && !excluded_task_ids.is_empty();
    for check in snap
        .checks
        .iter()
        .filter(|c| c.kind != CheckKind::Human && c.status == CheckStatus::Passed)
    {
        if is_changed_subset
            && !check.task_ids.is_empty()
            && !check
                .task_ids
                .iter()
                .any(|tid| selected_task_ids.contains(tid))
        {
            continue;
        }
        let expected_fp = if check.held_out {
            held_out_fp.as_ref()
        } else {
            replay_fp.as_ref()
        };
        if let Err(reason) = validate_evidence_binding(check, Some(&end_stamp), expected_fp) {
            stale_claims.push(format!("{}: {reason}", check.title));
            continue;
        }
        if is_replay_check(check) {
            let disk_res = if check.held_out {
                held_out_disk_check.as_ref()
            } else {
                replay_disk_check.as_ref()
            };
            match disk_res {
                Some(Ok(())) => proven_claims.push(check.title.clone()),
                Some(Err(why)) => {
                    stale_claims.push(format!("{}: replay baseline drifted ({why})", check.title));
                }
                None => {
                    stale_claims.push(format!(
                        "{}: locked replay baseline fingerprint is missing",
                        check.title
                    ));
                }
            }
        } else {
            proven_claims.push(check.title.clone());
        }
    }

    // OT-06.30: Determine isolated recheck commands for a changed task subset.
    let derived_recheck_commands: Vec<String> = if let Some(explicit) = req
        .recheck_command
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        vec![explicit.to_string()]
    } else if is_changed_subset {
        let mut cmds = Vec::new();
        for check in &snap.checks {
            if check.held_out
                || !matches!(check.kind, CheckKind::Command | CheckKind::Metric)
                || matches!(
                    check.status,
                    CheckStatus::NotRelevant | CheckStatus::Skipped
                )
            {
                continue;
            }
            let relevant = check.task_ids.is_empty()
                || check
                    .task_ids
                    .iter()
                    .any(|tid| selected_task_ids.contains(tid));
            if relevant
                && let Some(cmd) = check
                    .command
                    .as_deref()
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                && !cmds.iter().any(|existing: &String| existing == cmd)
            {
                cmds.push(cmd.to_string());
            }
        }
        cmds
    } else {
        Vec::new()
    };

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
        branch,
        commit_message: title.clone(),
        description: given(&req.description).unwrap_or_else(|| describe(&snap.run)),
        title,
        draft: req.draft.unwrap_or(false),
        files,
        blocked_files: blocked,
        selected_task_ids,
        excluded_task_ids,
        missing_dependencies,
        subset_error,
        stale_claims,
        proven_claims,
        derived_recheck_commands,
    };
    Ok(Plan {
        preview,
        run: snap.run,
        rel,
        root,
        base,
        end,
        subset_slices,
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
        run,
        rel,
        root,
        base,
        end,
        subset_slices,
    } = plan(ctx, user, id, req).await?;
    let refuse = |why: String| Err(Error::Conflict(why));
    if run.status != RunStatus::Completed {
        return refuse("only a finished flow can open a pull request".into());
    }
    if let Some(err) = &p.subset_error {
        return refuse(err.clone());
    }
    if !p.missing_dependencies.is_empty() {
        let reasons: Vec<&str> = p
            .missing_dependencies
            .iter()
            .map(|m| m.reason.as_str())
            .collect();
        return refuse(format!(
            "incoherent task subset — missing prerequisite task(s): {}",
            reasons.join("; ")
        ));
    }
    if subset_slices.is_some() {
        if run
            .pull_requests
            .iter()
            .any(|pr| pr.repo == rel && pr.task_ids.is_empty())
        {
            return refuse("this flow already has a full pull request".into());
        }
        let already_shipped: Vec<Id> = p
            .selected_task_ids
            .iter()
            .filter(|tid| {
                run.pull_requests
                    .iter()
                    .any(|pr| pr.repo == rel && pr.task_ids.contains(tid))
            })
            .cloned()
            .collect();
        if !already_shipped.is_empty() {
            return refuse(format!(
                "task(s) already included in an existing pull request: {}",
                already_shipped.join(", ")
            ));
        }
    } else if run.pull_requests.iter().any(|pr| pr.repo == rel) {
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
    if !p.stale_claims.is_empty() {
        return refuse(format!(
            "cannot open pull request: verification claim(s) drifted since completion and must be re-verified: {}",
            clip(&p.stale_claims.join("; "), 1000)
        ));
    }
    let is_changed_subset = subset_slices.is_some() && !p.excluded_task_ids.is_empty();
    if is_changed_subset && p.derived_recheck_commands.is_empty() {
        return refuse(
            "cannot open a changed task subset pull request without an isolated recheck_command or runnable flow check command"
                .into(),
        );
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
        if let Some(slices) = &subset_slices {
            // Apply ONLY the selected tasks' isolated patches from their
            // recorded base->end trees in integration order; excluded tasks'
            // changes stay untouched in the person's checkout.
            for slice in slices {
                if slice.paths.is_empty() || slice.base_tree == slice.end_tree {
                    continue;
                }
                let mut diff = vec![
                    "diff",
                    "--binary",
                    "--full-index",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    &slice.base_tree,
                    &slice.end_tree,
                    "--",
                ];
                diff.extend(slice.paths.iter().map(String::as_str));
                let patch = git(&root, &diff).await?;
                if !patch.is_empty() {
                    apply_patch(&path, &["--index"], patch).await?;
                }
            }
            for cmd in &p.derived_recheck_commands {
                recheck_subset_checkout(&path, cmd).await?;
            }
        } else {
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
        }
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
                created_at: Utc::now(),
                task_ids: p.selected_task_ids,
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

/// Execute `command` inside the isolated subset worktree before committing and
/// pushing the subset pull request. Fails closed with `Error::Conflict` on any
/// non-zero exit or timeout.
async fn recheck_subset_checkout(worktree: &Path, command: &str) -> Result<()> {
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c")
        .arg(command)
        .current_dir(worktree)
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(180), cmd.output())
        .await
        .map_err(|_| Error::Conflict("subset pull request recheck timed out".into()))?
        .map_err(|e| Error::Upstream(format!("running subset recheck: {e}")))?;
    if !out.status.success() {
        let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
        if !out.stderr.is_empty() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&String::from_utf8_lossy(&out.stderr));
        }
        return Err(Error::Conflict(format!(
            "subset pull request recheck failed (exit {:?}): {}",
            out.status.code(),
            clip(combined.trim(), 1_000)
        )));
    }
    Ok(())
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

/// Deterministic subset branch name: `flow/<title slug>-<run tail>-<subset hash>`.
fn branch_name_for_subset(run: &ThreadFlowRun, task_ids: &[Id]) -> String {
    use sha2::{Digest, Sha256};
    let mut sorted: Vec<&str> = task_ids.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    let hash = Sha256::digest(sorted.join(",").as_bytes());
    let tag: String = hash.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("{}-{tag}", branch_name(run))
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
