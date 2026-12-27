//! The controlled Mac's side of a session: pictures out, input in. One session at
//! a time. The receiving thread hands input straight to macOS; the sending
//! thread has everything that goes out. Neither holds the link while it talks to
//! the network or to AppKit.

use super::udp::{self, Inbox, Outgoing, LARGEST, MS};
use super::{borrowed, c_text, daemon, lock};
use otto_screen_link::desktop::FromApp;
use otto_screen_link::msg::{HostMsg, HostState, ViewerMsg, MAX_CLIPBOARD};
use otto_screen_link::{key_from_text, Frame, HostEvent, HostLink, Key};
use std::ffi::{c_char, CString};
use std::io::ErrorKind;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long the last message may take to arrive over there.
const LINGER: u64 = 300 * MS;
/// The longest side of the picture when the viewer leaves it to us.
const USUAL_SIDE: u32 = 2560;

const STOPPED: &str = "Someone at that Mac pressed Stop.";

extern "C" {
    fn otto_host_open(session: u64, apps: *const c_char);
    fn otto_host_show(session: u64, target: *const c_char, max_side: i32);
    fn otto_host_key(session: u64);
    fn otto_host_bitrate(session: u64, bits_per_second: i32);
    fn otto_host_behind(session: u64, behind: bool);
    fn otto_host_input(
        session: u64,
        input: u32,
        kind: u32,
        x: f32,
        y: f32,
        a: i32,
        b: i32,
        c: i32,
        d: i32,
        flags: u64,
    );
    fn otto_host_release(session: u64);
    fn otto_host_clipboard(session: u64, on: bool, text: *const c_char);
    fn otto_host_close(session: u64, relock: bool);
}

/// What goes out.
enum Work {
    Picture {
        data: Vec<u8>,
        flags: u8,
        captured_ns: u64,
        took_us: u32,
        input: u32,
    },
    State(HostState),
    Cursor(HostMsg),
    Clipboard(String),
    /// macOS's own Stop Sharing.
    Stopped,
    Bye(String),
}

struct Session {
    id: u64,
    /// The daemon's name for it.
    name: String,
    client: String,
    apps: Option<Vec<String>>,
    relock: bool,
    link: Mutex<HostLink>,
    socket: UdpSocket,
    inbox: Inbox<Work>,
    /// Someone was here.
    connected: AtomicBool,
    /// Off until the viewer says otherwise.
    clipboard: AtomicBool,
    /// Names of what was on view, for the audit.
    shown: Mutex<Vec<String>>,
    /// The daemon knows that the person here said no.
    refused: AtomicBool,
    /// When the threads may go, once the session is over.
    until: Mutex<Option<u64>>,
    /// The sending thread has gone.
    done: AtomicBool,
}

/// The one session that may touch this Mac. Callbacks and orders for any other
/// find nothing.
struct Current(Option<Arc<Session>>);

impl Current {
    fn by_id(&self, id: u64) -> Option<Arc<Session>> {
        self.0.as_ref().filter(|s| s.id == id).cloned()
    }
    fn by_name(&self, name: &str) -> Option<Arc<Session>> {
        self.0.as_ref().filter(|s| s.name == name).cloned()
    }
    fn forget(&mut self, id: u64) {
        if self.by_id(id).is_some() {
            self.0 = None;
        }
    }
}

static CURRENT: Mutex<Current> = Mutex::new(Current(None));
/// Held while a session lets go of this Mac. It may still turn out then that the
/// person here pressed Stop, and the daemon must hear that before the next starts.
static CLOSING: Mutex<()> = Mutex::new(());
static NEXT: AtomicU64 = AtomicU64::new(1);
/// Sending threads, also of a session that is saying goodbye.
static SENDING: AtomicUsize = AtomicUsize::new(0);

fn current() -> Option<Arc<Session>> {
    lock(&CURRENT).0.clone()
}

/// Who controls this Mac now.
pub fn controller() -> Option<String> {
    current().map(|s| s.client.clone())
}

