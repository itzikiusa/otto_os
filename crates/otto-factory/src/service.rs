//! The Factory service: creates items and starts their runs, keeps each
//! item in step with its run (gates reconciled, summary cached, `rev`
//! bumped, `factory_item_updated` sent), and follows the flows broadcast
//! (coalesced; no polling).

use std::collections::HashSet;
use std::sync::{Arc, Weak};
use std::time::Duration;

use otto_core::{Error, Id, Result, domain::User, event::Event, keyed_lock::KeyedLocks};
use otto_flows::types::{FlowRunSnapshot, StartThreadFlowReq};
use tokio::sync::broadcast::error::RecvError;

use crate::FactoryCtx;
use crate::machine::{self, ItemFacts};
use crate::mapping;
use crate::store::{Cached, ItemRow, NewItem, Store};
use crate::types::*;

/// How long flow updates are gathered before the items they touch resync.
const COALESCE: Duration = Duration::from_millis(400);

pub struct Factory {
    pub(crate) ctx: Arc<dyn FactoryCtx>,
    pub(crate) store: Store,
    locks: KeyedLocks<String>,
}

pub(crate) fn facts(item: &ItemRow) -> ItemFacts {
    ItemFacts {
        done_without_pr: item.done_without_pr,
        stopped: item.flow_run_id.is_none() && item.state == FactoryState::Stopped,
        error: item
            .flow_run_id
            .is_none()
            .then(|| item.error.clone())
            .flatten(),
        finished_at: item.finished_at,
    }
}

/// First line of the request, at most 80 characters.
pub fn default_title(request: &str) -> String {
    let line = request
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("Untitled");
    crate::honest::clip(line, 80)
}

/// The branch an item's run works on: `factory/F-12`. Flows adds a suffix
/// when it is taken; a read-only run ignores it.
pub fn run_branch(key: &str) -> String {
    format!("factory/{key}")
}

impl Factory {
    pub fn new(ctx: Arc<dyn FactoryCtx>) -> Arc<Self> {
        let store = Store::new(ctx.pool());
        let factory = Arc::new(Self {
            ctx,
            store,
            locks: KeyedLocks::new(),
        });
        factory.watch();
        factory
    }

    pub(crate) fn flows(&self) -> &Arc<otto_flows::FlowsService> {
        self.ctx.flows_ctx().flows()
    }

    pub(crate) async fn name_of(&self, user: &Id) -> Option<String> {
        otto_state::UsersRepo::new(self.ctx.pool())
            .get(user)
            .await
            .ok()
            .map(|u| u.display_name)
            .filter(|n| !n.trim().is_empty())
    }

    /// Create an item in workspace `wid`; starts its run unless `start` is false.
    pub async fn create(
        &self,
        user: &User,
        person: bool,
        wid: &Id,
        req: CreateFactoryItemReq,
    ) -> Result<ItemRow> {
        if req.request.trim().is_empty() {
            return Err(Error::Invalid("describe the work in `request`".into()));
        }
        if req.request.len() > 32 * 1024 {
            return Err(Error::PayloadTooLarge("the request is over 32 KiB".into()));
        }
        let git = (self.ctx.flows_ctx().git())
            .ok_or_else(|| Error::Conflict("repositories are not available here".into()))?;
        let repo = git.store().get_repo(&req.repo_id).await?;
        if &repo.workspace_id != wid {
            return Err(Error::NotFound("repository".into()));
        }
        // The thread-flows start route's rule: inside the workspace folder.
        otto_flows::factory_hooks::checkout_scope(self.flows(), wid, &repo.path).await?;
        let base_branch = match req.base_branch.clone().filter(|b| !b.trim().is_empty()) {
            Some(b) => Some(b),
            None => otto_git::LocalGit::new(&repo.path)
                .current_branch()
                .await
                .ok(),
        };
        let title = (req.title.clone())
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .map(|t| crate::honest::clip(&t, 200))
            .unwrap_or_else(|| default_title(&req.request));
        let item = self
            .store
            .create(NewItem {
                workspace_id: wid.clone(),
                title,
                kind: req.kind.unwrap_or(FactoryKind::Feature),
                request: req.request.clone(),
                repo_id: repo.id.clone(),
                repo_name: repo.name.clone(),
                base_branch,
                depth: req.depth.unwrap_or(FactoryDepth::Standard),
                autonomy: req.autonomy.unwrap_or(FactoryAutonomy::AskBeforeShip),
                source: req.source.clone().unwrap_or_default(),
                provider: req.provider.clone(),
                model: req.model.clone(),
                created_by: user.id.clone(),
            })
            .await?;
        let name = self.name_of(&user.id).await;
        self.store
            .log(&item.id, "you", name.as_deref(), "Created the item", None)
            .await?;
        if req.start.unwrap_or(true) {
            self.start(&item.id, user, person).await?;
        } else {
            self.sync(&item.id).await?;
        }
        self.store.item(&item.id).await
    }

