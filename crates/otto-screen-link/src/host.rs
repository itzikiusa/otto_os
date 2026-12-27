//! The controlled Mac's end: sends pictures, takes input.

use std::collections::VecDeque;
use std::net::SocketAddr;

use crate::msg::{HostMsg, ViewerMsg};
use crate::pace::{Pacer, Rate, MS, SECOND};
use crate::reliable::Reliable;
use crate::seal::{self, Channel, Fresh, Handshake};
use crate::wire::{
    self, ahead, groups, piece_len, pieces, tag, xor, Input, Piece, Reader, EVERYTHING,
    MAX_PICTURE, PICTURE_FLAGS, PIECE, REPAIR, RESENT, UNDER,
};
use crate::{Key, PIC_KEY};

const SILENT: u64 = 1500 * MS;
const LOST: u64 = 60 * SECOND;
/// Longest time between two polls.
const IDLE: u64 = 100 * MS;
/// Unanswered hellos kept, and for how long.
const PENDING: usize = 4;
const PENDING_TIME: u64 = 10 * SECOND;
/// Sent pictures kept for pieces that are asked for again.
const KEPT: usize = 150;
const KEPT_BYTES: usize = 32 * 1024 * 1024;
/// Far more than `Behind` lets grow: only a caller that ignores it gets here.
const QUEUE_BYTES: usize = 16 * 1024 * 1024;
/// Repair pieces go a little later, so one hiccup does not take both.
const REPAIR_AFTER: u64 = 3 * MS / 2;
/// Pieces sent at once for a picture of which nothing arrived.
const WHOLE: usize = 64;
/// Message segments among the pieces of a picture, for each burst.
const BESIDE: usize = 3;

/// One encoded picture.
pub struct Frame<'a> {
    pub data: &'a [u8],
    /// `PIC_KEY`, `PIC_HEVC`, `PIC_REFINED`.
    pub flags: u8,
    pub captured_ns: u64,
    /// From capture to encoded.
    pub took_us: u32,
    /// The last input that was applied before the capture.
    pub input: u32,
}

pub enum HostEvent {
    /// The viewer is there, for the first time or again. Tell it the state.
    Connected,
    /// Nothing heard for 1.5 s, or another connection takes over: let go of
    /// every held key and button.
    Silent,
    /// Nothing heard for 60 s: the session is over.
    Lost,
    Input(Input),
    Message(ViewerMsg),
    /// The next picture must be a key picture. Comes again until there is one.
    KeyWanted,
    /// Bits per second for the encoder.
    Bitrate(u32),
    /// True: drop pictures before encoding them, until false.
    Behind(bool),
}

struct Pending {
    viewer: Fresh,
    welcome: Vec<u8>,
    channel: Channel,
    since: u64,
}

struct Peer {
    viewer: Fresh,
    channel: Channel,
    addr: SocketAddr,
    heard: u64,
    silent: bool,
}

struct Picture {
    id: u32,
    base: u32,
    data: Vec<u8>,
    flags: u8,
    captured: u64,
    took_us: u32,
    input: u32,
    /// Pieces sent, the repair ones last.
    sent: usize,
}

impl Picture {
    fn put(&self, index: usize, now: u64, resent: bool, out: &mut Vec<u8>) {
        let len = self.data.len();
        let n = pieces(len);
        let mut flags = self.flags;
        if resent {
            flags |= RESENT;
        }
        if index >= n {
            flags |= REPAIR;
        }
        Piece {
            frame: self.id,
            index: index as u16,
            len: len as u32,
            base: self.base,
            flags,
            captured: self.captured,
            sent: now,
            input: self.input,
            took_us: self.took_us,
        }
        .put(out);
        let part = |i: usize| &self.data[i * PIECE..][..piece_len(len, i)];
        if index < n {
            out.extend_from_slice(part(index));
            return;
        }
        let (group, at) = (index - n, out.len());
        out.extend_from_slice(part(group));
        for i in (group..n).step_by(groups(n)).skip(1) {
            xor(&mut out[at..], part(i));
        }
    }
}

/// Numbers follow each other without a hole in both lists.
fn find(pictures: &VecDeque<Picture>, id: u32) -> Option<&Picture> {
    let first = pictures.front()?.id;
    pictures.get(id.wrapping_sub(first) as usize)
}

