//! Messages that arrive once, whole and in order: cut into segments, confirmed,
//! and sent again when lost.

use std::collections::VecDeque;

use crate::pace::{MS, SECOND};
use crate::wire::{tag, Reader};

const SEGMENT: usize = 1000;
const WINDOW: usize = 64;
/// Longest message. A longer one is not sent.
const LIMIT: usize = 1024 * 1024;

struct Message {
    kind: u8,
    bytes: Vec<u8>,
}

struct Segment {
    message: u64,
    offset: usize,
    len: usize,
    last: bool,
    sent_at: u64,
    tries: u32,
    confirmed: bool,
    lost: bool,
}

/// Both directions of one side.
#[derive(Default)]
pub(crate) struct Reliable {
    /// Not completely confirmed yet, oldest first; the first has number `first`.
    queue: VecDeque<Message>,
    first: u64,
    /// The next bytes to cut into a segment.
    cut: u64,
    offset: usize,
    /// On their way; the first has sequence number `base`.
    segments: VecDeque<Segment>,
    base: u32,
    /// Smoothed round trip and how much it varies.
    trip: Option<(f64, f64)>,

    expected: u32,
    /// From `expected` on: what arrived ahead of a gap, and whether it is a
    /// message's last segment.
    held: VecDeque<Option<(bool, Vec<u8>)>>,
    incoming: Vec<u8>,
    too_long: bool,
    owe_ack: bool,
}

impl Reliable {
    /// Every message replaces an older one of its kind (state, pointer,
    /// clipboard…), so only the newest waits, also while nobody listens.
    pub fn push(&mut self, kind: u8, bytes: Vec<u8>) {
        if bytes.is_empty() || bytes.len() > LIMIT {
            return;
        }
        let begun = (self.cut - self.first) as usize + usize::from(self.offset > 0);
        match self.queue.iter_mut().skip(begun).find(|m| m.kind == kind) {
            Some(waiting) => waiting.bytes = bytes,
            None => self.queue.push_back(Message { kind, bytes }),
        }
    }

    /// For a new connection: what was not confirmed goes again from its start.
    pub fn restart(&mut self) {
        self.segments.clear();
        self.base = 0;
        self.cut = self.first;
        self.offset = 0;
        self.trip = None;
        self.expected = 0;
        self.held.clear();
        self.incoming.clear();
        self.too_long = false;
        self.owe_ack = false;
        let mut i = 0;
        while i < self.queue.len() {
            let kind = self.queue[i].kind;
            if self.queue.iter().skip(i + 1).any(|m| m.kind == kind) {
                self.queue.remove(i);
            } else {
                i += 1;
            }
        }
    }

    fn wait(&self, tries: u32) -> u64 {
        let first = self.trip.map_or(200.0 * MS as f64, |(trip, varies)| {
            (trip + 4.0 * varies).max(30.0 * MS as f64)
        });
        // Slower each time, so a full line is not filled further.
        let wait = first * 1.5f64.powi(tries.saturating_sub(1).min(8) as i32);
        wait.min(SECOND as f64) as u64
    }

    /// When the next segment should go; zero is now.
    pub fn due(&self) -> Option<u64> {
        if self.can_cut() {
            return Some(0);
        }
        self.segments
            .iter()
            .filter(|s| !s.confirmed)
            .map(|s| {
                if s.lost {
                    0
                } else {
                    s.sent_at + self.wait(s.tries)
                }
            })
            .min()
    }

    fn can_cut(&self) -> bool {
        self.segments.len() < WINDOW && ((self.cut - self.first) as usize) < self.queue.len()
    }

    /// Writes one segment that is due. False: none is.
    pub fn segment(&mut self, now: u64, out: &mut Vec<u8>) -> bool {
        let again = self
            .segments
            .iter()
            .position(|s| !s.confirmed && (s.lost || s.sent_at + self.wait(s.tries) <= now));
        let index = match again {
            Some(index) => index,
            None if self.can_cut() => self.cut_one(),
            None => return false,
        };
        let segment = &mut self.segments[index];
        segment.sent_at = now;
        segment.tries += 1;
        segment.lost = false;
        let bytes = &self.queue[(segment.message - self.first) as usize].bytes;
        out.push(tag::SEGMENT);
        out.extend_from_slice(&self.base.wrapping_add(index as u32).to_be_bytes());
        out.push(u8::from(segment.last));
        out.extend_from_slice(&bytes[segment.offset..segment.offset + segment.len]);
        true
    }

