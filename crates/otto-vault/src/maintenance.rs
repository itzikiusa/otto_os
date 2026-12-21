//! Note maintenance, template upgrades, frontmatter repairs, reviewer
//! disagreements, and targeted single-section retries:
//! - OT-31.14: Keep handwritten annotations across template upgrades.
//! - OT-31.15: Preview automatic frontmatter repairs before saving.
//! - OT-31.21: Collect outstanding reviewer disagreements by document.
//! - OT-31.22: Allow documentation retries for one failed section.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use chrono::{SecondsFormat, Utc};
use otto_core::{Error, Result};

use crate::engine::VaultEngine;
use crate::parse::{derive_title, parse_note, split_frontmatter};
use crate::types::{
    DocumentDisagreements, FrontmatterRepairChange, FrontmatterRepairPreview, FrontmatterRepairReq,
    NoteMeta, PreservedAnnotation, RetrySectionReq, RetrySectionResp, ReviewerDisagreement,
    TemplateUpgradeReq, TemplateUpgradeResp,
};

// ---------------------------------------------------------------------------
// Fence-aware Markdown helpers shared by OT-31.14 / OT-31.21 / OT-31.22
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct FenceState {
    ch: u8,
    len: usize,
}

fn update_fence(trimmed: &str, state: &mut Option<FenceState>) -> bool {
    if let Some(f) = *state {
        let run = trimmed.bytes().take_while(|&b| b == f.ch).count();
        if run >= f.len && trimmed[run..].trim().is_empty() {
            *state = None;
            return true;
        }
        return false;
    }
    let Some(&ch) = trimmed.as_bytes().first() else {
        return false;
    };
    if ch == b'`' || ch == b'~' {
        let run = trimmed.bytes().take_while(|&b| b == ch).count();
        if run >= 3 {
            *state = Some(FenceState { ch, len: run });
            return true;
        }
    }
    false
}

fn parse_atx_heading(trimmed: &str) -> Option<(usize, &str)> {
    if !trimmed.starts_with('#') {
        return None;
    }
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    Some((hashes, rest.trim()))
}

/// Parse HTML comment attributes like `reviewer="alice" status='resolved'`
/// into lowercased key -> unquoted value pairs.
fn parse_comment_attrs(inner: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = inner.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let key = &inner[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1; // skip '='
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let slice = &inner[val_start..i];
            if i < bytes.len() {
                i += 1; // closing quote
            }
            slice.to_string()
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            inner[val_start..i].to_string()
        };
        if !key.is_empty() {
            out.push((key.to_ascii_lowercase(), val));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// OT-31.14 — Keep handwritten annotations across template upgrades
// ---------------------------------------------------------------------------

/// Extract all handwritten annotations from an existing note:
/// 1. Explicit annotation blocks: `<!-- otto:annotation:start [id] --> ... <!-- otto:annotation:end -->`
/// 2. Callout annotations: `> [!annotation]` / `> [!handwritten]`
/// 3. Dedicated `## Handwritten Annotations` / `## Author Notes` sections
///
/// Strictly fence-aware so `# comment` lines inside fenced code examples never
/// truncate an annotation section (OT-31.14).
pub fn extract_handwritten_annotations(raw: &str) -> Vec<PreservedAnnotation> {
    let (_, body) = split_frontmatter(raw);
    let lines: Vec<&str> = body.lines().collect();
    let mut out = Vec::new();
    let mut current_section: Option<String> = None;
    let mut fence: Option<FenceState> = None;
    let mut i = 0usize;
    let mut seq = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if update_fence(trimmed, &mut fence) || fence.is_some() {
            i += 1;
            continue;
        }
        if let Some((hashes, heading_str)) = parse_atx_heading(trimmed) {
            let heading = heading_str.to_string();
            let lower = heading.to_lowercase();
            if lower == "handwritten annotations" || lower == "author notes" {
                let start = i + 1;
                i += 1;
                let mut inner_fence: Option<FenceState> = None;
                while i < lines.len() {
                    let t = lines[i].trim();
                    if update_fence(t, &mut inner_fence) || inner_fence.is_some() {
                        i += 1;
                        continue;
                    }
                    if let Some((h, _)) = parse_atx_heading(t) {
                        if h <= hashes {
                            break;
                        }
                    }
                    i += 1;
                }
                let block = lines[start..i].join("\n").trim().to_string();
                if !block.is_empty() {
                    seq += 1;
                    out.push(PreservedAnnotation {
                        id: format!("section-{seq}"),
                        section: Some(heading.clone()),
                        content: block,
                        placement: "section".into(),
                    });
                }
                continue;
            }
            current_section = Some(heading);
            i += 1;
            continue;
        }

        // Explicit fenced comment block: <!-- otto:annotation:start [id] -->
        let lower = trimmed.to_lowercase();
        if lower.starts_with("<!-- otto:annotation:start") {
            let id_part = trimmed
                .trim_start_matches("<!--")
                .trim_end_matches("-->")
                .trim()
                .strip_prefix("otto:annotation:start")
                .unwrap_or("")
                .trim()
                .to_string();
            let start = i;
            i += 1;
            while i < lines.len() && !lines[i].to_lowercase().contains("<!-- otto:annotation:end") {
                i += 1;
            }
            if i < lines.len() {
                i += 1; // include closing comment
            }
            seq += 1;
            out.push(PreservedAnnotation {
                id: if id_part.is_empty() {
                    format!("annotation-{seq}")
                } else {
                    id_part
                },
                section: current_section.clone(),
                content: lines[start..i].join("\n"),
                placement: "inline".into(),
            });
            continue;
        }

        // Obsidian callout annotation: > [!annotation] / > [!handwritten]
        if lower.starts_with("> [!annotation]") || lower.starts_with("> [!handwritten]") {
            let start = i;
            i += 1;
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                i += 1;
            }
            seq += 1;
            out.push(PreservedAnnotation {
                id: format!("callout-{seq}"),
                section: current_section.clone(),
                content: lines[start..i].join("\n"),
                placement: "callout".into(),
            });
            continue;
        }

        i += 1;
    }
    out
}

