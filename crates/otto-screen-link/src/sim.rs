//! Both ends over a line that loses, delays, doubles and reorders packets. The
//! time is made up and the chance has a seed, so every run is the same.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::net::SocketAddr;

use crate::msg::{HostMsg, HostState, ViewerMsg};
use crate::pace::{MS, SECOND};
use crate::seal::HEAD;
use crate::wire::{tag, UNDER};
use crate::{
    Frame, HostEvent, HostLink, Input, ViewerEvent, ViewerLink, IN_DOWN, IN_KEY, IN_MOVE, PIC_HEVC,
    PIC_KEY,
};

/// The host's clock is two hours ahead of the viewer's.
const APART: u64 = 7200 * SECOND;
const FRAME: u64 = SECOND / 60;
const KEY_SIZE: usize = 150_000;
/// How old a picture is when the encoder hands it over.
const ENCODED: u64 = 5 * MS;

struct Chance(u64);

impl Chance {
    fn next(&mut self) -> u64 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn hits(&mut self, part: f64) -> bool {
        ((self.next() >> 11) as f64 / (1u64 << 53) as f64) < part
    }
}

/// One direction.
#[derive(Clone, Default)]
struct Line {
    delay: u64,
    /// Up to this much more, so packets overtake each other.
    jitter: u64,
    loss: f64,
    doubled: f64,
    /// Bits per second, with room for 250 ms; 0 is no limit.
    bits: f64,
    cut: bool,
    free: u64,
    count: u64,
    flying: BinaryHeap<Reverse<(u64, u64, Vec<u8>)>>,
}

impl Line {
    fn send(&mut self, now: u64, chance: &mut Chance, packet: &[u8]) {
        assert!(
            packet.len() + UNDER <= 1280,
            "{} bytes do not fit",
            packet.len()
        );
        if self.cut || chance.hits(self.loss) {
            return;
        }
        let mut leaves = now;
        if self.bits > 0.0 {
            let takes = ((packet.len() + UNDER) as f64 * 8.0 / self.bits * SECOND as f64) as u64;
            leaves = self.free.max(now) + takes;
            if leaves - now > 250 * MS {
                return;
            }
            self.free = leaves;
        }
        let copies = if chance.hits(self.doubled) { 2 } else { 1 };
        for _ in 0..copies {
            let at = leaves + self.delay + chance.below(self.jitter + 1);
            self.count += 1;
            self.flying.push(Reverse((at, self.count, packet.to_vec())));
        }
    }

    fn next(&self) -> u64 {
        self.flying.peek().map_or(u64::MAX, |Reverse((at, ..))| *at)
    }

    fn arrived(&mut self, now: u64) -> Option<Vec<u8>> {
        if self.next() > now {
            return None;
        }
        self.flying.pop().map(|Reverse((.., packet))| packet)
    }
}

/// Bytes that tell which picture they are of and where in it they belong.
fn content(number: u32, len: usize) -> Vec<u8> {
    let mut data = vec![number as u8; len];
    for (i, part) in data.chunks_mut(100).enumerate() {
        let mark = ((u64::from(number) << 32) | i as u64).to_be_bytes();
        let n = part.len().min(8);
        part[..n].copy_from_slice(&mark[8 - n..]);
    }
    data
}

struct World {
    now: u64,
    chance: Chance,
    host: HostLink,
    viewer: ViewerLink,
    up: Line,
    down: Line,
    host_due: u64,
    viewer_due: u64,
    address: SocketAddr,
    /// Packets the host sent to another address.
    strays: usize,
    /// Everything the viewer sent, when wanted.
    tap: Option<Vec<Vec<u8>>>,

    camera: bool,
    camera_due: u64,
    connected: bool,
    key_wanted: bool,
    behind: bool,
    bitrate: u32,
    /// Length of each picture handed to the host; the index is its number.
    shots: Vec<usize>,
    last_input: u32,

    host_said: Vec<(u64, HostEvent)>,
    viewer_said: Vec<(u64, ViewerEvent)>,
    inputs: Vec<(u64, Input)>,
    /// When, the link's number, ours, flags.
    pictures: Vec<(u64, u32, u32, u8)>,
}

