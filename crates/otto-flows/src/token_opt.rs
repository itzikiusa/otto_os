use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Component, Path};
use std::process::Stdio;
use std::time::Duration;

use otto_core::{Error, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::types::{
    CheckKind, CheckStatus, ReportFlowFindingReq, ThreadFlowCheck, ThreadFlowFinding,
    ThreadFlowRun, ThreadFlowTask,
};

fn command(cwd: &Path) -> tokio::process::Command {
    let mut cmd = otto_git_cmd::hardened_command();
    cmd.current_dir(cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env("GIT_LITERAL_PATHSPECS", "1");
    cmd
}

async fn output(cmd: &mut tokio::process::Command) -> Result<std::process::Output> {
    output_within(cmd, GIT_SECS).await
}

/// No work is cut because a repository is large or the disk is busy: this only
/// ends a git command that never comes back. `hardened_command` sets
/// `kill_on_drop`, so it also stops the child.
const GIT_SECS: u64 = 60 * 60;

async fn output_within(
    cmd: &mut tokio::process::Command,
    secs: u64,
) -> Result<std::process::Output> {
    tokio::time::timeout(Duration::from_secs(secs), cmd.output())
        .await
        .map_err(|_| Error::Upstream("flow git command timed out".into()))?
        .map_err(|e| Error::Upstream(format!("flow git command: {e}")))
}

fn checked(out: std::process::Output) -> Result<Vec<u8>> {
    if out.status.success() {
        Ok(out.stdout)
    } else {
        let error = String::from_utf8_lossy(&out.stderr);
        Err(Error::Conflict(format!(
            "flow git command: {}",
            clip(error.trim(), 1500)
        )))
    }
}

pub(crate) async fn git(cwd: &Path, args: &[&str]) -> Result<Vec<u8>> {
    checked(output(command(cwd).args(args)).await?)
}

/// [`git`] that only looks, in a worktree an agent works in: it never takes
/// the index lock the agent's own Git needs.
pub(crate) async fn peek(cwd: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut cmd = command(cwd);
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .args(["-c", "diff.autoRefreshIndex=false"])
        .args(args);
    checked(output(&mut cmd).await?)
}

pub(crate) async fn git_root(cwd: &Path) -> Result<Option<String>> {
    let out = output(command(cwd).args(["rev-parse", "--show-toplevel"])).await?;
    if !out.status.success() {
        return Ok(None);
    }
    let root = String::from_utf8(out.stdout)
        .map_err(|_| Error::Invalid("Git root must be UTF-8".into()))?;
    Ok(Some(root.strip_suffix('\n').unwrap_or(&root).to_string()))
}

/// The Git repositories side by side under `cwd` (itself outside Git), as
/// folders relative to it: at most three levels down, never inside a
/// repository, a hidden or build folder, or `skip` (Otto's worktrees).
pub(crate) async fn nested_roots(cwd: &Path, skip: &Path) -> Result<Vec<String>> {
    let mut roots = Vec::new();
    let mut level = vec![cwd.to_path_buf()];
    for _ in 0..3 {
        let mut next = Vec::new();
        for dir in level {
            let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
                continue;
            };
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with('.')
                    || matches!(&*name, "node_modules" | "target" | "vendor")
                    || path.starts_with(skip)
                    || !entry.file_type().await.is_ok_and(|t| t.is_dir())
                {
                    continue;
                }
                if tokio::fs::symlink_metadata(path.join(".git"))
                    .await
                    .is_err()
                {
                    next.push(path);
                } else if git_root(&path).await?.as_deref() == path.to_str()
                    && let Ok(rel) = path.strip_prefix(cwd)
                {
                    roots.push(rel.to_string_lossy().into_owned());
                }
            }
        }
        level = next;
    }
    roots.sort();
    Ok(roots)
}

/// Copy the regular files of `cwd` that lie outside the repositories at
/// `rels` into `mirror`, read-only, along the folders that lead to them;
/// never a hidden file (`.env`) or one over 1 MB (a dump or an archive),
/// since every checkout gets its own copy.
pub(crate) async fn copy_loose(cwd: &Path, mirror: &Path, rels: &[&str]) -> Result<()> {
    let internal = |e: std::io::Error| Error::Internal(format!("copying the flow folder: {e}"));
    let mut dirs = vec![String::new()];
    while let Some(dir) = dirs.pop() {
        let Ok(mut entries) = tokio::fs::read_dir(cwd.join(&dir)).await else {
            continue;
        };
        while let Some(entry) = entries.next_entry().await.map_err(internal)? {
            let rel = Path::new(&dir).join(entry.file_name());
            let rel = rel.to_string_lossy();
            let kind = entry.file_type().await.map_err(internal)?;
            let target = mirror.join(&*rel);
            if kind.is_dir()
                && rels.iter().any(|r| {
                    r.strip_prefix(&*rel)
                        .is_some_and(|rest| rest.starts_with('/'))
                })
            {
                dirs.push(rel.into_owned());
            } else if kind.is_file()
                && !tokio::fs::try_exists(&target).await.unwrap_or(false)
                && !entry.file_name().to_string_lossy().starts_with('.')
                && entry.metadata().await.map_err(internal)?.len() <= 1 << 20
            {
                tokio::fs::create_dir_all(target.parent().unwrap_or(mirror))
                    .await
                    .map_err(internal)?;
                tokio::fs::copy(entry.path(), &target)
                    .await
                    .map_err(internal)?;
                let mut mode = tokio::fs::metadata(&target)
                    .await
                    .map_err(internal)?
                    .permissions();
                mode.set_readonly(true);
                tokio::fs::set_permissions(&target, mode)
                    .await
                    .map_err(internal)?;
            }
        }
    }
    Ok(())
}

