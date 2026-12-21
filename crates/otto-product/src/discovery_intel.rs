//! Discovery, Q&A, discussion, stakeholder-diff, and redaction intelligence:
//! - OT-32.04: Link discovery answers to the questions they resolved
//! - OT-32.08: Track which story sections changed since stakeholder review
//! - OT-32.14: Group open questions by product, design and engineering owner
//! - OT-32.19: Summarize a long discussion by agreed and contested points
//! - OT-32.22: Offer a redacted context preview before delegating discovery
//!
//! Strictly local/read-only: local draft edits always survive and zero
//! external updates are sent.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::plan_impact::significant_tokens;

// ---------------------------------------------------------------------------
// Shared question & discussion inputs
// ---------------------------------------------------------------------------

/// Lightweight question projection usable from DB rows or offline fixtures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionSnapshot {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
}

/// One discovery message (Jira comment, chat turn, note, or transcript line).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryMessage {
    pub id: String,
    pub source_kind: String,
    pub author: String,
    pub created_at: String,
    pub body: String,
}

// ---------------------------------------------------------------------------
// OT-32.04 — Link discovery answers to the questions they resolved
// ---------------------------------------------------------------------------

/// Traceable link connecting a discovery message/answer to the question it resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerQuestionLink {
    pub question_id: String,
    pub question_text: String,
    pub answer_source_id: String,
    pub answer_source_kind: String,
    pub answer_author: String,
    pub answer_timestamp: String,
    pub answer_excerpt: String,
    pub match_reason: String,
    pub confidence: String,
    pub local_answer_preserved: bool,
}

/// Resolution map for OT-32.04.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryAnswerLinkReport {
    pub total_questions: usize,
    pub linked_count: usize,
    pub unresolved_question_ids: Vec<String>,
    pub links: Vec<AnswerQuestionLink>,
    pub external_update_sent: bool,
}

/// Link discovery messages/comments/notes back to the questions they resolved,
/// preserving any locally edited answer on the question (OT-32.04).
pub fn link_discovery_answers(
    questions: &[QuestionSnapshot],
    messages: &[DiscoveryMessage],
) -> DiscoveryAnswerLinkReport {
    let mut links = Vec::new();
    let mut linked_qids = BTreeSet::new();

    for (idx, q) in questions.iter().enumerate() {
        let q_tokens = significant_tokens(&q.text);
        let q_tag = format!("q{}", idx + 1);
        let has_local_answer = q.answer.as_deref().is_some_and(|a| !a.trim().is_empty());

        let mut best: Option<(&DiscoveryMessage, usize, String, &'static str)> = None;

        for msg in messages {
            let lower = msg.body.to_ascii_lowercase();
            // Explicit reference by question ID or `Q1:` / `[Q1]`
            let explicit_id = lower.contains(&q.id.to_ascii_lowercase())
                || lower.contains(&format!("{q_tag}:"))
                || lower.contains(&format!("[{q_tag}]"))
                || lower.contains(&format!("re: {q_tag}"));

            let m_tokens = significant_tokens(&msg.body);
            let overlap = q_tokens.intersection(&m_tokens).count();
            let looks_like_answer = lower.contains("answer")
                || lower.contains("decided")
                || lower.contains("confirmed")
                || lower.contains("yes,")
                || lower.contains("no,")
                || lower.contains("we will")
                || lower.contains("let's")
                || lower.contains("resolved")
                || explicit_id
                || !msg.body.trim().ends_with('?');

            if !looks_like_answer {
                continue;
            }

            let score = if explicit_id {
                100 + overlap
            } else if overlap >= 2 {
                overlap * 10
            } else {
                0
            };

            if score == 0 {
                continue;
            }
            let (reason, conf) = if explicit_id {
                (
                    format!("Explicitly references {} / {}", q.id, q_tag.to_uppercase()),
                    "high",
                )
            } else if overlap >= 4 {
                (format!("Matches {overlap} shared subject terms"), "high")
            } else {
                (format!("Matches {overlap} shared subject terms"), "medium")
            };

            if best.as_ref().is_none_or(|b| score > b.1) {
                best = Some((msg, score, reason, conf));
            }
        }

        if let Some((msg, _, reason, conf)) = best {
            linked_qids.insert(q.id.clone());
            links.push(AnswerQuestionLink {
                question_id: q.id.clone(),
                question_text: q.text.clone(),
                answer_source_id: msg.id.clone(),
                answer_source_kind: msg.source_kind.clone(),
                answer_author: msg.author.clone(),
                answer_timestamp: msg.created_at.clone(),
                answer_excerpt: msg.body.trim().chars().take(180).collect(),
                match_reason: reason,
                confidence: conf.to_string(),
                local_answer_preserved: has_local_answer,
            });
        } else if has_local_answer {
            linked_qids.insert(q.id.clone());
            links.push(AnswerQuestionLink {
                question_id: q.id.clone(),
                question_text: q.text.clone(),
                answer_source_id: format!("local:{}", q.id),
                answer_source_kind: "local_draft_answer".into(),
                answer_author: "Local draft".into(),
                answer_timestamp: String::new(),
                answer_excerpt: q
                    .answer
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(180)
                    .collect(),
                match_reason: "Local answer recorded on question".into(),
                confidence: "high".into(),
                local_answer_preserved: true,
            });
        }
    }

    let unresolved_question_ids: Vec<String> = questions
        .iter()
        .filter(|q| !linked_qids.contains(&q.id) && !q.status.eq_ignore_ascii_case("answered"))
        .map(|q| q.id.clone())
        .collect();

    DiscoveryAnswerLinkReport {
        total_questions: questions.len(),
        linked_count: links.len(),
        unresolved_question_ids,
        links,
        external_update_sent: false,
    }
}

// ---------------------------------------------------------------------------
// OT-32.14 — Group open questions by product, design and engineering owner
// ---------------------------------------------------------------------------

/// Functional owner discipline for an open discovery question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionOwnerGroup {
    Product,
    Design,
    Engineering,
}

