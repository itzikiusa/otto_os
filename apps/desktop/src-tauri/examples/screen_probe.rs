//! One Mac shows its screens to itself: the real capture, encoder, link, decoder
//! and view in one process, over loopback. Prints what it measured and ends with
//! 0 only when every display was shown, fluently and soon enough.
//!
//! Run: cargo run --example screen_probe
//! Someone may be using this Mac: the windows are small, let clicks through and
//! never come to the front, and nothing is typed, clicked, copied or locked. It
//! needs Screen Recording for the app it is started from.
use objc2::{class, msg_send, runtime::AnyObject};
use objc2_foundation::{NSData, NSPoint, NSRect, NSSize, NSString};
use otto_desktop::native::{self, probe, probe::screen, AppHandle, WebviewUrl};
use otto_desktop::native::{Webview, WebviewWindowBuilder};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// The whole run, whatever happens.
const LIMIT: Duration = Duration::from_secs(88);
const SIZE: (f64, f64) = (480., 300.);
const MARK: f64 = 64.;
/// One colour per display, so that a picture shows where it is from.
const COLOURS: [(&str, [f64; 3]); 6] = [
    ("red", [0.92, 0.10, 0.10]),
    ("green", [0.10, 0.80, 0.20]),
    ("blue", [0.10, 0.20, 0.95]),
    ("yellow", [0.95, 0.90, 0.10]),
    ("magenta", [0.90, 0.10, 0.90]),
    ("cyan", [0.10, 0.85, 0.90]),
];

