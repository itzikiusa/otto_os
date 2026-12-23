//! Per-run workflow context files — the file-based step-handoff layer.
//!
//! Every workflow run owns `<data_dir>/workflow-context/<run_id>/`:
//!
//! ```text
//! instructions.md                 # standing instructions (workflow.instructions), verbatim — only when non-empty
//! prompt.md                       # this run's ask, verbatim — only when a prompt exists
//! run-brief.md                    # mission brief written at run start (renamed from wf-<run_id>-instruction.md)
//! repos.json                      # live registry of repos/branches/worktrees — only when repos are declared
//! step1-gather-info.md            # curated handoff summary per executed node
//! step1-gather-info.output.json   # raw node output (capped, never inlined-truncated)
//! step3-review-iter2.md           # loop inner steps, per iteration
//! final-output.md                 # on success: copy of the last content-bearing step's .md — the run's deliverable
//! ```
//!
//! Agents are pointed at the directory in their prompt and asked to read, in
//! order, `instructions.md` → `prompt.md` → `run-brief.md` → `repos.json` →
//! prior `step*.md` (each named only when it exists), then write their own
//! step summary; the engine writes a full-fidelity fallback when they don't.
//! All I/O here is best-effort: a failure logs a warning and the run
//! continues on the legacy inline-prompt behavior — context files never fail
//! a node.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Auto-generated run brief (mission, repos, planned steps) — replaces the
/// old `wf-<run_id>-instruction.md`.
pub const RUN_BRIEF_FILE: &str = "run-brief.md";
/// Standing instructions for the workflow (verbatim copy of
/// `workflow.instructions`) — written only when non-empty.
pub const INSTRUCTIONS_FILE: &str = "instructions.md";
/// This run's ask, verbatim — written only when a prompt exists.
pub const PROMPT_FILE: &str = "prompt.md";
/// Copy of the last content-bearing, error-free step's `.md` — the run's
/// deliverable, written on run success.
pub const FINAL_OUTPUT_FILE: &str = "final-output.md";

/// Kinds whose step `.md` is never the run deliverable — bookkeeping/control
/// nodes that don't produce content worth surfacing as `final-output.md`.
pub fn is_utility_kind(kind: &str) -> bool {
    matches!(
        kind,
        "manual_trigger" | "log" | "delay" | "channel_notify" | "budget_gate" | "human_approval"
    )
}

/// Read a capped chat attachment, leaving the complete file in the run folder.
pub async fn read_chat_file(path: &std::path::Path, cap: usize) -> std::io::Result<String> {
    use tokio::io::AsyncReadExt;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("missing run folder"))?;
    let (file, parent) = tokio::try_join!(
        tokio::fs::canonicalize(path),
        tokio::fs::canonicalize(parent)
    )?;
    if !file.starts_with(&parent) || !tokio::fs::metadata(&file).await?.is_file() {
        return Err(std::io::Error::other(
            "attachment must be a file inside the run folder",
        ));
    }
    let file = tokio::fs::File::open(file).await?;
    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    let truncated = bytes.len() > cap;
    bytes.truncate(cap);
    if truncated {
        if let Err(e) = std::str::from_utf8(&bytes) {
            if e.error_len().is_none() {
                bytes.truncate(e.valid_up_to());
            }
        }
    }
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if truncated {
        text.push_str("\n… [truncated for chat — the full file is in the run's context directory]");
    }
    Ok(text)
}

/// Cap generated JSON previews with an explicit truncation marker.
pub(crate) const OUTPUT_JSON_CAP: usize = 5 * 1024 * 1024;

/// One declared (or discovered) repo the run operates on. Serialized verbatim
/// into `repos.json`. The user-facing input schema is
/// `{repo, type: "branch"|"worktree", name, source}`; resolution fills the
/// rest. `error` marks an entry that could not be resolved — kept visible in
/// the file rather than dropped, so a failing declaration is diagnosable.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RepoEntry {
    /// As declared: a repo id, name, or path.
    pub repo: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_id: Option<String>,
    /// The registered ORIGIN repo's display name, filled during resolution — so
    /// `repos.json` always names the repo the work belongs to even when the run
    /// was given only a worktree path. A worktree never overrides this: the path
    /// resolves back to its origin repo (see `resolve_repo_id_for_path`), whose
    /// identity (name, git account, default branch) is what git-aware steps use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_name: Option<String>,
    /// "branch" | "worktree".
    #[serde(rename = "type")]
    pub kind: String,
    /// Branch name (`kind=branch`) or worktree path (`kind=worktree`).
    pub name: String,
    /// Declared source/destination branch — what the work diffs/PRs against.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Resolved checkout directory the work lives in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// Resolved base branch: declared `source`, else the detected default.
    /// After `git_checkout` it is the merge-base SHA.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// The destination branch by name (`git_checkout`, or a Checkout agent
    /// that writes it). Kept through every engine rewrite of `repos.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `error` came from `git_checkout`, so a retry of that step tries the
    /// entry again. Any other error means there is no checkout to work in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checkout_failed: bool,
}

/// Whether `name` is a bare file name in the run's context dir: not empty,
/// not absolute, no `/`, `\\`, `..` or NUL (DR-002). Definition-supplied
/// names (`script.output_file`, `post_review_comments.summary_files[]`) must
/// be bare; validation rejects the rest at save.
pub fn is_bare_name(name: &str) -> bool {
    !matches!(name.trim(), "" | ".")
        && !name.contains(['/', '\\', '\0'])
        && !name.contains("..")
        && !Path::new(name).is_absolute()
}

/// The step number of a step file name (`step12-review-iter2.md` → 12).
pub fn step_no_of(name: &str) -> Option<u32> {
    name.strip_prefix("step")?.split('-').next()?.parse().ok()
}

pub fn is_iteration_handoff(base_name: &str) -> bool {
    base_name
        .rsplit_once("-iter")
        .is_some_and(|(_, tail)| tail.parse::<u64>().is_ok())
}

fn handoff_iteration(name: &str) -> Option<(&str, u64)> {
    let (base, iteration) = name.strip_suffix(".md")?.rsplit_once("-iter")?;
    Some((base, iteration.parse().ok()?))
}

