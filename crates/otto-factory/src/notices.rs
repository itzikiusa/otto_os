//! Notification-center notices: an item (or a flow run no item stands for)
//! needs its person, or failed. One row per item, refreshed when it needs
//! them again and marked read when it moves on. They carry the title and a
//! fixed sentence, never what an agent or a person wrote.

use std::collections::HashMap;
use std::sync::Mutex;

use otto_core::domain::{
    Capability, Feature, Notice, NoticeAction, NoticeKind, NoticeSeverity, WorkspaceRole,
};
use otto_core::event::Event;
use otto_core::{Error, Id, Result};
use otto_flows::types::RunStatus;
use otto_state::{GrantsRepo, NewNotice, NoticeAccess, NotificationsRepo, UsersRepo};

use crate::service::Factory;
use crate::store::ItemRow;
use crate::types::{FactoryState, GateKind, GateStatus};

/// The last notice-worthy status seen of each run without an item. Only a
/// shortcut past [`Factory::current`], so it is emptied when it is full.
#[derive(Default)]
pub(crate) struct SeenRuns(Mutex<HashMap<Id, RunStatus>>);

const SEEN: usize = 512;

impl SeenRuns {
    /// Note `status`; what it was before, if known.
    fn see(&self, run: &Id, status: RunStatus) -> Option<RunStatus> {
        let mut seen = self.0.lock().unwrap();
        if seen.len() >= SEEN && !seen.contains_key(run) {
            seen.clear();
        }
        seen.insert(run.clone(), status)
    }

    fn forget(&self, run: &Id) {
        self.0.lock().unwrap().remove(run);
    }
}

/// What a notice is about.
struct About<'a> {
    key: String,
    route: String,
    workspace: &'a Id,
    /// Who sees it, and nobody else.
    owner: &'a Id,
}

fn of_item(item: &ItemRow) -> About<'_> {
    About {
        key: format!("factory:item:{}", item.id),
        route: format!("factory/{}", item.id),
        workspace: &item.workspace_id,
        owner: &item.created_by,
    }
}

/// Why the item needs its person, by the gate it waits on.
fn need(gate: Option<GateKind>) -> &'static str {
    match gate {
        Some(GateKind::Question) => "It has a question for you.",
        Some(GateKind::ApprovePlan) => "Its plan waits for your approval.",
        Some(GateKind::Finding) => "A review finding needs your decision.",
        Some(GateKind::CheckDecision) => "A check needs your decision.",
        Some(GateKind::Permission) => "An agent needs your permission to run a command.",
        Some(GateKind::Wait) => "Something runs long. Decide whether to keep waiting.",
        Some(GateKind::Conflict) => "Its changes conflict with others.",
        Some(GateKind::Limit) => "The provider's usage limit stopped it.",
        Some(GateKind::OpenPr) => "It is ready for a pull request.",
        Some(GateKind::Resume) => "It is paused. Resume it to go on.",
        _ => "It waits for you.",
    }
}

/// The workspace's start queue as a whole.
fn of_queue<'a>(workspace: &'a Id, owner: &'a Id) -> About<'a> {
    About {
        key: format!("factory:queue:{workspace}"),
        route: "factory".into(),
        workspace,
        owner,
    }
}

fn asks(state: FactoryState) -> bool {
    matches!(
        state,
        FactoryState::NeedsYou | FactoryState::Waiting | FactoryState::Failed
    )
}

impl Factory {
    fn notices(&self) -> NotificationsRepo {
        NotificationsRepo::new(self.ctx.pool())
    }

    /// `item` went from state `from` to its state now, or a start of it just
    /// failed (`from` = queued). `interrupted`: a daemon restart paused it.
    pub(crate) async fn item_moved(&self, item: &ItemRow, from: FactoryState, interrupted: bool) {
        let about = of_item(item);
        let interrupted = interrupted && item.state == FactoryState::Paused;
        let told = if !asks(item.state) && !interrupted {
            self.withdraw(&about).await
        } else if from == item.state {
            Ok(())
        } else {
            self.tell_item(about, item, interrupted).await
        };
        if let Err(error) = told {
            tracing::warn!(item = %item.id, %error, "a Factory notice");
        }
    }

    async fn tell_item(&self, about: About<'_>, item: &ItemRow, interrupted: bool) -> Result<()> {
        let name = format!("{} “{}”", item.key(), item.title);
        if item.state == FactoryState::Failed {
            let body = "Open it to see why and to try again.";
            let title = format!("{name} failed");
            return self.post(about, NoticeSeverity::Error, title, body).await;
        }
        let body = if interrupted {
            "Otto restarted while it ran. Resume it to go on."
        } else {
            let gates = self.store.gates(&item.id).await?;
            let open = gates.iter().find(|g| g.gate.status == GateStatus::Open);
            need(open.map(|g| g.gate.kind))
        };
        let title = format!("{name} needs you");
        self.post(about, NoticeSeverity::Warn, title, body).await
    }

