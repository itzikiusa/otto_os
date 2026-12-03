//! Test history: the last [`SESSIONS_PER_CONFIG`] finished test sessions of each run
//! configuration (per user and project), kept in memory like the finished runs.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use otto_core::domain::User;
use otto_core::{Error, Result};

use crate::types::{
    IdeRunState, IdeRunStatus, IdeRunnerKind, IdeTestCaseResult, IdeTestCaseStatus, IdeTestSession,
};

pub(super) const SESSIONS_PER_CONFIG: usize = 10;
const MAX_SESSIONS: usize = 200;
const MAX_TEST_MESSAGE_BYTES: usize = 1024;
const MAX_DETAIL_SESSIONS: usize = 32;
const MAX_HISTORY_DETAIL_BYTES: usize = 16 * 1024 * 1024;
pub(super) const DEFAULT_RESPONSE_DETAIL_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct TestHistory {
    inner: Mutex<Inner>,
}

struct StoredSessionSummary {
    owner: String,
    key: String,
    run_id: String,
    title: String,
    runner: IdeRunnerKind,
    status: IdeRunStatus,
    started_at: String,
    duration_ms: Option<u64>,
    total_tests: usize,
    passed_count: usize,
    failed_count: usize,
    skipped_count: usize,
}

impl StoredSessionSummary {
    fn to_summary_session(&self) -> IdeTestSession {
        IdeTestSession {
            run_id: self.run_id.clone(),
            title: self.title.clone(),
            runner: self.runner,
            status: self.status,
            started_at: self.started_at.clone(),
            duration_ms: self.duration_ms,
            tests: Vec::new(),
            total_tests: self.total_tests,
            passed_count: self.passed_count,
            failed_count: self.failed_count,
            skipped_count: self.skipped_count,
            details_omitted: self.total_tests > 0,
        }
    }
}

struct StoredSessionDetails {
    run_id: String,
    tests: Vec<IdeTestCaseResult>,
    bytes: usize,
}

#[derive(Default)]
struct Inner {
    /// Run id -> (owner, history key) for runs that have not finished yet.
    running: HashMap<String, (String, String)>,
    /// Newest first: compact session summaries without test-case vectors.
    sessions: VecDeque<StoredSessionSummary>,
    /// Bounded LRU of per-session test-case vectors (`front` is most recent).
    details: VecDeque<StoredSessionDetails>,
    detail_bytes: usize,
}

/// One configuration's history: a coverage run belongs to the same configuration.
fn history_key(project_key: &str, title: &str) -> String {
    let title = title.strip_suffix(" (Coverage)").unwrap_or(title);
    format!("{project_key}\u{1f}{title}")
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut cut = max_bytes;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut out = String::with_capacity(cut + 16);
    out.push_str(&s[..cut]);
    out.push_str("... [truncated]");
    out
}

fn test_case_bytes(tc: &IdeTestCaseResult) -> usize {
    std::mem::size_of::<IdeTestCaseResult>()
        + tc.name.len()
        + tc.suite.as_deref().map_or(0, str::len)
        + tc.file.as_deref().map_or(0, str::len)
        + tc.message.as_deref().map_or(0, str::len)
}

fn compact_tests(tests: &[IdeTestCaseResult]) -> (Vec<IdeTestCaseResult>, usize) {
    let mut out = Vec::with_capacity(tests.len());
    let mut bytes = 0usize;
    for tc in tests {
        let mut copy = tc.clone();
        if let Some(msg) = copy.message.as_ref() {
            if msg.len() > MAX_TEST_MESSAGE_BYTES {
                copy.message = Some(truncate_utf8_bytes(msg, MAX_TEST_MESSAGE_BYTES));
            }
        }
        bytes = bytes.saturating_add(test_case_bytes(&copy));
        out.push(copy);
    }
    (out, bytes)
}

fn slice_tests_to_budget(
    tests: &[IdeTestCaseResult],
    budget: usize,
) -> (Vec<IdeTestCaseResult>, usize, bool) {
    let mut out = Vec::new();
    let mut used = 0usize;
    for tc in tests {
        let w = test_case_bytes(tc);
        if used.saturating_add(w) > budget {
            return (out, used, true);
        }
        used = used.saturating_add(w);
        out.push(tc.clone());
    }
    (out, used, false)
}

fn resolve_scope<'a>(
    inner: &'a Inner,
    user: &User,
    run_id: &str,
) -> Result<Option<(&'a str, &'a str)>> {
    let found: Option<(&str, &str)> = inner
        .running
        .get(run_id)
        .map(|(o, k)| (o.as_str(), k.as_str()))
        .or_else(|| {
            inner
                .sessions
                .iter()
                .find(|s| s.run_id == run_id)
                .map(|s| (s.owner.as_str(), s.key.as_str()))
        });
    let Some((owner, key)) = found else {
        return Ok(None);
    };
    if owner != user.id && !otto_core::auth::root_authority(user) {
        return Err(Error::Forbidden(
            "cannot access an IDE run owned by another user".into(),
        ));
    }
    Ok(Some((owner, key)))
}

impl TestHistory {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn begin(&self, run_id: &str, owner: &str, project_key: &str, title: &str) {
        self.lock().running.insert(
            run_id.to_string(),
            (owner.to_string(), history_key(project_key, title)),
        );
    }

