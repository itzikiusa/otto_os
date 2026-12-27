//! otto-remote-work — run a command on another Mac that runs Otto
//! (docs/features/remote-work.md).
//!
//! Two sides, one crate, because both must agree on every byte:
//!
//! * the **worker** ([`worker`], [`proc`]) is off until a person turns on "Let
//!   this Mac run work", and serves [`wire`], the only routes a worker token
//!   opens;
//! * the **sender** ([`control`], [`send`], [`remote`]) snapshots a repository,
//!   sends what changed, and follows the run.
//!
//! [`pair`] brings them together, [`ident`] pins the certificate,
//! [`confine`] keeps every path inside its folder, and [`routes`] is what the
//! person's Otto shows. The token is a right to run commands: it is of its own
//! kind, no other route accepts it, and [`wire`] accepts nothing else.
//!
//! [`screen`] is a right of its own: to see and control the other Mac. The two
//! apps do that between them; this crate decides who may, and hands them the key.

pub mod apps;
pub mod bonjour;
pub mod confine;
pub mod control;
pub mod ident;
pub mod job_git;
pub mod pair;
pub mod places;
pub mod proc;
pub mod remote;
pub mod routes;
pub mod screen;
pub mod send;
pub mod store;
pub mod types;
pub mod wire;
pub mod worker;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashSet};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use otto_core::auth::BoxFuture;
use otto_core::secrets::{delete_async, SecretStore};
use otto_core::{Error, Id, Result};
use otto_state::{DbPool, NewAuditEntry};

pub use routes::{protected_router, restart_impact};
pub use wire::public_router;

use crate::pair::{Asked, Asker};
use crate::screen::{ControlChange, DesktopApp, Screens};
use crate::store::{ClientRow, ControlRow, HostRow, Rights, Store};
use crate::types::{
    AllowedClient, Asking, FolderKind, HostFolder, HostJob, HostView, Load, Nearby, Outline,
    PendingClient,
};

/// How this daemon is reached from the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    pub certificate_pem: String,
    pub fingerprint: String,
    pub addresses: Vec<String>,
}

/// What an error says, without its kind in front ("conflict: …"). Runs and
/// computers show it as a sentence, on this Mac and on the other one.
pub(crate) fn said(e: &Error) -> String {
    match e {
        Error::NotFound(m)
        | Error::Forbidden(m)
        | Error::Conflict(m)
        | Error::Invalid(m)
        | Error::PayloadTooLarge(m)
        | Error::UnsupportedMedia(m)
        | Error::Upstream(m) => m.clone(),
        Error::Unauthorized | Error::Internal(_) => e.public_message(),
    }
}

/// What the daemon provides.
pub trait Host: Send + Sync + 'static {
    /// The TLS network listener, `None` while it is off.
    fn listener(&self) -> Option<Listener>;
    /// The ports of this Otto and those set aside for its services, also when
    /// nothing listens there now; a job may not connect to them. What Otto and
    /// its children have open when the job starts is added to these.
    fn own_ports(&self) -> Vec<u16>;
    fn computer_name(&self) -> String;
    fn home(&self) -> PathBuf;
    fn load(&self) -> BoxFuture<'_, Load>;
    /// The person's login shell environment (jobs get a listed part of it).
    fn tool_env(&self) -> BoxFuture<'_, BTreeMap<String, String>>;
    /// Something listed here changed: open windows read it again.
    fn changed(&self);
    /// A computer waits for an answer on this Mac: tell the person. `control`:
    /// this Mac may be controlled, so Rooms is where they answer.
    fn asked(&self, client: &str, control: bool) -> BoxFuture<'_, ()>;
    /// Whether the network listener is turned on. It serves from the next start
    /// of Otto on ([`Self::listener`]).
    fn network_on(&self) -> BoxFuture<'_, bool>;
    /// Turn it on, for `user`.
    fn turn_network_on(&self, user: &str) -> BoxFuture<'_, Result<()>>;
    /// Whether Tailscale reaches `ip` without a relay; None when it cannot tell.
    fn tailnet_direct(&self, ip: IpAddr) -> BoxFuture<'_, Option<bool>>;
    /// For what happens outside a request: the end of a session.
    fn audit(&self, entry: NewAuditEntry) -> BoxFuture<'_, ()>;
}

/// What the host (otto-server) hands the routes.
pub trait RemoteWorkCtx: Send + Sync + 'static {
    fn remote_work(&self) -> &Arc<RemoteWork>;
    fn audit(&self, entry: NewAuditEntry) -> BoxFuture<'_, ()>;
}

/// Both sides, for one daemon.
pub struct RemoteWork {
    pub(crate) store: Store,
    pub(crate) host: Arc<dyn Host>,
    secrets: Arc<dyn SecretStore>,
    pub(crate) worker: Arc<worker::Worker>,
    pub(crate) control: Arc<control::Control>,
    pub(crate) asked: Asked,
    pub(crate) asker: Arc<Asker>,
    pub(crate) screens: Arc<Screens>,
    /// What is announced now, and the process that does it.
    announced: Mutex<Option<(Listener, bonjour::Announcement)>>,
}