    /// Start the item's flow run. A failure to start settles the item as
    /// failed (with the reason) rather than failing the request.
    pub async fn start(&self, id: &str, user: &User, person: bool) -> Result<()> {
        let item = self.store.item(id).await?;
        if item.flow_run_id.is_some() {
            return Err(Error::Conflict("the item already started".into()));
        }
        let git = (self.ctx.flows_ctx().git())
            .ok_or_else(|| Error::Conflict("repositories are not available here".into()))?;
        let repo_id = item.repo_id.clone().unwrap_or_default();
        let repo = git.store().get_repo(&repo_id).await?;
        let cwd =
            otto_flows::factory_hooks::checkout_scope(self.flows(), &item.workspace_id, &repo.path)
                .await?;
        let config = crate::config::config_override(
            item.depth,
            item.autonomy,
            item.provider.as_deref(),
            item.model.as_deref(),
        );
        let req = StartThreadFlowReq {
            preset_id: crate::config::preset_for(item.kind).into(),
            root_session_id: None,
            title: Some(item.title.clone()),
            prompt: item.request.clone(),
            cwd,
            skills: Vec::new(),
            external_links: item.source.url.clone().into_iter().collect(),
            instructions: String::new(),
            config_override: Some(config),
            attachments: Vec::new(),
            branch: Some(run_branch(&item.key())),
            base: None,
        };
        let flows = self.flows().clone();
        match flows
            .start_by(item.workspace_id.clone(), user.id.clone(), req, person)
            .await
        {
            Ok(snap) => {
                self.store.set_run(id, &snap.run.id).await?;
                self.store
                    .log(
                        id,
                        "otto",
                        None,
                        "Started the run",
                        Some(FactoryStage::Spec),
                    )
                    .await?;
            }
            Err(error) => {
                let reason = error.public_message();
                self.store
                    .settle_without_run(id, FactoryState::Failed, Some(reason.clone()))
                    .await?;
                self.store
                    .log(
                        id,
                        "system",
                        None,
                        &format!("Could not start: {reason}"),
                        None,
                    )
                    .await?;
            }
        }
        self.sync(id).await?;
        Ok(())
    }

