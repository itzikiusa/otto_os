//! Pre-start instruction conflict detection and source provenance tracing
//! (OT-07.01).
//!
//! Inspects every instruction source that will shape an agent run (global
//! soul/context, workspace instructions/decisions/memory, repo rules, in-repo
//! `CLAUDE.md`/`AGENTS.md`/`.cursorrules`, active skills, and session extras),
//! detects contradictory directives across distinct origins, records exact
//! source paths + 1-based line numbers + excerpts, and generates an owner
//! resolution prompt before the agent starts.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};

/// The provenance scope of an instruction document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstructionScope {
    GlobalSoul,
    GlobalContext,
    WorkspaceExtra,
    WorkspaceGoal,
    WorkspaceDecisions,
    WorkspaceMemory,
    RepoRules,
    RepoFile,
    Skill,
    SessionExtra,
}

impl InstructionScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GlobalSoul => "global_soul",
            Self::GlobalContext => "global_context",
            Self::WorkspaceExtra => "workspace_extra",
            Self::WorkspaceGoal => "workspace_goal",
            Self::WorkspaceDecisions => "workspace_decisions",
            Self::WorkspaceMemory => "workspace_memory",
            Self::RepoRules => "repo_rules",
            Self::RepoFile => "repo_file",
            Self::Skill => "skill",
            Self::SessionExtra => "session_extra",
        }
    }
}

/// One instruction source fed into pre-start conflict detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionSource {
    pub scope: InstructionScope,
    /// Human-readable label shown to the owner (e.g. `"Repo CLAUDE.md"`).
    pub label: String,
    /// Exact path or config key (e.g. `"/repo/CLAUDE.md"`,
    /// `"workspace.settings.context.decisions_md"`, `"/lib/skills/release/SKILL.md"`).
    pub source_path: String,
    pub content: String,
}

/// Exact origin of a single conflicting directive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionOrigin {
    pub scope: InstructionScope,
    pub label: String,
    pub source_path: String,
    /// 1-based line number within `source_path`.
    pub line: usize,
    /// Original directive text from that line.
    pub excerpt: String,
}

/// Severity of a detected contradiction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictSeverity {
    /// Direct contradiction (e.g. always publish vs never publish, auto vs manual approval).
    Blocking,
    /// Mutually exclusive preference/tool choice (e.g. pnpm vs npm, rebase vs squash).
    Warning,
}

/// A detected contradiction between two distinct instruction origins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionConflict {
    /// Deterministic conflict identifier derived from topic + both origins.
    pub id: String,
    /// Short topic key (e.g. `"publish"`, `"merge_strategy"`, `"package_manager"`).
    pub topic: String,
    pub severity: ConflictSeverity,
    pub summary: String,
    pub origin_a: InstructionOrigin,
    pub origin_b: InstructionOrigin,
    /// Owner-facing question naming both origins and asking which rule wins.
    pub resolution_prompt: String,
}

/// An owner's recorded decision resolving a specific conflict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictResolution {
    pub conflict_id: String,
    /// Exact `source_path` of the winning origin (or `"custom"` with `note`).
    pub chosen_source_path: String,
    pub resolved_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Result of pre-start instruction conflict analysis.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictReport {
    pub conflicts: Vec<InstructionConflict>,
    pub sources_inspected: Vec<String>,
}

impl ConflictReport {
    pub fn has_conflicts(&self) -> bool {
        !self.conflicts.is_empty()
    }

    pub fn has_blocking(&self) -> bool {
        self.conflicts
            .iter()
            .any(|c| c.severity == ConflictSeverity::Blocking)
    }

    /// Filter out conflicts explicitly resolved by the owner.
    pub fn apply_resolutions(&mut self, resolutions: &[ConflictResolution]) {
        if resolutions.is_empty() {
            return;
        }
        let resolved_ids: HashSet<&str> =
            resolutions.iter().map(|r| r.conflict_id.as_str()).collect();
        self.conflicts
            .retain(|c| !resolved_ids.contains(c.id.as_str()));
    }

