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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use otto_core::secrets::{get_async, put_async, SecretStore};
use otto_core::{Error, Result};
use serde::Serialize;
use sha2::Sha256;

use crate::ident;
use crate::store::{ControlOp, ControlRow, ControlState, Store, Wrote};

pub(crate) const KEY: &str = "remote-control-seal";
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
#[derive(Debug, Clone)]
pub struct Allowed {
    /// Off when it was changed outside Otto.
    pub row: ControlRow,
    pub trust: Trust,
    /// Ids of the computers with the right to control.
    pub clients: Vec<String>,
}

pub struct Seal {
    store: Store,
    secrets: Arc<dyn SecretStore>,
    key: Mutex<Option<String>>,
    /// When the Keychain last did not answer.
    silent: Mutex<Option<Instant>>,
    /// The codes, or the key in the Keychain, are behind.
    behind: AtomicBool,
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
        Arc::new(Self {
            store,
            secrets,
            key: Mutex::default(),
            silent: Mutex::default(),
            behind: AtomicBool::new(false),
            one: tokio::sync::Mutex::default(),
        })
    }

    fn is_silent(&self) -> bool {
        lock(&self.silent).is_some_and(|at| at.elapsed() < PAUSE)
    }

    /// The key; None: there is none in the Keychain. Read once: whoever replaces
    /// it later changes nothing for this daemon.
    async fn key(&self) -> Result<Option<String>> {
        if let Some(key) = lock(&self.key).clone() {
            return Ok(Some(key));
        }
        if self.is_silent() {
            return Err(no_keychain());
        }
        match tokio::time::timeout(ANSWER, get_async(&self.secrets, KEY)).await {
            Ok(Ok(key)) => {
                lock(&self.key).clone_from(&key);
                Ok(key)
            }
            _ => {
                *lock(&self.silent) = Some(Instant::now());
                Err(no_keychain())
            }
        }
    }

    /// One change with new codes over everything, made with a new key.
    async fn write_sealed(&self, op: &ControlOp) -> Result<Wrote> {
        let put = |key: String| async move {
            let put = tokio::time::timeout(ANSWER, put_async(&self.secrets, KEY, &key)).await;
            matches!(put, Ok(Ok(())))
        };
        if self.is_silent() {
            return Err(no_keychain());
        }
        let (next, was) = (ident::random_hex(), lock(&self.key).clone());
        if !put(next.clone()).await {
            *lock(&self.silent) = Some(Instant::now());
            // It may still arrive there, and would fit nothing.
            self.behind.store(true, Ordering::SeqCst);
            return Err(no_keychain());
        }
        let wrote = self.store.control_write(op, Some(&next)).await;
        if wrote.as_ref().is_ok_and(|w| w.done) {
            *lock(&self.key) = Some(next);
            self.behind.store(false, Ordering::SeqCst);
        } else if let Some(was) = was {
            if !put(was).await {
                self.behind.store(true, Ordering::SeqCst);
            }
        }
        wrote
    }

    pub async fn open(&self) -> Result<Open<'_>> {
        let one = self.one.lock().await;
        let state = self.store.control_state().await?;
        let trust = if untouched(&state) {
            Trust::Good
        } else {
            match self.key().await {
                Err(_) => Trust::NoKeychain,
                Ok(None) => Trust::Changed,
                Ok(Some(key)) => match fits(&state, &key) {
                    None => Trust::Changed,
                    Some(whole) => {
                        if !whole || self.behind.load(Ordering::SeqCst) {
                            // Its change stands without: next time then.
                            let _ = self.write_sealed(&ControlOp::Codes).await;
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
            clients: self.state.clients.iter().map(|c| c.id.clone()).collect(),
        }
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
            ControlOp::Rights(id, rights) => !rights.control || may_control(id),
            ControlOp::Remove(_) => true,
            ControlOp::Consume(_, _, control) => !control,
            ControlOp::Codes | ControlOp::Anew(_) => false,
        };
        if less {
            let wrote = self.seal.store.control_write(&op, None).await?;
            // With new codes at once, the state before it cannot be put back.
            if wrote.done && self.trust == Trust::Good && self.state.code.is_some() {
                self.seal.behind.store(true, Ordering::SeqCst);
                let _ = self.seal.write_sealed(&ControlOp::Codes).await;
            }
            return Ok(wrote);
        }
        match (self.trust, op) {
            (Trust::NoKeychain, ControlOp::Set(next)) | (Trust::Good, ControlOp::Set(next))
                if !next.enabled && was.enabled =>
            {
                let sealed = match self.trust {
                    Trust::Good => self.seal.write_sealed(&ControlOp::Set(next)).await,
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
                self.seal.behind.store(true, Ordering::SeqCst);
                self.seal.store.control_write(&off, None).await?;
                Err(Error::Upstream(
                    "Control is off now. The other changes were not saved: Otto can't read this \
                     Mac's Keychain"
                        .into(),
                ))
            }
            (Trust::NoKeychain, _) => Err(no_keychain()),
            // Still not as a person left it, so still off.
            (Trust::Changed, ControlOp::Set(next)) if !next.enabled => {
                self.seal
                    .store
                    .control_write(&ControlOp::Set(next), None)
                    .await
            }
            (Trust::Good, op) | (Trust::Changed, op @ ControlOp::Anew(_)) => {
                self.seal.write_sealed(&op).await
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::SealedClient;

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
}
