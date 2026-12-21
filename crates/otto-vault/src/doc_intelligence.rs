//! Documentation provenance, config drift, API field diff, runbook dedup,
//! and pre-export relative asset validation:
//! - OT-31.09: Trace a generated paragraph to the source revision used.
//! - OT-31.10: Flag examples referring to deleted configuration keys.
//! - OT-31.11: Compare two API documentation versions by changed fields.
//! - OT-31.12: Suggest shared extraction for repeated runbook sections.
//! - OT-31.13: Validate relative asset links before exporting notes.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use otto_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::engine::VaultEngine;
use crate::parse::{
    extract_note_paragraphs, parse_note, parse_okf_sources, percent_decode, split_frontmatter,
};
use crate::resolve::{join_normalize, ResolveIndex};
use crate::search_ops::extract_markdown_segments;
use crate::types::{
    ApiDocDiffReport, ApiDocDiffReq, ApiFieldChange, ApiFieldChangeKind, AssetLinkCheck,
    AttributionLevel, ConfigKeyAuditReport, ConfigKeyAuditReq, DeletedConfigFinding,
    ExportAssetValidationReport, ParagraphProvenance, RepeatedSectionOccurrence, SearchScope,
    SharedExtractionSuggestion, ValidateExportAssetsReq,
};

// ---------------------------------------------------------------------------
// OT-31.09 — Paragraph-level source revision tracing
// ---------------------------------------------------------------------------

/// Parse an inline HTML comment provenance marker such as:
/// `<!-- otto:source path=crates/api.rs rev=abc1234 -->` or
/// `<!-- source: crates/api.rs@abc1234 -->`.
fn parse_inline_source_revision(text: &str) -> Option<(Option<String>, Option<String>)> {
    let lower = text.to_lowercase();
    let start = lower.find("<!--").or_else(|| lower.find("[source:"))?;
    let slice = &text[start..];
    if slice.starts_with("<!--") {
        let end = slice.find("-->")?;
        let inner = slice[4..end].trim();
        let mut resource = None;
        let mut revision = None;
        for token in inner.split_whitespace() {
            if let Some((k, v)) = token.split_once('=') {
                let v = v.trim_matches(|c| c == '"' || c == '\'');
                match k.to_ascii_lowercase().as_str() {
                    "path" | "resource" | "source" | "file" => {
                        if let Some((p, r)) = v.split_once('@') {
                            resource = Some(p.to_string());
                            revision = Some(r.to_string());
                        } else {
                            resource = Some(v.to_string());
                        }
                    }
                    "rev" | "revision" | "commit" | "sha" => {
                        revision = Some(v.to_string());
                    }
                    _ => {}
                }
            } else if let Some((p, r)) = token.split_once('@') {
                if !p.is_empty() && !r.is_empty() && (p.contains('/') || p.contains('.')) {
                    resource = Some(p.to_string());
                    revision = Some(r.to_string());
                }
            }
        }
        if resource.is_some() || revision.is_some() {
            return Some((resource, revision));
        }
    } else if let Some(rest) = slice.strip_prefix("[source:") {
        let end = rest.find(']')?;
        let inner = rest[..end].trim();
        if let Some((p, r)) = inner.split_once('@') {
            return Some((Some(p.trim().to_string()), Some(r.trim().to_string())));
        }
        if !inner.is_empty() {
            return Some((Some(inner.to_string()), None));
        }
    }
    None
}

fn source_resource_matches(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.trim()
            .replace('\\', "/")
            .trim_start_matches("./")
            .trim_start_matches('/')
            .split('#')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    let na = norm(a);
    let nb = norm(b);
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    na == nb || na.ends_with(&format!("/{nb}")) || nb.ends_with(&format!("/{na}"))
}

