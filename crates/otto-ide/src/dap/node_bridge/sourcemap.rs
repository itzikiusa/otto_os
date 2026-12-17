//! Source maps (v3) for the built-in Node bridge: a transformed script (Vitest's Vite
//! transform, `tsx`, a `tsc` build) binds a TypeScript breakpoint at the generated
//! position its map names, and a paused frame shows the original file and line.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

/// A map larger than this is skipped (the script keeps generated positions).
const MAX_MAP_BYTES: usize = 16 * 1024 * 1024;

/// One mapping: generated (line, column) → original (source, line, column), all 0-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Seg {
    pub gen_line: u32,
    pub gen_col: u32,
    pub src: u32,
    pub src_line: u32,
    pub src_col: u32,
}

/// A parsed map of one script: its sources as local paths, segments in generated
/// order (`segs`), and a reverse index (`rev`) sorted by `(src, src_line, gen_line, gen_col)`
/// for `O(log N)` breakpoint resolution.
#[derive(Debug, Default)]
pub(crate) struct ScriptMap {
    pub sources: Vec<String>,
    segs: Vec<Seg>,
    rev: Vec<u32>,
}

impl ScriptMap {
    /// The generated position of the first code at or after `line` (0-based) of `source`,
    /// as `(gen_line, gen_col, src_line)`.
    pub fn generated_for(&self, source: &str, line: u32) -> Option<(u32, u32, u32)> {
        let src = self.sources.iter().position(|s| s == source)? as u32;
        let idx = self.rev.partition_point(|&i| {
            let s = &self.segs[i as usize];
            (s.src, s.src_line) < (src, line)
        });
        let s = self.segs.get(*self.rev.get(idx)? as usize)?;
        if s.src != src {
            return None;
        }
        Some((s.gen_line, s.gen_col, s.src_line))
    }

    /// The original `(source path, line, column)` (0-based) of a generated position: the
    /// last segment at or before it.
    pub fn original_for(&self, gen_line: u32, gen_col: u32) -> Option<(&str, u32, u32)> {
        let idx = self
            .segs
            .partition_point(|s| (s.gen_line, s.gen_col) <= (gen_line, gen_col));
        let s = self.segs.get(idx.checked_sub(1)?)?;
        Some((self.sources.get(s.src as usize)?, s.src_line, s.src_col))
    }
}

/// Parse a source map's JSON. `base_dir` is the folder relative sources resolve against
/// (the map file's, or the script's for an inline map). `None` for an indexed map
/// (`sections`) or one that is not v3.
pub(super) fn parse(json: &[u8], base_dir: &Path) -> Option<ScriptMap> {
    if json.len() > MAX_MAP_BYTES {
        return None;
    }
    let v: Value = serde_json::from_slice(json).ok()?;
    if v.get("version").and_then(Value::as_u64) != Some(3) || v.get("sections").is_some() {
        return None;
    }
    let root = v.get("sourceRoot").and_then(Value::as_str).unwrap_or("");
    let sources = v
        .get("sources")?
        .as_array()?
        .iter()
        .map(|s| resolve_source(s.as_str().unwrap_or(""), root, base_dir))
        .collect();
    let mut segs = decode_mappings(v.get("mappings")?.as_str()?)?;
    segs.sort_unstable_by_key(|s| (s.gen_line, s.gen_col));
    let mut rev: Vec<u32> = (0..segs.len() as u32).collect();
    rev.sort_unstable_by_key(|&i| {
        let s = &segs[i as usize];
        (s.src, s.src_line, s.gen_line, s.gen_col)
    });
    Some(ScriptMap { sources, segs, rev })
}

