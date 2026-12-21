//! Reader extraction diagnostics, JS render diffing, embedded-document
//! plain-text fallbacks, partial-load failure reporting, cross-domain redirect
//! summaries, and canonical URL normalization (OT-23.04, OT-23.05, OT-23.10,
//! OT-23.11, OT-23.14, OT-23.24).
//!
//! Every diagnostic structure carries the exact `source_url` it was computed
//! from so callers switching between distinct pages never leak stale analysis
//! across URLs.

use std::collections::BTreeMap;

use ego_tree::NodeRef;
use scraper::{Html, Node, Selector};
use serde::{Deserialize, Serialize};

const MAX_DIAG_DEPTH: usize = 256;
const MAX_SAMPLE_HEADINGS: usize = 3;
const MAX_FALLBACK_CHARS: usize = 600;
const MAX_DIFF_SAMPLES: usize = 6;

const TRACKING_PARAMS: &[&str] = &[
    "utm_source",
    "utm_medium",
    "utm_campaign",
    "utm_term",
    "utm_content",
    "utm_id",
    "fbclid",
    "gclid",
    "dclid",
    "mc_cid",
    "mc_eid",
    "ref_src",
    "igshid",
];

fn default_true() -> bool {
    true
}

/// A section or category of elements omitted by Reader extraction (OT-23.04).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OmittedSection {
    pub source_url: String,
    pub tag: String,
    pub label: String,
    pub count: usize,
    pub char_count: usize,
    pub reason: String,
    pub sample_headings: Vec<String>,
}

/// Summary of how JavaScript rendering altered the extracted text compared to
/// static HTML extraction (OT-23.05).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsRenderDiff {
    pub source_url: String,
    pub js_executed: bool,
    /// `true` when a same-navigation pre-render baseline was captured and
    /// compared against rendered text; `false` when JS ran without a captured
    /// baseline so the UI distinguishes unavailable measurements from identical
    /// static/rendered output (OT-23.05).
    #[serde(default = "default_true")]
    pub baseline_available: bool,
    pub changed: bool,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub added_chars: usize,
    pub removed_chars: usize,
    pub summary: String,
    pub sample_additions: Vec<String>,
    pub sample_removals: Vec<String>,
    pub dynamic_signals: Vec<String>,
}

/// Plain-text fallback info for an embedded document (`<iframe>`, `<object>`,
/// `<embed>`) that Reader view cannot render inline (OT-23.10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddedDocumentInfo {
    pub source_url: String,
    pub tag: String,
    pub src: Option<String>,
    pub title: String,
    pub media_type: Option<String>,
    pub accessible: bool,
    pub fallback_text: String,
    pub reason: String,
}

/// One resource that failed during a partial page load (OT-23.11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedResource {
    pub source_url: String,
    pub url: String,
    pub resource_type: String,
    pub status: Option<u16>,
    pub reason: String,
}

/// Aggregated partial-load report for one page URL (OT-23.11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialLoadReport {
    pub source_url: String,
    pub partial: bool,
    pub failed_count: usize,
    pub resources: Vec<FailedResource>,
}

/// Cross-domain / destination redirect summary (OT-23.14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedirectSummary {
    pub requested_url: String,
    pub final_url: String,
    pub requested_host: String,
    pub final_host: String,
    pub redirected: bool,
    pub cross_domain: bool,
    pub hops: Vec<String>,
}

/// Combined page diagnostics attached to `/browser/page` responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageDiagnostics {
    pub source_url: String,
    pub omitted_sections: Vec<OmittedSection>,
    pub js_render_diff: JsRenderDiff,
    pub embedded_documents: Vec<EmbeddedDocumentInfo>,
    pub partial_load: PartialLoadReport,
    pub redirect: RedirectSummary,
    pub canonical_url: String,
}

/// Analyze which HTML sections the Reader extractor omits (OT-23.04).
pub fn analyze_omitted_sections(html: &str, source_url: &str) -> Vec<OmittedSection> {
    let document = Html::parse_document(html);
    let mut buckets: BTreeMap<String, OmittedSection> = BTreeMap::new();
    walk_omitted(document.tree.root(), source_url, &mut buckets, 0);
    buckets.into_values().collect()
}

