//! Whether what the database says about controlling this Mac is what a person
//! here allowed.
//!
//! Every program of this person can write to Otto's database, and Otto's app has
//! rights of macOS that such a program does not have. So the settings carry
//! codes made with a key from the Keychain. A new key with every change: an older
//! state put back, with the codes it had, counts no more either.
//!
//! Less control than was allowed never needs the Keychain. Stop, Off and a right
//! taken back work at once, and get their codes when it answers.
//!
//! A computer that may only run commands has a code as well, from its pairing on:
//! it may get the right to control later. That one is made with a key that stays,
//! so commands never wait for the Keychain.
//!
//! What this does not cover: a program of this person that can replace Otto's
//! item in the Keychain, or the file of secrets where that is used, or that
//! starts ottod with a secret store of its own (`OTTO_SECRETS=file`). And until
//! the Keychain has the new key, the state before the change can come back: with
//! a program that ends ottod in the moment between the two writes, or while the
//! Keychain does not answer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use otto_core::secrets::{get_async, put_async, SecretStore};
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tokio::task::JoinHandle;

use crate::ident;
use crate::store::{
    ClientRow, ControlOp, ControlRow, ControlState, SealedClient, Store, With, Wrote,
};

pub(crate) const KEY: &str = "remote-control-seal";
pub(crate) const WORK_KEY: &str = "remote-work-seal";
/// How long the Keychain has to answer, and how long it is left alone when it
/// did not: it may be showing a question of its own.
const ANSWER: Duration = Duration::from_secs(3);
const PAUSE: Duration = Duration::from_secs(10);

/// An authentication code (HMAC-SHA256) over `what`.
pub fn code(key: &str, what: &impl Serialize) -> String {
    let text = serde_json::to_vec(what).unwrap_or_default();
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes())
        .unwrap_or_else(|_| unreachable!("a key of any length is one"));
    mac.update(&text);
    hex::encode(mac.finalize().into_bytes())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// As a person here left it.
    Good,
    /// Something else wrote it, or the key is gone.
    Changed,
    /// Nobody can tell: the Keychain does not answer.
    NoKeychain,
}

/// What counts now.
pub struct Allowed {
    /// Off when it was changed outside Otto.
    pub row: ControlRow,
    pub trust: Trust,
    /// The computers with the right to control.
    pub clients: Vec<SealedClient>,
}

impl Allowed {
    /// Whether this computer has the right to control: with the token the
    /// person allowed, not only under its id.
    pub fn lets(&self, client: &ClientRow) -> bool {
        self.clients
            .iter()
            .any(|c| c.id == client.id && ident::same(&c.token_hash, &client.token_hash))
    }
}

/// What the Keychain has: the key the codes are made with. While they are made
/// anew also the one before, because Otto can end between the two writes, and
/// either state may then be in the database.
#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    was: Option<Was>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Was {
    key: String,
    most: Most,
}

/// The most that is allowed when no person says otherwise. The codes of a state
/// also fit less than it, so they cannot tell what was taken back since.
#[derive(Clone, Serialize, Deserialize)]
struct Most {
    enabled: bool,
    stopped: bool,
    clients: Vec<String>,
}

impl Kept {
    fn only(key: String) -> Self {
        Self { key, was: None }
    }

    fn read(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_else(|_| Self::only(text.to_string()))
    }

    fn text(&self) -> String {
        match self.was {
            None => self.key.clone(),
            Some(_) => serde_json::to_string(self).unwrap_or_else(|_| self.key.clone()),
        }
    }
}

impl Most {
    fn of(s: &ControlState) -> Self {
        Self {
            enabled: s.enabled,
            stopped: s.stopped,
            clients: s.clients.iter().map(|c| c.id.clone()).collect(),
        }
    }

    fn covers(&self, s: &ControlState) -> bool {
        (self.enabled || !s.enabled)
            && (s.stopped || !self.stopped)
            && s.clients.iter().all(|c| self.clients.contains(&c.id))
    }

    /// Without what `op` takes away.
    fn after(mut self, op: &ControlOp) -> Self {
        match op {
            ControlOp::Set(next) => {
                self.enabled &= next.enabled;
                self.stopped |= next.stopped;
            }
            ControlOp::Stopped(stopped) => self.stopped |= *stopped,
            ControlOp::Rights(id, rights, _) if !rights.control => self.clients.retain(|c| c != id),
            ControlOp::Remove(id, _) => self.clients.retain(|c| c != id),
            _ => {}
        }
        self
    }
}

