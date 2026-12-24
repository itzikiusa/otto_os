//! Reading an item: its list row, its full detail (the run mapped, the
//! finding excerpts read, the changes counted), its diff and the pull
//! request preview and creation.

use std::collections::HashMap;
use std::path::Path;

use chrono::Utc;
use otto_core::{Error, Id, Result, domain::User};
use otto_flows::factory_hooks::{self as hooks, ChangedFile, RunChanges, TaskChanges};
use otto_flows::types::{
    FlowPresetConfig, FlowPullRequestReq, FlowRunSnapshot, RunStatus, ThreadFlowRun,
};

use crate::mapping;
use crate::queue::QueueView;
use crate::service::Factory;
use crate::store::ItemRow;
use crate::types::*;

fn file_status(c: char) -> &'static str {
    match c {
        'A' => "added",
        'D' => "deleted",
        'R' => "renamed",
        _ => "modified",
    }
}

fn file_changes(
    changes: Option<&RunChanges>,
    snap: Option<&FlowRunSnapshot>,
) -> Vec<FactoryFileChange> {
    let Some(changes) = changes else {
        return Vec::new();
    };
    (changes.files.iter())
        .map(|f| {
            let task = snap.and_then(|s| {
                (s.tasks.iter())
                    .find(|t| t.owned_files.iter().any(|o| o == &f.path))
                    .map(|t| t.id.clone())
            });
            file_change(f, task)
        })
        .collect()
}

fn file_change(f: &ChangedFile, task_id: Option<Id>) -> FactoryFileChange {
    FactoryFileChange {
        path: f.path.clone(),
        additions: f.additions,
        deletions: f.deletions,
        status: file_status(f.status).into(),
        task_id,
    }
}

/// The run's repositories; the only one has the item's repository name.
fn repo_changes(changes: Option<&RunChanges>, item: &ItemRow) -> Vec<FactoryRepoChanges> {
    (changes.iter().flat_map(|c| &c.repos))
        .map(|r| FactoryRepoChanges {
            repo: r.rel.clone(),
            name: match r.rel.as_str() {
                "" => item.repo_name.clone().unwrap_or_default(),
                rel => rel.to_string(),
            },
            files: r.files,
            additions: r.additions,
            deletions: r.deletions,
        })
        .collect()
}

fn task_changes(work: &TaskChanges) -> FactoryTaskChanges {
    FactoryTaskChanges {
        task_id: work.task_id.clone(),
        title: work.title.clone(),
        repo: work.repo().to_string(),
        files: (work.files.iter())
            .map(|f| file_change(f, Some(work.task_id.clone())))
            .collect(),
        more: work.more,
    }
}

/// A preview of a pull request that cannot be opened, and why.
fn no_pr(item: &ItemRow, body: String, reason: String) -> FactoryPrPreview {
    let repository = item.repo_name.clone().unwrap_or_default();
    FactoryPrPreview {
        visibility: format!("Everyone with access to {repository}"),
        repository,
        base: item.base_branch.clone().unwrap_or_default(),
        head: String::new(),
        head_guard: String::new(),
        title: item.title.clone(),
        body,
        files: Vec::new(),
        blocked_files: Vec::new(),
        can_open: false,
        reason: Some(reason),
    }
}

/// The name of the flow the item ran, or would run now.
fn flow_name(item: &ItemRow, view: &QueueView) -> Option<String> {
    if let Some(ran) = &item.extras.ran {
        return Some(ran.name.clone());
    }
    let otto = crate::config::preset_for(item.kind);
    if item.flow_run_id.is_some() {
        // From before an item could pick its flow.
        return view.flow_names.get(otto).cloned();
    }
    if let Some(id) = &item.flow_id {
        return view.flow_names.get(id).cloned();
    }
    crate::config::flow_for(&view.settings, item.kind)
        .and_then(|id| view.flow_names.get(id))
        .or_else(|| view.flow_names.get(otto))
        .cloned()
}

