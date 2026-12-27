//! Talking to one paired computer. Every answer is one of four things, because
//! what may be done next depends on it: an answer, a refusal, a wrong
//! identity, or nothing at all.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::{FuturesUnordered, StreamExt};
use futures_util::FutureExt;
use otto_core::api::Problem;
use otto_core::{Error, Id, Result};
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::ident::{self, Trust};
use crate::store::{ComputerRow, Store};
use crate::types::{
    JobOutput, JobView, RepoHead, ScreenAsk, ScreenOpened, StatusAnswer, SubmitJob,
};

const BASE: &str = "/api/v1/remote-work/worker";
/// For questions with a short answer. Transfers have no limit.
const SHORT: Duration = Duration::from_secs(12);
/// Opening a screen may open Otto there first (10 s), and waits for it (20 s).
const OPEN_SCREEN: Duration = Duration::from_secs(45);
/// How long the address that worked last has to answer before the others are
/// tried beside it. On another network it never does.
const HEAD_START: Duration = Duration::from_millis(800);
/// How long any address has.
const KNOCK: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    /// No connection, or it broke: whether the request arrived is not known.
    Broken(String),
    /// Another certificate than the paired one. Nothing was sent.
    Identity,
    /// It answered: no.
    Said(u16, String),
}

impl Fail {
    /// The paired computer does not accept this Mac (any more).
    pub fn refused(&self) -> bool {
        matches!(self, Self::Said(401 | 403, _))
    }

    pub fn text(&self, name: &str) -> String {
        match self {
            Self::Broken(why) => format!("{name} does not answer ({why})"),
            Self::Identity => format!(
                "the computer at this address is not {name}: its certificate is another one. \
                 Nothing was sent. If {name} was set up again, remove it and pair it again"
            ),
            Self::Said(401 | 403, m) => format!("{name} refuses this Mac: {m}"),
            Self::Said(_, m) => format!("{name}: {m}"),
        }
    }

    pub fn error(&self, name: &str) -> Error {
        Error::Upstream(self.text(name))
    }
}

pub type Answer<T> = std::result::Result<T, Fail>;

/// What a failed request means.
pub fn fail(e: reqwest::Error) -> Fail {
    let mut at: Option<&dyn std::error::Error> = Some(&e);
    let mut last = String::new();
    while let Some(err) = at {
        last = err.to_string();
        let said = format!("{err:?}");
        if said.contains("ApplicationVerificationFailure") {
            return Fail::Identity;
        }
        at = err.source();
    }
    Fail::Broken(if e.is_timeout() {
        "it took too long".into()
    } else {
        why_broken(last)
    })
}

/// macOS answers "no route" when the computer is away, and also when the person
/// did not allow this program to use the local network.
fn why_broken(last: String) -> String {
    if last.contains("(os error 65)") {
        format!(
            "{last}. If that Mac is awake, allow Otto on this one in System Settings > Privacy & \
             Security > Local Network"
        )
    } else {
        last
    }
}

/// The answer, or what it says is wrong.
pub async fn checked(resp: Response) -> Answer<Response> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    // Not more than a message: an error page can be any size.
    let mut body = Vec::new();
    let mut resp = resp;
    while let Ok(Some(chunk)) = resp.chunk().await {
        body.extend_from_slice(&chunk);
        if body.len() > 8 * 1024 {
            break;
        }
    }
    let said = serde_json::from_slice::<Problem>(&body)
        .map(|p| match status {
            // Its message is that one word.
            StatusCode::UNAUTHORIZED => "the permission given there was taken back, or not used \
                                         for 90 days. Remove it here and pair it again"
                .to_string(),
            _ => {
                let kind = format!("{}: ", p.code.replace('_', " "));
                let text = p.message.strip_prefix(&kind).unwrap_or(&p.message);
                text.chars().take(500).collect()
            }
        })
        .unwrap_or_else(|_| match status {
            StatusCode::NOT_FOUND => {
                "its Otto does not know this request (update Otto there)".to_string()
            }
            s => format!("it answered {s}"),
        });
    Err(Fail::Said(status.as_u16(), said))
}

/// Most bytes of one JSON answer: a piece of output and a list of result files
/// are far below it.
const MAX_JSON: usize = 4 * 1024 * 1024;

pub async fn json<T: DeserializeOwned>(req: RequestBuilder) -> Answer<T> {
    json_from(req).await.map(|(answer, _)| answer)
}