impl RemoteWork {
    pub fn new(
        pool: DbPool,
        data_dir: PathBuf,
        secrets: Arc<dyn SecretStore>,
        host: Arc<dyn Host>,
        app: Arc<dyn DesktopApp>,
    ) -> Arc<Self> {
        let store = Store::new(pool);
        let worker = worker::Worker::new(store.clone(), data_dir.clone(), host.clone());
        let control = control::Control::new(store.clone(), data_dir, secrets.clone(), host.clone());
        Arc::new(Self {
            screens: Screens::new(store.clone(), host.clone(), control.clone(), app),
            worker,
            control,
            asked: Asked::new(store.clone(), host.clone()),
            asker: Asker::new(store.clone(), host.clone(), secrets.clone()),
            announced: Mutex::default(),
            store,
            host,
            secrets,
        })
    }

    /// Once, when the daemon runs: pick up what went on without it.
    pub async fn run(self: Arc<Self>) {
        // It ends with this one: the daemon stops both by dropping it.
        let app = self.screens.clone().run();
        let work = self.look_after_work();
        tokio::join!(app, work);
    }

    async fn look_after_work(&self) {
        for (what, r) in [
            ("jobs", self.worker.resume().await),
            ("runs", self.control.resume().await),
        ] {
            if let Err(e) = r {
                tracing::error!(error = %e, "remote work: could not pick up {what}");
            }
        }
        let mut round = 0u32;
        loop {
            // The network listener starts after this, and may stop later.
            self.announce().await;
            if round.is_multiple_of(6 * 60 * 2) {
                self.tidy_up().await;
            }
            round = round.wrapping_add(1);
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    }

    async fn tidy_up(&self) {
        match self.store.purge().await {
            Ok((runs, jobs)) => {
                self.control.forget(&runs).await;
                self.worker.forget_jobs(&jobs).await;
            }
            Err(e) => tracing::warn!(error = %e, "remote work: could not tidy up"),
        }
    }

    /// Be findable while this Mac runs work or may be controlled, and only then.
    async fn announce(&self) {
        let on = (self.store.host().await.enabled && proc::supported())
            || self.store.control().await.enabled;
        let want = self.host.listener().filter(|_| on);
        let mut now = self.announced.lock().unwrap_or_else(|e| e.into_inner());
        if now.as_ref().map(|(l, _)| l) == want.as_ref() {
            return;
        }
        *now = want.and_then(|l| {
            let a = bonjour::announce(&self.host.computer_name(), l.port, &l.fingerprint)?;
            Some((l, a))
        });
    }

    pub async fn host_view(&self, can_manage: bool) -> Result<HostView> {
        let row = self.store.host().await;
        let listener = self.host.listener();
        let clients = self.store.clients().await?;
        let name = |id: &str| {
            clients
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.name.clone())
                .unwrap_or_default()
        };
        Ok(HostView {
            control: self.screens.view().await,
            supported: proc::supported(),
            enabled: row.enabled,
            can_manage,
            max_jobs: row.max_jobs,
            cpu_limit: row.cpu_limit,
            cores: worker::cores(),
            name: self.host.computer_name(),
            fingerprint: listener.as_ref().map(|l| l.fingerprint.clone()),
            addresses: listener.map(|l| l.addresses).unwrap_or_default(),
            pending: self
                .store
                .open_pairings()
                .await?
                .into_iter()
                .filter_map(|p| {
                    Some(PendingClient {
                        code: p.code?,
                        id: p.id,
                        name: p.client_name,
                        peer_ip: p.peer_ip,
                        expires_at: p.expires_at,
                    })
                })
                .collect(),
            jobs: self
                .store
                .open_jobs()
                .await?
                .into_iter()
                .map(|j| HostJob {
                    client_name: name(&j.client_id),
                    id: j.id,
                    repo_name: j.repo_name,
                    command: j.command,
                    state: j.state,
                    created_at: j.created_at,
                    started_at: j.started_at,
                })
                .collect(),
            clients: clients
                .iter()
                .cloned()
                .map(|c| AllowedClient {
                    id: c.id,
                    name: c.name,
                    created_at: c.created_at,
                    last_seen_at: c.last_seen_at,
                    last_ip: c.last_ip,
                    can_work: c.can_work,
                    can_control: c.can_control,
                })
                .collect(),
        })
    }

    /// Turn this Mac into a worker, or stop: running commands end with it.
    pub async fn set_host(&self, next: HostRow) -> Result<()> {
        if next.enabled && !proc::supported() {
            return Err(Error::Conflict(
                "commands are confined with the macOS sandbox, which is not available here".into(),
            ));
        }
        self.store.set_host(next).await?;
        if !next.enabled {
            self.deny_unless_open().await?;
            let why = format!("{} stopped running work", self.host.computer_name());
            self.worker.stop_all(None, &why).await?;
        }
        self.announce().await;
        self.worker.kick();
        self.host.changed();
        Ok(())
    }

