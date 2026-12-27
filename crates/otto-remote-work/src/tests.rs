//! Two Ottos in one process, talking over real TLS on this Mac, with real
//! sandboxes, processes and git. Nothing reaches another computer.
//!
//! Only a Mac runs work, so the tests that get that far are for macOS.
#![cfg_attr(not(target_os = "macos"), allow(dead_code, unused_imports))]

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use otto_core::auth::{
    with_request_credential, with_request_peer, AuthContext, BoxFuture, RequestCredential,
};
use otto_core::domain::User;
use otto_core::peer::{PeerKind, RequestPeer};
use otto_core::secrets::SecretStore;
use otto_screen_link::desktop::{Ask, Permissions};
use otto_state::{DbPool, NewAuditEntry};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::ident::{self, Pins, Trust};
use crate::remote::{Fail, Remote};
use crate::screen::{AppEvent, AppEvents, DesktopApp, GrantScreen, StartScreen};
use crate::send::tests::repo;
use crate::store::{ControlOp, ControlRow, HostRow, Rights};
use crate::types::{
    ComputerState, ControlState, FolderKind, NetPath, Run, RunState, ScreenAsk, ScreenOpened,
    StartRun, StatusAnswer, SubmitJob,
};
use crate::{proc, Host, Listener, Load, RemoteWork, RemoteWorkCtx};

#[derive(Default)]
struct MemSecrets(
    Mutex<HashMap<String, String>>,
    AtomicBool,
    /// Writes it still takes, and one more; 0 = all.
    AtomicUsize,
    /// A write waits as long as this is on.
    AtomicBool,
);

impl MemSecrets {
    /// A locked Keychain.
    fn answers(&self, yes: bool) {
        self.1.store(!yes, Ordering::SeqCst);
    }
    fn takes(&self, writes: usize) {
        self.2.store(writes + 1, Ordering::SeqCst);
    }
    fn takes_all(&self) {
        self.2.store(0, Ordering::SeqCst);
    }
    fn is_late(&self, yes: bool) {
        self.3.store(yes, Ordering::SeqCst);
    }
    fn check(&self) -> otto_core::Result<()> {
        match self.1.load(Ordering::SeqCst) {
            true => Err(otto_core::Error::Internal("locked".into())),
            false => Ok(()),
        }
    }
}

impl SecretStore for MemSecrets {
    fn put(&self, key: &str, value: &str) -> otto_core::Result<()> {
        self.check()?;
        match self.2.load(Ordering::SeqCst) {
            0 => {}
            1 => return Err(otto_core::Error::Internal("full".into())),
            n => self.2.store(n - 1, Ordering::SeqCst),
        }
        while self.3.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn get(&self, key: &str) -> otto_core::Result<Option<String>> {
        self.check()?;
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
    /// No listener, so nothing is announced on the real network.
    quiet: AtomicBool,
    network: AtomicBool,
    /// What it tells the others.
    addresses: Mutex<Vec<String>>,
    macs: Mutex<Vec<(String, IpAddr)>>,
    asked: Mutex<Vec<String>>,
    audit: Mutex<Vec<NewAuditEntry>>,
}

impl Host for FakeHost {
    fn listener(&self) -> Option<Listener> {
        self.listener
            .clone()
            .filter(|_| !self.quiet.load(Ordering::SeqCst))
    }
    fn own_ports(&self) -> Vec<u16> {
        self.listener.iter().map(|l| l.port).collect()
    }
    fn computer_name(&self) -> String {
        self.name.into()
    }
    fn own_addresses(&self) -> BoxFuture<'_, Vec<String>> {
        let all = self.addresses.lock().unwrap().clone();
        Box::pin(async { all })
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
    fn asked(&self, client: &str, _control: bool) -> BoxFuture<'_, ()> {
        self.asked.lock().unwrap().push(client.into());
        Box::pin(async {})
    }
    fn network_on(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { self.network.load(Ordering::SeqCst) })
    }
    fn turn_network_on(&self, _user: &str) -> BoxFuture<'_, otto_core::Result<()>> {
        self.network.store(true, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
    fn tailnet_macs(&self) -> BoxFuture<'_, Vec<(String, IpAddr)>> {
        let macs = self.macs.lock().unwrap().clone();
        Box::pin(async { macs })
    }
    fn tailnet_direct(&self, _ip: IpAddr) -> BoxFuture<'_, Option<bool>> {
        Box::pin(async { Some(false) })
    }
    fn audit(&self, entry: NewAuditEntry) -> BoxFuture<'_, ()> {
        self.audit.lock().unwrap().push(entry);
        Box::pin(async {})
    }
}

/// Otto's desktop app, as the daemon sees it.
#[derive(Default)]
struct FakeApp {
    here: Mutex<Option<Permissions>>,
    /// It comes when it is opened.
    comes: AtomicBool,
    /// What the person answers macOS.
    yes: AtomicBool,
    /// They take their time.
    thinking: AtomicBool,
    /// It takes its time to listen.
    slow: AtomicBool,
    /// Everything it was told, in order; no keys.
    did: Mutex<Vec<String>>,
    started: Mutex<Vec<StartScreen>>,
    granted: Mutex<Vec<GrantScreen>>,
    to: Mutex<Option<AppEvents>>,
}

fn all_allowed() -> Permissions {
    Permissions {
        capture: true,
        control: true,
        screens: 2,
        supported: true,
        ..Permissions::default()
    }
}

