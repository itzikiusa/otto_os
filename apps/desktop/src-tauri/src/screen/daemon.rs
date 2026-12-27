//! The app's end of `<data dir>/desktop.sock` (otto_screen_link::desktop). The
//! app stays connected as long as it runs: that is how the daemon knows whether
//! this Mac can be controlled now.

use super::{host, peer, viewer};
use otto_screen_link::desktop::{FromApp, Permissions, ToApp, MAX_LINE, SOCKET};
use otto_screen_link::PROTOCOL;
use std::collections::HashMap;
use std::ffi::c_char;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;

const FIRST_PAUSE: Duration = Duration::from_millis(500);
/// No daemon yet, or one that is starting.
const LONGEST_PAUSE: Duration = Duration::from_secs(3);
/// Two Ottos on one Mac take the connection from each other (the newest wins).
/// One that loses it soon after connecting backs off this far.
const LONGEST_PAUSE_WHEN_DROPPED: Duration = Duration::from_secs(60);
const SETTLED: Duration = Duration::from_secs(30);
/// How often macOS is asked whether a permission changed.
const LOOK: Duration = Duration::from_secs(2);

extern "C" {
    fn otto_host_confirm(id: u64, reason: *const c_char);
}

static OUT: OnceLock<UnboundedSender<FromApp>> = OnceLock::new();

/// Tell the daemon. Kept until it is connected: a Stop pressed while the daemon
/// restarts must still reach it.
pub fn tell(message: FromApp) {
    if let Some(out) = OUT.get() {
        let _ = out.send(message);
    }
}

/// What the daemon would hear. For one test: there is one connection.
#[cfg(test)]
pub fn listen() -> UnboundedReceiver<FromApp> {
    let (out, messages) = unbounded_channel();
    assert!(OUT.set(out).is_ok());
    messages
}

pub fn start() {
    let (out, messages) = unbounded_channel();
    if OUT.set(out).is_ok() {
        tokio::spawn(run(messages));
    }
}

/// Where launchd's daemon keeps its data (supervisor.rs), or the folder a
/// development daemon was given.
fn socket() -> PathBuf {
    std::env::var_os("OTTO_DATA_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("/tmp"))
                .join("Library/Application Support/Otto")
        })
        .join(SOCKET)
}

/// The pause after a try. `served`: how long the connection held, if there was one.
fn next_pause(pause: Duration, served: Option<Duration>) -> Duration {
    match served {
        None => (pause * 2).min(LONGEST_PAUSE),
        Some(held) if held < SETTLED => (pause * 2).min(LONGEST_PAUSE_WHEN_DROPPED),
        Some(_) => FIRST_PAUSE,
    }
}

async fn run(mut messages: UnboundedReceiver<FromApp>) {
    let mut unsent = None;
    let mut pause = FIRST_PAUSE;
    let mut said = String::new();
    loop {
        let mut served = None;
        if let Ok(stream) = UnixStream::connect(socket()).await {
            let start = Instant::now();
            let end = serve(stream, &mut messages, &mut unsent).await;
            served = Some(start.elapsed());
            // A daemon that is gone cannot take the right back, so nobody
            // keeps control without it.
            host::stop_all("Otto restarted on that Mac.");
            // The same reason every few seconds says nothing new.
            if said != end {
                crate::lifecycle::event(&format!("desktop socket closed: {end}"));
                said = end.into();
            }
        }
        tokio::time::sleep(pause).await;
        pause = next_pause(pause, served);
    }
}

/// Talk until the connection ends, and say why it did.
async fn serve(
    mut stream: UnixStream,
    messages: &mut UnboundedReceiver<FromApp>,
    unsent: &mut Option<FromApp>,
) -> &'static str {
    let Ok(other) = stream.as_fd().try_clone_to_owned() else {
        return "no descriptor";
    };
    let trusted = tokio::task::spawn_blocking(move || peer::is_daemon(other.as_fd())).await;
    if !trusted.unwrap_or(false) {
        return "the program behind it is not Otto's daemon";
    }
    let mut known = permissions().await;
    let hello = FromApp::Hello {
        version: env!("CARGO_PKG_VERSION").into(),
        protocol: PROTOCOL,
        permissions: known.clone(),
    };
    if write(&mut stream, &hello).await.is_err() {
        return "closed";
    }
    let mut look = tokio::time::interval_at(Instant::now() + LOOK, LOOK);
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut lines = Lines::default();
    let mut chunk = vec![0; 16 * 1024];
    loop {
        // Set aside first: a write that fails leaves it for the next daemon.
        if let Some(message) = unsent.as_ref() {
            if write(&mut stream, message).await.is_err() {
                return "closed";
            }
            *unsent = None;
        }
        // Each branch can be dropped halfway without losing anything.
        tokio::select! {
            read = stream.read(&mut chunk) => {
                let Ok(length @ 1..) = read else { return "closed" };
                let Some(whole) = lines.add(&chunk[..length]) else {
                    return "a line was too long";
                };
                for line in whole {
                    // The line is not logged, not even in an error: it can hold a key.
                    if let Ok(order) = serde_json::from_slice::<ToApp>(&line) {
                        obey(order).await;
                    }
                }
            }
            message = messages.recv() => {
                let Some(message) = message else { return "Otto quits" };
                *unsent = Some(message);
            }
            _ = look.tick() => {
                let now = permissions().await;
                if now != known {
                    known = now.clone();
                    *unsent = Some(FromApp::Permissions { permissions: now });
                }
            }
        }
    }
}

async fn write(stream: &mut UnixStream, message: &FromApp) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    stream.write_all(&line).await
}

