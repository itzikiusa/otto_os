//! Running an item again: what a restart cut short is carried on by itself
//! when that is safe, and a stopped or failed item starts over.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use otto_core::{Error, Id, Result};
use otto_flows::factory_hooks::{self as hooks, RepoPullRequest};
use otto_flows::types::*;

use crate::place::Asker;
use crate::service::Factory;
use crate::store::{ItemRow, StartAs};
use crate::types::{FactoryState, PausedBy};

/// A run cut short twice within this time may be what takes the daemon down:
/// the second time its person decides.
const SETTLES: Duration = Duration::from_secs(10 * 60);

/// What can still be sent of a finished run.
#[derive(Debug, Default)]
pub(crate) struct Shipping {
    /// Why no pull request can be opened, when none was.
    pub no_pr: Option<String>,
    /// How many repositories can get a pull request and have none yet.
    pub left: usize,
    pub repos: Vec<RepoPullRequest>,
}

impl Factory {
    /// Boot, once: resume the runs the restart paused, through the ordinary
    /// resume, when nobody has to decide anything first. The others are told.
    pub(crate) async fn carry_on(&self) {
        for wid in self.store.cut_short().await.unwrap_or_default() {
            if let Err(error) = self.carry_on_in(&wid).await {
                tracing::warn!(%wid, %error, "carrying on what a restart cut short");
            }
        }
    }

    async fn carry_on_in(&self, wid: &Id) -> Result<()> {
        let max = self.store.settings(wid).await?.max_running_items as usize;
        let holders = self.store.holders(wid).await?;
        let mut cut = Vec::new();
        for item in &holders {
            let snap = self.snapshot(item).await?;
            // One an earlier restart left to its person still waits for them.
            let now = |s: &FlowRunSnapshot| self.flows().cut_by_this_restart(&s.run.id);
            if let Some(snap) = snap.filter(|s| interrupted(s) && now(s)) {
                cut.push((item, snap));
            }
        }
        // The others hold their slots already.
        let mut free = max.saturating_sub(holders.len() - cut.len());
        for (item, snap) in cut {
            let why_not = match free {
                0 => Some("more items are running than the workspace allows".to_string()),
                _ => self.unsafe_to_resume(item, &snap).await,
            };
            let resumed = match why_not {
                Some(why) => Err(Error::Conflict(why)),
                None => self.resume_cut(item).await,
            };
            let Err(error) = resumed else {
                free -= 1;
                continue;
            };
            let why = otto_flows::plain_reason(&error.public_message());
            let text = format!("Otto restarted and did not carry it on by itself. {why}");
            self.store.log(&item.id, "otto", None, &text, None).await?;
            let item = self.sync(&item.id).await?;
            self.item_moved(&item, FactoryState::Running, true).await;
        }
        Ok(())
    }

    /// Why a person must resume `item`; `None` when Otto may.
    async fn unsafe_to_resume(&self, item: &ItemRow, snap: &FlowRunSnapshot) -> Option<String> {
        let run = &snap.run;
        let asked = |q: &ThreadFlowQuestion| q.blocking && q.status == QuestionStatus::Open;
        if snap.questions.iter().any(asked) {
            return Some("it has a question for you".into());
        }
        let recent = |at: DateTime<Utc>| (Utc::now() - at).to_std().is_ok_and(|age| age < SETTLES);
        if item.extras.carried_on_at.is_some_and(recent) {
            return Some("it was cut short twice in a few minutes".into());
        }
        if run.branch.is_none() && !run.config.read_only {
            return Some("it works in your own folder, which may have changed".into());
        }
        // Several repositories side by side have no `.git` above them.
        let mut trees: Vec<&String> = (run.branches.iter())
            .filter(|b| !b.repo.is_empty())
            .flat_map(|b| &b.worktree_path)
            .collect();
        if trees.is_empty() {
            trees.extend(&run.worktree_path);
        }
        for tree in trees {
            if !tokio::fs::try_exists(Path::new(tree).join(".git"))
                .await
                .unwrap_or(false)
            {
                return Some("its own copy of the repository is gone".into());
            }
        }
        let starter = self.starter(item).await.err()?;
        Some(otto_flows::plain_reason(&starter.public_message()))
    }

