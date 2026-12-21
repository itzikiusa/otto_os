//! Annotation fidelity helpers:
//! - OT-23.06: Compare a reader selection against its live DOM element
//! - OT-23.07: Re-anchor annotations using surrounding text after layout changes
//! - OT-23.18: Detect and describe when an annotated element lives inside a frame
//! - OT-23.26: Detect and report when a saved DOM annotation matches multiple elements
//!
//! Every check validates `source_url == active_page_url` so a stale selection
//! from another page can never be misbound to the current document.

use ego_tree::NodeRef;
use scraper::{ElementRef, Html, Node, Selector};
use serde::{Deserialize, Serialize};

use crate::provenance::QuoteAnchor;

const MAX_PREVIEW_CHARS: usize = 160;
const MAX_MULTI_PREVIEWS: usize = 6;

/// Comparison between a reader selection and its live DOM element (OT-23.06).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReaderLiveComparison {
    pub source_url: String,
    pub active_page_url: String,
    pub bound_to_active_page: bool,
    /// `"aligned"` | `"formatting_diff"` | `"content_mismatch"` | `"missing_in_live"` | `"stale_source_mismatch"`
    pub status: String,
    pub selector: String,
    pub reader_text: String,
    pub live_text: Option<String>,
    pub live_tag: Option<String>,
    pub match_count: usize,
    pub diff_lines: Vec<String>,
}

/// Result of attempting to re-anchor a saved annotation using surrounding text
/// after layout/DOM changes (OT-23.07).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReanchorResult {
    pub source_url: String,
    pub active_page_url: String,
    pub bound_to_active_page: bool,
    /// `"selector_intact"` | `"reanchored"` | `"ambiguous"` | `"unresolved"` | `"stale_source_mismatch"`
    pub status: String,
    pub original_selector: String,
    pub resolved_selector: Option<String>,
    /// 0..=100 confidence score.
    pub confidence: u8,
    pub matched_text: Option<String>,
    pub candidate_count: usize,
    /// `"selector"` | `"exact_with_context"` | `"exact_unique"` | `"fuzzy_context"` | `"none"`
    pub matched_by: String,
}

/// Frame provenance for an annotated element (OT-23.18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameContext {
    pub is_in_frame: bool,
    pub frame_selector: Option<String>,
    pub frame_url: Option<String>,
    pub frame_name: Option<String>,
    pub cross_origin: bool,
    pub depth: usize,
}

/// Multi-match diagnostic report for a saved DOM selector (OT-23.26).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectorMatchReport {
    pub source_url: String,
    pub active_page_url: String,
    pub bound_to_active_page: bool,
    pub selector: String,
    pub match_count: usize,
    pub ambiguous_multi_match: bool,
    pub previews: Vec<String>,
    pub notification: Option<String>,
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn line_diff(left: &str, right: &str) -> Vec<String> {
    let a: Vec<&str> = left.lines().collect();
    let b: Vec<&str> = right.lines().collect();
    let mut out = Vec::new();
    let max = a.len().max(b.len());
    for i in 0..max {
        match (a.get(i), b.get(i)) {
            (Some(l), Some(r)) if l == r => out.push(format!("  {l}")),
            (Some(l), Some(r)) => {
                out.push(format!("- {l}"));
                out.push(format!("+ {r}"));
            }
            (Some(l), None) => out.push(format!("- {l}")),
            (None, Some(r)) => out.push(format!("+ {r}")),
            (None, None) => {}
        }
    }
    out
}

