//! Skill review prompts, complete-result parsing and ranked report assembly.

use otto_core::domain::{
    SkillFinding, SkillReview, SkillReviewSummary, SkillScoreRow, SkillStaticReport,
};
use std::path::Path;

// ---------------------------------------------------------------------------
// Prompts
// ---------------------------------------------------------------------------

/// The reviewer method inlined into each agent prompt: the bundled
/// skills-reviewer `SKILL.md` body, or a compact built-in fallback.
pub fn reviewer_method() -> String {
    otto_skills::bundled_body("skills-reviewer").unwrap_or_else(|| {
        "Review the Agent Skill for spec compliance, trigger precision, workflow quality, \
         examples, references, eval coverage, bloat, conflicts, and risky scripts. Score each \
         0-5 and give a verdict of Ready / Ready with fixes / Do not publish."
            .to_string()
    })
}

/// Render the user's extra instructions as a prompt block ("" when none).
fn instructions_block(instructions: &str) -> String {
    let t = instructions.trim();
    if t.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nAdditional instructions from the user — honor these on top of the review \
method (they may add context such as recent commits fixing a previous review round, or known \
issues from earlier implementations):\n{t}\n"
        )
    }
}

pub fn agent_prompt(
    skill_name: &str,
    dir: &Path,
    reviewer: &str,
    instructions: &str,
    out_path: &str,
) -> String {
    format!(
        "You are auditing the Agent Skill package `{skill_name}` located at:\n{dir}\n\n\
Read its SKILL.md and every file under references/, examples/, scripts/, evals/. Local machine \
files (e.g. `.mcp.json`, `.DS_Store`, `.git/`, `.env*`) are NOT part of the package — ignore \
them and do not report on them. Apply the following review method:\n\n---\n{reviewer}\n---\
{extra}\n\
When finished, write your findings as a JSON array to this absolute path, overwriting any \
existing content:\n\n{out}\n\n\
Each element MUST be an object with these string fields: \
`severity` (Critical|High|Medium|Low), `code` (a short SCREAMING_SNAKE code), `title`, \
`evidence` (file/quote), `why`, `fix`. Write ONLY the JSON array to that file (no prose, no \
markdown fence). Writing the file is the last thing you do.",
        dir = dir.display(),
        extra = instructions_block(instructions),
        out = out_path,
    )
}

pub fn summarizer_prompt(
    skill_name: &str,
    static_report: &SkillStaticReport,
    batches: &[String],
    instructions: &str,
) -> String {
    let static_json = serde_json::to_string(static_report).unwrap_or_default();
    format!(
        "Aggregate these skill-review findings for `{skill_name}` into ONE deduped, \
severity-ranked report.\n\nStatic analysis:\n{static_json}\n\nReviewer agent findings (JSON \
arrays):\n{batches}\
{extra}\n\
Respond with ONLY a JSON object (no prose, no fence) with fields: `verdict` \
(Ready|Ready with fixes|Do not publish), `average_score` (0-5 number), `scorecard` (array of \
{{area,score,notes}}), `findings` (array of {{severity,code,title,evidence,why,fix}} — deduped, \
most severe first), `patch_plan` (array of short, highest-leverage-first fix strings).",
        batches = batches.join("\n"),
        extra = instructions_block(instructions),
    )
}

/// The apply-fixes prompt: the review's verdict, patch plan and findings, plus
/// the review-time and apply-time user instructions.
pub fn fixer_prompt(
    review: &SkillReview,
    findings: &[SkillFinding],
    patch_plan: &[String],
    apply_instructions: &str,
    dir: &Path,
    out_path: &str,
) -> String {
    let findings_json = serde_json::to_string_pretty(findings).unwrap_or_default();
    let plan = if patch_plan.is_empty() {
        String::new()
    } else {
        let steps: String = patch_plan
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}. {s}\n", i + 1))
            .collect();
        format!("\nPatch plan (highest leverage first):\n{steps}")
    };
    let verdict = review
        .summary
        .as_ref()
        .map(|s| s.verdict.clone())
        .or_else(|| review.static_report.as_ref().map(|s| s.verdict.clone()))
        .unwrap_or_default();
    format!(
        "A multi-agent review of the Agent Skill package `{name}` (verdict: {verdict}) produced \
the findings below. Apply the fixes directly to the package, which lives at:\n{dir}\n\n\
Work through the patch plan and findings most-severe first. Edit files in place; add missing \
files (examples/, evals/evals.json, README…) where a finding calls for them. Skip a finding if \
it is wrong or does not apply — note why instead of forcing a change. Do NOT touch local \
machine files (`.mcp.json`, `.DS_Store`, `.git/`, `.env*`).{plan}\n\
Findings (JSON):\n{findings_json}\
{review_extra}{apply_extra}\n\
When finished, write ONLY a JSON object (no prose, no fence) summarizing what you did to this \
absolute path, overwriting any existing content:\n\n{out}\n\n\
{{\"applied\": [\"…\"], \"skipped\": [\"…\"], \"notes\": \"…\"}} — writing the file is the last \
thing you do.",
        name = review.skill_name,
        dir = dir.display(),
        review_extra = instructions_block(&review.instructions),
        apply_extra = instructions_block(apply_instructions),
        out = out_path,
    )
}

// ---------------------------------------------------------------------------
// Parsing (lenient)
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize, Default)]
struct RawFinding {
    #[serde(default)]
    severity: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    evidence: String,
    #[serde(default)]
    why: String,
    #[serde(default)]
    fix: String,
}

