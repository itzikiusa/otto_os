//! Focused Notebook diagnostics & hygiene (Pass 5):
//! - OT-17.20: Track cell dependencies invalidated by a changed notebook input
//! - OT-17.21: Preview embedded output size before saving a notebook
//! - OT-17.22: Let users strip selected outputs before committing
//! - OT-17.23: Display active kernel ownership and memory pressure

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

// ---------------------------------------------------------------------------
// OT-17.20: Track cell dependencies invalidated by a changed notebook input
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellSymbolDependency {
    pub cell_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_id: Option<String>,
    pub defines: Vec<String>,
    pub references: Vec<String>,
    pub depends_on_cells: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvalidatedCellEntry {
    pub cell_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_id: Option<String>,
    pub invalidated_by_cell: usize,
    pub via_symbols: Vec<String>,
    pub depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotebookInvalidationReport {
    pub changed_cell_index: usize,
    pub changed_symbols: Vec<String>,
    pub invalidated_cells: Vec<InvalidatedCellEntry>,
    pub graph: Vec<CellSymbolDependency>,
}

/// Build the code-cell symbol dependency graph from an `.ipynb` JSON document.
pub fn analyze_notebook_cell_dependencies(raw_ipynb: &str) -> Result<Vec<CellSymbolDependency>> {
    let parsed: Value = serde_json::from_str(raw_ipynb)
        .map_err(|e| Error::Invalid(format!("invalid .ipynb JSON: {e}")))?;
    let cells = parsed
        .get("cells")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Invalid(".ipynb missing 'cells' array".into()))?;

    let mut last_def_cell: BTreeMap<String, usize> = BTreeMap::new();
    let mut deps = Vec::new();

    for (idx, cell) in cells.iter().enumerate() {
        if cell.get("cell_type").and_then(Value::as_str) != Some("code") {
            continue;
        }
        let source = extract_cell_source(cell);
        let cell_id = cell.get("id").and_then(Value::as_str).map(str::to_string);
        let (defines, refs) = extract_cell_defines_and_refs(&source);

        let mut upstream = BTreeSet::new();
        for sym in &refs {
            if let Some(&def_idx) = last_def_cell.get(sym) {
                if def_idx != idx {
                    upstream.insert(def_idx);
                }
            }
        }

        for sym in &defines {
            last_def_cell.insert(sym.clone(), idx);
        }

        deps.push(CellSymbolDependency {
            cell_index: idx,
            cell_id,
            defines: defines.into_iter().collect(),
            references: refs.into_iter().collect(),
            depends_on_cells: upstream.into_iter().collect(),
        });
    }

    Ok(deps)
}

/// Compute all downstream cells invalidated when `changed_cell_index` is edited.
pub fn find_invalidated_notebook_cells(
    raw_ipynb: &str,
    changed_cell_index: usize,
) -> Result<NotebookInvalidationReport> {
    let graph = analyze_notebook_cell_dependencies(raw_ipynb)?;
    let by_idx: BTreeMap<usize, &CellSymbolDependency> =
        graph.iter().map(|c| (c.cell_index, c)).collect();

    let changed_symbols = by_idx
        .get(&changed_cell_index)
        .map(|c| c.defines.clone())
        .unwrap_or_default();

    let mut invalidated = Vec::new();
    let mut visited: BTreeSet<usize> = BTreeSet::new();
    visited.insert(changed_cell_index);

    let mut queue: VecDeque<(usize, usize)> = VecDeque::new();
    queue.push_back((changed_cell_index, 0));

    while let Some((src_idx, depth)) = queue.pop_front() {
        let src_defs: BTreeSet<&str> = by_idx
            .get(&src_idx)
            .map(|c| c.defines.iter().map(String::as_str).collect())
            .unwrap_or_default();

        for node in &graph {
            if node.cell_index <= src_idx || visited.contains(&node.cell_index) {
                continue;
            }
            if !node.depends_on_cells.contains(&src_idx) {
                continue;
            }
            let via_symbols: Vec<String> = node
                .references
                .iter()
                .filter(|r| src_defs.contains(r.as_str()))
                .cloned()
                .collect();
            visited.insert(node.cell_index);
            invalidated.push(InvalidatedCellEntry {
                cell_index: node.cell_index,
                cell_id: node.cell_id.clone(),
                invalidated_by_cell: src_idx,
                via_symbols,
                depth: depth + 1,
            });
            queue.push_back((node.cell_index, depth + 1));
        }
    }

    invalidated.sort_by_key(|e| e.cell_index);

    Ok(NotebookInvalidationReport {
        changed_cell_index,
        changed_symbols,
        invalidated_cells: invalidated,
        graph,
    })
}

// ---------------------------------------------------------------------------
// OT-17.21: Preview embedded output size before saving a notebook
// ---------------------------------------------------------------------------

pub const DEFAULT_OVERSIZED_CELL_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputBloatRisk {
    Low,
    Moderate,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellOutputSizeEntry {
    pub cell_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_id: Option<String>,
    pub output_count: usize,
    pub output_bytes: usize,
    pub mime_bytes: BTreeMap<String, usize>,
    pub exceeds_threshold: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotebookOutputSizePreview {
    pub total_notebook_bytes: usize,
    pub total_output_bytes: usize,
    pub output_share_pct: u8,
    pub threshold_bytes: usize,
    pub bloat_risk: OutputBloatRisk,
    pub mime_totals: BTreeMap<String, usize>,
    pub oversized_cell_indices: Vec<usize>,
    pub cells: Vec<CellOutputSizeEntry>,
    pub summary: String,
}

/// Inspect an `.ipynb` payload before saving and compute exact embedded output byte sizes.
pub fn preview_embedded_output_size(
    raw_ipynb: &str,
    oversized_threshold_bytes: usize,
) -> Result<NotebookOutputSizePreview> {
    let parsed: Value = serde_json::from_str(raw_ipynb)
        .map_err(|e| Error::Invalid(format!("invalid .ipynb JSON: {e}")))?;
    let cells = parsed
        .get("cells")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Invalid(".ipynb missing 'cells' array".into()))?;

    let threshold = if oversized_threshold_bytes == 0 {
        DEFAULT_OVERSIZED_CELL_BYTES
    } else {
        oversized_threshold_bytes
    };

    let total_notebook_bytes = raw_ipynb.len();
    let mut total_output_bytes = 0usize;
    let mut mime_totals: BTreeMap<String, usize> = BTreeMap::new();
    let mut oversized_cell_indices = Vec::new();
    let mut cell_entries = Vec::new();

    for (idx, cell) in cells.iter().enumerate() {
        let Some(outputs) = cell.get("outputs").and_then(Value::as_array) else {
            continue;
        };
        if outputs.is_empty() {
            continue;
        }
        let cell_id = cell.get("id").and_then(Value::as_str).map(str::to_string);
        let mut cell_bytes = 0usize;
        let mut cell_mimes: BTreeMap<String, usize> = BTreeMap::new();

        for out in outputs {
            let out_bytes = serde_json::to_string(out).map(|s| s.len()).unwrap_or(0);
            cell_bytes += out_bytes;
            if let Some(data) = out.get("data").and_then(Value::as_object) {
                for (mime, payload) in data {
                    let b = serde_json::to_string(payload).map(|s| s.len()).unwrap_or(0);
                    *cell_mimes.entry(mime.clone()).or_default() += b;
                    *mime_totals.entry(mime.clone()).or_default() += b;
                }
            } else {
                let kind = out
                    .get("output_type")
                    .and_then(Value::as_str)
                    .unwrap_or("other")
                    .to_string();
                *cell_mimes.entry(kind.clone()).or_default() += out_bytes;
                *mime_totals.entry(kind).or_default() += out_bytes;
            }
        }

        total_output_bytes += cell_bytes;
        let exceeds = cell_bytes >= threshold;
        if exceeds {
            oversized_cell_indices.push(idx);
        }
        cell_entries.push(CellOutputSizeEntry {
            cell_index: idx,
            cell_id,
            output_count: outputs.len(),
            output_bytes: cell_bytes,
            mime_bytes: cell_mimes,
            exceeds_threshold: exceeds,
        });
    }

    let output_share_pct = total_output_bytes
        .saturating_mul(100)
        .checked_div(total_notebook_bytes)
        .unwrap_or(0)
        .min(100) as u8;

    let bloat_risk = if total_output_bytes >= threshold * 2 || !oversized_cell_indices.is_empty() {
        OutputBloatRisk::High
    } else if total_output_bytes >= threshold / 4 || output_share_pct >= 50 {
        OutputBloatRisk::Moderate
    } else {
        OutputBloatRisk::Low
    };

    let summary = format!(
        "Embedded outputs use {} bytes ({}% of {} total bytes); {} cell(s) exceed the {} byte threshold.",
        total_output_bytes,
        output_share_pct,
        total_notebook_bytes,
        oversized_cell_indices.len(),
        threshold
    );

    Ok(NotebookOutputSizePreview {
        total_notebook_bytes,
        total_output_bytes,
        output_share_pct,
        threshold_bytes: threshold,
        bloat_risk,
        mime_totals,
        oversized_cell_indices,
        cells: cell_entries,
        summary,
    })
}

// ---------------------------------------------------------------------------
// OT-17.22: Let users strip selected outputs before committing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputStripSelection {
    /// Specific cell indices whose outputs should be stripped. Empty means all cells
    /// when `mime_types` or `min_output_bytes` is specified.
    #[serde(default)]
    pub cell_indices: BTreeSet<usize>,
    /// Optional MIME types to strip (e.g. `image/png`, `text/html`). When empty,
    /// all outputs in the selected cells are stripped.
    #[serde(default)]
    pub mime_types: BTreeSet<String>,
    /// Optional minimum output payload size in bytes to strip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_output_bytes: Option<usize>,
    /// Also clear `execution_count` on fully stripped cells.
    #[serde(default)]
    pub clear_execution_counts: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotebookOutputStripResult {
    pub cleaned_ipynb: String,
    pub original_bytes: usize,
    pub cleaned_bytes: usize,
    pub bytes_saved: usize,
    pub stripped_cell_indices: Vec<usize>,
    pub stripped_output_items: usize,
    pub preserved_output_items: usize,
}

/// Selectively strip chosen outputs from an `.ipynb` document before committing,
/// returning a new cleaned JSON string without mutating the original document.
pub fn strip_selected_notebook_outputs(
    raw_ipynb: &str,
    selection: &OutputStripSelection,
) -> Result<NotebookOutputStripResult> {
    let mut parsed: Value = serde_json::from_str(raw_ipynb)
        .map_err(|e| Error::Invalid(format!("invalid .ipynb JSON: {e}")))?;
    let cells = parsed
        .get_mut("cells")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| Error::Invalid(".ipynb missing 'cells' array".into()))?;

    let original_bytes = raw_ipynb.len();
    let mut stripped_cell_indices = Vec::new();
    let mut stripped_output_items = 0usize;
    let mut preserved_output_items = 0usize;

    let filter_all_cells = selection.cell_indices.is_empty()
        && (!selection.mime_types.is_empty() || selection.min_output_bytes.is_some());

    for (idx, cell) in cells.iter_mut().enumerate() {
        let selected_cell = filter_all_cells || selection.cell_indices.contains(&idx);
        let Some(outputs) = cell.get_mut("outputs").and_then(Value::as_array_mut) else {
            continue;
        };
        if !selected_cell {
            preserved_output_items += outputs.len();
            continue;
        }

        let mut cell_modified = false;
        let mut kept = Vec::with_capacity(outputs.len());

        for mut out in outputs.drain(..) {
            let out_bytes = serde_json::to_string(&out).map(|s| s.len()).unwrap_or(0);
            let meets_size = selection
                .min_output_bytes
                .is_none_or(|min_b| out_bytes >= min_b);

            if selection.mime_types.is_empty() {
                if meets_size {
                    stripped_output_items += 1;
                    cell_modified = true;
                } else {
                    preserved_output_items += 1;
                    kept.push(out);
                }
            } else if let Some(data_obj) = out.get_mut("data").and_then(Value::as_object_mut) {
                let mut removed_any = false;
                if meets_size {
                    for mime in &selection.mime_types {
                        if data_obj.remove(mime).is_some() {
                            removed_any = true;
                        }
                    }
                }
                if removed_any {
                    cell_modified = true;
                    if data_obj.is_empty() {
                        stripped_output_items += 1;
                    } else {
                        preserved_output_items += 1;
                        kept.push(out);
                    }
                } else {
                    preserved_output_items += 1;
                    kept.push(out);
                }
            } else {
                let kind = out
                    .get("output_type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if meets_size && selection.mime_types.contains(&kind) {
                    stripped_output_items += 1;
                    cell_modified = true;
                } else {
                    preserved_output_items += 1;
                    kept.push(out);
                }
            }
        }

        let fully_empty = kept.is_empty();
        *outputs = kept;

        if cell_modified {
            stripped_cell_indices.push(idx);
            if selection.clear_execution_counts && fully_empty {
                if let Some(obj) = cell.as_object_mut() {
                    obj.insert("execution_count".into(), Value::Null);
                }
            }
        }
    }

    let cleaned_ipynb = serde_json::to_string_pretty(&parsed)
        .map_err(|e| Error::Internal(format!("serialize stripped notebook: {e}")))?;
    let cleaned_bytes = cleaned_ipynb.len();

    Ok(NotebookOutputStripResult {
        cleaned_ipynb,
        original_bytes,
        cleaned_bytes,
        bytes_saved: original_bytes.saturating_sub(cleaned_bytes),
        stripped_cell_indices,
        stripped_output_items,
        preserved_output_items,
    })
}

// ---------------------------------------------------------------------------
// OT-17.23: Display active kernel ownership and memory pressure
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelMemoryPressureLevel {
    Normal,
    Elevated,
    High,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveKernelOwnershipInput {
    pub kernel_id: String,
    pub owner: String,
    pub project_key: String,
    pub notebook_path: String,
    pub config_id: String,
    pub config_name: String,
    pub language: String,
    pub interpreter: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub rss_bytes: u64,
    pub idle_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveKernelOwnershipRow {
    pub kernel_id: String,
    pub owner: String,
    pub project_key: String,
    pub notebook_path: String,
    pub config_id: String,
    pub config_name: String,
    pub language: String,
    pub interpreter: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub rss_bytes: u64,
    pub share_of_budget_pct: u8,
    pub idle_secs: u64,
    pub eviction_candidate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelOwnershipPressureReport {
    pub total_kernels: usize,
    pub max_kernels: usize,
    pub total_rss_bytes: u64,
    pub memory_budget_bytes: u64,
    pub utilization_pct: u8,
    pub pressure_level: KernelMemoryPressureLevel,
    pub kernels: Vec<ActiveKernelOwnershipRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_action: Option<String>,
}

/// Summarize active kernel ownership, memory share, and pressure level across open notebooks.
pub fn summarize_kernel_ownership_and_pressure(
    active_kernels: &[ActiveKernelOwnershipInput],
    memory_budget_bytes: u64,
    max_kernels: usize,
) -> KernelOwnershipPressureReport {
    let budget = memory_budget_bytes.max(1);
    let total_rss_bytes: u64 = active_kernels.iter().map(|k| k.rss_bytes).sum();
    let utilization_pct = ((total_rss_bytes.saturating_mul(100)) / budget).min(100) as u8;
    let slot_pressure = active_kernels.len() >= max_kernels;

    let pressure_level = if utilization_pct >= 90 || slot_pressure {
        KernelMemoryPressureLevel::Critical
    } else if utilization_pct >= 75 {
        KernelMemoryPressureLevel::High
    } else if utilization_pct >= 50 {
        KernelMemoryPressureLevel::Elevated
    } else {
        KernelMemoryPressureLevel::Normal
    };

    // Rank oldest idle kernel as eviction candidate when pressure is Elevated or worse.
    // Match by composite (kernel_id, owner, project_key, notebook_path) so two notebooks
    // sharing a kernelspec never collide (OT-17.23).
    let eviction_key = if pressure_level != KernelMemoryPressureLevel::Normal {
        active_kernels
            .iter()
            .filter(|k| k.state == "idle")
            .max_by_key(|k| (k.idle_secs, k.rss_bytes))
            .map(|k| {
                (
                    k.kernel_id.clone(),
                    k.owner.clone(),
                    k.project_key.clone(),
                    k.notebook_path.clone(),
                )
            })
    } else {
        None
    };

    let mut rows: Vec<ActiveKernelOwnershipRow> = active_kernels
        .iter()
        .map(|k| {
            let is_evict = eviction_key.as_ref().is_some_and(|ek| {
                ek.0 == k.kernel_id
                    && ek.1 == k.owner
                    && ek.2 == k.project_key
                    && ek.3 == k.notebook_path
            });
            ActiveKernelOwnershipRow {
                kernel_id: k.kernel_id.clone(),
                owner: k.owner.clone(),
                project_key: k.project_key.clone(),
                notebook_path: k.notebook_path.clone(),
                config_id: k.config_id.clone(),
                config_name: k.config_name.clone(),
                language: k.language.clone(),
                interpreter: k.interpreter.clone(),
                state: k.state.clone(),
                pid: k.pid,
                rss_bytes: k.rss_bytes,
                share_of_budget_pct: ((k.rss_bytes.saturating_mul(100)) / budget).min(100) as u8,
                idle_secs: k.idle_secs,
                eviction_candidate: is_evict,
            }
        })
        .collect();

    rows.sort_by_key(|row| std::cmp::Reverse(row.rss_bytes));

    let recommended_action = match pressure_level {
        KernelMemoryPressureLevel::Normal => None,
        KernelMemoryPressureLevel::Elevated => {
            Some("Memory usage is elevated; consider shutting down idle notebook kernels.".into())
        }
        KernelMemoryPressureLevel::High | KernelMemoryPressureLevel::Critical => {
            if let Some(evict) = rows.iter().find(|r| r.eviction_candidate) {
                Some(format!(
                    "Memory pressure is {:?}: shut down idle kernel '{}' ({}, owned by {}) to reclaim {} MiB.",
                    pressure_level,
                    evict.notebook_path,
                    evict.config_name,
                    evict.owner,
                    evict.rss_bytes / (1024 * 1024)
                ))
            } else {
                Some(format!(
                    "Memory pressure is {:?} ({}% of budget across {} active kernels).",
                    pressure_level,
                    utilization_pct,
                    active_kernels.len()
                ))
            }
        }
    };

    KernelOwnershipPressureReport {
        total_kernels: active_kernels.len(),
        max_kernels,
        total_rss_bytes,
        memory_budget_bytes: budget,
        utilization_pct,
        pressure_level,
        kernels: rows,
        recommended_action,
    }
}

// ---------------------------------------------------------------------------
// Python Symbol Extraction Helpers
// ---------------------------------------------------------------------------

fn extract_cell_source(cell: &Value) -> String {
    match cell.get("source") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_str).collect::<String>(),
        _ => String::new(),
    }
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_python_keyword_or_builtin(s: &str) -> bool {
    matches!(
        s,
        "False"
            | "None"
            | "True"
            | "and"
            | "as"
            | "assert"
            | "async"
            | "await"
            | "break"
            | "class"
            | "continue"
            | "def"
            | "del"
            | "elif"
            | "else"
            | "except"
            | "finally"
            | "for"
            | "from"
            | "global"
            | "if"
            | "import"
            | "in"
            | "is"
            | "lambda"
            | "nonlocal"
            | "not"
            | "or"
            | "pass"
            | "raise"
            | "return"
            | "try"
            | "while"
            | "with"
            | "yield"
            | "print"
            | "len"
            | "range"
            | "sum"
            | "min"
            | "max"
            | "int"
            | "float"
            | "str"
            | "list"
            | "dict"
            | "set"
            | "tuple"
            | "bool"
            | "enumerate"
            | "zip"
            | "open"
    )
}

/// Strip Python string literals from a code line while preserving `{expr}`
/// interpolations inside f-strings (`f'...'`, `F"..."`, `rf'...'`, `fr"..."`).
fn strip_python_strings_preserving_fstring_exprs(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    let mut cleaned = String::with_capacity(code.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\'' || ch == '"' {
            // Check string prefix letters immediately before the quote (e.g., f, F, rf, fr, br).
            let mut is_fstring = false;
            let mut p = i;
            while p > 0 && chars[p - 1].is_ascii_alphabetic() {
                p -= 1;
            }
            let prefix_ok =
                p == 0 || !(chars[p - 1].is_ascii_alphanumeric() || chars[p - 1] == '_');
            if prefix_ok && p < i {
                for &pc in &chars[p..i] {
                    if pc == 'f' || pc == 'F' {
                        is_fstring = true;
                        break;
                    }
                }
            }
            let quote = ch;
            // Handle triple quotes `'''` / `"""`.
            let triple = i + 2 < chars.len() && chars[i + 1] == quote && chars[i + 2] == quote;
            i += if triple { 3 } else { 1 };
            cleaned.push(' ');
            let mut prev_bs = false;
            let mut brace_depth = 0usize;
            let mut in_format_spec = false;
            while i < chars.len() {
                let c = chars[i];
                if brace_depth == 0 {
                    if triple
                        && !prev_bs
                        && i + 2 < chars.len()
                        && chars[i] == quote
                        && chars[i + 1] == quote
                        && chars[i + 2] == quote
                    {
                        i += 3;
                        break;
                    }
                    if !triple && c == quote && !prev_bs {
                        i += 1;
                        break;
                    }
                    if is_fstring && !prev_bs && c == '{' {
                        if i + 1 < chars.len() && chars[i + 1] == '{' {
                            i += 2;
                            prev_bs = false;
                            continue;
                        }
                        brace_depth = 1;
                        in_format_spec = false;
                        cleaned.push(' ');
                        i += 1;
                        prev_bs = false;
                        continue;
                    }
                    prev_bs = c == '\\' && !prev_bs;
                    i += 1;
                } else {
                    if c == '{' {
                        brace_depth += 1;
                        if !in_format_spec {
                            cleaned.push(' ');
                        }
                    } else if c == '}' {
                        brace_depth -= 1;
                        if brace_depth == 0 {
                            in_format_spec = false;
                        }
                        cleaned.push(' ');
                    } else if c == ':' && brace_depth == 1 {
                        in_format_spec = true;
                        cleaned.push(' ');
                    } else if !in_format_spec {
                        cleaned.push(c);
                    }
                    i += 1;
                }
            }
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
            i += 1;
        }
    }
    cleaned
}

fn collect_idents_from_expr(
    expr: &str,
    locally_defined: &BTreeSet<String>,
    refs: &mut BTreeSet<String>,
) {
    let cleaned = strip_python_strings_preserving_fstring_exprs(expr);
    let mut token = String::new();
    let mut prev_non_ident: Option<char> = None;
    for ch in cleaned.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            token.push(ch);
        } else {
            if !token.is_empty() {
                if prev_non_ident != Some('.')
                    && is_ident(&token)
                    && !is_python_keyword_or_builtin(&token)
                    && !locally_defined.contains(&token)
                {
                    refs.insert(token.clone());
                }
                token.clear();
            }
            prev_non_ident = Some(ch);
        }
    }
    if !token.is_empty()
        && prev_non_ident != Some('.')
        && is_ident(&token)
        && !is_python_keyword_or_builtin(&token)
        && !locally_defined.contains(&token)
    {
        refs.insert(token);
    }
}

fn parse_assignment_targets(lhs: &str) -> Vec<String> {
    let lhs_clean = lhs.split(':').next().unwrap_or(lhs);
    let mut out = Vec::new();
    for target in lhs_clean.split(',') {
        let t = target.trim().trim_matches(|c| c == '(' || c == ')');
        if is_ident(t) {
            out.push(t.to_string());
        }
    }
    out
}

/// Find top-level assignment operator (`=` or augmented `+=`, `-=`, etc.) outside
/// brackets/quotes, returning `(lhs, rhs, is_augmented)`.
fn split_assignment(line: &str) -> Option<(&str, &str, bool)> {
    let bytes = line.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut prev_bs = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q && !prev_bs {
                quote = None;
            }
            prev_bs = b == b'\\' && !prev_bs;
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'=' if depth == 0 => {
                let next_eq = bytes.get(i + 1) == Some(&b'=');
                let prev = if i > 0 { Some(bytes[i - 1]) } else { None };
                if next_eq || matches!(prev, Some(b'!' | b'<' | b'>' | b'=')) {
                    i += 1;
                    continue;
                }
                // Check augmented assignment operators (+=, -=, *=, /=, //=, %=, **=, &=, |=, ^=, >>=, <<=, @=).
                let aug_start = if matches!(
                    prev,
                    Some(b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^' | b'@')
                ) {
                    if i >= 2 && bytes[i - 2] == bytes[i - 1] && matches!(prev, Some(b'*' | b'/')) {
                        Some(i - 2)
                    } else {
                        Some(i - 1)
                    }
                } else if i >= 2
                    && ((bytes[i - 2] == b'<' && bytes[i - 1] == b'<')
                        || (bytes[i - 2] == b'>' && bytes[i - 1] == b'>'))
                {
                    Some(i - 2)
                } else {
                    None
                };
                if let Some(start) = aug_start {
                    return Some((&line[..start], &line[i + 1..], true));
                }
                return Some((&line[..i], &line[i + 1..], false));
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Extract defined and externally-referenced symbols in a single statement-ordered pass
/// so reads before assignment (e.g. `x = x + 1` or `x += 1`) still register an external
/// dependency on `x` from earlier cells.
fn extract_cell_defines_and_refs(source: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut defines = BTreeSet::new();
    let mut locally_defined = BTreeSet::new();
    let mut refs = BTreeSet::new();

    for raw in source.lines() {
        let is_indented = raw.starts_with(' ') || raw.starts_with('\t');
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if is_indented {
            collect_idents_from_expr(line, &locally_defined, &mut refs);
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("def ")
            .or_else(|| line.strip_prefix("async def "))
            .or_else(|| line.strip_prefix("class "))
        {
            if let Some(name) = rest.split(['(', ':', ' ']).next() {
                if is_ident(name) {
                    if let Some(paren_start) = rest.find('(') {
                        if let Some(paren_end) = rest.rfind(')') {
                            if paren_end > paren_start {
                                let inner = &rest[paren_start + 1..paren_end];
                                // For class bases or default parameter values, scan external refs.
                                if line.starts_with("class ") {
                                    collect_idents_from_expr(inner, &locally_defined, &mut refs);
                                }
                            }
                        }
                    }
                    defines.insert(name.to_string());
                    locally_defined.insert(name.to_string());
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
                if is_ident(bound) {
                    defines.insert(bound.to_string());
                    locally_defined.insert(bound.to_string());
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
                    if is_ident(bound) {
                        defines.insert(bound.to_string());
                        locally_defined.insert(bound.to_string());
                    }
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("for ") {
            if let Some((lhs, iter_rest)) = rest.split_once(" in ") {
                let iterable = iter_rest.trim_end_matches(':');
                collect_idents_from_expr(iterable, &locally_defined, &mut refs);
                for target in parse_assignment_targets(lhs) {
                    defines.insert(target.clone());
                    locally_defined.insert(target);
                }
                continue;
            }
        }
        if let Some((lhs, rhs, is_augmented)) = split_assignment(line) {
            // Read RHS (and LHS for augmented assignments like `x += 1` or subscript/attr targets)
            // BEFORE binding the LHS targets so `x = x + 1` records `x` as an external read.
            if is_augmented {
                collect_idents_from_expr(lhs, &locally_defined, &mut refs);
            }
            collect_idents_from_expr(rhs, &locally_defined, &mut refs);
            let targets = parse_assignment_targets(lhs);
            if targets.is_empty() && !is_augmented {
                collect_idents_from_expr(lhs, &locally_defined, &mut refs);
            }
            for t in targets {
                defines.insert(t.clone());
                locally_defined.insert(t);
            }
            continue;
        }
        collect_idents_from_expr(line, &locally_defined, &mut refs);
    }

    (defines, refs)
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ot_17_20_tracks_transitively_invalidated_notebook_cells() {
        let nb = json!({
            "cells": [
                { "cell_type": "code", "id": "c0", "source": "threshold = 0.75\n", "outputs": [] },
                { "cell_type": "code", "id": "c1", "source": "filtered = threshold * 2\n", "outputs": [] },
                { "cell_type": "code", "id": "c2", "source": "report = f'val={filtered}'\nprint(report)\n", "outputs": [] },
                { "cell_type": "code", "id": "c3", "source": "independent = 123\n", "outputs": [] }
            ]
        })
        .to_string();

        let rep = find_invalidated_notebook_cells(&nb, 0).unwrap();
        assert_eq!(rep.changed_symbols, vec!["threshold"]);
        let idxs: Vec<usize> = rep.invalidated_cells.iter().map(|c| c.cell_index).collect();
        assert_eq!(idxs, vec![1, 2]);
        assert_eq!(rep.invalidated_cells[0].via_symbols, vec!["threshold"]);
        assert_eq!(rep.invalidated_cells[1].depth, 2);
    }

    #[test]
    fn ot_17_20_handles_reads_before_assignment_and_unrelated_cell() {
        let nb = json!({
            "cells": [
                { "cell_type": "code", "id": "c0", "source": "x = 1\n", "outputs": [] },
                { "cell_type": "code", "id": "c1", "source": "x = x + 1\n", "outputs": [] },
                { "cell_type": "code", "id": "c2", "source": "print(x)\n", "outputs": [] },
                { "cell_type": "code", "id": "c3", "source": "unrelated = 42\n", "outputs": [] }
            ]
        })
        .to_string();

        let rep = find_invalidated_notebook_cells(&nb, 0).unwrap();
        let idxs: Vec<usize> = rep.invalidated_cells.iter().map(|c| c.cell_index).collect();
        assert_eq!(idxs, vec![1, 2]);
        assert_eq!(rep.invalidated_cells[0].via_symbols, vec!["x"]);
        assert_eq!(rep.invalidated_cells[1].depth, 2);
    }

    #[test]
    fn ot_17_21_measures_utf8_bytes_for_multibyte_stream_outputs() {
        let cjk = "中".repeat(200_000);
        let nb = json!({
            "cells": [
                {
                    "cell_type": "code",
                    "id": "cjk",
                    "source": "print('中' * 200000)",
                    "outputs": [
                        { "output_type": "stream", "name": "stdout", "text": cjk }
                    ]
                }
            ]
        })
        .to_string();

        let preview = preview_embedded_output_size(&nb, DEFAULT_OVERSIZED_CELL_BYTES).unwrap();
        assert!(preview.total_output_bytes > DEFAULT_OVERSIZED_CELL_BYTES);
        assert_eq!(preview.bloat_risk, OutputBloatRisk::High);
        assert_eq!(preview.oversized_cell_indices, vec![0]);
    }

    #[test]
    fn ot_17_21_and_17_22_preview_size_and_strip_selected_outputs() {
        let huge_png = "A".repeat(4096);
        let nb = json!({
            "cells": [
                {
                    "cell_type": "code",
                    "id": "plot",
                    "execution_count": 3,
                    "source": "plot()",
                    "outputs": [
                        {
                            "output_type": "display_data",
                            "data": {
                                "image/png": huge_png,
                                "text/plain": "<Figure>"
                            }
                        }
                    ]
                },
                {
                    "cell_type": "code",
                    "id": "summary",
                    "execution_count": 4,
                    "source": "print('ok')",
                    "outputs": [
                        { "output_type": "stream", "name": "stdout", "text": "ok\n" }
                    ]
                }
            ]
        })
        .to_string();

        let preview = preview_embedded_output_size(&nb, 2048).unwrap();
        assert_eq!(preview.bloat_risk, OutputBloatRisk::High);
        assert_eq!(preview.oversized_cell_indices, vec![0]);
        assert!(preview.mime_totals.get("image/png").copied().unwrap_or(0) >= 4096);

        let stripped = strip_selected_notebook_outputs(
            &nb,
            &OutputStripSelection {
                cell_indices: BTreeSet::from([0]),
                mime_types: BTreeSet::from(["image/png".into()]),
                min_output_bytes: None,
                clear_execution_counts: false,
            },
        )
        .unwrap();
        assert!(stripped.bytes_saved > 3500);
        assert!(!stripped.cleaned_ipynb.contains("AAAA"));
        assert!(stripped.cleaned_ipynb.contains("<Figure>"));
        assert!(stripped.cleaned_ipynb.contains("ok\\n"));
    }

    #[test]
    fn ot_17_23_displays_active_kernel_ownership_and_memory_pressure() {
        let kernels = vec![
            ActiveKernelOwnershipInput {
                kernel_id: "k1".into(),
                owner: "alice".into(),
                project_key: "ml-lab".into(),
                notebook_path: "train.ipynb".into(),
                config_id: "cfg-py312".into(),
                config_name: "PyTorch 3.12".into(),
                language: "python".into(),
                interpreter: "/venv/bin/python".into(),
                state: "busy".into(),
                pid: Some(21001),
                rss_bytes: 3 * 1024 * 1024 * 1024,
                idle_secs: 0,
            },
            ActiveKernelOwnershipInput {
                kernel_id: "k2".into(),
                owner: "alice".into(),
                project_key: "ml-lab".into(),
                notebook_path: "eda.ipynb".into(),
                config_id: "cfg-py312".into(),
                config_name: "PyTorch 3.12".into(),
                language: "python".into(),
                interpreter: "/venv/bin/python".into(),
                state: "idle".into(),
                pid: Some(21002),
                rss_bytes: 1024 * 1024 * 1024,
                idle_secs: 900,
            },
        ];
        let report = summarize_kernel_ownership_and_pressure(&kernels, 4 * 1024 * 1024 * 1024, 12);
        assert_eq!(report.pressure_level, KernelMemoryPressureLevel::Critical);
        assert_eq!(report.utilization_pct, 100);
        let evict = report
            .kernels
            .iter()
            .find(|k| k.eviction_candidate)
            .unwrap();
        assert_eq!(evict.kernel_id, "k2");
        assert!(report.recommended_action.is_some());
    }

    #[test]
    fn ot_17_23_two_notebooks_sharing_kernelspec_do_not_collide() {
        let kernels = vec![
            ActiveKernelOwnershipInput {
                kernel_id: "python3".into(),
                owner: "alice".into(),
                project_key: "ml-lab".into(),
                notebook_path: "a.ipynb".into(),
                config_id: "python3".into(),
                config_name: "Python 3 (ipykernel)".into(),
                language: "python".into(),
                interpreter: "Python 3 (ipykernel)".into(),
                state: "idle".into(),
                pid: Some(31001),
                rss_bytes: 2 * 1024 * 1024 * 1024,
                idle_secs: 10,
            },
            ActiveKernelOwnershipInput {
                kernel_id: "python3".into(),
                owner: "alice".into(),
                project_key: "ml-lab".into(),
                notebook_path: "b.ipynb".into(),
                config_id: "python3".into(),
                config_name: "Python 3 (ipykernel)".into(),
                language: "python".into(),
                interpreter: "Python 3 (ipykernel)".into(),
                state: "idle".into(),
                pid: Some(31002),
                rss_bytes: 2 * 1024 * 1024 * 1024,
                idle_secs: 600,
            },
        ];
        let report = summarize_kernel_ownership_and_pressure(&kernels, 4 * 1024 * 1024 * 1024, 12);
        let evicts: Vec<_> = report
            .kernels
            .iter()
            .filter(|k| k.eviction_candidate)
            .collect();
        assert_eq!(
            evicts.len(),
            1,
            "only the older idle notebook kernel should be flagged for eviction"
        );
        assert_eq!(evicts[0].notebook_path, "b.ipynb");
    }
}
