//! Keys and sealed packets: ChaCha20-Poly1305, with keys of their own for each
//! connection and direction, and a window that refuses a packet seen before.

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN};
use ring::hkdf;
use ring::rand::{SecureRandom, SystemRandom};

use crate::wire::{DATA, HELLO, WELCOME};
use crate::{Key, PROTOCOL};

/// Kind and number, in the clear but authenticated.
pub(crate) const HEAD: usize = 9;
const TAG: usize = 16;
/// Packets this much older than the newest are refused.
const WINDOW: u64 = 4096;

/// A fresh number of one side, for one connection.
pub(crate) type Fresh = [u8; 16];

pub(crate) fn random<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(bytes)
}

fn derive(key: &Key, salt: &[u8], what: &[u8]) -> LessSafeKey {
    let secret = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(key);
    let info = [what];
    let made = secret
        .expand(&info, &CHACHA20_POLY1305)
        .expect("32 bytes are far below HKDF's limit");
    LessSafeKey::new(UnboundKey::from(made))
}

/// The first two packets. Each kind has its own key, so neither can be sent
/// back as the other.
pub(crate) struct Handshake {
    key: Key,
    hello: LessSafeKey,
    welcome: LessSafeKey,
}

impl Handshake {
    pub fn new(key: Key) -> Self {
        let salt = [b"otto screen ".as_slice(), &PROTOCOL.to_be_bytes()].concat();
        Self {
            hello: derive(&key, &salt, b"hello"),
            welcome: derive(&key, &salt, b"welcome"),
            key,
        }
    }

    pub fn hello(&self, viewer: &Fresh) -> Option<Vec<u8>> {
        wrap(HELLO, &self.hello, viewer)
    }

    pub fn read_hello(&self, packet: &[u8]) -> Option<Fresh> {
        unwrap(HELLO, &self.hello, packet)?.try_into().ok()
    }

    pub fn welcome(&self, viewer: &Fresh, host: &Fresh) -> Option<Vec<u8>> {
        wrap(WELCOME, &self.welcome, &[*viewer, *host].concat())
    }

    /// The host's number, when this answers our own hello.
    pub fn read_welcome(&self, packet: &[u8], viewer: &Fresh) -> Option<Fresh> {
        let body = unwrap(WELCOME, &self.welcome, packet)?;
        body.strip_prefix(viewer)?.try_into().ok()
    }

    pub fn channel(&self, viewer: &Fresh, host: &Fresh, is_host: bool) -> Channel {
        let salt = [*viewer, *host].concat();
        let down = derive(&self.key, &salt, b"host to viewer");
        let up = derive(&self.key, &salt, b"viewer to host");
        let (tx, rx) = if is_host { (down, up) } else { (up, down) };
        Channel {
            tx,
            rx,
            sent: 0,
            top: 0,
            got: 0,
            seen: vec![0; WINDOW as usize].into_boxed_slice(),
        }
    }
}

fn wrap(kind: u8, key: &LessSafeKey, body: &[u8]) -> Option<Vec<u8>> {
    let nonce = random::<NONCE_LEN>()?;
    let mut sealed = body.to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from([kind]),
        &mut sealed,
    )
    .ok()?;
    let mut packet = vec![kind];
    packet.extend_from_slice(&nonce);
    packet.extend_from_slice(&sealed);
    Some(packet)
}

fn unwrap(kind: u8, key: &LessSafeKey, packet: &[u8]) -> Option<Vec<u8>> {
    let (nonce, sealed) = packet
        .strip_prefix(&[kind])?
        .split_first_chunk::<NONCE_LEN>()?;
    let mut body = sealed.to_vec();
    let len = key
        .open_in_place(
            Nonce::assume_unique_for_key(*nonce),
            Aad::from([kind]),
            body.as_mut_slice(),
        )
        .ok()?
        .len();
    body.truncate(len);
    Some(body)
}

/// One connection's sealed packets, both ways.
pub(crate) struct Channel {
    tx: LessSafeKey,
    rx: LessSafeKey,
    sent: u64,
    /// The newest number received, and how many packets were.
    pub top: u64,
    pub got: u64,
    /// By number modulo the window: the number last seen there.
    seen: Box<[u64]>,
}

fn nonce(number: u64) -> Nonce {
    let mut bytes = [0; NONCE_LEN];
    bytes[4..].copy_from_slice(&number.to_be_bytes());
    Nonce::assume_unique_for_key(bytes)
}

/// Empties `packet` and leaves room for the head; the body goes after it.
pub(crate) fn start(packet: &mut Vec<u8>) {
    packet.clear();
    packet.extend_from_slice(&[0; HEAD]);
}

