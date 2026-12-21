//! Targeted Vault search precision:
//! - OT-31.07: Filter search by document verification status (`verified:human`,
//!   `verified:machine`, `verified:unverified`, `verified:stale`, `verified:changed`,
//!   `verified:any`).
//! - OT-31.08: Search Markdown headings separately from fenced/indented code
//!   blocks (`in:headings`, `in:code`, `in:prose`, or `POST .../search/scoped`).

use std::sync::Arc;

use chrono::{DateTime, Utc};
use otto_core::Result;

use crate::engine::VaultEngine;
use crate::parse::{parse_okf_verifications, split_frontmatter};
use crate::types::{ScopedSearchHit, ScopedSearchReq, SearchScope, VerificationStatus};

/// Classify a note's OKF verification status from its frontmatter JSON.
pub fn classify_verification(fm: &serde_json::Value, now: DateTime<Utc>) -> VerificationStatus {
    let stale_after = fm
        .get("stale_after")
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
        .map(|dt| dt.with_timezone(&Utc));
    if stale_after.is_some_and(|deadline| now >= deadline) {
        return VerificationStatus::Stale;
    }

    let verifications = parse_okf_verifications(fm);
    if verifications.is_empty() {
        return VerificationStatus::Unverified;
    }

    let latest_verified = verifications
        .iter()
        .filter_map(|v| DateTime::parse_from_rfc3339(v.at.trim()).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .max();

    let generated_at = fm
        .get("generated")
        .and_then(|g| g.get("at"))
        .or_else(|| fm.get("timestamp"))
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
        .map(|dt| dt.with_timezone(&Utc));

    if let (Some(gen_at), Some(ver_at)) = (generated_at, latest_verified) {
        if gen_at > ver_at {
            return VerificationStatus::ChangedSinceVerified;
        }
    }

    if verifications
        .iter()
        .any(|v| v.by.starts_with("human:") && v.by.len() > "human:".len())
    {
        VerificationStatus::HumanVerified
    } else {
        VerificationStatus::MachineVerified
    }
}

/// Match a note's [`VerificationStatus`] against a user filter value
/// (`human`, `machine`, `unverified`, `stale`, `changed`, `verified`/`any`).
pub fn matches_verification_filter(status: VerificationStatus, filter: &str) -> bool {
    match filter.trim().to_ascii_lowercase().as_str() {
        "" | "all" => true,
        "human" | "human_verified" => status == VerificationStatus::HumanVerified,
        "machine" | "machine_verified" | "auto" => status == VerificationStatus::MachineVerified,
        "verified" | "any" | "true" => matches!(
            status,
            VerificationStatus::HumanVerified | VerificationStatus::MachineVerified
        ),
        "changed" | "changed_since_verified" | "outdated" => {
            status == VerificationStatus::ChangedSinceVerified
        }
        "stale" => status == VerificationStatus::Stale,
        "unverified" | "none" | "false" => status == VerificationStatus::Unverified,
        _ => false,
    }
}

/// Parse a `SearchScope` string (`headings`, `code`, `prose`, `all`).
pub fn parse_search_scope(raw: &str) -> Option<SearchScope> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "all" | "any" => Some(SearchScope::All),
        "heading" | "headings" | "title" | "outline" => Some(SearchScope::Headings),
        "code" | "codeblock" | "codeblocks" | "fence" => Some(SearchScope::Code),
        "prose" | "text" | "body" => Some(SearchScope::Prose),
        _ => None,
    }
}

/// One typed segment extracted from a Markdown note body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownSegment {
    pub scope: SearchScope,
    pub line: u32,
    pub heading: Option<String>,
    pub code_lang: Option<String>,
    pub text: String,
}

/// Partition Markdown into non-overlapping `Headings`, `Code`, and `Prose`
/// segments so `in:headings` never matches `# comment` inside fenced code
/// blocks and `in:code` never matches prose or headings (OT-31.08).
pub fn extract_markdown_segments(raw: &str) -> Vec<MarkdownSegment> {
    let (fm, body) = split_frontmatter(raw);
    let fm_lines = fm.map(|y| y.lines().count() as u32 + 2).unwrap_or(0);
    let mut segments = Vec::new();
    let mut current_heading: Option<String> = None;
    let mut in_fence = false;
    let mut fence_char = '`';
    let mut fence_len = 0usize;
    let mut fence_lang: Option<String> = None;
    let mut code_start_line = 0u32;
    let mut code_buf: Vec<String> = Vec::new();

    for (idx, line) in body.lines().enumerate() {
        let line_no = fm_lines + idx as u32 + 1;
        let trimmed = line.trim_start();
        if !in_fence {
            if let Some((ch, flen, info)) = parse_fence_open(trimmed) {
                in_fence = true;
                fence_char = ch;
                fence_len = flen;
                fence_lang = if info.is_empty() {
                    None
                } else {
                    Some(info.to_string())
                };
                code_start_line = line_no;
                code_buf.clear();
                continue;
            }
            if let Some(h) = parse_atx_heading(trimmed) {
                current_heading = Some(h.to_string());
                segments.push(MarkdownSegment {
                    scope: SearchScope::Headings,
                    line: line_no,
                    heading: current_heading.clone(),
                    code_lang: None,
                    text: h.to_string(),
                });
                continue;
            }
            if !trimmed.is_empty() {
                segments.push(MarkdownSegment {
                    scope: SearchScope::Prose,
                    line: line_no,
                    heading: current_heading.clone(),
                    code_lang: None,
                    text: line.to_string(),
                });
            }
        } else if is_fence_close(trimmed, fence_char, fence_len) {
            segments.push(MarkdownSegment {
                scope: SearchScope::Code,
                line: code_start_line,
                heading: current_heading.clone(),
                code_lang: fence_lang.take(),
                text: code_buf.join("\n"),
            });
            code_buf.clear();
            in_fence = false;
        } else {
            code_buf.push(line.to_string());
        }
    }
    if in_fence && !code_buf.is_empty() {
        segments.push(MarkdownSegment {
            scope: SearchScope::Code,
            line: code_start_line,
            heading: current_heading,
            code_lang: fence_lang,
            text: code_buf.join("\n"),
        });
    }
    segments
}

