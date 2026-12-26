//! The sign-ins of this daemon: runs them, renews them, hands out cookies.
//!
//! One [`Entry`] per sign-in holds what never reaches the database: the running
//! page, the cookies and their generation. A run is a task of its own, so a
//! caller that goes away never leaves a page half signed in; and whatever changes
//! the state in several steps is one too ([`to_the_end`]), or undoes itself.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use chrono::Utc;
use otto_browser::live::{signin_tab_id, BrowserCookie, NavPolicy};
use otto_core::auth::BoxFuture;
use otto_core::secrets::{delete_async, get_async, put_async, SecretStore};
use otto_core::signin::{
    signed_out, Session, SigninConsumer, SigninCookies, SigninSource, SigninUsed,
};
use otto_core::{Error, Id, Result};
use otto_state::{BrowserCredential, BrowserCredentialsRepo, DbPool, NewAuditEntry};
use serde_json::json;
use tokio::sync::{mpsc, oneshot, watch, Notify};
use url::Url;

use crate::flow::{Act, Machine, Mode, Shown, Step};
use crate::jar::Jar;
use crate::page::{Facts, Input, Kind, Refusal, SigninPage, Target};
use crate::policy::SilentPolicy;
use crate::repo::{Binding, SigninRow, SigninsRepo};
use crate::types::{
    BindingView, CreateSignin, Reason, SigninCredential, SigninState, SigninUse, SigninView,
    StartSignin, TwoFactorKind, UpdateSignin,
};

/// The page a run needs.
pub struct OpenPage {
    pub signin_id: Id,
    pub workspace_id: Id,
    pub owner_id: Id,
    pub cookies: Vec<BrowserCookie>,
    /// Set for a renewal: has a say over every navigation.
    pub policy: Option<Arc<dyn NavPolicy>>,
}

/// A notice for the sign-in's owner. One per sign-in: a later one replaces it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigninNotice {
    pub signin_id: Id,
    pub owner: Id,
    pub title: String,
    pub body: String,
}

/// What the service needs from the daemon.
pub trait SigninHost: Send + Sync + 'static {
    fn pool(&self) -> DbPool;
    fn secrets(&self) -> &Arc<dyn SecretStore>;
    fn open_page(&self, open: OpenPage) -> BoxFuture<'_, Result<Arc<dyn SigninPage>>>;
    /// Whether `user_id` may (still) use the site credentials of this workspace.
    /// `Err`: that could not be found out now.
    fn may_use_credentials<'a>(
        &'a self,
        user_id: &'a Id,
        workspace_id: &'a Id,
    ) -> BoxFuture<'a, Result<bool>>;
    /// Tell the owner's open windows to read again.
    fn changed(&self, owner: &Id);
    fn notify(&self, notice: SigninNotice) -> BoxFuture<'_, ()>;
    /// The notice of this sign-in is answered.
    fn clear_notice<'a>(&'a self, signin_id: &'a Id, owner: &'a Id) -> BoxFuture<'a, ()>;
    fn audit(&self, entry: NewAuditEntry) -> BoxFuture<'_, ()>;
}

const POLL: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 400 });
/// Reads that fail this long mean a page that hangs, not one on its way.
const UNREADABLE: Duration = Duration::from_secs(10);
/// A gate that refuses a fresh pass is not asked for another at once.
const RENEW_AT_MOST_EVERY: Duration = Duration::from_secs(60);
/// After a renewal that could not be done or kept: each one starts a browser and
/// asks the provider, and a page that polls would ask again at once.
const NOT_NOW_PAUSE: Duration = Duration::from_secs(15);
/// How long before its end a session that is in use is renewed.
const RENEW_BEFORE: chrono::Duration = chrono::Duration::minutes(10);
/// For this long after signing in, a 401 is not taken for an ended session.
const FRESH: chrono::Duration = chrono::Duration::minutes(5);
/// The longest a run or a renewal takes to end once it is told to: one action on
/// the page is never cut short.
const ENDS_WITHIN: Duration = Duration::from_secs(12);

/// Why a password is not typed: it was before, and no page accepted it. The
/// route gives this conflict a code of its own.
pub const PASSWORD_MARKED: &str =
    "Otto typed this password last time and the sign-in did not go on. Update it first, or say that it is right.";

type CodeReply = oneshot::Sender<Result<()>>;

struct Run {
    shown: Shown,
    cancel: Arc<Notify>,
    cancelled: bool,
    code: mpsc::Sender<(String, CodeReply)>,
}

#[derive(Default)]
struct Live {
    run: Option<Run>,
    /// What stopped the last run, with the details the row does not keep.
    last: Option<Shown>,
    jar: Option<Arc<Jar>>,
    jar_read: bool,
    /// Moves with every change of the jar.
    generation: u64,
    /// Dropped with the session: what the cookies opened closes then. A renewal
    /// keeps it.
    session: watch::Sender<()>,
    /// A renewal is under way; this ends it.
    renewing: Option<Arc<Notify>>,
    renewed_at: Option<Instant>,
    /// When a renewal last came to nothing without the session being over, and why.
    not_now: Option<(Instant, &'static str)>,
    /// The generation a silent renewal already failed for.
    renewal_failed: Option<u64>,
}

#[derive(Default)]
struct Entry {
    /// One renewal at a time; the others wait for its result. The renewal holds
    /// it, not the request that asked for it.
    renew: Arc<tokio::sync::Mutex<()>>,
    /// One page at a time: a cancelled run whose browser comes up late closes its
    /// page before the next run opens one.
    page: Arc<tokio::sync::Mutex<()>>,
    /// Held while the cookies and the row change together: a session is kept, or
    /// forgotten, or found to be over, never two of these at once. Nobody waits
    /// for a run or a renewal with this in hand.
    commit: tokio::sync::Mutex<()>,
    live: Mutex<Live>,
}

impl Entry {
    fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wait until `over`, not forever.
    async fn until(&self, over: impl Fn(&Live) -> bool) -> bool {
        let started = Instant::now();
        while !over(&self.live()) {
            if started.elapsed() > ENDS_WITHIN {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        true
    }
}

/// The run in `live.run`. Dropping it is the only way to end one, so a run whose
/// request went away before it began, or that panicked, blocks nothing.
struct Running(Arc<Entry>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.live().run = None;
    }
}

/// One run per site credential: two sign-ins of one account must not type the
/// same password side by side. Dropped at the end of the run.
struct Claim {
    signins: Arc<Signins>,
    credential: Id,
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.signins.claims().remove(&self.credential);
    }
}

enum End {
    Done(Jar),
    Stopped(Shown),
    Cancelled,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Renewal {
    Done,
    NeedsPerson,
    /// Nothing is lost; why it did not work this time.
    NotNow(&'static str),
    /// The person signs in or out at this moment.
    Cancelled,
}

pub struct Signins {
    me: Weak<Self>,
    host: Arc<dyn SigninHost>,
    repo: SigninsRepo,
    credentials: BrowserCredentialsRepo,
    entries: Mutex<HashMap<Id, Arc<Entry>>>,
    /// Credential → the name of the sign-in that uses it now.
    claims: Mutex<HashMap<Id, String>>,
}

/// Work that changes the state in several steps goes on when its caller does not:
/// a person who closes the window in the middle of a sign-out is signed out.
async fn to_the_end<T: Send + 'static>(
    work: impl std::future::Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    tokio::spawn(work)
        .await
        .unwrap_or_else(|e| Err(Error::Internal(format!("sign-in: {e}"))))
}

fn unknown() -> Error {
    Error::NotFound("sign-in".into())
}

/// Which password this is, without saying it: one that was typed is remembered
/// (`signin_password_marks`). A changed password has a new Keychain reference.
fn password_ref(c: &BrowserCredential) -> String {
    format!("{}|{}", c.keychain_ref, c.username)
}

impl Signins {
    pub fn new(host: Arc<dyn SigninHost>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            repo: SigninsRepo::new(host.pool()),
            credentials: BrowserCredentialsRepo::new(host.pool()),
            host,
            entries: Mutex::default(),
            claims: Mutex::default(),
        })
    }

