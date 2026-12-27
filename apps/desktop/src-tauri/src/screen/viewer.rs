//! The viewing Mac's side: another Mac's screen in a native view over the page
//! that asked for it. One thread per view owns the link and the socket; the page
//! only places the view and says what to show.

use super::probe::{self, Seen};
use super::udp::{self, Inbox, LARGEST, MS, SECOND};
use super::{borrowed, c_text, daemon, lock, taken};
use crate::native::{app, Document};
use otto_screen_link::desktop::FromApp;
use otto_screen_link::msg::{HostMsg, HostState, ViewerMsg, MAX_CLIPBOARD};
use otto_screen_link::{key_from_text, Input, Key, ViewerEvent, ViewerLink};
use otto_screen_link::{IN_FLAGS, IN_KEY, IN_UP};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// A grant is for the page that asks for it now.
const GRANT_LIFE: u64 = 60 * SECOND;
/// The daemon answers the page and tells the app at the same moment.
const GRANT_WAIT: Duration = Duration::from_secs(3);
const TIME_TO_CONNECT: u64 = 10 * SECOND;
/// How long a lost connection is waited for. The other Mac waits as long.
const PATIENCE: u64 = 60 * SECOND;
/// A new socket finds the way again after Wi-Fi changed or this Mac slept.
const NEW_SOCKET: u64 = 2 * SECOND;
/// The other Mac shows what was asked for by then, or it says why not.
const SWITCH: u64 = 3 * SECOND;
const LINGER: u64 = 250 * MS;
/// How soon a view follows the page that is gone.
const LOOK: Duration = Duration::from_millis(250);

extern "C" {
    fn otto_view_open(view: u64, window: *mut c_void, x: f64, y: f64, w: f64, h: f64) -> bool;
    fn otto_view_bounds(view: u64, x: f64, y: f64, w: f64, h: f64);
    fn otto_view_visible(view: u64, visible: bool);
    fn otto_view_focus(view: u64);
    fn otto_view_options(view: u64, view_only: bool, all_shortcuts: bool, actual: bool);
    fn otto_view_status(view: u64, text: *const c_char);
    fn otto_view_cursor(view: u64, json: *const c_char);
    fn otto_view_snapshot(view: u64) -> *mut c_char;
    fn otto_view_target(view: u64, target: *const c_char);
    fn otto_view_close(view: u64);
    fn otto_view_picture(view: u64, picture: u32, data: *const u8, length: usize, flags: u8);
    fn otto_view_clipboard(view: u64, on: bool, text: *const c_char);
}

// ---- what the daemon allowed ---------------------------------------------

struct Grant {
    key: Key,
    address: String,
    port: u16,
    name: String,
    until: u64,
}

/// By session. Each is good once.
#[derive(Default)]
struct Grants(HashMap<String, Grant>);

impl Grants {
    fn add(&mut self, session: String, grant: Grant, now: u64) {
        self.0.retain(|_, g| g.until > now);
        self.0.insert(session, grant);
    }
    fn take(&mut self, session: &str, now: u64) -> Option<Grant> {
        self.0.remove(session).filter(|g| g.until > now)
    }
}

static GRANTS: LazyLock<Mutex<Grants>> = LazyLock::new(Default::default);
static ARRIVED: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub fn grant(session: String, key: &str, address: String, port: u16, name: &str) {
    let Some(key) = key_from_text(key) else {
        return;
    };
    let now = udp::now();
    let grant = Grant {
        key,
        address,
        port,
        name: super::plain_name(name),
        until: now + GRANT_LIFE,
    };
    lock(&GRANTS).add(session, grant, now);
    ARRIVED.notify_waiters();
}

pub fn revoke(session: &str) {
    lock(&GRANTS).0.remove(session);
    if let Some(viewer) = by_name(session) {
        viewer
            .inbox
            .push(Work::End("This connection was closed.".into()));
    }
}

async fn granted(session: &str) -> Option<Grant> {
    let wait = async {
        loop {
            // Listening starts before the look, so nothing arrives in between.
            let arrived = ARRIVED.notified();
            tokio::pin!(arrived);
            arrived.as_mut().enable();
            if let Some(grant) = lock(&GRANTS).take(session, udp::now()) {
                return grant;
            }
            arrived.await;
        }
    };
    tokio::time::timeout(GRANT_WAIT, wait).await.ok()
}

// ---- open views ------------------------------------------------------------

