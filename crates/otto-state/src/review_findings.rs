//! Persistent finding identity for the A1 verified-review loop.
//!
//! A "finding" is a deduplicated, fingerprinted review comment tracked across
//! multiple review runs. Each run computes a sha2 fingerprint for each finding
//! and UPSERTs into `review_findings` with lifecycle transitions:
//!   brand-new → `open`
//!   was `open`, absent this run → `resolved`
//!   was `resolved` or `declined`, reappears → `regressed`
//!
//! The `state` column (added by migration 0054) is the authoritative lifecycle
//! field; the legacy `status` column from 0049 is no longer written here.

use crate::DbPool;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::convert::{dberr, fmt};
use otto_core::finding::{Finding, FindingSeverity, FindingStatus};
use otto_core::{new_id, Error, Id, Result};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Lifecycle states for a review finding (matches the `state` column values).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingState {
    Open,
    Fixing,
    Resolved,
    Regressed,
    Declined,
}

impl FindingState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Fixing => "fixing",
            Self::Resolved => "resolved",
            Self::Regressed => "regressed",
            Self::Declined => "declined",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "open" => Some(Self::Open),
            "fixing" => Some(Self::Fixing),
            "resolved" => Some(Self::Resolved),
            "regressed" => Some(Self::Regressed),
            "declined" => Some(Self::Declined),
            _ => None,
        }
    }
}

/// A review finding row as returned by the list/update routes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewFindingRow {
    pub id: String,
    pub review_id: String,
    pub fingerprint: String,
    pub path: Option<String>,
    pub line: Option<i64>,
    pub severity: String,
    pub category: Option<String>,
    pub body: String,
    pub state: FindingState,
    pub fix_session_id: Option<String>,
    pub updated_at: String,
}

/// Input for creating or upserting a finding within a review run.
pub struct NewFinding<'a> {
    pub review_id: &'a str,
    pub workspace_id: &'a str,
    pub repo_id: &'a str,
    /// `None` for a local (non-PR) review — those dedup across the repo's local
    /// runs (fingerprint scope `pr_number = 0`), not across runs of a PR.
    /// Stored as the `0` sentinel in the NOT NULL column.
    pub pr_number: Option<u64>,
    pub path: Option<&'a str>,
    pub line: Option<i64>,
    pub line_end: Option<i64>,
    pub severity: &'a str,
    pub category: Option<&'a str>,
    pub title: &'a str,
    pub body: &'a str,
    pub evidence: &'a str,
    pub agent_reasoning_summary: &'a str,
    pub suggested_fix: Option<&'a str>,
    pub produced_by_agent: Option<&'a str>,
    pub reviewer: &'a str,
    /// sha2 hex fingerprint — computed by `compute_fingerprint`.
    pub fingerprint: &'a str,
    /// The review run id used to populate first_seen_run / last_seen_run.
    pub run_id: &'a str,
}

/// A partial update of a finding's workflow artifact/gate fields. Each `Some`
/// is written; `None` keeps the current value. Never includes `status` (use
/// [`ReviewFindingsRepo::set_status`] for that).
#[derive(Debug, Clone, Default)]
pub struct FindingPatch {
    pub linked_commit: Option<String>,
    pub linked_test: Option<String>,
    pub jira_key: Option<String>,
    pub jira_url: Option<String>,
    pub fix_session_id: Option<String>,
    pub repo_rule_id: Option<String>,
    pub requires_human_approval: Option<bool>,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
    pub approval_decision: Option<String>,
    pub reviewer: Option<String>,
    pub produced_by_agent: Option<String>,
}

// ---------------------------------------------------------------------------
// Fingerprint computation
// ---------------------------------------------------------------------------

/// Compute a stable sha2-256 fingerprint for a finding across runs.
///
/// Inputs: repo slug + PR number + normalized path + category + first 512 chars
/// of body text. Case-normalised and stripped of leading/trailing whitespace so
/// minor reformatting across runs doesn't create new fingerprints.
pub fn compute_fingerprint(
    repo_id: &str,
    pr_number: u64,
    path: Option<&str>,
    category: Option<&str>,
    body: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(repo_id.as_bytes());
    hasher.update(b"|");
    hasher.update(pr_number.to_string().as_bytes());
    hasher.update(b"|");
    hasher.update(path.unwrap_or("").trim().to_lowercase().as_bytes());
    hasher.update(b"|");
    hasher.update(category.unwrap_or("").trim().to_lowercase().as_bytes());
    hasher.update(b"|");
    hasher.update(normalized_body_cap(body).as_bytes());
    hex::encode(hasher.finalize())
}

/// Stable (v2) finding fingerprint: repo + PR scope + normalized path +
/// category + an `anchor` chosen by [`finding_anchor`].
///
/// The legacy [`compute_fingerprint`] hashed the summarizer-written BODY, which
/// the summarizer re-words on every run — so the same defect got a new key each
/// time, never deduped (`occurrence_count` stayed 1) and never regressed. The
/// anchor is instead the text of the code line the finding points at (which
/// survives the line moving), falling back to the normalized title. The `v2|`
/// domain tag keeps the two schemes from ever colliding.
pub fn compute_finding_fingerprint(
    repo_id: &str,
    pr_number: u64,
    path: Option<&str>,
    category: Option<&str>,
    anchor: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"v2|");
    hasher.update(repo_id.as_bytes());
    hasher.update(b"|");
    hasher.update(pr_number.to_string().as_bytes());
    hasher.update(b"|");
    hasher.update(
        normalize_finding_path(path.unwrap_or(""))
            .to_lowercase()
            .as_bytes(),
    );
    hasher.update(b"|");
    hasher.update(category.unwrap_or("").trim().to_lowercase().as_bytes());
    hasher.update(b"|");
    hasher.update(anchor.as_bytes());
    hex::encode(hasher.finalize())
}

/// Repo-relative path normalization shared by the fingerprint and the
/// diff-scope match: trim, drop a leading `./`.
pub fn normalize_finding_path(path: &str) -> &str {
    let p = path.trim();
    p.strip_prefix("./").unwrap_or(p)
}

/// Normalize free text for anchoring: lowercase, keep only alphanumerics,
/// collapse every run of anything else into one space. Re-indentation,
/// punctuation tweaks and case changes therefore don't move the key.
pub fn normalize_anchor_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_space = false;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.extend(ch.to_lowercase());
        } else {
            pending_space = true;
        }
    }
    out
}

/// Choose the fingerprint anchor for a finding. Preference order:
/// 1. the anchored code line's text, when it is distinctive (a bare `}` or
///    `return` would merge unrelated findings, so under 8 normalized chars is
///    ignored) — stable across re-wording AND across the line moving;
/// 2. the normalized title;
/// 3. the capped, normalized body (the legacy material) as a last resort.
pub fn finding_anchor(line_text: Option<&str>, title: &str, body: &str) -> String {
    if let Some(t) = line_text {
        let n = normalize_anchor_text(t);
        if n.chars().count() >= 8 {
            return format!("line:{n}");
        }
    }
    let t = normalize_anchor_text(title);
    if !t.is_empty() {
        return format!("title:{t}");
    }
    format!("body:{}", normalized_body_cap(body))
}

/// Compute a lowercase hex SHA-256 digest over arbitrary bytes.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

/// Normalize a code snippet for behavioral-change fingerprinting:
/// - normalizes line endings (`\r\n` / `\r` -> `\n`),
/// - drops blank / whitespace-only lines,
/// - trims leading/trailing indentation on each line, and
/// - collapses runs of horizontal whitespace (`' '`, `'\t'`) outside quoted
///   string literals into a single space while preserving every operator,
///   identifier, punctuation mark, and literal verbatim.
///
/// Pure re-indentation, trailing spaces, or blank-line churn keep the exact
/// same normalized form; any behavioral edit (operator, condition, constant,
/// call target, or string literal change) produces a distinct form.
pub fn normalize_code_snippet(snippet: &str) -> String {
    let mut normalized_lines: Vec<String> = Vec::new();
    for raw_line in snippet.replace("\r\n", "\n").replace('\r', "\n").lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut line = String::with_capacity(trimmed.len());
        let mut in_quote: Option<char> = None;
        let mut escaped = false;
        let mut pending_space = false;

        for ch in trimmed.chars() {
            if let Some(q) = in_quote {
                line.push(ch);
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == q {
                    in_quote = None;
                }
                continue;
            }
            if ch == '"' || ch == '\'' {
                if pending_space && !line.is_empty() {
                    line.push(' ');
                }
                pending_space = false;
                in_quote = Some(ch);
                line.push(ch);
            } else if ch == ' ' || ch == '\t' {
                pending_space = true;
            } else {
                if pending_space && !line.is_empty() {
                    line.push(' ');
                }
                pending_space = false;
                line.push(ch);
            }
        }
        if !line.is_empty() {
            normalized_lines.push(line);
        }
    }
    normalized_lines.join("\n")
}

/// Compute a stable SHA-256 content hash over a normalized code snippet.
pub fn normalized_snippet_hash(snippet: &str) -> String {
    let normalized = normalize_code_snippet(snippet);
    let mut hasher = Sha256::new();
    hasher.update(b"snippet:v1|");
    hasher.update(normalized.as_bytes());
    hex::encode(hasher.finalize())
}