    fn me(&self) -> Result<Arc<Self>> {
        self.me
            .upgrade()
            .ok_or_else(|| Error::Internal("sign-ins are shutting down".into()))
    }

    fn claims(&self) -> MutexGuard<'_, HashMap<Id, String>> {
        self.claims.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn claim(self: &Arc<Self>, credential: &Id, name: &str) -> Result<Claim> {
        let mut claims = self.claims();
        if let Some(other) = claims.get(credential) {
            return Err(Error::Conflict(format!(
                "“{other}” is signing in with the same account. Wait until it is done, or cancel it."
            )));
        }
        claims.insert(credential.clone(), name.to_string());
        drop(claims);
        Ok(Claim {
            signins: self.clone(),
            credential: credential.clone(),
        })
    }

    fn entry(&self, id: &str) -> Arc<Entry> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(id.to_string())
            .or_default()
            .clone()
    }

    /// The caller's own sign-in; anyone else's does not exist for them.
    pub async fn own(&self, user: &Id, id: &str) -> Result<SigninRow> {
        self.repo
            .get(id)
            .await?
            .filter(|r| r.user_id == *user)
            .ok_or_else(unknown)
    }

    async fn audit(&self, row: &SigninRow, action: &str, detail: serde_json::Value) {
        self.host
            .audit(NewAuditEntry {
                user_id: Some(row.user_id.clone()),
                action: format!("signin.{action}"),
                target: Some(row.id.clone()),
                detail: Some(detail),
                ip: None,
            })
            .await;
    }

    // -- What the person sees and edits ------------------------------------

    pub async fn list(&self, user: &Id) -> Result<Vec<SigninView>> {
        let mut out = Vec::new();
        for row in self.repo.list(user).await? {
            out.push(self.view(row).await?);
        }
        Ok(out)
    }

    pub async fn view(&self, row: SigninRow) -> Result<SigninView> {
        let credential = match &row.credential_id {
            Some(id) => self.credentials.get(id).await?,
            None => None,
        };
        let mut used_by = Vec::new();
        for b in self.repo.bindings_of(&row.id).await? {
            match self.repo.consumer_name(b.kind, &b.consumer_id).await? {
                Some(name) => used_by.push(SigninUse {
                    kind: b.kind,
                    id: b.consumer_id,
                    name,
                }),
                // The connection is gone: so is its use of the sign-in.
                None => self.repo.unbind(b.kind, &b.consumer_id).await?,
            }
        }
        let entry = self.entry(&row.id);
        let live = entry.live();
        let running = live.run.is_some();
        let shown = match (&live.run, &live.last) {
            (Some(run), _) => run.shown.clone(),
            (None, Some(last)) if last.state == row.state && last.reason == row.reason => {
                last.clone()
            }
            _ => Shown {
                state: row.state,
                reason: row.reason,
                ..Shown::working()
            },
        };
        let message = match (shown.state, shown.reason) {
            (_, Some(r)) => Some(r.message().to_string()),
            (SigninState::NeedsYou, None) => {
                Some("You have the page. Otto waits until the service opens.".to_string())
            }
            _ => None,
        };
        Ok(SigninView {
            credential: credential.map(|c| SigninCredential {
                id: c.id,
                workspace_id: c.workspace_id,
                domain: c.domain,
                username: c.username,
            }),
            hosts: row.hosts,
            provider: row.provider,
            state: shown.state,
            two_factor: shown.two_factor,
            reason: shown.reason,
            message,
            at_host: shown.at_host,
            error_code: shown.error_code,
            options: shown.options,
            page_id: running.then(|| signin_tab_id(&row.id)),
            renewing: live.renewing.is_some(),
            last_success_at: row.last_success_at,
            expires_at: row
                .expires_at
                .filter(|_| row.state == SigninState::SignedIn),
            used_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
            id: row.id,
            name: row.name,
            url: row.url,
        })
    }

    pub async fn get(&self, user: &Id, id: &str) -> Result<SigninView> {
        let row = self.own(user, id).await?;
        self.view(row).await
    }

    async fn check_credential(&self, user: &Id, id: &Id) -> Result<BrowserCredential> {
        let gone = || Error::Invalid(Reason::CredentialMissing.message().into());
        let c = self.credentials.get(id).await?.ok_or_else(gone)?;
        if !self.host.may_use_credentials(user, &c.workspace_id).await? {
            return Err(gone());
        }
        Ok(c)
    }

    pub async fn create(&self, user: &Id, req: CreateSignin) -> Result<SigninView> {
        let now = Utc::now().to_rfc3339();
        let row = SigninRow {
            id: otto_core::new_id(),
            user_id: user.clone(),
            name: clean_name(&req.name)?,
            url: clean_url(&req.url)?,
            credential_id: Some(self.check_credential(user, &req.credential_id).await?.id),
            hosts: clean_hosts(&req.hosts)?,
            provider: clean_provider(req.provider.as_deref())?,
            state: SigninState::SignedOut,
            reason: None,
            last_success_at: None,
            expires_at: None,
            created_at: now.clone(),
            updated_at: now,
        };
        self.repo.insert(&row).await?;
        self.audit(&row, "create", json!({"url": row.url, "hosts": row.hosts}))
            .await;
        self.host.changed(user);
        self.view(row).await
    }

    pub async fn update(&self, user: &Id, id: &str, req: UpdateSignin) -> Result<SigninView> {
        let old = self.own(user, id).await?;
        let mut row = old.clone();
        if let Some(name) = &req.name {
            row.name = clean_name(name)?;
        }
        if let Some(url) = &req.url {
            row.url = clean_url(url)?;
        }
        if let Some(c) = &req.credential_id {
            row.credential_id = Some(self.check_credential(user, c).await?.id);
        }
        if let Some(hosts) = &req.hosts {
            row.hosts = clean_hosts(hosts)?;
        }
        if let Some(p) = &req.provider {
            row.provider = clean_provider(Some(p))?;
        }
        if row != old {
            let me = self.me()?;
            to_the_end(async move { me.replace(&old, &row).await }).await?;
        }
        self.get(user, id).await
    }

    async fn replace(&self, old: &SigninRow, row: &SigninRow) -> Result<()> {
        // A run under way was started for the old values.
        self.stop(&row.id).await;
        let entry = self.entry(&row.id);
        let _commit = entry.commit.lock().await;
        // Not there any more when a delete came first: then nothing is written.
        if !self.repo.edit(row).await? {
            return Err(unknown());
        }
        if row.url != old.url || row.credential_id != old.credential_id {
            self.forget(&row.id, &entry, Reason::Changed).await?;
        }
        self.audit(row, "update", json!({"url": row.url, "hosts": row.hosts}))
            .await;
        self.host.changed(&row.user_id);
        Ok(())
    }

    pub async fn delete(&self, user: &Id, id: &str) -> Result<()> {
        let row = self.own(user, id).await?;
        let me = self.me()?;
        to_the_end(async move { me.remove(&row).await }).await
    }

    async fn remove(&self, row: &SigninRow) -> Result<()> {
        self.stop(&row.id).await;
        let entry = self.entry(&row.id);
        let commit = entry.commit.lock().await;
        // The secret first: a row without cookies is harmless, not the reverse.
        self.forget(&row.id, &entry, Reason::SignedOutByYou).await?;
        self.repo.delete(&row.id).await?;
        drop(commit);
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&row.id);
        self.host.clear_notice(&row.id, &row.user_id).await;
        self.audit(row, "delete", json!({"url": row.url})).await;
        self.host.changed(&row.user_id);
        Ok(())
    }

    /// Forget the cookies here. The provider's own session is not ended.
    pub async fn sign_out(&self, user: &Id, id: &str) -> Result<SigninView> {
        let row = self.own(user, id).await?;
        let me = self.me()?;
        to_the_end(async move {
            me.stop(&row.id).await;
            let entry = me.entry(&row.id);
            {
                let _commit = entry.commit.lock().await;
                me.forget(&row.id, &entry, Reason::SignedOutByYou).await?;
            }
            me.host.clear_notice(&row.id, &row.user_id).await;
            me.audit(&row, "sign_out", json!({})).await;
            me.host.changed(&row.user_id);
            Ok(())
        })
        .await?;
        self.get(user, id).await
    }

    /// Sign out, with `entry.commit` held. In this order: from the first line on
    /// nobody gets the cookies, what they opened closes, and whoever still brings
    /// new ones is too late; a Keychain that fails at the end leaves a row that says signed out.
    async fn forget(&self, id: &str, entry: &Entry, why: Reason) -> Result<()> {
        {
            let mut live = entry.live();
            live.generation += 1;
            live.jar = None;
            live.jar_read = true;
            live.last = None;
            live.session = watch::Sender::default();
        }
        let rested = self.repo.rest(id, SigninState::SignedOut, Some(why)).await;
        // Whatever became of the row: the cookies go.
        let deleted = delete_async(self.host.secrets(), &Jar::key(id)).await;
        rested.and(deleted)
    }

    /// End what goes on for this sign-in, a renewal included, and wait for it.
    /// One that does not end in time brings its cookies too late (`generation`).
    async fn stop(&self, id: &str) {
        self.cancel_run(id).await;
        self.cancel_renewal(id).await;
    }

    /// Whether none is left.
    async fn cancel_renewal(&self, id: &str) -> bool {
        let entry = self.entry(id);
        let Some(cancel) = entry.live().renewing.clone() else {
            return true;
        };
        cancel.notify_one();
        entry.until(|l| l.renewing.is_none()).await
    }

    // -- Runs ----------------------------------------------------------------

    /// Start signing in: the person asked for it, so a prompt on their phone is
    /// theirs. A run already under way is the answer.
    pub async fn start(&self, user: &Id, id: &str, req: StartSignin) -> Result<SigninView> {
        let row = self.own(user, id).await?;
        let entry = self.entry(id);
        // One that was told to end is not joined.
        let ending = |l: &Live| l.run.as_ref().is_some_and(|r| r.cancelled);
        if !entry.until(|l| !ending(l)).await {
            return Err(still_closing());
        }
        if entry.live().run.is_some() {
            return self.view(row).await;
        }
        let credential = match &row.credential_id {
            Some(c) => self.check_credential(user, c).await?,
            None => return Err(Error::Invalid(Reason::CredentialMissing.message().into())),
        };
        if row.hosts.is_empty() {
            return Err(Error::Invalid(
                "Confirm the hosts that may get the password first.".into(),
            ));
        }
        let me = self.me()?;
        let cancel = Arc::new(Notify::new());
        let (code, code_rx) = mpsc::channel(1);
        let mut running = None;
        {
            let mut live = entry.live();
            if live.run.is_none() {
                live.last = None;
                // From here on no renewal starts.
                live.run = Some(Run {
                    shown: Shown::working(),
                    cancel: cancel.clone(),
                    cancelled: false,
                    code,
                });
                running = Some(Running(entry.clone()));
            }
        }
        let Some(running) = running else {
            return self.view(row).await;
        };
        let claim = me
            .clear_the_way(&row, &credential, req.retry_refused_password)
            .await?;
        let generation = entry.live().generation;
        self.audit(&row, "start", json!({"url": row.url})).await;
        self.host.changed(user);
        let task_row = row.clone();
        tokio::spawn(async move {
            let end = me
                .drive(&task_row, &entry, Mode::Interactive, (cancel, code_rx))
                .await;
            drop(claim);
            me.finish(&task_row, &entry, generation, end).await;
            drop(running);
            me.host.changed(&task_row.user_id);
        });
        self.view(row).await
    }

    /// What must be out of the way before a run: a renewal on the same page, a
    /// run with the same account, and a password nobody accepted last time.
    async fn clear_the_way(
        self: &Arc<Self>,
        row: &SigninRow,
        credential: &BrowserCredential,
        retry: bool,
    ) -> Result<Claim> {
        if !self.cancel_renewal(&row.id).await {
            return Err(still_closing());
        }
        // The mark is read with the claim in hand: the run that would write it
        // cannot be under way.
        let claim = self.claim(&credential.id, &row.name)?;
        let used = password_ref(credential);
        if !retry && self.repo.password_marked(&credential.id, &used).await? {
            return Err(Error::Conflict(PASSWORD_MARKED.into()));
        }
        Ok(claim)
    }

    pub async fn cancel(&self, user: &Id, id: &str) -> Result<SigninView> {
        self.own(user, id).await?;
        self.cancel_run(id).await;
        self.get(user, id).await
    }

    async fn cancel_run(&self, id: &str) {
        let entry = self.entry(id);
        {
            let mut live = entry.live();
            let Some(run) = live.run.as_mut() else {
                return;
            };
            run.cancelled = true;
            run.cancel.notify_one();
        }
        // The run closes its page first.
        entry
            .until(|l| l.run.as_ref().is_none_or(|r| !r.cancelled))
            .await;
    }

    /// Relay the code the person typed, once, to the page that asks for it.
    pub async fn code(&self, user: &Id, id: &str, code: String) -> Result<SigninView> {
        self.own(user, id).await?;
        let code = code.replace([' ', '-'], "");
        if !(4..=12).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(Error::Invalid(
                "Enter the code as your app or message shows it.".into(),
            ));
        }
        let not_asked = || Error::Conflict("The sign-in does not ask for a code now.".into());
        let entry = self.entry(id);
        let tx = {
            let live = entry.live();
            let run = live.run.as_ref().ok_or_else(not_asked)?;
            let asks = run
                .shown
                .two_factor
                .as_ref()
                .is_some_and(|t| t.kind == TwoFactorKind::Code);
            if !asks {
                return Err(not_asked());
            }
            run.code.clone()
        };
        let (reply, answer) = oneshot::channel();
        tx.try_send((code, reply)).map_err(|_| not_asked())?;
        tokio::time::timeout(Duration::from_secs(10), answer)
            .await
            .ok()
            .and_then(std::result::Result::ok)
            .ok_or_else(not_asked)??;
        self.get(user, id).await
    }

    fn show(&self, row: &SigninRow, entry: &Entry, shown: &Shown) -> bool {
        let mut live = entry.live();
        let Some(run) = live.run.as_mut() else {
            return false;
        };
        if run.shown == *shown {
            return false;
        }
        run.shown = shown.clone();
        drop(live);
        self.host.changed(&row.user_id);
        true
    }

    async fn drive(&self, row: &SigninRow, entry: &Entry, mode: Mode, person: Person) -> End {
        let failed = |r| End::Stopped(Shown::stopped(SigninState::Failed, r));
        let credential = match &row.credential_id {
            Some(id) => self.check_credential(&row.user_id, id).await.ok(),
            None => None,
        };
        let Some(credential) = credential else {
            return failed(Reason::CredentialMissing);
        };
        let Some(app_host) = host_of(&row.url) else {
            return failed(Reason::UnknownPage);
        };
        // Unreadable ones are only missed here: the person signs in from scratch.
        // A renewal has read them before it came here.
        let jar = self.jar(row, entry).await.map_or(None, |(jar, _)| jar);
        let policy = (mode == Mode::Silent).then(|| {
            Arc::new(SilentPolicy::new(
                app_host.clone(),
                row.hosts.clone(),
                credential.username.clone(),
            ))
        });
        let open = OpenPage {
            signin_id: row.id.clone(),
            workspace_id: credential.workspace_id.clone(),
            owner_id: row.user_id.clone(),
            cookies: jar
                .as_ref()
                .map(|j| j.for_renewal(&app_host))
                .unwrap_or_default(),
            policy: policy.clone().map(|p| p as Arc<dyn NavPolicy>),
        };
        let (host, turn) = (self.host.clone(), entry.page.clone());
        let mut opening = tokio::spawn(async move {
            let turn = turn.lock_owned().await;
            (host.open_page(open).await, turn)
        });
        let page = tokio::select! {
            opened = &mut opening => opened.map_or_else(
                |e| Err(Error::Internal(format!("open the page: {e}"))),
                |(page, _turn)| page,
            ),
            () = person.0.notified() => {
                // The browser goes on starting: close what comes of it.
                tokio::spawn(async move {
                    if let Ok((Ok(page), _turn)) = opening.await {
                        page.close().await;
                    }
                });
                return End::Cancelled;
            }
        };
        let page = match page {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(signin = %row.id, "sign-in page: {e}");
                return failed(Reason::BrowserUnavailable);
            }
        };
        let target = Target {
            app_host: app_host.clone(),
            hosts: row.hosts.clone(),
            username: credential.username.clone(),
            provider: row.provider.clone(),
        };
        let machine = Machine::new(mode, target.clone())
            .behind_access(jar.is_some_and(|j| j.passed_access(&app_host)));
        let run = Driver {
            signins: self,
            row,
            entry,
            page: page.as_ref(),
            policy: policy.as_deref(),
            target,
            credential: &credential,
        };
        let end = run.go(machine, person).await;
        page.close().await;
        end
    }

    async fn finish(&self, row: &SigninRow, entry: &Entry, generation: u64, end: End) {
        let result = match end {
            End::Done(jar) => self.succeed(row, entry, generation, jar).await.map(|_| ()),
            End::Cancelled => {
                self.host.clear_notice(&row.id, &row.user_id).await;
                self.audit(row, "cancel", json!({})).await;
                Ok(())
            }
            End::Stopped(shown) => {
                let detail = json!({
                    "reason": shown.reason, "host": shown.at_host, "code": shown.error_code,
                });
                self.audit(row, "stopped", detail).await;
                self.stopped(row, entry, generation, shown).await
            }
        };
        if let Err(e) = result {
            tracing::warn!(signin = %row.id, "sign-in result: {e}");
            // The row stays as it was: say what became of the person's sign-in.
            self.host
                .notify(SigninNotice {
                    signin_id: row.id.clone(),
                    owner: row.user_id.clone(),
                    title: format!("The sign-in to “{}” was not saved", row.name),
                    body: "Otto could not store how the sign-in ended. Unlock the Keychain, then sign in again."
                        .into(),
                })
                .await;
        }
    }

    async fn stopped(
        &self,
        row: &SigninRow,
        entry: &Entry,
        generation: u64,
        shown: Shown,
    ) -> Result<()> {
        let body = shown.reason.map(|r| r.message()).unwrap_or_default();
        {
            let _commit = entry.commit.lock().await;
            if entry.live().generation != generation {
                return Ok(()); // Signed out or edited meanwhile: that stands.
            }
            let (state, reason) = (shown.state, shown.reason);
            entry.live().last = Some(shown);
            self.repo.rest(&row.id, state, reason).await?;
        }
        self.host
            .notify(SigninNotice {
                signin_id: row.id.clone(),
                owner: row.user_id.clone(),
                title: format!("“{}” is not signed in", row.name),
                body: body.into(),
            })
            .await;
        Ok(())
    }

    /// Keep the cookies, unless the sign-in was edited, signed out or deleted
    /// while the run went on (`generation` moved): then they belong to nobody.
    async fn succeed(
        &self,
        row: &SigninRow,
        entry: &Entry,
        generation: u64,
        jar: Jar,
    ) -> Result<bool> {
        let commit = entry.commit.lock().await;
        let current = self
            .repo
            .get(&row.id)
            .await?
            .is_some_and(|now| now.url == row.url && now.credential_id == row.credential_id);
        if !current || entry.live().generation != generation {
            return Ok(false);
        }
        let app_host = host_of(&row.url).unwrap_or_default();
        let expires = jar.expires_at(&app_host).map(|t| t.to_rfc3339());
        let key = Jar::key(&row.id);
        let before = entry.live().jar.clone();
        put_async(self.host.secrets(), &key, &serde_json::to_string(&jar)?).await?;
        if let Err(e) = self.repo.succeeded(&row.id, expires.clone()).await {
            // No session without a row that says so: the item goes back to what
            // the row and the memory still say.
            let back = match before {
                Some(old) => {
                    put_async(self.host.secrets(), &key, &serde_json::to_string(&*old)?).await
                }
                None => delete_async(self.host.secrets(), &key).await,
            };
            if let Err(e) = back {
                tracing::warn!(signin = %row.id, "sign-in cookies: {e}");
            }
            return Err(e);
        }
        {
            let mut live = entry.live();
            live.jar = Some(Arc::new(jar));
            live.jar_read = true;
            live.generation += 1;
            live.renewal_failed = None;
            live.last = None;
        }
        drop(commit);
        if let Some(c) = &row.credential_id {
            let _ = self.credentials.touch_last_used(c).await;
        }
        self.host.clear_notice(&row.id, &row.user_id).await;
        self.audit(row, "signed_in", json!({"expires_at": expires}))
            .await;
        Ok(true)
    }

    /// The cookies and their generation, read together. `Err`: the Keychain does
    /// not open now, which says nothing about the session.
    async fn jar(&self, row: &SigninRow, entry: &Entry) -> Result<(Option<Arc<Jar>>, u64)> {
        {
            let live = entry.live();
            if live.jar_read {
                return Ok((live.jar.clone(), live.generation));
            }
        }
        let stored = match get_async(self.host.secrets(), &Jar::key(&row.id)).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(signin = %row.id, "sign-in cookies: {e}");
                return Err(Error::Upstream(format!(
                    "Otto could not read the session of “{}” from the Keychain. Unlock the Keychain, then try again.",
                    row.name
                )));
            }
        };
        let jar = stored
            .and_then(|s| serde_json::from_str::<Jar>(&s).ok())
            .map(Arc::new);
        let mut live = entry.live();
        if !live.jar_read {
            live.jar = jar;
            live.jar_read = true;
        }
        Ok((live.jar.clone(), live.generation))
    }

    // -- Silent renewal --------------------------------------------------------

    /// Renew without the person, unless `refused` is no longer the newest
    /// pass. `gone`: the old pass no longer works. `Err` is "signed out", or
    /// "not now" when the session is not over (no network after sleep, a Keychain
    /// that takes nothing): then the next need tries again, after a pause.
    async fn renew_silently(&self, row: &SigninRow, refused: u64, gone: bool) -> Result<()> {
        let entry = self.entry(&row.id);
        let one = entry.renew.clone().lock_owned().await;
        self.may_lend(row).await?;
        self.jar(row, &entry).await?;
        let (me, row) = (self.me()?, row.clone());
        // With the lock in hand: whoever comes next finds the result, also when
        // the request that asked is gone by then.
        to_the_end(async move {
            let _one = one;
            me.renew_now(&row, &entry, refused, gone).await
        })
        .await
    }

    async fn renew_now(
        &self,
        row: &SigninRow,
        entry: &Arc<Entry>,
        refused: u64,
        gone: bool,
    ) -> Result<()> {
        enum Now {
            Renewed(bool),
            /// The person is signing in at this moment.
            Theirs,
            /// It did not work a moment ago, for this reason.
            Paused(&'static str),
            /// Tried for this pass already.
            Tried {
                told: bool,
            },
            Try,
        }
        let cancel = Arc::new(Notify::new());
        let now = {
            let mut live = entry.live();
            if live.generation != refused {
                Now::Renewed(live.jar.is_some())
            } else if live.run.is_some() {
                Now::Theirs
            } else if let Some((_, why)) =
                live.not_now.filter(|(at, _)| at.elapsed() < NOT_NOW_PAUSE)
            {
                Now::Paused(why)
            } else if live.renewal_failed == Some(refused) {
                Now::Tried { told: true }
            } else if live
                .renewed_at
                .is_some_and(|t| t.elapsed() < RENEW_AT_MOST_EVERY)
            {
                // The gate refuses even a fresh pass: asking again will not help.
                live.renewal_failed = Some(refused);
                Now::Tried { told: false }
            } else {
                live.renewing = Some(cancel.clone());
                live.renewed_at = Some(Instant::now());
                live.not_now = None;
                Now::Try
            }
        };
        match now {
            Now::Renewed(true) => return Ok(()),
            Now::Renewed(false) | Now::Theirs => return Err(over(row)),
            Now::Paused(why) => return Err(not_now(row, why)),
            Now::Tried { told } => {
                self.lapsed(row, entry, refused, gone, !told).await;
                return Err(over(row));
            }
            Now::Try => {}
        }
        self.host.changed(&row.user_id);
        let Some(me) = self.me.upgrade() else {
            entry.live().renewing = None;
            return Err(over(row));
        };
        // On a task of its own: a panic must not leave `renewing` set.
        let (task_row, task_entry) = (row.clone(), entry.clone());
        let renewed = tokio::spawn(async move {
            // Nobody is there to type a code.
            let nobody = (cancel, mpsc::channel(1).1);
            let end = me.drive(&task_row, &task_entry, Mode::Silent, nobody).await;
            let came = match end {
                End::Done(jar) => match me.succeed(&task_row, &task_entry, refused, jar).await {
                    Ok(true) => Renewal::Done,
                    Ok(false) => Renewal::NeedsPerson,
                    // The provider said yes: the session is not over.
                    Err(e) => {
                        tracing::warn!(signin = %task_row.id, "renewed sign-in: {e}");
                        Renewal::NotNow("Otto could not save the session. Unlock the Keychain, then try again in a moment.")
                    }
                },
                End::Stopped(s)
                    if matches!(
                        s.reason,
                        Some(Reason::Unreachable | Reason::BrowserUnavailable)
                    ) =>
                {
                    Renewal::NotNow("Its address or Otto's browser did not answer.")
                }
                End::Cancelled => Renewal::Cancelled,
                End::Stopped(_) => Renewal::NeedsPerson,
            };
            let mut live = task_entry.live();
            live.renewing = None;
            match came {
                Renewal::Done => {}
                Renewal::NeedsPerson => live.renewal_failed = Some(refused),
                Renewal::NotNow(why) => {
                    live.renewed_at = None;
                    live.not_now = Some((Instant::now(), why));
                }
                Renewal::Cancelled => live.renewed_at = None,
            }
            came
        })
        .await
        .unwrap_or(Renewal::NeedsPerson);
        entry.live().renewing = None;
        if renewed == Renewal::NeedsPerson {
            self.audit(row, "renewal_stopped", json!({})).await;
            self.lapsed(row, entry, refused, gone, true).await;
        }
        self.host.changed(&row.user_id);
        match renewed {
            Renewal::Done => Ok(()),
            Renewal::NeedsPerson | Renewal::Cancelled => Err(over(row)),
            Renewal::NotNow(why) => Err(not_now(row, why)),
        }
    }

    /// Only the person can get another pass: say so once, and call the sign-in
    /// signed out when the old pass no longer works.
    async fn lapsed(
        &self,
        row: &SigninRow,
        entry: &Entry,
        generation: u64,
        gone: bool,
        tell: bool,
    ) {
        {
            let _commit = entry.commit.lock().await;
            let signed_in = matches!(
                self.repo.get(&row.id).await,
                Ok(Some(now)) if now.state == SigninState::SignedIn
            );
            if !signed_in || entry.live().generation != generation {
                return; // Signed in again or out by the person, or already told.
            }
            let why = Some(Reason::RenewalNeedsYou);
            if gone {
                let rested = self.repo.rest(&row.id, SigninState::SignedOut, why).await;
                if let Err(e) = rested {
                    tracing::warn!(signin = %row.id, "sign-in state: {e}");
                }
            }
        }
        if gone {
            self.host.changed(&row.user_id);
        }
        if tell {
            self.host
                .notify(SigninNotice {
                    signin_id: row.id.clone(),
                    owner: row.user_id.clone(),
                    title: format!("Sign in to “{}” again", row.name),
                    body: "The session cannot be renewed without you. Otto sent nothing to your phone."
                        .into(),
                })
                .await;
        }
    }

    /// One pass of the background loop: renew what is in use and about to end,
    /// let the rest expire.
    pub async fn renew_due(&self) {
        self.end_what_may_not_be_lent().await;
        let rows = match self.repo.signed_in().await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!("sign-in renewals: {e}");
                return;
            }
        };
        let now = Utc::now();
        for row in rows {
            let Some(ends) = row
                .expires_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            else {
                continue;
            };
            let left = ends.with_timezone(&Utc) - now;
            if left > RENEW_BEFORE {
                continue;
            }
            let entry = self.entry(&row.id);
            let (generation, failed, busy) = {
                let live = entry.live();
                (live.generation, live.renewal_failed, live.run.is_some())
            };
            if busy {
                continue;
            }
            let used = self
                .repo
                .bindings_of(&row.id)
                .await
                .is_ok_and(|b| !b.is_empty());
            let expired = left <= chrono::Duration::zero();
            if used && failed != Some(generation) {
                // What came of it is recorded inside.
                let _ = self.renew_silently(&row, generation, expired).await;
            } else if expired {
                if used {
                    self.lapsed(&row, &entry, generation, true, false).await;
                } else {
                    let _ = self
                        .repo
                        .rest(&row.id, SigninState::SignedOut, Some(Reason::Expired))
                        .await;
                    self.host.changed(&row.user_id);
                }
            }
        }
    }

    /// An open tunnel asks for nothing any more, so its owner's right to the
    /// credential is looked at here too.
    async fn end_what_may_not_be_lent(&self) {
        let rows = match self.repo.all().await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!("sign-in rights: {e}");
                return;
            }
        };
        for row in rows {
            // Also one that is not signed in: what an earlier pass opened may
            // still be open. `Err` is "signed out", or "not known now": then
            // nothing ends.
            let _ = self.may_lend(&row).await;
        }
    }

    /// No run outlives the daemon: "Enter 47 on your phone" from before a restart
    /// is about a page that is gone. Settings still says how each one stands.
    async fn clear_old_notices(&self) {
        let rows = match self.repo.all().await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!("sign-in notices: {e}");
                return;
            }
        };
        for row in rows {
            if self.entry(&row.id).live().run.is_none() {
                self.host.clear_notice(&row.id, &row.user_id).await;
            }
        }
    }

    /// The background loop. Abort the handle to stop it.
    pub fn spawn_renewals(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            if let Some(me) = me.upgrade() {
                me.clear_old_notices().await;
            }
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let Some(me) = me.upgrade() else { return };
                me.renew_due().await;
            }
        })
    }

    // -- Consumers -------------------------------------------------------------

    pub async fn binding_view(
        &self,
        user: &Id,
        kind: SigninConsumer,
        id: &str,
    ) -> Result<Option<BindingView>> {
        let Some(b) = self.repo.binding(kind, id).await? else {
            return Ok(None);
        };
        let Some(row) = self.repo.get(&b.signin_id).await? else {
            return Ok(None);
        };
        let running = self
            .entry(&row.id)
            .live()
            .run
            .as_ref()
            .map(|r| r.shown.state);
        Ok(Some(BindingView {
            kind,
            consumer_id: b.consumer_id,
            signin_id: row.id,
            signin_name: row.name,
            state: running.unwrap_or(row.state),
            yours: row.user_id == *user,
            options: b.options,
        }))
    }

    /// `url`: the consumer's address when it has one; a sign-in for another host
    /// could never be used there.
    pub async fn bind(&self, user: &Id, b: Binding, url: Option<&str>) -> Result<BindingView> {
        let row = self.own(user, &b.signin_id).await?;
        if let Some(url) = url {
            let same = matches!(
                (Url::parse(&row.url), Url::parse(url)),
                (Ok(a), Ok(b)) if a.origin() == b.origin()
            );
            if !same {
                return Err(Error::Invalid(format!(
                    "“{}” signs in to {}. This connection has another address.",
                    row.name,
                    host_of(&row.url).unwrap_or_default(),
                )));
            }
        }
        self.repo.bind(&b).await?;
        let detail = json!({"kind": b.kind.as_str(), "consumer": b.consumer_id});
        self.audit(&row, "use", detail).await;
        self.host.changed(user);
        self.binding_view(user, b.kind, &b.consumer_id)
            .await?
            .ok_or_else(unknown)
    }

    /// Whoever may configure the consumer may stop it from using a sign-in.
    pub async fn unbind(&self, user: &Id, kind: SigninConsumer, id: &str) -> Result<()> {
        let Some(b) = self.repo.binding(kind, id).await? else {
            return Ok(());
        };
        self.repo.unbind(kind, id).await?;
        if let Some(row) = self.repo.get(&b.signin_id).await? {
            let detail = json!({"kind": kind.as_str(), "consumer": id, "by": user});
            self.audit(&row, "stop_use", detail).await;
            self.host.changed(&row.user_id);
        }
        self.host.changed(user);
        Ok(())
    }

    pub async fn binding(&self, kind: SigninConsumer, id: &str) -> Result<Option<Binding>> {
        self.repo.binding(kind, id).await
    }

    async fn bound(&self, kind: SigninConsumer, id: &str) -> Result<Option<SigninRow>> {
        match self.repo.binding(kind, id).await? {
            Some(b) => self.repo.get(&b.signin_id).await,
            None => Ok(None),
        }
    }

    /// The owner lends their session to a connection for as long as they may use
    /// its credential themselves: asked at every use, not only when they signed
    /// in. After that the session is over for everyone.
    async fn may_lend(&self, row: &SigninRow) -> Result<()> {
        let credential = match &row.credential_id {
            Some(id) => self.credentials.get(id).await?,
            None => None,
        };
        let allowed = match credential {
            Some(c) => {
                self.host
                    .may_use_credentials(&row.user_id, &c.workspace_id)
                    .await?
            }
            None => false,
        };
        if allowed {
            return Ok(());
        }
        let (me, gone) = (self.me()?, row.clone());
        to_the_end(async move { me.take_back(&gone).await }).await?;
        Err(over(row))
    }

    async fn take_back(&self, row: &SigninRow) -> Result<()> {
        self.stop(&row.id).await;
        let entry = self.entry(&row.id);
        let _commit = entry.commit.lock().await;
        let Some(now) = self.repo.get(&row.id).await? else {
            return Ok(());
        };
        // A pass that ran out, or a sign-in that failed after it, leaves cookies
        // and open connections behind.
        let held = matches!(self.jar(row, &entry).await, Ok((Some(_), _)))
            || entry.live().session.receiver_count() > 0;
        let holds = now.state == SigninState::SignedIn || held;
        if holds && now.credential_id == row.credential_id {
            let forgotten = self
                .forget(&row.id, &entry, Reason::CredentialMissing)
                .await;
            if let Err(e) = forgotten {
                tracing::warn!(signin = %row.id, "sign-in cookies: {e}");
            }
            self.audit(row, "credential_gone", json!({})).await;
            self.host.changed(&row.user_id);
        }
        Ok(())
    }

    /// What goes out to `url` now, and the generation it was read with.
    async fn cookies_of(&self, row: &SigninRow, url: &Url) -> Result<(Option<SigninCookies>, u64)> {
        let entry = self.entry(&row.id);
        // Before the cookies: a sign-out in between ends these too.
        let session = Session::of(&entry.live().session);
        let (jar, generation) = self.jar(row, &entry).await?;
        let now = Utc::now();
        let header = jar
            .unwrap_or_default()
            .header_for(&row.url, url, now.timestamp() as f64)?;
        let signed_in = row
            .last_success_at
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok());
        let cookies = header.map(|h| {
            let mut c = SigninCookies::new(h, generation, row.id.clone(), row.name.clone());
            c.identity_hosts = row.hosts.clone().into();
            c.fresh = signed_in.is_some_and(|t| now.signed_duration_since(t) < FRESH);
            c.session = session;
            c
        });
        Ok((cookies, generation))
    }

    /// What a renewal that just worked brought.
    async fn renewed(&self, row: &SigninRow, url: &Url) -> Result<SigninCookies> {
        self.cookies_of(row, url).await?.0.ok_or_else(|| over(row))
    }
}