pub struct HostLink {
    shake: Handshake,
    born: u64,
    lost: bool,
    pending: Vec<Pending>,
    welcomes: Vec<(SocketAddr, Vec<u8>)>,
    peer: Option<Peer>,

    /// Numbers go on over connections, so the viewer never sees one twice.
    pub(crate) next_id: u32,
    base: u32,
    queue: VecDeque<Picture>,
    /// Bytes of the queue that were not sent.
    backlog: usize,
    kept: VecDeque<Picture>,
    kept_bytes: usize,
    resend: VecDeque<(u32, u16)>,
    /// The last picture that was sent whole, and its key picture.
    newest: Option<(u32, u32)>,
    /// The last key picture, and when it was sent whole.
    key: Option<(u32, Option<u64>)>,
    key_wanted: bool,
    key_asked: Option<u64>,
    behind: bool,
    rate: Rate,
    pacer: Pacer,
    trip: u64,
    /// Asks answered already: each one is sent twice.
    asks: [u32; 64],

    applied: u32,
    owe_applied: bool,
    ping: Option<(u64, u64)>,
    messages: Reliable,
    arrived: Vec<Vec<u8>>,
    /// Reused, so a packet costs no allocation.
    body: Vec<u8>,
    packet: Vec<u8>,
}

impl HostLink {
    pub fn new(key: Key, now: u64) -> Self {
        Self {
            shake: Handshake::new(key),
            born: now,
            lost: false,
            pending: Vec::new(),
            welcomes: Vec::new(),
            peer: None,
            next_id: 1,
            base: 0,
            queue: VecDeque::new(),
            backlog: 0,
            kept: VecDeque::new(),
            kept_bytes: 0,
            resend: VecDeque::new(),
            newest: None,
            key: None,
            key_wanted: true,
            key_asked: None,
            behind: false,
            rate: Rate::new(now),
            pacer: Pacer::default(),
            trip: 50 * MS,
            asks: [0; 64],
            applied: 0,
            owe_applied: false,
            ping: None,
            messages: Reliable::default(),
            arrived: Vec::new(),
            body: Vec::new(),
            packet: Vec::new(),
        }
    }

    pub fn receive(&mut self, now: u64, from: SocketAddr, packet: &[u8], out: &mut Vec<HostEvent>) {
        match packet.first() {
            Some(&wire::HELLO) => self.hello(now, from, packet),
            Some(&wire::DATA) => {
                let mut body = std::mem::take(&mut self.body);
                if self.open(now, from, packet, &mut body, out) {
                    let _ = self.read(now, &body, out);
                }
                self.body = body;
            }
            _ => {}
        }
    }

    /// A viewer wants to connect. It repeats its hello until it hears from us, so
    /// the same one gets the same answer: new keys would undo the ones it got.
    fn hello(&mut self, now: u64, from: SocketAddr, packet: &[u8]) {
        let Some(viewer) = self.shake.read_hello(packet) else {
            return;
        };
        if self.peer.as_ref().is_some_and(|p| p.viewer == viewer) || self.welcomes.len() >= 16 {
            return;
        }
        self.pending
            .retain(|p| now.saturating_sub(p.since) < PENDING_TIME);
        if let Some(known) = self.pending.iter().find(|p| p.viewer == viewer) {
            self.welcomes.push((from, known.welcome.clone()));
            return;
        }
        let Some(host) = seal::random() else {
            return;
        };
        let Some(welcome) = self.shake.welcome(&viewer, &host) else {
            return;
        };
        if self.pending.len() >= PENDING {
            self.pending.remove(0);
        }
        self.welcomes.push((from, welcome.clone()));
        self.pending.push(Pending {
            viewer,
            welcome,
            channel: self.shake.channel(&viewer, &host, true),
            since: now,
        });
    }