/// Parse the run input's `repos` array (tolerant: non-object items and
/// entries without `repo`+`name` are skipped — normalization later marks
/// resolution problems on the entries that DID parse).
pub fn parse_repo_entries(v: &Value) -> Vec<RepoEntry> {
    let Some(arr) = v.as_array() else {
        return vec![];
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let get = |k: &str| {
            obj.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let (Some(repo), Some(name)) = (get("repo"), get("name")) else {
            continue;
        };
        out.push(RepoEntry {
            repo,
            repo_id: get("repo_id"),
            repo_name: get("repo_name"),
            kind: get("type").unwrap_or_else(|| "worktree".into()),
            name,
            source: get("source"),
            worktree: get("worktree"),
            base: get("base"),
            ..Default::default()
        });
    }
    out
}

/// When repos WERE declared but not one of them resolved, git-aware steps
/// must FAIL with the per-entry reasons — falling back to "whatever is
/// checked out at the run cwd" would silently review/PR the wrong target
/// (and an empty diff there reads as a false-green). `None` ⇒ no declaration
/// at all (legacy fallback is fine) or at least one valid entry.
pub fn all_declared_errored(declared: &[RepoEntry]) -> Option<String> {
    if declared.is_empty() || declared.iter().any(|e| e.error.is_none()) {
        return None;
    }
    Some(
        declared
            .iter()
            .filter_map(|e| e.error.as_ref().map(|err| format!("{}: {err}", e.repo)))
            .collect::<Vec<_>>()
            .join("; "),
    )
}

/// `{repo_id, worktree, base}` — the reference shape `collect_pr_targets`
/// and the loop's ref harvest already consume; nulls omitted.
pub fn entry_to_target(e: &RepoEntry) -> Value {
    let mut m = serde_json::Map::new();
    if let Some(r) = &e.repo_id {
        m.insert("repo_id".into(), Value::String(r.clone()));
    }
    if let Some(w) = &e.worktree {
        m.insert("worktree".into(), Value::String(w.clone()));
    }
    if let Some(b) = &e.base {
        m.insert("base".into(), Value::String(b.clone()));
    }
    Value::Object(m)
}

/// File-name slug for a step name: lowercase, `[a-z0-9-]`, ≤ 40 chars.
pub fn slug(name: &str) -> String {
    let mut s: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while s.contains("--") {
        s = s.replace("--", "-");
    }
    let s: String = s.trim_matches('-').chars().take(40).collect();
    let s = s.trim_matches('-').to_string();
    if s.is_empty() {
        "step".into()
    } else {
        s
    }
}

/// Base file name (no extension) for a step: `step{N}-{slug}`, with the loop
/// inner index (only when the caller needs disambiguation) and the iteration
/// suffix the user's convention mandates: `step3-review-iter2`.
pub fn step_base_name(n: usize, name: &str, iter: Option<u64>, inner_idx: Option<usize>) -> String {
    use std::fmt::Write as _;
    let s = slug(name);
    let mut out = String::with_capacity(16 + s.len());
    let _ = write!(out, "step{n}-{s}");
    if let Some(k) = inner_idx {
        let _ = write!(out, "-{k}");
    }
    if let Some(i) = iter {
        let _ = write!(out, "-iter{i}");
    }
    out
}

/// The mission brief written to `run-brief.md` at run start. Pure so it is
/// unit-testable; `steps` is (display name, kind) in execution order —
/// in-scope nodes only, so numbering matches what actually runs.
/// `has_instructions`/`has_prompt` reflect whether `instructions.md`/
/// `prompt.md` were written for this run — the "How to use this directory"
/// section only points agents at files that actually exist.
#[allow(clippy::too_many_arguments)]
pub fn render_brief(
    wf_name: &str,
    wf_desc: &str,
    run_id: &str,
    input: &Value,
    repos: &[RepoEntry],
    steps: &[(String, String)],
    has_instructions: bool,
    has_prompt: bool,
) -> String {
    use std::fmt::Write as _;
    let mut md = String::with_capacity(1024 + repos.len() * 96 + steps.len() * 48);
    let _ = write!(md, "# Workflow run: {wf_name}\n\n");
    if !wf_desc.trim().is_empty() {
        let _ = write!(md, "{}\n\n", wf_desc.trim());
    }
    let _ = writeln!(md, "- Run id: `{run_id}`");
    if let Some(t) = input.get("trigger").and_then(Value::as_str) {
        let _ = writeln!(md, "- Trigger: {t}");
    }
    md.push('\n');

    // Mission: the free-text fields a trigger provides. `prompt` is filled
    // from `msg` when absent (see `normalize_prompt` in the engine) — when
    // that happened the two are identical, so the `msg` row is redundant and
    // skipped rather than showing the same line twice.
    let prompt_val = input.get("prompt").and_then(Value::as_str).map(str::trim);
    let mut mission = String::new();
    for (key, label) in [
        ("msg", "Message"),
        ("prompt", "Prompt"),
        ("jira_ticket", "Jira ticket"),
    ] {
        if let Some(v) = input
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            let v = v.trim();
            if key == "msg" && Some(v) == prompt_val {
                continue;
            }
            let _ = writeln!(mission, "- **{label}:** {v}");
        }
    }
    for (key, label) in [("goals", "Goals"), ("relevant_info", "Relevant info")] {
        if let Some(items) = input.get(key).and_then(Value::as_array) {
            let mut wrote_header = false;
            for s in items.iter().filter_map(Value::as_str) {
                if !wrote_header {
                    let _ = writeln!(mission, "- **{label}:**");
                    wrote_header = true;
                }
                let _ = writeln!(mission, "  - {s}");
            }
        }
    }
    if !mission.is_empty() {
        md.push_str("## Mission\n\n");
        md.push_str(&mission);
        md.push('\n');
    }

    // The heading always renders — its presence/absence is itself a signal an
    // agent shouldn't have to infer from silence. No repos declared ⇒ no
    // `repos.json` at all (`set_repos` is never called with a non-empty
    // registry), so the table and its guidance sentence are skipped in favor
    // of an explicit placeholder rather than pointing at a file that doesn't
    // exist.
    md.push_str("## Repos & branches\n\n");
    if repos.is_empty() {
        md.push_str("_No repos declared for this run._\n\n");
    } else {
        md.push_str("| repo | type | work | source | worktree |\n|---|---|---|---|---|\n");
        for e in repos {
            let _ = write!(
                md,
                "| {} | {} | {} | {} | {}",
                e.repo,
                e.kind,
                e.name,
                e.source
                    .as_deref()
                    .or(e.base.as_deref())
                    .unwrap_or("(auto)"),
                e.worktree.as_deref().unwrap_or("-"),
            );
            if let Some(err) = e.error.as_deref() {
                md.push_str(" ⚠ ");
                md.push_str(err);
            }
            md.push_str(" |\n");
        }
        md.push('\n');
        md.push_str("The machine-readable version of this table is `repos.json` in this directory — it is kept up to date as the run progresses and is the authoritative list.\n\n");
    }

    if !steps.is_empty() {
        md.push_str("## Planned steps\n\n");
        for (i, (name, kind)) in steps.iter().enumerate() {
            let _ = writeln!(md, "{}. {name} ({kind})", i + 1);
        }
        md.push('\n');
    }

    // Layout, enumerated in the order agents should read it — only naming
    // files that actually exist for this run.
    md.push_str("## How to use this directory\n\n");
    if has_instructions {
        md.push_str("- `instructions.md` — standing instructions for this workflow; follow them **by the letter** in every step.\n");
    }
    if has_prompt {
        md.push_str("- `prompt.md` — the ask that started this run.\n");
    }
    let _ = writeln!(
        md,
        "- This file (`{RUN_BRIEF_FILE}`) is the run's mission brief."
    );
    if !repos.is_empty() {
        md.push_str(
            "- `repos.json` — machine-readable registry of every repo/branch/worktree in play.\n",
        );
    }
    md.push_str(
        "- Each finished step leaves `step{N}-{name}.md` (its handoff summary) and `step{N}-{name}.output.json` (its raw output). Loop iterations add `-iter{X}`.\n\
         - Read the prior step files you need before starting your own work — they are complete, unlike any inline excerpt in your prompt.\n\
         - Before you finish, write YOUR step's `.md` file (the exact path is given in your prompt): what you did/found/changed, files touched, decisions, and anything the next step needs.\n"
    );
    md
}

/// Engine-side rendering of a step's `.md` when the node didn't write its own:
/// full fidelity — an agent `reply` lands verbatim (never truncated), other
/// outputs as pretty JSON.
pub fn render_step_md(
    kind: &str,
    name: &str,
    out: &Value,
    logs: &[String],
    error: Option<&str>,
) -> String {
    use std::fmt::Write as _;
    let mut md = String::with_capacity(256 + logs.len() * 64);
    let _ = write!(md, "# {name} ({kind})\n\n");
    if let Some(e) = error {
        let _ = write!(md, "## Error\n\n{e}\n\n");
    }
    if !logs.is_empty() {
        md.push_str("## Logs\n\n");
        for l in logs {
            let _ = writeln!(md, "- {l}");
        }
        md.push('\n');
    }
    if !out.is_null() {
        md.push_str("## Output\n\n");
        // An agent reply is the payload — inline it as text, full length.
        if let Some(reply) = out.get("reply").and_then(Value::as_str) {
            md.push_str(&otto_core::text::clip_bytes(reply, OUTPUT_JSON_CAP));
            md.push_str("\n\n");
            if let Some(map) = out.as_object().filter(|map| map.len() > 1) {
                struct WithoutReply<'a>(&'a serde_json::Map<String, Value>);
                impl serde::Serialize for WithoutReply<'_> {
                    fn serialize<S: serde::Serializer>(
                        &self,
                        serializer: S,
                    ) -> Result<S::Ok, S::Error> {
                        // Mirror the original map's removal order (e.g. IndexMap swap_remove
                        // when serde_json/preserve_order is active) while borrowing potentially
                        // large values from the step's output.
                        let mut keys: serde_json::Map<String, Value> = self
                            .0
                            .keys()
                            .map(|key| (key.clone(), Value::Null))
                            .collect();
                        keys.remove("reply");
                        serializer.collect_map(keys.keys().map(|key| (key, &self.0[key])))
                    }
                }
                let _ = write!(
                    md,
                    "```json\n{}\n```\n",
                    RunContextFiles::bounded_pretty_json(&WithoutReply(map), OUTPUT_JSON_CAP)
                );
            }
        } else {
            let _ = write!(
                md,
                "```json\n{}\n```\n",
                RunContextFiles::bounded_pretty_json(out, OUTPUT_JSON_CAP)
            );
        }
    }
    md
}

