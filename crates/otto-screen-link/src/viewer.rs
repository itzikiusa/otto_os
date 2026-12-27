//! The viewing Mac's end: puts pictures together, sends input.

use std::collections::VecDeque;

use crate::msg::{HostMsg, ViewerMsg};
use crate::pace::{Clock, Queue, MS, SECOND};
use crate::pictures::{Arrived, Pictures};
use crate::reliable::Reliable;
use crate::seal::{self, Channel, Fresh, Handshake};
use crate::wire::{self, ahead, tag, Input, Piece, Reader, RESENT};
use crate::{Key, IN_FLAGS, IN_KEY, IN_MOVE, IN_SCROLL, IN_UP, PIC_REFINED};

const SILENT: u64 = SECOND;
/// After this the connection is made anew, beside the old one.
const HELLO_AFTER: u64 = 2 * SECOND;
const IDLE: u64 = 100 * MS;
const REPORT: u64 = 100 * MS;
/// Fewer pieces than this say nothing about loss yet.
const ENOUGH: u32 = 40;

pub enum ViewerEvent {
    /// The other Mac answers, for the first time or again.
    Connected,
    /// Nothing heard for 1 s. The link keeps trying.
    Silent,
    Picture {
        id: u32,
        data: Vec<u8>,
        flags: u8,
    },
    Message(HostMsg),
}

/// The last second.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    /// Pictures that reached the glass, without the sharper copies.
    pub fps: f64,
    /// Screen to screen: typical, and the slowest 5%.
    pub delay_ms: f64,
    pub slow_ms: f64,
    /// Round trip.
    pub link_ms: f64,
    pub mbps: f64,
    /// Percent of packets, before any repair.
    pub loss: f64,
}

/// Where the delay comes from; typical values of the last second.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Parts {
    pub host_ms: f64,
    pub network_ms: f64,
    pub decode_ms: f64,
    pub display_ms: f64,
    /// From a key or click to the first picture taken after it.
    pub input_ms: f64,
}

struct Shown {
    at: u64,
    /// Unknown until the first ping came back.
    delay: Option<f64>,
    network: Option<f64>,
    host: f64,
    decode: f64,
    display: f64,
}

/// Counters since the last `stats`.
#[derive(Default)]
struct Since {
    at: u64,
    bytes: u64,
    top: u64,
    got: u64,
    mbps: f64,
    loss: f64,
}

pub struct ViewerLink {
    shake: Handshake,
    /// Our number while a connection is being made. It stays the same until there
    /// is an answer, so a slow one still counts.
    fresh: Option<Fresh>,
    hello_at: Option<u64>,
    hellos: u32,
    channel: Option<Channel>,
    heard: u64,
    silent: bool,

    clock: Clock,
    ping_at: Option<u64>,
    queue: Queue,
    report_at: Option<u64>,
    asks: u32,
    pictures: Pictures,
    inputs: Inputs,
    messages: Reliable,
    arrived: Vec<Vec<u8>>,

    /// Given out and not shown yet.
    given: VecDeque<Arrived>,
    shown: VecDeque<Shown>,
    since: Since,

    body: Vec<u8>,
    packet: Vec<u8>,
}

fn emit(
    channel: &mut Channel,
    packet: &mut Vec<u8>,
    send: &mut dyn FnMut(&[u8]),
    build: impl FnOnce(&mut Vec<u8>),
) {
    seal::start(packet);
    build(packet);
    channel.seal(packet);
    send(packet);
}

impl ViewerLink {
    pub fn new(key: Key, now: u64) -> Self {
        Self {
            shake: Handshake::new(key),
            fresh: None,
            hello_at: None,
            hellos: 0,
            channel: None,
            heard: now,
            silent: false,
            clock: Clock::default(),
            ping_at: None,
            queue: Queue::default(),
            report_at: None,
            asks: 0,
            pictures: Pictures::new(),
            inputs: Inputs::default(),
            messages: Reliable::default(),
            arrived: Vec::new(),
            given: VecDeque::new(),
            shown: VecDeque::new(),
            since: Since {
                at: now,
                ..Since::default()
            },
            body: Vec::new(),
            packet: Vec::new(),
        }
    }