impl World {
    fn new(seed: u64, line: Line) -> Self {
        Self::with_keys(seed, line, [7; 32], [7; 32])
    }

    fn with_keys(seed: u64, line: Line, host: crate::Key, viewer: crate::Key) -> Self {
        let now = 1000 * SECOND;
        Self {
            now,
            chance: Chance(seed),
            host: HostLink::new(host, now + APART),
            viewer: ViewerLink::new(viewer, now),
            up: Line {
                bits: 0.0,
                ..line.clone()
            },
            down: line,
            host_due: now,
            viewer_due: now,
            address: "192.0.2.1:5000".parse().unwrap(),
            strays: 0,
            tap: None,
            camera: true,
            camera_due: now,
            connected: false,
            key_wanted: false,
            behind: false,
            bitrate: 0,
            shots: Vec::new(),
            last_input: 0,
            host_said: Vec::new(),
            viewer_said: Vec::new(),
            inputs: Vec::new(),
            pictures: Vec::new(),
        }
    }

    /// Hands the host a picture as the encoder would.
    fn shoot(&mut self, flags: u8, len: usize) {
        let data = content(self.shots.len() as u32, len);
        self.shots.push(len);
        let now = self.now + APART;
        self.host.frame(
            now,
            Frame {
                data: &data,
                flags,
                captured_ns: now - ENCODED,
                took_us: (ENCODED / 1000) as u32,
                input: self.last_input,
            },
        );
        self.host_due = self.now;
    }

    fn press(&mut self, a: i32) {
        self.viewer.input(
            self.now,
            Input {
                kind: IN_KEY,
                a,
                b: 1,
                ..Input::default()
            },
        );
        self.viewer_due = self.now;
    }

    fn say(&mut self, message: &ViewerMsg) {
        self.viewer.message(self.now, message);
        self.viewer_due = self.now;
    }

    fn host_heard(&mut self, events: Vec<HostEvent>) {
        for event in events {
            match &event {
                HostEvent::Connected => self.connected = true,
                HostEvent::KeyWanted => self.key_wanted = true,
                HostEvent::Behind(on) => self.behind = *on,
                HostEvent::Bitrate(bits) => self.bitrate = *bits,
                HostEvent::Input(input) => {
                    self.last_input = input.id;
                    self.inputs.push((self.now, *input));
                }
                _ => {}
            }
            self.host_said.push((self.now, event));
        }
    }

    fn viewer_heard(&mut self, events: Vec<ViewerEvent>) {
        for event in events {
            if let ViewerEvent::Picture { id, data, flags } = event {
                let number = self.check(&data, flags);
                self.pictures.push((self.now, id, number, flags));
                self.viewer.shown(self.now, id, self.now, self.now);
                self.viewer_due = self.now;
            } else {
                self.viewer_said.push((self.now, event));
            }
        }
    }

    /// Is this picture whole, and can it be decoded after the last one?
    fn check(&self, data: &[u8], flags: u8) -> u32 {
        let number = u32::from_be_bytes(data[..4].try_into().unwrap());
        assert_eq!(
            self.shots.get(number as usize),
            Some(&data.len()),
            "picture {number}"
        );
        assert!(
            data == content(number, data.len()),
            "picture {number} is damaged"
        );
        match self.pictures.last() {
            _ if flags & PIC_KEY != 0 => {}
            Some((.., last, _)) => assert_eq!(number, last + 1, "a picture is missing before this"),
            None => panic!("starts without a key picture"),
        }
        number
    }

