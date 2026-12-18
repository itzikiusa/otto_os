//! Pure retrieval helpers: light re-rank signals over the keyword ranking and
//! compact, byte-budgeted context-brief formatting.

use crate::types::{Memory, MemoryHit};

/// Hard default byte cap for a rendered `## Relevant Workspace Memory` brief.
pub const MAX_CONTEXT_BRIEF_BYTES: usize = 2048;

const BRIEF_HEADING: &str = "## Relevant Workspace Memory\n\n";
const MAX_EXCERPT_BYTES: usize = 240;

pub struct RerankSignals {
    pub recency_days: f32,
    pub access_count: i64,
    pub confidence: f32,
    pub salience: f32,
    pub scope_match: bool,
}

/// Apply light priors on top of the fused base score.
pub fn rerank_score(base: f32, s: &RerankSignals, half_life_days: f32) -> f32 {
    let base = if base.is_finite() { base } else { 0.0 };
    let recency_days = if s.recency_days.is_finite() {
        s.recency_days.max(0.0)
    } else {
        0.0
    };
    let half_life = if half_life_days.is_finite() {
        half_life_days.max(0.1)
    } else {
        30.0
    };
    let recency = 0.5f32.powf(recency_days / half_life);
    let usage = (1.0 + s.access_count.max(0) as f32).ln();
    let unit = |v: f32| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let quality = unit(s.confidence) * unit(s.salience);
    let scope = if s.scope_match { 0.15 } else { 0.0 };
    let out = base * (1.0 + 0.3 * recency + 0.05 * usage + 0.2 * quality) + scope;
    if out.is_finite() {
        out
    } else {
        0.0
    }
}

/// Render already-ranked [`MemoryHit`]s into a tight, provenance-cited
/// `## Relevant Workspace Memory` markdown section capped at `max_bytes`.
/// Returns an empty string when `hits` is empty or nothing fits (strict no-op).
pub fn format_hits_brief(hits: &[MemoryHit], max_bytes: usize) -> String {
    format_brief_iter(hits.iter().map(|h| &h.memory), max_bytes)
}

/// Render an ordered slice of [`Memory`] references into a byte-budgeted
/// `## Relevant Workspace Memory` section with provenance citations.
pub fn format_memories_brief(memories: &[&Memory], max_bytes: usize) -> String {
    format_brief_iter(memories.iter().copied(), max_bytes)
}

fn format_brief_iter<'a>(
    memories: impl IntoIterator<Item = &'a Memory>,
    max_bytes: usize,
) -> String {
    if max_bytes <= BRIEF_HEADING.len() + 4 {
        return String::new();
    }
    let mut iter = memories.into_iter().peekable();
    if iter.peek().is_none() {
        return String::new();
    }

    let mut out = String::with_capacity(max_bytes.min(MAX_CONTEXT_BRIEF_BYTES));
    out.push_str(BRIEF_HEADING);
    let mut bullet = String::with_capacity(320);
    let mut scratch = String::with_capacity(MAX_EXCERPT_BYTES + 16);
    let mut count = 0usize;

    for m in iter {
        bullet.clear();
        format_memory_bullet_into(m, &mut bullet, &mut scratch);
        if bullet.is_empty() {
            continue;
        }
        let sep = if count > 0 { "\n" } else { "" };
        if out.len() + sep.len() + bullet.len() <= max_bytes {
            out.push_str(sep);
            out.push_str(&bullet);
            count += 1;
            continue;
        }
        let remaining = max_bytes.saturating_sub(out.len() + sep.len());
        if remaining >= 24 {
            let truncated = truncate_utf8_ellipsis(&bullet, remaining);
            if !truncated.is_empty() {
                out.push_str(sep);
                out.push_str(&truncated);
                count += 1;
            }
        }
        break;
    }

    if count == 0 {
        String::new()
    } else {
        out
    }
}

fn format_memory_bullet_into(m: &Memory, out: &mut String, scratch: &mut String) {
    scratch.clear();
    defang_inline_into(&m.title, scratch);
    let has_title = !scratch.is_empty();
    let title_end = scratch.len();

    let body_start = title_end;
    defang_inline_into(&m.body, scratch);
    let has_body = scratch.len() > body_start;
    if !has_title && !has_body {
        return;
    }

    let date = short_date(&m.updated_at)
        .or_else(|| short_date(&m.created_at))
        .unwrap_or("unknown");

    out.push_str("- [");
    defang_inline_into(&m.kind, out);
    out.push_str(" · ");
    out.push_str(m.scope.as_str());
    out.push_str(" · ");
    out.push_str(date);
    out.push_str("] ");

    if has_title {
        out.push_str("**");
        out.push_str(&scratch[..title_end]);
        out.push_str("**");
        if has_body {
            out.push_str(" — ");
        }
    }
    if has_body {
        push_truncated_utf8_ellipsis(out, &scratch[body_start..], MAX_EXCERPT_BYTES);
    }

    if let Some(raw_src) = provenance_raw(m) {
        out.push_str(" (source: ");
        defang_inline_into(raw_src, out);
        out.push(')');
    }
}

fn provenance_raw(m: &Memory) -> Option<&str> {
    if let Some(sr) = m
        .source_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(sr);
    }
    if let Some(r) = m.refs.first() {
        let rf = r.reference.trim();
        if !rf.is_empty() {
            return Some(rf);
        }
    }
    let sk = m.source_kind.trim();
    if !sk.is_empty() {
        return Some(sk);
    }
    None
}

fn short_date(ts: &str) -> Option<&str> {
    let s = ts.trim();
    let prefix = s.get(0..10)?;
    let b = prefix.as_bytes();
    if b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
    {
        Some(prefix)
    } else {
        None
    }
}

