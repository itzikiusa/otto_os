//! The daemon's end of `<data dir>/desktop.sock` (otto_screen_link::desktop):
//! how otto-remote-work tells Otto's desktop app what to do with the screen of
//! this Mac, and of another one.
//!
//! Who may connect: a program of this user, and when the daemon itself carries a
//! certificate, only Otto.app with the same one. What goes over this socket (a
//! session's key, "the person said yes") must not go to, or come from, any other
//! program. One app at a time: the newest wins.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use otto_core::auth::BoxFuture;
use otto_core::{new_id, Error, Result};
use otto_remote_work::screen::{AppEvent, AppEvents, DesktopApp, GrantScreen, StartScreen};
use otto_screen_link::desktop::{Ask, FromApp, Permissions, ToApp, MAX_LINE, SOCKET};
use otto_screen_link::PROTOCOL;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

const APP_ID: &str = "com.otto.app";
/// The first line must come within this time.
const HELLO: Duration = Duration::from_secs(5);
/// An app that does not take a line for this long is gone.
const WRITE: Duration = Duration::from_secs(10);
/// How long the app has to start and say Hello.
const WAKE: Duration = Duration::from_secs(10);
/// How long the person has to answer macOS.
const CONFIRM: Duration = Duration::from_secs(120);
/// Lines on their way to the app, and connections that did not say Hello yet.
const QUEUE: usize = 64;
const MAX_STRANGERS: usize = 16;

/// Who may be at the other end.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Expect {
    /// A development build has no certificate to compare.
    AnyProgram,
    /// A code requirement of macOS.
    Signed(String),
    /// What this daemon is signed with cannot be read.
    Nobody,
}

struct Conn {
    number: u64,
    out: mpsc::Sender<ToApp>,
    permissions: Permissions,
    started: HashMap<String, oneshot::Sender<Result<u16>>>,
    confirms: HashMap<String, oneshot::Sender<Result<()>>>,
    /// Dropped to end the connection.
    alive: Option<oneshot::Sender<()>>,
}

pub struct DesktopLink {
    dir: PathBuf,
    expect: OnceLock<Expect>,
    conn: Mutex<Option<Conn>>,
    /// Whether an app is connected.
    here: watch::Sender<bool>,
    listening: AtomicBool,
    numbers: AtomicU64,
}

fn closed() -> Error {
    Error::Upstream("Otto was closed on this Mac. Open it and try again".into())
}

fn deaf() -> Error {
    Error::Upstream("The Otto app on this Mac does not answer. Quit it and open it again".into())
}

