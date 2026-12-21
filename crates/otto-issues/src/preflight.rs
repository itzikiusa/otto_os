//! Local, read-only Jira/issue preflight engines (OT-32.07, OT-32.09, OT-32.10, OT-32.11).
//!
//! Every function in this module is strictly offline-safe: it inspects local
//! drafts alongside an optional newer remote fixture revision, preserves all
//! local edits, and NEVER sends an external network request or issue update.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adf::adf_to_markdown;
use crate::jira::{JiraLink, JiraTransition, TransitionField};
use crate::markdown::{is_safe_link_href, normalize, parse_blocks, Block, List};
use crate::md_adf::markdown_to_adf;

// ---------------------------------------------------------------------------
// OT-32.09 — Preview Jira formatting loss before publishing a rewrite
// ---------------------------------------------------------------------------

/// Severity of one Markdown → Jira ADF conversion degradation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormattingLossSeverity {
    /// Structure is flattened or downgraded (e.g., nested table or callout).
    Degraded,
    /// Construct is dropped or stripped by Jira ADF (e.g., nested rule, raw HTML, image embed).
    Dropped,
    /// Cosmetic formatting hint not representable in ADF (e.g., column alignment).
    Cosmetic,
}

/// One concrete formatting loss detected when converting Markdown to Jira ADF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormattingLossItem {
    pub id: String,
    pub construct: String,
    pub location: String,
    pub severity: FormattingLossSeverity,
    pub what_changes: String,
    pub excerpt: String,
}

/// Complete read-only preview of what changes when Markdown is emitted to Jira ADF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormattingLossPreview {
    pub adf_valid: bool,
    pub safe_to_publish_lossless: bool,
    pub loss_count: usize,
    pub dropped_count: usize,
    pub degraded_count: usize,
    pub losses: Vec<FormattingLossItem>,
    pub roundtrip_markdown: String,
    pub preserved_local_md: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_revision_differs: Option<bool>,
    pub external_update_sent: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EmitCtx {
    Doc,
    ListItem,
    Quote,
    Panel,
}

/// Preview every formatting degradation that `markdown_to_adf` will apply to
/// `local_draft_md`, without mutating the draft or calling Jira (OT-32.09).
pub fn preview_jira_formatting_loss(
    local_draft_md: &str,
    remote_fixture_md: Option<&str>,
) -> FormattingLossPreview {
    let lines = normalize(local_draft_md);
    let blocks = parse_blocks(&lines, 0);
    let mut losses = Vec::new();
    let mut next_id = 1usize;

    scan_blocks_for_losses(&blocks, EmitCtx::Doc, "document", &mut losses, &mut next_id);
    scan_raw_lines_for_losses(&lines, &mut losses, &mut next_id);

    let (adf_valid, roundtrip_markdown) = match markdown_to_adf(local_draft_md) {
        Ok(adf) => (true, adf_to_markdown(&adf)),
        Err(err) => {
            losses.push(FormattingLossItem {
                id: format!("loss-{next_id}"),
                construct: "invalid_adf".into(),
                location: "document".into(),
                severity: FormattingLossSeverity::Dropped,
                what_changes: format!("ADF validation failed: {err}"),
                excerpt: local_draft_md.lines().next().unwrap_or("").to_string(),
            });
            (false, String::new())
        }
    };

    let dropped_count = losses
        .iter()
        .filter(|l| l.severity == FormattingLossSeverity::Dropped)
        .count();
    let degraded_count = losses
        .iter()
        .filter(|l| l.severity == FormattingLossSeverity::Degraded)
        .count();

    let remote_revision_differs = remote_fixture_md.map(|r| r.trim() != local_draft_md.trim());

    FormattingLossPreview {
        adf_valid,
        safe_to_publish_lossless: adf_valid && losses.is_empty(),
        loss_count: losses.len(),
        dropped_count,
        degraded_count,
        losses,
        roundtrip_markdown,
        preserved_local_md: local_draft_md.to_string(),
        remote_revision_differs,
        external_update_sent: false,
    }
}

fn push_loss(
    losses: &mut Vec<FormattingLossItem>,
    next_id: &mut usize,
    construct: &str,
    location: &str,
    severity: FormattingLossSeverity,
    what_changes: &str,
    excerpt: &str,
) {
    let id = format!("loss-{}", *next_id);
    *next_id += 1;
    let trimmed = excerpt.trim();
    let short = if trimmed.chars().count() > 96 {
        let s: String = trimmed.chars().take(93).collect();
        format!("{s}...")
    } else {
        trimmed.to_string()
    };
    losses.push(FormattingLossItem {
        id,
        construct: construct.to_string(),
        location: location.to_string(),
        severity,
        what_changes: what_changes.to_string(),
        excerpt: short,
    });
}