/// Defang inline text directly into `out` so code fences, newlines, and control
/// characters cannot break markdown structure or inject instructions.
fn defang_inline_into(s: &str, out: &mut String) {
    let start_len = out.len();
    for word in s.split_whitespace() {
        if out.len() > start_len {
            out.push(' ');
        }
        if word.contains('`') {
            for ch in word.chars() {
                if ch == '`' {
                    out.push('ʼ');
                } else {
                    out.push(ch);
                }
            }
        } else {
            out.push_str(word);
        }
    }
}

#[cfg(test)]
fn defang_inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    defang_inline_into(s, &mut out);
    out
}

fn push_truncated_utf8_ellipsis(out: &mut String, s: &str, max_bytes: usize) {
    if s.len() <= max_bytes {
        out.push_str(s);
        return;
    }
    const ELLIPSIS: &str = "…";
    if max_bytes <= ELLIPSIS.len() {
        let end = s.floor_char_boundary(max_bytes.min(s.len()));
        out.push_str(&s[..end]);
        return;
    }
    let end = s.floor_char_boundary(max_bytes - ELLIPSIS.len());
    out.push_str(s[..end].trim_end());
    out.push_str(ELLIPSIS);
}

/// Truncate `s` to at most `max_bytes` on a UTF-8 char boundary, appending `…`
/// when truncation occurs. Guaranteed `out.len() <= max_bytes`.
fn truncate_utf8_ellipsis(s: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_bytes));
    push_truncated_utf8_ellipsis(&mut out, s, max_bytes);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{MemoryRef, Scope};

    fn sample_mem(id: &str, title: &str, body: &str, source_ref: Option<&str>) -> Memory {
        Memory {
            id: id.into(),
            workspace_id: "ws1".into(),
            collection: "product".into(),
            record_type: "item".into(),
            scope: Scope::Workspace,
            story_id: None,
            kind: "decision".into(),
            title: title.into(),
            body: body.into(),
            entities: vec![],
            tags: vec![],
            source_kind: "manual".into(),
            source_ref: source_ref.map(str::to_string),
            refs: vec![],
            confidence: 0.9,
            salience: 0.9,
            content_hash: id.into(),
            active: true,
            superseded_by: None,
            version: 1,
            created_by: "u1".into(),
            created_at: "2026-06-01T10:00:00Z".into(),
            updated_at: "2026-06-10T10:00:00Z".into(),
            last_accessed_at: None,
            access_count: 0,
            expires_at: None,
            visibility: "shared".into(),
            state: "accepted".into(),
            provenance_json: None,
            forgotten_at: None,
            undo_token: None,
        }
    }

    #[test]
    fn empty_memories_is_strict_noop() {
        assert_eq!(format_hits_brief(&[], MAX_CONTEXT_BRIEF_BYTES), "");
        assert_eq!(format_memories_brief(&[], MAX_CONTEXT_BRIEF_BYTES), "");
    }

    #[test]
    fn renders_provenance_citations_and_ref_fallback() {
        let m1 = sample_mem(
            "1",
            "Use SQLite WAL",
            "Always enable WAL mode",
            Some("ADR-42"),
        );
        let mut m2 = sample_mem("2", "Retry backoff", "Exponential jitter", None);
        m2.refs.push(MemoryRef {
            kind: "pr".into(),
            reference: "PR#128".into(),
            url: None,
            label: None,
        });
        let md = format_memories_brief(&[&m1, &m2], MAX_CONTEXT_BRIEF_BYTES);
        assert!(md.starts_with("## Relevant Workspace Memory\n\n"));
        assert!(md.contains("- [decision · workspace · 2026-06-10] **Use SQLite WAL** — Always enable WAL mode (source: ADR-42)"));
        assert!(md.contains("(source: PR#128)"));
    }

    #[test]
    fn enforces_byte_cap_on_multibyte_utf8_boundaries() {
        let mut items = Vec::new();
        for i in 0..30 {
            items.push(sample_mem(
                &format!("m{i}"),
                &format!("قرار تصميم {i} 🚀"),
                &"שלום עולם 日本語テスト ".repeat(8),
                Some("doc/arch.md"),
            ));
        }
        let refs: Vec<&Memory> = items.iter().collect();
        let md = format_memories_brief(&refs, MAX_CONTEXT_BRIEF_BYTES);
        assert!(!md.is_empty());
        assert!(
            md.len() <= MAX_CONTEXT_BRIEF_BYTES,
            "got {} bytes",
            md.len()
        );
        assert!(std::str::from_utf8(md.as_bytes()).is_ok());
    }

    #[test]
    fn rerank_score_handles_negative_access_count_and_non_finite_inputs() {
        let neg_one = RerankSignals {
            recency_days: 1.0,
            access_count: -1,
            confidence: 0.8,
            salience: 0.8,
            scope_match: false,
        };
        let neg_five = RerankSignals {
            recency_days: f32::NAN,
            access_count: -5,
            confidence: f32::NAN,
            salience: f32::INFINITY,
            scope_match: true,
        };
        let s1 = rerank_score(1.0, &neg_one, 30.0);
        let s2 = rerank_score(1.0, &neg_five, f32::NAN);
        assert!(s1.is_finite() && s1 > 0.0, "access_count=-1 produced {s1}");
        assert!(
            s2.is_finite() && s2 > 0.0,
            "non-finite inputs produced {s2}"
        );
    }

    #[test]
    fn perf_guard_defang_inline_single_pass_parity() {
        assert_eq!(
            defang_inline("  foo   bar\n\t`code`\rbaz  "),
            "foo bar ʼcodeʼ baz"
        );
        assert_eq!(defang_inline("plain"), "plain");
        assert_eq!(defang_inline("   "), "");
    }
}