/// Apply `new_template` over `existing_raw` while preserving every handwritten
/// annotation in its matching section (or appending a preserved
/// `## Handwritten Annotations` section if its section was removed) (OT-31.14).
pub fn apply_template_preserving_annotations(
    existing_raw: &str,
    new_template: &str,
) -> (String, Vec<PreservedAnnotation>) {
    let mut annotations = extract_handwritten_annotations(existing_raw);
    if annotations.is_empty() {
        return (new_template.to_string(), annotations);
    }

    let (tpl_fm, tpl_body) = split_frontmatter(new_template);
    let fm_prefix = tpl_fm
        .map(|_| &new_template[..new_template.len() - tpl_body.len()])
        .unwrap_or("");

    // Split template body into fence-aware heading-indexed sections so matching
    // annotations re-attach directly into their original heading.
    let mut blocks: Vec<(Option<String>, Vec<String>)> = Vec::new();
    let mut cur_heading: Option<String> = None;
    let mut cur_lines: Vec<String> = Vec::new();
    let mut tpl_fence: Option<FenceState> = None;
    for line in tpl_body.lines() {
        let trimmed = line.trim_start();
        let toggled = update_fence(trimmed.trim(), &mut tpl_fence);
        if !toggled && tpl_fence.is_none() {
            if let Some((_, heading_str)) = parse_atx_heading(trimmed) {
                if cur_heading.is_some() || !cur_lines.is_empty() {
                    blocks.push((cur_heading.take(), std::mem::take(&mut cur_lines)));
                }
                cur_heading = Some(heading_str.to_string());
                cur_lines.push(line.to_string());
                continue;
            }
        }
        cur_lines.push(line.to_string());
    }
    if cur_heading.is_some() || !cur_lines.is_empty() {
        blocks.push((cur_heading, cur_lines));
    }

    let mut fallback: Vec<PreservedAnnotation> = Vec::new();
    for ann in &mut annotations {
        if let Some(ref sec) = ann.section {
            if let Some((_, lines)) = blocks.iter_mut().find(|(h, _)| {
                h.as_deref()
                    .is_some_and(|heading| heading.eq_ignore_ascii_case(sec))
            }) {
                if !lines.last().is_some_and(|l| l.is_empty()) {
                    lines.push(String::new());
                }
                lines.push(ann.content.clone());
                ann.placement = format!("matched-section:{sec}");
                continue;
            }
        }
        ann.placement = "preserved-section".into();
        fallback.push(ann.clone());
    }

    let mut rebuilt = String::from(fm_prefix);
    for (idx, (_, lines)) in blocks.into_iter().enumerate() {
        if idx > 0 && !rebuilt.ends_with("\n\n") && !rebuilt.is_empty() {
            if !rebuilt.ends_with('\n') {
                rebuilt.push('\n');
            }
            rebuilt.push('\n');
        }
        rebuilt.push_str(&lines.join("\n"));
        rebuilt.push('\n');
    }

    if !fallback.is_empty() {
        if !rebuilt.ends_with("\n\n") {
            if !rebuilt.ends_with('\n') {
                rebuilt.push('\n');
            }
            rebuilt.push('\n');
        }
        rebuilt.push_str("## Handwritten Annotations\n\n");
        for ann in fallback {
            rebuilt.push_str(&ann.content);
            rebuilt.push_str("\n\n");
        }
    }

    (rebuilt, annotations)
}

