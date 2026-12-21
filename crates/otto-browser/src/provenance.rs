//! Immutable source provenance for Browser pages, DOM annotations, and
//! Browser-to-agent handoff packets (OT-23.01).
//!
//! Every reader excerpt, saved mark, and agent handoff carries the exact source
//! `url`, `title`, retrieval timestamp (`fetched_at`), SHA-256 digest of the
//! captured page content (`content_sha256`), and anchor (`selector` and/or
//! `quote_anchor`). When a source page later changes, callers can compare the
//! saved dated excerpt against the updated page and inspect a concrete diff
//! alongside both retrieval timestamps and hashes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::live::types::safe_segment;

/// Default number of surrounding characters captured before/after a quoted
/// excerpt for re-anchoring and drift inspection.
pub const DEFAULT_QUOTE_CONTEXT_CHARS: usize = 64;

/// Maximum provenance records retained per workspace in the sidecar store.
const MAX_RECORDS_PER_WORKSPACE: usize = 2_000;

/// Compute the lowercase hex SHA-256 digest of UTF-8 text.
pub fn sha256_hex(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    hex::encode(hasher.finalize())
}

/// Text-quote anchor (W3C Web Annotation TextQuoteSelector shape) tying an
/// excerpt to its exact wording and surrounding context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteAnchor {
    pub exact: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub suffix: String,
}

impl QuoteAnchor {
    /// Locate `quote` inside `page_text` and capture up to `context_chars`
    /// characters before and after it. When `quote` is not found verbatim in
    /// `page_text`, returns an anchor with `exact` only.
    pub fn from_page_text(page_text: &str, quote: &str, context_chars: usize) -> Self {
        let exact = quote.trim().to_string();
        if exact.is_empty() {
            return Self {
                exact,
                prefix: String::new(),
                suffix: String::new(),
            };
        }
        let Some(start) = page_text.find(&exact) else {
            return Self {
                exact,
                prefix: String::new(),
                suffix: String::new(),
            };
        };
        let end = start + exact.len();
        let before = &page_text[..start];
        let after = &page_text[end..];
        let prefix = tail_chars(before, context_chars);
        let suffix = head_chars(after, context_chars);
        Self {
            exact,
            prefix,
            suffix,
        }
    }
}

fn tail_chars(s: &str, count: usize) -> String {
    if count == 0 {
        return String::new();
    }
    let total = s.chars().count();
    let skip = total.saturating_sub(count);
    s.chars().skip(skip).collect()
}

fn head_chars(s: &str, count: usize) -> String {
    s.chars().take(count).collect()
}

/// Immutable provenance metadata attached to a fetched page, DOM annotation,
/// or Browser-to-agent handoff packet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceProvenance {
    pub url: String,
    pub title: String,
    /// RFC-3339 UTC timestamp when the source content was fetched/captured.
    pub fetched_at: String,
    /// Lowercase hex SHA-256 of the source page content at `fetched_at`.
    pub content_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_anchor: Option<QuoteAnchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt_sha256: Option<String>,
}

impl SourceProvenance {
    /// Build page-level provenance from a fetched page's extracted text/markdown.
    pub fn for_page(
        url: impl Into<String>,
        title: impl Into<String>,
        fetched_at: impl Into<String>,
        content: &str,
    ) -> Self {
        Self {
            url: url.into(),
            title: title.into(),
            fetched_at: fetched_at.into(),
            content_sha256: sha256_hex(content),
            selector: None,
            quote_anchor: None,
            excerpt_sha256: None,
        }
    }