impl SigninSource for Signins {
    fn cookies<'a>(
        &'a self,
        kind: SigninConsumer,
        id: &'a str,
        url: &'a Url,
    ) -> BoxFuture<'a, Result<Option<SigninCookies>>> {
        Box::pin(async move {
            let Some(row) = self.bound(kind, id).await? else {
                return Ok(None);
            };
            // The address first: a wrong one is wrong whatever the state.
            Jar::default().header_for(&row.url, url, 0.0)?;
            if row.state != SigninState::SignedIn {
                return Err(over(&row));
            }
            self.may_lend(&row).await?;
            let (found, generation) = self.cookies_of(&row, url).await?;
            if let Some(cookies) = found {
                return Ok(Some(cookies));
            }
            // The pass ran out between two uses: one silent try.
            self.renew_silently(&row, generation, true).await?;
            self.renewed(&row, url).await.map(Some)
        })
    }

    fn renew<'a>(
        &'a self,
        kind: SigninConsumer,
        id: &'a str,
        url: &'a Url,
        refused: u64,
    ) -> BoxFuture<'a, Result<SigninCookies>> {
        Box::pin(async move {
            let row = self.bound(kind, id).await?.ok_or_else(|| {
                Error::Invalid("This connection no longer uses a sign-in. Try again.".into())
            })?;
            self.renew_silently(&row, refused, true).await?;
            self.renewed(&row, url).await
        })
    }

    fn used<'a>(
        &'a self,
        kind: SigninConsumer,
        id: &'a str,
    ) -> BoxFuture<'a, Result<Option<SigninUsed>>> {
        Box::pin(async move {
            let Some(b) = self.repo.binding(kind, id).await? else {
                return Ok(None);
            };
            Ok(self.repo.get(&b.signin_id).await?.map(|row| SigninUsed {
                url: row.url,
                owner_id: row.user_id,
                tcp: b.options.tcp,
            }))
        })
    }
}