/// Compare a reader selection against its matching live DOM element (OT-23.06).
pub fn compare_reader_against_live_dom(
    source_url: &str,
    active_page_url: &str,
    selector: &str,
    reader_text: &str,
    live_html: &str,
) -> ReaderLiveComparison {
    let reader_trimmed = reader_text.trim().to_string();
    if source_url.trim() != active_page_url.trim() {
        return ReaderLiveComparison {
            source_url: source_url.to_string(),
            active_page_url: active_page_url.to_string(),
            bound_to_active_page: false,
            status: "stale_source_mismatch".to_string(),
            selector: selector.to_string(),
            reader_text: reader_trimmed,
            live_text: None,
            live_tag: None,
            match_count: 0,
            diff_lines: Vec::new(),
        };
    }

    let doc = Html::parse_document(live_html);
    let Ok(sel) = Selector::parse(selector) else {
        return ReaderLiveComparison {
            source_url: source_url.to_string(),
            active_page_url: active_page_url.to_string(),
            bound_to_active_page: true,
            status: "missing_in_live".to_string(),
            selector: selector.to_string(),
            reader_text: reader_trimmed,
            live_text: None,
            live_tag: None,
            match_count: 0,
            diff_lines: Vec::new(),
        };
    };

    let matches: Vec<ElementRef<'_>> = doc.select(&sel).collect();
    let match_count = matches.len();
    let Some(first) = matches.first() else {
        return ReaderLiveComparison {
            source_url: source_url.to_string(),
            active_page_url: active_page_url.to_string(),
            bound_to_active_page: true,
            status: "missing_in_live".to_string(),
            selector: selector.to_string(),
            reader_text: reader_trimmed,
            live_text: None,
            live_tag: None,
            match_count: 0,
            diff_lines: Vec::new(),
        };
    };

    let live_raw: String = first.text().collect::<Vec<_>>().join("");
    let live_trimmed = live_raw.trim().to_string();
    let live_tag = Some(first.value().name().to_string());

    let (status, diff_lines) = if reader_trimmed == live_trimmed {
        ("aligned".to_string(), Vec::new())
    } else if collapse_ws(&reader_trimmed) == collapse_ws(&live_trimmed) {
        (
            "formatting_diff".to_string(),
            line_diff(&reader_trimmed, &live_trimmed),
        )
    } else {
        (
            "content_mismatch".to_string(),
            line_diff(&reader_trimmed, &live_trimmed),
        )
    };

    ReaderLiveComparison {
        source_url: source_url.to_string(),
        active_page_url: active_page_url.to_string(),
        bound_to_active_page: true,
        status,
        selector: selector.to_string(),
        reader_text: reader_trimmed,
        live_text: Some(live_trimmed),
        live_tag,
        match_count,
        diff_lines,
    }
}

fn build_structural_selector(el: ElementRef<'_>) -> String {
    if let Some(id) = el.value().attr("id").filter(|s| !s.trim().is_empty()) {
        return format!("#{id}");
    }
    let mut steps = Vec::new();
    let mut cur: Option<NodeRef<'_, Node>> = Some(*el);
    while let Some(node) = cur {
        let Some(elem) = node.value().as_element() else {
            break;
        };
        let tag = elem.name();
        if tag == "body" || tag == "html" {
            break;
        }
        let mut idx = 1usize;
        let mut total = 1usize;
        for prev in node.prev_siblings() {
            if prev.value().as_element().is_some_and(|e| e.name() == tag) {
                idx += 1;
                total += 1;
            }
        }
        for next in node.next_siblings() {
            if next.value().as_element().is_some_and(|e| e.name() == tag) {
                total += 1;
            }
        }
        if total > 1 {
            steps.push(format!("{tag}:nth-of-type({idx})"));
        } else {
            steps.push(tag.to_string());
        }
        cur = node.parent();
    }
    steps.reverse();
    if steps.is_empty() {
        el.value().name().to_string()
    } else {
        steps.join(" > ")
    }
}