    /// Build excerpt/annotation provenance anchored to a fetched page.
    pub fn for_excerpt(
        url: impl Into<String>,
        title: impl Into<String>,
        fetched_at: impl Into<String>,
        page_content_sha256: impl Into<String>,
        selector: Option<String>,
        exact_text: &str,
        page_text: Option<&str>,
    ) -> Self {
        let trimmed = exact_text.trim();
        let quote_anchor = if trimmed.is_empty() {
            None
        } else if let Some(body) = page_text {
            Some(QuoteAnchor::from_page_text(
                body,
                trimmed,
                DEFAULT_QUOTE_CONTEXT_CHARS,
            ))
        } else {
            Some(QuoteAnchor {
                exact: trimmed.to_string(),
                prefix: String::new(),
                suffix: String::new(),
            })
        };
        let excerpt_sha256 = (!trimmed.is_empty()).then(|| sha256_hex(trimmed));
        Self {
            url: url.into(),
            title: title.into(),
            fetched_at: fetched_at.into(),
            content_sha256: page_content_sha256.into(),
            selector: selector.filter(|s| !s.trim().is_empty()),
            quote_anchor,
            excerpt_sha256,
        }
    }

    /// Short 12-character digest prefix for compact attribution headers.
    pub fn short_hash(&self) -> &str {
        let end = self.content_sha256.len().min(12);
        &self.content_sha256[..end]
    }

    /// Trusted, single-line attribution summary suitable for agent handoffs
    /// and exported notes (never includes untrusted raw excerpt bodies).
    pub fn attribution_header(&self) -> String {
        let mut out = format!(
            "fetched_at={} | content_sha256={}",
            self.fetched_at, self.content_sha256
        );
        if let Some(ex) = &self.excerpt_sha256 {
            out.push_str(" | excerpt_sha256=");
            out.push_str(ex);
        }
        out
    }
}

/// Result of verifying a saved quoted excerpt against a newer page capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftStatus {
    /// Page digest matches and the exact quote is still present verbatim.
    Verified,
    /// The page changed elsewhere, but the quoted excerpt is still verbatim.
    PageChangedQuoteIntact,
    /// The quoted excerpt changed or no longer appears verbatim on the page.
    ExcerptChanged,
}

/// Dated comparison between a saved excerpt's provenance and a current page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceComparison {
    pub status: DriftStatus,
    pub url: String,
    pub title: String,
    pub selector: Option<String>,
    pub saved_fetched_at: String,
    pub current_fetched_at: String,
    pub saved_content_sha256: String,
    pub current_content_sha256: String,
    pub saved_excerpt: String,
    pub current_excerpt: Option<String>,
    /// Line-level diff lines (`- ` saved, `+ ` current, `  ` unchanged) when
    /// `status == DriftStatus::ExcerptChanged`.
    pub diff_lines: Vec<String>,
}

/// Compare a saved excerpt (`saved`) against `current_page_text` (and an
/// optional selector-resolved `current_selector_text`) captured at
/// `current_fetched_at`.
pub fn compare_excerpt_against_page(
    saved: &SourceProvenance,
    current_page_text: &str,
    current_fetched_at: impl Into<String>,
    current_selector_text: Option<&str>,
) -> ProvenanceComparison {
    let current_fetched_at = current_fetched_at.into();
    let current_sha = sha256_hex(current_page_text);
    let saved_excerpt = saved
        .quote_anchor
        .as_ref()
        .map(|q| q.exact.clone())
        .unwrap_or_default();

    let hash_matches = current_sha == saved.content_sha256;
    let exact_found = !saved_excerpt.is_empty() && current_page_text.contains(&saved_excerpt);

    if hash_matches && (saved_excerpt.is_empty() || exact_found) {
        return ProvenanceComparison {
            status: DriftStatus::Verified,
            url: saved.url.clone(),
            title: saved.title.clone(),
            selector: saved.selector.clone(),
            saved_fetched_at: saved.fetched_at.clone(),
            current_fetched_at,
            saved_content_sha256: saved.content_sha256.clone(),
            current_content_sha256: current_sha,
            saved_excerpt: saved_excerpt.clone(),
            current_excerpt: (!saved_excerpt.is_empty()).then_some(saved_excerpt),
            diff_lines: Vec::new(),
        };
    }

    if exact_found {
        return ProvenanceComparison {
            status: DriftStatus::PageChangedQuoteIntact,
            url: saved.url.clone(),
            title: saved.title.clone(),
            selector: saved.selector.clone(),
            saved_fetched_at: saved.fetched_at.clone(),
            current_fetched_at,
            saved_content_sha256: saved.content_sha256.clone(),
            current_content_sha256: current_sha,
            saved_excerpt: saved_excerpt.clone(),
            current_excerpt: Some(saved_excerpt),
            diff_lines: Vec::new(),
        };
    }

    // Quote no longer matches verbatim: locate the replacement text either from
    // the re-queried selector or by bracketing with the saved prefix/suffix.
    let current_excerpt = current_selector_text
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            saved
                .quote_anchor
                .as_ref()
                .and_then(|anchor| locate_anchored_replacement(current_page_text, anchor))
        });

    let diff_lines = line_diff(&saved_excerpt, current_excerpt.as_deref().unwrap_or(""));

    ProvenanceComparison {
        status: DriftStatus::ExcerptChanged,
        url: saved.url.clone(),
        title: saved.title.clone(),
        selector: saved.selector.clone(),
        saved_fetched_at: saved.fetched_at.clone(),
        current_fetched_at,
        saved_content_sha256: saved.content_sha256.clone(),
        current_content_sha256: current_sha,
        saved_excerpt,
        current_excerpt,
        diff_lines,
    }
}