    pub fn receive(&mut self, now: u64, packet: &[u8], out: &mut Vec<ViewerEvent>) {
        match packet.first() {
            Some(&wire::WELCOME) => self.welcome(now, packet, out),
            Some(&wire::DATA) => {
                let mut body = std::mem::take(&mut self.body);
                let opened = self
                    .channel
                    .as_mut()
                    .and_then(|c| c.open(packet, &mut body));
                if opened.is_some() {
                    self.heard = now;
                    self.since.bytes += packet.len() as u64;
                    if self.silent {
                        // The old connection lives, so no new one is needed.
                        self.silent = false;
                        self.fresh = None;
                        out.push(ViewerEvent::Connected);
                    }
                    let _ = self.read(now, &body, out);
                }
                self.body = body;
            }
            _ => {}
        }
    }

    fn welcome(&mut self, now: u64, packet: &[u8], out: &mut Vec<ViewerEvent>) {
        let Some(viewer) = self.fresh else {
            return;
        };
        let Some(host) = self.shake.read_welcome(packet, &viewer) else {
            return;
        };
        self.channel = Some(self.shake.channel(&viewer, &host, false));
        self.fresh = None;
        self.heard = now;
        self.silent = false;
        self.clock = Clock::default();
        self.ping_at = None;
        self.queue = Queue::default();
        self.report_at = None;
        self.asks = 0;
        self.pictures = Pictures::new();
        self.inputs = Inputs::default();
        self.messages.restart();
        self.since.top = 0;
        self.since.got = 0;
        out.push(ViewerEvent::Connected);
    }

    /// What an authenticated packet says. None: it made no sense.
    pub(crate) fn read(&mut self, now: u64, body: &[u8], out: &mut Vec<ViewerEvent>) -> Option<()> {
        let mut r = Reader(body);
        match r.u8()? {
            tag::PIECE => {
                let piece = Piece::read(&mut r)?;
                if piece.flags & RESENT == 0 {
                    self.queue.sample(now.wrapping_sub(piece.sent) as i64);
                }
                self.pictures.piece(now, &piece, r.0);
                while let Some((about, data)) = self.pictures.ready(now) {
                    out.push(ViewerEvent::Picture {
                        id: about.id,
                        data,
                        flags: about.flags,
                    });
                    self.given.push_back(about);
                    if self.given.len() > 240 {
                        self.given.pop_front();
                    }
                }
            }
            tag::PONG => {
                let (sent, there, back) = (r.u64()?, r.u64()?, r.u64()?);
                self.clock.add(now, sent, there, back);
                self.inputs.applied(now, r.u32()?);
                let (any, id, base) = (r.u8()? != 0, r.u32()?, r.u32()?);
                if any {
                    // Tells of a last picture that was lost before a still screen.
                    self.pictures.know(now, id, base);
                }
            }
            tag::INPUT_ACK => self.inputs.applied(now, r.u32()?),
            tag::SEGMENT => {
                self.messages.arrived(&mut r, &mut self.arrived)?;
                for bytes in self.arrived.drain(..) {
                    match serde_json::from_slice(&bytes) {
                        Ok(HostMsg::Unknown) | Err(_) => {}
                        Ok(message) => out.push(ViewerEvent::Message(message)),
                    }
                }
            }
            tag::SEGMENT_ACK => self.messages.confirmed(now, &mut r)?,
            _ => {}
        }
        Some(())
    }

    /// Dropped without a connection. While the other Mac is silent only releases
    /// count: nobody sees what the rest would do.
    pub fn input(&mut self, now: u64, input: Input) {
        let release =
            matches!(input.kind, IN_UP | IN_FLAGS) || (input.kind == IN_KEY && input.b == 0);
        if self.channel.is_some() && (release || !self.silent) {
            self.inputs.push(now, input);
        }
    }

