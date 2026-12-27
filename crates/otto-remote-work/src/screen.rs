//! Control another Mac, and be controlled (docs/features/remote-work.md).
//!
//! The pictures, the mouse and the keys go from app to app. This side only
//! decides who may, hands both apps the key of one session, and ends it. The
//! app does nothing here by itself; [`DesktopApp`] is how it is told.
//!
//! What a person allows here, a program must not be able to allow in their
//! place: whoever got hold of a sign-in still needs the "yes" macOS asks of the
//! person at this Mac ([`Screens::yes_here`]), and nobody gets it while the Mac
//! is controlled, because whoever controls it could give it to themselves.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use otto_core::auth::BoxFuture;
use otto_core::keyed_lock::KeyedLocks;
use otto_core::peer::is_tailnet_ip;
use otto_core::supervise::spawn_boxed;
use otto_core::{new_id, Error, Id, Result};
use otto_screen_link::desktop::{Ask, Permissions, REPLACED};
use otto_screen_link::{key_from_text, key_to_text, new_key, PROTOCOL};
use otto_state::NewAuditEntry;
use serde_json::json;

use crate::control::Control;
use crate::remote::{Fail, Remote};
use crate::routes::entry;
use crate::seal::{changed, no_keychain, pair_again, Seal, Trust};
use crate::store::{now, ClientRow, ControlOp, ControlRow, Rights, Store};
use crate::types::{
    ComputerControl, ControlSession, ControlState, ControlView, NetPath, ScreenAsk, ScreenOpened,
    ScreenSession,
};
use crate::Host;

/// How long the app has to say that it listens.
const START: Duration = Duration::from_secs(20);
/// How long to wait for what the app says at the end of a session, for the audit.
const LAST_WORD: Duration = Duration::from_secs(5);
/// How often an open session is held against what is allowed.
const LOOK: Duration = Duration::from_secs(2);
/// Why a session ends when the same Mac opens another one.
const AGAIN: &str = "Opened in another window.";
const STOPPED: &str = "Stopped by the person at that Mac.";
/// Bundle ids in the list of apps, and characters of one.
const MAX_APPS: usize = 200;
const MAX_APP_ID: usize = 200;

/// What the app is asked to do for a session on this Mac.
pub struct StartScreen {
    pub session: Id,
    pub key: String,
    pub client: String,
    /// Names can be the same.
    pub client_id: Id,
    pub apps: Option<Vec<String>>,
    pub relock: bool,
}

/// What the app needs to view another Mac.
pub struct GrantScreen {
    pub session: Id,
    pub key: String,
    pub address: String,
    pub port: u16,
    pub name: String,
}

/// What the app says by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    /// A session is over, whoever ended it.
    Ended {
        session: Id,
        why: String,
        shown: Vec<String>,
    },
    /// The person here pressed Stop. It counts for every session, also for one
    /// this daemon does not know (it may have been restarted meanwhile).
    Stopped { session: Id },
    /// The app is gone, and every session it had with it.
    Gone,
    /// It is there now, or macOS allows it something else than before.
    Changed,
}

pub type AppEvents = Arc<dyn Fn(AppEvent) + Send + Sync>;

/// Otto's desktop app on this Mac ([`crate::desktop_link`]).
pub trait DesktopApp: Send + Sync + 'static {
    /// Wait for the app, for as long as the daemon runs. `to` is called in the
    /// order things happened. It must not wait, and does not call back.
    fn serve(self: Arc<Self>, to: AppEvents) -> BoxFuture<'static, ()>;
    /// What macOS allows it; None while it does not run.
    fn state(&self) -> Option<Permissions>;
    /// Listen for one computer. The port it does so on.
    fn start(&self, s: StartScreen) -> BoxFuture<'_, Result<u16>>;
    /// `code` tells a program what `why` tells a person: `REPLACED`, or none.
    fn stop(&self, session: &str, why: &str, code: Option<&str>);
    /// macOS asks the person at this Mac; an error unless they said yes.
    /// `reason` ends the sentence "Otto is trying to …".
    fn confirm(&self, reason: &str) -> BoxFuture<'_, Result<()>>;
    fn ask(&self, what: Ask) -> Result<()>;
    fn grant(&self, g: GrantScreen) -> Result<()>;
    fn revoke(&self, session: &str, code: Option<&str>);
    /// Open the app in the background and wait for it. `false`: it did not come.
    fn wake(&self) -> BoxFuture<'_, bool>;
}

/// A computer that controls this Mac.
struct Hosted {
    id: Id,
    /// As it signed in, with its token hash.
    client: ClientRow,
    ip: String,
    since: String,
    began: Instant,
    /// The app listens. Before that there is nothing to end in the audit.
    live: bool,
}

/// A computer this Mac views. Its own id: the other side chose the other one.
struct Viewed {
    computer: Id,
    name: String,
    remote: Remote,
    there: Id,
    by: Id,
    began: Instant,
}

