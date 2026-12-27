//! The viewer's half-arrived pictures: puts pieces together, repairs single
//! losses, says what to ask for again, and gives pictures out in order.

use std::collections::VecDeque;

use crate::pace::MS;
use crate::wire::{
    ahead, groups, piece_len, pieces, xor, Piece, EVERYTHING, GROUP, MAX_PICTURE, PICTURE_FLAGS,
    PIECE, REPAIR, RESENT,
};

/// Pictures on their way at most; more behind than this needs a key picture.
const WINDOW: usize = 256;
/// So many missing at once cost more than a key picture.
const SKIPPED: usize = 20;
/// Pieces asked for in one packet.
const ASK: usize = 300;

/// How long a missing piece may still come by itself: while its picture is
/// being sent, and once something newer has arrived.
const RUNNING: u64 = 12 * MS;
const OVERTAKEN: u64 = 4 * MS;
/// The same for the newest picture, when only the host said that it exists.
const UNSEEN: u64 = 8 * MS;

/// About a whole picture. Times are of the host's clock, except `done`.
#[derive(Clone, Copy)]
pub(crate) struct Arrived {
    pub id: u32,
    pub flags: u8,
    pub captured: u64,
    pub first_sent: u64,
    pub took_us: u32,
    pub input: u32,
    pub done: u64,
}

struct Slot {
    /// Zero until a piece told it.
    len: usize,
    data: Vec<u8>,
    have: Vec<bool>,
    got: usize,
    repair: Vec<u8>,
    have_repair: Vec<bool>,
    about: Arrived,
    /// How often it was asked for, when to ask next, and what that counted as lost.
    asked: u32,
    due: u64,
    counted: u32,
    heard: u64,
}

impl Slot {
    fn new(id: u32, due: u64) -> Self {
        let about = Arrived {
            id,
            flags: 0,
            captured: 0,
            first_sent: u64::MAX,
            took_us: 0,
            input: 0,
            done: 0,
        };
        Self {
            len: 0,
            data: Vec::new(),
            have: Vec::new(),
            got: 0,
            repair: Vec::new(),
            have_repair: Vec::new(),
            about,
            asked: 0,
            due,
            counted: 0,
            heard: 0,
        }
    }

    fn whole(&self) -> bool {
        self.len > 0 && self.got == self.have.len()
    }

    /// Makes the one missing piece of a group from the others.
    fn rebuild(&mut self, group: usize) {
        if !self.have_repair.get(group).copied().unwrap_or(false) {
            return;
        }
        let (n, step) = (self.have.len(), self.have_repair.len());
        let mut missing = (group..n).step_by(step).filter(|i| !self.have[*i]);
        let (Some(gone), None) = (missing.next(), missing.next()) else {
            return;
        };
        let mut piece = [0u8; PIECE];
        piece.copy_from_slice(&self.repair[group * PIECE..][..PIECE]);
        for i in (group..n).step_by(step).filter(|i| *i != gone) {
            xor(
                &mut piece,
                &self.data[i * PIECE..][..piece_len(self.len, i)],
            );
        }
        let size = piece_len(self.len, gone);
        self.data[gone * PIECE..][..size].copy_from_slice(&piece[..size]);
        self.have[gone] = true;
        self.got += 1;
    }
}

pub(crate) struct Pictures {
    /// The first is `next`, the picture to give out next.
    slots: VecDeque<Slot>,
    pub next: u32,
    started: bool,
    /// Nothing can be decoded before a key picture.
    broken: bool,
    /// The key picture the current ones build on.
    base: u32,
    front_since: u64,
    asking: Vec<u16>,
    /// For the next report: pieces that came, and pieces that had to be asked for.
    pub got: u32,
    pub lost: u32,
}

impl Pictures {
    pub fn new() -> Self {
        Self {
            slots: VecDeque::new(),
            next: 0,
            started: false,
            broken: true,
            base: 0,
            front_since: 0,
            asking: Vec::with_capacity(ASK),
            got: 0,
            lost: 0,
        }
    }

    /// What to tell the host: 0 nothing, 1 a key picture from `next` on, 2 any,
    /// as none came yet.
    pub fn wants(&self) -> u8 {
        match (self.started, self.broken) {
            (false, _) => 2,
            (true, true) => 1,
            (true, false) => 0,
        }
    }