    /// Render a clear owner-facing markdown prompt listing every unresolved
    /// conflict with both exact source paths, line numbers, excerpts, and
    /// asking the owner to choose which rule should apply before starting.
    pub fn render_owner_prompt(&self) -> String {
        if self.conflicts.is_empty() {
            return String::new();
        }
        use std::fmt::Write as _;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "Conflicting instructions were detected across {} source(s). \
             Please choose which rule should apply before starting the agent:\n",
            self.sources_inspected.len()
        );
        for (idx, c) in self.conflicts.iter().enumerate() {
            let sev = match c.severity {
                ConflictSeverity::Blocking => "BLOCKING",
                ConflictSeverity::Warning => "WARNING",
            };
            let _ = writeln!(
                out,
                "{}. [{}] **{}** — {}",
                idx + 1,
                sev,
                c.topic,
                c.summary
            );
            let _ = writeln!(
                out,
                "   - Origin A ({}): `{}:{}` — \"{}\"",
                c.origin_a.label, c.origin_a.source_path, c.origin_a.line, c.origin_a.excerpt
            );
            let _ = writeln!(
                out,
                "   - Origin B ({}): `{}:{}` — \"{}\"",
                c.origin_b.label, c.origin_b.source_path, c.origin_b.line, c.origin_b.excerpt
            );
            let _ = writeln!(out, "   - Action: {}\n", c.resolution_prompt);
        }
        out.trim_end().to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Polarity {
    Positive,
    Negative,
    Neutral,
}

#[derive(Debug, Clone)]
struct ParsedDirective {
    origin: InstructionOrigin,
    normalized: String,
    polarity: Polarity,
    tokens: BTreeSet<String>,
    action_tokens: BTreeSet<String>,
    kv: Option<(String, String)>,
}

/// Inspect `sources` and report every contradictory directive across distinct
/// origins.
pub fn detect_conflicts(sources: &[InstructionSource]) -> ConflictReport {
    let sources_inspected: Vec<String> = sources
        .iter()
        .filter(|s| !s.content.trim().is_empty())
        .map(|s| s.source_path.clone())
        .collect();

    let mut directives: Vec<ParsedDirective> = Vec::new();
    for src in sources {
        if src.content.trim().is_empty() {
            continue;
        }
        extract_directives(src, &mut directives);
    }

    let mut conflicts: Vec<InstructionConflict> = Vec::new();
    let mut seen_pairs: HashSet<(String, String, String)> = HashSet::new();

    for i in 0..directives.len() {
        for j in (i + 1)..directives.len() {
            let a = &directives[i];
            let b = &directives[j];
            if same_source(&a.origin, &b.origin) {
                continue;
            }
            if let Some(conflict) = compare_directives(a, b) {
                let mut key_paths = [
                    format!(
                        "{}:{}",
                        conflict.origin_a.source_path, conflict.origin_a.line
                    ),
                    format!(
                        "{}:{}",
                        conflict.origin_b.source_path, conflict.origin_b.line
                    ),
                ];
                key_paths.sort();
                let dedup_key = (
                    conflict.topic.clone(),
                    key_paths[0].clone(),
                    key_paths[1].clone(),
                );
                if seen_pairs.insert(dedup_key) {
                    conflicts.push(conflict);
                }
            }
        }
    }

    conflicts.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.topic.cmp(&b.topic))
            .then_with(|| a.origin_a.source_path.cmp(&b.origin_a.source_path))
            .then_with(|| a.origin_b.source_path.cmp(&b.origin_b.source_path))
    });

    ConflictReport {
        conflicts,
        sources_inspected,
    }
}

fn same_source(a: &InstructionOrigin, b: &InstructionOrigin) -> bool {
    a.source_path == b.source_path && a.scope == b.scope
}

fn extract_directives(src: &InstructionSource, out: &mut Vec<ParsedDirective>) {
    let mut in_fence = false;
    let mut in_frontmatter = false;
    for (idx, raw_line) in src.content.lines().enumerate() {
        let trimmed = raw_line.trim();
        if idx == 0 && trimmed == "---" {
            in_frontmatter = true;
            continue;
        }
        if in_frontmatter {
            if trimmed == "---" || trimmed == "..." {
                in_frontmatter = false;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence
            || trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with("<!--")
            || trimmed.starts_with('|')
            || trimmed.starts_with('>')
        {
            continue;
        }
        let cleaned_line = strip_list_prefix(trimmed);
        if cleaned_line.is_empty() {
            continue;
        }
        for clause in split_clauses(cleaned_line) {
            let clause = clause.trim();
            if clause.len() < 4 {
                continue;
            }
            if let Some(parsed) = parse_directive(src, idx + 1, clause) {
                out.push(parsed);
            }
        }
    }
}

fn strip_list_prefix(s: &str) -> &str {
    let s = s.trim_start();
    if let Some(rest) = s
        .strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("+ "))
    {
        return rest.trim();
    }
    // Numbered list: `1. `, `2) `
    let digits_end = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits_end > 0 {
        let rest = &s[digits_end..];
        if let Some(after) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return after.trim();
        }
    }
    s
}

fn split_clauses(line: &str) -> Vec<&str> {
    if line.contains(';') {
        line.split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        vec![line]
    }
}

fn parse_directive(src: &InstructionSource, line: usize, clause: &str) -> Option<ParsedDirective> {
    let normalized = normalize_text(clause);
    if normalized.is_empty() {
        return None;
    }

    let kv = parse_policy_kv(&normalized);
    let polarity = classify_polarity(&normalized);
    let tokens = extract_meaningful_tokens(&normalized);
    if tokens.is_empty() && kv.is_none() {
        return None;
    }
    let action_tokens: BTreeSet<String> = tokens
        .iter()
        .filter(|t| is_action_or_domain_token(t))
        .cloned()
        .collect();

    // Only keep lines that look like rules/directives (have explicit polarity,
    // a policy key:value, or a known exclusive mode keyword).
    let has_exclusive = has_exclusive_choice_keyword(&normalized, &tokens);
    if polarity == Polarity::Neutral && kv.is_none() && !has_exclusive {
        return None;
    }

    Some(ParsedDirective {
        origin: InstructionOrigin {
            scope: src.scope,
            label: src.label.clone(),
            source_path: src.source_path.clone(),
            line,
            excerpt: clause.to_string(),
        },
        normalized,
        polarity,
        tokens,
        action_tokens,
        kv,
    })
}