    fn cut_one(&mut self) -> usize {
        let left = self.queue[(self.cut - self.first) as usize].bytes.len() - self.offset;
        let len = left.min(SEGMENT);
        let last = len == left;
        self.segments.push_back(Segment {
            message: self.cut,
            offset: self.offset,
            len,
            last,
            sent_at: 0,
            tries: 0,
            confirmed: false,
            lost: false,
        });
        if last {
            self.cut += 1;
            self.offset = 0;
        } else {
            self.offset += len;
        }
        self.segments.len() - 1
    }

    /// After the tag: what the other side has.
    pub fn confirmed(&mut self, now: u64, r: &mut Reader<'_>) -> Option<()> {
        let (next, ahead) = (r.u32()?, r.u64()?);
        let whole = next.wrapping_sub(self.base) as usize;
        // An overtaken one, or nonsense.
        if whole > self.segments.len() {
            return None;
        }
        for _ in 0..whole {
            let segment = self.segments.pop_front()?;
            self.base = self.base.wrapping_add(1);
            self.measure(now, &segment);
            if segment.last {
                self.queue.pop_front();
                self.first += 1;
            }
        }
        let mut later = 0;
        for i in (0..self.segments.len()).rev() {
            if self.segments[i].confirmed {
                later += 1;
            } else if (ahead >> i) & 1 == 1 {
                let segment = &mut self.segments[i];
                segment.confirmed = true;
                later += 1;
                let (sent_at, tries) = (segment.sent_at, segment.tries);
                self.measured(now, sent_at, tries);
            } else if later >= 3 && self.segments[i].tries == 1 {
                // Three sent after it are there: do not wait for the timer.
                self.segments[i].lost = true;
            }
        }
        Some(())
    }

    fn measure(&mut self, now: u64, segment: &Segment) {
        if !segment.confirmed {
            self.measured(now, segment.sent_at, segment.tries);
        }
    }

    /// Only what was sent once: else it is unknown which copy was confirmed.
    fn measured(&mut self, now: u64, sent_at: u64, tries: u32) {
        if tries != 1 {
            return;
        }
        let new = now.saturating_sub(sent_at) as f64;
        self.trip = Some(match self.trip {
            None => (new, new / 2.0),
            Some((trip, varies)) => (
                trip * 0.875 + new * 0.125,
                varies * 0.75 + (new - trip).abs() * 0.25,
            ),
        });
    }

    /// After the tag: a segment from the other side. Whole messages go to `out`.
    pub fn arrived(&mut self, r: &mut Reader<'_>, out: &mut Vec<Vec<u8>>) -> Option<()> {
        let (number, last) = (r.u32()?, r.u8()? != 0);
        if r.0.is_empty() || r.0.len() > SEGMENT {
            return None;
        }
        // Also for one we have: our answer was lost.
        self.owe_ack = true;
        let at = number.wrapping_sub(self.expected) as usize;
        if at >= WINDOW {
            return None;
        }
        while self.held.len() <= at {
            self.held.push_back(None);
        }
        if self.held[at].is_none() {
            self.held[at] = Some((last, r.0.to_vec()));
        }
        while let Some(Some(_)) = self.held.front() {
            let (last, bytes) = self.held.pop_front().flatten()?;
            self.expected = self.expected.wrapping_add(1);
            self.too_long |= self.incoming.len() + bytes.len() > LIMIT;
            if self.too_long {
                self.incoming.clear();
            } else {
                self.incoming.extend_from_slice(&bytes);
            }
            if last {
                let message = std::mem::take(&mut self.incoming);
                if !std::mem::take(&mut self.too_long) {
                    out.push(message);
                }
            }
        }
        Some(())
    }