/// The same page in both windows; only the one with #/moving moves.
const PAGE: &str = r#"<!doctype html><title>Screen probe</title><style>
body{margin:0;background:#101418;color:#e8e8e8;font:13px/1.4 -apple-system;overflow:hidden}
.moving{display:none} .on .moving{display:block}
.bar{position:absolute;width:70px;height:34px;border-radius:6px;animation:across 2.2s linear infinite alternate}
.text{position:absolute;top:150px;left:12px;right:12px;animation:up 6s linear infinite}
@keyframes across{from{transform:translateX(0)}to{transform:translateX(410px)}}
@keyframes up{from{transform:translateY(140px)}to{transform:translateY(-140px)}}
</style><body><div class=moving>
<div class=bar style="top:10px;background:#e5484d"></div>
<div class=bar style="top:54px;background:#46a758;animation-duration:1.7s"></div>
<div class=bar style="top:98px;background:#3e63dd;animation-duration:1.3s"></div>
<div class=text>The quick brown fox jumps over the lazy dog.<br>0123456789 Sphinx of black quartz, judge my vow.<br>
fn main() { println!("sharp text is the hard part"); }<br>Pack my box with five dozen liquor jugs.</div></div>
<script>if(location.hash.includes('moving'))document.body.className='on'</script>"#;

type Object = *mut AnyObject;

// ---- what macOS says about the displays --------------------------------------

#[derive(Clone, Debug)]
struct Display {
    id: String,
    name: String,
    main: bool,
    /// Points; AppKit counts y from the bottom.
    frame: NSRect,
    usable: NSRect,
    refresh: isize,
    colour: usize,
}

fn text(string: Object) -> String {
    if string.is_null() {
        return String::new();
    }
    // SAFETY: an NSString that lives through this call.
    unsafe { (*string.cast::<NSString>()).to_string() }
}

/// Asked of AppKit directly, not through the code under test.
fn displays() -> Vec<Display> {
    native::on_main(|| unsafe {
        let screens: Object = msg_send![class!(NSScreen), screens];
        let count: usize = msg_send![screens, count];
        (0..count)
            .map(|i| {
                let one: Object = msg_send![screens, objectAtIndex: i];
                let about: Object = msg_send![one, deviceDescription];
                let key = NSString::from_str("NSScreenNumber");
                let number: Object = msg_send![about, objectForKey: &*key];
                let number: u32 = msg_send![number, unsignedIntValue];
                let name: Object = msg_send![one, localizedName];
                Display {
                    id: format!("screen:{number}"),
                    name: text(name),
                    // The first one has the menu bar.
                    main: i == 0,
                    frame: msg_send![one, frame],
                    usable: msg_send![one, visibleFrame],
                    refresh: msg_send![one, maximumFramesPerSecond],
                    colour: i % COLOURS.len(),
                }
            })
            .collect()
    })
}

/// The app in front now: showing it changes nothing for the person using it.
fn front_app() -> (String, String) {
    native::on_main(|| unsafe {
        let space: Object = msg_send![class!(NSWorkspace), sharedWorkspace];
        let app: Object = msg_send![space, frontmostApplication];
        if app.is_null() {
            return Default::default();
        }
        let id: Object = msg_send![app, bundleIdentifier];
        let name: Object = msg_send![app, localizedName];
        (text(id), text(name))
    })
}

fn is_active() -> bool {
    native::on_main(|| unsafe {
        let app: Object = msg_send![class!(NSApplication), sharedApplication];
        msg_send![app, isActive]
    })
}

// ---- windows -------------------------------------------------------------------

/// Main thread. In sight, and in nobody's way.
unsafe fn put(window: Object, at: NSPoint) {
    let _: () = msg_send![window, setIgnoresMouseEvents: true];
    let _: () = msg_send![window, setFrameOrigin: at];
    let _: () = msg_send![window, orderFrontRegardless];
}

fn corner(on: &Display, size: (f64, f64)) -> NSPoint {
    let u = on.usable;
    NSPoint::new(u.origin.x + u.size.width - size.0 - 20., u.origin.y + 20.)
}

fn window(app: &AppHandle, label: &str, route: &str, at: NSPoint) -> native::Result<Webview> {
    let window = WebviewWindowBuilder::new(app, label, WebviewUrl::App(route.into()))
        .panel()
        .visible(false)
        .incognito(true)
        .background_throttling(wry::BackgroundThrottlingPolicy::Disabled)
        .inner_size(SIZE.0, SIZE.1)
        .build()?;
    // SAFETY: main thread, and the window is open. A panel that may take the
    // keyboard at once would bring the whole app to the front.
    unsafe {
        let panel: Object = window.ns_window()?.cast();
        let _: () = msg_send![panel, setBecomesKeyOnlyIfNeeded: true];
        put(panel, at);
    }
    Ok(window.webview())
}

/// A small square in the lower left corner of a display.
fn mark(on: &Display) {
    let u = on.usable;
    let [r, g, b] = COLOURS[on.colour].1;
    let rect = NSRect::new(
        NSPoint::new(u.origin.x + 20., u.origin.y + 20.),
        NSSize::new(MARK, MARK),
    );
    const BORDERLESS_AND_ASIDE: usize = 1 << 7;
    const BUFFERED: usize = 2;
    const STATUS_LEVEL: isize = 25;
    const EVERY_SPACE: usize = 1 | 1 << 6 | 1 << 8;
    // SAFETY: main thread. The panel stays until the process ends.
    unsafe {
        let panel: Object = msg_send![class!(NSPanel), alloc];
        let panel: Object = msg_send![panel, initWithContentRect: rect,
            styleMask: BORDERLESS_AND_ASIDE, backing: BUFFERED, defer: false];
        let colour: Object =
            msg_send![class!(NSColor), colorWithSRGBRed: r, green: g, blue: b, alpha: 1f64];
        let _: () = msg_send![panel, setBackgroundColor: colour];
        let _: () = msg_send![panel, setHidesOnDeactivate: false];
        let _: () = msg_send![panel, setLevel: STATUS_LEVEL];
        let _: () = msg_send![panel, setCollectionBehavior: EVERY_SPACE];
        put(panel, rect.origin);
    }
}

/// The colour at the mark of `display` in a picture of it, as the view shows it.
fn colour_seen(jpeg: &str, display: &Display, picture: (f64, f64)) -> Option<&'static str> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(jpeg.strip_prefix("data:image/jpeg;base64,")?)
        .ok()?;
    let (f, u) = (display.frame, display.usable);
    let across = (u.origin.x + 20. + MARK / 2. - f.origin.x) / f.size.width;
    let down = 1. - (u.origin.y + 20. + MARK / 2. - f.origin.y) / f.size.height;
    let k = (SIZE.0 / picture.0).min(SIZE.1 / picture.1);
    let (w, h) = (picture.0 * k, picture.1 * k);
    let (x, y) = (
        ((SIZE.0 - w) / 2. + across * w) / SIZE.0,
        ((SIZE.1 - h) / 2. + down * h) / SIZE.1,
    );
    let rgb = native::on_main(move || unsafe {
        let data = NSData::with_bytes(&bytes);
        let image: Object = msg_send![class!(NSBitmapImageRep), imageRepWithData: &*data];
        if image.is_null() {
            return None;
        }
        let (wide, high): (isize, isize) =
            (msg_send![image, pixelsWide], msg_send![image, pixelsHigh]);
        let colour: Object = msg_send![image,
            colorAtX: (x * wide as f64) as isize, y: (y * high as f64) as isize];
        if colour.is_null() {
            return None;
        }
        let rgb: [f64; 3] = [
            msg_send![colour, redComponent],
            msg_send![colour, greenComponent],
            msg_send![colour, blueComponent],
        ];
        Some(rgb)
    })?;
    let far = |c: &[f64; 3]| c.iter().zip(rgb).map(|(a, b)| (a - b).powi(2)).sum::<f64>();
    COLOURS
        .iter()
        .filter(|c| far(&c.1) < 0.15)
        .min_by(|a, b| far(&a.1).total_cmp(&far(&b.1)))
        .map(|c| c.0)
}