#[derive(Default)]
struct State {
    hosted: Option<Hosted>,
    /// Sessions that were ended here, until the app tells what they showed.
    ending: HashMap<Id, (Hosted, String)>,
    viewed: HashMap<Id, Viewed>,
    /// Sessions on this Mac so far: tells whether one came while a person was
    /// asked something.
    opened: u64,
}

/// What a person changes about being controlled; None = as it is.
#[derive(Debug, Clone, Default)]
pub struct ControlChange {
    pub enabled: Option<bool>,
    /// `Some(None)` = every screen and app.
    pub apps: Option<Option<Vec<String>>>,
    pub relock: Option<bool>,
}

impl ControlChange {
    pub fn is_empty(&self) -> bool {
        self.enabled.is_none() && self.apps.is_none() && self.relock.is_none()
    }

    /// Check the list of apps, and drop what is in it twice.
    pub fn cleaned(mut self) -> Result<Self> {
        if let Some(Some(apps)) = &mut self.apps {
            for a in apps.iter_mut() {
                *a = a.trim().to_string();
            }
            let bad = |a: &String| {
                a.is_empty() || a.chars().count() > MAX_APP_ID || a.chars().any(char::is_control)
            };
            if apps.is_empty() {
                return Err(Error::Invalid(
                    "choose at least one app, or allow everything".into(),
                ));
            }
            if apps.len() > MAX_APPS || apps.iter().any(bad) {
                return Err(Error::Invalid("this is not a list of apps".into()));
            }
            apps.sort();
            apps.dedup();
        }
        Ok(self)
    }

    /// Whether others could do more after it than before.
    pub fn widens(&self, was: &ControlRow) -> bool {
        let more_apps = match (&self.apps, &was.apps) {
            (None, _) | (Some(_), None) => false,
            (Some(None), Some(_)) => true,
            (Some(Some(next)), Some(had)) => next.iter().any(|a| !had.contains(a)),
        };
        more_apps || (self.enabled == Some(true) && !was.enabled)
    }

    /// What macOS asks the person before it is done ("Otto is trying to …");
    /// None: it allows nothing more than before. Whoever asks for it must be at
    /// this Mac.
    pub fn question(&self, was: &ControlRow) -> Option<&'static str> {
        if self.enabled == Some(true) && !was.enabled {
            Some("let your other Macs control this one")
        } else if self.widens(was) {
            Some("show more of this Mac to your other Macs")
        } else if self.relock == Some(false) && was.relock {
            Some("leave this Mac unlocked after your other Macs controlled it")
        } else {
            None
        }
    }

    fn applied(&self, was: &ControlRow, stopped: bool) -> ControlRow {
        let enabled = self.enabled.unwrap_or(was.enabled);
        ControlRow {
            enabled,
            apps: self.apps.clone().unwrap_or_else(|| was.apps.clone()),
            relock: self.relock.unwrap_or(was.relock),
            // Turning it on is a yes to all of it.
            stopped: stopped && !(enabled && !was.enabled),
        }
    }
}

/// Whether the person here pressed Stop, and how often: a yes that was asked
/// for before the last one does not end it.
#[derive(Default)]
struct Pressed {
    on: bool,
    times: u64,
}

/// Both sides of controlling a Mac.
pub struct Screens {
    store: Store,
    seal: Arc<Seal>,
    host: Arc<dyn Host>,
    control: Arc<Control>,
    app: Arc<dyn DesktopApp>,
    state: Arc<Mutex<State>>,
    /// The person here pressed Stop. In memory too: it counts from the moment it
    /// was pressed, also when the database cannot take it.
    stopped: Mutex<Pressed>,
    /// One session on this Mac is opened at a time, and one of each other Mac.
    gate: tokio::sync::Mutex<()>,
    opening: KeyedLocks<Id>,
    /// One question of macOS at a time.
    asking: tokio::sync::Mutex<()>,
    /// Held by a test between the question and the change.
    #[cfg(test)]
    pub(crate) pause: tokio::sync::Mutex<()>,
}

/// Ends a session that did not get as far as it should, also when the request
/// it was for is gone.
struct Unfinished<'a>(&'a Screens, Option<Id>);

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.1.take() {
            let why = "It was not opened on the other Mac.";
            // Ended by someone else: that word may have reached the app before it
            // had started this one.
            if !self.0.end_if(|h| h.id == id, why, None) {
                self.0.app.stop(&id, why, None);
            }
        }
    }
}