    /// Kept until it is confirmed, also before the connection; a newer one of the
    /// same kind takes the place of one that still waits.
    pub fn message(&mut self, _now: u64, message: &ViewerMsg) {
        let kind = match message {
            ViewerMsg::Show { .. } => 1,
            ViewerMsg::Clipboard { .. } => 2,
            ViewerMsg::Options { .. } => 3,
            ViewerMsg::Bye => 4,
            ViewerMsg::Unknown => return,
        };
        if let Ok(bytes) = serde_json::to_vec(message) {
            self.messages.push(kind, bytes);
        }
    }

    /// The decoder cannot go on: a key picture is needed.
    pub fn broken(&mut self, _now: u64) {
        self.pictures.broken();
        if self.pictures.wants() != 0 {
            self.report_at = None;
        }
    }

    /// Picture `picture` was decoded, and reached the glass at `at_ns`; 0 when it
    /// never did. Both in this link's clock.
    pub fn shown(&mut self, _now: u64, picture: u32, decoded_ns: u64, at_ns: u64) {
        let Some(index) = self.given.iter().rposition(|p| p.id == picture) else {
            return;
        };
        let Some(about) = self.given.remove(index) else {
            return;
        };
        if at_ns == 0 {
            return;
        }
        let ms = |ns: u64| ns as f64 / MS as f64;
        let at = at_ns.max(decoded_ns);
        self.inputs.seen(about.input, at);
        if about.flags & PIC_REFINED != 0 {
            return;
        }
        let offset = self.clock.offset();
        // From a time of the host's clock to one of ours.
        let between = |from: u64, to: u64| {
            offset.map(|o| {
                (to.wrapping_add_signed(o).wrapping_sub(from) as i64).max(0) as f64 / MS as f64
            })
        };
        self.shown.push_back(Shown {
            at,
            delay: between(about.captured, at),
            network: between(about.first_sent, about.done),
            host: f64::from(about.took_us) / 1000.0,
            decode: ms(decoded_ns.saturating_sub(about.done)),
            display: ms(at - decoded_ns),
        });
        if self.shown.len() > 240 {
            self.shown.pop_front();
        }
    }

    pub fn stats(&mut self, now: u64) -> Stats {
        self.forget(now);
        let passed = now.saturating_sub(self.since.at);
        if passed > 0 {
            let (top, got) = self.channel.as_ref().map_or((0, 0), |c| (c.top, c.got));
            let sent = top.saturating_sub(self.since.top);
            let came = got.saturating_sub(self.since.got);
            self.since = Since {
                at: now,
                bytes: 0,
                top,
                got,
                mbps: self.since.bytes as f64 * 8000.0 / passed as f64,
                loss: if sent == 0 {
                    0.0
                } else {
                    (100.0 * (1.0 - came as f64 / sent as f64)).max(0.0)
                },
            };
        }
        let mut delays: Vec<f64> = self.shown.iter().filter_map(|s| s.delay).collect();
        Stats {
            fps: self.shown.len() as f64,
            delay_ms: part_of(&mut delays, 0.5),
            slow_ms: part_of(&mut delays, 0.95),
            link_ms: self.clock.trip() as f64 / MS as f64,
            mbps: self.since.mbps,
            loss: self.since.loss,
        }
    }

    pub fn parts(&mut self, now: u64) -> Parts {
        self.forget(now);
        let typical = |of: fn(&Shown) -> Option<f64>| {
            part_of(
                &mut self.shown.iter().filter_map(of).collect::<Vec<_>>(),
                0.5,
            )
        };
        Parts {
            host_ms: typical(|s| Some(s.host)),
            network_ms: typical(|s| s.network),
            decode_ms: typical(|s| Some(s.decode)),
            display_ms: typical(|s| Some(s.display)),
            input_ms: part_of(
                &mut self
                    .inputs
                    .delays
                    .iter()
                    .map(|(_, ms)| *ms)
                    .collect::<Vec<_>>(),
                0.5,
            ),
        }
    }

    fn forget(&mut self, now: u64) {
        while self
            .shown
            .front()
            .is_some_and(|s| now.saturating_sub(s.at) >= SECOND)
        {
            self.shown.pop_front();
        }
        let delays = &mut self.inputs.delays;
        while delays
            .front()
            .is_some_and(|(at, _)| now.saturating_sub(*at) >= SECOND)
        {
            delays.pop_front();
        }
    }