fn omitted_meta(tag: &str) -> Option<(&'static str, &'static str)> {
    match tag {
        "nav" => Some(("Navigation", "Site navigation chrome omitted by Reader")),
        "header" => Some((
            "Page header",
            "Top-level header boilerplate omitted by Reader",
        )),
        "footer" => Some((
            "Page footer",
            "Footer links and legal copy omitted by Reader",
        )),
        "aside" => Some((
            "Sidebar / aside",
            "Tangential sidebar content omitted by Reader",
        )),
        "script" => Some(("Scripts", "Executable script blocks stripped for safety")),
        "style" => Some(("Stylesheets", "Inline stylesheet blocks stripped from text")),
        _ => None,
    }
}

fn is_hidden_element(el: &scraper::node::Element) -> bool {
    crate::extract::is_hidden_element(el)
}

fn collect_plain_text(node: NodeRef<'_, Node>, out: &mut String, depth: usize) {
    if depth > MAX_DIAG_DEPTH || out.len() >= 16_384 {
        return;
    }
    match node.value() {
        Node::Text(t) => {
            for word in t.split_whitespace() {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(word);
                if out.len() >= 16_384 {
                    break;
                }
            }
        }
        Node::Element(el) if matches!(el.name(), "script" | "style") => {}
        _ => {
            for child in node.children() {
                collect_plain_text(child, out, depth + 1);
            }
        }
    }
}

fn collect_headings(node: NodeRef<'_, Node>, out: &mut Vec<String>, depth: usize) {
    if depth > MAX_DIAG_DEPTH || out.len() >= MAX_SAMPLE_HEADINGS {
        return;
    }
    if let Node::Element(el) = node.value() {
        if matches!(el.name(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
            let mut text = String::new();
            collect_plain_text(node, &mut text, depth + 1);
            let trimmed = text.trim();
            if !trimmed.is_empty() && !out.iter().any(|h| h == trimmed) {
                out.push(trimmed.chars().take(80).collect());
            }
            return;
        }
        if let Some(label) = el
            .attr("aria-label")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !out.iter().any(|h| h == label) && out.len() < MAX_SAMPLE_HEADINGS {
                out.push(label.chars().take(80).collect());
            }
        }
    }
    for child in node.children() {
        collect_headings(child, out, depth + 1);
    }
}

fn walk_omitted(
    node: NodeRef<'_, Node>,
    source_url: &str,
    buckets: &mut BTreeMap<String, OmittedSection>,
    depth: usize,
) {
    if depth > MAX_DIAG_DEPTH {
        return;
    }
    if let Node::Element(el) = node.value() {
        let tag = el.name();
        if let Some((label, reason)) = omitted_meta(tag) {
            let mut text = String::new();
            if !matches!(tag, "script" | "style") {
                collect_plain_text(node, &mut text, depth + 1);
            } else {
                for child in node.children() {
                    if let Node::Text(t) = child.value() {
                        text.push_str(t.trim());
                    }
                }
            }
            let entry = buckets
                .entry(tag.to_string())
                .or_insert_with(|| OmittedSection {
                    source_url: source_url.to_string(),
                    tag: tag.to_string(),
                    label: label.to_string(),
                    count: 0,
                    char_count: 0,
                    reason: reason.to_string(),
                    sample_headings: Vec::new(),
                });
            entry.count += 1;
            entry.char_count += text.chars().count();
            if !matches!(tag, "script" | "style") {
                collect_headings(node, &mut entry.sample_headings, depth + 1);
            }
            return;
        }
        if is_hidden_element(el) {
            let mut text = String::new();
            collect_plain_text(node, &mut text, depth + 1);
            if !text.is_empty() {
                let entry = buckets
                    .entry("hidden".to_string())
                    .or_insert_with(|| OmittedSection {
                        source_url: source_url.to_string(),
                        tag: "hidden".to_string(),
                        label: "Hidden sections".to_string(),
                        count: 0,
                        char_count: 0,
                        reason: "Marked hidden or aria-hidden in page markup".to_string(),
                        sample_headings: Vec::new(),
                    });
                entry.count += 1;
                entry.char_count += text.chars().count();
                collect_headings(node, &mut entry.sample_headings, depth + 1);
            }
            return;
        }
    }
    for child in node.children() {
        walk_omitted(child, source_url, buckets, depth + 1);
    }
}

