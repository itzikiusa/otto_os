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
pub mod desktop_link;
pub mod ident;
pub mod job_git;
pub mod keys;
pub mod pair;
pub mod places;
pub mod proc;
pub mod remote;
pub mod routes;
pub mod screen;
pub mod seal;
pub mod send;
pub mod store;
pub mod types;
pub mod wire;
pub mod worker;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use otto_core::auth::BoxFuture;
use otto_core::secrets::SecretStore;
use otto_core::{Error, Id, Result};
use otto_state::{DbPool, NewAuditEntry};

pub use routes::{protected_router, restart_impact};
pub use wire::public_router;

use crate::pair::{Asked, Asker};
use crate::screen::{ControlChange, DesktopApp, Screens};
use crate::store::{ClientRow, ControlOp, ControlRow, HostRow, Rights, Store};
use crate::types::{
    AllowedClient, Asking, FolderKind, HostFolder, HostJob, HostView, Load, Nearby, Outline,
    PendingClient,
};

/// Macs of a tailnet that are asked for their certificate at once.
const MAX_LOOKS: usize = 100;

/// How this daemon is reached from the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    pub certificate_pem: String,
    pub fingerprint: String,
    pub addresses: Vec<String>,
}

/// The daemon's `network_listener` setting, turned on. A port the person chose stays.
pub fn listener_on(was: Option<serde_json::Value>) -> serde_json::Value {
    let port = was
        .as_ref()
        .and_then(|v| v.get("port"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0)
        .unwrap_or(ident::DEFAULT_PORT);
    serde_json::json!({"enabled": true, "port": port})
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
    /// Every address another Mac may find this one at, here or from afar, as
    /// `https://host:port`. None while the listener is off.
    fn own_addresses(&self) -> BoxFuture<'_, Vec<String>>;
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
    /// The other Macs in the tailnet that are online: name and address.
    fn tailnet_macs(&self) -> BoxFuture<'_, Vec<(String, IpAddr)>>;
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
    pub(crate) seal: Arc<seal::Seal>,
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
        let seal = seal::Seal::new(store.clone(), secrets.clone());
        Arc::new(Self {
            screens: Screens::new(
                store.clone(),
                seal.clone(),
                host.clone(),
                control.clone(),
                app,
            ),
            worker,
            control,
            asked: Asked::new(store.clone(), seal.clone(), host.clone()),
            asker: Asker::new(store.clone(), host.clone(), secrets.clone()),
            announced: Mutex::default(),
            seal,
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
        let sessions = self.screens.clone().look_after_session();
        tokio::join!(app, work, sessions);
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
        // Those paired by an older build get the key they are held to.
        for c in self.store.computers().await.unwrap_or_default() {
            let _ = self.control.remote(&c).await;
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
            || self.seal.look().await.row.enabled;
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
                .asked
                .waiting()
                .into_iter()
                .map(|r| PendingClient {
                    code: r.code,
                    id: r.id,
                    name: r.client_name,
                    peer_ip: r.peer_ip,
                    expires_at: r.expires_at,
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
        if self.store.host().await.enabled || self.seal.look().await.row.enabled {
            return Ok(());
        }
        self.asked.deny_all();
        Ok(())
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
        self.remove(id, None).await
    }

    /// The computer that signed in gives its rights back: those of its own token.
    pub async fn leave_client(&self, client: &ClientRow) -> Result<()> {
        let token = Some(client.token_hash.clone());
        self.remove(&client.id, token).await.map(|_| ())
    }

    async fn remove(&self, id: &str, token: Option<String>) -> Result<String> {
        // The token first: from here on nothing new comes in.
        let gone = ControlOp::Remove(id.to_string(), token);
        let gone = self.seal.open().await?.write(gone).await?;
        let name = gone
            .name
            .ok_or_else(|| Error::NotFound("this computer is not in the list".into()))?;
        self.screens
            .end_client(id, "This computer was removed on that Mac.");
        if self.store.worker_client(id).await?.is_none() {
            self.worker.forget_client(id).await?;
        }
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
        keys::forget(&self.secrets, id).await?;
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

    /// Macs on this network that run work or may be controlled, and those in the
    /// tailnet whose Otto answers, without this one. One entry for each Mac.
    pub async fn nearby(&self) -> Result<Vec<Nearby>> {
        let own = self.host.listener().map(|l| l.fingerprint);
        let own = own.and_then(|f| ident::clean_fingerprint(&f).ok());
        let known = self.store.computers().await?;
        let (mut found, far) = tokio::join!(
            bonjour::browse(Duration::from_millis(2500)),
            self.in_tailnet(ident::DEFAULT_PORT)
        );
        // This network first: that way is the shorter one.
        found.extend(far);
        let mut out = one_each(found);
        out.retain(|n| n.fingerprint.is_none() || n.fingerprint != own);
        for n in &mut out {
            n.paired = known.iter().any(|c| {
                let others = c.others();
                n.fingerprint.as_ref() == Some(&c.cert_pin)
                    || n.addresses
                        .iter()
                        .any(|a| *a == c.address || others.contains(a))
            });
        }
        Ok(out)
    }

    /// The Macs of the tailnet that answer at `port`, and whose certificate that is.
    async fn in_tailnet(&self, port: u16) -> Vec<Nearby> {
        let macs = self.host.tailnet_macs().await;
        let looks = macs
            .into_iter()
            .take(MAX_LOOKS)
            .map(|(name, ip)| async move {
                let at = SocketAddr::new(ip, port);
                let pins = ident::look(at, Duration::from_secs(1)).await?;
                let address = format!("https://{at}");
                Some(Nearby {
                    name: worker::clean_name(&name),
                    addresses: vec![address.clone()],
                    address,
                    fingerprint: Some(pins.cert),
                    paired: false,
                })
            });
        let found = futures_util::future::join_all(looks).await;
        found.into_iter().flatten().collect()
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

/// One entry for each certificate, with every address it was found at. The first
/// one names it. A name proves nothing, so it joins nothing.
fn one_each(found: Vec<Nearby>) -> Vec<Nearby> {
    let mut out: Vec<Nearby> = Vec::new();
    for n in found {
        let same = out
            .iter_mut()
            .find(|o| o.fingerprint.is_some() && o.fingerprint == n.fingerprint);
        match same {
            Some(o) => {
                for a in n.addresses {
                    if !o.addresses.contains(&a) {
                        o.addresses.push(a);
                    }
                }
            }
            None => out.push(n),
        }
    }
    out
}

#[cfg(test)]
mod setting {
    use serde_json::json;

    use super::listener_on;

    #[test]
    fn turning_the_network_on_keeps_the_port() {
        assert_eq!(listener_on(None), json!({"enabled": true, "port": 7701}));
        assert_eq!(
            listener_on(Some(json!({"enabled": false, "port": 9000}))),
            json!({"enabled": true, "port": 9000})
        );
        assert_eq!(
            listener_on(Some(json!({"enabled": false, "port": 0}))),
            json!({"enabled": true, "port": 7701})
        );
    }
}