// ---------------------------------------------------------------------------
// OT-31.15 — Preview automatic frontmatter repairs before saving
// ---------------------------------------------------------------------------

/// Compute deterministic, non-destructive frontmatter repairs without modifying
/// the note body or removing any unknown user frontmatter fields, honoring OKF
/// reserved-note rules (`okf.rs` E3): directory `index.md` and `log.md` stay
/// free of frontmatter, and root `index.md` may only carry `okf_version`
/// (OT-31.15).
pub fn compute_frontmatter_repair_preview(
    path: &str,
    raw: &str,
    now_iso: &str,
) -> FrontmatterRepairPreview {
    let parsed = parse_note(raw);
    let (yaml_opt, body) = split_frontmatter(raw);
    let mut changes: Vec<FrontmatterRepairChange> = Vec::new();

    let norm_path = path.trim().replace('\\', "/");
    let clean_path = norm_path.trim_start_matches("./").trim_start_matches('/');
    let base = clean_path.rsplit('/').next().unwrap_or(clean_path);
    let is_index = base.eq_ignore_ascii_case("index.md");
    let is_log = base.eq_ignore_ascii_case("log.md");
    let is_root_index = is_index && !clean_path.contains('/');

    if is_index || is_log {
        if let Some(y) = yaml_opt {
            if is_root_index {
                // Root `index.md` may only carry `okf_version` (OKF E3).
                let okf_version = if !parsed.parse_error {
                    serde_yaml::from_str::<serde_yaml::Mapping>(y)
                        .ok()
                        .map(|m| {
                            let has_only_okf = m.keys().all(|k| k.as_str() == Some("okf_version"));
                            let ver = m.get("okf_version").cloned();
                            (has_only_okf, ver)
                        })
                } else {
                    None
                };
                match okf_version {
                    Some((true, _)) => {
                        return FrontmatterRepairPreview {
                            path: path.to_string(),
                            needs_repair: false,
                            changes: Vec::new(),
                            repaired_content: raw.to_string(),
                            body_intact: true,
                        };
                    }
                    Some((false, Some(ver))) => {
                        let mut only = serde_yaml::Mapping::new();
                        only.insert(serde_yaml::Value::String("okf_version".into()), ver);
                        let yaml_str = serde_yaml::to_string(&serde_yaml::Value::Mapping(only))
                            .unwrap_or_default()
                            .trim_start_matches("---\n")
                            .to_string();
                        changes.push(FrontmatterRepairChange {
                            field: "frontmatter".into(),
                            action: "restrict_root_index".into(),
                            before: Some(y.trim().chars().take(120).collect()),
                            after: "okf_version only".into(),
                            reason: "root index.md frontmatter may only carry okf_version (E3)"
                                .into(),
                        });
                        let repaired_content = format!("---\n{yaml_str}---\n{body}");
                        let body_intact = split_frontmatter(&repaired_content).1 == body;
                        return FrontmatterRepairPreview {
                            path: path.to_string(),
                            needs_repair: true,
                            changes,
                            repaired_content,
                            body_intact,
                        };
                    }
                    _ => {
                        changes.push(FrontmatterRepairChange {
                            field: "frontmatter".into(),
                            action: "remove_block".into(),
                            before: Some(y.trim().chars().take(120).collect()),
                            after: "(removed)".into(),
                            reason: "root index.md frontmatter may only carry okf_version (E3)"
                                .into(),
                        });
                        return FrontmatterRepairPreview {
                            path: path.to_string(),
                            needs_repair: true,
                            changes,
                            repaired_content: body.to_string(),
                            body_intact: true,
                        };
                    }
                }
            }
            // Subdirectory `index.md` or any `log.md`: must have NO frontmatter (E3).
            changes.push(FrontmatterRepairChange {
                field: "frontmatter".into(),
                action: "remove_block".into(),
                before: Some(y.trim().chars().take(120).collect()),
                after: "(removed)".into(),
                reason: if is_index {
                    "directory index.md must not have frontmatter (E3)".into()
                } else {
                    "log.md must not have frontmatter (E3)".into()
                },
            });
            return FrontmatterRepairPreview {
                path: path.to_string(),
                needs_repair: true,
                changes,
                repaired_content: body.to_string(),
                body_intact: true,
            };
        }
        // Reserved note already has no frontmatter: clean!
        return FrontmatterRepairPreview {
            path: path.to_string(),
            needs_repair: false,
            changes: Vec::new(),
            repaired_content: raw.to_string(),
            body_intact: true,
        };
    }

    let mut map = match yaml_opt {
        Some(y) if !parsed.parse_error => {
            serde_yaml::from_str::<serde_yaml::Mapping>(y).unwrap_or_default()
        }
        Some(y) => {
            changes.push(FrontmatterRepairChange {
                field: "frontmatter".into(),
                action: "repair_yaml".into(),
                before: Some(y.trim().chars().take(120).collect()),
                after: "reconstructed valid YAML mapping".into(),
                reason: "frontmatter block had invalid YAML syntax".into(),
            });
            // Salvage simple `key: value` lines from broken YAML so user fields survive.
            let mut salvaged = serde_yaml::Mapping::new();
            for line in y.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let k = k.trim();
                    let v = v.trim();
                    if !k.is_empty() && !k.starts_with('#') {
                        salvaged.insert(
                            serde_yaml::Value::String(k.to_string()),
                            serde_yaml::Value::String(
                                v.trim_matches('"').trim_matches('\'').to_string(),
                            ),
                        );
                    }
                }
            }
            salvaged
        }
        None => {
            changes.push(FrontmatterRepairChange {
                field: "frontmatter".into(),
                action: "add_block".into(),
                before: None,
                after: "--- YAML frontmatter ---".into(),
                reason: "OKF notes require a YAML frontmatter header (E1)".into(),
            });
            serde_yaml::Mapping::new()
        }
    };

    let get_str = |m: &serde_yaml::Mapping, key: &str| -> Option<String> {
        m.get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };

    // 1. Required `type` (E2).
    if get_str(&map, "type").is_none() {
        let inferred = if path.to_lowercase().contains("runbook") {
            "Runbook"
        } else if path.to_lowercase().contains("adr") || path.to_lowercase().contains("decision") {
            "Decision"
        } else {
            "Concept"
        };
        map.insert(
            serde_yaml::Value::String("type".into()),
            serde_yaml::Value::String(inferred.into()),
        );
        changes.push(FrontmatterRepairChange {
            field: "type".into(),
            action: "add".into(),
            before: None,
            after: inferred.into(),
            reason: "missing required OKF `type` field (E2)".into(),
        });
    }

    // 2. Recommended `title` (W1).
    if get_str(&map, "title").is_none() {
        let derived = derive_title(&parsed, path);
        map.insert(
            serde_yaml::Value::String("title".into()),
            serde_yaml::Value::String(derived.clone()),
        );
        changes.push(FrontmatterRepairChange {
            field: "title".into(),
            action: "add".into(),
            before: None,
            after: derived,
            reason: "missing recommended `title` field (W1)".into(),
        });
    }

    // 3. Recommended `description` (W1).
    if get_str(&map, "description").is_none() {
        let first_prose = body
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("```"))
            .unwrap_or("Document summary");
        let desc: String = first_prose.chars().take(120).collect();
        map.insert(
            serde_yaml::Value::String("description".into()),
            serde_yaml::Value::String(desc.clone()),
        );
        changes.push(FrontmatterRepairChange {
            field: "description".into(),
            action: "add".into(),
            before: None,
            after: desc,
            reason: "missing recommended `description` field (W1)".into(),
        });
    }

    // 4. Timestamp / `generated.at` (W3).
    let has_gen_at = map
        .get("generated")
        .and_then(|v| v.as_mapping())
        .and_then(|g| g.get("at"))
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());
    let has_ts = get_str(&map, "timestamp").is_some();
    if !has_gen_at && !has_ts {
        map.insert(
            serde_yaml::Value::String("timestamp".into()),
            serde_yaml::Value::String(now_iso.into()),
        );
        changes.push(FrontmatterRepairChange {
            field: "timestamp".into(),
            action: "add".into(),
            before: None,
            after: now_iso.into(),
            reason: "missing content-change timestamp (W3)".into(),
        });
    }

    // 5. Normalize invalid lifecycle `status`.
    if let Some(status) = get_str(&map, "status") {
        let lower = status.to_lowercase();
        let canonical = match lower.as_str() {
            "draft" | "stable" | "deprecated" => None,
            "active" | "published" | "current" => Some("stable"),
            "wip" | "in-progress" | "todo" => Some("draft"),
            "archived" | "obsolete" | "superseded" => Some("deprecated"),
            _ => Some("draft"),
        };
        if let Some(fixed) = canonical {
            map.insert(
                serde_yaml::Value::String("status".into()),
                serde_yaml::Value::String(fixed.into()),
            );
            changes.push(FrontmatterRepairChange {
                field: "status".into(),
                action: "normalize".into(),
                before: Some(status),
                after: fixed.into(),
                reason: "normalized lifecycle `status` to OKF taxonomy (draft|stable|deprecated)"
                    .into(),
            });
        }
    }

    // 6. Deduplicate tags if present.
    if let Some(serde_yaml::Value::Sequence(tags)) = map.get("tags").cloned() {
        let mut seen = HashSet::new();
        let mut deduped = Vec::new();
        for t in &tags {
            let s = t
                .as_str()
                .unwrap_or("")
                .trim()
                .trim_start_matches('#')
                .to_string();
            if !s.is_empty() && seen.insert(s.to_lowercase()) {
                deduped.push(serde_yaml::Value::String(s));
            }
        }
        if deduped.len() != tags.len() {
            map.insert(
                serde_yaml::Value::String("tags".into()),
                serde_yaml::Value::Sequence(deduped.clone()),
            );
            changes.push(FrontmatterRepairChange {
                field: "tags".into(),
                action: "deduplicate".into(),
                before: Some(format!("{} entries", tags.len())),
                after: format!("{} unique entries", deduped.len()),
                reason: "removed duplicate or leading-`#` tag entries".into(),
            });
        }
    }

    let needs_repair = !changes.is_empty();
    let repaired_content = if needs_repair {
        let yaml_str = serde_yaml::to_string(&serde_yaml::Value::Mapping(map))
            .unwrap_or_default()
            .trim_start_matches("---\n")
            .to_string();
        let body_part = if yaml_opt.is_some() { body } else { raw };
        format!("---\n{yaml_str}---\n{body_part}")
    } else {
        raw.to_string()
    };

    let body_intact = {
        let (_, after_body) = split_frontmatter(&repaired_content);
        let expected_body = if yaml_opt.is_some() { body } else { raw };
        after_body == expected_body
    };

    FrontmatterRepairPreview {
        path: path.to_string(),
        needs_repair,
        changes,
        repaired_content,
        body_intact,
    }
}