impl DesktopLink {
    pub fn new(data_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            dir: data_dir,
            expect: OnceLock::new(),
            conn: Mutex::default(),
            here: watch::Sender::new(false),
            listening: AtomicBool::new(false),
            numbers: AtomicU64::new(1),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Option<Conn>> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The socket, for this user only, in place of one an earlier daemon left.
    async fn bind(&self) -> io::Result<UnixListener> {
        let new = self.dir.join(format!(".d{}", std::process::id()));
        let _ = tokio::fs::remove_file(&new).await;
        let listener = UnixListener::bind(&new)?;
        // Nobody finds it before it is closed to others.
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o600)).await?;
        tokio::fs::rename(&new, self.dir.join(SOCKET)).await?;
        Ok(listener)
    }

    /// Returns when the socket cannot be used any more.
    async fn accept(self: &Arc<Self>, listener: UnixListener, to: &AppEvents) -> io::Error {
        // Dropped with this future: a daemon that stops leaves no connection.
        let mut talks = tokio::task::JoinSet::new();
        loop {
            let stream = match listener.accept().await {
                Ok((stream, _)) => stream,
                Err(e) => return e,
            };
            while talks.try_join_next().is_some() {}
            if talks.len() >= MAX_STRANGERS {
                continue;
            }
            let (me, to) = (self.clone(), to.clone());
            talks.spawn(async move {
                if let Err(why) = me.talk(stream, &to).await {
                    tracing::warn!("desktop app: connection refused: {why}");
                }
            });
        }
    }

    /// One app, from its first line to its last. An error: it never got in.
    async fn talk(
        &self,
        mut stream: UnixStream,
        to: &AppEvents,
    ) -> std::result::Result<(), String> {
        self.check(&stream).await?;
        let mut lines = Lines::default();
        let mut chunk = vec![0; 16 * 1024];
        let mut first = timeout(HELLO, async {
            loop {
                let n = stream.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    return Err("it closed before it said Hello".to_string());
                }
                let whole = lines.add(&chunk[..n]).ok_or("a line was too long")?;
                if !whole.is_empty() {
                    return Ok(whole);
                }
            }
        })
        .await
        .map_err(|_| "it did not say Hello")??
        .into_iter();
        let hello = first
            .next()
            .and_then(|l| serde_json::from_slice::<FromApp>(&l).ok());
        let Some(FromApp::Hello {
            version,
            protocol,
            permissions,
        }) = hello
        else {
            return Err("it did not say Hello".into());
        };
        if protocol != PROTOCOL {
            return Err(format!(
                "version {} speaks {protocol}, this daemon {PROTOCOL}: restart Otto",
                version.escape_default()
            ));
        }

        let number = self.numbers.fetch_add(1, Ordering::Relaxed);
        let (out, mut orders) = mpsc::channel(QUEUE);
        let (alive, mut end) = oneshot::channel::<()>();
        {
            let mut conn = self.conn();
            // The old one first, so that nothing of the new one ends with it.
            if conn.take().is_some() {
                to(AppEvent::Gone);
            }
            *conn = Some(Conn {
                number,
                out,
                permissions,
                started: HashMap::new(),
                confirms: HashMap::new(),
                alive: Some(alive),
            });
            to(AppEvent::Changed);
        }
        self.here.send_replace(true);

        for line in first {
            self.hear(number, &line, to);
        }
        loop {
            tokio::select! {
                read = stream.read(&mut chunk) => {
                    let Ok(n @ 1..) = read else { break };
                    let Some(whole) = lines.add(&chunk[..n]) else { break };
                    for line in whole {
                        self.hear(number, &line, to);
                    }
                }
                order = orders.recv() => {
                    let Some(order) = order else { break };
                    let Ok(mut line) = serde_json::to_vec(&order) else { continue };
                    line.push(b'\n');
                    if !matches!(timeout(WRITE, stream.write_all(&line)).await, Ok(Ok(()))) {
                        break;
                    }
                }
                _ = &mut end => break,
            }
        }
        let mut conn = self.conn();
        if conn.as_ref().is_some_and(|c| c.number == number) {
            *conn = None;
            self.here.send_replace(false);
            to(AppEvent::Gone);
        }
        Ok(())
    }

    /// One line of the app. Everything is told in order, and nothing of an app
    /// that another one took the place of.
    fn hear(&self, number: u64, line: &[u8], to: &AppEvents) {
        let Ok(said) = serde_json::from_slice::<FromApp>(line) else {
            return;
        };
        let mut conn = self.conn();
        let Some(c) = conn.as_mut().filter(|c| c.number == number) else {
            return;
        };
        match said {
            FromApp::Permissions { permissions } => {
                c.permissions = permissions;
                to(AppEvent::Changed);
            }
            FromApp::Started { session, port } => {
                if let Some(answer) = c.started.remove(&session) {
                    let _ = answer.send(Ok(port));
                }
            }
            FromApp::Refused { session, why } => {
                if let Some(answer) = c.started.remove(&session) {
                    let _ = answer.send(Err(Error::Upstream(why)));
                }
            }
            FromApp::Ended {
                session,
                why,
                shown,
            } => {
                if let Some(answer) = c.started.remove(&session) {
                    let _ = answer.send(Err(Error::Upstream(why.clone())));
                }
                to(AppEvent::Ended {
                    session,
                    why,
                    shown,
                });
            }
            FromApp::Stopped { session } => to(AppEvent::Stopped { session }),
            FromApp::Confirmed { id, ok, error } => {
                if let Some(answer) = c.confirms.remove(&id) {
                    let _ = answer.send(if ok {
                        Ok(())
                    } else {
                        Err(Error::Forbidden(error.unwrap_or_else(|| {
                            "nothing was changed: macOS got no yes".into()
                        })))
                    });
                }
            }
            FromApp::Hello { .. } | FromApp::Unknown => {}
        }
    }

    /// Hand a line to the app, after preparing for its answer.
    fn tell(&self, order: ToApp, prepare: impl FnOnce(&mut Conn)) -> Result<()> {
        let mut conn = self.conn();
        let c = conn.as_mut().ok_or_else(closed)?;
        prepare(c);
        c.out.try_send(order).map_err(|_| {
            // It hangs. Its own loop ends the connection, and says so.
            c.alive = None;
            deaf()
        })
    }

    // ---- who is at the other end ----------------------------------------------

    async fn check(&self, stream: &UnixStream) -> std::result::Result<(), String> {
        let uid = stream.peer_cred().map_err(|e| e.to_string())?.uid();
        if uid != rustix::process::geteuid().as_raw() {
            return Err(format!("it runs as user {uid}"));
        }
        #[cfg(target_os = "macos")]
        {
            let token = signature::audit_token(stream);
            let known = self.expect.get().cloned();
            // Both read programs from the disk.
            let (expect, ok) = tokio::task::spawn_blocking(move || {
                let expect = known.unwrap_or_else(|| expected(signature::own_certificate()));
                let ok = match &expect {
                    Expect::AnyProgram => true,
                    Expect::Signed(rule) => token.is_some_and(|t| signature::meets(&t, rule)),
                    Expect::Nobody => false,
                };
                (expect, ok)
            })
            .await
            .map_err(|e| e.to_string())?;
            let _ = self.expect.set(expect);
            if !ok {
                return Err("it is not Otto's own app".into());
            }
        }
        #[cfg(not(target_os = "macos"))]
        if self.expect.get().is_some_and(|e| *e != Expect::AnyProgram) {
            return Err("signatures are checked on macOS only".into());
        }
        Ok(())
    }
}

