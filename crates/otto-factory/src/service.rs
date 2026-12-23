//! The Factory service: creates items and starts their runs, keeps each
//! item in step with its run (gates reconciled, summary cached, `rev`
//! bumped, `factory_item_updated` sent), and follows the flows broadcast
//! (coalesced). Only a run deleted under its item sends nothing: a slow
//! query looks for those.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use chrono::Utc;
use otto_core::{Error, Id, Result, event::Event, keyed_lock::KeyedLocks, new_id};
use otto_flows::types::FlowRunSnapshot;
use tokio::sync::{broadcast::error::RecvError, watch};

use crate::FactoryCtx;
use crate::base::Base;
use crate::machine::{self, ItemFacts};
use crate::mapping;
use crate::place::Asker;
use crate::store::{Cached, Extras, ItemRow, NewItem, StartAs, Store};
use crate::types::*;

/// How long flow updates are gathered before the items they touch resync.
const COALESCE: Duration = Duration::from_millis(400);
/// How often items whose run was deleted are looked for (besides whenever a
/// list or such an item is read).
const ORPHANS: Duration = Duration::from_secs(60);
/// How many items that agents created in one person's name may wait in a
/// workspace at once.
const AGENT_ITEMS: u32 = 20;
/// How long a "Start now" waits for the daemon's boot recovery.
const BOOT_WAIT: Duration = Duration::from_secs(20);

pub struct Factory {
    pub(crate) ctx: Arc<dyn FactoryCtx>,
    pub(crate) store: Store,
    pub(crate) locks: KeyedLocks<String>,
    pub(crate) scanner: crate::scan::Scanner,
    pub(crate) me: Weak<Self>,
    /// Runs may start: [`Factory::open_queues`] is through. The listeners
    /// open before the boot recovery is over, so a request says nothing.
    pub(crate) open: watch::Sender<bool>,
    /// The runs this process is starting now: never a start cut short.
    pub(crate) starting: Mutex<HashSet<Id>>,
    /// The queues on hold because starts fail for every item.
    pub(crate) holds: crate::hold::Holds,
    pub(crate) seen_runs: crate::notices::SeenRuns,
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
        outside_git: item.folder.is_some(),
        no_pr: None,
        prs_left: 0,
        repos: 1,
    }
}

/// The longest title Otto makes from a request.
const TITLE_CHARS: usize = 160;

/// First line of the request, cut after a whole word when it is long.
pub fn default_title(request: &str) -> String {
    let line = request
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("Untitled");
    crate::honest::clip_words(line, TITLE_CHARS)
}

/// The branch an item's run works on: `factory/F-12`. Flows adds a suffix
/// when it is taken; a read-only run ignores it.
pub fn run_branch(key: &str) -> String {
    format!("factory/{key}")
}

