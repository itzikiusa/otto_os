//! Per-task integration journal (OT-06.03) and cross-task semantic conflict
//! detection & joint staging (OT-06.02).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use chrono::Utc;
use otto_core::{Error, Id, Result};

use crate::token_opt::{apply_patch, blobs, git, is_owned, prepare_worktree, tree};
use crate::types::{
    IntegrationRecoveryReport, SemanticOverlap, TaskIntegrationRecord, TaskIntegrationState,
};

/// Checkpoint key storing the ordered per-task integration boundary journal.
pub(crate) const INTEGRATION_JOURNAL: &str = "integration-journal";
/// Checkpoint key storing recorded cross-task semantic verification reports.
pub(crate) const SEMANTIC_CONFLICTS_KEY: &str = "semantic-conflicts";

/// Verify worktree ownership and return `(worker_end_tree, changed_paths)`.
pub(crate) async fn inspect_worker_slice(
    worker: &Path,
    base: &str,
    owned_paths: &[String],
) -> Result<(String, Vec<String>)> {
    let end = tree(worker).await?;
    let changed = git(
        worker,
        &[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            base,
            &end,
            "--",
        ],
    )
    .await?;
    let changed = std::str::from_utf8(&changed).map_err(|_| {
        Error::Conflict("worktree contains a changed path that is not UTF-8".into())
    })?;
    let mut paths_changed = Vec::new();
    for path in changed.split_terminator('\0') {
        if !is_owned(path, owned_paths) {
            return Err(Error::Conflict(format!(
                "worktree changed unowned path '{path}'"
            )));
        }
        paths_changed.push(path.to_string());
    }
    Ok((end, paths_changed))
}

/// Build the Phase-1 WAL (`InFlight`) integration boundary record before
/// mutating the live checkout.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn plan_integration_record(
    root: &Path,
    worker: &Path,
    seq: usize,
    task_id: Id,
    task_title: String,
    step_key: String,
    attempt_key: String,
    repo_rel: String,
    worker_base_tree: String,
    worker_end_tree: String,
    paths: Vec<String>,
) -> Result<TaskIntegrationRecord> {
    let pre_tree = tree(root).await?;
    let (before_map, after_map) = tokio::try_join!(
        blobs(root, &pre_tree, &paths),
        blobs(worker, &worker_end_tree, &paths),
    )?;
    let mut before_blobs = BTreeMap::new();
    let mut after_blobs = BTreeMap::new();
    for path in &paths {
        before_blobs.insert(
            path.clone(),
            before_map.get(path).cloned().unwrap_or_default(),
        );
        after_blobs.insert(
            path.clone(),
            after_map.get(path).cloned().unwrap_or_default(),
        );
    }
    Ok(TaskIntegrationRecord {
        seq,
        task_id,
        task_title,
        step_key,
        attempt_key,
        repo_rel,
        worker_base_tree,
        worker_end_tree,
        pre_tree,
        post_tree: None,
        paths,
        before_blobs,
        after_blobs,
        state: TaskIntegrationState::InFlight,
        updated_at: Utc::now(),
    })
}

/// Apply a journaled task slice to `root` without ever applying a patch twice.
/// Returns the resulting checkout `post_tree`.
pub(crate) async fn apply_journaled_slice(
    root: &Path,
    worker: &Path,
    record: &TaskIntegrationRecord,
) -> Result<String> {
    if record.paths.is_empty() || record.worker_end_tree == record.worker_base_tree {
        return Ok(record.pre_tree.clone());
    }
    let current = tree(root).await?;
    let current_blobs = normalized_blobs(root, &current, &record.paths).await?;
    // Crash-recovery idempotency: if every target path already has the task's
    // post-apply blob, never apply the patch a second time.
    if current_blobs == record.after_blobs {
        return Ok(current);
    }
    // Verify the live checkout still matches the task's base in its owned files
    // (preserving all unrelated local user edits).
    let base_blobs = normalized_blobs(root, &record.worker_base_tree, &record.paths).await?;
    if current_blobs != base_blobs {
        return Err(Error::Conflict(
            "the checkout changed in the task's owned files since dispatch".into(),
        ));
    }
    let mut diff_args = vec![
        "diff",
        "--binary",
        "--full-index",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        &record.worker_base_tree,
        &record.worker_end_tree,
        "--",
    ];
    diff_args.extend(record.paths.iter().map(String::as_str));
    let patch = git(worker, &diff_args).await?;
    if !patch.is_empty() {
        apply_patch(root, &[], patch).await?;
    }
    tree(root).await
}

