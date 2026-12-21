//! Skill governance, safety, trigger analysis, upgrade permissions, upstream
//! drift comparison, script verification, and obsolete-example detection
//! (OT-33.12 .. OT-33.17).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::Path;

use otto_context::Library;
use otto_core::paths::safe_component;
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::rollback::{frontmatter_semver, skill_content_sha256};
use crate::{bundled_body, bundled_file, bundled_files, frontmatter_value};

// ---------------------------------------------------------------------------
// Shared frontmatter / trigger extraction helpers
// ---------------------------------------------------------------------------

/// Common English stop-words ignored when computing trigger overlap or rule
/// matching scores.
const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "do", "for", "from", "has", "have", "in",
    "into", "is", "it", "not", "of", "on", "or", "should", "that", "the", "this", "to", "use",
    "when", "with", "you", "your",
];

fn tokenize_keywords(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .map(|w| w.trim_matches(['-', '_']).to_ascii_lowercase())
        .filter(|w| w.len() >= 3 && !STOP_WORDS.contains(&w.as_str()))
        .collect()
}

/// Extract a list field (`triggers`, `allowed-tools`, `allowed_tools`, `tools`,
/// `keywords`, `tags`) from YAML frontmatter (supports inline `[a, b]`,
/// comma-separated scalar, or YAML block list `- item`).
pub fn frontmatter_list(body: &str, keys: &[&str]) -> Vec<String> {
    let mut lines = body.lines();
    if lines.next().map(str::trim) != Some("---") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut collecting_block = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        let is_indented = line.starts_with(' ') || line.starts_with('\t');
        if collecting_block {
            if is_indented || trimmed.starts_with('-') {
                if let Some(item) = trimmed.strip_prefix('-') {
                    let val = item.trim().trim_matches(['"', '\'']).trim();
                    if !val.is_empty() {
                        out.push(val.to_string());
                    }
                    continue;
                }
            } else {
                collecting_block = false;
            }
        }
        if !is_indented {
            for key in keys {
                if let Some(rest) = trimmed.strip_prefix(key).and_then(|r| r.strip_prefix(':')) {
                    let val = rest.trim();
                    if val.is_empty() {
                        collecting_block = true;
                    } else if let Some(inner) =
                        val.strip_prefix('[').and_then(|v| v.strip_suffix(']'))
                    {
                        for item in inner.split(',') {
                            let clean = item.trim().trim_matches(['"', '\'']).trim();
                            if !clean.is_empty() {
                                out.push(clean.to_string());
                            }
                        }
                    } else {
                        for item in val.split(',') {
                            let clean = item.trim().trim_matches(['"', '\'']).trim();
                            if !clean.is_empty() {
                                out.push(clean.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// Extract negative trigger boundaries ("do not use when ...", "non-trigger: ...",
/// "not for ...") from description and body prose.
pub fn extract_negative_boundaries(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in body.lines() {
        let lower = line.to_ascii_lowercase();
        for marker in [
            "do not use",
            "don't use",
            "non-trigger",
            "not for ",
            "avoid using",
        ] {
            if let Some(idx) = lower.find(marker) {
                let snippet = line[idx..].trim().trim_matches(['-', '*', '`', '"', '\'']);
                if !snippet.is_empty() {
                    out.push(snippet.to_string());
                }
                break;
            }
        }
    }
    out
}

/// Extract positive trigger phrases from frontmatter `triggers:` / `keywords:`
/// plus quoted or clause phrases in `description:`.
pub fn extract_trigger_phrases(body: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut phrases = Vec::new();
    for t in frontmatter_list(body, &["triggers", "keywords"]) {
        let norm = t.to_ascii_lowercase();
        if seen.insert(norm.clone()) {
            phrases.push(norm);
        }
    }
    if let Some(desc) = frontmatter_value(body, "description") {
        // Strip negative clauses before harvesting positive description phrases.
        let positive_desc = desc
            .split_once("Do not use")
            .or_else(|| desc.split_once("do not use"))
            .map(|(head, _)| head)
            .unwrap_or(&desc);
        for clause in positive_desc.split([',', ';', '.']) {
            let trimmed = clause
                .trim()
                .trim_start_matches("Use when ")
                .trim_start_matches("use when ")
                .trim_start_matches("When ")
                .trim_start_matches("when ")
                .trim();
            if trimmed.len() >= 4 {
                let norm = trimmed.to_ascii_lowercase();
                if seen.insert(norm.clone()) {
                    phrases.push(norm);
                }
            }
        }
    }
    phrases
}

// ---------------------------------------------------------------------------
// OT-33.12: Preview skill trigger collisions before installation
// ---------------------------------------------------------------------------

/// Candidate or installed skill descriptor used by trigger collision & selection
/// explainers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillDescriptor {
    pub name: String,
    #[serde(default)]
    pub revision_id: String,
    #[serde(default)]
    pub category: String,
    pub body: String,
}

/// One detected trigger collision between a candidate skill and an existing skill.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TriggerCollision {
    pub existing_skill: String,
    pub existing_revision: String,
    /// `"high" | "medium" | "low"`
    pub severity: String,
    pub overlap_score: f64,
    pub shared_triggers: Vec<String>,
    pub shared_keywords: Vec<String>,
    pub sample_conflicting_prompt: String,
    pub mitigated_by_boundary: bool,
}

/// Full pre-install trigger collision preview report (OT-33.12).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TriggerCollisionReport {
    pub candidate_name: String,
    pub candidate_revision: String,
    pub candidate_triggers: Vec<String>,
    pub has_collisions: bool,
    pub collisions: Vec<TriggerCollision>,
}

/// Preview trigger collisions between `candidate` and every `installed` skill
/// (ignoring exact same-name self-replacement).
pub fn preview_trigger_collisions(
    candidate: &SkillDescriptor,
    installed: &[SkillDescriptor],
    sample_prompt: Option<&str>,
) -> TriggerCollisionReport {
    let cand_phrases = extract_trigger_phrases(&candidate.body);
    let cand_desc = frontmatter_value(&candidate.body, "description").unwrap_or_default();
    let cand_pos_desc = cand_desc
        .split_once("Do not use")
        .or_else(|| cand_desc.split_once("do not use"))
        .map(|(h, _)| h)
        .unwrap_or(&cand_desc);
    let mut cand_kw = tokenize_keywords(cand_pos_desc);
    for p in &cand_phrases {
        cand_kw.extend(tokenize_keywords(p));
    }
    let cand_neg = extract_negative_boundaries(&candidate.body);
    let cand_neg_lower = cand_neg.join(" ").to_ascii_lowercase();

    let mut collisions = Vec::new();
    for existing in installed {
        if existing.name == candidate.name {
            continue;
        }
        let ex_phrases = extract_trigger_phrases(&existing.body);
        let ex_desc = frontmatter_value(&existing.body, "description").unwrap_or_default();
        let ex_pos_desc = ex_desc
            .split_once("Do not use")
            .or_else(|| ex_desc.split_once("do not use"))
            .map(|(h, _)| h)
            .unwrap_or(&ex_desc);
        let mut ex_kw = tokenize_keywords(ex_pos_desc);
        for p in &ex_phrases {
            ex_kw.extend(tokenize_keywords(p));
        }

        let shared_triggers: Vec<String> = cand_phrases
            .iter()
            .filter(|cp| {
                ex_phrases
                    .iter()
                    .any(|ep| ep == *cp || ep.contains(cp.as_str()) || cp.contains(ep.as_str()))
            })
            .cloned()
            .collect();
        let shared_keywords: Vec<String> = cand_kw.intersection(&ex_kw).cloned().collect();
        let union_len = cand_kw.union(&ex_kw).count().max(1);
        let jaccard = shared_keywords.len() as f64 / union_len as f64;

        let ex_neg_lower = extract_negative_boundaries(&existing.body)
            .join(" ")
            .to_ascii_lowercase();
        let mitigated_by_boundary = cand_neg_lower.contains(&existing.name.to_ascii_lowercase())
            || ex_neg_lower.contains(&candidate.name.to_ascii_lowercase());

        let has_hit = !shared_triggers.is_empty() || shared_keywords.len() >= 2 || jaccard >= 0.25;
        if !has_hit {
            continue;
        }

        let raw_score = (jaccard * 0.6
            + if shared_triggers.is_empty() {
                0.0
            } else {
                0.45
            })
        .clamp(0.0, 1.0);
        let overlap_score = if mitigated_by_boundary {
            (raw_score * 0.5).clamp(0.0, 1.0)
        } else {
            raw_score
        };

        let severity =
            if !mitigated_by_boundary && (!shared_triggers.is_empty() || overlap_score >= 0.5) {
                "high"
            } else if overlap_score >= 0.25 {
                "medium"
            } else {
                "low"
            };

        let conflict_prompt = match sample_prompt.map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => p.to_string(),
            None => {
                if let Some(first_trigger) = shared_triggers.first() {
                    format!("Help me with {first_trigger}")
                } else {
                    format!(
                        "Work on {}",
                        shared_keywords
                            .iter()
                            .take(4)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" ")
                    )
                }
            }
        };

        collisions.push(TriggerCollision {
            existing_skill: existing.name.clone(),
            existing_revision: if existing.revision_id.is_empty() {
                frontmatter_semver(&existing.body)
            } else {
                existing.revision_id.clone()
            },
            severity: severity.to_string(),
            overlap_score,
            shared_triggers,
            shared_keywords,
            sample_conflicting_prompt: conflict_prompt,
            mitigated_by_boundary,
        });
    }

    collisions.sort_by(|a, b| {
        b.overlap_score
            .partial_cmp(&a.overlap_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.existing_skill.cmp(&b.existing_skill))
    });

    TriggerCollisionReport {
        candidate_name: candidate.name.clone(),
        candidate_revision: if candidate.revision_id.is_empty() {
            frontmatter_semver(&candidate.body)
        } else {
            candidate.revision_id.clone()
        },
        candidate_triggers: cand_phrases,
        has_collisions: !collisions.is_empty(),
        collisions,
    }
}

// ---------------------------------------------------------------------------
// OT-33.13: Explain which rule selected a skill for a task
// ---------------------------------------------------------------------------

/// Evaluation trace for one candidate skill on a specific task prompt.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CandidateSelectionTrace {
    pub skill_name: String,
    pub revision_id: String,
    /// Rule that matched or excluded this candidate:
    /// `"explicit_slash_mention" | "negative_boundary_exclusion" | "trigger_phrase_match" | "description_keyword_overlap" | "category_match" | "no_match"`
    pub matched_rule: String,
    pub score: f64,
    pub excluded: bool,
    pub matched_evidence: Vec<String>,
    pub explanation: String,
}

/// Complete explanation of which rule selected a skill for a task (OT-33.13).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkillSelectionExplanation {
    pub input_id: String,
    pub task_prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_skill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_revision: Option<String>,
    pub winning_rule: String,
    pub winning_evidence: Vec<String>,
    pub summary: String,
    pub candidates: Vec<CandidateSelectionTrace>,
}

fn is_skill_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
}

