//! Product story analysis repository: stories, versions, analyses, questions,
//! notes, events, testcases, learnings.

use crate::DbPool;
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use otto_core::{new_id, Id, Result};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::convert::{dberr, fmt, ts};

#[path = "product_watch.rs"]
mod watch;

// ---------------------------------------------------------------------------
// Domain structs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductStory {
    pub id: Id,
    pub workspace_id: Id,
    pub source_kind: String,
    pub account_id: Id,
    pub source_key: String,
    pub title: String,
    pub url: String,
    pub issue_type: Option<String>,
    pub stage: String,
    pub cwd: Option<String>,
    pub watch_enabled: bool,
    pub watch_cadence_min: i64,
    pub watch_cursor: Option<String>,
    pub confluence_tests_page_id: Option<String>,
    pub confluence_tests_url: Option<String>,
    pub tags: String,
    /// Epic tree: the parent story (an *epic*) this row is filed under; `None` =
    /// top level. One level only — a child never has children.
    pub parent_id: Option<Id>,
    /// Otto's tree role: `story` | `epic` | `doc`. Distinct from `source_kind`
    /// (jira/confluence/draft) and Jira's `issue_type`; a row also renders as an
    /// epic when it has children, without this ever being rewritten.
    pub tree_kind: String,
    /// Folder inside the parent epic (`''` | `Design` | `PO` …) — the visual
    /// sub-hierarchy; unrelated to a design artifact's `meta.group`.
    pub folder: String,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Aggregate child counts for a story, fetched in a single SQLite query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProductStoryCounts {
    pub versions: i64,
    pub analyses: i64,
    pub open_questions: i64,
    pub notes: i64,
    pub testcases: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductStoryVersion {
    pub id: Id,
    pub story_id: Id,
    pub version_no: i64,
    pub kind: String,
    pub title: String,
    pub body_md: String,
    pub raw_json: Option<String>,
    pub change_notes: Option<String>,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductAnalysis {
    pub id: Id,
    pub story_id: Id,
    pub source_version_id: Option<Id>,
    pub status: String,
    pub summary: String,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductAnalysisAgent {
    pub id: Id,
    pub analysis_id: Id,
    pub name: String,
    pub skill: String,
    pub provider: String,
    pub model: String,
    pub status: String,
    pub findings_json: Option<String>,
    pub error: Option<String>,
    /// SessionManager session id for this agent's live, openable terminal (set
    /// once the session is created, like a PR-review agent).
    pub session_id: Option<Id>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// How many times this agent has been auto-resumed after a daemon restart.
    /// Capped by the orphan reaper to avoid infinite resume loops.
    pub resume_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductQuestion {
    pub id: Id,
    pub story_id: Id,
    pub analysis_id: Option<Id>,
    pub text: String,
    pub rationale: String,
    pub category: String,
    pub status: String,
    pub answer: Option<String>,
    pub posted_ref: Option<String>,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductNote {
    pub id: Id,
    pub story_id: Id,
    pub section: Option<String>,
    pub body: String,
    pub author_id: Id,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductEvent {
    pub id: Id,
    pub story_id: Id,
    pub section: String,
    pub kind: String,
    pub summary: String,
    pub actor_id: Option<Id>,
    pub meta_json: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductTestcaseRun {
    pub id: Id,
    pub story_id: Id,
    pub status: String,
    pub confluence_page_id: Option<String>,
    pub confluence_url: Option<String>,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductTestcase {
    pub id: Id,
    pub run_id: Id,
    pub story_id: Id,
    pub title: String,
    pub category: String,
    pub priority: String,
    pub steps_json: String,
    pub status: String,
    pub review_note: Option<String>,
    pub order_idx: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductLearning {
    pub id: Id,
    pub workspace_id: Id,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub tags: String,
    pub refs_json: String,
    pub source_story_id: Option<Id>,
    #[serde(default)]
    pub suggestion_state: Option<String>,
    pub active: bool,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Input structs
// ---------------------------------------------------------------------------

pub struct NewStory {
    pub workspace_id: Id,
    pub source_kind: String,
    pub account_id: Id,
    pub source_key: String,
    pub title: String,
    pub url: String,
    pub issue_type: Option<String>,
    pub stage: String,
    pub cwd: Option<String>,
    /// Epic tree placement (see `ProductStory`). Ingest creates children in one
    /// insert, so these ride the constructor rather than a follow-up patch.
    pub parent_id: Option<Id>,
    pub tree_kind: String,
    pub folder: String,
    pub created_by: Id,
}

#[derive(Default)]
pub struct StoryPatch {
    pub title: Option<String>,
    pub url: Option<String>,
    pub issue_type: Option<Option<String>>,
    pub stage: Option<String>,
    pub cwd: Option<Option<String>>,
    pub watch_enabled: Option<bool>,
    pub watch_cadence_min: Option<i64>,
    pub confluence_tests_page_id: Option<Option<String>>,
    pub confluence_tests_url: Option<Option<String>>,
    pub source_kind: Option<String>,
    pub account_id: Option<Id>,
    pub source_key: Option<String>,
    pub tags: Option<String>,
    /// `Some(None)` detaches the story from its epic (clears `parent_id`).
    pub parent_id: Option<Option<Id>>,
    pub tree_kind: Option<String>,
    pub folder: Option<String>,
}

pub struct NewVersion {
    pub story_id: Id,
    pub kind: String,
    pub title: String,
    pub body_md: String,
    pub raw_json: Option<String>,
    pub change_notes: Option<String>,
    pub created_by: Id,
}

pub struct NewAnalysis {
    pub story_id: Id,
    pub source_version_id: Option<Id>,
    pub status: String,
    pub created_by: Id,
}

pub struct NewAnalysisAgent {
    pub analysis_id: Id,
    pub name: String,
    pub skill: String,
    pub provider: String,
    pub model: String,
    pub status: String,
    pub session_id: Option<Id>,
}

pub struct NewQuestion {
    pub story_id: Id,
    pub analysis_id: Option<Id>,
    pub text: String,
    pub rationale: String,
    pub category: String,
    pub created_by: Id,
}

pub struct QuestionPatch {
    pub text: Option<String>,
    pub rationale: Option<String>,
    pub category: Option<String>,
    pub status: Option<String>,
    pub answer: Option<Option<String>>,
    pub posted_ref: Option<Option<String>>,
}

pub struct NewNote {
    pub story_id: Id,
    pub section: Option<String>,
    pub body: String,
    pub author_id: Id,
}

pub struct NewEvent {
    pub story_id: Id,
    pub section: String,
    pub kind: String,
    pub summary: String,
    pub actor_id: Option<Id>,
    pub meta_json: Option<String>,
}

pub struct NewTestcase {
    pub run_id: Id,
    pub story_id: Id,
    pub title: String,
    pub category: String,
    pub priority: String,
    pub steps_json: String,
    pub order_idx: i64,
}

pub struct TestcasePatch {
    pub title: Option<String>,
    pub category: Option<String>,
    pub priority: Option<String>,
    pub steps_json: Option<String>,
    pub status: Option<String>,
    pub review_note: Option<Option<String>>,
    pub order_idx: Option<i64>,
}

pub struct NewLearning {
    pub workspace_id: Id,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub tags: String,
    pub refs_json: String,
    pub source_story_id: Option<Id>,
    pub created_by: Id,
}

pub struct LearningPatch {
    pub kind: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub tags: Option<String>,
    pub refs_json: Option<String>,
    pub active: Option<bool>,
}

// ---------------------------------------------------------------------------
// Transcript domain + input structs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductTranscript {
    pub id: Id,
    pub story_id: Id,
    pub title: String,
    pub body: String,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
}

/// A transcript list never includes its potentially large body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductTranscriptSummary {
    pub id: Id,
    pub story_id: Id,
    pub title: String,
    pub body_bytes: i64,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct ProductTranscriptPage<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ProductTranscriptMatch {
    #[serde(flatten)]
    pub summary: ProductTranscriptSummary,
    pub match_count: usize,
}

// Keep the raw database timestamp in the cursor: reformatting a timestamp can
// change its SQLite text ordering. IDs disambiguate imports at the same instant.
fn transcript_cursor(row: &sqlx::sqlite::SqliteRow) -> Result<String> {
    let bytes = serde_json::to_vec(&(
        row.get::<String, _>("created_at"),
        row.get::<String, _>("id"),
    ))
    .map_err(|e| otto_core::Error::Internal(format!("encode transcript cursor: {e}")))?;
    Ok(hex::encode(bytes))
}

fn count_ascii_ci_non_overlapping(haystack: &str, needle_lower: &str, cap: usize) -> usize {
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.is_empty() || n.len() > h.len() || cap == 0 {
        return 0;
    }
    let mut count = 0usize;
    let mut i = 0usize;
    let end = h.len() - n.len();
    while i <= end && count < cap {
        if h[i..i + n.len()]
            .iter()
            .zip(n.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
        {
            count += 1;
            i += n.len();
        } else {
            i += 1;
        }
    }
    count
}

fn transcript_boundary(cursor: Option<&str>) -> Result<Option<(String, String)>> {
    cursor
        .map(|cursor| {
            if cursor.len() > 2048 {
                return Err(otto_core::Error::Invalid(
                    "invalid transcript cursor".into(),
                ));
            }
            hex::decode(cursor)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<(String, String)>(&bytes).ok())
                .filter(|(timestamp, id)| {
                    !id.is_empty() && DateTime::parse_from_rfc3339(timestamp).is_ok()
                })
                .ok_or_else(|| otto_core::Error::Invalid("invalid transcript cursor".into()))
        })
        .transpose()
}

fn transcript_summary(row: &sqlx::sqlite::SqliteRow) -> Result<ProductTranscriptSummary> {
    Ok(ProductTranscriptSummary {
        id: row.get("id"),
        story_id: row.get("story_id"),
        title: row.get("title"),
        body_bytes: row.get("body_bytes"),
        created_by: row.get("created_by"),
        created_at: ts(&row.get::<String, _>("created_at"))?,
    })
}

pub struct NewTranscript {
    pub story_id: Id,
    pub title: String,
    pub body: String,
    pub created_by: Id,
}

// ---------------------------------------------------------------------------
// Row mapping helpers
// ---------------------------------------------------------------------------

const STORY_COLS: &str = "id, workspace_id, source_kind, account_id, source_key, title, url, \
    issue_type, stage, cwd, watch_enabled, watch_cadence_min, watch_cursor, \
    confluence_tests_page_id, confluence_tests_url, tags, parent_id, tree_kind, folder, \
    created_by, created_at, updated_at";

const VERSION_COLS: &str = "id, story_id, version_no, kind, title, body_md, raw_json, \
    change_notes, created_by, created_at";

const ANALYSIS_COLS: &str = "id, story_id, source_version_id, status, summary, created_by, \
    created_at, finished_at";

const ANALYSIS_AGENT_COLS: &str = "id, analysis_id, name, skill, provider, model, status, \
    findings_json, error, session_id, started_at, finished_at, resume_count";

const QUESTION_COLS: &str = "id, story_id, analysis_id, text, rationale, category, status, \
    answer, posted_ref, created_by, created_at, updated_at";

const NOTE_COLS: &str = "id, story_id, section, body, author_id, created_at, updated_at";

const EVENT_COLS: &str = "id, story_id, section, kind, summary, actor_id, meta_json, created_at";

const TCRUN_COLS: &str = "id, story_id, status, confluence_page_id, confluence_url, created_by, \
    created_at";

const TESTCASE_COLS: &str = "id, run_id, story_id, title, category, priority, steps_json, status, \
    review_note, order_idx, created_at, updated_at";

const LEARNING_COLS: &str = "id, workspace_id, kind, title, body, tags, refs_json, \
    source_story_id, suggestion_state, active, created_by, created_at, updated_at";

const TRANSCRIPT_COLS: &str = "id, story_id, title, body, created_by, created_at";

fn row_to_story(r: &sqlx::sqlite::SqliteRow) -> Result<ProductStory> {
    Ok(ProductStory {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        source_kind: r.get("source_kind"),
        account_id: r.get("account_id"),
        source_key: r.get("source_key"),
        title: r.get("title"),
        url: r.get("url"),
        issue_type: r.get("issue_type"),
        stage: r.get("stage"),
        cwd: r.get("cwd"),
        watch_enabled: r.get::<i64, _>("watch_enabled") != 0,
        watch_cadence_min: r.get("watch_cadence_min"),
        watch_cursor: r.get("watch_cursor"),
        confluence_tests_page_id: r.get("confluence_tests_page_id"),
        confluence_tests_url: r.get("confluence_tests_url"),
        tags: r.get::<Option<String>, _>("tags").unwrap_or_default(),
        parent_id: r.get("parent_id"),
        tree_kind: r.get("tree_kind"),
        folder: r.get("folder"),
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
    })
}

fn row_to_version(r: &sqlx::sqlite::SqliteRow) -> Result<ProductStoryVersion> {
    Ok(ProductStoryVersion {
        id: r.get("id"),
        story_id: r.get("story_id"),
        version_no: r.get("version_no"),
        kind: r.get("kind"),
        title: r.get("title"),
        body_md: r.get("body_md"),
        raw_json: r.get("raw_json"),
        change_notes: r.get("change_notes"),
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
    })
}

fn row_to_analysis(r: &sqlx::sqlite::SqliteRow) -> Result<ProductAnalysis> {
    let finished_at: Option<String> = r.get("finished_at");
    Ok(ProductAnalysis {
        id: r.get("id"),
        story_id: r.get("story_id"),
        source_version_id: r.get("source_version_id"),
        status: r.get("status"),
        summary: r.get("summary"),
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        finished_at: finished_at.as_deref().map(ts).transpose()?,
    })
}

fn row_to_agent(r: &sqlx::sqlite::SqliteRow) -> Result<ProductAnalysisAgent> {
    let started_at: Option<String> = r.get("started_at");
    let finished_at: Option<String> = r.get("finished_at");
    Ok(ProductAnalysisAgent {
        id: r.get("id"),
        analysis_id: r.get("analysis_id"),
        name: r.get("name"),
        skill: r.get("skill"),
        provider: r.get("provider"),
        model: r.get("model"),
        status: r.get("status"),
        findings_json: r.get("findings_json"),
        error: r.get("error"),
        session_id: r.get("session_id"),
        started_at: started_at.as_deref().map(ts).transpose()?,
        finished_at: finished_at.as_deref().map(ts).transpose()?,
        resume_count: r.get("resume_count"),
    })
}

fn row_to_question(r: &sqlx::sqlite::SqliteRow) -> Result<ProductQuestion> {
    Ok(ProductQuestion {
        id: r.get("id"),
        story_id: r.get("story_id"),
        analysis_id: r.get("analysis_id"),
        text: r.get("text"),
        rationale: r.get("rationale"),
        category: r.get("category"),
        status: r.get("status"),
        answer: r.get("answer"),
        posted_ref: r.get("posted_ref"),
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
    })
}

fn row_to_note(r: &sqlx::sqlite::SqliteRow) -> Result<ProductNote> {
    Ok(ProductNote {
        id: r.get("id"),
        story_id: r.get("story_id"),
        section: r.get("section"),
        body: r.get("body"),
        author_id: r.get("author_id"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
    })
}

fn row_to_event(r: &sqlx::sqlite::SqliteRow) -> Result<ProductEvent> {
    Ok(ProductEvent {
        id: r.get("id"),
        story_id: r.get("story_id"),
        section: r.get("section"),
        kind: r.get("kind"),
        summary: r.get("summary"),
        actor_id: r.get("actor_id"),
        meta_json: r.get("meta_json"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
    })
}

fn row_to_tcrun(r: &sqlx::sqlite::SqliteRow) -> Result<ProductTestcaseRun> {
    Ok(ProductTestcaseRun {
        id: r.get("id"),
        story_id: r.get("story_id"),
        status: r.get("status"),
        confluence_page_id: r.get("confluence_page_id"),
        confluence_url: r.get("confluence_url"),
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
    })
}

fn row_to_testcase(r: &sqlx::sqlite::SqliteRow) -> Result<ProductTestcase> {
    Ok(ProductTestcase {
        id: r.get("id"),
        run_id: r.get("run_id"),
        story_id: r.get("story_id"),
        title: r.get("title"),
        category: r.get("category"),
        priority: r.get("priority"),
        steps_json: r.get("steps_json"),
        status: r.get("status"),
        review_note: r.get("review_note"),
        order_idx: r.get("order_idx"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
    })
}

fn row_to_learning(r: &sqlx::sqlite::SqliteRow) -> Result<ProductLearning> {
    Ok(ProductLearning {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        kind: r.get("kind"),
        title: r.get("title"),
        body: r.get("body"),
        tags: r.get("tags"),
        refs_json: r.get("refs_json"),
        source_story_id: r.get("source_story_id"),
        suggestion_state: r.get("suggestion_state"),
        active: r.get::<i64, _>("active") != 0,
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
    })
}

fn row_to_transcript(r: &sqlx::sqlite::SqliteRow) -> Result<ProductTranscript> {
    Ok(ProductTranscript {
        id: r.get("id"),
        story_id: r.get("story_id"),
        title: r.get("title"),
        body: r.get("body"),
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
    })
}

// ---------------------------------------------------------------------------
// Repo
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct ProductRepo {
    pool: DbPool,
}

impl ProductRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    // -----------------------------------------------------------------------
    // Stories
    // -----------------------------------------------------------------------

    pub async fn create_story(&self, s: NewStory) -> Result<ProductStory> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO product_stories
             (id, workspace_id, source_kind, account_id, source_key, title, url, issue_type,
              stage, cwd, watch_enabled, watch_cadence_min, watch_cursor,
              confluence_tests_page_id, confluence_tests_url,
              parent_id, tree_kind, folder, created_by, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 15, NULL, NULL, NULL, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&s.workspace_id)
        .bind(&s.source_kind)
        .bind(&s.account_id)
        .bind(&s.source_key)
        .bind(&s.title)
        .bind(&s.url)
        .bind(&s.issue_type)
        .bind(&s.stage)
        .bind(&s.cwd)
        .bind(&s.parent_id)
        .bind(&s.tree_kind)
        .bind(&s.folder)
        .bind(&s.created_by)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create story"))?;
        self.get_story(&id).await
    }

    pub async fn get_story(&self, id: &Id) -> Result<ProductStory> {
        let sql = format!("SELECT {STORY_COLS} FROM product_stories WHERE id = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get story"))?;
        row_to_story(&row)
    }

    /// All stories, newest first. Product is a global library (like connections
    /// and brokers): stories are not scoped to a workspace — `workspace_id` is
    /// retained only as the creating workspace for provenance, never as a filter.
    pub async fn list_stories(&self) -> Result<Vec<ProductStory>> {
        let sql = format!("SELECT {STORY_COLS} FROM product_stories ORDER BY created_at DESC");
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list stories"))?;
        rows.iter().map(row_to_story).collect()
    }

    pub async fn update_story(&self, id: &Id, p: StoryPatch) -> Result<ProductStory> {
        let existing = self.get_story(id).await?;
        let title = p.title.as_deref().unwrap_or(&existing.title);
        let url = p.url.as_deref().unwrap_or(&existing.url);
        let issue_type = match p.issue_type {
            Some(v) => v,
            None => existing.issue_type.clone(),
        };
        let stage = p.stage.as_deref().unwrap_or(&existing.stage);
        let cwd = match p.cwd {
            Some(v) => v,
            None => existing.cwd.clone(),
        };
        let watch_enabled = p.watch_enabled.unwrap_or(existing.watch_enabled);
        let watch_cadence_min = p.watch_cadence_min.unwrap_or(existing.watch_cadence_min);
        let confluence_tests_page_id = match p.confluence_tests_page_id {
            Some(v) => v,
            None => existing.confluence_tests_page_id.clone(),
        };
        let confluence_tests_url = match p.confluence_tests_url {
            Some(v) => v,
            None => existing.confluence_tests_url.clone(),
        };
        let source_kind = p.source_kind.as_deref().unwrap_or(&existing.source_kind);
        let account_id = p.account_id.as_ref().unwrap_or(&existing.account_id);
        let source_key = p.source_key.as_deref().unwrap_or(&existing.source_key);
        let tags = p.tags.as_deref().unwrap_or(&existing.tags);
        let parent_id = match p.parent_id {
            Some(v) => v,
            None => existing.parent_id.clone(),
        };
        let tree_kind = p.tree_kind.as_deref().unwrap_or(&existing.tree_kind);
        let folder = p.folder.as_deref().unwrap_or(&existing.folder);
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE product_stories
             SET title = ?, url = ?, issue_type = ?, stage = ?, cwd = ?,
                 watch_enabled = ?, watch_cadence_min = ?,
                 confluence_tests_page_id = ?, confluence_tests_url = ?,
                 source_kind = ?, account_id = ?, source_key = ?,
                 tags = ?, parent_id = ?, tree_kind = ?, folder = ?,
                 updated_at = ?
             WHERE id = ?",
        )
        .bind(title)
        .bind(url)
        .bind(&issue_type)
        .bind(stage)
        .bind(&cwd)
        .bind(i64::from(watch_enabled))
        .bind(watch_cadence_min)
        .bind(&confluence_tests_page_id)
        .bind(&confluence_tests_url)
        .bind(source_kind)
        .bind(account_id)
        .bind(source_key)
        .bind(tags)
        .bind(&parent_id)
        .bind(tree_kind)
        .bind(folder)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update story"))?;
        self.get_story(id).await
    }

    /// Direct children of an epic (one level — children never nest), oldest
    /// first so folders keep their creation order in the tree pane.
    pub async fn get_children(&self, parent_id: &Id) -> Result<Vec<ProductStory>> {
        let sql = format!(
            "SELECT {STORY_COLS} FROM product_stories WHERE parent_id = ? ORDER BY created_at ASC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(parent_id)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("get children"))?;
        rows.iter().map(row_to_story).collect()
    }

    pub async fn delete_story(&self, id: &Id) -> Result<()> {
        // Child rows first (no FK cascade without the pragma), ALL in one
        // transaction: a failure part-way (busy timeout, disk full) used to
        // leave the story standing with its versions / analyses / notes
        // already gone, and a writer racing the delete could slip a child row
        // in between the statements and orphan it.
        const STEPS: &[(&str, &str)] = &[
            // testcases depend on testcase_runs; delete testcases by story_id first
            (
                "DELETE FROM product_testcases WHERE story_id = ?",
                "delete story testcases",
            ),
            (
                "DELETE FROM product_testcase_runs WHERE story_id = ?",
                "delete story testcase_runs",
            ),
            // analysis_agents depend on analyses; delete agents via analyses
            (
                "DELETE FROM product_analysis_agents
                 WHERE analysis_id IN (SELECT id FROM product_analyses WHERE story_id = ?)",
                "delete story analysis_agents",
            ),
            (
                "DELETE FROM product_analyses WHERE story_id = ?",
                "delete story analyses",
            ),
            (
                "DELETE FROM product_story_versions WHERE story_id = ?",
                "delete story versions",
            ),
            (
                "DELETE FROM product_questions WHERE story_id = ?",
                "delete story questions",
            ),
            (
                "DELETE FROM product_notes WHERE story_id = ?",
                "delete story notes",
            ),
            (
                "DELETE FROM product_events WHERE story_id = ?",
                "delete story events",
            ),
            (
                "DELETE FROM product_transcripts WHERE story_id = ?",
                "delete story transcripts",
            ),
            // Design artifacts: annotation rows hang off attachments, so they go
            // first. The files under `data_dir/product/attachments/<sid>/` are
            // removed best-effort by the server delete route (the repo has no fs).
            (
                "DELETE FROM product_mockup_annotations WHERE story_id = ?",
                "delete story mockup annotations",
            ),
            (
                "DELETE FROM product_attachments WHERE story_id = ?",
                "delete story attachments",
            ),
            // Epic tree: deleting a parent re-parents its children to top level —
            // never cascades (a child's own rows are user work).
            (
                "UPDATE product_stories SET parent_id = NULL WHERE parent_id = ?",
                "re-parent story children",
            ),
            ("DELETE FROM product_stories WHERE id = ?", "delete story"),
        ];
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("delete story begin"))?;
        for (sql, what) in STEPS {
            sqlx::query(*sql)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(dberr(what))?;
        }
        tx.commit().await.map_err(dberr("delete story commit"))?;
        Ok(())
    }

    pub async fn list_watching(&self) -> Result<Vec<ProductStory>> {
        let sql = format!(
            "SELECT {STORY_COLS} FROM product_stories WHERE watch_enabled = 1 ORDER BY created_at DESC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list watching"))?;
        rows.iter().map(row_to_story).collect()
    }

    // -----------------------------------------------------------------------
    // Versions
    // -----------------------------------------------------------------------

    pub async fn add_version(&self, v: NewVersion) -> Result<ProductStoryVersion> {
        let id = new_id();
        let now = fmt(Utc::now());
        // Allocate and insert under the same write lock. Independent agent,
        // refresh and workflow callers must never commit the same version_no.
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("add version begin"))?;
        // Compute next version_no
        let next_no: i64 = sqlx::query(
            "SELECT COALESCE(MAX(version_no), 0) + 1 FROM product_story_versions WHERE story_id = ?",
        )
        .bind(&v.story_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("compute version_no"))?
        .get::<i64, _>(0);

        sqlx::query(
            "INSERT INTO product_story_versions
             (id, story_id, version_no, kind, title, body_md, raw_json, change_notes,
              created_by, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&v.story_id)
        .bind(next_no)
        .bind(&v.kind)
        .bind(&v.title)
        .bind(&v.body_md)
        .bind(&v.raw_json)
        .bind(&v.change_notes)
        .bind(&v.created_by)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(dberr("add version"))?;
        let ver_sql = format!("SELECT {VERSION_COLS} FROM product_story_versions WHERE id = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(ver_sql.as_str()))
            .bind(&id)
            .fetch_one(&mut *tx)
            .await
            .map_err(dberr("added version"))?;
        let version = row_to_version(&row)?;
        tx.commit().await.map_err(dberr("add version commit"))?;
        Ok(version)
    }

    /// List versions for a story; `body_md` is omitted (empty string) for
    /// brevity and `raw_json` is precomputed slim metadata. A Confluence
    /// row's `raw_json` is the whole page storage body, and the Rewrite/Plan
    /// tabs poll this list every 3 s: 30 versions × 500 KB was 16.8 MB per
    /// poll (backlog B6 / SE-03). Read one version in full via `get_version`.
    pub async fn list_versions(&self, story: &Id) -> Result<Vec<ProductStoryVersion>> {
        let sql = "SELECT id, story_id, version_no, kind, title, '' AS body_md, raw_json,
                    change_notes, created_by, created_at
             FROM product_revision_summaries WHERE story_id = ? ORDER BY version_no DESC";
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(story)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list versions"))?;
        rows.iter().map(row_to_version).collect()
    }

    pub async fn get_version(&self, id: &Id) -> Result<ProductStoryVersion> {
        let sql = format!("SELECT {VERSION_COLS} FROM product_story_versions WHERE id = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get version"))?;
        row_to_version(&row)
    }

    /// Number of versions a story has (the detail's `counts.versions`).
    pub async fn count_versions(&self, story: &Id) -> Result<i64> {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM product_story_versions WHERE story_id = ?",
        )
        .bind(story)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("count versions"))
    }

    /// The Confluence page `version` in the newest `source`/`published` row's
    /// `raw_json` — read in SQL instead of loading every version's body.
    pub async fn synced_page_version(&self, story: &Id) -> Result<Option<i64>> {
        let row: Option<(Option<i64>,)> = sqlx::query_as(
            "SELECT CASE WHEN json_valid(raw_json)
                         THEN CAST(json_extract(raw_json, '$.version') AS INTEGER) END
             FROM product_story_versions
             WHERE story_id = ? AND kind IN ('source', 'published')
             ORDER BY version_no DESC LIMIT 1",
        )
        .bind(story)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("synced page version"))?;
        Ok(row.and_then(|(v,)| v))
    }

    /// Newest `source` version with its full `body_md` but a SLIM `raw_json`
    /// (only the page `version` survives) — every story-detail response
    /// carries this row, and nothing reads the raw page body from it.
    pub async fn latest_source_version(&self, story: &Id) -> Result<Option<ProductStoryVersion>> {
        let row = sqlx::query(
            "SELECT s.id, s.story_id, s.version_no, s.kind, s.title, v.body_md, s.raw_json,
                    s.change_notes, s.created_by, s.created_at
             FROM product_revision_summaries s JOIN product_story_versions v ON v.id = s.id
             WHERE s.story_id = ? AND s.kind = 'source'
             ORDER BY s.version_no DESC LIMIT 1",
        )
        .bind(story)
        .fetch_optional(&self.pool)
        .await
        .map_err(dberr("latest source version"))?;
        row.as_ref().map(row_to_version).transpose()
    }

    /// Newest `kind='plan'` version for a story (full row, including `body_md`),
    /// or `None` when the story has no plan yet.
    pub async fn latest_plan_version(&self, story: &Id) -> Result<Option<ProductStoryVersion>> {
        let sql = format!(
            "SELECT {VERSION_COLS} FROM product_story_versions
             WHERE story_id = ? AND kind = 'plan'
             ORDER BY version_no DESC LIMIT 1"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(story)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("latest plan version"))?;
        row.as_ref().map(row_to_version).transpose()
    }

    /// Newest version of a given `kind` for a story (full row, incl. `body_md`),
    /// or `None`. Used to pull the refined ("suggested") body for the Plan →
    /// Swarm goal without hard-coding each kind into its own query.
    pub async fn latest_version_of_kind(
        &self,
        story: &Id,
        kind: &str,
    ) -> Result<Option<ProductStoryVersion>> {
        let sql = format!(
            "SELECT {VERSION_COLS} FROM product_story_versions
             WHERE story_id = ? AND kind = ?
             ORDER BY version_no DESC LIMIT 1"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(story)
            .bind(kind)
            .fetch_optional(&self.pool)
            .await
            .map_err(dberr("latest version of kind"))?;
        row.as_ref().map(row_to_version).transpose()
    }

    // -----------------------------------------------------------------------
    // Analyses
    // -----------------------------------------------------------------------

    pub async fn create_analysis(&self, a: NewAnalysis) -> Result<ProductAnalysis> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO product_analyses
             (id, story_id, source_version_id, status, summary, created_by, created_at, finished_at)
             VALUES (?, ?, ?, ?, '', ?, ?, NULL)",
        )
        .bind(&id)
        .bind(&a.story_id)
        .bind(&a.source_version_id)
        .bind(&a.status)
        .bind(&a.created_by)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create analysis"))?;
        self.get_analysis(&id).await
    }

    pub async fn set_analysis_status(
        &self,
        id: &Id,
        status: &str,
        summary: Option<&str>,
        finished: bool,
    ) -> Result<()> {
        let existing = self.get_analysis(id).await?;
        let summary = summary.unwrap_or(&existing.summary);
        let finished_at = if finished {
            Some(fmt(Utc::now()))
        } else {
            existing.finished_at.map(fmt)
        };
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE product_analyses SET status = ?, summary = ?, finished_at = ?,
             created_at = created_at WHERE id = ?",
        )
        .bind(status)
        .bind(summary)
        .bind(&finished_at)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set analysis status"))?;
        let _ = now;
        Ok(())
    }

    pub async fn list_analyses(&self, story: &Id) -> Result<Vec<ProductAnalysis>> {
        let sql = format!(
            "SELECT {ANALYSIS_COLS} FROM product_analyses WHERE story_id = ? ORDER BY created_at DESC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(story)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list analyses"))?;
        rows.iter().map(row_to_analysis).collect()
    }

    /// Every analysis still `running` (any story) — the boot reaper finalizes
    /// these: the `run_analysis` task that would have set their final status
    /// died with the previous daemon (S4-10).
    pub async fn list_running_analyses(&self) -> Result<Vec<ProductAnalysis>> {
        let sql = format!("SELECT {ANALYSIS_COLS} FROM product_analyses WHERE status = 'running'");
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list running analyses"))?;
        rows.iter().map(row_to_analysis).collect()
    }

    pub async fn get_analysis(&self, id: &Id) -> Result<ProductAnalysis> {
        let sql = format!("SELECT {ANALYSIS_COLS} FROM product_analyses WHERE id = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get analysis"))?;
        row_to_analysis(&row)
    }

    pub async fn add_analysis_agent(&self, ag: NewAnalysisAgent) -> Result<ProductAnalysisAgent> {
        let id = new_id();
        sqlx::query(
            "INSERT INTO product_analysis_agents
             (id, analysis_id, name, skill, provider, model, status,
              findings_json, error, session_id, started_at, finished_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?, NULL, NULL)",
        )
        .bind(&id)
        .bind(&ag.analysis_id)
        .bind(&ag.name)
        .bind(&ag.skill)
        .bind(&ag.provider)
        .bind(&ag.model)
        .bind(&ag.status)
        .bind(&ag.session_id)
        .execute(&self.pool)
        .await
        .map_err(dberr("add analysis agent"))?;
        self.get_analysis_agent(&id).await
    }

    /// Record the live SessionManager session id for an analysis agent so the
    /// UI can Open its terminal (mirrors a PR-review agent's `session_id`).
    pub async fn set_agent_session(&self, id: &Id, session_id: &Id) -> Result<()> {
        sqlx::query("UPDATE product_analysis_agents SET session_id = ? WHERE id = ?")
            .bind(session_id)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set agent session"))?;
        Ok(())
    }

    pub async fn get_analysis_agent(&self, id: &Id) -> Result<ProductAnalysisAgent> {
        let sql = format!("SELECT {ANALYSIS_AGENT_COLS} FROM product_analysis_agents WHERE id = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get analysis agent"))?;
        row_to_agent(&row)
    }

    pub async fn set_agent_status(
        &self,
        id: &Id,
        status: &str,
        findings: Option<&str>,
        error: Option<&str>,
        finished: bool,
    ) -> Result<()> {
        let existing = self.get_analysis_agent(id).await?;
        let findings_json = findings.map(str::to_string).or(existing.findings_json);
        let error_val = error.map(str::to_string).or(existing.error);
        let started_at = existing.started_at.map(fmt);
        let finished_at = if finished {
            Some(fmt(Utc::now()))
        } else {
            existing.finished_at.map(fmt)
        };
        sqlx::query(
            "UPDATE product_analysis_agents
             SET status = ?, findings_json = ?, error = ?, started_at = ?, finished_at = ?
             WHERE id = ?",
        )
        .bind(status)
        .bind(&findings_json)
        .bind(&error_val)
        .bind(&started_at)
        .bind(&finished_at)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set agent status"))?;
        Ok(())
    }

    pub async fn list_analysis_agents(&self, analysis: &Id) -> Result<Vec<ProductAnalysisAgent>> {
        let sql = format!(
            "SELECT {ANALYSIS_AGENT_COLS} FROM product_analysis_agents WHERE analysis_id = ? ORDER BY rowid"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(analysis)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list analysis agents"))?;
        rows.iter().map(row_to_agent).collect()
    }

    /// All agents still in a non-terminal state (`running`/`waiting`). Used by the
    /// startup orphan reaper — after a restart these have no surviving task.
    pub async fn list_unfinished_agents(&self) -> Result<Vec<ProductAnalysisAgent>> {
        let sql = format!(
            "SELECT {ANALYSIS_AGENT_COLS} FROM product_analysis_agents \
             WHERE status IN ('running', 'waiting') ORDER BY rowid"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list unfinished agents"))?;
        rows.iter().map(row_to_agent).collect()
    }

    /// Increment an agent's auto-resume counter (orphan reaper loop guard).
    pub async fn bump_resume_count(&self, id: &Id) -> Result<()> {
        sqlx::query(
            "UPDATE product_analysis_agents SET resume_count = resume_count + 1 WHERE id = ?",
        )
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("bump resume count"))?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Questions
    // -----------------------------------------------------------------------

    pub async fn create_question(&self, q: NewQuestion) -> Result<ProductQuestion> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO product_questions
             (id, story_id, analysis_id, text, rationale, category, status,
              answer, posted_ref, created_by, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, 'open', NULL, NULL, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&q.story_id)
        .bind(&q.analysis_id)
        .bind(&q.text)
        .bind(&q.rationale)
        .bind(&q.category)
        .bind(&q.created_by)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create question"))?;
        self.get_question(&id).await
    }

    pub async fn list_questions(&self, story: &Id) -> Result<Vec<ProductQuestion>> {
        let sql = format!(
            "SELECT {QUESTION_COLS} FROM product_questions WHERE story_id = ? ORDER BY created_at"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(story)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list questions"))?;
        rows.iter().map(row_to_question).collect()
    }

    pub async fn get_question(&self, id: &Id) -> Result<ProductQuestion> {
        let sql = format!("SELECT {QUESTION_COLS} FROM product_questions WHERE id = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get question"))?;
        row_to_question(&row)
    }

    pub async fn update_question(&self, id: &Id, p: QuestionPatch) -> Result<ProductQuestion> {
        let existing = self.get_question(id).await?;
        let text = p.text.as_deref().unwrap_or(&existing.text);
        let rationale = p.rationale.as_deref().unwrap_or(&existing.rationale);
        let category = p.category.as_deref().unwrap_or(&existing.category);
        let status = p.status.as_deref().unwrap_or(&existing.status);
        let answer = match p.answer {
            Some(v) => v,
            None => existing.answer.clone(),
        };
        let posted_ref = match p.posted_ref {
            Some(v) => v,
            None => existing.posted_ref.clone(),
        };
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE product_questions
             SET text = ?, rationale = ?, category = ?, status = ?,
                 answer = ?, posted_ref = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(text)
        .bind(rationale)
        .bind(category)
        .bind(status)
        .bind(&answer)
        .bind(&posted_ref)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update question"))?;
        self.get_question(id).await
    }

    pub async fn mark_questions_posted(&self, ids: &[Id], posted_ref: &str) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let now = fmt(Utc::now());
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "UPDATE product_questions SET status = 'posted', posted_ref = ",
        );
        qb.push_bind(posted_ref);
        qb.push(", updated_at = ");
        qb.push_bind(&now);
        qb.push(" WHERE id IN (");
        {
            let mut sep = qb.separated(", ");
            for id in ids {
                sep.push_bind(id);
            }
        }
        qb.push(")");
        qb.build()
            .execute(&self.pool)
            .await
            .map_err(dberr("mark questions posted"))?;
        Ok(())
    }

    pub async fn delete_question(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM product_questions WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete question"))?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Notes
    // -----------------------------------------------------------------------

    pub async fn create_note(&self, n: NewNote) -> Result<ProductNote> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO product_notes (id, story_id, section, body, author_id, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&n.story_id)
        .bind(&n.section)
        .bind(&n.body)
        .bind(&n.author_id)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create note"))?;
        self.get_note(&id).await
    }

    pub async fn list_notes(&self, story: &Id) -> Result<Vec<ProductNote>> {
        let sql =
            format!("SELECT {NOTE_COLS} FROM product_notes WHERE story_id = ? ORDER BY created_at");
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(story)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list notes"))?;
        rows.iter().map(row_to_note).collect()
    }

    pub async fn get_note(&self, id: &Id) -> Result<ProductNote> {
        let sql = format!("SELECT {NOTE_COLS} FROM product_notes WHERE id = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get note"))?;
        row_to_note(&row)
    }

    pub async fn update_note(&self, id: &Id, body: &str) -> Result<ProductNote> {
        let now = fmt(Utc::now());
        sqlx::query("UPDATE product_notes SET body = ?, updated_at = ? WHERE id = ?")
            .bind(body)
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("update note"))?;
        self.get_note(id).await
    }

    pub async fn delete_note(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM product_notes WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete note"))?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Events
    // -----------------------------------------------------------------------

    pub async fn add_event(&self, e: NewEvent) -> Result<ProductEvent> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO product_events
             (id, story_id, section, kind, summary, actor_id, meta_json, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&e.story_id)
        .bind(&e.section)
        .bind(&e.kind)
        .bind(&e.summary)
        .bind(&e.actor_id)
        .bind(&e.meta_json)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("add event"))?;
        let ev_sql = format!("SELECT {EVENT_COLS} FROM product_events WHERE id = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(ev_sql.as_str()))
            .bind(&id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get event"))?;
        row_to_event(&row)
    }

    pub async fn list_events(
        &self,
        story: &Id,
        section: Option<&str>,
    ) -> Result<Vec<ProductEvent>> {
        let rows = if let Some(sec) = section {
            let sql = format!(
                "SELECT {EVENT_COLS} FROM product_events
                 WHERE story_id = ? AND section = ? ORDER BY created_at"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(story)
                .bind(sec)
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("list events by section"))?
        } else {
            let sql = format!(
                "SELECT {EVENT_COLS} FROM product_events WHERE story_id = ? ORDER BY created_at"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(story)
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("list events"))?
        };
        rows.iter().map(row_to_event).collect()
    }

    // -----------------------------------------------------------------------
    // Testcase Runs
    // -----------------------------------------------------------------------

    pub async fn create_testcase_run(&self, story: &Id, by: &Id) -> Result<ProductTestcaseRun> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO product_testcase_runs
             (id, story_id, status, confluence_page_id, confluence_url, created_by, created_at)
             VALUES (?, ?, 'draft', NULL, NULL, ?, ?)",
        )
        .bind(&id)
        .bind(story)
        .bind(by)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create testcase run"))?;
        self.get_testcase_run(&id).await
    }

    pub async fn list_testcase_runs(&self, story: &Id) -> Result<Vec<ProductTestcaseRun>> {
        let sql = format!(
            "SELECT {TCRUN_COLS} FROM product_testcase_runs WHERE story_id = ? ORDER BY created_at DESC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(story)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list testcase runs"))?;
        rows.iter().map(row_to_tcrun).collect()
    }

    pub async fn get_testcase_run(&self, id: &Id) -> Result<ProductTestcaseRun> {
        let sql = format!("SELECT {TCRUN_COLS} FROM product_testcase_runs WHERE id = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get testcase run"))?;
        row_to_tcrun(&row)
    }

    pub async fn set_testcase_run(
        &self,
        id: &Id,
        status: Option<&str>,
        page_id: Option<&str>,
        url: Option<&str>,
    ) -> Result<ProductTestcaseRun> {
        let existing = self.get_testcase_run(id).await?;
        let status = status.unwrap_or(&existing.status);
        let page_id = page_id
            .map(str::to_string)
            .or(existing.confluence_page_id.clone());
        let url = url.map(str::to_string).or(existing.confluence_url.clone());
        sqlx::query(
            "UPDATE product_testcase_runs
             SET status = ?, confluence_page_id = ?, confluence_url = ?
             WHERE id = ?",
        )
        .bind(status)
        .bind(&page_id)
        .bind(&url)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("set testcase run"))?;
        self.get_testcase_run(id).await
    }

    // -----------------------------------------------------------------------
    // Testcases
    // -----------------------------------------------------------------------

    pub async fn add_testcase(&self, t: NewTestcase) -> Result<ProductTestcase> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO product_testcases
             (id, run_id, story_id, title, category, priority, steps_json, status,
              review_note, order_idx, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, 'draft', NULL, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&t.run_id)
        .bind(&t.story_id)
        .bind(&t.title)
        .bind(&t.category)
        .bind(&t.priority)
        .bind(&t.steps_json)
        .bind(t.order_idx)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("add testcase"))?;
        self.get_testcase(&id).await
    }

    pub async fn list_testcases(&self, run: &Id) -> Result<Vec<ProductTestcase>> {
        let sql = format!(
            "SELECT {TESTCASE_COLS} FROM product_testcases WHERE run_id = ? ORDER BY order_idx, created_at"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(run)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list testcases"))?;
        rows.iter().map(row_to_testcase).collect()
    }

    /// The cases of every run in `runs`, grouped by run id (each group in
    /// `order_idx, created_at` order, like [`Self::list_testcases`]). One
    /// `WHERE run_id IN (…)` query per 500 ids instead of one query per run:
    /// the story's test-case tab used to issue 1 + R queries, growing with
    /// every regeneration. A run with no cases has no entry.
    pub async fn list_testcases_for_runs(
        &self,
        runs: &[Id],
    ) -> Result<std::collections::HashMap<Id, Vec<ProductTestcase>>> {
        let mut out: std::collections::HashMap<Id, Vec<ProductTestcase>> =
            std::collections::HashMap::with_capacity(runs.len());
        for chunk in runs.chunks(500) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new("SELECT ");
            qb.push(TESTCASE_COLS);
            qb.push(" FROM product_testcases WHERE run_id IN (");
            let mut ids = qb.separated(", ");
            for id in chunk {
                ids.push_bind(id);
            }
            qb.push(") ORDER BY run_id, order_idx, created_at");
            let rows = qb
                .build()
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("list testcases for runs"))?;
            for row in &rows {
                let case = row_to_testcase(row)?;
                if let Some(list) = out.get_mut(&case.run_id) {
                    list.push(case);
                } else {
                    out.insert(case.run_id.clone(), vec![case]);
                }
            }
        }
        Ok(out)
    }

    /// `COUNT(*)` across all testcases for a story — O(1) instead of fetching
    /// every row. Used by `get_story` to fill `StoryCounts.testcases`.
    pub async fn count_testcases_for_story(&self, story: &Id) -> Result<i64> {
        let row = sqlx::query("SELECT COUNT(*) AS cnt FROM product_testcases WHERE story_id = ?")
            .bind(story)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("count testcases for story"))?;
        Ok(row.get::<i64, _>("cnt"))
    }

    /// Fetch all five aggregate child counts for a story in one SQLite query
    /// instead of loading full analyses/questions/notes rows just for `.len()`.
    pub async fn story_counts(&self, story_id: &Id) -> Result<ProductStoryCounts> {
        let row = sqlx::query(
            "SELECT
                 (SELECT COUNT(*) FROM product_story_versions WHERE story_id = ?1) AS versions,
                 (SELECT COUNT(*) FROM product_analyses WHERE story_id = ?1) AS analyses,
                 (SELECT COUNT(*) FROM product_questions WHERE story_id = ?1 AND status = 'open') AS open_questions,
                 (SELECT COUNT(*) FROM product_notes WHERE story_id = ?1) AS notes,
                 (SELECT COUNT(*) FROM product_testcases WHERE story_id = ?1) AS testcases",
        )
        .bind(story_id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("story counts"))?;
        Ok(ProductStoryCounts {
            versions: row.get("versions"),
            analyses: row.get("analyses"),
            open_questions: row.get("open_questions"),
            notes: row.get("notes"),
            testcases: row.get("testcases"),
        })
    }

    pub async fn get_testcase(&self, id: &Id) -> Result<ProductTestcase> {
        let sql = format!("SELECT {TESTCASE_COLS} FROM product_testcases WHERE id = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get testcase"))?;
        row_to_testcase(&row)
    }

    pub async fn update_testcase(&self, id: &Id, p: TestcasePatch) -> Result<ProductTestcase> {
        let existing = self.get_testcase(id).await?;
        let title = p.title.as_deref().unwrap_or(&existing.title);
        let category = p.category.as_deref().unwrap_or(&existing.category);
        let priority = p.priority.as_deref().unwrap_or(&existing.priority);
        let steps_json = p.steps_json.as_deref().unwrap_or(&existing.steps_json);
        let status = p.status.as_deref().unwrap_or(&existing.status);
        let review_note = match p.review_note {
            Some(v) => v,
            None => existing.review_note.clone(),
        };
        let order_idx = p.order_idx.unwrap_or(existing.order_idx);
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE product_testcases
             SET title = ?, category = ?, priority = ?, steps_json = ?,
                 status = ?, review_note = ?, order_idx = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(title)
        .bind(category)
        .bind(priority)
        .bind(steps_json)
        .bind(status)
        .bind(&review_note)
        .bind(order_idx)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update testcase"))?;
        self.get_testcase(id).await
    }

    pub async fn approve_run_testcases(&self, run: &Id) -> Result<()> {
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE product_testcases SET status = 'approved', updated_at = ?
             WHERE run_id = ? AND status = 'draft'",
        )
        .bind(&now)
        .bind(run)
        .execute(&self.pool)
        .await
        .map_err(dberr("approve run testcases"))?;
        Ok(())
    }

    /// Bulk-approve a set of testcase ids that belong to a single run.
    /// Only transitions `draft` rows; already-approved/rejected rows are
    /// untouched.  Returns the count of rows flipped.
    pub async fn bulk_approve_testcases(&self, run: &Id, ids: &[Id]) -> Result<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now = fmt(Utc::now());
        let ids_json = serde_json::to_string(ids)
            .map_err(|e| otto_core::Error::Internal(format!("bulk approve serialize: {e}")))?;
        let res = sqlx::query(
            "UPDATE product_testcases
             SET status = 'approved', updated_at = ?
             WHERE run_id = ? AND status = 'draft'
               AND id IN (SELECT value FROM json_each(?))",
        )
        .bind(&now)
        .bind(run)
        .bind(&ids_json)
        .execute(&self.pool)
        .await
        .map_err(dberr("bulk approve testcases"))?;
        Ok(res.rows_affected())
    }

    /// Reorder testcases within a run by assigning each id the `order_idx`
    /// corresponding to its position in `ordered_ids` (0-based).  Ids not
    /// present in the slice are left untouched.  All provided ids must belong
    /// to `run` — the UPDATE WHERE clause enforces this silently (unknown ids
    /// simply update 0 rows).
    pub async fn reorder_testcases(&self, run: &Id, ordered_ids: &[Id]) -> Result<()> {
        if ordered_ids.is_empty() {
            return Ok(());
        }
        let now = fmt(Utc::now());
        let ids_json = serde_json::to_string(ordered_ids)
            .map_err(|e| otto_core::Error::Internal(format!("reorder testcases serialize: {e}")))?;
        sqlx::query(
            "UPDATE product_testcases
             SET order_idx = (
                     SELECT MAX(CAST(j.key AS INTEGER))
                     FROM json_each(?1) AS j
                     WHERE j.value = product_testcases.id
                 ),
                 updated_at = ?2
             WHERE run_id = ?3
               AND id IN (SELECT value FROM json_each(?1))",
        )
        .bind(&ids_json)
        .bind(&now)
        .bind(run)
        .execute(&self.pool)
        .await
        .map_err(dberr("reorder testcases"))?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Learnings
    // -----------------------------------------------------------------------

    pub async fn create_learning(&self, l: NewLearning) -> Result<ProductLearning> {
        self.insert_learning(l, false).await
    }

    pub async fn suggest_learning(&self, l: NewLearning) -> Result<ProductLearning> {
        self.insert_learning(l, true).await
    }

    async fn insert_learning(&self, l: NewLearning, pending: bool) -> Result<ProductLearning> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO product_learnings
             (id, workspace_id, kind, title, body, tags, refs_json, source_story_id,
              active, suggestion_state, created_by, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&l.workspace_id)
        .bind(&l.kind)
        .bind(&l.title)
        .bind(&l.body)
        .bind(&l.tags)
        .bind(&l.refs_json)
        .bind(&l.source_story_id)
        .bind(!pending)
        .bind(pending.then_some("pending"))
        .bind(&l.created_by)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create learning"))?;
        self.get_learning(&id).await
    }

    /// All learnings, newest first (optionally only active ones). Global like
    /// `list_stories` — `workspace_id` is provenance only, never a filter, so the
    /// learnings knowledge base is shared across every workspace.
    pub async fn list_learnings(&self, active_only: bool) -> Result<Vec<ProductLearning>> {
        let rows = if active_only {
            let sql = format!(
                "SELECT {LEARNING_COLS} FROM product_learnings WHERE active = 1 ORDER BY created_at DESC"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("list learnings active"))?
        } else {
            let sql =
                format!("SELECT {LEARNING_COLS} FROM product_learnings ORDER BY created_at DESC");
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .fetch_all(&self.pool)
                .await
                .map_err(dberr("list learnings"))?
        };
        rows.iter().map(row_to_learning).collect()
    }

    pub async fn get_learning(&self, id: &Id) -> Result<ProductLearning> {
        let sql = format!("SELECT {LEARNING_COLS} FROM product_learnings WHERE id = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get learning"))?;
        row_to_learning(&row)
    }

    pub async fn update_learning(&self, id: &Id, p: LearningPatch) -> Result<ProductLearning> {
        let existing = self.get_learning(id).await?;
        let kind = p.kind.as_deref().unwrap_or(&existing.kind);
        let title = p.title.as_deref().unwrap_or(&existing.title);
        let body = p.body.as_deref().unwrap_or(&existing.body);
        let tags = p.tags.as_deref().unwrap_or(&existing.tags);
        let refs_json = p.refs_json.as_deref().unwrap_or(&existing.refs_json);
        let now = fmt(Utc::now());
        sqlx::query(
            "UPDATE product_learnings
             SET kind = ?, title = ?, body = ?, tags = ?, refs_json = ?, active = COALESCE(?, active),
                 suggestion_state = CASE WHEN ? AND suggestion_state = 'pending' THEN 'accepted' ELSE suggestion_state END,
                 updated_at = ?
             WHERE id = ?",
        )
        .bind(kind)
        .bind(title)
        .bind(body)
        .bind(tags)
        .bind(refs_json)
        .bind(p.active)
        .bind(p.active == Some(true))
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("update learning"))?;
        self.get_learning(id).await
    }

    pub async fn delete_learning(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM product_learnings WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete learning"))?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Transcripts
    // -----------------------------------------------------------------------

    pub async fn create_transcript(&self, t: NewTranscript) -> Result<ProductTranscript> {
        let id = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO product_transcripts (id, story_id, title, body, created_by, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&t.story_id)
        .bind(&t.title)
        .bind(&t.body)
        .bind(&t.created_by)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create transcript"))?;
        self.get_transcript(&id).await
    }

    pub async fn list_transcripts(&self, story: &Id) -> Result<Vec<ProductTranscript>> {
        let sql = format!(
            "SELECT {TRANSCRIPT_COLS} FROM product_transcripts WHERE story_id = ? ORDER BY created_at DESC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(story)
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("list transcripts"))?;
        rows.iter().map(row_to_transcript).collect()
    }

    /// Bounded metadata projection; a keyset keeps older pages stable when a
    /// new transcript is inserted ahead of the current page.
    pub async fn transcript_summaries(
        &self,
        story: &Id,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<ProductTranscriptPage<ProductTranscriptSummary>> {
        let boundary = transcript_boundary(cursor)?;
        let limit = limit.clamp(1, 100);
        let mut query = sqlx::QueryBuilder::new("SELECT id, story_id, title, octet_length(body) AS body_bytes, created_by, created_at FROM product_transcripts WHERE story_id = ");
        query.push_bind(story);
        if let Some((timestamp, id)) = boundary {
            query
                .push(" AND (created_at, id) < (")
                .push_bind(timestamp)
                .push(", ")
                .push_bind(id)
                .push(")");
        }
        query
            .push(" ORDER BY created_at DESC, id DESC LIMIT ")
            .push_bind(limit.saturating_add(1) as i64);
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("transcript summaries"))?;
        let next_cursor = if rows.len() > limit {
            Some(transcript_cursor(&rows[limit - 1])?)
        } else {
            None
        };
        let items = rows
            .iter()
            .take(limit)
            .map(transcript_summary)
            .collect::<Result<_>>()?;
        Ok(ProductTranscriptPage { items, next_cursor })
    }

    /// Search only on explicit demand. Stream a bounded scan page instead of
    /// materializing the history bodies. Cost is linear in scanned body bytes;
    /// at most one row plus SQLx's bounded row channel is retained. An empty
    /// match page can still have a cursor: callers continue through old history.
    pub async fn search_transcripts(
        &self,
        story: &Id,
        needle: &str,
        limit: usize,
        max_matches: usize,
        cursor: Option<&str>,
    ) -> Result<ProductTranscriptPage<ProductTranscriptMatch>> {
        let boundary = transcript_boundary(cursor)?;
        let limit = limit.clamp(1, 100);
        let max_matches = max_matches.clamp(1, 5000);
        let needle = needle.to_lowercase();
        if needle.is_empty() || needle.len() > 8192 {
            return Err(otto_core::Error::Invalid(
                "transcript search requires a nonempty query of at most 8192 bytes".into(),
            ));
        }
        let ascii_single_line = needle.is_ascii() && !needle.contains('\n');
        let mut query = sqlx::QueryBuilder::new("SELECT id, story_id, title, body, octet_length(body) AS body_bytes, created_by, created_at FROM product_transcripts WHERE story_id = ");
        query.push_bind(story);
        if let Some((timestamp, id)) = boundary {
            query
                .push(" AND (created_at, id) < (")
                .push_bind(timestamp)
                .push(", ")
                .push_bind(id)
                .push(")");
        }
        query
            .push(" ORDER BY created_at DESC, id DESC LIMIT ")
            .push_bind(limit.saturating_add(1) as i64);
        let mut rows = query.build().fetch(&self.pool);
        let (mut items, mut scanned, mut found, mut last, mut next_cursor) =
            (Vec::new(), 0, 0, None, None);
        while let Some(row) = rows.try_next().await.map_err(dberr("search transcripts"))? {
            if scanned == limit || found == max_matches {
                next_cursor = last;
                break;
            }
            last = Some(transcript_cursor(&row)?);
            scanned += 1;
            let summary = transcript_summary(&row)?;
            let title = if summary.title.is_empty() {
                "Untitled transcript"
            } else {
                &summary.title
            };
            let rem = max_matches.saturating_sub(found);
            let match_count = if ascii_single_line {
                let body: &str = row.get("body");
                let in_title = count_ascii_ci_non_overlapping(title, &needle, rem);
                let in_body =
                    count_ascii_ci_non_overlapping(body, &needle, rem.saturating_sub(in_title));
                in_title + in_body
            } else {
                let text = format!("{title}\n{}", row.get::<&str, _>("body")).to_lowercase();
                text.matches(&needle).take(rem).count()
            };
            if match_count > 0 {
                found += match_count;
                items.push(ProductTranscriptMatch {
                    summary,
                    match_count,
                });
            }
            // Cancellation of the handler drops the stream; this also keeps a
            // long explicit scan from monopolizing a runtime worker.
            tokio::task::yield_now().await;
        }
        Ok(ProductTranscriptPage { items, next_cursor })
    }

    /// Resolve authorization before reading the body of an individual row.
    pub async fn transcript_story_id(&self, id: &Id) -> Result<Id> {
        sqlx::query_scalar("SELECT story_id FROM product_transcripts WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("transcript owner"))
    }

    pub async fn get_transcript(&self, id: &Id) -> Result<ProductTranscript> {
        let sql = format!("SELECT {TRANSCRIPT_COLS} FROM product_transcripts WHERE id = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("get transcript"))?;
        row_to_transcript(&row)
    }

    pub async fn delete_transcript(&self, id: &Id) -> Result<()> {
        sqlx::query("DELETE FROM product_transcripts WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete transcript"))?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Version body edit (for in-place draft editing)
    // -----------------------------------------------------------------------

    /// Edit a version's title and body in place. Intended for the single
    /// `kind='draft'` version of a discovery story; returns the updated row.
    pub async fn update_version_body(
        &self,
        version_id: &Id,
        title: &str,
        body_md: &str,
    ) -> Result<ProductStoryVersion> {
        sqlx::query("UPDATE product_story_versions SET title = ?, body_md = ? WHERE id = ?")
            .bind(title)
            .bind(body_md)
            .bind(version_id)
            .execute(&self.pool)
            .await
            .map_err(dberr("update version body"))?;
        self.get_version(version_id).await
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    async fn mem_pool() -> DbPool {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();
        pool.into()
    }

    /// Seed a minimal user record so FK constraints are satisfied.
    async fn seed_user(pool: &DbPool) -> Id {
        let uid = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
             VALUES (?, ?, ?, ?, 0, ?)",
        )
        .bind(&uid)
        .bind("testuser")
        .bind("hash")
        .bind("Test User")
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        uid
    }

    /// Seed a minimal workspace.
    async fn seed_workspace(pool: &DbPool, _user_id: &Id) -> Id {
        let wid = new_id();
        let now = fmt(Utc::now());
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(&wid)
        .bind("ws")
        .bind("/tmp")
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
        wid
    }

    fn new_story_input(ws: &Id, user: &Id) -> NewStory {
        NewStory {
            workspace_id: ws.clone(),
            source_kind: "jira".into(),
            account_id: user.clone(),
            source_key: "PROJ-1".into(),
            title: "My Story".into(),
            url: "https://example.com".into(),
            issue_type: Some("Story".into()),
            stage: "imported".into(),
            cwd: None,
            parent_id: None,
            tree_kind: "story".into(),
            folder: String::new(),
            created_by: user.clone(),
        }
    }

    // -----------------------------------------------------------------------
    // create_story / get_story / list_stories
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn create_and_get_story_round_trips_all_fields() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;

        let s = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();

        assert_eq!(s.workspace_id, ws);
        assert_eq!(s.source_kind, "jira");
        assert_eq!(s.source_key, "PROJ-1");
        assert_eq!(s.title, "My Story");
        assert_eq!(s.url, "https://example.com");
        assert_eq!(s.issue_type, Some("Story".into()));
        assert_eq!(s.stage, "imported");
        assert!(!s.watch_enabled);
        assert_eq!(s.watch_cadence_min, 15);
        assert!(s.watch_cursor.is_none());

        let fetched = repo.get_story(&s.id).await.unwrap();
        assert_eq!(fetched.id, s.id);
        assert_eq!(fetched.title, s.title);
    }

    #[tokio::test]
    async fn list_stories_is_global_across_workspaces() {
        // Product is a global library: stories from every workspace are listed
        // together regardless of the caller's current workspace.
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws1 = seed_workspace(&pool, &user).await;
        let ws2 = seed_workspace(&pool, &user).await;

        repo.create_story(new_story_input(&ws1, &user))
            .await
            .unwrap();
        repo.create_story(new_story_input(&ws1, &user))
            .await
            .unwrap();
        repo.create_story(new_story_input(&ws2, &user))
            .await
            .unwrap();

        let all = repo.list_stories().await.unwrap();
        assert_eq!(all.len(), 3);
    }

    // -----------------------------------------------------------------------
    // add_version / version_no auto-increment
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn add_version_auto_increments_version_no() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();

        let v1 = repo
            .add_version(NewVersion {
                story_id: story.id.clone(),
                kind: "source".into(),
                title: "v1".into(),
                body_md: "# v1".into(),
                raw_json: None,
                change_notes: None,
                created_by: user.clone(),
            })
            .await
            .unwrap();

        let v2 = repo
            .add_version(NewVersion {
                story_id: story.id.clone(),
                kind: "suggested".into(),
                title: "v2".into(),
                body_md: "# v2".into(),
                raw_json: None,
                change_notes: Some("improved".into()),
                created_by: user.clone(),
            })
            .await
            .unwrap();

        assert_eq!(v1.version_no, 1);
        assert_eq!(v2.version_no, 2);
    }

    // -----------------------------------------------------------------------
    // update_question patches selected fields, leaves others unchanged
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn update_question_patches_status_and_answer_leaves_text_unchanged() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();

        let q = repo
            .create_question(NewQuestion {
                story_id: story.id.clone(),
                analysis_id: None,
                text: "What is the acceptance criterion?".into(),
                rationale: "Need clarity".into(),
                category: "requirements".into(),
                created_by: user.clone(),
            })
            .await
            .unwrap();

        let updated = repo
            .update_question(
                &q.id,
                QuestionPatch {
                    text: None, // keep unchanged
                    rationale: None,
                    category: None,
                    status: Some("answered".into()),
                    answer: Some(Some("The criterion is X".into())),
                    posted_ref: None,
                },
            )
            .await
            .unwrap();

        // text unchanged
        assert_eq!(updated.text, "What is the acceptance criterion?");
        // status patched
        assert_eq!(updated.status, "answered");
        // answer patched
        assert_eq!(updated.answer, Some("The criterion is X".into()));
    }

    // -----------------------------------------------------------------------
    // approve_run_testcases flips only that run's draft cases
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn approve_run_testcases_flips_only_that_runs_draft_cases() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();

        let run_a = repo.create_testcase_run(&story.id, &user).await.unwrap();
        let run_b = repo.create_testcase_run(&story.id, &user).await.unwrap();

        // Add testcases to run_a
        let tc_a1 = repo
            .add_testcase(NewTestcase {
                run_id: run_a.id.clone(),
                story_id: story.id.clone(),
                title: "TC-A1".into(),
                category: "happy".into(),
                priority: "medium".into(),
                steps_json: "{}".into(),
                order_idx: 0,
            })
            .await
            .unwrap();

        // Add a testcase to run_b
        let tc_b1 = repo
            .add_testcase(NewTestcase {
                run_id: run_b.id.clone(),
                story_id: story.id.clone(),
                title: "TC-B1".into(),
                category: "error".into(),
                priority: "high".into(),
                steps_json: "{}".into(),
                order_idx: 0,
            })
            .await
            .unwrap();

        // Approve run_a only
        repo.approve_run_testcases(&run_a.id).await.unwrap();

        let tc_a1_after = repo.get_testcase(&tc_a1.id).await.unwrap();
        let tc_b1_after = repo.get_testcase(&tc_b1.id).await.unwrap();

        // run_a's case should be approved
        assert_eq!(tc_a1_after.status, "approved");
        // run_b's case should remain draft
        assert_eq!(tc_b1_after.status, "draft");
    }

    #[tokio::test]
    async fn list_testcases_for_runs_groups_cases_by_run_in_order() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();
        let run_a = repo.create_testcase_run(&story.id, &user).await.unwrap();
        let run_b = repo.create_testcase_run(&story.id, &user).await.unwrap();
        let empty = repo.create_testcase_run(&story.id, &user).await.unwrap();
        for (run, title, idx) in [(&run_a, "A2", 1), (&run_b, "B1", 0), (&run_a, "A1", 0)] {
            repo.add_testcase(NewTestcase {
                run_id: run.id.clone(),
                story_id: story.id.clone(),
                title: title.into(),
                category: "happy".into(),
                priority: "medium".into(),
                steps_json: "{}".into(),
                order_idx: idx,
            })
            .await
            .unwrap();
        }

        let ids = vec![run_a.id.clone(), run_b.id.clone(), empty.id.clone()];
        let grouped = repo.list_testcases_for_runs(&ids).await.unwrap();
        let titles = |id: &Id| -> Vec<String> {
            grouped
                .get(id)
                .map(|cs| cs.iter().map(|c| c.title.clone()).collect())
                .unwrap_or_default()
        };
        assert_eq!(titles(&run_a.id), ["A1", "A2"]);
        assert_eq!(titles(&run_b.id), ["B1"]);
        assert!(!grouped.contains_key(&empty.id));
        // Same rows, same order, as the per-run query it replaces.
        for id in &ids {
            let single: Vec<String> = repo
                .list_testcases(id)
                .await
                .unwrap()
                .into_iter()
                .map(|c| c.title)
                .collect();
            assert_eq!(titles(id), single);
        }
        assert!(repo.list_testcases_for_runs(&[]).await.unwrap().is_empty());
    }

    // -----------------------------------------------------------------------
    // list_learnings(active_only=true) excludes inactive
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn accepted_suggestion_stays_reviewed_when_paused() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let rule = repo
            .suggest_learning(NewLearning {
                workspace_id: ws,
                kind: "pattern".into(),
                title: "Pending".into(),
                body: "Check this".into(),
                tags: String::new(),
                refs_json: "[]".into(),
                source_story_id: None,
                created_by: user,
            })
            .await
            .unwrap();
        assert!(!rule.active);
        assert_eq!(rule.suggestion_state.as_deref(), Some("pending"));
        for active in [true, false] {
            let updated = repo
                .update_learning(
                    &rule.id,
                    LearningPatch {
                        kind: None,
                        title: None,
                        body: None,
                        tags: None,
                        refs_json: None,
                        active: Some(active),
                    },
                )
                .await
                .unwrap();
            assert_eq!(updated.active, active);
            assert_eq!(updated.suggestion_state.as_deref(), Some("accepted"));
        }
    }

    #[tokio::test]
    async fn list_learnings_active_only_excludes_inactive() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;

        let l1 = repo
            .create_learning(NewLearning {
                workspace_id: ws.clone(),
                kind: "pattern".into(),
                title: "Good pattern".into(),
                body: "Do this".into(),
                tags: "".into(),
                refs_json: "[]".into(),
                source_story_id: None,
                created_by: user.clone(),
            })
            .await
            .unwrap();

        let l2 = repo
            .create_learning(NewLearning {
                workspace_id: ws.clone(),
                kind: "avoid".into(),
                title: "Bad pattern".into(),
                body: "Don't do this".into(),
                tags: "".into(),
                refs_json: "[]".into(),
                source_story_id: None,
                created_by: user.clone(),
            })
            .await
            .unwrap();

        assert_eq!(l2.suggestion_state, None);
        // Deactivate l2
        repo.update_learning(
            &l2.id,
            LearningPatch {
                kind: None,
                title: None,
                body: None,
                tags: None,
                refs_json: None,
                active: Some(false),
            },
        )
        .await
        .unwrap();

        let active = repo.list_learnings(true).await.unwrap();
        let all = repo.list_learnings(false).await.unwrap();

        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, l1.id);
        assert_eq!(all.len(), 2);
    }

    // -----------------------------------------------------------------------
    // analysis agent: session_id round-trips through add + set_agent_session
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn analysis_agent_session_id_round_trips() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();

        let analysis = repo
            .create_analysis(NewAnalysis {
                story_id: story.id.clone(),
                source_version_id: None,
                status: "running".into(),
                created_by: user.clone(),
            })
            .await
            .unwrap();

        // Created with no session_id.
        let agent = repo
            .add_analysis_agent(NewAnalysisAgent {
                analysis_id: analysis.id.clone(),
                name: "PO Overview \u{00b7} claude".into(),
                skill: "po-story-overview".into(),
                provider: "claude".into(),
                model: String::new(),
                status: "running".into(),
                session_id: None,
            })
            .await
            .unwrap();
        assert!(agent.session_id.is_none());

        // set_agent_session records the live session id.
        let sid = new_id();
        repo.set_agent_session(&agent.id, &sid).await.unwrap();

        let agents = repo.list_analysis_agents(&analysis.id).await.unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].session_id.as_ref(), Some(&sid));

        // An agent created WITH a session_id keeps it.
        let agent2 = repo
            .add_analysis_agent(NewAnalysisAgent {
                analysis_id: analysis.id.clone(),
                name: "Architecture \u{00b7} codex".into(),
                skill: "story-architecture-overview".into(),
                provider: "codex".into(),
                model: String::new(),
                status: "running".into(),
                session_id: Some(new_id()),
            })
            .await
            .unwrap();
        assert!(agent2.session_id.is_some());
    }

    /// B6 / SE-03: version lists and the latest source carry a SLIM
    /// `raw_json` (just the page version), counts and the synced page version
    /// come from SQL, and the full blob stays readable per version.
    #[tokio::test]
    async fn revision_summary_backfill_and_updates_preserve_slim_semantics() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();
        // Exercise upgrade of existing rows, not only triggers on a fresh DB.
        sqlx::raw_sql("DROP TRIGGER product_revision_summary_insert; DROP TRIGGER product_revision_summary_update; DROP TABLE product_revision_summaries;")
            .execute(&pool).await.unwrap();
        let mut ids = Vec::new();
        for raw in [
            Some("{\"version\":1.5}"),
            Some("{\"version\":\"9\"}"),
            Some("bad JSON"),
            None,
        ] {
            let version = repo
                .add_version(NewVersion {
                    story_id: story.id.clone(),
                    kind: "source".into(),
                    title: "Title".into(),
                    body_md: "large body".repeat(1000),
                    raw_json: raw.map(str::to_owned),
                    change_notes: None,
                    created_by: user.clone(),
                })
                .await
                .unwrap();
            ids.push(version.id);
        }
        sqlx::raw_sql(include_str!(
            "../migrations/0167_product_revision_summaries.sql"
        ))
        .execute(&pool)
        .await
        .unwrap();
        let versions = repo.list_versions(&story.id).await.unwrap();
        assert_eq!(versions.len(), 4);
        assert_eq!(versions[3].raw_json.as_deref(), Some("{\"version\":1.5}"));
        assert!(versions[..3].iter().all(|v| v.raw_json.is_none()));
        assert!(versions.iter().all(|v| v.body_md.is_empty()));
        sqlx::query("UPDATE product_story_versions SET title = 'Changed', raw_json = '{\"version\":7}' WHERE id = ?")
            .bind(&ids[3]).execute(&pool).await.unwrap();
        let latest = repo.list_versions(&story.id).await.unwrap().remove(0);
        assert_eq!(latest.title, "Changed");
        assert_eq!(latest.raw_json.as_deref(), Some("{\"version\":7}"));
        sqlx::query("DELETE FROM product_story_versions WHERE id = ?")
            .bind(&ids[3])
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(repo.list_versions(&story.id).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn version_lists_ship_slim_raw_json() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();
        let add = |kind: &str, raw: Option<&str>| NewVersion {
            story_id: story.id.clone(),
            kind: kind.into(),
            title: "t".into(),
            body_md: "the body".into(),
            raw_json: raw.map(str::to_string),
            change_notes: None,
            created_by: user.clone(),
        };
        let big = r#"{"id":"1","body_storage":"<p>huge</p>","version":7,"title":"t"}"#;
        let src = repo.add_version(add("source", Some(big))).await.unwrap();
        repo.add_version(add("suggested", Some("not json")))
            .await
            .unwrap();
        repo.add_version(add("suggested", Some(r#"{"key":"PROJ-1"}"#)))
            .await
            .unwrap();
        assert_eq!(repo.synced_page_version(&story.id).await.unwrap(), Some(7));
        repo.add_version(add("published", Some(r#"{"version":8}"#)))
            .await
            .unwrap();

        let list = repo.list_versions(&story.id).await.unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(repo.count_versions(&story.id).await.unwrap(), 4);
        let raw: Vec<Option<&str>> = list.iter().map(|v| v.raw_json.as_deref()).collect();
        assert_eq!(
            raw,
            vec![
                Some(r#"{"version":8}"#),
                None,
                None,
                Some(r#"{"version":7}"#)
            ]
        );
        assert!(list.iter().all(|v| v.body_md.is_empty()));
        assert_eq!(repo.synced_page_version(&story.id).await.unwrap(), Some(8));

        let latest = repo
            .latest_source_version(&story.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(latest.id, src.id);
        assert_eq!(latest.body_md, "the body");
        assert_eq!(latest.raw_json.as_deref(), Some(r#"{"version":7}"#));
        // The full row still has the whole blob.
        assert_eq!(
            repo.get_version(&src.id).await.unwrap().raw_json.as_deref(),
            Some(big)
        );
    }

    // -----------------------------------------------------------------------
    // delete_story removes the story and its versions
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn delete_story_removes_story_and_versions() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;

        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();
        let _v = repo
            .add_version(NewVersion {
                story_id: story.id.clone(),
                kind: "source".into(),
                title: "v1".into(),
                body_md: "body".into(),
                raw_json: None,
                change_notes: None,
                created_by: user.clone(),
            })
            .await
            .unwrap();

        // Verify story and version exist
        assert!(repo.get_story(&story.id).await.is_ok());
        let versions_before = repo.list_versions(&story.id).await.unwrap();
        assert_eq!(versions_before.len(), 1);

        // Delete
        repo.delete_story(&story.id).await.unwrap();

        // Story should be gone
        let res = repo.get_story(&story.id).await;
        assert!(res.is_err());

        // Versions should be gone
        let versions_after = repo.list_versions(&story.id).await.unwrap();
        assert_eq!(versions_after.len(), 0);
    }

    /// A delete that fails part-way leaves the story WHOLE — its versions
    /// used to be gone already while the story row survived.
    #[tokio::test]
    async fn delete_story_failing_late_keeps_every_child_row() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();
        repo.add_version(NewVersion {
            story_id: story.id.clone(),
            kind: "source".into(),
            title: "v1".into(),
            body_md: "body".into(),
            raw_json: None,
            change_notes: None,
            created_by: user.clone(),
        })
        .await
        .unwrap();
        // The LAST statement (the story row itself) fails.
        sqlx::query(
            "CREATE TRIGGER block_story_delete BEFORE DELETE ON product_stories
             BEGIN SELECT RAISE(ABORT, 'blocked'); END",
        )
        .execute(&pool)
        .await
        .unwrap();

        assert!(repo.delete_story(&story.id).await.is_err());
        assert!(repo.get_story(&story.id).await.is_ok());
        assert_eq!(repo.list_versions(&story.id).await.unwrap().len(), 1);
    }

    // -----------------------------------------------------------------------
    // create_transcript → get/list round-trip
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn create_transcript_get_list_round_trip() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();

        let t = repo
            .create_transcript(NewTranscript {
                story_id: story.id.clone(),
                title: "Brainstorm Session 1".into(),
                body: "# Ideas\n- Idea A\n- Idea B".into(),
                created_by: user.clone(),
            })
            .await
            .unwrap();

        assert_eq!(t.story_id, story.id);
        assert_eq!(t.title, "Brainstorm Session 1");
        assert_eq!(t.body, "# Ideas\n- Idea A\n- Idea B");
        assert_eq!(t.created_by, user);

        // get round-trip
        let fetched = repo.get_transcript(&t.id).await.unwrap();
        assert_eq!(fetched.id, t.id);
        assert_eq!(fetched.title, t.title);

        // list shows the transcript
        let list = repo.list_transcripts(&story.id).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, t.id);
    }

    // -----------------------------------------------------------------------
    // delete_transcript removes only the target record
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn delete_transcript_removes_only_target() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();

        let t1 = repo
            .create_transcript(NewTranscript {
                story_id: story.id.clone(),
                title: "First".into(),
                body: "content 1".into(),
                created_by: user.clone(),
            })
            .await
            .unwrap();
        let t2 = repo
            .create_transcript(NewTranscript {
                story_id: story.id.clone(),
                title: "Second".into(),
                body: "content 2".into(),
                created_by: user.clone(),
            })
            .await
            .unwrap();

        repo.delete_transcript(&t1.id).await.unwrap();

        // t1 should be gone
        assert!(repo.get_transcript(&t1.id).await.is_err());
        // t2 should remain
        assert!(repo.get_transcript(&t2.id).await.is_ok());

        let list = repo.list_transcripts(&story.id).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, t2.id);
    }

    // -----------------------------------------------------------------------
    // update_version_body changes title + body_md
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn update_version_body_changes_title_and_body() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();

        let v = repo
            .add_version(NewVersion {
                story_id: story.id.clone(),
                kind: "draft".into(),
                title: "Original Title".into(),
                body_md: "# Original Body".into(),
                raw_json: None,
                change_notes: None,
                created_by: user.clone(),
            })
            .await
            .unwrap();

        let updated = repo
            .update_version_body(&v.id, "Revised Title", "# Revised Body\nNew content.")
            .await
            .unwrap();

        assert_eq!(updated.id, v.id);
        assert_eq!(updated.title, "Revised Title");
        assert_eq!(updated.body_md, "# Revised Body\nNew content.");
        // Other fields unchanged
        assert_eq!(updated.kind, "draft");
        assert_eq!(updated.version_no, v.version_no);
    }

    // -----------------------------------------------------------------------
    // update_story sets tags; get_story returns them (round-trip)
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn update_story_sets_tags_and_get_story_returns_them() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;

        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();
        // New story starts with empty tags.
        assert_eq!(story.tags, "");

        // Patch tags.
        let updated = repo
            .update_story(
                &story.id,
                StoryPatch {
                    tags: Some("auth,payments,mvp".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.tags, "auth,payments,mvp");

        // get_story returns the same tags.
        let fetched = repo.get_story(&story.id).await.unwrap();
        assert_eq!(fetched.tags, "auth,payments,mvp");

        // Patch with None leaves tags unchanged.
        let same = repo
            .update_story(
                &story.id,
                StoryPatch {
                    stage: Some("review".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(same.tags, "auth,payments,mvp");
        assert_eq!(same.stage, "review");

        // Patch to empty string clears tags.
        let cleared = repo
            .update_story(
                &story.id,
                StoryPatch {
                    tags: Some("".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(cleared.tags, "");
    }

    // -----------------------------------------------------------------------
    // delete_story removes transcripts (cascade)
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn delete_story_removes_transcripts() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let story = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();

        let t = repo
            .create_transcript(NewTranscript {
                story_id: story.id.clone(),
                title: "Draft notes".into(),
                body: "some content".into(),
                created_by: user.clone(),
            })
            .await
            .unwrap();

        // Confirm transcript exists
        assert!(repo.get_transcript(&t.id).await.is_ok());

        // Delete the story
        repo.delete_story(&story.id).await.unwrap();

        // Transcript should be gone
        assert!(repo.get_transcript(&t.id).await.is_err());

        let list = repo.list_transcripts(&story.id).await.unwrap();
        assert_eq!(list.len(), 0);
    }
    // -----------------------------------------------------------------------
    // Epic tree: parent_id / tree_kind / folder
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn create_story_defaults_to_top_level_story() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let s = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();
        assert_eq!(s.parent_id, None);
        assert_eq!(s.tree_kind, "story");
        assert_eq!(s.folder, "");
    }

    #[tokio::test]
    async fn children_are_filed_under_their_epic_and_patchable() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let mut epic_in = new_story_input(&ws, &user);
        epic_in.tree_kind = "epic".into();
        let epic = repo.create_story(epic_in).await.unwrap();
        assert_eq!(epic.tree_kind, "epic");

        let mut child_in = new_story_input(&ws, &user);
        child_in.parent_id = Some(epic.id.clone());
        child_in.tree_kind = "doc".into();
        child_in.folder = "Design".into();
        let child = repo.create_story(child_in).await.unwrap();
        assert_eq!(child.parent_id.as_deref(), Some(epic.id.as_str()));
        assert_eq!(child.folder, "Design");

        let kids = repo.get_children(&epic.id).await.unwrap();
        assert_eq!(kids.len(), 1);
        assert_eq!(kids[0].id, child.id);

        // Patch: move to another folder, then detach (Some(None) clears).
        let moved = repo
            .update_story(
                &child.id,
                StoryPatch {
                    folder: Some("PO".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(moved.folder, "PO");
        assert_eq!(moved.parent_id.as_deref(), Some(epic.id.as_str()));
        let detached = repo
            .update_story(
                &child.id,
                StoryPatch {
                    parent_id: Some(None),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(detached.parent_id, None);
        assert!(repo.get_children(&epic.id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn delete_parent_reparents_children_and_removes_attachment_rows() {
        let pool = mem_pool().await;
        let repo = ProductRepo::new(pool.clone());
        let user = seed_user(&pool).await;
        let ws = seed_workspace(&pool, &user).await;
        let epic = repo
            .create_story(new_story_input(&ws, &user))
            .await
            .unwrap();
        let mut child_in = new_story_input(&ws, &user);
        child_in.parent_id = Some(epic.id.clone());
        let child = repo.create_story(child_in).await.unwrap();

        // An attachment + a pinned annotation on the epic itself.
        let atts = crate::ProductAttachmentRepo::new(pool.clone());
        let att = atts
            .create(crate::NewAttachment {
                story_id: epic.id.clone(),
                workspace_id: ws.clone(),
                filename: "design.html".into(),
                mime: "text/html".into(),
                size_bytes: 1,
                sha256: None,
                storage_path: format!("product/attachments/{}/x.html", epic.id),
                kind: "design".into(),
                source: "user".into(),
                meta_json: None,
                created_by: user.clone(),
            })
            .await
            .unwrap();
        let anns = crate::ProductMockupRepo::new(pool.clone());
        anns.create(crate::NewAnnotation {
            attachment_id: att.id.clone(),
            story_id: epic.id.clone(),
            workspace_id: ws.clone(),
            x_pct: 0.5,
            y_pct: 0.5,
            body: "pin".into(),
            author_id: user.clone(),
        })
        .await
        .unwrap();

        repo.delete_story(&epic.id).await.unwrap();

        // Child survives at top level; the epic's artifact rows are gone.
        let orphan = repo.get_story(&child.id).await.unwrap();
        assert_eq!(orphan.parent_id, None);
        assert!(atts.get(&att.id).await.unwrap().is_none());
        assert!(anns.list_for_attachment(&att.id).await.unwrap().is_empty());
    }
}