/// Restore ONLY `paths` in `root` to their exact state in `target_tree`,
/// preserving all local user edits and all other tasks' files untouched.
pub(crate) async fn restore_paths_to_tree(
    root: &Path,
    target_tree: &str,
    paths: &[String],
) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let current = tree(root).await?;
    let mut diff_args = vec![
        "diff",
        "--binary",
        "--full-index",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        &current,
        target_tree,
        "--",
    ];
    diff_args.extend(paths.iter().map(String::as_str));
    let reverse_patch = git(root, &diff_args).await?;
    if !reverse_patch.is_empty() {
        apply_patch(root, &[], reverse_patch).await?;
    }
    Ok(())
}

/// Reconstruct per-task integration state for `repo_rel` after an interruption:
/// - `Landed` records are confirmed as landed.
/// - `InFlight` records whose target blobs are already on disk are promoted to
///   `Landed` so resume never applies a patch twice.
/// - `InFlight` records that never touched disk are marked `Held` for clean resume.
/// - `InFlight` records that wrote only a partial subset of files are rolled
///   back strictly in their own `paths` to `pre_tree`, preserving all local
///   edits and all earlier landed tasks.
pub(crate) async fn reconstruct_repo_integrations(
    root: &Path,
    repo_rel: &str,
    journal: &mut [TaskIntegrationRecord],
) -> Result<IntegrationRecoveryReport> {
    let mut report = IntegrationRecoveryReport {
        local_edits_preserved: true,
        ..IntegrationRecoveryReport::default()
    };
    let mut landed_set: HashSet<Id> = HashSet::new();

    for record in journal.iter_mut().filter(|r| r.repo_rel == repo_rel) {
        match record.state {
            TaskIntegrationState::Landed => {
                if landed_set.insert(record.task_id.clone()) {
                    report.landed_task_ids.push(record.task_id.clone());
                }
            }
            TaskIntegrationState::InFlight => {
                let current = tree(root).await?;
                let current_blobs = normalized_blobs(root, &current, &record.paths).await?;
                if current_blobs == record.after_blobs {
                    record.state = TaskIntegrationState::Landed;
                    record.post_tree = Some(current);
                    record.updated_at = Utc::now();
                    if landed_set.insert(record.task_id.clone()) {
                        report.landed_task_ids.push(record.task_id.clone());
                    }
                    report
                        .recovered_already_applied
                        .push(record.task_id.clone());
                } else if current_blobs == record.before_blobs {
                    record.state = TaskIntegrationState::Held;
                    record.updated_at = Utc::now();
                    report.pending_task_ids.push(record.task_id.clone());
                } else {
                    // OT-06.03: Compare every touched path individually against
                    // both `before_blobs` and `after_blobs`. Any unknown blob
                    // indicates a user or external edit that must be preserved
                    // untouched, stopping for explicit reconciliation.
                    let mut diverged = Vec::new();
                    let mut applied_only = Vec::new();
                    for path in &record.paths {
                        let cur = current_blobs.get(path).map(String::as_str).unwrap_or("");
                        let before = record
                            .before_blobs
                            .get(path)
                            .map(String::as_str)
                            .unwrap_or("");
                        let after = record
                            .after_blobs
                            .get(path)
                            .map(String::as_str)
                            .unwrap_or("");
                        if cur != before && cur != after {
                            diverged.push(path.clone());
                        } else if cur == after && cur != before {
                            applied_only.push(path.clone());
                        }
                    }
                    if !diverged.is_empty() {
                        // Preserve every unknown blob on disk; never reverse-patch
                        // over user edits. Hold the task and flag reconciliation.
                        for p in diverged {
                            if !report.diverged_paths.contains(&p) {
                                report.diverged_paths.push(p);
                            }
                        }
                        report.needs_reconciliation = true;
                        record.state = TaskIntegrationState::Held;
                        record.updated_at = Utc::now();
                        report.pending_task_ids.push(record.task_id.clone());
                    } else {
                        // Pure partial apply with no unknown external edits:
                        // roll back only the paths that match `after_blobs`.
                        let restore = if applied_only.is_empty() {
                            &record.paths
                        } else {
                            &applied_only
                        };
                        restore_paths_to_tree(root, &record.pre_tree, restore).await?;
                        record.state = TaskIntegrationState::RolledBack;
                        record.updated_at = Utc::now();
                        report.rolled_back_partial.push(record.task_id.clone());
                        report.pending_task_ids.push(record.task_id.clone());
                    }
                }
            }
            TaskIntegrationState::Held | TaskIntegrationState::RolledBack => {
                if !landed_set.contains(&record.task_id)
                    && !report.pending_task_ids.contains(&record.task_id)
                {
                    report.pending_task_ids.push(record.task_id.clone());
                }
            }
        }
    }
    report
        .pending_task_ids
        .retain(|id| !landed_set.contains(id));
    Ok(report)
}