fn normalize_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.chars() {
        let mapped = match ch {
            '*' | '`' | '"' | '\'' | '(' | ')' | '[' | ']' => {
                if ch == '\'' {
                    '\''
                } else {
                    ' '
                }
            }
            c if c.is_whitespace() => ' ',
            c => c.to_ascii_lowercase(),
        };
        if mapped == ' ' {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    out.trim().to_string()
}

fn parse_policy_kv(norm: &str) -> Option<(String, String)> {
    let (raw_k, raw_v) = norm.split_once(':').or_else(|| norm.split_once('='))?;
    let key = raw_k
        .split_whitespace()
        .map(stem_token)
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    let val = raw_v.trim().trim_end_matches('.').trim().to_string();
    if key.is_empty() || val.is_empty() || key.split('_').count() > 4 || val.len() > 80 {
        return None;
    }
    // Only treat recognized policy/rule keys as structured settings so ordinary
    // prose like "Note: remember to check" doesn't collide.
    let policy_roots = [
        "publish",
        "release",
        "deploy",
        "branch",
        "package",
        "merge",
        "approval",
        "visibility",
        "target",
        "registry",
        "retry",
        "timeout",
        "indent",
        "quote",
        "format",
        "lint",
        "test",
    ];
    if !policy_roots.iter().any(|r| key.contains(r)) {
        return None;
    }
    Some((key, val))
}

/// A statement about an inability can mention a domain as an incidental
/// noun ("QA cannot turn a criterion into a test"). It only establishes
/// a prohibition if directed at the reader or governing an action.
fn modal_prohibition(norm: &str) -> bool {
    let mut words = norm.split_whitespace();
    let mut previous = None;
    while let Some(word) = words.next() {
        if matches!(word, "cannot" | "can't" | "can’t") {
            if previous.is_none() || previous == Some("you") {
                return true;
            }
            let verb = words
                .clone()
                .find(|w| !w.ends_with("ly"))
                .unwrap_or_default();
            let head = verb.split('-').next().unwrap_or_default();
            if is_action_or_domain_token(&stem_token(head))
                || matches!(
                    head,
                    "run"
                        | "use"
                        | "perform"
                        | "enable"
                        | "disable"
                        | "auto"
                        | "be"
                        | "allow"
                        | "skip"
                )
            {
                return true;
            }
        }
        previous = Some(word);
    }
    false
}

/// Returns true when `"never "` is used as a prohibition rather than a
/// descriptive past-tense clause (e.g. `"checks you never ran"`).
fn has_imperative_never(norm: &str) -> bool {
    let mut rest = norm;
    while let Some(idx) = rest.find("never ") {
        let after = &rest[idx + "never ".len()..];
        let next_word = after.split_whitespace().next().unwrap_or_default();
        let next_clean = next_word.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
        if !matches!(
            next_clean,
            "" | "ran"
                | "did"
                | "was"
                | "were"
                | "had"
                | "been"
                | "happened"
                | "existed"
                | "used"
                | "tested"
                | "passed"
                | "failed"
                | "built"
                | "seen"
                | "touched"
        ) {
            return true;
        }
        rest = after;
    }
    false
}

fn classify_polarity(norm: &str) -> Polarity {
    const NEGATIVE_PHRASES: &[&str] = &[
        "do not ",
        "don't ",
        "must not ",
        "mustn't ",
        "should not ",
        "shouldn't ",
        "forbid ",
        "forbidden",
        "prohibit ",
        "prohibited",
        "disallow ",
        "disallowed",
        "disable ",
        "disabled",
        "avoid ",
        "refuse ",
        "ban ",
        "banned",
        "block ",
        "skip ",
        "no auto",
        "no direct",
        "no force",
        "no publish",
        "no deploy",
        "no push",
        "no merge",
        "no rebase",
        "no commit",
        "without publishing",
        "without deploying",
        "without pushing",
    ];
    if modal_prohibition(norm)
        || has_imperative_never(norm)
        || NEGATIVE_PHRASES.iter().any(|p| norm.contains(p))
    {
        return Polarity::Negative;
    }

    const POSITIVE_MODALS: &[&str] = &[
        "always ",
        "must ",
        "require ",
        "required",
        "automatically",
        "auto-publish",
        "auto publish",
        "auto-deploy",
        "auto deploy",
        "auto-merge",
        "auto merge",
        "allow ",
        "allowed",
        "enable ",
        "enabled",
        "prefer ",
        "should ",
        "enforce ",
    ];
    const POSITIVE_IMPERATIVE_STARTS: &[&str] = &[
        "use ", "run ", "publish ", "deploy ", "push ", "merge ", "rebase ", "squash ", "commit ",
    ];
    if POSITIVE_MODALS
        .iter()
        .any(|p| norm.starts_with(p) || norm.contains(&format!(" {p}")))
        || POSITIVE_IMPERATIVE_STARTS
            .iter()
            .any(|p| norm.starts_with(p))
    {
        return Polarity::Positive;
    }

    Polarity::Neutral
}

fn extract_meaningful_tokens(norm: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for raw in norm.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-') {
        let tok = raw.trim_matches('-').trim_matches('_');
        if tok.len() < 2 {
            continue;
        }
        // Split hyphenated compounds like `auto-publish` into both parts so
        // `auto-publish` matches `publish automatically`.
        if tok.contains('-') {
            for part in tok.split('-') {
                let stemmed = stem_token(part);
                if stemmed.len() >= 2 && !is_stop_word(&stemmed) {
                    out.insert(stemmed);
                }
            }
        }
        let stemmed = stem_token(tok);
        if stemmed.len() >= 2 && !is_stop_word(&stemmed) {
            out.insert(stemmed);
        }
    }
    out
}