// ---- what the running session does ---------------------------------------------

#[derive(Clone, Default)]
struct Picture {
    target: String,
    refined: bool,
    came: u64,
    /// None: not known yet. 0: never on the glass.
    shown: Option<u64>,
}

#[derive(Default)]
struct Watched {
    session: String,
    target: String,
    pictures: HashMap<u32, Picture>,
    state: Value,
    connected: bool,
    ended: Option<String>,
    stats: Vec<(u64, Value)>,
    parts: Vec<(u64, [f64; 4])>,
}

static WATCHED: Mutex<Option<Watched>> = Mutex::new(None);

fn watched() -> MutexGuard<'static, Option<Watched>> {
    WATCHED.lock().unwrap_or_else(|e| e.into_inner())
}

fn look<T>(at: impl FnOnce(&mut Watched) -> T) -> T {
    at(watched().get_or_insert_default())
}

fn seen(session: &str, what: screen::Seen) {
    let now = screen::now();
    look(|w| {
        if w.session != session {
            return;
        }
        match what {
            screen::Seen::Event(e) => match e["kind"].as_str() {
                Some("state") => w.state = e,
                Some("stats") => w.stats.push((now, e)),
                Some("link") => match e["phase"].as_str() {
                    Some("connected") => w.connected = true,
                    Some("ended") => {
                        w.ended = Some(e["why"].as_str().unwrap_or_default().into());
                    }
                    _ => {}
                },
                _ => {}
            },
            screen::Seen::Picture {
                id,
                refined,
                target,
                at,
            } => {
                if let Some(target) = target {
                    w.target = target;
                }
                let picture = Picture {
                    target: w.target.clone(),
                    refined,
                    came: at,
                    shown: None,
                };
                w.pictures.insert(id, picture);
            }
            screen::Seen::Shown { id, at } => {
                if let Some(picture) = w.pictures.get_mut(&id) {
                    picture.shown = Some(at);
                }
            }
            screen::Seen::Parts(p) => w
                .parts
                .push((now, [p.host_ms, p.network_ms, p.decode_ms, p.display_ms])),
        }
    });
}