/// Opens this Mac for one viewer. The error is a sentence for the viewing Mac.
pub fn start(
    name: String,
    key: &str,
    client: &str,
    apps: Option<Vec<String>>,
    relock: bool,
) -> Result<u16, String> {
    stop_all("Another computer took over.");
    // Another thread may be ending it.
    drop(lock(&CLOSING));
    let allowed = super::permissions();
    if !allowed.supported {
        return Err("That Mac needs macOS 14 or later to show its screen.".into());
    }
    if !allowed.capture {
        return Err(
            "Otto may not record the screen of that Mac yet. Allow it there in System Settings, \
             under Screen Recording."
                .into(),
        );
    }
    let key = key_from_text(key).ok_or("The two Ottos could not agree. Try again.")?;
    let broken = |_| "Otto on that Mac could not open a connection. Try again.".to_string();
    let (socket, port) = udp::listen().map_err(broken)?;
    let session = Arc::new(Session::new(name, key, client, apps, relock, socket).map_err(broken)?);
    let (receiving, sending) = (session.clone(), session.clone());
    udp::thread("screen host receive", move || {
        contained(&receiving, "screen host receive", receive);
    })
    .map_err(broken)?;
    SENDING.fetch_add(1, Ordering::SeqCst);
    let started = udp::thread("screen host send", move || {
        contained(&sending, "screen host send", send);
        sending.done.store(true, Ordering::SeqCst);
        SENDING.fetch_sub(1, Ordering::SeqCst);
    });
    if let Err(e) = started {
        SENDING.fetch_sub(1, Ordering::SeqCst);
        session.done.store(true, Ordering::SeqCst);
        return Err(broken(e));
    }
    lock(&CURRENT).0 = Some(session.clone());
    let list = session
        .apps
        .as_ref()
        .and_then(|apps| serde_json::to_string(apps).ok())
        .map(|json| c_text(&json));
    // SAFETY: the list lives through the call.
    unsafe {
        otto_host_open(
            session.id,
            list.as_deref().map_or(std::ptr::null(), |l| l.as_ptr()),
        )
    };
    crate::lifecycle::event("screen session started");
    crate::tray::show_controlled(&crate::native::app());
    Ok(port)
}

/// A panic ends the session instead of leaving this Mac open and silent.
fn contained(session: &Arc<Session>, what: &str, body: fn(&Arc<Session>)) {
    if crate::panic_guard::guard(what, || body(session)).is_none() {
        crate::panic_guard::guard(what, || session.finish("Otto on that Mac had a problem."));
    }
}

/// The daemon ends a session.
pub fn stop(name: &str, why: &str) {
    let session = lock(&CURRENT).by_name(name);
    if let Some(session) = session {
        session.finish(why);
    }
}

pub fn stop_all(why: &str) {
    if let Some(session) = current() {
        session.finish(why);
    }
}

/// Stop in Otto's menu: nobody gets back in until a person here allows it.
pub fn stop_by_person() {
    if let Some(session) = current() {
        session.stopped();
    }
}

pub fn shutdown() {
    stop_all("Otto was closed on that Mac.");
}

pub fn all_quiet() -> bool {
    SENDING.load(Ordering::SeqCst) == 0
}