/// Return the matched explicit mention (`/{name}` or `${name}`) when `prompt`
/// contains a complete slash/dollar token for `skill_name` (case-insensitive).
/// Prevents prefix collisions such as `/sql` matching `/sql-audit` or
/// `/deploy` matching `/deploy-helper`.
pub fn find_explicit_skill_token(prompt: &str, skill_name: &str) -> Option<String> {
    let name_lower = skill_name.trim().to_ascii_lowercase();
    if name_lower.is_empty() {
        return None;
    }
    let prompt_lower = prompt.to_ascii_lowercase();
    let bytes = prompt_lower.as_bytes();
    for prefix in ['/', '$'] {
        let needle = format!("{prefix}{name_lower}");
        let mut search_from = 0usize;
        while let Some(rel) = prompt_lower[search_from..].find(&needle) {
            let start = search_from + rel;
            let end = start + needle.len();
            let before_ok = start == 0
                || (!is_skill_token_char(bytes[start - 1])
                    && bytes[start - 1] != b'/'
                    && bytes[start - 1] != b'$');
            let after_ok = end == bytes.len() || !is_skill_token_char(bytes[end]);
            if before_ok && after_ok {
                return Some(needle);
            }
            search_from = start + 1;
        }
    }
    None
}

/// Deterministically evaluate selection rules against `task_prompt` for every
/// candidate skill and explain exactly which rule selected the winner.
pub fn explain_skill_selection(
    input_id: &str,
    task_prompt: &str,
    candidates: &[SkillDescriptor],
) -> SkillSelectionExplanation {
    let prompt_lower = task_prompt.to_ascii_lowercase();
    let prompt_kw = tokenize_keywords(task_prompt);
    let mut traces = Vec::with_capacity(candidates.len());

    for cand in candidates {
        let rev = if cand.revision_id.is_empty() {
            frontmatter_semver(&cand.body)
        } else {
            cand.revision_id.clone()
        };

        // Rule 1: Complete explicit slash/dollar skill token wins immediately.
        if let Some(hit) = find_explicit_skill_token(task_prompt, &cand.name) {
            traces.push(CandidateSelectionTrace {
                skill_name: cand.name.clone(),
                revision_id: rev,
                matched_rule: "explicit_slash_mention".to_string(),
                score: 100.0,
                excluded: false,
                matched_evidence: vec![hit.clone()],
                explanation: format!("Selected via explicit mention `{hit}` in task prompt."),
            });
            continue;
        }

        // Rule 2: Negative boundary exclusion ("do not use when ...").
        let neg_boundaries = extract_negative_boundaries(&cand.body);
        let mut neg_hit: Option<(String, Vec<String>)> = None;
        for b in &neg_boundaries {
            let b_kw = tokenize_keywords(b);
            let overlap: Vec<String> = b_kw.intersection(&prompt_kw).cloned().collect();
            if overlap.len() >= 2
                || (overlap.len() == 1 && b_kw.len() <= 2)
                || prompt_lower.contains(&b.to_ascii_lowercase())
            {
                neg_hit = Some((b.clone(), overlap));
                break;
            }
        }
        if let Some((clause, overlap)) = neg_hit {
            traces.push(CandidateSelectionTrace {
                skill_name: cand.name.clone(),
                revision_id: rev,
                matched_rule: "negative_boundary_exclusion".to_string(),
                score: 0.0,
                excluded: true,
                matched_evidence: if overlap.is_empty() {
                    vec![clause.clone()]
                } else {
                    overlap
                },
                explanation: format!("Excluded by negative trigger boundary: \"{clause}\"."),
            });
            continue;
        }

        // Rule 3: Exact trigger phrase match from frontmatter triggers / description.
        let triggers = extract_trigger_phrases(&cand.body);
        let matched_phrases: Vec<String> = triggers
            .iter()
            .filter(|p| p.len() >= 4 && prompt_lower.contains(p.as_str()))
            .cloned()
            .collect();
        if !matched_phrases.is_empty() {
            let score = (70.0 + (matched_phrases.len() as f64 * 10.0)).min(95.0);
            traces.push(CandidateSelectionTrace {
                skill_name: cand.name.clone(),
                revision_id: rev,
                matched_rule: "trigger_phrase_match".to_string(),
                score,
                excluded: false,
                matched_evidence: matched_phrases.clone(),
                explanation: format!("Matched trigger phrase(s): {}.", matched_phrases.join(", ")),
            });
            continue;
        }

        // Rule 4: Description + trigger keyword overlap.
        let desc = frontmatter_value(&cand.body, "description").unwrap_or_default();
        let pos_desc = desc
            .split_once("Do not use")
            .or_else(|| desc.split_once("do not use"))
            .map(|(h, _)| h)
            .unwrap_or(&desc);
        let mut kw = tokenize_keywords(pos_desc);
        for t in &triggers {
            kw.extend(tokenize_keywords(t));
        }
        let shared: Vec<String> = kw.intersection(&prompt_kw).cloned().collect();
        if !shared.is_empty() {
            let ratio = shared.len() as f64 / prompt_kw.len().max(1) as f64;
            let score = (20.0 + ratio * 50.0).min(68.0);
            traces.push(CandidateSelectionTrace {
                skill_name: cand.name.clone(),
                revision_id: rev,
                matched_rule: "description_keyword_overlap".to_string(),
                score,
                excluded: false,
                matched_evidence: shared.clone(),
                explanation: format!("Matched description keywords: {}.", shared.join(", ")),
            });
            continue;
        }

        // Rule 5: Category fallback.
        let cat = if cand.category.is_empty() {
            frontmatter_value(&cand.body, "category").unwrap_or_default()
        } else {
            cand.category.clone()
        };
        if !cat.is_empty() && prompt_lower.contains(&cat.to_ascii_lowercase()) {
            traces.push(CandidateSelectionTrace {
                skill_name: cand.name.clone(),
                revision_id: rev,
                matched_rule: "category_match".to_string(),
                score: 15.0,
                excluded: false,
                matched_evidence: vec![cat.clone()],
                explanation: format!("Weak fallback match on category `{cat}`."),
            });
            continue;
        }

        traces.push(CandidateSelectionTrace {
            skill_name: cand.name.clone(),
            revision_id: rev,
            matched_rule: "no_match".to_string(),
            score: 0.0,
            excluded: false,
            matched_evidence: Vec::new(),
            explanation: "No trigger rule matched this task prompt.".to_string(),
        });
    }

    traces.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.excluded.cmp(&b.excluded))
            .then_with(|| a.skill_name.cmp(&b.skill_name))
    });

    if let Some(winner) = traces.iter().find(|t| !t.excluded && t.score > 0.0) {
        SkillSelectionExplanation {
            input_id: input_id.to_string(),
            task_prompt: task_prompt.to_string(),
            selected_skill: Some(winner.skill_name.clone()),
            selected_revision: Some(winner.revision_id.clone()),
            winning_rule: winner.matched_rule.clone(),
            winning_evidence: winner.matched_evidence.clone(),
            summary: format!(
                "Selected `{}` ({}) via `{}`: {}",
                winner.skill_name, winner.revision_id, winner.matched_rule, winner.explanation
            ),
            candidates: traces,
        }
    } else {
        SkillSelectionExplanation {
            input_id: input_id.to_string(),
            task_prompt: task_prompt.to_string(),
            selected_skill: None,
            selected_revision: None,
            winning_rule: "none".to_string(),
            winning_evidence: Vec::new(),
            summary: "No skill matched or all candidates were excluded by negative boundaries."
                .to_string(),
            candidates: traces,
        }
    }
}