/// Best-effort extraction of the replacement text between a saved quote's
/// surrounding `prefix` and `suffix` when the quoted paragraph was edited.
fn locate_anchored_replacement(page_text: &str, anchor: &QuoteAnchor) -> Option<String> {
    let prefix = anchor.prefix.trim();
    let suffix = anchor.suffix.trim();
    let start = if !prefix.is_empty() {
        let probe = tail_chars(prefix, 24);
        page_text.find(&probe).map(|idx| idx + probe.len())
    } else {
        None
    };
    let end = if !suffix.is_empty() {
        let probe = head_chars(suffix, 24);
        let search_from = start.unwrap_or(0);
        page_text[search_from..]
            .find(&probe)
            .map(|rel| search_from + rel)
    } else {
        None
    };

    match (start, end) {
        (Some(s), Some(e)) if e >= s => {
            let slice = page_text[s..e].trim();
            (!slice.is_empty()).then(|| slice.to_string())
        }
        (Some(s), None) => {
            let rest = page_text[s..].trim_start();
            let para = rest.split("\n\n").next().unwrap_or(rest).trim();
            (!para.is_empty()).then(|| head_chars(para, 1_000))
        }
        (None, Some(e)) => {
            let before = page_text[..e].trim_end();
            let para = before.rsplit("\n\n").next().unwrap_or(before).trim();
            (!para.is_empty()).then(|| tail_chars(para, 1_000))
        }
        _ => None,
    }
}

/// Produce deterministic, readable line-level diff markers (`- `, `+ `, `  `).
fn line_diff(saved: &str, current: &str) -> Vec<String> {
    let old_lines: Vec<&str> = saved.lines().collect();
    let new_lines: Vec<&str> = current.lines().collect();
    let mut out = Vec::new();
    let max_len = old_lines.len().max(new_lines.len());
    for i in 0..max_len {
        match (old_lines.get(i), new_lines.get(i)) {
            (Some(a), Some(b)) if a == b => out.push(format!("  {a}")),
            (Some(a), Some(b)) => {
                out.push(format!("- {a}"));
                out.push(format!("+ {b}"));
            }
            (Some(a), None) => out.push(format!("- {a}")),
            (None, Some(b)) => out.push(format!("+ {b}")),
            (None, None) => {}
        }
    }
    out
}

/// Structured Browser-to-agent handoff packet pairing immutable provenance with
/// the transferred excerpt and optional human note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffPacket {
    pub provenance: SourceProvenance,
    pub excerpt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl HandoffPacket {
    pub fn new(
        provenance: SourceProvenance,
        excerpt: impl Into<String>,
        note: Option<String>,
    ) -> Self {
        Self {
            provenance,
            excerpt: excerpt.into(),
            note: note.filter(|n| !n.trim().is_empty()),
        }
    }
}

