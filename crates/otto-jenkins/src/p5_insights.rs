//! Pass 5 CI analytics & log evidence engines (OT-25.04..08, OT-25.17..19,
//! OT-25.21, OT-25.22).
//!
//! Every engine binds its outputs strictly to `(revision, attempt)` so callers
//! inspecting two builds of different commits (one failed, one retried) always
//! verify that displayed evidence belongs to the selected attempt and revision.

use std::collections::{BTreeMap, BTreeSet};

use otto_core::redact::redact_data_text;
use serde::{Deserialize, Serialize};

use crate::analysis::{DagJobInput, DagNodeInput, FailureIsolation};
use crate::joblog::parse::strip_ansi;

/// Canonical attempt & revision provenance tag attached to every Pass 5 report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptRevisionBinding {
    pub build_id: String,
    pub revision: String,
    pub attempt: u64,
}

// ---------------------------------------------------------------------------
// OT-25.04: Queue wait by requested runner label
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueWaitJobInput {
    pub job_id: String,
    pub job_name: String,
    pub requested_labels: Vec<String>,
    pub queued_at_ms: i64,
    pub started_at_ms: Option<i64>,
    pub now_ms: Option<i64>,
    pub revision: String,
    pub attempt: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerLabelQueueWait {
    pub label: String,
    pub job_count: usize,
    pub waiting_count: usize,
    pub median_wait_ms: i64,
    pub max_wait_ms: i64,
    pub total_wait_ms: i64,
    pub job_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueWaitByLabelReport {
    pub binding: AttemptRevisionBinding,
    pub labels: Vec<RunnerLabelQueueWait>,
    pub total_jobs: usize,
    pub excluded_mismatched: usize,
}

fn median_i64(values: &mut [i64]) -> i64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2
    }
}

/// Extract requested runner label from a Jenkins queue item `why` string such as
/// `"Waiting for next available executor on ‘linux-arm64’"`.
pub fn extract_jenkins_queue_label(why: Option<&str>) -> String {
    let Some(w) = why else {
        return "unlabeled".into();
    };
    for (open, close) in [('‘', '’'), ('\'', '\''), ('"', '"')] {
        if let Some(start) = w.find(open) {
            let rest = &w[start + open.len_utf8()..];
            if let Some(end) = rest.find(close) {
                let label = rest[..end].trim();
                if !label.is_empty() {
                    return label.to_string();
                }
            }
        }
    }
    "default".into()
}

/// Compute queue wait grouped by requested runner label for one exact
/// `(revision, attempt)` (OT-25.04).
pub fn compute_queue_wait_by_label(
    binding: AttemptRevisionBinding,
    jobs: &[QueueWaitJobInput],
) -> QueueWaitByLabelReport {
    let mut by_label: BTreeMap<String, Vec<(i64, bool, String)>> = BTreeMap::new();
    let mut total_jobs = 0usize;
    let mut excluded_mismatched = 0usize;

    for j in jobs {
        if j.revision != binding.revision || j.attempt != binding.attempt {
            excluded_mismatched += 1;
            continue;
        }
        total_jobs += 1;
        let waiting = j.started_at_ms.is_none();
        let end_ms = j.started_at_ms.or(j.now_ms).unwrap_or(j.queued_at_ms);
        let wait_ms = (end_ms - j.queued_at_ms).max(0);
        let labels = if j.requested_labels.is_empty() {
            vec!["unlabeled".to_string()]
        } else {
            j.requested_labels.clone()
        };
        for lbl in labels {
            let key = lbl.trim().to_string();
            if key.is_empty() {
                continue;
            }
            by_label
                .entry(key)
                .or_default()
                .push((wait_ms, waiting, j.job_id.clone()));
        }
    }

    let mut labels: Vec<RunnerLabelQueueWait> = by_label
        .into_iter()
        .map(|(label, rows)| {
            let mut waits: Vec<i64> = rows.iter().map(|(w, _, _)| *w).collect();
            let waiting_count = rows.iter().filter(|(_, w, _)| *w).count();
            let total_wait_ms: i64 = waits.iter().sum();
            let max_wait_ms = waits.iter().copied().max().unwrap_or(0);
            let median_wait_ms = median_i64(&mut waits);
            let job_ids = rows.into_iter().map(|(_, _, id)| id).collect();
            RunnerLabelQueueWait {
                label,
                job_count: waits.len(),
                waiting_count,
                median_wait_ms,
                max_wait_ms,
                total_wait_ms,
                job_ids,
            }
        })
        .collect();

    labels.sort_by(|a, b| {
        b.max_wait_ms
            .cmp(&a.max_wait_ms)
            .then_with(|| a.label.cmp(&b.label))
    });

    QueueWaitByLabelReport {
        binding,
        labels,
        total_jobs,
        excluded_mismatched,
    }
}

