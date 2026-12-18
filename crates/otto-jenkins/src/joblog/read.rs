//! Reading the cache file: windows of lines through the outline's sparse
//! line index, and the daemon-side search, filter and download scans (one
//! pass over the file, never the whole log in memory).

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use serde::Serialize;

use super::parse::{level, split_ts, Level};
use super::{Block, Kind, Outline, CHECKPOINT};

/// Longest line text served; the rest is counted in `cut`.
pub const LINE_MAX: usize = 64 * 1024;

/// A line as the log view shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Line {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ts: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cut: Option<usize>,
}

/// Raw lines `[from, to)` of the parsed part of the file, each without its
/// newline, handed to `f` with its index; `f` returns false to stop.
#[allow(clippy::disallowed_methods)]
pub fn each(
    path: &Path,
    o: &Outline,
    from: u32,
    to: u32,
    mut f: impl FnMut(u32, &[u8]) -> bool,
) -> std::io::Result<()> {
    let to = to.min(o.lines);
    if from >= to {
        return Ok(());
    }
    let cp = (from / CHECKPOINT) as usize;
    let pos = o.checkpoints.get(cp).copied().unwrap_or(0);
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(pos))?;
    let mut r = BufReader::with_capacity(256 * 1024, file.take(o.bytes.saturating_sub(pos)));
    let mut buf = Vec::new();
    let mut n = cp as u32 * CHECKPOINT;
    while n < to {
        buf.clear();
        if r.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        if n >= from {
            let l = buf.strip_suffix(b"\n").unwrap_or(&buf);
            if !f(n, l) {
                break;
            }
        }
        n += 1;
    }
    Ok(())
}

/// One line for the page: timestamp split off, capped at [`LINE_MAX`].
pub fn view(raw: &[u8]) -> Line {
    let text = String::from_utf8_lossy(raw);
    let (ts, body) = split_ts(&text);
    let (body, cut) = cap(body, LINE_MAX);
    Line {
        text: body.to_string(),
        ts,
        cut: (cut > 0).then_some(cut),
    }
}

/// `s` cut to at most `max` bytes on a character boundary, and the bytes cut.
pub fn cap(s: &str, max: usize) -> (&str, usize) {
    if s.len() <= max {
        return (s, 0);
    }
    let c = s.floor_char_boundary(max);
    (&s[..c], s.len() - c)
}

/// Lines `[from, from + count)`.
pub fn lines(path: &Path, o: &Outline, from: u32, count: u32) -> std::io::Result<Vec<Line>> {
    let mut out = Vec::with_capacity(count.min(4096) as usize);
    each(path, o, from, from.saturating_add(count), |_, l| {
        out.push(view(l));
        true
    })?;
    Ok(out)
}

/// Walks the leaf blocks in line order alongside a scan.
pub struct Cursor<'a> {
    leaves: Vec<&'a Block>,
    i: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(o: &'a Outline) -> Self {
        Cursor {
            leaves: o.blocks.iter().filter(|b| b.kind != Kind::Loop).collect(),
            i: 0,
        }
    }

    /// The leaf holding `line` (lines must not go backwards).
    pub fn at(&mut self, line: u32) -> Option<&'a Block> {
        while self.leaves.get(self.i).is_some_and(|b| b.lines[1] <= line) {
            self.i += 1;
        }
        self.leaves
            .get(self.i)
            .copied()
            .filter(|b| b.lines[0] <= line)
    }
}

/// `needle` in `hay`: exact, or ignoring case (`needle` already lower-cased).
/// Always returns a valid UTF-8 byte offset in `hay`.
pub fn find(hay: &str, needle: &str, case: bool, scratch: &mut String) -> Option<usize> {
    if case {
        return hay.find(needle);
    }
    if needle.is_empty() {
        return Some(0);
    }
    if needle.is_ascii() {
        // Direct zero-copy ASCII CI byte scan: avoids copying & lowercasing every
        // line of a multi-megabyte build log into `scratch`.
        let nb = needle.as_bytes();
        let hb = hay.as_bytes();
        if nb.len() > hb.len() {
            return None;
        }
        let first = nb[0].to_ascii_lowercase();
        let first_is_alpha = first.is_ascii_lowercase();
        let tail = &nb[1..];
        for i in 0..=hb.len() - nb.len() {
            let b = hb[i];
            let hit = if first_is_alpha {
                (b | 0x20) == first
            } else {
                b == first
            };
            if hit && hb[i + 1..i + nb.len()].eq_ignore_ascii_case(tail) {
                return Some(i);
            }
        }
        return None;
    }
    scratch.clear();
    for ch in hay.chars() {
        scratch.extend(ch.to_lowercase());
    }
    let needle_lower: std::borrow::Cow<'_, str> = if needle.chars().all(|c| !c.is_uppercase()) {
        std::borrow::Cow::Borrowed(needle)
    } else {
        std::borrow::Cow::Owned(needle.to_lowercase())
    };
    let match_byte = scratch.find(needle_lower.as_ref())?;
    if match_byte == 0 {
        return Some(0);
    }
    let mut folded = 0usize;
    for (orig_byte, ch) in hay.char_indices() {
        let ch_folded_len: usize = ch.to_lowercase().map(char::len_utf8).sum();
        if match_byte < folded + ch_folded_len {
            return Some(orig_byte);
        }
        folded += ch_folded_len;
    }
    Some(hay.len())
}

/// A search hit.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hit {
    pub line: u32,
    pub stage: u32,
    pub block: u32,
    pub col: usize,
    pub excerpt: String,
}