impl Screens {
    pub fn new(
        store: Store,
        seal: Arc<Seal>,
        host: Arc<dyn Host>,
        control: Arc<Control>,
        app: Arc<dyn DesktopApp>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            seal,
            host,
            control,
            app,
            state: Arc::default(),
            stopped: Mutex::default(),
            gate: tokio::sync::Mutex::default(),
            opening: KeyedLocks::new(),
            asking: tokio::sync::Mutex::default(),
            #[cfg(test)]
            pause: tokio::sync::Mutex::default(),
        })
    }

    /// Never held while the app is told something.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn me(&self) -> String {
        self.host.computer_name()
    }

    /// Listen to the app, for as long as the daemon runs.
    pub async fn run(self: Arc<Self>) {
        let me = self.clone();
        self.app
            .clone()
            .serve(Arc::new(move |event| me.hear(event)))
            .await;
    }

    /// A session needs all the time what it needed to begin. Its row can be changed
    /// or deleted by something that tells nobody here.
    pub async fn look_after_session(self: Arc<Self>) {
        loop {
            tokio::time::sleep(LOOK).await;
            let open = {
                let s = self.state();
                s.hosted.as_ref().map(|h| (h.id.clone(), h.client.clone()))
            };
            let Some((id, client)) = open else { continue };
            // Twice: a database that is busy for a moment is no reason.
            if self.check(&client).await.is_err() && self.check(&client).await.is_err() {
                let why = format!("{} does not allow it any more.", self.me());
                self.end_if(|h| h.id == id, &why, None);
            }
        }
    }

    /// Called by the app's link; does not wait and does not call it back.
    fn hear(self: &Arc<Self>, event: AppEvent) {
        match event {
            AppEvent::Ended {
                session,
                why,
                shown,
            } => {
                let (hosted, viewed) = {
                    let mut s = self.state();
                    let mut hosted = s.ending.remove(&session);
                    if let Some(h) = s.hosted.take_if(|h| h.id == session) {
                        hosted = h.live.then(|| (h, why.clone()));
                    }
                    (hosted, s.viewed.remove(&session))
                };
                if let Some((h, why)) = hosted {
                    self.note(ended(&h, &why, &shown));
                }
                if let Some(v) = viewed {
                    self.leave_there(&session, v, &why);
                }
            }
            AppEvent::Stopped { session } => {
                // From now on, whatever happens to the database.
                self.press_stop();
                let hosted = self.state().hosted.take();
                // The app ended the session it knew. One that opens right now
                // has to be ended too.
                let other = hosted
                    .as_ref()
                    .map(|h| h.id.clone())
                    .filter(|id| *id != session);
                if let Some(h) = hosted {
                    self.await_last_word(h, STOPPED.into());
                }
                let me = self.clone();
                spawn_boxed(async move {
                    if let Some(id) = other {
                        me.app.stop(&id, STOPPED, None);
                    }
                    if let Err(e) = me.save_stopped().await {
                        tracing::error!(error = %e, "remote control: could not keep the Stop");
                    }
                    let e = entry(None, "remote_work.control.stop", None, json!({"in": "app"}));
                    me.host.audit(e).await;
                    me.host.changed();
                });
            }
            AppEvent::Gone => {
                let (hosted, ending, viewed) = {
                    let mut s = self.state();
                    (
                        s.hosted.take(),
                        std::mem::take(&mut s.ending),
                        std::mem::take(&mut s.viewed),
                    )
                };
                let why = "Otto was closed on that Mac.";
                for (h, why) in hosted
                    .map(|h| (h, why.to_string()))
                    .into_iter()
                    .chain(ending.into_values())
                {
                    if h.live {
                        self.note(ended(&h, &why, &[]));
                    }
                }
                for (id, v) in viewed {
                    self.leave_there(&id, v, "Otto was closed on this Mac.");
                }
            }
            AppEvent::Changed => {}
        }
        self.host.changed();
    }

    // ---- this Mac, controlled by others ---------------------------------------

    fn pressed(&self) -> MutexGuard<'_, Pressed> {
        self.stopped.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn press_stop(&self) {
        let mut p = self.pressed();
        (p.on, p.times) = (true, p.times + 1);
    }

    fn is_stopped(&self, row: &ControlRow) -> bool {
        row.stopped || self.pressed().on
    }

    /// Write down that Stop was pressed, unless a person allowed it again since.
    async fn save_stopped(&self) -> Result<()> {
        let open = self.seal.open().await?;
        if self.pressed().on {
            open.write(ControlOp::Stopped(true)).await?;
        }
        Ok(())
    }

    pub async fn view(&self) -> ControlView {
        let now = self.seal.look().await;
        let row = now.row;
        let reachable = self.host.listener().is_some();
        let permissions = self.app.state();
        ControlView {
            enabled: row.enabled,
            stopped: self.is_stopped(&row),
            apps: row.apps,
            relock: row.relock,
            changed_outside: now.trust == Trust::Changed,
            no_keychain: now.trust == Trust::NoKeychain,
            app_running: permissions.is_some(),
            permissions,
            reachable,
            restart_needed: !reachable && self.host.network_on().await,
            session: self.state().hosted.as_ref().map(|h| ControlSession {
                client_id: h.client.id.clone(),
                client_name: h.client.name.clone(),
                since: h.since.clone(),
            }),
        }
    }

    /// What `client` can do with this Mac's screen now.
    pub async fn control_for(&self, client: &ClientRow) -> ComputerControl {
        let now = self.seal.look().await;
        let allowed = now.lets(client);
        let row = now.row;
        let mut out = ComputerControl {
            allowed,
            state: ControlState::Off,
            used_by: None,
            view_only: false,
            screens: 0,
        };
        if !row.enabled || now.trust != Trust::Good {
            return out;
        }
        out.state = ControlState::Ready;
        if !allowed {
            // Who uses this Mac, and how it is set up, is not for this one.
            return out;
        }
        let other = self
            .state()
            .hosted
            .as_ref()
            .filter(|h| h.client.id != client.id)
            .map(|h| h.client.name.clone());
        let p = self.app.state();
        out.view_only = p.as_ref().is_some_and(|p| !p.control);
        out.screens = p.as_ref().map_or(0, |p| p.screens);
        out.state = if self.is_stopped(&row) {
            ControlState::Stopped
        } else if other.is_some() {
            out.used_by = other;
            ControlState::InUse
        } else {
            match p {
                None => ControlState::NoApp,
                Some(p) if !p.supported || !p.capture => ControlState::NoCapture,
                Some(p) if p.locked => ControlState::Locked,
                Some(_) => ControlState::Ready,
            }
        };
        out
    }

    /// Whether `client` may control this Mac at this moment. The settings that
    /// allow it, or why not.
    async fn check(&self, client: &ClientRow) -> Result<ControlRow> {
        let now = self.seal.look().await;
        let allowed = now.lets(client);
        let row = now.row;
        let me = self.me();
        if !allowed {
            return Err(Error::Forbidden(format!(
                "{me} does not let this Mac control it. Allow it there, in Rooms"
            )));
        }
        if !row.enabled {
            return Err(Error::Forbidden(format!(
                "Control is turned off on {me}. Turn it on there, in Rooms"
            )));
        }
        if now.trust == Trust::NoKeychain {
            return Err(Error::Upstream(format!(
                "{me} lets nobody in now: Otto can't read its Keychain. Unlock it there, then \
                 try again"
            )));
        }
        if self.is_stopped(&row) {
            return Err(Error::Forbidden(format!(
                "Someone at {me} pressed Stop. Allow it again there, in Rooms"
            )));
        }
        Ok(row)
    }

    /// The app, opened first when it does not run.
    async fn app_here(&self) -> Result<Permissions> {
        if let Some(p) = self.app.state() {
            return Ok(p);
        }
        let came = self.app.wake().await;
        self.app.state().filter(|_| came).ok_or_else(|| {
            Error::Upstream(format!(
                "Otto could not be opened on {}. Open it there once",
                self.me()
            ))
        })
    }

    /// Let `client`, asking from `ip`, control this Mac.
    pub async fn open_here(
        &self,
        client: &ClientRow,
        ip: IpAddr,
        ask: &ScreenAsk,
    ) -> Result<ScreenOpened> {
        let _one = self.gate.lock().await;
        let me = self.me();
        self.check(client).await?;
        if ask.protocol != PROTOCOL {
            // The older of the two is the one to update.
            let old = if ask.protocol > PROTOCOL {
                &me
            } else {
                &client.name
            };
            return Err(Error::Invalid(format!("Update Otto on {old} first")));
        }
        if self.asking.try_lock().is_err() {
            return Err(Error::Upstream(format!(
                "Someone at {me} is answering a question of Otto. Try again in a moment"
            )));
        }
        if !ask.take_over {
            self.check_free(&client.id)?;
        }
        let p = self.app_here().await?;
        if !p.supported {
            return Err(Error::Upstream(format!(
                "{me} cannot be controlled: this needs macOS 14 or later and a Mac with a \
                 built-in video encoder"
            )));
        }
        if !p.capture {
            return Err(Error::Upstream(format!(
                "{me} does not let Otto show its screen yet. Allow it there, in Rooms"
            )));
        }
        // Opening the app takes a while: is it all still so?
        let row = self.check(client).await?;
        if !ask.take_over {
            self.check_free(&client.id)?;
        }
        let key = new_key()
            .map(|k| key_to_text(&k))
            .ok_or_else(|| Error::Internal("no random numbers for a key".into()))?;
        // Two windows of one Mac would open it in turn, without end, if the one
        // that lost it did not learn why.
        self.end_if(|h| h.client.id == client.id, AGAIN, Some(REPLACED));
        self.end_all(&format!("{} took over.", client.name));
        let id = new_id();
        {
            let mut s = self.state();
            s.opened += 1;
            s.hosted = Some(Hosted {
                id: id.clone(),
                client: client.clone(),
                ip: ip.to_string(),
                since: now(),
                began: Instant::now(),
                live: false,
            });
        }
        let mut unfinished = Unfinished(self, Some(id.clone()));
        let started = self.app.start(StartScreen {
            session: id.clone(),
            key: key.clone(),
            client: client.name.clone(),
            client_id: client.id.clone(),
            apps: row.apps.clone(),
            relock: row.relock,
        });
        let port = tokio::time::timeout(START, started).await.map_err(|_| {
            Error::Upstream(format!("Otto on {me} did not answer in time. Try again"))
        })??;
        // Whoever took the right back meanwhile found nothing to end yet, or
        // ended it already.
        let after = self.check(client).await?;
        let ours = match &mut self.state().hosted {
            Some(h) if h.id == id => {
                h.live = true;
                true
            }
            _ => false,
        };
        if !ours || after.apps != row.apps {
            return Err(Error::Upstream(format!(
                "The session was ended on {me}. Try again"
            )));
        }
        let mut e = entry(
            None,
            "remote_work.screen.start",
            Some(&id),
            json!({
                "client": client.name,
                "client_id": client.id,
                "take_over": ask.take_over,
                "apps": row.apps,
                "view_only": !p.control,
            }),
        );
        e.ip = Some(ip.to_string());
        self.host.audit(e).await;
        unfinished.1 = None;
        self.host.changed();
        Ok(ScreenOpened {
            session: id,
            key,
            port,
            name: me,
            view_only: !p.control,
        })
    }

    fn check_free(&self, client: &str) -> Result<()> {
        match self
            .state()
            .hosted
            .as_ref()
            .filter(|h| h.client.id != client)
        {
            Some(h) => Err(Error::Conflict(format!("In use by {}", h.client.name))),
            None => Ok(()),
        }
    }

    /// End the session on this Mac when it is one of these. Whether it was.
    fn end_if(&self, which: impl FnOnce(&Hosted) -> bool, why: &str, code: Option<&str>) -> bool {
        let hosted = self.state().hosted.take_if(|h| which(h));
        let Some(h) = hosted else { return false };
        let id = h.id.clone();
        // Before the app hears of it: its last word can come at once.
        self.await_last_word(h, why.to_string());
        self.app.stop(&id, why, code);
        self.host.changed();
        true
    }

    /// The other Mac closed its room.
    pub fn close_here(&self, client: &ClientRow, session: &str) {
        self.end_if(
            |h| h.client.token_hash == client.token_hash && h.id == session,
            "Closed on the other Mac.",
            None,
        );
    }

    pub fn end_client(&self, client: &str, why: &str) {
        self.end_if(|h| h.client.id == client, why, None);
    }

    pub fn end_all(&self, why: &str) {
        self.end_if(|_| true, why, None);
    }

    /// A session is over here. The app says what it showed; when it does not,
    /// the end is noted without.
    fn await_last_word(&self, h: Hosted, why: String) {
        if !h.live {
            return;
        }
        let id = h.id.clone();
        self.state().ending.insert(id.clone(), (h, why));
        let (state, host) = (self.state.clone(), self.host.clone());
        spawn_boxed(async move {
            tokio::time::sleep(LAST_WORD).await;
            let left = {
                let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                s.ending.remove(&id)
            };
            if let Some((h, why)) = left {
                host.audit(ended(&h, &why, &[])).await;
            }
        });
    }

    fn note(&self, e: NewAuditEntry) {
        let host = self.host.clone();
        spawn_boxed(async move { host.audit(e).await });
    }

    // ---- what the person here decides -------------------------------------------

    /// Refuse while this Mac is controlled: the person who asks may be the one
    /// who controls it.
    pub fn not_controlled(&self) -> Result<()> {
        match &self.state().hosted {
            Some(h) => Err(Error::Conflict(format!(
                "{} controls this Mac now. Stop that first",
                h.client.name
            ))),
            None => Ok(()),
        }
    }

    /// A person at this Mac says yes to macOS itself (Touch ID or the password).
    /// A program with their sign-in cannot, nor can someone who controls the Mac.
    pub async fn yes_here(&self, reason: &str) -> Result<()> {
        let _one = self.asking.try_lock().map_err(|_| {
            Error::Conflict("macOS already asks something on this Mac: answer that first".into())
        })?;
        self.not_controlled()?;
        let before = self.state().opened;
        self.app_here().await?;
        self.app.confirm(reason).await?;
        // A session that came meanwhile, even one that is over, could have been
        // the one to say yes.
        self.not_controlled()?;
        if self.state().opened != before {
            return Err(Error::Conflict(
                "this Mac was controlled while you were asked. Try again".into(),
            ));
        }
        Ok(())
    }

    /// Change whether and what others control here. Returns the settings as they
    /// are now. `user` is who asked, for the audit of what follows from it.
    pub async fn set(&self, change: ControlChange, user: &str) -> Result<ControlRow> {
        let change = change.cleaned()?;
        let now = self.seal.look().await;
        let was = now.row;
        let before = self.pressed().times;
        // What the person said yes to.
        let mut agreed = None;
        if let Some(question) = change.question(&was) {
            if now.trust == Trust::NoKeychain {
                return Err(no_keychain());
            }
            let on = change.enabled == Some(true) && !was.enabled;
            if on && !self.app_here().await?.supported {
                return Err(Error::Conflict(
                    "this Mac cannot be controlled: this needs macOS 14 or later and a Mac with \
                     a built-in video encoder"
                        .into(),
                ));
            }
            self.yes_here(question).await?;
            // Without it nobody reaches this Mac.
            if on && !self.host.network_on().await {
                self.host.turn_network_on(user).await?;
            }
            agreed = Some(change.applied(&was, false));
        }
        #[cfg(test)]
        drop(self.pause.lock().await);
        let done = self.save(&change, agreed, before).await;
        match &done {
            // Also when the rest of it could not be saved.
            _ if change.enabled == Some(false) => {
                self.end_all(&format!("Control was turned off on {}.", self.me()));
            }
            Ok((next, was)) if next.apps != was.apps => {
                self.end_all(&format!("{} now shows other apps.", self.me()));
            }
            _ => {}
        }
        let (next, was) = done?;
        if next.enabled && !was.enabled {
            // macOS asks once whether Otto may talk to the Macs around it.
            let known = self.app.state().and_then(|p| p.network);
            if known != Some(true) {
                let _ = self.app.ask(Ask::Network);
            }
        }
        Ok(next)
    }

    /// The settings as they are now, and as they were. They are read again here:
    /// a person may have turned something off since, and the yes to one change is
    /// none to another.
    async fn save(
        &self,
        change: &ControlChange,
        agreed: Option<ControlRow>,
        before: u64,
    ) -> Result<(ControlRow, ControlRow)> {
        let open = self.seal.open().await?;
        let now = open.allowed();
        let was = now.row;
        let next = change.applied(&was, self.is_stopped(&was));
        if change.question(&was).is_some() {
            let same = agreed.is_some_and(|a| {
                (a.enabled, &a.apps, a.relock) == (next.enabled, &next.apps, next.relock)
            });
            if !same || self.pressed().times != before {
                return Err(Error::Conflict(
                    "these settings were changed meanwhile. Try again".into(),
                ));
            }
        }
        let on = next.enabled && !was.enabled;
        // Nobody knows who wrote the list of computers: they are allowed again.
        open.write(if on && now.trust == Trust::Changed {
            ControlOp::Anew(next.clone())
        } else {
            ControlOp::Set(next.clone())
        })
        .await?;
        if on {
            self.allow_again(before);
        }
        Ok((next, was))
    }

    /// The end of a Stop, unless it was pressed again.
    fn allow_again(&self, before: u64) {
        let mut p = self.pressed();
        if p.times == before {
            p.on = false;
        }
    }

    /// Stop: end the session, and let nobody in until a person here allows it.
    pub async fn stop(&self) -> Result<()> {
        self.press_stop();
        self.end_all(STOPPED);
        self.save_stopped().await
    }

    /// After a Stop.
    pub async fn allow(&self) -> Result<()> {
        let before = self.pressed().times;
        self.yes_here("let your other Macs control this one again")
            .await?;
        let open = self.seal.open().await?;
        if self.pressed().times != before {
            return Err(Error::Conflict(
                "Stop was pressed meanwhile. Try again".into(),
            ));
        }
        open.write(ControlOp::Stopped(false)).await?;
        self.allow_again(before);
        Ok(())
    }

    /// Open the place where macOS keeps a permission, or keep this Mac awake.
    pub async fn ask(&self, what: Ask) -> Result<()> {
        self.app_here().await?;
        self.app.ask(what)
    }

    /// Give a computer a right, or take one; None = as it is. The computer as it
    /// was, and what it may do now.
    pub async fn set_client_rights(
        &self,
        id: &str,
        work: Option<bool>,
        control: Option<bool>,
    ) -> Result<(ClientRow, Rights)> {
        let find = || async {
            let all = self.store.clients().await?;
            all.into_iter()
                .find(|c| c.id == id)
                .ok_or_else(|| Error::NotFound("this computer is not in the list".into()))
        };
        let next = |c: &ClientRow| Rights {
            work: work.unwrap_or(c.can_work),
            control: control.unwrap_or(c.can_control),
        };
        let mut was = find().await?;
        let want = next(&was);
        let gives = |was: &ClientRow, want: Rights| want.control && !was.can_control;
        if !want.work && !want.control {
            return Err(Error::Invalid(
                "a computer that may do nothing here is removed instead".into(),
            ));
        }
        let asked = gives(&was, want);
        if asked {
            // Before the person is asked for nothing.
            match self.seal.look().await.trust {
                Trust::Good => {}
                Trust::Changed => return Err(changed()),
                Trust::NoKeychain => return Err(no_keychain()),
            }
            // The question names the Mac whose code is good, not what else is
            // written about it.
            let known = self.seal.known(id).await?;
            let known = known.filter(|k| k.token_hash == was.token_hash);
            was.name = known.ok_or_else(|| pair_again(&was.name))?.name;
            self.yes_here(&format!("let {} control this Mac", was.name))
                .await?;
        } else if want.work && !was.can_work {
            self.not_controlled()?;
        }
        #[cfg(test)]
        drop(self.pause.lock().await);
        let open = self.seal.open().await?;
        #[cfg(test)]
        drop(self.pause.lock().await);
        // As it is after the answer. Only what was asked for changes, and a right
        // taken meanwhile is not given back without a yes.
        let name = was.name;
        let mut was = find().await?;
        if asked {
            was.name = name;
        }
        // Whether it has the right is what was judged, not what is written now.
        was.can_control = open.allowed().lets(&was);
        #[cfg(test)]
        drop(self.pause.lock().await);
        let want = next(&was);
        let changed = || Error::Conflict("this computer was changed meanwhile. Try again".into());
        if (!want.work && !want.control) || (gives(&was, want) && !asked) {
            return Err(changed());
        }
        let op = ControlOp::Rights(id.to_string(), want, asked);
        if !open.write(op).await?.done {
            return Err(changed());
        }
        if !want.control {
            self.end_client(id, &format!("{} took the right back.", self.me()));
        }
        Ok((was, want))
    }

    // ---- another Mac, controlled from this one -----------------------------------

    /// View and control `computer`. The key goes to the app on this Mac.
    pub async fn open_there(
        &self,
        computer: &str,
        take_over: bool,
        by: &str,
    ) -> Result<ScreenSession> {
        let gone = || Error::NotFound("this computer is not in the list".into());
        let _one = self.opening.lock(computer).await;
        let row = self.store.computer(computer).await?.ok_or_else(gone)?;
        if self.app.state().is_none() {
            return Err(Error::Upstream(
                "Open the Otto app on this Mac: it shows the other one".into(),
            ));
        }
        let remote = self.control.remote(&row).await?;
        let ask = ScreenAsk {
            protocol: PROTOCOL,
            take_over,
        };
        let (open, at) = match remote.open_screen(&ask).await {
            Ok(answer) => answer,
            Err(f) => return Err(why_not(&remote, &row.name, f).await),
        };
        // The other Mac listens now: whatever goes wrong, it must learn it.
        let mut unused = Unused(Some((remote.clone(), open.session.clone())));
        let usable = !open.session.is_empty()
            && open.session.len() <= 64
            && open.session.chars().all(|c| c.is_ascii_alphanumeric())
            && open.port != 0
            && key_from_text(&open.key).is_some();
        let address = at.map(address_text).filter(|_| usable).ok_or_else(|| {
            Error::Upstream(format!("{} sent no usable answer. Try again", row.name))
        })?;
        // Removed here while the other Mac answered.
        self.store.computer(computer).await?.ok_or_else(gone)?;
        let id = new_id();
        let old = self.take_viewed(|v| v.computer == row.id);
        for (old, v) in old {
            self.app.revoke(&old, Some(REPLACED));
            self.note(viewed(&v, &old, AGAIN));
        }
        self.state().viewed.insert(
            id.clone(),
            Viewed {
                computer: row.id.clone(),
                name: row.name.clone(),
                remote: remote.clone(),
                there: open.session.clone(),
                by: by.to_string(),
                began: Instant::now(),
            },
        );
        let granted = self.app.grant(GrantScreen {
            session: id.clone(),
            key: open.key,
            address,
            port: open.port,
            name: row.name.clone(),
        });
        if let Err(e) = granted {
            self.state().viewed.remove(&id);
            return Err(e);
        }
        unused.0 = None;
        self.host
            .audit(entry(
                Some(&by.to_string()),
                "remote_work.screen.view",
                Some(&id),
                json!({"computer": row.name, "computer_id": row.id, "take_over": take_over}),
            ))
            .await;
        Ok(ScreenSession {
            session: id,
            computer_id: row.id,
            name: row.name,
            view_only: open.view_only,
        })
    }

    fn take_viewed(&self, which: impl Fn(&Viewed) -> bool) -> Vec<(Id, Viewed)> {
        let mut s = self.state();
        let ids: Vec<Id> = s
            .viewed
            .iter()
            .filter(|(_, v)| which(v))
            .map(|(id, _)| id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|id| s.viewed.remove_entry(&id))
            .collect()
    }

    /// Close a room. One that is closed already is fine.
    pub fn close_there(&self, computer: &str, session: &str) {
        let v = {
            let mut s = self.state();
            match s.viewed.get(session) {
                Some(v) if v.computer == computer => s.viewed.remove(session),
                _ => None,
            }
        };
        if let Some(v) = v {
            self.app.revoke(session, None);
            self.leave_there(session, v, "Closed.");
        }
    }

    /// Close every room of a computer that is removed here.
    pub fn close_all_there(&self, computer: &str) {
        for (id, v) in self.take_viewed(|v| v.computer == computer) {
            self.app.revoke(&id, None);
            self.leave_there(&id, v, "The computer was removed.");
        }
    }

    /// Tell the other Mac, in its own time.
    fn leave_there(&self, id: &str, v: Viewed, why: &str) {
        self.note(viewed(&v, id, why));
        spawn_boxed(async move {
            let _ = v.remote.close_screen(&v.there).await;
        });
    }
}