/// One open question tagged with its classified owner group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedOpenQuestion {
    pub id: String,
    pub text: String,
    pub owner: QuestionOwnerGroup,
    pub owner_reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub status: String,
}

/// Open questions grouped by Product, Design, and Engineering owner (OT-32.14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupedOpenQuestions {
    pub total_open: usize,
    pub product: Vec<OwnedOpenQuestion>,
    pub design: Vec<OwnedOpenQuestion>,
    pub engineering: Vec<OwnedOpenQuestion>,
    pub external_update_sent: bool,
}

fn classify_question_owner(q: &QuestionSnapshot) -> (QuestionOwnerGroup, &'static str) {
    let cat = q.category.as_deref().unwrap_or("").to_ascii_lowercase();
    let combined = format!(
        "{} {} {}",
        cat,
        q.text.to_ascii_lowercase(),
        q.rationale.as_deref().unwrap_or("").to_ascii_lowercase()
    );

    if cat.contains("design") || cat.contains("ux") || cat.contains("ui") {
        return (QuestionOwnerGroup::Design, "Explicit design/UX category");
    }
    if cat.contains("eng")
        || cat.contains("tech")
        || cat.contains("backend")
        || cat.contains("frontend")
        || cat.contains("infra")
        || cat.contains("security")
        || cat.contains("api")
    {
        return (
            QuestionOwnerGroup::Engineering,
            "Explicit engineering/technical category",
        );
    }
    if cat.contains("product")
        || cat.contains("business")
        || cat.contains("pm")
        || cat.contains("scope")
    {
        return (
            QuestionOwnerGroup::Product,
            "Explicit product/scope category",
        );
    }

    let design_kw = [
        "mockup",
        "wireframe",
        "figma",
        "layout",
        "modal",
        "drawer",
        "tooltip",
        "spacing",
        "responsive",
        "mobile",
        "rtl",
        "accessibility",
        "a11y",
        "contrast",
        "icon",
        "visual",
        "empty state",
        "button",
        "copy",
        "label",
        "ux",
        "ui",
        "screen",
        "animation",
    ];
    let eng_kw = [
        "api",
        "endpoint",
        "schema",
        "database",
        "migration",
        "sqlite",
        "postgres",
        "redis",
        "latency",
        "timeout",
        "retry",
        "webhook",
        "auth",
        "token",
        "rbac",
        "encrypt",
        "cache",
        "rate limit",
        "throughput",
        "concurrency",
        "idempotent",
        "queue",
        "sdk",
        "telemetry",
        "backfill",
        "index",
        "pagination",
        "payload",
        "status code",
    ];
    let prod_kw = [
        "scope",
        "priority",
        "pricing",
        "tier",
        "plan",
        "billing",
        "sla",
        "policy",
        "compliance",
        "legal",
        "rollout",
        "launch",
        "metric",
        "kpi",
        "persona",
        "customer",
        "segment",
        "quota",
        "retention",
        "entitlement",
        "workflow",
        "approval",
        "business rule",
    ];

    let d_score = design_kw.iter().filter(|k| combined.contains(*k)).count();
    let e_score = eng_kw.iter().filter(|k| combined.contains(*k)).count();
    let p_score = prod_kw.iter().filter(|k| combined.contains(*k)).count();

    if d_score > e_score && d_score >= p_score && d_score > 0 {
        (
            QuestionOwnerGroup::Design,
            "Matched UX/mockup/interface terminology",
        )
    } else if e_score >= d_score && e_score > p_score && e_score > 0 {
        (
            QuestionOwnerGroup::Engineering,
            "Matched API/data/architecture terminology",
        )
    } else {
        (
            QuestionOwnerGroup::Product,
            "Matched product policy/scope terminology (default owner)",
        )
    }
}

