//! Docker multiplexed log framing decoder and plain TTY fallback.

use std::borrow::Cow;
use std::collections::VecDeque;

use crate::types::ContainerLogLine;

/// Maximum bytes retained for a single decoded log line before clamping.
const MAX_LOG_LINE_BYTES: usize = 64 * 1024;
const TRUNCATED_LINE_SUFFIX: &str = "… [truncated]";

/// Decode either Docker's 8-byte multiplexed log framing (`stdout`/`stderr`) or
/// plain TTY output into structured lines in a single pass with zero
/// intermediate frame vectors.
pub fn decode_docker_log_stream(raw: &[u8], timestamps: bool) -> Vec<ContainerLogLine> {
    if raw.is_empty() {
        return Vec::new();
    }
    if is_multiplexed_docker_stream(raw) {
        let est_lines = raw
            .iter()
            .filter(|&&b| b == b'\n')
            .count()
            .saturating_add(1);
        let mut lines = Vec::with_capacity(est_lines);
        let mut pos = 0usize;
        while pos < raw.len() {
            let stream: Cow<'static, str> = match raw[pos] {
                1 => Cow::Borrowed("stdout"),
                2 => Cow::Borrowed("stderr"),
                _ => Cow::Borrowed("stdin"),
            };
            let len = u32::from_be_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]])
                as usize;
            pos += 8;
            let payload = match pos.checked_add(len) {
                Some(end) if end <= raw.len() => {
                    let slice = &raw[pos..end];
                    pos = end;
                    slice
                }
                _ => {
                    let slice = &raw[pos..];
                    pos = raw.len();
                    slice
                }
            };
            let text = String::from_utf8_lossy(payload);
            for line in text.lines() {
                lines.push(split_log_line(stream.as_ref(), line, timestamps));
            }
        }
        return lines;
    }
    let text = String::from_utf8_lossy(raw);
    let est_lines = raw
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        .saturating_add(1);
    let mut lines = Vec::with_capacity(est_lines);
    for line in text.lines() {
        lines.push(split_log_line("tty", line, timestamps));
    }
    lines
}

/// Output of [`TailLogCollector::finish`].
pub(super) struct CollectedTailLogs {
    pub lines: Vec<ContainerLogLine>,
    pub truncated: bool,
    pub next_since: Option<i64>,
    pub boundary_unknown: bool,
}

#[derive(Default)]
struct LineAccumulator {
    // Position of the last payload fragment, for merging partial lines at EOF.
    order: usize,
    buf: Vec<u8>,
    clamped: bool,
}

enum StreamMode {
    Detecting(Vec<u8>),
    Mux {
        hdr: [u8; 8],
        hdr_len: usize,
        cur_stream: u8,
        payload_rem: usize,
        stdout: LineAccumulator,
        stderr: LineAccumulator,
        stdin: LineAccumulator,
    },
    Tty {
        acc: LineAccumulator,
    },
}

/// Streaming Docker log decoder that keeps a bounded suffix of complete
/// records (capped by both `max_lines` and `max_total_bytes`), so large "Last N"
/// responses always preserve the newest entries instead of truncating the tail.
pub(super) struct TailLogCollector {
    timestamps: bool,
    max_lines: usize,
    max_total_bytes: usize,
    mode: StreamMode,
    lines: VecDeque<(usize, ContainerLogLine)>,
    order: usize,
    retained_bytes: usize,
    evicted: bool,
}

impl TailLogCollector {
    pub(super) fn new(timestamps: bool, max_lines: usize, max_total_bytes: usize) -> Self {
        Self {
            timestamps,
            max_lines: max_lines.max(1),
            max_total_bytes: max_total_bytes.max(1024),
            mode: StreamMode::Detecting(Vec::with_capacity(8)),
            lines: VecDeque::new(),
            order: 0,
            retained_bytes: 0,
            evicted: false,
        }
    }

    pub(super) fn push_chunk(&mut self, mut chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        if let StreamMode::Detecting(ref mut buf) = self.mode {
            let need = 8usize.saturating_sub(buf.len());
            let take = need.min(chunk.len());
            buf.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
            if buf.len() < 8 {
                return;
            }
            let init = std::mem::take(buf);
            let is_mux = init[0] <= 2 && init[1] == 0 && init[2] == 0 && init[3] == 0;
            if is_mux {
                self.mode = StreamMode::Mux {
                    hdr: [0u8; 8],
                    hdr_len: 0,
                    cur_stream: 1,
                    payload_rem: 0,
                    stdout: LineAccumulator::default(),
                    stderr: LineAccumulator::default(),
                    stdin: LineAccumulator::default(),
                };
            } else {
                self.mode = StreamMode::Tty {
                    acc: LineAccumulator::default(),
                };
            }
            self.feed_detected(&init);
        }
        if !chunk.is_empty() {
            self.feed_detected(chunk);
        }
    }