/// None: it did not happen in time.
fn wait<T>(limit: Duration, mut ready: impl FnMut(&mut Watched) -> Option<T>) -> Option<T> {
    let end = screen::now() + limit.as_nanos() as u64;
    loop {
        if let Some(found) = look(&mut ready) {
            return Some(found);
        }
        if screen::now() > end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

// ---- a network that loses packets ------------------------------------------------

struct Forwarder {
    port: u16,
    stop: Arc<AtomicBool>,
    passed: Arc<AtomicU64>,
    lost: Arc<AtomicU64>,
}

/// Loses about one datagram in a hundred, each way.
fn forwarder(to: u16) -> std::io::Result<Forwarder> {
    use std::os::fd::AsRawFd;
    let near = UdpSocket::bind("127.0.0.1:0")?;
    let far = UdpSocket::bind("127.0.0.1:0")?;
    far.connect(("127.0.0.1", to))?;
    for socket in [&near, &far] {
        socket.set_read_timeout(Some(Duration::from_millis(100)))?;
        let size: libc::c_int = 4 << 20;
        for option in [libc::SO_RCVBUF, libc::SO_SNDBUF] {
            // SAFETY: an open socket and an int that lives through the call.
            unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    option,
                    std::ptr::from_ref(&size).cast(),
                    size_of_val(&size) as libc::socklen_t,
                )
            };
        }
    }
    let port = near.local_addr()?.port();
    let made = Forwarder {
        port,
        stop: Arc::default(),
        passed: Arc::default(),
        lost: Arc::default(),
    };
    let viewer = Arc::new(Mutex::new(None));
    for back in [false, true] {
        let (near, far, viewer) = (near.try_clone()?, far.try_clone()?, viewer.clone());
        let (stop, passed, lost) = (made.stop.clone(), made.passed.clone(), made.lost.clone());
        std::thread::spawn(move || {
            let mut buffer = [0; 2048];
            let mut dice = 0x9E37_79B9_7F4A_7C15u64 ^ u64::from(back);
            while !stop.load(Ordering::Relaxed) {
                let got = if back {
                    far.recv(&mut buffer)
                } else {
                    near.recv_from(&mut buffer).map(|(length, from)| {
                        *viewer.lock().unwrap() = Some(from);
                        length
                    })
                };
                let Ok(length) = got else { continue };
                dice ^= dice << 13;
                dice ^= dice >> 7;
                dice ^= dice << 17;
                if dice.is_multiple_of(100) {
                    lost.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                passed.fetch_add(1, Ordering::Relaxed);
                let to = *viewer.lock().unwrap();
                let _ = match (back, to) {
                    (false, _) => far.send(&buffer[..length]),
                    (true, Some(to)) => near.send_to(&buffer[..length], to),
                    (true, None) => Ok(0),
                };
            }
        });
    }
    Ok(made)
}

// ---- this process ------------------------------------------------------------------

/// Megabytes that are this process's own, and its threads.
fn footprint() -> (f64, i32) {
    // SAFETY: two structs of the sizes the calls expect.
    unsafe {
        let pid = libc::getpid();
        let mut usage: libc::rusage_info_v4 = std::mem::zeroed();
        let into: *mut libc::rusage_info_v4 = &mut usage;
        libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, into.cast());
        let mut task: libc::proc_taskinfo = std::mem::zeroed();
        let size = size_of::<libc::proc_taskinfo>() as libc::c_int;
        let into: *mut libc::proc_taskinfo = &mut task;
        libc::proc_pidinfo(pid, libc::PROC_PIDTASKINFO, 0, into.cast(), size);
        (
            usage.ri_phys_footprint as f64 / 1048576.,
            task.pti_threadnum,
        )
    }
}

