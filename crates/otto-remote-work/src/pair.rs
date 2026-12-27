//! Pairing: one Mac asks, a person at the other one says yes.
//!
//! The asking side runs in memory ([`Asker`]); the asked side is
//! [`Asked`]. Both compute the code by themselves ([`crate::ident::code`]), so
//! equal codes mean the same key and no one in between.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use otto_core::secrets::SecretStore;
use otto_core::supervise::spawn_boxed;
use otto_core::{new_id, Error, Id, Result};
use tokio::sync::watch;

use crate::ident::{self, clean_address, clean_fingerprint, sha256_hex, Pins, Trust};
use crate::keys;
use crate::remote::{self, Fail, Remote};
use crate::seal::Seal;
use crate::store::{after, now, ComputerRow, ControlOp, NewClient, Rights, Store};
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

/// The other Mac shows it: it says where to go on this one.
fn closed(me: &str) -> Error {
    Error::Forbidden(format!(
        "{me} lets no other Mac in yet. On {me}, open Rooms and turn on \"Let my other Macs \
         control this one\". To run commands there, turn on \"Let this Mac run work\" in \
         Settings > Remote computers"
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Started,
    /// The person here is asked.
    Waiting,
    Approved(Rights),
    /// Its row is being written.
    Taken(Rights),
    Denied,
}

/// A request to be let in. It is here and nowhere else: a program that can write
/// to the database must not choose what the person compares, or answer for them.
/// A restart of Otto ends it.
#[derive(Clone)]
pub struct Request {
    pub id: Id,
    pub client_name: String,
    pub peer_ip: String,
    pub expires_at: String,
    /// Empty until the other Mac showed its nonce.
    pub code: String,
    poll_hash: String,
    commitment: String,
    nonce: String,
    step: Step,
}

impl Request {
    fn is_over(&self) -> bool {
        self.expires_at <= now()
    }
}

/// The asked side: this Mac may run commands for someone, or be controlled.
pub struct Asked {
    store: Store,
    seal: Arc<Seal>,
    host: Arc<dyn Host>,
    /// In the order they came.
    requests: Mutex<BTreeMap<Id, Request>>,
    starts: Counter,
    wrong: Counter,
}

impl Asked {
    pub fn new(store: Store, seal: Arc<Seal>, host: Arc<dyn Host>) -> Self {
        Self {
            store,
            seal,
            host,
            requests: Mutex::default(),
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
        self.store.host().await.enabled || self.seal.look().await.row.enabled
    }

    fn requests(&self) -> std::sync::MutexGuard<'_, BTreeMap<Id, Request>> {
        self.requests.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Those a person here is asked about, the oldest first.
    pub fn waiting(&self) -> Vec<Request> {
        let all = self.requests();
        let waits = |r: &&Request| r.step == Step::Waiting && !r.is_over();
        all.values().filter(waits).cloned().collect()
    }

    /// The person's answer, only while the request waits for it. None = no.
    pub fn answer(&self, id: &str, rights: Option<Rights>) -> bool {
        match self.requests().get_mut(id) {
            Some(r) if r.step == Step::Waiting && !r.is_over() => {
                r.step = rights.map_or(Step::Denied, Step::Approved);
                true
            }
            _ => false,
        }
    }

    /// When this Mac neither runs work nor may be controlled, everyone who waits
    /// gets a "no".
    pub fn deny_all(&self) {
        for r in self.requests().values_mut() {
            r.step = Step::Denied;
        }
    }

    pub async fn start(&self, req: PairStart, ip: IpAddr) -> Result<PairStarted> {
        if !self.open().await {
            return Err(closed(&self.host.computer_name()));
        }
        if self.starts.recent(ip, true) > STARTS_PER_MINUTE {
            return Err(too_many());
        }
        if req.commitment.len() != 64 {
            return Err(Error::Invalid("not a usable pairing request".into()));
        }
        let request = Request {
            id: new_id(),
            client_name: clean_name(&req.name),
            peer_ip: ip.to_string(),
            expires_at: after(chrono::Duration::seconds(STARTED_SECONDS)),
            code: String::new(),
            poll_hash: String::new(),
            commitment: req.commitment,
            nonce: ident::random_hex(),
            step: Step::Started,
        };
        let answer = PairStarted {
            pairing_id: request.id.clone(),
            name: self.host.computer_name(),
            nonce: request.nonce.clone(),
        };
        let mut all = self.requests();
        all.retain(|_, r| !r.is_over());
        room_for(&all, &request.peer_ip)?;
        if all.values().filter(|r| r.step == Step::Started).count() >= MAX_STARTED {
            return Err(too_many());
        }
        all.insert(request.id.clone(), request);
        Ok(answer)
    }

    pub async fn reveal(&self, req: PairReveal, ip: IpAddr) -> Result<PairRevealed> {
        self.check_wrong(ip)?;
        if !self.open().await {
            return Err(closed(&self.host.computer_name()));
        }
        // This Mac's own key, not what the other side says it saw.
        let key = self
            .host
            .listener()
            .and_then(|l| Pins::of_pem(&l.certificate_pem))
            .ok_or_else(|| Error::Conflict("this Mac's network listener is off".into()))?
            .key;
        let poll_secret = ident::random_hex();
        let expires_at = after(chrono::Duration::minutes(PAIR_MINUTES));
        let name = {
            let mut all = self.requests();
            let hash = sha256_hex(req.nonce.as_bytes());
            let known = all
                .get(&req.pairing_id)
                .filter(|r| r.step == Step::Started && !r.is_over())
                .filter(|r| ident::same(&hash, &r.commitment));
            if known.is_none() {
                self.count_wrong(ip);
                return Err(gone());
            }
            let from = known.map(|r| r.peer_ip.clone()).unwrap_or_default();
            room_for(&all, &from)?;
            let r = all.get_mut(&req.pairing_id).ok_or_else(gone)?;
            // Once: from here on it waits for the person.
            r.step = Step::Waiting;
            r.code = ident::code(&key, &req.nonce, &r.nonce);
            r.poll_hash = sha256_hex(poll_secret.as_bytes());
            r.expires_at.clone_from(&expires_at);
            r.client_name.clone()
        };
        self.host.changed();
        let control = self.seal.look().await.row.enabled;
        self.host.asked(&name, control).await;
        Ok(PairRevealed {
            poll_secret,
            expires_at,
        })
    }

    pub async fn poll(&self, req: PairPoll, ip: IpAddr) -> Result<PairPolled> {
        self.check_wrong(ip)?;
        let sent = sha256_hex(req.poll_secret.as_bytes());
        let known = self.requests().get(&req.pairing_id).cloned();
        let known = known.filter(|r| !r.poll_hash.is_empty() && ident::same(&r.poll_hash, &sent));
        let Some(r) = known else {
            self.count_wrong(ip);
            return Err(gone());
        };
        let answer = |status: &str| PairPolled {
            status: status.into(),
            token: None,
            addresses: None,
        };
        match r.step {
            Step::Denied => return Ok(answer("denied")),
            _ if r.is_over() => return Ok(answer("expired")),
            Step::Started | Step::Waiting | Step::Taken(_) => return Ok(answer("waiting")),
            Step::Approved(_) if !self.open().await => return Ok(answer("denied")),
            Step::Approved(_) => {}
        }
        // Before the token is given, once: finding them can take a while.
        let addresses = self.host.own_addresses().await;
        let Some(mut taken) = Taken::of(self, &r.id) else {
            return Ok(answer("waiting"));
        };
        let token = ident::new_token();
        let allow = ControlOp::Allow(Box::new(NewClient {
            name: r.client_name,
            token_hash: sha256_hex(token.as_bytes()),
            ip: r.peer_ip,
            rights: taken.rights,
        }));
        self.seal.open().await?.write(allow).await?;
        taken.done = true;
        drop(taken);
        self.host.changed();
        Ok(PairPolled {
            status: "approved".into(),
            token: Some(token),
            addresses: Some(addresses),
        })
    }
}

fn gone() -> Error {
    Error::NotFound("this pairing has ended: start again".into())
}

/// Whether the person here can be asked one thing more.
fn room_for(all: &BTreeMap<Id, Request>, ip: &str) -> Result<()> {
    let waiting = || {
        all.values()
            .filter(|r| r.step == Step::Waiting && !r.is_over())
    };
    if waiting().count() >= MAX_OPEN
        || waiting().filter(|r| r.peer_ip == ip).count() >= MAX_OPEN_PER_ADDRESS
    {
        return Err(Error::Conflict(
            "other requests wait for an answer on this Mac: answer them first".into(),
        ));
    }
    Ok(())
}

/// An approved request while its row is written, so that it gets one token only.
/// When that fails, or nobody waits for it any more, it can be asked for again.
struct Taken<'a> {
    asked: &'a Asked,
    id: &'a str,
    rights: Rights,
    done: bool,
}

impl<'a> Taken<'a> {
    fn of(asked: &'a Asked, id: &'a str) -> Option<Self> {
        let mut all = asked.requests();
        let r = all.get_mut(id)?;
        let Step::Approved(rights) = r.step else {
            return None;
        };
        r.step = Step::Taken(rights);
        Some(Self {
            asked,
            id,
            rights,
            done: false,
        })
    }
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        let mut all = self.asked.requests();
        if self.done {
            all.remove(self.id);
        } else if let Some(r) = all.get_mut(self.id) {
            if r.step == Step::Taken(self.rights) {
                r.step = Step::Approved(self.rights);
            }
        }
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
                        if !keys::usable(&token) {
                            return failed("the other Mac sent no usable token".into());
                        }
                        // The token stays in memory until then, and is given
                        // back when the answer is no or does not come.
                        let kept = self.allowed(id)
                            && self.matched(id, &view.expires_at, &mut answered).await;
                        if !kept {
                            if let Ok(r) = Remote::new(&view.address, pins.key, token) {
                                let _ = r.leave().await;
                            }
                            return ("expired".into(), None, None);
                        }
                        let told = p.addresses.unwrap_or_default();
                        return match self.keep(&view, pins, token, &told, by).await {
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
    /// the place of the old entry, and keeps the addresses of that.
    async fn keep(
        &self,
        view: &Asking,
        pins: Pins,
        token: String,
        told: &[String],
        by: &str,
    ) -> Result<Id> {
        let id = new_id();
        keys::keep(&self.secrets, &id, &token, &pins.key).await?;
        let mut old = self.store.computers().await?;
        old.retain(|c| c.key_pin == pins.key);
        let mut others = ident::told_addresses(told);
        for a in old.iter().flat_map(|c| {
            let mut all = c.others();
            all.insert(0, c.address.clone());
            all
        }) {
            if !others.contains(&a) {
                others.push(a);
            }
        }
        others.retain(|a| *a != view.address);
        others.truncate(ident::MAX_ADDRESSES);
        let added = self
            .store
            .add_computer(
                &ComputerRow {
                    id: id.clone(),
                    name: view.name.clone(),
                    address: view.address.clone(),
                    cert_pin: pins.cert,
                    key_pin: pins.key,
                    token_ref: keys::token_ref(&id),
                    created_at: now(),
                    last_seen_at: None,
                    addresses: Some(serde_json::to_string(&others)?),
                    last_address: None,
                },
                by,
            )
            .await;
        if let Err(e) = added {
            let _ = keys::forget(&self.secrets, &id).await;
            return Err(e);
        }
        for c in &old {
            if let Ok(r) = keys::remote(&self.secrets, &self.store, c).await {
                let _ = r.leave().await;
            }
            self.store.remove_computer(&c.id).await?;
            let _ = keys::forget(&self.secrets, &c.id).await;
        }
        Ok(id)
    }
}