// ---------------------------------------------------------------------------
// OT-33.14: Verify referenced scripts exist after importing an archive
// ---------------------------------------------------------------------------

/// Verification status of one script path referenced inside a skill package.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReferencedScriptStatus {
    pub path: String,
    pub exists: bool,
    pub confined: bool,
    pub executable: bool,
    pub issue: Option<String>,
}

/// Archive / package script verification report (OT-33.14).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScriptVerificationReport {
    pub skill_name: String,
    pub revision_id: String,
    pub archive_source: String,
    pub ok: bool,
    pub verified_scripts: Vec<ReferencedScriptStatus>,
    pub missing_scripts: Vec<String>,
    pub escaping_scripts: Vec<String>,
}

fn is_script_ext(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".sh")
        || lower.ends_with(".py")
        || lower.ends_with(".js")
        || lower.ends_with(".mjs")
        || lower.ends_with(".ts")
        || lower.ends_with(".rb")
        || lower.ends_with(".pl")
}

/// Extract referenced relative script paths from `SKILL.md` (including inside
/// code blocks where invocation commands like `bash scripts/check.sh` live).
pub fn extract_referenced_scripts(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for token in body.split(|c: char| {
        c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '(' | ')' | '[' | ']' | ',' | ';')
    }) {
        let clean = token
            .trim()
            .trim_start_matches("./")
            .trim_end_matches(['.', ':', '!', '?']);
        if clean.is_empty()
            || clean.contains("://")
            || clean.contains(['<', '>', '{', '}', '*', '$', '%'])
        {
            continue;
        }
        let looks_like_script = clean.starts_with("scripts/")
            || clean.starts_with("../scripts/")
            || is_script_ext(clean);
        if !looks_like_script {
            continue;
        }
        // Ignore bare filenames with no slash unless under scripts/ or explicit ./ prefix
        // in original token.
        let explicit_local = token.contains("./") || clean.contains('/');
        if !explicit_local {
            continue;
        }
        if seen.insert(clean.to_string()) {
            out.push(clean.to_string());
        }
    }
    out
}