/// The program macOS asks about when this one wants to see the screen.
fn responsible() -> String {
    // SAFETY: a function that takes and gives a process number; a buffer of the
    // size macOS asks for.
    unsafe {
        let name = c"responsibility_get_pid_responsible_for_pid";
        let found = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
        if found.is_null() {
            return "unknown".into();
        }
        let find: extern "C" fn(libc::pid_t) -> libc::pid_t = std::mem::transmute(found);
        let pid = find(libc::getpid());
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let length = libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32);
        path.truncate(length.max(0) as usize);
        format!("{} (pid {pid})", String::from_utf8_lossy(&path))
    }
}

// ---- the run ---------------------------------------------------------------------------

struct Run {
    view: Webview,
    runtime: tokio::runtime::Handle,
    failures: Vec<String>,
    session: String,
    count: u32,
}

impl Run {
    fn fail(&mut self, what: impl Into<String>) {
        let what = what.into();
        println!("FAIL {what}");
        self.failures.push(what);
    }

    /// A new session, until its first picture is on the glass. Milliseconds.
    fn open(&mut self, lossy: bool) -> Result<(f64, Option<Forwarder>), String> {
        self.close();
        self.count += 1;
        self.session = format!("probe-{}", self.count);
        let session = self.session.clone();
        *watched() = Some(Watched {
            session: session.clone(),
            ..Watched::default()
        });
        let start = screen::now();
        let (key, port) = screen::allow(&session)?;
        let forwarder = lossy
            .then(|| forwarder(port))
            .transpose()
            .map_err(|e| e.to_string())?;
        let port = forwarder.as_ref().map_or(port, |f| f.port);
        self.runtime
            .block_on(screen::open(&self.view, &session, &key, port, SIZE))?;
        let first = wait(Duration::from_secs(8), |w| {
            if let Some(why) = &w.ended {
                return Some(Err(why.clone()));
            }
            let at = w.pictures.values().filter_map(|p| p.shown);
            at.filter(|at| *at > 0).min().map(Ok)
        });
        match first {
            Some(Ok(at)) => Ok((ms(at.saturating_sub(start)), forwarder)),
            Some(Err(why)) => Err(format!("the session ended: {why}")),
            None => Err(look(|w| {
                format!(
                    "no picture in 8 s (connected: {}, {} pictures came, note: {})",
                    w.connected,
                    w.pictures.len(),
                    w.state["note"]
                )
            })),
        }
    }

    fn close(&mut self) {
        if !self.session.is_empty() && !screen::close(&self.view, &self.session) {
            self.fail(format!("{} did not end within 1 s", self.session));
        }
        self.session.clear();
    }

    /// Milliseconds from asking for `target` to its first live picture.
    fn switch(&mut self, target: &str, name: &str) -> Option<f64> {
        let start = screen::now();
        if let Err(e) = screen::show(&self.view, &self.session, target) {
            self.fail(format!("{name}: {e}"));
            return None;
        }
        let first = wait(Duration::from_secs(4), |w| {
            let new = w.pictures.values();
            let new = new.filter(|p| p.target == target && p.came > start);
            new.filter_map(|p| p.shown).filter(|at| *at > 0).min()
        });
        let named = wait(Duration::from_secs(1), |w| {
            (w.state["showing"] == target).then_some(())
        });
        if named.is_none() {
            let (showing, note) =
                look(|w| (w.state["showing"].to_string(), w.state["note"].to_string()));
            self.fail(format!("{name}: the state says {showing}, note {note}"));
        }
        if first.is_none() {
            self.fail(format!("{name}: no live picture in 4 s"));
        }
        first.map(|at| ms(at.saturating_sub(start)))
    }

