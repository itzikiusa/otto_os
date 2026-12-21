//! Clean-kernel notebook reproducibility verification before sharing (OT-17.03).
//!
//! Runs a sequential top-to-bottom replay of every code cell in a fresh, isolated
//! clean kernel while preserving the original `.ipynb` JSON and saved cell outputs
//! verbatim. Detects:
//! - Out-of-order, duplicated, or gapped execution counts
//! - Hidden / deleted-cell state dependencies (`NameError`, `UnboundLocalError`,
//!   forward-defined symbols)
//! - Non-deterministic outputs (saved-vs-replayed drift or two-pass clean-kernel drift)
//! - Failing cells, locating the exact first failing cell index and error details

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use otto_core::{Error, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::builtin_kernel::{send_kernel_rpc, spawn_python_kernel, KernelProc};

const DEFAULT_REPLAY_CELL_TIMEOUT_SECS: u64 = 60;

// ---------------------------------------------------------------------------
// Public Options, Diagnostics & Verdict Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReproducibilityOptions {
    /// Stop clean-kernel replay on the first failing cell and mark remaining code
    /// cells as `SkippedAfterFailure` (default: `true`).
    #[serde(default = "default_true")]
    pub stop_on_first_failure: bool,
    /// Per-cell execution timeout in seconds (clamped to `1..=600`).
    #[serde(default = "default_timeout_secs")]
    pub cell_timeout_secs: u64,
    /// Run a second independent clean-kernel pass when the first pass succeeds to
    /// catch non-deterministic cells (e.g. `random`, timestamps, UUIDs) even when
    /// the original notebook has no saved outputs.
    #[serde(default)]
    pub check_determinism_second_pass: bool,
    /// Normalize hex memory addresses (`0x7f...`) when comparing `text/plain` outputs
    /// so benign object repr addresses do not cause false drift alerts.
    #[serde(default = "default_true")]
    pub ignore_memory_addresses: bool,
}

fn default_true() -> bool {
    true
}

fn default_timeout_secs() -> u64 {
    DEFAULT_REPLAY_CELL_TIMEOUT_SECS
}

impl Default for ReproducibilityOptions {
    fn default() -> Self {
        Self {
            stop_on_first_failure: true,
            cell_timeout_secs: DEFAULT_REPLAY_CELL_TIMEOUT_SECS,
            check_determinism_second_pass: false,
            ignore_memory_addresses: true,
        }
    }
}

impl ReproducibilityOptions {
    fn timeout(&self) -> Duration {
        Duration::from_secs(self.cell_timeout_secs.clamp(1, 600))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecutionOrderIssue {
    OutOfOrder {
        cell_index: usize,
        execution_count: u32,
        previous_cell_index: usize,
        previous_execution_count: u32,
    },
    ExecutionGap {
        cell_index: usize,
        execution_count: u32,
        expected_next: u32,
    },
    DuplicateExecutionCount {
        cell_index: usize,
        execution_count: u32,
    },
    UnexecutedCellWithOutputs {
        cell_index: usize,
    },
    UnexecutedCellBeforeExecuted {
        cell_index: usize,
        later_executed_cell_index: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellReplayStatus {
    /// Clean replay succeeded and matched original saved outputs (or no original outputs existed).
    Matched,
    /// Clean replay succeeded without error, but outputs diverged from saved outputs or pass 2.
    OutputDrifted,
    /// Clean replay raised an error in this cell.
    Failed,
    /// Not executed because an earlier cell failed and `stop_on_first_failure` was enabled.
    SkippedAfterFailure,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CellReplayResult {
    /// 0-based index into the `.ipynb` `cells` array (including markdown cells).
    pub cell_index: usize,
    /// 1-based ordinal among code cells only.
    pub code_cell_ordinal: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_execution_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_execution_count: Option<u32>,
    pub status: CellReplayStatus,
    pub elapsed_ms: u64,
    /// Original saved outputs from the input `.ipynb`, preserved verbatim.
    pub original_outputs: Vec<Value>,
    /// Outputs produced during the clean-kernel replay.
    pub replayed_outputs: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_value: Option<String>,
    #[serde(default)]
    pub likely_hidden_state: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_state_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_diff_summary: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReproducibilityVerdict {
    /// Clean top-to-bottom replay succeeded, outputs matched, and execution counts are clean.
    Reproducible,
    /// Clean replay succeeded and outputs matched, but the saved notebook had execution-order
    /// or gap anomalies (recommend re-saving clean execution counts before sharing).
    ReproducibleWithWarnings,
    /// Clean replay succeeded without errors, but outputs differed from saved outputs or
    /// across independent clean-kernel passes.
    NonDeterministic,
    /// Clean replay failed on a cell dependent on hidden / out-of-order / deleted-cell state.
    FailedHiddenState,
    /// Clean replay failed due to a runtime or syntax error.
    FailedExecution,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReproducibilityReport {
    pub verdict: ReproducibilityVerdict,
    pub safe_to_share: bool,
    pub summary: String,
    pub total_code_cells: usize,
    pub executed_code_cells: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_failing_cell_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_failing_cell_error: Option<String>,
    #[serde(default)]
    pub out_of_order_issues: Vec<ExecutionOrderIssue>,
    #[serde(default)]
    pub hidden_state_cells: Vec<usize>,
    #[serde(default)]
    pub non_deterministic_cells: Vec<usize>,
    pub cells: Vec<CellReplayResult>,
    /// Always `true`: clean verification never mutates the input `.ipynb` or its saved outputs.
    pub original_outputs_preserved: bool,
    /// SHA-256 hex digest of the untouched input `.ipynb` document.
    pub original_notebook_sha256: String,
    pub elapsed_ms: u64,
}

// ---------------------------------------------------------------------------
// Clean Replay Executor Abstraction (Real Python Kernel + Test Doubles)
// ---------------------------------------------------------------------------

/// Outcome of executing a single cell in a clean replay session.
#[derive(Debug, Clone)]
pub struct ReplayCellOutput {
    pub execution_count: u32,
    pub status: String,
    pub outputs: Vec<Value>,
}

/// Boxed future helper for clean replay session implementations.
pub type ReplayFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

/// One isolated clean kernel instance for a single top-to-bottom pass.
pub trait CleanReplaySession: Send {
    fn execute_cell<'a>(
        &'a mut self,
        code: &'a str,
        timeout: Duration,
    ) -> ReplayFuture<'a, ReplayCellOutput>;
}

/// Factory spawning a fresh, clean kernel session for each verification pass.
pub trait CleanReplayFactory: Sync {
    type Session: CleanReplaySession;

    fn spawn_clean_session<'a>(&'a self) -> ReplayFuture<'a, Self::Session>;
}

struct BuiltinPythonReplaySession {
    proc: KernelProc,
}

impl Drop for BuiltinPythonReplaySession {
    fn drop(&mut self) {
        self.proc.terminate_tree();
    }
}

impl CleanReplaySession for BuiltinPythonReplaySession {
    fn execute_cell<'a>(
        &'a mut self,
        code: &'a str,
        timeout: Duration,
    ) -> ReplayFuture<'a, ReplayCellOutput> {
        Box::pin(async move {
            let payload = json!({ "cmd": "exec", "code": code });
            let val = send_kernel_rpc(&mut self.proc, &payload, timeout).await?;
            let exec_count =
                val.get("execution_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::from(self.proc.execution_count + 1)) as u32;
            self.proc.execution_count = exec_count;
            let status = val
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("ok")
                .to_string();
            let outputs = val
                .get("outputs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Ok(ReplayCellOutput {
                execution_count: exec_count,
                status,
                outputs,
            })
        })
    }
}

struct BuiltinPythonReplayFactory<'a> {
    interpreter: &'a str,
    cwd: &'a str,
    env: &'a BTreeMap<String, String>,
}

impl CleanReplayFactory for BuiltinPythonReplayFactory<'_> {
    type Session = BuiltinPythonReplaySession;

    fn spawn_clean_session<'a>(&'a self) -> ReplayFuture<'a, Self::Session> {
        Box::pin(async move {
            let proc = spawn_python_kernel(self.interpreter, self.cwd, self.env).await?;
            Ok(BuiltinPythonReplaySession { proc })
        })
    }
}