    /// Opens a packet of the viewer, who may have moved, or may be a new one: that
    /// is certain only now, as an old hello can be sent by anyone.
    fn open(
        &mut self,
        now: u64,
        from: SocketAddr,
        packet: &[u8],
        body: &mut Vec<u8>,
        out: &mut Vec<HostEvent>,
    ) -> bool {
        if let Some(peer) = &mut self.peer {
            if let Some(newest) = peer.channel.open(packet, body) {
                peer.heard = now;
                if newest {
                    peer.addr = from;
                }
                if peer.silent {
                    peer.silent = false;
                    self.want_key();
                    out.push(HostEvent::Connected);
                }
                return true;
            }
        }
        let opened = self
            .pending
            .iter_mut()
            .position(|p| p.channel.open(packet, body).is_some());
        let Some(index) = opened else {
            return false;
        };
        let new = self.pending.swap_remove(index);
        self.pending.clear();
        if self.peer.as_ref().is_some_and(|p| !p.silent) {
            out.push(HostEvent::Silent);
        }
        self.peer = Some(Peer {
            viewer: new.viewer,
            channel: new.channel,
            addr: from,
            heard: now,
            silent: false,
        });
        self.lost = false;
        self.applied = 0;
        self.owe_applied = false;
        self.ping = None;
        self.asks = [0; 64];
        self.messages.restart();
        self.queue.clear();
        self.backlog = 0;
        self.kept.clear();
        self.kept_bytes = 0;
        self.newest = None;
        self.key = None;
        self.want_key();
        self.key_asked = None;
        self.rate = Rate::new(now);
        self.pacer = Pacer::default();
        out.push(HostEvent::Connected);
        out.push(HostEvent::Bitrate(self.rate.bits()));
        true
    }

    /// What an authenticated packet says. None: it made no sense.
    pub(crate) fn read(&mut self, now: u64, body: &[u8], out: &mut Vec<HostEvent>) -> Option<()> {
        let mut r = Reader(body);
        match r.u8()? {
            tag::PING => self.ping = Some((r.u64()?, now)),
            tag::INPUT => {
                self.owe_applied = true;
                while !r.0.is_empty() {
                    let input = Input::read(&mut r)?;
                    if input.id != self.applied.wrapping_add(1) {
                        continue;
                    }
                    self.applied = input.id;
                    // One we do not know still counts, or all after it would wait.
                    if let Some(input) = input.checked() {
                        out.push(HostEvent::Input(input));
                    }
                }
            }
            tag::ASK => self.asked(now, &mut r)?,
            tag::REPORT => {
                let (loss, queue) = (r.u16()?, r.u16()?);
                let (trip, wants, after) = (r.u16()?, r.u8()?, r.u32()?);
                self.trip = u64::from(trip) * MS;
                if wants != 0 {
                    self.key_needed(now, (wants == 1).then_some(after));
                }
                let loss = f64::from(loss) / 1000.0;
                if let Some(bits) = self.rate.report(now, loss, f64::from(queue)) {
                    out.push(HostEvent::Bitrate(bits));
                }
            }
            tag::SEGMENT => {
                self.messages.arrived(&mut r, &mut self.arrived)?;
                for bytes in self.arrived.drain(..) {
                    match serde_json::from_slice(&bytes) {
                        Ok(ViewerMsg::Unknown) | Err(_) => {}
                        Ok(message) => out.push(HostEvent::Message(message)),
                    }
                }
            }
            tag::SEGMENT_ACK => self.messages.confirmed(now, &mut r)?,
            _ => {}
        }
        Some(())
    }

    fn asked(&mut self, now: u64, r: &mut Reader<'_>) -> Option<()> {
        let (number, again, id) = (r.u32()?, r.u8()? != 0, r.u32()?);
        let seen = &mut self.asks[number as usize % 64];
        if std::mem::replace(seen, number) == number {
            return None;
        }
        let Some(picture) = find(&self.kept, id).or_else(|| find(&self.queue, id)) else {
            // Forgotten already, so the viewer can only start afresh.
            if ahead(self.next_id, id) > 0 {
                self.key_needed(now, Some(id.wrapping_add(1)));
            }
            return None;
        };
        // What was not sent yet comes anyway.
        let sent = picture.sent.min(pieces(picture.data.len()));
        // The second time each goes twice, as another round trip would be seen.
        let copies = if again { 2 } else { 1 };
        while let Some(index) = r.u16() {
            let which = match index {
                EVERYTHING => 0..sent.min(WHOLE),
                index if usize::from(index) < sent => usize::from(index)..usize::from(index) + 1,
                _ => continue,
            };
            for _ in 0..copies {
                self.resend.extend(which.clone().map(|i| (id, i as u16)));
            }
            if self.resend.len() > 4096 {
                break;
            }
        }
        Some(())
    }