    fn feed_detected(&mut self, mut chunk: &[u8]) {
        let mut completed: Vec<DecodedLine> = Vec::new();
        match &mut self.mode {
            StreamMode::Detecting(_) => {}
            StreamMode::Tty { acc } => {
                self.order += 1;
                acc.order = self.order;
                feed_lines(acc, "tty", chunk, &mut completed);
            }
            StreamMode::Mux {
                hdr,
                hdr_len,
                cur_stream,
                payload_rem,
                stdout,
                stderr,
                stdin,
            } => {
                while !chunk.is_empty() {
                    if *payload_rem == 0 {
                        let need = 8 - *hdr_len;
                        let take = need.min(chunk.len());
                        hdr[*hdr_len..*hdr_len + take].copy_from_slice(&chunk[..take]);
                        *hdr_len += take;
                        chunk = &chunk[take..];
                        if *hdr_len < 8 {
                            break;
                        }
                        *cur_stream = hdr[0];
                        *payload_rem =
                            u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
                        *hdr_len = 0;
                        continue;
                    }
                    let take = (*payload_rem).min(chunk.len());
                    let piece = &chunk[..take];
                    chunk = &chunk[take..];
                    *payload_rem -= take;
                    let (stream_name, acc) = match *cur_stream {
                        1 => ("stdout", &mut *stdout),
                        2 => ("stderr", &mut *stderr),
                        _ => ("stdin", &mut *stdin),
                    };
                    self.order += 1;
                    acc.order = self.order;
                    feed_lines(acc, stream_name, piece, &mut completed);
                }
            }
        }
        for (order, stream, bytes, clamped) in completed {
            self.push_line_bytes(order, stream, &bytes, clamped);
        }
    }

    pub(super) fn finish(mut self, eof_reached: bool) -> CollectedTailLogs {
        // HTTP EOF alone cannot certify a complete multiplexed frame.
        let eof_reached = eof_reached
            && match &self.mode {
                StreamMode::Mux {
                    hdr_len,
                    payload_rem,
                    ..
                } => *hdr_len == 0 && *payload_rem == 0,
                _ => true,
            };
        let mut trailing: Vec<DecodedLine> = Vec::new();
        match &mut self.mode {
            StreamMode::Detecting(buf) => {
                if !buf.is_empty() {
                    let data = std::mem::take(buf);
                    let mut acc = LineAccumulator::default();
                    feed_lines(&mut acc, "tty", &data, &mut trailing);
                    if eof_reached && !acc.buf.is_empty() {
                        trailing.push((acc.order, "tty", acc.buf, acc.clamped));
                    }
                }
            }
            StreamMode::Tty { acc } => {
                if eof_reached && !acc.buf.is_empty() {
                    trailing.push((acc.order, "tty", std::mem::take(&mut acc.buf), acc.clamped));
                }
            }
            StreamMode::Mux {
                stdout,
                stderr,
                stdin,
                ..
            } => {
                if eof_reached {
                    for (stream, acc) in [("stdout", stdout), ("stderr", stderr), ("stdin", stdin)]
                    {
                        if !acc.buf.is_empty() {
                            trailing.push((
                                acc.order,
                                stream,
                                std::mem::take(&mut acc.buf),
                                acc.clamped,
                            ));
                        }
                    }
                }
            }
        }
        for (order, stream, bytes, clamped) in trailing {
            self.push_line_bytes(order, stream, &bytes, clamped);
        }

        let next_since = if eof_reached {
            self.lines
                .iter()
                .rev()
                .filter_map(|(_, l)| l.timestamp.as_deref().and_then(parse_rfc3339_unix_secs))
                .next()
        } else {
            None
        };

        CollectedTailLogs {
            lines: self.lines.into_iter().map(|(_, line)| line).collect(),
            truncated: self.evicted || !eof_reached,
            next_since,
            boundary_unknown: !eof_reached,
        }
    }

    fn push_line_bytes(&mut self, order: usize, stream: &str, raw_bytes: &[u8], clamped: bool) {
        let trimmed = raw_bytes
            .split_last()
            .filter(|(&last, _)| last == b'\r')
            .map_or(raw_bytes, |(_, rest)| rest);
        let mut text = String::from_utf8_lossy(trimmed).into_owned();
        if clamped {
            text.push_str(TRUNCATED_LINE_SUFFIX);
            self.evicted = true;
        }
        let line = split_log_line(stream, &text, self.timestamps);
        let size = line_byte_cost(&line);
        // Normal completed lines append. Only the outstanding buffers flushed
        // at EOF can precede already completed records on another stream.
        if self.lines.back().is_some_and(|(n, _)| *n > order) {
            let at = self.lines.partition_point(|(n, _)| *n <= order);
            self.lines.insert(at, (order, line));
        } else {
            self.lines.push_back((order, line));
        }
        self.retained_bytes = self.retained_bytes.saturating_add(size);
        while self.lines.len() > 1
            && (self.lines.len() > self.max_lines || self.retained_bytes > self.max_total_bytes)
        {
            if let Some((_, old)) = self.lines.pop_front() {
                self.retained_bytes = self.retained_bytes.saturating_sub(line_byte_cost(&old));
                self.evicted = true;
            }
        }
    }
}