enum Work {
    Input(Input),
    Shown {
        picture: u32,
        decoded: u64,
        at: u64,
    },
    Broken,
    Show(String),
    Options {
        max_side: u32,
        clipboard: bool,
    },
    Clipboard(String),
    /// The connection is over, for this reason. The last picture stays.
    End(String),
}

struct Viewer {
    id: u64,
    session: String,
    name: String,
    /// The page the view belongs to.
    owner: Document,
    inbox: Inbox<Work>,
    view_only: AtomicBool,
    clipboard: AtomicBool,
    /// Connected now: what is typed gets there at once.
    live: AtomicBool,
    over: AtomicBool,
    asked: Mutex<Option<Asked>>,
    /// Names of what was on view, for the audit.
    shown: Mutex<Vec<String>>,
}

/// What the page wants to see and the other Mac does not show yet.
struct Asked {
    target: String,
    until: u64,
}

static VIEWS: LazyLock<Mutex<HashMap<u64, Arc<Viewer>>>> = LazyLock::new(Default::default);
static NEXT: AtomicU64 = AtomicU64::new(1);
/// Link threads, also of a view that is saying goodbye.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

fn by_id(id: u64) -> Option<Arc<Viewer>> {
    lock(&VIEWS).get(&id).cloned()
}

fn by_name(session: &str) -> Option<Arc<Viewer>> {
    let views = lock(&VIEWS);
    views.values().find(|v| v.session == session).cloned()
}

/// The view a page asks about, if it is its own.
fn owned(caller: &Document, session: &str) -> Result<Arc<Viewer>, String> {
    by_name(session)
        .filter(|v| v.owner.view.label() == caller.view.label() && v.page_lives())
        .ok_or_else(|| "This screen is not open.".into())
}

/// AppKit work of a link thread: in order, and never waited for.
fn on_main(work: impl FnOnce() + Send + 'static) {
    let _ = app().run_on_main_thread(work);
}

impl Viewer {
    /// False after a reload, and when its window has closed.
    fn page_lives(&self) -> bool {
        self.owner.with_window(|_| Ok(())).is_ok()
    }

    fn emit(self: &Arc<Self>, event: Value) {
        probe::seen(&self.session, || Seen::Event(event.clone()));
        let viewer = self.clone();
        on_main(move || {
            // A page that took the place of the old one must not get its events.
            let _ = viewer.owner.with_window(|_| {
                let payload = (&viewer.session, &event);
                app().emit_to(viewer.owner.view.label(), "otto://screen", payload)
            });
        });
    }

    fn phase(self: &Arc<Self>, phase: &str, why: Option<&str>) {
        self.emit(json!({ "kind": "link", "phase": phase, "why": why }));
    }

    /// The line over the dimmed picture; none shows it normally.
    fn status(&self, text: Option<&str>) {
        let id = self.id;
        let text = text.map(c_text);
        on_main(move || {
            let text = text.as_ref().map_or(std::ptr::null(), |t| t.as_ptr());
            // SAFETY: main thread; NULL or text that lives through the call.
            unsafe { otto_view_status(id, text) };
        });
    }

    /// Once: say that it is over, and why.
    fn end(self: &Arc<Self>, why: &str) {
        if self.over.swap(true, Ordering::SeqCst) {
            return;
        }
        self.live.store(false, Ordering::SeqCst);
        // A page that closed the view itself knows.
        if by_id(self.id).is_some() {
            self.status(Some(why));
            self.phase("ended", Some(why));
        }
        daemon::tell(FromApp::Ended {
            session: self.session.clone(),
            why: why.into(),
            shown: std::mem::take(&mut *lock(&self.shown)),
        });
    }

    /// Take the view away. The link says goodbye by itself. Main thread.
    fn close(&self) {
        if lock(&VIEWS).remove(&self.id).is_some() {
            // SAFETY: main thread, plain value.
            unsafe { otto_view_close(self.id) };
            self.inbox.push(Work::End("The window was closed.".into()));
        }
    }

    fn push(&self, work: Work) {
        if !self.over.load(Ordering::SeqCst) {
            self.inbox.push(work);
        }
    }

    /// The other Mac says what its pictures show.
    fn showing(&self, state: &HostState) {
        super::note_shown(&mut lock(&self.shown), state);
        let mut asked = lock(&self.asked);
        if state.showing.is_empty() || waits(asked.as_ref(), state, udp::now()) {
            return;
        }
        *asked = None;
        let (id, target) = (self.id, c_text(&state.showing));
        // SAFETY: main thread; the text lives through the call.
        on_main(move || unsafe { otto_view_target(id, target.as_ptr()) });
    }
}