/// Bound retained output even for repositories with very large path lists or diffs.
async fn git_prefix(cwd: &Path, args: &[&str], limit: usize) -> Result<Vec<u8>> {
    let subcommand = args
        .first()
        .copied()
        .ok_or_else(|| Error::Internal("missing flow Git subcommand".into()))?;
    let mut cmd = command(cwd);
    if subcommand == "status" {
        cmd.env_remove("GIT_LITERAL_PATHSPECS");
    }
    let mut child = cmd
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Error::Upstream(format!("flow git command: {e}")))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::Internal("no git output pipe".into()))?;
    tokio::time::timeout(Duration::from_secs(GIT_SECS), async {
        let mut bytes = Vec::new();
        (&mut stdout)
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| Error::Upstream(format!("reading flow git: {e}")))?;
        if bytes.len() > limit {
            bytes.truncate(limit);
            // Stop and reap the writer instead of leaving it blocked on a full pipe.
            let _ = child.kill().await;
            return Ok(bytes);
        }
        let status = child
            .wait()
            .await
            .map_err(|e| Error::Upstream(format!("waiting for flow git: {e}")))?;
        if status.success() || (subcommand == "grep" && status.code() == Some(1)) {
            Ok(bytes)
        } else {
            Err(Error::Conflict(format!(
                "flow git {subcommand} returned {status}"
            )))
        }
    })
    .await
    .map_err(|_| Error::Upstream("flow git command timed out".into()))?
}

fn digest_path(path: &str) -> bool {
    !private_artifact(path)
        && !path
            .split('/')
            .any(|part| matches!(part, "node_modules" | "target" | ".git" | "vendor"))
}

/// The digest carries what an agent cannot cheaply look up itself: branch,
/// status, manifests and the folders two levels deep. Every agent can list
/// files, so the file list itself is not sent.
const DIGEST_MAX_BYTES: usize = 8 * 1024;

// Bound the JSON string on the wire, including quoting and escaping paths.
fn digest_text(text: &str, limit: usize) -> &str {
    let mut bytes = 2;
    for (index, ch) in text.char_indices() {
        bytes += match ch {
            '"' | '\\' | '\t' | '\n' | '\r' | '\u{8}' | '\u{c}' => 2,
            '\0'..='\u{1f}' => 6,
            _ => ch.len_utf8(),
        };
        if bytes > limit {
            return &text[..index];
        }
    }
    text
}

pub(crate) async fn build_context_digest(cwd: &str, git_cwd: Option<&str>) -> Result<Value> {
    let mut digest = json!({"cwd":digest_text(cwd, 768), "branch":null, "dirs":[], "manifests":[]});
    if let Some(root) = git_cwd {
        // Paths relative to the flow folder, as agents and task ownership see them.
        let path = Path::new(cwd);
        let excludes = private_excludes();
        let mut status_args = vec!["status", "--short", "-uall", "--", "."];
        status_args.extend(excludes.iter().map(String::as_str));
        let (branch, status, paths) = tokio::try_join!(
            git_prefix(path, &["rev-parse", "--abbrev-ref", "HEAD"], 512),
            git_prefix(path, &status_args, 2_000),
            git_prefix(
                path,
                &[
                    "ls-files",
                    "-z",
                    "--cached",
                    "--others",
                    "--exclude-standard"
                ],
                1_000_000
            ),
        )?;
        digest["branch"] = json!(digest_text(String::from_utf8_lossy(&branch).trim(), 160));
        digest["git_root"] = json!(digest_text(root, 768));
        digest["status"] = json!(digest_text(&String::from_utf8_lossy(&status), 2_000));
        let paths = String::from_utf8_lossy(&paths);
        let paths: Vec<_> = paths
            .split_inclusive('\0')
            .filter_map(|p| p.strip_suffix('\0'))
            .filter(|p| digest_path(p))
            .collect();
        for path in paths
            .iter()
            .copied()
            .filter(|p| {
                matches!(
                    Path::new(p).file_name().and_then(OsStr::to_str),
                    Some(
                        "Cargo.toml"
                            | "go.mod"
                            | "package.json"
                            | "pyproject.toml"
                            | "AGENTS.md"
                            | "Makefile"
                            | "pom.xml"
                            | "build.gradle"
                            | "README.md"
                    )
                )
            })
            .take(40)
        {
            push_digest(&mut digest, "manifests", path);
        }
        // A directory-level tree, two levels deep.
        let mut dirs = std::collections::BTreeMap::<&str, usize>::new();
        for path in &paths {
            for (end, _) in path.match_indices('/').take(2) {
                *dirs.entry(&path[..end]).or_default() += 1;
            }
        }
        for (dir, files) in dirs {
            if !push_digest(&mut digest, "dirs", &format!("{dir}/ ({files} files)")) {
                break;
            }
        }
    } else {
        let mut dirs = tokio::fs::read_dir(cwd)
            .await
            .map_err(|e| Error::Invalid(format!("cwd: {e}")))?;
        let mut names = Vec::new();
        for _ in 0..160 {
            let Some(item) = dirs
                .next_entry()
                .await
                .map_err(|e| Error::Internal(e.to_string()))?
            else {
                break;
            };
            let name = item.file_name().to_string_lossy().into_owned();
            if digest_path(&name) {
                names.push(name);
            }
        }
        names.sort_unstable();
        // The folder's own entries; a task's digest leaves them out.
        digest["entries"] = json!([]);
        for name in names {
            push_digest(&mut digest, "entries", &name);
        }
    }
    Ok(digest)
}

/// The digest of a folder holding several repositories (`(folder, root)`):
/// its own entries, then each repository's manifests and folders as paths
/// from the flow folder, and `repos` with each one's root and branch.
pub(crate) async fn build_multi_digest(cwd: &str, repos: &[(&str, &str)]) -> Result<Value> {
    let mut digest = build_context_digest(cwd, None).await?;
    let mut listed = Vec::new();
    for (rel, root) in repos {
        let folder = Path::new(cwd).join(rel);
        let one = build_context_digest(&folder.to_string_lossy(), Some(root)).await?;
        listed.push(json!({"folder": rel, "root": root, "branch": one["branch"]}));
        for field in ["manifests", "dirs"] {
            for item in one[field]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                push_digest(&mut digest, field, &format!("{rel}/{item}"));
            }
        }
    }
    digest["repos"] = json!(listed);
    Ok(digest)
}

fn push_digest(digest: &mut Value, field: &str, value: &str) -> bool {
    let item = json!(clip(value, 240));
    let fits = digest.to_string().len() + item.to_string().len() < DIGEST_MAX_BYTES;
    if fits && let Some(items) = digest.get_mut(field).and_then(Value::as_array_mut) {
        items.push(item);
    }
    fits
}

pub(crate) fn task_digest(digest: &Value) -> String {
    let manifests: Vec<_> = digest["manifests"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|manifest| digest_text(manifest, 100))
        .collect();
    json!({"branch":digest["branch"], "manifests":manifests, "dirs":digest["dirs"]}).to_string()
}

/// A run's context folder inside the agent's working directory.
pub(crate) fn context_dir(cwd: &Path, run: &str) -> std::path::PathBuf {
    cwd.join(".otto").join("context").join(run)
}