fn line_byte_cost(line: &ContainerLogLine) -> usize {
    line.stream.len() + line.text.len() + line.timestamp.as_deref().map_or(0, str::len)
}

type DecodedLine = (usize, &'static str, Vec<u8>, bool);

fn feed_lines(
    acc: &mut LineAccumulator,
    stream: &'static str,
    mut bytes: &[u8],
    out: &mut Vec<DecodedLine>,
) {
    while let Some(nl) = bytes.iter().position(|&b| b == b'\n') {
        let piece = &bytes[..nl];
        append_capped(acc, piece);
        out.push((acc.order, stream, std::mem::take(&mut acc.buf), acc.clamped));
        acc.clamped = false;
        bytes = &bytes[nl + 1..];
    }
    if !bytes.is_empty() {
        append_capped(acc, bytes);
    }
}

fn append_capped(acc: &mut LineAccumulator, piece: &[u8]) {
    if acc.clamped {
        return;
    }
    let remaining = MAX_LOG_LINE_BYTES.saturating_sub(acc.buf.len());
    if piece.len() > remaining {
        acc.buf.extend_from_slice(&piece[..remaining]);
        // Trim any trailing incomplete UTF-8 multi-byte codepoint so clamping
        // never splits an emoji/CJK/Hebrew character into U+FFFD right before
        // `… [truncated]`.
        trim_incomplete_utf8_tail(&mut acc.buf);
        acc.clamped = true;
    } else {
        acc.buf.extend_from_slice(piece);
    }
}

fn trim_incomplete_utf8_tail(buf: &mut Vec<u8>) {
    // Walk back past up to 3 trailing UTF-8 continuation bytes (10xxxxxx).
    let len = buf.len();
    let mut back = 0usize;
    while back < 3 && back < len && (buf[len - 1 - back] & 0b1100_0000) == 0b1000_0000 {
        back += 1;
    }
    if back == len {
        return;
    }
    let lead_idx = len - 1 - back;
    let lead = buf[lead_idx];
    let expected_len = if lead < 0x80 {
        1
    } else if (lead & 0b1110_0000) == 0b1100_0000 {
        2
    } else if (lead & 0b1111_0000) == 0b1110_0000 {
        3
    } else if (lead & 0b1111_1000) == 0b1111_0000 {
        4
    } else {
        return;
    };
    let present = back + 1;
    if present < expected_len {
        buf.truncate(lead_idx);
    }
}

/// Parse an RFC 3339 Docker log timestamp (`2026-11-19T10:00:01.123456789Z` or
/// `+HH:MM` / `-HH:MM`) into Unix seconds without extra runtime dependencies.
pub(super) fn parse_rfc3339_unix_secs(ts: &str) -> Option<i64> {
    let b = ts.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b't') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = ts.get(0..4)?.parse().ok()?;
    let month: u32 = ts.get(5..7)?.parse().ok()?;
    let day: u32 = ts.get(8..10)?.parse().ok()?;
    let hour: i64 = ts.get(11..13)?.parse().ok()?;
    let minute: i64 = ts.get(14..16)?.parse().ok()?;
    let second: i64 = ts.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    let mut rest = ts.get(19..)?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(|c| c.is_ascii_digit()).count();
        rest = after_dot.get(digits..)?;
    }
    let offset_secs: i64 = if rest == "Z" || rest == "z" {
        0
    } else if rest.len() == 6 && (rest.starts_with('+') || rest.starts_with('-')) {
        let sign = if rest.starts_with('+') { 1i64 } else { -1i64 };
        let oh: i64 = rest.get(1..3)?.parse().ok()?;
        let om: i64 = rest.get(4..6)?.parse().ok()?;
        if rest.as_bytes()[3] != b':' || oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + minute * 60 + second)?
        .checked_sub(offset_secs)?;
    (secs >= 0).then_some(secs)
}

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + u64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Zero-allocation header validation pass for Docker's 8-byte multiplexed stream.
fn is_multiplexed_docker_stream(raw: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos < raw.len() {
        if raw.len() - pos < 8 {
            return false;
        }
        if raw[pos] > 2 || raw[pos + 1] != 0 || raw[pos + 2] != 0 || raw[pos + 3] != 0 {
            return false;
        }
        let len =
            u32::from_be_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]]) as usize;
        pos += 8;
        match pos.checked_add(len) {
            Some(end) if end <= raw.len() => pos = end,
            Some(_) => return true, // Truncated final frame at log cap.
            None => return false,
        }
    }
    true
}