fn parse_fence_open(trimmed: &str) -> Option<(char, usize, &str)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    let rest = trimmed[count..].trim();
    // Backtick fence info string cannot contain backticks (CommonMark §4.5).
    if first == '`' && rest.contains('`') {
        return None;
    }
    let lang = rest.split_whitespace().next().unwrap_or("");
    Some((first, count, lang))
}

fn is_fence_close(trimmed: &str, ch: char, min_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn parse_atx_heading(trimmed: &str) -> Option<&str> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Highlight all case-insensitive occurrences of `needle` with `‹…›` markers.
pub fn highlight_snippet(text: &str, needle: &str) -> String {
    let needle_trimmed = needle.trim();
    if needle_trimmed.is_empty() {
        return text.chars().take(180).collect();
    }
    let lower_text = text.to_lowercase();
    let lower_needle = needle_trimmed.to_lowercase();
    if let Some(pos) = lower_text.find(&lower_needle) {
        let start = lower_text[..pos]
            .char_indices()
            .rev()
            .nth(48)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let end_match = (pos + lower_needle.len()).min(text.len());
        let end = text[end_match..]
            .char_indices()
            .nth(80)
            .map(|(i, _)| end_match + i)
            .unwrap_or(text.len());
        // Guard against byte-boundary mismatches on non-ASCII case folding.
        if text.is_char_boundary(start)
            && text.is_char_boundary(pos)
            && text.is_char_boundary(end_match)
            && text.is_char_boundary(end)
        {
            return format!(
                "{}‹{}›{}",
                &text[start..pos],
                &text[pos..end_match],
                &text[end_match..end]
            )
            .replace('\n', " ");
        }
    }
    text.replace('\n', " ").chars().take(180).collect()
}

/// Pure scoped search over a single note's raw markdown (OT-31.08).
pub fn search_note_segments(
    path: &str,
    title: &str,
    raw: &str,
    query: &str,
    scope: SearchScope,
    verification: VerificationStatus,
) -> Vec<ScopedSearchHit> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| t.trim_matches('"').to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let segments = extract_markdown_segments(raw);
    let mut hits = Vec::new();
    for seg in segments {
        if scope != SearchScope::All && seg.scope != scope {
            continue;
        }
        let hay = seg.text.to_lowercase();
        if !terms.is_empty() && !terms.iter().all(|t| hay.contains(t)) {
            continue;
        }
        let first_term = terms.first().map(String::as_str).unwrap_or("");
        hits.push(ScopedSearchHit {
            path: path.to_string(),
            title: title.to_string(),
            scope: seg.scope,
            line: seg.line,
            heading: seg.heading,
            code_lang: seg.code_lang,
            snippet: highlight_snippet(&seg.text, first_term),
            verification,
        });
    }
    hits
}

impl VaultEngine {
    /// Scoped search over headings, code blocks, or prose combined with
    /// OKF verification-status filtering (OT-31.07 + OT-31.08).
    pub async fn search_scoped(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &ScopedSearchReq,
    ) -> Result<Vec<ScopedSearchHit>> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let rows = self.store().all_note_frontmatters(id).await?;
        let root = v.root_path.clone();
        let query = req.query.clone();
        let scope = req.scope;
        let verification_filter = req.verification.clone();
        let path_prefix = req
            .path_prefix
            .as_deref()
            .map(|p| p.trim_start_matches('/').to_string())
            .filter(|p| !p.is_empty());
        let limit = if req.limit == 0 || req.limit > 200 {
            50
        } else {
            req.limit
        };

        tokio::task::spawn_blocking(move || {
            let now = Utc::now();
            let mut out = Vec::new();
            for (path, title, fm_json, reserved) in rows {
                if reserved {
                    continue;
                }
                if let Some(ref prefix) = path_prefix {
                    if !path.starts_with(prefix) {
                        continue;
                    }
                }
                let fm: serde_json::Value =
                    serde_json::from_str(&fm_json).unwrap_or(serde_json::Value::Null);
                let vstatus = classify_verification(&fm, now);
                if let Some(ref vf) = verification_filter {
                    if !matches_verification_filter(vstatus, vf) {
                        continue;
                    }
                }
                let abs = std::path::Path::new(&root).join(&path);
                let Ok(raw) = std::fs::read_to_string(&abs) else {
                    continue;
                };
                let mut note_hits =
                    search_note_segments(&path, &title, &raw, &query, scope, vstatus);
                out.append(&mut note_hits);
                if out.len() >= limit {
                    out.truncate(limit);
                    break;
                }
            }
            out
        })
        .await
        .map_err(|e| otto_core::Error::Internal(format!("scoped search task: {e}")))
    }
}