/// Is this news from before the switch?
fn waits(asked: Option<&Asked>, state: &HostState, now: u64) -> bool {
    asked.is_some_and(|a| a.target != state.showing && now < a.until && state.note.is_none())
}

/// Close the views whose page is gone. A reload does not tell anyone.
pub fn sweep() {
    on_main(|| {
        let all: Vec<_> = lock(&VIEWS).values().cloned().collect();
        for viewer in all {
            if !viewer.page_lives() {
                viewer.close();
            }
        }
    });
}

/// On the main thread, when Otto quits.
pub fn shutdown() {
    let all: Vec<_> = lock(&VIEWS).values().cloned().collect();
    for viewer in all {
        viewer.close();
    }
}

pub fn all_quiet() -> bool {
    RUNNING.load(Ordering::SeqCst) == 0
}

// ---- commands of the page (native/bridge.rs) -------------------------------

#[derive(Clone, Copy)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Place {
    fn checked(self) -> Result<Self, String> {
        crate::panes_policy::valid_bounds(self.x, self.y, self.width, self.height)
            .then_some(self)
            .ok_or_else(|| "Invalid bounds".into())
    }
}

/// Show the Mac this session was granted for. Opening it again only places it.
pub async fn screen_open(caller: Document, session: String, place: Place) -> Result<(), String> {
    let place = place.checked()?;
    if owned(&caller, &session).is_ok() {
        return caller.with_window(|_| {
            screen_bounds(&caller, &session, place)?;
            screen_visible(&caller, &session, true)
        });
    }
    let grant = granted(&session)
        .await
        .ok_or("Otto did not get the connection in time. Try again.")?;
    let to = tokio::net::lookup_host((grant.address.trim_matches(['[', ']']), grant.port))
        .await
        .ok()
        .and_then(|mut all| all.next())
        .ok_or_else(|| format!("{} could not be found on the network.", grant.name))?;
    let failed = |_| "Otto could not open a connection. Try again.".to_string();
    let socket = udp::connect(to).map_err(failed)?;
    let viewer = Arc::new(Viewer {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        session,
        name: grant.name,
        owner: caller,
        inbox: Inbox::new().map_err(failed)?,
        view_only: AtomicBool::new(false),
        // Nothing copied goes anywhere before the page has said that it may.
        clipboard: AtomicBool::new(false),
        live: AtomicBool::new(false),
        over: AtomicBool::new(false),
        asked: Mutex::new(None),
        shown: Mutex::new(Vec::new()),
    });
    let id = viewer.id;
    viewer.owner.with_window(|window| {
        let Place {
            x,
            y,
            width,
            height,
        } = place;
        // SAFETY: main thread, and the window is open.
        if !unsafe { otto_view_open(id, window.ns_window()?, x, y, width, height) } {
            return Err("This Mac needs macOS 14 or later to show another one.".into());
        }
        lock(&VIEWS).insert(id, viewer.clone());
        Ok(())
    })?;
    viewer.status(Some(&format!("Connecting to {}…", viewer.name)));
    viewer.phase("connecting", None);
    RUNNING.fetch_add(1, Ordering::SeqCst);
    let (own, key) = (viewer.clone(), grant.key);
    let started = udp::thread("screen viewer", move || {
        let run = || Line::new(own.clone(), key, to, socket).run();
        if crate::panic_guard::guard("screen viewer", run).is_none() {
            own.end("Otto had a problem with this screen. Open it again.");
        }
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    });
    if let Err(e) = started {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        on_main(move || viewer.close());
        return Err(failed(e));
    }
    tokio::spawn(async move {
        while by_id(id).is_some() {
            tokio::time::sleep(LOOK).await;
            sweep();
        }
    });
    Ok(())
}

// The rest runs on the main thread, inside the caller's with_window.

pub fn screen_bounds(caller: &Document, session: &str, place: Place) -> Result<(), String> {
    let (viewer, p) = (owned(caller, session)?, place.checked()?);
    // SAFETY: main thread, plain values.
    unsafe { otto_view_bounds(viewer.id, p.x, p.y, p.width, p.height) };
    Ok(())
}

pub fn screen_visible(caller: &Document, session: &str, visible: bool) -> Result<(), String> {
    let viewer = owned(caller, session)?;
    // SAFETY: main thread, plain values.
    unsafe { otto_view_visible(viewer.id, visible) };
    Ok(())
}