pub struct Seal {
    store: Store,
    secrets: Arc<dyn SecretStore>,
    kept: Mutex<Option<Kept>>,
    /// The key that stays.
    work_key: Mutex<Option<String>>,
    /// What was taken back since the codes were made. None: nothing.
    most: Mutex<Option<Most>>,
    /// When the Keychain last did not answer.
    silent: Mutex<Option<Instant>>,
    /// The codes, or the key in the Keychain, are behind. So they may be when
    /// Otto starts: nobody knows how it ended.
    behind: AtomicBool,
    /// The key known here fits nothing, and is not in the Keychain yet.
    void: AtomicBool,
    me: Weak<Self>,
    /// The last write to the Keychain, when nobody waited for its end.
    writing: tokio::sync::Mutex<Option<JoinHandle<bool>>>,
    /// Settings are read and written under it.
    one: tokio::sync::Mutex<()>,
}

/// The settings, while nobody else in Otto changes them.
pub struct Open<'a> {
    seal: &'a Seal,
    state: ControlState,
    trust: Trust,
    _one: tokio::sync::MutexGuard<'a, ()>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn no_keychain() -> Error {
    Error::Upstream(
        "Otto can't read this Mac's Keychain. Unlock the Keychain, then try again".into(),
    )
}

/// Nothing was ever allowed here. A Stop allows nothing.
fn untouched(s: &ControlState) -> bool {
    !s.enabled && !s.keeps_unlocked && s.apps.is_none() && s.code.is_none() && s.clients.is_empty()
}

/// Whether the codes fit. `Some(false)`: they fit what was allowed before a Stop
/// or an Off that has no codes of its own yet.
fn fits(s: &ControlState, key: &str) -> Option<bool> {
    let same = |have: &Option<String>, want: String| {
        have.as_deref().is_some_and(|h| ident::same(h, &want))
    };
    if !s.clients.iter().all(|c| same(&c.code, c.code_with(key))) {
        return None;
    }
    if same(&s.code, s.host_code(key)) {
        return Some(true);
    }
    let before = [
        (s.enabled, false, s.stopped),
        (true, s.stopped, !s.enabled),
        (true, false, !s.enabled && s.stopped),
    ];
    before
        .into_iter()
        .filter(|(.., less)| *less)
        .any(|(on, stopped, _)| same(&s.code, s.host_code_if(key, on, stopped)))
        .then_some(false)
}