/// The context block prepended to agent-backed step prompts: where the files
/// are, what to read, and the exact handoff file this step must write.
pub fn agent_preamble(
    dir: &str,
    has_instructions: bool,
    has_prompt: bool,
    repos_present: bool,
    prior_mds: &[String],
    own_md: &str,
) -> String {
    use std::fmt::Write as _;
    let mut md = String::with_capacity(640 + dir.len() * 2 + own_md.len());
    let _ = write!(
        md,
        "[workflow context]\nContext directory: {dir}\nRead, in order:\n"
    );
    if has_instructions {
        md.push_str(
            "- instructions.md — standing instructions for this workflow; follow them **by the letter** in every step.\n",
        );
    }
    if has_prompt {
        md.push_str("- prompt.md — the ask that started this run.\n");
    }
    let _ = writeln!(
        md,
        "- {RUN_BRIEF_FILE} — the run's mission, goals, and the repos/branches (source and destination) it operates on."
    );
    if repos_present {
        md.push_str(
            "- repos.json — machine-readable list of every repo/branch/worktree in play.\n",
        );
    }
    md.push_str("- Prior step summaries: ");
    if prior_mds.is_empty() {
        md.push_str("(none yet — you are the first step)");
    } else {
        for (idx, item) in prior_mds.iter().enumerate() {
            if idx > 0 {
                md.push_str(", ");
            }
            md.push_str(item);
        }
    }
    let _ = write!(
        md,
        "\n\
         Read the files you need before starting.\n\n\
         [your handoff — required]\n\
         When finished, write a complete summary of what you did/found/changed (files touched, decisions, anything the next step needs) to: {dir}/{own_md}\n\
         (the engine treats this file as your done signal — write it once, at the very end, after every sub-agent or background task you started has reported back)\n\n"
    );
    md
}

/// Handle on one run's context directory. `dir = None` = disabled (creation
/// failed or intentionally off) — every method becomes a no-op so callers
/// never branch. Steps run side by side, so the repos registry is changed
/// only through [`RunContextFiles::update_repos`]: its `std::sync::Mutex`
/// (never held across an await) is held across reload → change → write, and
/// every file is written to a temp name and renamed, so a reader never sees a
/// half-written file.
pub struct RunContextFiles {
    dir: Option<PathBuf>,
    run_id: String,
    repos: Mutex<Vec<RepoEntry>>,
    /// `(step number, base_name)` of the content-bearing step
    /// (`error.is_none() && !is_utility_kind(kind)`) with the highest step
    /// number `persist_step` / `adopt_step` saw. Source for
    /// `write_final_output`: the run's deliverable is the latest substantive,
    /// successful step in run order — whichever finished last.
    content_step: Mutex<Option<(u32, String)>>,
    /// Per step number, the step numbers whose files it is told to read
    /// ([`RunContextFiles::set_listed_steps`]); a step not in it lists all.
    listed: Mutex<std::collections::HashMap<usize, std::collections::HashSet<u32>>>,
}

/// Most bytes [`RunContextFiles::read_confined`] returns (CR1-066).
pub const READ_CONFINED_CAP: u64 = 1 << 20;