/// Workspace-scoped store of immutable annotation provenance records, persisted
/// atomically per workspace under `<data_dir>/browser/provenance/<ws>.json`
/// when `data_dir` is provided.
///
/// Once recorded for `(workspace_id, annotation_id)`, a provenance record is
/// immutable — subsequent `insert_immutable` calls for the same key keep the
/// original dated snapshot intact.
#[derive(Debug, Default)]
pub struct ProvenanceStore {
    root: Option<PathBuf>,
    workspaces: Mutex<HashMap<String, HashMap<String, SourceProvenance>>>,
}

impl ProvenanceStore {
    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn new(data_dir: &Path) -> Self {
        let root =
            (!data_dir.as_os_str().is_empty()).then(|| data_dir.join("browser").join("provenance"));
        Self {
            root,
            workspaces: Mutex::new(HashMap::new()),
        }
    }

    fn ws_file(&self, workspace_id: &str) -> Option<PathBuf> {
        self.root
            .as_ref()
            .map(|r| r.join(format!("{}.json", safe_segment(workspace_id))))
    }

    fn ensure_loaded(
        &self,
        map: &mut HashMap<String, HashMap<String, SourceProvenance>>,
        workspace_id: &str,
    ) {
        if map.contains_key(workspace_id) {
            return;
        }
        let loaded = self
            .ws_file(workspace_id)
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|raw| serde_json::from_str::<HashMap<String, SourceProvenance>>(&raw).ok())
            .unwrap_or_default();
        map.insert(workspace_id.to_string(), loaded);
    }

    fn persist_workspace(&self, workspace_id: &str, entries: &HashMap<String, SourceProvenance>) {
        let Some(path) = self.ws_file(workspace_id) else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(bytes) = serde_json::to_vec(entries) {
            let _ = otto_core::fs_atomic::write_atomic_mode(&path, &bytes, Some(0o600));
        }
    }

    /// Record immutable provenance for `(workspace_id, annotation_id)`.
    /// Returns the stored provenance (keeping the original if one already exists).
    pub fn insert_immutable(
        &self,
        workspace_id: &str,
        annotation_id: &str,
        provenance: SourceProvenance,
    ) -> SourceProvenance {
        let mut guard = self.workspaces.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded(&mut guard, workspace_id);
        let ws = guard.entry(workspace_id.to_string()).or_default();
        if let Some(existing) = ws.get(annotation_id) {
            return existing.clone();
        }
        if ws.len() >= MAX_RECORDS_PER_WORKSPACE {
            if let Some(oldest_key) = ws
                .iter()
                .min_by(|(_, a), (_, b)| a.fetched_at.cmp(&b.fetched_at))
                .map(|(k, _)| k.clone())
            {
                ws.remove(&oldest_key);
            }
        }
        ws.insert(annotation_id.to_string(), provenance.clone());
        let snapshot = ws.clone();
        drop(guard);
        self.persist_workspace(workspace_id, &snapshot);
        provenance
    }

    /// Retrieve immutable provenance for `(workspace_id, annotation_id)`.
    pub fn get(&self, workspace_id: &str, annotation_id: &str) -> Option<SourceProvenance> {
        let mut guard = self.workspaces.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded(&mut guard, workspace_id);
        guard
            .get(workspace_id)
            .and_then(|ws| ws.get(annotation_id))
            .cloned()
    }

    /// Remove provenance when an annotation is deleted.
    pub fn remove(&self, workspace_id: &str, annotation_id: &str) {
        let mut guard = self.workspaces.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded(&mut guard, workspace_id);
        let Some(ws) = guard.get_mut(workspace_id) else {
            return;
        };
        if ws.remove(annotation_id).is_some() {
            let snapshot = ws.clone();
            drop(guard);
            self.persist_workspace(workspace_id, &snapshot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_anchor_captures_exact_and_surrounding_context_utf8_safe() {
        let page = "Intro — résumé section.\n\nThe SLA guarantee is 99.95% uptime per quarter.\n\nSee appendix §2 for credits.";
        let anchor = QuoteAnchor::from_page_text(
            page,
            "The SLA guarantee is 99.95% uptime per quarter.",
            24,
        );
        assert_eq!(
            anchor.exact,
            "The SLA guarantee is 99.95% uptime per quarter."
        );
        assert!(anchor.prefix.contains("résumé section."));
        assert!(anchor.suffix.contains("See appendix §2"));
    }

    #[test]
    fn saved_quoted_paragraph_detects_page_change_with_diff_and_attribution() {
        let page_v1 = "Pricing Policy\n\nAll Enterprise plans include 99.95% uptime SLA.\n\nContact sales for custom tiers.";
        let page_v1_sha = sha256_hex(page_v1);
        let saved = SourceProvenance::for_excerpt(
            "https://vendor.example/sla",
            "Vendor SLA",
            "2026-12-20T10:00:00Z",
            &page_v1_sha,
            Some("article > p:nth-of-type(2)".into()),
            "All Enterprise plans include 99.95% uptime SLA.",
            Some(page_v1),
        );

        // Unchanged page verifies cleanly.
        let verified = compare_excerpt_against_page(&saved, page_v1, "2026-12-20T11:00:00Z", None);
        assert_eq!(verified.status, DriftStatus::Verified);
        assert!(verified.diff_lines.is_empty());

        // Unrelated edit keeps quote intact while surfacing page hash change.
        let page_v1_minor = "Pricing Policy (Updated Footer)\n\nAll Enterprise plans include 99.95% uptime SLA.\n\nContact sales for custom tiers.";
        let intact =
            compare_excerpt_against_page(&saved, page_v1_minor, "2026-12-20T11:30:00Z", None);
        assert_eq!(intact.status, DriftStatus::PageChangedQuoteIntact);
        assert_ne!(intact.saved_content_sha256, intact.current_content_sha256);

        // Changing the quoted paragraph yields ExcerptChanged with dated attribution and diff lines.
        let page_v2 = "Pricing Policy\n\nAll Enterprise plans include 99.90% uptime SLA.\n\nContact sales for custom tiers.";
        let changed = compare_excerpt_against_page(&saved, page_v2, "2026-12-20T12:00:00Z", None);
        assert_eq!(changed.status, DriftStatus::ExcerptChanged);
        assert_eq!(changed.url, "https://vendor.example/sla");
        assert_eq!(changed.title, "Vendor SLA");
        assert_eq!(changed.saved_fetched_at, "2026-12-20T10:00:00Z");
        assert_eq!(changed.current_fetched_at, "2026-12-20T12:00:00Z");
        assert_eq!(
            changed.selector.as_deref(),
            Some("article > p:nth-of-type(2)")
        );
        assert_eq!(
            changed.saved_excerpt,
            "All Enterprise plans include 99.95% uptime SLA."
        );
        assert_eq!(
            changed.current_excerpt.as_deref(),
            Some("All Enterprise plans include 99.90% uptime SLA.")
        );
        assert_eq!(
            changed.diff_lines,
            vec![
                "- All Enterprise plans include 99.95% uptime SLA.",
                "+ All Enterprise plans include 99.90% uptime SLA.",
            ]
        );
    }

    #[test]
    fn provenance_store_is_immutable_workspace_isolated_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProvenanceStore::new(dir.path());
        let first = SourceProvenance::for_page(
            "https://docs.example/spec",
            "Spec v1",
            "2026-12-20T09:00:00Z",
            "body v1",
        );
        let overwrite_attempt = SourceProvenance::for_page(
            "https://docs.example/spec",
            "Spec v2",
            "2026-12-20T10:00:00Z",
            "body v2",
        );

        let stored = store.insert_immutable("ws-a", "ann-1", first.clone());
        assert_eq!(stored, first);
        // Second insert for same annotation must NOT overwrite the original dated provenance.
        let kept = store.insert_immutable("ws-a", "ann-1", overwrite_attempt);
        assert_eq!(kept, first);
        // Workspace isolation: ws-b cannot see ws-a's provenance record.
        assert_eq!(store.get("ws-b", "ann-1"), None);

        // Reloading from disk preserves the exact immutable record.
        let reloaded = ProvenanceStore::new(dir.path());
        assert_eq!(reloaded.get("ws-a", "ann-1"), Some(first));
        reloaded.remove("ws-a", "ann-1");
        assert_eq!(reloaded.get("ws-a", "ann-1"), None);
    }
}