fn scan_blocks_for_losses(
    blocks: &[Block],
    ctx: EmitCtx,
    location: &str,
    losses: &mut Vec<FormattingLossItem>,
    next_id: &mut usize,
) {
    for b in blocks {
        match b {
            Block::Heading(level, text) => {
                if !matches!(ctx, EmitCtx::Doc | EmitCtx::Panel) {
                    push_loss(
                        losses,
                        next_id,
                        "nested_heading",
                        location,
                        FormattingLossSeverity::Degraded,
                        &format!(
                            "Heading level {level} inside {location} becomes a bold paragraph in Jira ADF"
                        ),
                        text,
                    );
                }
                scan_inline_for_losses(text, location, losses, next_id);
            }
            Block::Para(lines) => {
                for l in lines {
                    scan_inline_for_losses(l, location, losses, next_id);
                }
            }
            Block::Code(lang, text) => {
                if ctx == EmitCtx::Panel {
                    push_loss(
                        losses,
                        next_id,
                        "code_block_in_panel",
                        location,
                        FormattingLossSeverity::Degraded,
                        "Fenced code block inside a callout panel becomes inline monospace lines (loses syntax highlighting)",
                        text.lines().next().unwrap_or(lang),
                    );
                }
                if lang.eq_ignore_ascii_case("mermaid") {
                    push_loss(
                        losses,
                        next_id,
                        "mermaid_diagram",
                        location,
                        FormattingLossSeverity::Degraded,
                        "Mermaid diagram renders as a raw fenced code block in Jira instead of a rendered diagram",
                        text.lines().next().unwrap_or("```mermaid"),
                    );
                }
            }
            Block::Rule => {
                if ctx != EmitCtx::Doc {
                    push_loss(
                        losses,
                        next_id,
                        "nested_rule",
                        location,
                        FormattingLossSeverity::Dropped,
                        &format!("Horizontal rule inside {location} is dropped in Jira ADF"),
                        "---",
                    );
                }
            }
            Block::Quote(children) => {
                if ctx != EmitCtx::Doc {
                    push_loss(
                        losses,
                        next_id,
                        "nested_blockquote",
                        location,
                        FormattingLossSeverity::Degraded,
                        &format!("Nested blockquote inside {location} is unwrapped into parent container"),
                        "> ...",
                    );
                }
                let next_ctx = if ctx == EmitCtx::Doc {
                    EmitCtx::Quote
                } else {
                    ctx
                };
                scan_blocks_for_losses(children, next_ctx, "blockquote", losses, next_id);
            }
            Block::Panel(kind, children) => {
                if ctx != EmitCtx::Doc {
                    push_loss(
                        losses,
                        next_id,
                        "nested_callout_panel",
                        location,
                        FormattingLossSeverity::Degraded,
                        &format!(
                            "Callout panel [!{kind}] inside {location} loses its Jira panel frame and flattens into plain blocks"
                        ),
                        &format!("> [!{kind}]"),
                    );
                }
                let next_ctx = if ctx == EmitCtx::Doc {
                    EmitCtx::Panel
                } else {
                    ctx
                };
                scan_blocks_for_losses(children, next_ctx, "callout panel", losses, next_id);
            }
            Block::List(list) => scan_list_for_losses(list, ctx, location, losses, next_id),
            Block::Table(rows) => {
                if ctx != EmitCtx::Doc {
                    let preview = rows
                        .first()
                        .map(|r| r.join(" | "))
                        .unwrap_or_else(|| "table".into());
                    push_loss(
                        losses,
                        next_id,
                        "nested_table",
                        location,
                        FormattingLossSeverity::Degraded,
                        &format!(
                            "Table inside {location} is flattened into pipe-separated paragraphs in Jira ADF"
                        ),
                        &preview,
                    );
                }
                for row in rows {
                    for cell in row {
                        scan_inline_for_losses(cell, "table cell", losses, next_id);
                    }
                }
            }
        }
    }
}

