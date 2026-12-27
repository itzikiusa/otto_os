//! Pairing: one Mac asks, a person at the other one says yes.
//!
//! The asking side runs in memory ([`Asker`]); the asked side is
//! [`Asked`]. Both compute the code by themselves ([`crate::ident::code`]), so
//! equal codes mean the same key and no one in between.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use otto_core::secrets::{delete_async, put_async, SecretStore};
use otto_core::supervise::spawn_boxed;
use otto_core::{new_id, Error, Id, Result};
use tokio::sync::watch;

use crate::ident::{self, clean_address, clean_fingerprint, sha256_hex, Pins, Trust};
use crate::remote::{self, Fail, Remote};
use crate::store::{after, now, ComputerRow, PairingRow, Store};
use crate::types::{
    Asking, PairPoll, PairPolled, PairReveal, PairRevealed, PairStart, PairStarted,
};
use crate::worker::clean_name;
use crate::Host;

const BASE: &str = "/api/v1/remote-work/worker/pair";
/// How long a person has to answer.
const PAIR_MINUTES: i64 = 5;
/// Requests that may wait for the person at once, of all and of one address.
const MAX_OPEN: usize = 5;
const MAX_OPEN_PER_ADDRESS: usize = 2;
/// The first step asks no one yet. Its answer comes within a second, so an
/// unfinished one is soon forgotten and does not keep others out.
const STARTED_SECONDS: i64 = 30;
const MAX_STARTED: usize = 50;
/// Starts one address gets per minute.
const STARTS_PER_MINUTE: usize = 6;
/// Wrong tokens or poll secrets one address may send per minute.
const WRONG_PER_MINUTE: usize = 30;

/// Counts per address in the last minute.
#[derive(Default)]
pub struct Counter(Mutex<HashMap<IpAddr, Vec<Instant>>>);

impl Counter {
    fn recent(&self, ip: IpAddr, add: bool) -> usize {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = |t: &Instant| t.elapsed() < Duration::from_secs(60);
        if map.len() > 1000 {
            map.retain(|_, v| v.iter().any(fresh));
        }
        let v = map.entry(ip).or_default();
        v.retain(fresh);
        if add {
            v.push(Instant::now());
        }
        v.len()
    }
}

pub fn too_many() -> Error {
    Error::Conflict("too many attempts: wait a minute and try again".into())
}

fn closed() -> Error {
    Error::Forbidden(
        "this Mac does not run work for other computers, and does not let them control it. Turn \
         one of the two on there"
            .into(),
    )
}

/// The asked side: this Mac may run commands for someone, or be controlled.
pub struct Asked {
    store: Store,
    host: Arc<dyn Host>,
    starts: Counter,
    wrong: Counter,
}

impl Asked {
    pub fn new(store: Store, host: Arc<dyn Host>) -> Self {
        Self {
            store,
            host,
            starts: Counter::default(),
            wrong: Counter::default(),
        }
    }

    /// Refuse an address that keeps sending wrong secrets.
    pub fn check_wrong(&self, ip: IpAddr) -> Result<()> {
        if self.wrong.recent(ip, false) >= WRONG_PER_MINUTE {
            return Err(too_many());
        }
        Ok(())
    }

    pub fn count_wrong(&self, ip: IpAddr) {
        self.wrong.recent(ip, true);
    }

    /// Whether a person here lets others do anything at all.
    async fn open(&self) -> bool {
        self.store.host().await.enabled || self.store.control().await.enabled
    }

    pub async fn start(&self, req: PairStart, ip: IpAddr) -> Result<PairStarted> {
        if !self.open().await {
            return Err(closed());
        }
        if self.starts.recent(ip, true) > STARTS_PER_MINUTE {
            return Err(too_many());
        }
        if req.commitment.len() != 64 {
            return Err(Error::Invalid("not a usable pairing request".into()));
        }
        let open = self.room_for(ip).await?;
        if open.iter().filter(|p| p.status == "started").count() >= MAX_STARTED {
            return Err(too_many());
        }
        let row = PairingRow {
            id: new_id(),
            client_name: clean_name(&req.name),
            peer_ip: ip.to_string(),
            commitment: req.commitment,
            nonce: ident::random_hex(),
            code: None,
            poll_secret_hash: None,
            status: "started".into(),
            expires_at: after(chrono::Duration::seconds(STARTED_SECONDS)),
        };
        self.store.add_pairing(&row).await?;
        Ok(PairStarted {
            pairing_id: row.id,
            name: self.host.computer_name(),
            nonce: row.nonce,
        })
    }