fn stem_token(raw: &str) -> String {
    let t = raw.trim().to_ascii_lowercase();
    match t.as_str() {
        "publishing" | "published" | "publishes" | "publication" => "publish".into(),
        "releases" | "releasing" | "released" => "release".into(),
        "deploying" | "deployed" | "deploys" | "deployment" | "deployments" => "deploy".into(),
        "pushing" | "pushed" | "pushes" => "push".into(),
        "merging" | "merged" | "merges" => "merge".into(),
        "rebasing" | "rebased" | "rebases" => "rebase".into(),
        "squashing" | "squashed" | "squashes" => "squash".into(),
        "committing" | "committed" | "commits" => "commit".into(),
        "testing" | "tested" | "tests" => "test".into(),
        "approving" | "approved" | "approvals" | "approve" => "approval".into(),
        "automatically" | "automated" | "automatic" | "auto" => "auto".into(),
        "manually" | "manual" => "manual".into(),
        "branches" => "branch".into(),
        "packages" | "packaging" => "package".into(),
        "retries" | "retrying" | "retried" => "retry".into(),
        "secrets" => "secret".into(),
        "migrations" => "migration".into(),
        "tags" | "tagging" | "tagged" => "tag".into(),
        "quotes" => "quote".into(),
        "tabs" => "tab".into(),
        "spaces" => "space".into(),
        "publicly" => "public".into(),
        "privately" => "private".into(),
        _ => {
            if t.len() > 4 && t.ends_with('s') && !t.ends_with("ss") {
                t[..t.len() - 1].to_string()
            } else {
                t
            }
        }
    }
}

fn is_stop_word(t: &str) -> bool {
    matches!(
        t,
        "the"
            | "and"
            | "for"
            | "with"
            | "from"
            | "that"
            | "this"
            | "into"
            | "onto"
            | "over"
            | "after"
            | "before"
            | "when"
            | "while"
            | "then"
            | "than"
            | "only"
            | "all"
            | "any"
            | "each"
            | "every"
            | "always"
            | "never"
            | "must"
            | "should"
            | "not"
            | "do"
            | "don"
            | "cannot"
            | "can"
            | "will"
            | "would"
            | "may"
            | "are"
            | "is"
            | "be"
            | "to"
            | "of"
            | "in"
            | "on"
            | "at"
            | "by"
            | "as"
            | "or"
            | "an"
            | "if"
            | "it"
            | "its"
            | "our"
            | "your"
            | "their"
            | "use"
            | "require"
            | "required"
            | "allow"
            | "allowed"
            | "forbid"
            | "forbidden"
            | "prohibit"
            | "prohibited"
            | "disallow"
            | "disallowed"
            | "avoid"
            | "prefer"
            | "enable"
            | "enabled"
            | "disable"
            | "disabled"
            | "without"
            | "skip"
            | "block"
            | "ban"
            | "banned"
            | "refuse"
            | "please"
            | "rule"
            | "policy"
    )
}

fn is_action_or_domain_token(t: &str) -> bool {
    matches!(
        t,
        "publish"
            | "release"
            | "deploy"
            | "push"
            | "merge"
            | "rebase"
            | "squash"
            | "commit"
            | "force"
            | "test"
            | "lint"
            | "format"
            | "migrate"
            | "migration"
            | "delete"
            | "drop"
            | "tag"
            | "package"
            | "npm"
            | "pnpm"
            | "yarn"
            | "bun"
            | "cargo"
            | "docker"
            | "branch"
            | "main"
            | "production"
            | "staging"
            | "public"
            | "private"
            | "secret"
            | "approval"
            | "changelog"
            | "telemetry"
    )
}

fn has_exclusive_choice_keyword(norm: &str, tokens: &BTreeSet<String>) -> bool {
    if tokens.iter().any(|t| {
        matches!(
            t.as_str(),
            "npm"
                | "pnpm"
                | "yarn"
                | "bun"
                | "rebase"
                | "squash"
                | "auto"
                | "manual"
                | "public"
                | "private"
                | "tab"
                | "space"
                | "staging"
                | "production"
        )
    }) {
        return true;
    }
    norm.contains("dry-run")
        || norm.contains("dry run")
        || norm.contains("merge commit")
        || norm.contains("single quote")
        || norm.contains("double quote")
}