    /// The decoder cannot go on.
    pub fn broken(&mut self) {
        // A key picture on its way already will do.
        if self.started && !self.broken && self.next != self.base {
            self.give_up();
        }
    }

    fn give_up(&mut self) {
        self.next = self.next.wrapping_add(self.slots.len() as u32);
        self.slots.clear();
        self.broken = true;
    }

    /// Picture `frame`, which builds on `base`, exists. False: it is not needed.
    pub fn know(&mut self, now: u64, frame: u32, base: u32) -> bool {
        if ahead(base, frame) > 0 {
            return false;
        }
        let skip = ahead(base, self.next);
        if !self.started || skip > 0 || (self.broken && skip == 0) {
            // Nothing before the newest key picture is worth waiting for.
            let old = if self.started {
                skip as usize
            } else {
                usize::MAX
            };
            self.slots.drain(..old.min(self.slots.len()));
            self.next = base;
            self.base = base;
            self.started = true;
            self.broken = false;
            self.front_since = now;
        }
        if self.broken || ahead(frame, self.next) < 0 {
            return false;
        }
        let at = frame.wrapping_sub(self.next) as usize;
        if at >= WINDOW || at >= self.slots.len() + SKIPPED {
            self.give_up();
            self.next = frame.wrapping_add(1);
            return false;
        }
        if self.slots.is_empty() {
            self.front_since = now;
        }
        while self.slots.len() <= at {
            if let Some(before) = self.slots.back_mut() {
                before.due = before.due.min(now + OVERTAKEN);
            }
            let id = self.next.wrapping_add(self.slots.len() as u32);
            self.slots.push_back(Slot::new(id, now + UNSEEN));
        }
        true
    }

    pub fn piece(&mut self, now: u64, p: &Piece, bytes: &[u8]) {
        let (len, index) = (p.len as usize, p.index as usize);
        if len == 0 || len > MAX_PICTURE {
            return;
        }
        let n = pieces(len);
        let step = groups(n);
        let repair = p.flags & REPAIR != 0;
        let fits = if repair {
            index >= n && index < n + step && bytes.len() == piece_len(len, index - n)
        } else {
            index < n && bytes.len() == piece_len(len, index)
        };
        if !fits {
            return;
        }
        self.got += 1;
        if !self.know(now, p.frame, p.base) {
            return;
        }
        let at = p.frame.wrapping_sub(self.next) as usize;
        let newest = at + 1 == self.slots.len();
        let slot = &mut self.slots[at];
        if slot.len == 0 {
            slot.len = len;
            slot.data = vec![0; len];
            slot.have = vec![false; n];
            slot.have_repair = vec![false; step];
            slot.about.flags = p.flags & PICTURE_FLAGS;
            slot.about.captured = p.captured;
            slot.about.took_us = p.took_us;
            slot.about.input = p.input;
        } else if slot.len != len {
            return;
        }
        if slot.whole() {
            return;
        }
        slot.heard = now;
        slot.about.first_sent = slot.about.first_sent.min(p.sent);
        if repair {
            let group = index - n;
            if slot.have_repair[group] {
                return;
            }
            if slot.repair.is_empty() {
                slot.repair = vec![0; step * PIECE];
            }
            slot.repair[group * PIECE..][..bytes.len()].copy_from_slice(bytes);
            slot.have_repair[group] = true;
            slot.rebuild(group);
        } else {
            if slot.have[index] {
                return;
            }
            slot.data[index * PIECE..][..bytes.len()].copy_from_slice(bytes);
            slot.have[index] = true;
            slot.got += 1;
            if slot.counted > 0 && p.flags & RESENT == 0 {
                // It was only late, which is no reason to send less.
                slot.counted -= 1;
                self.lost = self.lost.saturating_sub(1);
            }
            slot.rebuild(index % step);
        }
        if slot.asked == 0 {
            let all_sent = repair && index + 1 == n + step;
            slot.due = now
                + if newest && !all_sent {
                    RUNNING
                } else {
                    OVERTAKEN
                };
        }
    }