    /// Polls each side only after a call and at the time it asked for.
    fn run(&mut self, time: u64) {
        let end = self.now + time;
        loop {
            let camera = if self.camera {
                self.camera_due
            } else {
                u64::MAX
            };
            let next = [
                self.host_due,
                self.viewer_due,
                self.up.next(),
                self.down.next(),
                camera,
            ]
            .into_iter()
            .fold(end, u64::min);
            self.now = self.now.max(next);
            if self.now >= end {
                self.now = end;
                return;
            }
            let now = self.now;
            while let Some(packet) = self.up.arrived(now) {
                let mut events = Vec::new();
                self.host
                    .receive(now + APART, self.address, &packet, &mut events);
                self.host_due = now;
                self.host_heard(events);
            }
            while let Some(packet) = self.down.arrived(now) {
                let mut events = Vec::new();
                self.viewer.receive(now, &packet, &mut events);
                self.viewer_due = now;
                self.viewer_heard(events);
            }
            if camera <= now {
                self.camera_due = now + FRAME;
                if self.connected && !self.behind {
                    if std::mem::take(&mut self.key_wanted) {
                        self.shoot(PIC_KEY | PIC_HEVC, KEY_SIZE);
                    } else {
                        self.shoot(PIC_HEVC, self.bitrate as usize / 8 / 60);
                    }
                }
            }
            if self.host_due <= now {
                let mut events = Vec::new();
                let Self {
                    host,
                    down,
                    chance,
                    strays,
                    address,
                    ..
                } = self;
                let next = host.poll(
                    now + APART,
                    &mut |to, packet| {
                        if to == *address {
                            down.send(now, chance, packet);
                        } else {
                            *strays += 1;
                        }
                    },
                    &mut events,
                );
                assert!(next > now + APART, "the host would be polled without end");
                self.host_due = next - APART;
                self.host_heard(events);
            }
            if self.viewer_due <= now {
                let mut events = Vec::new();
                let Self {
                    viewer,
                    up,
                    chance,
                    tap,
                    ..
                } = self;
                let next = viewer.poll(
                    now,
                    &mut |packet| {
                        if let Some(tap) = tap {
                            tap.push(packet.to_vec());
                        }
                        up.send(now, chance, packet);
                    },
                    &mut events,
                );
                assert!(next > now, "the viewer would be polled without end");
                self.viewer_due = next;
                self.viewer_heard(events);
            }
        }
    }

    fn pictures_since(&self, start: u64) -> usize {
        self.pictures.iter().filter(|(at, ..)| *at >= start).count()
    }

    fn longest_gap_since(&self, start: u64) -> u64 {
        let times: Vec<u64> = self
            .pictures
            .iter()
            .map(|p| p.0)
            .filter(|at| *at >= start)
            .collect();
        let last = self.now - times.last().copied().unwrap_or(start);
        times.windows(2).map(|w| w[1] - w[0]).fold(last, u64::max)
    }

    /// When the host said this, since `start`.
    fn host_times(&self, start: u64, which: fn(&HostEvent) -> bool) -> Vec<u64> {
        self.host_said
            .iter()
            .filter(|(at, e)| *at >= start && which(e))
            .map(|(at, _)| *at)
            .collect()
    }

    fn viewer_times(&self, start: u64, which: fn(&ViewerEvent) -> bool) -> Vec<u64> {
        self.viewer_said
            .iter()
            .filter(|(at, e)| *at >= start && which(e))
            .map(|(at, _)| *at)
            .collect()
    }
}

fn line(delay_ms: u64, loss: f64) -> Line {
    Line {
        delay: delay_ms * MS,
        jitter: MS / 2,
        loss,
        ..Line::default()
    }
}

#[test]
fn clean_link_shows_every_picture() {
    let mut w = World::new(1, line(2, 0.0));
    w.run(5 * SECOND);
    let (stats, parts) = (w.viewer.stats(w.now), w.viewer.parts(w.now));
    w.camera = false;
    w.run(300 * MS);
    assert!(w.shots.len() >= 290, "{} pictures were made", w.shots.len());
    assert_eq!(w.pictures.len(), w.shots.len());
    assert!(w.longest_gap_since(1001 * SECOND) <= 300 * MS + 2 * FRAME);
    // 5 ms to encode, 2 ms or a little more on the way, and the sending itself.
    // The clocks are two hours apart, so a wrong offset would show.
    assert!(stats.fps >= 58.0, "{stats:?}");
    assert!((7.0..25.0).contains(&stats.delay_ms), "{stats:?}");
    assert!(
        stats.slow_ms >= stats.delay_ms && stats.slow_ms < 30.0,
        "{stats:?}"
    );
    assert!((4.0..8.0).contains(&stats.link_ms), "{stats:?}");
    assert!(stats.mbps > 12.0, "{stats:?}");
    assert!(stats.loss < 1.0, "{stats:?}");
    assert_eq!(parts.host_ms, 5.0);
    assert!((2.0..20.0).contains(&parts.network_ms), "{parts:?}");
    // The line is good, so the pictures get better.
    assert!(w.bitrate > 20_000_000, "{}", w.bitrate);
}