    /// Ten seconds of what is shown now.
    fn steady(&mut self, what: &str) -> Value {
        std::thread::sleep(Duration::from_millis(1500));
        let start = screen::now();
        std::thread::sleep(Duration::from_secs(10));
        let end = screen::now();
        std::thread::sleep(Duration::from_millis(250));
        let inside = |at: u64| at >= start && at < end;
        let numbers = look(|w| {
            let live = || w.pictures.values().filter(|p| !p.refined);
            let mut at: Vec<u64> = live()
                .filter_map(|p| p.shown)
                .filter(|a| inside(*a))
                .collect();
            at.sort_unstable();
            let came = live().filter(|p| inside(p.came)).count();
            let dropped = live()
                .filter(|p| inside(p.came) && p.shown.is_none_or(|a| a == 0))
                .count();
            let gap = at
                .windows(2)
                .map(|p| p[1] - p[0])
                .max()
                .unwrap_or(end - start);
            let late = at.windows(2).filter(|p| p[1] - p[0] > 34 * MS).count();
            let stats: Vec<&Value> = w
                .stats
                .iter()
                .filter(|(at, _)| inside(*at))
                .map(|(_, s)| s)
                .collect();
            let of = |key: &str| {
                let mut all: Vec<f64> = stats.iter().filter_map(|s| s[key].as_f64()).collect();
                all.sort_by(f64::total_cmp);
                all
            };
            let middle = |all: Vec<f64>| all.get(all.len() / 2).copied().unwrap_or(f64::NAN);
            let part = |i: usize| {
                let inside = w.parts.iter().filter(|(at, _)| inside(*at));
                let mut all: Vec<f64> = inside.map(|(_, p)| p[i]).collect();
                all.sort_by(f64::total_cmp);
                middle(all)
            };
            let bytes = of("mbps");
            json!({
                "fps": one(at.len() as f64 * SECOND as f64 / (end - start) as f64),
                "delay_ms": one(middle(of("delay_ms"))),
                "slow_ms": one(middle(of("slow_ms"))),
                "slow_worst_ms": one(of("slow_ms").last().copied().unwrap_or(f64::NAN)),
                "mbps": one(bytes.iter().sum::<f64>() / bytes.len().max(1) as f64),
                "loss_percent": one(100. * middle(of("loss"))),
                "came": came,
                "dropped": dropped,
                "longest_gap_ms": one(ms(gap)),
                "gaps_over_34_ms": late,
                "host_ms": one(part(0)),
                "network_ms": one(part(1)),
                "decode_ms": one(part(2)),
                "display_ms": one(part(3)),
                "picture": [w.state["width"], w.state["height"]],
                "encoder": w.state["encoder"],
            })
        });
        println!("{what}: {numbers}");
        // A number that is missing is not a good one.
        if !numbers["fps"].as_f64().is_some_and(|v| v >= 57.) {
            self.fail(format!("{what}: {} fps, 57 are needed", numbers["fps"]));
        }
        if !numbers["delay_ms"].as_f64().is_some_and(|v| v <= 45.) {
            let delay = &numbers["delay_ms"];
            self.fail(format!("{what}: {delay} ms delay, 45 are allowed"));
        }
        numbers
    }

    fn check_displays(&mut self, real: &[Display]) {
        let listed = look(|w| w.state["screens"].clone());
        let listed = listed.as_array().cloned().unwrap_or_default();
        // The list counts y down from the top of the main display.
        let top = real[0].frame.size.height;
        for d in real {
            let Some(one) = listed.iter().find(|s| s["id"] == d.id.as_str()) else {
                self.fail(format!("{} ({}) is not in the list", d.name, d.id));
                continue;
            };
            let number = |key: &str| one[key].as_f64().unwrap_or(f64::NAN);
            let place = [number("x"), number("y"), number("width"), number("height")];
            let f = d.frame;
            let expected = [
                f.origin.x,
                top - f.origin.y - f.size.height,
                f.size.width,
                f.size.height,
            ];
            if one["name"] != d.name.as_str() || place != expected || one["main"] != d.main {
                self.fail(format!(
                    "{}: listed as {one}, expected {expected:?}, main {}",
                    d.name, d.main
                ));
            }
        }
        if listed.len() != real.len() {
            self.fail(format!(
                "{} displays listed, {} real",
                listed.len(),
                real.len()
            ));
        }
    }