/// Group all open/unanswered questions by Product, Design, and Engineering owner (OT-32.14).
pub fn group_open_questions_by_owner(questions: &[QuestionSnapshot]) -> GroupedOpenQuestions {
    let mut product = Vec::new();
    let mut design = Vec::new();
    let mut engineering = Vec::new();

    for q in questions {
        let st = q.status.trim().to_ascii_lowercase();
        if matches!(
            st.as_str(),
            "answered" | "dismissed" | "resolved" | "closed"
        ) {
            continue;
        }
        let (owner, reason) = classify_question_owner(q);
        let item = OwnedOpenQuestion {
            id: q.id.clone(),
            text: q.text.clone(),
            owner,
            owner_reason: reason.to_string(),
            category: q.category.clone(),
            status: q.status.clone(),
        };
        match owner {
            QuestionOwnerGroup::Product => product.push(item),
            QuestionOwnerGroup::Design => design.push(item),
            QuestionOwnerGroup::Engineering => engineering.push(item),
        }
    }

    let total_open = product.len() + design.len() + engineering.len();
    GroupedOpenQuestions {
        total_open,
        product,
        design,
        engineering,
        external_update_sent: false,
    }
}

// ---------------------------------------------------------------------------
// OT-32.08 — Track which story sections changed since stakeholder review
// ---------------------------------------------------------------------------

/// Change status of a markdown section relative to a stakeholder-reviewed snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionChangeKind {
    Unchanged,
    ModifiedLocally,
    ModifiedRemotely,
    ModifiedBoth,
    AddedLocally,
    AddedRemotely,
    Removed,
}

/// One section tracked against the last stakeholder review baseline (OT-32.08).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionReviewDelta {
    pub heading: String,
    pub status: SectionChangeKind,
    pub needs_re_review: bool,
    pub reviewed_excerpt: String,
    pub local_excerpt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_excerpt: Option<String>,
}

/// Full section-change audit since stakeholder review (OT-32.08).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StakeholderReviewDiffReport {
    pub reviewed_label: String,
    pub total_sections: usize,
    pub changed_section_count: usize,
    pub unchanged_section_count: usize,
    pub sections: Vec<SectionReviewDelta>,
    pub preserved_local_md: String,
    pub external_update_sent: bool,
}

