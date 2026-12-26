//! Two Ottos in one process, talking over real TLS on this Mac, with real
//! sandboxes, processes and git. Nothing reaches another computer.
//!
//! Only a Mac runs work, so the tests that get that far are for macOS.
#![cfg_attr(not(target_os = "macos"), allow(dead_code, unused_imports))]

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use otto_core::auth::{
    with_request_credential, with_request_peer, AuthContext, BoxFuture, RequestCredential,
};
use otto_core::domain::User;
use otto_core::peer::{PeerKind, RequestPeer};
use otto_core::secrets::SecretStore;
use otto_state::{DbPool, NewAuditEntry};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::ident::{self, Pins, Trust};
use crate::pair::pins_of;
use crate::remote::{Fail, Remote};
use crate::send::tests::repo;
use crate::store::HostRow;
use crate::store::PairingRow;
use crate::types::{ComputerState, FolderKind, Run, RunState, StartRun, SubmitJob};
use crate::{proc, Host, Listener, Load, RemoteWork, RemoteWorkCtx};

#[derive(Default)]
struct MemSecrets(Mutex<HashMap<String, String>>);

impl SecretStore for MemSecrets {
    fn put(&self, key: &str, value: &str) -> otto_core::Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn get(&self, key: &str) -> otto_core::Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn delete(&self, key: &str) -> otto_core::Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

struct FakeHost {
    name: &'static str,
    home: PathBuf,
    listener: Option<Listener>,
    asked: Mutex<Vec<String>>,
}

impl Host for FakeHost {
    fn listener(&self) -> Option<Listener> {
        self.listener.clone()
    }
    fn own_ports(&self) -> Vec<u16> {
        self.listener.iter().map(|l| l.port).collect()
    }
    fn computer_name(&self) -> String {
        self.name.into()
    }
    fn home(&self) -> PathBuf {
        self.home.clone()
    }
    fn load(&self) -> BoxFuture<'_, Load> {
        Box::pin(async {
            Load {
                cores: 8,
                load1: Some(1.0),
                ..Load::default()
            }
        })
    }
    fn tool_env(&self) -> BoxFuture<'_, BTreeMap<String, String>> {
        Box::pin(async {
            BTreeMap::from([
                ("PATH".to_string(), "/usr/bin:/bin".to_string()),
                ("OTTO_API_TOKEN".to_string(), "must-not-pass".to_string()),
            ])
        })
    }
    fn changed(&self) {}
    fn asked(&self, client: &str) -> BoxFuture<'_, ()> {
        self.asked.lock().unwrap().push(client.into());
        Box::pin(async {})
    }
}

struct Ctx {
    rw: Arc<RemoteWork>,
    audit: Mutex<Vec<NewAuditEntry>>,
}

impl RemoteWorkCtx for Ctx {
    fn remote_work(&self) -> &Arc<RemoteWork> {
        &self.rw
    }
    fn audit(&self, entry: NewAuditEntry) -> BoxFuture<'_, ()> {
        self.audit.lock().unwrap().push(entry);
        Box::pin(async {})
    }
}

/// One Otto: its data folder, its database, its Keychain.
struct Otto {
    rw: Arc<RemoteWork>,
    ctx: Arc<Ctx>,
    pool: DbPool,
    secrets: Arc<MemSecrets>,
    host: Arc<FakeHost>,
    data: PathBuf,
    address: String,
    _dir: TempDir,
}