/// [`context_dir`] when none of `.otto`, `.otto/context` and the run's folder
/// is a link: a checkout could plant one to send the writes, or the cleanup's
/// removal, elsewhere.
pub(crate) async fn own_context_dir(cwd: &Path, run: &str) -> Option<std::path::PathBuf> {
    let dir = context_dir(cwd, run);
    for path in [
        cwd.join(".otto"),
        cwd.join(".otto").join("context"),
        dir.clone(),
    ] {
        if tokio::fs::symlink_metadata(&path)
            .await
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return None;
        }
    }
    Some(dir)
}

/// Hand `items` to an agent whole, as a JSON file in the run's context folder
/// inside the agent's working directory `cwd` (`.otto/context/<run>/<name>`):
/// every provider can read its own workspace, while some (agy) refuse paths
/// outside it. The folder ignores itself (a `*` .gitignore), so no status,
/// diff, commit or review picks it up; it goes when the run's worktrees do.
/// Returns the prompt text: the path and one `key. title` line per item,
/// instead of inlining a list a prompt budget would cut.
pub(crate) async fn context_file(
    cwd: &Path,
    run: &str,
    name: &str,
    items: &[Value],
    key: &str,
) -> Result<String> {
    // One field per line: line-based file readers never cut an item.
    let body = serde_json::to_string_pretty(items)?;
    let path = context_text(cwd, run, name, &body).await?;
    let mut index = String::with_capacity(items.len() * 48);
    for item in items {
        use std::fmt::Write as _;
        let title = clip(item["title"].as_str().unwrap_or_default(), 120);
        if let Some(id) = item[key].as_str() {
            let _ = write!(index, "\n{id}. {title}");
        } else {
            let _ = write!(index, "\n{}. {title}", item[key]);
        }
    }
    Ok(format!(
        "{} item(s); read the whole file {} (a JSON array, every field) before answering. Index:{index}",
        items.len(),
        path.display()
    ))
}

/// Write `body` as the file `name` of the run's context folder inside `cwd`
/// (see [`context_file`]). Returns its path.
pub(crate) async fn context_text(
    cwd: &Path,
    run: &str,
    name: &str,
    body: &str,
) -> Result<std::path::PathBuf> {
    let internal = |e: std::io::Error| Error::Internal(format!("flow context file: {e}"));
    let dir = own_context_dir(cwd, run).await.ok_or_else(|| {
        Error::Internal(format!(
            "flow context file: {} holds a link",
            cwd.join(".otto").display()
        ))
    })?;
    tokio::fs::create_dir_all(&dir).await.map_err(internal)?;
    let path = dir.join(name);
    for (file, body) in [(dir.join(".gitignore"), "*\n"), (path.clone(), body)] {
        // Atomic rename replaces (never follows) any symlink left in the folder.
        otto_core::fs_atomic::write_atomic_async(&file, body.as_bytes())
            .await
            .map_err(internal)?;
    }
    Ok(path)
}

/// A worker's brief: the whole request, its task with the blueprint's
/// context, and the checks linked to it.
pub(crate) fn slice_brief(
    run: &ThreadFlowRun,
    task: &ThreadFlowTask,
    checks: &[ThreadFlowCheck],
) -> String {
    let linked: Vec<_> = checks
        .iter()
        .filter(|c| {
            c.task_ids.contains(&task.id)
                && (c.task_ids.len() == 1 || (c.source == "record" && c.kind == CheckKind::Command))
                && !matches!(c.status, CheckStatus::NotRelevant | CheckStatus::Skipped)
        })
        .map(|c| {
            json!({"title": c.title, "detail": c.detail, "kind": c.kind, "priority": c.priority,
                "command": c.command, "how": c.how, "expect": c.expect})
        })
        .collect();
    let shared = checks
        .iter()
        .filter(|c| {
            c.task_ids.len() > 1
                && c.task_ids.contains(&task.id)
                && !(c.source == "record" && c.kind == CheckKind::Command)
                && !matches!(c.status, CheckStatus::NotRelevant | CheckStatus::Skipped)
        })
        .map(|c| c.title.as_str())
        .collect::<Vec<_>>();
    let shared = if shared.is_empty() {
        String::new()
    } else {
        format!(
            "\nShared acceptance criteria: {}. Verify runs these once on the integrated tree. Do not repeat shared suites, builds or benchmarks here. Run focused tests in this checkout.",
            json!(shared)
        )
    };
    let linked = if linked.is_empty() {
        String::new()
    } else {
        format!(
            "\nChecks this task must make pass (run them yourself and report the commands): {}",
            json!(linked)
        )
    };
    // A fix task owns the whole flow folder; a build task only its files.
    let owned = if task.owned_files == ["."] {
        "You may change any file in the flow folder the fix needs, including its tests; name every file you changed in your summary.".to_string()
    } else {
        format!(
            "Owned files (only these may be changed): {}",
            json!(task.owned_files)
        )
    };
    let context = if task.context.is_empty() {
        String::new()
    } else {
        format!("\n{}", task.context)
    };
    format!(
        "Shared context: thread flow {}. Overall request: {}\nExternal evidence links: {}\nTask {}: {}\n{}{context}{linked}{shared}\n{owned}\n\
         Start with the files this task changes and their direct callers, then read more when a question needs it. Do not print many whole files at once: search first and read the part you need.\n\
         Where the repository supplies heavy.sh, apply it only to individual shared heavy commands. Keep the agent, source reads, edits and isolated focused checks independent. Test suites that start containers run one after another, never side by side.\n\
         Skills: {}. Enforce skill evaluations: {}. Report checks with skill, kind (skill or eval), passed (true, false, or null), and detail with concrete validation evidence.\n\
         User instructions: {}",
        run.id,
        clip(&run.prompt, 32_000),
        clip(&json!(run.external_links).to_string(), 2_000),
        task.seq,
        task.title,
        task.description,
        json!(task.required_skills),
        run.config.enforce_skill_evals,
        run.instructions,
    )
}

