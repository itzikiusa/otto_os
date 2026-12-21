//! Focused Debugger & DAP session diagnostics (Pass 5):
//! - OT-17.08: Explain skipped breakpoints using adapter responses
//! - OT-17.09: Group exceptions by their first project-owned frame
//! - OT-17.10: Retain selected watch expressions across debug restarts
//! - OT-17.11: Compare variable values between consecutive stops
//! - OT-17.12: Highlight the thread that owns a blocked lock when reported
//! - OT-17.13: Link a log line to the matching debugger stop
//! - OT-17.14: Limit expensive watch evaluation during automatic stepping
//! - OT-17.15: Annotate DB Watch snapshots with transaction visibility
//! - OT-17.16: Show when a watch value came from a previous pause
//! - OT-17.26: Preserve Unity breakpoint intent across a domain reload and show any failed bindings

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::types::{IdeBreakpoint, IdeDebugOutputEntry, IdeStackFrame, IdeThreadInfo, IdeVariable};

// ---------------------------------------------------------------------------
// OT-17.08: Explain skipped breakpoints using adapter responses
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkippedBreakpointCategory {
    Bound,
    UnloadedModule,
    NoExecutableCodeOnLine,
    SourceMismatch,
    OptimizedOut,
    InvalidCondition,
    AdapterUnsupported,
    MovedToNearestLine,
    UnknownAdapterRejection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterBreakpointResponse {
    pub path: String,
    pub requested_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_line: Option<u32>,
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter_message: Option<String>,
    pub adapter_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedBreakpointExplanation {
    pub path: String,
    pub requested_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_line: Option<u32>,
    pub category: SkippedBreakpointCategory,
    pub headline: String,
    pub explanation: String,
    pub next_step: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_adapter_message: Option<String>,
}

/// Classify DAP adapter `setBreakpoints` responses into actionable explanations.
pub fn explain_skipped_breakpoints(
    responses: &[AdapterBreakpointResponse],
) -> Vec<SkippedBreakpointExplanation> {
    responses
        .iter()
        .map(|resp| {
            let msg = resp.adapter_message.as_deref().unwrap_or("").trim();
            let reason = resp.adapter_reason.as_deref().unwrap_or("").trim();
            let lower = format!("{reason} {msg}").to_ascii_lowercase();

            if resp.verified {
                if let Some(actual) = resp.bound_line {
                    if actual != resp.requested_line {
                        return SkippedBreakpointExplanation {
                            path: resp.path.clone(),
                            requested_line: resp.requested_line,
                            bound_line: Some(actual),
                            category: SkippedBreakpointCategory::MovedToNearestLine,
                            headline: format!(
                                "Breakpoint shifted from line {} to line {}",
                                resp.requested_line, actual
                            ),
                            explanation: format!(
                                "{} found no executable statement on line {} and bound the nearest executable line ({}).",
                                resp.adapter_name, resp.requested_line, actual
                            ),
                            next_step: "Verify execution stops on the shifted line or place the breakpoint inside a statement."
                                .into(),
                            raw_adapter_message: resp.adapter_message.clone(),
                        };
                    }
                }
                return SkippedBreakpointExplanation {
                    path: resp.path.clone(),
                    requested_line: resp.requested_line,
                    bound_line: resp.bound_line.or(Some(resp.requested_line)),
                    category: SkippedBreakpointCategory::Bound,
                    headline: format!("Breakpoint active at line {}", resp.requested_line),
                    explanation: format!("{} verified this breakpoint.", resp.adapter_name),
                    next_step: String::new(),
                    raw_adapter_message: resp.adapter_message.clone(),
                };
            }

            let detail_suffix = if msg.is_empty() {
                String::new()
            } else {
                format!(" Adapter detail: {msg}")
            };

            let (category, headline, explanation, next_step) = if lower.contains("condition")
                || lower.contains("syntax error")
            {
                (
                    SkippedBreakpointCategory::InvalidCondition,
                    "Breakpoint condition could not be evaluated".into(),
                    format!(
                        "{} rejected the breakpoint condition: {}",
                        resp.adapter_name,
                        if msg.is_empty() { "invalid expression" } else { msg }
                    ),
                    "Edit the breakpoint condition expression so it is valid in the paused scope."
                        .into(),
                )
            } else if lower.contains("optimiz") || lower.contains("inlined") {
                (
                    SkippedBreakpointCategory::OptimizedOut,
                    "Line was optimized out or inlined".into(),
                    format!(
                        "{} skipped line {} because the compiler optimized or inlined this code.{detail_suffix}",
                        resp.adapter_name, resp.requested_line
                    ),
                    "Rebuild with debug info and optimizations disabled (e.g. -O0 / -gcflags=all=-N -l)."
                        .into(),
                )
            } else if lower.contains("mismatch")
                || lower.contains("source map")
                || lower.contains("not found in")
            {
                (
                    SkippedBreakpointCategory::SourceMismatch,
                    "Source file does not match running binary".into(),
                    format!(
                        "{} could not map '{}' line {} into the running binary's debug info.{detail_suffix}",
                        resp.adapter_name, resp.path, resp.requested_line
                    ),
                    "Rebuild the target or inspect the matching git revision.".into(),
                )
            } else if lower.contains("no statement")
                || lower.contains("no executable")
                || lower.contains("empty line")
                || lower.contains("comment")
            {
                (
                    SkippedBreakpointCategory::NoExecutableCodeOnLine,
                    "No executable code on this line".into(),
                    format!(
                        "{} could not bind line {} because it contains no executable instructions.{detail_suffix}",
                        resp.adapter_name, resp.requested_line
                    ),
                    "Move the breakpoint to an executable statement.".into(),
                )
            } else if lower.contains("unsupported") || lower.contains("not supported") {
                (
                    SkippedBreakpointCategory::AdapterUnsupported,
                    "Breakpoint feature not supported by adapter".into(),
                    format!(
                        "{} reported this breakpoint feature is unsupported: {}",
                        resp.adapter_name, msg
                    ),
                    "Remove unsupported hit-count/logpoint modifiers or use a fuller adapter."
                        .into(),
                )
            } else if lower.contains("pending")
                || lower.contains("not loaded")
                || lower.contains("unloaded")
                || lower.contains("no symbols")
                || lower.contains("module not found")
            {
                (
                    SkippedBreakpointCategory::UnloadedModule,
                    "Module or script not loaded yet".into(),
                    format!(
                        "{} reported the target module/symbols for '{}' are not loaded yet.{detail_suffix}",
                        resp.adapter_name, resp.path
                    ),
                    "Trigger the code path that loads this module or ensure debug symbols are generated."
                        .into(),
                )
            } else {
                (
                    SkippedBreakpointCategory::UnknownAdapterRejection,
                    "Adapter did not bind this breakpoint".into(),
                    format!(
                        "{} left line {} unbound{}",
                        resp.adapter_name,
                        resp.requested_line,
                        if msg.is_empty() {
                            ".".to_string()
                        } else {
                            format!(": {msg}")
                        }
                    ),
                    "Check build symbols and adapter console output.".into(),
                )
            };

            SkippedBreakpointExplanation {
                path: resp.path.clone(),
                requested_line: resp.requested_line,
                bound_line: resp.bound_line,
                category,
                headline,
                explanation,
                next_step,
                raw_adapter_message: resp.adapter_message.clone(),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-17.09: Group exceptions by their first project-owned frame
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedExceptionEvent {
    pub id: String,
    pub config_id: String,
    pub exception_type: String,
    pub message: String,
    pub thread_id: i64,
    pub timestamp_ms: u64,
    pub frames: Vec<IdeStackFrame>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExceptionFrameGroup {
    pub group_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_project_frame: Option<IdeStackFrame>,
    pub count: usize,
    pub exception_types: Vec<String>,
    pub latest_message: String,
    pub latest_timestamp_ms: u64,
    pub event_ids: Vec<String>,
    pub config_id: String,
}

/// Group captured exception events by their first project-owned stack frame,
/// skipping runtime/stdlib/third-party dependency frames (`node_modules`, `vendor`,
/// `.cargo/registry`, `/usr/`, `site-packages`, `<frozen`).
pub fn group_exceptions_by_project_frame(
    events: &[CapturedExceptionEvent],
    project_roots: &[String],
) -> Vec<ExceptionFrameGroup> {
    let mut groups: BTreeMap<String, ExceptionFrameGroup> = BTreeMap::new();

    for ev in events {
        let project_frame = ev
            .frames
            .iter()
            .find(|f| is_project_owned_frame(f, project_roots))
            .cloned();

        let group_key = match &project_frame {
            Some(f) => format!(
                "{}:{}:{}",
                f.path.as_deref().unwrap_or("<unknown>"),
                f.line,
                f.name
            ),
            None => format!("external::{}", ev.exception_type),
        };

        let entry = groups
            .entry(group_key.clone())
            .or_insert_with(|| ExceptionFrameGroup {
                group_key,
                first_project_frame: project_frame.clone(),
                count: 0,
                exception_types: Vec::new(),
                latest_message: ev.message.clone(),
                latest_timestamp_ms: ev.timestamp_ms,
                event_ids: Vec::new(),
                config_id: ev.config_id.clone(),
            });

        entry.count += 1;
        if !entry.exception_types.contains(&ev.exception_type) {
            entry.exception_types.push(ev.exception_type.clone());
        }
        if ev.timestamp_ms >= entry.latest_timestamp_ms {
            entry.latest_timestamp_ms = ev.timestamp_ms;
            entry.latest_message = ev.message.clone();
        }
        entry.event_ids.push(ev.id.clone());
    }

    let mut result: Vec<ExceptionFrameGroup> = groups.into_values().collect();
    result.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| b.latest_timestamp_ms.cmp(&a.latest_timestamp_ms))
    });
    result
}

fn lexically_resolve_path(root: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let is_abs = root.starts_with('/') || rel.starts_with('/');
    let combined = if rel.starts_with('/') {
        rel.to_string()
    } else {
        format!("{}/{}", root.trim_end_matches('/'), rel)
    };
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if is_abs {
        format!("/{}", parts.join("/"))
    } else {
        parts.join("/")
    }
}

fn is_project_owned_frame(frame: &IdeStackFrame, project_roots: &[String]) -> bool {
    let Some(raw_path) = frame
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let norm = raw_path.replace('\\', "/");
    let third_party_markers = [
        "/node_modules/",
        "/site-packages/",
        "/dist-packages/",
        "/.cargo/registry/",
        "/.rustup/",
        "/vendor/",
        "/usr/lib/",
        "/usr/local/go/src/",
        "<frozen ",
        "node:internal/",
    ];
    if third_party_markers.iter().any(|m| norm.contains(m)) {
        return false;
    }
    if project_roots.is_empty() {
        return !norm.starts_with('<') && !norm.starts_with("../") && norm != "..";
    }
    project_roots.iter().any(|root| {
        let r = root.replace('\\', "/");
        let r_norm = lexically_resolve_path("/", r.trim_end_matches('/'));
        let resolved = if norm.starts_with('/') {
            lexically_resolve_path("/", &norm)
        } else {
            lexically_resolve_path(&r_norm, &norm)
        };
        if third_party_markers.iter().any(|m| resolved.contains(m)) {
            return false;
        }
        resolved == r_norm || resolved.starts_with(&format!("{r_norm}/"))
    })
}

// ---------------------------------------------------------------------------
// OT-17.10: Retain selected watch expressions across debug restarts
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchExpressionItem {
    pub id: String,
    pub expression: String,
    pub selected_to_retain: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluated_at_stop_seq: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluated_at_frame_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_eval_ms: Option<u64>,
}

/// Filter and carry forward user-selected watch expressions across a debug restart,
/// clearing transient per-session stop bindings while keeping expressions intact.
pub fn retain_selected_watches_for_restart(
    prior_watches: &[WatchExpressionItem],
    keep_last_value_preview: bool,
) -> Vec<WatchExpressionItem> {
    let mut seen = BTreeSet::new();
    let mut retained = Vec::new();
    for w in prior_watches {
        let expr = w.expression.trim();
        if !w.selected_to_retain || expr.is_empty() || !seen.insert(expr.to_string()) {
            continue;
        }
        retained.push(WatchExpressionItem {
            id: w.id.clone(),
            expression: expr.to_string(),
            selected_to_retain: true,
            last_value: if keep_last_value_preview {
                w.last_value.clone()
            } else {
                None
            },
            last_type: if keep_last_value_preview {
                w.last_type.clone()
            } else {
                None
            },
            evaluated_at_stop_seq: None,
            evaluated_at_frame_id: None,
            last_eval_ms: w.last_eval_ms,
        });
    }
    retained
}

// ---------------------------------------------------------------------------
// OT-17.11: Compare variable values between consecutive stops
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedVariableEntry {
    pub path: String,
    pub name: String,
    pub previous_value: String,
    pub current_value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopVariableComparison {
    pub previous_stop_seq: u32,
    pub current_stop_seq: u32,
    pub changed: Vec<ChangedVariableEntry>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub unchanged_count: usize,
}

/// Compare two consecutive debugger stops' variable maps (`path -> IdeVariable`).
pub fn compare_stop_variables(
    previous_stop_seq: u32,
    previous_vars: &BTreeMap<String, IdeVariable>,
    current_stop_seq: u32,
    current_vars: &BTreeMap<String, IdeVariable>,
) -> StopVariableComparison {
    let mut changed = Vec::new();
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut unchanged_count = 0usize;

    for (path, curr) in current_vars {
        match previous_vars.get(path) {
            None => added.push(path.clone()),
            Some(prev) => {
                if prev.value != curr.value || prev.var_type != curr.var_type {
                    changed.push(ChangedVariableEntry {
                        path: path.clone(),
                        name: curr.name.clone(),
                        previous_value: prev.value.clone(),
                        current_value: curr.value.clone(),
                        previous_type: prev.var_type.clone(),
                        current_type: curr.var_type.clone(),
                    });
                } else {
                    unchanged_count += 1;
                }
            }
        }
    }
    for path in previous_vars.keys() {
        if !current_vars.contains_key(path) {
            removed.push(path.clone());
        }
    }

    StopVariableComparison {
        previous_stop_seq,
        current_stop_seq,
        changed,
        added,
        removed,
        unchanged_count,
    }
}

// ---------------------------------------------------------------------------
// OT-17.12: Highlight the thread that owns a blocked lock when reported
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadLockReport {
    pub thread: IdeThreadInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on_lock_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_owner_thread_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held_lock_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedLockHighlight {
    pub lock_id: String,
    pub lock_label: String,
    pub owner_thread_id: i64,
    pub owner_thread_name: String,
    pub blocked_thread_ids: Vec<i64>,
    pub blocked_thread_names: Vec<String>,
    pub part_of_deadlock_cycle: bool,
    pub summary: String,
}

/// Identify threads waiting on locks and highlight the owning thread (plus deadlock cycles).
pub fn highlight_blocked_lock_owners(reports: &[ThreadLockReport]) -> Vec<BlockedLockHighlight> {
    let mut name_by_id: BTreeMap<i64, String> = BTreeMap::new();
    let mut lock_owner: BTreeMap<String, i64> = BTreeMap::new();
    let mut waiting_edge: BTreeMap<i64, i64> = BTreeMap::new();

    for r in reports {
        name_by_id.insert(r.thread.id, r.thread.name.clone());
        for held in &r.held_lock_ids {
            lock_owner.insert(held.clone(), r.thread.id);
        }
    }

    struct GroupedLock {
        lock_label: String,
        owner_id: i64,
        blocked: Vec<(i64, String)>,
    }
    let mut grouped: BTreeMap<String, GroupedLock> = BTreeMap::new();

    for r in reports {
        let Some(lock_id) = r.waiting_on_lock_id.as_deref() else {
            continue;
        };
        let owner_id = r
            .reported_owner_thread_id
            .or_else(|| lock_owner.get(lock_id).copied());
        let Some(owner_id) = owner_id else {
            continue;
        };
        waiting_edge.insert(r.thread.id, owner_id);
        let entry = grouped
            .entry(lock_id.to_string())
            .or_insert_with(|| GroupedLock {
                lock_label: r.lock_label.clone().unwrap_or_else(|| lock_id.to_string()),
                owner_id,
                blocked: Vec::new(),
            });
        entry.blocked.push((r.thread.id, r.thread.name.clone()));
    }

    let is_in_cycle = |start: i64| -> bool {
        let mut cur = start;
        let mut seen = BTreeSet::new();
        while let Some(&next) = waiting_edge.get(&cur) {
            if next == start {
                return true;
            }
            if !seen.insert(next) {
                return false;
            }
            cur = next;
        }
        false
    };

    grouped
        .into_iter()
        .map(|(lock_id, g)| {
            let owner_name = name_by_id
                .get(&g.owner_id)
                .cloned()
                .unwrap_or_else(|| format!("Thread #{}", g.owner_id));
            let blocked_ids: Vec<i64> = g.blocked.iter().map(|(id, _)| *id).collect();
            let blocked_names: Vec<String> = g.blocked.iter().map(|(_, n)| n.clone()).collect();
            let deadlock = is_in_cycle(g.owner_id) || blocked_ids.iter().any(|&id| is_in_cycle(id));
            let summary = if deadlock {
                format!(
                    "Deadlock detected: lock '{}' owned by #{} ({}) blocks {} thread(s).",
                    g.lock_label,
                    g.owner_id,
                    owner_name,
                    blocked_ids.len()
                )
            } else {
                format!(
                    "Lock '{}' is owned by #{} ({}), blocking {} thread(s).",
                    g.lock_label,
                    g.owner_id,
                    owner_name,
                    blocked_ids.len()
                )
            };
            BlockedLockHighlight {
                lock_id,
                lock_label: g.lock_label,
                owner_thread_id: g.owner_id,
                owner_thread_name: owner_name,
                blocked_thread_ids: blocked_ids,
                blocked_thread_names: blocked_names,
                part_of_deadlock_cycle: deadlock,
                summary,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-17.13: Link a log line to the matching debugger stop
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebuggerStopMarker {
    pub stop_seq: u32,
    pub output_seq_at_stop: u64,
    pub config_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogStopLink {
    pub output_seq: u64,
    pub stop_seq: u32,
    pub config_id: String,
    pub match_basis: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

fn parse_file_line_tokens(text: &str) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    for raw_tok in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | ',' | ';'
            )
    }) {
        let tok = raw_tok.trim();
        let Some((file_part, rest)) = tok.rsplit_once(':') else {
            continue;
        };
        if file_part.is_empty() || rest.is_empty() {
            continue;
        }
        let line_digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if line_digits.is_empty() {
            continue;
        }
        // Reject when non-digit trailing chars are alphanumeric (not a clean `:line` token).
        if rest
            .chars()
            .nth(line_digits.len())
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        {
            continue;
        }
        if let Ok(line) = line_digits.parse::<u32>() {
            out.push((file_part.replace('\\', "/"), line));
        }
    }
    out
}

/// Correlate a console/stdout log line to its matching debugger stop using output sequence
/// proximity and exact file:line reference inside the log text.
pub fn link_log_line_to_stop(
    entry: &IdeDebugOutputEntry,
    stops: &[DebuggerStopMarker],
) -> Option<LogStopLink> {
    if stops.is_empty() {
        return None;
    }

    // 1. Prefer exact complete file:line token match, breaking ties by closest output sequence.
    let parsed_locs = parse_file_line_tokens(&entry.text);
    if !parsed_locs.is_empty() {
        let mut loc_matches: Vec<&DebuggerStopMarker> = stops
            .iter()
            .filter(|stop| {
                let (Some(f), Some(l)) = (stop.file.as_deref(), stop.line) else {
                    return false;
                };
                let norm_f = f.replace('\\', "/");
                let base = norm_f.rsplit('/').next().unwrap_or(&norm_f);
                parsed_locs.iter().any(|(tok_file, tok_line)| {
                    *tok_line == l
                        && (tok_file == &norm_f
                            || tok_file == base
                            || norm_f.ends_with(&format!("/{tok_file}")))
                })
            })
            .collect();
        if !loc_matches.is_empty() {
            loc_matches.sort_by_key(|s| {
                let delta = s.output_seq_at_stop.abs_diff(entry.seq);
                let after_rank = if s.output_seq_at_stop >= entry.seq {
                    0
                } else {
                    1
                };
                (delta, after_rank, s.stop_seq)
            });
            let stop = loc_matches[0];
            return Some(LogStopLink {
                output_seq: entry.seq,
                stop_seq: stop.stop_seq,
                config_id: stop.config_id.clone(),
                match_basis: "file_line_and_sequence".into(),
                file: stop.file.clone(),
                line: stop.line,
            });
        }
    }

    // 2. Otherwise bind to the earliest stop whose `output_seq_at_stop >= entry.seq`,
    //    or fall back to the most recent stop before the log line.
    let mut sorted: Vec<&DebuggerStopMarker> = stops.iter().collect();
    sorted.sort_by_key(|s| s.output_seq_at_stop);

    if let Some(next_stop) = sorted.iter().find(|s| s.output_seq_at_stop >= entry.seq) {
        return Some(LogStopLink {
            output_seq: entry.seq,
            stop_seq: next_stop.stop_seq,
            config_id: next_stop.config_id.clone(),
            match_basis: "preceding_stop_window".into(),
            file: next_stop.file.clone(),
            line: next_stop.line,
        });
    }

    sorted.last().map(|last| LogStopLink {
        output_seq: entry.seq,
        stop_seq: last.stop_seq,
        config_id: last.config_id.clone(),
        match_basis: "latest_stop_before_output".into(),
        file: last.file.clone(),
        line: last.line,
    })
}

// ---------------------------------------------------------------------------
// OT-17.14: Limit expensive watch evaluation during automatic stepping
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoStepWatchBudget {
    pub auto_stepping: bool,
    pub slow_threshold_ms: u64,
    pub max_auto_eval_watches: usize,
    pub skip_function_calls: bool,
}

impl Default for AutoStepWatchBudget {
    fn default() -> Self {
        Self {
            auto_stepping: false,
            slow_threshold_ms: 80,
            max_auto_eval_watches: 8,
            skip_function_calls: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchEvalAction {
    EvaluateNow,
    DeferDuringAutoStep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchEvalPlanItem {
    pub watch_id: String,
    pub expression: String,
    pub action: WatchEvalAction,
    pub reason: String,
}

/// Decide which watches should evaluate immediately vs defer during automatic stepping.
pub fn plan_watch_evaluation_for_step(
    watches: &[WatchExpressionItem],
    budget: &AutoStepWatchBudget,
) -> Vec<WatchEvalPlanItem> {
    let mut evaluated_count = 0usize;
    watches
        .iter()
        .map(|w| {
            if !budget.auto_stepping {
                return WatchEvalPlanItem {
                    watch_id: w.id.clone(),
                    expression: w.expression.clone(),
                    action: WatchEvalAction::EvaluateNow,
                    reason: "Manual pause: evaluating all watches.".into(),
                };
            }
            if let Some(prev_ms) = w.last_eval_ms {
                if prev_ms > budget.slow_threshold_ms {
                    return WatchEvalPlanItem {
                        watch_id: w.id.clone(),
                        expression: w.expression.clone(),
                        action: WatchEvalAction::DeferDuringAutoStep,
                        reason: format!(
                            "Deferred during auto-stepping: previous evaluation took {prev_ms}ms (limit {}ms).",
                            budget.slow_threshold_ms
                        ),
                    };
                }
            }
            if budget.skip_function_calls && looks_like_expensive_expression(&w.expression) {
                return WatchEvalPlanItem {
                    watch_id: w.id.clone(),
                    expression: w.expression.clone(),
                    action: WatchEvalAction::DeferDuringAutoStep,
                    reason: "Deferred during auto-stepping: expression invokes a function or query."
                        .into(),
                };
            }
            if evaluated_count >= budget.max_auto_eval_watches {
                return WatchEvalPlanItem {
                    watch_id: w.id.clone(),
                    expression: w.expression.clone(),
                    action: WatchEvalAction::DeferDuringAutoStep,
                    reason: format!(
                        "Deferred during auto-stepping: per-step watch cap ({}) reached.",
                        budget.max_auto_eval_watches
                    ),
                };
            }
            evaluated_count += 1;
            WatchEvalPlanItem {
                watch_id: w.id.clone(),
                expression: w.expression.clone(),
                action: WatchEvalAction::EvaluateNow,
                reason: "Cheap watch expression evaluated within auto-step budget.".into(),
            }
        })
        .collect()
}

fn looks_like_expensive_expression(expr: &str) -> bool {
    let trimmed = expr.trim();
    trimmed.contains('(')
        || trimmed.contains("await ")
        || trimmed.to_ascii_uppercase().contains("SELECT ")
        || trimmed.contains(".collect")
        || trimmed.contains(".toList")
}

// ---------------------------------------------------------------------------
// OT-17.15: Annotate DB Watch snapshots with transaction visibility
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DbIsolationLevel {
    ReadUncommitted,
    ReadCommitted,
    RepeatableRead,
    Serializable,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbWatchTxContext {
    pub connection_id: String,
    pub same_session_as_debuggee: bool,
    pub debuggee_has_open_tx: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx_id: Option<String>,
    pub isolation_level: DbIsolationLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbWatchVisibilityAnnotation {
    pub badge_label: String,
    pub sees_uncommitted_debuggee_writes: bool,
    pub warning: Option<String>,
    pub detail: String,
}

/// Annotate a DB Watch snapshot with clear transaction visibility semantics so developers
/// never confuse committed vs uncommitted rows while paused inside a DB transaction.
pub fn annotate_db_watch_visibility(ctx: &DbWatchTxContext) -> DbWatchVisibilityAnnotation {
    if !ctx.debuggee_has_open_tx {
        return DbWatchVisibilityAnnotation {
            badge_label: format!("Committed ({:?})", ctx.isolation_level),
            sees_uncommitted_debuggee_writes: false,
            warning: None,
            detail:
                "No open debuggee transaction detected; snapshot reflects committed database state."
                    .into(),
        };
    }

    if ctx.same_session_as_debuggee {
        let tx_label = ctx
            .tx_id
            .as_deref()
            .map(|id| format!("tx {id}"))
            .unwrap_or_else(|| "active tx".into());
        return DbWatchVisibilityAnnotation {
            badge_label: format!("In {tx_label} (uncommitted visible)"),
            sees_uncommitted_debuggee_writes: true,
            warning: None,
            detail: format!(
                "Snapshot executed inside the debuggee's {tx_label} ({:?}); uncommitted writes are visible.",
                ctx.isolation_level
            ),
        };
    }

    let sees_dirty = ctx.isolation_level == DbIsolationLevel::ReadUncommitted;
    let tx_label = ctx
        .tx_id
        .as_deref()
        .map(|id| format!("tx {id}"))
        .unwrap_or_else(|| "an open transaction".into());
    DbWatchVisibilityAnnotation {
        badge_label: if sees_dirty {
            "Observer conn · READ UNCOMMITTED".into()
        } else {
            "Observer conn · committed only".into()
        },
        sees_uncommitted_debuggee_writes: sees_dirty,
        warning: if sees_dirty {
            Some("Using READ UNCOMMITTED on an observer connection; rows may roll back.".into())
        } else {
            Some(format!(
                "Debuggee is paused inside {tx_label}, but DB Watch ran on a separate observer connection ({:?}); uncommitted writes are hidden.",
                ctx.isolation_level
            ))
        },
        detail: format!(
            "Connection '{}' isolation={:?}, debuggee_tx={}.",
            ctx.connection_id, ctx.isolation_level, tx_label
        ),
    }
}

// ---------------------------------------------------------------------------
// OT-17.16: Show when a watch value came from a previous pause
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchPauseFreshness {
    pub watch_id: String,
    pub expression: String,
    pub is_from_previous_pause: bool,
    pub pauses_ago: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_stop_seq: Option<u32>,
    pub current_stop_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge_label: Option<String>,
    pub tooltip: String,
}

/// Annotate whether each watch value was evaluated at the current pause or carried
/// over from an earlier pause (e.g. deferred during auto-stepping or out of scope).
pub fn evaluate_watch_pause_freshness(
    watches: &[WatchExpressionItem],
    current_stop_seq: u32,
    current_frame_id: Option<i64>,
) -> Vec<WatchPauseFreshness> {
    watches
        .iter()
        .map(|w| match w.evaluated_at_stop_seq {
            Some(eval_seq) if eval_seq < current_stop_seq && w.last_value.is_some() => {
                let ago = current_stop_seq.saturating_sub(eval_seq);
                let label = if ago == 1 {
                    format!("From pause #{eval_seq} (1 stop ago)")
                } else {
                    format!("From pause #{eval_seq} ({ago} stops ago)")
                };
                WatchPauseFreshness {
                    watch_id: w.id.clone(),
                    expression: w.expression.clone(),
                    is_from_previous_pause: true,
                    pauses_ago: ago,
                    origin_stop_seq: Some(eval_seq),
                    current_stop_seq,
                    badge_label: Some(label.clone()),
                    tooltip: format!(
                        "Value was last evaluated at pause #{eval_seq}; refresh to evaluate at pause #{current_stop_seq}."
                    ),
                }
            }
            Some(eval_seq)
                if eval_seq == current_stop_seq
                    && current_frame_id.is_some()
                    && w.evaluated_at_frame_id.is_some()
                    && w.evaluated_at_frame_id != current_frame_id =>
            {
                WatchPauseFreshness {
                    watch_id: w.id.clone(),
                    expression: w.expression.clone(),
                    is_from_previous_pause: true,
                    pauses_ago: 0,
                    origin_stop_seq: Some(eval_seq),
                    current_stop_seq,
                    badge_label: Some("From different frame".into()),
                    tooltip: "Value was evaluated in a different stack frame during this pause."
                        .into(),
                }
            }
            Some(eval_seq) => WatchPauseFreshness {
                watch_id: w.id.clone(),
                expression: w.expression.clone(),
                is_from_previous_pause: false,
                pauses_ago: 0,
                origin_stop_seq: Some(eval_seq),
                current_stop_seq,
                badge_label: None,
                tooltip: format!("Current for pause #{current_stop_seq}."),
            },
            None => WatchPauseFreshness {
                watch_id: w.id.clone(),
                expression: w.expression.clone(),
                is_from_previous_pause: false,
                pauses_ago: 0,
                origin_stop_seq: None,
                current_stop_seq,
                badge_label: None,
                tooltip: "Not evaluated yet.".into(),
            },
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-17.26: Preserve Unity breakpoint intent across a domain reload
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnityFailedBreakpointBinding {
    pub path: String,
    pub requested_line: u32,
    pub condition: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnityDomainReloadReport {
    pub reload_seq: u32,
    pub config_id: String,
    pub intended_breakpoints: Vec<IdeBreakpoint>,
    pub rebound_count: usize,
    pub failed_bindings: Vec<UnityFailedBreakpointBinding>,
    pub intent_preserved: bool,
    pub summary: String,
}

/// Tracks user breakpoint intent across Unity Editor C# domain reloads and reports
/// any breakpoints that failed to rebind after `monodbg` reloads assemblies.
#[derive(Debug, Clone, Default)]
pub struct UnityDomainReloadTracker {
    reload_seq: u32,
    intended: Vec<IdeBreakpoint>,
}

impl UnityDomainReloadTracker {
    /// Snapshot user breakpoint intent right before a Unity domain reload begins.
    pub fn begin_domain_reload(&mut self, current_breakpoints: &[IdeBreakpoint]) -> u32 {
        self.reload_seq += 1;
        self.intended = current_breakpoints.to_vec();
        self.reload_seq
    }

    pub fn intended_breakpoints(&self) -> &[IdeBreakpoint] {
        &self.intended
    }

    /// Reconcile preserved intent against post-reload adapter responses.
    pub fn complete_domain_reload(
        &self,
        config_id: &str,
        post_reload_responses: &[AdapterBreakpointResponse],
    ) -> UnityDomainReloadReport {
        let mut rebound_count = 0usize;
        let mut failed_bindings = Vec::new();

        for intent in &self.intended {
            if !intent.enabled {
                continue;
            }
            let matched = post_reload_responses
                .iter()
                .find(|r| r.path == intent.path && r.requested_line == intent.line);
            match matched {
                Some(resp) if resp.verified => {
                    rebound_count += 1;
                }
                Some(resp) => {
                    failed_bindings.push(UnityFailedBreakpointBinding {
                        path: intent.path.clone(),
                        requested_line: intent.line,
                        condition: intent.condition.clone(),
                        reason: resp
                            .adapter_message
                            .clone()
                            .filter(|m| !m.trim().is_empty())
                            .unwrap_or_else(|| {
                                "Unity Mono debugger could not rebind after domain reload".into()
                            }),
                    });
                }
                None => {
                    failed_bindings.push(UnityFailedBreakpointBinding {
                        path: intent.path.clone(),
                        requested_line: intent.line,
                        condition: intent.condition.clone(),
                        reason: "Assembly was not reloaded or adapter dropped breakpoint".into(),
                    });
                }
            }
        }

        let summary = if failed_bindings.is_empty() {
            format!(
                "Domain reload #{}: preserved all {} intended breakpoint(s); {} rebound.",
                self.reload_seq,
                self.intended.len(),
                rebound_count
            )
        } else {
            format!(
                "Domain reload #{}: preserved {} intended breakpoint(s); {} rebound, {} failed to bind.",
                self.reload_seq,
                self.intended.len(),
                rebound_count,
                failed_bindings.len()
            )
        };

        UnityDomainReloadReport {
            reload_seq: self.reload_seq,
            config_id: config_id.to_string(),
            intended_breakpoints: self.intended.clone(),
            rebound_count,
            failed_bindings,
            intent_preserved: true,
            summary,
        }
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ot_17_08_explains_skipped_breakpoints_from_adapter_responses() {
        let resps = vec![
            AdapterBreakpointResponse {
                path: "src/worker.rs".into(),
                requested_line: 14,
                bound_line: None,
                verified: false,
                adapter_reason: Some("pending".into()),
                adapter_message: Some("Module not loaded yet".into()),
                adapter_name: "codelldb".into(),
            },
            AdapterBreakpointResponse {
                path: "src/main.rs".into(),
                requested_line: 20,
                bound_line: Some(22),
                verified: true,
                adapter_reason: None,
                adapter_message: None,
                adapter_name: "codelldb".into(),
            },
        ];
        let out = explain_skipped_breakpoints(&resps);
        assert_eq!(out[0].category, SkippedBreakpointCategory::UnloadedModule);
        assert_eq!(
            out[1].category,
            SkippedBreakpointCategory::MovedToNearestLine
        );
    }

    #[test]
    fn ot_17_09_groups_exceptions_by_first_project_owned_frame() {
        let frame = |name: &str, path: &str, line: u32| IdeStackFrame {
            id: 1,
            name: name.into(),
            path: Some(path.into()),
            line,
            column: 1,
            instruction_pointer_reference: None,
        };
        let events = vec![
            CapturedExceptionEvent {
                id: "e1".into(),
                config_id: "cfg-api".into(),
                exception_type: "TypeError".into(),
                message: "cannot read id".into(),
                thread_id: 1,
                timestamp_ms: 100,
                frames: vec![
                    frame("assert", "/app/node_modules/pkg/index.js", 9),
                    frame("handleOrder", "/app/src/orders.ts", 44),
                ],
            },
            CapturedExceptionEvent {
                id: "e2".into(),
                config_id: "cfg-api".into(),
                exception_type: "TypeError".into(),
                message: "cannot read id (2)".into(),
                thread_id: 1,
                timestamp_ms: 200,
                frames: vec![
                    frame("assert", "/app/node_modules/pkg/index.js", 12),
                    frame("handleOrder", "/app/src/orders.ts", 44),
                ],
            },
        ];
        let groups = group_exceptions_by_project_frame(&events, &["/app".into()]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].count, 2);
        assert_eq!(
            groups[0]
                .first_project_frame
                .as_ref()
                .unwrap()
                .path
                .as_deref(),
            Some("/app/src/orders.ts")
        );
    }

    #[test]
    fn ot_17_10_14_16_watches_retain_defer_and_mark_previous_pause() {
        let watches = vec![
            WatchExpressionItem {
                id: "w1".into(),
                expression: "order.total".into(),
                selected_to_retain: true,
                last_value: Some("42".into()),
                last_type: Some("int".into()),
                evaluated_at_stop_seq: Some(2),
                evaluated_at_frame_id: Some(10),
                last_eval_ms: Some(4),
            },
            WatchExpressionItem {
                id: "w2".into(),
                expression: "db.queryAll()".into(),
                selected_to_retain: false,
                last_value: Some("[100 rows]".into()),
                last_type: Some("list".into()),
                evaluated_at_stop_seq: Some(1),
                evaluated_at_frame_id: Some(10),
                last_eval_ms: Some(320),
            },
        ];

        let retained = retain_selected_watches_for_restart(&watches, false);
        assert_eq!(retained.len(), 1);
        assert_eq!(retained[0].expression, "order.total");

        let plan = plan_watch_evaluation_for_step(
            &watches,
            &AutoStepWatchBudget {
                auto_stepping: true,
                ..AutoStepWatchBudget::default()
            },
        );
        assert_eq!(plan[0].action, WatchEvalAction::EvaluateNow);
        assert_eq!(plan[1].action, WatchEvalAction::DeferDuringAutoStep);

        let freshness = evaluate_watch_pause_freshness(&watches, 3, Some(10));
        assert!(freshness[0].is_from_previous_pause);
        assert_eq!(freshness[0].pauses_ago, 1);
        assert!(freshness[1].is_from_previous_pause);
        assert_eq!(freshness[1].pauses_ago, 2);
    }

    #[test]
    fn ot_17_11_compares_variables_across_consecutive_stops() {
        let mk = |name: &str, val: &str| IdeVariable {
            name: name.into(),
            value: val.into(),
            var_type: Some("i32".into()),
            variables_reference: 0,
            indexed_variables: None,
            memory_reference: None,
        };
        let prev = BTreeMap::from([
            ("Locals/count".into(), mk("count", "1")),
            ("Locals/old".into(), mk("old", "true")),
        ]);
        let curr = BTreeMap::from([
            ("Locals/count".into(), mk("count", "2")),
            ("Locals/fresh".into(), mk("fresh", "9")),
        ]);
        let diff = compare_stop_variables(1, &prev, 2, &curr);
        assert_eq!(diff.changed.len(), 1);
        assert_eq!(diff.changed[0].previous_value, "1");
        assert_eq!(diff.changed[0].current_value, "2");
        assert_eq!(diff.added, vec!["Locals/fresh"]);
        assert_eq!(diff.removed, vec!["Locals/old"]);
    }

    #[test]
    fn ot_17_12_highlights_lock_owner_thread() {
        let reports = vec![
            ThreadLockReport {
                thread: IdeThreadInfo {
                    id: 1,
                    name: "worker-1".into(),
                },
                waiting_on_lock_id: None,
                reported_owner_thread_id: None,
                held_lock_ids: vec!["0xmutex1".into()],
                lock_label: Some("cacheMu".into()),
            },
            ThreadLockReport {
                thread: IdeThreadInfo {
                    id: 2,
                    name: "worker-2".into(),
                },
                waiting_on_lock_id: Some("0xmutex1".into()),
                reported_owner_thread_id: Some(1),
                held_lock_ids: Vec::new(),
                lock_label: Some("cacheMu".into()),
            },
        ];
        let highlights = highlight_blocked_lock_owners(&reports);
        assert_eq!(highlights.len(), 1);
        assert_eq!(highlights[0].owner_thread_id, 1);
        assert_eq!(highlights[0].blocked_thread_ids, vec![2]);
        assert!(!highlights[0].part_of_deadlock_cycle);
    }

    #[test]
    fn ot_17_13_links_log_line_to_matching_debugger_stop() {
        let stops = vec![
            DebuggerStopMarker {
                stop_seq: 1,
                output_seq_at_stop: 10,
                config_id: "cfg-api".into(),
                file: Some("src/order.go".into()),
                line: Some(42),
                reason: Some("breakpoint".into()),
            },
            DebuggerStopMarker {
                stop_seq: 2,
                output_seq_at_stop: 25,
                config_id: "cfg-api".into(),
                file: Some("src/order.go".into()),
                line: Some(55),
                reason: Some("step".into()),
            },
        ];
        let log = IdeDebugOutputEntry {
            category: "stdout".into(),
            text: "processing order at order.go:55".into(),
            seq: 22,
        };
        let link = link_log_line_to_stop(&log, &stops).expect("matched stop");
        assert_eq!(link.stop_seq, 2);
        assert_eq!(link.match_basis, "file_line_and_sequence");

        // OT-17.13 regression: app.go:123 must NOT prefix-match app.go:12.
        let prefix_stops = vec![
            DebuggerStopMarker {
                stop_seq: 1,
                output_seq_at_stop: 10,
                config_id: "cfg-api".into(),
                file: Some("src/app.go".into()),
                line: Some(12),
                reason: Some("breakpoint".into()),
            },
            DebuggerStopMarker {
                stop_seq: 2,
                output_seq_at_stop: 20,
                config_id: "cfg-api".into(),
                file: Some("src/app.go".into()),
                line: Some(123),
                reason: Some("step".into()),
            },
        ];
        let log123 = IdeDebugOutputEntry {
            category: "stdout".into(),
            text: "panic at app.go:123 while writing".into(),
            seq: 19,
        };
        let link123 = link_log_line_to_stop(&log123, &prefix_stops).expect("matched 123");
        assert_eq!(link123.stop_seq, 2);
        assert_eq!(link123.line, Some(123));
    }

    #[test]
    fn ot_17_08_and_09_regressions_source_mismatch_and_relative_escape() {
        let explained = explain_skipped_breakpoints(&[AdapterBreakpointResponse {
            path: "api/handler.go".into(),
            requested_line: 14,
            bound_line: None,
            verified: false,
            adapter_reason: None,
            adapter_message: Some("Source mismatch in module api".into()),
            adapter_name: "dlv".into(),
        }]);
        assert_eq!(
            explained[0].category,
            SkippedBreakpointCategory::SourceMismatch
        );
        assert!(explained[0]
            .explanation
            .contains("Source mismatch in module api"));

        let groups = group_exceptions_by_project_frame(
            &[CapturedExceptionEvent {
                id: "ev-rel".into(),
                config_id: "cfg-py".into(),
                exception_type: "RuntimeError".into(),
                message: "boom".into(),
                thread_id: 1,
                timestamp_ms: 100,
                frames: vec![
                    IdeStackFrame {
                        id: 1,
                        name: "ext_call".into(),
                        path: Some("../vendorlib/external.py".into()),
                        line: 10,
                        column: 1,
                        instruction_pointer_reference: None,
                    },
                    IdeStackFrame {
                        id: 2,
                        name: "handle".into(),
                        path: Some("/repo/app.py".into()),
                        line: 44,
                        column: 1,
                        instruction_pointer_reference: None,
                    },
                ],
            }],
            &["/repo".into()],
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(
            groups[0]
                .first_project_frame
                .as_ref()
                .and_then(|f| f.path.as_deref()),
            Some("/repo/app.py")
        );
    }

    #[test]
    fn ot_17_15_annotates_db_watch_transaction_visibility() {
        let observer = annotate_db_watch_visibility(&DbWatchTxContext {
            connection_id: "pg-dev".into(),
            same_session_as_debuggee: false,
            debuggee_has_open_tx: true,
            tx_id: Some("48192".into()),
            isolation_level: DbIsolationLevel::ReadCommitted,
        });
        assert!(!observer.sees_uncommitted_debuggee_writes);
        assert!(observer.warning.is_some());

        let in_tx = annotate_db_watch_visibility(&DbWatchTxContext {
            connection_id: "pg-dev".into(),
            same_session_as_debuggee: true,
            debuggee_has_open_tx: true,
            tx_id: Some("48192".into()),
            isolation_level: DbIsolationLevel::RepeatableRead,
        });
        assert!(in_tx.sees_uncommitted_debuggee_writes);
        assert!(in_tx.warning.is_none());
    }

    #[test]
    fn ot_17_26_preserves_unity_breakpoint_intent_across_domain_reload() {
        let mut tracker = UnityDomainReloadTracker::default();
        let bps = vec![
            IdeBreakpoint {
                path: "Assets/Scripts/Player.cs".into(),
                line: 34,
                enabled: true,
                condition: Some("hp <= 0".into()),
                ..IdeBreakpoint::default()
            },
            IdeBreakpoint {
                path: "Assets/Scripts/Enemy.cs".into(),
                line: 88,
                enabled: true,
                ..IdeBreakpoint::default()
            },
        ];
        let reload_id = tracker.begin_domain_reload(&bps);
        assert_eq!(reload_id, 1);

        let report = tracker.complete_domain_reload(
            "cfg-unity",
            &[
                AdapterBreakpointResponse {
                    path: "Assets/Scripts/Player.cs".into(),
                    requested_line: 34,
                    bound_line: Some(34),
                    verified: true,
                    adapter_reason: None,
                    adapter_message: None,
                    adapter_name: "monodbg".into(),
                },
                AdapterBreakpointResponse {
                    path: "Assets/Scripts/Enemy.cs".into(),
                    requested_line: 88,
                    bound_line: None,
                    verified: false,
                    adapter_reason: Some("failed".into()),
                    adapter_message: Some("Method removed after script recompile".into()),
                    adapter_name: "monodbg".into(),
                },
            ],
        );
        assert!(report.intent_preserved);
        assert_eq!(report.intended_breakpoints.len(), 2);
        assert_eq!(report.rebound_count, 1);
        assert_eq!(report.failed_bindings.len(), 1);
        assert_eq!(report.failed_bindings[0].path, "Assets/Scripts/Enemy.cs");
    }
}