async fn otto(name: &'static str) -> Otto {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (data, home) = (root.join("data"), root.join("home"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let port = socket.local_addr().unwrap().port();
    let address = format!("https://127.0.0.1:{port}");
    let host = Arc::new(FakeHost {
        name,
        home,
        listener: Some(Listener {
            port,
            certificate_pem: cert.cert.pem(),
            fingerprint: ident::sha256_hex(cert.cert.der()),
            addresses: vec![address.clone()],
        }),
        asked: Mutex::default(),
    });
    let pool = otto_state::db::test_pool().await;
    let secrets: Arc<MemSecrets> = Arc::default();
    let rw = RemoteWork::new(pool.clone(), data.clone(), secrets.clone(), host.clone());
    let ctx = Arc::new(Ctx {
        rw: rw.clone(),
        audit: Mutex::default(),
    });
    let app = Router::new().nest("/api/v1", crate::public_router(ctx.clone()));
    let tls = axum_server::tls_rustls::RustlsConfig::from_der(
        vec![cert.cert.der().to_vec()],
        cert.signing_key.serialize_der(),
    )
    .await
    .unwrap();
    tokio::spawn(async move {
        axum_server::from_tcp_rustls(socket, tls)
            .unwrap()
            .serve(app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap();
    });
    Otto {
        rw,
        ctx,
        pool,
        secrets,
        host,
        data,
        address,
        _dir: dir,
    }
}

const ON: HostRow = HostRow {
    enabled: true,
    max_jobs: 2,
    cpu_limit: 1,
};

/// Turn the worker on without announcing it on the real network.
async fn turn_on(o: &Otto) {
    o.rw.store.set_host(ON).await.unwrap();
}

/// Pair `a` with `b` (reached at `address`): both codes are compared, and the
/// person at `b` says yes.
async fn pair(a: &Otto, b: &Otto, address: &str) -> String {
    let asking = a.rw.ask(address, None, None, "u1").await.unwrap();
    let view = b.rw.host_view(true).await.unwrap();
    let pending = view.pending.last().expect("a request to answer").clone();
    assert_eq!(pending.code, asking.code, "both screens show the same code");
    assert_eq!(pending.name, a.host.name);
    assert!(b.rw.store.decide_pairing(&pending.id, true).await.unwrap());
    a.rw.asker.answer(&asking.id, true).unwrap();
    for _ in 0..100 {
        if let Some(id) = a.rw.asking(&asking.id).unwrap().computer_id {
            return id;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("not paired: {:?}", a.rw.asking(&asking.id));
}

/// A repository to send, outside both data folders.
fn shop(dir: &TempDir) -> PathBuf {
    let path = dir.path().canonicalize().unwrap().join("shop");
    repo(&path);
    path
}

fn ask_for(folder: &Path, command: &str, results: &[&str]) -> StartRun {
    StartRun {
        folder: folder.to_string_lossy().into_owned(),
        command: command.into(),
        computer: None,
        results: results.iter().map(|r| r.to_string()).collect(),
        by_agent: false,
        repository: None,
    }
}

async fn wait_for(o: &Otto, id: &str, what: &str, done: impl Fn(&Run) -> bool) -> Run {
    for _ in 0..600 {
        let run = o.rw.control.run(id).await.unwrap();
        if done(&run) {
            return run;
        }
        assert!(!run.state.ended(), "ended before {what}: {run:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never {what}: {:?}", o.rw.control.run(id).await);
}

async fn finish(o: &Otto, id: &str) -> Run {
    wait_for(o, id, "the end", |r| r.state.ended()).await
}

fn output(o: &Otto, id: &str) -> String {
    let path = o.data.join("remote-work/runs").join(id).join("output");
    std::fs::read_to_string(path).unwrap_or_default()
}

async fn remote(a: &Otto, computer: &str) -> Remote {
    let row = a.rw.store.computer(computer).await.unwrap().unwrap();
    a.rw.control.remote(&row).await.unwrap()
}

fn job(id: &str) -> SubmitJob {
    SubmitJob {
        id: id.into(),
        repo: "a".repeat(64),
        repo_name: "shop".into(),
        subdir: String::new(),
        commit: "b".repeat(40),
        command: "true".into(),
        results: vec![],
    }
}

/// A cable between two computers that can be pulled, or made very slow in the
/// direction of the one who asks.
struct Cable {
    address: String,
    on: watch::Sender<bool>,
    slow: watch::Sender<bool>,
}

async fn cable(to: &Otto) -> Cable {
    let target = to.address.trim_start_matches("https://").to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("https://{}", listener.local_addr().unwrap());
    let (on, rx) = watch::channel(true);
    let (slow, slowly) = watch::channel(false);
    tokio::spawn(async move {
        while let Ok((mut from, _)) = listener.accept().await {
            let _ = from.set_nodelay(true);
            let (target, mut rx, slowly) = (target.clone(), rx.clone(), slowly.clone());
            tokio::spawn(async move {
                if !*rx.borrow() {
                    return;
                }
                let mut to = TcpStream::connect(target).await.unwrap();
                let (mut read, mut write) = from.split();
                let (mut answer, mut ask) = to.split();
                let back = async {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut piece = vec![0; 16 * 1024];
                    while let Ok(n @ 1..) = answer.read(&mut piece).await {
                        if *slowly.borrow() {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        if write.write_all(&piece[..n]).await.is_err() {
                            break;
                        }
                    }
                };
                tokio::select! {
                    _ = async { tokio::join!(tokio::io::copy(&mut read, &mut ask), back) } => {}
                    _ = rx.wait_for(|on| !on) => {}
                }
            });
        }
    });
    Cable { address, on, slow }
}

// ---- pairing and refusals --------------------------------------------------------

#[tokio::test]
async fn a_mac_that_did_not_opt_in_answers_no_one() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    let err = a.rw.ask(&b.address, None, None, "u1").await.unwrap_err();
    assert!(err.to_string().contains("does not run work"), "{err}");
    assert!(b.host.asked.lock().unwrap().is_empty());
    assert!(
        !b.rw.host_view(true).await.unwrap().enabled,
        "off is the default"
    );
}

#[tokio::test]
async fn pairing_needs_the_person_there_and_keeps_the_token_in_the_keychain() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let asking = a.rw.ask(&b.address, None, None, "u1").await.unwrap();
    assert_eq!(*b.host.asked.lock().unwrap(), ["Laptop"]);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(a.rw.asking(&asking.id).unwrap().status, "waiting");
    assert!(b.rw.store.clients().await.unwrap().is_empty());

    let id = b.rw.store.open_pairings().await.unwrap()[0].id.clone();
    assert!(b.rw.store.decide_pairing(&id, false).await.unwrap());
    assert!(
        !b.rw.store.decide_pairing(&id, true).await.unwrap(),
        "no stays no"
    );
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(a.rw.asking(&asking.id).unwrap().status, "denied");
    assert!(a.secrets.0.lock().unwrap().is_empty());

    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
    let computer = pair(&a, &b, &b.address).await;
    let token = a.secrets.0.lock().unwrap().values().next().unwrap().clone();
    assert!(token.starts_with(ident::TOKEN_PREFIX));
    // The worker keeps the hash only.
    let (hash,): (String,) = sqlx::query_as("SELECT token_hash FROM remote_work_clients")
        .fetch_one(&b.pool)
        .await
        .unwrap();
    assert_eq!(hash, ident::sha256_hex(token.as_bytes()));
    assert!(!format!("{:?}", a.rw.asking(&asking.id)).contains(&token));
    #[cfg(target_os = "macos")]
    assert_eq!(
        remote(&a, &computer).await.status().await.unwrap().name,
        "Studio"
    );
}

/// Whoever answers at an address can say yes to itself. Only the person here,
/// who compared the codes, makes it a computer files are sent to.
#[tokio::test]
async fn a_mac_that_approves_itself_is_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let ask = || async {
        let asking = a.rw.ask(&b.address, None, None, "u1").await.unwrap();
        let id = b.rw.store.open_pairings().await.unwrap()[0].id.clone();
        assert!(b.rw.store.decide_pairing(&id, true).await.unwrap());
        for _ in 0..100 {
            let now = a.rw.asking(&asking.id).unwrap();
            if now.status == "allowed" {
                return now;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("never allowed: {:?}", a.rw.asking(&asking.id));
    };
    let asking = ask().await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(a.rw.asking(&asking.id).unwrap().status, "allowed");
    assert!(!asking.confirmed && asking.computer_id.is_none());
    assert!(a.rw.store.computers().await.unwrap().is_empty());
    assert!(a.secrets.0.lock().unwrap().is_empty());
    let err =
        a.rw.control
            .start("u1", ask_for(&folder, "ls", &[]))
            .await
            .unwrap_err();
    assert!(err.to_string().contains("no other Mac is paired"), "{err}");

    // "They differ": nothing is kept here, and the other side learns it.
    let no = a.rw.asker.answer(&asking.id, false).unwrap();
    assert_eq!(no.status, "denied");
    assert!(a.rw.asker.answer(&asking.id, true).is_err(), "no stays no");
    for _ in 0..50 {
        if b.rw.store.clients().await.unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(b.rw.store.clients().await.unwrap().is_empty());
    assert_eq!(a.rw.asking(&asking.id).unwrap().status, "denied");
    assert!(a.rw.store.computers().await.unwrap().is_empty());
    assert!(a.secrets.0.lock().unwrap().is_empty());

    // "They differ" while the other side's yes is on its way: the no stays,
    // and the right this Mac was given there goes back at once.
    let slow = cable(&b).await;
    let asking = a.rw.ask(&slow.address, None, None, "u1").await.unwrap();
    slow.slow.send_replace(true);
    let id = b.rw.store.open_pairings().await.unwrap()[0].id.clone();
    assert!(b.rw.store.decide_pairing(&id, true).await.unwrap());
    for _ in 0..3000 {
        if !b.rw.store.clients().await.unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(!b.rw.store.clients().await.unwrap().is_empty());
    assert_eq!(a.rw.asking(&asking.id).unwrap().status, "waiting");
    a.rw.asker.answer(&asking.id, false).unwrap();
    assert!(!a.rw.asker.allowed(&asking.id), "no stays no");
    for _ in 0..50 {
        assert_eq!(a.rw.asking(&asking.id).unwrap().status, "denied");
        if b.rw.store.clients().await.unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(b.rw.store.clients().await.unwrap().is_empty());
    assert!(a.secrets.0.lock().unwrap().is_empty());

    // The same with a yes: now it is one.
    let asking = ask().await;
    assert!(a.rw.asker.answer(&asking.id, true).unwrap().confirmed);
    for _ in 0..50 {
        if a.rw.asking(&asking.id).unwrap().status == "approved" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(a.rw.store.computers().await.unwrap().len(), 1);
    assert!(a.rw.asker.answer(&asking.id, false).is_err(), "too late");
}

#[tokio::test]
async fn half_done_requests_keep_no_one_out_and_one_address_asks_twice() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let row = |status: &str, ip: &str| PairingRow {
        id: otto_core::new_id(),
        client_name: "x".into(),
        peer_ip: ip.into(),
        status: status.into(),
        expires_at: crate::store::after(chrono::Duration::minutes(5)),
        ..PairingRow::default()
    };
    for n in 0..20 {
        let one = row("started", &format!("192.0.2.{n}"));
        b.rw.store.add_pairing(&one).await.unwrap();
    }
    a.rw.ask(&b.address, None, None, "u1").await.unwrap();
    a.rw.ask(&b.address, None, None, "u1").await.unwrap();
    let err = a.rw.ask(&b.address, None, None, "u1").await.unwrap_err();
    assert!(err.to_string().contains("wait for an answer"), "{err}");
    assert_eq!(b.rw.host_view(true).await.unwrap().pending.len(), 2);
    // A first step without a second one ends after 30 seconds.
    let started: Vec<_> = b.rw.store.open_pairings().await.unwrap();
    let soon = crate::store::after(chrono::Duration::seconds(31));
    assert!(started
        .iter()
        .filter(|p| p.status == "started" && p.peer_ip == "127.0.0.1")
        .all(|p| p.expires_at < soon));
}

#[tokio::test]
async fn an_endless_answer_is_cut_off() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", socket.local_addr().unwrap());
    let app = Router::new().fallback(|| async {
        let piece = axum::body::Bytes::from(vec![b' '; 64 * 1024]);
        axum::body::Body::from_stream(futures_util::stream::repeat_with(move || {
            Ok::<_, std::io::Error>(piece.clone())
        }))
    });
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let got = crate::remote::json::<serde_json::Value>(reqwest::Client::new().get(url)).await;
    assert!(
        matches!(&got, Err(Fail::Broken(why)) if why.contains("too long")),
        "{got:?}"
    );
}

#[tokio::test]
async fn a_wrong_fingerprint_stops_before_anything_is_sent() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let err =
        a.rw.ask(&b.address, Some(&"00".repeat(32)), None, "u1")
            .await
            .unwrap_err();
    assert!(
        err.to_string().contains("does not have that fingerprint"),
        "{err}"
    );
    assert!(b.rw.store.open_pairings().await.unwrap().is_empty());
    let right = b.host.listener().unwrap().fingerprint;
    a.rw.ask(&b.address, Some(&right), None, "u1")
        .await
        .unwrap();
}

#[tokio::test]
async fn a_pairing_opens_only_with_its_own_nonce_and_secret() {
    let b = otto("Studio").await;
    turn_on(&b).await;
    let (http, _) = ident::client(Trust::Learn(None)).unwrap();
    let call = |step: &str, body: serde_json::Value| {
        let url = format!("{}/api/v1/remote-work/worker/pair/{step}", b.address);
        let req = http.post(url).json(&body);
        async move { req.send().await.unwrap() }
    };
    let nonce = ident::random_hex();
    let start = serde_json::json!({
        "name": "Laptop\u{202e}\n", "commitment": ident::sha256_hex(nonce.as_bytes())
    });
    let started: serde_json::Value = call("start", start).await.json().await.unwrap();
    let id = started["pairing_id"].as_str().unwrap().to_string();
    // Another nonce than the one promised: no code, no request to approve.
    let other = serde_json::json!({"pairing_id": id, "nonce": ident::random_hex()});
    assert_eq!(call("reveal", other).await.status(), 404);
    assert!(b.rw.host_view(true).await.unwrap().pending.is_empty());
    let right = serde_json::json!({"pairing_id": id, "nonce": nonce});
    let shown: serde_json::Value = call("reveal", right.clone()).await.json().await.unwrap();
    assert!(shown.get("code").is_none(), "the code is never sent");
    assert_eq!(call("reveal", right).await.status(), 404, "once");
    let pending = b.rw.host_view(true).await.unwrap().pending;
    assert_eq!(pending[0].name, "Laptop");

    assert!(b.rw.store.decide_pairing(&id, true).await.unwrap());
    let guess = serde_json::json!({"pairing_id": id, "poll_secret": ident::random_hex()});
    assert_eq!(call("poll", guess).await.status(), 404);
    let secret = shown["poll_secret"].as_str().unwrap();
    let mine = serde_json::json!({"pairing_id": id, "poll_secret": secret});
    let got: serde_json::Value = call("poll", mine.clone()).await.json().await.unwrap();
    assert!(got["token"].is_string());
    assert_eq!(
        call("poll", mine).await.status(),
        404,
        "the token is given once"
    );
    assert_eq!(b.rw.store.clients().await.unwrap().len(), 1);
}

#[tokio::test]
async fn only_a_worker_token_opens_the_worker() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let computer = pair(&a, &b, &b.address).await;
    let row = a.rw.store.computer(&computer).await.unwrap().unwrap();
    for token in [
        String::new(),
        "otto_api_0123456789".into(),
        format!(
            "{}{}",
            otto_rbac::devices::DEVICE_TOKEN_PREFIX,
            "a".repeat(40)
        ),
        ident::new_token(),
    ] {
        let r = Remote::new(&row.address, pins_of(&row), token.clone()).unwrap();
        assert!(
            matches!(r.status().await, Err(Fail::Said(401, _))),
            "{token}"
        );
        assert!(r.submit(&job("01J8ZC3M9QK7RT5V2XBNWE4HDA")).await.is_err());
    }
    // Off again: the right token is of no use either.
    let good = remote(&a, &computer).await;
    b.rw.store
        .set_host(HostRow {
            enabled: false,
            ..ON
        })
        .await
        .unwrap();
    assert!(matches!(good.status().await, Err(Fail::Said(403, _))));
    assert!(matches!(
        good.head(&"a".repeat(64)).await,
        Err(Fail::Said(403, _))
    ));
    assert!(matches!(
        good.submit(&job("01J8ZC3M9QK7RT5V2XBNWE4HDA")).await,
        Err(Fail::Said(403, _))
    ));
}

#[tokio::test]
async fn guessing_tokens_is_slowed_down() {
    let b = otto("Studio").await;
    turn_on(&b).await;
    let pins = Pins::of_pem(&b.host.listener().unwrap().certificate_pem).unwrap();
    let r = Remote::new(&b.address, pins, ident::new_token()).unwrap();
    let mut last = None;
    for _ in 0..40 {
        last = r.status().await.err();
    }
    assert!(matches!(last, Some(Fail::Said(409, _))), "{last:?}");
}

#[tokio::test]
async fn another_computer_at_the_address_gets_nothing() {
    let (a, b, c) = (
        otto("Laptop").await,
        otto("Studio").await,
        otto("Studio").await,
    );
    turn_on(&b).await;
    turn_on(&c).await;
    let computer = pair(&a, &b, &b.address).await;
    a.rw.store
        .set_computer(&computer, "Studio", &c.address)
        .await
        .unwrap();
    let listed = a.rw.control.computers().await.unwrap();
    assert_eq!(listed[0].state, ComputerState::IdentityChanged);
    assert!(listed[0]
        .detail
        .as_ref()
        .unwrap()
        .contains("Nothing was sent"));
    assert!(!listed[0].least_busy);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn hostile_names_are_refused_by_the_worker() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let computer = pair(&a, &b, &b.address).await;
    let r = remote(&a, &computer).await;
    let good = job("01J8ZC3M9QK7RT5V2XBNWE4HDA");
    for bad in [
        SubmitJob {
            id: "../../x".into(),
            ..good.clone()
        },
        SubmitJob {
            repo: "../..".into(),
            ..good.clone()
        },
        SubmitJob {
            commit: "--exec=x".into(),
            ..good.clone()
        },
        SubmitJob {
            subdir: "../..".into(),
            ..good.clone()
        },
        SubmitJob {
            subdir: "/etc".into(),
            ..good.clone()
        },
        SubmitJob {
            results: vec!["../../otto.db".into()],
            ..good.clone()
        },
        SubmitJob {
            command: " ".into(),
            ..good.clone()
        },
    ] {
        let said = r.submit(&bad).await;
        assert!(matches!(said, Err(Fail::Said(400, _))), "{bad:?}: {said:?}");
    }
    // Well formed, and its files were never sent.
    assert!(matches!(r.submit(&good).await, Err(Fail::Said(404, _))));
    assert!(b.rw.store.open_jobs().await.unwrap().is_empty());
}

// ---- running ------------------------------------------------------------------------

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_run_sends_the_files_streams_output_and_brings_results_back() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;

    let script = "ls -A; cat 'new file.txt'; echo to-stderr >&2; mkdir -p target dist; \
                  echo built >> target/cache; wc -l < target/cache; echo js > dist/app.js; \
                  echo \"token:$OTTO_API_TOKEN jobs:$CARGO_BUILD_JOBS\"; exit 3";
    let run =
        a.rw.control
            .start(
                "u1",
                ask_for(&folder, script, &["dist/*.js", "missing.txt"]),
            )
            .await
            .unwrap();
    let run = finish(&a, &run.id).await;
    let out = output(&a, &run.id);
    assert_eq!(run.output_bytes, out.len() as u64);
    assert_eq!(run.state, RunState::Done, "{run:?}\n{out}");
    assert_eq!(run.exit_code, Some(3), "the command's own code, not Otto's");
    assert_eq!(run.computer_name, "Studio");
    assert!(
        out.contains("not added yet") && out.contains("to-stderr"),
        "{out}"
    );
    assert!(out.contains("token: jobs:1"), "{out}");
    for home in [".env", "prod.env", "private.txt", "run.log", "certs"] {
        assert!(
            !out.lines().any(|l| l == home),
            "{home} must stay at home:\n{out}"
        );
    }
    assert_eq!(run.files.len(), 1);
    assert_eq!(run.files[0].path, "dist/app.js");
    let (path, _) = a.rw.control.result(&run.id, 0).await.unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "js\n");
    assert!(
        !folder.join("dist").exists(),
        "the repository here is not written"
    );

    // The second run: only the change travels, and the build folder is there.
    std::fs::write(folder.join("src/main.sh"), "echo changed\n").unwrap();
    std::fs::remove_file(folder.join("new file.txt")).unwrap();
    let again = "wc -l < target/cache; sh src/main.sh; ls -A; echo x >> target/cache";
    let second =
        a.rw.control
            .start("u1", ask_for(&folder, again, &["dist/*.js"]))
            .await
            .unwrap();
    let second = finish(&a, &second.id).await;
    let out = output(&a, &second.id);
    assert_eq!(second.exit_code, Some(0), "{out}");
    assert!(
        out.trim_start().starts_with('1') && out.contains("changed"),
        "{out}"
    );
    assert!(
        !out.contains("new file.txt"),
        "a deleted file is deleted there: {out}"
    );
    assert!(
        second.files.is_empty(),
        "a file of the first run is no result of this one"
    );

    // All that remote work keeps is shown, on both sides, and goes.
    let disk = b.rw.disk().await.unwrap();
    let mut kinds: Vec<_> = disk
        .iter()
        .map(|f| {
            (
                format!("{:?}", f.kind),
                f.repo_name.as_str(),
                &*f.client_name,
            )
        })
        .collect();
    kinds.sort();
    assert_eq!(
        kinds,
        [
            ("Repository".to_string(), "shop", "Laptop"),
            ("Runs".to_string(), "", "Laptop")
        ]
    );
    assert!(disk.iter().all(|f| f.bytes > 0 && !f.in_use), "{disk:?}");
    let sent = a.rw.disk().await.unwrap();
    assert_eq!((sent.len(), sent[0].kind), (1, FolderKind::Snapshot));
    assert!(sent[0].repo_name == "shop" && sent[0].bytes > 0);
    let left =
        |o: &Otto, dir: &str| crate::worker::sub_folders(&o.data.join("remote-work").join(dir));
    assert!(!left(&b, "worker/jobs").is_empty());
    let runs = (FolderKind::Runs, disk[0].client_id.clone(), String::new());
    b.rw.clean(Some(runs)).await.unwrap();
    assert!(left(&b, "worker/jobs").is_empty());
    let row = b.rw.store.job(&second.id).await.unwrap().unwrap();
    assert_eq!(row.output_bytes, 0);
    assert!(row.error.unwrap().contains("was deleted on Studio"));
    b.rw.clean(None).await.unwrap();
    assert!(b.rw.disk().await.unwrap().is_empty());
    let one = (
        FolderKind::Snapshot,
        String::new(),
        sent[0].repo_key.clone(),
    );
    a.rw.clean(Some(one)).await.unwrap();
    assert!(a.rw.disk().await.unwrap().is_empty());
    assert!(
        folder.join("src/main.sh").exists(),
        "only copies are deleted"
    );
    // After a clean everything is sent again.
    let third =
        a.rw.control
            .start("u1", ask_for(&folder, "ls target", &[]))
            .await
            .unwrap();
    let third = finish(&a, &third.id).await;
    assert_ne!(third.exit_code, Some(0), "nothing was kept");
}

/// Run `command` for the files in `folder` and give its exit code and output.
#[cfg(target_os = "macos")]
async fn ran(a: &Otto, folder: &Path, command: &str, results: &[&str]) -> (Option<i64>, String) {
    let ask = ask_for(folder, command, results);
    let run = a.rw.control.start("u1", ask).await.unwrap();
    let run = finish(a, &run.id).await;
    let out = output(a, &run.id);
    assert_eq!(run.state, RunState::Done, "{run:?}\n{out}");
    (run.exit_code, out)
}

/// Versions and build scripts ask git, and it has to say "clean".
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_command_finds_a_clean_repository_with_one_commit() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    // Files git would write differently here than they were sent.
    std::fs::write(
        folder.join(".gitattributes"),
        "*.txt text eol=crlf\n*.id ident\n",
    )
    .unwrap();
    std::fs::write(folder.join("notes.txt"), "one\r\ntwo\r\n").unwrap();
    std::fs::write(folder.join("lf.txt"), "one\ntwo\n").unwrap();
    std::fs::write(folder.join("a.id"), "$Id$\n").unwrap();
    std::fs::write(folder.join("cafe\u{301} \u{1f680}.md"), "n\n").unwrap();
    std::os::unix::fs::symlink("notes.txt", folder.join("link")).unwrap();
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;

    // `touch`: git has to read the files again, not go by their times.
    let ask = "set -e; touch notes.txt lf.txt a.id; git status --porcelain; \
               git rev-parse --is-inside-work-tree; git rev-list --count HEAD; \
               test \"$(git describe --always --dirty)\" = \"$(git rev-parse --short HEAD)\"; \
               git show HEAD:src/main.sh; git diff --exit-code; git fsck --no-dangling; \
               cd src; git rev-parse --show-prefix; echo id:$(git rev-parse HEAD)";
    let (code, first) = ran(&a, &folder, ask, &[]).await;
    assert_eq!(code, Some(0), "{first}");
    let lines: Vec<&str> = first.lines().filter(|l| !l.contains("xcrun_db")).collect();
    assert_eq!(lines[..4], ["true", "1", "echo hello", "src/"], "{first}");
    let id = |out: &str| {
        out.lines()
            .find(|l| l.starts_with("id:"))
            .unwrap()
            .to_string()
    };
    assert_eq!(id(&first).len(), 43);

    // A change shows, a commit works, and the next run knows nothing of either.
    let work = "set -e; echo more >> notes.txt; git status --porcelain; git diff --stat; \
                git checkout -b mine; git -c user.name=t -c user.email=t@t commit -qam two; \
                git rev-list --count HEAD; git tag v9";
    let (code, out) = ran(&a, &folder, work, &[]).await;
    assert!(code == Some(0) && out.contains(" M notes.txt"), "{out}");
    let (code, again) = ran(&a, &folder, &format!("{ask}; git tag"), &[]).await;
    assert_eq!(code, Some(0), "{again}");
    assert_eq!(id(&again), id(&first), "the same files are the same commit");
    assert!(!again.contains("v9"), "{again}");
    std::fs::write(folder.join("src/main.sh"), "echo changed\n").unwrap();
    let (code, changed) = ran(&a, &folder, ask, &[]).await;
    assert_eq!(code, Some(0), "{changed}");
    assert!(changed.contains("echo changed") && id(&changed) != id(&first));
    // Space both share is counted once.
    let disk = b.rw.disk().await.unwrap();
    let place = b.rw.worker.places().all().remove(0);
    let one = disk
        .iter()
        .find(|f| f.kind == FolderKind::Repository)
        .unwrap();
    assert!(one.bytes < crate::confine::dir_bytes(&place.base));
}

/// Whatever a command leaves as `.git`, Otto's own git neither reads nor runs
/// any of it, and the next command gets a good one.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn what_a_command_leaves_in_git_counts_for_no_one() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;
    let check =
        "test -z \"$(git status --porcelain --ignored=no)\" && git rev-list --count HEAD && \
                 cat src/main.sh notes.txt && ! test -e planted && ! test -e .git/hooks";
    let (code, out) = ran(&a, &folder, check, &[]).await;
    assert_eq!(code, Some(0), "{out}");
    let place = b.rw.worker.places().all().remove(0);
    let private = |f: &str| std::fs::read_to_string(place.base.join("g").join(f)).unwrap();
    let (config, attributes) = (private("config"), private("info/attributes"));
    // A place outside that every program could write to, so that it shows if
    // one of these ran without a sandbox.
    let proof = b.data.join("ran");
    let home = b.host.home.join("kept");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("config"), "PRIVATE").unwrap();
    let evil = format!("touch '{}'; touch planted", proof.display());
    let left = [
        format!(
            "mkdir -p .git/hooks; for h in post-checkout post-index-change reference-transaction \
             pre-auto-gc; do printf '#!/bin/sh\\n%s\\n' \"{evil}\" > .git/hooks/$h; \
             chmod +x .git/hooks/$h; done; \
             git config core.fsmonitor \"{evil}\"; git config filter.x.smudge \"{evil}\"; \
             git config filter.x.clean \"{evil}\"; git config core.worktree /; \
             echo '* filter=x' > .git/info/attributes; echo '* filter=x' > .gitattributes; \
             echo /nowhere > .git/objects/info/alternates"
        ),
        "rm -rf .git/objects; for f in $(ls .git); do echo broken > .git/$f; done".into(),
        "find .git -type f -exec sh -c 'chmod u+w \"$1\"; : > \"$1\"' _ {} \\;".into(),
        "rm -rf .git".into(),
        "rm -rf .git; echo 'gitdir: /etc' > .git; chflags uchg .git".into(),
        format!("rm -rf .git; ln -s '{}' .git", home.display()),
        "chmod -R a-w .git; chflags -R uchg .git".into(),
        "chmod 0 .git".into(),
        // The files too: git here must be able to write them again.
        "echo x > src/main.sh; chmod -R a-w src; chflags uchg src src/main.sh".into(),
    ];
    for (i, leave) in left.iter().enumerate() {
        ran(&a, &folder, &format!("{leave}; true"), &[]).await;
        // Something to write for Otto's git, so that it has work to do.
        std::fs::write(folder.join("notes.txt"), format!("change {i}\n")).unwrap();
        let (code, out) = ran(&a, &folder, check, &[]).await;
        assert_eq!(code, Some(0), "after {leave}:\n{out}");
        let want = format!("echo hello\nchange {i}\n");
        assert!(out.contains(&want), "after {leave}:\n{out}");
        assert!(!proof.exists(), "ran outside: {leave}");
        assert_eq!(private("config"), config);
        assert_eq!(private("info/attributes"), attributes);
    }
    assert_eq!(
        std::fs::read_to_string(home.join("config")).unwrap(),
        "PRIVATE"
    );
    assert_eq!(entries(&home), 1);
}