/// The app must carry this daemon's own certificate: both come from one
/// Otto.app. `own` is its SHA-1, the form macOS compares.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn expected(own: std::result::Result<Option<String>, i32>) -> Expect {
    match own {
        Ok(None) => Expect::AnyProgram,
        Ok(Some(leaf)) => Expect::Signed(format!(
            "identifier \"{APP_ID}\" and certificate leaf = H\"{leaf}\""
        )),
        Err(status) => {
            tracing::error!(
                status,
                "desktop app: this daemon's own signature is unreadable"
            );
            Expect::Nobody
        }
    }
}

impl DesktopApp for DesktopLink {
    fn serve(self: Arc<Self>, to: AppEvents) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let mut pause = Duration::from_secs(5);
            loop {
                let why = match self.bind().await {
                    Ok(listener) => {
                        self.listening.store(true, Ordering::SeqCst);
                        self.accept(listener, &to).await
                    }
                    Err(e) => e,
                };
                self.listening.store(false, Ordering::SeqCst);
                tracing::warn!("desktop app: the socket does not work: {why}");
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_secs(120));
            }
        })
    }

    fn state(&self) -> Option<Permissions> {
        self.conn().as_ref().map(|c| c.permissions.clone())
    }

    fn start(&self, s: StartScreen) -> BoxFuture<'_, Result<u16>> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            let id = s.session.clone();
            let order = ToApp::Start {
                session: s.session,
                key: s.key,
                client: s.client,
                client_id: s.client_id,
                apps: s.apps,
                relock: s.relock,
            };
            self.tell(order, |c| {
                // Those nobody waits for any more.
                c.started.retain(|_, answer| !answer.is_closed());
                c.started.insert(id, tx);
            })?;
            rx.await.map_err(|_| closed())?
        })
    }

    fn stop(&self, session: &str, why: &str, code: Option<&str>) {
        let order = ToApp::Stop {
            session: session.into(),
            why: why.into(),
            code: code.map(Into::into),
        };
        let _ = self.tell(order, |_| {});
    }

    fn confirm(&self, reason: &str) -> BoxFuture<'_, Result<()>> {
        let reason = reason.to_string();
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            let id = new_id();
            let order = ToApp::Confirm {
                id: id.clone(),
                reason,
            };
            self.tell(order, |c| {
                c.confirms.retain(|_, answer| !answer.is_closed());
                c.confirms.insert(id, tx);
            })?;
            timeout(CONFIRM, rx)
                .await
                .map_err(|_| Error::Forbidden("nothing was changed: nobody answered macOS".into()))?
                .map_err(|_| closed())?
        })
    }

    fn ask(&self, what: Ask) -> Result<()> {
        self.tell(ToApp::Ask { what }, |_| {})
    }

    fn grant(&self, g: GrantScreen) -> Result<()> {
        let order = ToApp::Grant {
            session: g.session,
            key: g.key,
            address: g.address,
            port: g.port,
            name: g.name,
        };
        self.tell(order, |_| {})
    }

    fn revoke(&self, session: &str, code: Option<&str>) {
        let order = ToApp::Revoke {
            session: session.into(),
            code: code.map(Into::into),
        };
        let _ = self.tell(order, |_| {});
    }

    fn wake(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            if self.state().is_some() {
                return true;
            }
            // Without the socket the app could not connect, and a throwaway
            // daemon must not open the person's own app.
            if !self.listening.load(Ordering::SeqCst) || otto_core::e2e::isolated() {
                return false;
            }
            let mut here = self.here.subscribe();
            let opened = tokio::process::Command::new("/usr/bin/open")
                .args(["-g", "-b", APP_ID])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .status();
            let came = async {
                if !opened.await.is_ok_and(|s| s.success()) {
                    return false;
                }
                here.wait_for(|here| *here).await.is_ok()
            };
            timeout(WAKE, came).await.unwrap_or(false)
        })
    }
}