/// Unique suffix for atomic writes' temp names (several writers per process).
static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl RunContextFiles {
    /// Create `<data_dir>/workflow-context/<run_id>/`; on failure log and
    /// return a disabled handle (the run proceeds without files).
    pub fn create(data_dir: &Path, run_id: &str) -> Self {
        let dir = data_dir.join("workflow-context").join(run_id);
        match std::fs::create_dir_all(&dir) {
            Ok(()) => Self {
                dir: Some(dir),
                run_id: run_id.to_string(),
                repos: Mutex::new(vec![]),
                content_step: Mutex::new(None),
                listed: Mutex::default(),
            },
            Err(e) => {
                tracing::warn!("workflow-context: create {} failed: {e}", dir.display());
                Self::disabled(run_id)
            }
        }
    }

    /// Async variant of [`Self::create`] using `tokio::fs::create_dir_all` so
    /// async callers do not block a Tokio worker thread on directory creation.
    pub async fn create_async(data_dir: &Path, run_id: &str) -> Self {
        let dir = data_dir.join("workflow-context").join(run_id);
        match tokio::fs::create_dir_all(&dir).await {
            Ok(()) => Self {
                dir: Some(dir),
                run_id: run_id.to_string(),
                repos: Mutex::new(vec![]),
                content_step: Mutex::new(None),
                listed: Mutex::default(),
            },
            Err(e) => {
                tracing::warn!("workflow-context: create {} failed: {e}", dir.display());
                Self::disabled(run_id)
            }
        }
    }

    pub fn disabled(run_id: &str) -> Self {
        Self {
            dir: None,
            run_id: run_id.to_string(),
            repos: Mutex::new(vec![]),
            content_step: Mutex::new(None),
            listed: Mutex::default(),
        }
    }

    pub fn dir_str(&self) -> Option<String> {
        self.dir.as_ref().map(|d| d.to_string_lossy().into_owned())
    }

    pub fn write_brief(&self, content: &str) {
        self.write_file(RUN_BRIEF_FILE, content);
    }

    /// Verbatim copy of the workflow's standing instructions. Caller only
    /// calls this when the field is non-empty (see `has_file`/callers).
    pub fn write_instructions_md(&self, content: &str) {
        self.write_file(INSTRUCTIONS_FILE, content);
    }

    /// Verbatim copy of this run's prompt/ask.
    pub fn write_prompt_md(&self, content: &str) {
        self.write_file(PROMPT_FILE, content);
    }

    /// General-purpose named write (e.g. `jira-<KEY>.md`) — the public face
    /// of the internal best-effort writer. True on success. Consumed by
    /// `prepare_context` for `jira-<KEY>.md`.
    pub fn write_named(&self, name: &str, content: &str) -> bool {
        self.write_file(name, content)
    }

    /// Whether `name` exists in this run's context dir (disabled ⇒ false).
    pub fn has_file(&self, name: &str) -> bool {
        self.dir.as_ref().is_some_and(|d| d.join(name).exists())
    }

    /// Replace the registry (run start) and persist `repos.json`.
    pub fn set_repos(&self, entries: Vec<RepoEntry>) {
        let mut repos = self.repos.lock().unwrap_or_else(|e| e.into_inner());
        *repos = entries;
        self.write_repos_json(&repos);
    }

    pub fn repos(&self) -> Vec<RepoEntry> {
        let mut repos = self.repos.lock().unwrap_or_else(|e| e.into_inner());
        self.reload_repos_json(&mut repos);
        repos.clone()
    }

    /// Change the registry as one step: reload `repos.json` (a step may have
    /// corrected it), apply `f`, write it back — all under the registry lock,
    /// so two engine writers never lose each other's change. Two AGENTS
    /// editing the file at the same moment stay last-writer-wins.
    pub fn update_repos<R>(&self, f: impl FnOnce(&mut Vec<RepoEntry>) -> R) -> R {
        let mut repos = self.repos.lock().unwrap_or_else(|e| e.into_inner());
        self.reload_repos_json(&mut repos);
        let out = f(&mut repos);
        self.write_repos_json(&repos);
        out
    }

    /// Re-read `repos.json` from disk into the in-memory registry.
    ///
    /// The file is not just an export: it is a STEP'S ONLY WAY TO CORRECT THE
    /// RUN. A checkout step that discovers the PR's real destination branch
    /// writes it back there, and the review step must then diff against it.
    /// Without this reload the engine keeps serving whatever it seeded at run
    /// start — the agent's edit is invisible, and the next `merge_published`
    /// rewrites the file from stale memory, erasing it.
    ///
    /// Tolerant by design: unreadable, unparseable or empty content leaves the
    /// current registry untouched. An agent caught mid-write must never blank
    /// out the run's targets.
    fn reload_repos_json(&self, repos: &mut Vec<RepoEntry>) {
        let Some(dir) = &self.dir else { return };
        let Ok(text) = std::fs::read_to_string(dir.join("repos.json")) else {
            return;
        };
        match serde_json::from_str::<Vec<RepoEntry>>(&text) {
            Ok(entries) if !entries.is_empty() => *repos = entries,
            Ok(_) => {}
            Err(e) => tracing::warn!(
                "workflow-context({}): repos.json is not valid JSON ({e}) — keeping the in-memory registry",
                self.run_id
            ),
        }
    }

    /// Merge a reference a node published (`repo_id` + optional base/worktree)
    /// into the registry. A DECLARED `source` always wins over a published
    /// base — the user said what the destination is; a step can only fill
    /// blanks or add newly discovered repos.
    pub fn merge_published(&self, repo_id: &str, base: Option<&str>, worktree: Option<&str>) {
        // Merge onto what the FILE says, not onto run-start memory — a step may
        // have corrected an entry since, and this call rewrites the file.
        self.update_repos(|repos| {
            if let Some(e) = repos
                .iter_mut()
                .find(|e| e.repo_id.as_deref() == Some(repo_id))
            {
                if let Some(w) = worktree.map(str::trim).filter(|s| !s.is_empty()) {
                    e.worktree = Some(w.to_string());
                }
                if e.source.is_none() {
                    if let Some(b) = base.map(str::trim).filter(|s| !s.is_empty()) {
                        e.base = Some(b.to_string());
                    }
                }
            } else {
                repos.push(RepoEntry {
                    repo: repo_id.to_string(),
                    repo_id: Some(repo_id.to_string()),
                    repo_name: None,
                    kind: "worktree".into(),
                    name: worktree.unwrap_or_default().to_string(),
                    source: None,
                    worktree: worktree.map(str::to_string).filter(|s| !s.is_empty()),
                    base: base.map(str::to_string).filter(|s| !s.is_empty()),
                    ..Default::default()
                });
            }
        });
    }

    pub fn step_md_path(&self, base_name: &str) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(format!("{base_name}.md")))
    }

    /// Restore the deliverable pointer without rewriting an adopted handoff.
    pub fn adopt_step(&self, base_name: &str, kind: &str) {
        if !is_utility_kind(kind) && self.step_md_path(base_name).is_some_and(|p| p.is_file()) {
            self.note_content_step(base_name);
        }
    }

    /// Point the deliverable at `base_name` unless a step with a higher step
    /// number already holds it (an equal number is a later loop iteration).
    fn note_content_step(&self, base_name: &str) {
        let n = step_no_of(base_name).unwrap_or(0);
        let mut cur = self.content_step.lock().unwrap_or_else(|e| e.into_inner());
        if cur.as_ref().is_none_or(|(m, _)| n >= *m) {
            *cur = Some((n, base_name.to_string()));
        }
    }

    pub fn step_md_mtime(&self, base_name: &str) -> Option<SystemTime> {
        let p = self.step_md_path(base_name)?;
        std::fs::metadata(p).ok()?.modified().ok()
    }

    /// `step*.md` file names present in the dir (what an agent can read),
    /// sorted by step NUMBER (lexicographic would put step10 before step2).
    /// Read a file from the run context dir. `None` when files are disabled or
    /// the file doesn't exist — every caller treats missing context as "no
    /// context", never as an error.
    ///
    /// Engine-internal, fixed names only: a name from a definition goes
    /// through [`RunContextFiles::read_confined`].
    pub fn read_named(&self, name: &str) -> Option<String> {
        let dir = self.dir.as_ref()?;
        std::fs::read_to_string(dir.join(name)).ok()
    }

    /// Read a context file whose name came from a definition or an agent
    /// (`script.output_file`, `post_review_comments.summary_files[]`, a
    /// resolved step file) — confined to the run dir (DR-002): absolute and
    /// `..` names are refused, and so is a symlink or path that resolves
    /// outside it. `None` like [`RunContextFiles::read_named`].
    #[allow(clippy::disallowed_methods)] // sync fs, like every reader here
    pub fn read_confined(&self, name: &str) -> Option<String> {
        let dir = self.dir.as_ref()?;
        let joined = otto_core::paths::confine_join(dir, name.trim())?;
        let root = dir.canonicalize().ok()?;
        let canonical = joined.canonicalize().ok()?;
        if !canonical.starts_with(&root) {
            return None;
        }
        // Capped: a runaway file must not land whole in a post or a step's input.
        let mut bytes = Vec::new();
        let file = std::fs::File::open(canonical).ok()?;
        std::io::Read::read_to_end(
            &mut std::io::Read::take(file, READ_CONFINED_CAP),
            &mut bytes,
        )
        .ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// The `jira-<KEY>.md` this run fetched, if any. The engine writes exactly
    /// one per run (`prepare_context`), so the first match is the ticket.
    #[allow(clippy::disallowed_methods)] // pre-existing sync fs reached from async code without offload (perf2 N3 follow-up)
    pub fn read_jira_md(&self) -> Option<String> {
        let dir = self.dir.as_ref()?;
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .ok()?
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with("jira-") && n.ends_with(".md"))
            .collect();
        names.sort();
        self.read_named(names.first()?)
    }

    #[allow(clippy::disallowed_methods)] // pre-existing sync fs reached from async code without offload (perf2 N3 follow-up)
    pub fn list_step_mds(&self) -> Vec<String> {
        self.collect_step_mds(|_| true)
    }

    #[allow(clippy::disallowed_methods)] // synchronous context file helper
    fn collect_step_mds(&self, include: impl Fn(&str) -> bool) -> Vec<String> {
        let Some(dir) = &self.dir else { return vec![] };
        let Ok(rd) = std::fs::read_dir(dir) else {
            return vec![];
        };
        let mut out: Vec<String> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with("step") && n.ends_with(".md") && include(n))
            .collect();
        out.sort_by_key(|n| {
            let num: u64 = n
                .strip_prefix("step")
                .and_then(|r| r.split('-').next())
                .and_then(|d| d.parse().ok())
                .unwrap_or(u64::MAX);
            (num, n.clone())
        });
        out
    }

    /// The `step*.md` files of the given step numbers (a node's settled
    /// ancestors, incl. their `-iterK` files), sorted by step number — what a
    /// step is told to read under parallelism (engine.md §5.2). For a linear
    /// graph the ancestors are every earlier step, so this equals
    /// [`RunContextFiles::list_step_mds`] at that point.
    pub fn list_step_mds_of(&self, step_nos: &std::collections::HashSet<u32>) -> Vec<String> {
        self.collect_step_mds(|n| step_no_of(n).is_some_and(|k| step_nos.contains(&k)))
    }

    /// Engine-side persistence after a node attempt concludes. Always writes
    /// `{base}.output.json` (capped). Writes `{base}.md` from `render_step_md`
    /// UNLESS the file exists and was modified at/after `attempt_started` —
    /// i.e. the agent wrote its own handoff during the WINNING attempt. A file
    /// left behind by a failed earlier attempt (older mtime) is replaced, so
    /// downstream steps never read a failed attempt's summary.
    /// Returns log lines for the node's run log.
    #[allow(clippy::too_many_arguments)]
    pub fn persist_step(
        &self,
        base_name: &str,
        kind: &str,
        name: &str,
        out: &Value,
        logs: &[String],
        error: Option<&str>,
        attempt_started: Option<SystemTime>,
    ) -> Vec<String> {
        if self.dir.is_none() {
            return vec![];
        }
        let mut lines = Vec::new();
        // Raw output, capped without allocating/pretty-printing past OUTPUT_JSON_CAP.
        let raw = Self::bounded_pretty_json(out, OUTPUT_JSON_CAP);
        if self.write_file(&format!("{base_name}.output.json"), &raw) {
            lines.push(format!("context: wrote {base_name}.output.json"));
        }
        // Curated summary — engine fallback unless the agent's own file won.
        let agent_wrote_own = match (attempt_started, self.step_md_mtime(base_name)) {
            (Some(t0), Some(m)) => m >= t0,
            _ => false,
        };
        if agent_wrote_own {
            lines.push(format!("context: kept agent-written {base_name}.md"));
        } else {
            let md = render_step_md(kind, name, out, logs, error);
            if self.write_file(&format!("{base_name}.md"), &md) {
                lines.push(format!("context: wrote {base_name}.md"));
            }
        }
        // Track the run's deliverable candidate: the successful, substantive
        // step with the highest step number — in a parallel run finish order
        // does not matter. `write_final_output` reads it at the end.
        if error.is_none() && !is_utility_kind(kind) {
            self.note_content_step(base_name);
        }
        lines
    }

    /// Publish the complete local deliverable atomically. Only the bounded
    /// attachment preview is copied into memory.
    pub fn write_final_output(&self) -> Option<Vec<u8>> {
        use std::io::Read as _;
        let dir = self.dir.as_ref()?;
        let (_, base) = self
            .content_step
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        let target = dir.join(FINAL_OUTPUT_FILE);
        let source = otto_core::paths::resolves_under(dir, &dir.join(format!("{base}.md")))?;
        if !source.is_file() {
            return None;
        }
        let result = self.atomic_write(&target, |tmp| std::fs::copy(&source, tmp).map(|_| ()));
        if let Err(e) = result {
            tracing::warn!("workflow-context({}): final output: {e}", self.run_id);
            return None;
        }
        let mut bytes = Vec::new();
        let file = std::fs::File::open(&target).ok()?;
        file.take((OUTPUT_JSON_CAP + 1) as u64)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > OUTPUT_JSON_CAP {
            bytes.truncate(OUTPUT_JSON_CAP);
            bytes.extend_from_slice(
                b"\n[Attachment truncated. See final-output.md in Otto for the full file.]",
            );
        }
        Some(bytes)
    }

    /// The full `[workflow context]` preamble for an agent-backed step: reads
    /// what's actually on disk for this run (instructions.md/prompt.md/repos)
    /// so every call site stays in sync without re-deriving the flags itself,
    /// builds the step's own handoff-file name via `step_base_name`, and hands
    /// off to `agent_preamble`. Disabled context files ⇒ `""` (no dir to point
    /// an agent at), matching every other best-effort method here.
    pub fn preamble_for(
        &self,
        step_no: usize,
        display_name: &str,
        iter: Option<u64>,
        inner_idx: Option<usize>,
    ) -> String {
        let listed = self
            .listed
            .lock()
            .ok()
            .and_then(|m| m.get(&step_no).cloned());
        let prior = match listed {
            Some(set) => self.list_step_mds_of(&set),
            None => self.list_step_mds(),
        };
        let mut latest = std::collections::HashMap::new();
        for name in &prior {
            if let Some((base, i)) = handoff_iteration(name) {
                latest
                    .entry(base)
                    .and_modify(|newest: &mut u64| *newest = (*newest).max(i))
                    .or_insert(i);
            }
        }
        let prior: Vec<_> = prior
            .iter()
            .filter(|name| {
                handoff_iteration(name).is_none_or(|(base, i)| latest.get(base) == Some(&i))
            })
            .cloned()
            .collect();
        self.preamble_listing(step_no, display_name, iter, inner_idx, &prior)
    }

    /// Under parallelism the engine names, before step `step_no` starts, the
    /// step numbers whose files its preamble lists: its settled ancestors'
    /// (and its own, for a loop's earlier iterations), engine.md §5.2.
    pub fn set_listed_steps(&self, step_no: usize, step_nos: std::collections::HashSet<u32>) {
        if let Ok(mut m) = self.listed.lock() {
            m.insert(step_no, step_nos);
        }
    }

    /// [`RunContextFiles::preamble_for`] with the prior step files given by
    /// the caller: under parallelism the engine lists only the node's settled
    /// ancestors' files ([`RunContextFiles::list_step_mds_of`], engine.md
    /// §5.2), so the listing never depends on which sibling finished first.
    pub fn preamble_listing(
        &self,
        step_no: usize,
        display_name: &str,
        iter: Option<u64>,
        inner_idx: Option<usize>,
        prior_mds: &[String],
    ) -> String {
        let Some(dir) = self.dir_str() else {
            return String::new();
        };
        let own_md = format!(
            "{}.md",
            step_base_name(step_no, display_name, iter, inner_idx)
        );
        let mut preamble = agent_preamble(
            &dir,
            self.has_file(INSTRUCTIONS_FILE),
            self.has_file(PROMPT_FILE),
            !self.repos().is_empty(),
            prior_mds,
            &own_md,
        );
        if self.has_file("previous-review.md") {
            preamble.push_str("\nRe-review: read previous-review.md and the previous outputs it links. They are historical evidence. Refresh current PR refs, verify every prior finding, reuse only unchanged context, and score the new revision.\n");
        }
        preamble
    }

    fn write_repos_json(&self, repos: &[RepoEntry]) {
        let json = serde_json::to_string_pretty(repos).unwrap_or_else(|_| "[]".into());
        self.write_file("repos.json", &json);
    }

    /// Pretty-print `value` up to `cap` bytes without allocating past the cap.
    pub(crate) fn bounded_pretty_json(value: &impl serde::Serialize, cap: usize) -> String {
        struct CapWriter {
            buf: Vec<u8>,
            cap: usize,
            truncated: bool,
        }
        impl std::io::Write for CapWriter {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                let rem = self.cap.saturating_sub(self.buf.len());
                if rem == 0 {
                    self.truncated = true;
                    return Err(std::io::Error::other("cap reached"));
                }
                if data.len() > rem {
                    self.buf.extend_from_slice(&data[..rem]);
                    self.truncated = true;
                    return Err(std::io::Error::other("cap reached"));
                }
                self.buf.extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut w = CapWriter {
            buf: Vec::with_capacity(cap.min(64 * 1024)),
            cap,
            truncated: false,
        };
        let _ = serde_json::to_writer_pretty(&mut w, value);
        let mut end = w.buf.len();
        // Trim any incomplete trailing UTF-8 sequence if stopped mid-codepoint.
        while end > 0 && std::str::from_utf8(&w.buf[..end]).is_err() {
            end -= 1;
        }
        w.buf.truncate(end);
        let mut out = String::from_utf8(w.buf).unwrap_or_default();
        if w.truncated {
            out.push_str("\n… [truncated by otto: output exceeded 5 MiB]");
        }
        out
    }

    /// Best-effort write; warns (never errors). True on success.
    fn write_file(&self, name: &str, content: &str) -> bool {
        self.write_bytes(name, content.as_bytes())
    }

    /// Write through a temp file in the same directory and `rename` it over
    /// the target, so a reader (an agent, a sibling step) sees the old or the
    /// new file, never a half-written one.
    fn write_bytes(&self, name: &str, content: &[u8]) -> bool {
        let Some(dir) = &self.dir else { return false };
        let target = dir.join(name);
        match self.atomic_write(&target, |tmp| std::fs::write(tmp, content)) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(
                    "workflow-context({}): write {name} failed: {e}",
                    self.run_id
                );
                false
            }
        }
    }

    fn atomic_write(
        &self,
        target: &Path,
        write: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = target.with_file_name(format!(
            ".{}.tmp-{}-{seq}",
            target
                .file_name()
                .map(|f| f.to_string_lossy())
                .unwrap_or_default(),
            std::process::id()
        ));
        let result = write(&tmp).and_then(|()| std::fs::rename(&tmp, target));
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn slug_sanitizes_and_caps() {
        assert_eq!(slug("Write tests for a story"), "write-tests-for-a-story");
        assert_eq!(slug("  Fix / retry #2  "), "fix-retry-2");
        assert!(slug(&"x".repeat(100)).len() <= 40);
        assert_eq!(slug(""), "step");
        assert_eq!(slug("---"), "step");
    }

    #[test]
    fn step_names_match_user_convention() {
        assert_eq!(
            step_base_name(1, "Gather info", None, None),
            "step1-gather-info"
        );
        assert_eq!(
            step_base_name(3, "review", Some(2), None),
            "step3-review-iter2"
        );
        assert_eq!(
            step_base_name(3, "review", Some(2), Some(1)),
            "step3-review-1-iter2"
        );
    }

    #[test]
    fn parse_entries_tolerant_and_shaped() {
        let v = json!([
            {"repo": "otto_os", "type": "branch", "name": "feat/x", "source": "main"},
            {"repo": "~/wt/k", "type": "worktree", "name": "~/wt/k"},
            {"nonsense": true},
            "junk"
        ]);
        let e = parse_repo_entries(&v);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].kind, "branch");
        assert_eq!(e[0].source.as_deref(), Some("main"));
        assert_eq!(e[1].kind, "worktree");
        assert!(e[1].source.is_none());
        assert!(parse_repo_entries(&json!(null)).is_empty());
        assert!(parse_repo_entries(&json!({"repo": "x"})).is_empty());
    }

    #[test]
    fn entry_to_target_skips_nulls() {
        let e = RepoEntry {
            repo: "r".into(),
            repo_id: Some("R1".into()),
            repo_name: None,
            kind: "branch".into(),
            name: "feat".into(),
            source: None,
            worktree: Some("/w".into()),
            base: Some("develop".into()),
            ..Default::default()
        };
        let t = entry_to_target(&e);
        assert_eq!(
            t,
            json!({"repo_id": "R1", "worktree": "/w", "base": "develop"})
        );
    }

    /// One resolved repo entry — a sample non-empty `repos` list for tests
    /// that only care that repos WERE declared, not the specific shape.
    fn sample_repos() -> Vec<RepoEntry> {
        vec![RepoEntry {
            repo: "otto_os".into(),
            repo_id: Some("r1".into()),
            repo_name: None,
            kind: "branch".into(),
            name: "feat/x".into(),
            source: Some("main".into()),
            worktree: Some("/w/x".into()),
            base: Some("main".into()),
            ..Default::default()
        }]
    }

    #[test]
    fn instruction_lists_mission_repos_steps() {
        let repos = sample_repos();
        let input = json!({"msg": "Write tests", "goals": ["tests pass"], "trigger": "chat"});
        let md = render_brief(
            "UI-TEST",
            "desc",
            "run1",
            &input,
            &repos,
            &[
                ("Start".into(), "manual_trigger".into()),
                ("Write tests".into(), "agent_prompt".into()),
            ],
            false,
            false,
        );
        assert!(md.contains("run-brief.md"), "self-references its filename");
        assert!(
            md.contains("feat/x") && md.contains("main"),
            "repos table has work + source"
        );
        assert!(md.contains("Write tests"));
        assert!(md.contains("repos.json"));
        assert!(md.contains("Trigger: chat"));
        assert!(md.contains("tests pass"));
        assert!(
            md.contains("step{N}-{name}.md"),
            "explains the step-file protocol"
        );
    }

    #[test]
    fn brief_conditional_sections() {
        let md = render_brief(
            "W",
            "",
            "r1",
            &json!({"prompt":"do it"}),
            &[],
            &[],
            true,
            true,
        );
        assert!(md.contains("run-brief.md") && !md.contains("wf-r1-instruction"));
        assert!(md.contains("instructions.md") && md.contains("prompt.md"));
        assert!(
            !md.contains("repos.json"),
            "no repos declared → no repos.json guidance"
        );
        assert!(
            md.contains("## Repos & branches") && md.contains("_No repos declared for this run._"),
            "empty case still gets the heading + placeholder as signal"
        );
        let md2 = render_brief(
            "W",
            "",
            "r1",
            &json!({}),
            &sample_repos(),
            &[],
            false,
            false,
        );
        assert!(md2.contains("repos.json"));
        assert!(
            !md2.contains("instructions.md — standing"),
            "no instructions → not referenced"
        );
    }

    #[test]
    fn brief_mission_dedups_msg_equal_to_prompt() {
        // normalize_prompt copies msg into prompt when prompt is absent — the
        // brief must not then show the identical line twice under two labels.
        let md = render_brief(
            "W",
            "",
            "r1",
            &json!({"msg": "do it", "prompt": "do it"}),
            &[],
            &[],
            false,
            false,
        );
        assert!(md.contains("**Prompt:** do it"));
        assert!(
            !md.contains("**Message:** do it"),
            "msg row skipped when identical to prompt"
        );
        // Distinct msg/prompt still both render.
        let md2 = render_brief(
            "W",
            "",
            "r1",
            &json!({"msg": "raw msg", "prompt": "distinct prompt"}),
            &[],
            &[],
            false,
            false,
        );
        assert!(
            md2.contains("**Message:** raw msg") && md2.contains("**Prompt:** distinct prompt")
        );
    }

    #[test]
    fn step_md_full_reply_never_truncated() {
        let long = "x".repeat(20_000);
        let md = render_step_md(
            "agent_prompt",
            "fix",
            &json!({"reply": long.clone()}),
            &[],
            None,
        );
        assert!(md.contains(&long), "full reply, no truncation");
        let md = render_step_md(
            "review_run",
            "review",
            &json!({"score": 55, "passed": false, "findings": ["a", "b"]}),
            &["log1".into()],
            None,
        );
        assert!(md.contains("55") && md.contains("\"a\"") && md.contains("\"b\""));
        assert!(md.contains("log1"));
        let md = render_step_md(
            "http_request",
            "call",
            &json!({"status": 200}),
            &[],
            Some("boom"),
        );
        assert!(md.contains("boom"));
    }

    #[test]
    fn preamble_names_files_and_own_target() {
        let p = agent_preamble("/d", true, true, true, &["step1-a.md".into()], "step2-b.md");
        assert!(p.contains("/d") && p.contains("run-brief.md"));
        assert!(p.contains("step1-a.md") && p.contains("step2-b.md"));
        let p = agent_preamble("/d", false, false, false, &[], "step1-a.md");
        assert!(p.contains("first step"));
    }

    #[test]
    fn preamble_conditional_files() {
        let p = agent_preamble("/d", true, true, false, &[], "step1-a.md");
        assert!(p.contains("instructions.md") && p.contains("by the letter"));
        assert!(p.contains("prompt.md") && p.contains("run-brief.md"));
        assert!(!p.contains("repos.json"));
        let p2 = agent_preamble("/d", false, false, true, &[], "step1-a.md");
        assert!(!p2.contains("instructions.md") && !p2.contains("prompt.md"));
        assert!(p2.contains("repos.json"));
    }

    #[test]
    fn files_lifecycle_write_and_fallback() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "r1");
        assert!(f.dir_str().unwrap().ends_with("workflow-context/r1"));
        f.write_brief("# hi");
        assert!(td.path().join("workflow-context/r1/run-brief.md").exists());
        let logs = f.persist_step("step1-a", "log", "a", &json!({"k": "v"}), &[], None, None);
        assert!(td.path().join("workflow-context/r1/step1-a.md").exists());
        assert!(td
            .path()
            .join("workflow-context/r1/step1-a.output.json")
            .exists());
        assert!(!logs.is_empty());
        assert_eq!(f.list_step_mds(), vec!["step1-a.md".to_string()]);
        // Disabled handle: everything no-ops.
        let d = RunContextFiles::disabled("rX");
        assert!(d.dir_str().is_none());
        assert!(d
            .persist_step("s", "log", "a", &json!({}), &[], None, None)
            .is_empty());
    }

    #[test]
    fn named_writes_and_has_file() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "r6");
        assert_eq!(RUN_BRIEF_FILE, "run-brief.md");
        assert!(!f.has_file("instructions.md"));
        f.write_instructions_md("standing rules");
        assert!(f.has_file("instructions.md"));
        f.write_prompt_md("the ask");
        assert!(f.has_file("prompt.md"));
        assert!(f.write_named("jira-ABC-1.md", "ticket body"));
        assert!(f.has_file("jira-ABC-1.md"));
        assert_eq!(
            std::fs::read_to_string(td.path().join("workflow-context/r6/jira-ABC-1.md")).unwrap(),
            "ticket body"
        );
        // Disabled handle: no-ops, never panics.
        let d = RunContextFiles::disabled("rY");
        assert!(!d.has_file("prompt.md"));
        assert!(!d.write_named("x.md", "y"));
    }

    #[test]
    fn resumed_context_adopts_existing_deliverable_without_overwriting_it() {
        let td = tempfile::tempdir().unwrap();
        let first = RunContextFiles::create(td.path(), "resume");
        assert!(first.write_named("step2-report.md", "curated report"));
        let resumed = RunContextFiles::create(td.path(), "resume");
        resumed.adopt_step("step2-report", "agent_prompt");
        resumed.adopt_step("step3-notify", "channel_notify");
        assert_eq!(resumed.write_final_output().unwrap(), b"curated report");
        assert_eq!(
            resumed.read_named("step2-report.md").as_deref(),
            Some("curated report")
        );
    }

    #[test]
    fn final_output_last_content_step() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "r9");
        f.persist_step(
            "step1-prep",
            "prepare_context",
            "prep",
            &json!({"jira":{"found":false}}),
            &[],
            None,
            None,
        );
        f.persist_step(
            "step2-report",
            "agent_prompt",
            "report",
            &json!({"reply":"THE DELIVERABLE"}),
            &[],
            None,
            None,
        );
        f.persist_step(
            "step3-notify",
            "channel_notify",
            "notify",
            &json!({"sent":true}),
            &[],
            None,
            None,
        );
        let bytes = f.write_final_output().expect("copied");
        let s = String::from_utf8(bytes).unwrap();
        assert!(s.contains("THE DELIVERABLE"));
        assert!(td
            .path()
            .join("workflow-context/r9/final-output.md")
            .exists());
    }

    #[test]
    fn final_output_skips_errored_and_handles_none() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "r10");
        f.persist_step(
            "step1-x",
            "agent_prompt",
            "x",
            &Value::Null,
            &[],
            Some("boom"),
            None,
        );
        assert!(
            f.write_final_output().is_none(),
            "errored step is not a deliverable"
        );
        let d = RunContextFiles::disabled("r11");
        assert!(d.write_final_output().is_none());
    }

    #[test]
    fn persist_step_respects_agent_file_only_from_winning_attempt() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "r2");
        let p = td.path().join("workflow-context/r2/step1-b.md");
        // Stale file from a FAILED earlier attempt (mtime before the winning
        // attempt started) must be replaced by the engine fallback.
        std::fs::write(&p, "stale attempt summary").unwrap();
        let stale_mtime = std::fs::metadata(&p).unwrap().modified().unwrap();
        let attempt_started = stale_mtime + std::time::Duration::from_secs(1);
        f.persist_step(
            "step1-b",
            "agent_prompt",
            "b",
            &json!({"reply": "fresh full reply"}),
            &[],
            None,
            Some(attempt_started),
        );
        let got = std::fs::read_to_string(&p).unwrap();
        assert!(
            got.contains("fresh full reply"),
            "stale file replaced: {got}"
        );
        // A file written DURING the winning attempt is the agent's handoff — kept.
        std::fs::write(&p, "agent wrote this").unwrap();
        let before =
            std::fs::metadata(&p).unwrap().modified().unwrap() - std::time::Duration::from_secs(1);
        f.persist_step(
            "step1-b",
            "agent_prompt",
            "b",
            &json!({"reply": "engine fallback"}),
            &[],
            None,
            Some(before),
        );
        assert!(std::fs::read_to_string(&p)
            .unwrap()
            .contains("agent wrote this"));
    }

    #[test]
    fn output_json_capped_with_marker() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "r3");
        let big = json!({"blob": "y".repeat(6 * 1024 * 1024)});
        f.persist_step("step1-c", "transform", "c", &big, &[], None, None);
        let raw =
            std::fs::read_to_string(td.path().join("workflow-context/r3/step1-c.output.json"))
                .unwrap();
        assert!(raw.len() <= OUTPUT_JSON_CAP + 1024);
        assert!(raw.contains("truncated"), "cap leaves an explicit marker");
    }

    #[test]
    fn all_declared_errored_guards_only_total_failure() {
        let ok = RepoEntry {
            repo: "good".into(),
            repo_id: Some("G".into()),
            repo_name: None,
            kind: "branch".into(),
            name: "feat".into(),
            source: None,
            worktree: Some("/w".into()),
            base: None,
            ..Default::default()
        };
        let bad = RepoEntry {
            repo: "typo".into(),
            repo_id: None,
            repo_name: None,
            kind: "branch".into(),
            name: "feat/typo".into(),
            source: None,
            worktree: None,
            base: None,
            error: Some("branch 'feat/typo' is not checked out anywhere in typo".into()),
            base_branch: None,
            checkout_failed: false,
        };
        // No declarations at all → legacy fallback allowed.
        assert!(all_declared_errored(&[]).is_none());
        // A valid entry among errors → proceed on the valid ones.
        assert!(all_declared_errored(&[bad.clone(), ok]).is_none());
        // EVERY declaration errored → the actionable message, never a silent
        // fallback to the run cwd.
        let msg = all_declared_errored(&[bad]).unwrap();
        assert!(
            msg.contains("typo") && msg.contains("not checked out"),
            "{msg}"
        );
    }

    #[test]
    fn list_step_mds_sorts_numerically() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "r5");
        for n in ["step10-late", "step2-early", "step1-first"] {
            f.persist_step(n, "log", "x", &json!({}), &[], None, None);
        }
        assert_eq!(
            f.list_step_mds(),
            vec!["step1-first.md", "step2-early.md", "step10-late.md"]
        );
    }

    #[test]
    fn merge_published_declared_source_wins() {
        let f = RunContextFiles::disabled("r4");
        f.set_repos(vec![RepoEntry {
            repo: "a".into(),
            repo_id: Some("A".into()),
            repo_name: None,
            kind: "branch".into(),
            name: "feat".into(),
            source: Some("develop".into()),
            worktree: None,
            base: Some("develop".into()),
            ..Default::default()
        }]);
        f.merge_published("A", Some("main"), Some("/w/a")); // published base must NOT clobber declared source
        let r = f.repos();
        assert_eq!(r[0].base.as_deref(), Some("develop"));
        assert_eq!(r[0].worktree.as_deref(), Some("/w/a"));
        f.merge_published("B", Some("master"), Some("/w/b")); // unknown repo appends a discovered entry
        assert_eq!(f.repos().len(), 2);
        assert_eq!(f.repos()[1].base.as_deref(), Some("master"));
    }

    #[test]
    fn ticket_and_step_briefs_are_readable_for_the_reviewers() {
        // review_run is not an agent node, so it never gets the context-dir
        // preamble the other kinds read. It builds the reviewers' context from
        // these two accessors instead — without them the reviewers see the diff
        // and nothing else, and re-report documented behavior as a new defect.
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "r6");
        assert_eq!(f.read_jira_md(), None, "no ticket fetched yet");
        assert_eq!(f.read_named("nope.md"), None);

        f.write_named("jira-ABC-1.md", "# ABC-1\nConfirmed with the provider.");
        f.persist_step(
            "step1-checkout",
            "agent_prompt",
            "x",
            &json!({}),
            &[],
            None,
            None,
        );
        f.persist_step(
            "step2-gather",
            "agent_prompt",
            "y",
            &json!({}),
            &[],
            None,
            None,
        );

        assert!(f
            .read_jira_md()
            .unwrap()
            .contains("Confirmed with the provider"));
        assert_eq!(
            f.list_step_mds(),
            vec![
                "step1-checkout.md".to_string(),
                "step2-gather.md".to_string()
            ]
        );
        assert!(f.read_named("step2-gather.md").is_some());

        // Disabled handle (files off): no context, never an error.
        let d = RunContextFiles::disabled("rX");
        assert_eq!(d.read_jira_md(), None);
        assert_eq!(d.read_named("jira-ABC-1.md"), None);
    }

    #[test]
    fn a_steps_edit_to_repos_json_is_read_back_and_survives_merge() {
        // The checkout step corrects the base on disk (the run was declared with
        // the PR's own source branch); the engine must honor that edit and must
        // not overwrite it from run-start memory on the next merge.
        let tmp = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(tmp.path(), "r5");
        f.set_repos(vec![RepoEntry {
            repo: "~/svc".into(),
            repo_id: Some("R1".into()),
            repo_name: None,
            kind: "worktree".into(),
            name: "~/svc".into(),
            source: None,
            worktree: Some("/w/e".into()),
            base: Some("feature/X-1".into()), // the bad base, as declared
            ..Default::default()
        }]);
        let path = tmp
            .path()
            .join("workflow-context")
            .join("r5")
            .join("repos.json");
        let mut entries: Vec<RepoEntry> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        entries[0].source = Some("feature/X-1".into());
        entries[0].base = Some("develop".into()); // what the step discovered
        std::fs::write(&path, serde_json::to_string_pretty(&entries).unwrap()).unwrap();

        assert_eq!(f.repos()[0].base.as_deref(), Some("develop"));
        assert_eq!(f.repos()[0].source.as_deref(), Some("feature/X-1"));

        // A later publish must not resurrect the declared value.
        f.merge_published("R1", Some("feature/X-1"), Some("/w/e"));
        assert_eq!(f.repos()[0].base.as_deref(), Some("develop"));
        let on_disk: Vec<RepoEntry> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(on_disk[0].base.as_deref(), Some("develop"));

        // Garbage on disk never blanks the registry.
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(f.repos()[0].base.as_deref(), Some("develop"));
    }

    #[test]
    fn base_branch_survives_every_engine_rewrite_of_repos_json() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "rb");
        f.set_repos(vec![RepoEntry {
            repo: "r".into(),
            repo_id: Some("rid".into()),
            kind: "worktree".into(),
            name: "/w".into(),
            ..Default::default()
        }]);
        // The Checkout step writes the destination into the file …
        let path = td.path().join("workflow-context/rb/repos.json");
        std::fs::write(
            &path,
            r#"[{"repo":"r","repo_id":"rid","type":"worktree","name":"/w","source":"feature/x","base":"0123abc","base_branch":"develop"}]"#,
        )
        .unwrap();
        // … and the next engine write (every agent step's settle) keeps it;
        // a set `source` keeps the merge-base too.
        f.merge_published("rid", Some("main"), Some("/w"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"base_branch\": \"develop\""), "{text}");
        assert_eq!(f.repos()[0].base_branch.as_deref(), Some("develop"));
        assert_eq!(f.repos()[0].base.as_deref(), Some("0123abc"));
    }

    /// Engine writers run side by side now: every `update_repos` lands, and a
    /// reader of `repos.json` never sees a half-written file.
    #[test]
    #[allow(clippy::disallowed_methods)] // a sync test
    fn concurrent_registry_writes_all_land_and_readers_never_see_a_partial_file() {
        for round in 0..20 {
            let td = tempfile::tempdir().unwrap();
            let f = std::sync::Arc::new(RunContextFiles::create(td.path(), "rc"));
            f.set_repos(vec![]);
            let path = td.path().join("workflow-context/rc/repos.json");
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let reader = {
                let (path, stop) = (path.clone(), stop.clone());
                std::thread::spawn(move || {
                    let mut reads = 0;
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        let text = std::fs::read_to_string(&path).unwrap();
                        serde_json::from_str::<Vec<RepoEntry>>(&text)
                            .unwrap_or_else(|e| panic!("partial repos.json ({e}): {text}"));
                        reads += 1;
                    }
                    reads
                })
            };
            let writers: Vec<_> = (0..8)
                .map(|i| {
                    let f = f.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_micros(
                            ((i * 37 + round) % 11) * 100,
                        ));
                        f.merge_published(
                            &format!("repo-{i}"),
                            Some("main"),
                            Some(&format!("/w/{i}")),
                        );
                    })
                })
                .collect();
            for w in writers {
                w.join().unwrap();
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(reader.join().unwrap() > 0);
            let mut ids: Vec<String> = f.repos().into_iter().filter_map(|e| e.repo_id).collect();
            ids.sort();
            assert_eq!(
                ids,
                (0..8).map(|i| format!("repo-{i}")).collect::<Vec<_>>(),
                "round {round}"
            );
            let left: Vec<String> = std::fs::read_dir(td.path().join("workflow-context/rc"))
                .unwrap()
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|n| n.contains(".tmp-"))
                .collect();
            assert!(left.is_empty(), "no temp files left: {left:?}");
        }
    }

    #[test]
    fn update_repos_returns_its_result_and_writes_once() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "ru");
        let n = f.update_repos(|r| {
            r.push(RepoEntry {
                repo: "a".into(),
                name: "a".into(),
                ..Default::default()
            });
            r.len()
        });
        assert_eq!(n, 1);
        assert_eq!(f.repos().len(), 1);
    }

    /// In a parallel run the deliverable is the highest-numbered successful
    /// content step, not the one that finished last.
    #[test]
    fn final_output_is_the_highest_step_number_whatever_the_finish_order() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "rp");
        let step = |base: &str, reply: &str| {
            f.persist_step(
                base,
                "agent_prompt",
                base,
                &json!({ "reply": reply }),
                &[],
                None,
                None,
            );
        };
        step("step6-summary", "SIX");
        step("step5-gates", "FIVE"); // finished after step 6
        let s = String::from_utf8(f.write_final_output().unwrap()).unwrap();
        assert!(s.contains("SIX"), "{s}");
        // A later iteration of the same step wins.
        step("step7-review-iter1", "ITER1");
        step("step7-review-iter2", "ITER2");
        let s = String::from_utf8(f.write_final_output().unwrap()).unwrap();
        assert!(s.contains("ITER2"), "{s}");
        assert_eq!(step_no_of("step12-x-iter3.md"), Some(12));
        assert_eq!(step_no_of("run-brief.md"), None);
    }

    #[test]
    fn a_step_reads_only_the_listing_its_caller_gives() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "rl");
        for name in [
            "step1-start",
            "step2-vault",
            "step3-gates",
            "step4-review-iter1",
            "step4-review-iter2",
            "step10-tail",
        ] {
            f.write_named(&format!("{name}.md"), "x");
        }
        let ancestors = std::collections::HashSet::from([1, 4, 10]);
        let listing = f.list_step_mds_of(&ancestors);
        assert_eq!(
            listing,
            [
                "step1-start.md",
                "step4-review-iter1.md",
                "step4-review-iter2.md",
                "step10-tail.md"
            ]
        );
        let p = f.preamble_listing(11, "next", None, None, &listing);
        assert!(
            p.contains("Prior step summaries: step1-start.md, step4-review-iter1.md"),
            "{p}"
        );
        assert!(
            !p.contains("step2-vault.md") && !p.contains("step3-gates.md"),
            "{p}"
        );
        // The old entry point still lists every step file.
        assert!(f
            .preamble_for(11, "next", None, None)
            .contains("step3-gates.md"));
    }

    #[test]
    fn read_confined_refuses_names_and_links_that_leave_the_run_dir() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "rx");
        let dir = td.path().join("workflow-context/rx");
        std::fs::write(td.path().join("secret.txt"), "SECRET").unwrap();
        f.write_named("go-standards-evals.md", "gates");
        std::fs::create_dir_all(dir.join("attachments")).unwrap();
        std::fs::write(dir.join("attachments/a.txt"), "att").unwrap();
        std::os::unix::fs::symlink(td.path().join("secret.txt"), dir.join("link.md")).unwrap();
        assert_eq!(
            f.read_confined("go-standards-evals.md").as_deref(),
            Some("gates")
        );
        assert_eq!(f.read_confined("attachments/a.txt").as_deref(), Some("att"));
        for bad in [
            "../../secret.txt",
            "../rx/../../secret.txt",
            "link.md",
            "missing.md",
        ] {
            assert_eq!(f.read_confined(bad), None, "{bad}");
        }
        let abs = td.path().join("secret.txt");
        assert_eq!(f.read_confined(abs.to_str().unwrap()), None, "absolute");
        assert_eq!(
            f.read_named("../../secret.txt").as_deref(),
            Some("SECRET"),
            "why read_named stays engine-internal"
        );
        // CR1-066: a runaway file is read up to the cap, not whole.
        std::fs::write(
            dir.join("big.md"),
            "x".repeat(READ_CONFINED_CAP as usize + 10),
        )
        .unwrap();
        assert_eq!(
            f.read_confined("big.md").map(|s| s.len()),
            Some(READ_CONFINED_CAP as usize)
        );
    }

    #[test]
    fn bare_names() {
        for ok in ["go-standards-evals.md", "x.output.json", "a b.md"] {
            assert!(is_bare_name(ok), "{ok}");
        }
        for bad in [
            "",
            " ",
            "/etc/passwd",
            "../x",
            "a/b.md",
            "a\\b",
            "..",
            ".",
            " . ",
            "x\0y",
            "a..b",
        ] {
            assert!(!is_bare_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn context_recovers_from_poisoned_repos_and_content_step_locks() {
        let td = tempfile::tempdir().unwrap();
        let f = RunContextFiles::create(td.path(), "run-poison");
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = f.repos.lock().unwrap();
            panic!("poison repos");
        }));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = f.content_step.lock().unwrap();
            panic!("poison content_step");
        }));
        f.set_repos(vec![]);
        assert!(f.repos().is_empty());
        assert_eq!(f.update_repos(|r| r.len()), 0);
        f.note_content_step("step1-draft");
        assert!(f.write_final_output().is_none());
    }
}