    /// Sends what is due. Returns when to call it again at the latest.
    pub fn poll(
        &mut self,
        now: u64,
        send: &mut dyn FnMut(&[u8]),
        out: &mut Vec<ViewerEvent>,
    ) -> u64 {
        let quiet = now.saturating_sub(self.heard);
        let mut next = now + IDLE;
        if self.channel.is_none() || quiet >= HELLO_AFTER {
            next = next.min(self.hello(now, send));
        }
        let Some(channel) = &mut self.channel else {
            return next.max(now + MS / 5);
        };
        if quiet >= SILENT {
            if !self.silent {
                self.silent = true;
                out.push(ViewerEvent::Silent);
            }
        } else {
            next = next.min(self.heard + SILENT);
        }

        if self.ping_at.is_none_or(|at| now.saturating_sub(at) >= IDLE) {
            self.ping_at = Some(now);
            emit(channel, &mut self.packet, send, |p| {
                p.push(tag::PING);
                p.extend_from_slice(&now.to_be_bytes());
            });
        }
        next = next.min(self.ping_at.unwrap_or(now) + IDLE);

        let trip = self.clock.trip();
        if self.inputs.due(trip).is_some_and(|due| due <= now) {
            self.inputs.send(now, trip, |some| {
                emit(channel, &mut self.packet, send, |p| {
                    p.push(tag::INPUT);
                    some.iter().for_each(|input| input.put(p));
                });
            });
        }
        if let Some(due) = self.inputs.due(trip) {
            next = next.min(due);
        }

        seal::start(&mut self.packet);
        if self.messages.answer(&mut self.packet) {
            channel.seal(&mut self.packet);
            send(&self.packet);
        }
        // A long clipboard goes in portions, so input stays quick.
        for _ in 0..16 {
            seal::start(&mut self.packet);
            if !self.messages.segment(now, &mut self.packet) {
                break;
            }
            channel.seal(&mut self.packet);
            send(&self.packet);
        }
        if let Some(due) = self.messages.due() {
            next = next.min(due.max(now + 2 * MS));
        }

        let asks = &mut self.asks;
        let packet = &mut self.packet;
        self.pictures.ask(now, trip, |id, again, missing| {
            *asks = asks.wrapping_add(1);
            // Twice, as a lost one costs a round trip. The host answers one.
            for _ in 0..2 {
                emit(channel, packet, send, |p| {
                    p.push(tag::ASK);
                    p.extend_from_slice(&asks.to_be_bytes());
                    p.push(u8::from(again));
                    p.extend_from_slice(&id.to_be_bytes());
                    for index in missing {
                        p.extend_from_slice(&index.to_be_bytes());
                    }
                });
            }
        });
        if let Some(due) = self.pictures.due() {
            next = next.min(due);
        }

        if self
            .report_at
            .is_none_or(|at| now.saturating_sub(at) >= REPORT)
        {
            self.report_at = Some(now);
            let (got, lost) = (self.pictures.got, self.pictures.lost);
            let mut loss = 0;
            if got + lost >= ENOUGH {
                loss = (u64::from(lost) * 1000 / u64::from(got + lost)) as u16;
                self.pictures.got = 0;
                self.pictures.lost = 0;
            }
            let queue = self.queue.take(now).min(60_000.0) as u16;
            let trip = (trip / MS).min(60_000) as u16;
            let (wants, after) = (self.pictures.wants(), self.pictures.next);
            emit(channel, &mut self.packet, send, |p| {
                p.push(tag::REPORT);
                for number in [loss, queue, trip] {
                    p.extend_from_slice(&number.to_be_bytes());
                }
                p.push(wants);
                p.extend_from_slice(&after.to_be_bytes());
            });
        }
        next = next.min(self.report_at.unwrap_or(now) + REPORT);
        next.max(now + MS / 5)
    }