/// Body normalization shared by [`compute_fingerprint`] and
/// [`fallback_dedupe_key`]: trim, cap to 512 chars (unicode-safe via char
/// boundary), lowercase — so tiny wording changes don't produce distinct keys.
fn normalized_body_cap(body: &str) -> String {
    let body_trimmed = body.trim();
    let cap = body_trimmed
        .char_indices()
        .nth(512)
        .map(|(i, _)| i)
        .unwrap_or(body_trimmed.len());
    body_trimmed[..cap].to_lowercase()
}

/// Dedupe key for the deterministic summarizer FALLBACK — collapses the same
/// issue reported by multiple review agents. Normalized (path, line-bucket,
/// body): raw per-agent findings carry no category, so a 10-line bucket plus
/// the fingerprint body normalization stands in for it. Not persisted; only
/// used to merge duplicates within a single run.
pub fn fallback_dedupe_key(path: Option<&str>, line: Option<u32>, body: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(path.unwrap_or("").trim().to_lowercase().as_bytes());
    hasher.update(b"|");
    hasher.update(
        line.map(|l| l / 10)
            .unwrap_or(u32::MAX)
            .to_string()
            .as_bytes(),
    );
    hasher.update(b"|");
    hasher.update(normalized_body_cap(body).as_bytes());
    hex::encode(hasher.finalize())
}

// ---------------------------------------------------------------------------
// Repository
// ---------------------------------------------------------------------------

/// Aggregate readiness counts for a review (computed in 1 SQL query without
/// decoding multi-KB `Finding` bodies/evidence).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReviewReadinessCounts {
    pub total: u64,
    pub unresolved: u64,
    pub blockers: u64,
}

#[derive(Clone)]
pub struct ReviewFindingsRepo {
    pool: DbPool,
}