fn split_markdown_sections(md: &str) -> Vec<(String, String)> {
    let mut sections: Vec<(String, Vec<String>)> = Vec::new();
    let mut current_heading = "Overview".to_string();
    let mut current_lines: Vec<String> = Vec::new();

    for line in md.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            let heading = trimmed.trim_start_matches('#').trim();
            if !heading.is_empty() {
                if !current_lines.is_empty() || !sections.is_empty() {
                    sections.push((current_heading, std::mem::take(&mut current_lines)));
                }
                current_heading = heading.to_string();
                continue;
            }
        }
        current_lines.push(line.to_string());
    }
    if !current_lines.is_empty() || sections.is_empty() {
        sections.push((current_heading, current_lines));
    }

    sections
        .into_iter()
        .map(|(h, ls)| (h, ls.join("\n").trim().to_string()))
        .collect()
}

fn norm_section(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Compare `reviewed_body_md` (last stakeholder sign-off) against the active
/// `local_draft_md` and an optional newer `remote_fixture_md`, preserving local
/// edits and sending no external update (OT-32.08).
pub fn track_section_changes_since_review(
    reviewed_label: &str,
    reviewed_body_md: &str,
    local_draft_md: &str,
    remote_fixture_md: Option<&str>,
) -> StakeholderReviewDiffReport {
    let rev_secs = split_markdown_sections(reviewed_body_md);
    let loc_secs = split_markdown_sections(local_draft_md);
    let rem_secs = remote_fixture_md
        .map(split_markdown_sections)
        .unwrap_or_default();

    let mut order: Vec<String> = Vec::new();
    let mut push_key = |h: &str| {
        if !order.iter().any(|x| x.eq_ignore_ascii_case(h)) {
            order.push(h.to_string());
        }
    };
    for (h, _) in &rev_secs {
        push_key(h);
    }
    for (h, _) in &loc_secs {
        push_key(h);
    }
    for (h, _) in &rem_secs {
        push_key(h);
    }

    let find_body = |list: &[(String, String)], heading: &str| -> Option<String> {
        list.iter()
            .find(|(h, _)| h.eq_ignore_ascii_case(heading))
            .map(|(_, b)| b.clone())
    };

    let mut deltas = Vec::new();
    for heading in order {
        let r_body = find_body(&rev_secs, &heading);
        let l_body = find_body(&loc_secs, &heading);
        let rem_body = remote_fixture_md.and_then(|_| find_body(&rem_secs, &heading));

        let r_norm = r_body.as_deref().map(norm_section).unwrap_or_default();
        let l_norm = l_body.as_deref().map(norm_section).unwrap_or_default();
        let rem_norm = rem_body.as_deref().map(norm_section);

        let local_changed = r_body.is_some() && l_body.is_some() && r_norm != l_norm;
        let remote_changed = r_body.is_some() && rem_norm.as_deref().is_some_and(|rn| rn != r_norm);

        let status = match (&r_body, &l_body, &rem_body) {
            (None, Some(_), _) => SectionChangeKind::AddedLocally,
            (None, None, Some(_)) => SectionChangeKind::AddedRemotely,
            (Some(_), None, _) => SectionChangeKind::Removed,
            (Some(_), Some(_), _) if local_changed && remote_changed => {
                SectionChangeKind::ModifiedBoth
            }
            (Some(_), Some(_), _) if local_changed => SectionChangeKind::ModifiedLocally,
            (Some(_), Some(_), _) if remote_changed => SectionChangeKind::ModifiedRemotely,
            _ => SectionChangeKind::Unchanged,
        };

        deltas.push(SectionReviewDelta {
            heading,
            status,
            needs_re_review: status != SectionChangeKind::Unchanged,
            reviewed_excerpt: r_body.unwrap_or_default().chars().take(140).collect(),
            local_excerpt: l_body.unwrap_or_default().chars().take(140).collect(),
            remote_excerpt: rem_body.map(|b| b.chars().take(140).collect()),
        });
    }

    let changed_section_count = deltas.iter().filter(|d| d.needs_re_review).count();
    let unchanged_section_count = deltas.len() - changed_section_count;

    StakeholderReviewDiffReport {
        reviewed_label: reviewed_label.to_string(),
        total_sections: deltas.len(),
        changed_section_count,
        unchanged_section_count,
        sections: deltas,
        preserved_local_md: local_draft_md.to_string(),
        external_update_sent: false,
    }
}

// ---------------------------------------------------------------------------
// OT-32.19 — Summarize a long discussion by agreed and contested points
// ---------------------------------------------------------------------------

/// One synthesized discussion point (agreed, contested, or open).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscussionPoint {
    pub id: String,
    pub topic: String,
    pub summary: String,
    pub participants: Vec<String>,
    pub message_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stances: Vec<String>,
}

