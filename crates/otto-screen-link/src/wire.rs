//! The bytes: packet kinds, how a picture is cut into pieces, and input.

pub(crate) const HELLO: u8 = 1;
pub(crate) const WELCOME: u8 = 2;
pub(crate) const DATA: u8 = 3;

/// The first byte inside a sealed packet.
pub(crate) mod tag {
    pub const PIECE: u8 = 0x10;
    pub const PONG: u8 = 0x11;
    pub const INPUT_ACK: u8 = 0x12;
    pub const PING: u8 = 0x20;
    pub const INPUT: u8 = 0x21;
    pub const ASK: u8 = 0x22;
    pub const REPORT: u8 = 0x23;
    pub const SEGMENT: u8 = 0x24;
    pub const SEGMENT_ACK: u8 = 0x25;
}

/// With all headers a packet stays below 1280 bytes, which IPv6 and Tailscale
/// always carry whole.
pub(crate) const PIECE: usize = 1100;
/// One repair piece for this many pieces, so a single loss needs no round trip.
pub(crate) const GROUP: usize = 8;
/// More than any real picture; its pieces must fit a u16.
pub(crate) const MAX_PICTURE: usize = 8 * 1024 * 1024;
/// IPv6 and UDP headers, for the pace.
pub(crate) const UNDER: usize = 48;

/// Piece flags above the picture's own three.
pub(crate) const PICTURE_FLAGS: u8 = 7;
pub(crate) const RESENT: u8 = 8;
pub(crate) const REPAIR: u8 = 16;
/// In an ask: nothing of this picture arrived.
pub(crate) const EVERYTHING: u16 = u16::MAX;

/// How far number `a` is ahead of `b`, also across the wrap to zero.
pub(crate) fn ahead(a: u32, b: u32) -> i32 {
    a.wrapping_sub(b) as i32
}

pub(crate) fn pieces(len: usize) -> usize {
    len.div_ceil(PIECE)
}

/// Repair groups of a picture of `n` pieces. Piece i is in group i % groups, so
/// neighbours, which are lost together, are in different ones.
pub(crate) fn groups(n: usize) -> usize {
    n.div_ceil(GROUP)
}

pub(crate) fn piece_len(len: usize, index: usize) -> usize {
    (len - index * PIECE).min(PIECE)
}

pub(crate) fn xor(into: &mut [u8], from: &[u8]) {
    let n = into.len().min(from.len());
    let (a, a_rest) = into[..n].as_chunks_mut::<8>();
    let (b, b_rest) = from[..n].as_chunks::<8>();
    for (a, b) in a.iter_mut().zip(b) {
        *a = (u64::from_ne_bytes(*a) ^ u64::from_ne_bytes(*b)).to_ne_bytes();
    }
    for (a, b) in a_rest.iter_mut().zip(b_rest) {
        *a ^= b;
    }
}

/// Reads big-endian numbers; None as soon as the packet is too short.
pub(crate) struct Reader<'a>(pub &'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }
    pub fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_be_bytes)
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_be_bytes)
    }
    pub fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_be_bytes)
    }
    pub fn i32(&mut self) -> Option<i32> {
        self.take().map(i32::from_be_bytes)
    }
    pub fn f32(&mut self) -> Option<f32> {
        self.take().map(f32::from_be_bytes)
    }
}

/// What stands before the bytes of each piece.
#[derive(Clone, Copy)]
pub(crate) struct Piece {
    pub frame: u32,
    /// From the number of pieces on: the repair piece of a group.
    pub index: u16,
    /// Length of the whole picture.
    pub len: u32,
    /// The key picture this one builds on. Nothing before it is needed.
    pub base: u32,
    pub flags: u8,
    pub captured: u64,
    pub sent: u64,
    pub input: u32,
    pub took_us: u32,
}

impl Piece {
    pub fn put(&self, out: &mut Vec<u8>) {
        out.push(tag::PIECE);
        out.extend_from_slice(&self.frame.to_be_bytes());
        out.extend_from_slice(&self.index.to_be_bytes());
        out.extend_from_slice(&self.len.to_be_bytes());
        out.extend_from_slice(&self.base.to_be_bytes());
        out.push(self.flags);
        out.extend_from_slice(&self.captured.to_be_bytes());
        out.extend_from_slice(&self.sent.to_be_bytes());
        out.extend_from_slice(&self.input.to_be_bytes());
        out.extend_from_slice(&self.took_us.to_be_bytes());
    }