/// Re-anchor a saved annotation using surrounding text (`exact`, `prefix`,
/// `suffix`) when layout changes break its original CSS selector (OT-23.07).
pub fn reanchor_annotation_in_html(
    source_url: &str,
    active_page_url: &str,
    original_selector: &str,
    anchor: &QuoteAnchor,
    html: &str,
) -> ReanchorResult {
    if source_url.trim() != active_page_url.trim() {
        return ReanchorResult {
            source_url: source_url.to_string(),
            active_page_url: active_page_url.to_string(),
            bound_to_active_page: false,
            status: "stale_source_mismatch".to_string(),
            original_selector: original_selector.to_string(),
            resolved_selector: None,
            confidence: 0,
            matched_text: None,
            candidate_count: 0,
            matched_by: "none".to_string(),
        };
    }

    let doc = Html::parse_document(html);
    let exact_norm = collapse_ws(&anchor.exact);

    // 1. Check whether the original selector still uniquely matches the quote.
    if let Ok(sel) = Selector::parse(original_selector) {
        let matches: Vec<ElementRef<'_>> = doc.select(&sel).collect();
        if matches.len() == 1 {
            let text_norm = collapse_ws(&matches[0].text().collect::<Vec<_>>().join(" "));
            if !exact_norm.is_empty() && text_norm.contains(&exact_norm) {
                return ReanchorResult {
                    source_url: source_url.to_string(),
                    active_page_url: active_page_url.to_string(),
                    bound_to_active_page: true,
                    status: "selector_intact".to_string(),
                    original_selector: original_selector.to_string(),
                    resolved_selector: Some(original_selector.to_string()),
                    confidence: 100,
                    matched_text: Some(text_norm.chars().take(MAX_PREVIEW_CHARS).collect()),
                    candidate_count: 1,
                    matched_by: "selector".to_string(),
                };
            }
        }
    }

    if exact_norm.is_empty() {
        return ReanchorResult {
            source_url: source_url.to_string(),
            active_page_url: active_page_url.to_string(),
            bound_to_active_page: true,
            status: "unresolved".to_string(),
            original_selector: original_selector.to_string(),
            resolved_selector: None,
            confidence: 0,
            matched_text: None,
            candidate_count: 0,
            matched_by: "none".to_string(),
        };
    }

    // 2. Gather candidate blocks & score with surrounding prefix/suffix context.
    let Ok(block_sel) = Selector::parse("p, li, h1, h2, h3, h4, h5, h6, blockquote, td, th, pre")
    else {
        return ReanchorResult {
            source_url: source_url.to_string(),
            active_page_url: active_page_url.to_string(),
            bound_to_active_page: true,
            status: "unresolved".to_string(),
            original_selector: original_selector.to_string(),
            resolved_selector: None,
            confidence: 0,
            matched_text: None,
            candidate_count: 0,
            matched_by: "none".to_string(),
        };
    };

    let blocks: Vec<(ElementRef<'_>, String)> = doc
        .select(&block_sel)
        .map(|el| {
            let txt = collapse_ws(&el.text().collect::<Vec<_>>().join(" "));
            (el, txt)
        })
        .filter(|(_, txt)| !txt.is_empty())
        .collect();

    let prefix_probe = {
        let collapsed = collapse_ws(&anchor.prefix);
        if collapsed.is_empty() {
            None
        } else {
            Some(collapsed)
        }
    };
    let suffix_probe = {
        let collapsed = collapse_ws(&anchor.suffix);
        if collapsed.is_empty() {
            None
        } else {
            Some(collapsed)
        }
    };

    let mut exact_candidates: Vec<(usize, u8, String, String)> = Vec::new();
    for (idx, (el, txt)) in blocks.iter().enumerate() {
        if !txt.contains(&exact_norm) {
            continue;
        }
        let prev_txt = if idx > 0 {
            blocks[idx - 1].1.as_str()
        } else {
            ""
        };
        let next_txt = blocks.get(idx + 1).map(|(_, t)| t.as_str()).unwrap_or("");
        let window_before = format!("{prev_txt} {txt}");
        let window_after = format!("{txt} {next_txt}");

        let mut score: u8 = 60;
        if let Some(p) = &prefix_probe {
            let tail: String = p
                .chars()
                .rev()
                .take(24)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if !tail.is_empty() && window_before.contains(&tail) {
                score = score.saturating_add(20);
            }
        }
        if let Some(s) = &suffix_probe {
            let head: String = s.chars().take(24).collect();
            if !head.is_empty() && window_after.contains(&head) {
                score = score.saturating_add(20);
            }
        }
        exact_candidates.push((idx, score, build_structural_selector(*el), txt.clone()));
    }

    if exact_candidates.is_empty() {
        return ReanchorResult {
            source_url: source_url.to_string(),
            active_page_url: active_page_url.to_string(),
            bound_to_active_page: true,
            status: "unresolved".to_string(),
            original_selector: original_selector.to_string(),
            resolved_selector: None,
            confidence: 0,
            matched_text: None,
            candidate_count: 0,
            matched_by: "none".to_string(),
        };
    }

    exact_candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
    let candidate_count = exact_candidates.len();
    let best = &exact_candidates[0];
    let tied_top = exact_candidates.len() > 1 && exact_candidates[1].1 == best.1;

    if tied_top {
        return ReanchorResult {
            source_url: source_url.to_string(),
            active_page_url: active_page_url.to_string(),
            bound_to_active_page: true,
            status: "ambiguous".to_string(),
            original_selector: original_selector.to_string(),
            resolved_selector: Some(best.2.clone()),
            confidence: best.1.min(75),
            matched_text: Some(best.3.chars().take(MAX_PREVIEW_CHARS).collect()),
            candidate_count,
            matched_by: "exact_with_context".to_string(),
        };
    }

    let matched_by = if best.1 > 60 {
        "exact_with_context"
    } else {
        "exact_unique"
    };

    ReanchorResult {
        source_url: source_url.to_string(),
        active_page_url: active_page_url.to_string(),
        bound_to_active_page: true,
        status: "reanchored".to_string(),
        original_selector: original_selector.to_string(),
        resolved_selector: Some(best.2.clone()),
        confidence: best.1,
        matched_text: Some(best.3.chars().take(MAX_PREVIEW_CHARS).collect()),
        candidate_count,
        matched_by: matched_by.to_string(),
    }
}

/// Detect whether an annotation selector or frame metadata places the element
/// inside an `<iframe>` / `<frame>` (OT-23.18).
pub fn detect_frame_context(
    selector: &str,
    page_url: &str,
    frame_url: Option<&str>,
    frame_name: Option<&str>,
) -> FrameContext {
    let trimmed = selector.trim();
    let parts: Vec<&str> = trimmed.split(">>>").map(str::trim).collect();
    let selector_in_frame = parts.len() > 1
        || trimmed.to_ascii_lowercase().starts_with("iframe")
        || trimmed.to_ascii_lowercase().contains("iframe ")
        || trimmed.to_ascii_lowercase().contains("iframe>");

    let frame_url_clean = frame_url.map(str::trim).filter(|s| !s.is_empty());
    let is_in_frame = selector_in_frame || frame_url_clean.is_some();
    let depth = if parts.len() > 1 {
        parts.len() - 1
    } else if is_in_frame {
        1
    } else {
        0
    };
    let frame_selector = if parts.len() > 1 {
        Some(parts[..parts.len() - 1].join(" >>> "))
    } else if selector_in_frame {
        Some("iframe".to_string())
    } else {
        None
    };

    let page_host = reqwest::Url::parse(page_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()));
    let frame_host = frame_url_clean
        .and_then(|u| reqwest::Url::parse(u).ok())
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()));
    let cross_origin = match (page_host, frame_host) {
        (Some(p), Some(f)) => p != f,
        _ => false,
    };

    FrameContext {
        is_in_frame,
        frame_selector,
        frame_url: frame_url_clean.map(str::to_string),
        frame_name: frame_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        cross_origin,
        depth,
    }
}

