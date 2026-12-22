//! The start queue: a workspace runs up to `max_running_items` items at once
//! and the oldest waiting one starts when a slot frees. The database holds
//! the queue and the claims (one atomic statement each), so a restart, two
//! items settling together or a second caller never start an item twice.

use std::collections::HashMap;
use std::sync::Arc;

use otto_core::domain::{User, WorkspaceRole};
use otto_core::event::Event;
use otto_core::{Error, Id, Result, new_id};
use otto_flows::types::StartThreadFlowReq;

use crate::service::{Factory, run_branch};
use crate::store::{ItemRow, StartAs};
use crate::types::*;

/// The queue as the summaries show it.
#[derive(Debug, Clone, Default)]
pub struct QueueView {
    pub positions: HashMap<Id, u32>,
    pub running: u32,
    pub max: u32,
    pub auto_start: bool,
    /// Runs may start: the daemon's boot recovery is over.
    pub open: bool,
    pub flow_names: HashMap<Id, String>,
    pub settings: FactorySettings,
}

impl QueueView {
    /// Why an item at `position` waits.
    pub fn reason(&self, position: u32) -> String {
        if !self.auto_start {
            "Automatic start is off for this workspace".into()
        } else if !self.open {
            "Otto is starting".into()
        } else if self.running >= self.max {
            format!(
                "Waiting for a free slot: {} of {} running",
                self.running, self.max
            )
        } else if position > 1 {
            format!("Waiting for {} ahead of it", position - 1)
        } else {
            "Starting next".into()
        }
    }
}

impl Factory {
    pub(crate) async fn queue_view(&self, wid: &Id) -> Result<QueueView> {
        let settings = self.store.settings(wid).await?;
        let waiting = self.store.waiting(wid).await?;
        let open = *self.open.borrow();
        Ok(QueueView {
            positions: waiting.into_iter().zip(1..).collect(),
            running: self.store.holding(wid).await?,
            max: settings.max_running_items,
            auto_start: settings.auto_start,
            open,
            flow_names: otto_flows::factory_hooks::flow_names(self.flows(), wid).await?,
            settings,
        })
    }

    /// Start what the free slots allow, oldest first. The starts run in their
    /// own tasks; `wait_for` one of them to answer a person with its run.
    /// Nothing starts before the daemon's own recovery is over.
    pub(crate) async fn pump(self: &Arc<Self>, wid: &Id, wait_for: Option<&str>) -> Result<()> {
        if !*self.open.borrow() {
            return Ok(());
        }
        let mut awaited = None;
        let mut claimed = false;
        loop {
            let settings = self.store.settings(wid).await?;
            if !settings.auto_start {
                break;
            }
            let run = self.new_run();
            let max = settings.max_running_items;
            let item = match self.store.claim_next(wid, &run, max).await {
                Ok(Some(item)) => item,
                none => {
                    self.started(&run);
                    none?;
                    break;
                }
            };
            claimed = true;
            let mine = wait_for == Some(item.as_str());
            let start = self.spawn_start(item, run);
            if mine {
                awaited = Some(start);
            }
        }
        if claimed {
            self.announce_queue(wid).await;
        }
        if let Some(start) = awaited {
            let _ = start.await;
        }
        Ok(())
    }

    /// [`Self::pump`] from a background follower.
    pub(crate) fn pump_soon(&self, wid: &Id) {
        let (Some(f), wid) = (self.me.upgrade(), wid.clone()) else {
            return;
        };
        tokio::spawn(async move {
            if let Err(error) = f.pump(&wid, None).await {
                tracing::warn!(%wid, %error, "starting queued Factory items");
            }
        });
    }

    /// Start this item now, whatever the limit.
    pub(crate) async fn start_now(self: &Arc<Self>, id: &str) -> Result<()> {
        self.opened().await?;
        let run = self.new_run();
        let claimed = self.store.claim(id, &run).await;
        if !matches!(claimed, Ok(true)) {
            self.started(&run);
            claimed?;
            return Err(Error::Conflict("the item already started".into()));
        }
        let item = self.store.item(id).await?;
        // Dropping the request must not stop a claimed start.
        let _ = self.spawn_start(item.id, run).await;
        self.announce_queue(&item.workspace_id).await;
        Ok(())
    }