/// A permission gate's text for a reader who may not open the thread.
const HIDDEN_REQUEST: &str =
    "What it is about is shown to the person the run works for and to workspace admins.";

impl Factory {
    /// The list row; `view` is its workspace's queue.
    pub(crate) fn summary(&self, item: &ItemRow, view: &QueueView) -> FactoryItemSummary {
        let c = &item.cached;
        let position = view.positions.get(&item.id).copied();
        let queue_reason = position.map(|p| view.reason(p));
        let end = c.derived.finished_at.unwrap_or_else(Utc::now);
        FactoryItemSummary {
            id: item.id.clone(),
            key: item.key(),
            workspace_id: item.workspace_id.clone(),
            title: item.title.clone(),
            kind: item.kind,
            source: item.source.clone(),
            repo_id: item.repo_id.clone(),
            repo_name: item.repo_name.clone(),
            stage: c.derived.stage,
            state: item.state,
            now: match (&queue_reason, &item.starting_run_id) {
                (Some(reason), _) => reason.clone(),
                (None, Some(_)) => "Starting".into(),
                (None, None) => c.derived.now.clone(),
            },
            waiting_on: c.derived.waiting_on.clone(),
            open_gates: c.open_gates,
            stages: c.derived.stages.clone(),
            created_by: item.created_by.clone(),
            created_at: item.created_at,
            updated_at: item.updated_at,
            finished_at: c.derived.finished_at,
            elapsed_secs: (end - item.created_at).num_seconds().max(0) as u64,
            active_secs: c.derived.active_secs,
            cost: c.cost.clone(),
            pr: c.pr.clone(),
            rev: item.rev,
            flow_name: flow_name(item, view),
            position,
            queue_reason,
            held: item.held(),
            paused_by: c.derived.paused_by,
            can_continue: item.flow_run_id.is_some() && matches!(item.state, FactoryState::Failed)
                || c.derived.paused_by.is_some(),
            can_start_over: matches!(item.state, FactoryState::Stopped | FactoryState::Failed)
                && item.starting_run_id.is_none(),
        }
    }

    /// The flow and the settings of the run once there is one, else what
    /// would run now.
    async fn setup_of(
        &self,
        item: &ItemRow,
        run: Option<&ThreadFlowRun>,
        view: &QueueView,
    ) -> (Option<FlowRef>, Option<FlowPresetConfig>) {
        let missing = |id: &str, name: &str| FlowRef {
            id: id.into(),
            name: name.into(),
            icon: "workflow".into(),
            builtin: false,
            missing: true,
        };
        if let Some(run) = run {
            let flow = match hooks::flow(self.flows(), &item.workspace_id, &run.preset_id).await {
                Ok(flow) => crate::plan::flow_ref(&flow),
                Err(_) => (item.extras.ran.clone())
                    .map(|flow| FlowRef {
                        missing: true,
                        ..flow
                    })
                    .unwrap_or_else(|| missing(&run.preset_id, &run.preset_name)),
            };
            return (Some(flow), Some(run.config.clone()));
        }
        let choices = crate::plan::choices_of(item);
        let who = item.starts_for();
        let (wid, picked) = (&item.workspace_id, item.picked());
        match self
            .effective(wid, &view.settings, &choices, &who, picked)
            .await
        {
            Ok((flow, config, _)) => (Some(crate::plan::flow_ref(&flow)), Some(config)),
            Err(error) => {
                tracing::debug!(item = %item.id, %error, "resolving a Factory item's settings");
                let flow = match self.flow_of(wid, &view.settings, &choices).await {
                    Ok((flow, _)) => crate::plan::flow_ref(&flow),
                    Err(_) => missing(item.flow_id.as_deref().unwrap_or_default(), "Deleted flow"),
                };
                (Some(flow), None)
            }
        }
    }

    /// What the item's run changed; the error says why that is not known.
    async fn changes(&self, item: &ItemRow) -> std::result::Result<Option<RunChanges>, String> {
        let Some(run) = item.flow_run_id.as_deref() else {
            return Ok(None);
        };
        hooks::changes(self.flows(), run).await.map_err(|error| {
            tracing::warn!(%run, %error, "listing what a Factory item changed");
            otto_flows::plain_reason(&error.public_message())
        })
    }