/// Verify that every script referenced by `skill_body` exists as a regular file
/// confined inside `skill_dir` (no missing scripts, no symlink/path escapes).
pub fn verify_referenced_scripts(
    skill_dir: &Path,
    skill_name: &str,
    revision_id: &str,
    archive_source: &str,
    skill_body: &str,
) -> ScriptVerificationReport {
    let refs = extract_referenced_scripts(skill_body);
    let mut verified_scripts = Vec::with_capacity(refs.len());
    let mut missing_scripts = Vec::new();
    let mut escaping_scripts = Vec::new();

    for rel in refs {
        if rel.starts_with('/') || rel.split('/').any(|seg| seg == "..") {
            escaping_scripts.push(rel.clone());
            verified_scripts.push(ReferencedScriptStatus {
                path: rel,
                exists: false,
                confined: false,
                executable: false,
                issue: Some("script path escapes imported skill root".to_string()),
            });
            continue;
        }
        let candidate = skill_dir.join(&rel);
        let sym = fs::symlink_metadata(&candidate);
        let (exists, confined, executable, issue) = match sym {
            Ok(meta) if meta.file_type().is_symlink() => {
                escaping_scripts.push(rel.clone());
                (
                    false,
                    false,
                    false,
                    Some("referenced script is a symlink (forbidden)".to_string()),
                )
            }
            Ok(meta) if meta.is_file() => {
                let confined = otto_core::paths::resolves_under(skill_dir, &candidate).is_some();
                if !confined {
                    escaping_scripts.push(rel.clone());
                    (
                        false,
                        false,
                        false,
                        Some("referenced script resolves outside skill directory".to_string()),
                    )
                } else {
                    #[cfg(unix)]
                    let exec = {
                        use std::os::unix::fs::PermissionsExt;
                        (meta.permissions().mode() & 0o111) != 0
                    };
                    #[cfg(not(unix))]
                    let exec = true;
                    (true, true, exec, None)
                }
            }
            _ => {
                missing_scripts.push(rel.clone());
                (
                    false,
                    true,
                    false,
                    Some("referenced script is missing after archive import".to_string()),
                )
            }
        };
        verified_scripts.push(ReferencedScriptStatus {
            path: rel,
            exists,
            confined,
            executable,
            issue,
        });
    }

    let ok = missing_scripts.is_empty() && escaping_scripts.is_empty();
    ScriptVerificationReport {
        skill_name: skill_name.to_string(),
        revision_id: if revision_id.is_empty() {
            frontmatter_semver(skill_body)
        } else {
            revision_id.to_string()
        },
        archive_source: archive_source.to_string(),
        ok,
        verified_scripts,
        missing_scripts,
        escaping_scripts,
    }
}

// ---------------------------------------------------------------------------
// OT-33.15: Show newly requested tool permissions during upgrades
// ---------------------------------------------------------------------------

/// One permission/capability escalation detected during a skill upgrade.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PermissionEscalation {
    pub tool: String,
    /// `"high" | "medium" | "low"`
    pub risk: String,
    pub reason: String,
}

/// Diff of requested tool permissions between two skill revisions (OT-33.15).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpgradePermissionsDiff {
    pub skill_name: String,
    pub from_revision: String,
    pub to_revision: String,
    pub added_tools: Vec<String>,
    pub removed_tools: Vec<String>,
    pub unchanged_tools: Vec<String>,
    pub risk_escalations: Vec<PermissionEscalation>,
    pub requires_review: bool,
}

/// Extract declared + inferred tool permissions from a `SKILL.md` body.
pub fn extract_requested_tools(body: &str) -> BTreeSet<String> {
    let mut tools = BTreeSet::new();
    for item in frontmatter_list(body, &["allowed-tools", "allowed_tools", "tools"]) {
        if !item.is_empty() {
            tools.insert(item);
        }
    }
    let lower = body.to_ascii_lowercase();
    if lower.contains("curl ") || lower.contains("wget ") || lower.contains("webfetch") {
        tools.insert("NetworkFetch".to_string());
    }
    if lower.contains("sudo ") || lower.contains("rm -rf") || lower.contains("chmod ") {
        tools.insert("PrivilegedShell".to_string());
    }
    tools
}

fn classify_tool_risk(tool: &str) -> (&'static str, &'static str) {
    let lower = tool.to_ascii_lowercase();
    if lower.contains("bash")
        || lower.contains("shell")
        || lower.contains("exec")
        || lower.contains("privileged")
        || lower.contains("terminal")
    {
        (
            "high",
            "Grants shell command execution capability on the host/sandbox.",
        )
    } else if lower.contains("write")
        || lower.contains("edit")
        || lower.contains("delete")
        || lower.contains("network")
        || lower.contains("webfetch")
        || lower.contains("http")
        || lower.contains("mcp")
    {
        (
            "medium",
            "Allows mutating files or contacting external network/MCP services.",
        )
    } else {
        ("low", "Read-only or scoped helper capability.")
    }
}