impl Seal {
    pub fn new(store: Store, secrets: Arc<dyn SecretStore>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            store,
            secrets,
            void: AtomicBool::new(false),
            me: me.clone(),
            kept: Mutex::default(),
            work_key: Mutex::default(),
            most: Mutex::default(),
            silent: Mutex::default(),
            behind: AtomicBool::new(true),
            writing: tokio::sync::Mutex::default(),
            one: tokio::sync::Mutex::default(),
        })
    }

    fn is_silent(&self) -> bool {
        lock(&self.silent).is_some_and(|at| at.elapsed() < PAUSE)
    }

    /// None: there is no key in the Keychain. Read once: whoever replaces it later
    /// changes nothing for this daemon.
    async fn kept(&self) -> Result<Option<Kept>> {
        if let Some(kept) = lock(&self.kept).clone() {
            return Ok(Some(kept));
        }
        let kept = self.read(KEY).await?.map(|text| Kept::read(&text));
        lock(&self.kept).clone_from(&kept);
        Ok(kept)
    }

    async fn read(&self, name: &str) -> Result<Option<String>> {
        if self.is_silent() {
            return Err(no_keychain());
        }
        match tokio::time::timeout(ANSWER, get_async(&self.secrets, name)).await {
            Ok(Ok(value)) => Ok(value),
            _ => {
                *lock(&self.silent) = Some(Instant::now());
                Err(no_keychain())
            }
        }
    }

    /// Whether the Keychain took it in time. When not it may still arrive, so the
    /// next write waits for that: the last one must be the one that stays.
    async fn put(&self, name: &str, value: &str) -> bool {
        let mut last = self.writing.lock().await;
        let put = async {
            if let Some(late) = last.as_mut() {
                let _ = late.await;
                *last = None;
            }
            let (secrets, name, value) =
                (self.secrets.clone(), name.to_string(), value.to_string());
            let write = async move { put_async(&secrets, &name, &value).await.is_ok() };
            let done = last.insert(tokio::spawn(write)).await.unwrap_or(false);
            *last = None;
            done
        };
        let done = tokio::time::timeout(ANSWER, put).await.unwrap_or(false);
        if !done {
            *lock(&self.silent) = Some(Instant::now());
        }
        done
    }

    /// The key of the rows of computers that run commands, made when there is
    /// none. None: the Keychain does not answer.
    async fn work_key(&self) -> Option<String> {
        if let Some(key) = lock(&self.work_key).clone() {
            return Some(key);
        }
        let key = match self.read(WORK_KEY).await.ok()? {
            Some(key) => key,
            None => {
                let key = ident::random_hex();
                self.put(WORK_KEY, &key).await.then_some(key)?
            }
        };
        *lock(&self.work_key) = Some(key.clone());
        Some(key)
    }

    /// The row of a computer that runs commands, when it still is as its pairing
    /// wrote it. Not so for one from before there were codes.
    pub async fn known(&self, id: &str) -> Result<Option<SealedClient>> {
        let row = self.store.worker_client(id).await?;
        let _one = self.one.lock().await;
        let key = self.work_key().await.ok_or_else(no_keychain)?;
        Ok(row.filter(|r| r.is_known(&key)))
    }

    /// One change with new codes over everything, made with a new key.
    /// `judged`: the state it was decided on, which is as a person left it, or
    /// (`Anew`) is not kept.
    async fn write_sealed(&self, op: &ControlOp, judged: &ControlState) -> Result<Wrote> {
        if self.is_silent() {
            return Err(no_keychain());
        }
        let work = match op {
            ControlOp::Rights(..) | ControlOp::Allow(..) => self.work_key().await,
            _ => None,
        };
        // Until all three steps are done, wherever this ends.
        self.behind.store(true, Ordering::SeqCst);
        let key = ident::random_hex();
        // The state before it is good for a restart in between. Not one that
        // something else wrote.
        let was = lock(&self.kept)
            .clone()
            .filter(|_| !matches!(op, ControlOp::Anew(_)))
            .map(|k| Was {
                key: k.was.map_or(k.key, |w| w.key),
                most: Most::of(judged),
            });
        let both = Kept {
            key: key.clone(),
            was,
        };
        if !self.put(KEY, &both.text()).await {
            return Err(no_keychain());
        }
        self.void.store(false, Ordering::SeqCst);
        let alone = both.was.is_none();
        *lock(&self.kept) = Some(both);
        let with = With {
            judged,
            trusted: true,
            key: Some(&key),
            work: work.as_deref(),
        };
        let wrote = self.store.control_write(op, with).await?;
        if wrote.done {
            // The key before opens nothing from here on.
            *lock(&self.kept) = Some(Kept::only(key.clone()));
            *lock(&self.most) = None;
            if alone || self.put(KEY, &key).await {
                self.behind.store(false, Ordering::SeqCst);
            }
        }
        Ok(wrote)
    }

    /// Whether the codes fit, and to which key: from now on it is the only one.
    fn judge(&self, state: &ControlState, kept: Kept) -> Option<bool> {
        if !lock(&self.most).as_ref().is_none_or(|m| m.covers(state)) {
            return None;
        }
        let Some(was) = kept.was else {
            return fits(state, &kept.key);
        };
        self.behind.store(true, Ordering::SeqCst);
        if let Some(whole) = fits(state, &kept.key) {
            *lock(&self.kept) = Some(Kept::only(kept.key));
            return Some(whole);
        }
        let whole = fits(state, &was.key).filter(|_| was.most.covers(state))?;
        *lock(&self.kept) = Some(Kept::only(was.key));
        lock(&self.most).get_or_insert(was.most);
        Some(whole)
    }

    /// Remember what a change without new codes took away.
    fn took(&self, op: &ControlOp, from: &ControlState) {
        let mut most = lock(&self.most);
        let now = most.take().unwrap_or_else(|| Most::of(from));
        let clients = Most::of(from).clients;
        let mut now = now.after(op);
        now.clients.retain(|c| clients.contains(c));
        *most = Some(now);
    }

    /// No state from before counts again, whatever is put back. The Keychain gets
    /// that key in its own time.
    fn end_all_codes(&self) {
        *lock(&self.kept) = Some(Kept::only(ident::random_hex()));
        self.void.store(true, Ordering::SeqCst);
        if let Some(me) = self.me.upgrade() {
            tokio::spawn(async move { me.look().await });
        }
    }

    pub async fn open(&self) -> Result<Open<'_>> {
        let one = self.one.lock().await;
        let void = lock(&self.kept)
            .as_ref()
            .filter(|_| self.void.load(Ordering::SeqCst))
            .map(Kept::text);
        if let Some(key) = void.filter(|_| !self.is_silent()) {
            if self.put(KEY, &key).await {
                self.void.store(false, Ordering::SeqCst);
            }
        }
        let mut state = self.store.control_state().await?;
        let trust = if untouched(&state) {
            Trust::Good
        } else {
            match self.kept().await {
                Err(_) => Trust::NoKeychain,
                Ok(None) => Trust::Changed,
                Ok(Some(kept)) => match self.judge(&state, kept) {
                    None => Trust::Changed,
                    Some(whole) => {
                        if !whole || self.behind.load(Ordering::SeqCst) {
                            // Its change stands without: next time then.
                            let healed = self.write_sealed(&ControlOp::Codes, &state).await;
                            if let Some(now) = healed.ok().and_then(|w| w.now) {
                                state = now;
                            }
                        }
                        Trust::Good
                    }
                },
            }
        };
        Ok(Open {
            seal: self,
            state,
            trust,
            _one: one,
        })
    }

    /// What counts now. Off when it cannot be read.
    pub async fn look(&self) -> Allowed {
        match self.open().await {
            Ok(open) => open.allowed(),
            Err(e) => {
                tracing::warn!(error = %e, "remote control: could not read the settings");
                Allowed {
                    row: ControlState::default().row(),
                    trust: Trust::Good,
                    clients: Vec::new(),
                }
            }
        }
    }
}