    /// What the tasks being built now have written and not finished.
    async fn working(
        &self,
        snap: Option<&FlowRunSnapshot>,
        only: Option<&str>,
    ) -> Vec<TaskChanges> {
        match snap {
            Some(snap) => hooks::working(self.flows(), snap, only).await,
            None => Vec::new(),
        }
    }

    /// Where `reader` can open the item's work. The run's own copy is in
    /// Otto's data folder, which only the root user's IDE may open.
    async fn work_folder(
        &self,
        item: &ItemRow,
        run: Option<&ThreadFlowRun>,
        reader: &User,
    ) -> Option<String> {
        let own = (run.filter(|_| reader.is_root)).and_then(|r| r.worktree_path.clone());
        let checkout = match (&item.folder, run) {
            (Some(folder), _) => Some(folder.clone()),
            (None, Some(run)) => {
                let first = run.branches.first();
                Some(first.map_or(&run.cwd, |b| &b.checkout).clone())
            }
            (None, None) => self.checkout_of(item).await,
        };
        for folder in own.into_iter().chain(checkout) {
            if tokio::fs::metadata(&folder).await.is_ok_and(|m| m.is_dir()) {
                return Some(folder);
            }
        }
        None
    }

    /// The checkout of an item without a run, when it is still registered.
    async fn checkout_of(&self, item: &ItemRow) -> Option<String> {
        if let Some(picked) = item.picked() {
            return Some(picked.to_string());
        }
        let git = self.ctx.flows_ctx().git()?;
        let repo = git.store().get_repo(item.repo_id.as_ref()?).await.ok()?;
        (repo.workspace_id == item.workspace_id).then_some(repo.path)
    }

    /// The code at each finding, as the run left it: never what the person
    /// has checked out when the run worked elsewhere.
    async fn add_excerpts(
        &self,
        findings: &mut [FactoryFinding],
        run: &ThreadFlowRun,
        changes: Option<&RunChanges>,
    ) {
        let paths: std::collections::BTreeSet<String> = (findings.iter())
            .filter_map(|f| crate::honest::in_repo(f.file.as_deref()?))
            .collect();
        let paths: Vec<String> = paths.into_iter().collect();
        let texts = match changes {
            Some(changes) => match hooks::end_texts(changes, &paths).await {
                Ok(texts) => texts,
                Err(error) => {
                    tracing::warn!(run = %run.id, %error, "reading review excerpts");
                    return;
                }
            },
            None => None,
        };
        let folder = changes.map_or(Path::new(&run.cwd), |c| &c.root);
        for f in findings {
            let (Some(file), Some(line)) = (&f.file, f.line) else {
                continue;
            };
            f.excerpt = match &texts {
                Some(texts) => crate::honest::in_repo(file)
                    .and_then(|path| texts.get(&path))
                    .and_then(|text| crate::honest::excerpt_of(text, line)),
                None if run.branch.is_none() => crate::honest::excerpt(folder, file, line).await,
                None => None,
            };
        }
    }