impl ReviewFindingsRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    // -- Row mapping ----------------------------------------------------------

    const FINDING_SUMMARY_COLS: &'static str = "id, review_id, fingerprint, path, line, severity, \
        category, body, state, fix_session_id, updated_at";

    const FINDING_FULL_COLS: &'static str = "id, review_id, workspace_id, repo_id, pr_number, \
        fingerprint, severity, category, path, line, line_end, title, body, evidence, \
        agent_reasoning_summary, suggested_fix, status, linked_commit, linked_test, reviewer, \
        state, requires_human_approval, approval_decision, approved_by, approved_at, jira_key, \
        jira_url, produced_by_agent, repo_rule_id, fix_session_id, occurrence_count, created_at, \
        updated_at";

    const FINDING_FULL_R_COLS: &'static str = "r.id, r.review_id, r.workspace_id, r.repo_id, \
        r.pr_number, r.fingerprint, r.severity, r.category, r.path, r.line, r.line_end, r.title, \
        r.body, r.evidence, r.agent_reasoning_summary, r.suggested_fix, r.status, \
        r.linked_commit, r.linked_test, r.reviewer, r.state, r.requires_human_approval, \
        r.approval_decision, r.approved_by, r.approved_at, r.jira_key, r.jira_url, \
        r.produced_by_agent, r.repo_rule_id, r.fix_session_id, r.occurrence_count, r.created_at, \
        r.updated_at";

    fn row_to_finding(r: &sqlx::sqlite::SqliteRow) -> Result<ReviewFindingRow> {
        let state_raw: String = r.try_get("state").unwrap_or_else(|_| "open".to_string());
        Ok(ReviewFindingRow {
            id: r.get("id"),
            review_id: r.get("review_id"),
            fingerprint: r.get("fingerprint"),
            path: r.get("path"),
            line: r.get("line"),
            severity: r.try_get("severity").unwrap_or_else(|_| "info".to_string()),
            category: r.try_get("category").ok(),
            body: r.get("body"),
            state: FindingState::parse(&state_raw).unwrap_or(FindingState::Open),
            fix_session_id: r.try_get("fix_session_id").ok().flatten(),
            updated_at: r.try_get("updated_at").unwrap_or_else(|_| String::new()),
        })
    }

    // -- Queries --------------------------------------------------------------

    /// List all findings for a review run (latest run for the pr).
    pub async fn list_for_review(&self, review_id: &Id) -> Result<Vec<ReviewFindingRow>> {
        let observations = self.observations(review_id).await?;
        if !observations.is_empty() || self.has_snapshot(review_id).await? {
            return observations
                .into_iter()
                .map(|f| {
                    Ok(ReviewFindingRow {
                        id: f.id,
                        review_id: f.review_id,
                        fingerprint: f.fingerprint,
                        path: f.path,
                        line: f.line.map(i64::from),
                        severity: f.severity.as_str().into(),
                        category: f.category,
                        body: f.body,
                        state: FindingState::parse(&f.state)
                            .ok_or_else(|| Error::Internal("unknown finding state".into()))?,
                        fix_session_id: f.fix_session_id,
                        updated_at: f.updated_at,
                    })
                })
                .collect();
        }
        let sql = format!(
            "SELECT {} FROM review_findings WHERE review_id = ? ORDER BY severity DESC, path, line",
            Self::FINDING_SUMMARY_COLS
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(review_id)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list findings for review"))?;
        rows.iter().map(Self::row_to_finding).collect()
    }

    /// Upsert a finding from the current run, applying the engine DETECTION
    /// lifecycle (the `state` axis ONLY — the workflow `status` is owned by the
    /// action endpoints and is NEVER touched here, so human triage survives a
    /// re-review; §15.1). Returns the full [`Finding`] and whether it was newly
    /// created (so the caller can append a `created` audit event).
    ///
    /// Dedup key: `(workspace, repo, pr, fingerprint)` — PR reviews across runs
    /// of that PR, local reviews (`pr_number=None`, the `0` sentinel) across the
    /// repo's local runs. Local findings used to dedup only within their own
    /// `review_id`, so no local finding could ever re-occur or regress; with a
    /// content-anchored fingerprint ([`compute_finding_fingerprint`]) the same
    /// defect on the same code is recognized run over run.
    pub async fn upsert(&self, f: &NewFinding<'_>) -> Result<(Finding, bool)> {
        self.upsert_tracked(f, None).await
    }

    /// [`upsert`](Self::upsert) that also matches an existing row stored under
    /// `legacy_fingerprint` (the pre-v2 body hash), so findings recorded before
    /// the fingerprint change are recognized — and re-keyed to `f.fingerprint`
    /// — instead of being resolved as "absent" and duplicated. The matching
    /// row carries the latest observation. A code-line fingerprint can match
    /// even when the claim or severity changes. Never score the old text or
    /// overwrite human triage. Original drafts remain in pr_review_comments.
    pub async fn upsert_tracked(
        &self,
        f: &NewFinding<'_>,
        legacy_fingerprint: Option<&str>,
    ) -> Result<(Finding, bool)> {
        self.record(f, legacy_fingerprint, None).await
    }

    /// Serialize lookup and write, including the immutable review evidence.
    pub async fn record(
        &self,
        f: &NewFinding<'_>,
        legacy_fingerprint: Option<&str>,
        comment_id: Option<&str>,
    ) -> Result<(Finding, bool)> {
        let mut tx = self.pool.begin().await.map_err(dberr("begin finding"))?;
        let now = fmt(Utc::now());
        let severity = FindingSeverity::normalize(f.severity); // normalize on write
        let pr_col = f.pr_number.unwrap_or(0) as i64;
        let legacy = legacy_fingerprint.unwrap_or(f.fingerprint);

        // Locate any existing row for this fingerprint within its dedup scope,
        // preferring an exact (v2) match over a legacy one, then the newest.
        let existing: Option<sqlx::sqlite::SqliteRow> = sqlx::query(
            "SELECT id FROM review_findings \
             WHERE workspace_id = ? AND repo_id = ? AND pr_number = ? \
               AND fingerprint IN (?, ?) \
             ORDER BY (fingerprint = ?) DESC, updated_at DESC \
             LIMIT 1",
        )
        .bind(f.workspace_id)
        .bind(f.repo_id)
        .bind(pr_col)
        .bind(f.fingerprint)
        .bind(legacy)
        .bind(f.fingerprint)
        .fetch_optional(&mut *tx)
        .await
        .map_err(dberr("upsert finding lookup"))?;

        let (id, created) = if let Some(row) = existing {
            let existing_id: String = row.get("id");
            // Reappearance of a resolved/declined finding → regressed (detection
            // axis); open / fixing / regressed keep as-is. Decided IN the UPDATE
            // against the row's state at write time, so a user's resolve/decline
            // landing after the lookup becomes `regressed`, never a stale `open`.
            sqlx::query(
                "UPDATE review_findings \
                 SET state = CASE WHEN state IN ('resolved', 'declined') THEN 'regressed' ELSE state END, \
                     review_id = ?, last_seen_run = ?, last_seen_review_id = ?, \
                     fingerprint = ?, path = COALESCE(?, path), line = ?, line_end = ?, \
                     severity = ?, category = ?, title = ?, body = ?, evidence = ?, \
                     agent_reasoning_summary = ?, suggested_fix = ?, \
                     occurrence_count = occurrence_count + (last_seen_review_id IS NOT ? AND NOT EXISTS (SELECT 1 FROM review_occurrences WHERE review_id = ? AND finding_id = review_findings.id)), updated_at = ? \
                 WHERE id = ?",
            )
            .bind(f.review_id)
            .bind(f.run_id)
            .bind(f.review_id)
            .bind(f.fingerprint)
            .bind(f.path)
            .bind(f.line)
            .bind(f.line_end)
            .bind(severity.as_str())
            .bind(f.category)
            .bind(f.title)
            .bind(f.body)
            .bind(f.evidence)
            .bind(f.agent_reasoning_summary)
            .bind(f.suggested_fix)
            .bind(f.review_id)
            .bind(f.review_id)
            .bind(&now)
            .bind(&existing_id)
            .execute(&mut *tx)
            .await
            .map_err(dberr("upsert finding update"))?;
            (existing_id, false)
        } else {
            // Brand-new finding for this fingerprint.
            let id = new_id();
            sqlx::query(
                "INSERT INTO review_findings \
                 (id, workspace_id, repo_id, pr_number, review_id, fingerprint, \
                  path, line, line_end, severity, category, title, body, evidence, \
                  agent_reasoning_summary, suggested_fix, reviewer, produced_by_agent, \
                  status, state, first_seen_review_id, last_seen_review_id, \
                  first_seen_run, last_seen_run, occurrence_count, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, \
                         'open', 'open', ?, ?, ?, ?, 1, ?, ?)",
            )
            .bind(&id)
            .bind(f.workspace_id)
            .bind(f.repo_id)
            .bind(pr_col)
            .bind(f.review_id)
            .bind(f.fingerprint)
            .bind(f.path)
            .bind(f.line)
            .bind(f.line_end)
            .bind(severity.as_str())
            .bind(f.category)
            .bind(f.title)
            .bind(f.body)
            .bind(f.evidence)
            .bind(f.agent_reasoning_summary)
            .bind(f.suggested_fix)
            .bind(f.reviewer)
            .bind(f.produced_by_agent)
            .bind(f.review_id) // first_seen_review_id
            .bind(f.review_id) // last_seen_review_id
            .bind(f.run_id) // first_seen_run
            .bind(f.run_id) // last_seen_run
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await
            .map_err(dberr("upsert finding insert"))?;
            (id, true)
        };
        let sql = format!(
            "SELECT {} FROM review_findings WHERE id = ?",
            Self::FINDING_FULL_COLS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&id)
            .fetch_one(&mut *tx)
            .await
            .map_err(dberr("read occurrence"))?;
        let finding = Self::row_to_full(&row)?;
        sqlx::query("INSERT INTO review_occurrences(review_id,finding_id,comment_id,observation) VALUES(?,?,?,?)
            ON CONFLICT(review_id,finding_id) DO UPDATE SET active=1, comment_id=excluded.comment_id, observation=excluded.observation")
            .bind(f.review_id).bind(&id).bind(comment_id)
            .bind(serde_json::to_string(&finding).map_err(|e| Error::Internal(e.to_string()))?)
            .execute(&mut *tx).await.map_err(dberr("record finding occurrence"))?;
        tx.commit().await.map_err(dberr("commit finding"))?;
        Ok((finding, created))
    }

    async fn has_snapshot(&self, review: &str) -> Result<bool> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM review_prior_evidence WHERE review_id=?)")
            .bind(review)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("check review snapshot"))
    }

    pub async fn freeze_prior(&self, review: &str, findings: &[Finding]) -> Result<()> {
        sqlx::query("INSERT INTO review_prior_evidence(review_id,evidence) VALUES(?,?) ON CONFLICT DO NOTHING")
            .bind(review).bind(serde_json::to_string(findings).map_err(|e| Error::Internal(e.to_string()))?)
            .execute(&self.pool).await.map_err(dberr("freeze prior evidence"))?;
        Ok(())
    }

    pub async fn frozen_prior(&self, review: &str) -> Result<Option<Vec<Finding>>> {
        let raw: Option<String> =
            sqlx::query_scalar("SELECT evidence FROM review_prior_evidence WHERE review_id=?")
                .bind(review)
                .fetch_optional(&self.pool)
                .await
                .map_err(dberr("read prior evidence"))?;
        raw.map(|s| serde_json::from_str(&s).map_err(|e| Error::Internal(e.to_string())))
            .transpose()
    }

    pub async fn occurrence_links(&self, review: &str) -> Result<Vec<(Id, Id)>> {
        sqlx::query_as("SELECT comment_id,finding_id FROM review_occurrences WHERE review_id=? AND active=1 AND comment_id IS NOT NULL")
            .bind(review).fetch_all(&self.pool).await.map_err(dberr("read occurrence links"))
    }

    /// Legacy reviews have only the board projection. Preserve the current
    /// human disposition while reading machine evidence as it was observed.
    pub async fn observations(&self, review: &str) -> Result<Vec<Finding>> {
        let rows = sqlx::query(
            "SELECT r.status, r.reviewer, r.approval_decision, r.approved_by, \
                    r.approved_at, r.linked_commit, r.linked_test, o.observation \
             FROM review_occurrences o \
             JOIN review_findings r ON r.id = o.finding_id \
             WHERE o.review_id = ? AND o.active = 1 \
             ORDER BY o.rowid",
        )
        .bind(review)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("read review evidence"))?;
        rows.iter()
            .map(|row| {
                let status_raw: String =
                    row.try_get("status").unwrap_or_else(|_| "open".to_string());
                let mut f: Finding = serde_json::from_str(row.get("observation"))
                    .map_err(|e| Error::Internal(e.to_string()))?;
                f.status = FindingStatus::parse(&status_raw).unwrap_or(FindingStatus::Open);
                f.reviewer = row.try_get("reviewer").unwrap_or_default();
                f.approval_decision = row.try_get("approval_decision").ok().flatten();
                f.approved_by = row.try_get("approved_by").ok().flatten();
                f.approved_at = row.try_get("approved_at").ok().flatten();
                f.linked_commit = row.try_get("linked_commit").ok().flatten();
                f.linked_test = row.try_get("linked_test").ok().flatten();
                Ok(f)
            })
            .collect()
    }

    /// Mark the `open` / `fixing` findings for (workspace, repo, pr) that are
    /// NOT in `seen_fingerprints` as `resolved` (they disappeared from this
    /// run), limited to the files the run actually re-evaluated. Findings
    /// already in a terminal or manually-set state are left untouched. With `Some(paths)` only findings whose `path` is
    /// in `paths` can resolve (path-less findings never do); an empty slice
    /// resolves nothing. `None` = the whole (repo, pr) scope — right for a PR,
    /// whose every run reviews the same change, and WRONG for local reviews:
    /// those all share the `pr_number = 0` sentinel, so an unscoped call from
    /// one branch's review resolved every open local finding in the repo.
    ///
    /// `branch` narrows further to findings last raised by a review of THAT
    /// source branch (`review_run_context`): two branches editing the same
    /// file must not close each other's findings — branch B's review never
    /// contained branch A's code. Findings from reviews with no recorded
    /// branch are then out of scope (left open, never wrongly resolved).
    #[allow(clippy::too_many_arguments)]
    pub async fn resolve_absent_scoped(
        &self,
        workspace_id: &str,
        repo_id: &str,
        pr_number: u64,
        seen_fingerprints: &[&str],
        run_id: &str,
        paths: Option<&[&str]>,
        branch: Option<&str>,
    ) -> Result<u64> {
        if paths.is_some_and(|p| p.is_empty()) {
            return Ok(0);
        }
        // SQLite doesn't support `IN (?)` with a slice directly; build the
        // placeholder lists. Safe: only `?` markers are interpolated.
        let marks = |n: usize| vec!["?"; n].join(", ");
        let mut sql = String::from(
            "UPDATE review_findings \
             SET state = 'resolved', last_seen_run = ?, updated_at = ? \
             WHERE workspace_id = ? AND repo_id = ? AND pr_number = ? \
               AND state IN ('open', 'fixing')",
        );
        if !seen_fingerprints.is_empty() {
            sql.push_str(&format!(
                " AND fingerprint NOT IN ({})",
                marks(seen_fingerprints.len())
            ));
        }
        if let Some(p) = paths {
            sql.push_str(&format!(" AND path IN ({})", marks(p.len())));
        }
        if branch.is_some() {
            sql.push_str(
                " AND review_id IN \
                 (SELECT review_id FROM review_run_context WHERE source_branch = ?)",
            );
        }
        let now = fmt(Utc::now());
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(run_id)
            .bind(&now)
            .bind(workspace_id)
            .bind(repo_id)
            .bind(pr_number as i64);
        for fp in seen_fingerprints {
            q = q.bind(*fp);
        }
        for p in paths.unwrap_or(&[]) {
            q = q.bind(*p);
        }
        if let Some(b) = branch {
            q = q.bind(b);
        }
        let res = q
            .execute(&self.pool)
            .await
            .map_err(dberr("resolve absent findings"))?;
        Ok(res.rows_affected())
    }

    /// Flip the given findings' DETECTION `state` to `resolved`: prior findings
    /// a later run explicitly confirmed fixed (the scope assessment said
    /// `fixed` with evidence and the final verifier agreed). By id, never by
    /// absence. A finding this run raised again (`review_id = run_id`) is
    /// left alone, as is one already settled (`resolved` / `declined`); the
    /// workflow `status` (human triage) is never written. Returns rows changed.
    pub async fn resolve_confirmed(&self, ids: &[&str], run_id: &str) -> Result<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        let sql = format!(
            "UPDATE review_findings SET state = 'resolved', last_seen_run = ?, updated_at = ? \
             WHERE id IN ({}) AND review_id != ? AND state IN ('open', 'fixing', 'regressed')",
            vec!["?"; ids.len()].join(", ")
        );
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(run_id)
            .bind(fmt(Utc::now()));
        for id in ids {
            q = q.bind(*id);
        }
        let res = q
            .bind(run_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("resolve confirmed findings"))?;
        Ok(res.rows_affected())
    }

    /// Close (`state` → `declined`) the findings whose latest sighting is
    /// `review_id`, still open, promoted from a draft whose body starts with
    /// `mark` (an unverified claim), that this attempt did not raise again
    /// (`seen_fingerprints`) and that no current comment links to (`linked`
    /// ids). A summarizer re-run of the same review calls it: the earlier
    /// attempt's unverified claims were re-verified and their drafts replaced.
    /// The workflow `status` (human triage) is never written. Returns rows.
    pub async fn close_superseded(
        &self,
        review_id: &str,
        seen_fingerprints: &[&str],
        linked: &[&str],
        mark: &str,
    ) -> Result<u64> {
        let seen_json = serde_json::to_string(seen_fingerprints)
            .map_err(|e| Error::Internal(format!("encode seen fingerprints: {e}")))?;
        let linked_json = serde_json::to_string(linked)
            .map_err(|e| Error::Internal(format!("encode linked finding ids: {e}")))?;
        let res = sqlx::query(
            "UPDATE review_findings SET state = 'declined', updated_at = ? \
             WHERE review_id = ? AND state IN ('open', 'fixing', 'regressed') \
               AND substr(body, 1, length(?)) = ? \
               AND fingerprint NOT IN (SELECT value FROM json_each(?)) \
               AND id NOT IN (SELECT value FROM json_each(?))",
        )
        .bind(fmt(Utc::now()))
        .bind(review_id)
        .bind(mark)
        .bind(mark)
        .bind(seen_json)
        .bind(linked_json)
        .execute(&self.pool)
        .await
        .map_err(dberr("close superseded findings"))?;
        Ok(res.rows_affected())
    }

    /// Fetch a single finding row by its id.
    pub async fn get(&self, id: &Id) -> Result<ReviewFindingRow> {
        let sql = format!(
            "SELECT {} FROM review_findings WHERE id = ?",
            Self::FINDING_SUMMARY_COLS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get finding"))?;
        Self::row_to_finding(&row)
    }

    /// Update the lifecycle state (and optionally fix_session_id) of a finding.
    pub async fn set_state(
        &self,
        review_id: &Id,
        fingerprint: &str,
        new_state: FindingState,
        fix_session_id: Option<&str>,
    ) -> Result<ReviewFindingRow> {
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE review_findings \
             SET state = ?, fix_session_id = ?, updated_at = ? \
             WHERE review_id = ? AND fingerprint = ?",
        )
        .bind(new_state.as_str())
        .bind(fix_session_id)
        .bind(&now)
        .bind(review_id)
        .bind(fingerprint)
        .execute(&self.pool)
        .await
        .map_err(dberr("set finding state"))?;

        let sql = format!(
            "SELECT {} FROM review_findings WHERE review_id = ? AND fingerprint = ? LIMIT 1",
            Self::FINDING_SUMMARY_COLS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(review_id)
            .bind(fingerprint)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get finding after state update"))?;
        Self::row_to_finding(&row)
    }

    // -- Workflow (status-axis) API — used by the action endpoints ------------

    /// Map a full row to the rich [`Finding`] DTO (the workflow shape).
    fn row_to_full(r: &sqlx::sqlite::SqliteRow) -> Result<Finding> {
        let status_raw: String = r.try_get("status").unwrap_or_else(|_| "open".to_string());
        let sev_raw: String = r.try_get("severity").unwrap_or_else(|_| "info".to_string());
        let state: String = r.try_get("state").unwrap_or_else(|_| "open".to_string());
        let pr_num: i64 = r.try_get("pr_number").unwrap_or(0);
        let line: Option<i64> = r.try_get("line").ok().flatten();
        let line_end: Option<i64> = r.try_get("line_end").ok().flatten();
        let req_appr: i64 = r.try_get("requires_human_approval").unwrap_or(0);
        let occ: i64 = r.try_get("occurrence_count").unwrap_or(1);
        let category: Option<String> = r.try_get("category").ok().flatten();
        let path: Option<String> = r.try_get("path").ok().flatten();
        Ok(Finding {
            id: r.get("id"),
            review_id: r.try_get("review_id").unwrap_or_default(),
            workspace_id: r.get("workspace_id"),
            repo_id: r.get("repo_id"),
            pr_number: if pr_num > 0 {
                Some(pr_num as u64)
            } else {
                None
            },
            fingerprint: r.get("fingerprint"),
            severity: FindingSeverity::normalize(&sev_raw),
            category,
            path,
            line: line.and_then(|l| u32::try_from(l).ok()),
            line_end: line_end.and_then(|l| u32::try_from(l).ok()),
            title: r.try_get("title").unwrap_or_default(),
            body: r.try_get("body").unwrap_or_default(),
            evidence: r.try_get("evidence").unwrap_or_default(),
            agent_reasoning_summary: r.try_get("agent_reasoning_summary").unwrap_or_default(),
            suggested_fix: r.try_get("suggested_fix").ok().flatten(),
            status: FindingStatus::parse(&status_raw).unwrap_or(FindingStatus::Open),
            linked_commit: r.try_get("linked_commit").ok().flatten(),
            linked_test: r.try_get("linked_test").ok().flatten(),
            reviewer: r.try_get("reviewer").unwrap_or_default(),
            state: state.clone(),
            regressed: state == "regressed",
            requires_human_approval: req_appr != 0,
            approval_decision: r.try_get("approval_decision").ok().flatten(),
            approved_by: r.try_get("approved_by").ok().flatten(),
            approved_at: r.try_get("approved_at").ok().flatten(),
            jira_key: r.try_get("jira_key").ok().flatten(),
            jira_url: r.try_get("jira_url").ok().flatten(),
            produced_by_agent: r.try_get("produced_by_agent").ok().flatten(),
            repo_rule_id: r.try_get("repo_rule_id").ok().flatten(),
            fix_session_id: r.try_get("fix_session_id").ok().flatten(),
            occurrence_count: occ,
            created_at: r.try_get("created_at").unwrap_or_default(),
            updated_at: r.try_get("updated_at").unwrap_or_default(),
        })
    }

    /// Fetch the full workflow [`Finding`] by its stable id.
    pub async fn get_full(&self, id: &str) -> Result<Finding> {
        let sql = format!(
            "SELECT {} FROM review_findings WHERE id = ?",
            Self::FINDING_FULL_COLS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get full finding"))?;
        Self::row_to_full(&row)
    }

    /// Fetch multiple full workflow [`Finding`] rows by id in 1 batched SQLite
    /// query (`json_each`), keyed by finding id.
    pub async fn get_many_full(
        &self,
        ids: &[&str],
    ) -> Result<std::collections::HashMap<String, Finding>> {
        let mut out = std::collections::HashMap::with_capacity(ids.len());
        if ids.is_empty() {
            return Ok(out);
        }
        let ids_json = serde_json::to_string(ids).map_err(|e| Error::Internal(e.to_string()))?;
        let sql = format!(
            "SELECT {} FROM json_each(?1) ids JOIN review_findings r ON r.id = ids.value",
            Self::FINDING_FULL_R_COLS
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&ids_json)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("get many full findings"))?;
        for row in &rows {
            let f = Self::row_to_full(row)?;
            out.insert(f.id.clone(), f);
        }
        Ok(out)
    }

    /// Compute `(total, unresolved, blockers)` for `review_id` in 1 SQL query
    /// without transferring finding bodies/evidence, matching
    /// [`Self::list_full_for_review`] for both occurrence-snapshot and legacy
    /// reviews.
    pub async fn readiness_counts(&self, review_id: &str) -> Result<ReviewReadinessCounts> {
        let row: (i64, i64, i64) = sqlx::query_as(
            "WITH has_occ AS (
                 SELECT EXISTS(SELECT 1 FROM review_occurrences WHERE review_id = ?1 AND active = 1)
                     OR EXISTS(SELECT 1 FROM review_prior_evidence WHERE review_id = ?1) AS snap
             ),
             src AS (
                 SELECT r.status AS status,
                        COALESCE(json_extract(o.observation, '$.severity'), r.severity) AS severity
                   FROM review_occurrences o
                   JOIN review_findings r ON r.id = o.finding_id
                  WHERE (SELECT snap FROM has_occ) = 1
                    AND o.review_id = ?1 AND o.active = 1
                 UNION ALL
                 SELECT r.status AS status, r.severity AS severity
                   FROM review_findings r
                  WHERE (SELECT snap FROM has_occ) = 0
                    AND r.review_id = ?1
             )
             SELECT COUNT(*),
                    COALESCE(SUM(CASE WHEN COALESCE(status, 'open') NOT IN ('false_positive', 'verified', 'waived')
                                      THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN COALESCE(status, 'open') NOT IN ('false_positive', 'verified', 'waived')
                                       AND lower(trim(COALESCE(severity, 'info'))) IN ('critical', 'blocker', 'bug', 'high', 'error', 'major')
                                      THEN 1 ELSE 0 END), 0)
               FROM src",
        )
        .bind(review_id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("review readiness counts"))?;
        Ok(ReviewReadinessCounts {
            total: row.0.max(0) as u64,
            unresolved: row.1.max(0) as u64,
            blockers: row.2.max(0) as u64,
        })
    }

    /// List the full workflow findings for a review run (the board data).
    pub async fn list_full_for_review(&self, review_id: &str) -> Result<Vec<Finding>> {
        let snapshot = self.observations(review_id).await?;
        if !snapshot.is_empty() || self.has_snapshot(review_id).await? {
            return Ok(snapshot);
        }
        let sql = format!(
            "SELECT {} FROM review_findings WHERE review_id = ? ORDER BY created_at",
            Self::FINDING_FULL_COLS
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(review_id)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list full findings"))?;
        rows.iter().map(Self::row_to_full).collect()
    }

    /// Rerun lineage includes original discoveries even after dedup moves their
    /// current review_id to a later run. Inherited ids live in the scope plan.
    pub async fn list_seen_for_review(&self, review_id: &str) -> Result<Vec<Finding>> {
        let snapshot = self.observations(review_id).await?;
        if !snapshot.is_empty() || self.has_snapshot(review_id).await? {
            return Ok(snapshot);
        }
        let sql = format!(
            "SELECT {} FROM review_findings WHERE review_id = ? OR first_seen_review_id = ? ORDER BY created_at",
            Self::FINDING_FULL_COLS
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(review_id)
            .bind(review_id)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list historical review findings"))?;
        rows.iter().map(Self::row_to_full).collect()
    }

    /// Transition a finding's workflow `status` (validated against the machine).
    /// `actor` becomes the finding's current `reviewer`. Same-status is an
    /// idempotent no-op; an illegal edge returns `Error::Invalid`.
    pub async fn set_status(&self, id: &str, to: FindingStatus, actor: &str) -> Result<Finding> {
        let cur = self.get_full(id).await?;
        if cur.status != to && !cur.status.can_transition(to) {
            return Err(Error::Invalid(format!(
                "illegal finding transition {} -> {}",
                cur.status.as_str(),
                to.as_str()
            )));
        }
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE review_findings SET status = ?, reviewer = ?, updated_at = ? WHERE id = ?",
        )
        .bind(to.as_str())
        .bind(actor)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set finding status"))?;
        self.get_full(id).await
    }

    /// Patch the workflow artifact/gate fields (each `Some` is written, `None`
    /// keeps the existing value via `COALESCE`). Never touches `status`.
    pub async fn set_fields(&self, id: &str, p: &FindingPatch) -> Result<Finding> {
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE review_findings SET \
             linked_commit = COALESCE(?, linked_commit), \
             linked_test = COALESCE(?, linked_test), \
             jira_key = COALESCE(?, jira_key), \
             jira_url = COALESCE(?, jira_url), \
             fix_session_id = COALESCE(?, fix_session_id), \
             repo_rule_id = COALESCE(?, repo_rule_id), \
             requires_human_approval = COALESCE(?, requires_human_approval), \
             approved_by = COALESCE(?, approved_by), \
             approved_at = COALESCE(?, approved_at), \
             approval_decision = COALESCE(?, approval_decision), \
             reviewer = COALESCE(?, reviewer), \
             produced_by_agent = COALESCE(?, produced_by_agent), \
             updated_at = ? \
             WHERE id = ?",
        )
        .bind(&p.linked_commit)
        .bind(&p.linked_test)
        .bind(&p.jira_key)
        .bind(&p.jira_url)
        .bind(&p.fix_session_id)
        .bind(&p.repo_rule_id)
        .bind(p.requires_human_approval.map(i64::from))
        .bind(&p.approved_by)
        .bind(&p.approved_at)
        .bind(&p.approval_decision)
        .bind(&p.reviewer)
        .bind(&p.produced_by_agent)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set finding fields"))?;
        self.get_full(id).await
    }

    /// List all tracked findings in a `(workspace, repo, pr_number)` dedup scope
    /// (`pr_number = None` selects local reviews stored under sentinel `0`).
    pub async fn list_for_scope(
        &self,
        workspace_id: &str,
        repo_id: &str,
        pr_number: Option<u64>,
    ) -> Result<Vec<Finding>> {
        let pr_col = pr_number.unwrap_or(0) as i64;
        let sql = format!(
            "SELECT {} FROM review_findings \
             WHERE workspace_id = ? AND repo_id = ? AND pr_number = ? \
             ORDER BY created_at, id",
            Self::FINDING_FULL_COLS
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(workspace_id)
            .bind(repo_id)
            .bind(pr_col)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list findings for scope"))?;
        rows.iter().map(Self::row_to_full).collect()
    }

    /// Relocate a finding to a new path / line range / fingerprint after a file
    /// rename or non-behavioral hunk shift while strictly preserving the human
    /// workflow `status`, detection `state`, approval fields, and reviewer.
    pub async fn apply_rename_carryover(
        &self,
        id: &str,
        new_path: &str,
        new_line: Option<u32>,
        new_line_end: Option<u32>,
        new_fingerprint: &str,
    ) -> Result<Finding> {
        let norm_path = normalize_finding_path(new_path);
        let (line, line_end) = otto_core::finding::normalize_line_range(new_line, new_line_end);
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE review_findings \
             SET path = ?, line = ?, line_end = ?, fingerprint = ?, updated_at = ? \
             WHERE id = ?",
        )
        .bind(norm_path)
        .bind(line.map(i64::from))
        .bind(line_end.map(i64::from))
        .bind(new_fingerprint)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("apply finding rename carryover"))?;
        self.get_full(id).await
    }

    /// Relocate a finding and reopen it because its anchored code / behavioral
    /// condition materially changed. Resets workflow `status` to `open`, clears
    /// stale approval metadata, records `actor` as `reviewer`, and marks
    /// previously closed detection states (`resolved` / `declined`) as
    /// `regressed`.
    pub async fn reopen_after_material_change(
        &self,
        id: &str,
        new_path: &str,
        new_line: Option<u32>,
        new_line_end: Option<u32>,
        new_fingerprint: &str,
        actor: &str,
    ) -> Result<Finding> {
        let norm_path = normalize_finding_path(new_path);
        let (line, line_end) = otto_core::finding::normalize_line_range(new_line, new_line_end);
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE review_findings \
             SET path = ?, line = ?, line_end = ?, fingerprint = ?, \
                 status = 'open', \
                 state = CASE WHEN state IN ('resolved', 'declined') THEN 'regressed' ELSE state END, \
                 approval_decision = NULL, approved_by = NULL, approved_at = NULL, \
                 reviewer = ?, updated_at = ? \
             WHERE id = ?",
        )
        .bind(norm_path)
        .bind(line.map(i64::from))
        .bind(line_end.map(i64::from))
        .bind(new_fingerprint)
        .bind(actor)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("reopen finding after material change"))?;
        self.get_full(id).await
    }
}