pub(crate) fn fingerprint(report: &ReportFlowFindingReq) -> String {
    let path = normalized_path(&report.file_path);
    let location = location(report.symbol.as_deref(), report.line_start);
    let group = lens_group(&report.lens);
    let title = title_words(&report.title);
    let identity = format!("{path}\0{location}\0{group}\0{}", title.join(" "));
    Sha256::digest(identity.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn near_duplicate(finding: &ThreadFlowFinding, report: &ReportFlowFindingReq) -> bool {
    let same_symbol = finding
        .symbol
        .as_deref()
        .filter(|s| !s.is_empty())
        .zip(report.symbol.as_deref().filter(|s| !s.is_empty()))
        .map(|(a, b)| a.eq_ignore_ascii_case(b));
    let near_line = finding
        .line_start
        .zip(report.line_start)
        .is_some_and(|(a, b)| a.abs_diff(b) <= 8);
    if same_statement(finding, report) {
        return true;
    }
    if report.file_path.is_empty()
        || normalized_path(&finding.file_path) != normalized_path(&report.file_path)
        || !same_symbol.unwrap_or(near_line)
        || lens_group(&finding.lens) != lens_group(&report.lens)
    {
        return false;
    }
    let left = title_words(&finding.title);
    let right = title_words(&report.title);
    let overlap = left
        .iter()
        .filter(|word| right.binary_search(word).is_ok())
        .count();
    let union = left.len() + right.len() - overlap;
    (!left.is_empty() && left == right) || (overlap >= 3 && overlap * 5 >= union * 4)
}

/// Two reviewers saying the same about the same line, in other words. One
/// reviewer's two findings on a line are two findings.
fn same_statement(finding: &ThreadFlowFinding, report: &ReportFlowFindingReq) -> bool {
    if finding.lens == report.lens
        || report.file_path.is_empty()
        || finding.line_start.is_none()
        || finding.line_start != report.line_start
        || normalized_path(&finding.file_path) != normalized_path(&report.file_path)
    {
        return false;
    }
    let (left, right) = (title_words(&finding.title), title_words(&report.title));
    let overlap = (left.iter())
        .filter(|word| right.binary_search(word).is_ok())
        .count();
    overlap >= 4 && overlap * 5 >= left.len().min(right.len()) * 3
}

fn lens_group(lens: &str) -> &str {
    match lens {
        "ui_design" | "usability" => "experience",
        "correctness" | "tests" | "architecture" | "security" | "performance" => "engineering",
        other => other,
    }
}

fn normalized_path(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches("./").to_string()
}

fn location(symbol: Option<&str>, line: Option<u32>) -> String {
    symbol
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .unwrap_or_else(|| {
            line.map(|n| format!("line {}", n.saturating_sub(1) / 10))
                .unwrap_or_default()
        })
}

pub(crate) fn title_words(title: &str) -> Vec<String> {
    let mut words: Vec<_> = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .filter(|s| {
            !matches!(
                s.as_str(),
                "a" | "an" | "the" | "is" | "in" | "when" | "can"
            )
        })
        .collect();
    words.sort_unstable();
    words.dedup();
    words
}

fn private_excludes() -> Vec<String> {
    otto_core::paths::LAUNCHER_ARTIFACTS
        .iter()
        .chain(&[
            "[.]env",
            "[.]env.*",
            "*.pem",
            "*.key",
            "*.p12",
            "[.]DS_Store",
            "[.]otto-flow-evidence/**",
        ])
        .map(|path| format!(":(exclude,glob)**/{path}"))
        .collect()
}

pub(crate) fn private_artifact(path: &str) -> bool {
    let leaf = path.rsplit('/').next().unwrap_or_default();
    leaf == ".env"
        || path.split('/').any(|part| part == ".otto-flow-evidence")
        || leaf.starts_with(".env.")
        || leaf == ".DS_Store"
        || Path::new(leaf)
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|ext| matches!(ext, "pem" | "key" | "p12"))
        || otto_core::paths::LAUNCHER_ARTIFACTS.iter().any(|name| {
            path == *name
                || path
                    .strip_suffix(name)
                    .is_some_and(|prefix| prefix.ends_with('/'))
        })
}

/// Normalize common LLM path formatting (whitespace, leading `./`, trailing `/`)
/// without altering traversal segments (`..`), backslashes, or root prefixes.
pub(crate) fn normalize_owned_path(raw: &str) -> String {
    let mut s = raw.trim();
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    while s.len() > 1 && s.ends_with('/') {
        s = &s[..s.len() - 1];
    }
    s.to_string()
}

pub(crate) fn owned_path(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('~')
        && !private_artifact(s)
        && !s.contains(['\0', '\\', '\n', '\r'])
        && s.split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.eq_ignore_ascii_case(".git"))
        && Path::new(s)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// Validates a task's `owned_files` entry: accepts repo-relative paths (`owned_path`)
/// as well as safe external-repo scope paths (`~/repo`, `/Users/…`, `/home/…`, `/tmp/…`)
/// used by multi-repo or cross-service analysis flows while preserving strict bans
/// on traversal (`..`), `.git`, private artifacts, and system paths.
pub(crate) fn task_owned_path(s: &str) -> bool {
    if owned_path(s) {
        return true;
    }
    if let Some(rest) = s.strip_prefix("~/") {
        return owned_path(rest);
    }
    for prefix in [
        "/Users/",
        "/home/",
        "/tmp/",
        "/private/tmp/",
        "/var/folders/",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return rest.contains('/') && owned_path(rest);
        }
    }
    false
}

