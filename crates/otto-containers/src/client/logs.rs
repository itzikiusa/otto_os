//! Docker multiplexed log framing decoder and plain TTY fallback.

use std::borrow::Cow;

use crate::types::ContainerLogLine;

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
    text.lines()
        .map(|line| split_log_line("tty", line, timestamps))
        .collect()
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