#[test]
fn one_percent_loss_and_30_ms_shows_57_of_60_pictures_a_second() {
    let mut w = World::new(2, line(15, 0.01));
    w.run(SECOND);
    let start = w.now;
    w.run(20 * SECOND);
    let shown = w.pictures_since(start);
    assert!(shown >= 57 * 20, "{shown} pictures in 20 s");
    let gap = w.longest_gap_since(start);
    assert!(gap < 200 * MS, "nothing new for {} ms", gap / MS);
    let loss = w.viewer.stats(w.now).loss;
    assert!((0.7..1.3).contains(&loss), "{loss}% reported");
}

#[test]
fn relay_with_100_ms_and_3_percent_loss_keeps_going() {
    let mut w = World::new(
        3,
        Line {
            bits: 20e6,
            ..line(50, 0.03)
        },
    );
    w.run(2 * SECOND);
    let start = w.now;
    w.run(20 * SECOND);
    let shown = w.pictures_since(start);
    assert!(shown >= 45 * 20, "{shown} pictures in 20 s");
    let gap = w.longest_gap_since(start);
    assert!(gap < 400 * MS, "nothing new for {} ms", gap / MS);
    // It found what the line carries, without giving most of it up.
    assert!(
        (6_000_000..25_000_000).contains(&w.bitrate),
        "{}",
        w.bitrate
    );
}

#[test]
fn input_arrives_once_and_in_order_under_10_percent_loss() {
    let mut w = World::new(4, line(20, 0.1));
    w.camera = false;
    w.run(2 * SECOND);
    assert!(w.connected);
    for a in 0..500 {
        w.press(a);
        w.run(5 * MS);
    }
    w.run(SECOND);
    let got: Vec<i32> = w.inputs.iter().map(|(_, input)| input.a).collect();
    assert!(got == (0..500).collect::<Vec<_>>(), "{} arrived", got.len());
}

#[test]
fn a_fast_mouse_does_not_pile_up() {
    let mut w = World::new(5, line(50, 0.05));
    w.camera = false;
    w.run(2 * SECOND);
    for i in 1..=2000 {
        let x = i as f32 / 2000.0;
        w.viewer.input(
            w.now,
            Input {
                kind: IN_MOVE,
                x,
                ..Input::default()
            },
        );
        w.viewer_due = w.now;
        w.run(MS);
    }
    let end = w.now;
    w.viewer.input(
        w.now,
        Input {
            kind: IN_DOWN,
            x: 1.0,
            ..Input::default()
        },
    );
    w.viewer_due = w.now;
    w.run(SECOND);
    let (at, last) = *w.inputs.last().unwrap();
    assert_eq!((last.kind, last.x), (IN_DOWN, 1.0));
    assert!(at - end < 300 * MS, "the click took {} ms", (at - end) / MS);
    assert!(w.inputs.len() < 600, "{} movements", w.inputs.len());
    assert!(w.inputs.windows(2).all(|two| two[0].1.x <= two[1].1.x));
}