    /// Nobody can be let in any more: whoever waits gets a "no".
    async fn deny_unless_open(&self) -> Result<()> {
        if self.store.host().await.enabled || self.store.control().await.enabled {
            return Ok(());
        }
        self.store.deny_open_pairings().await
    }

    /// Change whether and what other Macs control here.
    pub async fn set_control(&self, change: ControlChange, user: &str) -> Result<ControlRow> {
        let now = self.screens.set(change, user).await?;
        if !now.enabled {
            self.deny_unless_open().await?;
        }
        self.announce().await;
        self.host.changed();
        Ok(now)
    }

    /// Give or take the rights of a computer; what it may not do any more ends.
    pub async fn set_client_rights(
        &self,
        id: &str,
        work: Option<bool>,
        control: Option<bool>,
    ) -> Result<(ClientRow, Rights)> {
        let (client, now) = self.screens.set_client_rights(id, work, control).await?;
        if client.can_work && !now.work {
            let why = format!(
                "{} took the right to run commands back",
                self.host.computer_name()
            );
            self.worker.stop_all(Some(id), &why).await?;
        }
        self.host.changed();
        Ok((client, now))
    }

    /// Take every right of a computer here, and end what it does.
    pub async fn remove_client(&self, id: &str) -> Result<String> {
        // The token first: from here on nothing new comes in.
        let name = self
            .store
            .remove_client(id)
            .await?
            .ok_or_else(|| Error::NotFound("this computer is not in the list".into()))?;
        self.screens
            .end_client(id, "This computer was removed on that Mac.");
        self.worker.forget_client(id).await?;
        self.host.changed();
        Ok(name)
    }

    /// Forget a computer this Mac sent work to. It is told, when it answers.
    pub async fn remove_computer(&self, id: &str) -> Result<String> {
        let row = self
            .store
            .computer(id)
            .await?
            .ok_or_else(|| Error::NotFound("this computer is not in the list".into()))?;
        let open = self.control.open_on(id).await?;
        if open > 0 {
            return Err(Error::Conflict(format!(
                "{open} of your runs go on there: cancel them first"
            )));
        }
        self.screens.close_all_there(id);
        if let Ok(remote) = self.control.remote(&row).await {
            let _ = remote.leave().await;
        }
        self.store.remove_computer(id).await?;
        delete_async(&self.secrets, &row.token_ref).await?;
        self.host.changed();
        Ok(row.name)
    }

    /// Everything remote work keeps on this Mac's disk, the largest first.
    pub async fn disk(&self) -> Result<Vec<HostFolder>> {
        let mut out = self.worker.disk().await?;
        out.extend(self.control.disk().await?);
        out.sort_by_key(|f| std::cmp::Reverse(f.bytes));
        Ok(out)
    }

    /// Delete one folder of the list, or every one that is not in use.
    pub async fn clean(&self, one: Option<(FolderKind, String, String)>) -> Result<()> {
        match one {
            Some((FolderKind::Snapshot, _, repo)) => self.control.clean(Some(&repo)).await,
            Some(one) => self.worker.clean(Some(one)).await,
            None => {
                self.worker.clean(None).await?;
                self.control.clean(None).await
            }
        }
    }

    /// What a run from `folder` would send, for the card a person approves an
    /// agent's run on.
    pub async fn outline(&self, folder: &str) -> Result<Outline> {
        self.control.outline(folder).await
    }

    pub async fn ask(
        &self,
        address: &str,
        fingerprint: Option<&str>,
        name: Option<&str>,
        by: &str,
    ) -> Result<Asking> {
        self.asker.ask(address, fingerprint, name, by).await
    }

    /// Macs on this network that run work or may be controlled, without this one.
    pub async fn nearby(&self) -> Result<Vec<Nearby>> {
        let own = self.host.listener().map(|l| l.fingerprint);
        let own = own.and_then(|f| ident::clean_fingerprint(&f).ok());
        let paired: HashSet<String> = self
            .store
            .computers()
            .await?
            .into_iter()
            .flat_map(|c| [c.cert_pin, c.address])
            .collect();
        let mut found = bonjour::browse(Duration::from_millis(2500)).await;
        found.retain(|n| n.fingerprint.is_none() || n.fingerprint != own);
        for n in &mut found {
            n.paired = paired.contains(&n.address)
                || n.fingerprint.as_ref().is_some_and(|f| paired.contains(f));
        }
        Ok(found)
    }

    pub fn asking(&self, id: &str) -> Result<Asking> {
        self.asker
            .get(id)
            .ok_or_else(|| Error::NotFound("this pairing has ended: start again".into()))
    }

    /// Commands of others that run here, and runs of ours, for the restart
    /// dialog. Both go on without Otto.
    pub async fn busy(&self) -> (Vec<Id>, Vec<Id>) {
        let jobs = self.store.open_jobs().await.unwrap_or_default();
        let runs = self.store.open_runs().await.unwrap_or_default();
        (
            jobs.into_iter().map(|j| j.repo_name).collect(),
            runs.into_iter().map(|r| r.repo_name).collect(),
        )
    }
}