/// Summary of a discussion thread separated into agreed and contested points (OT-32.19).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscussionSummaryReport {
    pub message_count: usize,
    pub agreed: Vec<DiscussionPoint>,
    pub contested: Vec<DiscussionPoint>,
    pub open_points: Vec<DiscussionPoint>,
    pub external_update_sent: bool,
}

/// Summarize a multi-turn discussion into agreed, contested, and open points (OT-32.19).
pub fn summarize_discussion_points(messages: &[DiscoveryMessage]) -> DiscussionSummaryReport {
    let agree_markers = [
        "agreed",
        "agree",
        "confirmed",
        "approved",
        "decided",
        "consensus",
        "+1",
        "lgtm",
        "let's go with",
        "sounds good",
        "aligned",
        "settled",
    ];
    let contest_markers = [
        "disagree",
        "however",
        "concern",
        "pushback",
        "object",
        "instead",
        "alternatively",
        "blocked",
        "risk",
        "won't work",
        "cannot support",
        "not convinced",
        "wait,",
        "conflict",
    ];

    let mut agreed = Vec::new();
    let mut contested = Vec::new();
    let mut open_points = Vec::new();

    for msg in messages {
        let lower = msg.body.to_ascii_lowercase();
        let is_contested = contest_markers.iter().any(|m| lower.contains(m));
        let is_agreed = agree_markers.iter().any(|m| lower.contains(m));

        let topic: String = msg
            .body
            .split(['.', '\n'])
            .next()
            .unwrap_or(&msg.body)
            .trim()
            .chars()
            .take(88)
            .collect();
        let stance = format!(
            "{}: {}",
            msg.author,
            msg.body.trim().chars().take(140).collect::<String>()
        );

        if is_contested {
            // Merge into an existing contested topic if tokens overlap >= 2
            let msg_tokens = significant_tokens(&msg.body);
            if let Some(existing) = contested.iter_mut().find(|p: &&mut DiscussionPoint| {
                significant_tokens(&p.summary)
                    .intersection(&msg_tokens)
                    .count()
                    >= 2
            }) {
                if !existing.participants.contains(&msg.author) {
                    existing.participants.push(msg.author.clone());
                }
                existing.message_ids.push(msg.id.clone());
                existing.stances.push(stance);
            } else {
                contested.push(DiscussionPoint {
                    id: format!("contested-{}", contested.len() + 1),
                    topic,
                    summary: msg.body.trim().chars().take(180).collect(),
                    participants: vec![msg.author.clone()],
                    message_ids: vec![msg.id.clone()],
                    stances: vec![stance],
                });
            }
        } else if is_agreed {
            agreed.push(DiscussionPoint {
                id: format!("agreed-{}", agreed.len() + 1),
                topic,
                summary: msg.body.trim().chars().take(180).collect(),
                participants: vec![msg.author.clone()],
                message_ids: vec![msg.id.clone()],
                stances: vec![stance],
            });
        } else if msg.body.contains('?') {
            open_points.push(DiscussionPoint {
                id: format!("open-{}", open_points.len() + 1),
                topic,
                summary: msg.body.trim().chars().take(180).collect(),
                participants: vec![msg.author.clone()],
                message_ids: vec![msg.id.clone()],
                stances: Vec::new(),
            });
        }
    }

    DiscussionSummaryReport {
        message_count: messages.len(),
        agreed,
        contested,
        open_points,
        external_update_sent: false,
    }
}

// ---------------------------------------------------------------------------
// OT-32.22 — Offer a redacted context preview before delegating discovery
// ---------------------------------------------------------------------------

/// One audit record of sensitive text redacted from a delegated discovery payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionSpan {
    pub kind: String,
    pub placeholder: String,
    pub count: usize,
    pub section: String,
}