    /// A flow run changed that no item stands for.
    pub(crate) async fn run_moved(&self, run: &Id) -> Result<()> {
        let Some(row) = self.store.run_without_item(run).await? else {
            return Ok(());
        };
        let about = About {
            key: format!("factory:run:{run}"),
            route: format!("factory/run/{run}"),
            workspace: &row.workspace_id,
            owner: &row.created_by,
        };
        let failed = row.status == RunStatus::Failed;
        if !failed && row.status != RunStatus::WaitingInput {
            self.seen_runs.forget(run);
            return self.withdraw(&about).await;
        }
        let seen = self.seen_runs.see(run, row.status);
        let (severity, title, body) = if failed {
            let title = format!("Flow run “{}” failed", row.title);
            let body = "Open it to see why and to try again.";
            (NoticeSeverity::Error, title, body)
        } else {
            let title = format!("Flow run “{}” needs you", row.title);
            (NoticeSeverity::Warn, title, need(Some(GateKind::Question)))
        };
        // Told before, by this process or the one before it.
        if seen == Some(row.status)
            || (seen.is_none()
                && (self.current(&about).await?).is_some_and(|n| n.severity == severity))
        {
            return Ok(());
        }
        self.post(about, severity, title, body).await
    }

    async fn current(&self, about: &About<'_>) -> Result<Option<Notice>> {
        self.notices().by_source_key(&about.key, about.owner).await
    }

    /// Starts of the workspace's items fail whatever the item: tell the
    /// person whose item met it first.
    pub(crate) async fn tell_hold(&self, item: &ItemRow) {
        let about = of_queue(&item.workspace_id, &item.created_by);
        let title = "Factory work is waiting".to_string();
        let body = "Otto could not start the next item. It keeps trying; open Factory to see why.";
        match self.post(about, NoticeSeverity::Warn, title, body).await {
            Ok(()) => self.holds.told(&item.workspace_id, &item.created_by),
            Err(error) => tracing::warn!(item = %item.id, %error, "a Factory notice"),
        }
    }

    pub(crate) async fn untell_hold(&self, wid: &Id, user: &Id) {
        if let Err(error) = self.withdraw(&of_queue(wid, user)).await {
            tracing::warn!(%wid, %error, "a Factory notice");
        }
    }

    /// Whether `about`'s person may still open it: they may have left the
    /// workspace, or lost Agents, since they asked for the work.
    async fn may_see(&self, about: &About<'_>) -> Result<bool> {
        let user = match UsersRepo::new(self.ctx.pool()).get(about.owner).await {
            Err(Error::NotFound(_)) => return Ok(false),
            user => user?,
        };
        let roles = self.ctx.flows_ctx().roles();
        if user.disabled
            || (roles
                .check(&user, about.workspace, WorkspaceRole::Viewer)
                .await)
                .is_err()
        {
            return Ok(false);
        }
        let agents = GrantsRepo::new(self.ctx.pool())
            .capability_of(&user, Feature::Agents)
            .await?;
        Ok(user.is_root || agents >= Capability::View)
    }

    async fn post(
        &self,
        about: About<'_>,
        severity: NoticeSeverity,
        title: String,
        body: &str,
    ) -> Result<()> {
        if !self.may_see(&about).await? {
            return Ok(());
        }
        let user_id = Some(about.owner.clone());
        let new = NewNotice {
            kind: NoticeKind::System,
            severity,
            title,
            body: body.into(),
            source_key: Some(about.key),
            action: Some(NoticeAction::OpenRoute {
                route: about.route,
                workspace_id: Some(about.workspace.clone()),
            }),
            user_id: user_id.clone(),
        };
        let notice = self.notices().create(new).await?;
        let _ = (self.ctx.events()).send(Event::Notification { notice, user_id });
        Ok(())
    }

    /// It moved on: what was told is not news any more.
    async fn withdraw(&self, about: &About<'_>) -> Result<()> {
        if let Some(notice) = self.current(about).await?.filter(|n| !n.read) {
            let owner = NoticeAccess::User(about.owner.clone());
            self.notices().mark_read(&notice.id, &owner).await?;
            self.notices_changed(about.owner);
        }
        Ok(())
    }

    /// The item was deleted, so its notice opens nothing.
    pub(crate) async fn drop_notice(&self, item: &ItemRow) -> Result<()> {
        if let Some(notice) = self.current(&of_item(item)).await? {
            let owner = NoticeAccess::User(item.created_by.clone());
            self.notices().dismiss(&notice.id, &owner).await?;
            self.notices_changed(&item.created_by);
        }
        Ok(())
    }

    fn notices_changed(&self, owner: &Id) {
        let user_id = owner.clone();
        let _ = (self.ctx.events()).send(Event::NotificationsChanged { user_id });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runs_seen_are_bounded() {
        let seen = SeenRuns::default();
        for n in 0..SEEN * 3 {
            assert_eq!(seen.see(&format!("run-{n}"), RunStatus::Failed), None);
        }
        assert!(seen.0.lock().unwrap().len() <= SEEN);
        let last = format!("run-{}", SEEN * 3 - 1);
        let before = seen.see(&last, RunStatus::WaitingInput);
        assert_eq!(before, Some(RunStatus::Failed));
        seen.forget(&last);
        assert_eq!(seen.see(&last, RunStatus::Failed), None);
    }
}