    /// Writes the answer to what arrived. False: nothing did.
    pub fn answer(&mut self, out: &mut Vec<u8>) -> bool {
        if !std::mem::take(&mut self.owe_ack) {
            return false;
        }
        let mut ahead = 0u64;
        for (i, held) in self.held.iter().enumerate() {
            ahead |= u64::from(held.is_some()) << i;
        }
        out.push(tag::SEGMENT_ACK);
        out.extend_from_slice(&self.expected.to_be_bytes());
        out.extend_from_slice(&ahead.to_be_bytes());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything due now goes over; `drop` says which packets do not.
    fn pass(
        now: u64,
        from: &mut Reliable,
        to: &mut Reliable,
        got: &mut Vec<Vec<u8>>,
        mut drop: impl FnMut() -> bool,
    ) -> usize {
        let mut sent = 0;
        let mut packet = Vec::new();
        while from.segment(now, &mut packet) {
            sent += 1;
            if !drop() {
                let _ = to.arrived(&mut Reader(&packet[1..]), got);
            }
            packet.clear();
        }
        if to.answer(&mut packet) && !drop() {
            let _ = from.confirmed(now + 10 * MS, &mut Reader(&packet[1..]));
        }
        sent
    }

    #[test]
    fn long_messages_arrive_in_order_across_the_wrap_and_losses() {
        let (mut a, mut b) = (Reliable::default(), Reliable::default());
        a.base = u32::MAX - 20;
        b.expected = u32::MAX - 20;
        let messages: Vec<Vec<u8>> = (0..4u8)
            .map(|k| (0..50_000u32).map(|i| (i / 7) as u8 ^ k).collect())
            .collect();
        for (kind, bytes) in messages.iter().enumerate() {
            a.push(kind as u8, bytes.clone());
        }
        let (mut got, mut n) = (Vec::new(), 0);
        for step in 0..200 {
            // Every seventh packet is lost, answers too. A full round is 65 packets:
            // with every fifth, the answer would be lost in each of them.
            pass(step * 1000 * MS, &mut a, &mut b, &mut got, || {
                n += 1;
                n % 7 == 0
            });
        }
        assert!(got == messages, "{} messages arrived", got.len());
        assert!(a.queue.is_empty() && a.segments.is_empty());
        assert_eq!(a.due(), None);
        assert_eq!(a.base, b.expected);
        assert!(a.base < 1000, "the numbers wrapped");
    }

    #[test]
    fn only_the_newest_of_a_kind_waits() {
        let (mut a, mut b) = (Reliable::default(), Reliable::default());
        a.push(1, vec![1; 1500]);
        let mut packet = Vec::new();
        assert!(a.segment(0, &mut packet));
        // The first is on its way already: it stays, and the next ones replace each other.
        a.push(1, vec![2; 10]);
        a.push(2, vec![9; 10]);
        a.push(1, vec![3; 10]);
        a.push(3, Vec::new());
        a.push(3, vec![0; LIMIT + 1]);
        assert_eq!(a.queue.len(), 3);
        // A new connection starts the first one over, but a newer one waits.
        a.restart();
        let mut got = Vec::new();
        pass(0, &mut a, &mut b, &mut got, || false);
        assert!(got == vec![vec![3; 10], vec![9; 10]]);
    }

    #[test]
    fn a_message_beyond_the_limit_is_dropped_and_the_next_arrives() {
        let mut b = Reliable::default();
        let mut got = Vec::new();
        let count = (LIMIT / SEGMENT + 2) as u32;
        for number in 0..=count {
            let mut packet = number.to_be_bytes().to_vec();
            packet.push(u8::from(number + 1 >= count));
            packet.extend_from_slice(&[number as u8; SEGMENT]);
            b.arrived(&mut Reader(&packet), &mut got).unwrap();
        }
        assert_eq!(got.len(), 1);
        assert!(got[0] == vec![count as u8; SEGMENT]);
    }

    #[test]
    fn a_gap_is_filled_before_the_timer() {
        let (mut a, mut b) = (Reliable::default(), Reliable::default());
        a.push(1, vec![7; 8000]);
        let (mut got, mut n) = (Vec::new(), 0);
        let lost_second = || {
            n += 1;
            n == 2
        };
        assert_eq!(pass(0, &mut a, &mut b, &mut got, lost_second), 8);
        assert_eq!(a.due(), Some(0));
        assert_eq!(pass(10 * MS, &mut a, &mut b, &mut got, || false), 1);
        assert!(got == vec![vec![7; 8000]]);
        assert_eq!(a.due(), None);
    }

    #[test]
    fn answers_that_make_no_sense_change_nothing() {
        let mut a = Reliable::default();
        a.push(1, vec![7; 3000]);
        let mut packet = Vec::new();
        while a.segment(0, &mut packet) {}
        let mut answer = 4u32.to_be_bytes().to_vec();
        answer.extend_from_slice(&u64::MAX.to_be_bytes());
        assert!(a.confirmed(1, &mut Reader(&answer)).is_none());
        assert_eq!(a.segments.len(), 3);
        assert!(a.segments.iter().all(|s| !s.confirmed));
    }
}