// ---------------------------------------------------------------------------
// Public Entry Points
// ---------------------------------------------------------------------------

/// Verify notebook reproducibility from a brand-new, isolated clean Python kernel.
///
/// Executes all code cells strictly top-to-bottom, never modifying `raw_ipynb`,
/// the notebook file on disk, or any active interactive kernel slot.
pub async fn verify_reproducibility(
    raw_ipynb: &str,
    cwd: &str,
    interpreter: &str,
    env: &BTreeMap<String, String>,
    options: ReproducibilityOptions,
) -> Result<ReproducibilityReport> {
    let factory = BuiltinPythonReplayFactory {
        interpreter,
        cwd,
        env,
    };
    verify_reproducibility_with_factory(raw_ipynb, &factory, options).await
}

/// Core clean-kernel verification engine parameterized over [`CleanReplayFactory`].
pub async fn verify_reproducibility_with_factory<F: CleanReplayFactory>(
    raw_ipynb: &str,
    factory: &F,
    options: ReproducibilityOptions,
) -> Result<ReproducibilityReport> {
    let started = Instant::now();
    let original_notebook_sha256 = sha256_hex(raw_ipynb.as_bytes());
    let code_cells = parse_ipynb_code_cells(raw_ipynb)?;
    let out_of_order_issues = analyze_execution_order(&code_cells);
    let forward_def_map = build_defined_symbols_by_cell(&code_cells);

    let total_code_cells = code_cells.len();
    if total_code_cells == 0 {
        return Ok(ReproducibilityReport {
            verdict: ReproducibilityVerdict::Reproducible,
            safe_to_share: true,
            summary: "Notebook contains no code cells; safe to share.".into(),
            total_code_cells: 0,
            executed_code_cells: 0,
            first_failing_cell_index: None,
            first_failing_cell_error: None,
            out_of_order_issues,
            hidden_state_cells: Vec::new(),
            non_deterministic_cells: Vec::new(),
            cells: Vec::new(),
            original_outputs_preserved: true,
            original_notebook_sha256,
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
    }

    let timeout = options.timeout();
    let mut session = factory.spawn_clean_session().await?;

    let mut results = Vec::with_capacity(total_code_cells);
    let mut executed_code_cells = 0usize;
    let mut first_failing_cell_index: Option<usize> = None;
    let mut first_failing_cell_error: Option<String> = None;
    let mut hidden_state_cells = Vec::new();
    let mut non_deterministic_cells = Vec::new();
    let mut halted = false;

    for cell in &code_cells {
        if halted {
            results.push(CellReplayResult {
                cell_index: cell.cell_index,
                code_cell_ordinal: cell.code_cell_ordinal,
                cell_id: cell.cell_id.clone(),
                original_execution_count: cell.execution_count,
                replay_execution_count: None,
                status: CellReplayStatus::SkippedAfterFailure,
                elapsed_ms: 0,
                original_outputs: cell.original_outputs.clone(),
                replayed_outputs: Vec::new(),
                error_name: None,
                error_value: None,
                likely_hidden_state: false,
                hidden_state_reason: None,
                output_diff_summary: None,
            });
            continue;
        }

        let cell_start = Instant::now();
        let replay = session.execute_cell(&cell.source, timeout).await;
        let cell_elapsed = cell_start.elapsed().as_millis() as u64;
        executed_code_cells += 1;

        match replay {
            Ok(out) => {
                if out.status != "ok" {
                    let (ename, evalue) = extract_error_fields(&out.outputs, &out.status);
                    let (likely_hidden, hidden_reason) = classify_hidden_state_failure(
                        cell,
                        ename.as_deref(),
                        evalue.as_deref(),
                        &forward_def_map,
                        &out_of_order_issues,
                    );
                    if likely_hidden {
                        hidden_state_cells.push(cell.cell_index);
                    }
                    if first_failing_cell_index.is_none() {
                        first_failing_cell_index = Some(cell.cell_index);
                        first_failing_cell_error = Some(format_error_summary(
                            ename.as_deref(),
                            evalue.as_deref(),
                            &out.status,
                        ));
                    }
                    results.push(CellReplayResult {
                        cell_index: cell.cell_index,
                        code_cell_ordinal: cell.code_cell_ordinal,
                        cell_id: cell.cell_id.clone(),
                        original_execution_count: cell.execution_count,
                        replay_execution_count: Some(out.execution_count),
                        status: CellReplayStatus::Failed,
                        elapsed_ms: cell_elapsed,
                        original_outputs: cell.original_outputs.clone(),
                        replayed_outputs: out.outputs,
                        error_name: ename,
                        error_value: evalue,
                        likely_hidden_state: likely_hidden,
                        hidden_state_reason: hidden_reason,
                        output_diff_summary: None,
                    });
                    if options.stop_on_first_failure {
                        halted = true;
                    }
                } else {
                    let diff = if !cell.original_outputs.is_empty() {
                        compare_outputs(
                            &cell.original_outputs,
                            &out.outputs,
                            options.ignore_memory_addresses,
                        )
                    } else {
                        None
                    };
                    let status = if diff.is_some() {
                        non_deterministic_cells.push(cell.cell_index);
                        CellReplayStatus::OutputDrifted
                    } else {
                        CellReplayStatus::Matched
                    };
                    results.push(CellReplayResult {
                        cell_index: cell.cell_index,
                        code_cell_ordinal: cell.code_cell_ordinal,
                        cell_id: cell.cell_id.clone(),
                        original_execution_count: cell.execution_count,
                        replay_execution_count: Some(out.execution_count),
                        status,
                        elapsed_ms: cell_elapsed,
                        original_outputs: cell.original_outputs.clone(),
                        replayed_outputs: out.outputs,
                        error_name: None,
                        error_value: None,
                        likely_hidden_state: false,
                        hidden_state_reason: None,
                        output_diff_summary: diff,
                    });
                }
            }
            Err(err) => {
                let err_msg = err.to_string();
                if first_failing_cell_index.is_none() {
                    first_failing_cell_index = Some(cell.cell_index);
                    first_failing_cell_error = Some(err_msg.clone());
                }
                results.push(CellReplayResult {
                    cell_index: cell.cell_index,
                    code_cell_ordinal: cell.code_cell_ordinal,
                    cell_id: cell.cell_id.clone(),
                    original_execution_count: cell.execution_count,
                    replay_execution_count: None,
                    status: CellReplayStatus::Failed,
                    elapsed_ms: cell_elapsed,
                    original_outputs: cell.original_outputs.clone(),
                    replayed_outputs: Vec::new(),
                    error_name: Some("KernelError".into()),
                    error_value: Some(err_msg),
                    likely_hidden_state: false,
                    hidden_state_reason: None,
                    output_diff_summary: None,
                });
                if options.stop_on_first_failure {
                    halted = true;
                }
            }
        }
    }

    // Drop the first clean kernel before starting any optional second determinism pass.
    drop(session);

    // Optional second clean-kernel pass to detect non-determinism across clean runs.
    if options.check_determinism_second_pass && first_failing_cell_index.is_none() {
        let mut second_session = factory.spawn_clean_session().await?;
        for (cell, first_res) in code_cells.iter().zip(results.iter_mut()) {
            let second_out = second_session.execute_cell(&cell.source, timeout).await;
            match second_out {
                Ok(out2) if out2.status == "ok" => {
                    if let Some(diff) = compare_outputs(
                        &first_res.replayed_outputs,
                        &out2.outputs,
                        options.ignore_memory_addresses,
                    ) {
                        first_res.status = CellReplayStatus::OutputDrifted;
                        first_res.output_diff_summary = Some(format!(
                            "Non-deterministic across two clean replays: {diff}"
                        ));
                        if !non_deterministic_cells.contains(&cell.cell_index) {
                            non_deterministic_cells.push(cell.cell_index);
                        }
                    }
                }
                Ok(out2) => {
                    let (ename, evalue) = extract_error_fields(&out2.outputs, &out2.status);
                    first_res.status = CellReplayStatus::OutputDrifted;
                    first_res.output_diff_summary = Some(format!(
                        "Flaky cell: passed pass 1 but failed pass 2 with {}",
                        format_error_summary(ename.as_deref(), evalue.as_deref(), &out2.status)
                    ));
                    if !non_deterministic_cells.contains(&cell.cell_index) {
                        non_deterministic_cells.push(cell.cell_index);
                    }
                }
                Err(e) => {
                    first_res.status = CellReplayStatus::OutputDrifted;
                    first_res.output_diff_summary = Some(format!(
                        "Flaky cell: passed pass 1 but kernel errored on pass 2: {e}"
                    ));
                    if !non_deterministic_cells.contains(&cell.cell_index) {
                        non_deterministic_cells.push(cell.cell_index);
                    }
                }
            }
        }
    }

    let (verdict, safe_to_share, summary) = build_verdict(
        total_code_cells,
        first_failing_cell_index,
        first_failing_cell_error.as_deref(),
        &hidden_state_cells,
        &non_deterministic_cells,
        &out_of_order_issues,
    );

    Ok(ReproducibilityReport {
        verdict,
        safe_to_share,
        summary,
        total_code_cells,
        executed_code_cells,
        first_failing_cell_index,
        first_failing_cell_error,
        out_of_order_issues,
        hidden_state_cells,
        non_deterministic_cells,
        cells: results,
        original_outputs_preserved: true,
        original_notebook_sha256,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

// ---------------------------------------------------------------------------
// Parsing & Static Analysis Helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ParsedCodeCell {
    cell_index: usize,
    code_cell_ordinal: usize,
    cell_id: Option<String>,
    source: String,
    execution_count: Option<u32>,
    original_outputs: Vec<Value>,
}

fn parse_ipynb_code_cells(raw_ipynb: &str) -> Result<Vec<ParsedCodeCell>> {
    let val: Value = serde_json::from_str(raw_ipynb)
        .map_err(|e| Error::Invalid(format!("invalid .ipynb JSON: {e}")))?;
    let cells = val
        .get("cells")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Invalid(".ipynb missing 'cells' array".into()))?;

    let mut out = Vec::new();
    let mut ordinal = 0usize;
    for (idx, cell) in cells.iter().enumerate() {
        if cell.get("cell_type").and_then(Value::as_str) != Some("code") {
            continue;
        }
        ordinal += 1;
        let source = match cell.get("source") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_str).collect::<String>(),
            _ => String::new(),
        };
        let execution_count = cell
            .get("execution_count")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        let original_outputs = cell
            .get("outputs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let cell_id = cell.get("id").and_then(Value::as_str).map(str::to_string);
        out.push(ParsedCodeCell {
            cell_index: idx,
            code_cell_ordinal: ordinal,
            cell_id,
            source,
            execution_count,
            original_outputs,
        });
    }
    Ok(out)
}

/// Inspect saved execution counts across code cells to detect out-of-order runs,
/// deleted-cell gaps, duplicate counts, or unexecuted cells with stale outputs.
pub fn analyze_execution_order_from_ipynb(raw_ipynb: &str) -> Result<Vec<ExecutionOrderIssue>> {
    let cells = parse_ipynb_code_cells(raw_ipynb)?;
    Ok(analyze_execution_order(&cells))
}

fn analyze_execution_order(cells: &[ParsedCodeCell]) -> Vec<ExecutionOrderIssue> {
    let mut issues = Vec::new();
    let mut seen_counts: BTreeSet<u32> = BTreeSet::new();
    let mut prev_exec: Option<(usize, u32)> = None;
    let mut last_executed_cell: Option<usize> = None;

    for cell in cells {
        if cell.execution_count.is_some() {
            last_executed_cell = Some(cell.cell_index);
        }
    }

    for cell in cells {
        match cell.execution_count {
            Some(count) => {
                if !seen_counts.insert(count) {
                    issues.push(ExecutionOrderIssue::DuplicateExecutionCount {
                        cell_index: cell.cell_index,
                        execution_count: count,
                    });
                }
                if let Some((prev_idx, prev_count)) = prev_exec {
                    if count < prev_count {
                        issues.push(ExecutionOrderIssue::OutOfOrder {
                            cell_index: cell.cell_index,
                            execution_count: count,
                            previous_cell_index: prev_idx,
                            previous_execution_count: prev_count,
                        });
                    } else if count > prev_count + 1 {
                        issues.push(ExecutionOrderIssue::ExecutionGap {
                            cell_index: cell.cell_index,
                            execution_count: count,
                            expected_next: prev_count + 1,
                        });
                    }
                } else if count > 1 {
                    issues.push(ExecutionOrderIssue::ExecutionGap {
                        cell_index: cell.cell_index,
                        execution_count: count,
                        expected_next: 1,
                    });
                }
                prev_exec = Some((cell.cell_index, count));
            }
            None => {
                if !cell.original_outputs.is_empty() {
                    issues.push(ExecutionOrderIssue::UnexecutedCellWithOutputs {
                        cell_index: cell.cell_index,
                    });
                }
                if let Some(later_idx) = last_executed_cell {
                    if cell.cell_index < later_idx && !cell.source.trim().is_empty() {
                        issues.push(ExecutionOrderIssue::UnexecutedCellBeforeExecuted {
                            cell_index: cell.cell_index,
                            later_executed_cell_index: later_idx,
                        });
                    }
                }
            }
        }
    }
    issues
}

/// Map each top-level defined Python symbol (`x = ...`, `def f`, `class C`, `import m`)
/// to the cell indices that define it.
fn build_defined_symbols_by_cell(cells: &[ParsedCodeCell]) -> BTreeMap<String, Vec<usize>> {
    let mut map: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for cell in cells {
        for sym in extract_top_level_defined_symbols(&cell.source) {
            let entry = map.entry(sym).or_default();
            if !entry.contains(&cell.cell_index) {
                entry.push(cell.cell_index);
            }
        }
    }
    map
}

fn extract_top_level_defined_symbols(source: &str) -> BTreeSet<String> {
    let mut syms = BTreeSet::new();
    for raw_line in source.lines() {
        if raw_line.starts_with(' ') || raw_line.starts_with('\t') {
            continue;
        }
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("def ")
            .or_else(|| line.strip_prefix("async def "))
        {
            if let Some(name) = rest.split(['(', ':', ' ']).next() {
                if is_python_ident(name) {
                    syms.insert(name.to_string());
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("class ") {
            if let Some(name) = rest.split(['(', ':', ' ']).next() {
                if is_python_ident(name) {
                    syms.insert(name.to_string());
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("import ") {
            for part in rest.split(',') {
                let p = part.trim();
                let bound = if let Some((_, alias)) = p.split_once(" as ") {
                    alias.trim()
                } else {
                    p.split('.').next().unwrap_or("").trim()
                };
                if is_python_ident(bound) {
                    syms.insert(bound.to_string());
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("from ") {
            if let Some((_, imported)) = rest.split_once(" import ") {
                for part in imported.split(',') {
                    let p = part.trim().trim_matches(|c| c == '(' || c == ')');
                    let bound = if let Some((_, alias)) = p.split_once(" as ") {
                        alias.trim()
                    } else {
                        p
                    };
                    if is_python_ident(bound) {
                        syms.insert(bound.to_string());
                    }
                }
            }
            continue;
        }
        // Simple assignment `a = ...` or `a, b = ...` (excluding `==`, `!=`, `<=`, `>=`)
        if let Some((lhs, rhs)) = line.split_once('=') {
            if !rhs.starts_with('=')
                && !lhs.ends_with('!')
                && !lhs.ends_with('<')
                && !lhs.ends_with('>')
            {
                let lhs_clean = lhs.split(':').next().unwrap_or(lhs);
                for target in lhs_clean.split(',') {
                    let t = target.trim().trim_matches(|c| c == '(' || c == ')');
                    if is_python_ident(t) {
                        syms.insert(t.to_string());
                    }
                }
            }
        }
    }
    syms
}

fn is_python_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn extract_undefined_name_from_error(evalue: &str) -> Option<String> {
    // Matches Python's `name 'foo' is not defined` or `cannot access local variable 'foo'`
    let start = evalue.find('\'')?;
    let rest = &evalue[start + 1..];
    let end = rest.find('\'')?;
    let ident = &rest[..end];
    if is_python_ident(ident) {
        Some(ident.to_string())
    } else {
        None
    }
}

fn classify_hidden_state_failure(
    cell: &ParsedCodeCell,
    ename: Option<&str>,
    evalue: Option<&str>,
    defined_map: &BTreeMap<String, Vec<usize>>,
    order_issues: &[ExecutionOrderIssue],
) -> (bool, Option<String>) {
    let originally_succeeded = cell.execution_count.is_some()
        && !cell
            .original_outputs
            .iter()
            .any(|o| o.get("output_type").and_then(Value::as_str) == Some("error"));

    if matches!(ename, Some("NameError" | "UnboundLocalError")) {
        if let Some(missing_sym) = evalue.and_then(extract_undefined_name_from_error) {
            if let Some(def_cells) = defined_map.get(&missing_sym) {
                if let Some(&later) = def_cells.iter().find(|&&idx| idx > cell.cell_index) {
                    return (
                        true,
                        Some(format!(
                            "Cell {} references '{missing_sym}', which is only defined later in cell {later} (out-of-order state dependency).",
                            cell.cell_index
                        )),
                    );
                }
            }
            if originally_succeeded || !order_issues.is_empty() {
                return (
                    true,
                    Some(format!(
                        "Cell {} references undefined symbol '{missing_sym}' that was previously satisfied by deleted or out-of-order kernel state.",
                        cell.cell_index
                    )),
                );
            }
            return (
                true,
                Some(format!(
                    "Cell {} references undefined symbol '{missing_sym}' on a clean kernel.",
                    cell.cell_index
                )),
            );
        }
        return (
            true,
            Some(format!(
                "Cell {} raised {} on a clean kernel, indicating missing prior kernel state.",
                cell.cell_index,
                ename.unwrap_or("NameError")
            )),
        );
    }

    if originally_succeeded && !order_issues.is_empty() {
        return (
            true,
            Some(format!(
                "Cell {} previously succeeded (execution_count={:?}) but failed on a clean top-to-bottom replay after execution-order anomalies.",
                cell.cell_index, cell.execution_count
            )),
        );
    }

    (false, None)
}

fn extract_error_fields(
    outputs: &[Value],
    fallback_status: &str,
) -> (Option<String>, Option<String>) {
    if let Some(err_out) = outputs
        .iter()
        .find(|o| o.get("output_type").and_then(Value::as_str) == Some("error"))
    {
        let ename = err_out
            .get("ename")
            .and_then(Value::as_str)
            .map(str::to_string);
        let evalue = err_out
            .get("evalue")
            .and_then(Value::as_str)
            .map(str::to_string);
        return (ename, evalue);
    }
    (Some(fallback_status.to_string()), None)
}

fn format_error_summary(ename: Option<&str>, evalue: Option<&str>, fallback: &str) -> String {
    match (ename, evalue) {
        (Some(n), Some(v)) if !v.is_empty() => format!("{n}: {v}"),
        (Some(n), _) => n.to_string(),
        _ => fallback.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Output Normalization & Comparison
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum NormalizedOutput {
    Stream { name: String, text: String },
    DataBundle { data: BTreeMap<String, String> },
    Error { ename: String, evalue: String },
}

fn normalize_outputs(outputs: &[Value], ignore_mem_addrs: bool) -> Vec<NormalizedOutput> {
    let mut norm: Vec<NormalizedOutput> = Vec::new();
    for out in outputs {
        let kind = out.get("output_type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "stream" => {
                let name = out
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("stdout")
                    .to_string();
                let text = normalize_text(value_to_text(out.get("text")), ignore_mem_addrs);
                if let Some(NormalizedOutput::Stream {
                    name: prev_name,
                    text: prev_text,
                }) = norm.last_mut()
                {
                    if *prev_name == name {
                        prev_text.push_str(&text);
                        continue;
                    }
                }
                norm.push(NormalizedOutput::Stream { name, text });
            }
            "execute_result" | "display_data" => {
                let mut data = BTreeMap::new();
                if let Some(obj) = out.get("data").and_then(Value::as_object) {
                    for (mime, v) in obj {
                        let txt = normalize_text(value_to_text(Some(v)), ignore_mem_addrs);
                        data.insert(mime.clone(), txt);
                    }
                }
                norm.push(NormalizedOutput::DataBundle { data });
            }
            "error" => {
                let ename = out
                    .get("ename")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let evalue = normalize_text(
                    out.get("evalue")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    ignore_mem_addrs,
                );
                norm.push(NormalizedOutput::Error { ename, evalue });
            }
            _ => {}
        }
    }
    norm
}

fn value_to_text(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_str).collect::<String>(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn normalize_text(raw: String, ignore_mem_addrs: bool) -> String {
    let lf = raw.replace("\r\n", "\n");
    if !ignore_mem_addrs {
        return lf;
    }
    static ADDR_RE: OnceLock<Regex> = OnceLock::new();
    let re = ADDR_RE.get_or_init(|| Regex::new(r"0x[0-9a-fA-F]{6,16}").expect("valid hex regex"));
    re.replace_all(&lf, "0x<ADDR>").into_owned()
}

fn compare_outputs(expected: &[Value], actual: &[Value], ignore_mem_addrs: bool) -> Option<String> {
    let e = normalize_outputs(expected, ignore_mem_addrs);
    let a = normalize_outputs(actual, ignore_mem_addrs);
    if e == a {
        return None;
    }
    if e.len() != a.len() {
        return Some(format!(
            "output count drifted (original {} vs replayed {})",
            e.len(),
            a.len()
        ));
    }
    for (idx, (eo, ao)) in e.iter().zip(a.iter()).enumerate() {
        if eo != ao {
            return Some(format!(
                "output #{idx} differed between original saved output and clean replay"
            ));
        }
    }
    Some("outputs differed from original".into())
}

fn build_verdict(
    total_code_cells: usize,
    first_failing_cell_index: Option<usize>,
    first_failing_cell_error: Option<&str>,
    hidden_state_cells: &[usize],
    non_deterministic_cells: &[usize],
    out_of_order_issues: &[ExecutionOrderIssue],
) -> (ReproducibilityVerdict, bool, String) {
    if let Some(first_fail) = first_failing_cell_index {
        let err_desc = first_failing_cell_error.unwrap_or("execution error");
        if !hidden_state_cells.is_empty() {
            return (
                ReproducibilityVerdict::FailedHiddenState,
                false,
                format!(
                    "Notebook is not reproducible from a clean kernel: first failing cell is index {first_fail} ({err_desc}), caused by hidden or out-of-order state. Original outputs were preserved."
                ),
            );
        }
        return (
            ReproducibilityVerdict::FailedExecution,
            false,
            format!(
                "Notebook failed clean-kernel replay at cell index {first_fail} ({err_desc}). Original outputs were preserved."
            ),
        );
    }

    if !non_deterministic_cells.is_empty() {
        return (
            ReproducibilityVerdict::NonDeterministic,
            false,
            format!(
                "All {total_code_cells} code cells executed without error, but {} cell(s) ({non_deterministic_cells:?}) produced outputs that diverged from original/prior clean replay. Original outputs were preserved.",
                non_deterministic_cells.len()
            ),
        );
    }

    if !out_of_order_issues.is_empty() {
        return (
            ReproducibilityVerdict::ReproducibleWithWarnings,
            true,
            format!(
                "All {total_code_cells} code cells reproduced cleanly top-to-bottom, but {} execution-order warning(s) were found in the saved notebook. Re-saving sequential counts is recommended before sharing.",
                out_of_order_issues.len()
            ),
        );
    }

    (
        ReproducibilityVerdict::Reproducible,
        true,
        format!(
            "All {total_code_cells} code cells reproduced cleanly top-to-bottom from a fresh kernel with matching outputs."
        ),
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn find_python() -> Option<String> {
        let search = crate::toolchains::system_search_dirs();
        crate::toolchains::find_executable_in(&search, &["python3", "python"])
            .map(|p| p.to_string_lossy().into_owned())
    }

    fn test_env() -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        if let Ok(path) = std::env::var("PATH") {
            env.insert("PATH".into(), path);
        }
        env
    }

    #[tokio::test]
    async fn hidden_state_notebook_locates_first_failing_cell_and_preserves_original_outputs() {
        let Some(py) = find_python() else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().to_string_lossy().into_owned();

        // Notebook with a markdown cell at index 0, a working cell at index 1,
        // a cell at index 2 referencing `deleted_scale` from a deleted cell (had saved output!),
        // and a cell at index 3 that depends on cell 2.
        let notebook = json!({
            "cells": [
                {
                    "cell_type": "markdown",
                    "source": ["# Experiment\n"]
                },
                {
                    "cell_type": "code",
                    "id": "c-setup",
                    "execution_count": 1,
                    "source": ["base = 10\n", "print('setup ok')\n"],
                    "outputs": [
                        { "output_type": "stream", "name": "stdout", "text": ["setup ok\n"] }
                    ]
                },
                {
                    "cell_type": "code",
                    "id": "c-hidden",
                    "execution_count": 5,
                    "source": ["scaled = base * deleted_scale\n", "scaled\n"],
                    "outputs": [
                        {
                            "output_type": "execute_result",
                            "execution_count": 5,
                            "data": { "text/plain": "30" },
                            "metadata": {}
                        }
                    ]
                },
                {
                    "cell_type": "code",
                    "id": "c-downstream",
                    "execution_count": 6,
                    "source": ["scaled + 1\n"],
                    "outputs": [
                        {
                            "output_type": "execute_result",
                            "execution_count": 6,
                            "data": { "text/plain": "31" },
                            "metadata": {}
                        }
                    ]
                }
            ],
            "metadata": {},
            "nbformat": 4,
            "nbformat_minor": 5
        });
        let raw_ipynb = serde_json::to_string_pretty(&notebook).unwrap();
        let expected_sha = sha256_hex(raw_ipynb.as_bytes());

        let report = verify_reproducibility(
            &raw_ipynb,
            &cwd,
            &py,
            &test_env(),
            ReproducibilityOptions::default(),
        )
        .await
        .expect("reproducibility report");

        assert_eq!(report.verdict, ReproducibilityVerdict::FailedHiddenState);
        assert!(!report.safe_to_share);
        assert_eq!(report.first_failing_cell_index, Some(2));
        assert!(report
            .first_failing_cell_error
            .as_deref()
            .unwrap_or("")
            .contains("NameError"));
        assert_eq!(report.hidden_state_cells, vec![2]);
        assert!(report
            .out_of_order_issues
            .iter()
            .any(|i| matches!(i, ExecutionOrderIssue::ExecutionGap { cell_index: 2, .. })));

        // Cell 1 matched, cell 2 failed with hidden state, cell 3 was skipped after failure.
        assert_eq!(report.cells.len(), 3);
        assert_eq!(report.cells[0].status, CellReplayStatus::Matched);
        assert_eq!(report.cells[1].status, CellReplayStatus::Failed);
        assert!(report.cells[1].likely_hidden_state);
        assert_eq!(
            report.cells[2].status,
            CellReplayStatus::SkippedAfterFailure
        );

        // Original outputs and input notebook digest are strictly preserved.
        assert!(report.original_outputs_preserved);
        assert_eq!(report.original_notebook_sha256, expected_sha);
        assert_eq!(
            report.cells[1].original_outputs[0]["data"]["text/plain"],
            json!("30")
        );
        assert_eq!(
            report.cells[2].original_outputs[0]["data"]["text/plain"],
            json!("31")
        );
    }

    #[tokio::test]
    async fn out_of_order_forward_dependency_detected_and_clean_notebook_passes() {
        let Some(py) = find_python() else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().to_string_lossy().into_owned();

        // Out-of-order notebook: cell 0 uses `factor` defined in cell 1.
        let ooo_nb = json!({
            "cells": [
                {
                    "cell_type": "code",
                    "execution_count": 3,
                    "source": ["result = factor * 2\n", "result\n"],
                    "outputs": [
                        { "output_type": "execute_result", "execution_count": 3, "data": { "text/plain": "14" }, "metadata": {} }
                    ]
                },
                {
                    "cell_type": "code",
                    "execution_count": 2,
                    "source": ["factor = 7\n"],
                    "outputs": []
                }
            ],
            "metadata": {},
            "nbformat": 4,
            "nbformat_minor": 5
        })
        .to_string();

        let ooo_report = verify_reproducibility(
            &ooo_nb,
            &cwd,
            &py,
            &test_env(),
            ReproducibilityOptions::default(),
        )
        .await
        .expect("ooo report");
        assert_eq!(
            ooo_report.verdict,
            ReproducibilityVerdict::FailedHiddenState
        );
        assert_eq!(ooo_report.first_failing_cell_index, Some(0));
        assert!(ooo_report.cells[0]
            .hidden_state_reason
            .as_deref()
            .unwrap_or("")
            .contains("defined later in cell 1"));
        assert!(ooo_report
            .out_of_order_issues
            .iter()
            .any(|i| matches!(i, ExecutionOrderIssue::OutOfOrder { cell_index: 1, .. })));

        // Clean reproducible notebook passes top-to-bottom.
        let clean_nb = json!({
            "cells": [
                {
                    "cell_type": "code",
                    "execution_count": 1,
                    "source": ["factor = 7\n"],
                    "outputs": []
                },
                {
                    "cell_type": "code",
                    "execution_count": 2,
                    "source": ["result = factor * 2\n", "print(f'val={result}')\n", "result\n"],
                    "outputs": [
                        { "output_type": "stream", "name": "stdout", "text": ["val=14\n"] },
                        { "output_type": "execute_result", "execution_count": 2, "data": { "text/plain": "14" }, "metadata": {} }
                    ]
                }
            ],
            "metadata": {},
            "nbformat": 4,
            "nbformat_minor": 5
        })
        .to_string();

        let clean_report = verify_reproducibility(
            &clean_nb,
            &cwd,
            &py,
            &test_env(),
            ReproducibilityOptions {
                check_determinism_second_pass: true,
                ..ReproducibilityOptions::default()
            },
        )
        .await
        .expect("clean report");
        assert_eq!(clean_report.verdict, ReproducibilityVerdict::Reproducible);
        assert!(clean_report.safe_to_share);
        assert!(clean_report.first_failing_cell_index.is_none());
        assert!(clean_report.non_deterministic_cells.is_empty());
        assert!(clean_report.out_of_order_issues.is_empty());
    }

    #[tokio::test]
    async fn non_deterministic_cell_flagged_across_two_clean_passes_and_mock_factory() {
        use std::sync::atomic::{AtomicU32, Ordering};

        struct DriftingMockFactory {
            pass: AtomicU32,
        }
        struct DriftingMockSession {
            pass_num: u32,
            exec_count: u32,
        }
        impl CleanReplaySession for DriftingMockSession {
            fn execute_cell<'a>(
                &'a mut self,
                code: &'a str,
                _timeout: Duration,
            ) -> ReplayFuture<'a, ReplayCellOutput> {
                self.exec_count += 1;
                let count = self.exec_count;
                let text = if code.contains("uuid") {
                    format!("uuid-pass-{}\n", self.pass_num)
                } else {
                    "stable\n".to_string()
                };
                Box::pin(async move {
                    Ok(ReplayCellOutput {
                        execution_count: count,
                        status: "ok".into(),
                        outputs: vec![json!({
                            "output_type": "stream",
                            "name": "stdout",
                            "text": [text]
                        })],
                    })
                })
            }
        }
        impl CleanReplayFactory for DriftingMockFactory {
            type Session = DriftingMockSession;
            fn spawn_clean_session<'a>(&'a self) -> ReplayFuture<'a, Self::Session> {
                let pass_num = self.pass.fetch_add(1, Ordering::SeqCst) + 1;
                Box::pin(async move {
                    Ok(DriftingMockSession {
                        pass_num,
                        exec_count: 0,
                    })
                })
            }
        }

        let nb = json!({
            "cells": [
                { "cell_type": "code", "execution_count": 1, "source": ["print('stable')"], "outputs": [] },
                { "cell_type": "code", "execution_count": 2, "source": ["print(uuid.uuid4())"], "outputs": [] }
            ],
            "metadata": {},
            "nbformat": 4,
            "nbformat_minor": 5
        })
        .to_string();

        let factory = DriftingMockFactory {
            pass: AtomicU32::new(0),
        };
        let report = verify_reproducibility_with_factory(
            &nb,
            &factory,
            ReproducibilityOptions {
                check_determinism_second_pass: true,
                ..ReproducibilityOptions::default()
            },
        )
        .await
        .expect("drift report");

        assert_eq!(report.verdict, ReproducibilityVerdict::NonDeterministic);
        assert!(!report.safe_to_share);
        assert_eq!(report.non_deterministic_cells, vec![1]);
        assert_eq!(report.cells[0].status, CellReplayStatus::Matched);
        assert_eq!(report.cells[1].status, CellReplayStatus::OutputDrifted);
        assert!(report.cells[1]
            .output_diff_summary
            .as_deref()
            .unwrap_or("")
            .contains("Non-deterministic across two clean replays"));
    }

    #[test]
    fn execution_order_analysis_flags_out_of_order_gaps_duplicates_and_stale_unexecuted_outputs() {
        let nb = json!({
            "cells": [
                { "cell_type": "code", "execution_count": null, "source": ["x = 1"], "outputs": [{ "output_type": "stream", "name": "stdout", "text": ["old\n"] }] },
                { "cell_type": "code", "execution_count": 4, "source": ["y = 2"], "outputs": [] },
                { "cell_type": "code", "execution_count": 2, "source": ["z = 3"], "outputs": [] },
                { "cell_type": "code", "execution_count": 2, "source": ["w = 4"], "outputs": [] }
            ],
            "metadata": {},
            "nbformat": 4,
            "nbformat_minor": 5
        })
        .to_string();

        let issues = analyze_execution_order_from_ipynb(&nb).expect("issues");
        assert!(issues.iter().any(|i| matches!(
            i,
            ExecutionOrderIssue::UnexecutedCellWithOutputs { cell_index: 0 }
        )));
        assert!(issues.iter().any(|i| matches!(
            i,
            ExecutionOrderIssue::UnexecutedCellBeforeExecuted { cell_index: 0, .. }
        )));
        assert!(issues.iter().any(|i| matches!(
            i,
            ExecutionOrderIssue::ExecutionGap {
                cell_index: 1,
                execution_count: 4,
                expected_next: 1
            }
        )));
        assert!(issues.iter().any(|i| matches!(
            i,
            ExecutionOrderIssue::OutOfOrder {
                cell_index: 2,
                execution_count: 2,
                ..
            }
        )));
        assert!(issues.iter().any(|i| matches!(
            i,
            ExecutionOrderIssue::DuplicateExecutionCount {
                cell_index: 3,
                execution_count: 2
            }
        )));
    }
}
