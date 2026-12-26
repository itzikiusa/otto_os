//! Reach Otto from a phone without Tailscale: a Cloudflare tunnel a person sets
//! up and turns on (docs/features/phone-access.md → *Cloudflare tunnel*).
//!
//! Otto runs the installed `cloudflared` with the person's OWN tunnel token, for
//! their own hostname. Rules:
//!
//! * **Off until a person at this Mac turns it on**, and never a public quick
//!   tunnel (`trycloudflare.com` is refused as a hostname).
//! * **The token is a secret.** It lives in the Keychain and reaches
//!   `cloudflared` in its environment: never in an argument, a log line, an
//!   answer or the database.
//! * **A narrow door.** [`Door`] tells the host guard which name is the
//!   tunnel's; through it only a paired phone gets in ([`may_enter`]).
//! * **It ends with Otto.** `cloudflared` runs under a shell that holds a pipe
//!   from Otto, so it goes when the pipe closes, however Otto ended.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::http::Method;
use base64::Engine;
use otto_core::phone::{PhoneTunnel, TunnelState};
use otto_core::secrets::{delete_async, get_async, put_async, SecretStore};
use otto_core::supervise::spawn_boxed;
use otto_core::{Error, Result};
use otto_state::DbPool;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::task::JoinHandle;

/// The Keychain item with the tunnel's token.
pub const TOKEN_REF: &str = "phone:cloudflare-tunnel";

/// Where Homebrew and the installer put it. `$PATH` is not searched.
const CANDIDATES: [&str; 2] = [
    "/opt/homebrew/bin/cloudflared",
    "/usr/local/bin/cloudflared",
];

/// One exact binary instead of [`CANDIDATES`], for isolated daemons (E2E).
/// Set but not a file means "not installed".
pub const CLI_ENV: &str = "OTTO_CLOUDFLARED_CLI";

/// The query field of Otto's own test request ([`Door::saw`]).
pub const CHECK_PARAM: &str = "tunnel_check";

/// Runs the command until it ends or the shell's input closes. The input is a
/// pipe only Otto holds.
const HOLD: &str = "exec 3<&0; \"$@\" 2>&1 3<&- </dev/null & p=$!; \
     (cat <&3 >/dev/null; kill $p) >/dev/null 2>&1 & w=$!; \
     exec 3<&-; wait $p; s=$?; kill $w 2>/dev/null; exit $s";

/// What the host guard asks at every request. Cheap to clone and to read.
#[derive(Clone, Default)]
pub struct Door(Arc<DoorInner>);

#[derive(Default)]
struct DoorInner {
    host: RwLock<Option<String>>,
    /// The nonce of a running reachability test, and whether it came in.
    check: Mutex<Option<(String, bool)>>,
}

impl Door {
    /// The tunnel's public name while it is on.
    pub fn host(&self) -> Option<String> {
        self.0
            .host
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn open(&self, host: &str) {
        *self.0.host.write().unwrap_or_else(|e| e.into_inner()) = Some(host.to_string());
    }

    pub fn close(&self) {
        *self.0.host.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// A request came in through the tunnel: was it Otto's own test?
    pub fn passed(&self, query: Option<&str>) {
        let Some(nonce) = query
            .into_iter()
            .flat_map(|q| q.split('&'))
            .find_map(|p| p.strip_prefix(CHECK_PARAM)?.strip_prefix('='))
        else {
            return;
        };
        let mut check = self.0.check.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((want, seen)) = check.as_mut() {
            *seen |= want == nonce;
        }
    }

    fn expect(&self, nonce: &str) {
        *self.0.check.lock().unwrap_or_else(|e| e.into_inner()) = Some((nonce.into(), false));
    }

    fn saw(&self) -> bool {
        let mut check = self.0.check.lock().unwrap_or_else(|e| e.into_inner());
        check.take().is_some_and(|(_, seen)| seen)
    }
}

/// What a request through the tunnel may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// The app's own files and what a phone needs before it is paired.
    Open,
    /// Only with the token of a paired phone.
    Paired,
    /// A file of a local page, for the frame that shows it. A frame can send no
    /// token, so its address carries a ticket ([`file_ticket`]). Only one that
    /// a paired phone was given opens the door.
    Ticket,
}

/// The ticket in `/browser/file/{64 hex digits}/…`, and nothing that only
/// looks like one.
pub fn file_ticket(path: &str) -> Option<&str> {
    let (ticket, file) = path.strip_prefix("/browser/file/")?.split_once('/')?;
    let hex = ticket.len() == 64
        && ticket
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    (hex && !file.is_empty()).then_some(ticket)
}

/// `cloudflared` writes the address of a request that failed. A ticket in it
/// would open the file to whoever reads the log.
fn without_tickets(line: &str) -> String {
    const AT: &str = "/browser/file/";
    let mut parts = line.split(AT);
    let mut out = parts.next().unwrap_or("").to_string();
    for part in parts {
        out.push_str(AT);
        out.push('…');
        let end = part
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\''))
            .unwrap_or(part.len());
        out.push_str(&part[end..]);
    }
    out
}