fn scan_list_for_losses(
    list: &List,
    ctx: EmitCtx,
    location: &str,
    losses: &mut Vec<FormattingLossItem>,
    next_id: &mut usize,
) {
    let has_tasks = list.items.iter().any(|it| it.task.is_some());
    if has_tasks && ctx != EmitCtx::Doc {
        push_loss(
            losses,
            next_id,
            "nested_task_list",
            location,
            FormattingLossSeverity::Degraded,
            &format!(
                "Checkbox task list inside {location} degrades to plain bullet items prefixed with ☐/☑"
            ),
            "- [ ] ...",
        );
    }
    if list.ordered && list.start > 1 {
        push_loss(
            losses,
            next_id,
            "ordered_list_start",
            location,
            FormattingLossSeverity::Cosmetic,
            &format!(
                "Ordered list starting at {} may reset numbering in Jira renderers",
                list.start
            ),
            &format!("{}. ...", list.start),
        );
    }
    for item in &list.items {
        scan_blocks_for_losses(
            &item.blocks,
            EmitCtx::ListItem,
            "list item",
            losses,
            next_id,
        );
    }
}

fn scan_inline_for_losses(
    line: &str,
    location: &str,
    losses: &mut Vec<FormattingLossItem>,
    next_id: &mut usize,
) {
    // Embedded Markdown images `![alt](url)` become plain links in Jira ADF.
    let mut rest = line;
    while let Some(idx) = rest.find("![") {
        let after = &rest[idx + 2..];
        if let Some(mid) = after.find("](") {
            let tail = &after[mid + 2..];
            if let Some(end) = tail.find(')') {
                let alt = &after[..mid];
                let url = &tail[..end];
                push_loss(
                    losses,
                    next_id,
                    "embedded_image",
                    location,
                    FormattingLossSeverity::Degraded,
                    "Markdown image cannot be embedded via ADF and degrades to a plain hyperlink",
                    &format!("![{alt}]({url})"),
                );
                rest = &tail[end + 1..];
                continue;
            }
        }
        break;
    }

    // Unsafe href links stripped by `md_adf`.
    let mut lrest = line;
    while let Some(idx) = lrest.find("](") {
        let tail = &lrest[idx + 2..];
        if let Some(end) = tail.find(')') {
            let href = tail[..end].trim();
            if !href.is_empty() && !is_safe_link_href(href) {
                push_loss(
                    losses,
                    next_id,
                    "unsafe_link_href",
                    location,
                    FormattingLossSeverity::Dropped,
                    "Link with non-http(s)/mailto href is stripped to plain text by Jira ADF emitter",
                    href,
                );
            }
            lrest = &tail[end + 1..];
        } else {
            break;
        }
    }

    // Raw HTML tags (other than `<br>` / `<br/>` which map to hardBreak).
    if contains_unsupported_html_tag(line) {
        push_loss(
            losses,
            next_id,
            "raw_html",
            location,
            FormattingLossSeverity::Dropped,
            "Raw HTML tags are emitted as literal text in Jira ADF instead of rendered markup",
            line,
        );
    }

    // Footnote references `[^label]`.
    if let Some(pos) = line.find("[^") {
        if line[pos + 2..].contains(']') {
            push_loss(
                losses,
                next_id,
                "footnote",
                location,
                FormattingLossSeverity::Degraded,
                "Markdown footnote syntax is not native in Jira ADF and renders as literal text",
                line,
            );
        }
    }
}

fn scan_raw_lines_for_losses(
    lines: &[String],
    losses: &mut Vec<FormattingLossItem>,
    next_id: &mut usize,
) {
    let mut in_fence = false;
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        // Table column alignment hints (`:---:`, `---:`, `:---`) are ignored by ADF.
        if trimmed.contains('|') && trimmed.contains("---") && trimmed.contains(':') {
            let cells: Vec<&str> = trimmed.trim_matches('|').split('|').collect();
            let is_delim = !cells.is_empty()
                && cells.iter().all(|c| {
                    let t = c.trim();
                    !t.is_empty() && t.chars().all(|ch| ch == '-' || ch == ':' || ch == ' ')
                });
            if is_delim {
                push_loss(
                    losses,
                    next_id,
                    "table_alignment",
                    &format!("line {}", idx + 1),
                    FormattingLossSeverity::Cosmetic,
                    "GFM table column alignment (:---:, ---:) is ignored by Jira ADF tables",
                    trimmed,
                );
            }
        }
    }
}