    /// The next picture, when it is whole.
    pub fn ready(&mut self, now: u64) -> Option<(Arrived, Vec<u8>)> {
        if !self.slots.front()?.whole() {
            return None;
        }
        let slot = self.slots.pop_front()?;
        self.next = self.next.wrapping_add(1);
        self.front_since = now;
        Some((
            Arrived {
                done: now,
                ..slot.about
            },
            slot.data,
        ))
    }

    /// Calls `ask` with a picture's number, whether it was asked for before, and
    /// the missing pieces.
    pub fn ask(&mut self, now: u64, trip: u64, mut ask: impl FnMut(u32, bool, &[u16])) {
        if let Some(front) = self.slots.front() {
            let since = self.front_since.max(front.heard);
            if !front.whole() && front.asked > 0 && now > since + 250 * MS + 2 * trip {
                self.give_up();
                return;
            }
        }
        for slot in &mut self.slots {
            if slot.whole() || slot.due > now {
                continue;
            }
            self.asking.clear();
            if slot.len == 0 {
                self.asking.push(EVERYTHING);
            } else {
                let missing = slot.have.iter().enumerate().filter(|(_, have)| !**have);
                self.asking.extend(missing.map(|(i, _)| i as u16).take(ASK));
            }
            if slot.asked == 0 {
                slot.counted = self.asking.len() as u32;
                self.lost += slot.counted;
            }
            ask(slot.about.id, slot.asked > 0, &self.asking);
            slot.asked += 1;
            slot.due = now + (12 * MS).max(trip + trip / 5 + 5 * MS);
        }
    }

    /// When `ask` has something to do.
    pub fn due(&self) -> Option<u64> {
        self.slots
            .iter()
            .filter(|s| !s.whole())
            .map(|s| s.due)
            .min()
    }
}

const _: () = assert!(MAX_PICTURE / PIECE + MAX_PICTURE / PIECE / GROUP + 2 < EVERYTHING as usize);

#[cfg(test)]
mod tests {
    use super::*;

