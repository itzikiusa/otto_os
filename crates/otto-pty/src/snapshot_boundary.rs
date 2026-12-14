//! vt100 exposes the screen, but keeps unfinished input inside its parser.
//! A screen replay followed by live bytes therefore needs the unconsumed
//! prefix at that boundary, or the tail of a color change prints as text.

use super::{nz, ScreenCapture};

const MAX_PREFIX: usize = 64;

pub(super) struct Parser {
    vt: vt100::Parser,
    pending: Vec<u8>,
}

impl Parser {
    pub(super) fn new(rows: u16, cols: u16, history: usize) -> Self {
        Self {
            vt: vt100::Parser::new(nz(rows), nz(cols), history),
            pending: Vec::new(),
        }
    }

    pub(super) fn screen(&self) -> &vt100::Screen {
        self.vt.screen()
    }

    pub(super) fn screen_mut(&mut self) -> &mut vt100::Screen {
        self.vt.screen_mut()
    }

    pub(super) fn process(&mut self, bytes: &[u8]) {
        self.vt.process(bytes);
        if bytes.is_empty() {
            return;
        }
        // Most reads end on ordinary ASCII or a complete escape sequence.
        if matches!(bytes.last(), Some(0x40..=0x7f | 0x00..=0x1a | 0x1c..=0x1f))
            && !bytes.ends_with(b"[")
        {
            self.pending.clear();
            return;
        }
        // Look at a bounded suffix only, even on a multi-megabyte repaint.
        let mut joined = [0; MAX_PREFIX];
        let tail = if !self.pending.is_empty() && self.pending.len() + bytes.len() <= MAX_PREFIX {
            let at = self.pending.len();
            joined[..at].copy_from_slice(&self.pending);
            joined[at..at + bytes.len()].copy_from_slice(bytes);
            &joined[..at + bytes.len()]
        } else {
            &bytes[bytes.len().saturating_sub(MAX_PREFIX)..]
        };
        self.pending.clear();
        self.pending.extend_from_slice(incomplete(tail));
    }

    pub(super) fn pending(&self) -> &[u8] {
        &self.pending
    }

    pub(super) fn capture_for_stream(&self) -> ScreenCapture {
        let mut capture = ScreenCapture::from_screen(self.screen().clone());
        capture.pending = self.pending.clone();
        capture
    }
}

// Only unfinished UTF-8 scalars or ESC / CSI prefixes. Never copy printable
// history, complete terminal operations, OSC strings or DCS payloads.
fn incomplete(tail: &[u8]) -> &[u8] {
    if tail.last().is_some_and(|b| !b.is_ascii()) {
        let suffix = &tail[tail.len().saturating_sub(3)..];
        if let Some(at) = suffix.iter().rposition(|b| b & 0xc0 != 0x80) {
            let scalar = &suffix[at..];
            if std::str::from_utf8(scalar)
                .is_err_and(|e| e.valid_up_to() == 0 && e.error_len().is_none())
            {
                return scalar;
            }
        }
        return &[];
    }
    if let Some(at) = tail.iter().rposition(|&b| b == 0x1b) {
        let esc = &tail[at..];
        let unfinished = match &esc[1..] {
            [b'[', params @ ..] => params.iter().all(|b| (0x20..=0x3f).contains(b)),
            intermediates => intermediates.iter().all(|b| (0x20..=0x2f).contains(b)),
        };
        if unfinished {
            return esc;
        }
    }
    &[]
}

#[cfg(test)]
mod tests {
    use super::super::*;

    fn rendered(prefix: &[u8], suffix: &[u8]) -> String {
        let mirror = Mirror::new(80, 24, RingBuffer::new(200, 8192));
        mirror.feed(prefix);
        let (capture, mut output) = mirror.capture_and_subscribe();
        mirror.feed(suffix);
        let mut viewer = vt100::Parser::new(nz(24), nz(80), 0);
        viewer.process(&capture.format(0));
        viewer.process(&output.try_recv().unwrap());
        viewer.screen().contents()
    }

    #[test]
    fn color_change_in_flight() {
        assert_eq!(rendered(b"ready \x1b[38;5;", b"201mDONE"), "ready DONE");
    }

    #[test]
    fn multibyte_in_flight() {
        assert_eq!(rendered(b"ready \xd7", b"\x90 DONE"), "ready א DONE");
    }

    #[test]
    fn cursor_and_text_survive_every_split() {
        for sequence in ["\x1b[38;5;201mOK", "\x1b[3Cok", "א✓🦋"] {
            let bytes = sequence.as_bytes();
            let expected = rendered(b"", bytes);
            for at in 1..bytes.len() {
                assert_eq!(
                    rendered(&bytes[..at], &bytes[at..]),
                    expected,
                    "split at byte {at}"
                );
            }
        }
    }

    #[test]
    fn incremental_prefix_is_bounded_and_drops_completed_commands() {
        let mut parser = super::Parser::new(24, 80, 0);
        for byte in b"plain text\x1b[38;5;201" {
            parser.process(&[*byte]);
        }
        assert_eq!(parser.pending(), b"\x1b[38;5;201");
        for bytes in [
            b"m".as_slice(),
            b"\x1b[5n",
            b"\x1b]0;example",
            b"\x07",
            b"\x1bP1qdata",
            b"\x1b\\",
            b"\x1b[31mtext: 42",
            b"\x1b[1;2H",
        ] {
            parser.process(bytes);
            assert!(parser.pending().is_empty());
        }
        parser.process(b"\x1b[");
        parser.process(&[b'3'; 4096]);
        assert!(parser.pending().is_empty());
    }

    #[test]
    fn holder_snapshot_install_preserves_prefix_in_mirror_and_live_repaint() {
        let first = Mirror::new(80, 24, RingBuffer::new(200, 8192));
        first.feed(b"start \x1b[38;5;");
        let (capture, _) = first.capture_and_subscribe();
        for initial in [false, true] {
            let next = Mirror::new_shallow(80, 24, RingBuffer::new(200, 8192));
            let mut repaint = next.tx.subscribe();
            next.reset_to(80, 24, Bytes::from(capture.format(8)), initial);
            let mut viewer = vt100::Parser::new(nz(24), nz(80), 0);
            viewer.process(&repaint.try_recv().unwrap());
            next.feed(b"201mDONE");
            viewer.process(&repaint.try_recv().unwrap());
            assert_eq!(viewer.screen().contents(), "start DONE");
            assert_eq!(
                lock_unpoisoned(&next.parser).screen().contents(),
                "start DONE"
            );
        }
    }
}