    /// The run ended: keep it when it ran tests, dropping that configuration's oldest past
    /// [`SESSIONS_PER_CONFIG`] and the oldest overall past [`MAX_SESSIONS`].
    pub(super) fn record(&self, run: &IdeRunState) {
        let mut inner = self.lock();
        let Some((owner, key)) = inner.running.remove(&run.id) else {
            return;
        };
        if run.tests.is_empty() {
            return;
        }
        let (mut passed_count, mut failed_count, mut skipped_count) = (0, 0, 0);
        for tc in &run.tests {
            match tc.status {
                IdeTestCaseStatus::Passed => passed_count += 1,
                IdeTestCaseStatus::Failed => failed_count += 1,
                IdeTestCaseStatus::Skipped => skipped_count += 1,
                IdeTestCaseStatus::Running => {}
            }
        }
        let total_tests = run.tests.len();
        inner.sessions.push_front(StoredSessionSummary {
            owner: owner.clone(),
            key: key.clone(),
            run_id: run.id.clone(),
            title: run.title.clone(),
            runner: run.runner,
            status: run.status,
            started_at: run.started_at.clone(),
            duration_ms: run.duration_ms,
            total_tests,
            passed_count,
            failed_count,
            skipped_count,
        });

        let (compact, detail_weight) = compact_tests(&run.tests);
        if detail_weight <= MAX_HISTORY_DETAIL_BYTES {
            inner.details.retain(|d| d.run_id != run.id);
            inner.details.push_front(StoredSessionDetails {
                run_id: run.id.clone(),
                tests: compact,
                bytes: detail_weight,
            });
        }

        let mut seen = 0;
        inner.sessions.retain(|s| {
            if s.owner == owner && s.key == key {
                seen += 1;
                seen <= SESSIONS_PER_CONFIG
            } else {
                true
            }
        });
        inner.sessions.truncate(MAX_SESSIONS);

        let inner = &mut *inner;
        let keep_ids: HashSet<&str> = inner.sessions.iter().map(|s| s.run_id.as_str()).collect();
        inner
            .details
            .retain(|d| keep_ids.contains(d.run_id.as_str()));
        while inner.details.len() > MAX_DETAIL_SESSIONS {
            inner.details.pop_back();
        }
        inner.detail_bytes = inner.details.iter().map(|d| d.bytes).sum();
        while inner.detail_bytes > MAX_HISTORY_DETAIL_BYTES {
            let Some(evicted) = inner.details.pop_back() else {
                break;
            };
            inner.detail_bytes = inner.detail_bytes.saturating_sub(evicted.bytes);
        }
    }

    /// Compact summaries for `run_id`'s configuration (zero test-case vectors), newest first.
    pub(super) fn sessions_summary_for(
        &self,
        user: &User,
        run_id: &str,
    ) -> Result<Vec<IdeTestSession>> {
        let inner = self.lock();
        let Some((owner, key)) = resolve_scope(&inner, user, run_id)? else {
            return Ok(Vec::new());
        };
        Ok(inner
            .sessions
            .iter()
            .filter(|s| s.owner == owner && s.key == key)
            .map(StoredSessionSummary::to_summary_session)
            .collect())
    }

    /// Detail payload for one selected historical `session_id` within `run_id`'s configuration,
    /// capped to `max_bytes`. Returns `Ok(None)` when `session_id` is not in scope.
    pub(super) fn session_detail_for(
        &self,
        user: &User,
        run_id: &str,
        session_id: &str,
        max_bytes: Option<usize>,
    ) -> Result<Option<IdeTestSession>> {
        let mut inner = self.lock();
        let Some((owner, key)) = resolve_scope(&inner, user, run_id)? else {
            return Ok(None);
        };
        let Some(summary) = inner
            .sessions
            .iter()
            .find(|s| s.run_id == session_id && s.owner == owner && s.key == key)
            .map(StoredSessionSummary::to_summary_session)
        else {
            return Ok(None);
        };
        let budget = max_bytes.unwrap_or(DEFAULT_RESPONSE_DETAIL_BYTES);
        let mut out = summary;
        if let Some(pos) = inner.details.iter().position(|d| d.run_id == session_id) {
            if pos > 0 {
                if let Some(entry) = inner.details.remove(pos) {
                    inner.details.push_front(entry);
                }
            }
            if let Some(entry) = inner.details.front() {
                let (tests, _, truncated) = slice_tests_to_budget(&entry.tests, budget);
                out.tests = tests;
                out.details_omitted = truncated;
            }
        }
        Ok(Some(out))
    }

    /// The sessions of `run_id`'s configuration, newest first (the run's own included once
    /// it finished), populating test details within `DEFAULT_RESPONSE_DETAIL_BYTES`.
    pub(super) fn sessions_for(&self, user: &User, run_id: &str) -> Result<Vec<IdeTestSession>> {
        self.sessions_for_bounded(user, run_id, None)
    }

    pub(super) fn sessions_for_bounded(
        &self,
        user: &User,
        run_id: &str,
        max_bytes: Option<usize>,
    ) -> Result<Vec<IdeTestSession>> {
        let inner = self.lock();
        let Some((owner, key)) = resolve_scope(&inner, user, run_id)? else {
            return Ok(Vec::new());
        };
        let mut remaining = max_bytes.unwrap_or(DEFAULT_RESPONSE_DETAIL_BYTES);
        let mut out = Vec::new();
        for s in inner
            .sessions
            .iter()
            .filter(|s| s.owner == owner && s.key == key)
        {
            let mut item = s.to_summary_session();
            if remaining > 0 {
                if let Some(detail) = inner.details.iter().find(|d| d.run_id == s.run_id) {
                    let (tests, used, truncated) = slice_tests_to_budget(&detail.tests, remaining);
                    remaining = remaining.saturating_sub(used);
                    item.tests = tests;
                    item.details_omitted = truncated;
                }
            }
            out.push(item);
        }
        Ok(out)
    }
}