#[test]
fn a_replayed_or_altered_packet_does_nothing() {
    let mut w = World::new(6, line(2, 0.0));
    w.tap = Some(Vec::new());
    w.run(SECOND);
    w.camera = false;
    for a in 0..3 {
        w.press(a);
        w.run(50 * MS);
    }
    let packets = w.tap.take().unwrap();
    assert!(packets.len() > 10 && w.inputs.len() == 3);
    let other: SocketAddr = "198.51.100.9:9".parse().unwrap();
    let mut events = Vec::new();
    for packet in &packets {
        w.host.receive(w.now + APART, other, packet, &mut events);
        for i in 0..packet.len() {
            let mut altered = packet.clone();
            altered[i] ^= 1;
            w.host.receive(w.now + APART, other, &altered, &mut events);
        }
    }
    assert!(events.is_empty());
    let shown = w.pictures.len();
    w.camera = true;
    w.run(SECOND);
    assert_eq!(w.strays, 0, "the pictures went to someone else");
    assert!(w.pictures.len() >= shown + 55);
    assert_eq!(w.inputs.len(), 3);
}

#[test]
fn a_wrong_key_never_connects() {
    let mut w = World::with_keys(7, line(2, 0.0), [7; 32], [8; 32]);
    w.run(10 * SECOND);
    assert!(w.host_said.is_empty() && w.viewer_said.is_empty());
    assert_eq!((w.down.count, w.strays), (0, 0), "the host answered");
    // Nobody came for a minute: the port is closed, and that is said once.
    w.run(120 * SECOND);
    assert_eq!(w.host_said.len(), 1);
    let lost = w.host_times(0, |e| matches!(e, HostEvent::Lost));
    assert!((1060 * SECOND..1061 * SECOND).contains(&lost[0]));
}

#[test]
fn the_viewer_moves_to_another_address() {
    let mut w = World::new(8, line(2, 0.0));
    w.run(2 * SECOND);
    let said = w.viewer_said.len();
    w.address = "203.0.113.7:6000".parse().unwrap();
    let start = w.now;
    w.run(2 * SECOND);
    assert!(w.strays > 0, "the host cannot know at once");
    let strays = w.strays;
    assert!(w.longest_gap_since(start) < 200 * MS);
    assert!(w.pictures_since(start) >= 57 * 2);
    w.run(SECOND);
    assert_eq!(w.strays, strays);
    assert_eq!(w.viewer_said.len(), said, "nobody needs to notice");
    assert!(w
        .host_times(start, |e| matches!(e, HostEvent::Connected))
        .is_empty());
}

#[test]
fn reconnects_after_5_s_of_silence_with_a_key_picture() {
    let mut w = World::new(9, line(10, 0.0));
    w.run(2 * SECOND);
    (w.up.cut, w.down.cut) = (true, true);
    let cut = w.now;
    w.run(5 * SECOND);
    let made = w.shots.len();
    (w.up.cut, w.down.cut) = (false, false);
    let back = w.now;
    w.run(2 * SECOND);
    let silent = w.viewer_times(cut, |e| matches!(e, ViewerEvent::Silent));
    assert_eq!(silent.len(), 1);
    assert!((900 * MS..1100 * MS).contains(&(silent[0] - cut)));
    let again = w.viewer_times(cut, |e| matches!(e, ViewerEvent::Connected));
    assert!(again.len() == 1 && again[0] >= back && again[0] < back + 300 * MS);
    let first = w.pictures.iter().find(|p| p.0 >= back).unwrap();
    assert!(first.0 < back + 500 * MS, "{} ms", (first.0 - back) / MS);
    assert!(first.3 & PIC_KEY != 0);
    assert!(w.pictures_since(back) > 80);
    // Nothing was encoded for nobody: only until the host noticed.
    assert!(made < 2 * 60 + 100, "{made} pictures");
}

#[test]
fn a_new_window_takes_the_place_of_the_old_one() {
    let mut w = World::new(10, line(10, 0.01));
    w.run(2 * SECOND);
    let start = w.now;
    w.viewer = ViewerLink::new([7; 32], w.now);
    w.viewer_due = w.now;
    w.run(2 * SECOND);
    // The keys the old one held are released first.
    let released = w.host_times(start, |e| matches!(e, HostEvent::Silent));
    let connected = w.host_times(start, |e| matches!(e, HostEvent::Connected));
    assert_eq!((released.len(), connected.len()), (1, 1));
    assert!(released[0] <= connected[0]);
    let first = w.pictures.iter().find(|p| p.0 > connected[0]).unwrap();
    assert!(first.3 & PIC_KEY != 0);
    assert!(first.0 < start + 500 * MS);
}