fn over(row: &SigninRow) -> Error {
    signed_out(&row.name, &row.id)
}

fn not_now(row: &SigninRow, why: &str) -> Error {
    Error::Upstream(format!("“{}” could not be renewed now. {why}", row.name))
}

fn still_closing() -> Error {
    Error::Upstream("The last page of this sign-in is still closing. Try again in a moment.".into())
}

/// One run on one page.
struct Driver<'a> {
    signins: &'a Signins,
    row: &'a SigninRow,
    entry: &'a Entry,
    page: &'a dyn SigninPage,
    policy: Option<&'a SilentPolicy>,
    target: Target,
    credential: &'a BrowserCredential,
}

/// The person at a sign-in: tells it they cancelled, and hands over their codes.
/// A renewal has the first half only.
type Person = (Arc<Notify>, mpsc::Receiver<(String, CodeReply)>);

impl Driver<'_> {
    async fn go(&self, mut machine: Machine, (cancel, mut codes): Person) -> End {
        let stopped = |r| End::Stopped(Shown::stopped(SigninState::Failed, r));
        let opened = tokio::select! {
            opened = self.page.open(&self.row.url) => opened,
            () = cancel.notified() => return End::Cancelled,
        };
        if let Err(e) = opened {
            // A renewal the policy stopped fails here too.
            tracing::info!(signin = %self.row.id, "sign-in page: {e}");
            return stopped(if self.policy.is_some_and(SilentPolicy::stopped) {
                Reason::RenewalNeedsYou
            } else {
                Reason::Unreachable
            });
        }
        let mut taken = false;
        let started = Instant::now();
        let mut unreadable: Option<Instant> = None;
        loop {
            tokio::select! {
                () = cancel.notified() => return End::Cancelled,
                Some((code, reply)) = codes.recv() => {
                    let _ = reply.send(self.relay(code).await);
                    continue;
                }
                () = tokio::time::sleep(POLL) => {}
            }
            if self.policy.is_some_and(SilentPolicy::stopped) {
                return stopped(Reason::RenewalNeedsYou);
            }
            if !self.page.alive() {
                return stopped(Reason::PageClosed);
            }
            if self.policy.is_none() && self.page.watched() {
                machine.person_took_over();
            }
            let read = tokio::select! {
                read = self.page.read(&self.target) => read,
                () = cancel.notified() => return End::Cancelled,
            };
            let facts = match read {
                Ok(f) => {
                    unreadable = None;
                    f
                }
                Err(_) if unreadable.get_or_insert_with(Instant::now).elapsed() < UNREADABLE => {
                    continue
                }
                Err(_) => Facts {
                    kind: Kind::Loading,
                    ..Facts::default()
                },
            };
            let passed = facts.host == self.target.app_host
                && self
                    .page
                    .cookies()
                    .await
                    .is_ok_and(|cookies| Jar { cookies }.passed_access(&self.target.app_host));
            let mut step = machine.step(&facts, passed, started.elapsed());
            if !taken
                && machine.password_sent()
                && (step == Step::Done || machine.password_taken(&facts))
            {
                taken = true;
                self.unmark().await;
            }
            if let Step::Do(act) = step {
                step = match self.act(act).await {
                    Some(why) => machine.refused(&facts, why),
                    None => Step::Wait,
                };
            }
            match step {
                Step::Done => match self.page.cookies().await {
                    Ok(c) => {
                        return End::Done(Jar::kept(c, &self.target.app_host, &self.target.hosts))
                    }
                    Err(_) => return stopped(Reason::PageClosed),
                },
                Step::Stop(shown) => return End::Stopped(shown),
                Step::Wait | Step::Do(_) => {}
            }
            if self.signins.show(self.row, self.entry, &machine.shown) {
                self.tell(&machine.shown).await;
            }
        }
    }

    /// Do it on the page; `Some` when the page itself refused before anything
    /// was typed.
    async fn act(&self, act: Act) -> Option<Refusal> {
        let mut marked_now = false;
        let input = match act {
            Act::Username => Input::Username,
            Act::Press(p) => Input::Press(p),
            Act::Password => {
                let secrets = self.signins.host.secrets();
                let password = match get_async(secrets, &self.credential.keychain_ref).await {
                    Ok(Some(p)) if !p.is_empty() => p,
                    _ => return Some(Refusal::Field),
                };
                // The mark goes first: whatever happens from here on, the same
                // password is not typed again by itself.
                match self.mark().await {
                    Ok(new) => marked_now = new,
                    Err(e) => {
                        tracing::warn!(signin = %self.row.id, "password mark: {e}");
                        return Some(Refusal::Field);
                    }
                }
                Input::Password(password)
            }
        };
        match self.page.act(&self.target, &input).await {
            Ok(Ok(())) => None,
            Ok(Err(why)) => {
                // Nothing was typed. `Op` is an answer Otto cannot read: it may
                // have been.
                if marked_now && why != Refusal::Op {
                    self.unmark().await;
                }
                Some(why)
            }
            // The reply was lost, most likely to the navigation it caused: it
            // counts as done.
            Err(_) => None,
        }
    }

    /// Whether the mark is new: one of an earlier run stays an answer to come.
    async fn mark(&self) -> Result<bool> {
        let repo = &self.signins.repo;
        let (id, used) = (&self.credential.id, password_ref(self.credential));
        let before = repo.password_marked(id, &used).await?;
        repo.mark_password(id, &used).await?;
        Ok(!before)
    }

    async fn unmark(&self) {
        let used = password_ref(self.credential);
        let repo = &self.signins.repo;
        if let Err(e) = repo.unmark_password(&self.credential.id, &used).await {
            tracing::warn!(signin = %self.row.id, "password mark: {e}");
        }
    }

    async fn relay(&self, code: String) -> Result<()> {
        match self.page.act(&self.target, &Input::Code(code)).await {
            Ok(Ok(())) | Err(_) => Ok(()),
            Ok(Err(Refusal::Host)) => {
                Err(Error::Forbidden(Reason::HostNotAllowed.message().into()))
            }
            Ok(Err(_)) => Err(Error::Conflict(
                "The page did not take the code. Open the page to go on.".into(),
            )),
        }
    }

    async fn tell(&self, shown: &Shown) {
        let name = &self.row.name;
        // Who asks: a prompt that names another address is somebody else's.
        let host = shown.at_host.as_deref().unwrap_or_default();
        let (title, body) = match (&shown.two_factor, shown.reason) {
            (Some(t), _) => match (t.kind, &t.number) {
                (TwoFactorKind::Number, Some(n)) => (
                    format!("Enter {n} on your phone"),
                    format!("{host} asks for it to sign in to “{name}”. Enter {n} in your authenticator app."),
                ),
                (TwoFactorKind::Code, _) => (
                    format!("“{name}” asks for a code"),
                    format!("{host} asks for it. Type the code from your app or message in Otto."),
                ),
                _ => (
                    format!("Approve the sign-in to “{name}”"),
                    format!("{host} sent a request to your authenticator app. Approve it there."),
                ),
            },
            (None, Some(reason)) => (
                format!("The sign-in to “{name}” needs you"),
                reason.message().to_string(),
            ),
            (None, None) => return,
        };
        self.signins
            .host
            .notify(SigninNotice {
                signin_id: self.row.id.clone(),
                owner: self.row.user_id.clone(),
                title,
                body,
            })
            .await;
    }
}