    /// After the tag.
    pub fn read(r: &mut Reader<'_>) -> Option<Self> {
        Some(Self {
            frame: r.u32()?,
            index: r.u16()?,
            len: r.u32()?,
            base: r.u32()?,
            flags: r.u8()?,
            captured: r.u64()?,
            sent: r.u64()?,
            input: r.u32()?,
            took_us: r.u32()?,
        })
    }
}

/// One movement, click or key. What a, b, c and d mean is in `native/screen.h`.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Input {
    /// Set by the link.
    pub id: u32,
    pub kind: u8,
    pub x: f32,
    pub y: f32,
    pub a: i32,
    pub b: i32,
    pub c: i32,
    pub d: i32,
    pub flags: u64,
}

/// What was typed never reaches a log.
impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Input({}, kind {})", self.id, self.kind)
    }
}

impl Input {
    #[cfg(test)]
    pub(crate) const SIZE: usize = 37;

    pub(crate) fn put(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.id.to_be_bytes());
        out.push(self.kind);
        out.extend_from_slice(&self.x.to_be_bytes());
        out.extend_from_slice(&self.y.to_be_bytes());
        for n in [self.a, self.b, self.c, self.d] {
            out.extend_from_slice(&n.to_be_bytes());
        }
        out.extend_from_slice(&self.flags.to_be_bytes());
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Option<Self> {
        Some(Self {
            id: r.u32()?,
            kind: r.u8()?,
            x: r.f32()?,
            y: r.f32()?,
            a: r.i32()?,
            b: r.i32()?,
            c: r.i32()?,
            d: r.i32()?,
            flags: r.u64()?,
        })
    }

    /// Within the picture and of a kind this version knows.
    pub(crate) fn checked(mut self) -> Option<Self> {
        if !(crate::IN_MOVE..=crate::IN_FLAGS).contains(&self.kind)
            || !self.x.is_finite()
            || !self.y.is_finite()
        {
            return None;
        }
        self.x = self.x.clamp(0.0, 1.0);
        self.y = self.y.clamp(0.0, 1.0);
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_compared_across_the_wrap() {
        assert_eq!(ahead(2, u32::MAX), 3);
        assert_eq!(ahead(u32::MAX, 2), -3);
        assert_eq!(ahead(7, 7), 0);
    }

    #[test]
    fn xor_is_its_own_inverse_for_every_length() {
        for n in 0..40u8 {
            let a: Vec<u8> = (0..n).map(|i| i.wrapping_mul(37)).collect();
            let b: Vec<u8> = (0..n).map(|i| i.wrapping_mul(11) ^ 5).collect();
            let mut x = a.clone();
            xor(&mut x, &b);
            let plain: Vec<u8> = a.iter().zip(&b).map(|(a, b)| a ^ b).collect();
            assert_eq!(x, plain);
            xor(&mut x, &b);
            assert_eq!(x, a);
        }
    }

    #[test]
    fn a_piece_and_an_input_are_read_as_written() {
        let piece = Piece {
            frame: 9,
            index: 3,
            len: 70_000,
            base: 4,
            flags: 5,
            captured: 1 << 40,
            sent: 1 << 41,
            input: 77,
            took_us: 6000,
        };
        let mut out = Vec::new();
        piece.put(&mut out);
        let mut r = Reader(&out[1..]);
        let back = Piece::read(&mut r).unwrap();
        assert!(r.0.is_empty());
        let mut again = Vec::new();
        back.put(&mut again);
        assert_eq!(out, again);
        assert!(Piece::read(&mut Reader(&out[1..out.len() - 1])).is_none());

        let input = Input {
            id: 1,
            kind: 5,
            x: 0.25,
            y: 0.5,
            a: -1,
            b: 2,
            c: -3,
            d: 4,
            flags: 1 << 50,
        };
        let mut out = Vec::new();
        input.put(&mut out);
        assert_eq!(out.len(), Input::SIZE);
        assert!(Input::read(&mut Reader(&out)) == Some(input));
    }

    #[test]
    fn input_outside_the_picture_is_pulled_in_and_nonsense_refused() {
        let ok = Input {
            kind: crate::IN_MOVE,
            x: 1.5,
            y: -2.0,
            ..Input::default()
        };
        let ok = ok.checked().unwrap();
        assert_eq!((ok.x, ok.y), (1.0, 0.0));
        assert!(Input { x: f32::NAN, ..ok }.checked().is_none());
        assert!(Input { kind: 0, ..ok }.checked().is_none());
        assert!(Input { kind: 7, ..ok }.checked().is_none());
    }
}