/// Count every line containing `q` and keep the page `[offset, offset + limit)`.
pub fn search(
    path: &Path,
    o: &Outline,
    q: &str,
    case: bool,
    offset: usize,
    limit: usize,
) -> std::io::Result<(usize, Vec<Hit>)> {
    let needle = if case {
        q.to_string()
    } else {
        q.to_lowercase()
    };
    let mut cur = Cursor::new(o);
    let (mut count, mut hits, mut scratch) = (0usize, Vec::new(), String::new());
    each(path, o, 0, o.lines, |n, raw| {
        let text = String::from_utf8_lossy(raw);
        let (_, body) = split_ts(&text);
        if let Some(col) = find(body, &needle, case, &mut scratch) {
            if count >= offset && hits.len() < limit {
                let leaf = cur.at(n);
                hits.push(Hit {
                    line: n,
                    stage: leaf.map_or(0, |b| b.stage),
                    block: leaf.map_or(0, |b| b.parent.unwrap_or(b.id)),
                    col,
                    excerpt: excerpt(body, col),
                });
            }
            count += 1;
        }
        true
    })?;
    Ok((count, hits))
}

/// At most 160 characters of `s` around byte `col`.
pub fn excerpt(s: &str, col: usize) -> String {
    let a = s.floor_char_boundary(col.saturating_sub(60).min(s.len()));
    s[a..].chars().take(160).collect()
}

/// The conditions of a filter; every given one must hold.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub errors: bool,
    pub warnings: bool,
    pub stage: Option<u32>,
    pub kind: Option<Kind>,
    pub contains: Option<String>,
    pub case: bool,
}

impl Filter {
    pub fn is_empty(&self) -> bool {
        !self.errors
            && !self.warnings
            && self.stage.is_none()
            && self.kind.is_none()
            && self.contains.is_none()
    }
}

/// A filter hit.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FilterHit {
    pub line: u32,
    pub stage: u32,
    pub block: u32,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ts: Option<i64>,
}

/// Run `f` over every line matching `flt` (raw bytes, with its position).
pub fn scan_filter(
    path: &Path,
    o: &Outline,
    flt: &Filter,
    mut f: impl FnMut(u32, &[u8], u32, u32) -> bool,
) -> std::io::Result<()> {
    let range = match flt.stage {
        Some(s) => o.stages.get(s as usize).map_or([0, 0], |s| s.lines),
        None => [0, o.lines],
    };
    let needle = flt.contains.as_ref().map(|c| {
        if flt.case {
            c.clone()
        } else {
            c.to_lowercase()
        }
    });
    let mut cur = Cursor::new(o);
    let mut scratch = String::new();
    each(path, o, range[0], range[1], |n, raw| {
        let leaf = cur.at(n);
        let (stage, block) = leaf.map_or((0, 0), |b| (b.stage, b.parent.unwrap_or(b.id)));
        if let Some(k) = flt.kind {
            if o.blocks.get(block as usize).map(|b| b.kind) != Some(k) {
                return true;
            }
        }
        let text = String::from_utf8_lossy(raw);
        let (_, body) = split_ts(&text);
        if flt.errors || flt.warnings {
            let l = level(body);
            let ok = (flt.errors && l == Level::Error) || (flt.warnings && l == Level::Warning);
            if !ok {
                return true;
            }
        }
        if let Some(nd) = &needle {
            if find(body, nd, flt.case, &mut scratch).is_none() {
                return true;
            }
        }
        f(n, raw, stage, block)
    })
}

/// Count the matching lines and keep the page `[offset, offset + limit)`.
pub fn filter(
    path: &Path,
    o: &Outline,
    flt: &Filter,
    offset: usize,
    limit: usize,
) -> std::io::Result<(usize, Vec<FilterHit>)> {
    let (mut total, mut hits) = (0usize, Vec::new());
    scan_filter(path, o, flt, |n, raw, stage, block| {
        if total >= offset && hits.len() < limit {
            let l = view(raw);
            hits.push(FilterHit {
                line: n,
                stage,
                block,
                text: l.text,
                ts: l.ts,
            });
        }
        total += 1;
        true
    })?;
    Ok((total, hits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_insensitive_unicode_find_maps_byte_offset_back_to_original_hay() {
        let mut scratch = String::new();
        // 'İ' (U+0130) is 2 bytes in UTF-8, lowercases to "i\u{307}" (3 bytes).
        let hay = "İİxÜbar";
        let col = find(hay, "ü", false, &mut scratch).expect("must find Ü");
        assert!(
            hay.is_char_boundary(col),
            "col {col} must be a char boundary"
        );
        assert_eq!(&hay[col..], "Übar");

        // 'ẞ' (U+1E9E) is 3 bytes in UTF-8, lowercases to "ss" (2 bytes).
        let hay2 = "ẞaÖend";
        let col2 = find(hay2, "ö", false, &mut scratch).expect("must find Ö");
        assert!(hay2.is_char_boundary(col2));
        assert_eq!(&hay2[col2..], "Öend");
    }

    #[test]
    fn perf_guard_zero_copy_ascii_ci_find() {
        let mut scratch = String::new();
        let hay = "2026-01-01 [INFO] Building Module AuthService -> FAILED_CHECK at line 99";
        assert_eq!(find(hay, "failed_check", false, &mut scratch), Some(49));
        // Uppercase ASCII needles must also match case-insensitively without allocation.
        assert_eq!(find(hay, "AuthService", false, &mut scratch), Some(34));
        assert_eq!(find(hay, "BUILDING", false, &mut scratch), Some(18));
        assert_eq!(find(hay, "not_present", false, &mut scratch), None);
        assert!(
            scratch.is_empty() && scratch.capacity() == 0,
            "ASCII CI find must never allocate or touch scratch buffer"
        );
    }
}