    /// Asks for a connection, more often at first. Returns when to ask again.
    fn hello(&mut self, now: u64, send: &mut dyn FnMut(&[u8])) -> u64 {
        let wait = if self.hellos < 10 { 250 * MS } else { 700 * MS };
        if let Some(at) = self.hello_at.filter(|at| now.saturating_sub(*at) < wait) {
            return at + wait;
        }
        if self.fresh.is_none() {
            self.fresh = seal::random();
            self.hellos = 0;
        }
        if let Some(packet) = self.fresh.and_then(|viewer| self.shake.hello(&viewer)) {
            send(&packet);
        }
        self.hello_at = Some(now);
        self.hellos = self.hellos.saturating_add(1);
        now + if self.hellos < 10 { 250 * MS } else { 700 * MS }
    }
}

/// Sorts, then takes the value below which this part of them lies.
fn part_of(values: &mut [f64], part: f64) -> f64 {
    values.sort_by(f64::total_cmp);
    let index = (values.len() as f64 * part) as usize;
    values
        .get(index.min(values.len().saturating_sub(1)))
        .copied()
        .unwrap_or(0.0)
}

/// Sent again until the host confirms it, so it arrives once and in order.
#[derive(Default)]
struct Inputs {
    /// Not confirmed, oldest first, numbered without a hole.
    waiting: VecDeque<Input>,
    last_id: u32,
    /// How many at the end were never sent.
    unsent: usize,
    sent_at: u64,
    /// Since when the oldest waits for its answer.
    oldest_at: u64,
    /// Keys and clicks no picture has shown yet, and how long others took.
    unseen: VecDeque<(u32, u64)>,
    delays: VecDeque<(u64, f64)>,
}

impl Inputs {
    /// Sent before and not confirmed: repeated in each packet, so a lost packet
    /// costs nothing while more follow.
    const REPEAT: usize = 8;
    const IN_PACKET: usize = 28;
    /// Movements go out this often.
    const MOVES: u64 = 4 * MS;
    const FULL: usize = 1024;

    fn push(&mut self, now: u64, mut input: Input) {
        let moving = input.kind == IN_MOVE;
        if let Some(last) = self.waiting.back_mut() {
            if moving && self.unsent > 0 && last.kind == IN_MOVE {
                // Only where it ends up matters.
                input.id = last.id;
                *last = input;
                return;
            }
        }
        if self.waiting.len() >= Self::FULL && (moving || input.kind == IN_SCROLL) {
            return;
        }
        self.last_id = self.last_id.wrapping_add(1);
        input.id = self.last_id;
        self.waiting.push_back(input);
        self.unsent += 1;
        if !moving {
            self.unseen.push_back((input.id, now));
            if self.unseen.len() > 200 {
                self.unseen.pop_front();
            }
        }
    }