    /// The id of a run about to be claimed, known as this process's own.
    fn new_run(&self) -> Id {
        let run = new_id();
        self.starting.lock().unwrap().insert(run.clone());
        run
    }

    fn started(&self, run: &str) {
        self.starting.lock().unwrap().remove(run);
    }

    fn spawn_start(self: &Arc<Self>, item: Id, run: Id) -> tokio::task::JoinHandle<()> {
        let f = self.clone();
        tokio::spawn(async move {
            if let Err(error) = f.start_claimed(&item, &run).await {
                tracing::warn!(%item, %error, "starting a Factory item");
            }
            f.started(&run);
        })
    }

    /// Start the claimed item's run. A refused start settles the item as
    /// failed (with the reason) and frees its slot for the next one.
    async fn start_claimed(self: &Arc<Self>, id: &str, run: &str) -> Result<()> {
        let item = self.store.item(id).await?;
        self.tell(&item, item.rev);
        match self.run_item(&item, run).await {
            Ok(flow) => {
                self.store.set_run(id, run).await?;
                let mut extras = item.extras.clone();
                extras.ran = Some(flow);
                self.store.set_extras(id, &extras).await?;
                (self.store)
                    .log(
                        id,
                        "otto",
                        None,
                        "Started the run",
                        Some(FactoryStage::Spec),
                    )
                    .await?;
                self.drop_files(id).await;
            }
            // The daemon is going down: the claim stays, and the next boot
            // puts the item back in the queue.
            Err(Error::Conflict(reason)) if reason == "the daemon is shutting down" => {
                return Ok(());
            }
            Err(error) => {
                // Its files stay: it can be tried again.
                let reason = otto_flows::plain_reason(&error.public_message());
                (self.store)
                    .settle_without_run(id, FactoryState::Failed, Some(reason.clone()))
                    .await?;
                (self.store)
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
        let item = self.sync(id).await?;
        if item.state.finished() {
            self.pump_soon(&item.workspace_id);
        }
        Ok(())
    }

    /// Who the item's run starts for, checked again now: they may have lost
    /// the workspace since they asked.
    async fn starter(&self, item: &ItemRow) -> Result<(User, StartAs)> {
        let who = item.starts_for();
        let gone = |_| Error::Forbidden("who asked for this item is no longer here".into());
        let user = (otto_state::UsersRepo::new(self.ctx.pool())
            .get(&who.user)
            .await)
            .map_err(gone)?;
        if user.disabled {
            return Err(gone(Error::Unauthorized));
        }
        (self.ctx.flows_ctx().roles())
            .check(&user, &item.workspace_id, WorkspaceRole::Editor)
            .await?;
        let grants = otto_state::GrantsRepo::new(self.ctx.pool());
        let agents = grants
            .capability_of(&user, otto_core::domain::Feature::Agents)
            .await?;
        if agents < otto_core::domain::Capability::Edit {
            return Err(Error::Forbidden(
                "who asked may no longer run agents".into(),
            ));
        }
        Ok((user, who))
    }

    async fn run_item(&self, item: &ItemRow, run: &str) -> Result<FlowRef> {
        let (user, who) = self.starter(item).await?;
        let settings = self.store.settings(&item.workspace_id).await?;
        let choices = crate::plan::choices_of(item);
        let (flow, _) = self
            .flow_of(&item.workspace_id, &settings, &choices)
            .await?;
        let by = otto_flows::factory_hooks::StartBy {
            person: who.person,
            human: who.human,
            picked: item.picked().map(str::to_string),
            run_id: Some(run.to_string()),
            layers: Some(Box::new(choices.layers(&settings))),
        };
        let cwd = self.item_folder(item, who.human).await?;
        let req = StartThreadFlowReq {
            base: self.start_base(item, &cwd).await?,
            preset_id: flow.id.clone(),
            title: Some(item.title.clone()),
            prompt: item.request.clone(),
            cwd,
            skills: item.extras.skills.clone(),
            external_links: links_of(item.source.url.as_deref(), &item.extras.links),
            instructions: item.extras.instructions.clone(),
            attachments: self.load_files(item).await?,
            branch: Some(run_branch(&item.key())),
            ..StartThreadFlowReq::default()
        };
        self.flows()
            .start_with(item.workspace_id.clone(), user.id, req, by)
            .await?;
        Ok(crate::plan::flow_ref(&flow))
    }

    /// The item's folder, held to the start route's rule again now.
    pub(crate) async fn item_folder(&self, item: &ItemRow, human: bool) -> Result<String> {
        let path = match (item.picked(), &item.repo_id) {
            (Some(picked), _) => picked.to_string(),
            (None, Some(repo)) => {
                let git = (self.ctx.flows_ctx().git())
                    .ok_or_else(|| Error::Conflict("repositories are not available here".into()))?;
                let repo = git.store().get_repo(repo).await?;
                if repo.workspace_id != item.workspace_id {
                    return Err(Error::NotFound("repository".into()));
                }
                repo.path
            }
            (None, None) => return Err(Error::Conflict("the item has no repository".into())),
        };
        let reach = otto_flows::factory_hooks::Reach {
            registered: human,
            picked: item.picked(),
        };
        let cwd = otto_flows::factory_hooks::checkout_scope(
            self.flows(),
            &item.workspace_id,
            &path,
            &reach,
        )
        .await?;
        // A folder the person picked must still be that very folder.
        if item.picked().is_some_and(|picked| picked != cwd) {
            return Err(Error::Conflict(
                "the picked folder changed since the item was created".into(),
            ));
        }
        Ok(cwd)
    }

    fn tell(&self, item: &ItemRow, rev: u64) {
        let _ = self.ctx.events().send(Event::FactoryItemUpdated {
            workspace_id: item.workspace_id.clone(),
            item_id: item.id.clone(),
            rev,
            deleted: false,
        });
    }

    /// Tell viewers the waiting items moved up (or wait for another reason).
    pub(crate) async fn announce_queue(&self, wid: &Id) {
        for id in self.store.waiting(wid).await.unwrap_or_default() {
            if let Ok(rev) = self.store.touch(&id).await
                && let Ok(item) = self.store.item(&id).await
            {
                self.tell(&item, rev);
            }
        }
    }

    /// Boot, once the daemon's recovery is over: finish or give back the
    /// starts a stop cut short, then fill the free slots.
    pub(crate) async fn open_queues(self: &Arc<Self>) -> Result<()> {
        for (item, run) in self.store.claimed().await? {
            if self.starting.lock().unwrap().contains(&run) {
                continue;
            }
            match self.flows().snapshot(&run).await {
                Ok(_) => {
                    self.store.set_run(&item, &run).await?;
                }
                Err(Error::NotFound(_)) => {
                    self.store.requeue(&item).await?;
                }
                Err(error) => {
                    tracing::warn!(%item, %error, "reading a cut-short start");
                    continue;
                }
            }
            if let Err(error) = self.sync(&item).await {
                tracing::warn!(%item, %error, "syncing a cut-short start");
            }
        }
        self.sweep_files().await;
        self.open.send_replace(true);
        for wid in self.store.queues().await? {
            if let Err(error) = self.pump(&wid, None).await {
                tracing::warn!(%wid, %error, "starting queued Factory items");
            }
        }
        Ok(())
    }
}

/// The source's link first, then the person's, each once.
pub(crate) fn links_of(source: Option<&str>, links: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for link in source.into_iter().chain(links.iter().map(String::as_str)) {
        let link = link.trim();
        if !link.is_empty() && !out.iter().any(|l| l == link) {
            out.push(link.to_string());
        }
    }
    out
}