/// `.` owns the whole folder (a repository-wide fix for findings without a path).
pub(crate) fn is_owned(path: &str, files: &[String]) -> bool {
    files.iter().any(|file| {
        file == "."
            || file == path
            || path
                .strip_prefix(file)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// HEAD's commit, or None on an unborn branch (a repository without commits).
async fn head_commit(cwd: &Path) -> Result<Option<String>> {
    let out = output(command(cwd).args(["rev-parse", "--verify", "-q", "HEAD^{commit}"])).await?;
    Ok(out
        .status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()))
}

async fn empty_tree(cwd: &Path) -> Result<String> {
    let tree = git(cwd, &["mktree"]).await?;
    Ok(String::from_utf8_lossy(&tree).trim().to_string())
}

pub(crate) async fn head_ref(cwd: &Path) -> Result<String> {
    if head_commit(cwd).await?.is_none() {
        let branch = git(cwd, &["symbolic-ref", "-q", "HEAD"]).await?;
        return Ok(format!(
            "unborn {}",
            String::from_utf8_lossy(&branch).trim()
        ));
    }
    let result = git(cwd, &["rev-parse", "HEAD", "--abbrev-ref", "HEAD"]).await?;
    Ok(String::from_utf8_lossy(&result).trim_end().to_string())
}

pub(crate) async fn head_tree(cwd: &Path) -> Result<String> {
    if head_commit(cwd).await?.is_none() {
        return empty_tree(cwd).await;
    }
    let result = git(cwd, &["rev-parse", "--verify", "HEAD^{tree}"]).await?;
    Ok(String::from_utf8_lossy(&result).trim().to_string())
}

/// Keep the source index's timestamp as well as its stat cache. Git rechecks
/// same-size edits made in the index's timestamp tick. Giving the copy a new
/// timestamp can make those edits look unchanged on coarse filesystems.
fn copy_index(source: &Path, target: &Path) -> std::io::Result<bool> {
    let mut input = match std::fs::File::open(source) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let mut output = std::fs::File::create(target)?;
    std::io::copy(&mut input, &mut output)?;
    output.set_modified(input.metadata()?.modified()?)?;
    Ok(true)
}

/// Snapshot the working copy into a Git tree using a private index. This
/// captures staged, unstaged and untracked source without moving refs or
/// changing the user's index. Tree IDs make restart checkpoints portable.
pub(crate) async fn tree(cwd: &Path) -> Result<String> {
    let tmp = tempfile::tempdir().map_err(|e| Error::Internal(e.to_string()))?;
    let index = tmp.path().join("index");
    // Start from a copy of the caller's index: its stat cache lets `add -A`
    // skip unchanged files instead of hashing the whole working copy.
    let source = git(cwd, &["rev-parse", "--git-path", "index"]).await?;
    let source = cwd.join(String::from_utf8_lossy(&source).trim());
    let target = index.clone();
    let copied = tokio::task::spawn_blocking(move || copy_index(&source, &target))
        .await
        .map_err(|e| Error::Internal(e.to_string()))?
        .map_err(|e| Error::Internal(format!("copy flow index: {e}")))?;
    if !copied && head_commit(cwd).await?.is_some() {
        checked(
            output(
                command(cwd)
                    .env("GIT_INDEX_FILE", &index)
                    .args(["read-tree", "HEAD"]),
            )
            .await?,
        )?;
    }
    // An untracked file over 10 MB (a dump, a capture) stays out: it would be
    // hashed into the person's object store and copied into every agent
    // checkout, and can push the snapshot past its time budget (G-306).
    let untracked = git(cwd, &["ls-files", "-o", "--exclude-standard", "-z"]).await?;
    let cwd_owned = cwd.to_path_buf();
    let big = tokio::task::spawn_blocking(move || {
        let mut big = Vec::new();
        for rel in untracked.split(|b| *b == 0) {
            let rel = String::from_utf8_lossy(rel);
            if !rel.is_empty()
                && std::fs::symlink_metadata(cwd_owned.join(&*rel))
                    .is_ok_and(|m| m.len() > 10 << 20)
            {
                big.push(format!(":(exclude,literal){rel}"));
            }
        }
        big
    })
    .await
    .map_err(|e| Error::Internal(e.to_string()))?;
    checked(
        output(
            command(cwd)
                .env("GIT_INDEX_FILE", &index)
                .env_remove("GIT_LITERAL_PATHSPECS")
                .args(["add", "-A", "--", "."])
                .args(private_excludes())
                .args(big),
        )
        .await?,
    )?;
    let result =
        checked(output(command(cwd).env("GIT_INDEX_FILE", &index).arg("write-tree")).await?)?;
    Ok(String::from_utf8_lossy(&result).trim().into())
}

pub(crate) async fn prepare_worktree(cwd: &Path, target: &Path, base: &str) -> Result<()> {
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| Error::Internal(e.to_string()))?;
    }
    if !tokio::fs::metadata(target).await.is_ok_and(|m| m.is_dir()) {
        let start = match head_commit(cwd).await? {
            Some(commit) => commit,
            // An unborn branch has no commit to check out: root the worktree
            // on a dangling empty commit (no ref changes), then load `base`.
            None => {
                let empty = empty_tree(cwd).await?;
                let commit = checked(
                    output(
                        command(cwd)
                            .env("GIT_AUTHOR_NAME", "Otto")
                            .env("GIT_AUTHOR_EMAIL", "otto@localhost")
                            .env("GIT_COMMITTER_NAME", "Otto")
                            .env("GIT_COMMITTER_EMAIL", "otto@localhost")
                            .args(["commit-tree", &empty, "-m", "Thread Flow base"]),
                    )
                    .await?,
                )?;
                String::from_utf8_lossy(&commit).trim().to_string()
            }
        };
        checked(
            output_within(
                command(cwd)
                    // Forced: a folder removed by hand is still registered.
                    .args(["worktree", "add", "--force", "--detach", "--"])
                    .arg(target)
                    .arg(&start),
                GIT_SECS,
            )
            .await?,
        )?;
    }
    checked(
        output_within(
            command(target).args(["read-tree", "--reset", "-u", base]),
            GIT_SECS,
        )
        .await?,
    )?;
    // A reused checkout may hold an abandoned attempt's untracked files;
    // ignored build output stays (warm caches).
    checked(output_within(command(target).args(["clean", "-fdq"]), GIT_SECS).await?)?;
    Ok(())
}

pub(crate) async fn remove_worktree(root: &Path, target: &Path) -> Result<()> {
    checked(
        output_within(
            command(root)
                .args(["worktree", "remove", "--force", "--"])
                .arg(target),
            GIT_SECS,
        )
        .await?,
    )?;
    Ok(())
}

/// Whether tracked files in `cwd` differ from `tree`. Untracked files (build
/// output, caches) are ignored.
pub(crate) async fn tracked_changed(cwd: &Path, tree: &str) -> Result<bool> {
    let out = output(command(cwd).args([
        "diff",
        "--quiet",
        "--no-ext-diff",
        // Never run an agent-planted submodule's filters (otto-git DIFF_FORMAT).
        "--ignore-submodules=dirty",
        tree,
        "--",
    ]))
    .await?;
    match out.status.code() {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => checked(out).map(|_| true),
    }
}

/// A bounded `git diff --stat` between two trees, limited to and relative
/// to `cwd` (the flow folder).
pub(crate) async fn diff_stat(cwd: &Path, from: &str, to: &str) -> Result<String> {
    let stat = git_prefix(
        cwd,
        &[
            "diff",
            "--stat",
            "--relative",
            "--no-ext-diff",
            "--no-renames",
            from,
            to,
            "--",
        ],
        4_000,
    )
    .await?;
    Ok(String::from_utf8_lossy(&stat).into_owned())
}