/// Preview of the sanitized context bundle ready for delegated discovery (OT-32.22).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedDiscoveryPreview {
    pub redacted_markdown: String,
    pub total_redactions: usize,
    pub redactions: Vec<RedactionSpan>,
    pub original_draft_preserved: bool,
    pub external_update_sent: bool,
}

struct Redactor {
    counters: BTreeMap<String, usize>,
    spans: Vec<RedactionSpan>,
}

impl Redactor {
    fn new() -> Self {
        Self {
            counters: BTreeMap::new(),
            spans: Vec::new(),
        }
    }

    fn next_placeholder(&mut self, kind: &str, section: &str) -> String {
        let n = self.counters.entry(kind.to_string()).or_insert(0);
        *n += 1;
        let placeholder = format!("[REDACTED:{kind}#{n}]");
        self.spans.push(RedactionSpan {
            kind: kind.to_string(),
            placeholder: placeholder.clone(),
            count: 1,
            section: section.to_string(),
        });
        placeholder
    }

    fn redact_text(&mut self, input: &str, section: &str, custom_terms: &[String]) -> String {
        let mut out = input.to_string();

        // 1. Custom user-specified sensitive terms (case-insensitive)
        for term in custom_terms {
            let trimmed = term.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower_t = trimmed.to_ascii_lowercase();
            while let Some(pos) = out.to_ascii_lowercase().find(&lower_t) {
                let ph = self.next_placeholder("CUSTOM", section);
                out.replace_range(pos..pos + trimmed.len(), &ph);
            }
        }

        // 2. Token-by-token scan for emails, API keys/tokens, bearer secrets, secret query params, internal hosts
        let mut result_lines = Vec::new();
        for line in out.lines() {
            let mut new_words = Vec::new();
            for raw_word in line.split(' ') {
                let core = raw_word.trim_matches(|c: char| {
                    matches!(
                        c,
                        ',' | ';'
                            | ')'
                            | '('
                            | '"'
                            | '\''
                            | '<'
                            | '>'
                            | '`'
                            | '*'
                            | '_'
                            | '~'
                            | '['
                            | ']'
                            | '.'
                            | ':'
                    )
                });
                if core.is_empty() {
                    new_words.push(raw_word.to_string());
                    continue;
                }
                let replacement = if looks_like_email(core) {
                    Some(self.next_placeholder("EMAIL", section))
                } else if looks_like_secret_token(core) {
                    Some(self.next_placeholder("SECRET_TOKEN", section))
                } else if looks_like_secret_url(core) {
                    Some(self.next_placeholder("URL_SECRET", section))
                } else if looks_like_internal_host(core) {
                    Some(self.next_placeholder("INTERNAL_HOST", section))
                } else if looks_like_phone(core) {
                    Some(self.next_placeholder("PHONE", section))
                } else {
                    None
                };

                if let Some(ph) = replacement {
                    new_words.push(raw_word.replacen(core, &ph, 1));
                } else {
                    new_words.push(raw_word.to_string());
                }
            }
            result_lines.push(new_words.join(" "));
        }
        result_lines.join("\n")
    }
}

fn looks_like_email(s: &str) -> bool {
    let Some((user, domain)) = s.split_once('@') else {
        return false;
    };
    !user.is_empty()
        && !domain.is_empty()
        && domain.contains('.')
        && !user.contains(' ')
        && !domain.contains(' ')
        && !s.starts_with("http")
}

fn looks_like_secret_token(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    let prefixes = [
        "sk-",
        "pk_live_",
        "sk_live_",
        "ghp_",
        "gho_",
        "xoxb-",
        "xoxp-",
        "akia",
        "eyj",
        "token=",
        "api_key=",
        "apikey=",
        "secret=",
        "password=",
    ];
    if prefixes.iter().any(|p| lower.starts_with(p)) && s.len() >= 10 {
        return true;
    }
    false
}

fn looks_like_secret_url(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && (lower.contains("token=")
            || lower.contains("key=")
            || lower.contains("secret=")
            || lower.contains("sig=")
            || lower.contains('@'))
}