/// Roll back a single landed task's changes to its recorded `pre_tree`,
/// refusing if a later landed task overwrote any of its files or if the user
/// modified those files after integration.
pub(crate) async fn rollback_single_task(
    root: &Path,
    repo_rel: &str,
    journal: &mut [TaskIntegrationRecord],
    task_id: &str,
) -> Result<TaskIntegrationRecord> {
    let target_idx = journal
        .iter()
        .rposition(|r| {
            r.repo_rel == repo_rel
                && r.task_id == task_id
                && r.state == TaskIntegrationState::Landed
        })
        .ok_or_else(|| {
            Error::NotFound(format!("landed integration record for task '{task_id}'"))
        })?;
    let target_seq = journal[target_idx].seq;
    let target_paths: HashSet<String> = journal[target_idx].paths.iter().cloned().collect();

    if let Some(later) = journal.iter().find(|r| {
        r.repo_rel == repo_rel
            && r.state == TaskIntegrationState::Landed
            && r.seq > target_seq
            && r.paths.iter().any(|p| target_paths.contains(p))
    }) {
        return Err(Error::Conflict(format!(
            "cannot roll back task '{}' before later overlapping task '{}' ({})",
            journal[target_idx].task_title, later.task_title, later.task_id
        )));
    }

    let current = tree(root).await?;
    let current_blobs = normalized_blobs(root, &current, &journal[target_idx].paths).await?;
    if current_blobs != journal[target_idx].after_blobs {
        return Err(Error::Conflict(format!(
            "cannot roll back task '{}': one or more of its files were modified after integration",
            journal[target_idx].task_title
        )));
    }

    restore_paths_to_tree(
        root,
        &journal[target_idx].pre_tree,
        &journal[target_idx].paths,
    )
    .await?;
    journal[target_idx].state = TaskIntegrationState::RolledBack;
    journal[target_idx].updated_at = Utc::now();
    Ok(journal[target_idx].clone())
}

async fn normalized_blobs(
    root: &Path,
    tree_id: &str,
    paths: &[String],
) -> Result<BTreeMap<String, String>> {
    let raw = blobs(root, tree_id, paths).await?;
    let mut out = BTreeMap::new();
    for path in paths {
        out.insert(path.clone(), raw.get(path).cloned().unwrap_or_default());
    }
    Ok(out)
}

// ---- OT-06.02: Cross-task semantic conflict detection & staging ----

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct ContractSurface {
    pub(crate) defined: BTreeSet<String>,
    pub(crate) referenced: BTreeSet<String>,
}