/// Returns true when a negative marker in `norm` directly governs `topic`
/// (e.g. `"never publish"`, `"cannot run integration tests"`, `"forbid force-push"`,
/// `"auto-publish is forbidden"`), rather than negating an unrelated verb that
/// merely mentions `topic` elsewhere (e.g. `"don't say weak test"`,
/// `"you cannot judge whether a test"`).
fn negation_governs_topic(norm: &str, topic: &str) -> bool {
    const MARKERS: &[&str] = &[
        "do not ",
        "don't ",
        "must not ",
        "mustn't ",
        "should not ",
        "shouldn't ",
        "never ",
        "cannot ",
        "can't ",
        "can’t ",
        "forbid ",
        "prohibit ",
        "disallow ",
        "disable ",
        "avoid ",
        "refuse ",
        "ban ",
        "block ",
        "skip ",
        "without ",
        "no ",
    ];

    let matches_topic = |word: &str| -> bool {
        let clean = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
        if clean.is_empty() {
            return false;
        }
        if stem_token(clean) == topic {
            return true;
        }
        clean.contains('-') && clean.split('-').any(|part| stem_token(part) == topic)
    };

    for marker in MARKERS {
        let mut rest = norm;
        while let Some(idx) = rest.find(marker) {
            // Require marker to begin at a word boundary.
            let boundary_ok = idx == 0
                || !rest[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_');
            let after = &rest[idx + marker.len()..];
            if boundary_ok {
                let clause_tail = after
                    .split(['.', ',', ';', ':', '—', '–'])
                    .next()
                    .unwrap_or_default();
                let words: Vec<&str> = clause_tail.split_whitespace().take(6).collect();
                // Skip leading adverbs (e.g. "automatically", "directly", "blindly").
                let first_idx = words
                    .iter()
                    .position(|w| !w.ends_with("ly") && !matches!(*w, "automatically" | "directly"))
                    .unwrap_or(words.len());
                if let Some(&first) = words.get(first_idx) {
                    if matches_topic(first) {
                        return true;
                    }
                    let first_clean =
                        first.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
                    let head = first_clean.split('-').next().unwrap_or_default();
                    let generic_exec_verb = matches!(
                        head,
                        "run"
                            | "execute"
                            | "perform"
                            | "use"
                            | "auto"
                            | "allow"
                            | "enable"
                            | "add"
                            | "write"
                            | "create"
                            | "make"
                            | "do"
                            | "be"
                            | "apply"
                            | "force"
                    );
                    if generic_exec_verb
                        && words[first_idx + 1..]
                            .iter()
                            .take(4)
                            .any(|w| matches_topic(w))
                    {
                        return true;
                    }
                }
            }
            rest = after;
        }
    }

    // Passive prohibition: "<topic> is/are forbidden/prohibited/disallowed/disabled/banned".
    const PASSIVE_BANS: &[&str] = &[
        "forbidden",
        "prohibited",
        "disallowed",
        "disabled",
        "banned",
    ];
    let words: Vec<&str> = norm.split_whitespace().collect();
    for (i, w) in words.iter().enumerate() {
        if matches_topic(w) {
            let window = &words[i + 1..words.len().min(i + 5)];
            if window.iter().any(|next| {
                let clean = next.trim_matches(|c: char| !c.is_alphanumeric());
                PASSIVE_BANS.contains(&clean)
            }) {
                return true;
            }
        }
    }

    false
}

fn compare_directives(a: &ParsedDirective, b: &ParsedDirective) -> Option<InstructionConflict> {
    // 1. Structured key:value contradiction (same policy key, different values).
    if let (Some((ka, va)), Some((kb, vb))) = (&a.kv, &b.kv) {
        if ka == kb && va != vb {
            return Some(build_conflict(
                ka,
                ConflictSeverity::Blocking,
                format!(
                    "Conflicting `{ka}` policy values (`{va}` vs `{vb}`) across {} and {}.",
                    a.origin.label, b.origin.label
                ),
                &a.origin,
                &b.origin,
            ));
        }
    }

    // 2. Publish/deploy automation contradiction: auto-publish vs manual approval / dry-run.
    if let Some(topic) = shared_publish_or_deploy_topic(a, b) {
        let a_auto = is_auto_publish(a);
        let b_auto = is_auto_publish(b);
        let a_manual = is_manual_gate(a);
        let b_manual = is_manual_gate(b);
        if (a_auto && b_manual) || (b_auto && a_manual) {
            return Some(build_conflict(
                topic,
                ConflictSeverity::Blocking,
                format!(
                    "Conflicting {topic} automation rules: one origin allows automatic {topic} \
                     while the other requires manual approval or blocks automatic {topic}."
                ),
                &a.origin,
                &b.origin,
            ));
        }

        // Public vs private publish visibility conflict.
        let a_pub = a.polarity != Polarity::Negative && a.tokens.contains("public");
        let b_pub = b.polarity != Polarity::Negative && b.tokens.contains("public");
        let a_priv = a.polarity != Polarity::Negative && a.tokens.contains("private");
        let b_priv = b.polarity != Polarity::Negative && b.tokens.contains("private");
        if (a_pub && b_priv) || (b_pub && a_priv) {
            return Some(build_conflict(
                &format!("{topic}_visibility"),
                ConflictSeverity::Blocking,
                format!(
                    "Conflicting {topic} visibility rules (`public` vs `private`) across {} and {}.",
                    a.origin.label, b.origin.label
                ),
                &a.origin,
                &b.origin,
            ));
        }
    }

    // 3. Direct polarity contradiction (Positive vs Negative on shared action/subject).
    if matches!(
        (a.polarity, b.polarity),
        (Polarity::Positive, Polarity::Negative) | (Polarity::Negative, Polarity::Positive)
    ) {
        let neg = if a.polarity == Polarity::Negative {
            a
        } else {
            b
        };
        let shared_actions: Vec<&String> = a
            .action_tokens
            .intersection(&b.action_tokens)
            .filter(|topic| negation_governs_topic(&neg.normalized, topic))
            .collect();
        let shared_all: Vec<&String> = a.tokens.intersection(&b.tokens).collect();
        if !shared_actions.is_empty()
            && (shared_all.len() >= 2 || is_strong_standalone_conflict(&shared_actions, a, b))
        {
            let topic = shared_actions[0].clone();
            return Some(build_conflict(
                &topic,
                ConflictSeverity::Blocking,
                format!(
                    "Contradictory `{topic}` rules: {} permits/requires it while {} forbids/disables it.",
                    if a.polarity == Polarity::Positive {
                        &a.origin.label
                    } else {
                        &b.origin.label
                    },
                    if a.polarity == Polarity::Negative {
                        &a.origin.label
                    } else {
                        &b.origin.label
                    }
                ),
                &a.origin,
                &b.origin,
            ));
        }
    }

    // 4. Mutually exclusive positive tool/strategy choices.
    if a.polarity == Polarity::Positive && b.polarity == Polarity::Positive {
        if let Some((topic, choice_a, choice_b, severity)) = exclusive_choice_conflict(a, b) {
            return Some(build_conflict(
                topic,
                severity,
                format!(
                    "Mutually exclusive {topic} directives (`{choice_a}` vs `{choice_b}`) across {} and {}.",
                    a.origin.label, b.origin.label
                ),
                &a.origin,
                &b.origin,
            ));
        }
    }

    None
}

fn shared_publish_or_deploy_topic(
    a: &ParsedDirective,
    b: &ParsedDirective,
) -> Option<&'static str> {
    for topic in ["publish", "release", "deploy", "push"] {
        if a.tokens.contains(topic) && b.tokens.contains(topic) {
            return Some(topic);
        }
    }
    // Also treat `publish` + `release` together as publish rules.
    let a_pub_rel = a.tokens.contains("publish") || a.tokens.contains("release");
    let b_pub_rel = b.tokens.contains("publish") || b.tokens.contains("release");
    if a_pub_rel && b_pub_rel {
        return Some("publish");
    }
    None
}