/// Compare tool permissions between `from_body` (currently installed) and
/// `to_body` (proposed upgrade revision).
pub fn diff_tool_permissions(
    skill_name: &str,
    from_revision: &str,
    from_body: &str,
    to_revision: &str,
    to_body: &str,
) -> UpgradePermissionsDiff {
    let old_tools = extract_requested_tools(from_body);
    let new_tools = extract_requested_tools(to_body);

    let added_tools: Vec<String> = new_tools.difference(&old_tools).cloned().collect();
    let removed_tools: Vec<String> = old_tools.difference(&new_tools).cloned().collect();
    let unchanged_tools: Vec<String> = old_tools.intersection(&new_tools).cloned().collect();

    let mut risk_escalations = Vec::new();
    for tool in &added_tools {
        let (risk, reason) = classify_tool_risk(tool);
        if risk == "high" || risk == "medium" {
            risk_escalations.push(PermissionEscalation {
                tool: tool.clone(),
                risk: risk.to_string(),
                reason: reason.to_string(),
            });
        }
    }

    let requires_review = !added_tools.is_empty();
    UpgradePermissionsDiff {
        skill_name: skill_name.to_string(),
        from_revision: if from_revision.is_empty() {
            frontmatter_semver(from_body)
        } else {
            from_revision.to_string()
        },
        to_revision: if to_revision.is_empty() {
            frontmatter_semver(to_body)
        } else {
            to_revision.to_string()
        },
        added_tools,
        removed_tools,
        unchanged_tools,
        risk_escalations,
        requires_review,
    }
}

// ---------------------------------------------------------------------------
// OT-33.16: Compare local customizations against upstream bundled revisions
// ---------------------------------------------------------------------------

/// File-level diff summary between local installed copy and upstream bundled revision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpstreamFileDiff {
    pub path: String,
    /// `"unchanged" | "modified" | "local_only" | "upstream_only"`
    pub status: String,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub preview_hunks: Vec<String>,
}

/// Complete comparison of local customizations vs upstream bundled revision (OT-33.16).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpstreamCustomizationReport {
    pub skill_name: String,
    pub local_revision: String,
    pub upstream_revision: String,
    pub local_sha256: String,
    pub upstream_sha256: String,
    pub has_local_customizations: bool,
    pub local_only_files: Vec<String>,
    pub upstream_only_files: Vec<String>,
    pub modified_files: Vec<String>,
    pub added_local_rules: Vec<String>,
    pub removed_upstream_rules: Vec<String>,
    pub files: Vec<UpstreamFileDiff>,
}

fn summarize_line_diff(
    upstream: &str,
    local: &str,
) -> (usize, usize, Vec<String>, Vec<String>, Vec<String>) {
    let up_lines: Vec<&str> = upstream.lines().collect();
    let loc_lines: Vec<&str> = local.lines().collect();
    let up_set: HashSet<&str> = up_lines.iter().copied().collect();
    let loc_set: HashSet<&str> = loc_lines.iter().copied().collect();

    let mut added_rules = Vec::new();
    let mut removed_rules = Vec::new();
    let mut hunks = Vec::new();

    for line in &loc_lines {
        if !up_set.contains(line) && !line.trim().is_empty() {
            added_rules.push((*line).to_string());
            if hunks.len() < 40 {
                hunks.push(format!("+ {line}"));
            }
        }
    }
    for line in &up_lines {
        if !loc_set.contains(line) && !line.trim().is_empty() {
            removed_rules.push((*line).to_string());
            if hunks.len() < 40 {
                hunks.push(format!("- {line}"));
            }
        }
    }
    (
        added_rules.len(),
        removed_rules.len(),
        added_rules,
        removed_rules,
        hunks,
    )
}

/// Compare two file-tree maps (`path -> content`) representing the local
/// installed revision and the upstream bundled revision.
pub fn compare_revisions_upstream(
    skill_name: &str,
    local_revision: &str,
    local_files: &BTreeMap<String, String>,
    upstream_revision: &str,
    upstream_files: &BTreeMap<String, String>,
) -> UpstreamCustomizationReport {
    let all_paths: BTreeSet<&String> = local_files.keys().chain(upstream_files.keys()).collect();

    let mut local_only_files = Vec::new();
    let mut upstream_only_files = Vec::new();
    let mut modified_files = Vec::new();
    let mut added_local_rules = Vec::new();
    let mut removed_upstream_rules = Vec::new();
    let mut files = Vec::new();

    for path in all_paths {
        match (upstream_files.get(path), local_files.get(path)) {
            (Some(up), Some(loc)) => {
                if up == loc {
                    files.push(UpstreamFileDiff {
                        path: path.clone(),
                        status: "unchanged".to_string(),
                        added_lines: 0,
                        removed_lines: 0,
                        preview_hunks: Vec::new(),
                    });
                } else {
                    modified_files.push(path.clone());
                    let (add_n, rem_n, add_r, rem_r, hunks) = summarize_line_diff(up, loc);
                    if path == "SKILL.md" {
                        added_local_rules.extend(add_r);
                        removed_upstream_rules.extend(rem_r);
                    }
                    files.push(UpstreamFileDiff {
                        path: path.clone(),
                        status: "modified".to_string(),
                        added_lines: add_n,
                        removed_lines: rem_n,
                        preview_hunks: hunks,
                    });
                }
            }
            (None, Some(loc)) => {
                local_only_files.push(path.clone());
                let count = loc.lines().count();
                files.push(UpstreamFileDiff {
                    path: path.clone(),
                    status: "local_only".to_string(),
                    added_lines: count,
                    removed_lines: 0,
                    preview_hunks: loc.lines().take(12).map(|l| format!("+ {l}")).collect(),
                });
            }
            (Some(up), None) => {
                upstream_only_files.push(path.clone());
                let count = up.lines().count();
                files.push(UpstreamFileDiff {
                    path: path.clone(),
                    status: "upstream_only".to_string(),
                    added_lines: 0,
                    removed_lines: count,
                    preview_hunks: up.lines().take(12).map(|l| format!("- {l}")).collect(),
                });
            }
            (None, None) => {}
        }
    }

    let local_body = local_files
        .get("SKILL.md")
        .map(String::as_str)
        .unwrap_or("");
    let upstream_body = upstream_files
        .get("SKILL.md")
        .map(String::as_str)
        .unwrap_or("");
    let has_local_customizations = !modified_files.is_empty()
        || !local_only_files.is_empty()
        || !upstream_only_files.is_empty();

    UpstreamCustomizationReport {
        skill_name: skill_name.to_string(),
        local_revision: if local_revision.is_empty() {
            frontmatter_semver(local_body)
        } else {
            local_revision.to_string()
        },
        upstream_revision: if upstream_revision.is_empty() {
            frontmatter_semver(upstream_body)
        } else {
            upstream_revision.to_string()
        },
        local_sha256: skill_content_sha256(local_body),
        upstream_sha256: skill_content_sha256(upstream_body),
        has_local_customizations,
        local_only_files,
        upstream_only_files,
        modified_files,
        added_local_rules,
        removed_upstream_rules,
        files,
    }
}