fn looks_like_internal_host(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.ends_with(".internal")
        || lower.ends_with(".corp")
        || lower.ends_with(".local")
        || lower.contains(".internal/")
        || lower.contains(".corp/")
}

fn looks_like_phone(s: &str) -> bool {
    let digits: usize = s.chars().filter(|c| c.is_ascii_digit()).count();
    (10..=15).contains(&digits) && s.starts_with('+')
}

/// Build a redacted context preview from the local draft and optional extra
/// discovery sections without mutating the draft or sending external updates (OT-32.22).
pub fn build_redacted_discovery_preview(
    local_draft_md: &str,
    extra_sections: &[(String, String)],
    custom_redaction_terms: &[String],
) -> RedactedDiscoveryPreview {
    let mut redactor = Redactor::new();
    let mut parts = Vec::new();
    parts.push(redactor.redact_text(local_draft_md, "story_draft", custom_redaction_terms));

    for (title, body) in extra_sections {
        if body.trim().is_empty() {
            continue;
        }
        let redacted = redactor.redact_text(body, title, custom_redaction_terms);
        parts.push(format!("\n## {title}\n{redacted}"));
    }

    let total_redactions = redactor.spans.len();
    RedactedDiscoveryPreview {
        redacted_markdown: parts.join("\n"),
        total_redactions,
        redactions: redactor.spans,
        original_draft_preserved: true,
        external_update_sent: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ot_32_04_links_discovery_answers_to_questions_and_preserves_local_answer() {
        let questions = vec![
            QuestionSnapshot {
                id: "q-1".into(),
                text: "Should invoice CSV export include cancelled orders?".into(),
                rationale: None,
                category: Some("product".into()),
                status: "open".into(),
                answer: Some("Local draft note: exclude by default".into()),
            },
            QuestionSnapshot {
                id: "q-2".into(),
                text: "What is the webhook retry backoff?".into(),
                rationale: None,
                category: Some("engineering".into()),
                status: "open".into(),
                answer: None,
            },
        ];
        let msgs = vec![DiscoveryMessage {
            id: "c-101".into(),
            source_kind: "jira_comment".into(),
            author: "Maya".into(),
            created_at: "2026-12-20T12:00:00Z".into(),
            body: "Q1: Confirmed — invoice CSV export should exclude cancelled orders by default."
                .into(),
        }];
        let report = link_discovery_answers(&questions, &msgs);
        assert_eq!(report.linked_count, 1);
        assert_eq!(report.links[0].question_id, "q-1");
        assert_eq!(report.links[0].answer_source_id, "c-101");
        assert!(report.links[0].local_answer_preserved);
        assert_eq!(report.unresolved_question_ids, vec!["q-2"]);
        assert!(!report.external_update_sent);
    }

    #[test]
    fn ot_32_14_groups_open_questions_by_product_design_engineering_owner() {
        let questions = vec![
            QuestionSnapshot {
                id: "q-p".into(),
                text: "Which billing tier unlocks custom SLA retention?".into(),
                rationale: None,
                category: None,
                status: "open".into(),
                answer: None,
            },
            QuestionSnapshot {
                id: "q-d".into(),
                text: "Should the empty state modal use an icon in the Figma layout?".into(),
                rationale: None,
                category: None,
                status: "open".into(),
                answer: None,
            },
            QuestionSnapshot {
                id: "q-e".into(),
                text: "Does the webhook endpoint need idempotent retry pagination?".into(),
                rationale: None,
                category: None,
                status: "open".into(),
                answer: None,
            },
            QuestionSnapshot {
                id: "q-closed".into(),
                text: "Already answered question".into(),
                rationale: None,
                category: None,
                status: "answered".into(),
                answer: Some("Yes".into()),
            },
        ];
        let grouped = group_open_questions_by_owner(&questions);
        assert_eq!(grouped.total_open, 3);
        assert_eq!(grouped.product.len(), 1);
        assert_eq!(grouped.design.len(), 1);
        assert_eq!(grouped.engineering.len(), 1);
        assert!(!grouped.external_update_sent);
    }

    #[test]
    fn ot_32_08_tracks_changed_story_sections_since_stakeholder_review() {
        let reviewed =
            "## Summary\nOriginal summary.\n## Security\n5 attempts.\n## Metrics\nTrack exports.";
        let local = "## Summary\nOriginal summary.\n## Security\n3 attempts (local edit).\n## Metrics\nTrack exports.";
        let remote = "## Summary\nOriginal summary.\n## Security\n5 attempts.\n## Metrics\nTrack exports + latency.";

        let report = track_section_changes_since_review(
            "Reviewed 2026-12-18",
            reviewed,
            local,
            Some(remote),
        );
        assert_eq!(report.changed_section_count, 2);
        assert_eq!(report.unchanged_section_count, 1);
        assert_eq!(report.preserved_local_md, local);
        assert!(!report.external_update_sent);
        assert!(report
            .sections
            .iter()
            .any(|s| s.heading == "Security" && s.status == SectionChangeKind::ModifiedLocally));
        assert!(report
            .sections
            .iter()
            .any(|s| s.heading == "Metrics" && s.status == SectionChangeKind::ModifiedRemotely));
        assert!(report
            .sections
            .iter()
            .any(|s| s.heading == "Summary" && s.status == SectionChangeKind::Unchanged));
    }

    #[test]
    fn ot_32_19_summarizes_discussion_into_agreed_and_contested_points() {
        let msgs = vec![
            DiscoveryMessage {
                id: "m1".into(),
                source_kind: "jira_comment".into(),
                author: "Alex".into(),
                created_at: "2026-12-20T10:00:00Z".into(),
                body: "Agreed: we will keep CSV export synchronous for files under 5k rows.".into(),
            },
            DiscoveryMessage {
                id: "m2".into(),
                source_kind: "jira_comment".into(),
                author: "Priya".into(),
                created_at: "2026-12-20T10:05:00Z".into(),
                body: "However, I disagree with keeping 50k rows inline because of timeout risk."
                    .into(),
            },
        ];
        let summary = summarize_discussion_points(&msgs);
        assert_eq!(summary.agreed.len(), 1);
        assert_eq!(summary.contested.len(), 1);
        assert!(!summary.external_update_sent);
    }

    #[test]
    fn ot_32_22_offers_redacted_context_preview_without_mutating_draft() {
        let draft = "Contact alice@acme.com with key sk-secret1234567890 on db.prod.internal for Project Falcon.";
        let preview = build_redacted_discovery_preview(draft, &[], &["Project Falcon".into()]);
        assert!(preview.total_redactions >= 4);
        assert!(!preview.redacted_markdown.contains("alice@acme.com"));
        assert!(!preview.redacted_markdown.contains("sk-secret1234567890"));
        assert!(!preview.redacted_markdown.contains("db.prod.internal"));
        assert!(!preview.redacted_markdown.contains("Project Falcon"));
        assert!(preview.original_draft_preserved);
        assert!(!preview.external_update_sent);
    }

    #[test]
    fn ot_32_22_masks_secret_tokens_inside_markdown_inline_code_and_preserves_formatting() {
        let draft =
            "Use token `sk-secret1234567890` and **alice@acme.com** with `db.prod.internal`.";
        let notes = vec![(
            "Note".into(),
            "Internal codename Project Falcon with `ghp_secret9876543210`".into(),
        )];
        let preview = build_redacted_discovery_preview(draft, &notes, &["Project Falcon".into()]);
        assert!(!preview.redacted_markdown.contains("sk-secret1234567890"));
        assert!(!preview.redacted_markdown.contains("ghp_secret9876543210"));
        assert!(!preview.redacted_markdown.contains("alice@acme.com"));
        assert!(!preview.redacted_markdown.contains("db.prod.internal"));
        assert!(!preview.redacted_markdown.contains("Project Falcon"));
        assert!(
            preview
                .redacted_markdown
                .contains("`[REDACTED:SECRET_TOKEN#1]`"),
            "surrounding inline-code backticks must be preserved: {}",
            preview.redacted_markdown
        );
        assert!(preview.redacted_markdown.contains("**[REDACTED:EMAIL#1]**"));
        assert!(preview.original_draft_preserved);
    }
}