impl FakeApp {
    fn note(&self, what: String) {
        self.did.lock().unwrap().push(what);
    }
    fn did(&self, what: &str) -> usize {
        let did = self.did.lock().unwrap();
        did.iter().filter(|d| d.starts_with(what)).count()
    }
    fn allow(&self, p: Permissions) {
        *self.here.lock().unwrap() = Some(p);
    }
    fn last(&self) -> (String, String) {
        let started = self.started.lock().unwrap();
        let s = started.last().expect("a session was started");
        (s.session.clone(), s.key.clone())
    }
    /// The app says something by itself.
    async fn say(&self, event: AppEvent) {
        for _ in 0..200 {
            let to = self.to.lock().unwrap().clone();
            if let Some(to) = to {
                return to(event);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("nobody listens to the app");
    }
}

impl DesktopApp for FakeApp {
    fn serve(self: Arc<Self>, to: AppEvents) -> BoxFuture<'static, ()> {
        *self.to.lock().unwrap() = Some(to);
        Box::pin(std::future::pending())
    }
    fn state(&self) -> Option<Permissions> {
        self.here.lock().unwrap().clone()
    }
    fn start(&self, s: StartScreen) -> BoxFuture<'_, otto_core::Result<u16>> {
        self.note(format!("start {}", s.client));
        self.started.lock().unwrap().push(s);
        Box::pin(async {
            while self.slow.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok(4711)
        })
    }
    fn stop(&self, session: &str, why: &str, code: Option<&str>) {
        let code = code.map(|c| format!(" [{c}]")).unwrap_or_default();
        self.note(format!("stop {session} {why}{code}"));
    }
    fn confirm(&self, reason: &str) -> BoxFuture<'_, otto_core::Result<()>> {
        self.note(format!("confirm {reason}"));
        Box::pin(async {
            while self.thinking.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            if self.yes.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(otto_core::Error::Forbidden("macOS got no yes".into()))
            }
        })
    }
    fn ask(&self, what: Ask) -> otto_core::Result<()> {
        self.note(format!("ask {what:?}"));
        Ok(())
    }
    fn grant(&self, g: GrantScreen) -> otto_core::Result<()> {
        self.note(format!("grant {}", g.name));
        self.granted.lock().unwrap().push(g);
        Ok(())
    }
    fn revoke(&self, session: &str, code: Option<&str>) {
        let code = code.map(|c| format!(" [{c}]")).unwrap_or_default();
        self.note(format!("revoke {session}{code}"));
    }
    fn wake(&self) -> BoxFuture<'_, bool> {
        self.note("wake".into());
        Box::pin(async {
            while self.slow.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let comes = self.comes.load(Ordering::SeqCst);
            if comes {
                self.allow(all_allowed());
            }
            comes
        })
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
    app: Arc<FakeApp>,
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
        quiet: AtomicBool::new(false),
        network: AtomicBool::new(false),
        addresses: Mutex::default(),
        macs: Mutex::default(),
        asked: Mutex::default(),
        audit: Mutex::default(),
    });
    let app = Arc::new(FakeApp::default());
    let pool = otto_state::db::test_pool().await;
    let secrets: Arc<MemSecrets> = Arc::default();
    let rw = RemoteWork::new(
        pool.clone(),
        data.clone(),
        secrets.clone(),
        host.clone(),
        app.clone(),
    );
    // Not `run`: that would announce this test on the real network.
    tokio::spawn(rw.screens.clone().run());
    tokio::spawn(rw.screens.clone().look_after_session());
    let ctx = Arc::new(Ctx {
        rw: rw.clone(),
        audit: Mutex::default(),
    });
    let routes = Router::new().nest("/api/v1", crate::public_router(ctx.clone()));
    let tls = axum_server::tls_rustls::RustlsConfig::from_der(
        vec![cert.cert.der().to_vec()],
        cert.signing_key.serialize_der(),
    )
    .await
    .unwrap();
    tokio::spawn(async move {
        axum_server::from_tcp_rustls(socket, tls)
            .unwrap()
            .serve(routes.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap();
    });
    Otto {
        rw,
        ctx,
        pool,
        secrets,
        host,
        app,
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
    pair_for(a, b, address, COMMANDS).await
}

const COMMANDS: Rights = Rights {
    work: true,
    control: false,
};
const CONTROL: Rights = Rights {
    work: false,
    control: true,
};

async fn pair_for(a: &Otto, b: &Otto, address: &str, rights: Rights) -> String {
    let asking = a.rw.ask(address, None, None, "u1").await.unwrap();
    let view = b.rw.host_view(true).await.unwrap();
    let pending = view.pending.last().expect("a request to answer").clone();
    assert_eq!(pending.code, asking.code, "both screens show the same code");
    assert_eq!(pending.name, a.host.name);
    assert!(b.rw.asked.answer(&pending.id, Some(rights)));
    a.rw.asker.answer(&asking.id, true).unwrap();
    for _ in 0..100 {
        if let Some(id) = a.rw.asking(&asking.id).unwrap().computer_id {
            return id;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("not paired: {:?}", a.rw.asking(&asking.id));
}

/// The request a person at `o` is asked about first.
fn asks(o: &Otto) -> String {
    o.rw.asked.waiting().remove(0).id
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
    assert!(err.to_string().contains("On Studio, open Rooms"), "{err}");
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

    let id = asks(&b);
    assert!(b.rw.asked.answer(&id, None));
    assert!(!b.rw.asked.answer(&id, Some(COMMANDS)), "no stays no");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(a.rw.asking(&asking.id).unwrap().status, "denied");
    assert!(a.secrets.0.lock().unwrap().is_empty());

    let computer = pair(&a, &b, &b.address).await;
    let token = a.secrets.0.lock().unwrap()[&crate::keys::token_ref(&computer)].clone();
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
        remote(&a, &computer)
            .await
            .status()
            .await
            .unwrap()
            .0
            .work
            .name,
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
        assert!(b.rw.asked.answer(&asks(&b), Some(COMMANDS)));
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
    assert!(b.rw.asked.answer(&asks(&b), Some(COMMANDS)));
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
    for n in 0..20 {
        let one = crate::types::PairStart {
            name: "x".into(),
            commitment: "0".repeat(64),
        };
        let from = format!("192.0.2.{n}").parse().unwrap();
        b.rw.asked.start(one, from).await.unwrap();
    }
    a.rw.ask(&b.address, None, None, "u1").await.unwrap();
    a.rw.ask(&b.address, None, None, "u1").await.unwrap();
    let err = a.rw.ask(&b.address, None, None, "u1").await.unwrap_err();
    assert!(err.to_string().contains("wait for an answer"), "{err}");
    assert_eq!(b.rw.host_view(true).await.unwrap().pending.len(), 2);
    // A first step without a second one takes the place of others for 30 seconds.
    let from = |n: usize| format!("198.51.100.{n}").parse().unwrap();
    let mut taken = 20;
    for n in 0..60 {
        let one = crate::types::PairStart {
            name: "x".into(),
            commitment: "0".repeat(64),
        };
        taken += usize::from(b.rw.asked.start(one, from(n)).await.is_ok());
    }
    assert_eq!(taken, 50);
    assert_eq!(b.rw.host_view(true).await.unwrap().pending.len(), 2);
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
    assert!(b.rw.asked.waiting().is_empty());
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

    assert!(b.rw.asked.answer(&id, Some(COMMANDS)));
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
        let r = Remote::new(&row.address, row.key_pin.clone(), token.clone()).unwrap();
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
    assert_eq!(good.status().await.unwrap().0.work.max_jobs, 0);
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
    let r = Remote::new(&b.address, pins.key, ident::new_token()).unwrap();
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
    assert_eq!(detail().await, None, "it is there, and runs nothing");
    let three = finish(&a, &start("echo three").await.unwrap().id).await;
    let why = three.error.unwrap();
    assert!(why.starts_with("none of your other Macs lets"), "{why}");
    let named = StartRun {
        computer: Some("Studio".into()),
        ..ask_for(&folder, "echo four", &[])
    };
    let four = a.rw.control.start("u1", named).await.unwrap();
    assert_eq!(
        finish(&a, &four.id).await.error.as_deref(),
        Some("Studio refuses this Mac: this Mac does not run work for other computers")
    );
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
        b.app.clone(),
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
        b.app.clone(),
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
    change(&b, ControlOp::Remove(client.clone(), None)).await;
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
        (
            "PUT",
            "/remote-work/host",
            r#"{"control_enabled":true}"#,
            &[Person],
        ),
        (
            "PUT",
            "/remote-work/host",
            r#"{"control_enabled":false}"#,
            &[Person, Lan],
        ),
        (
            "PUT",
            "/remote-work/host",
            r#"{"control_relock":false}"#,
            &[Person],
        ),
        (
            "PATCH",
            "/remote-work/host/clients/x",
            r#"{"can_control":true}"#,
            &[Person],
        ),
        (
            "PATCH",
            "/remote-work/host/clients/x",
            r#"{"can_work":true}"#,
            &[Person],
        ),
        (
            "PATCH",
            "/remote-work/host/clients/x",
            r#"{"can_control":false}"#,
            &[Person, Lan],
        ),
        (
            "POST",
            "/remote-work/host/control/stop",
            "",
            &[Person, Phone, Lan],
        ),
        (
            "GET",
            "/remote-work/host/apps",
            "",
            &[Person, Agent, Phone, Lan],
        ),
        // Its yes is the app's, which is not here: past the door, and no further.
        ("POST", "/remote-work/host/control/allow", "", &[Person]),
        (
            "POST",
            "/remote-work/host/control/ask",
            r#"{"what":"capture"}"#,
            &[Person],
        ),
        ("POST", "/remote-work/computers/x/screen", "{}", &[Person]),
        ("DELETE", "/remote-work/computers/x/screen/y", "", &[Person]),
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
            change(&o, ControlOp::Set(NO_CONTROL)).await;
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

// ---- controlling another Mac ---------------------------------------------------------

const NO_CONTROL: ControlRow = ControlRow {
    enabled: false,
    apps: None,
    relock: true,
    stopped: false,
};

/// As Otto writes it after the person's yes.
async fn change(o: &Otto, op: ControlOp) {
    let done =
        o.rw.seal
            .open()
            .await
            .unwrap()
            .write(op)
            .await
            .unwrap()
            .done;
    assert!(done);
}

/// Its owner let others control it, and macOS lets Otto do so. Not through
/// `set_control`, which would announce it on the real network.
async fn let_control(o: &Otto) {
    let on = ControlRow {
        enabled: true,
        ..NO_CONTROL
    };
    change(o, ControlOp::Set(on)).await;
    o.app.allow(all_allowed());
}

/// Two Macs: the first may control the second, and shows it in its own app.
async fn two() -> (Otto, Otto, String) {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    let_control(&b).await;
    a.app.allow(all_allowed());
    let computer = pair_for(&a, &b, &b.address, CONTROL).await;
    (a, b, computer)
}

const ASK: ScreenAsk = ScreenAsk {
    protocol: otto_screen_link::PROTOCOL,
    take_over: false,
};

/// Wait for something that happens in the background.
async fn soon(what: &str, done: impl Fn() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never: {what}");
}

fn audited(o: &Otto, action: &str) -> Vec<serde_json::Value> {
    let all = o.host.audit.lock().unwrap();
    all.iter()
        .filter(|e| e.action == action)
        .map(|e| e.detail.clone().unwrap_or_default())
        .collect()
}

async fn count(o: &Otto, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&o.pool).await.unwrap()
}

const WORKERS: &str = "SELECT COUNT(*) FROM remote_work_clients";
const CONTROLLERS: &str = "SELECT COUNT(*) FROM remote_control_clients";

#[tokio::test]
async fn each_right_opens_its_own_routes_only() {
    let (a, b, c) = (
        otto("Laptop").await,
        otto("Studio").await,
        otto("Mini").await,
    );
    turn_on(&b).await;
    let_control(&b).await;
    let computer = pair(&a, &b, &b.address).await;
    let commands = remote(&a, &computer).await;
    let said = commands.open_screen(&ASK).await;
    assert!(matches!(said, Err(Fail::Said(403, _))), "{said:?}");
    a.app.allow(all_allowed());
    assert!(a
        .rw
        .screens
        .open_there(&computer, false, "u1")
        .await
        .is_err());
    assert_eq!((b.app.did("start"), a.app.did("grant")), (0, 0));

    let computer = pair_for(&c, &b, &b.address, CONTROL).await;
    let control = remote(&c, &computer).await;
    let said = control.submit(&job("01J8ZC3M9QK7RT5V2XBNWE4HDA")).await;
    assert!(
        matches!(&said, Err(Fail::Said(403, m)) if m.contains("not run commands")),
        "{said:?}"
    );
    let said = control.head(&"a".repeat(64)).await;
    assert!(matches!(said, Err(Fail::Said(403, _))), "{said:?}");
    let (status, _) = control.status().await.unwrap();
    assert_eq!(
        (status.work.name.as_str(), status.work.max_jobs),
        ("Studio", 0)
    );
    let can = status.control.unwrap();
    assert_eq!(
        (can.allowed, can.state, can.screens),
        (true, ControlState::Ready, 2)
    );
    // "Least busy" does not pick a Mac that runs nothing for this one.
    let listed = c.rw.control.computers().await.unwrap().remove(0);
    assert!(!listed.least_busy);
    assert_eq!(listed.path, Some(NetPath::Local));

    // An older Otto on the same data knows the first table only.
    assert_eq!(
        (count(&b, WORKERS).await, count(&b, CONTROLLERS).await),
        (1, 1)
    );
    let (name,): (String,) = sqlx::query_as("SELECT name FROM remote_work_clients")
        .fetch_one(&b.pool)
        .await
        .unwrap();
    assert_eq!(name, "Laptop", "the one that may only control is not in it");
}

#[tokio::test]
async fn a_session_has_one_key_that_only_the_two_apps_see() {
    let (a, b, computer) = two().await;
    let path = format!("/remote-work/computers/{computer}/screen");
    let (status, answer) = call(&a, As::Person, "POST", &path, "{}").await;
    assert_eq!(status, 200, "{answer}");
    let open: serde_json::Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(open["name"], "Studio");
    assert_eq!(open["view_only"], false);
    let id = open["session"].as_str().unwrap().to_string();

    let (there, key) = b.app.last();
    assert!(otto_screen_link::key_from_text(&key).is_some());
    {
        let granted = a.app.granted.lock().unwrap();
        let g = &granted[0];
        assert_eq!((g.key.as_str(), g.port), (key.as_str(), 4711));
        assert_eq!(
            (g.address.as_str(), g.session.as_str()),
            ("127.0.0.1", id.as_str())
        );
    }
    assert!(!answer.contains(&key));
    let view = b.rw.host_view(true).await.unwrap().control;
    assert_eq!(view.session.unwrap().client_name, "Laptop");

    let (status, _) = call(&a, As::Person, "DELETE", &format!("{path}/{id}"), "").await;
    assert_eq!(status, 200);
    assert_eq!(a.app.did(&format!("revoke {id}")), 1);
    let stopped = format!("stop {there}");
    soon("the other Mac learns it", || b.app.did(&stopped) == 1).await;
    assert!(b
        .rw
        .host_view(true)
        .await
        .unwrap()
        .control
        .session
        .is_none());
    b.app
        .say(AppEvent::Ended {
            session: there,
            why: "x".into(),
            shown: vec!["Built-in Display".into()],
        })
        .await;
    soon("the end is noted", || {
        !audited(&b, "remote_work.screen.end").is_empty()
    })
    .await;
    let end = audited(&b, "remote_work.screen.end").remove(0);
    assert_eq!(end["shown"][0], "Built-in Display");
    assert_eq!(end["client"], "Laptop");
    assert_eq!(audited(&b, "remote_work.screen.start").len(), 1);
    assert_eq!(audited(&a, "remote_work.screen.view").len(), 1);
    soon("noted here too", || {
        audited(&a, "remote_work.screen.view_end").len() == 1
    })
    .await;
    for o in [&a, &b] {
        let rows = |all: &Mutex<Vec<NewAuditEntry>>| {
            let all = all.lock().unwrap();
            all.iter()
                .map(|e| format!("{:?}{:?}", e.target, e.detail))
                .collect::<String>()
        };
        assert!(!(rows(&o.host.audit) + &rows(&o.ctx.audit)).contains(&key));
    }
    let opened = ScreenOpened {
        session: "s1".into(),
        key: key.clone(),
        port: 1,
        name: "Studio".into(),
        view_only: false,
    };
    assert!(!format!("{opened:?}").contains(&key));
}

#[tokio::test]
async fn one_controls_at_a_time_and_another_can_take_over() {
    let (a, b, computer) = two().await;
    let c = otto("Mini").await;
    c.app.allow(all_allowed());
    let other = pair_for(&c, &b, &b.address, CONTROL).await;
    a.rw.screens
        .open_there(&computer, false, "u1")
        .await
        .unwrap();
    let (first, _) = b.app.last();

    let err =
        c.rw.screens
            .open_there(&other, false, "u1")
            .await
            .unwrap_err();
    assert!(
        matches!(&err, otto_core::Error::Conflict(m) if m == "In use by Laptop"),
        "{err:?}"
    );
    let seen =
        c.rw.control
            .computers()
            .await
            .unwrap()
            .remove(0)
            .control
            .unwrap();
    assert_eq!(
        (seen.state, seen.used_by.as_deref()),
        (ControlState::InUse, Some("Laptop"))
    );
    let own =
        a.rw.control
            .computers()
            .await
            .unwrap()
            .remove(0)
            .control
            .unwrap();
    assert_eq!((own.state, own.used_by), (ControlState::Ready, None));
    assert_eq!(b.app.did("stop"), 0);

    c.rw.screens.open_there(&other, true, "u1").await.unwrap();
    assert_eq!(b.app.did(&format!("stop {first} Mini took over.")), 1);
    let (second, _) = b.app.last();
    assert_ne!(first, second);
    // The one that lost it cannot end what is not its own any more.
    let row = b.rw.store.clients().await.unwrap();
    let laptop = row.iter().find(|r| r.name == "Laptop").unwrap();
    b.rw.screens.close_here(laptop, &second);
    assert_eq!(b.app.did(&format!("stop {second}")), 0);
}

/// Two windows of one Mac: the first must learn that it was replaced, on both
/// Macs, or each opens it again and ends the other.
#[tokio::test]
async fn a_session_replaced_by_the_same_mac_says_so() {
    let (a, b, computer) = two().await;
    let open = || a.rw.screens.open_there(&computer, false, "u1");
    let here = open().await.unwrap().session;
    let (first, _) = b.app.last();
    let next = open().await.unwrap().session;
    let (second, _) = b.app.last();

    let ended = format!("stop {first} Opened in another window. [replaced]");
    assert_eq!(b.app.did(&ended), 1);
    assert_eq!(a.app.did(&format!("revoke {here} [replaced]")), 1);
    {
        let started = b.app.started.lock().unwrap();
        assert_eq!(started[0].client_id, started[1].client_id);
        assert!(!started[0].client_id.is_empty());
    }
    // Every other end has no code, so its page may offer to connect again.
    a.rw.screens.close_there(&computer, &next);
    assert_eq!(a.app.did(&format!("revoke {next}")), 1);
    assert_eq!(a.app.did(&format!("revoke {next} [")), 0);
    let stopped = format!("stop {second}");
    soon("the other Mac learns it", || b.app.did(&stopped) == 1).await;
    assert_eq!(b.app.did(&format!("{stopped} Closed on the other Mac.")), 1);
    assert!(b
        .app
        .did
        .lock()
        .unwrap()
        .iter()
        .all(|d| !(d.starts_with(&stopped) && d.contains('['))));
}

// ---- several addresses --------------------------------------------------------------

/// Known to `a` as at `given`, and at `others`. The tests' addresses are of this
/// Mac itself, which no computer may tell, so they are put there.
async fn known_at(a: &Otto, computer: &str, given: &str, others: &[&str]) {
    a.rw.store
        .set_computer(computer, "Studio", given)
        .await
        .unwrap();
    let others: Vec<String> = others.iter().map(|o| o.to_string()).collect();
    a.rw.store.set_addresses(computer, &others).await.unwrap();
}

/// An address where nobody answers, not even with a no: what another network
/// looks like. It counts who knocked.
async fn silent() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("https://{}", listener.local_addr().unwrap());
    let knocks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = knocks.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            held.push(stream);
        }
    });
    (address, knocks)
}