/// Inspect how many elements a saved DOM selector currently matches on the
/// active page and generate a user notification when it matches multiple
/// elements (OT-23.26).
pub fn inspect_selector_matches(
    source_url: &str,
    active_page_url: &str,
    selector: &str,
    html: &str,
) -> SelectorMatchReport {
    if source_url.trim() != active_page_url.trim() {
        return SelectorMatchReport {
            source_url: source_url.to_string(),
            active_page_url: active_page_url.to_string(),
            bound_to_active_page: false,
            selector: selector.to_string(),
            match_count: 0,
            ambiguous_multi_match: false,
            previews: Vec::new(),
            notification: None,
        };
    }

    let doc = Html::parse_document(html);
    let Ok(sel) = Selector::parse(selector) else {
        return SelectorMatchReport {
            source_url: source_url.to_string(),
            active_page_url: active_page_url.to_string(),
            bound_to_active_page: true,
            selector: selector.to_string(),
            match_count: 0,
            ambiguous_multi_match: false,
            previews: Vec::new(),
            notification: None,
        };
    };

    let matches: Vec<ElementRef<'_>> = doc.select(&sel).collect();
    let match_count = matches.len();
    let ambiguous_multi_match = match_count > 1;
    let previews = matches
        .iter()
        .take(MAX_MULTI_PREVIEWS)
        .map(|el| {
            collapse_ws(&el.text().collect::<Vec<_>>().join(" "))
                .chars()
                .take(MAX_PREVIEW_CHARS)
                .collect()
        })
        .collect();
    let notification = if ambiguous_multi_match {
        Some(format!(
            "Saved mark selector `{selector}` now matches {match_count} elements on {active_page_url}. Review or re-anchor to disambiguate."
        ))
    } else {
        None
    };

    SelectorMatchReport {
        source_url: source_url.to_string(),
        active_page_url: active_page_url.to_string(),
        bound_to_active_page: true,
        selector: selector.to_string(),
        match_count,
        ambiguous_multi_match,
        previews,
        notification,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_reader_against_live_dom_rejects_stale_page_selection() {
        let live_html = "<body><article><p id=\"sla\">Uptime is 99.95%.</p></article></body>";
        let stale = compare_reader_against_live_dom(
            "https://page-a.local/old",
            "https://page-b.local/current",
            "#sla",
            "Uptime is 99.95%.",
            live_html,
        );
        assert!(!stale.bound_to_active_page);
        assert_eq!(stale.status, "stale_source_mismatch");

        let ok = compare_reader_against_live_dom(
            "https://page-b.local/current",
            "https://page-b.local/current",
            "#sla",
            "Uptime is 99.95%.",
            live_html,
        );
        assert!(ok.bound_to_active_page);
        assert_eq!(ok.status, "aligned");
        assert_eq!(ok.live_tag.as_deref(), Some("p"));
    }

    #[test]
    fn reanchor_uses_surrounding_text_after_layout_shift() {
        let html = r#"<body><main>
            <div class="banner"><p>Banner notice.</p></div>
            <section class="wrap">
                <p>Intro paragraph about billing.</p>
                <p>Credits apply automatically after outage.</p>
                <p>Contact support for disputes.</p>
            </section>
            <section class="dup">
                <p>Unrelated section.</p>
                <p>Credits apply automatically after outage.</p>
                <p>Footer appendix.</p>
            </section>
        </main></body>"#;
        let anchor = QuoteAnchor {
            exact: "Credits apply automatically after outage.".into(),
            prefix: "Intro paragraph about billing.".into(),
            suffix: "Contact support for disputes.".into(),
        };
        let res = reanchor_annotation_in_html(
            "https://docs.local/billing",
            "https://docs.local/billing",
            "article > p:nth-of-type(1)",
            &anchor,
            html,
        );
        assert_eq!(res.status, "reanchored");
        assert_eq!(res.confidence, 100);
        assert_eq!(res.matched_by, "exact_with_context");
        assert!(res
            .resolved_selector
            .as_deref()
            .unwrap_or("")
            .contains("section:nth-of-type(1)"));
    }

    #[test]
    fn frame_context_and_multi_match_notification() {
        let fc = detect_frame_context(
            "iframe#checkout >>> button.pay",
            "https://shop.local/cart",
            Some("https://pay.vendor.local/frame"),
            Some("checkout"),
        );
        assert!(fc.is_in_frame);
        assert!(fc.cross_origin);
        assert_eq!(fc.depth, 1);
        assert_eq!(fc.frame_selector.as_deref(), Some("iframe#checkout"));

        let html = "<body><p class=\"price\">$10</p><p class=\"price\">$20</p><p class=\"price\">$30</p></body>";
        let report = inspect_selector_matches(
            "https://shop.local/cart",
            "https://shop.local/cart",
            "p.price",
            html,
        );
        assert!(report.ambiguous_multi_match);
        assert_eq!(report.match_count, 3);
        assert!(report
            .notification
            .as_deref()
            .unwrap_or("")
            .contains("matches 3 elements"));
    }
}