/// Whole lines out of what arrives in pieces.
#[derive(Default)]
struct Lines(Vec<u8>);

impl Lines {
    /// None: a line longer than either side may send.
    fn add(&mut self, piece: &[u8]) -> Option<Vec<Vec<u8>>> {
        self.0.extend_from_slice(piece);
        let mut whole = Vec::new();
        while let Some(end) = self.0.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = self.0.drain(..=end).collect();
            line.pop();
            if line.len() > MAX_LINE {
                return None;
            }
            if !line.is_empty() {
                whole.push(line);
            }
        }
        (self.0.len() <= MAX_LINE).then_some(whole)
    }
}

/// Code signatures, asked of macOS. These calls read files: not for an async
/// thread, except [`audit_token`].
#[cfg(target_os = "macos")]
mod signature {
    use std::ffi::c_void;
    use std::os::fd::AsRawFd;
    use std::ptr::null;

    use core_foundation::array::CFArray;
    use core_foundation::base::{CFType, CFTypeRef, TCFType};
    use core_foundation::data::CFData;
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::string::{CFString, CFStringRef};
    use security_framework::certificate::SecCertificate;
    use security_framework::os::macos::code_signing::{
        Flags, GuestAttributes, SecCode, SecRequirement,
    };
    use sha1::{Digest, Sha1};

    // What security-framework does not have.
    #[link(name = "Security", kind = "framework")]
    extern "C" {
        static kSecCodeInfoCertificates: CFStringRef;
        fn SecCodeCopySigningInformation(
            code: CFTypeRef,
            flags: u32,
            information: *mut CFDictionaryRef,
        ) -> i32;
    }
    /// `kSecCSSigningInformation`: with the certificates.
    const WITH_CERTIFICATES: u32 = 1 << 1;
    /// `errSecCSUnsigned`
    const UNSIGNED: i32 = -67062;