/// The address it was found at is one of another network now.
#[tokio::test]
async fn a_mac_is_reached_at_another_of_its_addresses() {
    let (a, b, computer) = two().await;
    let (dead, knocks) = silent().await;
    known_at(&a, &computer, &dead, &[&b.address]).await;
    let began = std::time::Instant::now();
    let open =
        a.rw.screens
            .open_there(&computer, false, "u1")
            .await
            .unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(b.app.did("start"), 1, "asked once, not at each address");
    assert_eq!(a.app.granted.lock().unwrap()[0].address, "127.0.0.1");
    assert!(knocks.load(Ordering::SeqCst) > 0);

    // Remembered, also by the next start: nobody asks at the dead one again.
    let row = a.rw.store.computer(&computer).await.unwrap().unwrap();
    assert_eq!(row.last_address.as_deref(), Some(b.address.as_str()));
    assert_eq!(row.address, dead, "what the person gave stays");
    let before = knocks.load(Ordering::SeqCst);
    let listed = a.rw.control.computers().await.unwrap().remove(0);
    assert_eq!(listed.state, ComputerState::Online);
    assert_eq!(listed.path, Some(NetPath::Local));
    assert_eq!(listed.addresses, [dead.clone(), b.address.clone()]);
    a.rw.screens.close_there(&computer, &open.session);
    soon("closed there", || b.app.did("stop") == 1).await;
    assert_eq!(knocks.load(Ordering::SeqCst), before);

    // Another address from the person is where it is looked for first.
    a.rw.store
        .set_computer(&computer, "Studio", &b.address)
        .await
        .unwrap();
    let row = a.rw.store.computer(&computer).await.unwrap().unwrap();
    assert_eq!(row.last_address, None);
}

/// At one of the addresses it told, there may be another computer in this
/// network. That says nothing about the paired one.
#[tokio::test]
async fn another_computer_at_an_extra_address_is_passed_over() {
    let (a, b, c) = (
        otto("Laptop").await,
        otto("Studio").await,
        otto("Studio").await,
    );
    turn_on(&b).await;
    turn_on(&c).await;
    let computer = pair(&a, &b, &b.address).await;
    let gone = {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("https://{}", socket.local_addr().unwrap())
    };
    let state = || async { a.rw.control.computers().await.unwrap().remove(0) };
    known_at(&a, &computer, &gone, &[&c.address, &b.address]).await;
    assert_eq!(state().await.state, ComputerState::Online);
    let row = a.rw.store.computer(&computer).await.unwrap().unwrap();
    assert_eq!(row.last_address.as_deref(), Some(b.address.as_str()));

    // Only the other one answers: the paired Mac is just not there.
    known_at(&a, &computer, &gone, &[&c.address]).await;
    assert_eq!(state().await.state, ComputerState::Offline);

    // It is at the person's own address, and the paired one is elsewhere.
    known_at(&a, &computer, &c.address, &[&b.address]).await;
    assert_eq!(state().await.state, ComputerState::Online);
    known_at(&a, &computer, &c.address, &[&gone]).await;
    let changed = state().await;
    assert_eq!(changed.state, ComputerState::IdentityChanged);
    assert!(changed.detail.unwrap().contains("Nothing was sent"));
}

#[tokio::test]
async fn a_mac_tells_its_addresses_and_they_are_kept_up_to_date() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let tell = |all: &[&str]| {
        *b.host.addresses.lock().unwrap() = all.iter().map(|x| x.to_string()).collect();
    };
    const NAME: &str = "https://studio.tail1.ts.net:7701";
    const TAILNET: &str = "https://100.64.0.2:7701";
    const BONJOUR: &str = "https://studio.local:7701";
    tell(&[
        NAME,
        TAILNET,
        BONJOUR,
        "https://example.com:7701",
        "https://127.0.0.1:1",
    ]);
    let computer = pair(&a, &b, &b.address).await;
    let row = || async { a.rw.store.computer(&computer).await.unwrap().unwrap() };
    assert_eq!(row().await.others(), [NAME, TAILNET, BONJOUR]);
    let listed = || async { a.rw.control.computers().await.unwrap().remove(0) };
    assert_eq!(listed().await.addresses[0], b.address);

    // It moved, and Tailscale is off there for a moment.
    tell(&["https://10.0.0.7:7701"]);
    assert_eq!(listed().await.state, ComputerState::Online);
    assert_eq!(
        row().await.others(),
        ["https://10.0.0.7:7701", NAME, TAILNET]
    );
    tell(&["https://new.tail1.ts.net:7701", "https://10.0.0.7:7701"]);
    listed().await;
    let now = ["https://new.tail1.ts.net:7701", "https://10.0.0.7:7701"];
    assert_eq!(row().await.others(), now);
    assert_eq!(row().await.last_address, None, "the first still works");

    // Paired again at another address: one entry, which knows them all.
    let c = cable(&b).await;
    let again = pair(&a, &b, &c.address).await;
    let all = a.rw.store.computers().await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!((&all[0].id, &all[0].address), (&again, &c.address));
    assert_eq!(all[0].others(), [now[0], now[1], &b.address]);
}