    /// The viewer cannot go on without a key picture numbered `after` or later;
    /// none: it has not seen any.
    fn key_needed(&mut self, now: u64, after: Option<u32>) {
        if self.key_wanted {
            return;
        }
        if let Some((id, sent)) = self.key {
            // One that is on its way is enough: a second would only delay it.
            let coming = sent.is_none_or(|at| now.saturating_sub(at) < 400 * MS + 2 * self.trip);
            if coming && after.is_none_or(|after| ahead(id, after) >= 0) {
                return;
            }
        }
        self.want_key();
    }

    /// Until there is a key picture, all others are useless.
    fn want_key(&mut self) {
        self.key_wanted = true;
        self.drop_queue();
        self.resend.clear();
    }

    fn drop_queue(&mut self) {
        for mut picture in self.queue.drain(..) {
            // Its number stays, so `find` still works.
            picture.data = Vec::new();
            picture.sent = 0;
            self.kept.push_back(picture);
        }
        self.backlog = 0;
    }

    pub fn frame(&mut self, now: u64, frame: Frame<'_>) {
        if self.peer.as_ref().is_none_or(|p| p.silent) || frame.data.is_empty() {
            return;
        }
        let key = frame.flags & PIC_KEY != 0;
        if key {
            // It replaces everything before it.
            self.drop_queue();
            self.resend.clear();
        } else if self.key_wanted {
            return;
        }
        if frame.data.len() > MAX_PICTURE || self.backlog + frame.data.len() > QUEUE_BYTES {
            // The ones after it build on it, so they are lost too.
            self.key_wanted = true;
            return;
        }
        let id = self.next_id;
        self.next_id = id.wrapping_add(1);
        if key {
            self.base = id;
            self.key = Some((id, None));
            self.key_wanted = false;
            self.key_asked = None;
        }
        // One from before this connection says nothing about its input.
        let known = ahead(self.applied, frame.input) >= 0;
        self.queue.push_back(Picture {
            id,
            base: self.base,
            data: frame.data.to_vec(),
            flags: frame.flags & PICTURE_FLAGS,
            captured: frame.captured_ns.min(now),
            took_us: frame.took_us,
            input: if known { frame.input } else { 0 },
            sent: 0,
        });
        self.backlog += frame.data.len();
    }

    /// Kept until it is confirmed, also while nobody is connected; a newer one of
    /// the same kind takes the place of one that still waits.
    pub fn message(&mut self, _now: u64, message: &HostMsg) {
        let kind = match message {
            HostMsg::State(_) => 1,
            HostMsg::Cursor { .. } => 2,
            HostMsg::Clipboard { .. } => 3,
            HostMsg::Bye { .. } => 4,
            HostMsg::Unknown => return,
        };
        if let Ok(bytes) = serde_json::to_vec(message) {
            self.messages.push(kind, bytes);
        }
    }