pub fn screen_focus(caller: &Document, session: &str) -> Result<(), String> {
    let viewer = owned(caller, session)?;
    // SAFETY: main thread, plain value.
    unsafe { otto_view_focus(viewer.id) };
    Ok(())
}

pub fn screen_show(caller: &Document, session: &str, target: String) -> Result<(), String> {
    let viewer = owned(caller, session)?;
    if !(target.starts_with("screen:") || target.starts_with("app:")) || target.len() > 300 {
        return Err("Unknown screen or app".into());
    }
    let text = c_text(&target);
    *lock(&viewer.asked) = Some(Asked {
        target: target.clone(),
        until: u64::MAX,
    });
    // SAFETY: main thread; the text lives through the call.
    unsafe { otto_view_target(viewer.id, text.as_ptr()) };
    viewer.push(Work::Show(target));
    Ok(())
}

pub struct Options {
    pub view_only: bool,
    pub all_shortcuts: bool,
    pub actual: bool,
    /// 0: the other Mac chooses.
    pub max_side: u32,
    pub clipboard: bool,
}

pub fn screen_options(caller: &Document, session: &str, options: Options) -> Result<(), String> {
    let viewer = owned(caller, session)?;
    let Options {
        view_only,
        all_shortcuts,
        actual,
        max_side,
        clipboard,
    } = options;
    // SAFETY: main thread, plain values.
    unsafe {
        otto_view_options(viewer.id, view_only, all_shortcuts, actual);
        otto_view_clipboard(viewer.id, clipboard, std::ptr::null());
    }
    // After the view: it lets go of held keys first, and those must get through.
    viewer.view_only.store(view_only, Ordering::SeqCst);
    viewer.clipboard.store(clipboard, Ordering::SeqCst);
    viewer.push(Work::Options {
        max_side,
        clipboard,
    });
    Ok(())
}

pub fn screen_send(caller: &Document, session: &str, shortcut: &str) -> Result<(), String> {
    let viewer = owned(caller, session)?;
    let keys = keys_for(shortcut).ok_or("Unknown shortcut")?;
    if viewer.view_only.load(Ordering::SeqCst) {
        return Err(format!("Turn off View Only to control {}.", viewer.name));
    }
    if !viewer.live.load(Ordering::SeqCst) {
        return Err(format!("{} is not connected now.", viewer.name));
    }
    for key in keys {
        viewer.push(Work::Input(key));
    }
    Ok(())
}

/// Black, with the status line if there is one, while there is no picture yet.
pub fn screen_snapshot(caller: &Document, session: &str) -> Result<String, String> {
    let viewer = owned(caller, session)?;
    // SAFETY: main thread; the string is ours to free.
    Ok(unsafe { taken(otto_view_snapshot(viewer.id)) }.unwrap_or_default())
}

pub fn screen_fullscreen(caller: &Document, session: &str) -> Result<(), String> {
    owned(caller, session)?;
    let window = caller.view.window();
    window.set_fullscreen(!window.is_fullscreen()?)
}

pub fn screen_close(caller: &Document, session: &str) -> Result<(), String> {
    // Closed already is fine: a page closes what it is not sure about.
    if let Ok(viewer) = owned(caller, session) {
        viewer.close();
    }
    Ok(())
}

// ---- keys ------------------------------------------------------------------

/// Shortcuts macOS keeps for the Mac a person sits at, as the keys to press over
/// there. Codes are Carbon's kVK_*, flags CGEventFlags.
fn keys_for(shortcut: &str) -> Option<Vec<Input>> {
    const CONTROL: (i32, u64) = (59, 0x4_0000);
    const OPTION: (i32, u64) = (58, 0x8_0000);
    const COMMAND: (i32, u64) = (55, 0x10_0000);
    /// An arrow key says that it is one (fn and number pad).
    const ARROW: u64 = 0x80_0000 | 0x20_0000;
    let (held, key, extra): (&[(i32, u64)], i32, u64) = match shortcut {
        "lock" => (&[CONTROL, COMMAND], 12, 0),
        "spotlight" => (&[COMMAND], 49, 0),
        "switch_app" => (&[COMMAND], 48, 0),
        "mission_control" => (&[CONTROL], 126, ARROW),
        "force_quit" => (&[OPTION, COMMAND], 53, 0),
        _ => return None,
    };
    let press = |kind, code, down: bool, flags| Input {
        kind,
        x: 0.5,
        y: 0.5,
        a: code,
        b: i32::from(down),
        flags,
        ..Input::default()
    };
    let mut flags = 0;
    let mut keys = Vec::new();
    for &(code, flag) in held {
        flags |= flag;
        keys.push(press(IN_FLAGS, code, true, flags));
    }
    keys.push(press(IN_KEY, key, true, flags | extra));
    keys.push(press(IN_KEY, key, false, flags | extra));
    for &(code, flag) in held.iter().rev() {
        flags &= !flag;
        keys.push(press(IN_FLAGS, code, false, flags));
    }
    Some(keys)
}

