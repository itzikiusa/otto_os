//! Screens of another Mac: what the two Macs say to each other over UDP.
//!
//! No sockets, threads or clocks in here, so loss, delay and reordering are
//! tested in CI (`sim.rs`). The caller owns the socket and gives the time, in
//! nanoseconds of its own steady clock; the two clocks need not agree.
//!
//! Both ends work the same way. Give every packet to `receive`, and call
//! `poll` after **every** other call and again at the time it returned: only
//! `poll` sends.
//!
//! Each connection has its own keys, made from the session's key and a fresh
//! number of each side. Pictures go out in pieces with a repair piece for every
//! eight; what is still missing is asked for again. When that takes too long, a
//! key picture starts afresh. Input and messages arrive once and in order.

mod host;
mod pace;
mod pictures;
mod reliable;
mod seal;
#[cfg(test)]
mod sim;
mod viewer;
mod wire;

pub mod desktop;
pub mod msg;

pub use host::{Frame, HostEvent, HostLink};
pub use viewer::{Parts, Stats, ViewerEvent, ViewerLink};
pub use wire::Input;

use base64::{engine::general_purpose::STANDARD, Engine};

/// Both sides must have the same one; a link with another never connects.
pub const PROTOCOL: u32 = 1;

/// The key of one session. It never reaches a log.
pub type Key = [u8; 32];

/// Picture flags, as in `native/screen.h`.
pub const PIC_KEY: u8 = 1;
pub const PIC_HEVC: u8 = 2;
/// A sharper copy of a still picture. Not counted as a frame.
pub const PIC_REFINED: u8 = 4;

/// Input kinds, as in `native/screen.h`.
pub const IN_MOVE: u8 = 1;
pub const IN_DOWN: u8 = 2;
pub const IN_UP: u8 = 3;
pub const IN_SCROLL: u8 = 4;
pub const IN_KEY: u8 = 5;
pub const IN_FLAGS: u8 = 6;

/// A fresh key. None only when macOS gives no random numbers.
pub fn new_key() -> Option<Key> {
    seal::random()
}

pub fn key_to_text(key: &Key) -> String {
    STANDARD.encode(key)
}

pub fn key_from_text(text: &str) -> Option<Key> {
    STANDARD.decode(text).ok()?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_survives_being_text() {
        let key = new_key().unwrap();
        assert_ne!(key, new_key().unwrap());
        assert_eq!(key_from_text(&key_to_text(&key)), Some(key));
        assert_eq!(key_from_text(&STANDARD.encode([1u8; 31])), None);
        assert_eq!(key_from_text("not a key"), None);
    }
}