/// Tells the other Mac when nobody here uses what it opened.
struct Unused(Option<(Remote, Id)>);

impl Drop for Unused {
    fn drop(&mut self) {
        if let Some((remote, session)) = self.0.take() {
            spawn_boxed(async move {
                let _ = remote.close_screen(&session).await;
            });
        }
    }
}

/// Why the other Mac did not open its screen. It answers with whole sentences.
async fn why_not(remote: &Remote, name: &str, f: Fail) -> Error {
    match f {
        Fail::Said(409, m) => Error::Conflict(m),
        // An older Otto has no such route, and says so in one of these ways.
        Fail::Said(401 | 404 | 405, _) => match remote.status().await {
            Ok((s, _)) if s.control.is_none() => {
                Error::Upstream(format!("Update Otto on {name} to control it from here"))
            }
            _ => f.error(name),
        },
        Fail::Said(400 | 403 | 502, m) => Error::Upstream(m),
        f => f.error(name),
    }
}

/// Where the app finds the other Mac: the address that answered just now.
fn address_text(at: SocketAddr) -> String {
    match at {
        // An address of one cable or Wi-Fi only means something with its name.
        SocketAddr::V6(a) if a.scope_id() != 0 => format!("{}%{}", a.ip(), a.scope_id()),
        _ => at.ip().to_canonical().to_string(),
    }
}