/// Detect dynamic JS signals in HTML (SPA mount points, `<noscript>` fallbacks,
/// hydration payloads) so the reader can explain JS impact even when degraded.
pub fn detect_dynamic_js_signals(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut signals = Vec::new();
    if lower.contains("<noscript") {
        signals.push("Page declares a <noscript> fallback block".to_string());
    }
    if lower.contains("__next_data__") || lower.contains("__nuxt__") {
        signals.push("Client hydration payload detected (__NEXT_DATA__ / __NUXT__)".to_string());
    }
    if lower.contains("id=\"root\"")
        || lower.contains("id='root'")
        || lower.contains("id=\"app\"")
        || lower.contains("id='app'")
    {
        signals.push("Single-page application mount container detected".to_string());
    }
    if lower.contains("<script") {
        signals.push("Document includes executable <script> tags".to_string());
    }
    signals
}

/// Compare static HTML extraction vs JS-rendered extraction (OT-23.05).
pub fn compare_js_render_diff(
    source_url: &str,
    static_markdown: &str,
    rendered_markdown: &str,
    js_executed: bool,
    html_for_signals: &str,
) -> JsRenderDiff {
    let dynamic_signals = detect_dynamic_js_signals(html_for_signals);
    let static_lines: Vec<&str> = static_markdown
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let rendered_lines: Vec<&str> = rendered_markdown
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    let mut sample_additions = Vec::new();
    let mut added_lines = 0usize;
    let mut added_chars = 0usize;
    for line in &rendered_lines {
        if !static_lines.contains(line) {
            added_lines += 1;
            added_chars += line.chars().count();
            if sample_additions.len() < MAX_DIFF_SAMPLES {
                sample_additions.push((*line).chars().take(160).collect());
            }
        }
    }

    let mut sample_removals = Vec::new();
    let mut removed_lines = 0usize;
    let mut removed_chars = 0usize;
    for line in &static_lines {
        if !rendered_lines.contains(line) {
            removed_lines += 1;
            removed_chars += line.chars().count();
            if sample_removals.len() < MAX_DIFF_SAMPLES {
                sample_removals.push((*line).chars().take(160).collect());
            }
        }
    }

    let changed = js_executed && (added_lines > 0 || removed_lines > 0);
    let summary = if !js_executed {
        if dynamic_signals.is_empty() {
            "Fetched without JavaScript execution; no dynamic app markers detected.".to_string()
        } else {
            "Fetched without JavaScript execution; dynamic sections may be missing or stale."
                .to_string()
        }
    } else if changed {
        format!(
            "JavaScript rendering changed extracted text (+{added_lines} lines / +{added_chars} chars, -{removed_lines} lines / -{removed_chars} chars)."
        )
    } else {
        "JavaScript ran, and the extracted text matched static HTML.".to_string()
    };

    JsRenderDiff {
        source_url: source_url.to_string(),
        js_executed,
        baseline_available: true,
        changed,
        added_lines,
        removed_lines,
        added_chars,
        removed_chars,
        summary,
        sample_additions,
        sample_removals,
        dynamic_signals,
    }
}