    /// The item as `reader` may see it: a permission request's command is
    /// for whoever may open the thread that asks.
    pub async fn detail(&self, item: &ItemRow, reader: &User) -> Result<FactoryItemDetail> {
        let mut snap = self.snapshot(item).await?;
        let roles = self.ctx.flows_ctx().roles().clone();
        let opens = match &snap {
            Some(s) => otto_flows::opens_threads(&*roles, reader, &s.run).await,
            None => false,
        };
        if let Some(snap) = snap.as_mut().filter(|_| !opens) {
            snap.run.hide_permissions();
        }
        let (pull_request, pr_repos) = self.pull_request_ready(item, snap.as_ref()).await?;
        let mut gates = self.store.gates(&item.id).await?;
        for g in gates.iter_mut().filter(|_| !opens) {
            if matches!(g.gate.kind, GateKind::Permission | GateKind::Wait) {
                g.gate.body = HIDDEN_REQUEST.into();
                // What a person wrote there may name the command.
                g.gate.resolution = None;
            }
        }
        let mut marks = self.store.marks(&item.id).await?;
        if let Some(snap) = &snap {
            marks = mapping::decisions(snap, marks);
        }
        let log = self.store.logs(&item.id).await?;
        let (changes, working) =
            tokio::join!(self.changes(item), self.working(snap.as_ref(), None));
        let (changes, missing) = match changes {
            Ok(changes) => (changes, None),
            Err(reason) => (None, Some(reason)),
        };
        let files = file_changes(changes.as_ref(), snap.as_ref());
        let view = self.queue_view(&item.workspace_id).await?;
        let (flow, config) = self
            .setup_of(item, snap.as_ref().map(|s| &s.run), &view)
            .await;
        let mut out = FactoryItemDetail {
            summary: self.summary(item, &view),
            request: item.request.clone(),
            depth: item.depth,
            autonomy: item.autonomy,
            base_branch: item.base_branch.clone(),
            branch: crate::honest::item_branch(snap.as_ref().map(|s| &s.run)),
            flow_run_id: item.flow_run_id.clone(),
            thread_session_id: snap.as_ref().and_then(|s| s.run.root_session_id.clone()),
            error: (item.error.as_deref().map(otto_flows::plain_reason)).or_else(|| {
                let s = snap.as_ref()?;
                (s.run.status == RunStatus::Failed)
                    .then(|| crate::honest::run_reason(&s.run))
                    .flatten()
            }),
            estimate: None,
            pull_request,
            pr_repos,
            stage_info: Vec::new(),
            gates: gates.into_iter().map(|g| g.gate).collect(),
            criteria: Vec::new(),
            questions: Vec::new(),
            waits: Vec::new(),
            expected_secs: None,
            spent: Vec::new(),
            plan: FactoryPlan::default(),
            changes: FactoryChanges {
                base: item.base_branch.clone(),
                additions: files.iter().map(|f| f.additions).sum(),
                deletions: files.iter().map(|f| f.deletions).sum(),
                files,
                missing,
                repos: repo_changes(changes.as_ref(), item),
                working: working.iter().map(task_changes).collect(),
            },
            checks: Vec::new(),
            attempts: Vec::new(),
            findings: Vec::new(),
            agents: Vec::new(),
            log,
            result: item.cached.result.clone(),
            flow,
            config,
            config_changes: crate::plan::choices_of(item).changes(),
            skills: item.extras.skills.clone(),
            links: item.extras.links.clone(),
            instructions: item.extras.instructions.clone(),
            folder: item.folder.clone(),
            base_from: item.extras.base,
            work_folder: self
                .work_folder(item, snap.as_ref().map(|s| &s.run), reader)
                .await,
            attachments: (item.extras.attachments.iter())
                .map(|a| AttachmentInfo {
                    name: a.name.clone(),
                    mime: a.mime.clone(),
                    bytes: a.bytes,
                })
                .collect(),
        };
        let Some(snap) = snap else {
            out.stage_info = (item.cached.derived.stages.iter())
                .map(|c| FactoryStageInfo {
                    stage: c.stage,
                    status: c.status,
                    started_at: None,
                    finished_at: None,
                    active_secs: 0,
                    summary: None,
                    attempt: 0,
                    retry_reason: None,
                })
                .collect();
            return Ok(out);
        };
        let mut names = HashMap::new();
        let answered = snap.questions.iter().filter_map(|q| q.answered_by.clone());
        let decided = (snap.run.permissions.iter()).filter_map(|p| p.decided_by.clone());
        let waited: Vec<String> = (snap.run.waits.iter())
            .flat_map(|w| &w.answers)
            .map(|a| a.by.clone())
            .collect();
        for id in answered.chain(decided).chain(waited) {
            if let std::collections::hash_map::Entry::Vacant(slot) = names.entry(id.clone())
                && let Some(name) = self.name_of(&id).await
            {
                slot.insert(name);
            }
        }
        out.stage_info = mapping::stage_info(&snap, &item.cached.derived);
        out.questions = mapping::questions(&snap, &names);
        out.log.extend(mapping::permission_log(&snap, &names));
        out.log.extend(mapping::wait_log(&snap, &names));
        out.waits = snap.run.waits.clone();
        out.expected_secs = snap.run.metrics.expected_secs;
        out.spent = snap.run.metrics.spent.clone();
        out.log.sort_by_key(|entry| entry.at);
        out.plan = mapping::plan(&snap);
        out.checks = mapping::checks(&snap);
        out.attempts = mapping::attempts(&snap);
        out.agents = mapping::agents(&snap, Utc::now());
        out.findings = mapping::findings(&snap, &marks);
        self.add_excerpts(&mut out.findings, &snap.run, changes.as_ref())
            .await;
        Ok(out)
    }