/// The app's files are everything the daemon has no route for, so whatever is
/// not listed here as a route's first segment is one.
pub fn may_enter(method: &Method, path: &str) -> Entry {
    let read = method == Method::GET || method == Method::HEAD;
    let public = match path {
        "/api/v1/health" | "/api/v1/meta" => read,
        "/api/v1/phone/pair/claim" | "/api/v1/phone/pair/poll" => method == Method::POST,
        _ => {
            let first = path.trim_start_matches('/').split('/').next().unwrap_or("");
            // A doubled slash or an escape is not how the app asks for a file.
            let plain = !path.contains("//") && !path.contains('%') && !path.contains("..");
            read && plain
                && !["api", "ws", "browser", "plugins"]
                    .iter()
                    .any(|r| first.eq_ignore_ascii_case(r))
        }
    };
    if public {
        Entry::Open
    } else if method == Method::GET && file_ticket(path).is_some() {
        Entry::Ticket
    } else {
        Entry::Paired
    }
}

/// `https://Otto.Example.com/x` → `otto.example.com`.
pub fn clean_hostname(raw: &str) -> Result<String> {
    let bad = |m: &str| Err(Error::Invalid(m.into()));
    let raw = raw.trim().to_ascii_lowercase();
    let host = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))
        .unwrap_or(&raw);
    let host = host.split('/').next().unwrap_or("").trim_end_matches('.');
    let label = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let labels: Vec<&str> = host.split('.').collect();
    let numeric = labels
        .last()
        .is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()));
    if host.len() > 253 || labels.len() < 2 || numeric || !labels.iter().all(|l| label(l)) {
        return bad("enter the public hostname of your tunnel, for example otto.example.com");
    }
    if host.ends_with(".trycloudflare.com") {
        return bad("quick tunnels are open to everyone: use a hostname of your own domain");
    }
    let private = [".ts.net", ".local", ".localhost", ".internal"];
    if private.iter().any(|s| host.ends_with(s)) {
        return bad("this name is not reachable from the internet: use a hostname of your domain");
    }
    Ok(host.to_string())
}