// ---------------------------------------------------------------------------
// OT-25.05: Compare stage timing against matched branch baselines
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageTimingSample {
    pub stage_name: String,
    pub duration_ms: i64,
    pub branch: String,
    pub revision: String,
    pub attempt: u64,
    pub succeeded: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageBaselineRow {
    pub stage_name: String,
    pub current_ms: i64,
    pub baseline_median_ms: Option<i64>,
    pub delta_ms: Option<i64>,
    pub delta_pct: Option<f64>,
    pub baseline_samples: usize,
    pub regressed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageBaselineComparison {
    pub binding: AttemptRevisionBinding,
    pub branch: String,
    pub rows: Vec<StageBaselineRow>,
    pub regressed_count: usize,
}

/// Compare stage durations of `(binding.revision, binding.attempt)` against
/// matched-branch successful baseline runs (OT-25.05).
pub fn compare_stage_timing_against_baselines(
    binding: AttemptRevisionBinding,
    branch: &str,
    current_stages: &[StageTimingSample],
    baseline_history: &[StageTimingSample],
) -> StageBaselineComparison {
    let mut baseline_by_stage: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for h in baseline_history {
        if h.branch != branch || !h.succeeded {
            continue;
        }
        if h.revision == binding.revision && h.attempt == binding.attempt {
            continue;
        }
        baseline_by_stage
            .entry(h.stage_name.clone())
            .or_default()
            .push(h.duration_ms.max(0));
    }

    let mut rows = Vec::new();
    let mut regressed_count = 0usize;
    for s in current_stages {
        if s.revision != binding.revision || s.attempt != binding.attempt {
            continue;
        }
        let mut hist = baseline_by_stage
            .get(&s.stage_name)
            .cloned()
            .unwrap_or_default();
        let baseline_samples = hist.len();
        let baseline_median_ms = (!hist.is_empty()).then(|| median_i64(&mut hist));
        let delta_ms = baseline_median_ms.map(|b| s.duration_ms - b);
        let delta_pct = baseline_median_ms
            .filter(|&b| b > 0)
            .map(|b| ((s.duration_ms - b) as f64 / b as f64) * 100.0);
        let regressed =
            delta_ms.is_some_and(|d| d >= 5_000) && delta_pct.is_some_and(|p| p >= 25.0);
        if regressed {
            regressed_count += 1;
        }
        rows.push(StageBaselineRow {
            stage_name: s.stage_name.clone(),
            current_ms: s.duration_ms,
            baseline_median_ms,
            delta_ms,
            delta_pct,
            baseline_samples,
            regressed,
        });
    }

    StageBaselineComparison {
        binding,
        branch: branch.to_string(),
        rows,
        regressed_count,
    }
}

// ---------------------------------------------------------------------------
// OT-25.06: Flag missing test reports on otherwise successful jobs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobTestReportInput {
    pub job_id: String,
    pub job_name: String,
    pub succeeded: bool,
    pub reported_tests: Option<u64>,
    pub baseline_median_tests: Option<u64>,
    pub revision: String,
    pub attempt: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingTestReportFlag {
    pub job_id: String,
    pub job_name: String,
    pub reason: String,
    pub baseline_median_tests: Option<u64>,
    pub binding: AttemptRevisionBinding,
}

fn looks_like_test_job(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    ["test", "spec", "junit", "pytest", "vitest", "jest", "e2e"]
        .iter()
        .any(|h| low.contains(h))
}

/// Flag successful jobs that produced no test report despite matching a
/// test-producing job pattern or historical baseline test counts (OT-25.06).
pub fn detect_missing_test_reports(
    binding: AttemptRevisionBinding,
    jobs: &[JobTestReportInput],
) -> Vec<MissingTestReportFlag> {
    let mut flags = Vec::new();
    for j in jobs {
        if j.revision != binding.revision || j.attempt != binding.attempt || !j.succeeded {
            continue;
        }
        let missing = j.reported_tests.is_none_or(|n| n == 0);
        if !missing {
            continue;
        }
        let expected_from_baseline = j.baseline_median_tests.is_some_and(|n| n > 0);
        if expected_from_baseline || looks_like_test_job(&j.job_name) {
            let reason = if let Some(b) = j.baseline_median_tests.filter(|&n| n > 0) {
                format!(
                    "Job \"{}\" succeeded with no test report (branch baseline averaged {b} tests).",
                    j.job_name
                )
            } else {
                format!(
                    "Test job \"{}\" succeeded without publishing any JUnit/test report.",
                    j.job_name
                )
            };
            flags.push(MissingTestReportFlag {
                job_id: j.job_id.clone(),
                job_name: j.job_name.clone(),
                reason,
                baseline_median_tests: j.baseline_median_tests,
                binding: binding.clone(),
            });
        }
    }
    flags
}

// ---------------------------------------------------------------------------
// OT-25.07: Navigate from failed assertion to exact checked-out revision
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssertionRevisionTarget {
    pub path: String,
    pub line: u32,
    pub column: Option<u32>,
    pub message: String,
    pub revision: String,
    pub attempt: u64,
    pub git_show_command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blob_url: Option<String>,
}

/// Extract source `path:line` locations from assertion / stacktrace text and
/// bind each target to the exact checked-out `revision` and `attempt` (OT-25.07).
pub fn resolve_failed_assertions_to_revision(
    binding: &AttemptRevisionBinding,
    repo_slug: Option<&str>,
    assertion_text: &str,
) -> Vec<AssertionRevisionTarget> {
    let clean = strip_ansi(assertion_text);
    let mut seen: BTreeSet<(String, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    if binding.revision.trim().is_empty() {
        return out;
    }
    for raw_line in clean.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((path, line, col)) = parse_assertion_location(trimmed) {
            if seen.insert((path.clone(), line)) {
                let git_show_command = format!("git show {}:{path}", binding.revision);
                let blob_url = repo_slug.map(|repo| {
                    format!(
                        "https://github.com/{repo}/blob/{}/{path}#L{line}",
                        binding.revision
                    )
                });
                out.push(AssertionRevisionTarget {
                    path,
                    line,
                    column: col,
                    message: trimmed.to_string(),
                    revision: binding.revision.clone(),
                    attempt: binding.attempt,
                    git_show_command,
                    blob_url,
                });
            }
        }
    }
    out
}

fn parse_assertion_location(line: &str) -> Option<(String, u32, Option<u32>)> {
    // Python style: File "src/app/test_billing.py", line 55
    if let Some(idx) = line.find("File \"") {
        let rest = &line[idx + 6..];
        if let Some(end_q) = rest.find('"') {
            let path = rest[..end_q].trim_start_matches("./");
            if let Some(l_idx) = rest[end_q..].find("line ") {
                let num_str: String = rest[end_q + l_idx + 5..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(ln) = num_str.parse::<u32>() {
                    return Some((path.to_string(), ln, None));
                }
            }
        }
    }
    // Generic token `path/to/file.ext:line[:col]`
    for tok in line.split_whitespace() {
        let cleaned = tok.trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | ',' | ';' | '\'' | '"' | '`' | ':'
            )
        });
        let parts: Vec<&str> = cleaned.split(':').collect();
        if parts.len() >= 2 {
            let path = parts[0].trim_start_matches("./");
            if path.contains('.') && !path.starts_with("http") && !path.contains("://") {
                if let Ok(ln) = parts[1].parse::<u32>() {
                    if ln > 0 {
                        let col = parts.get(2).and_then(|c| c.parse::<u32>().ok());
                        return Some((path.to_string(), ln, col));
                    }
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// OT-25.08: Group flaky cases by runner image
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlakyCaseSample {
    pub case_name: String,
    pub runner_image: String,
    pub passed: bool,
    pub revision: String,
    pub attempt: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunnerImageFlakeGroup {
    pub runner_image: String,
    pub flaky_cases: Vec<String>,
    pub failures: usize,
    pub passes: usize,
    pub flake_rate: f64,
    pub matched_selected_attempt: bool,
}

/// Group flaky cases (cases that both passed and failed across samples) by
/// normalized runner image, highlighting images affected in the selected
/// `(binding.revision, binding.attempt)` (OT-25.08).
pub fn group_flaky_cases_by_runner_image(
    binding: &AttemptRevisionBinding,
    samples: &[FlakyCaseSample],
) -> Vec<RunnerImageFlakeGroup> {
    // Identify cases that are genuinely flaky (seen both pass & fail).
    let mut case_outcomes: BTreeMap<&str, (bool, bool)> = BTreeMap::new();
    for s in samples {
        let entry = case_outcomes
            .entry(s.case_name.as_str())
            .or_insert((false, false));
        if s.passed {
            entry.0 = true;
        } else {
            entry.1 = true;
        }
    }
    let flaky_set: BTreeSet<&str> = case_outcomes
        .into_iter()
        .filter(|(_, (p, f))| *p && *f)
        .map(|(k, _)| k)
        .collect();

    let mut by_image: BTreeMap<String, (BTreeSet<String>, usize, usize, bool)> = BTreeMap::new();
    for s in samples {
        if !flaky_set.contains(s.case_name.as_str()) {
            continue;
        }
        let img = s.runner_image.trim().to_ascii_lowercase();
        let entry = by_image
            .entry(if img.is_empty() {
                "unknown".into()
            } else {
                img
            })
            .or_insert_with(|| (BTreeSet::new(), 0, 0, false));
        entry.0.insert(s.case_name.clone());
        if s.passed {
            entry.2 += 1;
        } else {
            entry.1 += 1;
        }
        if s.revision == binding.revision && s.attempt == binding.attempt && !s.passed {
            entry.3 = true;
        }
    }

    let mut out: Vec<RunnerImageFlakeGroup> = by_image
        .into_iter()
        .map(
            |(runner_image, (cases, failures, passes, matched_selected_attempt))| {
                let total = failures + passes;
                let flake_rate = if total > 0 {
                    failures as f64 / total as f64
                } else {
                    0.0
                };
                RunnerImageFlakeGroup {
                    runner_image,
                    flaky_cases: cases.into_iter().collect(),
                    failures,
                    passes,
                    flake_rate,
                    matched_selected_attempt,
                }
            },
        )
        .collect();

    out.sort_by(|a, b| {
        b.matched_selected_attempt
            .cmp(&a.matched_selected_attempt)
            .then_with(|| b.failures.cmp(&a.failures))
            .then_with(|| a.runner_image.cmp(&b.runner_image))
    });
    out
}

// ---------------------------------------------------------------------------
// OT-25.17: Mark last-known log offsets when streaming reconnects
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconnectOffsetMarker {
    pub last_known_offset: u64,
    pub resumed_offset: u64,
    pub gap_bytes: i64,
    pub last_known_line: usize,
    pub revision: String,
    pub attempt: u64,
    pub status: String,
    pub label: String,
}

/// Compute a deterministic reconnect offset marker whenever a streaming log
/// reconnects after a drop (OT-25.17).
pub fn compute_reconnect_offset_marker(
    binding: &AttemptRevisionBinding,
    last_known_offset: u64,
    resumed_offset: u64,
    last_known_line: usize,
) -> ReconnectOffsetMarker {
    let gap_bytes = (resumed_offset as i64) - (last_known_offset as i64);
    let status = if gap_bytes > 0 {
        "gap_detected"
    } else if gap_bytes < 0 {
        "overlap_deduped"
    } else {
        "seamless"
    };
    let short_sha = &binding.revision[..binding.revision.len().min(8)];
    let detail = match status {
        "gap_detected" => format!("{gap_bytes} bytes gap"),
        "overlap_deduped" => format!("{} bytes overlap deduped", -gap_bytes),
        _ => "0 bytes gap".to_string(),
    };
    let label = format!(
        "Reconnected at offset {last_known_offset} B (line {last_known_line}) · attempt {} @ {short_sha} · {detail}",
        binding.attempt
    );
    ReconnectOffsetMarker {
        last_known_offset,
        resumed_offset,
        gap_bytes,
        last_known_line,
        revision: binding.revision.clone(),
        attempt: binding.attempt,
        status: status.into(),
        label,
    }
}

// ---------------------------------------------------------------------------
// OT-25.18: Preserve ANSI-free excerpts with timestamps and stage labels
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredLogLineInput {
    pub timestamp: Option<String>,
    pub stage_label: String,
    pub raw_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnsiFreeExcerpt {
    pub binding: AttemptRevisionBinding,
    pub text: String,
    pub line_count: usize,
    pub ansi_sequences_removed: usize,
    pub secrets_redacted: usize,
}

/// Produce a strictly ANSI-free, secret-redacted excerpt preserving `[timestamp]`
/// and `[stage]` labels plus the exact `(attempt, revision)` header (OT-25.18).
pub fn format_ansi_free_excerpt(
    binding: AttemptRevisionBinding,
    lines: &[StructuredLogLineInput],
) -> AnsiFreeExcerpt {
    let mut ansi_sequences_removed = 0usize;
    let mut secrets_redacted = 0usize;
    let mut out_lines = Vec::with_capacity(lines.len() + 1);
    out_lines.push(format!(
        "# Build {} · attempt {} · revision {}",
        binding.build_id, binding.attempt, binding.revision
    ));
    for line in lines {
        let esc_before = line.raw_text.matches('\x1b').count();
        ansi_sequences_removed += esc_before;
        let no_ansi = strip_ansi(&line.raw_text).replace('\r', "");
        let red = redact_data_text(&no_ansi);
        secrets_redacted += red.hits.iter().map(|h| h.count).sum::<usize>();
        let ts = line
            .timestamp
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("--:--:--");
        let stage = if line.stage_label.trim().is_empty() {
            "build"
        } else {
            line.stage_label.trim()
        };
        out_lines.push(format!("[{ts}] [{stage}] {}", red.value));
    }
    AnsiFreeExcerpt {
        binding,
        line_count: lines.len(),
        text: out_lines.join("\n"),
        ansi_sequences_removed,
        secrets_redacted,
    }
}

// ---------------------------------------------------------------------------
// OT-25.19: Search logs across attempts of the same build
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptLogBundle {
    pub build_id: String,
    pub attempt: u64,
    pub revision: String,
    pub lines: Vec<StructuredLogLineInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptLogHit {
    pub build_id: String,
    pub attempt: u64,
    pub revision: String,
    pub line_number: usize,
    pub stage_label: String,
    pub timestamp: Option<String>,
    pub excerpt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossAttemptLogSearchResult {
    pub build_id: String,
    pub revision: String,
    pub query: String,
    pub attempts_searched: Vec<u64>,
    pub hits: Vec<AttemptLogHit>,
}

/// Search logs across all attempts of one build/revision without leaking lines
/// from other commits' builds (OT-25.19).
pub fn search_logs_across_attempts(
    build_id: &str,
    revision: &str,
    bundles: &[AttemptLogBundle],
    query: &str,
    match_case: bool,
) -> CrossAttemptLogSearchResult {
    let needle = if match_case {
        query.to_string()
    } else {
        query.to_ascii_lowercase()
    };
    let mut attempts_searched = Vec::new();
    let mut hits = Vec::new();
    if needle.is_empty() {
        return CrossAttemptLogSearchResult {
            build_id: build_id.into(),
            revision: revision.into(),
            query: query.into(),
            attempts_searched,
            hits,
        };
    }

    let mut matching_bundles: Vec<&AttemptLogBundle> = bundles
        .iter()
        .filter(|b| b.build_id == build_id && b.revision == revision)
        .collect();
    matching_bundles.sort_by_key(|b| b.attempt);

    for b in matching_bundles {
        attempts_searched.push(b.attempt);
        for (idx, line) in b.lines.iter().enumerate() {
            let clean = strip_ansi(&line.raw_text);
            let hay: String = if match_case {
                clean.to_string()
            } else {
                clean.to_ascii_lowercase()
            };
            if hay.contains(&needle) {
                hits.push(AttemptLogHit {
                    build_id: b.build_id.clone(),
                    attempt: b.attempt,
                    revision: b.revision.clone(),
                    line_number: idx + 1,
                    stage_label: line.stage_label.clone(),
                    timestamp: line.timestamp.clone(),
                    excerpt: redact_data_text(&clean).value,
                });
            }
        }
    }

    CrossAttemptLogSearchResult {
        build_id: build_id.into(),
        revision: revision.into(),
        query: query.into(),
        attempts_searched,
        hits,
    }
}

// ---------------------------------------------------------------------------
// OT-25.21: Show test count changes alongside duration changes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestDurationSnapshot {
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
    pub duration_ms: i64,
    pub revision: String,
    pub attempt: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestCountDurationDelta {
    pub binding: AttemptRevisionBinding,
    pub baseline_revision: String,
    pub total_tests_current: u64,
    pub total_tests_baseline: u64,
    pub test_count_delta: i64,
    pub duration_delta_ms: i64,
    pub duration_delta_pct: Option<f64>,
    /// True when duration dropped noticeably while total executed tests also dropped.
    pub suspicious_coverage_drop: bool,
    pub summary: String,
}

/// Compare test counts alongside duration changes between the selected attempt
/// and a matched baseline snapshot (OT-25.21).
pub fn compare_test_counts_and_duration(
    binding: AttemptRevisionBinding,
    current: &TestDurationSnapshot,
    baseline: &TestDurationSnapshot,
) -> TestCountDurationDelta {
    let cur_total = current.passed + current.failed + current.skipped;
    let base_total = baseline.passed + baseline.failed + baseline.skipped;
    let test_count_delta = (cur_total as i64) - (base_total as i64);
    let duration_delta_ms = current.duration_ms - baseline.duration_ms;
    let duration_delta_pct = (baseline.duration_ms > 0)
        .then(|| (duration_delta_ms as f64 / baseline.duration_ms as f64) * 100.0);
    let suspicious_coverage_drop = test_count_delta < 0 && duration_delta_ms < 0;
    let summary = if suspicious_coverage_drop {
        format!(
            "Duration decreased by {} ms while {} fewer tests ran ({cur_total} vs {base_total}) — verify test discovery was not truncated.",
            -duration_delta_ms, -test_count_delta
        )
    } else {
        format!(
            "Tests {:+} ({cur_total} vs {base_total}), duration {:+} ms.",
            test_count_delta, duration_delta_ms
        )
    };
    TestCountDurationDelta {
        binding,
        baseline_revision: baseline.revision.clone(),
        total_tests_current: cur_total,
        total_tests_baseline: base_total,
        test_count_delta,
        duration_delta_ms,
        duration_delta_pct,
        suspicious_coverage_drop,
        summary,
    }
}

// ---------------------------------------------------------------------------
// OT-25.22: Distinguish canceled siblings from failing jobs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiblingCancellationBreakdown {
    pub binding: AttemptRevisionBinding,
    pub failing_job_ids: Vec<String>,
    pub canceled_sibling_ids: Vec<String>,
    #[serde(default)]
    pub unrelated_canceled_ids: Vec<String>,
    pub skipped_downstream_ids: Vec<String>,
    pub trigger_origin_job_id: Option<String>,
    pub summary: String,
}

/// Partition jobs into true failing jobs vs fail-fast canceled matrix siblings vs
/// unrelated/unattributed cancellations vs skipped downstream jobs, anchored to
/// `(binding.revision, binding.attempt)` (OT-25.22).
pub fn distinguish_canceled_siblings_from_failures(
    binding: AttemptRevisionBinding,
    nodes: &[DagNodeInput],
    jobs: &[DagJobInput],
    isolation: &FailureIsolation,
) -> SiblingCancellationBreakdown {
    let mut failing_job_ids = Vec::new();
    let mut canceled_sibling_ids = Vec::new();
    let mut unrelated_canceled_ids = Vec::new();
    let mut skipped_downstream_ids = Vec::new();

    let matrix_nodes: BTreeSet<&str> = nodes
        .iter()
        .filter(|n| n.matrix)
        .map(|n| n.key.as_str())
        .collect();
    let mut jobs_per_node: BTreeMap<&str, usize> = BTreeMap::new();
    let mut failing_nodes: BTreeSet<&str> = BTreeSet::new();
    for j in jobs {
        *jobs_per_node.entry(j.node_key.as_str()).or_default() += 1;
        if matches!(
            j.conclusion
                .as_deref()
                .map(|c| c.to_ascii_lowercase())
                .as_deref(),
            Some("failure" | "failed" | "timed_out" | "startup_failure" | "unstable")
        ) {
            failing_nodes.insert(j.node_key.as_str());
        }
    }

    for j in jobs {
        match j
            .conclusion
            .as_deref()
            .map(|c| c.to_ascii_lowercase())
            .as_deref()
        {
            Some("failure" | "failed" | "timed_out" | "startup_failure" | "unstable") => {
                failing_job_ids.push(j.id.clone());
            }
            Some("cancelled" | "canceled" | "aborted") => {
                let is_matrix_sibling = failing_nodes.contains(j.node_key.as_str())
                    && (matrix_nodes.contains(j.node_key.as_str())
                        || jobs_per_node.get(j.node_key.as_str()).copied().unwrap_or(0) > 1);
                if is_matrix_sibling {
                    canceled_sibling_ids.push(j.id.clone());
                } else {
                    unrelated_canceled_ids.push(j.id.clone());
                }
            }
            Some("skipped" | "not_built") => {
                skipped_downstream_ids.push(j.id.clone());
            }
            _ => {}
        }
    }

    let trigger_origin_job_id = isolation
        .primary_origin
        .as_ref()
        .map(|o| o.representative_job_id.clone());
    let summary = if unrelated_canceled_ids.is_empty() {
        format!(
            "{} failing job(s), {} canceled sibling(s), {} skipped downstream (attempt {} @ {}).",
            failing_job_ids.len(),
            canceled_sibling_ids.len(),
            skipped_downstream_ids.len(),
            binding.attempt,
            &binding.revision[..binding.revision.len().min(8)]
        )
    } else {
        format!(
            "{} failing job(s), {} canceled sibling(s), {} unrelated cancellation(s), {} skipped downstream (attempt {} @ {}).",
            failing_job_ids.len(),
            canceled_sibling_ids.len(),
            unrelated_canceled_ids.len(),
            skipped_downstream_ids.len(),
            binding.attempt,
            &binding.revision[..binding.revision.len().min(8)]
        )
    };

    SiblingCancellationBreakdown {
        binding,
        failing_job_ids,
        canceled_sibling_ids,
        unrelated_canceled_ids,
        skipped_downstream_ids,
        trigger_origin_job_id,
        summary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::isolate_dag_failures;

    fn binding(build_id: &str, rev: &str, attempt: u64) -> AttemptRevisionBinding {
        AttemptRevisionBinding {
            build_id: build_id.into(),
            revision: rev.into(),
            attempt,
        }
    }

    #[test]
    fn queue_wait_and_baselines_respect_attempt_and_revision_boundaries() {
        let b_fail = binding("run-101", "aaaa111122223333444455556666777788889999", 1);
        let b_retry = binding("run-102", "bbbb111122223333444455556666777788889999", 2);

        let jobs = vec![
            QueueWaitJobInput {
                job_id: "j1".into(),
                job_name: "unit".into(),
                requested_labels: vec!["ubuntu-24.04".into()],
                queued_at_ms: 1_000,
                started_at_ms: Some(11_000),
                now_ms: None,
                revision: b_fail.revision.clone(),
                attempt: 1,
            },
            QueueWaitJobInput {
                job_id: "j2".into(),
                job_name: "ios".into(),
                requested_labels: vec!["macos-14".into()],
                queued_at_ms: 1_000,
                started_at_ms: Some(61_000),
                now_ms: None,
                revision: b_retry.revision.clone(),
                attempt: 2,
            },
        ];

        let r1 = compute_queue_wait_by_label(b_fail.clone(), &jobs);
        assert_eq!(r1.total_jobs, 1);
        assert_eq!(r1.excluded_mismatched, 1);
        assert_eq!(r1.labels[0].label, "ubuntu-24.04");
        assert_eq!(r1.labels[0].median_wait_ms, 10_000);

        let r2 = compute_queue_wait_by_label(b_retry.clone(), &jobs);
        assert_eq!(r2.labels[0].label, "macos-14");
        assert_eq!(r2.labels[0].max_wait_ms, 60_000);

        let current = vec![StageTimingSample {
            stage_name: "Test".into(),
            duration_ms: 45_000,
            branch: "main".into(),
            revision: b_fail.revision.clone(),
            attempt: 1,
            succeeded: false,
        }];
        let history = vec![
            StageTimingSample {
                stage_name: "Test".into(),
                duration_ms: 20_000,
                branch: "main".into(),
                revision: "prev1".into(),
                attempt: 1,
                succeeded: true,
            },
            StageTimingSample {
                stage_name: "Test".into(),
                duration_ms: 22_000,
                branch: "main".into(),
                revision: "prev2".into(),
                attempt: 1,
                succeeded: true,
            },
        ];
        let cmp = compare_stage_timing_against_baselines(b_fail, "main", &current, &history);
        assert_eq!(cmp.regressed_count, 1);
        assert_eq!(cmp.rows[0].baseline_median_ms, Some(21_000));
        assert!(cmp.rows[0].regressed);
    }

    #[test]
    fn missing_test_reports_assertions_flakes_and_siblings_are_accurate() {
        let b = binding("run-200", "cafe111122223333444455556666777788889999", 2);
        let flags = detect_missing_test_reports(
            b.clone(),
            &[JobTestReportInput {
                job_id: "10".into(),
                job_name: "unit-tests".into(),
                succeeded: true,
                reported_tests: Some(0),
                baseline_median_tests: Some(120),
                revision: b.revision.clone(),
                attempt: 2,
            }],
        );
        assert_eq!(flags.len(), 1);
        assert!(flags[0].reason.contains("120 tests"));

        let targets = resolve_failed_assertions_to_revision(
            &b,
            Some("acme/shop"),
            "thread 'billing' panicked at crates/billing/src/tax.rs:88:12: assertion failed",
        );
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].path, "crates/billing/src/tax.rs");
        assert_eq!(targets[0].line, 88);
        assert!(targets[0]
            .blob_url
            .as_deref()
            .unwrap()
            .contains(&b.revision));

        let flakes = group_flaky_cases_by_runner_image(
            &b,
            &[
                FlakyCaseSample {
                    case_name: "e2e::checkout".into(),
                    runner_image: "macos-14".into(),
                    passed: false,
                    revision: b.revision.clone(),
                    attempt: 2,
                },
                FlakyCaseSample {
                    case_name: "e2e::checkout".into(),
                    runner_image: "macos-14".into(),
                    passed: true,
                    revision: "older".into(),
                    attempt: 1,
                },
            ],
        );
        assert_eq!(flakes.len(), 1);
        assert_eq!(flakes[0].runner_image, "macos-14");
        assert!(flakes[0].matched_selected_attempt);

        let nodes = vec![DagNodeInput {
            key: "test".into(),
            name: "test".into(),
            needs: vec![],
            matrix: true,
        }];
        let jobs = vec![
            DagJobInput {
                id: "1".into(),
                node_key: "test".into(),
                name: "test (ubuntu)".into(),
                status: "completed".into(),
                conclusion: Some("failure".into()),
                failed_step: Some("cargo test".into()),
                error_excerpt: None,
                started_at_ms: Some(1),
                completed_at_ms: Some(10),
                matrix_axes: vec!["ubuntu".into()],
            },
            DagJobInput {
                id: "2".into(),
                node_key: "test".into(),
                name: "test (macos)".into(),
                status: "completed".into(),
                conclusion: Some("cancelled".into()),
                failed_step: None,
                error_excerpt: None,
                started_at_ms: Some(1),
                completed_at_ms: Some(11),
                matrix_axes: vec!["macos".into()],
            },
        ];
        let iso = isolate_dag_failures(&nodes, &jobs);
        let brk = distinguish_canceled_siblings_from_failures(b, &nodes, &jobs, &iso);
        assert_eq!(brk.failing_job_ids, vec!["1"]);
        assert_eq!(brk.canceled_sibling_ids, vec!["2"]);
    }

    #[test]
    fn reconnect_marker_ansi_excerpt_cross_attempt_search_and_test_delta() {
        let b1 = binding("build-55", "1111aaaa2222bbbb3333cccc4444dddd5555eeee", 1);
        let marker = compute_reconnect_offset_marker(&b1, 4096, 4608, 120);
        assert_eq!(marker.status, "gap_detected");
        assert_eq!(marker.gap_bytes, 512);
        assert!(marker.label.contains("4096"));

        let excerpt = format_ansi_free_excerpt(
            b1.clone(),
            &[StructuredLogLineInput {
                timestamp: Some("2026-04-01T10:01:02Z".into()),
                stage_label: "Test".into(),
                raw_text: "\x1b[31mFAIL\x1b[0m token=ghp_1234567890abcdef1234567890abcdef1234"
                    .into(),
            }],
        );
        assert!(!excerpt.text.contains('\x1b'));
        assert!(excerpt.text.contains("[2026-04-01T10:01:02Z] [Test] FAIL"));
        assert!(!excerpt.text.contains("ghp_1234567890"));
        assert_eq!(excerpt.ansi_sequences_removed, 2);

        let search = search_logs_across_attempts(
            "build-55",
            &b1.revision,
            &[
                AttemptLogBundle {
                    build_id: "build-55".into(),
                    attempt: 1,
                    revision: b1.revision.clone(),
                    lines: vec![StructuredLogLineInput {
                        timestamp: Some("10:00:01".into()),
                        stage_label: "Unit".into(),
                        raw_text: "timeout connecting to redis".into(),
                    }],
                },
                AttemptLogBundle {
                    build_id: "build-55".into(),
                    attempt: 2,
                    revision: b1.revision.clone(),
                    lines: vec![StructuredLogLineInput {
                        timestamp: Some("10:05:01".into()),
                        stage_label: "Unit".into(),
                        raw_text: "redis ok, timeout cleared".into(),
                    }],
                },
            ],
            "timeout",
            false,
        );
        assert_eq!(search.attempts_searched, vec![1, 2]);
        assert_eq!(search.hits.len(), 2);
        assert_eq!(search.hits[0].attempt, 1);
        assert_eq!(search.hits[1].attempt, 2);

        let delta = compare_test_counts_and_duration(
            b1.clone(),
            &TestDurationSnapshot {
                passed: 40,
                failed: 0,
                skipped: 0,
                duration_ms: 15_000,
                revision: b1.revision.clone(),
                attempt: 1,
            },
            &TestDurationSnapshot {
                passed: 120,
                failed: 0,
                skipped: 0,
                duration_ms: 45_000,
                revision: "baseline-sha".into(),
                attempt: 1,
            },
        );
        assert!(delta.suspicious_coverage_drop);
        assert_eq!(delta.test_count_delta, -80);
    }
}