    fn content(len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| (i / 3) as u8 ^ (i / PIECE) as u8)
            .collect()
    }

    /// Every piece of a picture as the host sends it.
    fn cut(frame: u32, base: u32, data: &[u8]) -> Vec<(Piece, Vec<u8>)> {
        let n = pieces(data.len());
        let part = |i: usize| data[i * PIECE..][..piece_len(data.len(), i)].to_vec();
        (0..n + groups(n))
            .map(|index| {
                let bytes = if index < n {
                    part(index)
                } else {
                    let mut x = part(index - n);
                    for i in (index - n..n).step_by(groups(n)).skip(1) {
                        xor(&mut x, &part(i));
                    }
                    x
                };
                let piece = Piece {
                    frame,
                    index: index as u16,
                    len: data.len() as u32,
                    base,
                    flags: if index < n { 0 } else { REPAIR },
                    captured: 0,
                    sent: 0,
                    input: 0,
                    took_us: 0,
                };
                (piece, bytes)
            })
            .collect()
    }

    fn give(to: &mut Pictures, now: u64, all: &[(Piece, Vec<u8>)], without: &[usize]) {
        for (i, (piece, bytes)) in all.iter().enumerate() {
            if !without.contains(&i) {
                to.piece(now, piece, bytes);
            }
        }
    }

    #[test]
    fn one_loss_in_every_group_is_repaired_whatever_the_length() {
        for len in [
            1,
            5,
            PIECE,
            PIECE + 1,
            9 * PIECE - 3,
            23 * PIECE + 100,
            64 * PIECE,
        ] {
            let data = content(len);
            let all = cut(1, 1, &data);
            let n = pieces(len);
            for shift in 0..n {
                // Neighbours, one in each group: a burst.
                let burst: Vec<usize> = (shift..(shift + groups(n)).min(n)).collect();
                let mut to = Pictures::new();
                give(&mut to, 0, &all, &burst);
                let (about, got) = to.ready(0).expect("repaired");
                assert_eq!(about.id, 1);
                assert!(got == data, "{len} bytes without {burst:?}");
            }
        }
    }

    #[test]
    fn what_repair_cannot_make_is_asked_for_and_only_that() {
        let data = content(20 * PIECE);
        let all = cut(1, 1, &data);
        // Group 0 of 3 is 0, 3, 6…
        let mut to = Pictures::new();
        give(&mut to, 0, &all, &[3, 6, 7]);
        assert!(to.ready(0).is_none());
        let mut asked = Vec::new();
        to.ask(OVERTAKEN - 1, 50 * MS, |_, _, _| panic!("too early"));
        to.ask(OVERTAKEN, 50 * MS, |id, again, what| {
            asked.push((id, again, what.to_vec()))
        });
        assert_eq!(asked, [(1, false, vec![3, 6])]);
        assert_eq!(to.lost, 2);
        // Again only after a round trip.
        assert_eq!(to.due(), Some(OVERTAKEN + 65 * MS));
        // One of the two is enough, as the other follows from the repair piece. It
        // was the first copy, so it was late, not lost.
        to.piece(60 * MS, &all[6].0, &all[6].1);
        assert_eq!(to.lost, 1);
        assert!(to.ready(60 * MS).unwrap().1 == data);
        assert_eq!(to.due(), None);
    }

    #[test]
    fn a_picture_that_never_came_is_asked_for_as_a_whole() {
        let mut to = Pictures::new();
        let small = content(500);
        give(&mut to, 0, &cut(1, 1, &small), &[]);
        assert!(to.ready(0).is_some());
        give(&mut to, 0, &cut(3, 1, &small), &[]);
        assert!(to.ready(0).is_none(), "3 waits for 2");
        let mut asked = Vec::new();
        to.ask(UNSEEN, 0, |id, _, what| asked.push((id, what.to_vec())));
        assert_eq!(asked, [(2, vec![EVERYTHING])]);
        give(&mut to, 20 * MS, &cut(2, 1, &small), &[]);
        assert_eq!(to.ready(0).unwrap().0.id, 2);
        assert_eq!(to.ready(0).unwrap().0.id, 3);
    }

    #[test]
    fn a_new_key_picture_ends_the_wait_for_older_ones() {
        let mut to = Pictures::new();
        let small = content(500);
        // The wrap to zero is no hole either.
        let last = u32::MAX;
        give(&mut to, 0, &cut(last, last, &small), &[]);
        assert!(to.ready(0).is_some());
        give(&mut to, 0, &cut(1, last, &small), &[]);
        assert!(to.ready(0).is_none());
        let key = content(3 * PIECE);
        give(&mut to, 0, &cut(2, 2, &key), &[]);
        assert_eq!(to.ready(0).unwrap().0.id, 2);
        // An old one that still arrives is ignored.
        give(&mut to, 0, &cut(0, last, &small), &[]);
        assert!(to.ready(0).is_none());
        assert_eq!((to.next, to.wants()), (3, 0));
    }

    #[test]
    fn a_broken_decoder_waits_for_a_newer_key_picture() {
        let mut to = Pictures::new();
        assert_eq!(to.wants(), 2);
        let small = content(500);
        give(&mut to, 0, &cut(1, 1, &small), &[]);
        // Key picture 1 has not been given out yet: it is the fresh start.
        to.broken();
        assert_eq!(to.wants(), 0);
        assert!(to.ready(0).is_some());
        to.broken();
        assert_eq!((to.wants(), to.next), (1, 2));
        give(&mut to, 0, &cut(2, 1, &small), &[]);
        assert!(to.ready(0).is_none());
        give(&mut to, 0, &cut(5, 5, &small), &[]);
        assert_eq!(to.ready(0).unwrap().0.id, 5);
        assert_eq!(to.wants(), 0);
    }

    #[test]
    fn a_hole_that_does_not_close_needs_a_key_picture() {
        let mut to = Pictures::new();
        let small = content(500);
        give(&mut to, 0, &cut(1, 1, &small), &[]);
        to.ready(0);
        give(&mut to, 0, &cut(3, 1, &small), &[]);
        for ms in 1..=350 {
            to.ask(ms * MS, 50 * MS, |_, _, _| {});
            assert_eq!(to.wants(), 0, "after {ms} ms");
        }
        to.ask(351 * MS, 50 * MS, |_, _, _| {});
        assert_eq!((to.wants(), to.next), (1, 4));
        // As does a hole that is too large to fill.
        let mut to = Pictures::new();
        give(&mut to, 0, &cut(1, 1, &small), &[]);
        to.ready(0);
        assert!(!to.know(0, 2 + SKIPPED as u32, 1));
        assert_eq!(to.wants(), 1);
    }
}