fn contains_unsupported_html_tag(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    for tag in [
        "<details", "<summary", "<table", "<div", "<span", "<img", "<iframe", "<sub", "<sup",
        "<kbd", "<mark", "<style",
    ] {
        if lower.contains(tag) {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// OT-32.10 — Local status ↔ remote transition mapping
// ---------------------------------------------------------------------------

/// One declarative mapping rule between a local Otto story stage and remote
/// Jira/Linear workflow statuses/transitions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusTransitionRule {
    pub local_stage: String,
    pub remote_statuses: Vec<String>,
    pub preferred_transition: String,
}

/// Resolution result comparing a story's local stage against a remote issue's
/// live/fixture status and available transitions — read-only, no transition sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusTransitionResolution {
    pub local_stage: String,
    pub remote_status: String,
    pub mapped_local_for_remote: Option<String>,
    pub in_sync: bool,
    pub drift_detected: bool,
    pub suggested_transition_id: Option<String>,
    pub suggested_transition_name: Option<String>,
    pub suggested_to_status: Option<String>,
    pub available_mappings: Vec<StatusTransitionRule>,
    pub external_update_sent: bool,
}

/// Canonical default mapping between Otto's local product story stages and
/// common Jira/Linear workflow statuses (OT-32.10).
pub fn default_status_transition_mappings() -> Vec<StatusTransitionRule> {
    vec![
        StatusTransitionRule {
            local_stage: "draft".into(),
            remote_statuses: vec![
                "Backlog".into(),
                "Draft".into(),
                "Open".into(),
                "Triage".into(),
            ],
            preferred_transition: "Backlog".into(),
        },
        StatusTransitionRule {
            local_stage: "imported".into(),
            remote_statuses: vec![
                "To Do".into(),
                "Backlog".into(),
                "Open".into(),
                "New".into(),
            ],
            preferred_transition: "To Do".into(),
        },
        StatusTransitionRule {
            local_stage: "analyzed".into(),
            remote_statuses: vec![
                "In Discovery".into(),
                "Discovery".into(),
                "Refinement".into(),
                "In Analysis".into(),
            ],
            preferred_transition: "In Discovery".into(),
        },
        StatusTransitionRule {
            local_stage: "questions".into(),
            remote_statuses: vec![
                "Needs Clarification".into(),
                "Blocked".into(),
                "Waiting for Info".into(),
                "In Discovery".into(),
            ],
            preferred_transition: "Needs Clarification".into(),
        },
        StatusTransitionRule {
            local_stage: "rewritten".into(),
            remote_statuses: vec![
                "In Review".into(),
                "Spec Review".into(),
                "Ready for Review".into(),
            ],
            preferred_transition: "In Review".into(),
        },
        StatusTransitionRule {
            local_stage: "tests".into(),
            remote_statuses: vec![
                "QA Review".into(),
                "Test Planning".into(),
                "In Review".into(),
            ],
            preferred_transition: "QA Review".into(),
        },
        StatusTransitionRule {
            local_stage: "planned".into(),
            remote_statuses: vec![
                "Ready for Dev".into(),
                "Ready".into(),
                "Selected for Development".into(),
            ],
            preferred_transition: "Ready for Dev".into(),
        },
        StatusTransitionRule {
            local_stage: "ready".into(),
            remote_statuses: vec![
                "Ready for Dev".into(),
                "In Progress".into(),
                "Selected for Development".into(),
            ],
            preferred_transition: "Ready for Dev".into(),
        },
        StatusTransitionRule {
            local_stage: "published".into(),
            remote_statuses: vec![
                "In Progress".into(),
                "In Development".into(),
                "Ready for Dev".into(),
            ],
            preferred_transition: "In Progress".into(),
        },
        StatusTransitionRule {
            local_stage: "done".into(),
            remote_statuses: vec![
                "Done".into(),
                "Closed".into(),
                "Resolved".into(),
                "Shipped".into(),
            ],
            preferred_transition: "Done".into(),
        },
    ]
}

/// Resolve the bidirectional mapping between `local_stage` and `remote_status`
/// using optional custom overrides + `available_transitions`, without sending
/// any external transition (OT-32.10).
pub fn resolve_status_transition_mapping(
    local_stage: &str,
    remote_status: &str,
    available_transitions: &[JiraTransition],
    custom_rules: Option<&[StatusTransitionRule]>,
) -> StatusTransitionResolution {
    let mut rules = default_status_transition_mappings();
    if let Some(overrides) = custom_rules {
        for ov in overrides {
            if let Some(existing) = rules
                .iter_mut()
                .find(|r| r.local_stage.eq_ignore_ascii_case(&ov.local_stage))
            {
                *existing = ov.clone();
            } else {
                rules.push(ov.clone());
            }
        }
    }

    let norm_local = local_stage.trim().to_ascii_lowercase();
    let norm_remote = remote_status.trim().to_ascii_lowercase();

    let local_rule = rules
        .iter()
        .find(|r| r.local_stage.eq_ignore_ascii_case(&norm_local));

    let in_sync = local_rule.is_some_and(|r| {
        r.remote_statuses
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&norm_remote))
    });

    let mapped_local_for_remote = rules
        .iter()
        .find(|r| {
            r.remote_statuses
                .iter()
                .any(|s| s.eq_ignore_ascii_case(&norm_remote))
        })
        .map(|r| r.local_stage.clone());

    let matched_transition = if !in_sync {
        local_rule.and_then(|r| {
            available_transitions.iter().find(|t| {
                r.remote_statuses.iter().any(|s| {
                    s.eq_ignore_ascii_case(&t.to_status) || s.eq_ignore_ascii_case(&t.name)
                }) || t.name.eq_ignore_ascii_case(&r.preferred_transition)
                    || t.to_status.eq_ignore_ascii_case(&r.preferred_transition)
            })
        })
    } else {
        None
    };

    StatusTransitionResolution {
        local_stage: local_stage.to_string(),
        remote_status: remote_status.to_string(),
        mapped_local_for_remote,
        in_sync,
        drift_detected: !in_sync,
        suggested_transition_id: matched_transition.map(|t| t.id.clone()),
        suggested_transition_name: matched_transition.map(|t| t.name.clone()),
        suggested_to_status: matched_transition.map(|t| t.to_status.clone()),
        available_mappings: rules,
        external_update_sent: false,
    }
}