    /// The open pairings, when the person here can be asked one thing more.
    async fn room_for(&self, ip: IpAddr) -> Result<Vec<PairingRow>> {
        let open = self.store.open_pairings().await?;
        let waiting = || open.iter().filter(|p| p.status == "waiting");
        let ip = ip.to_string();
        if waiting().count() >= MAX_OPEN
            || waiting().filter(|p| p.peer_ip == ip).count() >= MAX_OPEN_PER_ADDRESS
        {
            return Err(Error::Conflict(
                "other requests wait for an answer on this Mac: answer them first".into(),
            ));
        }
        Ok(open)
    }

    pub async fn reveal(&self, req: PairReveal, ip: IpAddr) -> Result<PairRevealed> {
        self.check_wrong(ip)?;
        if !self.open().await {
            return Err(closed());
        }
        let gone = || Error::NotFound("this pairing has ended: start again".into());
        let row = self
            .store
            .pairing(&req.pairing_id)
            .await?
            .ok_or_else(gone)?;
        if !ident::same(&sha256_hex(req.nonce.as_bytes()), &row.commitment) {
            self.count_wrong(ip);
            return Err(gone());
        }
        self.room_for(ip).await?;
        // This Mac's own key, not what the other side says it saw.
        let key = self
            .host
            .listener()
            .and_then(|l| Pins::of_pem(&l.certificate_pem))
            .ok_or_else(|| Error::Conflict("this Mac's network listener is off".into()))?
            .key;
        let poll_secret = ident::random_hex();
        let code = ident::code(&key, &req.nonce, &row.nonce);
        let hash = sha256_hex(poll_secret.as_bytes());
        let expires_at = after(chrono::Duration::minutes(PAIR_MINUTES));
        if !self
            .store
            .reveal_pairing(&row.id, &code, &hash, &expires_at)
            .await?
        {
            return Err(gone());
        }
        self.host.changed();
        let control = self.store.control().await.enabled;
        self.host.asked(&row.client_name, control).await;
        Ok(PairRevealed {
            poll_secret,
            expires_at,
        })
    }

    pub async fn poll(&self, req: PairPoll, ip: IpAddr) -> Result<PairPolled> {
        self.check_wrong(ip)?;
        let row = self.store.pairing(&req.pairing_id).await?;
        let known = row.filter(|r| {
            let sent = sha256_hex(req.poll_secret.as_bytes());
            r.poll_secret_hash
                .as_deref()
                .is_some_and(|h| ident::same(h, &sent))
        });
        let Some(row) = known else {
            self.count_wrong(ip);
            return Err(Error::NotFound(
                "this pairing has ended: start again".into(),
            ));
        };
        let answer = |status: &str| PairPolled {
            status: status.into(),
            token: None,
        };
        if row.status != "denied" && row.expires_at <= now() {
            return Ok(answer("expired"));
        }
        if row.status != "approved" {
            return Ok(answer(&row.status));
        }
        if !self.open().await {
            return Ok(answer("denied"));
        }
        let token = ident::new_token();
        if !self
            .store
            .consume_pairing(&row, &sha256_hex(token.as_bytes()))
            .await?
        {
            return Ok(answer("expired"));
        }
        self.host.changed();
        Ok(PairPolled {
            status: "approved".into(),
            token: Some(token),
        })
    }
}

/// The asking side: this Mac wants to send work, or to control the other one.
pub struct Asker {
    store: Store,
    host: Arc<dyn Host>,
    secrets: Arc<dyn SecretStore>,
    asking: Mutex<HashMap<Id, Asking>>,
    /// Sent when the person here answered.
    answered: watch::Sender<()>,
}

pub fn token_ref(computer: &str) -> String {
    format!("remote-work-computer-{computer}")
}

impl Asker {
    pub fn new(store: Store, host: Arc<dyn Host>, secrets: Arc<dyn SecretStore>) -> Arc<Self> {
        Arc::new(Self {
            store,
            host,
            secrets,
            asking: Mutex::default(),
            answered: watch::Sender::new(()),
        })
    }