    async fn resume_cut(&self, item: &ItemRow) -> Result<()> {
        // Before the resume: a crash between the two must not loop.
        let mut extras = item.extras.clone();
        extras.carried_on_at = Some(Utc::now());
        self.store.set_extras(&item.id, &extras).await?;
        self.resume_run(item).await?;
        let text = "Otto restarted and carried it on";
        self.store.log(&item.id, "otto", None, text, None).await?;
        self.sync(&item.id).await?;
        Ok(())
    }

    /// Run a stopped or failed item again from its request, in a run and on a
    /// branch of its own. The old run stays among the earlier ones.
    pub(crate) async fn start_over(
        self: &Arc<Self>,
        item: &ItemRow,
        who: Asker<'_>,
        name: Option<&str>,
    ) -> Result<()> {
        let start_as = StartAs {
            user: who.user.id.clone(),
            person: who.person,
            human: who.human,
        };
        // Not while the stop is still being recorded: it would settle the item
        // again.
        let one = self.locks.lock(&item.id).await;
        let reset = self.store.start_over(&item.id, &start_as).await?;
        drop(one);
        if !reset {
            return Err(Error::Conflict(
                "only a stopped or failed item starts over".into(),
            ));
        }
        if let Some(run) = &item.flow_run_id {
            // A failed run keeps its worktree for Continue, which is over now.
            let cancel = ControlFlowReq {
                action: ControlAction::Cancel,
                step_key: None,
                reason: None,
                adopt_reply: false,
            };
            if item.state == FactoryState::Failed
                && let Err(error) = self.flows().control(run, cancel).await
            {
                tracing::debug!(%run, %error, "settling the run an item left");
            }
        }
        let branch = item
            .flow_run_id
            .as_ref()
            .map_or("", |_| "; what the earlier run made is still on its branch");
        let text = format!("Started over from the request{branch}");
        (self.store).log(&item.id, "you", name, &text, None).await?;
        self.sync(&item.id).await?;
        self.announce_queue(&item.workspace_id).await;
        self.pump(&item.workspace_id, Some(&item.id)).await
    }

    /// The pull requests the item's finished run can still get, for the person
    /// it runs for; nothing when it is not the time to ask.
    pub(crate) async fn shipping(
        &self,
        item: &ItemRow,
        snap: &FlowRunSnapshot,
    ) -> Result<Shipping> {
        let run = &snap.run;
        if run.status != RunStatus::Completed || run.config.read_only || item.folder.is_some() {
            return Ok(Shipping::default());
        }
        let no = |why: &str| Shipping {
            no_pr: Some(why.into()),
            ..Shipping::default()
        };
        let users = otto_state::UsersRepo::new(self.ctx.pool());
        let Ok(user) = users.get(&item.starts_for().user).await else {
            return Ok(match run.pull_requests.is_empty() {
                true => no("Who asked for this item is no longer here"),
                false => Shipping::default(),
            });
        };
        let repos = hooks::pull_requests(self.ctx.flows_ctx(), &user, &run.id).await?;
        let left = (repos.iter())
            .filter(|r| !r.opened && r.reason.is_none())
            .count();
        let no_pr = match repos.as_slice() {
            _ if left > 0 || !run.pull_requests.is_empty() => None,
            [] if run.branches.is_empty() => Some(
                "The folder is not in Git, so there is no repository to open a pull request in"
                    .into(),
            ),
            [] => Some("The run changed no files".into()),
            [one] => one.reason.clone(),
            all => {
                let each =
                    |r: &RepoPullRequest| Some(format!("{}: {}", r.name, r.reason.as_deref()?));
                Some(all.iter().filter_map(each).collect::<Vec<_>>().join(". "))
            }
        };
        Ok(Shipping { no_pr, left, repos })
    }
}

fn interrupted(snap: &FlowRunSnapshot) -> bool {
    snap.run.status == RunStatus::Paused
        && snap.run.error_message.as_deref() == Some(hooks::INTERRUPTED)
}

/// Slots taken by items that work, and by items that wait for their person.
pub(crate) fn split_slots(holders: &[ItemRow]) -> (usize, usize) {
    let waits = |item: &&ItemRow| {
        item.state == FactoryState::NeedsYou
            || (item.cached.derived.paused_by).is_some_and(PausedBy::asks)
    };
    let waiting = holders.iter().filter(waits).count();
    (holders.len() - waiting, waiting)
}