#[test]
fn a_200_kb_clipboard_arrives_whole() {
    let mut w = World::new(11, line(15, 0.02));
    w.run(SECOND);
    let text: String = (0..200_000)
        .map(|i| char::from(b'a' + (i / 7 % 26) as u8))
        .collect();
    let start = w.now;
    w.say(&ViewerMsg::Show {
        target: "screen:2".into(),
        max_side: 2560,
    });
    w.say(&ViewerMsg::Clipboard { text: text.clone() });
    w.host.message(
        w.now + APART,
        &HostMsg::State(HostState {
            width: 9,
            ..HostState::default()
        }),
    );
    w.host
        .message(w.now + APART, &HostMsg::Clipboard { text: text.clone() });
    w.host_due = w.now;
    w.run(3 * SECOND);
    let up: Vec<_> = w
        .host_said
        .iter()
        .filter_map(|(_, e)| {
            if let HostEvent::Message(m) = e {
                Some(m)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(up.len(), 2);
    assert!(matches!(up[0], ViewerMsg::Show { max_side: 2560, .. }));
    assert!(matches!(up[1], ViewerMsg::Clipboard { text: t } if *t == text));
    let down: Vec<_> = w
        .viewer_said
        .iter()
        .filter_map(|(_, e)| {
            if let ViewerEvent::Message(m) = e {
                Some(m)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(down.len(), 2);
    assert!(matches!(down[0], HostMsg::State(s) if s.width == 9));
    assert!(matches!(down[1], HostMsg::Clipboard { text: t } if *t == text));
    // The pictures did not stop for it.
    assert!(w.pictures_since(start) >= 57 * 3);
}

#[test]
fn silent_is_reported_after_1500_ms() {
    let mut w = World::new(12, line(2, 0.0));
    w.run(SECOND);
    w.up.cut = true;
    let cut = w.now;
    w.run(70 * SECOND);
    let silent = w.host_times(cut, |e| matches!(e, HostEvent::Silent));
    assert_eq!(silent.len(), 1);
    // The last packet may have come up to 100 ms before the cut.
    assert!(
        (1350 * MS..1550 * MS).contains(&(silent[0] - cut)),
        "{} ms",
        (silent[0] - cut) / MS
    );
    let lost = w.host_times(cut, |e| matches!(e, HostEvent::Lost));
    assert_eq!(lost.len(), 1);
    assert!((59 * SECOND..61 * SECOND).contains(&(lost[0] - cut)));
}

#[test]
fn malformed_packets_never_panic() {
    let mut w = World::new(13, line(2, 0.0));
    w.run(SECOND);
    w.camera = false;
    let from = w.address;
    let tags = [
        tag::PIECE,
        tag::PONG,
        tag::INPUT_ACK,
        tag::PING,
        tag::INPUT,
        tag::ASK,
        tag::REPORT,
        tag::SEGMENT,
        tag::SEGMENT_ACK,
    ];
    for i in 0..10_000usize {
        let len = w.chance.below(120) as usize;
        let mut bytes: Vec<u8> = (0..len).map(|_| w.chance.next() as u8).collect();
        if i.is_multiple_of(3) {
            // Small numbers get further than random ones.
            bytes
                .iter_mut()
                .for_each(|b| *b = if *b < 200 { 0 } else { *b % 4 });
        }
        if let Some(first) = bytes.first_mut() {
            *first %= 5;
        }
        let (mut up, mut down) = (Vec::new(), Vec::new());
        w.host.receive(w.now + APART, from, &bytes, &mut up);
        w.viewer.receive(w.now, &bytes, &mut down);
        assert!(up.is_empty() && down.is_empty(), "nobody sealed this");
        // The same from a peer that has the key and makes no sense.
        if let Some(first) = bytes.first_mut() {
            *first = tags[i % tags.len()];
        }
        let _ = w.host.read(w.now + APART, &bytes, &mut up);
        let _ = w.viewer.read(w.now, &bytes, &mut down);
        if i.is_multiple_of(50) {
            w.now += MS;
            let _ = w.host.poll(w.now + APART, &mut |_, _| {}, &mut up);
            let _ = w.viewer.poll(w.now, &mut |_| {}, &mut down);
        }
    }
    for len in 0..=HEAD {
        w.host
            .receive(w.now + APART, from, &vec![3; len], &mut Vec::new());
        w.viewer.receive(w.now, &vec![2; len], &mut Vec::new());
    }
}

#[test]
fn doubled_and_reordered_packets_change_nothing() {
    let mut w = World::new(
        14,
        Line {
            jitter: 20 * MS,
            doubled: 0.1,
            ..line(10, 0.0)
        },
    );
    w.run(500 * MS);
    for a in 0..200 {
        w.press(a);
        w.run(7 * MS);
    }
    w.camera = false;
    w.run(500 * MS);
    // The order and the contents are checked for each picture as it comes.
    assert_eq!(w.pictures.len(), w.shots.len());
    let got: Vec<i32> = w.inputs.iter().map(|(_, input)| input.a).collect();
    assert!(got == (0..200).collect::<Vec<_>>());
}

#[test]
fn a_lost_last_picture_is_sent_again() {
    let mut w = World::new(15, line(10, 0.0));
    w.run(SECOND);
    w.camera = false;
    w.run(300 * MS);
    let before = w.pictures.len();
    assert_eq!(before, w.shots.len());
    // Then one letter changes on a still screen, and nothing follows it.
    w.down.cut = true;
    w.shoot(PIC_HEVC, 500);
    w.run(20 * MS);
    w.down.cut = false;
    let start = w.now;
    w.run(300 * MS);
    assert_eq!(w.pictures.len(), before + 1);
    assert!(w.pictures[before].0 < start + 200 * MS);
}

#[test]
fn picture_numbers_go_on_past_the_largest() {
    let mut w = World::new(16, line(15, 0.01));
    w.host.next_id = u32::MAX - 60;
    w.run(3 * SECOND);
    w.camera = false;
    w.run(500 * MS);
    assert!(w.pictures.first().unwrap().1 > u32::MAX - 100);
    assert!(w.pictures.last().unwrap().1 < 1000);
    assert_eq!(w.pictures.len(), w.shots.len());
}

#[test]
fn a_full_queue_says_so_and_a_key_picture_clears_it() {
    let mut w = World::new(17, line(2, 0.0));
    w.run(SECOND);
    w.camera = false;
    w.run(300 * MS);
    let start = w.now;
    // Half a second of the line at once, from a caller that did not listen.
    for _ in 0..40 {
        w.shoot(PIC_HEVC, 60_000);
    }
    w.run(20 * MS);
    assert!(w.behind);
    let key = w.now;
    w.shoot(PIC_KEY | PIC_HEVC, 20_000);
    w.run(200 * MS);
    let last = w.pictures.last().unwrap();
    assert_eq!(last.2 as usize, w.shots.len() - 1);
    assert!(last.0 < key + 30 * MS, "{} ms", (last.0 - key) / MS);
    assert!(w.pictures_since(start) < 20, "the old ones were not sent");
    assert!(!w.behind);
}

#[test]
fn a_broken_decoder_gets_one_key_picture() {
    let mut w = World::new(18, line(50, 0.0));
    w.run(2 * SECOND);
    let start = w.now;
    w.viewer.broken(w.now);
    w.viewer_due = w.now;
    w.run(2 * SECOND);
    let keys: Vec<_> = w
        .pictures
        .iter()
        .filter(|p| p.0 >= start && p.3 & PIC_KEY != 0)
        .collect();
    assert_eq!(keys.len(), 1);
    assert!(keys[0].0 < start + 300 * MS);
}