/// The lines that changed between two trees, a file a line, named from the
/// flow folder: `src/a.rs: 10-24, 80`.
pub(crate) async fn changed_lines(cwd: &Path, rel: &str, from: &str, to: &str) -> Result<String> {
    let args = [
        "diff",
        "-U0",
        "--relative",
        "--no-ext-diff",
        "--no-renames",
        "--no-color",
        from,
        to,
        "--",
    ];
    let diff = git_prefix(cwd, &args, 2_000_000).await?;
    Ok(hunks(rel, &String::from_utf8_lossy(&diff)))
}

fn hunks(rel: &str, diff: &str) -> String {
    const FILES: usize = 60;
    let mut files: Vec<(String, Vec<String>)> = Vec::new();
    let mut old = "";
    // Inside a hunk a removed line may itself start with `-- `.
    let mut body = 0usize;
    for line in diff.lines() {
        if body > 0 && !line.starts_with("\\ ") {
            body -= 1;
            continue;
        }
        if let Some(name) = line.strip_prefix("--- ") {
            old = name.trim_start_matches("a/");
        } else if let Some(name) = line.strip_prefix("+++ ") {
            let gone = name == "/dev/null";
            let name = if gone {
                old
            } else {
                name.trim_start_matches("b/")
            };
            let name = if rel.is_empty() {
                name.into()
            } else {
                format!("{rel}/{name}")
            };
            files.push((
                name,
                if gone {
                    vec!["deleted".into()]
                } else {
                    Vec::new()
                },
            ));
        } else if let Some(at) = line.strip_prefix("@@ ") {
            let count = |part: Option<&str>| {
                let part = part.unwrap_or_default().trim_start_matches(['-', '+']);
                let (start, n) = part.split_once(',').unwrap_or((part, "1"));
                (
                    start.parse::<usize>().unwrap_or(0),
                    n.parse::<usize>().unwrap_or(0),
                )
            };
            let mut parts = at.split(' ');
            let (_, removed) = count(parts.next());
            let (start, added) = count(parts.next());
            body = removed + added;
            if let Some((_, lines)) = files
                .last_mut()
                .filter(|(_, l)| l.first().is_none_or(|l| l != "deleted"))
            {
                lines.push(match added {
                    0 | 1 => start.to_string(),
                    n => format!("{start}-{}", start + n - 1),
                });
            }
        }
    }
    let more = files.len().saturating_sub(FILES);
    let mut out: Vec<String> = (files.iter().take(FILES))
        .map(|(name, lines)| format!("{name}: {}", clip(&lines.join(", "), 200)))
        .collect();
    if more > 0 {
        out.push(format!("and {more} more files (git diff --stat)"));
    }
    out.join("\n")
}

/// A [`diff_stat`] taken inside repository folder `rel`, with each file
/// named from the flow folder.
pub(crate) fn stat_in(rel: &str, stat: &str) -> String {
    if rel.is_empty() {
        return stat.to_string();
    }
    stat.lines()
        .map(|line| match line.contains(" | ") {
            true => format!(" {rel}/{}\n", line.trim_start()),
            false => format!("{line}\n"),
        })
        .collect()
}

/// The blob of each of `paths` in `tree`; a path the tree lacks is absent.
pub(crate) async fn blobs(
    root: &Path,
    tree: &str,
    paths: &[String],
) -> Result<std::collections::HashMap<String, String>> {
    if paths.is_empty() {
        return Ok(Default::default());
    }
    let mut args = vec!["ls-tree", "-r", "-z", tree, "--"];
    args.extend(paths.iter().map(String::as_str));
    let out = git(root, &args).await?;
    Ok(String::from_utf8_lossy(&out)
        .split_terminator('\0')
        .filter_map(|row| {
            let (meta, path) = row.split_once('\t')?;
            Some((path.to_string(), meta.rsplit(' ').next()?.to_string()))
        })
        .collect())
}

pub(crate) async fn apply_slice(
    cwd: &Path,
    worker: &Path,
    base: &str,
    paths: &[String],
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
    let paths_changed: Vec<_> = changed.split_terminator('\0').collect();
    for &path in &paths_changed {
        if !is_owned(path, paths) {
            return Err(Error::Conflict(format!(
                "the agent changed '{path}', which is outside the task's files"
            )));
        }
    }
    let written = paths_changed.iter().map(|p| p.to_string()).collect();
    if end == base {
        return Ok((end, written));
    }
    // Ignore index-only changes, but preserve all caller edits made after checkout.
    // An already integrated slice can be replayed after a crash before checkpoint.
    let current = tree(cwd).await?;
    if matching_paths(cwd, &current, &end, &paths_changed).await? {
        return Ok((end, written));
    }
    // The worker started from `base`, which already holds the caller's
    // uncommitted edits, so the patch keeps them. Refuse only when the caller
    // changed these files again after dispatch.
    if !matching_paths(cwd, &current, base, &paths_changed).await? {
        return Err(Error::Conflict(
            "the checkout changed in the task's owned files since dispatch".into(),
        ));
    }
    let patch = git(
        worker,
        &[
            "diff",
            "--binary",
            "--full-index",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            base,
            &end,
            "--",
        ],
    )
    .await?;
    apply_patch(cwd, &[], patch).await?;
    Ok((end, written))
}

/// `git apply` `patch` in `cwd` (`args` such as `--index` added).
pub(crate) async fn apply_patch(cwd: &Path, args: &[&str], patch: Vec<u8>) -> Result<()> {
    let mut child = command(cwd)
        .args(["apply", "--binary", "--whitespace=nowarn"])
        .args(args)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::Upstream(format!("integrate flow slice: {e}")))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| Error::Internal("no git apply pipe".into()))?;
    let apply = async {
        // Read stdout/stderr concurrently so a rejected patch cannot fill the
        // diagnostic stream while git is still consuming stdin.
        let (write, out) = tokio::join!(
            async move { stdin.write_all(&patch).await },
            child.wait_with_output()
        );
        let out = checked(out.map_err(|e| Error::Upstream(e.to_string()))?)?;
        write.map_err(|e| Error::Upstream(e.to_string()))?;
        Ok::<_, Error>(out)
    };
    let applied = tokio::time::timeout(Duration::from_secs(GIT_SECS), apply)
        .await
        .map_err(|_| Error::Upstream("integrating flow slice timed out".into()))?;
    applied?;
    Ok(())
}