/// Extract defined/modified contract symbols and referenced identifiers from a
/// unified diff. Only recognizes concrete code/schema/API contract declarations
/// so plain prose files do not trigger false positives.
pub(crate) fn extract_contract_symbols(diff_text: &str) -> ContractSurface {
    let mut surface = ContractSurface::default();
    let mut current_file = String::new();

    for line in diff_text.lines() {
        if let Some(rest) = line.strip_prefix("+++ ") {
            current_file = rest
                .trim()
                .strip_prefix("b/")
                .unwrap_or(rest.trim())
                .to_string();
            continue;
        }
        if line.starts_with("--- ")
            || line.starts_with("diff --git ")
            || line.starts_with("index ")
            || line.starts_with("@@")
        {
            continue;
        }
        let is_changed = line.starts_with('+') || line.starts_with('-');
        let content = if is_changed || line.starts_with(' ') {
            &line[1..]
        } else {
            line
        };
        let trimmed = content.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with('#')
            || trimmed.starts_with("/*")
            || trimmed.starts_with('*')
        {
            continue;
        }
        if !is_contract_file(&current_file) && !looks_like_declaration(trimmed) {
            continue;
        }
        if is_changed {
            for sym in extract_declarations_from_line(trimmed) {
                if is_significant_symbol(&sym) {
                    surface.defined.insert(sym.clone());
                    surface.referenced.insert(sym);
                }
            }
        }
        for ident in extract_identifiers(trimmed) {
            if is_significant_symbol(&ident) {
                surface.referenced.insert(ident);
            }
        }
    }
    surface
}

fn is_contract_file(path: &str) -> bool {
    if path.is_empty() {
        return true;
    }
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some(
            "rs" | "ts"
                | "tsx"
                | "js"
                | "jsx"
                | "mjs"
                | "cjs"
                | "go"
                | "py"
                | "java"
                | "kt"
                | "swift"
                | "cs"
                | "cpp"
                | "cc"
                | "c"
                | "h"
                | "hpp"
                | "proto"
                | "graphql"
                | "gql"
                | "sql"
                | "json"
                | "yaml"
                | "yml"
                | "svelte"
                | "vue"
        )
    )
}

fn looks_like_declaration(trimmed: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "pub struct ",
        "struct ",
        "pub enum ",
        "enum ",
        "pub trait ",
        "trait ",
        "pub fn ",
        "fn ",
        "pub type ",
        "type ",
        "export interface ",
        "interface ",
        "export type ",
        "export class ",
        "class ",
        "export function ",
        "function ",
        "export const ",
        "func ",
        "def ",
        "message ",
        "service ",
        "rpc ",
        "CREATE TABLE ",
        "ALTER TABLE ",
    ];
    PREFIXES.iter().any(|p| trimmed.starts_with(p))
}