/// The token out of what people paste: itself, or the install command
/// Cloudflare shows around it.
pub fn clean_token(raw: &str) -> Result<String> {
    let bad = || {
        Error::Invalid(
            "this is not a tunnel token: copy it from Cloudflare > Networks > Tunnels > your \
             tunnel (a long text that starts with eyJ)"
                .into(),
        )
    };
    let token = raw
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '='))
        .rfind(|w| w.starts_with("eyJ"))
        .ok_or_else(bad)?;
    // The padding is cut off by the split at '='.
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    let bytes = engine.decode(token).map_err(|_| bad())?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    if ["a", "s", "t"]
        .iter()
        .any(|k| v.get(k).and_then(|x| x.as_str()).is_none_or(str::is_empty))
    {
        return Err(bad());
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// One line of `cloudflared`'s log.
#[derive(Debug, PartialEq, Eq)]
enum Line {
    Up(String),
    /// A connection is gone, or did not come about.
    Down(String, String),
    BadToken,
    Error(String),
}

fn read_line(line: &str) -> Option<Line> {
    if line.contains("token is not valid") {
        return Some(Line::BadToken);
    }
    let conn = line
        .split_whitespace()
        .find_map(|w| w.strip_prefix("connIndex="))
        .map(str::to_string);
    if line.contains("Registered tunnel connection") {
        return Some(Line::Up(conn.unwrap_or_default()));
    }
    let said = [" ERR ", " FTL ", " WRN "]
        .iter()
        .find_map(|l| line.split_once(l))
        .map(|(_, m)| {
            without_tickets(m.trim())
                .chars()
                .take(300)
                .collect::<String>()
        })?;
    match conn {
        Some(c) => Some(Line::Down(c, said)),
        None if line.contains(" WRN ") => None,
        None => Some(Line::Error(said)),
    }
}

#[derive(Default)]
struct Live {
    state: TunnelState,
    detail: Option<String>,
    reach: Option<(bool, Option<String>)>,
}

struct Row {
    enabled: bool,
    hostname: String,
}

/// The one tunnel of this Otto.
pub struct Tunnel {
    pool: DbPool,
    secrets: Arc<dyn SecretStore>,
    port: u16,
    program: Option<PathBuf>,
    door: Door,
    live: Mutex<Live>,
    task: tokio::sync::Mutex<Option<JoinHandle<()>>>,
    changed: Box<dyn Fn() + Send + Sync>,
}

impl Tunnel {
    /// `port` is the daemon's loopback port; `changed` runs when the state does.
    pub fn new(
        pool: DbPool,
        secrets: Arc<dyn SecretStore>,
        port: u16,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        let over = std::env::var_os(CLI_ENV).map(PathBuf::from);
        Self::with_program(pool, secrets, port, over, changed)
    }

    pub fn with_program(
        pool: DbPool,
        secrets: Arc<dyn SecretStore>,
        port: u16,
        program: Option<PathBuf>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            pool,
            secrets,
            port,
            program,
            door: Door::default(),
            live: Mutex::default(),
            task: Default::default(),
            changed: Box::new(changed),
        })
    }

    pub fn door(&self) -> Door {
        self.door.clone()
    }

    fn cli(&self) -> Option<PathBuf> {
        match &self.program {
            Some(p) => Some(p.clone()).filter(|p| p.is_file()),
            None => CANDIDATES.iter().map(PathBuf::from).find(|p| p.is_file()),
        }
    }

    async fn row(&self) -> Result<Row> {
        let row: Option<(bool, String)> =
            sqlx::query_as("SELECT enabled, hostname FROM phone_tunnel WHERE id = 1")
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| Error::Internal(format!("phone tunnel: {e}")))?;
        let (enabled, hostname) = row.unwrap_or_default();
        Ok(Row { enabled, hostname })
    }

    async fn save(&self, row: &Row) -> Result<()> {
        sqlx::query(
            "INSERT INTO phone_tunnel (id, enabled, hostname, updated_at) \
             VALUES (1, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now')) \
             ON CONFLICT (id) DO UPDATE SET enabled = excluded.enabled, \
             hostname = excluded.hostname, updated_at = excluded.updated_at",
        )
        .bind(row.enabled)
        .bind(&row.hostname)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Internal(format!("phone tunnel: {e}")))?;
        Ok(())
    }

    /// `https://<hostname>` while phones can come in.
    pub fn url(&self) -> Option<String> {
        let up = self.live().state == TunnelState::Connected;
        self.door
            .host()
            .filter(|_| up)
            .map(|h| format!("https://{h}"))
    }

    pub async fn view(&self) -> Result<PhoneTunnel> {
        let row = self.row().await?;
        let cli = self.cli();
        let has_token = get_async(&self.secrets, TOKEN_REF).await?.is_some();
        let live = self.live();
        let (reachable, reach_detail) = live
            .reach
            .clone()
            .map_or((None, None), |(r, d)| (Some(r), d));
        Ok(PhoneTunnel {
            installed: cli.is_some(),
            cli_path: cli.map(|p| p.display().to_string()),
            hostname: Some(row.hostname).filter(|h| !h.is_empty()),
            has_token,
            enabled: row.enabled,
            state: live.state,
            detail: live.detail.clone(),
            reachable,
            reach_detail,
            service: format!("http://127.0.0.1:{}", self.port),
            can_manage: false,
        })
    }

    /// Keep a hostname and, when given, a new token. A running tunnel starts
    /// again with them.
    pub async fn set_up(self: &Arc<Self>, hostname: &str, token: Option<&str>) -> Result<()> {
        let hostname = clean_hostname(hostname)?;
        if self.shared_with(&hostname).await? {
            return Err(Error::Conflict(format!(
                "{hostname} is the address of your share links, and a phone's tunnel refuses \
                 those. Add another hostname to the tunnel, for example phone.{hostname}"
            )));
        }
        let token = token.map(clean_token).transpose()?;
        match &token {
            Some(t) => put_async(&self.secrets, TOKEN_REF, t).await?,
            None if get_async(&self.secrets, TOKEN_REF).await?.is_none() => {
                return Err(Error::Invalid("paste the token of your tunnel".into()))
            }
            None => {}
        }
        let row = self.row().await?;
        self.save(&Row {
            enabled: row.enabled,
            hostname,
        })
        .await?;
        self.apply().await
    }

    /// Is this the Public link domain? The door would refuse its guests.
    async fn shared_with(&self, hostname: &str) -> Result<bool> {
        let v = otto_state::SettingsRepo::new(self.pool.clone())
            .get("share_base_url")
            .await?;
        let share = v.as_ref().and_then(|v| v.as_str()).unwrap_or("");
        Ok(clean_hostname(share).is_ok_and(|h| h == hostname))
    }

    pub async fn turn(self: &Arc<Self>, on: bool) -> Result<()> {
        let row = self.row().await?;
        if on {
            if row.hostname.is_empty() || get_async(&self.secrets, TOKEN_REF).await?.is_none() {
                return Err(Error::Conflict(
                    "enter the hostname and the token of your tunnel first".into(),
                ));
            }
            if self.cli().is_none() {
                return Err(Error::Conflict(
                    "cloudflared is not installed: brew install cloudflared".into(),
                ));
            }
        }
        self.save(&Row { enabled: on, ..row }).await?;
        self.apply().await
    }

    /// Off, and nothing of it left on this Mac.
    pub async fn forget(self: &Arc<Self>) -> Result<()> {
        self.save(&Row {
            enabled: false,
            hostname: String::new(),
        })
        .await?;
        self.apply().await?;
        delete_async(&self.secrets, TOKEN_REF).await
    }

    /// Make what runs match what is saved. The daemon calls it once it listens.
    pub async fn apply(self: &Arc<Self>) -> Result<()> {
        let mut task = self.task.lock().await;
        // The door first: from here on nobody comes in, whatever still runs.
        self.door.close();
        if let Some(t) = task.take() {
            t.abort();
            let _ = t.await;
        }
        self.live().reach = None;
        let row = self.row().await?;
        if !row.enabled {
            self.set(TunnelState::Off, None);
            return Ok(());
        }
        let Some(cli) = self.cli() else {
            self.set(
                TunnelState::Failed,
                Some("cloudflared is not installed: brew install cloudflared".into()),
            );
            return Ok(());
        };
        let Some(token) = get_async(&self.secrets, TOKEN_REF).await? else {
            self.set(
                TunnelState::Failed,
                Some("the tunnel's token is not in the Keychain any more: enter it again".into()),
            );
            return Ok(());
        };
        self.door.open(&row.hostname);
        self.set(TunnelState::Connecting, None);
        *task = Some(spawn_boxed(self.clone().keep(cli, token)));
        Ok(())
    }

    fn live(&self) -> std::sync::MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(&self, state: TunnelState, detail: Option<String>) {
        {
            let mut live = self.live();
            if live.state == state && live.detail == detail {
                return;
            }
            live.state = state;
            live.detail = detail;
        }
        (self.changed)();
    }

    /// Run it, and run it again when it ends: a laptop sleeps, a network goes.
    async fn keep(self: Arc<Self>, cli: PathBuf, token: String) {
        let mut wait = 5;
        loop {
            let began = Instant::now();
            match self.once(&cli, &token).await {
                Ended::BadToken => {
                    self.door.close();
                    self.set(
                        TunnelState::Failed,
                        Some(
                            "Cloudflare does not accept the token: copy it again from your tunnel"
                                .into(),
                        ),
                    );
                    return;
                }
                Ended::Said(why) => {
                    tracing::warn!(%why, "phone tunnel: cloudflared ended, starting it again");
                    self.set(TunnelState::Connecting, Some(why));
                }
            }
            if began.elapsed() > Duration::from_secs(300) {
                wait = 5;
            }
            tokio::time::sleep(Duration::from_secs(wait)).await;
            wait = (wait * 2).min(60);
        }
    }

    async fn once(self: &Arc<Self>, cli: &Path, token: &str) -> Ended {
        let child = Command::new("/bin/sh")
            .args(["-c", HOLD, "otto-tunnel"])
            .arg(cli)
            // No update of its own, and no wait for open requests when it ends.
            .args(["tunnel", "--no-autoupdate", "--grace-period", "1s", "run"])
            .env("TUNNEL_TOKEN", token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => return Ended::Said(format!("cloudflared did not start: {e}")),
        };
        // Held to the end of this future: dropping it ends cloudflared.
        let _held = child.stdin.take();
        let Some(out) = child.stdout.take() else {
            return Ended::Said("cloudflared did not start".into());
        };
        let mut lines = BufReader::new(out).split(b'\n');
        let mut up: HashSet<String> = HashSet::new();
        let mut said = None;
        let mut bad_token = false;
        while let Ok(Some(raw)) = lines.next_segment().await {
            // It does not print the token; if it ever does, Otto does not.
            let line = String::from_utf8_lossy(&raw).replace(token, "[token]");
            match read_line(&line) {
                Some(Line::Up(c)) => {
                    let first = up.is_empty();
                    up.insert(c);
                    self.set(TunnelState::Connected, None);
                    if first && self.live().reach.is_none() {
                        let me = self.clone();
                        spawn_boxed(async move {
                            let _ = me.check().await;
                        });
                    }
                }
                Some(Line::Down(c, why)) => {
                    up.remove(&c);
                    if up.is_empty() {
                        self.set(TunnelState::Connecting, Some(why.clone()));
                    }
                    said = Some(why);
                }
                Some(Line::BadToken) => bad_token = true,
                Some(Line::Error(why)) => said = Some(why),
                None => {}
            }
        }
        let _ = child.wait().await;
        if bad_token {
            return Ended::BadToken;
        }
        Ended::Said(said.unwrap_or_else(|| "cloudflared ended".into()))
    }

    /// Ask for Otto by its public name, the way a phone would, and see whether
    /// the request comes in here.
    pub async fn check(&self) -> Result<()> {
        let host = self
            .door
            .host()
            .ok_or_else(|| Error::Conflict("the tunnel is off".into()))?;
        let nonce = otto_core::new_id();
        self.door.expect(&nonce);
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| Error::Internal(format!("phone tunnel: {e}")))?;
        let url = format!("https://{host}/api/v1/health?{CHECK_PARAM}={nonce}");
        let answer = client.get(url).send().await;
        let seen = self.door.saw();
        let reach = verdict(
            seen,
            answer.map(|r| r.status().as_u16()).map_err(|_| ()),
            &host,
            self.port,
        );
        // Off, or another name, while this ran: the answer is about nothing.
        if self.door.host().as_deref() == Some(host.as_str()) {
            self.live().reach = Some(reach);
            (self.changed)();
        }
        Ok(())
    }
}