// ---------------------------------------------------------------------------
// OT-32.11 — Show required transition fields before submitting an issue update
// ---------------------------------------------------------------------------

/// Validation finding for one field required by a transition screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransitionFieldIssue {
    pub key: String,
    pub name: String,
    pub schema_type: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_values: Vec<String>,
}

/// Preflight check for a single Jira transition before any update is sent (OT-32.11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransitionPreflightResult {
    pub transition_id: String,
    pub transition_name: String,
    pub to_status: String,
    pub ready_to_submit: bool,
    pub required_fields: Vec<TransitionField>,
    pub missing_fields: Vec<TransitionFieldIssue>,
    pub invalid_fields: Vec<TransitionFieldIssue>,
    pub satisfied_field_keys: Vec<String>,
    pub external_update_sent: bool,
}

fn value_is_present(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
        Some(Value::Bool(_)) | Some(Value::Number(_)) => true,
    }
}

fn matches_allowed(val: &Value, field: &TransitionField) -> bool {
    if field.allowed_values.is_empty() {
        return true;
    }
    let check_str = |s: &str| {
        field
            .allowed_values
            .iter()
            .any(|opt| opt.id.eq_ignore_ascii_case(s) || opt.label.eq_ignore_ascii_case(s))
    };
    match val {
        Value::String(s) => check_str(s),
        Value::Object(obj) => obj
            .get("id")
            .or_else(|| obj.get("name"))
            .or_else(|| obj.get("value"))
            .and_then(|v| v.as_str())
            .is_some_and(check_str),
        Value::Array(arr) => arr.iter().all(|item| matches_allowed(item, field)),
        _ => true,
    }
}

/// Inspect required transition fields against current issue values and staged
/// draft updates before submitting to Jira (OT-32.11). Never sends an update.
pub fn check_transition_required_fields(
    transition: &JiraTransition,
    current_fields: &BTreeMap<String, Value>,
    pending_updates: &BTreeMap<String, Value>,
) -> TransitionPreflightResult {
    let mut missing_fields = Vec::new();
    let mut invalid_fields = Vec::new();
    let mut satisfied_field_keys = Vec::new();

    for field in &transition.required_fields {
        let effective = pending_updates
            .get(&field.key)
            .or_else(|| current_fields.get(&field.key));

        if !value_is_present(effective) {
            if field.required && !field.has_default_value {
                missing_fields.push(TransitionFieldIssue {
                    key: field.key.clone(),
                    name: field.name.clone(),
                    schema_type: field.schema_type.clone(),
                    reason: format!(
                        "Required by Jira transition “{}” → {}",
                        transition.name, transition.to_status
                    ),
                    allowed_values: field
                        .allowed_values
                        .iter()
                        .map(|o| o.label.clone())
                        .collect(),
                });
            } else if field.has_default_value {
                satisfied_field_keys.push(field.key.clone());
            }
            continue;
        }

        if let Some(val) = effective {
            if !matches_allowed(val, field) {
                invalid_fields.push(TransitionFieldIssue {
                    key: field.key.clone(),
                    name: field.name.clone(),
                    schema_type: field.schema_type.clone(),
                    reason: format!(
                        "Value for “{}” is not among the allowed transition options",
                        field.name
                    ),
                    allowed_values: field
                        .allowed_values
                        .iter()
                        .map(|o| o.label.clone())
                        .collect(),
                });
            } else {
                satisfied_field_keys.push(field.key.clone());
            }
        }
    }

    let ready_to_submit = missing_fields.is_empty() && invalid_fields.is_empty();

    TransitionPreflightResult {
        transition_id: transition.id.clone(),
        transition_name: transition.name.clone(),
        to_status: transition.to_status.clone(),
        ready_to_submit,
        required_fields: transition.required_fields.clone(),
        missing_fields,
        invalid_fields,
        satisfied_field_keys,
        external_update_sent: false,
    }
}