    fn asking(&self) -> std::sync::MutexGuard<'_, HashMap<Id, Asking>> {
        self.asking.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self, id: &str) -> Option<Asking> {
        self.asking().get(id).cloned()
    }

    /// The person here compared the codes. "They match" is what lets this Mac send
    /// anything to that one: whoever answers at an address can claim that
    /// someone there approved, but cannot make the codes equal. "They differ"
    /// ends it, whatever the other side says.
    pub fn answer(&self, id: &str, matches: bool) -> Result<Asking> {
        let gone = || Error::NotFound("this pairing has ended: start again".into());
        let mut asking = self.asking();
        let a = asking.get_mut(id).ok_or_else(gone)?;
        if a.settled || !matches!(a.status.as_str(), "waiting" | "allowed") {
            return Err(gone());
        }
        if matches {
            a.confirmed = true;
        } else {
            a.status = "denied".into();
        }
        let view = a.clone();
        drop(asking);
        self.answered.send_replace(());
        self.host.changed();
        Ok(view)
    }

    /// The person at the other Mac said yes. `false`: the one here said no
    /// while that answer was on its way, and no it stays.
    pub(crate) fn allowed(&self, id: &str) -> bool {
        let open = match self.asking().get_mut(id) {
            Some(a) if a.status == "waiting" => {
                a.status = "allowed".into();
                true
            }
            _ => false,
        };
        self.host.changed();
        open
    }

    /// Ask the computer at `address`. Returns with the code to compare; the
    /// rest goes on in the background.
    pub async fn ask(
        self: &Arc<Self>,
        address: &str,
        fingerprint: Option<&str>,
        name: Option<&str>,
        by: &str,
    ) -> Result<Asking> {
        let address = clean_address(address)?;
        let expected = fingerprint
            .filter(|f| !f.trim().is_empty())
            .map(clean_fingerprint)
            .transpose()?;
        let (http, seen) = ident::client(Trust::Learn(expected))?;
        let say = |f: Fail| {
            Error::Upstream(match f {
                Fail::Identity => "the certificate at this address does not have that \
                                   fingerprint. Nothing was sent"
                    .into(),
                Fail::Said(404, _) => {
                    "the Otto at this address is too old for this: update it there".into()
                }
                Fail::Said(_, m) => m,
                Fail::Broken(why) => format!(
                    "no answer from {address} ({why}). On the other Mac, Otto must listen on the \
                     network: Settings > Remote computers there shows its address"
                ),
            })
        };
        let nonce = ident::random_hex();
        let started: PairStarted = remote::json(
            http.post(format!("{address}{BASE}/start"))
                .timeout(Duration::from_secs(15))
                .json(&PairStart {
                    name: self.host.computer_name(),
                    commitment: sha256_hex(nonce.as_bytes()),
                }),
        )
        .await
        .map_err(say)?;
        let revealed: PairRevealed = remote::json(
            http.post(format!("{address}{BASE}/reveal"))
                .timeout(Duration::from_secs(15))
                .json(&PairReveal {
                    pairing_id: started.pairing_id.clone(),
                    nonce: nonce.clone(),
                }),
        )
        .await
        .map_err(say)?;
        let pins = seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| Error::Internal("no certificate was seen".into()))?;
        let view = Asking {
            id: new_id(),
            name: clean_name(
                name.filter(|n| !n.trim().is_empty())
                    .unwrap_or(&started.name),
            ),
            address,
            fingerprint: pins.cert.clone(),
            code: ident::code(&pins.key, &nonce, &started.nonce),
            expires_at: after(chrono::Duration::minutes(PAIR_MINUTES)),
            status: "waiting".into(),
            confirmed: false,
            settled: false,
            error: None,
            computer_id: None,
        };
        {
            let mut asking = self.asking();
            // Yesterday's dialogs are of no use to anyone.
            let old = after(chrono::Duration::hours(-1));
            asking.retain(|_, a| a.expires_at > old);
            asking.insert(view.id.clone(), view.clone());
        }
        let (me, id, by) = (self.clone(), view.id.clone(), by.to_string());
        let poll = PairPoll {
            pairing_id: started.pairing_id,
            poll_secret: revealed.poll_secret,
        };
        spawn_boxed(async move {
            let (status, error, computer) = me.wait(&id, &http, &poll, pins, &by).await;
            if let Some(a) = me.asking().get_mut(&id).filter(|a| a.status != "denied") {
                a.status = status;
                a.error = error;
                a.computer_id = computer;
            }
            me.host.changed();
        });
        Ok(view)
    }

    /// Ask until the person there answered and the person here did.
    async fn wait(
        &self,
        id: &str,
        http: &reqwest::Client,
        poll: &PairPoll,
        pins: Pins,
        by: &str,
    ) -> (String, Option<String>, Option<Id>) {
        let Some(view) = self.get(id) else {
            return ("failed".into(), None, None);
        };
        let failed = |e: String| ("failed".to_string(), Some(e), None);
        let mut answered = self.answered.subscribe();
        while view.expires_at > now() {
            if self.get(id).is_none_or(|a| a.status == "denied") {
                return ("denied".into(), None, None);
            }
            let req = http
                .post(format!("{}{BASE}/poll", view.address))
                .timeout(Duration::from_secs(10))
                .json(poll);
            match remote::json::<PairPolled>(req).await {
                Ok(p) => match (p.status.as_str(), p.token) {
                    ("approved", Some(token)) => {
                        if !usable(&token) {
                            return failed("the other Mac sent no usable token".into());
                        }
                        // The token stays in memory until then, and is given
                        // back when the answer is no or does not come.
                        let kept = self.allowed(id)
                            && self.matched(id, &view.expires_at, &mut answered).await;
                        if !kept {
                            if let Ok(r) = Remote::new(&view.address, pins, token) {
                                let _ = r.leave().await;
                            }
                            return ("expired".into(), None, None);
                        }
                        return match self.keep(&view, pins, token, by).await {
                            Ok(id) => ("approved".into(), None, Some(id)),
                            Err(e) => failed(crate::said(&e)),
                        };
                    }
                    ("waiting", _) => {}
                    (other @ ("denied" | "expired"), _) => return (other.into(), None, None),
                    (other, _) => return failed(format!("unexpected answer '{other}'")),
                },
                Err(Fail::Broken(_)) => {} // it may come back in time
                Err(f) => return failed(f.text(&view.name)),
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        ("expired".into(), None, None)
    }

    /// Wait until the person here said that the codes match.
    async fn matched(&self, id: &str, until: &str, answered: &mut watch::Receiver<()>) -> bool {
        while until > now().as_str() {
            match self.asking().get_mut(id) {
                Some(a) if a.status == "denied" => return false,
                Some(a) if a.confirmed => {
                    a.settled = true;
                    return true;
                }
                Some(_) => {}
                None => return false,
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), answered.changed()).await;
        }
        false
    }

    /// Keep the new computer: both persons said yes. One with the same key takes
    /// the place of the old entry.
    async fn keep(&self, view: &Asking, pins: Pins, token: String, by: &str) -> Result<Id> {
        let id = new_id();
        let token_ref = token_ref(&id);
        put_async(&self.secrets, &token_ref, &token).await?;
        let old = self.store.computers().await?;
        let added = self
            .store
            .add_computer(
                &ComputerRow {
                    id: id.clone(),
                    name: view.name.clone(),
                    address: view.address.clone(),
                    cert_pin: pins.cert,
                    key_pin: pins.key.clone(),
                    token_ref: token_ref.clone(),
                    created_at: now(),
                    last_seen_at: None,
                },
                by,
            )
            .await;
        if let Err(e) = added {
            let _ = delete_async(&self.secrets, &token_ref).await;
            return Err(e);
        }
        for c in old.iter().filter(|c| c.key_pin == pins.key) {
            if let Ok(Some(t)) = otto_core::secrets::get_async(&self.secrets, &c.token_ref).await {
                if let Ok(r) = Remote::new(&c.address, pins_of(c), t) {
                    let _ = r.leave().await;
                }
            }
            self.store.remove_computer(&c.id).await?;
            let _ = delete_async(&self.secrets, &c.token_ref).await;
        }
        Ok(id)
    }
}

fn usable(token: &str) -> bool {
    token.starts_with(ident::TOKEN_PREFIX) && token.len() <= 200
}

pub fn pins_of(c: &ComputerRow) -> Pins {
    Pins {
        cert: c.cert_pin.clone(),
        key: c.key_pin.clone(),
    }
}