    fn all(&mut self, real: &[Display]) -> Value {
        let first = match self.open(false) {
            Ok((first, _)) => first,
            Err(e) => {
                self.fail(e);
                return json!({});
            }
        };
        println!("first picture after {first:.0} ms");
        // The names come from the main thread a moment later.
        let names = real.iter().map(|d| d.name.clone()).collect::<Vec<_>>();
        wait(Duration::from_secs(1), |w| {
            let list = w.state["screens"].as_array()?;
            list.iter()
                .all(|s| names.iter().any(|n| s["name"] == n.as_str()))
                .then_some(())
        });
        self.check_displays(real);

        // The main one is on view already, so it comes last.
        let mut order: Vec<&Display> = real.iter().collect();
        order.rotate_left(1);
        let mut shown: HashMap<String, Vec<f64>> = HashMap::new();
        let mut right: HashMap<String, bool> = HashMap::new();
        let mut app = json!(null);
        for round in 1..=2 {
            for d in &order {
                let took = self.switch(&d.id, &d.name);
                println!("round {round}, {} ({} Hz): {took:?} ms", d.name, d.refresh);
                shown.entry(d.id.clone()).or_default().extend(took);
                let size = look(|w| (w.state["width"].as_f64(), w.state["height"].as_f64()));
                let colour = COLOURS[d.colour].0;
                let found = match (size, screen::snapshot(&self.view, &self.session)) {
                    ((Some(w), Some(h)), Ok(jpeg)) if w > 0. => colour_seen(&jpeg, d, (w, h)),
                    _ => None,
                };
                let same = found == Some(colour);
                if !same {
                    let name = &d.name;
                    self.fail(format!(
                        "{name}: its mark is {colour}, the picture has {found:?}"
                    ));
                }
                *right.entry(d.id.clone()).or_insert(true) &= same && took.is_some();
                std::thread::sleep(Duration::from_millis(300));
            }
            let (id, name) = front_app();
            let target = format!("app:{id}");
            let listed = look(|w| {
                let apps = w.state["apps"].as_array().cloned().unwrap_or_default();
                apps.iter()
                    .any(|a| a["id"] == target.as_str() && a["name"] == name.as_str())
            });
            if listed {
                let took = self.switch(&target, &name);
                println!("round {round}, the app in front: {took:?} ms");
                shown.entry("app".into()).or_default().extend(took);
                app = json!(shown["app"].len() == round);
                std::thread::sleep(Duration::from_millis(300));
            } else {
                self.fail("the app in front has no window in the list, so no app was tried");
            }
        }
        let slowest = shown.values().flatten().copied().fold(0., f64::max);
        if slowest > 300. {
            self.fail(format!("a switch took {slowest:.0} ms, 300 are allowed"));
        }

        let main = &real[0];
        self.switch(&main.id, &main.name);
        let clean = self.steady("10 s");
        let lossy = match self.open(true) {
            Ok((_, forwarder)) => {
                let mut numbers = self.steady("10 s with loss");
                if let Some(f) = forwarder {
                    f.stop.store(true, Ordering::Relaxed);
                    let lost = f.lost.load(Ordering::Relaxed);
                    let all = lost + f.passed.load(Ordering::Relaxed);
                    println!("the forwarder lost {lost} of {all} datagrams");
                    numbers["datagrams_lost"] = json!([lost, all]);
                }
                numbers
            }
            Err(e) => {
                self.fail(format!("with loss: {e}"));
                json!({})
            }
        };
        self.close();

        // A closed view goes 3 s later: macOS may still be drawing it.
        let settle = Duration::from_millis(3500);
        std::thread::sleep(settle);
        let before = footprint();
        let mut opened = Vec::new();
        for _ in 0..20 {
            match self.open(false) {
                Ok((took, _)) => opened.push(took),
                Err(e) => {
                    self.fail(format!("session {}: {e}", self.count));
                    break;
                }
            }
        }
        self.close();
        std::thread::sleep(settle);
        let after = footprint();
        println!(
            "20 sessions: {:.1} MB and {} threads before, {:.1} MB and {} after",
            before.0, before.1, after.0, after.1
        );
        if after.0 > before.0 + 25. || after.1 > before.1 + 4 {
            self.fail("memory or threads did not come back after 20 sessions");
        }
        let names: Value = real
            .iter()
            .map(|d| {
                json!({
                    "name": d.name,
                    "hz": d.refresh,
                    "shown": right.get(&d.id).copied().unwrap_or(false),
                    "switch_ms": shown.get(&d.id).map(|all| all.iter().map(|v| one(*v)).collect::<Vec<_>>()),
                })
            })
            .collect();
        json!({
            "displays": names,
            "app": app,
            "app_switch_ms": shown.get("app").map(|all| all.iter().map(|v| one(*v)).collect::<Vec<_>>()),
            "slowest_switch_ms": one(slowest),
            "first_picture_ms": one(first),
            "steady": clean,
            "with_loss": lossy,
            "sessions": {
                "opened": opened.len(),
                "slowest_first_picture_ms": one(opened.iter().copied().fold(0., f64::max)),
                "mb": [one(before.0), one(after.0)],
                "threads": [before.1, after.1],
            },
        })
    }
}