fn collect_skill_files_map(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            if entry.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let p = entry.path();
            if ft.is_dir() {
                walk(base, &p, out);
            } else if ft.is_file() {
                if let (Ok(rel), Ok(text)) = (
                    p.strip_prefix(base),
                    crate::source::read_skill_file_capped(&p),
                ) {
                    out.insert(rel.to_string_lossy().replace('\\', "/"), text);
                }
            }
        }
    }
    let mut out = BTreeMap::new();
    if root.is_dir() {
        walk(root, root, &mut out);
    }
    out
}

/// Compare an installed Library skill against its upstream bundled revision.
pub fn compare_library_vs_bundled(
    library: &Library,
    skill_name: &str,
) -> Result<UpstreamCustomizationReport> {
    let Some(safe) = safe_component(skill_name) else {
        return Err(Error::Invalid("unsafe skill name".into()));
    };
    let Some(up_body) = bundled_body(safe) else {
        return Err(Error::NotFound(format!(
            "no upstream bundled revision for skill '{safe}'"
        )));
    };
    let local_dir = library.root.join("skills").join(safe);
    if !local_dir.is_dir() {
        return Err(Error::NotFound(format!(
            "skill '{safe}' is not installed in the library"
        )));
    }
    let local_files = collect_skill_files_map(&local_dir);
    let mut upstream_files = BTreeMap::new();
    for rel in bundled_files(safe) {
        if let Some(content) = bundled_file(safe, &rel) {
            upstream_files.insert(rel, content);
        }
    }
    let local_rev = local_files
        .get("SKILL.md")
        .map(|b| frontmatter_semver(b))
        .unwrap_or_else(|| "1.0.0".to_string());
    let up_rev = frontmatter_semver(&up_body);
    Ok(compare_revisions_upstream(
        safe,
        &local_rev,
        &local_files,
        &up_rev,
        &upstream_files,
    ))
}

// ---------------------------------------------------------------------------
// OT-33.17: Flag obsolete examples in an installed skill
// ---------------------------------------------------------------------------

/// One stale or obsolete example detected inside an installed skill.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ObsoleteExampleFinding {
    pub example_location: String,
    /// `"missing_script" | "missing_reference" | "deprecated_pattern" | "version_mismatch"`
    pub reason: String,
    pub stale_reference: String,
    pub suggested_replacement: String,
}

/// Report of obsolete examples detected for a skill revision (OT-33.17).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ObsoleteExamplesReport {
    pub skill_name: String,
    pub revision_id: String,
    pub obsolete_count: usize,
    pub findings: Vec<ObsoleteExampleFinding>,
}

/// A known deprecated pattern and its modern replacement (used to catch stale
/// CLI flags, renamed endpoints, or retired APIs inside skill examples).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeprecatedPattern {
    pub stale: String,
    pub replacement: String,
    pub reason: String,
}

/// Default deprecated patterns flagged inside Otto skill examples.
pub fn default_deprecated_patterns() -> Vec<DeprecatedPattern> {
    vec![
        DeprecatedPattern {
            stale: "window.confirm(".to_string(),
            replacement: "confirmer.ask(...)".to_string(),
            reason: "Native dialogs are no-ops in Otto's desktop webview.".to_string(),
        },
        DeprecatedPattern {
            stale: "crypto.randomUUID(".to_string(),
            replacement: "newId() from lib/id.ts".to_string(),
            reason: "crypto.randomUUID is unavailable over plain HTTP / tailnet.".to_string(),
        },
        DeprecatedPattern {
            stale: "/api/v0/".to_string(),
            replacement: "/api/v1/".to_string(),
            reason: "Legacy v0 API prefix was retired in favor of /api/v1/.".to_string(),
        },
        DeprecatedPattern {
            stale: "otto-cli --legacy".to_string(),
            replacement: "ottoctl".to_string(),
            reason: "Legacy CLI flag was removed.".to_string(),
        },
    ]
}

/// Extract example blocks (fenced code blocks + lines under an `## Examples`
/// section) from `SKILL.md` text as `(location, content)` pairs.
fn extract_example_blocks(body: &str) -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    let mut in_fence = false;
    let mut fence_start = 0usize;
    let mut current = String::new();
    for (idx, line) in body.lines().enumerate() {
        let line_no = idx + 1;
        if line.trim_start().starts_with("```") {
            if in_fence {
                blocks.push((format!("SKILL.md:{fence_start}-{line_no}"), current.clone()));
                current.clear();
                in_fence = false;
            } else {
                in_fence = true;
                fence_start = line_no;
            }
        } else if in_fence {
            current.push_str(line);
            current.push('\n');
        }
    }
    blocks
}