impl Channel {
    /// Seals in place what was built after `start`.
    pub fn seal(&mut self, packet: &mut Vec<u8>) {
        self.sent += 1;
        let mut head = [DATA; HEAD];
        head[1..].copy_from_slice(&self.sent.to_be_bytes());
        packet[..HEAD].copy_from_slice(&head);
        let tag = self
            .tx
            .seal_in_place_separate_tag(nonce(self.sent), Aad::from(head), &mut packet[HEAD..])
            .expect("a packet is far below the cipher's limit");
        packet.extend_from_slice(tag.as_ref());
    }

    /// Leaves the contents in `body`. None: altered, not for this connection, or
    /// seen before. True: the newest so far, not one that was overtaken.
    pub fn open(&mut self, packet: &[u8], body: &mut Vec<u8>) -> Option<bool> {
        let (head, sealed) = packet.split_first_chunk::<HEAD>()?;
        if head[0] != DATA || sealed.len() <= TAG {
            return None;
        }
        let number = u64::from_be_bytes(head[1..].try_into().ok()?);
        let slot = (number % WINDOW) as usize;
        if number == 0 || self.top.saturating_sub(number) >= WINDOW || self.seen[slot] == number {
            return None;
        }
        body.clear();
        body.extend_from_slice(sealed);
        let len = self
            .rx
            .open_in_place(nonce(number), Aad::from(*head), body.as_mut_slice())
            .ok()?
            .len();
        body.truncate(len);
        self.seen[slot] = number;
        self.got += 1;
        let newest = number > self.top;
        self.top = self.top.max(number);
        Some(newest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Channel, Channel) {
        let shake = Handshake::new([7; 32]);
        let (v, h) = ([1; 16], [2; 16]);
        (shake.channel(&v, &h, false), shake.channel(&v, &h, true))
    }

    fn sealed(channel: &mut Channel, body: &[u8]) -> Vec<u8> {
        let mut packet = Vec::new();
        start(&mut packet);
        packet.extend_from_slice(body);
        channel.seal(&mut packet);
        packet
    }

    #[test]
    fn a_packet_opens_once_on_the_other_side_only() {
        let (mut viewer, mut host) = pair();
        let packet = sealed(&mut viewer, b"hello there");
        let mut body = Vec::new();
        // Not by the side that sent it.
        assert!(viewer.open(&packet, &mut body).is_none());
        assert_eq!(host.open(&packet, &mut body), Some(true));
        assert_eq!(body, b"hello there");
        assert!(host.open(&packet, &mut body).is_none());
    }

    #[test]
    fn late_packets_open_until_the_window_has_passed() {
        let (mut viewer, mut host) = pair();
        let packets: Vec<_> = (0..WINDOW + 2).map(|_| sealed(&mut viewer, b"x")).collect();
        let mut body = Vec::new();
        assert_eq!(host.open(packets.last().unwrap(), &mut body), Some(true));
        // Numbers 1 and 2 are a whole window behind, number 3 is not.
        assert!(host.open(&packets[0], &mut body).is_none());
        assert!(host.open(&packets[1], &mut body).is_none());
        assert_eq!(host.open(&packets[2], &mut body), Some(false));
        assert!(host.open(&packets[2], &mut body).is_none());
        assert_eq!(host.got, 2);
    }

    #[test]
    fn a_forged_high_number_does_not_move_the_window() {
        let (mut viewer, mut host) = pair();
        let good = sealed(&mut viewer, b"x");
        let mut forged = good.clone();
        forged[1..HEAD].copy_from_slice(&u64::MAX.to_be_bytes());
        let mut body = Vec::new();
        assert!(host.open(&forged, &mut body).is_none());
        assert_eq!(host.open(&good, &mut body), Some(true));
    }

    #[test]
    fn the_first_packets_need_the_key_and_the_right_number() {
        let (ours, other) = (Handshake::new([7; 32]), Handshake::new([8; 32]));
        let hello = ours.hello(&[1; 16]).unwrap();
        assert_eq!(ours.read_hello(&hello), Some([1; 16]));
        assert_eq!(other.read_hello(&hello), None);
        let welcome = ours.welcome(&[1; 16], &[2; 16]).unwrap();
        assert_eq!(ours.read_welcome(&welcome, &[1; 16]), Some([2; 16]));
        assert_eq!(ours.read_welcome(&welcome, &[3; 16]), None);
        // A hello sent back is not a welcome, whatever its first byte says.
        let mut back = hello;
        back[0] = WELCOME;
        assert_eq!(ours.read_welcome(&back, &[1; 16]), None);
    }
}