fn split_log_line(stream: &str, raw_line: &str, timestamps: bool) -> ContainerLogLine {
    if timestamps {
        if let Some((ts, rest)) = raw_line.split_once(' ') {
            if ts.len() >= 20 && ts.contains('T') {
                return ContainerLogLine {
                    stream: stream.to_string(),
                    timestamp: Some(ts.to_string()),
                    text: rest.to_string(),
                };
            }
        }
    }
    ContainerLogLine {
        stream: stream.to_string(),
        timestamp: None,
        text: raw_line.to_string(),
    }
}

#[cfg(test)]
mod tail_collector_tests {
    use super::*;

    fn mux(stream: u8, payload: &str) -> Vec<u8> {
        let mut frame = vec![stream, 0, 0, 0];
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(payload.as_bytes());
        frame
    }

    #[test]
    fn mux_tail_preserves_order_across_unterminated_streams() {
        for ending in ["", "\n"] {
            let mut col = TailLogCollector::new(true, 1, 1024);
            col.push_chunk(&mux(2, "2026-01-01T00:00:00Z old"));
            let newer = mux(1, &format!("2026-01-01T00:00:03Z new{ending}"));
            for piece in newer.chunks(3) {
                col.push_chunk(piece);
            }
            let res = col.finish(true);
            assert_eq!(res.lines[0].text, "new");
            assert_eq!(res.next_since, Some(1_767_225_603));
        }
    }

    #[test]
    fn mux_eof_inside_a_frame_does_not_publish_a_resume_cursor() {
        let mut col = TailLogCollector::new(true, 10, 1024);
        col.push_chunk(&mux(1, "2026-01-01T00:00:01Z line\n"));
        let frame = mux(2, "2026-01-01T00:00:02Z interrupted");
        col.push_chunk(&frame[..frame.len() - 3]);
        let res = col.finish(true);
        assert!(res.boundary_unknown && res.truncated);
        assert_eq!(res.next_since, None);
        assert_eq!(res.lines.len(), 1);
    }

    #[test]
    fn tail_collector_keeps_newest_records_under_byte_cap() {
        let mut col = TailLogCollector::new(true, 100, 256);
        let mut payload = Vec::new();
        for i in 1..=20 {
            let line = format!(
                "2026-11-19T10:00:{i:02}.000000000Z entry-{i:02}-{}\n",
                "x".repeat(40)
            );
            payload.extend_from_slice(&[1, 0, 0, 0]);
            payload.extend_from_slice(&(line.len() as u32).to_be_bytes());
            payload.extend_from_slice(line.as_bytes());
        }
        // Feed in tiny chunks to exercise frame/line boundary splitting.
        for chunk in payload.chunks(17) {
            col.push_chunk(chunk);
        }
        let res = col.finish(true);
        assert!(res.truncated);
        assert!(!res.boundary_unknown);
        assert!(!res.lines.is_empty());
        assert!(
            res.lines.last().unwrap().text.starts_with("entry-20-"),
            "newest line must be preserved, got {:?}",
            res.lines.last()
        );
        assert!(res.next_since.is_some());
    }

    #[test]
    fn rfc3339_parser_handles_utc_and_offset() {
        assert_eq!(
            parse_rfc3339_unix_secs("2026-01-01T00:00:00.000000000Z"),
            Some(1_767_225_600)
        );
        assert_eq!(
            parse_rfc3339_unix_secs("2026-01-01T02:00:00+02:00"),
            Some(1_767_225_600)
        );
    }

    #[test]
    fn clamping_preserves_multibyte_utf8_boundaries() {
        let mut col = TailLogCollector::new(false, 10, 1024 * 1024);
        // Place a 4-byte emoji right across MAX_LOG_LINE_BYTES (65536):
        // 65534 ASCII 'a's + 4-byte '🔥' + '\n'.
        let mut line = vec![b'a'; MAX_LOG_LINE_BYTES - 2];
        line.extend_from_slice("🔥中文שלום\n".as_bytes());
        col.push_chunk(&line);
        let res = col.finish(true);
        assert!(res.truncated);
        assert_eq!(res.lines.len(), 1);
        assert!(
            !res.lines[0].text.contains('\u{FFFD}'),
            "clamping split a multi-byte UTF-8 char: {:?}",
            &res.lines[0].text[res.lines[0].text.len().saturating_sub(32)..]
        );
        assert!(res.lines[0].text.ends_with(TRUNCATED_LINE_SUFFIX));
    }
}