impl Open<'_> {
    pub fn allowed(&self) -> Allowed {
        let mut row = self.state.row();
        if self.trust == Trust::Changed {
            (row.enabled, row.relock) = (false, true);
        }
        Allowed {
            row,
            trust: self.trust,
            clients: self.state.clients.clone(),
        }
    }

    /// A change as it is, without new codes: they have to come later.
    async fn write_plain(&self, op: &ControlOp) -> Result<Wrote> {
        let work = match op {
            ControlOp::Rights(_, r, _) if r.work => self.seal.work_key().await,
            ControlOp::Allow(_) => self.seal.work_key().await,
            _ => None,
        };
        let with = With {
            judged: &self.state,
            trusted: self.trust == Trust::Good,
            key: None,
            work: work.as_deref(),
        };
        self.seal.store.control_write(op, with).await
    }

    /// The same for one that takes something away. The state before it must not
    /// come back, also when the Keychain does not answer.
    async fn write_less(&self, op: &ControlOp) -> Result<Wrote> {
        self.seal.behind.store(true, Ordering::SeqCst);
        let wrote = self.write_plain(op).await?;
        if wrote.done && !matches!(op, ControlOp::Allow(_)) {
            self.seal.took(op, &self.state);
            // What something else wrote gets no new codes. So the old ones end, or
            // they would count again once that is gone.
            if self.trust == Trust::Changed || wrote.now.is_none() {
                self.seal.end_all_codes();
            }
        }
        Ok(wrote)
    }

    /// Make a change. One that allows more needs settings that are as a person
    /// left them, and the Keychain; one that allows less needs neither.
    pub async fn write(self, op: ControlOp) -> Result<Wrote> {
        let was = self.state.row();
        let may_control = |id: &str| self.state.clients.iter().any(|c| c.id == id);
        let less = match &op {
            ControlOp::Set(next) => {
                !next.enabled
                    && (next.stopped || !was.stopped)
                    && (&next.apps, next.relock) == (&was.apps, was.relock)
            }
            ControlOp::Stopped(stopped) => *stopped,
            ControlOp::Rights(id, rights, _) => !rights.control || may_control(id),
            ControlOp::Remove(..) => true,
            ControlOp::Allow(new) => !new.rights.control,
            ControlOp::Codes | ControlOp::Anew(_) => false,
        };
        if less {
            let mut wrote = self.write_less(&op).await?;
            // With new codes at once, the state before it cannot be put back.
            if wrote.done && self.trust == Trust::Good && self.state.code.is_some() {
                // None when something else wrote there too: that gets no codes.
                if let Some(now) = wrote.now.take() {
                    let _ = self.seal.write_sealed(&ControlOp::Codes, &now).await;
                }
            }
            return Ok(wrote);
        }
        match (self.trust, op) {
            (Trust::NoKeychain, ControlOp::Set(next)) | (Trust::Good, ControlOp::Set(next))
                if !next.enabled && was.enabled =>
            {
                let sealed = match self.trust {
                    Trust::Good => {
                        self.seal
                            .write_sealed(&ControlOp::Set(next), &self.state)
                            .await
                    }
                    _ => Err(no_keychain()),
                };
                if sealed.is_ok() {
                    return sealed;
                }
                // Off must work. The rest of the change waits for another time.
                let off = ControlOp::Set(ControlRow {
                    enabled: false,
                    ..was
                });
                self.write_less(&off).await?;
                Err(Error::Upstream(
                    "Control is off now. The other changes were not saved: Otto can't read this \
                     Mac's Keychain"
                        .into(),
                ))
            }
            (Trust::NoKeychain, _) => Err(no_keychain()),
            // Still not as a person left it, so still off.
            (Trust::Changed, ControlOp::Set(next)) if !next.enabled => {
                self.write_less(&ControlOp::Set(next)).await
            }
            (Trust::Good, op) | (Trust::Changed, op @ ControlOp::Anew(_)) => {
                self.seal.write_sealed(&op, &self.state).await
            }
            (Trust::Changed, _) => Err(changed()),
        }
    }
}