/// Detect embedded documents (`<iframe>`, `<object>`, `<embed>`) and extract or
/// synthesize plain-text fallbacks when they are inaccessible in Reader view
/// (OT-23.10).
pub fn detect_embedded_documents(html: &str, source_url: &str) -> Vec<EmbeddedDocumentInfo> {
    let document = Html::parse_document(html);
    let base = reqwest::Url::parse(source_url).ok();
    let Ok(sel) = Selector::parse("iframe, object, embed") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for el in document.select(&sel) {
        let tag = el.value().name().to_string();
        let raw_src = el
            .value()
            .attr("src")
            .or_else(|| el.value().attr("data"))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let resolved_src = raw_src.map(|s| {
            base.as_ref()
                .and_then(|b| b.join(s).ok())
                .map(|u| u.to_string())
                .unwrap_or_else(|| s.to_string())
        });
        let media_type = el
            .value()
            .attr("type")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| infer_media_type(resolved_src.as_deref()));

        let title = el
            .value()
            .attr("title")
            .or_else(|| el.value().attr("aria-label"))
            .or_else(|| el.value().attr("name"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                resolved_src
                    .as_deref()
                    .and_then(|u| u.rsplit('/').next())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Embedded document")
                    .to_string()
            });

        let mut inner_text = String::new();
        collect_plain_text(*el, &mut inner_text, 0);
        let inner_trimmed = inner_text.trim();

        let is_pdf = media_type
            .as_deref()
            .is_some_and(|m| m.to_ascii_lowercase().contains("pdf"));
        let cross_origin = match (
            &base,
            resolved_src
                .as_deref()
                .and_then(|s| reqwest::Url::parse(s).ok()),
        ) {
            (Some(b), Some(target)) => b.host_str() != target.host_str(),
            _ => false,
        };
        let reason = if is_pdf {
            "Embedded PDF document cannot be parsed inline by Reader mode".to_string()
        } else if tag == "iframe" && cross_origin {
            "Cross-origin <iframe> cannot be read inline by Reader mode".to_string()
        } else if tag == "embed" || tag == "object" {
            "Plugin or binary embedded object is inaccessible in Reader mode".to_string()
        } else {
            "Embedded frame content is excluded from static Reader extraction".to_string()
        };

        let fallback_text = if !inner_trimmed.is_empty() {
            inner_trimmed.chars().take(MAX_FALLBACK_CHARS).collect()
        } else {
            let target = resolved_src
                .as_deref()
                .unwrap_or("inline embedded resource");
            let kind = media_type.as_deref().unwrap_or(tag.as_str());
            format!(
                "[Plain-text fallback] {title} ({kind}) at {target}. Open in Live view or download the source document directly to inspect its contents."
            )
        };

        out.push(EmbeddedDocumentInfo {
            source_url: source_url.to_string(),
            tag,
            src: resolved_src,
            title,
            media_type,
            accessible: false,
            fallback_text,
            reason,
        });
    }
    out
}

fn infer_media_type(src: Option<&str>) -> Option<String> {
    let lower = src?.split(['?', '#']).next()?.to_ascii_lowercase();
    if lower.ends_with(".pdf") {
        Some("application/pdf".to_string())
    } else if lower.ends_with(".svg") {
        Some("image/svg+xml".to_string())
    } else if lower.ends_with(".html") || lower.ends_with(".htm") {
        Some("text/html".to_string())
    } else {
        None
    }
}

/// Build a partial-load report for failed subresources bound to `source_url`
/// (OT-23.11). Filters out any entries belonging to a different source URL so
/// stale network failures from another page never leak onto the active page.
pub fn build_partial_load_report(
    source_url: &str,
    candidates: &[FailedResource],
) -> PartialLoadReport {
    let resources: Vec<FailedResource> = candidates
        .iter()
        .filter(|r| r.source_url == source_url)
        .cloned()
        .collect();
    PartialLoadReport {
        source_url: source_url.to_string(),
        partial: !resources.is_empty(),
        failed_count: resources.len(),
        resources,
    }
}