/// Trace every paragraph of a Markdown note to the exact source revision used
/// to generate or verify it (OT-31.09).
pub fn trace_note_paragraph_revisions(raw: &str) -> Vec<ParagraphProvenance> {
    let parsed = parse_note(raw);
    let fm = &parsed.frontmatter;
    let sources = parse_okf_sources(fm);
    let generated_by = fm
        .get("generated")
        .and_then(|g| g.get("by"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let generated_at = fm
        .get("generated")
        .and_then(|g| g.get("at"))
        .or_else(|| fm.get("timestamp"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let doc_revision = fm
        .get("generated")
        .and_then(|g| {
            g.get("revision")
                .or_else(|| g.get("commit"))
                .or_else(|| g.get("sha"))
        })
        .or_else(|| fm.get("source_revision"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let paragraphs = extract_note_paragraphs(raw);
    let mut out = Vec::with_capacity(paragraphs.len());

    for p in paragraphs {
        let mut source_resource: Option<String> = None;
        let mut source_revision: Option<String> = None;
        let mut level = AttributionLevel::Unattributed;

        // 1. Inline provenance comment / citation inside the paragraph.
        if let Some((inline_res, inline_rev)) = parse_inline_source_revision(&p.text) {
            source_resource = inline_res;
            source_revision = inline_rev;
            level = AttributionLevel::Inline;
        }

        // 2. When an inline citation named a specific resource without a
        // revision, ONLY inherit a revision from a frontmatter `sources[]`
        // entry whose resource matches — never borrow an unrelated resource's
        // revision (OT-31.09).
        if level == AttributionLevel::Inline {
            if source_revision.is_none() {
                if let Some(ref inline_res) = source_resource {
                    let matching_section = p.heading.as_deref().and_then(|heading| {
                        sources.iter().find(|s| {
                            s.section
                                .as_deref()
                                .is_some_and(|sec| sec.eq_ignore_ascii_case(heading))
                                && source_resource_matches(&s.resource, inline_res)
                        })
                    });
                    let matching_any = matching_section.or_else(|| {
                        sources
                            .iter()
                            .find(|s| source_resource_matches(&s.resource, inline_res))
                    });
                    if let Some(src) = matching_any {
                        source_revision = src.revision.clone();
                    }
                    // Otherwise leave `source_revision` as `None` (unknown revision).
                } else {
                    // Inline specified revision-less marker without a resource.
                    if let Some(ref heading) = p.heading {
                        if let Some(src) = sources.iter().find(|s| {
                            s.section
                                .as_deref()
                                .is_some_and(|sec| sec.eq_ignore_ascii_case(heading))
                        }) {
                            source_resource = Some(src.resource.clone());
                            source_revision = src.revision.clone();
                        }
                    }
                    if source_revision.is_none() {
                        source_revision = doc_revision.clone();
                    }
                }
            }
        } else {
            // 2b. Section-scoped frontmatter `sources[]` entry matching heading.
            if let Some(ref heading) = p.heading {
                if let Some(src) = sources.iter().find(|s| {
                    s.section
                        .as_deref()
                        .is_some_and(|sec| sec.eq_ignore_ascii_case(heading))
                }) {
                    source_resource = Some(src.resource.clone());
                    source_revision = src.revision.clone().or_else(|| doc_revision.clone());
                    level = AttributionLevel::Section;
                }
            }

            // 3. Document-level source or `generated.revision`.
            if level == AttributionLevel::Unattributed {
                if let Some(src) = sources.iter().find(|s| s.section.is_none()) {
                    source_resource = Some(src.resource.clone());
                    source_revision = src.revision.clone().or_else(|| doc_revision.clone());
                    level = AttributionLevel::Document;
                } else if doc_revision.is_some() || generated_by.is_some() {
                    source_revision = doc_revision.clone();
                    level = AttributionLevel::Document;
                }
            }
        }

        out.push(ParagraphProvenance {
            paragraph_index: p.paragraph_index,
            heading: p.heading,
            start_line: p.start_line,
            end_line: p.end_line,
            excerpt: p
                .text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(180)
                .collect(),
            source_resource,
            source_revision,
            generated_by: generated_by.clone(),
            generated_at: generated_at.clone(),
            level,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// OT-31.10 — Flag examples referring to deleted configuration keys
// ---------------------------------------------------------------------------

fn is_key_boundary(b: u8) -> bool {
    !(b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
}

fn line_mentions_config_key(line: &str, key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    let bytes = line.as_bytes();
    let kbytes = key.as_bytes();
    let klen = kbytes.len();
    if klen > bytes.len() {
        return false;
    }
    let mut i = 0usize;
    while i + klen <= bytes.len() {
        if &bytes[i..i + klen] == kbytes {
            let left_ok = i == 0 || is_key_boundary(bytes[i - 1]);
            let right_ok = i + klen == bytes.len() || is_key_boundary(bytes[i + klen]);
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Pure audit of one note's code blocks and example sections against deleted
/// configuration keys (OT-31.10).
pub fn find_deleted_config_keys_in_note(
    path: &str,
    raw: &str,
    deleted_keys: &[String],
    replacements: &HashMap<String, String>,
) -> Vec<DeletedConfigFinding> {
    let mut findings = Vec::new();
    let segments = extract_markdown_segments(raw);
    for seg in segments {
        let in_code_block = seg.scope == SearchScope::Code;
        let in_example_heading = seg
            .heading
            .as_deref()
            .is_some_and(|h| h.to_lowercase().contains("example"));
        if !in_code_block && !in_example_heading {
            continue;
        }
        for (offset, line) in seg.text.lines().enumerate() {
            let line_no = if in_code_block {
                seg.line + 1 + offset as u32
            } else {
                seg.line + offset as u32
            };
            for key in deleted_keys {
                if line_mentions_config_key(line, key) {
                    findings.push(DeletedConfigFinding {
                        path: path.to_string(),
                        heading: seg.heading.clone(),
                        line: line_no,
                        key: key.clone(),
                        replacement: replacements.get(key).cloned(),
                        excerpt: line.trim().chars().take(160).collect(),
                        in_code_block,
                    });
                }
            }
        }
    }
    findings
}

// ---------------------------------------------------------------------------
// OT-31.11 — Compare two API documentation versions by changed fields
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct ApiFieldSpec {
    field_type: String,
    required: bool,
    description: String,
}

fn extract_api_fields(raw: &str) -> BTreeMap<(String, String), ApiFieldSpec> {
    let mut fields: BTreeMap<(String, String), ApiFieldSpec> = BTreeMap::new();
    let (_, body) = split_frontmatter(raw);
    let mut heading_stack: Vec<(usize, String)> = Vec::new();
    let mut scope_counts: HashMap<String, usize> = HashMap::new();
    let mut current_scope = "root".to_string();
    let mut open_fence: Option<(u8, usize)> = None;
    let mut fence_lang = String::new();
    let mut fence_buf: Vec<String> = Vec::new();
    let mut table_headers: Option<Vec<String>> = None;

    for line in body.lines() {
        let trimmed = line.trim();
        if open_fence.is_none() {
            let b = trimmed.as_bytes();
            if let Some(&ch) = b.first() {
                if ch == b'`' || ch == b'~' {
                    let run = b.iter().take_while(|&&x| x == ch).count();
                    if run >= 3 {
                        open_fence = Some((ch, run));
                        fence_lang = trimmed[run..].trim().to_ascii_lowercase();
                        fence_buf.clear();
                        table_headers = None;
                        continue;
                    }
                }
            }
            if trimmed.starts_with('#') {
                let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
                if (1..=6).contains(&hashes)
                    && trimmed
                        .as_bytes()
                        .get(hashes)
                        .is_some_and(|c| c.is_ascii_whitespace())
                {
                    let h = trimmed[hashes..].trim();
                    if !h.is_empty() {
                        // Maintain full heading ancestry so repeated subheadings
                        // (e.g. two endpoints each with `### Response`) get
                        // distinct, stable scope keys (OT-31.11).
                        while heading_stack.last().is_some_and(|(lvl, _)| *lvl >= hashes) {
                            heading_stack.pop();
                        }
                        heading_stack.push((hashes, h.to_string()));
                        let base_scope = heading_stack
                            .iter()
                            .map(|(_, text)| text.as_str())
                            .collect::<Vec<_>>()
                            .join(" > ");
                        let occ = scope_counts.entry(base_scope.clone()).or_insert(0);
                        *occ += 1;
                        current_scope = if *occ > 1 {
                            format!("{base_scope} (#{})", *occ)
                        } else {
                            base_scope
                        };
                        table_headers = None;
                        continue;
                    }
                }
            }
            // Markdown table parsing (`| Field | Type | Required | Description |`).
            if trimmed.starts_with('|') && trimmed.ends_with('|') {
                let cells: Vec<String> = trimmed
                    .trim_matches('|')
                    .split('|')
                    .map(|c| c.trim().trim_matches('`').to_string())
                    .collect();
                if cells.iter().all(|c| {
                    !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':' || ch == ' ')
                }) {
                    continue;
                }
                if table_headers.is_none() {
                    let lower_cells: Vec<String> = cells.iter().map(|c| c.to_lowercase()).collect();
                    if lower_cells.iter().any(|c| {
                        matches!(
                            c.as_str(),
                            "field" | "name" | "property" | "parameter" | "key"
                        )
                    }) {
                        table_headers = Some(lower_cells);
                        continue;
                    }
                } else if let Some(ref hdrs) = table_headers {
                    let col = |names: &[&str]| -> Option<String> {
                        hdrs.iter()
                            .position(|h| names.iter().any(|n| h.contains(n)))
                            .and_then(|i| cells.get(i))
                            .cloned()
                    };
                    if let Some(name) = col(&["field", "name", "property", "parameter", "key"]) {
                        if !name.is_empty() {
                            let field_type = col(&["type"]).unwrap_or_else(|| "any".into());
                            let req_raw =
                                col(&["required", "req"]).unwrap_or_default().to_lowercase();
                            let required = matches!(
                                req_raw.as_str(),
                                "yes" | "true" | "required" | "✓" | "y" | "1"
                            );
                            let description = col(&["description", "desc", "notes", "details"])
                                .unwrap_or_default();
                            fields.insert(
                                (current_scope.clone(), name),
                                ApiFieldSpec {
                                    field_type,
                                    required,
                                    description,
                                },
                            );
                        }
                    }
                }
            } else {
                table_headers = None;
            }
        } else if let Some((fch, flen)) = open_fence {
            let run = trimmed.bytes().take_while(|&b| b == fch).count();
            if run >= flen && trimmed[run..].trim().is_empty() {
                let block = fence_buf.join("\n");
                if fence_lang == "json" {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&block) {
                        collect_json_schema_fields(&current_scope, "", &val, &mut fields);
                    }
                } else if fence_lang == "yaml" || fence_lang == "yml" {
                    if let Ok(y) = serde_yaml::from_str::<serde_yaml::Value>(&block) {
                        if let Ok(val) = serde_json::to_value(y) {
                            collect_json_schema_fields(&current_scope, "", &val, &mut fields);
                        }
                    }
                }
                fence_buf.clear();
                open_fence = None;
            } else {
                fence_buf.push(line.to_string());
            }
        }
    }
    fields
}

fn json_type_label(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => "null".into(),
        serde_json::Value::Bool(_) => "boolean".into(),
        serde_json::Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                "integer".into()
            } else {
                "number".into()
            }
        }
        serde_json::Value::String(_) => "string".into(),
        serde_json::Value::Array(_) => "array".into(),
        serde_json::Value::Object(_) => "object".into(),
    }
}

fn collect_json_schema_fields(
    scope: &str,
    prefix: &str,
    val: &serde_json::Value,
    out: &mut BTreeMap<(String, String), ApiFieldSpec>,
) {
    let Some(obj) = val.as_object() else {
        return;
    };
    // OpenAPI / JSON-Schema object with `properties`.
    if let Some(props) = obj.get("properties").and_then(|v| v.as_object()) {
        let req_set: std::collections::HashSet<&str> = obj
            .get("required")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        for (k, prop) in props {
            let full = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            let ty = prop
                .get("type")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| json_type_label(prop));
            let desc = prop
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            out.insert(
                (scope.to_string(), full.clone()),
                ApiFieldSpec {
                    field_type: ty,
                    required: req_set.contains(k.as_str()),
                    description: desc,
                },
            );
            if prop.get("properties").is_some() {
                collect_json_schema_fields(scope, &full, prop, out);
            }
        }
        return;
    }
    // Concrete JSON response example object.
    for (k, v) in obj {
        let full = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        out.entry((scope.to_string(), full.clone()))
            .or_insert_with(|| ApiFieldSpec {
                field_type: json_type_label(v),
                required: true,
                description: String::new(),
            });
        if v.is_object() {
            collect_json_schema_fields(scope, &full, v, out);
        }
    }
}

/// Compare two API documentation markdown strings at the field level (OT-31.11).
pub fn diff_api_doc_markdown(before_md: &str, after_md: &str) -> ApiDocDiffReport {
    let before = extract_api_fields(before_md);
    let after = extract_api_fields(after_md);
    let mut changes = Vec::new();

    for ((scope, field), b) in &before {
        match after.get(&(scope.clone(), field.clone())) {
            None => changes.push(ApiFieldChange {
                scope: scope.clone(),
                field: field.clone(),
                kind: ApiFieldChangeKind::Removed,
                breaking: true,
                before_type: Some(b.field_type.clone()),
                after_type: None,
                before_required: Some(b.required),
                after_required: None,
                before_description: Some(b.description.clone()),
                after_description: None,
            }),
            Some(a) => {
                if !b.field_type.eq_ignore_ascii_case(&a.field_type) {
                    changes.push(ApiFieldChange {
                        scope: scope.clone(),
                        field: field.clone(),
                        kind: ApiFieldChangeKind::TypeChanged,
                        breaking: true,
                        before_type: Some(b.field_type.clone()),
                        after_type: Some(a.field_type.clone()),
                        before_required: Some(b.required),
                        after_required: Some(a.required),
                        before_description: None,
                        after_description: None,
                    });
                }
                if b.required != a.required {
                    changes.push(ApiFieldChange {
                        scope: scope.clone(),
                        field: field.clone(),
                        kind: ApiFieldChangeKind::RequiredChanged,
                        breaking: a.required && !b.required,
                        before_type: Some(b.field_type.clone()),
                        after_type: Some(a.field_type.clone()),
                        before_required: Some(b.required),
                        after_required: Some(a.required),
                        before_description: None,
                        after_description: None,
                    });
                }
                if b.description != a.description && !a.description.is_empty() {
                    changes.push(ApiFieldChange {
                        scope: scope.clone(),
                        field: field.clone(),
                        kind: ApiFieldChangeKind::DescriptionChanged,
                        breaking: false,
                        before_type: None,
                        after_type: None,
                        before_required: None,
                        after_required: None,
                        before_description: Some(b.description.clone()),
                        after_description: Some(a.description.clone()),
                    });
                }
            }
        }
    }
    for ((scope, field), a) in &after {
        if !before.contains_key(&(scope.clone(), field.clone())) {
            changes.push(ApiFieldChange {
                scope: scope.clone(),
                field: field.clone(),
                kind: ApiFieldChangeKind::Added,
                breaking: false,
                before_type: None,
                after_type: Some(a.field_type.clone()),
                before_required: None,
                after_required: Some(a.required),
                before_description: None,
                after_description: Some(a.description.clone()),
            });
        }
    }

    let breaking_count = changes.iter().filter(|c| c.breaking).count();
    let non_breaking_count = changes.len() - breaking_count;
    ApiDocDiffReport {
        breaking_count,
        non_breaking_count,
        changes,
    }
}

// ---------------------------------------------------------------------------
// OT-31.12 — Suggest shared extraction for repeated runbook sections
// ---------------------------------------------------------------------------

struct SectionSlice {
    heading: String,
    start_line: u32,
    end_line: u32,
    body: String,
}

fn extract_heading_sections(raw: &str) -> Vec<SectionSlice> {
    let (fm, body) = split_frontmatter(raw);
    let base_line = fm.map(|y| y.lines().count() as u32 + 2).unwrap_or(0);
    let mut sections: Vec<SectionSlice> = Vec::new();
    let mut current_heading: Option<(String, u32)> = None;
    let mut buf: Vec<String> = Vec::new();
    let mut in_fence = false;

    for (idx, line) in body.lines().enumerate() {
        let line_no = base_line + idx as u32 + 1;
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
        }
        if !in_fence && (trimmed.starts_with("## ") || trimmed.starts_with("### ")) {
            if let Some((h, start)) = current_heading.take() {
                sections.push(SectionSlice {
                    heading: h,
                    start_line: start,
                    end_line: line_no.saturating_sub(1),
                    body: buf.join("\n"),
                });
                buf.clear();
            }
            let h = trimmed.trim_start_matches('#').trim().to_string();
            current_heading = Some((h, line_no));
            continue;
        }
        if current_heading.is_some() {
            buf.push(line.to_string());
        }
    }
    if let Some((h, start)) = current_heading {
        let end_line = base_line + body.lines().count() as u32;
        sections.push(SectionSlice {
            heading: h,
            start_line: start,
            end_line,
            body: buf.join("\n"),
        });
    }
    sections
}

fn normalize_section_for_fingerprint(body: &str) -> String {
    body.lines()
        .map(|l| {
            l.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn slugify_heading(s: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// Pure detector for repeated sections across notes (OT-31.12).
pub fn find_repeated_runbook_sections(
    notes: &[(String, String)],
    min_chars: usize,
) -> Vec<SharedExtractionSuggestion> {
    let mut buckets: HashMap<String, (String, String, Vec<RepeatedSectionOccurrence>)> =
        HashMap::new();
    for (path, raw) in notes {
        for sec in extract_heading_sections(raw) {
            let norm = normalize_section_for_fingerprint(&sec.body);
            if norm.len() < min_chars {
                continue;
            }
            let hash = hex::encode(Sha256::digest(norm.as_bytes()));
            let fp = hash[..12].to_string();
            let entry = buckets
                .entry(fp)
                .or_insert_with(|| (sec.heading.clone(), sec.body.trim().to_string(), Vec::new()));
            entry.2.push(RepeatedSectionOccurrence {
                path: path.clone(),
                heading: sec.heading,
                start_line: sec.start_line,
                end_line: sec.end_line,
            });
        }
    }
    let mut suggestions: Vec<SharedExtractionSuggestion> = buckets
        .into_iter()
        .filter_map(|(fp, (heading, body, occs))| {
            // Require repetition across at least two distinct notes.
            let unique_notes: std::collections::HashSet<&str> =
                occs.iter().map(|o| o.path.as_str()).collect();
            if unique_notes.len() < 2 {
                return None;
            }
            let slug = slugify_heading(&heading);
            let slug = if slug.is_empty() { fp.clone() } else { slug };
            let shared_path = format!("runbooks/shared/{slug}.md");
            let embed = format!("![[runbooks/shared/{slug}]]");
            let lines = body.lines().count().max(1);
            let saved_lines = lines * (occs.len().saturating_sub(1));
            Some(SharedExtractionSuggestion {
                fingerprint: fp,
                heading,
                suggested_shared_path: shared_path,
                suggested_embed: embed,
                occurrences: occs,
                saved_lines,
                preview: body.chars().take(200).collect(),
            })
        })
        .collect();
    suggestions.sort_by(|a, b| {
        b.saved_lines
            .cmp(&a.saved_lines)
            .then_with(|| a.suggested_shared_path.cmp(&b.suggested_shared_path))
    });
    suggestions
}

// ---------------------------------------------------------------------------
// OT-31.13 — Validate relative asset links before exporting notes
// ---------------------------------------------------------------------------

fn is_external_url(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("data:")
        || lower.starts_with("otto://")
        || lower.starts_with('#')
}

fn is_asset_link(kind: &str, raw_target: &str) -> bool {
    if kind == "embed" {
        return true;
    }
    let clean = raw_target
        .split('#')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("")
        .trim();
    if clean.is_empty() || is_external_url(clean) {
        return false;
    }
    let base = clean.rsplit('/').next().unwrap_or(clean);
    base.contains('.') && !crate::scan::is_markdown_path(base)
}

fn find_line_for_raw(raw: &str, needle: &str) -> u32 {
    for (idx, line) in raw.lines().enumerate() {
        if line.contains(needle) {
            return idx as u32 + 1;
        }
    }
    1
}

/// Validate relative asset links across `paths` against `vault_root` (OT-31.13).
pub fn validate_relative_assets_on_disk(
    vault_root: &Path,
    paths: &[String],
    all_vault_files: &[String],
) -> ExportAssetValidationReport {
    let ix = ResolveIndex::new(all_vault_files.iter().cloned());
    let mut resolved_assets = Vec::new();
    let mut broken_assets = Vec::new();

    for note_path in paths {
        let abs_note = vault_root.join(note_path);
        let Ok(raw) = std::fs::read_to_string(&abs_note) else {
            broken_assets.push(AssetLinkCheck {
                source_path: note_path.clone(),
                line: 1,
                raw_link: note_path.clone(),
                resolved_path: None,
                exists: false,
                error: Some("source note not found on disk".into()),
            });
            continue;
        };
        let parsed = parse_note(&raw);
        let note_dir = note_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        for link in parsed.links {
            if !is_asset_link(&link.kind, &link.raw_target) {
                continue;
            }
            let decoded = percent_decode(
                link.raw_target
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .split('?')
                    .next()
                    .unwrap_or("")
                    .trim(),
            );
            let line = find_line_for_raw(&raw, &link.raw_target);
            if (decoded.starts_with("../") || decoded.contains("/../") || decoded == "..")
                && join_normalize(note_dir, &decoded).is_none()
            {
                broken_assets.push(AssetLinkCheck {
                    source_path: note_path.clone(),
                    line,
                    raw_link: link.raw_target,
                    resolved_path: None,
                    exists: false,
                    error: Some("relative asset path escapes vault root".into()),
                });
                continue;
            }
            // Standard Markdown links (`kind == "md"`, including `![alt](path)`
            // and `[text](path)`) resolve STRICTLY relative to the source note's
            // directory (or vault root if `/`-prefixed) — never via global
            // basename fallback (OT-31.13). Wiki embeds (`![[...]]`) keep wiki
            // lookup rules via `ResolveIndex`.
            let indexed = if link.kind == "md" {
                None
            } else {
                ix.resolve(note_path, &decoded)
            };
            let resolved = indexed.or_else(|| {
                let relative = match decoded.strip_prefix('/') {
                    Some(stripped) => Some(stripped.to_owned()),
                    None => join_normalize(note_dir, &decoded),
                };
                relative.filter(|path| vault_root.join(path).is_file())
            });
            match resolved {
                Some(rel) if vault_root.join(&rel).is_file() => {
                    resolved_assets.push(AssetLinkCheck {
                        source_path: note_path.clone(),
                        line,
                        raw_link: link.raw_target,
                        resolved_path: Some(rel),
                        exists: true,
                        error: None,
                    });
                }
                _ => {
                    broken_assets.push(AssetLinkCheck {
                        source_path: note_path.clone(),
                        line,
                        raw_link: link.raw_target.clone(),
                        resolved_path: join_normalize(note_dir, &decoded),
                        exists: false,
                        error: Some(format!("missing asset target: {decoded}")),
                    });
                }
            }
        }
    }

    ExportAssetValidationReport {
        export_ready: broken_assets.is_empty(),
        checked_notes: paths.len(),
        resolved_assets,
        broken_assets,
    }
}

impl VaultEngine {
    /// OT-31.09 — Trace every paragraph of a note to its source revision.
    pub async fn trace_paragraph_revisions(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        path: &str,
    ) -> Result<Vec<ParagraphProvenance>> {
        let note = self.note(ws, id, path).await?;
        Ok(trace_note_paragraph_revisions(&note.raw))
    }

    /// OT-31.10 — Flag examples referring to deleted configuration keys across
    /// the vault.
    pub async fn audit_deleted_config_keys(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &ConfigKeyAuditReq,
    ) -> Result<ConfigKeyAuditReport> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let notes = self.store().all_note_frontmatters(id).await?;
        let root = v.root_path.clone();
        let deleted = req.deleted_keys.clone();
        let replacements = req.replacements.clone();
        let prefix = req
            .path_prefix
            .as_deref()
            .map(|p| p.trim_start_matches('/').to_string())
            .filter(|p| !p.is_empty());

        tokio::task::spawn_blocking(move || {
            let mut checked_notes = 0usize;
            let mut findings = Vec::new();
            for (path, _, _, reserved) in notes {
                if reserved {
                    continue;
                }
                if let Some(ref pfx) = prefix {
                    if !path.starts_with(pfx) {
                        continue;
                    }
                }
                let Ok(raw) = std::fs::read_to_string(Path::new(&root).join(&path)) else {
                    continue;
                };
                checked_notes += 1;
                findings.extend(find_deleted_config_keys_in_note(
                    &path,
                    &raw,
                    &deleted,
                    &replacements,
                ));
            }
            ConfigKeyAuditReport {
                checked_notes,
                findings,
            }
        })
        .await
        .map_err(|e| Error::Internal(format!("config key audit task: {e}")))
    }

    /// OT-31.11 — Compare two API documentation versions by changed fields.
    pub async fn compare_api_doc_versions(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &ApiDocDiffReq,
    ) -> Result<ApiDocDiffReport> {
        let before_md = match (&req.before_content, &req.before_path) {
            (Some(c), _) => c.clone(),
            (None, Some(p)) => self.note(ws, id, p).await?.raw,
            (None, None) => {
                return Err(Error::Invalid(
                    "provide `before_path` or `before_content`".into(),
                ))
            }
        };
        let after_md = match (&req.after_content, &req.after_path) {
            (Some(c), _) => c.clone(),
            (None, Some(p)) => self.note(ws, id, p).await?.raw,
            (None, None) => {
                return Err(Error::Invalid(
                    "provide `after_path` or `after_content`".into(),
                ))
            }
        };
        Ok(diff_api_doc_markdown(&before_md, &after_md))
    }

    /// OT-31.12 — Suggest shared partial extractions for repeated runbook sections.
    pub async fn suggest_shared_runbook_extractions(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
    ) -> Result<Vec<SharedExtractionSuggestion>> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let notes = self.store().all_note_frontmatters(id).await?;
        let root = v.root_path.clone();

        tokio::task::spawn_blocking(move || {
            let mut loaded = Vec::new();
            for (path, _, _, reserved) in notes {
                if reserved {
                    continue;
                }
                if let Ok(raw) = std::fs::read_to_string(Path::new(&root).join(&path)) {
                    loaded.push((path, raw));
                }
            }
            find_repeated_runbook_sections(&loaded, 40)
        })
        .await
        .map_err(|e| Error::Internal(format!("runbook dedup task: {e}")))
    }

    /// OT-31.13 — Validate relative asset links across selected notes before export.
    pub async fn validate_export_assets(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &ValidateExportAssetsReq,
    ) -> Result<ExportAssetValidationReport> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let mut checked_paths = Vec::with_capacity(req.paths.len());
        for p in &req.paths {
            checked_paths.push(Self::check_rel(p)?);
        }
        let notes = self.store().all_note_frontmatters(id).await?;
        let files = self.store().file_sigs(id).await?;
        let root = v.root_path.clone();

        tokio::task::spawn_blocking(move || {
            let mut all_paths: Vec<String> = notes.into_iter().map(|(p, _, _, _)| p).collect();
            all_paths.extend(files.into_iter().map(|(p, _, _)| p));
            validate_relative_assets_on_disk(Path::new(&root), &checked_paths, &all_paths)
        })
        .await
        .map_err(|e| Error::Internal(format!("validate export assets task: {e}")))
    }
}