impl Factory {
    pub fn new(ctx: Arc<dyn FactoryCtx>) -> Arc<Self> {
        let store = Store::new(ctx.pool());
        let factory = Arc::new_cyclic(|me| Self {
            ctx,
            store,
            locks: KeyedLocks::new(),
            scanner: crate::scan::Scanner::default(),
            me: me.clone(),
            open: watch::Sender::new(false),
            starting: Mutex::default(),
            holds: Default::default(),
            seen_runs: Default::default(),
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

    /// Create an item in workspace `wid`. Unless `start` is false it joins the
    /// start queue, and its run starts at once when a slot is free.
    pub async fn create(
        self: &Arc<Self>,
        who: Asker<'_>,
        wid: &Id,
        req: CreateFactoryItemReq,
    ) -> Result<ItemRow> {
        if req.request.trim().is_empty() {
            return Err(Error::Invalid("describe the work in `request`".into()));
        }
        if req.request.len() > 32 * 1024 {
            return Err(Error::PayloadTooLarge("the request is over 32 KiB".into()));
        }
        let place = self
            .place(who, wid, req.repo_id.as_deref(), req.path.as_deref())
            .await?
            .ok_or_else(|| Error::Invalid("pick a repository (`repo_id` or `path`)".into()))?;
        // Everything a start would refuse is refused now, before anything is
        // stored or registered.
        self.agents_room(who, wid).await?;
        let settings = self.store.settings(wid).await?;
        let choices = self.choices(who, wid, &settings, &req).await?;
        let created_as = StartAs {
            user: who.user.id.clone(),
            person: who.person,
            human: who.human,
        };
        let (_, config, _) = self
            .effective(
                wid,
                &settings,
                &choices,
                &created_as,
                place.picked.as_deref(),
            )
            .await?;
        let start = crate::plan::start_req(&req, &place);
        otto_flows::factory_hooks::check_start(self.flows(), &start, &config).await?;
        otto_flows::factory_hooks::check_accounts(self.flows(), &who.user.id, &config).await?;
        let base = match &place.folder {
            Some(_) => Base::default(),
            None => {
                let asked = req.base_branch.as_deref();
                crate::base::of_create(&place.cwd, &place.name, asked, &settings).await?
            }
        };
        let id = new_id();
        let images = req.setup.attachments.clone().flatten().unwrap_or_default();
        let attachments = self.keep_files(&id, images).await?;
        let place = match self.settle_place(who, wid, place).await {
            Ok(place) => place,
            Err(error) => {
                self.drop_files(&id).await;
                return Err(error);
            }
        };
        let title = (req.title.clone())
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .map(|t| crate::honest::clip(&t, 200))
            .unwrap_or_else(|| default_title(&req.request));
        let item = NewItem {
            id: id.clone(),
            workspace_id: wid.clone(),
            title,
            kind: choices.kind,
            request: req.request.clone(),
            repo_id: place.repo.as_ref().map(|r| r.id.clone()),
            repo_name: place.name.clone(),
            base_branch: base.branch,
            depth: choices.depth,
            autonomy: choices.autonomy,
            source: req.source.clone().unwrap_or_default(),
            provider: req.provider.clone(),
            model: req.model.clone(),
            created_by: who.user.id.clone(),
            flow_id: choices.flow_id,
            config: choices.config,
            extras: Extras {
                skills: start.skills,
                links: req.setup.links.flatten().unwrap_or_default(),
                instructions: start.instructions,
                attachments,
                created_as: Some(created_as),
                agent_config: !who.human,
                cwd: Some(place.cwd.clone()),
                picked: place.picked.filter(|_| place.folder.is_none()),
                base: base.from,
                ..Extras::default()
            },
            folder: place.folder,
            auto_start: req.start.unwrap_or(true),
        };
        let name = self.name_of(&who.user.id).await;
        // From here on the item exists and must be put in its place even if
        // the caller goes away.
        let f = self.clone();
        let user = who.user.clone();
        let (person, human) = (who.person, who.human);
        tokio::spawn(async move {
            let who = Asker {
                user: &user,
                person,
                human,
            };
            f.admit(who, item, name, base.note).await
        })
        .await
        .map_err(|e| Error::Internal(format!("creating the item: {e}")))?
    }

    async fn admit(
        self: &Arc<Self>,
        who: Asker<'_>,
        item: NewItem,
        name: Option<String>,
        note: Option<String>,
    ) -> Result<ItemRow> {
        let (id, queued) = (item.id.clone(), item.auto_start);
        let created = {
            // One at a time, so many creates at once cannot pass the limit.
            let _one = match who.human {
                true => None,
                false => Some(self.locks.lock(&format!("agents:{}", who.user.id)).await),
            };
            match self.agents_room(who, &item.workspace_id).await {
                Ok(()) => self.store.create(item).await,
                Err(error) => Err(error),
            }
        };
        let item = match created {
            Ok(item) => item,
            Err(error) => {
                self.drop_files(&id).await;
                return Err(error);
            }
        };
        (self.store)
            .log(&id, "you", name.as_deref(), "Created the item", None)
            .await?;
        if let Some(note) = note {
            self.store.log(&id, "otto", None, &note, None).await?;
        }
        self.sync(&id).await?;
        if queued {
            self.pump(&item.workspace_id, Some(&id)).await?;
        }
        self.store.item(&id).await
    }

    /// Refuse an agent's item when as many as may wait already do.
    async fn agents_room(&self, who: Asker<'_>, wid: &Id) -> Result<()> {
        if who.human {
            return Ok(());
        }
        let waiting = (self.store).waiting_from_agents(wid, &who.user.id).await?;
        if waiting >= AGENT_ITEMS {
            return Err(Error::Conflict(format!(
                "{waiting} items agents created already wait here, which is the most; \
                 let some start or ask a person to stop some"
            )));
        }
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
        let mut facts = facts(&item);
        let snap = self.snapshot(&item).await?;
        if let Some(snap) = &snap {
            let ships = self.shipping(&item, snap).await?;
            facts.no_pr = ships.no_pr;
            facts.prs_left = ships.left;
            facts.repos = ships.repos.len();
        }
        // Before the queue opens Otto may still carry it on by itself; what it
        // cannot is told then ([`Self::carry_on`]).
        let interrupted = *self.open.borrow()
            && (snap.as_ref().and_then(|s| s.run.error_message.as_deref()))
                == Some(otto_flows::factory_hooks::INTERRUPTED);
        let cached = match snap {
            None if item.flow_run_id.is_some() => self.run_gone(&item, &facts).await?,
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
        // Any such change may free a slot; the store knows whether it did.
        let state = cached.derived.state;
        let rev = self.store.save_cache(id, &cached).await?;
        if item.flow_run_id.is_some() && item.state != state && !state.holds_slot() {
            self.pump_soon(&item.workspace_id);
        }
        if state == FactoryState::Done && item.state != state {
            self.drop_files(id).await;
        }
        let from = item.state;
        let item = self.store.item(id).await?;
        self.item_moved(&item, from, interrupted).await;
        self.emit(&item, rev, false);
        Ok(item)
    }

    /// The item's run was deleted: settle it and close what it asked.
    async fn run_gone(&self, item: &ItemRow, facts: &ItemFacts) -> Result<Cached> {
        if item.state.finished() {
            return Ok(item.cached.clone());
        }
        for gate in self.store.gates(&item.id).await? {
            if gate.gate.status == GateStatus::Open {
                (self.store)
                    .close_gate(
                        &gate.gate.id,
                        GateStatus::Expired,
                        None,
                        "Its run was cleaned up",
                    )
                    .await?;
            }
        }
        let derived = machine::derive_run_gone(&item.cached.derived, facts, Utc::now());
        (self.store)
            .log(&item.id, "otto", None, &derived.now, Some(derived.stage))
            .await?;
        Ok(Cached {
            derived,
            open_gates: 0,
            ..item.cached.clone()
        })
    }

    /// `item`, settled first when its run was deleted under it.
    pub(crate) async fn settled(&self, item: ItemRow) -> Result<ItemRow> {
        match &item.flow_run_id {
            Some(run) if !item.state.finished() && !self.store.run_exists(run).await? => {
                self.sync(&item.id).await
            }
            _ => Ok(item),
        }
    }

    /// Settle every item whose run was deleted, and every start nobody is
    /// making any more, which frees their slots.
    pub(crate) async fn settle_orphans(&self) {
        // Before that, they are the boot's.
        if *self.open.borrow() {
            match self.settle_claims().await {
                Ok(moved) => moved.iter().for_each(|wid| self.pump_soon(wid)),
                Err(error) => tracing::warn!(%error, "looking for Factory starts cut short"),
            }
        }
        for item in self.store.orphans().await.unwrap_or_default() {
            if let Err(error) = self.sync(&item).await {
                tracing::warn!(%item, %error, "settling a Factory item without its run");
            }
        }
    }

    async fn reconcile(
        &self,
        item: &ItemRow,
        facts: &ItemFacts,
        snap: &FlowRunSnapshot,
    ) -> Result<Cached> {
        let id = &item.id;
        let marks = mapping::decisions(snap, self.store.marks(id).await?);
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

    /// Tell viewers `item` changed.
    pub(crate) fn emit(&self, item: &ItemRow, rev: u64, deleted: bool) {
        let _ = self.ctx.events().send(Event::FactoryItemUpdated {
            workspace_id: item.workspace_id.clone(),
            item_id: item.id.clone(),
            rev,
            state: item.state.as_str().into(),
            deleted,
        });
    }

    async fn sync_runs(&self, runs: HashSet<Id>) {
        for run in runs {
            let items = self.store.items_for_run(&run).await.unwrap_or_default();
            if items.is_empty()
                && let Err(error) = self.run_moved(&run).await
            {
                tracing::warn!(%run, %error, "a flow run's notice");
            }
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

    /// Bring the start queue back once the boot recovery is over.
    fn open_after_boot(self: &Arc<Self>) {
        let (weak, flows) = (Arc::downgrade(self), self.flows().clone());
        tokio::spawn(async move {
            flows.booted().await;
            drop(flows);
            let Some(f) = weak.upgrade() else { return };
            // What was running was paused by the recovery just now.
            f.carry_on().await;
            f.resync_active().await;
            while let Err(error) = f.open_queues().await {
                tracing::warn!(%error, "bringing the Factory start queue back; trying again");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
    }

    /// Returns once runs may start; a conflict when the daemon's recovery
    /// takes too long to wait for.
    pub(crate) async fn opened(&self) -> Result<()> {
        let mut open = self.open.subscribe();
        let waited = tokio::time::timeout(BOOT_WAIT, open.wait_for(|open| *open)).await;
        waited
            .map(|_| ())
            .map_err(|_| Error::Conflict("Otto is still starting; try again in a moment".into()))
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
                f.open_after_boot();
            }
            let mut orphans = tokio::time::interval(ORPHANS);
            orphans.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                let mut runs = HashSet::new();
                let mut lagged = false;
                let event = tokio::select! {
                    event = rx.recv() => event,
                    _ = orphans.tick() => {
                        let Some(f) = weak.upgrade() else { break };
                        f.settle_orphans().await;
                        // An unarchived workspace, or a start that was missed.
                        for wid in f.store.queues().await.unwrap_or_default() {
                            f.pump_soon(&wid);
                        }
                        continue;
                    }
                };
                match event {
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