async fn matching_paths(cwd: &Path, a: &str, b: &str, paths: &[&str]) -> Result<bool> {
    let out = output(
        command(cwd)
            .args(["diff", "--quiet", "--no-ext-diff", a, b, "--"])
            .args(paths),
    )
    .await?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => checked(out).map(|_| false),
    }
}

pub(crate) async fn delta_review(
    cwd: &Path,
    prior: &str,
    now: &str,
    full_base: &str,
) -> Result<(String, u64)> {
    // Run in the flow folder: `--relative` (and `git grep`) report paths
    // relative to it, as the reviewers see them.
    let delta = git_prefix(
        cwd,
        &[
            "diff",
            "--relative",
            "--no-ext-diff",
            "--no-textconv",
            "--unified=3",
            prior,
            now,
            "--",
        ],
        20_000,
    )
    .await?;
    let paths = git_prefix(
        cwd,
        &["diff", "--relative", "--name-only", "-z", prior, now, "--"],
        4_000,
    )
    .await?;
    let paths = String::from_utf8_lossy(&paths);
    let mut callers = HashSet::new();
    for stem in paths
        .split_inclusive('\0')
        .filter_map(|p| p.strip_suffix('\0'))
        .filter(|p| digest_path(p))
        .filter_map(|p| Path::new(p).file_stem().and_then(OsStr::to_str))
        .filter(|s| s.len() > 3)
        .take(10)
    {
        // Some touched files have no textual references. Limit retained paths.
        let refs = git_prefix(cwd, &["grep", "-l", "-F", "-e", stem, now, "--"], 4_000).await?;
        {
            for line in String::from_utf8_lossy(&refs).lines().take(5) {
                if let Some((_, path)) = line.split_once(':')
                    && digest_path(path)
                {
                    callers.insert(clip(path, 160).to_string());
                }
            }
        }
    }
    let full = git_prefix(
        cwd,
        &[
            "diff",
            "--relative",
            "--no-ext-diff",
            "--no-textconv",
            full_base,
            now,
            "--",
        ],
        20_000,
    )
    .await?;
    let mut callers: Vec<_> = callers.into_iter().collect();
    callers.sort_unstable();
    let brief = format!(
        "Changes since the preceding review:\n{}\nChanged paths: {}\nDirect reference candidates: {}",
        clip(&String::from_utf8_lossy(&delta), 20_000),
        json!(
            paths
                .split_inclusive('\0')
                .filter_map(|p| p.strip_suffix('\0'))
                .collect::<Vec<_>>()
        ),
        json!(callers)
    );
    Ok((
        brief,
        (full
            .len()
            .min(20_000)
            .saturating_sub(delta.len().min(20_000))
            / 4) as u64,
    ))
}

pub(crate) fn clip(s: &str, max: usize) -> &str {
    &s[..s.floor_char_boundary(max.min(s.len()))]
}

/// Keep the generated sidebar title on a single line, with an explicit
/// continuation when the rest of the request lives in the run's goal.
pub(crate) fn prompt_title(prompt: &str) -> String {
    let mut chars = prompt
        .trim()
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c });
    let mut prefix: String = chars.by_ref().take(80).collect();
    if chars.next().is_none() {
        return prefix;
    }
    let boundary = prefix.pop().is_some_and(char::is_whitespace);
    if !boundary
        && let Some((words, _)) = prefix.rsplit_once(' ')
        && words.chars().count() >= 40
    {
        prefix.truncate(words.len());
    }
    format!("{}…", prefix.trim_end())
}

/// A hardened `git` in `cwd` whose exit status the caller reads (for
/// commands that answer with it), given `secs` (checkouts touch every file).
pub(crate) async fn git_output(
    cwd: &Path,
    args: &[&str],
    secs: u64,
) -> Result<std::process::Output> {
    output_within(command(cwd).args(args), secs).await
}

/// [`git`] with a checkout's time budget.
pub(crate) async fn git_slow(cwd: &Path, args: &[&str]) -> Result<Vec<u8>> {
    checked(git_output(cwd, args, GIT_SECS).await?)
}