/// How the network reaches `ip`; None when nobody can tell.
pub async fn path_to(host: &dyn Host, ip: IpAddr) -> Option<NetPath> {
    let ip = ip.to_canonical();
    if is_tailnet_ip(ip) {
        return host.tailnet_direct(ip).await.map(|direct| match direct {
            true => NetPath::Direct,
            false => NetPath::Relayed,
        });
    }
    let near = match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    };
    Some(if near {
        NetPath::Local
    } else {
        NetPath::Direct
    })
}

fn clip(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// The end of a session on this Mac, for the audit. Names only: never a key,
/// a text or a picture.
fn ended(h: &Hosted, why: &str, shown: &[String]) -> NewAuditEntry {
    let shown: Vec<String> = shown.iter().take(50).map(|s| clip(s, 120)).collect();
    let mut e = entry(
        None,
        "remote_work.screen.end",
        Some(&h.id),
        json!({
            "client": h.client.name,
            "client_id": h.client.id,
            "seconds": h.began.elapsed().as_secs(),
            "why": clip(why, 200),
            "shown": shown,
        }),
    );
    e.ip = Some(h.ip.clone());
    e
}

/// The end of a room on this Mac, for the audit.
fn viewed(v: &Viewed, id: &str, why: &str) -> NewAuditEntry {
    entry(
        Some(&v.by),
        "remote_work.screen.view_end",
        Some(id),
        json!({
            "computer": v.name,
            "computer_id": v.computer,
            "seconds": v.began.elapsed().as_secs(),
            "why": clip(why, 200),
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(enabled: bool, apps: Option<&[&str]>) -> ControlRow {
        ControlRow {
            enabled,
            apps: apps.map(|a| a.iter().map(|s| s.to_string()).collect()),
            relock: true,
            stopped: false,
        }
    }

    fn apps(list: Option<&[&str]>) -> ControlChange {
        ControlChange {
            apps: Some(row(true, list).apps),
            ..ControlChange::default()
        }
    }

    #[test]
    fn more_needs_a_yes_and_less_does_not() {
        let some = Some(&["a", "b"][..]);
        for (was, change, widens) in [
            (row(true, None), apps(some), false),
            (row(true, some), apps(None), true),
            (row(true, some), apps(Some(&["a"])), false),
            (row(true, some), apps(Some(&["c"])), true),
            (row(true, some), apps(Some(&["b", "a"])), false),
            (row(false, some), apps(None), true),
        ] {
            assert_eq!(change.widens(&was), widens, "{was:?} {change:?}");
        }
        let on = |enabled| ControlChange {
            enabled: Some(enabled),
            ..ControlChange::default()
        };
        assert!(on(true).widens(&row(false, None)));
        assert!(!on(true).widens(&row(true, None)), "it is on");
        assert!(!on(false).widens(&row(true, None)));
        // Not locking again is no wider view, and still needs the yes.
        let open = |relock| ControlChange {
            relock: Some(relock),
            ..ControlChange::default()
        };
        assert!(!open(false).widens(&row(true, None)));
        assert!(open(false).question(&row(true, None)).is_some());
        assert!(open(true).question(&row(true, None)).is_none());
    }

    #[test]
    fn a_list_of_apps_is_checked() {
        let clean = |list: &[&str]| apps(Some(list)).cleaned().map(|c| c.apps.unwrap());
        assert_eq!(
            clean(&["com.b", " com.a ", "com.b"]).unwrap().unwrap(),
            ["com.a", "com.b"]
        );
        assert!(clean(&[]).is_err(), "nothing is not a choice");
        assert!(clean(&["com.a", " "]).is_err());
        assert!(clean(&["com.a\n"]).is_ok(), "trimmed");
        assert!(clean(&["com\n.a"]).is_err());
        assert!(clean(&["x".repeat(MAX_APP_ID + 1).as_str()]).is_err());
        assert!(apps(None).cleaned().unwrap().apps.unwrap().is_none());
    }

    #[test]
    fn an_address_keeps_what_the_app_needs_to_reach_it() {
        let text = |a: &str| address_text(a.parse().unwrap());
        assert_eq!(text("192.168.1.4:7701"), "192.168.1.4");
        assert_eq!(text("[::ffff:192.168.1.4]:7701"), "192.168.1.4");
        assert_eq!(text("[fd7a:115c:a1e0::2]:7701"), "fd7a:115c:a1e0::2");
        assert_eq!(text("[fe80::1%4]:7701"), "fe80::1%4");
    }
}