fn extract_declarations_from_line(trimmed: &str) -> Vec<String> {
    let mut out = Vec::new();
    // 1. Keyword-led declarations across Rust, TS/JS, Go, Python, Proto, SQL.
    let tokens: Vec<&str> = trimmed
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|t| !t.is_empty())
        .collect();
    for i in 0..tokens.len() {
        let kw = tokens[i];
        if matches!(
            kw,
            "struct"
                | "enum"
                | "trait"
                | "interface"
                | "class"
                | "function"
                | "fn"
                | "def"
                | "type"
                | "message"
                | "service"
                | "rpc"
        ) && let Some(&name) = tokens.get(i + 1)
        {
            out.push(name.to_string());
        }
        if kw == "func"
            && let Some(&name) = tokens.get(i + 1)
        {
            out.push(name.to_string());
        }
        if kw.eq_ignore_ascii_case("table")
            && let Some(&name) = tokens.get(i + 1)
            && !name.eq_ignore_ascii_case("if")
        {
            out.push(name.to_string());
        }
        if kw == "const"
            && trimmed.starts_with("export const ")
            && let Some(&name) = tokens.get(i + 1)
        {
            out.push(name.to_string());
        }
    }
    // 2. Typed field declarations: `pub field_name: Type` or `fieldName?: Type`.
    let field_head = trimmed
        .strip_prefix("pub ")
        .or_else(|| trimmed.strip_prefix("pub(crate) "))
        .or_else(|| trimmed.strip_prefix("readonly "))
        .unwrap_or(trimmed);
    if let Some((lhs, rhs)) = field_head.split_once(':') {
        let lhs = lhs.trim().trim_end_matches('?').trim();
        let rhs = rhs.trim();
        if !rhs.is_empty()
            && !rhs.starts_with(':')
            && !lhs.is_empty()
            && lhs.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && lhs
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        {
            out.push(lhs.to_string());
        }
    }
    // 3. JSON / Go struct tag property keys: `"field_name":` or `json:"field_name"`
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end] != b'"' {
                end += 1;
            }
            if end < bytes.len() && end > start {
                let candidate = &trimmed[start..end];
                let after = trimmed[end + 1..].trim_start();
                let before = &trimmed[..i];
                let is_json_key = after.starts_with(':');
                let is_go_json_tag = before.ends_with("json:");
                if is_json_key || is_go_json_tag {
                    let clean = candidate.split(',').next().unwrap_or(candidate).trim();
                    if clean.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        && !clean.is_empty()
                    {
                        out.push(clean.to_string());
                    }
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn extract_identifiers(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            current.push(ch);
        } else if !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn is_significant_symbol(sym: &str) -> bool {
    if sym.len() < 3 || sym.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return false;
    }
    !matches!(
        sym,
        "pub"
            | "let"
            | "mut"
            | "const"
            | "var"
            | "fn"
            | "func"
            | "def"
            | "struct"
            | "enum"
            | "trait"
            | "impl"
            | "type"
            | "interface"
            | "class"
            | "export"
            | "import"
            | "from"
            | "return"
            | "async"
            | "await"
            | "true"
            | "false"
            | "null"
            | "None"
            | "Some"
            | "self"
            | "Self"
            | "this"
            | "super"
            | "crate"
            | "use"
            | "mod"
            | "for"
            | "while"
            | "loop"
            | "match"
            | "else"
            | "where"
            | "new"
            | "default"
            | "String"
            | "str"
            | "Option"
            | "Result"
            | "Vec"
            | "Box"
            | "Arc"
            | "bool"
            | "usize"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "f32"
            | "f64"
            | "string"
            | "number"
            | "boolean"
            | "void"
            | "any"
            | "unknown"
            | "object"
            | "error"
            | "Error"
            | "int"
            | "float"
            | "dict"
            | "list"
            | "tuple"
            | "derive"
            | "Debug"
            | "Clone"
            | "Copy"
            | "PartialEq"
            | "Eq"
            | "Serialize"
            | "Deserialize"
            | "serde"
            | "test"
            | "assert"
            | "assert_eq"
            | "println"
            | "format"
            | "json"
    )
}

/// Detect semantic contract overlaps between an incoming task slice and all
/// previously landed disjoint-file tasks in the same repository.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn detect_semantic_overlaps(
    root: &Path,
    worker: &Path,
    repo_rel: &str,
    prior_landed: &[TaskIntegrationRecord],
    incoming_task_id: &Id,
    incoming_task_title: &str,
    incoming_prereqs: &HashSet<Id>,
    incoming_base: &str,
    incoming_end: &str,
    incoming_paths: &[String],
) -> Result<Vec<SemanticOverlap>> {
    if incoming_paths.is_empty() || incoming_base == incoming_end {
        return Ok(Vec::new());
    }
    let mut incoming_diff_args = vec![
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "-U3",
        incoming_base,
        incoming_end,
        "--",
    ];
    incoming_diff_args.extend(incoming_paths.iter().map(String::as_str));
    let incoming_diff =
        String::from_utf8_lossy(&git(worker, &incoming_diff_args).await?).into_owned();
    let mut incoming_surface = extract_contract_symbols(&incoming_diff);
    for path in incoming_paths {
        if is_contract_file(path)
            && let Ok(bytes) = git(worker, &["show", &format!("{incoming_end}:{path}")]).await
            && bytes.len() <= 128 * 1024
            && let Ok(text) = std::str::from_utf8(&bytes)
        {
            for ident in extract_identifiers(text) {
                if is_significant_symbol(&ident) {
                    incoming_surface.referenced.insert(ident);
                }
            }
        }
    }

    let mut overlaps = Vec::new();
    for prior in prior_landed {
        if prior.repo_rel != repo_rel
            || prior.state != TaskIntegrationState::Landed
            || &prior.task_id == incoming_task_id
            || prior.paths.is_empty()
            || prior.worker_base_tree == prior.worker_end_tree
        {
            continue;
        }
        // If `prior` is an explicit (direct or transitive) dependency of the
        // incoming task AND `incoming_base` already contains `prior`'s exact
        // landed blobs, the incoming worker intentionally built on top of
        // `prior` as a dependent consumer rather than an independent sibling.
        if incoming_prereqs.contains(&prior.task_id)
            && !prior.after_blobs.is_empty()
            && let Ok(base_blobs) = normalized_blobs(root, incoming_base, &prior.paths).await
            && base_blobs == prior.after_blobs
        {
            continue;
        }
        let mut prior_diff_args = vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "-U3",
            &prior.worker_base_tree,
            &prior.worker_end_tree,
            "--",
        ];
        prior_diff_args.extend(prior.paths.iter().map(String::as_str));
        let Ok(prior_diff_bytes) = git(root, &prior_diff_args).await else {
            continue;
        };
        let prior_diff = String::from_utf8_lossy(&prior_diff_bytes);
        let mut prior_surface = extract_contract_symbols(&prior_diff);
        for path in &prior.paths {
            if is_contract_file(path)
                && let Ok(bytes) = git(
                    root,
                    &["show", &format!("{}:{path}", prior.worker_end_tree)],
                )
                .await
                && bytes.len() <= 128 * 1024
                && let Ok(text) = std::str::from_utf8(&bytes)
            {
                for ident in extract_identifiers(text) {
                    if is_significant_symbol(&ident) {
                        prior_surface.referenced.insert(ident);
                    }
                }
            }
        }

        let mut shared: BTreeSet<String> = BTreeSet::new();
        for sym in &prior_surface.defined {
            if incoming_surface.referenced.contains(sym) {
                shared.insert(sym.clone());
            }
        }
        for sym in &incoming_surface.defined {
            if prior_surface.referenced.contains(sym) {
                shared.insert(sym.clone());
            }
        }
        if !shared.is_empty() {
            overlaps.push(SemanticOverlap {
                task_a: prior.task_id.clone(),
                task_a_title: prior.task_title.clone(),
                task_b: incoming_task_id.clone(),
                task_b_title: incoming_task_title.to_string(),
                files_a: prior.paths.clone(),
                files_b: incoming_paths.to_vec(),
                symbols: shared.into_iter().collect(),
            });
        }
    }
    Ok(overlaps)
}