pub fn changed() -> Error {
    Error::Conflict(
        "Control was turned off because its settings were changed outside Otto. Turn it on again \
         first"
            .into(),
    )
}

/// For a computer that ran commands before there were codes, or whose row was
/// changed. It goes on running commands.
pub fn pair_again(name: &str) -> Error {
    Error::Conflict(format!(
        "Otto can't be sure that {name} is still the Mac you allowed. On {name}, remove this Mac \
         from the list and add it again, then tick \"Control this Mac\" here"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(key: &str) -> ControlState {
        let mut s = ControlState {
            enabled: true,
            apps: Some(r#"["com.a"]"#.into()),
            clients: vec![SealedClient {
                id: "c1".into(),
                name: "Laptop".into(),
                token_hash: "aa".into(),
                code: None,
            }],
            ..ControlState::default()
        };
        s.code = Some(s.host_code(key));
        s.clients[0].code = Some(s.clients[0].code_with(key));
        s
    }

    #[test]
    fn a_code_fits_one_state_and_less_of_it() {
        let with = |change: fn(&mut ControlState)| {
            let mut s = state("k");
            change(&mut s);
            fits(&s, "k")
        };
        assert_eq!(with(|_| {}), Some(true));
        assert_eq!(fits(&state("k"), "other"), None);
        let less: [fn(&mut ControlState); 4] = [
            |s| s.stopped = true,
            |s| s.enabled = false,
            |s| (s.enabled, s.stopped) = (false, true),
            |s| s.clients.clear(),
        ];
        for (n, change) in less.into_iter().enumerate() {
            assert!(with(change).is_some(), "{n}");
        }
        let other: [fn(&mut ControlState); 9] = [
            |s| s.apps = None,
            |s| s.apps = Some(r#"["com.a","com.b"]"#.into()),
            |s| s.keeps_unlocked = true,
            |s| s.code = None,
            |s| s.clients[0].token_hash = "bb".into(),
            |s| s.clients[0].name = "Studio".into(),
            |s| s.clients[0].id = "c2".into(),
            |s| s.clients[0].code = None,
            |s| (s.enabled, s.apps) = (false, None),
        ];
        for (n, change) in other.into_iter().enumerate() {
            assert_eq!(with(change), None, "{n}");
        }
        // The other direction: what was off, or stopped, and is not any more.
        for (enabled, stopped) in [(false, false), (true, true), (false, true)] {
            let mut s = state("k");
            (s.enabled, s.stopped) = (enabled, stopped);
            s.code = Some(s.host_code("k"));
            assert_eq!(fits(&s, "k"), Some(true));
            (s.enabled, s.stopped) = (true, false);
            assert_eq!(fits(&s, "k"), None);
        }
    }

    /// Its first write takes longer than anybody waits.
    #[derive(Default)]
    struct SlowOnce(Mutex<Option<String>>, AtomicBool);

    impl SecretStore for SlowOnce {
        fn put(&self, _: &str, value: &str) -> Result<()> {
            if !self.1.swap(true, Ordering::SeqCst) {
                std::thread::sleep(ANSWER + Duration::from_secs(1));
            }
            *lock(&self.0) = Some(value.into());
            Ok(())
        }
        fn get(&self, _: &str) -> Result<Option<String>> {
            Ok(lock(&self.0).clone())
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_late_write_does_not_undo_the_next_one() {
        let secrets = Arc::new(SlowOnce::default());
        let store = Store::new(otto_state::db::test_pool().await);
        let seal = Seal::new(store, secrets.clone());
        assert!(!seal.put(KEY, "1").await);
        assert!(seal.put(KEY, "2").await);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(lock(&secrets.0).as_deref(), Some("2"));
    }
}
