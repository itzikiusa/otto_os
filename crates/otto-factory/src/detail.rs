//! Reading an item: its list row, its full detail (the run mapped, the
//! finding excerpts read, the changes counted), its diff and the pull
//! request preview and creation.

use std::collections::HashMap;
use std::path::PathBuf;

use chrono::Utc;
use otto_core::{Error, Result, domain::User};
use otto_flows::factory_hooks::{self as hooks, RunChanges};
use otto_flows::types::{FlowPullRequestReq, FlowRunSnapshot, RunStatus};

use crate::mapping;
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
        .map(|f| FactoryFileChange {
            path: f.path.clone(),
            additions: f.additions,
            deletions: f.deletions,
            status: file_status(f.status).into(),
            task_id: snap.and_then(|s| {
                (s.tasks.iter())
                    .find(|t| t.owned_files.iter().any(|o| o == &f.path))
                    .map(|t| t.id.clone())
            }),
        })
        .collect()
}

impl Factory {
    pub fn summary(&self, item: &ItemRow) -> FactoryItemSummary {
        let c = &item.cached;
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
            now: c.derived.now.clone(),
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
        }
    }

    async fn changes(&self, item: &ItemRow) -> Option<RunChanges> {
        let run = item.flow_run_id.as_deref()?;
        match hooks::changes(self.flows(), run).await {
            Ok(changes) => changes,
            Err(error) => {
                tracing::debug!(%run, %error, "Factory item changes");
                None
            }
        }
    }

    pub async fn detail(&self, item: &ItemRow) -> Result<FactoryItemDetail> {
        let snap = self.snapshot(item).await?;
        let gates = self.store.gates(&item.id).await?;
        let marks = self.store.marks(&item.id).await?;
        let log = self.store.logs(&item.id).await?;
        let changes = self.changes(item).await;
        let files = file_changes(changes.as_ref(), snap.as_ref());
        let mut out = FactoryItemDetail {
            summary: self.summary(item),
            request: item.request.clone(),
            depth: item.depth,
            autonomy: item.autonomy,
            base_branch: item.base_branch.clone(),
            branch: crate::honest::item_branch(snap.as_ref().map(|s| &s.run)),
            flow_run_id: item.flow_run_id.clone(),
            thread_session_id: snap.as_ref().and_then(|s| s.run.root_session_id.clone()),
            error: item.error.clone().or_else(|| {
                let s = snap.as_ref()?;
                (s.run.status == RunStatus::Failed)
                    .then(|| s.run.error_message.clone())
                    .flatten()
            }),
            estimate: None,
            stage_info: Vec::new(),
            gates: gates.into_iter().map(|g| g.gate).collect(),
            criteria: Vec::new(),
            questions: Vec::new(),
            plan: FactoryPlan::default(),
            changes: FactoryChanges {
                base: item.base_branch.clone(),
                additions: files.iter().map(|f| f.additions).sum(),
                deletions: files.iter().map(|f| f.deletions).sum(),
                files,
            },
            checks: Vec::new(),
            attempts: Vec::new(),
            findings: Vec::new(),
            agents: Vec::new(),
            log,
            result: item.cached.result.clone(),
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
                })
                .collect();
            return Ok(out);
        };
        let mut names = HashMap::new();
        for id in snap.questions.iter().filter_map(|q| q.answered_by.clone()) {
            if let std::collections::hash_map::Entry::Vacant(slot) = names.entry(id.clone())
                && let Some(name) = self.name_of(&id).await
            {
                slot.insert(name);
            }
        }
        out.stage_info = mapping::stage_info(&snap, &item.cached.derived);
        out.questions = mapping::questions(&snap, &names);
        out.plan = mapping::plan(&snap);
        out.checks = mapping::checks(&snap);
        out.attempts = mapping::attempts(&snap);
        out.agents = mapping::agents(&snap, Utc::now());
        let root = changes
            .as_ref()
            .map_or_else(|| PathBuf::from(&snap.run.cwd), |c| c.root.clone());
        let mut findings = mapping::findings(&snap, &marks);
        for f in &mut findings {
            if let (Some(file), Some(line)) = (&f.file, f.line) {
                f.excerpt = crate::honest::excerpt(&root, file, line).await;
            }
        }
        out.findings = findings;
        Ok(out)
    }

    /// The changed files; with `path` (one of them) its unified diff too.
    pub async fn diff(&self, item: &ItemRow, path: Option<&str>) -> Result<serde_json::Value> {
        let snap = self.snapshot(item).await?;
        let changes = self.changes(item).await;
        let files = file_changes(changes.as_ref(), snap.as_ref());
        let mut out = serde_json::json!({"base": item.base_branch, "files": files});
        if let Some(path) = path {
            // Only a path from the list: never a path the caller made up.
            let patch = match &changes {
                Some(c) => hooks::file_patch(c, path).await?,
                None => None,
            };
            out["patch"] =
                serde_json::json!(patch.ok_or_else(|| Error::NotFound("changed file".into()))?);
        }
        Ok(out)
    }

    fn pr_req(&self, item: &ItemRow, dry_run: bool) -> FlowPullRequestReq {
        FlowPullRequestReq {
            dry_run,
            target_branch: item.base_branch.clone(),
            ..FlowPullRequestReq::default()
        }
    }

    pub async fn pr_preview(&self, item: &ItemRow, user: &User) -> Result<FactoryPrPreview> {
        let run = (item.flow_run_id.as_deref())
            .ok_or_else(|| Error::Conflict("the item has not started".into()))?;
        let snap = self.flows().snapshot(run).await?;
        let marks = self.store.marks(&item.id).await?;
        let body = mapping::pr_body(&item.request, &snap, &marks);
        let mut req = self.pr_req(item, true);
        req.description = Some(body.clone());
        req.title = Some(item.title.clone());
        let repository = item.repo_name.clone().unwrap_or_default();
        let preview = hooks::pull_request_preview(self.ctx.flows_ctx(), user, run, &req).await;
        let p = match preview {
            Ok(p) => p,
            Err(Error::Conflict(reason) | Error::Invalid(reason)) => {
                return Ok(FactoryPrPreview {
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
                });
            }
            Err(e) => return Err(e),
        };
        let changes = self.changes(item).await;
        let counted = file_changes(changes.as_ref(), Some(&snap));
        let files = (p.files.iter())
            .map(|path| {
                counted
                    .iter()
                    .find(|f| &f.path == path)
                    .cloned()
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
        } else if !snap.run.pull_requests.is_empty() {
            Some("A pull request is already open for this item".into())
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
        if req.title.trim().is_empty() || req.head_guard.trim().is_empty() {
            return Err(Error::Invalid(
                "a title and the preview's head_guard are required".into(),
            ));
        }
        let mut flow_req = self.pr_req(item, false);
        flow_req.title = Some(req.title.clone());
        flow_req.description = Some(req.body.clone());
        flow_req.draft = Some(req.draft);
        flow_req.head = Some(req.head_guard.clone());
        let pr = hooks::open_pull_request(self.ctx.flows_ctx(), user, run, &flow_req).await?;
        self.store.set_pr_draft(&item.id, req.draft).await?;
        let name = self.name_of(&user.id).await;
        let text = format!("Opened pull request #{} ({})", pr.number, pr.url);
        for g in self.store.gates(&item.id).await? {
            if g.gate.kind == GateKind::OpenPr && g.gate.status == GateStatus::Open {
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