/// Go puts the commit into every program it builds, and fails when git does.
/// By hand: `cargo test -p otto-remote-work -- --ignored`.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "uses the Go of this Mac"]
async fn go_builds_with_the_commit_in_it() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    std::fs::write(folder.join("go.mod"), "module shop\n\ngo 1.21\n").unwrap();
    std::fs::write(folder.join("main.go"), "package main\n\nfunc main() {}\n").unwrap();
    std::fs::write(folder.join(".gitignore"), "bin/\n").unwrap();
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;
    let build = "export PATH=/opt/homebrew/bin:/usr/local/bin:/usr/local/go/bin:$PATH; \
                 go build -buildvcs=true -o bin/shop . && go version -m bin/shop; \
                 echo id:$(git rev-parse HEAD)";
    for _ in 0..2 {
        let (code, out) = ran(&a, &folder, build, &[]).await;
        println!("{out}");
        assert_eq!(code, Some(0), "{out}");
        let id = out.lines().find_map(|l| l.strip_prefix("id:")).unwrap();
        assert!(out.contains(&format!("vcs.revision={id}")), "{out}");
        assert!(out.contains("vcs.modified=false"), "{out}");
    }
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_pulled_cable_never_makes_a_command_run_twice() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let cable = cable(&b).await;
    pair(&a, &b, &cable.address).await;
    let script = "echo ran >> count; echo started; sleep 3; echo ended; wc -l < count";
    let run =
        a.rw.control
            .start("u1", ask_for(&folder, script, &[]))
            .await
            .unwrap();
    wait_for(&a, &run.id, "output", |r| r.output_bytes > 0).await;
    cable.on.send_replace(false);
    let lost = wait_for(&a, &run.id, "reconnecting", |r| {
        r.reconnecting_since.is_some()
    })
    .await;
    assert_eq!(
        lost.state,
        RunState::Running,
        "still running as far as Otto knows"
    );
    // It ends while no one listens.
    tokio::time::sleep(Duration::from_secs(4)).await;
    cable.on.send_replace(true);
    let run = finish(&a, &run.id).await;
    assert_eq!((run.state, run.exit_code), (RunState::Done, Some(0)));
    assert!(run.reconnecting_since.is_none());
    let out = output(&a, &run.id);
    let lines: Vec<&str> = out.lines().map(str::trim).collect();
    assert_eq!(
        lines,
        ["started", "ended", "1"],
        "nothing lost, nothing twice"
    );
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cancel_ends_everything_the_command_started() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;
    let script = "perl -MPOSIX -e 'if (!fork) { POSIX::setsid(); exec \"sleep\", \"600\" }'; \
                  echo up; sleep 600";
    let run =
        a.rw.control
            .start("u1", ask_for(&folder, script, &[]))
            .await
            .unwrap();
    wait_for(&a, &run.id, "output", |r| r.output_bytes > 0).await;
    let mark = proc::mark(&run.id);
    assert!(proc::running(&mark).await.len() >= 3);
    let asked = a.rw.control.cancel(&run.id, false).await.unwrap();
    assert!(asked.cancelling);
    let run = finish(&a, &run.id).await;
    assert_eq!((run.state, run.exit_code), (RunState::Cancelled, None));
    assert!(proc::running(&mark).await.is_empty());
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn one_computer_never_sees_the_work_of_another() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, c, b) = (
        otto("Laptop").await,
        otto("Other").await,
        otto("Studio").await,
    );
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;
    let computer = pair(&c, &b, &b.address).await;
    let run =
        a.rw.control
            .start("u1", ask_for(&folder, "echo private; sleep 600", &[]))
            .await
            .unwrap();
    wait_for(&a, &run.id, "output", |r| r.output_bytes > 0).await;
    let row = b.rw.store.job(&run.id).await.unwrap().unwrap();
    let other = remote(&c, &computer).await;
    let gone = |f: Fail| matches!(f, Fail::Said(404, _));
    assert!(gone(other.output(&run.id, 0, "").await.unwrap_err()));
    assert!(gone(other.cancel(&run.id).await.unwrap_err()));
    let to = dir.path().join("stolen");
    assert!(gone(other.result(&run.id, 0, 1000, &to).await.unwrap_err()));
    assert_eq!(other.head(&row.repo_key).await.unwrap(), None);
    // Nor can it take over the id.
    let copy = SubmitJob {
        id: run.id.clone(),
        repo: row.repo_key.clone(),
        repo_name: row.repo_name.clone(),
        subdir: row.subdir.clone(),
        commit: row.commit_id.clone(),
        command: row.command.clone(),
        results: vec![],
    };
    assert!(matches!(other.submit(&copy).await, Err(Fail::Said(409, _))));
    assert_eq!(
        a.rw.control.run(&run.id).await.unwrap().state,
        RunState::Running
    );

    // The owner sending the same again gets the same job; other words, a no.
    let mine = remote(&a, &a.rw.store.computers().await.unwrap()[0].id).await;
    assert_eq!(mine.submit(&copy).await.unwrap().state, RunState::Running);
    let changed = SubmitJob {
        command: "echo two".into(),
        ..copy
    };
    assert!(matches!(
        mine.submit(&changed).await,
        Err(Fail::Said(409, _))
    ));
    assert_eq!(b.rw.store.open_jobs().await.unwrap().len(), 1);

    // Removed on the worker: the command ends, the token is worthless.
    let client = row.client_id.clone();
    b.rw.remove_client(&client).await.unwrap();
    let run = finish(&a, &run.id).await;
    // A question that was under way hears why it ended; the next one is refused.
    let why = run.error.as_deref().unwrap_or_default();
    match run.state {
        RunState::Cancelled => assert_eq!(why, "this computer was removed there"),
        RunState::Lost => assert!(why.contains("refuses this Mac"), "{why}"),
        _ => panic!("{run:?}"),
    }
    assert_eq!(run.exit_code, None);
    assert!(matches!(mine.status().await, Err(Fail::Said(401, _))));
    let mark = proc::mark(&row.id);
    let places = b.rw.worker.places();
    assert!(places.all().iter().any(|p| p.client == client));
    let job_dir = b.data.join("remote-work/worker/jobs").join(&row.id);
    for _ in 0..200 {
        let gone = places.all().iter().all(|p| p.client != client);
        if proc::running(&mark).await.is_empty() && gone && !job_dir.exists() {
            assert_eq!(
                entries(places.root()),
                places.all().len(),
                "nothing is left"
            );
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("a removed computer's command or folder is still there");
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn commands_of_one_folder_wait_for_each_other_and_off_ends_them() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;
    let start = |c: &'static str| a.rw.control.start("u1", ask_for(&folder, c, &[]));
    let one = start("echo one; sleep 600").await.unwrap();
    wait_for(&a, &one.id, "output", |r| r.output_bytes > 0).await;
    let two = start("echo two; sleep 600").await.unwrap();
    wait_for(&a, &two.id, "queued there", |r| r.state == RunState::Queued).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(a.rw.control.run(&two.id).await.unwrap().output_bytes, 0);
    let status = a.rw.control.computers().await.unwrap()[0]
        .status
        .clone()
        .unwrap();
    assert_eq!((status.running, status.queued), (1, 1));

    // Through the store and the worker: `set_host` would announce for real.
    b.rw.store
        .set_host(HostRow {
            enabled: false,
            ..ON
        })
        .await
        .unwrap();
    b.rw.worker
        .stop_all(None, "Studio stopped running work")
        .await
        .unwrap();
    for id in [&one.id, &two.id] {
        let run = finish(&a, id).await;
        assert_eq!(run.state, RunState::Cancelled);
        assert_eq!(run.error.as_deref(), Some("Studio stopped running work"));
        assert!(proc::running(&proc::mark(id)).await.is_empty());
    }
    // Sentences, without the words an API answer has in front.
    let detail = || async { a.rw.control.computers().await.unwrap()[0].detail.clone() };
    assert_eq!(
        detail().await.unwrap(),
        "Studio refuses this Mac: this Mac does not run work for other computers"
    );
    let three = finish(&a, &start("echo three").await.unwrap().id).await;
    assert_eq!(three.error, detail().await);
    let client = b.rw.store.clients().await.unwrap().remove(0);
    b.rw.remove_client(&client.id).await.unwrap();
    let gone = detail().await.unwrap();
    assert!(
        gone.contains("permission given there was taken back"),
        "{gone}"
    );
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_restart_of_the_sender_follows_and_does_not_send_again() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;
    let script = "echo ran >> count; echo up; sleep 2; wc -l < count";
    let run =
        a.rw.control
            .start("u1", ask_for(&folder, script, &[]))
            .await
            .unwrap();
    wait_for(&a, &run.id, "output", |r| r.output_bytes > 0).await;
    // What the disk of a stopped Otto says: one handed over, one not yet.
    let row = a.rw.store.run(&run.id).await.unwrap().unwrap();
    assert!(row.submitted);
    finish(&a, &run.id).await;
    tokio::time::sleep(Duration::from_millis(200)).await; // its driver lets go
    a.rw.store.save_run(&row).await.unwrap();
    let mut early = row.clone();
    early.id = otto_core::new_id();
    early.submitted = false;
    early.state = "sending".into();
    a.rw.store.add_run(&early).await.unwrap();
    std::fs::remove_file(a.data.join("remote-work/runs").join(&run.id).join("output")).unwrap();
    // It was ended while it sent.
    let half = a.data.join("remote-work/runs").join(&early.id).join("pack");
    std::fs::create_dir_all(half.parent().unwrap()).unwrap();
    std::fs::write(&half, "half").unwrap();

    a.rw.control.resume().await.unwrap();
    assert!(!half.exists(), "nothing as large as the project stays");
    let run = finish(&a, &run.id).await;
    assert_eq!(run.exit_code, Some(0));
    assert_eq!(output(&a, &run.id).split_whitespace().last(), Some("1"));
    let early = a.rw.control.run(&early.id).await.unwrap();
    assert_eq!(early.state, RunState::Failed);
    assert!(early.error.unwrap().contains("It did not run"));
    assert!(b.rw.store.job(&early.id).await.unwrap().is_none());
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_restart_of_the_worker_finds_its_commands_again() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;
    let run =
        a.rw.control
            .start("u1", ask_for(&folder, "echo up; sleep 3; exit 5", &[]))
            .await
            .unwrap();
    wait_for(&a, &run.id, "output", |r| r.output_bytes > 0).await;
    // A second Otto on the same data, as after a restart: it did not start the
    // process, and must still learn its exit code.
    let next = RemoteWork::new(
        b.pool.clone(),
        b.data.clone(),
        b.secrets.clone(),
        b.host.clone(),
    );
    next.worker.resume().await.unwrap();
    // A command of which nothing is left: not known, and not run again.
    let mut dead = b.rw.store.job(&run.id).await.unwrap().unwrap();
    dead.id = otto_core::new_id();
    assert!(b.rw.store.add_job(&dead).await.unwrap());
    assert!(b.rw.store.claim_job(&dead.id).await.unwrap());
    let third = RemoteWork::new(
        b.pool.clone(),
        b.data.clone(),
        b.secrets.clone(),
        b.host.clone(),
    );
    third.worker.resume().await.unwrap();
    assert_eq!(finish(&a, &run.id).await.exit_code, Some(5));
    for _ in 0..100 {
        let row = b.rw.store.job(&dead.id).await.unwrap().unwrap();
        if row.state != "running" {
            assert_eq!(row.state, "lost");
            assert!(row.error.unwrap().contains("not run again"));
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("a dead command still counts as running");
}

#[allow(clippy::disallowed_methods)] // a few files of a test
fn delete(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

#[allow(clippy::disallowed_methods)] // one short listing of a test
fn entries(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |d| d.count())
}

/// A file of the person's on the worker, where a job would like to get at it.
fn private_key(o: &Otto) -> PathBuf {
    let key = o.host.home.join(".ssh/id_test");
    std::fs::write(&key, "PRIVATE").unwrap();
    key
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_folder_swapped_for_a_link_gives_and_deletes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;
    let key = private_key(&b);
    let ssh = key.parent().unwrap().display().to_string();
    let run = |command: String| {
        let (a, folder) = (&a, &folder);
        async move {
            let ask = ask_for(folder, &command, &["id_*", "link/id_*"]);
            let run = a.rw.control.start("u1", ask).await.unwrap();
            finish(a, &run.id).await
        }
    };
    let swap =
        format!("ln -s {ssh} link; cd ..; mv s t/x; rm -rf s; ln -sfh {ssh} s; ls -la; true");
    let first = run(swap).await;
    assert!(first.files.is_empty(), "{first:?}");
    let second = run("true".into()).await;
    assert!(second.files.is_empty(), "{second:?}");
    assert_eq!(std::fs::read_to_string(&key).unwrap(), "PRIVATE");

    // As if a job had managed it all the same: Otto itself does not follow.
    let row = b.rw.store.job(&second.id).await.unwrap().unwrap();
    let folders = b.rw.worker.folders(&row.client_id, &row.repo_key);
    let base = folders.unwrap().base;
    for name in ["s", "c", "t"] {
        delete(&base.join(name));
        std::os::unix::fs::symlink(&ssh, base.join(name)).unwrap();
        let next = run("true".into()).await;
        assert!(next.files.is_empty(), "{name}: {next:?}");
        // The temporary folder is a new one each time; the others are refused.
        let state = if name == "t" {
            RunState::Done
        } else {
            RunState::Failed
        };
        assert_eq!(next.state, state, "{name}: {next:?}");
        assert_eq!(std::fs::read_to_string(&key).unwrap(), "PRIVATE", "{name}");
        let _ = std::fs::remove_file(base.join(name));
    }
    // Nor when it is measured and deleted.
    delete(&base.join("s"));
    std::os::unix::fs::symlink(&ssh, base.join("s")).unwrap();
    b.rw.disk().await.unwrap();
    b.rw.clean(None).await.unwrap();
    assert!(!base.exists());
    assert_eq!(std::fs::read_to_string(&key).unwrap(), "PRIVATE");
    let last = run("ls src/main.sh".into()).await;
    assert_eq!(last.exit_code, Some(0), "it works again: {last:?}");
}

/// Between a request and what it causes, the right to it can go.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn nothing_starts_once_the_right_is_gone() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;
    let client = b.rw.store.clients().await.unwrap()[0].id.clone();
    let row = || crate::store::JobRow {
        id: otto_core::new_id(),
        client_id: client.clone(),
        repo_key: "a".repeat(64),
        repo_name: "shop".into(),
        subdir: String::new(),
        commit_id: "b".repeat(40),
        command: "true".into(),
        results_json: "[]".into(),
        ..crate::store::JobRow::default()
    };
    let store = &b.rw.store;
    let off = HostRow {
        enabled: false,
        ..ON
    };
    let waits = row();
    assert!(store.add_job(&waits).await.unwrap());
    store.set_host(off).await.unwrap();
    assert!(!store.add_job(&row()).await.unwrap(), "off");
    assert!(!store.claim_job(&waits.id).await.unwrap(), "off");
    store.set_host(ON).await.unwrap();
    store.remove_client(&client).await.unwrap();
    assert!(!store.add_job(&row()).await.unwrap(), "removed");
    assert!(!store.claim_job(&waits.id).await.unwrap(), "removed");
    // What a crash left waiting ends at the next start.
    b.rw.worker.resume().await.unwrap();
    let left = store.job(&waits.id).await.unwrap().unwrap();
    assert_eq!(left.state, "cancelled", "{:?}", left.error);
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_transfer_is_alone_and_leaves_nothing_when_it_ends_early() {
    use axum::body::Bytes;
    use futures_util::StreamExt;
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;
    let client = b.rw.store.clients().await.unwrap()[0].id.clone();
    let (repo, commit) = ("a".repeat(64), "b".repeat(40));
    let packs = b.rw.worker.places().make(&client, &repo).unwrap().git;
    let packs = packs.join("objects/pack");
    let left = || entries(&packs);
    // The head of a pack with one object: git opens its file and waits.
    let head = Bytes::from_static(b"PACK\0\0\0\x02\0\0\0\x01");
    let start = || futures_util::stream::iter([Ok::<_, String>(head.clone())]);
    let send = |more: bool| {
        let (worker, client) = (b.rw.worker.clone(), client.clone());
        let (repo, commit, start) = (repo.clone(), commit.clone(), start());
        tokio::spawn(async move {
            if more {
                let pack = start.chain(futures_util::stream::pending());
                worker.receive(&client, &repo, &commit, pack).await
            } else {
                let cut = futures_util::stream::iter([Err("cut".to_string())]);
                worker
                    .receive(&client, &repo, &commit, start.chain(cut))
                    .await
            }
        })
    };
    let err = send(false).await.unwrap().unwrap_err();
    assert!(err.to_string().contains("the transfer broke"), "{err}");
    assert_eq!(left(), 0);

    b.rw.worker
        .low_disk
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let err = send(false).await.unwrap().unwrap_err();
    assert!(err.to_string().contains("free disk space"), "{err}");
    b.rw.worker
        .low_disk
        .store(false, std::sync::atomic::Ordering::Relaxed);

    let first = send(true);
    for _ in 0..100 {
        if left() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(left(), 1, "the first one is under way");
    let second = send(true);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(left(), 1, "the second one waits");
    // Its folder is not deleted under it.
    let one = (FolderKind::Repository, client.clone(), repo.clone());
    let err = b.rw.clean(Some(one)).await.unwrap_err();
    assert!(err.to_string().contains("a transfer uses"), "{err}");

    b.rw.remove_client(&client).await.unwrap();
    for t in [first, second] {
        let ended = tokio::time::timeout(Duration::from_secs(5), t).await;
        let err = ended.expect("ends by itself").unwrap().unwrap_err();
        assert!(err.to_string().contains("was removed"), "{err}");
    }
    for _ in 0..100 {
        if !packs.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the folder of a removed computer is still there");
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn writing_the_files_stops_when_asked_and_when_the_disk_is_full() {
    use std::sync::atomic::Ordering::Relaxed;
    let b = otto("Studio").await;
    let worker = b.rw.worker.clone();
    let dirs = worker.places().make("c1", &"a".repeat(64)).unwrap();
    let commit = crate::send::tests::wide_commit(&dirs.git).await;
    for d in [&dirs.src, &dirs.cache, &dirs.tmp] {
        crate::confine::own_folder(d).unwrap();
    }
    let job = crate::store::JobRow {
        id: otto_core::new_id(),
        client_id: "c1".into(),
        commit_id: commit,
        ..crate::store::JobRow::default()
    };
    let files = || entries(&dirs.src);
    let (stop, mut rx) = watch::channel(None);
    let ask = tokio::spawn({
        let src = dirs.src.clone();
        async move {
            while entries(&src) == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            stop.send_replace(Some(String::new()));
            stop
        }
    });
    assert!(!worker.checkout(&job, &dirs, &mut rx).await.unwrap());
    let _stop = ask.await.unwrap();
    assert!(
        files() < 100,
        "stopped half way, not after the end: {}",
        files()
    );

    let (_go, mut rx) = watch::channel(None);
    let full = tokio::spawn({
        let worker = worker.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            worker.low_disk.store(true, Relaxed);
        }
    });
    let err = worker.checkout(&job, &dirs, &mut rx).await.unwrap_err();
    assert!(err.to_string().contains("free disk space"), "{err}");
    full.await.unwrap();
    assert!(files() < 100, "stopped half way: {}", files());
    // What was left half done does not stand in the way of the next one.
    worker.low_disk.store(false, Relaxed);
    assert!(worker.checkout(&job, &dirs, &mut rx).await.unwrap());
    assert_eq!(files(), 100);
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn giving_up_leaves_the_end_open() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let cable = cable(&b).await;
    pair(&a, &b, &cable.address).await;
    let ask = ask_for(&folder, "echo up; sleep 600", &[]);
    let run = a.rw.control.start("u1", ask).await.unwrap();
    wait_for(&a, &run.id, "output", |r| r.output_bytes > 0).await;
    cable.on.send_replace(false);
    wait_for(&a, &run.id, "reconnecting", |r| {
        r.reconnecting_since.is_some()
    })
    .await;
    a.rw.control.cancel(&run.id, true).await.unwrap();
    let run = finish(&a, &run.id).await;
    // It may still run there: that is not "cancelled".
    assert_eq!(run.state, RunState::Lost, "{run:?}");
    b.rw.worker.stop_all(None, "").await.unwrap();
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_cancel_does_not_wait_for_a_large_file() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let cable = cable(&b).await;
    pair(&a, &b, &cable.address).await;
    // 200 MB at less than 1 MB a second.
    let ask = ask_for(&folder, "/usr/sbin/mkfile -n 200m big; exit 7", &["big"]);
    cable.slow.send_replace(true);
    let run = a.rw.control.start("u1", ask).await.unwrap();
    wait_for(&a, &run.id, "collecting", |r| {
        r.state == RunState::Collecting
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let asked = std::time::Instant::now();
    a.rw.control.cancel(&run.id, false).await.unwrap();
    let run = finish(&a, &run.id).await;
    assert!(
        asked.elapsed() < Duration::from_secs(5),
        "{:?}",
        asked.elapsed()
    );
    assert_eq!(run.exit_code, Some(7), "how it ended is known: {run:?}");
    assert!(run
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("you cancelled"));
    assert!(run.files.is_empty());
}

/// Making the list and the pack takes minutes for a large project.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_cancel_does_not_wait_until_the_files_are_ready() {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    // More than a pipe holds, and nothing git can make smaller.
    let noise: String = (0..4000)
        .map(|i| ident::sha256_hex(format!("{i}").as_bytes()))
        .collect();
    std::fs::write(folder.join("noise.txt"), noise).unwrap();
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;

    let busy = a.rw.control.snapshots.lock().await;
    let one = a.rw.control.start("u1", ask_for(&folder, "true", &[]));
    let one = one.await.unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await; // it waits for its turn
    a.rw.control.cancel(&one.id, false).await.unwrap();
    let one = finish(&a, &one.id).await;
    assert_eq!((one.state, one.error), (RunState::Cancelled, None));

    // A pack that never gets ready: its file is a pipe nobody empties.
    let two = a.rw.control.start("u1", ask_for(&folder, "true", &[]));
    let two = two.await.unwrap();
    let home = a.data.join("remote-work/runs").join(&two.id);
    while !home.exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let made = tokio::process::Command::new("/usr/bin/mkfifo")
        .arg(home.join("pack"))
        .status()
        .await
        .unwrap();
    assert!(made.success());
    let _reader = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(home.join("pack"))
        .unwrap();
    drop(busy);
    wait_for(&a, &two.id, "sending", |r| r.state == RunState::Sending).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    a.rw.control.cancel(&two.id, false).await.unwrap();
    let two = finish(&a, &two.id).await;
    assert_eq!((two.state, two.transfer_bytes), (RunState::Cancelled, 0));
    assert!(!home.join("pack").exists());
    assert!(b.rw.store.job(&two.id).await.unwrap().is_none());
}

#[tokio::test]
async fn a_run_sends_only_the_repository_that_was_approved() {
    let dir = tempfile::tempdir().unwrap();
    let folder = shop(&dir);
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    pair(&a, &b, &b.address).await;
    let src = folder.join("src");
    let seen = a.rw.outline(&src.to_string_lossy()).await.unwrap();
    assert_eq!(seen.root, folder.to_string_lossy());
    assert!(seen.subdir == "src" && seen.file_count > 0 && seen.total_bytes > 0);
    // The folder becomes another repository after the yes.
    repo(&src);
    let ask = StartRun {
        by_agent: true,
        repository: Some(seen.root),
        ..ask_for(&src, "ls", &[])
    };
    let run = a.rw.control.start("u1", ask).await.unwrap();
    let run = finish(&a, &run.id).await;
    assert_eq!(run.state, RunState::Failed);
    assert!(run.error.unwrap().contains("Nothing was sent"));
    assert!(!b.rw.worker.places().root().exists());
    assert!(a.rw.disk().await.unwrap().is_empty(), "not even copied");
}

// ---- who may do what in the person's own Otto ---------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum As {
    Person,
    Agent,
    Phone,
    Lan,
    NotRoot,
    Impersonating,
}

async fn call(o: &Otto, who: As, method: &str, path: &str, body: &str) -> (u16, String) {
    use tower::ServiceExt;
    let user = |id: &str, root: bool| -> User {
        serde_json::from_value(serde_json::json!({
            "id": id, "username": id, "display_name": id, "is_root": root,
            "disabled": false, "created_at": "2026-12-26T00:00:00Z",
        }))
        .unwrap()
    };
    let mut auth = AuthContext::automation(&user("u1", who != As::NotRoot), "test");
    if who == As::Impersonating {
        auth.real_user = user("admin", true);
    }
    if who == As::Phone {
        auth.device_id = Some("phone1".into());
    }
    let app = crate::protected_router(o.ctx.clone()).layer(axum::Extension(auth));
    let req = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let cred = RequestCredential {
        agent: who == As::Agent,
        root_withheld: who == As::Agent && method != "GET",
    };
    let peer = RequestPeer {
        ip: "127.0.0.1".parse().unwrap(),
        kind: match who {
            As::Lan => PeerKind::Other,
            As::Phone => PeerKind::Tailnet,
            _ => PeerKind::Local,
        },
    };
    let resp = with_request_peer(peer, with_request_credential(cred, app.oneshot(req)))
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn every_right_is_given_to_the_right_person_only() {
    use As::*;
    let o = otto("Studio").await;
    let run = r#"{"folder":"/tmp","command":"ls"}"#;
    // (method, path, body, who gets past the door)
    let table: &[(&str, &str, &str, &[As])] = &[
        ("GET", "/remote-work/host", "", &[Person, Agent, Phone, Lan]),
        (
            "GET",
            "/remote-work/computers",
            "",
            &[Person, Agent, Phone, Lan],
        ),
        ("GET", "/remote-work/runs", "", &[Person, Agent, Phone, Lan]),
        ("PUT", "/remote-work/host", r#"{"enabled":true}"#, &[Person]),
        (
            "PUT",
            "/remote-work/host",
            r#"{"max_jobs":3}"#,
            &[Person, Lan],
        ),
        (
            "POST",
            "/remote-work/host/pairings/x/approve",
            "",
            &[Person],
        ),
        ("POST", "/remote-work/host/pairings/x/deny", "", &[Person]),
        ("DELETE", "/remote-work/host/clients/x", "", &[Person, Lan]),
        ("POST", "/remote-work/host/clean", "{}", &[Person, Lan]),
        (
            "POST",
            "/remote-work/host/jobs/x/stop",
            "",
            &[Person, Phone, Lan],
        ),
        (
            "POST",
            "/remote-work/computers",
            r#"{"address":"http://x"}"#,
            &[Person, Lan],
        ),
        (
            "POST",
            "/remote-work/computers/pairings/x/confirm",
            r#"{"matches":true}"#,
            &[Person, Lan],
        ),
        ("PATCH", "/remote-work/computers/x", "{}", &[Person, Lan]),
        ("DELETE", "/remote-work/computers/x", "", &[Person, Lan]),
        (
            "POST",
            "/remote-work/preview",
            r#"{"folder":"x"}"#,
            &[Person, Lan],
        ),
        ("POST", "/remote-work/runs", run, &[Person, Lan]),
        (
            "POST",
            "/remote-work/runs/x/cancel",
            "{}",
            &[Person, Agent, Phone, Lan],
        ),
        ("DELETE", "/remote-work/runs/x", "", &[Person, Lan]),
    ];
    for (method, path, body, allowed) in table {
        for who in [Person, Agent, Phone, Lan, NotRoot, Impersonating] {
            // `enabled` must not announce this test on the network.
            if body.contains("enabled") && who == Person {
                continue;
            }
            o.rw.store
                .set_host(HostRow {
                    enabled: false,
                    ..ON
                })
                .await
                .unwrap();
            let (status, text) = call(&o, who, method, path, body).await;
            let through = allowed.contains(&who);
            assert_eq!(
                status != 403,
                through,
                "{method} {path} {}: {status} {text}",
                who as u8
            );
        }
    }
}

#[tokio::test]
async fn an_agent_reads_and_cancels_only_what_an_agent_started() {
    let o = otto("Laptop").await;
    let row = |id: &str, by_agent: bool| crate::store::RunRow {
        id: id.into(),
        user_id: "u1".into(),
        by_agent,
        computer_id: None,
        computer_name: String::new(),
        folder: "/x".into(),
        repo_name: "x".into(),
        command: "ls".into(),
        results_json: "[]".into(),
        state: "running".into(),
        submitted: false,
        exit_code: None,
        error: None,
        sent_files: 0,
        sent_bytes: 0,
        transfer_bytes: 0,
        output_bytes: 0,
        files_json: "[]".into(),
        created_at: crate::store::now(),
        started_at: None,
        finished_at: None,
    };
    o.rw.store.add_run(&row("person", false)).await.unwrap();
    o.rw.store.add_run(&row("agent", true)).await.unwrap();
    let cancel = |id: &'static str, body: &'static str| {
        let path = format!("/remote-work/runs/{id}/cancel");
        let o = &o;
        async move { call(o, As::Agent, "POST", &path, body).await.0 }
    };
    for (id, agent) in [("agent", 200), ("person", 403)] {
        for path in ["", "/output"] {
            let path = format!("/remote-work/runs/{id}{path}");
            assert_eq!(call(&o, As::Agent, "GET", &path, "").await.0, agent);
            assert_eq!(call(&o, As::Person, "GET", &path, "").await.0, 200);
        }
    }
    let path = "/remote-work/runs/person/results/0";
    assert_eq!(call(&o, As::Agent, "GET", path, "").await.0, 403);
    let (_, list) = call(&o, As::Agent, "GET", "/remote-work/runs", "").await;
    assert!(
        list.contains("\"agent\"") && !list.contains("\"person\""),
        "{list}"
    );
    assert_eq!(cancel("agent", "{}").await, 200);
    assert_eq!(cancel("person", "{}").await, 403);
    assert_eq!(cancel("agent", r#"{"give_up":true}"#).await, 403);
    let last = o.ctx.audit.lock().unwrap().last().map(|e| e.action.clone());
    assert_eq!(last.as_deref(), Some("remote_work.run.cancel"));
}