// ---------------------------------------------------------------------------
// Unit tests — lifecycle transitions + fingerprint stability
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_is_stable_across_identical_inputs() {
        let fp1 = compute_fingerprint(
            "repo-abc",
            42,
            Some("src/main.rs"),
            Some("bug"),
            "use of unsafe block",
        );
        let fp2 = compute_fingerprint(
            "repo-abc",
            42,
            Some("src/main.rs"),
            Some("bug"),
            "use of unsafe block",
        );
        assert_eq!(fp1, fp2);
    }

    #[test]
    fn fingerprint_normalises_case_and_whitespace() {
        let fp1 = compute_fingerprint(
            "repo-abc",
            42,
            Some("src/main.rs"),
            Some("Bug"),
            "  Use of Unsafe Block  ",
        );
        let fp2 = compute_fingerprint(
            "repo-abc",
            42,
            Some("src/main.rs"),
            Some("bug"),
            "use of unsafe block",
        );
        assert_eq!(
            fp1, fp2,
            "fingerprints must be case-and-whitespace normalised"
        );
    }

    #[test]
    fn fingerprint_differs_on_different_path() {
        let fp1 = compute_fingerprint("repo", 1, Some("a.rs"), None, "issue");
        let fp2 = compute_fingerprint("repo", 1, Some("b.rs"), None, "issue");
        assert_ne!(fp1, fp2);
    }

    #[test]
    fn fingerprint_differs_on_different_pr() {
        let fp1 = compute_fingerprint("repo", 1, None, None, "issue");
        let fp2 = compute_fingerprint("repo", 2, None, None, "issue");
        assert_ne!(fp1, fp2);
    }

    #[test]
    fn finding_state_round_trip() {
        for (s, expected) in &[
            ("open", FindingState::Open),
            ("fixing", FindingState::Fixing),
            ("resolved", FindingState::Resolved),
            ("regressed", FindingState::Regressed),
            ("declined", FindingState::Declined),
        ] {
            let parsed = FindingState::parse(s).expect("parseable");
            assert_eq!(&parsed, expected);
            assert_eq!(parsed.as_str(), *s);
        }
    }

    #[test]
    fn unknown_state_parses_to_none() {
        assert!(FindingState::parse("garbage").is_none());
    }

    async fn mem_pool() -> DbPool {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(false);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();
        pool.into()
    }

    fn sample<'a>(fp: &'a str, severity: &'a str) -> NewFinding<'a> {
        NewFinding {
            review_id: "rev1",
            workspace_id: "ws1",
            repo_id: "repo1",
            pr_number: Some(7),
            path: Some("src/db.rs"),
            line: Some(42),
            line_end: Some(48),
            severity,
            category: Some("security"),
            title: "SQL injection",
            body: "format! into a query",
            evidence: "let q = format!(\"... {}\", name);",
            agent_reasoning_summary: "user input reaches the query unescaped",
            suggested_fix: Some("use a parameterized query"),
            produced_by_agent: Some("grill"),
            reviewer: "grill",
            fingerprint: fp,
            run_id: "run1",
        }
    }

    #[tokio::test]
    async fn equivalent_workflow_posts_share_one_claim_and_a_retry_replaces_only_its_verdict() {
        use otto_core::domain::{CommentSeverity, CommentState};
        let pool = mem_pool().await;
        let reviews = crate::ReviewsRepo::new(pool.clone());
        let findings = ReviewFindingsRepo::new(pool);
        let mut ids = vec![];
        for body in ["first wording", "second wording"] {
            let review = reviews.create_review(&"repo1".into(), 7).await.unwrap();
            let mut claim = sample("same cause", "warn");
            claim.review_id = &review.id;
            claim.body = body;
            findings.freeze_prior(&review.id, &[]).await.unwrap();
            let c = reviews
                .add_comment(
                    &review.id,
                    claim.path,
                    Some(42),
                    CommentSeverity::Warn,
                    body,
                )
                .await
                .unwrap();
            findings.record(&claim, None, Some(&c.id)).await.unwrap();
            ids.push((review.id, c.id));
        }
        let (a, b) = tokio::join!(
            reviews.claim_workflow_post(&ids[0].1),
            reviews.claim_workflow_post(&ids[1].1)
        );
        let won = a.unwrap();
        assert_ne!(won, b.unwrap());
        let (review, id) = &ids[usize::from(!won)];
        let (other, second) = &ids[usize::from(won)];
        reviews
            .set_comment_state(id, CommentState::Approved, true)
            .await
            .unwrap();
        reviews.delete_draft_comments(review).await.unwrap();
        assert!(findings.list_for_review(review).await.unwrap().is_empty());
        assert!(reviews.get_comment(id).await.unwrap().posted);
        assert_eq!(findings.list_for_review(other).await.unwrap().len(), 1);
        assert!(!reviews.claim_workflow_post(second).await.unwrap());
    }

    #[tokio::test]
    async fn overlapping_reviews_keep_their_own_evidence_after_a_retry_and_another_pr() {
        let repo = ReviewFindingsRepo::new(mem_pool().await);
        let mut first = sample("one trigger", "warn");
        first.evidence = "threshold";
        let mut second = sample("one trigger", "bug");
        second.review_id = "rev2";
        second.evidence = "older context";
        let (a, b) = tokio::join!(repo.upsert(&first), repo.upsert(&second));
        let original = a.unwrap().0;
        assert_eq!(original.id, b.unwrap().0.id);
        let mut third = sample("one trigger", "info");
        third.review_id = "rev3";
        third.evidence = "withdrawn";
        repo.upsert(&third).await.unwrap();
        second.evidence = "confirmed";
        assert_eq!(repo.upsert(&second).await.unwrap().0.occurrence_count, 3);
        third.review_id = "other";
        third.pr_number = Some(8);
        assert_ne!(original.id, repo.upsert(&third).await.unwrap().0.id);
        for (id, evidence, severity) in [
            ("rev1", "threshold", "medium"),
            ("rev2", "confirmed", "high"),
            ("rev3", "withdrawn", "info"),
        ] {
            let seen = repo.list_seen_for_review(id).await.unwrap();
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0].id, original.id);
            assert_eq!(seen[0].review_id, id);
            assert_eq!(seen[0].evidence, evidence);
            assert_eq!(seen[0].severity.as_str(), severity);
        }
    }

    #[tokio::test]
    async fn original_review_keeps_finding_identity_after_three_reruns() {
        let repo = ReviewFindingsRepo::new(mem_pool().await);
        let (original, _) = repo.upsert(&sample("same-fix", "bug")).await.unwrap();
        for review_id in ["rev2", "rev3"] {
            let mut again = sample("same-fix", "bug");
            again.review_id = review_id;
            let (updated, created) = repo.upsert(&again).await.unwrap();
            assert!(!created);
            assert_eq!(updated.id, original.id);
        }
        assert_eq!(repo.list_full_for_review("rev1").await.unwrap().len(), 1);
        let historical = repo.list_seen_for_review("rev1").await.unwrap();
        assert_eq!(historical.len(), 1);
        assert_eq!(historical[0].id, original.id);
        assert_eq!(historical[0].review_id, "rev1");
        // A persisted prior scope references this stable id even when no fresh
        // comment re-emits it; the next assessment can still load the evidence.
        assert_eq!(
            repo.get_full(&original.id).await.unwrap().evidence,
            original.evidence
        );
    }

    #[tokio::test]
    async fn upsert_enriches_and_dedups_then_workflow_status_survives() {
        let repo = ReviewFindingsRepo::new(mem_pool().await);

        // First sighting → created, all 11 fields populated, severity normalized.
        let (f, created) = repo.upsert(&sample("fp-aaa", "bug")).await.unwrap();
        assert!(created);
        assert_eq!(f.status, FindingStatus::Open);
        assert_eq!(f.severity, FindingSeverity::High); // bug -> high (normalized on write)
        assert_eq!(f.evidence, "let q = format!(\"... {}\", name);");
        assert_eq!(
            f.agent_reasoning_summary,
            "user input reaches the query unescaped"
        );
        assert_eq!(
            f.suggested_fix.as_deref(),
            Some("use a parameterized query")
        );
        assert_eq!(f.line, Some(42));
        assert_eq!(f.line_end, Some(48));
        assert_eq!(f.reviewer, "grill");

        // Human triages it to `verified` (workflow axis).
        let f = repo
            .set_status(&f.id, FindingStatus::Accepted, "alice")
            .await
            .unwrap();
        let f = repo
            .set_status(&f.id, FindingStatus::Verified, "alice")
            .await
            .unwrap();
        assert_eq!(f.status, FindingStatus::Verified);
        assert_eq!(f.reviewer, "alice");

        // Re-review re-emits the SAME fingerprint → dedup (not created), and the
        // engine MUST NOT clobber the human's `verified` disposition (§15.1).
        let mut second = sample("fp-aaa", "bug");
        second.review_id = "rev2";
        let (f2, created2) = repo.upsert(&second).await.unwrap();
        let (retry, _) = repo.upsert(&second).await.unwrap();
        assert_eq!(retry.occurrence_count, 2);
        assert!(!created2);
        assert_eq!(f2.id, f.id);
        assert_eq!(
            f2.status,
            FindingStatus::Verified,
            "re-detection must not reset workflow status"
        );
        assert_eq!(f2.occurrence_count, 2);
    }

    #[tokio::test]
    async fn same_anchor_scores_the_current_claim_in_both_directions() {
        let repo = ReviewFindingsRepo::new(mem_pool().await);
        let (old, _) = repo.upsert(&sample("same-line", "bug")).await.unwrap();
        let mut current = sample("same-line", "warn");
        current.review_id = "rev2";
        current.title = "Rounding";
        current.body = "Rounding differs at the threshold";
        current.evidence = "A fractional cent rounds up";
        current.agent_reasoning_summary = "Compare the credited amount";
        current.suggested_fix = None;
        let (row, created) = repo.upsert(&current).await.unwrap();
        assert!(!created);
        assert_eq!(row.id, old.id);
        assert_eq!(row.title, current.title);
        assert_eq!(row.body, current.body);
        assert_eq!(row.evidence, current.evidence);
        assert_eq!(row.agent_reasoning_summary, current.agent_reasoning_summary);
        assert!(row.suggested_fix.is_none());
        let scored = repo.list_for_review(&"rev2".to_string()).await.unwrap();
        assert_eq!(scored.len(), 1);
        assert_eq!(scored[0].severity, "medium");
        assert_eq!(scored[0].body, current.body);

        current.review_id = "rev3";
        current.severity = "bug";
        current.body = "now blocking";
        repo.upsert(&current).await.unwrap();
        let previous = repo.list_full_for_review("rev2").await.unwrap();
        assert_eq!(previous[0].body, "Rounding differs at the threshold");
        assert_eq!(previous[0].severity.as_str(), "medium");
        assert_eq!(
            repo.list_seen_for_review("rev1").await.unwrap()[0].body,
            old.body
        );
        assert_eq!(
            repo.list_for_review(&"rev3".to_string()).await.unwrap()[0].severity,
            "high"
        );
    }

    #[tokio::test]
    async fn set_status_rejects_illegal_transition() {
        let repo = ReviewFindingsRepo::new(mem_pool().await);
        let (f, _) = repo.upsert(&sample("fp-bbb", "warn")).await.unwrap();
        // open -> verified is illegal (must go via accepted/fixed)
        let err = repo.set_status(&f.id, FindingStatus::Verified, "u1").await;
        assert!(err.is_err(), "open -> verified must be rejected");
        // open -> accepted is legal
        assert!(repo
            .set_status(&f.id, FindingStatus::Accepted, "u1")
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn set_fields_patches_artifacts_only() {
        let repo = ReviewFindingsRepo::new(mem_pool().await);
        let (f, _) = repo.upsert(&sample("fp-ccc", "minor")).await.unwrap();
        let patched = repo
            .set_fields(
                &f.id,
                &FindingPatch {
                    linked_commit: Some("abc123".into()),
                    linked_test: Some("tests/db_test.rs::no_injection".into()),
                    requires_human_approval: Some(true),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(patched.linked_commit.as_deref(), Some("abc123"));
        assert_eq!(
            patched.linked_test.as_deref(),
            Some("tests/db_test.rs::no_injection")
        );
        assert!(patched.requires_human_approval);
        // status untouched by set_fields
        assert_eq!(patched.status, FindingStatus::Open);
        // a second patch leaving linked_commit None keeps the old value (COALESCE)
        let again = repo
            .set_fields(
                &f.id,
                &FindingPatch {
                    jira_key: Some("PROJ-1".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(again.linked_commit.as_deref(), Some("abc123"));
        assert_eq!(again.jira_key.as_deref(), Some("PROJ-1"));
    }

    #[tokio::test]
    async fn local_review_findings_dedup_across_local_runs() {
        let repo = ReviewFindingsRepo::new(mem_pool().await);
        let mut nf = sample("fp-ddd", "info");
        nf.pr_number = None;
        nf.review_id = "local-rev-A";
        let (a, created_a) = repo.upsert(&nf).await.unwrap();
        assert!(created_a);
        // Same fingerprint in a LATER local review → the same finding re-occurs
        // (it used to be a fresh row per review, so nothing ever deduped).
        let mut nf2 = sample("fp-ddd", "info");
        nf2.pr_number = None;
        nf2.review_id = "local-rev-B";
        nf2.line = Some(50);
        nf2.line_end = None;
        let (b, created_b) = repo.upsert(&nf2).await.unwrap();
        assert!(!created_b);
        assert_eq!(a.id, b.id);
        assert_eq!(b.occurrence_count, 2);
        // The anchor follows the latest sighting.
        assert_eq!(b.line, Some(50));
        assert_eq!(b.line_end, None);
        assert_eq!(b.review_id, "local-rev-B");
    }

    #[tokio::test]
    async fn legacy_fingerprint_is_matched_and_rekeyed() {
        let repo = ReviewFindingsRepo::new(mem_pool().await);
        let (old, _) = repo.upsert(&sample("fp-legacy", "high")).await.unwrap();
        let (again, created) = repo
            .upsert_tracked(&sample("fp-v2", "high"), Some("fp-legacy"))
            .await
            .unwrap();
        assert!(
            !created,
            "a legacy-keyed row must be recognized, not duplicated"
        );
        assert_eq!(again.id, old.id);
        assert_eq!(again.fingerprint, "fp-v2", "the row is re-keyed to v2");
    }

    #[tokio::test]
    async fn scoped_resolution_only_touches_reviewed_paths() {
        let repo = ReviewFindingsRepo::new(mem_pool().await);
        let mut in_scope = sample("fp-in", "high");
        in_scope.pr_number = None;
        in_scope.path = Some("src/a.rs");
        let mut out_of_scope = sample("fp-out", "high");
        out_of_scope.pr_number = None;
        out_of_scope.path = Some("src/other.rs");
        let mut pathless = sample("fp-none", "high");
        pathless.pr_number = None;
        pathless.path = None;
        let (a, _) = repo.upsert(&in_scope).await.unwrap();
        let (b, _) = repo.upsert(&out_of_scope).await.unwrap();
        let (c, _) = repo.upsert(&pathless).await.unwrap();

        // A later local run reviewed only src/a.rs and saw nothing there.
        let scope: &[&str] = &["src/a.rs"];
        let empty: &[&str] = &[];
        let n = repo
            .resolve_absent_scoped("ws1", "repo1", 0, empty, "run2", Some(scope), None)
            .await
            .unwrap();
        assert_eq!(n, 1);
        assert_eq!(repo.get_full(&a.id).await.unwrap().state, "resolved");
        assert_eq!(repo.get_full(&b.id).await.unwrap().state, "open");
        assert_eq!(repo.get_full(&c.id).await.unwrap().state, "open");

        // An empty scope resolves nothing.
        let n = repo
            .resolve_absent_scoped("ws1", "repo1", 0, empty, "run3", Some(empty), None)
            .await
            .unwrap();
        assert_eq!(n, 0);
    }

    /// S2-05: two local branches editing the same file never resolve each
    /// other's findings — only the reviewed branch's own absent findings go.
    #[tokio::test]
    async fn branch_scoped_resolution_leaves_other_branches_findings_open() {
        let pool = mem_pool().await;
        let repo = ReviewFindingsRepo::new(pool.clone());
        let reviews = crate::ReviewsRepo::new(pool);
        let ctx = |b: &str| crate::ReviewRunContext {
            source_branch: Some(b.into()),
            ..Default::default()
        };
        reviews
            .set_run_context(&"rev-A".to_string(), &ctx("feature/a"))
            .await
            .unwrap();
        reviews
            .set_run_context(&"rev-B1".to_string(), &ctx("feature/b"))
            .await
            .unwrap();
        let mut on_a = sample("fp-a", "high");
        on_a.pr_number = None;
        on_a.path = Some("src/foo.rs");
        on_a.review_id = "rev-A";
        let mut on_b = sample("fp-b", "high");
        on_b.pr_number = None;
        on_b.path = Some("src/foo.rs");
        on_b.review_id = "rev-B1";
        let (a, _) = repo.upsert(&on_a).await.unwrap();
        let (b, _) = repo.upsert(&on_b).await.unwrap();

        // A second review of feature/b touches foo.rs and sees nothing.
        let scope: &[&str] = &["src/foo.rs"];
        let empty: &[&str] = &[];
        let n = repo
            .resolve_absent_scoped(
                "ws1",
                "repo1",
                0,
                empty,
                "rev-B2",
                Some(scope),
                Some("feature/b"),
            )
            .await
            .unwrap();
        assert_eq!(n, 1);
        assert_eq!(repo.get_full(&b.id).await.unwrap().state, "resolved");
        assert_eq!(
            repo.get_full(&a.id).await.unwrap().state,
            "open",
            "branch A's finding is not B's to resolve"
        );
    }

    /// Explicit resolution: by id only, never a finding the resolving run
    /// raised again, never a declined one, and the human `status` survives.
    #[tokio::test]
    async fn confirmed_resolution_is_by_id_and_keeps_human_triage() {
        let repo = ReviewFindingsRepo::new(mem_pool().await);
        let (fixed, _) = repo.upsert(&sample("fp-fixed", "high")).await.unwrap();
        let (other, _) = repo.upsert(&sample("fp-other", "high")).await.unwrap();
        let (declined, _) = repo.upsert(&sample("fp-declined", "high")).await.unwrap();
        repo.set_state(
            &"rev1".to_string(),
            "fp-declined",
            FindingState::Declined,
            None,
        )
        .await
        .unwrap();
        repo.set_status(&fixed.id, FindingStatus::Accepted, "alice")
            .await
            .unwrap();
        // Raised again by the resolving run itself: not resolvable.
        let mut again = sample("fp-again", "high");
        again.review_id = "rev2";
        let (reraised, _) = repo.upsert(&again).await.unwrap();
        let ids = [
            fixed.id.as_str(),
            declined.id.as_str(),
            reraised.id.as_str(),
        ];
        assert_eq!(repo.resolve_confirmed(&ids, "rev2").await.unwrap(), 1);
        let after = repo.get_full(&fixed.id).await.unwrap();
        assert_eq!(after.state, "resolved");
        assert_eq!(after.status, FindingStatus::Accepted, "triage untouched");
        assert_eq!(repo.get_full(&other.id).await.unwrap().state, "open");
        assert_eq!(repo.get_full(&declined.id).await.unwrap().state, "declined");
        assert_eq!(repo.get_full(&reraised.id).await.unwrap().state, "open");
        assert_eq!(repo.resolve_confirmed(&[], "rev2").await.unwrap(), 0);
    }

    /// A summarizer re-run closes only this review's stale unverified
    /// findings: not one it raised again, not one a decided comment links to,
    /// not a verified one, not another review's — and never the `status`.
    #[tokio::test]
    async fn superseded_unverified_findings_close_within_the_review_only() {
        let repo = ReviewFindingsRepo::new(mem_pool().await);
        let unverified = |fp: &'static str| {
            let mut f = sample(fp, "high");
            f.body = "[unverified] format! into a query";
            f
        };
        let (stale, _) = repo.upsert(&unverified("fp-stale")).await.unwrap();
        let (again, _) = repo.upsert(&unverified("fp-again")).await.unwrap();
        let (decided, _) = repo.upsert(&unverified("fp-decided")).await.unwrap();
        let (verified, _) = repo.upsert(&sample("fp-verified", "high")).await.unwrap();
        let mut elsewhere = unverified("fp-elsewhere");
        elsewhere.review_id = "rev2";
        let (other, _) = repo.upsert(&elsewhere).await.unwrap();
        repo.set_status(&stale.id, FindingStatus::Accepted, "alice")
            .await
            .unwrap();
        let n = repo
            .close_superseded(
                "rev1",
                &["fp-again"],
                &[decided.id.as_str()],
                "[unverified] ",
            )
            .await
            .unwrap();
        assert_eq!(n, 1);
        let after = repo.get_full(&stale.id).await.unwrap();
        assert_eq!(after.state, "declined");
        assert_eq!(after.status, FindingStatus::Accepted, "triage untouched");
        for f in [&again, &decided, &verified, &other] {
            assert_eq!(
                repo.get_full(&f.id).await.unwrap().state,
                "open",
                "{}",
                f.fingerprint
            );
        }
        // Nothing seen and nothing linked: the plain filter still holds.
        assert_eq!(
            repo.close_superseded("rev1", &[], &[], "[unverified] ")
                .await
                .unwrap(),
            2
        );
    }

    #[test]
    fn anchor_prefers_distinctive_line_text_then_title() {
        // Re-indentation / punctuation don't move a line anchor.
        assert_eq!(
            finding_anchor(Some("    let q = format!(\"{}\", name);"), "t", "b"),
            finding_anchor(Some("let q = format!( \"{}\" , name )"), "other", "x"),
        );
        // A trivial line falls back to the title.
        assert_eq!(
            finding_anchor(Some("  }"), "SQL Injection!", "b"),
            "title:sql injection"
        );
        // Nothing usable → the capped body.
        assert!(finding_anchor(None, "  ", "Body text").starts_with("body:"));
        // v2 and legacy keys never collide.
        assert_ne!(
            compute_finding_fingerprint("r", 0, Some("a.rs"), None, "body:x"),
            compute_fingerprint("r", 0, Some("a.rs"), None, "x"),
        );
        assert_eq!(
            compute_finding_fingerprint("r", 0, Some("./a.rs"), None, "k"),
            compute_finding_fingerprint("r", 0, Some("a.rs"), None, "k"),
        );
    }

    #[tokio::test]
    async fn readiness_counts_and_get_many_full_match_list_full_for_review() {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(false);
        let pool: DbPool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap()
            .into();
        crate::migrator().run(pool.writer()).await.unwrap();
        let repo = ReviewFindingsRepo::new(pool.clone());

        // 1. Occurrence-backed review with mixed statuses & severities.
        let mut ids = Vec::new();
        for (idx, (sev, target_status)) in [
            ("critical", FindingStatus::Open),
            ("bug", FindingStatus::Accepted),
            ("high", FindingStatus::Fixed),
            ("high", FindingStatus::Verified),
            ("medium", FindingStatus::Open),
            ("low", FindingStatus::FalsePositive),
            ("info", FindingStatus::Waived),
        ]
        .into_iter()
        .enumerate()
        {
            let fp = format!("fp-{idx}");
            let (f, _) = repo
                .upsert(&NewFinding {
                    review_id: "rev-occ",
                    workspace_id: "ws1",
                    repo_id: "r1",
                    pr_number: Some(9),
                    path: Some("a.rs"),
                    line: Some(idx as i64 + 1),
                    line_end: None,
                    severity: sev,
                    category: None,
                    title: "T",
                    body: "B",
                    evidence: "E",
                    agent_reasoning_summary: "R",
                    suggested_fix: None,
                    produced_by_agent: None,
                    reviewer: "bot",
                    fingerprint: &fp,
                    run_id: "rev-occ",
                })
                .await
                .unwrap();
            if target_status != FindingStatus::Open {
                match target_status {
                    FindingStatus::Accepted => {
                        repo.set_status(&f.id, FindingStatus::Accepted, "u")
                            .await
                            .unwrap();
                    }
                    FindingStatus::Fixed => {
                        repo.set_status(&f.id, FindingStatus::Accepted, "u")
                            .await
                            .unwrap();
                        repo.set_status(&f.id, FindingStatus::Fixed, "u")
                            .await
                            .unwrap();
                    }
                    FindingStatus::Verified => {
                        repo.set_status(&f.id, FindingStatus::Accepted, "u")
                            .await
                            .unwrap();
                        repo.set_status(&f.id, FindingStatus::Verified, "u")
                            .await
                            .unwrap();
                    }
                    other => {
                        repo.set_status(&f.id, other, "u").await.unwrap();
                    }
                }
            }
            ids.push(f.id);
        }

        let counts = repo.readiness_counts("rev-occ").await.unwrap();
        let full = repo.list_full_for_review("rev-occ").await.unwrap();
        let is_unres = |s: FindingStatus| {
            matches!(
                s,
                FindingStatus::Open | FindingStatus::Accepted | FindingStatus::Fixed
            )
        };
        assert_eq!(counts.total, full.len() as u64);
        assert_eq!(
            counts.unresolved,
            full.iter().filter(|f| is_unres(f.status)).count() as u64
        );
        assert_eq!(
            counts.blockers,
            full.iter()
                .filter(|f| is_unres(f.status)
                    && matches!(
                        f.severity,
                        FindingSeverity::Critical | FindingSeverity::High
                    ))
                .count() as u64
        );
        assert_eq!(
            counts,
            ReviewReadinessCounts {
                total: 7,
                unresolved: 4,
                blockers: 3,
            }
        );

        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let many = repo.get_many_full(&id_refs).await.unwrap();
        assert_eq!(many.len(), ids.len());
        for id in &ids {
            assert!(many.contains_key(id));
        }

        // 2. Legacy review (rows in review_findings with no review_occurrences).
        sqlx::query(
            "INSERT INTO review_findings
             (id, workspace_id, repo_id, pr_number, review_id, fingerprint,
              severity, status, state, body, created_at, updated_at)
             VALUES
             ('leg-1', 'ws1', 'r1', 10, 'rev-leg', 'l1', 'blocker', 'open', 'open', 'b', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
             ('leg-2', 'ws1', 'r1', 10, 'rev-leg', 'l2', 'major', 'waived', 'open', 'b', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
             ('leg-3', 'ws1', 'r1', 10, 'rev-leg', 'l3', 'warn', 'fixed', 'open', 'b', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let leg = repo.readiness_counts("rev-leg").await.unwrap();
        assert_eq!(
            leg,
            ReviewReadinessCounts {
                total: 3,
                unresolved: 2,
                blockers: 1,
            }
        );
    }

    #[test]
    fn normalized_snippet_hash_ignores_indentation_but_detects_behavioral_edits() {
        let a = "    if user.age >= 18 {\n        allow(\"ok  spaced\");\n    }\n";
        let b = "\t\tif   user.age >= 18 {\r\n\r\n  allow(\"ok  spaced\");\r\n}\r\n";
        assert_eq!(normalized_snippet_hash(a), normalized_snippet_hash(b));

        // Changing operator `>=` to `>` is a material behavioral change.
        let op_changed = "    if user.age > 18 {\n        allow(\"ok  spaced\");\n    }\n";
        assert_ne!(
            normalized_snippet_hash(a),
            normalized_snippet_hash(op_changed)
        );

        // Changing spaces INSIDE a string literal is preserved (material).
        let literal_changed = "    if user.age >= 18 {\n        allow(\"ok spaced\");\n    }\n";
        assert_ne!(
            normalized_snippet_hash(a),
            normalized_snippet_hash(literal_changed)
        );
    }

    #[tokio::test]
    async fn rename_carryover_preserves_decision_and_material_change_reopens_only_target() {
        let repo = ReviewFindingsRepo::new(mem_pool().await);
        let mut f1_in = sample("fp-unchanged", "high");
        f1_in.path = Some("src/auth.rs");
        f1_in.line = Some(10);
        f1_in.line_end = Some(14);
        let mut f2_in = sample("fp-changed", "high");
        f2_in.path = Some("src/auth.rs");
        f2_in.line = Some(30);
        f2_in.line_end = Some(35);

        let (f1, _) = repo.upsert(&f1_in).await.unwrap();
        let (f2, _) = repo.upsert(&f2_in).await.unwrap();

        repo.set_status(&f1.id, FindingStatus::FalsePositive, "alice")
            .await
            .unwrap();
        repo.set_fields(
            &f1.id,
            &FindingPatch {
                approval_decision: Some("approved".into()),
                approved_by: Some("alice".into()),
                approved_at: Some("2026-12-20T00:00:00Z".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        repo.set_status(&f2.id, FindingStatus::Waived, "bob")
            .await
            .unwrap();
        repo.set_state(
            &"rev1".to_string(),
            "fp-changed",
            FindingState::Resolved,
            None,
        )
        .await
        .unwrap();

        // Carry over f1 across rename without behavioral change.
        let carried = repo
            .apply_rename_carryover(
                &f1.id,
                "./src/security/auth_guard.rs",
                Some(15),
                Some(19),
                "fp-unchanged-v2",
            )
            .await
            .unwrap();
        assert_eq!(carried.path.as_deref(), Some("src/security/auth_guard.rs"));
        assert_eq!(carried.line, Some(15));
        assert_eq!(carried.line_end, Some(19));
        assert_eq!(carried.fingerprint, "fp-unchanged-v2");
        assert_eq!(carried.status, FindingStatus::FalsePositive);
        assert_eq!(carried.approval_decision.as_deref(), Some("approved"));
        assert_eq!(carried.approved_by.as_deref(), Some("alice"));

        // Reopen ONLY f2 after a behavioral change in its anchor region.
        let reopened = repo
            .reopen_after_material_change(
                &f2.id,
                "src/security/auth_guard.rs",
                Some(35),
                Some(41),
                "fp-changed-v2",
                "lineage-engine",
            )
            .await
            .unwrap();
        assert_eq!(reopened.path.as_deref(), Some("src/security/auth_guard.rs"));
        assert_eq!(reopened.line, Some(35));
        assert_eq!(reopened.line_end, Some(41));
        assert_eq!(reopened.fingerprint, "fp-changed-v2");
        assert_eq!(reopened.status, FindingStatus::Open);
        assert_eq!(reopened.state, "regressed");
        assert!(reopened.regressed);
        assert!(reopened.approval_decision.is_none());

        // Confirm scope listing reflects both relocated rows with distinct statuses.
        let scoped = repo.list_for_scope("ws1", "repo1", Some(7)).await.unwrap();
        assert_eq!(scoped.len(), 2);
        let s1 = scoped.iter().find(|f| f.id == f1.id).unwrap();
        let s2 = scoped.iter().find(|f| f.id == f2.id).unwrap();
        assert_eq!(s1.status, FindingStatus::FalsePositive);
        assert_eq!(s2.status, FindingStatus::Open);
    }
}