// ---------------------------------------------------------------------------
// OT-32.07 — Surface unresolved dependencies on other teams' tickets
// ---------------------------------------------------------------------------

/// One cross-team or external-project ticket dependency surfaced from links or prose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalTeamDependency {
    pub ticket_key: String,
    pub team_prefix: String,
    pub relation: String,
    pub summary: String,
    pub status: String,
    pub resolved: bool,
    pub is_other_team: bool,
    pub source: String,
    pub blocking: bool,
}

/// Summary of cross-team ticket dependencies for a story (OT-32.07).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalDependenciesReport {
    pub own_project_prefix: String,
    pub total_dependencies: usize,
    pub unresolved_other_team_count: usize,
    pub resolved_count: usize,
    pub has_unresolved_external_blockers: bool,
    pub dependencies: Vec<ExternalTeamDependency>,
    pub external_update_sent: bool,
}

fn project_prefix(key: &str) -> String {
    key.split('-')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase()
}

fn is_status_resolved(status: &str) -> bool {
    let lower = status.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "done" | "closed" | "resolved" | "shipped" | "released" | "completed" | "verified"
    )
}

fn is_dependency_relation(rel: &str) -> bool {
    let lower = rel.trim().to_ascii_lowercase();
    lower.contains("blocked by")
        || lower.contains("depends on")
        || lower.contains("waiting on")
        || lower.contains("requires")
        || lower.contains("precondition")
        || lower == "dependency"
}