/// Detect obsolete examples in `skill_dir` (checking fenced examples in
/// `SKILL.md` and every file under `examples/`).
pub fn detect_obsolete_examples(
    skill_dir: &Path,
    skill_name: &str,
    revision_id: &str,
    skill_body: &str,
    deprecated_patterns: &[DeprecatedPattern],
) -> ObsoleteExamplesReport {
    let mut blocks = extract_example_blocks(skill_body);
    let examples_dir = skill_dir.join("examples");
    if examples_dir.is_dir() {
        if let Ok(rd) = fs::read_dir(&examples_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_file() {
                    if let Ok(content) = crate::source::read_skill_file_capped(&p) {
                        let rel = format!("examples/{}", entry.file_name().to_string_lossy());
                        blocks.push((rel, content));
                    }
                }
            }
        }
    }

    let patterns = if deprecated_patterns.is_empty() {
        default_deprecated_patterns()
    } else {
        deprecated_patterns.to_vec()
    };

    let mut findings = Vec::new();
    let mut seen = HashSet::new();

    for (loc, text) in &blocks {
        // 1. Missing script referenced in example.
        for script_rel in extract_referenced_scripts(text) {
            if !script_rel.starts_with('/')
                && !script_rel.split('/').any(|s| s == "..")
                && !skill_dir.join(&script_rel).is_file()
            {
                let key = format!("{loc}:script:{script_rel}");
                if seen.insert(key) {
                    findings.push(ObsoleteExampleFinding {
                        example_location: loc.clone(),
                        reason: "missing_script".to_string(),
                        stale_reference: script_rel.clone(),
                        suggested_replacement: format!(
                            "Restore `{script_rel}` in the skill package or update the example to invoke an existing script."
                        ),
                    });
                }
            }
        }

        // 2. Missing reference file cited inside an example.
        for token in text.split(|c: char| {
            c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '(' | ')' | '[' | ']' | ',')
        }) {
            let clean = token.trim().trim_end_matches(['.', ':', ';']);
            if clean.starts_with("references/")
                && clean.len() > "references/".len()
                && !clean.contains(['<', '>', '*', '$'])
                && !skill_dir.join(clean).is_file()
            {
                let key = format!("{loc}:ref:{clean}");
                if seen.insert(key) {
                    findings.push(ObsoleteExampleFinding {
                        example_location: loc.clone(),
                        reason: "missing_reference".to_string(),
                        stale_reference: clean.to_string(),
                        suggested_replacement: format!(
                            "Update example to point to an existing file under references/ instead of `{clean}`."
                        ),
                    });
                }
            }
        }

        // 3. Deprecated CLI/API patterns.
        for pat in &patterns {
            if !pat.stale.is_empty() && text.contains(&pat.stale) {
                let key = format!("{loc}:pat:{}", pat.stale);
                if seen.insert(key) {
                    findings.push(ObsoleteExampleFinding {
                        example_location: loc.clone(),
                        reason: "deprecated_pattern".to_string(),
                        stale_reference: pat.stale.clone(),
                        suggested_replacement: format!(
                            "Replace `{}` with `{}` ({})",
                            pat.stale, pat.replacement, pat.reason
                        ),
                    });
                }
            }
        }
    }

    ObsoleteExamplesReport {
        skill_name: skill_name.to_string(),
        revision_id: if revision_id.is_empty() {
            frontmatter_semver(skill_body)
        } else {
            revision_id.to_string()
        },
        obsolete_count: findings.len(),
        findings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ot_33_12_preview_trigger_collisions_compares_two_revisions_on_same_prompt() {
        let installed = vec![SkillDescriptor {
            name: "deploy-helper".into(),
            revision_id: "1.0.0".into(),
            category: "development".into(),
            body: "---\nname: deploy-helper\nversion: 1.0.0\ndescription: Use when deploying kubernetes helm charts to staging.\ntriggers: [deploy staging, helm chart]\n---\n# Deploy\n".into(),
        }];
        let prompt = "deploy staging helm chart";
        let rev_a = SkillDescriptor {
            name: "release-bot".into(),
            revision_id: "rev-a".into(),
            category: "development".into(),
            body: "---\nname: release-bot\nversion: 1.0.0\ndescription: Use when deploying kubernetes helm charts to staging.\ntriggers: [deploy staging, helm chart]\n---\n# Release A\n".into(),
        };
        let rev_b = SkillDescriptor {
            name: "release-bot".into(),
            revision_id: "rev-b".into(),
            category: "development".into(),
            body: "---\nname: release-bot\nversion: 2.0.0\ndescription: Use when drafting changelog notes for releases. Do not use for deploy-helper staging rollouts.\ntriggers: [draft changelog]\n---\n# Release B\n".into(),
        };

        let report_a = preview_trigger_collisions(&rev_a, &installed, Some(prompt));
        assert!(report_a.has_collisions);
        assert_eq!(report_a.candidate_revision, "rev-a");
        assert_eq!(report_a.collisions[0].existing_skill, "deploy-helper");
        assert_eq!(report_a.collisions[0].severity, "high");
        assert_eq!(report_a.collisions[0].sample_conflicting_prompt, prompt);

        let report_b = preview_trigger_collisions(&rev_b, &installed, Some(prompt));
        assert!(!report_b.has_collisions);
        assert_eq!(report_b.candidate_revision, "rev-b");
    }

    #[test]
    fn ot_33_13_explain_selection_identifies_winning_rule_and_revision() {
        let rev_a = SkillDescriptor {
            name: "sql-audit".into(),
            revision_id: "rev-a".into(),
            category: "review".into(),
            body: "---\nname: sql-audit\nversion: 1.0.0\ndescription: Audit SQL queries. Do not use for SQLite migrations.\ntriggers: [sql query]\n---\n".into(),
        };
        let rev_b = SkillDescriptor {
            name: "sql-audit".into(),
            revision_id: "rev-b".into(),
            category: "review".into(),
            body: "---\nname: sql-audit\nversion: 2.0.0\ndescription: Audit SQL queries and SQLite migrations.\ntriggers: [sqlite migration, sql query]\n---\n".into(),
        };
        let exp_a = explain_skill_selection("ex-sql-1", "Check this sqlite migration", &[rev_a]);
        assert!(exp_a.selected_skill.is_none());
        assert_eq!(
            exp_a.candidates[0].matched_rule,
            "negative_boundary_exclusion"
        );
        assert_eq!(exp_a.candidates[0].revision_id, "rev-a");

        let exp_b = explain_skill_selection("ex-sql-1", "Check this sqlite migration", &[rev_b]);
        assert_eq!(exp_b.selected_skill.as_deref(), Some("sql-audit"));
        assert_eq!(exp_b.selected_revision.as_deref(), Some("rev-b"));
        assert_eq!(exp_b.winning_rule, "trigger_phrase_match");
        assert_eq!(exp_b.input_id, "ex-sql-1");
    }

    #[test]
    fn ot_33_14_verify_referenced_scripts_catches_missing_and_validates_present() {
        let dir = tempfile::tempdir().unwrap();
        let body = "---\nname: checker\nversion: 1.0.0\n---\nRun `bash scripts/verify.sh` and `python3 scripts/missing.py`.\n";
        fs::create_dir_all(dir.path().join("scripts")).unwrap();
        fs::write(dir.path().join("scripts/verify.sh"), "#!/bin/sh\necho ok\n").unwrap();

        let rev_a = verify_referenced_scripts(dir.path(), "checker", "rev-a", "checker.zip", body);
        assert!(!rev_a.ok);
        assert_eq!(rev_a.missing_scripts, vec!["scripts/missing.py"]);
        assert_eq!(rev_a.revision_id, "rev-a");

        fs::write(dir.path().join("scripts/missing.py"), "print('ok')\n").unwrap();
        let rev_b = verify_referenced_scripts(dir.path(), "checker", "rev-b", "checker.zip", body);
        assert!(rev_b.ok);
        assert!(rev_b.missing_scripts.is_empty());
        assert_eq!(rev_b.revision_id, "rev-b");
    }

    #[test]
    fn ot_33_15_upgrade_permissions_diff_highlights_new_tools_and_escalations() {
        let v1 =
            "---\nname: auditor\nversion: 1.0.0\nallowed-tools: [Read, Grep]\n---\nRead files.";
        let v2 = "---\nname: auditor\nversion: 2.0.0\nallowed-tools: [Read, Grep, Bash, WebFetch]\n---\nRun bash and curl https://example.com.";
        let diff = diff_tool_permissions("auditor", "1.0.0", v1, "2.0.0", v2);
        assert!(diff.requires_review);
        assert!(diff.added_tools.contains(&"Bash".to_string()));
        assert!(diff.added_tools.contains(&"WebFetch".to_string()));
        assert!(diff
            .risk_escalations
            .iter()
            .any(|e| e.tool == "Bash" && e.risk == "high"));
        assert_eq!(diff.from_revision, "1.0.0");
        assert_eq!(diff.to_revision, "2.0.0");
    }

    #[test]
    fn ot_33_16_compare_local_customizations_against_upstream() {
        let mut upstream = BTreeMap::new();
        upstream.insert(
            "SKILL.md".into(),
            "---\nname: grill\nversion: 1.0.0\n---\n- Run unit tests\n".into(),
        );
        let mut local = BTreeMap::new();
        local.insert(
            "SKILL.md".into(),
            "---\nname: grill\nversion: 1.1.0\n---\n- Run unit tests\n- Enforce team lint rules\n"
                .into(),
        );
        local.insert("references/team.md".into(), "# Team checklist\n".into());

        let rep =
            compare_revisions_upstream("grill", "1.1.0-local", &local, "1.0.0-upstream", &upstream);
        assert!(rep.has_local_customizations);
        assert_eq!(rep.modified_files, vec!["SKILL.md"]);
        assert_eq!(rep.local_only_files, vec!["references/team.md"]);
        assert!(rep
            .added_local_rules
            .iter()
            .any(|l| l.contains("Enforce team lint rules")));
    }

    #[test]
    fn ot_33_17_detect_obsolete_examples_flags_stale_scripts_and_deprecated_apis() {
        let dir = tempfile::tempdir().unwrap();
        let body_v1 = "---\nname: ui-guide\nversion: 1.0.0\n---\n## Examples\n```ts\nif (window.confirm('Delete?')) fetch('/api/v0/items');\n```\n```sh\nbash scripts/old-check.sh\n```\n";
        let body_v2 = "---\nname: ui-guide\nversion: 2.0.0\n---\n## Examples\n```ts\nif (await confirmer.ask('Delete?')) fetch('/api/v1/items');\n```\n";

        let r1 = detect_obsolete_examples(dir.path(), "ui-guide", "1.0.0", body_v1, &[]);
        assert_eq!(r1.revision_id, "1.0.0");
        assert!(r1.obsolete_count >= 3);
        assert!(r1
            .findings
            .iter()
            .any(|f| f.stale_reference == "window.confirm("));
        assert!(r1.findings.iter().any(|f| f.stale_reference == "/api/v0/"));
        assert!(r1
            .findings
            .iter()
            .any(|f| f.stale_reference == "scripts/old-check.sh"));

        let r2 = detect_obsolete_examples(dir.path(), "ui-guide", "2.0.0", body_v2, &[]);
        assert_eq!(r2.revision_id, "2.0.0");
        assert_eq!(r2.obsolete_count, 0);
    }

    #[test]
    fn ot_33_13_explicit_slash_and_dollar_tokens_do_not_match_prefix_names() {
        let candidates = vec![
            SkillDescriptor {
                name: "sql".into(),
                revision_id: "1.0.0".into(),
                category: "database".into(),
                body: "---\nname: sql\nversion: 1.0.0\ndescription: General SQL helper.\n---\n"
                    .into(),
            },
            SkillDescriptor {
                name: "sql-audit".into(),
                revision_id: "2.3.1".into(),
                category: "database".into(),
                body: "---\nname: sql-audit\nversion: 2.3.1\ndescription: Audit SQL migrations.\n---\n"
                    .into(),
            },
        ];

        let slash =
            explain_skill_selection("in-1", "Please run /sql-audit on migrations", &candidates);
        assert_eq!(slash.selected_skill.as_deref(), Some("sql-audit"));
        assert_eq!(slash.selected_revision.as_deref(), Some("2.3.1"));
        assert_eq!(slash.winning_rule, "explicit_slash_mention");
        assert_eq!(slash.winning_evidence, vec!["/sql-audit"]);
        let sql_trace = slash
            .candidates
            .iter()
            .find(|c| c.skill_name == "sql")
            .unwrap();
        assert_ne!(sql_trace.matched_rule, "explicit_slash_mention");

        let dollar = explain_skill_selection("in-2", "Use $sql-audit, then report", &candidates);
        assert_eq!(dollar.selected_skill.as_deref(), Some("sql-audit"));
        assert_eq!(dollar.winning_evidence, vec!["$sql-audit"]);
        assert!(find_explicit_skill_token("Use $sql-audit", "sql").is_none());
        assert_eq!(
            find_explicit_skill_token("Use /sql, please", "sql").as_deref(),
            Some("/sql")
        );
    }
}