    /// The run behind an item; `None` when it has none or the run was
    /// removed (Settings → Storage clean-up).
    pub(crate) async fn snapshot(&self, item: &ItemRow) -> Result<Option<FlowRunSnapshot>> {
        let Some(run) = &item.flow_run_id else {
            return Ok(None);
        };
        match self.flows().snapshot(run).await {
            Ok(snap) => Ok(Some(snap)),
            Err(Error::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Bring item `id` in step with its run, bump `rev` and tell viewers.
    pub async fn sync(&self, id: &str) -> Result<ItemRow> {
        let _one = self.locks.lock(id).await;
        let item = self.store.item(id).await?;
        let facts = facts(&item);
        let cached = match self.snapshot(&item).await? {
            None if item.flow_run_id.is_some() => item.cached.clone(),
            None => Cached {
                derived: machine::derive_without_run(&facts),
                ..Cached::default()
            },
            Some(snap) => self.reconcile(&item, &facts, &snap).await?,
        };
        if cached.derived.stage != item.cached.derived.stage && item.flow_run_id.is_some() {
            let text = format!("Moved to {}", cached.derived.stage.as_str());
            (self.store)
                .log(id, "otto", None, &text, Some(cached.derived.stage))
                .await?;
        }
        let rev = self.store.save_cache(id, &cached).await?;
        let _ = self.ctx.events().send(Event::FactoryItemUpdated {
            workspace_id: item.workspace_id.clone(),
            item_id: item.id.clone(),
            rev,
            deleted: false,
        });
        self.store.item(id).await
    }

    async fn reconcile(
        &self,
        item: &ItemRow,
        facts: &ItemFacts,
        snap: &FlowRunSnapshot,
    ) -> Result<Cached> {
        let id = &item.id;
        let marks = self.store.marks(id).await?;
        let gates = self.store.gates(id).await?;
        let settled: HashSet<String> = (gates.iter())
            .filter(|g| {
                machine::is_record_gate(g.gate.kind) && g.gate.status == GateStatus::Resolved
            })
            .map(|g| g.key.clone())
            .collect();
        let wanted = machine::wanted_gates(facts, snap, &marks, &settled);
        let stored: Vec<_> = gates.iter().map(|g| g.stored()).collect();
        let (insert, expire) = machine::reconcile(&stored, &wanted);
        for gate in expire {
            (self.store)
                .close_gate(&gate, GateStatus::Expired, None, "No longer needed")
                .await?;
        }
        for gate in &insert {
            self.store.insert_gate(id, gate).await?;
            let text = format!("Needs you: {}", gate.title);
            self.store
                .log(id, "otto", None, &text, Some(gate.stage))
                .await?;
        }
        let open: Vec<_> = (self.store.gates(id).await?.iter())
            .filter(|g| g.gate.status == GateStatus::Open)
            .map(|g| g.stored())
            .collect();
        let derived = machine::derive(facts, snap, &open);
        Ok(Cached {
            result: mapping::result(snap, &derived, &marks),
            open_gates: open.len() as u32,
            cost: mapping::cost(snap),
            pr: mapping::pr_ref(snap, item.pr_draft),
            derived,
        })
    }

    pub(crate) fn emit_deleted(&self, item: &ItemRow, rev: u64) {
        let _ = self.ctx.events().send(Event::FactoryItemUpdated {
            workspace_id: item.workspace_id.clone(),
            item_id: item.id.clone(),
            rev,
            deleted: true,
        });
    }

    async fn sync_runs(&self, runs: HashSet<Id>) {
        for run in runs {
            let items = self.store.items_for_run(&run).await.unwrap_or_default();
            for item in items {
                if let Err(error) = self.sync(&item).await {
                    tracing::warn!(%item, %error, "syncing a Factory item");
                }
            }
        }
    }

    async fn resync_active(&self) {
        for item in self.store.active_with_run().await.unwrap_or_default() {
            if let Err(error) = self.sync(&item).await {
                tracing::warn!(%item, %error, "resyncing a Factory item");
            }
        }
    }

    /// Follow `thread_flow_updated`: gather a burst for [`COALESCE`], then
    /// resync the items of the runs it touched. A lagged receiver resyncs
    /// every active item. Outside a Tokio runtime nothing is spawned.
    fn watch(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut rx = self.ctx.events().subscribe();
        let weak: Weak<Self> = Arc::downgrade(self);
        handle.spawn(async move {
            if let Some(f) = weak.upgrade() {
                f.resync_active().await;
            }
            loop {
                let mut runs = HashSet::new();
                let mut lagged = false;
                match rx.recv().await {
                    Ok(Event::ThreadFlowUpdated { run_id, .. }) => {
                        runs.insert(run_id);
                    }
                    Ok(_) => continue,
                    Err(RecvError::Lagged(_)) => lagged = true,
                    Err(RecvError::Closed) => break,
                }
                let deadline = tokio::time::sleep(COALESCE);
                tokio::pin!(deadline);
                loop {
                    tokio::select! {
                        () = &mut deadline => break,
                        event = rx.recv() => match event {
                            Ok(Event::ThreadFlowUpdated { run_id, .. }) => { runs.insert(run_id); }
                            Ok(_) => {}
                            Err(RecvError::Lagged(_)) => lagged = true,
                            Err(RecvError::Closed) => break,
                        },
                    }
                }
                let Some(f) = weak.upgrade() else { break };
                if lagged {
                    f.resync_active().await;
                } else {
                    f.sync_runs(runs).await;
                }
            }
        });
    }
}

#[cfg(test)]
mod branch_tests {
    #[test]
    fn an_items_run_branch_is_named_after_its_key() {
        assert_eq!(super::run_branch("F-12"), "factory/F-12");
    }
}