/// Extract uppercase Jira-style issue keys (`ABC-123`) from free text.
pub fn extract_ticket_keys(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut keys = Vec::new();
    let mut seen = BTreeSet::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_uppercase() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_uppercase() || bytes[i].is_ascii_digit()) {
                i += 1;
            }
            let prefix_len = i - start;
            if (2..=12).contains(&prefix_len) && i < bytes.len() && bytes[i] == b'-' {
                let dash = i;
                i += 1;
                let num_start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                let boundary_before = start == 0
                    || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
                let boundary_after =
                    i == bytes.len() || !(bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_');
                let prefix = &text[start..dash];
                let starts_alpha = prefix.as_bytes()[0].is_ascii_alphabetic();
                let not_ac = !matches!(
                    prefix,
                    "AC" | "FR" | "NFR" | "REQ" | "TC" | "US" | "OT" | "QA"
                );
                if boundary_before && boundary_after && starts_alpha && not_ac && i > num_start {
                    let key = text[start..i].to_string();
                    if seen.insert(key.clone()) {
                        keys.push(key);
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    keys
}

fn contains_word(lower: &str, word: &str) -> bool {
    lower
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|w| w == word)
}

fn is_prose_line_resolved(lower: &str) -> bool {
    if lower.contains("unresolved")
        || lower.contains("not resolved")
        || lower.contains("not done")
        || lower.contains("not yet done")
        || lower.contains("not shipped")
        || lower.contains("unshipped")
        || lower.contains("not completed")
        || lower.contains("incomplete")
    {
        return false;
    }
    lower.contains("[x]")
        || contains_word(lower, "done")
        || contains_word(lower, "resolved")
        || contains_word(lower, "shipped")
        || contains_word(lower, "completed")
        || contains_word(lower, "closed")
}

/// Surface unresolved dependencies on other teams' tickets from Jira links,
/// local draft text, and an optional newer remote issue revision (OT-32.07).
pub fn analyze_external_team_dependencies(
    story_key: &str,
    links: &[JiraLink],
    local_draft_md: &str,
    remote_fixture_md: Option<&str>,
) -> ExternalDependenciesReport {
    let own_prefix = project_prefix(story_key);
    let mut deps: Vec<ExternalTeamDependency> = Vec::new();
    let mut seen_keys = BTreeSet::new();

    for link in links {
        let prefix = project_prefix(&link.key);
        let is_other_team = !own_prefix.is_empty() && !prefix.is_empty() && prefix != own_prefix;
        let dep_rel = is_dependency_relation(&link.rel);
        if !dep_rel && !is_other_team {
            continue;
        }
        let resolved = is_status_resolved(&link.status);
        let blocking = !resolved && (dep_rel || is_other_team);
        seen_keys.insert(link.key.to_ascii_uppercase());
        deps.push(ExternalTeamDependency {
            ticket_key: link.key.clone(),
            team_prefix: prefix,
            relation: link.rel.clone(),
            summary: link.summary.clone(),
            status: link.status.clone(),
            resolved,
            is_other_team,
            source: "jira_link".into(),
            blocking,
        });
    }

    let scan_text = |text: &str,
                     source_label: &str,
                     out: &mut Vec<ExternalTeamDependency>,
                     seen: &mut BTreeSet<String>| {
        for line in text.lines() {
            let lower = line.to_ascii_lowercase();
            let mentions_dep = lower.contains("depend")
                || lower.contains("blocked")
                || lower.contains("waiting")
                || lower.contains("requires")
                || lower.contains("team")
                || lower.contains("upstream");
            for key in extract_ticket_keys(line) {
                let upper = key.to_ascii_uppercase();
                if upper == story_key.to_ascii_uppercase() || seen.contains(&upper) {
                    continue;
                }
                let prefix = project_prefix(&key);
                let is_other_team = !own_prefix.is_empty() && prefix != own_prefix;
                if !is_other_team && !mentions_dep {
                    continue;
                }
                let resolved = is_prose_line_resolved(&lower);
                seen.insert(upper);
                out.push(ExternalTeamDependency {
                    ticket_key: key,
                    team_prefix: prefix,
                    relation: if mentions_dep {
                        "depends on".into()
                    } else {
                        "referenced cross-team ticket".into()
                    },
                    summary: line.trim().to_string(),
                    status: if resolved {
                        "Done".into()
                    } else {
                        "Unresolved (unverified)".into()
                    },
                    resolved,
                    is_other_team,
                    source: source_label.into(),
                    blocking: !resolved && is_other_team,
                });
            }
        }
    };

    scan_text(local_draft_md, "local_draft", &mut deps, &mut seen_keys);
    if let Some(remote) = remote_fixture_md {
        scan_text(remote, "remote_revision", &mut deps, &mut seen_keys);
    }

    // Sort unresolved external-team blockers first for crisp UX.
    deps.sort_by(|a, b| {
        b.blocking
            .cmp(&a.blocking)
            .then(b.is_other_team.cmp(&a.is_other_team))
            .then(a.ticket_key.cmp(&b.ticket_key))
    });

    let unresolved_other_team_count = deps
        .iter()
        .filter(|d| d.is_other_team && !d.resolved)
        .count();
    let resolved_count = deps.iter().filter(|d| d.resolved).count();

    ExternalDependenciesReport {
        own_project_prefix: own_prefix,
        total_dependencies: deps.len(),
        unresolved_other_team_count,
        resolved_count,
        has_unresolved_external_blockers: unresolved_other_team_count > 0,
        dependencies: deps,
        external_update_sent: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jira::FieldOption;

    #[test]
    fn ot_32_09_preview_jira_formatting_loss_preserves_local_draft() {
        let draft = "\
# Checkout Rewrite

> ## Nested Heading
> | Col A | Col B |
> | :---: | :---: |
> | 1 | 2 |

![Wireframe](https://example.com/wireframe.png)

```mermaid
flowchart LR
  A --> B
```

<details><summary>Notes</summary>Hidden</details>
";
        let newer_remote = "# Checkout Rewrite\n\nOlder remote paragraph.";
        let preview = preview_jira_formatting_loss(draft, Some(newer_remote));

        assert!(preview.adf_valid);
        assert!(!preview.safe_to_publish_lossless);
        assert!(!preview.external_update_sent);
        assert_eq!(preview.preserved_local_md, draft);
        assert_eq!(preview.remote_revision_differs, Some(true));
        let constructs: Vec<&str> = preview
            .losses
            .iter()
            .map(|l| l.construct.as_str())
            .collect();
        assert!(constructs.contains(&"nested_heading"), "{constructs:?}");
        assert!(constructs.contains(&"nested_table"), "{constructs:?}");
        assert!(constructs.contains(&"embedded_image"), "{constructs:?}");
        assert!(constructs.contains(&"mermaid_diagram"), "{constructs:?}");
        assert!(constructs.contains(&"raw_html"), "{constructs:?}");
    }

    #[test]
    fn ot_32_10_maps_local_stage_and_detects_remote_revision_drift() {
        let transitions = vec![
            JiraTransition {
                id: "21".into(),
                name: "Ready for Dev".into(),
                to_status: "Ready for Dev".into(),
                required_fields: Vec::new(),
            },
            JiraTransition {
                id: "31".into(),
                name: "In Progress".into(),
                to_status: "In Progress".into(),
                required_fields: Vec::new(),
            },
        ];
        let res = resolve_status_transition_mapping("planned", "In Discovery", &transitions, None);
        assert!(!res.in_sync);
        assert!(res.drift_detected);
        assert_eq!(res.mapped_local_for_remote.as_deref(), Some("analyzed"));
        assert_eq!(res.suggested_transition_id.as_deref(), Some("21"));
        assert!(!res.external_update_sent);
    }

    #[test]
    fn ot_32_11_shows_required_transition_fields_before_submit() {
        let transition = JiraTransition {
            id: "41".into(),
            name: "Ready for Dev".into(),
            to_status: "Ready for Dev".into(),
            required_fields: vec![
                TransitionField {
                    key: "customfield_10016".into(),
                    name: "Story Points".into(),
                    required: true,
                    schema_type: "number".into(),
                    items: None,
                    allowed_values: Vec::new(),
                    has_default_value: false,
                },
                TransitionField {
                    key: "resolution".into(),
                    name: "Resolution".into(),
                    required: true,
                    schema_type: "resolution".into(),
                    items: None,
                    allowed_values: vec![FieldOption {
                        id: "1".into(),
                        label: "Done".into(),
                    }],
                    has_default_value: false,
                },
            ],
        };
        let mut current = BTreeMap::new();
        current.insert("resolution".into(), serde_json::json!("InvalidValue"));
        let pending = BTreeMap::new();

        let check = check_transition_required_fields(&transition, &current, &pending);
        assert!(!check.ready_to_submit);
        assert!(!check.external_update_sent);
        assert_eq!(check.missing_fields.len(), 1);
        assert_eq!(check.missing_fields[0].key, "customfield_10016");
        assert_eq!(check.invalid_fields.len(), 1);
        assert_eq!(check.invalid_fields[0].key, "resolution");
    }

    #[test]
    fn ot_32_07_surfaces_unresolved_other_team_ticket_dependencies() {
        let links = vec![
            JiraLink {
                rel: "is blocked by".into(),
                key: "INFRA-88".into(),
                summary: "Provision KMS key".into(),
                status: "In Progress".into(),
                issue_type: "Task".into(),
            },
            JiraLink {
                rel: "is blocked by".into(),
                key: "SEC-12".into(),
                summary: "Threat model".into(),
                status: "Done".into(),
                issue_type: "Task".into(),
            },
        ];
        let draft = "Depends on PAY-401 for settlement webhook schema.";
        let remote = "Also waiting on DATA-99 warehouse backfill.";

        let report = analyze_external_team_dependencies("APP-100", &links, draft, Some(remote));
        assert!(report.has_unresolved_external_blockers);
        assert_eq!(report.unresolved_other_team_count, 3);
        assert_eq!(report.resolved_count, 1);
        assert!(!report.external_update_sent);
        assert!(report
            .dependencies
            .iter()
            .any(|d| d.ticket_key == "INFRA-88" && d.blocking));
        assert!(report
            .dependencies
            .iter()
            .any(|d| d.ticket_key == "PAY-401" && d.blocking));
        assert!(report
            .dependencies
            .iter()
            .any(|d| d.ticket_key == "DATA-99" && d.blocking));
    }

    #[test]
    fn ot_32_07_unresolved_and_not_done_remain_blockers() {
        let draft = "\
- Blocked by PAY-401 (unresolved)
- Waiting on INFRA-202 (not done)
- Completed SEC-99 (resolved)
";
        let report = analyze_external_team_dependencies("APP-100", &[], draft, None);
        assert!(report.has_unresolved_external_blockers);
        assert_eq!(report.unresolved_other_team_count, 2);
        assert_eq!(report.resolved_count, 1);
        assert!(report
            .dependencies
            .iter()
            .any(|d| d.ticket_key == "PAY-401" && !d.resolved && d.blocking));
        assert!(report
            .dependencies
            .iter()
            .any(|d| d.ticket_key == "INFRA-202" && !d.resolved && d.blocking));
        assert!(report
            .dependencies
            .iter()
            .any(|d| d.ticket_key == "SEC-99" && d.resolved && !d.blocking));
    }

    #[test]
    fn ot_32_09_list_item_heading_is_flagged_as_degraded_in_adf_preview() {
        let preview = preview_jira_formatting_loss("- ## Approval rules\n", None);
        assert!(!preview.safe_to_publish_lossless);
        assert!(preview
            .losses
            .iter()
            .any(|l| l.construct == "nested_heading" && l.location == "list item"));
    }
}