    /// The unfinished changes of task `task`, one being built now.
    async fn task_work(&self, snap: Option<&FlowRunSnapshot>, task: &str) -> Result<TaskChanges> {
        (self.working(snap, Some(task)).await.pop())
            .ok_or_else(|| Error::NotFound("task being built".into()))
    }

    /// One mockup or picture the run changed, with its content type: a path
    /// from its lists only, as for [`Self::diff`].
    pub async fn asset(
        &self,
        item: &ItemRow,
        path: &str,
        task: Option<&str>,
    ) -> Result<(Vec<u8>, &'static str)> {
        let kind = hooks::asset_type(path)
            .ok_or_else(|| Error::UnsupportedMedia("this file has no preview".into()))?;
        let bytes = match task {
            Some(task) => {
                let snap = self.snapshot(item).await?;
                let work = self.task_work(snap.as_ref(), task).await?;
                hooks::working_bytes(&work, path).await?
            }
            None => {
                let changes = self.changes(item).await.map_err(Error::Conflict)?;
                let changes = changes.ok_or_else(|| Error::NotFound("changed file".into()))?;
                hooks::file_bytes(&changes, path).await?
            }
        };
        Ok((bytes, kind))
    }

    /// The changed files; with `path` (one of them) its unified diff too.
    /// With `task` both are the unfinished changes of that task.
    pub async fn diff(
        &self,
        item: &ItemRow,
        path: Option<&str>,
        task: Option<&str>,
    ) -> Result<serde_json::Value> {
        let snap = self.snapshot(item).await?;
        if let Some(task) = task {
            let work = self.task_work(snap.as_ref(), task).await?;
            let mut out = serde_json::json!({
                "base": item.base_branch, "files": task_changes(&work).files, "missing": null,
            });
            if let Some(path) = path {
                let patch = hooks::working_patch(&work, path).await?;
                out["patch"] =
                    serde_json::json!(patch.ok_or_else(|| Error::NotFound("changed file".into()))?);
            }
            return Ok(out);
        }
        let (changes, missing) = match self.changes(item).await {
            Ok(changes) => (changes, None),
            Err(reason) => (None, Some(reason)),
        };
        let files = file_changes(changes.as_ref(), snap.as_ref());
        let mut out = serde_json::json!({
            "base": item.base_branch, "files": files, "missing": missing,
        });
        if let Some(path) = path {
            // Only a path from the list: never a path the caller made up.
            let patch = match &changes {
                Some(c) => hooks::file_patch(c, path).await?,
                None => match missing {
                    Some(reason) => return Err(Error::Conflict(reason)),
                    None => None,
                },
            };
            out["patch"] =
                serde_json::json!(patch.ok_or_else(|| Error::NotFound("changed file".into()))?);
        }
        Ok(out)
    }