// -- What a person may enter ----------------------------------------------------

fn host_of(url: &str) -> Option<String> {
    Url::parse(url)
        .ok()?
        .host_str()
        .map(str::to_ascii_lowercase)
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "Give the sign-in a name of up to 80 characters.".into(),
        ));
    }
    Ok(name.to_string())
}

fn clean_url(raw: &str) -> Result<String> {
    let bad = |m: &str| Error::Invalid(m.into());
    let url = Url::parse(raw.trim()).map_err(|_| {
        bad("Enter the address of the service, for example https://jenkins.example.com.")
    })?;
    if url.scheme() != "https" {
        return Err(bad("The address must start with https://."));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(bad("Leave the user name and password out of the address."));
    }
    if !matches!(url.host(), Some(url::Host::Domain(d)) if d.contains('.')) {
        return Err(bad("The address needs a host name, not an IP address."));
    }
    let mut url = url;
    url.set_fragment(None);
    Ok(url.to_string())
}

fn clean_provider(p: Option<&str>) -> Result<Option<String>> {
    let p = p.unwrap_or_default().trim();
    if p.chars().count() > 80 || p.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "The name of the sign-in choice is too long.".into(),
        ));
    }
    Ok((!p.is_empty()).then(|| p.to_string()))
}

/// Exact host names. A wildcard, a port or an address is refused, not guessed.
fn clean_hosts(hosts: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for raw in hosts {
        let host = raw.trim().to_ascii_lowercase();
        let parsed = Url::parse(&format!("https://{host}/")).ok();
        let exact = parsed.as_ref().is_some_and(|u| {
            matches!(u.host(), Some(url::Host::Domain(d)) if d == host && d.contains('.'))
                && !host.ends_with('.')
                && !host.contains('*')
        });
        if !exact {
            return Err(Error::Invalid(format!(
                "“{}” is not an exact host name, such as login.microsoftonline.com.",
                raw.trim()
            )));
        }
        if otto_core::signin::is_access_host(&host) {
            return Err(Error::Invalid(
                "Cloudflare Access never needs the password: leave its host out.".into(),
            ));
        }
        if !out.contains(&host) {
            out.push(host);
        }
    }
    if out.is_empty() || out.len() > 8 {
        return Err(Error::Invalid(
            "Confirm between one and eight hosts that may get the password.".into(),
        ));
    }
    Ok(out)
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