/// The answer, and the address it came from.
async fn json_from<T: DeserializeOwned>(req: RequestBuilder) -> Answer<(T, Option<SocketAddr>)> {
    let mut resp = checked(req.send().await.map_err(fail)?).await?;
    let from = resp.remote_addr();
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(fail)? {
        if body.len() + chunk.len() > MAX_JSON {
            return Err(Fail::Broken("its answer is too long".into()));
        }
        body.extend_from_slice(&chunk);
    }
    // An answer that breaks off is no answer; whether it was heard is not known.
    serde_json::from_slice(&body)
        .map(|answer| (answer, from))
        .map_err(|_| Fail::Broken("its answer cannot be read".into()))
}

/// A paired computer, at whichever of its addresses it answers.
#[derive(Clone)]
pub struct Remote {
    http: reqwest::Client,
    /// The one the person gave.
    address: String,
    others: Vec<String>,
    /// The one that worked last.
    last: Arc<Mutex<String>>,
    /// Where that is kept.
    row: Option<(Store, Id)>,
    token: String,
    /// The list names another key than the one that was paired.
    changed: bool,
}

impl Remote {
    pub fn new(address: &str, key: String, token: String) -> Result<Self> {
        Ok(Self {
            http: ident::client(Trust::Pinned(key))?.0,
            address: address.to_string(),
            others: Vec::new(),
            last: Arc::new(Mutex::new(address.to_string())),
            row: None,
            token,
            changed: false,
        })
    }

    /// A computer of the list, with all its addresses. `key`: the fingerprint of
    /// the key it was paired with.
    pub fn of(c: &ComputerRow, store: &Store, token: String, key: String) -> Result<Self> {
        let others = c.others();
        let last = c.last_address.clone();
        let last = last.filter(|a| others.contains(a));
        Ok(Self {
            changed: !ident::same(&key, &c.key_pin),
            http: ident::client_near(Trust::Pinned(key), &c.address)?,
            last: Arc::new(Mutex::new(last.unwrap_or_else(|| c.address.clone()))),
            address: c.address.clone(),
            others,
            row: Some((store.clone(), c.id.clone())),
            token,
        })
    }

    fn last(&self) -> std::sync::MutexGuard<'_, String> {
        self.last.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the paired computer answers at `address`. Nothing about this Mac
    /// is in the question, and a wrong certificate does not even get that.
    fn knock<'a>(&'a self, address: &'a str) -> BoxFuture<'a, (&'a str, Answer<()>)> {
        let answers = async move {
            let req = self.http.get(format!("{address}/health")).timeout(KNOCK);
            let mut resp = req.send().await.map_err(fail)?;
            if resp.status() == StatusCode::MISDIRECTED_REQUEST {
                return Err(Fail::Broken("it does not go by this name".into()));
            }
            // Read to its end, the connection serves the real request too.
            let mut read = 0;
            while let Some(piece) = resp.chunk().await.map_err(fail)? {
                read += piece.len();
                if read > 64 * 1024 {
                    break;
                }
            }
            Ok(())
        };
        async move { (address, answers.await) }.boxed()
    }

    /// The address to use now: the one that worked last, or when it does not
    /// answer soon, the first of all that does. A request that must arrive once
    /// is sent only after this, to one address.
    async fn way(&self) -> Answer<String> {
        if self.others.is_empty() {
            return Ok(self.address.clone());
        }
        let all = || std::iter::once(&self.address).chain(&self.others);
        let last = self.last().clone();
        let first = all().find(|a| **a == last).unwrap_or(&self.address);
        let mut tries = FuturesUnordered::new();
        // What the person's own address says is what they are told.
        let mut said = None;
        let mut head = self.knock(first);
        let slow = match tokio::time::timeout(HEAD_START, &mut head).await {
            Ok((_, Ok(()))) => return Ok(first.clone()),
            Ok((at, Err(f))) => {
                if at == self.address {
                    said = Some(f);
                }
                false
            }
            Err(_) => {
                tries.push(head);
                true
            }
        };
        for a in all() {
            // Again when it is only slow: its connection may be a dead one from
            // before this Mac slept.
            if slow || a != first {
                tries.push(self.knock(a));
            }
        }
        while let Some((at, answer)) = tries.next().await {
            match answer {
                Ok(()) => {
                    let at = at.to_string();
                    drop(tries);
                    self.works(&at).await;
                    return Ok(at);
                }
                Err(f) if at == self.address && said != Some(Fail::Identity) => said = Some(f),
                Err(_) => {}
            }
        }
        Err(said.unwrap_or_else(|| Fail::Broken("no connection".into())))
    }

    /// Remember the address, for the next call and the next start.
    async fn works(&self, at: &str) {
        let was = std::mem::replace(&mut *self.last(), at.to_string());
        if let Some((store, id)) = self.row.as_ref().filter(|_| was != at) {
            store.computer_reached(id, at).await;
        }
    }