// ---------------------------------------------------------------------------
// OT-31.21 — Collect outstanding reviewer disagreements by document
// ---------------------------------------------------------------------------

/// Extract open reviewer disagreements from a single note's frontmatter and
/// inline markdown annotations (OT-31.21).
pub fn extract_note_disagreements(path: &str, raw: &str) -> Vec<ReviewerDisagreement> {
    let parsed = parse_note(raw);
    let mut out = Vec::new();
    let mut seq = 0usize;

    // 1. Frontmatter `review_disagreements[]` / `reviews[]`
    for key in ["review_disagreements", "disagreements", "reviews"] {
        if let Some(items) = parsed.frontmatter.get(key).and_then(|v| v.as_array()) {
            for item in items {
                let status = item
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("open")
                    .to_lowercase();
                let resolved = item
                    .get("resolved")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(matches!(status.as_str(), "resolved" | "closed" | "agreed"));
                let kind = item
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("disagreement")
                    .to_lowercase();
                if key == "reviews" && kind != "disagreement" && status != "disputed" {
                    continue;
                }
                if resolved {
                    continue;
                }
                seq += 1;
                let reviewers: Vec<String> = item
                    .get("reviewers")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_else(|| {
                        item.get("reviewer")
                            .and_then(|v| v.as_str())
                            .map(|s| vec![s.to_string()])
                            .unwrap_or_default()
                    });
                let summary = item
                    .get("summary")
                    .or_else(|| item.get("claim"))
                    .or_else(|| item.get("note"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Unresolved reviewer disagreement")
                    .to_string();
                let section = item
                    .get("section")
                    .or_else(|| item.get("heading"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let id = item
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("fm-{seq}"));
                out.push(ReviewerDisagreement {
                    id,
                    path: path.to_string(),
                    section,
                    reviewers,
                    summary,
                    source: "frontmatter".into(),
                    resolved: false,
                });
            }
        }
    }

    // 2. Inline comment markers (`<!-- review:disagreement ... -->`) & callouts (`> [!disagreement]`)
    let (_, body) = split_frontmatter(raw);
    let mut current_heading: Option<String> = None;
    let mut fence: Option<FenceState> = None;
    for line in body.lines() {
        let trimmed = line.trim();
        if update_fence(trimmed, &mut fence) || fence.is_some() {
            continue;
        }
        if let Some((_, heading_str)) = parse_atx_heading(trimmed) {
            if !heading_str.is_empty() {
                current_heading = Some(heading_str.to_string());
            }
        }
        let lower = trimmed.to_lowercase();
        if let Some(start_pos) = lower.find("<!-- review:disagreement") {
            let after = &trimmed[start_pos + 4..];
            let comment_body = after
                .find("-->")
                .map(|end| &after[..end])
                .unwrap_or(after)
                .trim();
            let attrs = parse_comment_attrs(comment_body);
            let is_resolved = attrs.iter().any(|(k, v)| {
                let vl = v.trim().to_ascii_lowercase();
                (k == "status" && matches!(vl.as_str(), "resolved" | "closed" | "agreed"))
                    || (k == "resolved" && matches!(vl.as_str(), "true" | "yes" | "1"))
            });
            if is_resolved {
                continue;
            }
            seq += 1;
            let mut reviewers = Vec::new();
            for (k, v) in &attrs {
                if k == "reviewer" || k == "reviewers" {
                    reviewers.extend(
                        v.split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string),
                    );
                }
            }
            out.push(ReviewerDisagreement {
                id: format!("inline-{seq}"),
                path: path.to_string(),
                section: current_heading.clone(),
                reviewers,
                summary: comment_body.to_string(),
                source: "inline".into(),
                resolved: false,
            });
        } else if lower.starts_with("> [!disagreement]")
            || lower.starts_with("> [!review-disagreement]")
        {
            seq += 1;
            let summary = trimmed
                .split_once(']')
                .map(|(_, rest)| rest.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("Reviewer disagreement")
                .to_string();
            out.push(ReviewerDisagreement {
                id: format!("callout-{seq}"),
                path: path.to_string(),
                section: current_heading.clone(),
                reviewers: Vec::new(),
                summary,
                source: "callout".into(),
                resolved: false,
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------
// OT-31.22 — Allow documentation retries for one failed section
// ---------------------------------------------------------------------------

struct SectionEntry {
    line_idx: usize,
    end_idx: usize,
    level: usize,
    heading: String,
    ancestry_path: String,
    occurrence: usize,
}

/// Replace ONLY the unambiguous target heading section in `raw` with
/// `replacement_body`, keeping frontmatter and every other section untouched
/// byte-for-byte (OT-31.22).
///
/// Target syntax accepted:
/// - Unique bare heading name (e.g. `Error Codes`)
/// - Full heading ancestry path (e.g. `Endpoint B > Response`)
/// - Optional 1-based occurrence suffix (`Response#2` or `Endpoint B > Response#1`)
/// - Optional explicit 0-based `section_index`
///
/// Ambiguous bare headings that match more than one section are rejected BEFORE
/// writing so the wrong section is never silently overwritten.
pub fn replace_single_section(
    raw: &str,
    target_heading: &str,
    replacement_body: &str,
) -> Result<(String, Vec<String>)> {
    replace_single_section_indexed(raw, target_heading, replacement_body, None)
}

pub fn replace_single_section_indexed(
    raw: &str,
    target_heading: &str,
    replacement_body: &str,
    section_index: Option<usize>,
) -> Result<(String, Vec<String>)> {
    let (fm, body) = split_frontmatter(raw);
    let fm_prefix = fm.map(|_| &raw[..raw.len() - body.len()]).unwrap_or("");
    let target_trim = target_heading.trim();
    if target_trim.is_empty() && section_index.is_none() {
        return Err(Error::Invalid("target heading must not be empty".into()));
    }

    // Preserve exact line slices (including `\n` / `\r\n`) so untouched
    // sections remain strictly byte-identical.
    let raw_lines: Vec<&str> = body.split_inclusive('\n').collect();
    let mut sections: Vec<SectionEntry> = Vec::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut path_counts: std::collections::HashMap<String, usize> = Default::default();
    let mut fence: Option<FenceState> = None;

    for (i, line) in raw_lines.iter().enumerate() {
        let trimmed = line.trim();
        if update_fence(trimmed, &mut fence) || fence.is_some() {
            continue;
        }
        if let Some((hashes, heading_str)) = parse_atx_heading(trimmed) {
            if heading_str.is_empty() {
                continue;
            }
            while stack.last().is_some_and(|(lvl, _)| *lvl >= hashes) {
                stack.pop();
            }
            stack.push((hashes, heading_str.to_string()));
            let ancestry_path = stack
                .iter()
                .map(|(_, h)| h.as_str())
                .collect::<Vec<_>>()
                .join(" > ");
            let occ = path_counts.entry(ancestry_path.to_lowercase()).or_insert(0);
            *occ += 1;
            sections.push(SectionEntry {
                line_idx: i,
                end_idx: raw_lines.len(),
                level: hashes,
                heading: heading_str.to_string(),
                ancestry_path,
                occurrence: *occ,
            });
        }
    }

    // Compute each section's exact exclusive end_idx (next heading with level <= this.level).
    for idx in 0..sections.len() {
        let lvl = sections[idx].level;
        for next in &sections[idx + 1..] {
            if next.level <= lvl {
                sections[idx].end_idx = next.line_idx;
                break;
            }
        }
    }

    // Resolve target unambiguously.
    let chosen_idx = if let Some(si) = section_index {
        if si >= sections.len() {
            return Err(Error::NotFound(format!(
                "section index {si} out of range ({} sections)",
                sections.len()
            )));
        }
        if !target_trim.is_empty() {
            let (base_target, req_occ) = match target_trim.rsplit_once('#') {
                Some((left, right))
                    if !left.trim().is_empty() && right.chars().all(|c| c.is_ascii_digit()) =>
                {
                    (left.trim(), right.parse::<usize>().ok().filter(|&n| n > 0))
                }
                _ => (target_trim, None),
            };
            let matches_text = sections[si].heading.eq_ignore_ascii_case(target_trim)
                || sections[si].ancestry_path.eq_ignore_ascii_case(target_trim)
                || sections[si].heading.eq_ignore_ascii_case(base_target)
                || sections[si].ancestry_path.eq_ignore_ascii_case(base_target);
            let matches_occ = req_occ.is_none_or(|n| sections[si].occurrence == n);
            if !matches_text || !matches_occ {
                return Err(Error::Invalid(format!(
                    "section_index {si} (`{}`) does not match requested heading `{target_trim}`",
                    sections[si].ancestry_path
                )));
            }
        }
        si
    } else {
        // Parse optional `#N` occurrence selector (e.g. `Response#2`).
        let (base_query, want_occ) = match target_trim.rsplit_once('#') {
            Some((left, right))
                if !left.trim().is_empty() && right.chars().all(|c| c.is_ascii_digit()) =>
            {
                (left.trim(), right.parse::<usize>().ok().filter(|&n| n > 0))
            }
            _ => (target_trim, None),
        };
        let norm_path = |s: &str| {
            s.split('>')
                .map(str::trim)
                .filter(|seg| !seg.is_empty())
                .collect::<Vec<_>>()
                .join(" > ")
                .to_lowercase()
        };
        let want_norm = norm_path(base_query);
        let is_path_query = base_query.contains('>');

        let matches: Vec<usize> = sections
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                let text_match = if is_path_query {
                    norm_path(&s.ancestry_path) == want_norm
                } else {
                    s.heading.to_lowercase() == want_norm
                        || norm_path(&s.ancestry_path) == want_norm
                };
                text_match && want_occ.is_none_or(|n| s.occurrence == n)
            })
            .map(|(idx, _)| idx)
            .collect();

        if matches.is_empty() {
            // Also support `#N` against bare-heading occurrence order (`Response#2`).
            if let Some(occ) = want_occ {
                let bare_matches: Vec<usize> = sections
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.heading.to_lowercase() == want_norm)
                    .map(|(idx, _)| idx)
                    .collect();
                if let Some(&picked) = bare_matches.get(occ - 1) {
                    picked
                } else {
                    return Err(Error::NotFound(format!(
                        "section heading `{target_heading}` not found"
                    )));
                }
            } else {
                return Err(Error::NotFound(format!(
                    "section heading `{target_heading}` not found"
                )));
            }
        } else if matches.len() > 1 {
            let candidates: Vec<String> = matches
                .iter()
                .map(|&idx| {
                    let s = &sections[idx];
                    if *path_counts
                        .get(&s.ancestry_path.to_lowercase())
                        .unwrap_or(&0)
                        > 1
                    {
                        format!("{}#{}", s.ancestry_path, s.occurrence)
                    } else {
                        s.ancestry_path.clone()
                    }
                })
                .collect();
            return Err(Error::Invalid(format!(
                "ambiguous section heading `{target_heading}` matches multiple sections ({}); specify full heading path or section_index",
                candidates.join(", ")
            )));
        } else {
            matches[0]
        }
    };

    let chosen = &sections[chosen_idx];
    let s_idx = chosen.line_idx;
    let end_idx = chosen.end_idx;

    let other_headings: Vec<String> = sections
        .iter()
        .enumerate()
        .filter(|(idx, _)| *idx != chosen_idx)
        .map(|(_, s)| s.heading.clone())
        .collect();

    let mut out = String::with_capacity(raw.len() + replacement_body.len() + 8);
    out.push_str(fm_prefix);
    for line in &raw_lines[..s_idx] {
        out.push_str(line);
    }
    // Preserve exact heading line.
    out.push_str(raw_lines[s_idx]);
    if !raw_lines[s_idx].ends_with('\n') {
        out.push('\n');
    }
    let clean_body = replacement_body.trim_matches('\n');
    if !clean_body.is_empty() {
        out.push_str(clean_body);
        out.push('\n');
    }
    if end_idx < raw_lines.len() {
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
        for line in &raw_lines[end_idx..] {
            out.push_str(line);
        }
    }
    Ok((out, other_headings))
}

impl VaultEngine {
    /// OT-31.14 — Upgrade a note's template while preserving all handwritten
    /// annotations. Supports `dry_run` preview or atomic save with history.
    pub async fn upgrade_note_template(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &TemplateUpgradeReq,
    ) -> Result<TemplateUpgradeResp> {
        let note = self.note(ws, id, &req.path).await?;
        let (upgraded_content, preserved_annotations) =
            apply_template_preserving_annotations(&note.raw, &req.new_template);
        if req.dry_run {
            return Ok(TemplateUpgradeResp {
                path: note.meta.path,
                upgraded_content,
                preserved_annotations,
                applied: false,
                hash: Some(note.meta.hash),
            });
        }
        let guard_hash = req.if_hash.as_deref().or(Some(note.meta.hash.as_str()));
        let saved = self
            .write_note_opts(
                ws,
                id,
                &note.meta.path,
                &upgraded_content,
                guard_hash,
                false,
            )
            .await?;
        Ok(TemplateUpgradeResp {
            path: note.meta.path,
            upgraded_content,
            preserved_annotations,
            applied: true,
            hash: Some(saved.hash),
        })
    }

    /// OT-31.15 — Preview automatic frontmatter repairs before saving.
    pub async fn preview_frontmatter_repairs(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &FrontmatterRepairReq,
    ) -> Result<FrontmatterRepairPreview> {
        let raw = match &req.content_override {
            Some(c) => {
                self.get_scoped(ws, id).await?;
                Self::check_rel(&req.path)?;
                c.clone()
            }
            None => self.note(ws, id, &req.path).await?.raw,
        };
        let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        Ok(compute_frontmatter_repair_preview(
            &req.path, &raw, &now_iso,
        ))
    }

    /// OT-31.15 — Apply previewed frontmatter repairs with `if_hash` guard.
    pub async fn apply_frontmatter_repairs(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &FrontmatterRepairReq,
    ) -> Result<NoteMeta> {
        let note = self.note(ws, id, &req.path).await?;
        let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let preview = compute_frontmatter_repair_preview(&note.meta.path, &note.raw, &now_iso);
        if !preview.needs_repair {
            return Ok(note.meta);
        }
        let guard_hash = req.if_hash.as_deref().or(Some(note.meta.hash.as_str()));
        self.write_note_opts(
            ws,
            id,
            &note.meta.path,
            &preview.repaired_content,
            guard_hash,
            false,
        )
        .await
    }

    /// OT-31.21 — Collect outstanding reviewer disagreements grouped by document.
    pub async fn collect_reviewer_disagreements(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
    ) -> Result<Vec<DocumentDisagreements>> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let notes = self.store().all_note_frontmatters(id).await?;
        let conflicts = self.list_conflicts(ws, id, None).await.unwrap_or_default();
        let root = v.root_path.clone();

        tokio::task::spawn_blocking(move || {
            let mut by_doc: Vec<DocumentDisagreements> = Vec::new();
            for (path, title, _, reserved) in notes {
                if reserved {
                    continue;
                }
                let Ok(raw) = std::fs::read_to_string(Path::new(&root).join(&path)) else {
                    continue;
                };
                let mut items = extract_note_disagreements(&path, &raw);
                for c in conflicts.iter().filter(|c| !c.resolved && c.path == path) {
                    items.push(ReviewerDisagreement {
                        id: c.id.clone(),
                        path: path.clone(),
                        section: c.conflicting_sections.first().cloned(),
                        reviewers: vec!["external".into(), c.author.clone()],
                        summary: format!(
                            "Conflicting edits in sections: {}",
                            c.conflicting_sections.join(", ")
                        ),
                        source: "conflict_queue".into(),
                        resolved: false,
                    });
                }
                if !items.is_empty() {
                    by_doc.push(DocumentDisagreements {
                        path,
                        title,
                        open_count: items.len(),
                        items,
                    });
                }
            }
            by_doc.sort_by(|a, b| {
                b.open_count
                    .cmp(&a.open_count)
                    .then_with(|| a.path.cmp(&b.path))
            });
            by_doc
        })
        .await
        .map_err(|e| Error::Internal(format!("reviewer disagreements task: {e}")))
    }

    /// OT-31.22 — Retry/replace documentation for one failed section while
    /// keeping every other section and link in the document intact.
    pub async fn retry_failed_section(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &RetrySectionReq,
    ) -> Result<RetrySectionResp> {
        let note = self.note(ws, id, &req.path).await?;
        let (updated, untouched_sections) = replace_single_section_indexed(
            &note.raw,
            &req.heading,
            &req.replacement_body,
            req.section_index,
        )?;
        let guard_hash = req.if_hash.as_deref().or(Some(note.meta.hash.as_str()));
        let saved = self
            .write_note_opts(ws, id, &note.meta.path, &updated, guard_hash, false)
            .await?;
        Ok(RetrySectionResp {
            path: note.meta.path,
            heading: req.heading.clone(),
            hash: saved.hash,
            untouched_sections,
            section_replaced: true,
        })
    }
}