    fn due(&self, trip: u64) -> Option<u64> {
        let again = (self.waiting.len() > self.unsent)
            .then(|| self.oldest_at + (20 * MS).max(trip + trip * 3 / 10));
        let only_moved = self.unsent == 1 && self.waiting.back().is_some_and(|i| i.kind == IN_MOVE);
        let new = match self.unsent {
            0 => None,
            _ if only_moved => Some(self.sent_at + Self::MOVES),
            _ => Some(0),
        };
        match (again, new) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn send(&mut self, now: u64, trip: u64, mut packet: impl FnMut(&[Input])) {
        let known = self.waiting.len() - self.unsent;
        let overdue = known > 0 && self.oldest_at + (20 * MS).max(trip + trip * 3 / 10) <= now;
        let from = if overdue {
            0
        } else {
            known.saturating_sub(Self::REPEAT)
        };
        if from == 0 {
            self.oldest_at = now;
        }
        for some in self.waiting.make_contiguous()[from..].chunks(Self::IN_PACKET) {
            packet(some);
        }
        self.unsent = 0;
        self.sent_at = now;
    }

    /// The host has everything up to `id`.
    fn applied(&mut self, now: u64, id: u32) {
        while self.waiting.len() > self.unsent
            && self.waiting.front().is_some_and(|i| ahead(id, i.id) >= 0)
        {
            self.waiting.pop_front();
            self.oldest_at = now;
        }
    }

    /// A picture taken after input `id` is on the glass.
    fn seen(&mut self, id: u32, at: u64) {
        while id != 0 && self.unseen.front().is_some_and(|(i, _)| ahead(id, *i) >= 0) {
            if let Some((_, since)) = self.unseen.pop_front() {
                self.delays
                    .push_back((at, at.saturating_sub(since) as f64 / MS as f64));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IN_DOWN;

    fn of(kind: u8, a: i32) -> Input {
        Input {
            kind,
            a,
            ..Input::default()
        }
    }

    fn sent(inputs: &mut Inputs, now: u64) -> Vec<Vec<u32>> {
        let mut packets = Vec::new();
        inputs.send(now, 50 * MS, |some| {
            packets.push(some.iter().map(|i| i.id).collect())
        });
        packets
    }

    #[test]
    fn movements_merge_but_never_past_a_click() {
        let mut inputs = Inputs::default();
        inputs.push(0, of(IN_MOVE, 1));
        inputs.push(0, of(IN_MOVE, 2));
        inputs.push(0, of(IN_DOWN, 3));
        inputs.push(0, of(IN_MOVE, 4));
        inputs.push(0, of(IN_MOVE, 5));
        let kept: Vec<_> = inputs.waiting.iter().map(|i| (i.id, i.a)).collect();
        assert_eq!(kept, [(1, 2), (2, 3), (3, 5)]);
        // A click does not wait, a movement at most 4 ms.
        assert_eq!(inputs.due(50 * MS), Some(0));
        assert_eq!(sent(&mut inputs, 100 * MS), [[1, 2, 3]]);
        inputs.push(101 * MS, of(IN_MOVE, 6));
        assert_eq!(inputs.due(50 * MS), Some(104 * MS));
        // What was sent is not changed any more.
        assert_eq!(inputs.waiting.len(), 4);
    }

    #[test]
    fn all_of_it_goes_again_when_the_answer_stays_away() {
        let mut inputs = Inputs::default();
        for i in 0..40 {
            inputs.push(0, of(IN_KEY, i));
        }
        assert_eq!(
            sent(&mut inputs, 0)
                .iter()
                .map(Vec::len)
                .collect::<Vec<_>>(),
            [28, 12]
        );
        inputs.push(MS, of(IN_KEY, 40));
        // Only the last ones are repeated beside a new one.
        assert_eq!(sent(&mut inputs, MS), [(33..=41).collect::<Vec<u32>>()]);
        inputs.applied(2 * MS, 10);
        // Nonsense from the future confirms only what was sent.
        assert_eq!(inputs.due(50 * MS), Some(67 * MS));
        let again = sent(&mut inputs, 67 * MS);
        assert_eq!(
            (again[0][0], again.iter().map(Vec::len).sum::<usize>()),
            (11, 31)
        );
        inputs.applied(68 * MS, 41);
        assert_eq!(inputs.due(50 * MS), None);
    }

    #[test]
    fn a_silent_link_takes_releases_only() {
        let mut link = ViewerLink::new([1; 32], 0);
        link.input(0, of(IN_UP, 0));
        assert!(link.inputs.waiting.is_empty(), "there is no connection yet");
        link.channel = Some(link.shake.channel(&[0; 16], &[1; 16], false));
        link.silent = true;
        let press = Input {
            b: 1,
            ..of(IN_KEY, 4)
        };
        link.input(0, press);
        link.input(0, of(IN_DOWN, 0));
        link.input(0, of(IN_MOVE, 0));
        assert!(link.inputs.waiting.is_empty());
        link.input(0, Input { b: 0, ..press });
        link.input(0, of(IN_UP, 0));
        link.input(0, of(IN_FLAGS, 55));
        assert_eq!(link.inputs.waiting.len(), 3);
    }

    #[test]
    fn parts_of_a_list() {
        let mut values: Vec<f64> = (1..=100).rev().map(f64::from).collect();
        assert_eq!(part_of(&mut values, 0.5), 51.0);
        assert_eq!(part_of(&mut values, 0.95), 96.0);
        assert_eq!(part_of(&mut [], 0.5), 0.0);
    }
}