/// The shortcuts that stay here, as the view names them.
fn known_chord(chord: &str) -> bool {
    matches!(chord, "previous" | "next" | "leave" | "fullscreen")
        || matches!(chord.as_bytes(), [b'1'..=b'9'])
}

/// Letting go always gets through. Everything else waits for nobody: a key typed
/// into a frozen picture must not arrive a minute later.
fn passes(kind: u8, b: i32, may_press: bool) -> bool {
    may_press || kind == IN_UP || (matches!(kind, IN_KEY | IN_FLAGS) && b == 0)
}

// ---- the link ----------------------------------------------------------------

/// Everything the link thread has; nobody else touches it.
struct Line {
    viewer: Arc<Viewer>,
    link: ViewerLink,
    to: SocketAddr,
    socket: UdpSocket,
    target: String,
    max_side: u32,
    clipboard: bool,
    started: u64,
    connected: bool,
    /// "Connecting to …" stays until there is something else to see.
    waiting: bool,
    silent: Option<u64>,
    socket_from: u64,
    stats_at: u64,
    leave: Option<u64>,
}

impl Line {
    fn new(viewer: Arc<Viewer>, key: Key, to: SocketAddr, socket: UdpSocket) -> Self {
        let now = udp::now();
        Self {
            viewer,
            link: ViewerLink::new(key, now),
            to,
            socket,
            target: String::new(),
            max_side: 0,
            clipboard: false,
            started: now,
            connected: false,
            waiting: true,
            silent: None,
            socket_from: now,
            stats_at: now + SECOND,
            leave: None,
        }
    }