    /// Whether a pull request can be opened now. When that changed since the
    /// Ship gate was made (a remote or an account was added), so does the gate.
    async fn pull_request_ready(
        &self,
        item: &ItemRow,
        snap: Option<&FlowRunSnapshot>,
    ) -> Result<(PullRequestReady, Vec<FactoryPrRepo>)> {
        let not = |why: &str| {
            let ready = PullRequestReady {
                can_open: false,
                reason: Some(why.to_string()),
            };
            (ready, Vec::new())
        };
        let Some(snap) = snap else {
            return Ok(not("The item has no run yet"));
        };
        if item.folder.is_some() {
            return Ok(not(
                "The folder is not in Git, so there is no repository to open a pull request in",
            ));
        }
        if snap.run.config.read_only {
            return Ok(not("The flow only reads: it changed nothing"));
        }
        if snap.run.status != RunStatus::Completed {
            return Ok(not("The run has not finished"));
        }
        let ships = self.shipping(item, snap).await?;
        let repos = (ships.repos.into_iter())
            .map(|r| FactoryPrRepo {
                pr: (snap.run.pull_requests.iter())
                    .find(|p| p.repo == r.repo)
                    .map(|p| {
                        mapping::one_pr(p, item.pr_draft && snap.run.pull_requests.len() == 1)
                    }),
                can_open: !r.opened && r.reason.is_none(),
                repo: r.repo,
                name: r.name,
                reason: r.reason,
            })
            .collect();
        if ships.left == 0 && !snap.run.pull_requests.is_empty() {
            let (ready, _) = not("A pull request is already open for this item");
            return Ok((ready, repos));
        }
        let reason = ships.no_pr;
        let offered = |g: &crate::store::GateRow| {
            g.gate.kind == GateKind::OpenPr && g.gate.status == GateStatus::Open
        };
        let gates = self.store.gates(&item.id).await?;
        let stale = (gates.iter().find(|g| offered(g)))
            .is_some_and(|g| (g.key == "open_pr") != reason.is_none());
        if stale {
            self.sync(&item.id).await?;
        }
        let ready = PullRequestReady {
            can_open: reason.is_none(),
            reason,
        };
        Ok((ready, repos))
    }

    /// The picked repository goes to the item's base branch; each other one to
    /// the branch the run started from there.
    fn pr_req(
        &self,
        item: &ItemRow,
        run: &ThreadFlowRun,
        repo: &str,
        dry_run: bool,
    ) -> FlowPullRequestReq {
        let other = (run.branches.iter().skip(1)).find(|b| !repo.is_empty() && b.repo == repo);
        FlowPullRequestReq {
            dry_run,
            target_branch: match other {
                Some(branch) => branch.base_branch.clone(),
                None => item.base_branch.clone(),
            },
            repo: Some(repo.to_string()).filter(|r| !r.is_empty()),
            ..FlowPullRequestReq::default()
        }
    }