    /// SHA-1 of the certificate this program is signed with; None when it has
    /// none (an ad-hoc or missing signature).
    pub fn own_certificate() -> std::result::Result<Option<String>, i32> {
        let code = match SecCode::for_self(Flags::NONE) {
            Ok(code) => code,
            Err(e) if e.code() == UNSIGNED => return Ok(None),
            Err(e) => return Err(e.code()),
        };
        let mut information: CFDictionaryRef = null();
        // SAFETY: a live code object, which this function takes in place of one
        // on disk, and a place for one new dictionary.
        let status = unsafe {
            SecCodeCopySigningInformation(code.as_CFTypeRef(), WITH_CERTIFICATES, &mut information)
        };
        if status == UNSIGNED {
            return Ok(None);
        }
        if status != 0 || information.is_null() {
            return Err(status);
        }
        // SAFETY: the dictionary is ours to release; its keys are strings. The
        // key is a constant of the framework.
        let (information, key) = unsafe {
            (
                CFDictionary::<CFString, CFType>::wrap_under_create_rule(information),
                CFString::wrap_under_get_rule(kSecCodeInfoCertificates),
            )
        };
        let Some(chain) = information.find(&key) else {
            return Ok(None);
        };
        let chain = chain.downcast::<CFArray>().ok_or(status)?;
        let Some(leaf) = chain.get(0) else {
            return Ok(None);
        };
        // SAFETY: this array holds certificates, the program's own first.
        let leaf = unsafe { SecCertificate::wrap_under_get_rule(leaf.cast_mut().cast()) };
        Ok(Some(hex::encode(Sha1::digest(leaf.to_der()))))
    }