impl Session {
    fn new(
        name: String,
        key: Key,
        client: &str,
        apps: Option<Vec<String>>,
        relock: bool,
        socket: UdpSocket,
    ) -> std::io::Result<Self> {
        Ok(Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            name,
            client: super::plain_name(client),
            apps,
            relock,
            link: Mutex::new(HostLink::new(key, udp::now())),
            socket,
            inbox: Inbox::new()?,
            connected: AtomicBool::new(false),
            clipboard: AtomicBool::new(false),
            shown: Mutex::new(Vec::new()),
            refused: AtomicBool::new(false),
            until: Mutex::new(None),
            done: AtomicBool::new(false),
        })
    }

    fn over(&self) -> bool {
        lock(&self.until).is_some()
    }

    /// The person here said no. The daemon hears that first, so a viewer that
    /// tries again at once is refused.
    fn stopped(&self) {
        self.refuse();
        self.finish(STOPPED);
    }

    fn refuse(&self) {
        if !self.refused.swap(true, Ordering::SeqCst) {
            daemon::tell(FromApp::Stopped {
                session: self.name.clone(),
            });
        }
    }

    /// Once: let go of this Mac, say goodbye, tell the daemon.
    fn finish(&self, why: &str) {
        let closing = {
            let mut until = lock(&self.until);
            if until.is_some() {
                return;
            }
            *until = Some(udp::now() + LINGER);
            lock(&CLOSING)
        };
        // SAFETY: plain values, any thread. It lets go of held keys and buttons,
        // and may call otto_host_stopped, which has to find this session.
        unsafe { otto_host_close(self.id, self.relock) };
        lock(&CURRENT).forget(self.id);
        drop(closing);
        self.inbox.push(Work::Bye(why.into()));
        daemon::tell(FromApp::Ended {
            session: self.name.clone(),
            why: why.into(),
            shown: std::mem::take(&mut *lock(&self.shown)),
        });
        crate::lifecycle::event("screen session ended");
        crate::tray::show_controlled(&crate::native::app());
    }

    /// Runs without the link's lock.
    fn handle(&self, event: HostEvent) {
        if self.over() {
            return;
        }
        // SAFETY (all calls below): plain values, or text that lives through the
        // call. Any thread may call them.
        match event {
            HostEvent::Connected => {
                if !self.connected.swap(true, Ordering::SeqCst) {
                    crate::native::bridge::notify(
                        &format!("{} controls this Mac", self.client),
                        "To end it, click Otto in the menu bar and choose Stop.",
                    );
                }
            }
            HostEvent::Silent => unsafe { otto_host_release(self.id) },
            HostEvent::Lost => self.finish(if self.connected.load(Ordering::SeqCst) {
                "The connection was lost."
            } else {
                "The other Mac did not connect."
            }),
            HostEvent::Input(i) => unsafe {
                let kind = u32::from(i.kind);
                otto_host_input(self.id, i.id, kind, i.x, i.y, i.a, i.b, i.c, i.d, i.flags);
            },
            HostEvent::Message(message) => self.obey(message),
            HostEvent::KeyWanted => unsafe { otto_host_key(self.id) },
            HostEvent::Bitrate(bits) => unsafe {
                otto_host_bitrate(self.id, i32::try_from(bits).unwrap_or(i32::MAX));
            },
            HostEvent::Behind(behind) => unsafe { otto_host_behind(self.id, behind) },
        }
    }

    fn obey(&self, message: ViewerMsg) {
        match message {
            ViewerMsg::Show { target, max_side } => {
                // The engine checks it against the allowed apps, and says why not.
                let target = c_text(&target);
                // SAFETY: the text lives through the call.
                unsafe { otto_host_show(self.id, target.as_ptr(), side(max_side)) };
            }
            ViewerMsg::Clipboard { text } => {
                if self.clipboard.load(Ordering::SeqCst) && text.len() <= MAX_CLIPBOARD {
                    self.share_clipboard(true, Some(&c_text(&text)));
                }
            }
            ViewerMsg::Options { clipboard } => {
                self.clipboard.store(clipboard, Ordering::SeqCst);
                self.share_clipboard(clipboard, None);
            }
            ViewerMsg::Bye => self.finish("The other Mac ended it."),
            ViewerMsg::Unknown => {}
        }
    }

    fn share_clipboard(&self, on: bool, text: Option<&CString>) {
        let text = text.map_or(std::ptr::null(), |t| t.as_ptr());
        // SAFETY: NULL or text that lives through the call.
        unsafe { otto_host_clipboard(self.id, on, text) };
    }
}

fn side(asked: u32) -> i32 {
    let side = if asked == 0 { USUAL_SIDE } else { asked };
    side.clamp(640, 8192) as i32
}