fn norm_severity(s: &str) -> String {
    let t = s.trim();
    if t.eq_ignore_ascii_case("critical") {
        "Critical"
    } else if t.eq_ignore_ascii_case("high") {
        "High"
    } else if t.eq_ignore_ascii_case("low") {
        "Low"
    } else {
        "Medium"
    }
    .to_string()
}

/// Extract the first balanced JSON array/object substring from `text`.
fn slice_json(text: &str, open: char, close: char) -> Option<&str> {
    let start = text.find(open)?;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for (i, c) in text[start..].char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            x if x == open => depth += 1,
            x if x == close => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&text[start..start + i + c.len_utf8()]);
                }
            }
            _ => {}
        }
    }
    None
}

// File consumption is kept separate so partial writes can be tested without
// launching a provider session.
pub fn read_skill_findings(path: &Path) -> Option<Vec<SkillFinding>> {
    let text = std::fs::read_to_string(path).ok()?;
    let findings = parse_skill_findings(&text)?;
    let _ = std::fs::remove_file(path);
    Some(findings)
}

pub fn completed_skill_findings(text: &str) -> Option<Vec<SkillFinding>> {
    parse_skill_findings(text)
}

fn parse_skill_findings(text: &str) -> Option<Vec<SkillFinding>> {
    let arr = slice_json(text, '[', ']')?;
    let raw: Vec<RawFinding> = serde_json::from_str(arr).ok()?;
    if raw
        .iter()
        .any(|r| r.title.trim().is_empty() || r.evidence.trim().is_empty())
    {
        return None;
    }
    Some(
        raw.into_iter()
            .map(|r| SkillFinding {
                severity: norm_severity(&r.severity),
                code: r.code,
                title: r.title,
                evidence: r.evidence,
                why: r.why,
                fix: r.fix,
            })
            .collect(),
    )
}

#[derive(serde::Deserialize, Default)]
struct RawSummary {
    #[serde(default)]
    verdict: String,
    #[serde(default)]
    average_score: f32,
    #[serde(default)]
    scorecard: Vec<RawScore>,
    #[serde(default)]
    findings: Vec<RawFinding>,
    #[serde(default)]
    patch_plan: Vec<String>,
}
#[derive(serde::Deserialize, Default)]
struct RawScore {
    #[serde(default)]
    area: String,
    #[serde(default)]
    score: f32,
    #[serde(default)]
    notes: String,
}

pub fn parse_summary(text: &str) -> Option<SkillReviewSummary> {
    let obj = slice_json(text, '{', '}')?;
    let raw: RawSummary = serde_json::from_str(obj).ok()?;
    Some(SkillReviewSummary {
        verdict: raw.verdict,
        average_score: raw.average_score,
        scorecard: raw
            .scorecard
            .into_iter()
            .map(|s| SkillScoreRow {
                area: s.area,
                score: s.score.round().clamp(0.0, 5.0) as u8,
                notes: s.notes,
            })
            .collect(),
        findings: raw
            .findings
            .into_iter()
            .filter(|r| !(r.title.trim().is_empty() && r.evidence.trim().is_empty()))
            .map(|r| SkillFinding {
                severity: norm_severity(&r.severity),
                code: r.code,
                title: r.title,
                evidence: r.evidence,
                why: r.why,
                fix: r.fix,
            })
            .collect(),
        patch_plan: raw.patch_plan,
    })
}

pub fn dedupe_findings(findings: Vec<SkillFinding>) -> Vec<SkillFinding> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out = Vec::new();
    for f in findings {
        let key = format!("{}|{}", f.code.to_lowercase(), f.title.to_lowercase());
        if seen.insert(key) {
            out.push(f);
        }
    }
    out.sort_by_key(|f| sev_rank(&f.severity));
    out
}

fn sev_rank(s: &str) -> u8 {
    match s {
        "Critical" => 0,
        "High" => 1,
        "Medium" => 2,
        _ => 3,
    }
}

/// Build the agents-mode summary from the deterministic static report plus the
/// union of agent findings (the model's summarizer output enriches this).
pub fn merge_summary(
    static_report: &SkillStaticReport,
    agent_findings: &[SkillFinding],
) -> SkillReviewSummary {
    let findings = dedupe_findings(
        static_report
            .findings
            .iter()
            .cloned()
            .chain(agent_findings.iter().cloned())
            .collect(),
    );
    let patch_plan: Vec<String> = findings
        .iter()
        .filter(|f| f.severity == "Critical" || f.severity == "High")
        .take(5)
        .map(|f| {
            if f.fix.trim().is_empty() {
                f.title.clone()
            } else {
                f.fix.clone()
            }
        })
        .collect();
    SkillReviewSummary {
        verdict: static_report.verdict.clone(),
        average_score: static_report.average_score,
        scorecard: static_report.scorecard.clone(),
        findings,
        patch_plan,
    }
}

/// Consume a fixer result only after its complete schema validates.
pub fn read_fix_note(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let note = parse_fix_note(&text)?;
    let _ = std::fs::remove_file(path);
    Some(note)
}

fn parse_fix_note(text: &str) -> Option<String> {
    #[derive(serde::Deserialize, Default)]
    struct RawFix {
        applied: Vec<String>,
        skipped: Vec<String>,
        #[serde(default)]
        notes: String,
    }
    let raw: RawFix = slice_json(text, '{', '}').and_then(|s| serde_json::from_str(s).ok())?;
    let mut parts = vec![format!("{} fix(es) applied", raw.applied.len())];
    if !raw.skipped.is_empty() {
        parts.push(format!("{} skipped", raw.skipped.len()));
    }
    let mut note = parts.join(", ");
    if !raw.notes.trim().is_empty() {
        note.push_str(" — ");
        note.push_str(raw.notes.trim());
    }
    Some(note)
}