    /// What the pull request of `repo` would send (its folder in a run over
    /// several repositories, else empty).
    pub async fn pr_preview(
        &self,
        item: &ItemRow,
        user: &User,
        repo: &str,
    ) -> Result<FactoryPrPreview> {
        let run = (item.flow_run_id.as_deref())
            .ok_or_else(|| Error::Conflict("the item has not started".into()))?;
        let snap = self.flows().snapshot(run).await?;
        let marks = mapping::decisions(&snap, self.store.marks(&item.id).await?);
        let body = mapping::pr_body(&item.request, &snap, &marks);
        let ships = self.shipping(item, &snap).await?;
        let own = (ships.repos.iter()).find(|r| r.repo == repo || ships.repos.len() == 1);
        if let Some(reason) = own.and_then(|r| r.reason.clone()).or(ships.no_pr) {
            return Ok(no_pr(item, body, reason));
        }
        if let Some(folder) = &item.folder {
            return Ok(no_pr(
                item,
                body,
                format!(
                    "{folder} is not a Git repository, so there is no repository to open a pull request in"
                ),
            ));
        }
        let mut req = self.pr_req(item, &snap.run, repo, true);
        req.description = Some(body.clone());
        req.title = Some(item.title.clone());
        let repository = item.repo_name.clone().unwrap_or_default();
        let preview = hooks::pull_request_preview(self.ctx.flows_ctx(), user, run, &req).await;
        let p = match preview {
            Ok(p) => p,
            Err(Error::Conflict(reason) | Error::Invalid(reason)) => {
                return Ok(no_pr(item, body, reason));
            }
            Err(e) => return Err(e),
        };
        let changes = self.changes(item).await;
        let counted = file_changes(changes.ok().flatten().as_ref(), Some(&snap));
        let files = (p.files.iter())
            .map(|path| {
                // With a folder per repository every path of the run starts
                // with it.
                let shown = match p.repo.as_str() {
                    "" => path.clone(),
                    rel => format!("{rel}/{path}"),
                };
                (counted.iter().find(|f| f.path == shown))
                    .map(|f| FactoryFileChange {
                        path: path.clone(),
                        ..f.clone()
                    })
                    .unwrap_or(FactoryFileChange {
                        path: path.clone(),
                        additions: 0,
                        deletions: 0,
                        status: "modified".into(),
                        task_id: None,
                    })
            })
            .collect();
        let reason = if snap.run.status != RunStatus::Completed {
            Some("The run has not finished".to_string())
        } else if snap.run.pull_requests.iter().any(|pr| pr.repo == p.repo) {
            Some("Its pull request is already open".into())
        } else if p.repo_id.is_none() {
            Some("The repository is not registered in Otto, or you cannot edit it".into())
        } else if p.target_missing {
            Some(format!(
                "The base branch {} is neither on origin nor local",
                p.target_branch
            ))
        } else if !p.blocked_files.is_empty() {
            Some("Some files mix your own edits with the run's; commit or revert them first".into())
        } else if p.files.is_empty() {
            Some("The run changed no files".into())
        } else {
            None
        };
        let repository = p.repository.clone().unwrap_or(repository);
        Ok(FactoryPrPreview {
            visibility: format!("Everyone with access to {repository}"),
            repository,
            base: p.target_branch,
            head: p.branch,
            head_guard: p.head,
            title: p.title,
            body: p.description,
            files,
            blocked_files: p.blocked_files,
            can_open: reason.is_none(),
            reason,
        })
    }

    pub async fn create_pr(&self, item: &ItemRow, user: &User, req: CreatePrReq) -> Result<()> {
        let run = (item.flow_run_id.as_deref())
            .ok_or_else(|| Error::Conflict("the item has not started".into()))?;
        if item.folder.is_some() {
            return Err(Error::Conflict(
                "the item's folder is not in Git; there is no repository to open a pull request in"
                    .into(),
            ));
        }
        if req.title.trim().is_empty() || req.head_guard.trim().is_empty() {
            return Err(Error::Invalid(
                "a title and the preview's head_guard are required".into(),
            ));
        }
        let snap = self.flows().snapshot(run).await?;
        let mut flow_req = self.pr_req(item, &snap.run, &req.repo, false);
        flow_req.title = Some(req.title.clone());
        flow_req.description = Some(req.body.clone());
        flow_req.draft = Some(req.draft);
        flow_req.head = Some(req.head_guard.clone());
        let pr = hooks::open_pull_request(self.ctx.flows_ctx(), user, run, &flow_req).await?;
        self.store.set_pr_draft(&item.id, req.draft).await?;
        let name = self.name_of(&user.id).await;
        let text = format!("Opened pull request #{} ({})", pr.number, pr.url);
        // The gate stays while another repository can still get one.
        let snap = self.flows().snapshot(run).await?;
        let done = self.shipping(item, &snap).await?.left == 0;
        for g in self.store.gates(&item.id).await? {
            if done && g.gate.kind == GateKind::OpenPr && g.gate.status == GateStatus::Open {
                let by = name.clone().unwrap_or_else(|| user.id.clone());
                (self.store)
                    .close_gate(&g.gate.id, GateStatus::Resolved, Some(&by), &text)
                    .await?;
            }
        }
        (self.store)
            .log(
                &item.id,
                "you",
                name.as_deref(),
                &text,
                Some(FactoryStage::Ship),
            )
            .await?;
        self.sync(&item.id).await?;
        Ok(())
    }
}