/// Stage the incoming task slice on top of the current integrated checkout tree
/// inside an isolated detached worktree so joint semantic contract checks run
/// BEFORE mutating the live checkout.
pub(crate) async fn stage_joint_tree(
    root: &Path,
    staging_path: &Path,
    current_tree: &str,
    worker: &Path,
    worker_base: &str,
    worker_end: &str,
    paths: &[String],
) -> Result<String> {
    prepare_worktree(root, staging_path, current_tree).await?;
    let mut diff_args = vec![
        "diff",
        "--binary",
        "--full-index",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        worker_base,
        worker_end,
        "--",
    ];
    diff_args.extend(paths.iter().map(String::as_str));
    let patch = git(worker, &diff_args).await?;
    if !patch.is_empty() {
        apply_patch(staging_path, &[], patch).await?;
    }
    tree(staging_path).await
}

/// Format an actionable semantic conflict attribution message naming both
/// colliding tasks, their disjoint files, and the overlapping symbols.
pub(crate) fn format_semantic_conflict_attribution(
    overlaps: &[SemanticOverlap],
    detail: &str,
) -> String {
    let pairs: Vec<String> = overlaps
        .iter()
        .map(|o| {
            format!(
                "'{}' ({}) <-> '{}' ({}) on symbols [{}]",
                o.task_a_title,
                o.files_a.join(", "),
                o.task_b_title,
                o.files_b.join(", "),
                o.symbols.join(", ")
            )
        })
        .collect();
    format!(
        "Semantic conflict held integration until joint contract passes: {}. Detail: {}",
        pairs.join("; "),
        detail.trim()
    )
}