    async fn req(&self, method: Method, path: &str) -> Answer<RequestBuilder> {
        if self.changed {
            return Err(Fail::Identity);
        }
        let at = self.way().await?;
        Ok(self
            .http
            .request(method, format!("{at}{BASE}{path}"))
            .bearer_auth(&self.token))
    }

    pub async fn status(&self) -> Answer<(StatusAnswer, Option<SocketAddr>)> {
        json_from(self.req(Method::GET, "/status").await?.timeout(SHORT)).await
    }

    /// Ask to see and control it. The address that answered is where its app
    /// listens too.
    pub async fn open_screen(&self, ask: &ScreenAsk) -> Answer<(ScreenOpened, Option<SocketAddr>)> {
        json_from(
            self.req(Method::POST, "/screen")
                .await?
                .timeout(OPEN_SCREEN)
                .json(ask),
        )
        .await
    }

    pub async fn close_screen(&self, session: &str) -> Answer<()> {
        let req = self
            .req(Method::DELETE, &format!("/screen/{session}"))
            .await?
            .timeout(SHORT);
        checked(req.send().await.map_err(fail)?).await.map(|_| ())
    }

    pub async fn head(&self, repo: &str) -> Answer<Option<String>> {
        let head: RepoHead = json(
            self.req(Method::GET, &format!("/repos/{repo}"))
                .await?
                .timeout(SHORT),
        )
        .await?;
        Ok(head.head)
    }

    /// Send a pack file.
    pub async fn send_pack(&self, repo: &str, commit: &str, file: &Path) -> Answer<()> {
        let broken = |e: std::io::Error| Fail::Broken(format!("read the pack: {e}"));
        let file = tokio::fs::File::open(file).await.map_err(broken)?;
        let bytes = file.metadata().await.map_err(broken)?.len();
        let chunks = futures_util::stream::unfold(file, |mut file| async move {
            let mut buf = vec![0u8; 128 * 1024];
            match file.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    Some((Ok(buf), file))
                }
                Err(e) => Some((Err(e), file)),
            }
        });
        let req = self
            .req(Method::POST, &format!("/repos/{repo}/pack"))
            .await?
            .query(&[("commit", commit)])
            .header(reqwest::header::CONTENT_LENGTH, bytes)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(reqwest::Body::wrap_stream(chunks));
        checked(req.send().await.map_err(fail)?).await.map(|_| ())
    }

    pub async fn submit(&self, job: &SubmitJob) -> Answer<JobView> {
        json(
            self.req(Method::POST, "/jobs")
                .await?
                .timeout(SHORT)
                .json(job),
        )
        .await
    }

    /// The run and its output from `offset`. The other side waits up to 20
    /// seconds for news.
    pub async fn output(&self, id: &str, offset: u64, known: &str) -> Answer<JobOutput> {
        json(
            self.req(Method::GET, &format!("/jobs/{id}"))
                .await?
                .query(&[("offset", offset.to_string()), ("wait", "20".into())])
                .query(&[("known", known)])
                .timeout(Duration::from_secs(45)),
        )
        .await
    }

    pub async fn cancel(&self, id: &str) -> Answer<JobView> {
        json(
            self.req(Method::POST, &format!("/jobs/{id}/cancel"))
                .await?
                .timeout(SHORT),
        )
        .await
    }

    /// Write result file `n` to `dest`.
    pub async fn result(&self, id: &str, n: usize, max: u64, dest: &Path) -> Answer<()> {
        let req = self
            .req(Method::GET, &format!("/jobs/{id}/results/{n}"))
            .await?;
        let mut resp = checked(req.send().await.map_err(fail)?).await?;
        let disk = |e: std::io::Error| Fail::Said(507, format!("write the result file: {e}"));
        let mut file = tokio::fs::File::create(dest).await.map_err(disk)?;
        let mut got = 0u64;
        while let Some(chunk) = resp.chunk().await.map_err(fail)? {
            got += chunk.len() as u64;
            if got > max {
                return Err(Fail::Said(
                    502,
                    "a result file is longer than announced".into(),
                ));
            }
            file.write_all(&chunk).await.map_err(disk)?;
        }
        file.flush().await.map_err(disk)
    }

    /// Give the token back: the other computer forgets this one.
    pub async fn leave(&self) -> Answer<()> {
        let req = self.req(Method::DELETE, "/me").await?.timeout(SHORT);
        checked(req.send().await.map_err(fail)?).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_route_names_the_setting_that_blocks_it() {
        let io = std::io::Error::from_raw_os_error(65).to_string();
        let text = Fail::Broken(why_broken(io)).text("Studio");
        #[cfg(target_os = "macos")]
        assert!(text.contains("No route to host"), "{text}");
        assert!(text.contains("Local Network"), "{text}");
        let refused = "Connection refused (os error 61)";
        assert_eq!(why_broken(refused.into()), refused);
    }
}