    fn run(mut self) {
        let _ = self.viewer.inbox.waiter.watch(&self.socket);
        let (now, clipboard) = (udp::now(), self.clipboard);
        self.link.message(now, &ViewerMsg::Options { clipboard });
        self.show(now);
        let mut buffer = [0; LARGEST];
        let mut events = Vec::new();
        loop {
            // Bounded, so that a flood cannot keep the answers from going out.
            for _ in 0..256 {
                match self.socket.recv(&mut buffer) {
                    Ok(length) => {
                        self.link
                            .receive(udp::now(), &buffer[..length], &mut events);
                        // A picture goes to the decoder before anything else.
                        for event in events.drain(..) {
                            self.event(event);
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    // Nothing more, or nobody there just now.
                    Err(_) => break,
                }
            }
            for work in self.viewer.inbox.take() {
                self.work(work);
            }
            // What an event answers goes out with the next poll, so look again.
            let next = loop {
                let socket = &self.socket;
                let next = self.link.poll(
                    udp::now(),
                    &mut |packet| {
                        // A lost packet like any other.
                        let _ = udp::send(socket, None, packet);
                    },
                    &mut events,
                );
                if events.is_empty() {
                    break next;
                }
                for event in std::mem::take(&mut events) {
                    self.event(event);
                }
            };
            let now = udp::now();
            if self.leave.is_some_and(|at| now >= at) {
                return;
            }
            let own = self.tend(now);
            self.viewer.inbox.waiter.wait(next.min(own));
        }
    }

    fn work(&mut self, work: Work) {
        let now = udp::now();
        match work {
            Work::Input(input) => self.link.input(now, input),
            Work::Shown {
                picture,
                decoded,
                at,
            } => self.link.shown(now, picture, decoded, at),
            Work::Broken => self.link.broken(now),
            Work::Show(target) => {
                self.target = target;
                self.show(now);
            }
            Work::Options {
                max_side,
                clipboard,
            } => {
                let resized = self.max_side != max_side;
                self.max_side = max_side;
                self.clipboard = clipboard;
                self.link.message(now, &ViewerMsg::Options { clipboard });
                if resized {
                    self.show(now);
                }
            }
            Work::Clipboard(text) => {
                if self.clipboard {
                    self.link.message(now, &ViewerMsg::Clipboard { text });
                }
            }
            Work::End(why) => self.end(&why, true),
        }
    }

    /// The link keeps the newest of each message until the other Mac has it, also
    /// before the first connection.
    fn show(&mut self, now: u64) {
        let show = ViewerMsg::Show {
            target: self.target.clone(),
            max_side: self.max_side,
        };
        self.link.message(now, &show);
        self.expect(now);
    }

    fn expect(&self, now: u64) {
        if let Some(asked) = lock(&self.viewer.asked).as_mut() {
            asked.until = if self.connected {
                now + SWITCH
            } else {
                u64::MAX
            };
        }
    }

    fn event(&mut self, event: ViewerEvent) {
        let viewer = &self.viewer;
        if self.leave.is_some() {
            return;
        }
        match event {
            ViewerEvent::Connected => {
                self.connected = true;
                self.silent = None;
                self.expect(udp::now());
                self.viewer.live.store(true, Ordering::SeqCst);
                if !self.waiting {
                    self.viewer.status(None);
                }
                self.viewer.phase("connected", None);
            }
            ViewerEvent::Silent => {
                if self.connected && self.silent.is_none() {
                    let now = udp::now();
                    self.silent = Some(now);
                    self.socket_from = 0;
                    viewer.live.store(false, Ordering::SeqCst);
                    viewer.status(Some("Reconnecting…"));
                    viewer.phase("reconnecting", None);
                }
            }
            ViewerEvent::Picture { id, data, flags } => {
                if std::mem::take(&mut self.waiting) {
                    viewer.status(None);
                }
                probe::seen(&viewer.session, || Seen::picture(id, flags, &data));
                // SAFETY: any thread; the bytes live through the call.
                unsafe { otto_view_picture(viewer.id, id, data.as_ptr(), data.len(), flags) };
            }
            ViewerEvent::Message(HostMsg::State(state)) => {
                // The page then says why there is no picture.
                if state.note.is_some() && std::mem::take(&mut self.waiting) {
                    viewer.status(None);
                }
                viewer.showing(&state);
                if let Ok(state) = serde_json::to_value(HostMsg::State(state)) {
                    viewer.emit(state);
                }
            }
            ViewerEvent::Message(cursor @ HostMsg::Cursor { .. }) => {
                if let Ok(cursor) = serde_json::to_string(&cursor) {
                    let (id, cursor) = (viewer.id, c_text(&cursor));
                    // SAFETY: main thread; the text lives through the call.
                    on_main(move || unsafe { otto_view_cursor(id, cursor.as_ptr()) });
                }
            }
            ViewerEvent::Message(HostMsg::Clipboard { text }) => {
                if self.clipboard && text.len() <= MAX_CLIPBOARD {
                    let (id, text) = (viewer.id, c_text(&text));
                    // SAFETY: main thread; the text lives through the call.
                    on_main(move || unsafe { otto_view_clipboard(id, true, text.as_ptr()) });
                }
            }
            ViewerEvent::Message(HostMsg::Bye { why }) => self.end(&why, false),
            ViewerEvent::Message(HostMsg::Unknown) => {}
        }
    }

    /// What this side does by the clock. Returns when it wants to look again.
    fn tend(&mut self, now: u64) -> u64 {
        if let Some(at) = self.leave {
            return at;
        }
        if !self.connected {
            let end = self.started + TIME_TO_CONNECT;
            if now < end {
                return end;
            }
            let name = &self.viewer.name;
            let why = format!(
                "{name} did not answer. Check that both Macs are on the same network or on \
                 Tailscale, and that the firewall on {name} lets Otto in."
            );
            self.end(&why, true);
            return now;
        }
        if let Some(since) = self.silent {
            if now >= since + PATIENCE {
                let why = format!("{} did not come back.", self.viewer.name);
                self.end(&why, true);
                return now;
            }
            if now >= self.socket_from + NEW_SOCKET {
                self.socket_from = now;
                if let Ok(socket) = udp::connect(self.to) {
                    let _ = self.viewer.inbox.waiter.watch(&socket);
                    self.socket = socket;
                }
            }
            return (since + PATIENCE).min(self.socket_from + NEW_SOCKET);
        }
        if now >= self.stats_at {
            self.stats_at = now + SECOND;
            let s = self.link.stats(now);
            probe::seen(&self.viewer.session, || Seen::Parts(self.link.parts(now)));
            self.viewer.emit(json!({
                "kind": "stats",
                "fps": s.fps,
                "delay_ms": s.delay_ms,
                "slow_ms": s.slow_ms,
                "link_ms": s.link_ms,
                "mbps": s.mbps,
                "loss": s.loss / 100.0,
            }));
        }
        self.stats_at
    }

    /// `tell`: the other Mac does not know it yet.
    fn end(&mut self, why: &str, tell: bool) {
        if self.leave.is_none() {
            let now = udp::now();
            if tell {
                self.link.message(now, &ViewerMsg::Bye);
            }
            self.leave = Some(now + LINGER);
            self.viewer.end(why);
        }
    }
}

// ---- called by native/screen_view.m, from any thread -----------------------

#[no_mangle]
extern "C" fn otto_view_input(
    id: u64,
    kind: u32,
    x: f32,
    y: f32,
    a: i32,
    b: i32,
    c: i32,
    d: i32,
    flags: u64,
) {
    crate::panic_guard::guard("screen input", || {
        let (Some(viewer), Ok(kind)) = (by_id(id), u8::try_from(kind)) else {
            return;
        };
        let may_press =
            viewer.live.load(Ordering::SeqCst) && !viewer.view_only.load(Ordering::SeqCst);
        if passes(kind, b, may_press) {
            viewer.push(Work::Input(Input {
                id: 0,
                kind,
                x,
                y,
                a,
                b,
                c,
                d,
                flags,
            }));
        }
    });
}

#[no_mangle]
extern "C" fn otto_view_shown(id: u64, picture: u32, decoded: u64, at: u64) {
    crate::panic_guard::guard("screen shown", || {
        if let Some(viewer) = by_id(id) {
            probe::seen(&viewer.session, || Seen::Shown { id: picture, at });
            viewer.push(Work::Shown {
                picture,
                decoded,
                at,
            });
        }
    });
}

#[no_mangle]
extern "C" fn otto_view_broken(id: u64) {
    crate::panic_guard::guard("screen broken", || {
        if let Some(viewer) = by_id(id) {
            viewer.push(Work::Broken);
        }
    });
}

#[no_mangle]
extern "C" fn otto_view_chord(id: u64, chord: *const c_char) {
    crate::panic_guard::guard("screen chord", || {
        // SAFETY: NULL or a string that lives through this call.
        let chord = unsafe { borrowed(chord) }.filter(|c| known_chord(c));
        if let (Some(viewer), Some(chord)) = (by_id(id), chord) {
            if chord == "leave" {
                // The page cannot take the keyboard from a native view itself.
                let viewer = viewer.clone();
                on_main(move || {
                    let page = &viewer.owner;
                    let _ = page.with_window(|_| page.view.set_focus());
                });
            }
            viewer.emit(json!({ "kind": "chord", "chord": chord }));
        }
    });
}

#[no_mangle]
extern "C" fn otto_view_copied(id: u64, text: *const c_char) {
    crate::panic_guard::guard("screen clipboard", || {
        let Some(viewer) = by_id(id).filter(|v| v.clipboard.load(Ordering::SeqCst)) else {
            return;
        };
        // SAFETY: NULL or a string that lives through this call.
        let text = unsafe { borrowed(text) }.filter(|t| t.len() <= MAX_CLIPBOARD);
        if let Some(text) = text {
            viewer.push(Work::Clipboard(text));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_screen_link::{IN_DOWN, IN_MOVE};

    fn grant_until(until: u64) -> Grant {
        Grant {
            key: [1; 32],
            address: "100.64.0.2".into(),
            port: 4000,
            name: "Studio".into(),
            until,
        }
    }

    #[test]
    fn a_grant_works_once_and_only_in_time() {
        let mut grants = Grants::default();
        grants.add("a".into(), grant_until(100), 0);
        assert!(
            grants.take("b", 1).is_none(),
            "another session gets nothing"
        );
        assert!(grants.take("a", 99).is_some());
        assert!(grants.take("a", 99).is_none(), "used");
        grants.add("a".into(), grant_until(100), 0);
        assert!(grants.take("a", 100).is_none(), "too late");
        assert!(grants.0.is_empty());
        // One nobody came for goes with the next.
        grants.add("old".into(), grant_until(100), 0);
        grants.add("new".into(), grant_until(300), 200);
        assert_eq!(grants.0.keys().collect::<Vec<_>>(), ["new"]);
    }

    #[tokio::test]
    async fn a_page_may_ask_before_its_grant_arrives() {
        let asks = tokio::spawn(granted("early"));
        tokio::task::yield_now().await;
        let key = otto_screen_link::key_to_text(&[3; 32]);
        grant("other".into(), &key, "::1".into(), 1, "Other");
        grant("early".into(), &key, "::1".into(), 5000, "Studio");
        let got = asks.await.unwrap().expect("the grant that came later");
        assert_eq!((got.port, got.key), (5000, [3; 32]));
        assert!(lock(&GRANTS).take("early", udp::now()).is_none());
        // A key that is not one opens nothing.
        grant("bad".into(), "AAAA", "::1".into(), 1, "Studio");
        assert!(lock(&GRANTS).take("bad", udp::now()).is_none());
        revoke("other");
        assert!(lock(&GRANTS).take("other", udp::now()).is_none());
    }

    fn typed(shortcut: &str) -> Vec<(u8, i32, i32, u64)> {
        let keys = keys_for(shortcut).unwrap();
        keys.iter().map(|k| (k.kind, k.a, k.b, k.flags)).collect()
    }

    #[test]
    fn shortcuts_are_the_keys_macos_expects() {
        assert_eq!(
            typed("lock"),
            [
                (IN_FLAGS, 59, 1, 0x4_0000),
                (IN_FLAGS, 55, 1, 0x14_0000),
                (IN_KEY, 12, 1, 0x14_0000),
                (IN_KEY, 12, 0, 0x14_0000),
                (IN_FLAGS, 55, 0, 0x4_0000),
                (IN_FLAGS, 59, 0, 0),
            ]
        );
        assert_eq!(typed("spotlight")[1], (IN_KEY, 49, 1, 0x10_0000));
        assert_eq!(typed("switch_app")[1], (IN_KEY, 48, 1, 0x10_0000));
        assert_eq!(typed("mission_control")[1], (IN_KEY, 126, 1, 0xa4_0000));
        assert_eq!(typed("force_quit")[2], (IN_KEY, 53, 1, 0x18_0000));
        assert!(keys_for("restart").is_none());
    }

    #[test]
    fn every_shortcut_lets_go_of_what_it_pressed() {
        let all = [
            "lock",
            "spotlight",
            "switch_app",
            "mission_control",
            "force_quit",
        ];
        for shortcut in all {
            let mut held = Vec::new();
            for (_, code, down, _) in typed(shortcut) {
                if down == 1 {
                    held.push(code);
                } else {
                    assert_eq!(held.pop(), Some(code), "{shortcut}");
                }
            }
            assert!(held.is_empty(), "{shortcut}");
            assert_eq!(typed(shortcut).last().unwrap().3, 0, "{shortcut}");
        }
    }

    #[test]
    fn only_known_chords_reach_the_page() {
        for chord in ["previous", "next", "1", "9", "leave", "fullscreen"] {
            assert!(known_chord(chord), "{chord}");
        }
        for chord in ["0", "10", "", "quit", "Next"] {
            assert!(!known_chord(chord), "{chord}");
        }
    }

    #[test]
    fn viewing_only_still_lets_go() {
        assert!(!passes(IN_MOVE, 0, false));
        assert!(!passes(IN_DOWN, 1, false));
        assert!(!passes(IN_KEY, 1, false));
        assert!(!passes(IN_FLAGS, 1, false));
        for (kind, b) in [(IN_UP, 1), (IN_KEY, 0), (IN_FLAGS, 0)] {
            assert!(passes(kind, b, false));
        }
        assert!(passes(IN_KEY, 1, true));
    }

    #[test]
    fn a_switch_is_not_undone_by_news_from_before_it() {
        let asked = Asked {
            target: "screen:2".into(),
            until: 100,
        };
        let state = |showing: &str, note: Option<&str>| HostState {
            showing: showing.into(),
            note: note.map(Into::into),
            ..HostState::default()
        };
        assert!(waits(Some(&asked), &state("screen:1", None), 50));
        assert!(!waits(Some(&asked), &state("screen:2", None), 50));
        // The other Mac said why it did not switch, or never answered.
        assert!(!waits(Some(&asked), &state("screen:1", Some("Gone.")), 50));
        assert!(!waits(Some(&asked), &state("screen:1", None), 100));
        assert!(!waits(None, &state("screen:1", None), 50));
    }
}