fn ms(ns: u64) -> f64 {
    ns as f64 / MS as f64
}
fn one(value: f64) -> f64 {
    (value * 10.).round() / 10.
}

fn main() {
    let permissions = screen_permissions();
    if permissions["capture"] != true {
        eprintln!(
            "Screen Recording is not allowed for this program, so nothing was measured. macOS \
             holds this app responsible: {}. Allow it in System Settings, Privacy & Security, \
             Screen Recording.",
            responsible()
        );
        std::process::exit(1);
    }
    if permissions["locked"] == true || permissions["supported"] != true {
        eprintln!("This Mac is locked, or cannot send its screen. Nothing was measured.");
        std::process::exit(1);
    }
    probe::run_aside(probe::Fixture::Document(PAGE), |app| {
        let real = displays();
        for d in &real {
            println!("display: {d:?}");
        }
        let main = real.first().ok_or("no display")?;
        real.iter().for_each(mark);
        // On another display, or the view would show itself.
        let (view_at, moving_at) = (real.get(1).unwrap_or(main), corner(main, SIZE));
        let mut at = corner(view_at, SIZE);
        if real.len() == 1 {
            at.x -= SIZE.0 + 20.;
        }
        window(app, "w3", "index.html#/moving", moving_at)?;
        let view = window(app, "w2", "index.html", at)?;
        screen::watch(seen);
        let runtime = tokio::runtime::Handle::current();
        let app = app.clone();
        std::thread::spawn(move || {
            let guarded = view.clone();
            std::thread::spawn(move || {
                std::thread::sleep(LIMIT);
                println!("FAIL the run took too long");
                let session = look(|w| w.session.clone());
                screen::close(&guarded, &session);
                std::process::exit(1);
            });
            let mut run = Run {
                view,
                runtime,
                failures: Vec::new(),
                session: String::new(),
                count: 0,
            };
            let start = screen::now();
            let numbers = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                probe::wait_for_commit(&run.view).expect("the page of the view");
                std::thread::sleep(Duration::from_millis(700));
                run.all(&real)
            }));
            let mut numbers = numbers.unwrap_or_else(|_| {
                run.fail("the probe itself broke, see above");
                json!({})
            });
            run.close();
            if is_active() {
                run.fail("the probe came to the front");
            }
            numbers["seconds"] = json!(one(ms(screen::now() - start) / 1000.));
            numbers["passed"] = json!(run.failures.is_empty());
            numbers["failures"] = json!(run.failures);
            println!("{numbers}");
            app.exit(i32::from(!run.failures.is_empty()));
        });
        Ok(())
    });
}

fn screen_permissions() -> Value {
    let permissions = screen::permissions();
    println!("permissions: {permissions}");
    permissions
}