    /// The process at the other end, in a form that a reused process id cannot
    /// fake.
    pub fn audit_token(socket: &impl AsRawFd) -> Option<[u8; 32]> {
        let mut token = [0u8; 32];
        let mut length = token.len() as libc::socklen_t;
        // SAFETY: an open socket and room for an audit_token_t (eight u32).
        let status = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::SOL_LOCAL,
                libc::LOCAL_PEERTOKEN,
                token.as_mut_ptr().cast::<c_void>(),
                &mut length,
            )
        };
        (status == 0 && length as usize == token.len()).then_some(token)
    }

    /// Whether the running program behind `token` satisfies `rule`, with a
    /// signature that is intact.
    pub fn meets(token: &[u8; 32], rule: &str) -> bool {
        let Ok(rule) = rule.parse::<SecRequirement>() else {
            return false;
        };
        let token = CFData::from_buffer(token);
        let mut who = GuestAttributes::new();
        who.set_audit_token(token.as_concrete_TypeRef());
        SecCode::copy_guest_with_attribues(None, &who, Flags::NONE)
            .and_then(|code| code.check_validity(Flags::NONE, &rule))
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    struct App {
        stream: UnixStream,
        lines: Lines,
        heard: std::collections::VecDeque<ToApp>,
    }

    impl App {
        async fn connect(dir: &Path) -> Self {
            for _ in 0..200 {
                if let Ok(stream) = UnixStream::connect(dir.join(SOCKET)).await {
                    return Self {
                        stream,
                        lines: Lines::default(),
                        heard: Default::default(),
                    };
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("nobody listens");
        }

        async fn say(&mut self, message: &FromApp) {
            let mut line = serde_json::to_vec(message).unwrap();
            line.push(b'\n');
            // A daemon that refused may have closed already.
            let _ = self.stream.write_all(&line).await;
        }

        /// The next order; None once the daemon closed the connection.
        async fn next(&mut self) -> Option<ToApp> {
            let read = async {
                loop {
                    if let Some(order) = self.heard.pop_front() {
                        return Some(order);
                    }
                    let mut chunk = [0; 4096];
                    let n = self.stream.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return None;
                    }
                    for line in self.lines.add(&chunk[..n]).unwrap() {
                        self.heard.push_back(serde_json::from_slice(&line).unwrap());
                    }
                }
            };
            timeout(Duration::from_secs(20), read)
                .await
                .expect("silent")
        }
    }

    struct Bench {
        link: Arc<DesktopLink>,
        events: mpsc::UnboundedReceiver<AppEvent>,
        serving: tokio::task::JoinHandle<()>,
        dir: tempfile::TempDir,
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            self.serving.abort();
        }
    }

    fn bench(expect: Expect) -> Bench {
        let dir = tempfile::tempdir().unwrap();
        let link = DesktopLink::new(dir.path().to_path_buf());
        link.expect.set(expect).unwrap();
        let (tx, events) = mpsc::unbounded_channel();
        let to: AppEvents = Arc::new(move |e| {
            let _ = tx.send(e);
        });
        Bench {
            serving: tokio::spawn(link.clone().serve(to)),
            link,
            events,
            dir,
        }
    }

    impl Bench {
        async fn event(&mut self) -> AppEvent {
            timeout(Duration::from_secs(20), self.events.recv())
                .await
                .expect("nothing happened")
                .unwrap()
        }

        /// An app that is let in.
        async fn app(&mut self) -> App {
            let mut app = App::connect(self.dir.path()).await;
            app.say(&hello(PROTOCOL)).await;
            assert_eq!(self.event().await, AppEvent::Changed);
            app
        }
    }

    fn hello(protocol: u32) -> FromApp {
        FromApp::Hello {
            version: "1".into(),
            protocol,
            permissions: Permissions {
                capture: true,
                screens: 2,
                ..Permissions::default()
            },
        }
    }

    fn session(id: &str) -> StartScreen {
        StartScreen {
            session: id.into(),
            key: "the-key".into(),
            client: "Laptop".into(),
            client_id: "laptop".into(),
            apps: None,
            relock: true,
        }
    }

    #[tokio::test]
    async fn the_socket_is_this_users_only_and_replaces_an_old_one() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(SOCKET), "left by a crash").unwrap();
        let link = DesktopLink::new(dir.path().to_path_buf());
        link.expect.set(Expect::AnyProgram).unwrap();
        let serving = tokio::spawn(link.clone().serve(Arc::new(|_| {})));
        let mut app = App::connect(dir.path()).await;
        app.say(&hello(PROTOCOL)).await;
        link.here.subscribe().wait_for(|h| *h).await.unwrap();
        let mode = std::fs::metadata(dir.path().join(SOCKET))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(link.state().unwrap().screens, 2);
        serving.abort();
    }

    #[tokio::test]
    async fn a_session_starts_ends_and_stops_through_the_app() {
        let mut b = bench(Expect::AnyProgram);
        assert!(b.link.state().is_none());
        assert!(b.link.start(session("s0")).await.is_err(), "no app");
        let mut app = b.app().await;

        let link = b.link.clone();
        let start = tokio::spawn(async move { link.start(session("s1")).await });
        let Some(ToApp::Start {
            session: id, key, ..
        }) = app.next().await
        else {
            panic!("no Start");
        };
        assert_eq!((id.as_str(), key.as_str()), ("s1", "the-key"));
        app.say(&FromApp::Started {
            session: "s1".into(),
            port: 4711,
        })
        .await;
        assert_eq!(start.await.unwrap().unwrap(), 4711);

        let link = b.link.clone();
        let refused = tokio::spawn(async move { link.start(session("s2")).await });
        assert!(matches!(app.next().await, Some(ToApp::Start { .. })));
        app.say(&FromApp::Refused {
            session: "s2".into(),
            why: "No screen.".into(),
        })
        .await;
        let err = refused.await.unwrap().unwrap_err();
        assert!(err.to_string().contains("No screen."), "{err}");

        b.link.stop("s1", "Closed.", Some("replaced"));
        let Some(ToApp::Stop { session, why, code }) = app.next().await else {
            panic!("no Stop");
        };
        assert_eq!((session.as_str(), why.as_str()), ("s1", "Closed."));
        assert_eq!(code.as_deref(), Some("replaced"));
        app.say(&FromApp::Ended {
            session: "s1".into(),
            why: "Closed.".into(),
            shown: vec!["Notes".into()],
        })
        .await;
        app.say(&FromApp::Stopped {
            session: "s1".into(),
        })
        .await;
        assert_eq!(
            b.event().await,
            AppEvent::Ended {
                session: "s1".into(),
                why: "Closed.".into(),
                shown: vec!["Notes".into()],
            }
        );
        assert_eq!(
            b.event().await,
            AppEvent::Stopped {
                session: "s1".into()
            }
        );
        drop(app);
        assert_eq!(b.event().await, AppEvent::Gone);
        assert!(b.link.state().is_none());
    }

    #[tokio::test]
    async fn only_a_yes_of_macos_is_a_yes() {
        let mut b = bench(Expect::AnyProgram);
        let mut app = b.app().await;
        for ok in [true, false] {
            let link = b.link.clone();
            let asked = tokio::spawn(async move { link.confirm("do it").await });
            let Some(ToApp::Confirm { id, reason }) = app.next().await else {
                panic!("no question");
            };
            assert_eq!(reason, "do it");
            // An answer to another question changes nothing.
            app.say(&FromApp::Confirmed {
                id: "other".into(),
                ok: true,
                error: None,
            })
            .await;
            app.say(&FromApp::Confirmed {
                id,
                ok,
                error: None,
            })
            .await;
            assert_eq!(asked.await.unwrap().is_ok(), ok);
        }
        // An app that quits instead of answering said no.
        let link = b.link.clone();
        let asked = tokio::spawn(async move { link.confirm("do it").await });
        assert!(app.next().await.is_some());
        drop(app);
        assert!(asked.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn the_newest_app_takes_the_place_of_the_old_one() {
        let mut b = bench(Expect::AnyProgram);
        let mut old = b.app().await;
        let mut new = App::connect(b.dir.path()).await;
        new.say(&hello(PROTOCOL)).await;
        assert_eq!(
            b.event().await,
            AppEvent::Gone,
            "the old one's sessions end"
        );
        assert_eq!(b.event().await, AppEvent::Changed);
        assert!(old.next().await.is_none(), "closed");
        b.link.revoke("s1", Some("replaced"));
        assert!(matches!(
            new.next().await,
            Some(ToApp::Revoke { code: Some(code), .. }) if code == "replaced"
        ));
        assert!(b.link.state().is_some());
    }

    #[tokio::test]
    async fn who_does_not_say_hello_right_gets_nothing() {
        let mut b = bench(Expect::AnyProgram);
        let mut other = App::connect(b.dir.path()).await;
        other.say(&hello(PROTOCOL + 1)).await;
        assert!(other.next().await.is_none());
        let mut rude = App::connect(b.dir.path()).await;
        rude.say(&FromApp::Stopped {
            session: "s1".into(),
        })
        .await;
        assert!(rude.next().await.is_none());
        assert!(b.link.state().is_none());
        assert!(b.events.try_recv().is_err(), "nothing was believed");
    }

    /// This test is the program at the other end, and Apple did not sign it.
    #[tokio::test]
    async fn a_program_with_another_signature_is_closed_out() {
        for expect in [Expect::Signed("anchor apple".into()), Expect::Nobody] {
            let mut b = bench(expect);
            let mut app = App::connect(b.dir.path()).await;
            app.say(&hello(PROTOCOL)).await;
            assert!(app.next().await.is_none());
            assert!(b.link.state().is_none());
            assert!(b.events.try_recv().is_err());
        }
    }

    /// Every program on these Macs has a signature, if only the linker's.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    async fn a_program_with_the_right_signature_gets_in() {
        let mut b = bench(Expect::Signed("! anchor apple".into()));
        b.app().await;
        assert!(b.link.state().is_some());
    }

    #[test]
    fn a_signed_daemon_takes_only_its_own_app() {
        assert_eq!(expected(Ok(None)), Expect::AnyProgram);
        assert_eq!(expected(Err(-1)), Expect::Nobody);
        assert_eq!(
            expected(Ok(Some("aa11".into()))),
            Expect::Signed(r#"identifier "com.otto.app" and certificate leaf = H"aa11""#.into())
        );
    }

    /// The build under test is not signed with a certificate.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_development_build_has_no_certificate() {
        assert_eq!(signature::own_certificate(), Ok(None));
    }

    #[test]
    fn a_key_is_in_no_debug_output() {
        let order = ToApp::Start {
            session: "s1".into(),
            key: "the-key".into(),
            client: "Laptop".into(),
            client_id: "laptop".into(),
            apps: None,
            relock: true,
        };
        let text = format!("{order:?}");
        assert!(text.contains("s1") && !text.contains("the-key"), "{text}");
    }
}