enum Ended {
    BadToken,
    Said(String),
}

fn verdict(
    seen: bool,
    answer: std::result::Result<u16, ()>,
    host: &str,
    port: u16,
) -> (bool, Option<String>) {
    let why = match answer {
        Ok(200) if seen => return (true, None),
        Ok(200) => format!("{host} answers, but it is not this Otto"),
        Ok(301..=399 | 401 | 403) => format!(
            "something in front of {host} answers first, for example a Cloudflare Access \
             policy or a redirect. A phone can pass it in the browser only if you can sign in there"
        ),
        Ok(502..=504) => format!(
            "the tunnel does not reach Otto: in Cloudflare, set the service of {host} to \
             http://127.0.0.1:{port}"
        ),
        Ok(530) => format!("{host} is not connected to this tunnel in Cloudflare"),
        Ok(s) => format!("{host} answers with status {s}: check its service in Cloudflare"),
        Err(()) => format!(
            "{host} does not answer: add it to the tunnel as a public hostname in Cloudflare. \
             A new name can take a few minutes"
        ),
    };
    (false, Some(why))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // short local commands and a plain test store
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Mem(Mutex<HashMap<String, String>>);
    impl SecretStore for Mem {
        fn put(&self, k: &str, v: &str) -> Result<()> {
            self.0.lock().unwrap().insert(k.into(), v.into());
            Ok(())
        }
        fn get(&self, k: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(k).cloned())
        }
        fn delete(&self, k: &str) -> Result<()> {
            self.0.lock().unwrap().remove(k);
            Ok(())
        }
    }

    fn token() -> String {
        base64::engine::general_purpose::STANDARD
            .encode(r#"{"a":"account","s":"c2VjcmV0","t":"5e0c4a3e-0000-4000-8000-000000000001"}"#)
    }

    #[test]
    fn a_hostname_of_your_own_and_nothing_else() {
        assert_eq!(
            clean_hostname(" https://Otto.Example.com/x ").unwrap(),
            "otto.example.com"
        );
        for bad in [
            "",
            "otto",
            "localhost",
            "127.0.0.1",
            "abc.trycloudflare.com",
            "mac.tail1.ts.net",
            "mac.local",
            "a b.example.com",
            "-x.example.com",
            "evil.example.com:80@x",
        ] {
            assert!(clean_hostname(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_token_is_found_in_what_people_paste() {
        let t = token();
        for pasted in [
            t.clone(),
            format!("  {t}\n"),
            format!("sudo cloudflared service install {t}"),
            format!("cloudflared tunnel run --token {t}"),
            format!("TUNNEL_TOKEN={t}"),
        ] {
            assert_eq!(clean_token(&pasted).unwrap(), t, "{pasted}");
        }
        for bad in ["", "hello", "eyJhIjoiYiJ9", "eyJ!!!"] {
            let e = clean_token(bad).unwrap_err().to_string();
            assert!(!e.contains("eyJhIjoiYiJ9"), "the answer repeats no token");
        }
    }

    #[test]
    fn strangers_get_the_app_and_the_pairing_only() {
        let open = |m: Method, p: &str| may_enter(&m, p) == Entry::Open;
        for p in [
            "/",
            "/index.html",
            "/assets/index-1.js",
            "/manifest.webmanifest",
        ] {
            assert!(open(Method::GET, p), "{p}");
            assert!(!open(Method::POST, p), "{p}");
        }
        assert!(open(Method::GET, "/api/v1/health"));
        assert!(open(Method::GET, "/api/v1/meta"));
        assert!(open(Method::POST, "/api/v1/phone/pair/claim"));
        assert!(open(Method::POST, "/api/v1/phone/pair/poll"));
        for (m, p) in [
            (Method::POST, "/api/v1/auth/login"),
            (Method::POST, "/api/v1/onboarding/root"),
            (Method::POST, "/api/v1/share/verify"),
            (Method::POST, "/api/v1/webhooks/ws1"),
            (Method::POST, "/api/v1/ingest/claude"),
            (Method::POST, "/api/v1/remote-work/worker/pair/start"),
            (Method::GET, "/api/v1/remote-work/worker/status"),
            (Method::GET, "/api/v1/sessions"),
            (Method::GET, "/API/v1/sessions"),
            (Method::GET, "//api/v1/sessions"),
            (Method::GET, "/%61pi/v1/sessions"),
            (Method::GET, "/x/../api/v1/sessions"),
            (Method::GET, "/ws/events"),
            (Method::GET, "/browser/proxy"),
            (Method::GET, "/plugins/x/ui/index.html"),
        ] {
            assert!(!open(m.clone(), p), "{m} {p}");
        }
    }

    #[test]
    fn a_page_file_enters_on_its_ticket_and_nothing_like_it_does() {
        let t = "0123456789abcdef".repeat(4);
        let entry = |m: Method, p: String| may_enter(&m, &p);
        for file in ["report.html", "img/a%20b.png", "a//b.css"] {
            let path = format!("/browser/file/{t}/{file}");
            assert_eq!(file_ticket(&path), Some(t.as_str()), "{file}");
            assert_eq!(entry(Method::GET, path.clone()), Entry::Ticket, "{file}");
            for m in [Method::HEAD, Method::POST, Method::PUT, Method::DELETE] {
                assert_eq!(entry(m.clone(), path.clone()), Entry::Paired, "{m}");
            }
        }
        for no in [
            format!("/browser/file/{t}"),
            format!("/browser/file/{t}/"),
            format!("/browser/file/{}/a.html", &t[1..]),
            format!("/browser/file/{t}0/a.html"),
            format!("/browser/file/{}/a.html", t.to_uppercase()),
            format!("/browser/file/{}g/a.html", &t[1..]),
            format!("/browser//file/{t}/a.html"),
            format!("/Browser/file/{t}/a.html"),
            format!("/api/v1/browser/file/{t}/a.html"),
            format!("/browser/proxy/{t}/a.html"),
            "/browser/proxy".to_string(),
        ] {
            assert_eq!(entry(Method::GET, no.clone()), Entry::Paired, "{no}");
        }
    }

    #[test]
    fn no_ticket_reaches_the_log_or_the_screen() {
        let t = "0123456789abcdef".repeat(4);
        let line = format!(
            "T ERR Request failed error=\"eof\" connIndex=1 \
             dest=https://otto.example.com/browser/file/{t}/a.html event=0"
        );
        let Some(Line::Down(_, said)) = read_line(&line) else {
            panic!("a failed request is told");
        };
        assert!(!said.contains(&t[..8]), "{said}");
        assert!(said.ends_with("/browser/file/… event=0"), "{said}");
        // Cut short in the middle of one, and more than one.
        let twice = without_tickets(&format!(
            "a /browser/file/{t}/x b \"/browser/file/{}",
            &t[..20]
        ));
        assert_eq!(twice, "a /browser/file/… b \"/browser/file/…");
    }

    #[test]
    fn reads_the_log() {
        let t = "2026-12-26T10:00:00Z ";
        assert_eq!(
            read_line(&format!(
                "{t}INF Registered tunnel connection connIndex=2 connection=x"
            )),
            Some(Line::Up("2".into()))
        );
        assert_eq!(
            read_line(&format!("{t}INF Registering tunnel connection connIndex=2")),
            None
        );
        assert_eq!(
            read_line(&format!(
                "{t}ERR Serve tunnel error error=\"eof\" connIndex=2"
            )),
            Some(Line::Down(
                "2".into(),
                "Serve tunnel error error=\"eof\" connIndex=2".into()
            ))
        );
        assert_eq!(
            read_line("Provided Tunnel token is not valid."),
            Some(Line::BadToken)
        );
        assert_eq!(read_line(&format!("{t}WRN The user running it")), None);
    }

    #[test]
    fn the_check_says_what_to_do() {
        let v = |seen, a| verdict(seen, a, "o.example.com", 7700);
        assert_eq!(v(true, Ok(200)), (true, None));
        // Another Otto, or any page, behind the name.
        assert!(!v(false, Ok(200)).0);
        assert!(v(false, Ok(302)).1.unwrap().contains("Access"));
        assert!(v(false, Ok(502))
            .1
            .unwrap()
            .contains("http://127.0.0.1:7700"));
        assert!(!v(false, Err(())).0);
        let door = Door::default();
        door.expect("n1");
        door.passed(Some("tunnel_check=other"));
        assert!(!door.saw());
        door.expect("n2");
        door.passed(Some("a=b&tunnel_check=n2"));
        assert!(door.saw());
        assert!(!door.saw(), "one answer per test");
    }

    async fn pool() -> DbPool {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        pool.into()
    }

    async fn until(what: &str, mut f: impl FnMut() -> bool) {
        for _ in 0..500 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{what} did not happen");
    }

    /// A stand-in for cloudflared that writes down how it was called.
    fn fake(dir: &std::path::Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("cloudflared");
        std::fs::write(&p, format!("#!/bin/sh\ncd {dir:?}\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn alive(pid: &str) -> bool {
        std::process::Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn it_runs_while_it_is_on_and_only_then() {
        let dir = tempfile::tempdir().unwrap();
        let program = fake(
            dir.path(),
            "echo \"$*\" > args; echo \"$TUNNEL_TOKEN\" > token; echo $$ > pid\n\
             echo 'T INF Registered tunnel connection connIndex=0'\n\
             exec sleep 600",
        );
        let secrets: Arc<dyn SecretStore> = Arc::new(Mem::default());
        let pool = pool().await;
        let t = Tunnel::with_program(pool.clone(), secrets.clone(), 7700, Some(program), || {});

        // Nothing runs, and nothing can, before it is set up and turned on.
        t.apply().await.unwrap();
        assert_eq!(t.view().await.unwrap().state, TunnelState::Off);
        assert!(t.turn(true).await.is_err());
        assert!(t.set_up("otto.example.com", None).await.is_err());
        t.set_up("otto.example.com", Some(&token())).await.unwrap();
        assert_eq!(t.door().host(), None, "set up is not turned on");
        assert!(!dir.path().join("pid").exists());

        t.turn(true).await.unwrap();
        assert_eq!(t.door().host().as_deref(), Some("otto.example.com"));
        until("connected", || t.url().is_some()).await;
        assert_eq!(t.url().as_deref(), Some("https://otto.example.com"));
        let read = |f: &str| std::fs::read_to_string(dir.path().join(f)).unwrap();
        assert_eq!(read("token").trim(), token());
        assert!(!read("args").contains("eyJ"), "the token is in no argument");
        assert!(read("args").contains("--no-autoupdate"));
        let shown = serde_json::to_string(&t.view().await.unwrap()).unwrap();
        assert!(!shown.contains(&token()));

        let pid = read("pid").trim().to_string();
        assert!(alive(&pid));
        t.turn(false).await.unwrap();
        assert_eq!(t.door().host(), None);
        assert_eq!(t.url(), None);
        until("the end of cloudflared", || !alive(&pid)).await;

        // On again after a restart of Otto, from what is saved.
        t.turn(true).await.unwrap();
        until("connected", || t.url().is_some()).await;
        let pid = read("pid").trim().to_string();
        // Forgetting it ends it and takes the token out of the Keychain.
        t.forget().await.unwrap();
        until("the end of cloudflared", || !alive(&pid)).await;
        assert_eq!(secrets.get(TOKEN_REF).unwrap(), None);
        assert_eq!(t.view().await.unwrap().hostname, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_token_closes_the_door() {
        let dir = tempfile::tempdir().unwrap();
        let program = fake(
            dir.path(),
            "echo x >> runs; echo 'Provided Tunnel token is not valid.' >&2; exit 1",
        );
        let secrets: Arc<dyn SecretStore> = Arc::new(Mem::default());
        let t = Tunnel::with_program(pool().await, secrets, 7700, Some(program), || {});
        t.set_up("otto.example.com", Some(&token())).await.unwrap();
        t.turn(true).await.unwrap();
        until("failed", || t.live().state == TunnelState::Failed).await;
        assert_eq!(t.door().host(), None);
        let runs = std::fs::read_to_string(dir.path().join("runs")).unwrap();
        assert_eq!(runs.lines().count(), 1, "the same token is not tried again");
    }

    #[tokio::test]
    async fn the_share_links_domain_is_not_taken() {
        let pool = pool().await;
        otto_state::SettingsRepo::new(pool.clone())
            .put(
                "share_base_url",
                &serde_json::json!("https://otto.example.com"),
            )
            .await
            .unwrap();
        let t = Tunnel::with_program(pool, Arc::new(Mem::default()), 7700, None, || {});
        let e = t.set_up("otto.example.com", Some(&token())).await;
        assert!(matches!(e, Err(Error::Conflict(_))));
        t.set_up("phone.example.com", Some(&token())).await.unwrap();
    }
}