/// Compare requested URL vs final settled URL and flag cross-domain redirects
/// (OT-23.14).
pub fn analyze_redirect(
    requested_url: &str,
    final_url: &str,
    hops: Vec<String>,
) -> RedirectSummary {
    let req_host = reqwest::Url::parse(requested_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .unwrap_or_default();
    let fin_host = reqwest::Url::parse(final_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .unwrap_or_default();
    let redirected = requested_url.trim() != final_url.trim();
    let cross_domain =
        redirected && !req_host.is_empty() && !fin_host.is_empty() && req_host != fin_host;
    let chain = if hops.is_empty() {
        if redirected {
            vec![requested_url.to_string(), final_url.to_string()]
        } else {
            vec![final_url.to_string()]
        }
    } else {
        hops
    };
    RedirectSummary {
        requested_url: requested_url.to_string(),
        final_url: final_url.to_string(),
        requested_host: req_host,
        final_host: fin_host,
        redirected,
        cross_domain,
        hops: chain,
    }
}

/// Extract `<link rel="canonical" href="...">` resolved against `page_url` and
/// normalized for duplicate-tab detection (OT-23.24).
pub fn extract_canonical_url(html: &str, page_url: &str) -> String {
    let document = Html::parse_document(html);
    if let Ok(sel) = Selector::parse("link[rel][href]") {
        for el in document.select(&sel) {
            let is_canonical = el
                .value()
                .attr("rel")
                .map(|r| {
                    r.split_whitespace()
                        .any(|tok| tok.eq_ignore_ascii_case("canonical"))
                })
                .unwrap_or(false);
            if !is_canonical {
                continue;
            }
            if let Some(href) = el
                .value()
                .attr("href")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(resolved) = reqwest::Url::parse(page_url)
                    .ok()
                    .and_then(|base| base.join(href).ok())
                    .filter(|u| matches!(u.scheme(), "http" | "https"))
                {
                    return normalize_canonical_url(resolved.as_str());
                }
            }
        }
    }
    normalize_canonical_url(page_url)
}

/// Normalize a URL to a canonical document key: lowercase scheme & host, strip
/// fragment, drop tracking query params, sort remaining params, normalize
/// trailing slash (OT-23.24).
pub fn normalize_canonical_url(raw: &str) -> String {
    let Ok(mut url) = reqwest::Url::parse(raw.trim()) else {
        return raw.trim().to_string();
    };
    url.set_fragment(None);
    let mut kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| {
            let lower = k.to_ascii_lowercase();
            !TRACKING_PARAMS.contains(&lower.as_str())
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    kept.sort();
    if kept.is_empty() {
        url.set_query(None);
    } else {
        let mut pairs = url.query_pairs_mut();
        pairs.clear();
        for (k, v) in kept {
            pairs.append_pair(&k, &v);
        }
    }
    let path = url.path().to_string();
    if path.len() > 1 && path.ends_with('/') {
        url.set_path(path.trim_end_matches('/'));
    }
    url.to_string()
}

/// Build the full [`PageDiagnostics`] bundle for a fetched page.
pub fn build_page_diagnostics(
    requested_url: &str,
    final_url: &str,
    html: &str,
    rendered_markdown: &str,
    degraded: bool,
    static_markdown_override: Option<&str>,
    failed_resources: &[FailedResource],
) -> PageDiagnostics {
    let omitted_sections = analyze_omitted_sections(html, final_url);
    let js_render_diff = match (degraded, static_markdown_override) {
        (false, Some(static_md)) => {
            compare_js_render_diff(final_url, static_md, rendered_markdown, true, html)
        }
        (false, None) => {
            // JS executed, but no same-navigation pre-render baseline was
            // captured. Never compare rendered HTML against itself and claim
            // it matched static HTML (OT-23.05).
            let dynamic_signals = detect_dynamic_js_signals(html);
            JsRenderDiff {
                source_url: final_url.to_string(),
                js_executed: true,
                baseline_available: false,
                changed: false,
                added_lines: 0,
                removed_lines: 0,
                added_chars: 0,
                removed_chars: 0,
                summary: "JavaScript ran, but a pre-render HTML baseline was unavailable for this navigation; static-vs-rendered diff could not be measured.".to_string(),
                sample_additions: Vec::new(),
                sample_removals: Vec::new(),
                dynamic_signals,
            }
        }
        (true, _) => {
            let static_md = static_markdown_override.unwrap_or(rendered_markdown);
            compare_js_render_diff(final_url, static_md, rendered_markdown, false, html)
        }
    };
    let embedded_documents = detect_embedded_documents(html, final_url);
    let partial_load = build_partial_load_report(final_url, failed_resources);
    let redirect = analyze_redirect(requested_url, final_url, Vec::new());
    let canonical_url = extract_canonical_url(html, final_url);

    PageDiagnostics {
        source_url: final_url.to_string(),
        omitted_sections,
        js_render_diff,
        embedded_documents,
        partial_load,
        redirect,
        canonical_url,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omitted_sections_reports_nav_aside_footer_and_hidden_bound_to_url() {
        let html = r#"<html><body>
            <nav aria-label="Main menu">Home Docs Pricing</nav>
            <article><h1>Spec</h1><p>Core specification text.</p></article>
            <aside><h2>Related</h2><p>Sidebar link</p></aside>
            <div hidden>Secret draft note</div>
            <footer>Copyright 2026</footer>
        </body></html>"#;
        let url_a = "https://alpha.local/spec";
        let sections = analyze_omitted_sections(html, url_a);
        assert!(sections.iter().all(|s| s.source_url == url_a));
        assert!(sections.iter().any(|s| s.tag == "nav" && s.count == 1));
        assert!(sections
            .iter()
            .any(|s| s.tag == "aside" && s.sample_headings.contains(&"Related".to_string())));
        assert!(sections.iter().any(|s| s.tag == "footer" && s.count == 1));
        assert!(sections
            .iter()
            .any(|s| s.tag == "hidden" && s.char_count > 0));
    }

    #[test]
    fn js_render_diff_detects_added_lines_and_keeps_source_url() {
        let static_md = "# Dashboard\nLoading metrics...";
        let rendered_md = "# Dashboard\nActive users: 4200\nLatency p99: 18ms";
        let diff = compare_js_render_diff(
            "https://app.local/metrics",
            static_md,
            rendered_md,
            true,
            "<div id=\"root\"></div><script>hydrate()</script>",
        );
        assert!(diff.changed);
        assert_eq!(diff.source_url, "https://app.local/metrics");
        assert_eq!(diff.added_lines, 2);
        assert_eq!(diff.removed_lines, 1);
        assert!(diff.sample_additions.iter().any(|l| l.contains("4200")));
    }

    #[test]
    fn embedded_documents_produce_plain_text_fallback() {
        let html = r#"<body>
            <object data="/files/architecture.pdf" type="application/pdf" title="Architecture PDF">Fallback summary: 3-tier layout.</object>
            <iframe src="https://external.example/embed/chart" title="Live Chart"></iframe>
        </body>"#;
        let embeds = detect_embedded_documents(html, "https://docs.local/overview");
        assert_eq!(embeds.len(), 2);
        assert_eq!(embeds[0].fallback_text, "Fallback summary: 3-tier layout.");
        assert!(embeds[1].fallback_text.contains("[Plain-text fallback]"));
        assert!(embeds[1].reason.contains("Cross-origin"));
    }

    #[test]
    fn partial_load_filters_out_other_page_urls() {
        let items = vec![
            FailedResource {
                source_url: "https://page-a.local/doc".into(),
                url: "https://cdn.local/chart.js".into(),
                resource_type: "script".into(),
                status: Some(503),
                reason: "HTTP 503 Service Unavailable".into(),
            },
            FailedResource {
                source_url: "https://page-b.local/other".into(),
                url: "https://cdn.local/other.png".into(),
                resource_type: "image".into(),
                status: Some(404),
                reason: "HTTP 404".into(),
            },
        ];
        let report = build_partial_load_report("https://page-a.local/doc", &items);
        assert!(report.partial);
        assert_eq!(report.failed_count, 1);
        assert_eq!(report.resources[0].url, "https://cdn.local/chart.js");
    }

    #[test]
    fn omitted_sections_and_reader_markdown_agree_on_hidden_and_visible_blocks() {
        let html = r#"<html><body>
            <article>
                <h1>Beta Spec</h1>
                <p>Visible paragraph text.</p>
                <div hidden>Beta hidden footnote</div>
                <span aria-hidden="true">Screen reader hidden label</span>
                <p style="display: none">CSS hidden text</p>
            </article>
        </body></html>"#;
        let url = "https://beta.local/spec";
        let md = crate::extract::page_markdown(html, url);
        let omitted = analyze_omitted_sections(html, url);
        assert!(
            md.contains("Visible paragraph text."),
            "visible block must appear in Markdown: {md}"
        );
        assert!(
            !md.contains("Beta hidden footnote"),
            "hidden div must be omitted from Markdown: {md}"
        );
        assert!(
            !md.contains("Screen reader hidden label"),
            "aria-hidden must be omitted: {md}"
        );
        assert!(
            !md.contains("CSS hidden text"),
            "display:none must be omitted: {md}"
        );
        let hidden = omitted
            .iter()
            .find(|s| s.tag == "hidden")
            .expect("hidden omission reported");
        assert_eq!(hidden.count, 3);
        assert!(hidden.char_count > 0);
    }

    #[test]
    fn js_render_diff_distinguishes_unavailable_baseline_from_measured_hydrated_diff() {
        let html = r#"<html><body><div id="root">SLA: 99.95%</div><script>hydrate()</script></body></html>"#;
        let rendered_md = crate::extract::page_markdown(html, "https://app.local/sla");
        let unmeasured = build_page_diagnostics(
            "https://app.local/sla",
            "https://app.local/sla",
            html,
            &rendered_md,
            false,
            None,
            &[],
        );
        assert!(unmeasured.js_render_diff.js_executed);
        assert!(!unmeasured.js_render_diff.baseline_available);
        assert!(!unmeasured.js_render_diff.changed);
        assert!(unmeasured.js_render_diff.summary.contains("unavailable"));

        let measured = build_page_diagnostics(
            "https://app.local/sla",
            "https://app.local/sla",
            html,
            &rendered_md,
            false,
            Some("Loading SLA placeholder..."),
            &[],
        );
        assert!(measured.js_render_diff.baseline_available);
        assert!(measured.js_render_diff.changed);
        assert!(measured
            .js_render_diff
            .sample_additions
            .iter()
            .any(|l| l.contains("99.95%")));
    }

    #[test]
    fn canonical_url_preserves_semantic_ref_while_stripping_tracking_params() {
        let v1_html = r#"<html><head><link rel="canonical" href="https://docs.local/docs?ref=v1"></head></html>"#;
        let v2_html = r#"<html><head><link rel="canonical" href="https://docs.local/docs?ref=v2"></head></html>"#;
        let c1 = extract_canonical_url(
            v1_html,
            "https://docs.local/docs?ref=v1&utm_source=email#top",
        );
        let c2 = extract_canonical_url(v2_html, "https://docs.local/docs?ref=v2");
        assert_eq!(c1, "https://docs.local/docs?ref=v1");
        assert_eq!(c2, "https://docs.local/docs?ref=v2");
        assert_ne!(c1, c2);
        assert_eq!(
            normalize_canonical_url("https://docs.local/docs?ref=v1&utm_source=newsletter#s1"),
            "https://docs.local/docs?ref=v1"
        );
    }

    #[test]
    fn cross_domain_redirect_and_canonical_normalization() {
        let redir = analyze_redirect(
            "https://go.local/rfc",
            "https://specs.partner.local/rfc/42?utm_source=email#sec2",
            vec![],
        );
        assert!(redir.redirected);
        assert!(redir.cross_domain);
        assert_eq!(redir.requested_host, "go.local");
        assert_eq!(redir.final_host, "specs.partner.local");

        let html = r#"<html><head><link rel="canonical" href="https://specs.partner.local/rfc/42/"></head></html>"#;
        let canon = extract_canonical_url(html, &redir.final_url);
        assert_eq!(canon, "https://specs.partner.local/rfc/42");
    }
}