fn receive(session: &Arc<Session>) {
    let mut buffer = [0; LARGEST];
    let mut events = Vec::new();
    while !session.done.load(Ordering::SeqCst) {
        match session.socket.recv_from(&mut buffer) {
            Ok((length, from)) => {
                {
                    let mut link = lock(&session.link);
                    link.receive(udp::now(), from, &buffer[..length], &mut events);
                }
                for event in events.drain(..) {
                    session.handle(event);
                }
                // There may be something to answer, or room for the next picture.
                session.inbox.waiter.wake();
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            // A network that comes and goes must not make this thread spin.
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn send(session: &Arc<Session>) {
    let mut out = Outgoing::default();
    let mut events = Vec::new();
    loop {
        let mut stopped = false;
        let next = {
            let work = session.inbox.take();
            let mut link = lock(&session.link);
            let now = udp::now();
            for item in work {
                match item {
                    Work::Picture {
                        data,
                        flags,
                        captured_ns,
                        took_us,
                        input,
                    } => link.frame(
                        now,
                        Frame {
                            data: &data,
                            flags,
                            captured_ns,
                            took_us,
                            input,
                        },
                    ),
                    // The link keeps the newest until a viewer has it.
                    Work::State(state) => link.message(now, &HostMsg::State(state)),
                    Work::Cursor(cursor) => link.message(now, &cursor),
                    Work::Clipboard(text) => link.message(now, &HostMsg::Clipboard { text }),
                    Work::Stopped => stopped = true,
                    Work::Bye(why) => link.message(now, &HostMsg::Bye { why }),
                }
            }
            link.poll(now, &mut |to, packet| out.push(to, packet), &mut events)
        };
        out.send(&session.socket);
        for event in events.drain(..) {
            session.handle(event);
        }
        if stopped {
            session.stopped();
        }
        let until = *lock(&session.until);
        // A viewer that never came needs no goodbye.
        let gone = !session.connected.load(Ordering::SeqCst);
        if until.is_some_and(|end| gone || udp::now() >= end) {
            return;
        }
        session.inbox.waiter.wait(next.min(until.unwrap_or(next)));
    }
}

// ---- called by native/screen_host.m, from any thread ---------------------

/// Nothing goes out any more once a session is over.
fn session(id: u64) -> Option<Arc<Session>> {
    lock(&CURRENT).by_id(id).filter(|s| !s.over())
}

#[no_mangle]
extern "C" fn otto_host_picture(
    id: u64,
    data: *const u8,
    length: usize,
    flags: u8,
    captured_ns: u64,
    took_us: u32,
    input: u32,
) {
    crate::panic_guard::guard("screen picture", || {
        // Before that nobody could decode it: a viewer starts with a key picture.
        let Some(session) = session(id).filter(|s| s.connected.load(Ordering::SeqCst)) else {
            return;
        };
        if data.is_null() || length == 0 {
            return;
        }
        // SAFETY: `length` bytes that live through this call.
        let data = unsafe { std::slice::from_raw_parts(data, length) }.to_vec();
        session.inbox.push(Work::Picture {
            data,
            flags,
            captured_ns,
            took_us,
            input,
        });
    });
}

#[no_mangle]
extern "C" fn otto_host_state(id: u64, json: *const c_char) {
    crate::panic_guard::guard("screen state", || {
        // SAFETY: NULL or a string that lives through this call.
        let state = unsafe { borrowed(json) }.and_then(|j| serde_json::from_str(&j).ok());
        if let (Some(session), Some(state)) = (session(id), state) {
            super::note_shown(&mut lock(&session.shown), &state);
            session.inbox.push(Work::State(state));
        }
    });
}

#[no_mangle]
extern "C" fn otto_host_cursor(id: u64, json: *const c_char) {
    crate::panic_guard::guard("screen cursor", || {
        // SAFETY: NULL or a string that lives through this call.
        let cursor = unsafe { borrowed(json) }.and_then(|j| pointer(&j));
        if let (Some(session), Some(cursor)) = (session(id), cursor) {
            session.inbox.push(Work::Cursor(cursor));
        }
    });
}

/// The pointer's picture as a message, with or without its `kind`.
fn pointer(json: &str) -> Option<HostMsg> {
    let mut value: serde_json::Value = serde_json::from_str(json).ok()?;
    value
        .as_object_mut()?
        .insert("kind".into(), "cursor".into());
    serde_json::from_value(value).ok()
}

#[no_mangle]
extern "C" fn otto_host_copied(id: u64, text: *const c_char) {
    crate::panic_guard::guard("screen clipboard", || {
        let Some(session) = session(id).filter(|s| s.clipboard.load(Ordering::SeqCst)) else {
            return;
        };
        // SAFETY: NULL or a string that lives through this call.
        let text = unsafe { borrowed(text) }.filter(|t| t.len() <= MAX_CLIPBOARD);
        if let Some(text) = text {
            session.inbox.push(Work::Clipboard(text));
        }
    });
}

/// Ending a session calls back into AppKit, so the sending thread does it. This
/// can also come out of otto_host_close, and twice.
#[no_mangle]
extern "C" fn otto_host_stopped(id: u64) {
    crate::panic_guard::guard("screen stopped", || {
        let session = lock(&CURRENT).by_id(id);
        let Some(session) = session else { return };
        if session.over() {
            session.refuse();
        } else {
            session.inbox.push(Work::Stopped);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(name: &str) -> Arc<Session> {
        let (socket, _) = udp::listen().unwrap();
        Arc::new(Session::new(name.into(), [7; 32], "Studio", None, true, socket).unwrap())
    }

    #[test]
    fn only_the_running_session_is_found() {
        let (old, new) = (session("a"), session("b"));
        assert_ne!(old.id, new.id, "an id is never used twice");
        let mut current = Current(Some(new.clone()));
        assert!(current.by_id(old.id).is_none());
        assert!(current.by_name("a").is_none());
        // The end of an old session leaves the new one alone.
        current.forget(old.id);
        assert!(current.by_id(new.id).is_some());
        assert!(current.by_name("b").is_some());
        current.forget(new.id);
        assert!(current.0.is_none());
    }

    #[test]
    fn a_new_session_shares_nothing_by_itself() {
        let session = session("a");
        assert!(!session.clipboard.load(Ordering::SeqCst));
        assert!(!session.connected.load(Ordering::SeqCst));
        assert!(!session.over());
    }

    #[test]
    fn a_stop_counts_while_the_session_is_closing() {
        let running = session("a");
        lock(&CURRENT).0 = Some(running.clone());
        otto_host_stopped(running.id + 1000);
        assert!(running.inbox.take().is_empty());
        otto_host_stopped(running.id);
        assert!(matches!(running.inbox.take()[..], [Work::Stopped]));
        assert!(!running.refused.load(Ordering::SeqCst));

        // The viewer closed it meanwhile: the daemon hears of the Stop directly.
        *lock(&running.until) = Some(udp::now());
        otto_host_stopped(running.id);
        assert!(running.refused.load(Ordering::SeqCst));
        assert!(running.inbox.take().is_empty());
        otto_host_copied(running.id, c"late".as_ptr());
        assert!(super::session(running.id).is_none());
        lock(&CURRENT).forget(running.id);
    }

    #[test]
    fn the_picture_size_has_limits() {
        assert_eq!(side(0), 2560);
        assert_eq!(side(1), 640);
        assert_eq!(side(3024), 3024);
        assert_eq!(side(u32::MAX), 8192);
    }

    #[test]
    fn the_pointer_is_read_with_or_without_its_kind() {
        let plain = r#"{"png":"AA==","hot_x":1,"hot_y":2,"width":16,"height":16}"#;
        let expected = HostMsg::Cursor {
            png: "AA==".into(),
            hot_x: 1.0,
            hot_y: 2.0,
            width: 16.0,
            height: 16.0,
        };
        assert_eq!(pointer(plain).as_ref(), Some(&expected));
        let whole = serde_json::to_string(&expected).unwrap();
        assert_eq!(pointer(&whole).as_ref(), Some(&expected));
        assert_eq!(pointer("[]"), None);
        assert_eq!(pointer("{}"), None);
    }
}