fn is_auto_publish(d: &ParsedDirective) -> bool {
    if d.polarity == Polarity::Negative {
        return false;
    }
    d.tokens.contains("auto")
        || d.normalized.contains("without approval")
        || d.normalized.contains("without asking")
        || d.normalized.contains("always publish")
        || d.normalized.contains("always deploy")
}

fn is_manual_gate(d: &ParsedDirective) -> bool {
    d.polarity == Polarity::Negative
        || d.tokens.contains("manual")
        || d.tokens.contains("approval")
        || d.normalized.contains("dry-run")
        || d.normalized.contains("dry run")
        || d.normalized.contains("ask before")
        || d.normalized.contains("confirm before")
        || d.normalized.contains("human signoff")
        || d.normalized.contains("human sign-off")
}

fn is_strong_standalone_conflict(
    shared_actions: &[&String],
    a: &ParsedDirective,
    b: &ParsedDirective,
) -> bool {
    // Even short concise directives like "Always publish" vs "Never publish"
    // or "Allow force-push" vs "Forbid force-push" are direct contradictions.
    let short_both = a.tokens.len() <= 3 && b.tokens.len() <= 3;
    let critical = shared_actions.iter().any(|t| {
        matches!(
            t.as_str(),
            "publish" | "release" | "deploy" | "push" | "merge" | "rebase" | "squash" | "force"
        )
    });
    short_both && critical
}

fn exclusive_choice_conflict(
    a: &ParsedDirective,
    b: &ParsedDirective,
) -> Option<(&'static str, &'static str, &'static str, ConflictSeverity)> {
    const GROUPS: &[(&str, &[&str], ConflictSeverity)] = &[
        (
            "package_manager",
            &["npm", "pnpm", "yarn", "bun"],
            ConflictSeverity::Warning,
        ),
        (
            "merge_strategy",
            &["rebase", "squash", "merge commit"],
            ConflictSeverity::Warning,
        ),
        ("indentation", &["tab", "space"], ConflictSeverity::Warning),
        (
            "quote_style",
            &["single quote", "double quote"],
            ConflictSeverity::Warning,
        ),
    ];

    for (topic, choices, severity) in GROUPS {
        let a_hits: Vec<&str> = choices
            .iter()
            .copied()
            .filter(|c| matches_choice(a, c))
            .collect();
        let b_hits: Vec<&str> = choices
            .iter()
            .copied()
            .filter(|c| matches_choice(b, c))
            .collect();
        // Skip if either directive mentions multiple choices (e.g. comparative note).
        if a_hits.len() == 1 && b_hits.len() == 1 && a_hits[0] != b_hits[0] {
            // For `tab`/`space` require indentation/formatting context so prose
            // about "disk space" doesn't collide with "tab key".
            if *topic == "indentation"
                && !((a.normalized.contains("indent") || a.normalized.contains("format"))
                    && (b.normalized.contains("indent") || b.normalized.contains("format")))
            {
                continue;
            }
            return Some((topic, a_hits[0], b_hits[0], *severity));
        }
    }
    None
}

fn matches_choice(d: &ParsedDirective, choice: &str) -> bool {
    if choice.contains(' ') {
        d.normalized.contains(choice)
    } else {
        d.tokens.contains(choice)
    }
}