#[tokio::test]
async fn after_a_stop_nobody_gets_in_until_a_person_there_allows_it() {
    let (a, b, computer) = two().await;
    let open = || a.rw.screens.open_there(&computer, true, "u1");
    open().await.unwrap();
    // One this daemon does not know: it was restarted meanwhile.
    b.app
        .say(AppEvent::Stopped {
            session: "unknown".into(),
        })
        .await;
    assert!(b
        .rw
        .host_view(true)
        .await
        .unwrap()
        .control
        .session
        .is_none());
    let err = open().await.unwrap_err();
    assert!(err.to_string().contains("pressed Stop"), "{err}");
    assert_eq!(b.app.did("start"), 1);
    let seen =
        a.rw.control
            .computers()
            .await
            .unwrap()
            .remove(0)
            .control
            .unwrap();
    assert_eq!(seen.state, ControlState::Stopped);
    // It outlives a restart.
    for _ in 0..200 {
        if b.rw.store.control().await.stopped {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(b.rw.store.control().await.stopped);

    // A program with the person's sign-in is not the person.
    let allow = "/remote-work/host/control/allow";
    assert_eq!(call(&b, As::Person, "POST", allow, "").await.0, 403);
    assert!(open().await.is_err());
    b.app.yes.store(true, Ordering::SeqCst);
    let (status, text) = call(&b, As::Person, "POST", allow, "").await;
    assert_eq!(status, 200, "{text}");
    open().await.unwrap();

    // The same with the button in Otto.
    let stop = "/remote-work/host/control/stop";
    assert_eq!(call(&b, As::Phone, "POST", stop, "").await.0, 200);
    let (last, _) = b.app.last();
    assert_eq!(b.app.did(&format!("stop {last}")), 1);
    assert!(open().await.is_err());
}

#[tokio::test]
async fn a_session_ends_with_the_right_to_it() {
    for how in ["off", "right", "remove", "apps", "left"] {
        let (a, b, computer) = two().await;
        // Turning it off or on goes through `announce`.
        a.rw.screens
            .open_there(&computer, false, "u1")
            .await
            .unwrap();
        b.host.quiet.store(true, Ordering::SeqCst);
        let client = b.rw.store.clients().await.unwrap().remove(0).id;
        let to = format!("/remote-work/host/clients/{client}");
        let host = "/remote-work/host";
        let (status, text) = match how {
            "off" => call(&b, As::Person, "PUT", host, r#"{"control_enabled":false}"#).await,
            "apps" => call(&b, As::Person, "PUT", host, r#"{"control_apps":["com.a"]}"#).await,
            "remove" => call(&b, As::Person, "DELETE", &to, "").await,
            "right" => {
                let both = Rights {
                    work: true,
                    control: true,
                };
                change(&b, ControlOp::Rights(client.clone(), both, true)).await;
                call(&b, As::Person, "PATCH", &to, r#"{"can_control":false}"#).await
            }
            _ => {
                let path = format!("/remote-work/computers/{computer}");
                call(&a, As::Person, "DELETE", &path, "").await
            }
        };
        assert_eq!(status, 200, "{how}: {text}");
        assert_eq!(b.app.did("confirm"), 0, "less needs no yes: {how}");
        let (id, _) = b.app.last();
        let stop = format!("stop {id}");
        soon(how, || b.app.did(&stop) == 1).await;
        if how == "left" {
            assert_eq!(a.app.did("revoke"), 1);
        } else if how != "apps" {
            assert!(a
                .rw
                .screens
                .open_there(&computer, false, "u1")
                .await
                .is_err());
        }
        assert_eq!(b.app.did("start"), 1, "{how}");
    }
}

#[tokio::test]
async fn more_control_needs_a_yes_to_macos_itself() {
    let b = otto("Studio").await;
    b.host.quiet.store(true, Ordering::SeqCst);
    let host = "/remote-work/host";
    let on = r#"{"control_enabled":true}"#;
    // Otto's app is not there, and does not come.
    assert_eq!(call(&b, As::Person, "PUT", host, on).await.0, 502);
    b.app.allow(all_allowed());
    let (status, text) = call(&b, As::Person, "PUT", host, on).await;
    assert_eq!(status, 403, "{text}");
    assert!(!b.rw.store.control().await.enabled);
    assert!(!b.host.network.load(Ordering::SeqCst));

    b.app.yes.store(true, Ordering::SeqCst);
    let (status, text) = call(&b, As::Person, "PUT", host, on).await;
    assert_eq!(status, 200, "{text}");
    let view: serde_json::Value = serde_json::from_str(&text).unwrap();
    let control = &view["control"];
    assert_eq!(control["enabled"], true);
    assert_eq!(control["reachable"], false);
    assert_eq!(control["restart_needed"], true);
    assert_eq!(view["enabled"], false, "commands are another switch");

    let asked = || b.app.did("confirm");
    let put = |body: &'static str| {
        let b = &b;
        async move { call(b, As::Person, "PUT", host, body).await.0 }
    };
    assert_eq!(asked(), 2);
    assert_eq!(put(r#"{"control_apps":["com.a","com.b"]}"#).await, 200);
    assert_eq!(put(r#"{"control_apps":["com.b"]}"#).await, 200);
    assert_eq!(put(r#"{"control_relock":true}"#).await, 200);
    assert_eq!(put(r#"{"control_apps":[]}"#).await, 400);
    assert_eq!(asked(), 2, "less, or the same, asks nobody");
    assert_eq!(put(r#"{"control_relock":false}"#).await, 200);
    assert_eq!(asked(), 3, "a Mac left unlocked is more");
    assert_eq!(b.app.did("ask Network"), 1, "asked with the first yes");
    let row = b.rw.store.control().await;
    assert_eq!(
        (row.apps, row.relock),
        (Some(vec!["com.b".to_string()]), false)
    );
    b.app.yes.store(false, Ordering::SeqCst);
    assert_eq!(put(r#"{"control_apps":["com.a"]}"#).await, 403);
    assert_eq!(put(r#"{"control_apps":null}"#).await, 403);
    assert_eq!(asked(), 5);
    assert_eq!(
        b.rw.store.control().await.apps,
        Some(vec!["com.b".to_string()])
    );

    // An old Mac: the person is not even asked.
    let old = otto("Attic").await;
    old.host.quiet.store(true, Ordering::SeqCst);
    old.app.yes.store(true, Ordering::SeqCst);
    old.app.allow(Permissions::default());
    let (status, text) = call(&old, As::Person, "PUT", host, on).await;
    assert!(
        status == 409 && text.contains("built-in video encoder"),
        "{status} {text}"
    );
    assert_eq!(old.app.did("confirm"), 0);
}

/// Whoever controls a Mac sits at it, for every other check.
#[tokio::test]
async fn nothing_more_is_allowed_while_the_mac_is_controlled() {
    let (a, b, computer) = two().await;
    let c = otto("Mini").await;
    b.host.quiet.store(true, Ordering::SeqCst);
    b.app.yes.store(true, Ordering::SeqCst);
    let some = ControlRow {
        enabled: true,
        apps: Some(vec!["com.a".into()]),
        ..NO_CONTROL
    };
    change(&b, ControlOp::Set(some.clone())).await;
    let client = b.rw.store.clients().await.unwrap().remove(0).id;
    a.rw.screens
        .open_there(&computer, false, "u1")
        .await
        .unwrap();
    b.host.quiet.store(false, Ordering::SeqCst);
    c.rw.ask(&b.address, None, None, "u1").await.unwrap();
    b.host.quiet.store(true, Ordering::SeqCst);
    let pairing = asks(&b);
    let approve = format!("/remote-work/host/pairings/{pairing}/approve");
    let client = format!("/remote-work/host/clients/{client}");
    for (method, path, body) in [
        ("PUT", "/remote-work/host", r#"{"control_apps":null}"#),
        ("PUT", "/remote-work/host", r#"{"control_relock":false}"#),
        ("PUT", "/remote-work/host", r#"{"enabled":true}"#),
        ("POST", approve.as_str(), r#"{"control":true}"#),
        ("POST", approve.as_str(), r#"{"commands":true}"#),
        ("PATCH", client.as_str(), r#"{"can_work":true}"#),
        ("POST", "/remote-work/host/control/allow", ""),
    ] {
        let (status, text) = call(&b, As::Person, method, path, body).await;
        assert_eq!(status, 409, "{path} {body}: {text}");
        assert!(text.contains("Laptop controls this Mac"), "{text}");
    }
    assert_eq!(b.app.did("confirm"), 0);
    assert_eq!(b.rw.store.control().await, some);
    assert!(!b.rw.store.host().await.enabled);
    assert!(b
        .rw
        .host_view(true)
        .await
        .unwrap()
        .control
        .session
        .is_some());

    // And the other way round: nobody comes in while a person is asked.
    b.rw.screens.end_all("x");
    b.app.thinking.store(true, Ordering::SeqCst);
    let ask = call(
        &b,
        As::Person,
        "PUT",
        "/remote-work/host",
        r#"{"control_apps":null}"#,
    );
    let meanwhile = async {
        soon("the question", || b.app.did("confirm") == 1).await;
        let refused = a.rw.screens.open_there(&computer, true, "u1").await;
        b.app.thinking.store(false, Ordering::SeqCst);
        refused
    };
    let ((status, _), refused) = tokio::join!(ask, meanwhile);
    assert_eq!(status, 200);
    assert!(refused
        .unwrap_err()
        .to_string()
        .contains("answering a question"));
}

#[tokio::test]
async fn the_person_chooses_the_rights_of_a_new_computer() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    let_control(&b).await;
    let asking = a.rw.ask(&b.address, None, None, "u1").await.unwrap();
    a.rw.asker.answer(&asking.id, true).unwrap();
    let id = asks(&b);
    let path = format!("/remote-work/host/pairings/{id}/approve");
    let approve = |body: &'static str| {
        let (b, path) = (&b, path.clone());
        async move { call(b, As::Person, "POST", &path, body).await.0 }
    };
    assert_eq!(approve("{}").await, 400, "neither of the two");
    assert_eq!(approve(r#"{"everything":true}"#).await, 400);
    assert_eq!(approve("").await, 409, "commands only, and they are off");
    let both = r#"{"control":true,"commands":true}"#;
    assert_eq!(approve(both).await, 403, "macOS got no yes");
    assert!(b.rw.store.clients().await.unwrap().is_empty());
    b.app.yes.store(true, Ordering::SeqCst);
    assert_eq!(approve(both).await, 200);
    for _ in 0..200 {
        if !b.rw.store.clients().await.unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let client = b.rw.store.clients().await.unwrap().remove(0);
    assert!(client.can_work && client.can_control);
    let same = "SELECT COUNT(*) FROM remote_work_clients w JOIN remote_control_clients c \
                ON c.id = w.id AND c.token_hash = w.token_hash";
    assert_eq!(count(&b, same).await, 1);

    // Rights are taken one by one, and never all of them this way.
    let to = format!("/remote-work/host/clients/{}", client.id);
    let change = |body: &'static str| {
        let (b, to) = (&b, to.clone());
        async move { call(b, As::Person, "PATCH", &to, body).await.0 }
    };
    assert_eq!(change(r#"{"can_work":false}"#).await, 200);
    assert_eq!(
        (count(&b, WORKERS).await, count(&b, CONTROLLERS).await),
        (0, 1)
    );
    assert_eq!(change(r#"{"can_control":false}"#).await, 400);
    assert_eq!(change(r#"{"can_work":true}"#).await, 200);
    assert_eq!(change(r#"{"can_control":false}"#).await, 200);
    assert_eq!(
        (count(&b, WORKERS).await, count(&b, CONTROLLERS).await),
        (1, 0)
    );
    b.app.yes.store(false, Ordering::SeqCst);
    assert_eq!(change(r#"{"can_control":true}"#).await, 403);
    b.app.yes.store(true, Ordering::SeqCst);
    assert_eq!(change(r#"{"can_control":true}"#).await, 200);
    assert_eq!(
        b.rw.store.clients().await.unwrap()[0].created_at,
        client.created_at
    );
    // "Remove" in an older Otto knows one table, and takes both rights.
    sqlx::query("DELETE FROM remote_work_clients WHERE id = ?")
        .bind(&client.id)
        .execute(&b.pool)
        .await
        .unwrap();
    assert_eq!(count(&b, CONTROLLERS).await, 0);
}

#[tokio::test]
async fn otto_is_opened_there_and_says_what_is_missing() {
    let (a, b, computer) = two().await;
    let open = || a.rw.screens.open_there(&computer, false, "u1");
    *b.app.here.lock().unwrap() = None;
    let seen =
        a.rw.control
            .computers()
            .await
            .unwrap()
            .remove(0)
            .control
            .unwrap();
    assert_eq!(seen.state, ControlState::NoApp);
    let err = open().await.unwrap_err().to_string();
    assert!(err.contains("could not be opened on Studio"), "{err}");
    b.app.comes.store(true, Ordering::SeqCst);
    open().await.unwrap();
    assert_eq!(b.app.did("wake"), 2);

    let without = |change: fn(&mut Permissions)| {
        let mut p = all_allowed();
        change(&mut p);
        b.app.allow(p);
    };
    without(|p| p.capture = false);
    let err = open().await.unwrap_err().to_string();
    assert!(
        err.contains("Studio does not let Otto show its screen"),
        "{err}"
    );
    without(|p| p.control = false);
    assert!(open().await.unwrap().view_only);
    without(|p| p.locked = true);
    let seen =
        a.rw.control
            .computers()
            .await
            .unwrap()
            .remove(0)
            .control
            .unwrap();
    assert_eq!(seen.state, ControlState::Locked);
    assert!(
        !open().await.unwrap().view_only,
        "a locked Mac can be opened"
    );

    // Nothing here to show it with: the other Mac is not even asked.
    let before = b.app.did("start");
    *a.app.here.lock().unwrap() = None;
    let err = open().await.unwrap_err().to_string();
    assert!(err.contains("Open the Otto app on this Mac"), "{err}");
    assert_eq!(b.app.did("start"), before);
}

#[tokio::test]
async fn the_older_otto_is_the_one_to_update() {
    let (a, b, computer) = two().await;
    let r = remote(&a, &computer).await;
    for (protocol, old) in [
        (otto_screen_link::PROTOCOL + 1, "Update Otto on Studio"),
        (otto_screen_link::PROTOCOL - 1, "Update Otto on Laptop"),
    ] {
        let ask = ScreenAsk { protocol, ..ASK };
        let said = r.open_screen(&ask).await;
        assert!(
            matches!(&said, Err(Fail::Said(400, m)) if m.contains(old)),
            "{said:?}"
        );
    }
    assert_eq!(b.app.did("start"), 0);

    // What an Otto without any of this answers, and what a later one may say.
    let old = r#"{"name":"Studio","os":"macos","arch":"aarch64","load":{"cores":8},
        "running":0,"queued":0,"max_jobs":2,"cpu_limit":4}"#;
    let old: StatusAnswer = serde_json::from_str(old).unwrap();
    assert_eq!((old.work.max_jobs, old.control), (2, None));
    let new = r#"{"name":"","os":"","arch":"","load":{"cores":8},"running":0,"queued":0,
        "max_jobs":0,"cpu_limit":0,"control":{"allowed":true,"state":"dreaming","more":1}}"#;
    let new: StatusAnswer = serde_json::from_str(new).unwrap();
    assert_eq!(new.control.unwrap().state, ControlState::Off);
}

/// The previous build answers a route it does not have like any request without
/// a sign-in: 401.
#[tokio::test]
async fn an_older_otto_there_is_named_as_the_reason() {
    use axum::http::StatusCode;
    let a = otto("Laptop").await;
    a.app.allow(all_allowed());
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let address = format!("https://{}", socket.local_addr().unwrap());
    let status = || async {
        axum::Json(serde_json::json!({
            "name": "Studio", "os": "macos", "arch": "aarch64", "load": {"cores": 8},
            "running": 0, "queued": 0, "max_jobs": 1, "cpu_limit": 4,
        }))
    };
    let routes = Router::new()
        .route(
            "/api/v1/remote-work/worker/status",
            axum::routing::get(status),
        )
        .fallback(|| async { StatusCode::UNAUTHORIZED });
    let tls = axum_server::tls_rustls::RustlsConfig::from_der(
        vec![cert.cert.der().to_vec()],
        cert.signing_key.serialize_der(),
    )
    .await
    .unwrap();
    tokio::spawn(async move {
        axum_server::from_tcp_rustls(socket, tls)
            .unwrap()
            .serve(routes.into_make_service())
            .await
            .unwrap();
    });
    let pins = Pins::of_pem(&cert.cert.pem()).unwrap();
    a.secrets
        .0
        .lock()
        .unwrap()
        .insert(crate::keys::token_ref("m1"), ident::new_token());
    let row = crate::store::ComputerRow {
        id: "m1".into(),
        name: "Studio".into(),
        address,
        cert_pin: pins.cert,
        key_pin: pins.key,
        token_ref: "ref".into(),
        created_at: crate::store::now(),
        last_seen_at: None,
        addresses: None,
        last_address: None,
    };
    a.rw.store.add_computer(&row, "u1").await.unwrap();
    let listed = a.rw.control.computers().await.unwrap().remove(0);
    assert_eq!(listed.state, ComputerState::Online);
    assert!(listed.control.is_none());
    // Nor does it tell its addresses: the one given is all there is.
    assert_eq!(listed.addresses, std::slice::from_ref(&listed.address));
    let row = a.rw.store.computer("m1").await.unwrap().unwrap();
    assert_eq!((row.addresses, row.last_address), (None, None));
    let err =
        a.rw.screens
            .open_there("m1", false, "u1")
            .await
            .unwrap_err();
    assert!(err.to_string().contains("Update Otto on Studio"), "{err}");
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

// ---- what a person allowed, and nobody else --------------------------------------------

async fn sql(o: &Otto, sql: &'static str) {
    sqlx::query(sql).execute(&o.pool).await.unwrap();
}

async fn control_view(o: &Otto) -> crate::types::ControlView {
    o.rw.host_view(true).await.unwrap().control
}

/// The same Otto after a restart: only the database and the Keychain are left.
fn restarted(o: &Otto) -> Arc<RemoteWork> {
    RemoteWork::new(
        o.pool.clone(),
        o.data.clone(),
        o.secrets.clone(),
        o.host.clone(),
        o.app.clone(),
    )
}

/// A change decides by what it read whether macOS has to ask. When a person
/// allows less before it is written, it must not give that back.
#[tokio::test]
async fn a_change_on_its_way_does_not_undo_an_off() {
    let both = Rights {
        work: true,
        control: true,
    };
    let some = ControlRow {
        enabled: true,
        apps: Some(vec!["com.a".into()]),
        ..NO_CONTROL
    };
    for (body, less) in [
        (r#"{"control_enabled":true}"#, "off"),
        (r#"{"control_apps":null}"#, "apps"),
        (r#"{"control_relock":false}"#, "relock"),
        (r#"{"can_control":true}"#, "right"),
    ] {
        let (_a, b, _) = two().await;
        b.host.quiet.store(true, Ordering::SeqCst);
        let client = b.rw.store.clients().await.unwrap().remove(0).id;
        change(&b, ControlOp::Rights(client.clone(), both, true)).await;
        if less == "relock" {
            let open = ControlRow {
                relock: false,
                ..some.clone()
            };
            change(&b, ControlOp::Set(open)).await;
        }
        let waits = b.rw.screens.pause.lock().await;
        let (method, path) = match less {
            "right" => ("PATCH", format!("/remote-work/host/clients/{client}")),
            _ => ("PUT", "/remote-work/host".to_string()),
        };
        let person = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let op = match less {
                "off" => ControlOp::Set(NO_CONTROL),
                "right" => ControlOp::Rights(
                    client.clone(),
                    Rights {
                        control: false,
                        ..both
                    },
                    false,
                ),
                _ => ControlOp::Set(some.clone()),
            };
            change(&b, op).await;
            drop(waits);
        };
        let ((status, text), ()) = tokio::join!(call(&b, As::Person, method, &path, body), person);
        assert_eq!(status, 409, "{less}: {text}");
        assert_eq!(
            b.app.did("confirm"),
            0,
            "{less}: it was no question at first"
        );
        let row = b.rw.store.control().await;
        match less {
            "off" => assert_eq!(row, NO_CONTROL),
            "right" => assert_eq!(count(&b, CONTROLLERS).await, 0),
            _ => assert_eq!(row, some, "{less}"),
        }
    }
}

/// The person says yes to one thing; what they allowed less of meanwhile stays.
#[tokio::test]
async fn a_yes_is_for_what_was_asked() {
    let (_a, b, _) = two().await;
    b.host.quiet.store(true, Ordering::SeqCst);
    b.app.yes.store(true, Ordering::SeqCst);
    let some = |app: &str| ControlRow {
        enabled: true,
        apps: Some(vec![app.into()]),
        ..NO_CONTROL
    };
    let off = ControlRow {
        enabled: false,
        ..some("com.a")
    };
    change(&b, ControlOp::Set(some("com.a"))).await;
    b.app.thinking.store(true, Ordering::SeqCst);
    let host = "/remote-work/host";
    let ask = call(
        &b,
        As::Person,
        "PUT",
        host,
        r#"{"control_apps":["com.a","com.b"]}"#,
    );
    let meanwhile = async {
        soon("the question", || b.app.did("confirm") == 1).await;
        change(&b, ControlOp::Set(off.clone())).await;
        b.app.thinking.store(false, Ordering::SeqCst);
    };
    let ((status, text), ()) = tokio::join!(ask, meanwhile);
    assert_eq!(status, 409, "{text}");
    assert_eq!(b.rw.store.control().await, off);

    // Stop, pressed while macOS asks whether to end the last one.
    change(&b, ControlOp::Set(some("com.a"))).await;
    b.rw.screens.stop().await.unwrap();
    b.app.thinking.store(true, Ordering::SeqCst);
    let allow = call(
        &b,
        As::Person,
        "POST",
        "/remote-work/host/control/allow",
        "",
    );
    let meanwhile = async {
        soon("the question", || b.app.did("confirm") == 2).await;
        b.rw.screens.stop().await.unwrap();
        b.app.thinking.store(false, Ordering::SeqCst);
    };
    let ((status, text), ()) = tokio::join!(allow, meanwhile);
    assert_eq!(status, 409, "{text}");
    assert!(control_view(&b).await.stopped);
}

/// Any program of this person can write to the database. It gets no control that
/// way, and the person learns of it.
#[tokio::test]
async fn settings_written_by_another_program_turn_control_off() {
    let some = ControlRow {
        enabled: true,
        apps: Some(vec!["com.a".into()]),
        ..NO_CONTROL
    };
    for (what, tamper) in [
        (
            "everything",
            "UPDATE remote_work_host SET control_apps = NULL",
        ),
        ("unlocked", "UPDATE remote_work_host SET control_relock = 0"),
        ("no code", "UPDATE remote_work_host SET control_code = NULL"),
        (
            "a computer",
            "INSERT OR IGNORE INTO remote_control_clients (id, name, token_hash, created_at, last_seen_at, \
             code) SELECT 'x', name, 'x', created_at, last_seen_at, code \
             FROM remote_control_clients",
        ),
        (
            "a token",
            "UPDATE remote_control_clients SET token_hash = 'x'",
        ),
    ] {
        let (a, b, computer) = two().await;
        b.host.quiet.store(true, Ordering::SeqCst);
        change(&b, ControlOp::Set(some.clone())).await;
        assert!(!control_view(&b).await.changed_outside, "{what}");
        sql(&b, tamper).await;
        let view = control_view(&b).await;
        assert_eq!(
            (view.enabled, view.changed_outside),
            (false, true),
            "{what}"
        );
        assert!(a
            .rw
            .screens
            .open_there(&computer, true, "u1")
            .await
            .is_err());
        assert_eq!(b.app.did("start"), 0, "{what}");
        // Nor does a change bless it that needs no yes.
        b.rw.screens.stop().await.unwrap();
        let host = "/remote-work/host";
        assert!(control_view(&b).await.changed_outside, "{what}");
        let less = r#"{"control_apps":["com.a"]}"#;
        assert_eq!(call(&b, As::Person, "PUT", host, less).await.0, 200);
        assert!(!control_view(&b).await.enabled, "{what}");
        assert!(a
            .rw
            .screens
            .open_there(&computer, true, "u1")
            .await
            .is_err());
        sql(&b, tamper).await;
        assert!(control_view(&b).await.changed_outside, "{what}");

        // Turned on again: with the yes, and without the computers.
        let on = r#"{"control_enabled":true}"#;
        assert_eq!(call(&b, As::Person, "PUT", host, on).await.0, 403);
        assert!(control_view(&b).await.changed_outside, "{what}");
        b.app.yes.store(true, Ordering::SeqCst);
        let (status, text) = call(&b, As::Person, "PUT", host, on).await;
        assert_eq!(status, 200, "{what}: {text}");
        let view = control_view(&b).await;
        assert_eq!(
            (view.enabled, view.changed_outside),
            (true, false),
            "{what}"
        );
        assert_eq!(count(&b, CONTROLLERS).await, 0, "{what}");
        assert!(!restarted(&b).seal.look().await.clients.iter().any(|_| true));
    }
}

/// Codes and all: what was once allowed does not come back with a copy of it.
#[tokio::test]
async fn an_older_state_put_back_counts_no_more() {
    for how in ["off", "stop", "removed"] {
        let (a, b, computer) = two().await;
        b.host.quiet.store(true, Ordering::SeqCst);
        sql(&b, "CREATE TABLE h AS SELECT * FROM remote_work_host").await;
        sql(&b, "CREATE TABLE c AS SELECT * FROM remote_control_clients").await;
        let client = b.rw.store.clients().await.unwrap().remove(0).id;
        match how {
            "off" => change(&b, ControlOp::Set(NO_CONTROL)).await,
            "stop" => b.rw.screens.stop().await.unwrap(),
            _ => drop(b.rw.remove_client(&client).await.unwrap()),
        }
        sql(&b, "DELETE FROM remote_work_host").await;
        sql(&b, "INSERT INTO remote_work_host SELECT * FROM h").await;
        sql(&b, "DELETE FROM remote_control_clients").await;
        sql(&b, "INSERT INTO remote_control_clients SELECT * FROM c").await;
        for rw in [b.rw.clone(), restarted(&b)] {
            let now = rw.seal.look().await;
            assert_eq!(now.trust, crate::seal::Trust::Changed, "{how}");
            assert!(!now.row.enabled, "{how}");
        }
        assert!(a
            .rw
            .screens
            .open_there(&computer, true, "u1")
            .await
            .is_err());
    }
}

#[tokio::test]
async fn less_control_needs_no_keychain() {
    let (a, b, computer) = two().await;
    b.host.quiet.store(true, Ordering::SeqCst);
    b.app.yes.store(true, Ordering::SeqCst);
    let open = || a.rw.screens.open_there(&computer, false, "u1");
    open().await.unwrap();
    b.secrets.answers(false);
    b.rw.screens.stop().await.unwrap();
    let (last, _) = b.app.last();
    assert_eq!(b.app.did(&format!("stop {last}")), 1);
    assert!(b.rw.store.control().await.stopped);
    let err = open().await.unwrap_err();
    assert!(err.to_string().contains("pressed Stop"), "{err}");
    // More needs it.
    let allow = "/remote-work/host/control/allow";
    let (status, text) = call(&b, As::Person, "POST", allow, "").await;
    assert!(
        status == 502 && text.contains("Keychain"),
        "{status} {text}"
    );
    assert!(control_view(&b).await.stopped);

    // A daemon that starts now cannot tell, so nobody gets in. Off works.
    let next = restarted(&b);
    let now = next.seal.look().await;
    assert_eq!(now.trust, crate::seal::Trust::NoKeychain);
    let view = next.screens.view().await;
    assert!(view.no_keychain && view.enabled && view.stopped && !view.changed_outside);
    let off = crate::screen::ControlChange {
        enabled: Some(false),
        ..Default::default()
    };
    assert!(!next.screens.set(off, "u1").await.unwrap().enabled);
    assert!(!b.rw.store.control().await.enabled);

    // It answers again: nothing looks changed, and it is all as the person left it.
    b.secrets.answers(true);
    let after = restarted(&b).seal.look().await;
    assert_eq!(after.trust, crate::seal::Trust::Good);
    assert!(!after.row.enabled && after.row.stopped);
    assert_eq!(after.clients.len(), 1);
}

/// The app names the session it showed, or none when a person pressed Stop in its
/// menu before there was one. The one that opens at that moment is another, and
/// must not go on.
#[tokio::test]
async fn a_stop_ends_the_session_that_is_just_opening() {
    for how in ["an older one", "", "otto"] {
        let (a, b, computer) = two().await;
        b.app.slow.store(true, Ordering::SeqCst);
        let open = a.rw.screens.open_there(&computer, false, "u1");
        let stop = async {
            soon("the start", || b.app.did("start") == 1).await;
            match how {
                "otto" => b.rw.screens.stop().await.unwrap(),
                session => {
                    let session = session.into();
                    b.app.say(AppEvent::Stopped { session }).await;
                    let (id, _) = b.app.last();
                    let stop = format!("stop {id}");
                    soon("the end of it", || b.app.did(&stop) == 1).await;
                }
            }
            b.app.slow.store(false, Ordering::SeqCst);
        };
        let (opened, ()) = tokio::join!(open, stop);
        assert!(opened.is_err(), "{how}");
        // Again once it listens: the first word may have come too early.
        let (id, _) = b.app.last();
        assert_eq!(b.app.did(&format!("stop {id}")), 2, "{how}");
        assert!(control_view(&b).await.session.is_none());
        assert_eq!(a.app.did("grant"), 0);
        let err = a.rw.screens.open_there(&computer, false, "u1").await;
        let err = err.err().unwrap().to_string();
        assert!(err.contains("pressed Stop"), "{how}: {err}");
    }

    // Before the app was even told to listen: it still opens.
    let (a, b, computer) = two().await;
    *b.app.here.lock().unwrap() = None;
    b.app.comes.store(true, Ordering::SeqCst);
    b.app.slow.store(true, Ordering::SeqCst);
    let open = a.rw.screens.open_there(&computer, false, "u1");
    let stop = async {
        soon("the app", || b.app.did("wake") == 1).await;
        let session = String::new();
        b.app.say(AppEvent::Stopped { session }).await;
        b.app.slow.store(false, Ordering::SeqCst);
    };
    let (opened, ()) = tokio::join!(open, stop);
    let err = opened.err().unwrap().to_string();
    assert!(err.contains("pressed Stop"), "{err}");
    assert_eq!((b.app.did("start"), a.app.did("grant")), (0, 0));
}

#[tokio::test]
async fn a_mac_that_is_turned_off_is_not_one_that_forgot_this_one() {
    let (a, b, _) = two().await;
    let listed = || async { a.rw.control.computers().await.unwrap().remove(0) };
    change(&b, ControlOp::Set(NO_CONTROL)).await;
    let off = listed().await;
    assert_eq!(off.state, ComputerState::Online);
    assert_eq!(off.status.unwrap().max_jobs, 0);
    let control = off.control.unwrap();
    assert_eq!((control.allowed, control.state), (true, ControlState::Off));
    let client = b.rw.store.clients().await.unwrap().remove(0).id;
    b.rw.remove_client(&client).await.unwrap();
    assert_eq!(listed().await.state, ComputerState::Refused);
}

#[tokio::test]
async fn a_mac_in_the_tailnet_is_found_by_its_certificate() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    let port = b.host.listener.as_ref().unwrap().port;
    *a.host.macs.lock().unwrap() = vec![
        ("studio".into(), "127.0.0.1".parse().unwrap()),
        // Nobody has this address.
        ("gone".into(), "192.0.2.1".parse().unwrap()),
    ];
    let began = std::time::Instant::now();
    let found = a.rw.in_tailnet(port).await;
    assert!(began.elapsed() < Duration::from_secs(2));
    let pins = Pins::of_pem(&b.host.listener().unwrap().certificate_pem).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].fingerprint.as_ref(), Some(&pins.cert));
    assert_eq!(found[0].addresses, std::slice::from_ref(&b.address));

    // Found on this network as well: one row, that way first. Another Mac of
    // the same name stays another Mac.
    let near = crate::types::Nearby {
        address: "https://studio.local:7701".into(),
        addresses: vec!["https://studio.local:7701".into()],
        name: "Studio".into(),
        ..found[0].clone()
    };
    let other = crate::types::Nearby {
        fingerprint: None,
        ..near.clone()
    };
    let all = crate::one_each(vec![near, other, found[0].clone()]);
    assert_eq!(all.len(), 2);
    assert_eq!(
        (all[0].name.as_str(), &all[0].address),
        ("Studio", &all[0].addresses[0])
    );
    assert_eq!(all[0].addresses, ["https://studio.local:7701", &b.address]);
}

/// The rows of computers that may run commands are not all sealed. Another
/// token written there under the id of a Mac that may control is not that Mac.
#[tokio::test]
async fn another_token_under_the_id_of_an_allowed_mac_controls_nothing() {
    let both = Rights {
        work: true,
        control: true,
    };
    for rights in [CONTROL, both] {
        let (a, b) = (otto("Laptop").await, otto("Studio").await);
        let_control(&b).await;
        a.app.allow(all_allowed());
        let computer = pair_for(&a, &b, &b.address, rights).await;
        let token = ident::new_token();
        sqlx::query(
            "INSERT INTO remote_work_clients (id, name, token_hash, created_at, last_seen_at) \
             SELECT id, name, ?1, created_at, last_seen_at FROM remote_control_clients WHERE true \
             ON CONFLICT(id) DO UPDATE SET token_hash = ?1",
        )
        .bind(ident::sha256_hex(token.as_bytes()))
        .execute(&b.pool)
        .await
        .unwrap();
        let place = crate::keys::token_ref(&computer);
        let keep = |token: &str| {
            let mut all = a.secrets.0.lock().unwrap();
            all.insert(place.clone(), token.to_string()).unwrap()
        };
        let own = keep(&token);
        let open = || a.rw.screens.open_there(&computer, true, "u1");
        let err = open().await.unwrap_err();
        assert!(err.to_string().contains("does not let this Mac"), "{err}");
        let told = a.rw.control.computers().await.unwrap().remove(0).control;
        assert!(!told.unwrap().allowed);
        assert_eq!(b.app.did("start"), 0);
        // The Mac the person allowed still is.
        keep(&own);
        open().await.unwrap();
    }
}

/// A Mac that ran commands gets the right to control only while its row is as
/// its pairing wrote it.
#[tokio::test]
async fn control_is_given_to_the_mac_that_was_paired() {
    let both = r#"{"can_control":true}"#;
    let swap = "UPDATE remote_work_clients SET token_hash = 'x'";
    for (what, tamper, late) in [
        ("as it was", "SELECT 1", false),
        ("another token", swap, false),
        (
            "another name",
            "UPDATE remote_work_clients SET name = 'x'",
            false,
        ),
        (
            "an older build",
            "UPDATE remote_work_clients SET code = NULL",
            false,
        ),
        ("changed while macOS asks", swap, true),
    ] {
        let (a, b) = (otto("Laptop").await, otto("Studio").await);
        turn_on(&b).await;
        let_control(&b).await;
        a.app.allow(all_allowed());
        let computer = pair(&a, &b, &b.address).await;
        b.app.yes.store(true, Ordering::SeqCst);
        if !late {
            sql(&b, tamper).await;
        }
        let client = b.rw.store.clients().await.unwrap().remove(0).id;
        let path = format!("/remote-work/host/clients/{client}");
        let waits = b.rw.screens.pause.lock().await;
        let person = async {
            if late {
                soon("the question", || b.app.did("confirm") == 1).await;
                sql(&b, tamper).await;
            }
            drop(waits);
        };
        let ((status, text), ()) = tokio::join!(call(&b, As::Person, "PATCH", &path, both), person);
        if what == "as it was" {
            assert_eq!(status, 200, "{text}");
            assert_eq!(count(&b, CONTROLLERS).await, 1);
            a.rw.screens
                .open_there(&computer, false, "u1")
                .await
                .unwrap();
            // Taken and given again: it is still the same Mac.
            let none = r#"{"can_control":false}"#;
            assert_eq!(call(&b, As::Person, "PATCH", &path, none).await.0, 200);
            assert_eq!(call(&b, As::Person, "PATCH", &path, both).await.0, 200);
            continue;
        }
        assert_eq!(status, 409, "{what}: {text}");
        assert!(text.contains("add it again"), "{what}: {text}");
        assert_eq!(b.app.did("confirm"), usize::from(late), "{what}");
        assert_eq!(count(&b, CONTROLLERS).await, 0, "{what}");
        assert!(b.rw.store.may_work(&client).await.unwrap(), "{what}");
        if what == "an older build" {
            let there = remote(&a, &computer).await.status().await.unwrap().0;
            assert!(there.work.max_jobs > 0, "it runs commands as before");
            // The way out the answer names.
            pair_for(&a, &b, &b.address, CONTROL).await;
            assert_eq!(count(&b, CONTROLLERS).await, 1);
        }
    }
}

/// A Mac that may only control gets commands, and loses control: it is still
/// the one the person allowed.
#[tokio::test]
async fn a_right_moves_with_the_mac_it_was_given_to() {
    let (_a, b, _) = two().await;
    b.app.yes.store(true, Ordering::SeqCst);
    turn_on(&b).await;
    let client = b.rw.store.clients().await.unwrap().remove(0).id;
    let path = format!("/remote-work/host/clients/{client}");
    for body in [
        r#"{"can_work":true}"#,
        r#"{"can_control":false}"#,
        r#"{"can_control":true}"#,
    ] {
        let (status, text) = call(&b, As::Person, "PATCH", &path, body).await;
        assert_eq!(status, 200, "{body}: {text}");
    }
    assert_eq!(count(&b, CONTROLLERS).await, 1);
}

/// Between the look at the settings and the new codes there is the Keychain. What
/// another program writes in that time gets no codes.
#[tokio::test]
async fn what_is_written_meanwhile_gets_no_codes() {
    let plant = "INSERT INTO remote_control_clients \
                 (id, name, token_hash, created_at, last_seen_at) \
                 SELECT 'x', name, 'x', created_at, last_seen_at FROM remote_control_clients";
    let row = |relock| ControlRow {
        enabled: true,
        relock,
        ..NO_CONTROL
    };
    let (_a, b, _) = two().await;
    let open = b.rw.seal.open().await.unwrap();
    sql(&b, plant).await;
    let err = open.write(ControlOp::Set(row(false))).await.err().unwrap();
    assert!(err.to_string().contains("changed meanwhile"), "{err}");
    assert!(b.rw.store.control().await.relock, "nothing was saved");
    assert!(control_view(&b).await.changed_outside);

    // Less works whatever was written, and blesses nothing.
    let (_a, b, _) = two().await;
    let open = b.rw.seal.open().await.unwrap();
    sql(&b, plant).await;
    assert!(open.write(ControlOp::Stopped(true)).await.unwrap().done);
    let view = control_view(&b).await;
    assert!(view.stopped && view.changed_outside);
}

/// A program that can write to the database cannot choose which secret is sent,
/// nor where a token goes.
#[tokio::test]
async fn a_row_names_no_secret_and_moves_no_token() {
    let state = |o: &Otto| {
        let control = o.rw.control.clone();
        async move { control.computers().await.unwrap().remove(0).state }
    };
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let computer = pair(&a, &b, &b.address).await;
    let place = crate::keys::token_ref(&computer);
    let seal = crate::seal::KEY.to_string();
    let put = |name: &str, value: &str| {
        let mut all = a.secrets.0.lock().unwrap();
        all.insert(name.to_string(), value.to_string())
    };
    put(&seal, "the key of the codes");
    sql(
        &a,
        "UPDATE remote_work_computers SET token_ref = 'remote-control-seal'",
    )
    .await;
    assert_eq!(
        state(&a).await,
        ComputerState::Online,
        "its own token is used"
    );

    // What is no token of a computer is not sent as one.
    let token = put(&place, "the key of the codes").unwrap();
    let row = a.rw.store.computer(&computer).await.unwrap().unwrap();
    assert!(a.rw.control.remote(&row).await.is_err());
    put(&place, &token);

    // To another server, with everything the row knows of it.
    let other = otto("Other").await;
    turn_on(&other).await;
    let pins = Pins::of_pem(&other.host.listener().unwrap().certificate_pem).unwrap();
    sqlx::query("UPDATE remote_work_computers SET address = ?, cert_pin = ?, key_pin = ?")
        .bind(&other.address)
        .bind(&pins.cert)
        .bind(&pins.key)
        .execute(&a.pool)
        .await
        .unwrap();
    assert_eq!(state(&a).await, ComputerState::IdentityChanged);

    // Removed, it takes its own secrets along and no other.
    a.rw.remove_computer(&computer).await.unwrap();
    let left: Vec<String> = a.secrets.0.lock().unwrap().keys().cloned().collect();
    assert_eq!(left, [seal]);
}

/// The code, the name and the address a person compares come from the request
/// itself, not from the database.
#[tokio::test]
async fn the_person_is_shown_the_request_that_came_in() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let asking = a.rw.ask(&b.address, None, None, "u1").await.unwrap();
    sql(
        &b,
        "UPDATE remote_work_pairings SET code = '000000', client_name = 'x', peer_ip = 'x'",
    )
    .await;
    sql(
        &b,
        "INSERT INTO remote_work_pairings (id, client_name, peer_ip, commitment, nonce, code, \
         status, created_at, expires_at) \
         VALUES ('0', 'x', 'x', 'x', 'x', '000000', 'waiting', '2026', '9999')",
    )
    .await;
    let pending = b.rw.host_view(true).await.unwrap().pending;
    assert_eq!(pending.len(), 1);
    let shown = (&pending[0].code, &pending[0].name, &pending[0].peer_ip);
    assert_eq!(
        shown,
        (
            &asking.code,
            &"Laptop".to_string(),
            &"127.0.0.1".to_string()
        )
    );
}

/// Nor does what the rest of Otto reads by a name from its own rows.
#[tokio::test]
async fn the_rest_of_otto_has_no_such_secrets() {
    use otto_core::secrets::{delete_async, get_async, put_async};
    let all: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    let others = crate::keys::for_others(all.clone());
    let token = crate::keys::token_ref("m1");
    let key = crate::keys::key_ref("m1");
    for name in [crate::seal::KEY, crate::seal::WORK_KEY, &token, &key] {
        put_async(&all, name, "secret").await.unwrap();
        for name in [name.to_string(), name.to_uppercase(), format!(" {name}")] {
            assert_eq!(get_async(&others, &name).await.unwrap(), None);
            assert!(put_async(&others, &name, "x").await.is_err());
            delete_async(&others, &name).await.unwrap();
        }
        let kept = get_async(&all, name).await.unwrap();
        assert_eq!(kept.as_deref(), Some("secret"), "{name}");
    }
    put_async(&others, "git-1", "x").await.unwrap();
    assert_eq!(
        get_async(&others, "git-1").await.unwrap().as_deref(),
        Some("x")
    );
    delete_async(&others, "git-1").await.unwrap();
    assert_eq!(get_async(&all, "git-1").await.unwrap(), None);
}

/// Paired by an older Otto: the key is taken from the list once, and never again.
#[tokio::test]
async fn an_older_pairing_gets_its_key_once() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let computer = pair(&a, &b, &b.address).await;
    let place = crate::keys::key_ref(&computer);
    let own = a.secrets.0.lock().unwrap().remove(&place).unwrap();
    let state = || async { a.rw.control.computers().await.unwrap().remove(0).state };
    assert_eq!(state().await, ComputerState::Online);
    assert_eq!(a.secrets.0.lock().unwrap().get(&place), Some(&own));
    sql(&a, "UPDATE remote_work_computers SET key_pin = 'x'").await;
    assert_eq!(state().await, ComputerState::IdentityChanged);
    assert_eq!(a.secrets.0.lock().unwrap().get(&place), Some(&own));
}

/// A request to be let in is not in the database, and a restart ends it.
#[tokio::test]
async fn a_request_is_over_with_the_daemon() {
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    a.rw.ask(&b.address, None, None, "u1").await.unwrap();
    let id = asks(&b);
    let rows = "SELECT COUNT(*) FROM remote_work_pairings";
    assert_eq!(count(&b, rows).await, 0);
    let next = restarted(&b);
    assert!(next.host_view(true).await.unwrap().pending.is_empty());
    assert!(!next.asked.answer(&id, Some(CONTROL)));
}

/// When its row cannot be written the token is not lost: the other Mac asks
/// again, and gets one.
#[tokio::test]
async fn a_token_that_could_not_be_kept_is_asked_for_again() {
    let b = otto("Studio").await;
    let_control(&b).await;
    let nonce = ident::random_hex();
    let here: IpAddr = "127.0.0.1".parse().unwrap();
    let start = crate::types::PairStart {
        name: "Laptop".into(),
        commitment: ident::sha256_hex(nonce.as_bytes()),
    };
    let pairing_id = b.rw.asked.start(start, here).await.unwrap().pairing_id;
    let reveal = crate::types::PairReveal {
        pairing_id: pairing_id.clone(),
        nonce,
    };
    let poll_secret = b.rw.asked.reveal(reveal, here).await.unwrap().poll_secret;
    assert!(b.rw.asked.answer(&pairing_id, Some(CONTROL)));
    let poll = || crate::types::PairPoll {
        pairing_id: pairing_id.clone(),
        poll_secret: poll_secret.clone(),
    };
    sql(&b, STOP).await;
    assert!(b.rw.asked.poll(poll(), here).await.is_err());
    assert_eq!(count(&b, CONTROLLERS).await, 0);
    sql(&b, "DROP TRIGGER stop").await;
    let (one, two) = tokio::join!(b.rw.asked.poll(poll(), here), b.rw.asked.poll(poll(), here));
    let tokens = [one, two].map(|p| p.ok().and_then(|p| p.token));
    assert_eq!(tokens.iter().flatten().count(), 1);
    assert_eq!(count(&b, CONTROLLERS).await, 1);
}

/// Otto ends before the new codes are in the database.
const STOP: &str = "CREATE TRIGGER stop BEFORE UPDATE OF control_code ON remote_work_host \
                    BEGIN SELECT RAISE(ABORT, 'stop'); END";

async fn keep_a_copy(o: &Otto) {
    sql(o, "DROP TABLE IF EXISTS h").await;
    sql(o, "DROP TABLE IF EXISTS c").await;
    sql(o, "CREATE TABLE h AS SELECT * FROM remote_work_host").await;
    sql(o, "CREATE TABLE c AS SELECT * FROM remote_control_clients").await;
}

async fn put_back(o: &Otto) {
    sql(o, "DELETE FROM remote_work_host").await;
    sql(o, "INSERT INTO remote_work_host SELECT * FROM h").await;
    sql(o, "DELETE FROM remote_control_clients").await;
    sql(o, "INSERT INTO remote_control_clients SELECT * FROM c").await;
}

fn relock(relock: bool) -> ControlOp {
    ControlOp::Set(ControlRow {
        enabled: true,
        relock,
        ..NO_CONTROL
    })
}

/// Wherever Otto ends between the key and the codes, the computers stay allowed;
/// and once the new codes are there, the state before them is over.
#[tokio::test]
async fn a_stop_between_the_key_and_the_codes_costs_nothing() {
    use crate::seal::Trust;
    // After the key, before the codes.
    let (_a, b, _) = two().await;
    sql(&b, STOP).await;
    let open = b.rw.seal.open().await.unwrap();
    assert!(open.write(relock(false)).await.is_err());
    sql(&b, "DROP TRIGGER stop").await;
    keep_a_copy(&b).await;
    let now = restarted(&b).seal.look().await;
    assert_eq!((now.trust, now.clients.len()), (Trust::Good, 1));
    assert!(now.row.relock, "it was not done");
    // That start made codes of its own.
    put_back(&b).await;
    assert_eq!(restarted(&b).seal.look().await.trust, Trust::Changed);

    // After the codes, before the old key is gone.
    let (_a, b, _) = two().await;
    keep_a_copy(&b).await;
    b.secrets.takes(1);
    let open = b.rw.seal.open().await.unwrap();
    assert!(open.write(relock(false)).await.unwrap().done);
    b.secrets.takes_all();
    sql(&b, "CREATE TABLE new AS SELECT * FROM remote_work_host").await;
    sql(
        &b,
        "CREATE TABLE newc AS SELECT * FROM remote_control_clients",
    )
    .await;
    // This daemon knows that it is done.
    put_back(&b).await;
    assert_eq!(b.rw.seal.look().await.trust, Trust::Changed);
    sql(&b, "DELETE FROM remote_work_host").await;
    sql(&b, "INSERT INTO remote_work_host SELECT * FROM new").await;
    sql(&b, "DELETE FROM remote_control_clients").await;
    sql(&b, "INSERT INTO remote_control_clients SELECT * FROM newc").await;
    let now = restarted(&b).seal.look().await;
    assert_eq!((now.trust, now.clients.len()), (Trust::Good, 1));
    assert!(!now.row.relock, "it was done");
    put_back(&b).await;
    assert_eq!(restarted(&b).seal.look().await.trust, Trust::Changed);
}

/// The key before is good for what was left when the new one was made, not for
/// what was taken back just before.
#[tokio::test]
async fn the_key_before_brings_nothing_back() {
    use crate::seal::Trust;
    let (_a, b, _) = two().await;
    let c = otto("Mini").await;
    pair_for(&c, &b, &b.address, CONTROL).await;
    keep_a_copy(&b).await;
    let all = b.rw.store.clients().await.unwrap();
    let gone = all.iter().find(|c| c.name == "Mini").unwrap();
    // Removed, and Otto ends while it makes the new codes.
    sql(&b, STOP).await;
    b.rw.remove_client(&gone.id).await.unwrap();
    sql(&b, "DROP TRIGGER stop").await;
    sql(
        &b,
        "CREATE TABLE nc AS SELECT * FROM remote_control_clients",
    )
    .await;
    let key = b.secrets.0.lock().unwrap()[crate::seal::KEY].clone();
    put_back(&b).await;
    assert_eq!(restarted(&b).seal.look().await.trust, Trust::Changed);
    assert_eq!(b.secrets.0.lock().unwrap()[crate::seal::KEY], key);
    sql(&b, "DELETE FROM remote_control_clients").await;
    sql(&b, "INSERT INTO remote_control_clients SELECT * FROM nc").await;
    let now = restarted(&b).seal.look().await;
    assert_eq!((now.trust, now.clients.len()), (Trust::Good, 1));
}

/// A key that arrives when nobody waits for it any more, and after less was
/// allowed without one.
#[tokio::test]
async fn a_key_that_arrives_late_costs_nothing() {
    use crate::seal::Trust;
    let (_a, b, _) = two().await;
    let more = Rights {
        work: true,
        control: true,
    };
    let c = otto("Mini").await;
    pair_for(&c, &b, &b.address, more).await;
    keep_a_copy(&b).await;
    b.secrets.is_late(true);
    let open = b.rw.seal.open().await.unwrap();
    let err = open.write(relock(false)).await.err().unwrap();
    assert!(err.to_string().contains("Keychain"), "{err}");
    let all = b.rw.store.clients().await.unwrap();
    let gone = all.iter().find(|c| c.name == "Mini").unwrap();
    b.rw.remove_client(&gone.id).await.unwrap();
    let key = || b.secrets.0.lock().unwrap()[crate::seal::KEY].clone();
    let before = key();
    b.secrets.is_late(false);
    soon("the key", || key() != before).await;
    // The daemon that removed it does not take it back, whatever the codes say.
    sql(
        &b,
        "CREATE TABLE now AS SELECT * FROM remote_control_clients",
    )
    .await;
    put_back(&b).await;
    assert_eq!(b.rw.seal.look().await.trust, Trust::Changed);
    sql(&b, "DELETE FROM remote_control_clients").await;
    sql(&b, "INSERT INTO remote_control_clients SELECT * FROM now").await;
    let now = restarted(&b).seal.look().await;
    assert_eq!((now.trust, now.clients.len()), (Trust::Good, 1));
    put_back(&b).await;
    assert_eq!(restarted(&b).seal.look().await.trust, Trust::Changed);
}

/// Taken back while the Keychain is silent: the old row does not count again,
/// neither then nor when the Keychain answers.
#[tokio::test]
async fn what_was_taken_back_without_the_keychain_stays_so() {
    use crate::seal::Trust;
    for how in ["remove", "stop", "off"] {
        let (_a, b, _) = two().await;
        b.host.quiet.store(true, Ordering::SeqCst);
        keep_a_copy(&b).await;
        let client = b.rw.store.clients().await.unwrap().remove(0).id;
        b.secrets.answers(false);
        match how {
            "remove" => drop(b.rw.remove_client(&client).await.unwrap()),
            "stop" => b.rw.screens.stop().await.unwrap(),
            _ => change(&b, ControlOp::Set(NO_CONTROL)).await,
        }
        sql(&b, "CREATE TABLE nh AS SELECT * FROM remote_work_host").await;
        sql(
            &b,
            "CREATE TABLE nc AS SELECT * FROM remote_control_clients",
        )
        .await;
        put_back(&b).await;
        assert_eq!(b.rw.seal.look().await.trust, Trust::Changed, "{how}");
        // Without that, the next start makes the codes, and the old ones are over.
        sql(&b, "DELETE FROM remote_work_host").await;
        sql(&b, "INSERT INTO remote_work_host SELECT * FROM nh").await;
        sql(&b, "DELETE FROM remote_control_clients").await;
        sql(&b, "INSERT INTO remote_control_clients SELECT * FROM nc").await;
        b.secrets.answers(true);
        let next = restarted(&b);
        assert_eq!(next.seal.look().await.trust, Trust::Good, "{how}");
        put_back(&b).await;
        for rw in [next, restarted(&b)] {
            assert_eq!(rw.seal.look().await.trust, Trust::Changed, "{how}");
        }
    }
}

/// A session needs its row all the time, also when something else changes it.
#[tokio::test]
async fn a_session_ends_when_its_row_is_changed_or_gone() {
    for tamper in [
        "UPDATE remote_control_clients SET token_hash = 'x'",
        "UPDATE remote_control_clients SET code = NULL",
        "DELETE FROM remote_control_clients",
        "UPDATE remote_work_host SET control_apps = '[]'",
        "UPDATE remote_work_host SET control_enabled = 0",
    ] {
        let (a, b, computer) = two().await;
        b.host.quiet.store(true, Ordering::SeqCst);
        a.rw.screens
            .open_there(&computer, false, "u1")
            .await
            .unwrap();
        let (id, _) = b.app.last();
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert_eq!(b.app.did("stop"), 0, "nothing is wrong with it");
        sql(&b, tamper).await;
        let stop = format!("stop {id}");
        soon(tamper, || b.app.did(&stop) == 1).await;
        assert!(control_view(&b).await.session.is_none());
    }
}

/// What a token does here it does to its own rows: not to those of the Mac whose
/// id it was written under.
#[tokio::test]
async fn a_token_closes_and_leaves_only_for_itself() {
    let (a, b, computer) = two().await;
    turn_on(&b).await;
    a.rw.screens
        .open_there(&computer, false, "u1")
        .await
        .unwrap();
    let (session, _) = b.app.last();
    let own = b.rw.store.clients().await.unwrap().remove(0);
    let other = crate::store::ClientRow {
        token_hash: "x".into(),
        ..own.clone()
    };
    b.rw.screens.close_here(&other, &session);
    assert_eq!(b.app.did("stop"), 0);
    assert!(b.rw.leave_client(&other).await.is_err());
    assert_eq!((b.app.did("stop"), count(&b, CONTROLLERS).await), (0, 1));
    b.rw.screens.close_here(&own, &session);
    assert_eq!(b.app.did("stop"), 1);
    b.rw.leave_client(&own).await.unwrap();
    assert_eq!(count(&b, CONTROLLERS).await, 0);
}

/// A row that comes and goes between the looks at the database does not stand
/// for the person's yes.
#[tokio::test]
async fn a_row_that_comes_and_goes_gives_no_control() {
    let plant = "INSERT INTO remote_control_clients \
                 (id, name, token_hash, created_at, last_seen_at) \
                 SELECT id, name, token_hash, created_at, last_seen_at FROM remote_work_clients";
    let gone = "DELETE FROM remote_control_clients";
    let (a, b) = (otto("Laptop").await, otto("Studio").await);
    turn_on(&b).await;
    let_control(&b).await;
    pair(&a, &b, &b.address).await;
    let client = b.rw.store.clients().await.unwrap().remove(0).id;
    let path = format!("/remote-work/host/clients/{client}");
    let pause = &b.rw.screens.pause;
    sql(&b, plant).await;
    let mut waits = pause.lock().await;
    let person = call(&b, As::Person, "PATCH", &path, r#"{"can_control":true}"#);
    let program = async {
        // Before the settings are judged, before the list is read, and after it.
        for next in [gone, plant, gone] {
            tokio::time::sleep(Duration::from_millis(500)).await;
            sql(&b, next).await;
            drop(waits);
            waits = pause.lock().await;
        }
        drop(waits);
    };
    let ((status, text), ()) = tokio::join!(person, program);
    assert_eq!(count(&b, CONTROLLERS).await, 0, "{status} {text}");
    assert_eq!(status, 409, "{text}");
    assert_eq!(b.app.did("confirm"), 0);
}

const JUNK: &str = "INSERT INTO remote_control_clients \
                    (id, name, token_hash, created_at, last_seen_at) \
                    VALUES ('junk', 'x', 'junk', '2026', '2026')";

/// What a person takes back while the settings are not as they left them does not
/// come back when the rest looks right again.
#[tokio::test]
async fn what_was_taken_back_from_changed_settings_stays_so() {
    use crate::seal::Trust;
    for (how, meanwhile) in [
        ("remove", false),
        ("stop", false),
        ("off", false),
        ("remove", true),
        ("stop", true),
        ("off", true),
    ] {
        let (_a, b, _) = two().await;
        keep_a_copy(&b).await;
        let client = b.rw.store.clients().await.unwrap().remove(0).id;
        let key = || b.secrets.0.lock().unwrap()[crate::seal::KEY].clone();
        let before = key();
        let op = match how {
            "remove" => ControlOp::Remove(client, None),
            "stop" => ControlOp::Stopped(true),
            _ => ControlOp::Set(NO_CONTROL),
        };
        if !meanwhile {
            sql(&b, JUNK).await;
        }
        let open = b.rw.seal.open().await.unwrap();
        if meanwhile {
            sql(&b, JUNK).await;
        }
        assert!(open.write(op).await.unwrap().done);
        for _ in 0..50 {
            if key() != before {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        put_back(&b).await;
        for (who, rw) in [("this", b.rw.clone()), ("next", restarted(&b))] {
            let trust = rw.seal.look().await.trust;
            assert_eq!(trust, Trust::Changed, "{how} {meanwhile} {who}");
        }
    }
}

/// Nor does taking back wait for the Keychain then.
#[tokio::test]
async fn taking_back_from_changed_settings_needs_no_keychain() {
    use crate::seal::Trust;
    for silent in [true, false] {
        let (_a, b, _) = two().await;
        keep_a_copy(&b).await;
        let client = b.rw.store.clients().await.unwrap().remove(0).id;
        let key = || b.secrets.0.lock().unwrap()[crate::seal::KEY].clone();
        let before = key();
        sql(&b, JUNK).await;
        assert_eq!(b.rw.seal.look().await.trust, Trust::Changed);
        b.secrets.answers(!silent);
        b.secrets.is_late(!silent);
        let began = std::time::Instant::now();
        b.rw.remove_client(&client).await.unwrap();
        assert!(began.elapsed() < Duration::from_secs(2));
        put_back(&b).await;
        assert_eq!(b.rw.seal.look().await.trust, Trust::Changed);
        if !silent {
            // It arrives after all.
            b.secrets.is_late(false);
            soon("the key", || key() != before).await;
            assert_eq!(restarted(&b).seal.look().await.trust, Trust::Changed);
        }
    }
}