async fn permissions() -> Permissions {
    tokio::task::spawn_blocking(super::permissions)
        .await
        .unwrap_or_default()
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

/// In the order they came: a Stop right behind a Start finds the session.
async fn obey(order: ToApp) {
    match order {
        ToApp::Start {
            session,
            key,
            client,
            client_id,
            apps,
            relock,
        } => {
            let name = session.clone();
            let started = tokio::task::spawn_blocking(move || {
                host::start(session, &key, &client, client_id, apps, relock)
            })
            .await
            .unwrap_or_else(|_| Err("Otto on that Mac could not start.".into()));
            tell(match started {
                Ok(port) => FromApp::Started {
                    session: name,
                    port,
                },
                Err(why) => FromApp::Refused { session: name, why },
            });
        }
        ToApp::Stop { session, why, code } => host::stop(&session, &why, code),
        ToApp::Confirm { id, reason } => confirm(id, &reason),
        ToApp::Ask { what } => {
            let _ = tokio::task::spawn_blocking(move || super::ask(what)).await;
        }
        ToApp::Grant {
            session,
            key,
            address,
            port,
            name,
        } => viewer::grant(session, &key, address, port, &name),
        ToApp::Revoke { session, code } => viewer::revoke(&session, code),
        ToApp::Unknown => {}
    }
}

// ---- the yes of a person at this Mac ------------------------------------

static NEXT: AtomicU64 = AtomicU64::new(1);
static ASKED: Mutex<Option<HashMap<u64, String>>> = Mutex::new(None);

fn confirm(id: String, reason: &str) {
    // Whoever controls this Mac could answer the question from afar.
    if host::controller().is_some() {
        tell(FromApp::Confirmed {
            id,
            ok: false,
            error: Some("This Mac is being controlled. Stop that first.".into()),
        });
        return;
    }
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    super::lock(&ASKED)
        .get_or_insert_with(HashMap::new)
        .insert(number, id);
    let reason = super::c_text(reason);
    // SAFETY: borrowed for this call; the answer comes later, once.
    unsafe { otto_host_confirm(number, reason.as_ptr()) };
}

#[no_mangle]
extern "C" fn otto_host_confirmed(number: u64, ok: bool, error: *const c_char) {
    // SAFETY: NULL or a string that lives for this call.
    let error = unsafe { super::borrowed(error) };
    crate::panic_guard::guard("confirm", || {
        let asked = super::lock(&ASKED)
            .as_mut()
            .and_then(|all| all.remove(&number));
        if let Some(id) = asked {
            tell(FromApp::Confirmed { id, ok, error });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_survive_any_split_and_have_a_limit() {
        let mut lines = Lines::default();
        assert_eq!(lines.add(b"{\"a\"").unwrap(), Vec::<Vec<u8>>::new());
        assert_eq!(
            lines.add(b":1}\n\n{}\n{\"b").unwrap(),
            [b"{\"a\":1}".to_vec(), b"{}".to_vec()]
        );
        assert_eq!(lines.add(b"\"}\n").unwrap(), [b"{\"b\"}".to_vec()]);
        // Without an end, and with one.
        let long = vec![b'x'; MAX_LINE + 1];
        assert!(Lines::default().add(&long).is_none());
        let mut ended = long.clone();
        ended.push(b'\n');
        assert!(Lines::default().add(&ended).is_none());
        let mut fits = vec![b'x'; MAX_LINE];
        fits.push(b'\n');
        assert_eq!(Lines::default().add(&fits).unwrap().len(), 1);
    }

    #[test]
    fn a_missing_daemon_is_tried_often_and_a_lost_race_rarely() {
        let mut pause = FIRST_PAUSE;
        for _ in 0..10 {
            pause = next_pause(pause, None);
        }
        assert_eq!(pause, LONGEST_PAUSE);
        for _ in 0..10 {
            pause = next_pause(pause, Some(Duration::from_millis(10)));
        }
        assert_eq!(pause, LONGEST_PAUSE_WHEN_DROPPED);
        // The daemon went away after a long time: it is restarting.
        assert_eq!(next_pause(pause, Some(SETTLED)), FIRST_PAUSE);
        assert!(next_pause(LONGEST_PAUSE_WHEN_DROPPED, None) <= LONGEST_PAUSE);
    }

    /// The real conversation, over a real socket.
    #[tokio::test]
    async fn a_message_outlives_a_daemon_that_restarts() {
        let (out, mut messages) = unbounded_channel();
        let (app, daemon) = UnixStream::pair().unwrap();
        drop(daemon);
        out.send(FromApp::Stopped {
            session: "s1".into(),
        })
        .unwrap();
        let mut unsent = None;
        // The first daemon is gone before it hears anything.
        let _ = serve(app, &mut messages, &mut unsent).await;
        let (app, mut daemon) = UnixStream::pair().unwrap();
        let talk = serve(app, &mut messages, &mut unsent);
        let listen = async {
            let mut lines = Lines::default();
            let mut heard = Vec::new();
            let mut chunk = [0; 4096];
            while heard.len() < 2 {
                let length = daemon.read(&mut chunk).await.unwrap();
                assert!(length > 0, "closed before it said everything");
                heard.extend(lines.add(&chunk[..length]).unwrap());
            }
            heard
        };
        let heard = tokio::select! {
            heard = listen => heard,
            end = talk => panic!("ended early: {end}"),
            _ = tokio::time::sleep(Duration::from_secs(20)) => panic!("said nothing"),
        };
        let first: FromApp = serde_json::from_slice(&heard[0]).unwrap();
        assert!(matches!(
            first,
            FromApp::Hello {
                protocol: PROTOCOL,
                ..
            }
        ));
        let second: FromApp = serde_json::from_slice(&heard[1]).unwrap();
        assert_eq!(
            second,
            FromApp::Stopped {
                session: "s1".into()
            }
        );
    }
}