    /// Sends what is due. Returns when to call it again at the latest.
    pub fn poll(
        &mut self,
        now: u64,
        send: &mut dyn FnMut(SocketAddr, &[u8]),
        out: &mut Vec<HostEvent>,
    ) -> u64 {
        for (to, packet) in self.welcomes.drain(..) {
            send(to, &packet);
        }
        let Some(peer) = &mut self.peer else {
            if !self.lost && now.saturating_sub(self.born) >= LOST {
                self.lost = true;
                out.push(HostEvent::Lost);
            }
            return now + IDLE;
        };
        let quiet = now.saturating_sub(peer.heard);
        if quiet >= SILENT {
            if !peer.silent {
                peer.silent = true;
                self.want_key();
                self.key_asked = None;
                out.push(HostEvent::Silent);
                if !self.behind {
                    // Nobody sees them.
                    self.behind = true;
                    out.push(HostEvent::Behind(true));
                }
            }
            if quiet >= LOST {
                self.peer = None;
                self.lost = true;
                out.push(HostEvent::Lost);
            }
            return now + IDLE;
        }
        let mut next = (now + IDLE).min(peer.heard + SILENT);

        // Answers do not wait for the pace: the viewer measures with them.
        if let Some((sent, heard)) = self.ping.take() {
            seal::start(&mut self.packet);
            self.packet.push(tag::PONG);
            for time in [sent, heard, now] {
                self.packet.extend_from_slice(&time.to_be_bytes());
            }
            self.packet.extend_from_slice(&self.applied.to_be_bytes());
            let (id, base) = self.newest.unwrap_or_default();
            self.packet.push(u8::from(self.newest.is_some()));
            self.packet.extend_from_slice(&id.to_be_bytes());
            self.packet.extend_from_slice(&base.to_be_bytes());
            peer.channel.seal(&mut self.packet);
            send(peer.addr, &self.packet);
            self.owe_applied = false;
        }
        if std::mem::take(&mut self.owe_applied) {
            seal::start(&mut self.packet);
            self.packet.push(tag::INPUT_ACK);
            self.packet.extend_from_slice(&self.applied.to_be_bytes());
            peer.channel.seal(&mut self.packet);
            send(peer.addr, &self.packet);
        }
        seal::start(&mut self.packet);
        if self.messages.answer(&mut self.packet) {
            peer.channel.seal(&mut self.packet);
            send(peer.addr, &self.packet);
        }

        while self.pacer.ready(now) {
            let mut beside = if self.queue.is_empty() {
                usize::MAX
            } else {
                BESIDE
            };
            let mut bytes = 0;
            for _ in 0..self.rate.burst() {
                match self.send_one(now, &mut beside, send) {
                    Some(size) => bytes += size,
                    None => break,
                }
                if !self.pacer.ready(now) {
                    break;
                }
            }
            if bytes == 0 {
                break;
            }
            self.pacer.sent(now, bytes, self.rate.pace());
        }
        if !self.resend.is_empty() || !self.queue.is_empty() {
            next = next.min(self.pacer.next);
        }
        if let Some(due) = self.messages.due() {
            next = next.min(due.max(self.pacer.next));
        }

        // More than 50 ms of the line waits; over once half of it is gone.
        let waiting = (self.backlog + self.resend.len() * PIECE) as f64 * 8.0;
        let full = f64::from(self.rate.bits()).max(20e6) * 0.05;
        let behind = waiting > if self.behind { full / 2.0 } else { full };
        if behind != self.behind {
            self.behind = behind;
            out.push(HostEvent::Behind(behind));
        }
        if self.key_wanted {
            let mut again = self.key_asked.map_or(now, |at| at + 250 * MS);
            if again <= now {
                self.key_asked = Some(now);
                again = now + 250 * MS;
                out.push(HostEvent::KeyWanted);
            }
            next = next.min(again);
        }
        next.max(now + MS / 5)
    }

    /// The most urgent packet: a piece that was asked for, a message, the next
    /// piece. Returns its size on the line.
    fn send_one(
        &mut self,
        now: u64,
        beside: &mut usize,
        send: &mut dyn FnMut(SocketAddr, &[u8]),
    ) -> Option<usize> {
        seal::start(&mut self.packet);
        let mut ready = false;
        while let Some((id, index)) = self.resend.pop_front() {
            let picture = find(&self.kept, id).or_else(|| find(&self.queue, id));
            if let Some(picture) = picture.filter(|p| usize::from(index) < pieces(p.data.len())) {
                picture.put(usize::from(index), now, true, &mut self.packet);
                ready = true;
                break;
            }
        }
        if !ready && *beside > 0 && self.messages.segment(now, &mut self.packet) {
            *beside -= 1;
            ready = true;
        }
        if !ready {
            let picture = self.queue.front_mut()?;
            let len = picture.data.len();
            let n = pieces(len);
            picture.put(picture.sent, now, false, &mut self.packet);
            if picture.sent < n {
                let size = piece_len(len, picture.sent);
                self.backlog = self.backlog.saturating_sub(size);
                self.rate.count(size);
            }
            picture.sent += 1;
            if picture.sent == n {
                self.pacer.hold(now + REPAIR_AFTER);
            }
            if picture.sent == n + groups(n) {
                self.sent_whole(now);
            }
        }
        let peer = self.peer.as_mut()?;
        peer.channel.seal(&mut self.packet);
        send(peer.addr, &self.packet);
        Some(self.packet.len() + UNDER)
    }

    fn sent_whole(&mut self, now: u64) {
        let Some(picture) = self.queue.pop_front() else {
            return;
        };
        self.newest = Some((picture.id, picture.base));
        if let Some((id, sent)) = &mut self.key {
            if *id == picture.id {
                *sent = Some(now);
            }
        }
        self.kept_bytes += picture.data.len();
        self.kept.push_back(picture);
        while self.kept.len() > KEPT || (self.kept_bytes > KEPT_BYTES && self.kept.len() > 1) {
            if let Some(old) = self.kept.pop_front() {
                self.kept_bytes -= old.data.len();
            }
        }
    }
}