/// The JSON a `sourceMappingURL` names: an inline `data:` URL, or a file next to the
/// script (`script_path`). Remote maps are never fetched.
#[allow(clippy::disallowed_methods)] // a size check and one small read, on the bridge task
pub(super) fn load(source_map_url: &str, script_path: &Path) -> Option<(Vec<u8>, PathBuf)> {
    let script_dir = script_path.parent()?.to_path_buf();
    if let Some(rest) = source_map_url.strip_prefix("data:") {
        let (meta, data) = rest.split_once(',')?;
        let bytes = if meta.ends_with(";base64") {
            decode_base64(data)?
        } else {
            crate::target::sdk_paths::percent_decode(data).into_bytes()
        };
        return Some((bytes, script_dir));
    }
    if source_map_url.contains("://") && !source_map_url.starts_with("file://") {
        return None;
    }
    let path = if let Some(p) = source_map_url.strip_prefix("file://") {
        PathBuf::from(crate::target::sdk_paths::percent_decode(p))
    } else {
        normalize(&script_dir.join(crate::target::sdk_paths::percent_decode(source_map_url)))
    };
    if std::fs::metadata(&path).ok()?.len() as usize > MAX_MAP_BYTES {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    Some((bytes, path.parent()?.to_path_buf()))
}

fn resolve_source(source: &str, root: &str, base_dir: &Path) -> String {
    let joined = if root.is_empty() {
        source.to_string()
    } else {
        format!("{}/{source}", root.trim_end_matches('/'))
    };
    let path = if let Some(p) = joined.strip_prefix("file://") {
        PathBuf::from(crate::target::sdk_paths::percent_decode(p))
    } else if joined.starts_with('/') {
        PathBuf::from(&joined)
    } else {
        base_dir.join(&joined)
    };
    let path = normalize(&path);
    std::fs::canonicalize(&path)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// `a/./b/../c` → `a/c`, without touching the file system.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn b64(c: u8) -> Option<u32> {
    Some(match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' | b'-' => 62,
        b'/' | b'_' => 63,
        _ => return None,
    } as u32)
}

fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        acc = (acc << 6) | b64(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Decode the Base64 VLQ `mappings` string with zero per-segment heap allocations.
fn decode_mappings(mappings: &str) -> Option<Vec<Seg>> {
    let mut segs = Vec::with_capacity(mappings.len() / 5);
    let (mut src, mut src_line, mut src_col, mut name) = (0i64, 0i64, 0i64, 0i64);
    for (gen_line, line) in mappings.split(';').enumerate() {
        let gen_line = u32::try_from(gen_line).ok()?;
        let mut gen_col = 0i64;
        for seg in line.split(',').filter(|s| !s.is_empty()) {
            let (f, len) = decode_vlq_stack(seg)?;
            if len == 0 {
                return None;
            }
            gen_col = gen_col.checked_add(f[0])?;
            if len >= 4 {
                src = src.checked_add(f[1])?;
                src_line = src_line.checked_add(f[2])?;
                src_col = src_col.checked_add(f[3])?;
                if len >= 5 {
                    name = name.checked_add(f[4])?;
                }
                if let (Ok(gc), Ok(s), Ok(sl), Ok(sc)) = (
                    u32::try_from(gen_col),
                    u32::try_from(src),
                    u32::try_from(src_line),
                    u32::try_from(src_col),
                ) {
                    segs.push(Seg {
                        gen_line,
                        gen_col: gc,
                        src: s,
                        src_line: sl,
                        src_col: sc,
                    });
                }
            }
        }
    }
    let _ = name;
    Some(segs)
}

#[inline]
fn decode_vlq_stack(seg: &str) -> Option<([i64; 5], usize)> {
    let mut out = [0i64; 5];
    let mut len = 0usize;
    let (mut value, mut shift) = (0u64, 0u32);
    let mut in_progress = false;
    for c in seg.bytes() {
        let digit = u64::from(b64(c)?);
        let chunk = digit & 31;
        let shifted = chunk.checked_shl(shift)?;
        if (shifted >> shift) != chunk {
            return None;
        }
        value = value.checked_add(shifted)?;
        if digit & 32 != 0 {
            in_progress = true;
            shift += 5;
            if shift >= 64 {
                return None;
            }
        } else {
            in_progress = false;
            let mag = i64::try_from(value >> 1).ok()?;
            let decoded = if value & 1 == 1 {
                mag.checked_neg()?
            } else {
                mag
            };
            if len < 5 {
                out[len] = decoded;
                len += 1;
            }
            (value, shift) = (0, 0);
        }
    }
    if in_progress {
        return None;
    }
    Some((out, len))
}

#[cfg(test)]
fn decode_vlq(seg: &str) -> Option<Vec<i64>> {
    let (arr, len) = decode_vlq_stack(seg)?;
    Some(arr[..len].to_vec())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn vlq_and_base64_decode_known_values() {
        assert_eq!(decode_vlq("AAAA"), Some(vec![0, 0, 0, 0]));
        assert_eq!(decode_vlq("CAAC"), Some(vec![1, 0, 0, 1]));
        assert_eq!(decode_vlq("D"), Some(vec![-1]));
        assert_eq!(decode_vlq("gB"), Some(vec![16]));
        assert_eq!(decode_base64("eyJhIjoxfQ==").unwrap(), br#"{"a":1}"#);
    }

    #[test]
    fn decode_vlq_and_mappings_reject_overflow_and_truncated_sequences() {
        // 13-byte VLQ shifting past bit 63 (`Q` = 16 << 60) must return None instead of panicking.
        assert_eq!(decode_vlq("////////////Q"), None);
        // Truncated continuation bit at EOF must return None.
        assert_eq!(decode_vlq("g"), None);
        // Cumulative i64 addition overflow across segments (`-i64::MAX + -i64::MAX`) must return None cleanly.
        assert_eq!(decode_mappings("////////////P,////////////P"), None);
    }

    /// The map Vitest 5.1.2 (Vite's SSR transform) wrote for a test whose `interface`
    /// and `type` lines the transform removed (captured live from the worker).
    const VITEST_MAP: &str = r#"{"version":3,"mappings":"AAAA;;AASA,MAAM,OAAW,MAAoB;CACnC,OAAO,EAAE,OAAO,EAAE;AACpB;AAEA,+BAAK,sBAAsB;CACzB,MAAM,OAAa;EAAE,MAAM;EAAI,OAAO;CAAG;CACzC,MAAM,MAAc,IAAI,IAAI;CAC5B,iCAAO,GAAG,CAAC,CAAC,KAAK,EAAE;CACnB,QAAQ,IAAI,eAAe,GAAG;AAChC,CAAC","names":[],"sources":["calc.test.ts"]}"#;

    #[test]
    fn vitest_map_moves_a_typescript_line_to_its_generated_line_and_back() {
        let dir = tempfile::tempdir().unwrap();
        let map = parse(VITEST_MAP.as_bytes(), dir.path()).unwrap();
        let src = map.sources[0].clone();
        assert!(src.ends_with("/calc.test.ts"), "{src}");
        // TS line 16 (0-based 15) `const sum: number = add(pair);` is generated line 11
        // (0-based 10): the transform dropped the interface and split the object literal.
        let (gl, gc, sl) = map.generated_for(&src, 15).unwrap();
        assert_eq!((gl, gc, sl), (10, 1, 15));
        assert_eq!(map.original_for(gl, gc), Some((src.as_str(), 15, 2)));
        // A position inside the statement maps to the statement's line.
        assert_eq!(map.original_for(gl, gc + 3).map(|(_, l, _)| l), Some(15));
        // A blank TS line binds at the next line with code.
        let (_, _, sl) = map.generated_for(&src, 12).unwrap();
        assert_eq!(sl, 13);
        assert_eq!(map.generated_for("/elsewhere.ts", 15), None);
    }

    #[test]
    fn inline_data_url_and_sibling_map_file_load_relative_sources() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("dist/app.js");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        let inline = format!("data:application/json;base64,{}", b64_encode(VITEST_MAP));
        let (bytes, base) = load(&inline, &script).unwrap();
        assert_eq!(bytes, VITEST_MAP.as_bytes());
        assert_eq!(base, dir.path().join("dist"));
        std::fs::write(
            dir.path().join("dist/app.js.map"),
            r#"{"version":3,"sourceRoot":"../src","sources":["app.ts"],"mappings":"AAAA"}"#,
        )
        .unwrap();
        let (bytes, base) = load("app.js.map", &script).unwrap();
        let map = parse(&bytes, &base).unwrap();
        assert!(map.sources[0].ends_with("/src/app.ts"), "{:?}", map.sources);
        assert!(load("https://cdn.example/app.js.map", &script).is_none());
    }

    pub(in crate::dap::node_bridge) fn b64_encode(s: &str) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let b = s.as_bytes();
        let mut out = String::new();
        for ch in b.chunks(3) {
            let n = (u32::from(ch[0]) << 16)
                | (u32::from(*ch.get(1).unwrap_or(&0)) << 8)
                | u32::from(*ch.get(2).unwrap_or(&0));
            for i in 0..4 {
                if i <= ch.len() {
                    out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }
}