fn build_conflict(
    topic: &str,
    severity: ConflictSeverity,
    summary: String,
    a: &InstructionOrigin,
    b: &InstructionOrigin,
) -> InstructionConflict {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    topic.hash(&mut h);
    a.source_path.hash(&mut h);
    a.line.hash(&mut h);
    b.source_path.hash(&mut h);
    b.line.hash(&mut h);
    let id = format!("conflict-{:016x}", h.finish());

    let resolution_prompt = format!(
        "Which `{topic}` rule should take precedence before starting? \
         Choose `{}` ({}) or `{}` ({}).",
        a.source_path, a.label, b.source_path, b.label
    );

    InstructionConflict {
        id,
        topic: topic.to_string(),
        severity,
        summary,
        origin_a: a.clone(),
        origin_b: b.clone(),
        resolution_prompt,
    }
}

/// Group conflicts by topic for quick summary rendering.
pub fn conflicts_by_topic(report: &ConflictReport) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for c in &report.conflicts {
        *counts.entry(c.topic.clone()).or_insert(0) += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_testability_skills_do_not_prohibit_writing_tests() {
        let skill = |name: &str, content: &str| InstructionSource {
            scope: InstructionScope::Skill,
            label: name.into(),
            source_path: format!("skills/{name}/SKILL.md"),
            content: content.into(),
        };
        let grill = skill("grill", "**Testability is non-negotiable.** Any acceptance criterion a QA cannot turn into a pass/fail test is a defect you must name.");
        let cases = skill(
            "story-test-cases",
            "You write the test cases a developer must satisfy and a Product Owner will approve.",
        );
        let report = detect_conflicts(&[grill, cases]);
        assert!(!report.has_conflicts(), "{report:?}");

        for ban in [
            "The agent cannot run integration tests.",
            "You can’t run integration tests.",
            "Never run integration tests.",
        ] {
            let denied = skill("restricted", ban);
            let required = skill("required", "Always run integration tests.");
            assert!(
                detect_conflicts(&[denied, required]).has_blocking(),
                "{ban}"
            );
        }
    }

    #[test]
    fn detects_conflicting_publish_rules_across_two_scopes_with_exact_origins() {
        let sources = vec![
            InstructionSource {
                scope: InstructionScope::RepoFile,
                label: "Repo CLAUDE.md".into(),
                source_path: "/work/demo/CLAUDE.md".into(),
                content:
                    "# Release\n- Always publish releases automatically to npm after CI passes.\n"
                        .into(),
            },
            InstructionSource {
                scope: InstructionScope::WorkspaceDecisions,
                label: "Workspace decisions".into(),
                source_path: "workspace.settings.context.decisions_md".into(),
                content: "- Never publish releases automatically; require manual approval.\n"
                    .into(),
            },
        ];

        let report = detect_conflicts(&sources);
        assert!(report.has_conflicts(), "expected conflict report");
        assert!(report.has_blocking(), "publish conflict must be blocking");
        let c = &report.conflicts[0];
        assert_eq!(c.topic, "publish");
        assert_eq!(c.origin_a.source_path, "/work/demo/CLAUDE.md");
        assert_eq!(c.origin_a.line, 2);
        assert_eq!(
            c.origin_b.source_path,
            "workspace.settings.context.decisions_md"
        );
        assert_eq!(c.origin_b.line, 1);
        assert!(c.resolution_prompt.contains("/work/demo/CLAUDE.md"));
        assert!(c
            .resolution_prompt
            .contains("workspace.settings.context.decisions_md"));

        let prompt = report.render_owner_prompt();
        assert!(prompt.contains("Origin A"));
        assert!(prompt.contains("Origin B"));
        assert!(prompt.contains("/work/demo/CLAUDE.md:2"));
        assert!(prompt.contains("workspace.settings.context.decisions_md:1"));
    }

    #[test]
    fn detects_auto_vs_manual_approval_and_key_value_publish_conflicts() {
        let sources = vec![
            InstructionSource {
                scope: InstructionScope::Skill,
                label: "Skill `release`".into(),
                source_path: "/lib/skills/release/SKILL.md".into(),
                content: "Publish target: production\nAuto-publish packages on merge.\n".into(),
            },
            InstructionSource {
                scope: InstructionScope::RepoRules,
                label: "Repo rules".into(),
                source_path: "workspace.settings.context.repo_rules_md".into(),
                content:
                    "Publish target: staging\nRequire manual approval before publishing packages.\n"
                        .into(),
            },
        ];

        let report = detect_conflicts(&sources);
        assert!(report.conflicts.len() >= 2, "{:?}", report.conflicts);
        assert!(report.conflicts.iter().any(|c| c.topic == "publish_target"));
        assert!(report.conflicts.iter().any(|c| c.topic == "publish"));
    }

    #[test]
    fn detects_mutually_exclusive_tool_and_merge_choices() {
        let sources = vec![
            InstructionSource {
                scope: InstructionScope::WorkspaceExtra,
                label: "Workspace context".into(),
                source_path: "workspace.settings.context.extra_context_md".into(),
                content: "Always use pnpm for installs.\nPrefer squash for feature branches.\n"
                    .into(),
            },
            InstructionSource {
                scope: InstructionScope::RepoFile,
                label: "Repo AGENTS.md".into(),
                source_path: "/repo/AGENTS.md".into(),
                content: "Use npm for all package installs.\nAlways rebase feature branches.\n"
                    .into(),
            },
        ];

        let report = detect_conflicts(&sources);
        assert!(report
            .conflicts
            .iter()
            .any(|c| c.topic == "package_manager" && c.severity == ConflictSeverity::Warning));
        assert!(report
            .conflicts
            .iter()
            .any(|c| c.topic == "merge_strategy" && c.severity == ConflictSeverity::Warning));
    }

    #[test]
    fn aligned_rules_and_code_blocks_do_not_false_positive() {
        let sources = vec![
            InstructionSource {
                scope: InstructionScope::WorkspaceDecisions,
                label: "Workspace decisions".into(),
                source_path: "workspace.settings.context.decisions_md".into(),
                content: "Never publish without human approval.\n```bash\nnpm publish\n```\n"
                    .into(),
            },
            InstructionSource {
                scope: InstructionScope::RepoFile,
                label: "Repo CLAUDE.md".into(),
                source_path: "/repo/CLAUDE.md".into(),
                content: "Do not publish releases without manual approval.\n".into(),
            },
        ];

        let report = detect_conflicts(&sources);
        assert!(
            !report.has_conflicts(),
            "aligned rules must not conflict: {:?}",
            report.conflicts
        );
    }

    #[test]
    fn owner_resolution_clears_resolved_conflict() {
        let sources = vec![
            InstructionSource {
                scope: InstructionScope::RepoFile,
                label: "Repo CLAUDE.md".into(),
                source_path: "/repo/CLAUDE.md".into(),
                content: "Always publish releases automatically.\n".into(),
            },
            InstructionSource {
                scope: InstructionScope::WorkspaceDecisions,
                label: "Workspace decisions".into(),
                source_path: "workspace.settings.context.decisions_md".into(),
                content: "Never publish releases automatically.\n".into(),
            },
        ];

        let mut report = detect_conflicts(&sources);
        assert_eq!(report.conflicts.len(), 1);
        let id = report.conflicts[0].id.clone();
        report.apply_resolutions(&[ConflictResolution {
            conflict_id: id,
            chosen_source_path: "workspace.settings.context.decisions_md".into(),
            resolved_by: "alice".into(),
            note: Some("Workspace approval gate takes precedence".into()),
        }]);
        assert!(!report.has_conflicts());
        assert_eq!(report.render_owner_prompt(), "");
    }

    #[test]
    fn yaml_frontmatter_is_ignored_while_preserving_body_line_numbers() {
        let skill_a = InstructionSource {
            scope: InstructionScope::Skill,
            label: "Skill `commit-message`".into(),
            source_path: "/lib/skills/commit-message/SKILL.md".into(),
            content: "---\ndescription: Use BEFORE running git commit or pushing branches.\ncategory: development\n---\n\n# Commit\nAlways publish releases automatically.\n".into(),
        };
        let skill_b = InstructionSource {
            scope: InstructionScope::Skill,
            label: "Skill `guard`".into(),
            source_path: "/lib/skills/guard/SKILL.md".into(),
            content: "---\ndescription: Never commit or push without review.\n---\n\n# Guard\nNever publish releases automatically.\n".into(),
        };
        let report = detect_conflicts(&[skill_a, skill_b]);
        assert!(
            report
                .conflicts
                .iter()
                .all(|c| c.origin_a.line >= 6 && c.origin_b.line >= 5),
            "frontmatter lines must not be reported as conflicts: {:?}",
            report.conflicts
        );
        let publish = report
            .conflicts
            .iter()
            .find(|c| c.topic == "publish")
            .expect("body publish contradiction should still be detected");
        assert_eq!(publish.origin_a.line, 7);
        assert_eq!(publish.origin_b.line, 6);
    }

    #[test]
    fn bundled_skills_and_repo_docs_do_not_trigger_blocking_false_positives() {
        let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let mut sources = Vec::new();
        for rel in ["CLAUDE.md", "AGENTS.md"] {
            let p = workspace_root.join(rel);
            if p.is_file() {
                sources.push(InstructionSource {
                    scope: InstructionScope::RepoFile,
                    label: format!("Repo {rel}"),
                    source_path: p.to_string_lossy().into_owned(),
                    content: std::fs::read_to_string(&p).unwrap(),
                });
            }
        }
        let report = detect_conflicts(&sources);
        assert!(
            !report.has_blocking(),
            "repo AGENTS.md/CLAUDE.md must not produce blocking conflicts: {:?}",
            report.conflicts
        );

        // Even when all bundled development/review/product skills are pinned
        // simultaneously alongside AGENTS.md and CLAUDE.md, prose like
        // "checks you never ran" or table/blockquote notes must not trigger
        // blocking conflicts.
        let assets = workspace_root.join("crates/otto-skills/assets");
        let mut pinned_sources = sources;
        for dir in [
            assets.join("product-skills"),
            assets.join("skills/development"),
            assets.join("skills/review"),
            assets.join("skills/insights"),
        ] {
            if !dir.is_dir() {
                continue;
            }
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let skill_md = entry.path().join("SKILL.md");
                if skill_md.is_file() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    pinned_sources.push(InstructionSource {
                        scope: InstructionScope::Skill,
                        label: format!("Skill `{name}`"),
                        source_path: skill_md.to_string_lossy().into_owned(),
                        content: std::fs::read_to_string(&skill_md).unwrap(),
                    });
                }
            }
        }
        let pinned_report = detect_conflicts(&pinned_sources);
        assert!(
            !pinned_report.has_blocking(),
            "pinned bundled skills + repo docs must not produce blocking false positives: {:?}",
            pinned_report.conflicts
        );
    }
}