/// Stage everything in worktree `cwd` but private artifacts (`.env`, keys,
/// launcher files, evidence), as [`tree`] snapshots it.
pub(crate) async fn stage_all(cwd: &Path) -> Result<()> {
    checked(
        output_within(
            command(cwd)
                .env_remove("GIT_LITERAL_PATHSPECS")
                .args(["add", "-A", "--", "."])
                .args(private_excludes()),
            GIT_SECS,
        )
        .await?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Severity;

    #[test]
    fn a_handoff_names_the_changed_lines_of_each_file() {
        let diff = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n\
            @@ -3 +3 @@ fn x\n-old\n+new\n@@ -9,0 +10,3 @@\n+a\n+++ b\n+c\n\
            @@ -20,2 +22,0 @@\n--- a comment\n-gone\n\\ No newline at end of file\n\
            diff --git a/b.sql b/b.sql\n--- a/b.sql\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n\
            diff --git a/c d.txt b/c d.txt\n--- /dev/null\n+++ b/c d.txt\n@@ -0,0 +1,2 @@\n+x\n+y\n";
        assert_eq!(
            hunks("", diff),
            "src/a.rs: 3, 10-12, 22\nb.sql: deleted\nc d.txt: 1-2"
        );
        assert!(hunks("api", diff).starts_with("api/src/a.rs: 3,"));
        let one = |i| format!("--- a/{i}\n+++ b/{i}\n@@ -1 +1 @@\n-x\n+y\n");
        let many: String = (0..70).map(one).collect();
        assert!(hunks("", &many).ends_with("and 10 more files (git diff --stat)"));
    }

    #[test]
    fn generated_title_keeps_whole_words_and_marks_truncation() {
        assert_eq!(prompt_title("  First\nsecond  "), "First second");
        assert_eq!(prompt_title(&"λ".repeat(80)), "λ".repeat(80));
        assert_eq!(
            prompt_title(&"λ".repeat(81)),
            format!("{}…", "λ".repeat(79))
        );
        assert_eq!(
            prompt_title(
                "Speed up the 100 generated lookup handlers. Keep first-match behavior. Verify each partition."
            ),
            "Speed up the 100 generated lookup handlers. Keep first-match behavior. Verify…"
        );
    }

    #[tokio::test]
    async fn snapshot_catches_same_size_edits_in_the_index_timestamp_tick() {
        let cwd = tempfile::tempdir().unwrap();
        let cwd = cwd.path();
        git(cwd, &["init", "-q"]).await.unwrap();
        git(cwd, &["config", "core.checkStat", "minimal"])
            .await
            .unwrap();
        git(cwd, &["config", "core.trustctime", "false"])
            .await
            .unwrap();
        // Emulate a coarse filesystem without relying on the runner's clock.
        let tick = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let set_tick = |path| {
            std::fs::File::open(path)
                .unwrap()
                .set_modified(tick)
                .unwrap()
        };
        let file = cwd.join("a.txt");
        std::fs::write(&file, "base\n").unwrap();
        set_tick(&file);
        git(cwd, &["add", "a.txt"]).await.unwrap();
        let index = cwd.join(".git/index");
        set_tick(&index);
        std::fs::write(&file, "fast\n").unwrap();
        set_tick(&file);

        let snap = tree(cwd).await.unwrap();
        assert_eq!(
            git(cwd, &["show", &format!("{snap}:a.txt")]).await.unwrap(),
            b"fast\n"
        );
        assert_eq!(git(cwd, &["show", ":a.txt"]).await.unwrap(), b"base\n");
    }

    #[tokio::test]
    async fn the_mirror_skips_hidden_and_large_loose_files() {
        let (cwd, mirror) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(cwd.path().join("README.md"), "notes").unwrap();
        std::fs::write(cwd.path().join(".env"), "SECRET=1").unwrap();
        std::fs::write(cwd.path().join("dump.sql"), vec![b'x'; 2 << 20]).unwrap();
        copy_loose(cwd.path(), mirror.path(), &[]).await.unwrap();
        let copied = mirror.path().join("README.md");
        assert!(std::fs::metadata(&copied).unwrap().permissions().readonly());
        assert!(!mirror.path().join(".env").exists());
        assert!(!mirror.path().join("dump.sql").exists());
    }

    /// G-306: a big untracked file stays out of the snapshot; a small one is in.
    #[tokio::test]
    async fn the_snapshot_skips_big_untracked_files() {
        let cwd = tempfile::tempdir().unwrap();
        git(cwd.path(), &["init", "-q"]).await.unwrap();
        std::fs::write(cwd.path().join("notes.md"), "small").unwrap();
        std::fs::write(cwd.path().join("dump.bin"), vec![b'x'; 20 << 20]).unwrap();
        let snap = tree(cwd.path()).await.unwrap();
        let listed = git(cwd.path(), &["ls-tree", "--name-only", "-r", &snap])
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&listed), "notes.md\n");
    }

    /// Every provider reads the context files in its own workspace, and Git
    /// never sees them: not in status, not in a snapshot (so no diff or PR).
    #[tokio::test]
    async fn context_files_sit_in_the_agents_folder_ignored_by_git() {
        let cwd = tempfile::tempdir().unwrap();
        git(cwd.path(), &["init", "-q"]).await.unwrap();
        std::fs::write(cwd.path().join("notes.md"), "small").unwrap();
        let items = [json!({"id": "c1", "title": "One", "detail": "d"})];
        let prompt = context_file(cwd.path(), "run1", "checks.json", &items, "id")
            .await
            .unwrap();
        let path = context_dir(cwd.path(), "run1").join("checks.json");
        assert!(prompt.contains(&format!("read the whole file {} (", path.display())));
        assert!(path.starts_with(cwd.path()) && prompt.contains("\nc1. One"));
        let written: Vec<Value> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(written, items);
        let status = git(
            cwd.path(),
            &["status", "--porcelain", "--untracked-files=all"],
        )
        .await
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&status), "?? notes.md\n");
        let snap = tree(cwd.path()).await.unwrap();
        let listed = git(cwd.path(), &["ls-tree", "--name-only", "-r", &snap])
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&listed), "notes.md\n");
        // A checkout's `.otto` link would send the writes outside it.
        let other = tempfile::tempdir().unwrap();
        let linked = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(other.path(), linked.path().join(".otto")).unwrap();
        assert!(
            context_file(linked.path(), "run1", "checks.json", &items, "id")
                .await
                .is_err()
        );
        assert!(
            !other.path().join("context").exists(),
            "no folder made through the link"
        );
        // Nor removed through one by the cleanup, at any depth.
        assert!(own_context_dir(linked.path(), "run1").await.is_none());
        let deeper = tempfile::tempdir().unwrap();
        std::fs::create_dir(deeper.path().join(".otto")).unwrap();
        std::os::unix::fs::symlink(other.path(), deeper.path().join(".otto/context")).unwrap();
        assert!(own_context_dir(deeper.path(), "run1").await.is_none());
        assert!(own_context_dir(cwd.path(), "run1").await.is_some());
    }

    #[tokio::test]
    async fn digest_caps_serialized_names_and_excludes_private_artifacts() {
        let cwd = tempfile::tempdir().unwrap();
        for n in 0..100 {
            std::fs::write(cwd.path().join(format!("{n:03}{}", "\"".repeat(100))), "").unwrap();
        }
        std::fs::write(cwd.path().join(".mcp.json"), "launcher secret").unwrap();
        std::fs::write(cwd.path().join(".env"), "fixture secret").unwrap();
        let digest = build_context_digest(cwd.path().to_str().unwrap(), None)
            .await
            .unwrap()
            .to_string();
        assert!(digest.len() <= DIGEST_MAX_BYTES);
        assert!(!digest.contains(".mcp.json"));
        assert!(!digest.contains(".env"));
    }

    #[test]
    fn fingerprint_merges_equivalent_cross_lens_claims() {
        let mut claim = ReportFlowFindingReq {
            id: None,
            round: None,
            lens: "correctness".into(),
            severity: Severity::Major,
            title: "The request can lose data".into(),
            file_path: "./src/main.rs".into(),
            line_start: Some(23),
            symbol: None,
            claim: "the write is dropped".into(),
            evidence: String::new(),
            reviewer_session_id: None,
        };
        let first = fingerprint(&claim);
        claim.lens = "tests".into();
        claim.file_path = "src/main.rs".into();
        claim.title = "Data Loss".into();
        assert_ne!(first, fingerprint(&claim));
        claim.title = "Request lose data".into();
        claim.line_start = Some(24);
        assert_eq!(first, fingerprint(&claim));
        claim.line_start = Some(34);
        assert_ne!(first, fingerprint(&claim));
    }
}
