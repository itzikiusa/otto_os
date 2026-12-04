use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Component, Path};
use std::process::Stdio;
use std::time::Duration;

use otto_core::{Error, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::types::{ReportFlowFindingReq, ThreadFlowFinding, ThreadFlowRun, ThreadFlowTask};

fn command(cwd: &Path) -> tokio::process::Command {
    let mut cmd = otto_git_cmd::hardened_command();
    cmd.current_dir(cwd).env("GIT_LITERAL_PATHSPECS", "1");
    cmd
}

async fn output(cmd: &mut tokio::process::Command) -> Result<std::process::Output> {
    tokio::time::timeout(Duration::from_secs(45), cmd.output())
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

async fn git(cwd: &Path, args: &[&str]) -> Result<Vec<u8>> {
    checked(output(command(cwd).args(args)).await?)
}

pub(crate) async fn git_root(cwd: &Path) -> Result<Option<String>> {
    let out = output(command(cwd).args(["rev-parse", "--show-toplevel"])).await?;
    if !out.status.success() {
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(&out.stdout).trim().into()))
}

pub(crate) async fn build_context_digest(cwd: &str, git_cwd: Option<&str>) -> Result<Value> {
    let cwd_path = Path::new(cwd);
    let entries = if let Some(root) = git_cwd {
        let root = Path::new(root);
        let branch = git(root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .unwrap_or_default();
        let status = git(root, &["status", "--short"]).await?;
        let tree = git(
            root,
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        )
        .await?;
        let tree = String::from_utf8_lossy(&tree);
        let manifests: Vec<_> = tree
            .split_terminator('\0')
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
            .collect();
        json!({
            "cwd": cwd, "git_root": root, "branch": String::from_utf8_lossy(&branch).trim(),
            "status": clip(&String::from_utf8_lossy(&status), 4000),
            "repo_tree": tree.split_terminator('\0').take(160).collect::<Vec<_>>(),
            "manifests": manifests,
        })
    } else {
        let mut dirs = tokio::fs::read_dir(cwd_path)
            .await
            .map_err(|e| Error::Invalid(format!("cwd: {e}")))?;
        let mut names = Vec::new();
        while let Some(item) = dirs
            .next_entry()
            .await
            .map_err(|e| Error::Internal(e.to_string()))?
        {
            names.push(item.file_name().to_string_lossy().into_owned());
            if names.len() == 160 {
                break;
            }
        }
        names.sort_unstable();
        json!({"cwd": cwd, "repo_tree": names})
    };
    Ok(entries)
}

pub(crate) fn slice_brief(run: &ThreadFlowRun, task: &ThreadFlowTask) -> String {
    format!(
        "Shared context: thread flow {}. Task {}: {}\n{}\nOwned files (only these may be changed): {}\n         Skills: {}. Enforce skill evaluations: {}. Report checks with skill, kind (skill or eval), passed (true, false, or null), and detail with concrete validation evidence.\n         User instructions: {}",
        run.id,
        task.seq,
        task.title,
        task.description,
        json!(task.owned_files),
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
    let report_location = location(report.symbol.as_deref(), report.line_start);
    if report.file_path.is_empty()
        || report_location.is_empty()
        || normalized_path(&finding.file_path) != normalized_path(&report.file_path)
        || location(finding.symbol.as_deref(), finding.line_start) != report_location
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
    overlap >= 3 && overlap * 5 >= union * 4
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

fn title_words(title: &str) -> Vec<String> {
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

pub(crate) fn owned_path(s: &str) -> bool {
    !s.is_empty()
        && !s.contains(['\0', '\\', '\n', '\r'])
        && s.split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.eq_ignore_ascii_case(".git"))
        && Path::new(s)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

pub(crate) fn is_owned(path: &str, files: &[String]) -> bool {
    files.iter().any(|file| {
        file == path
            || path
                .strip_prefix(file)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// Snapshot the working copy into a Git tree using a private index. This
/// captures staged, unstaged and untracked source without moving refs or
/// changing the user's index. Tree IDs make restart checkpoints portable.
pub(crate) async fn tree(cwd: &Path) -> Result<String> {
    let tmp = tempfile::tempdir().map_err(|e| Error::Internal(e.to_string()))?;
    let index = tmp.path().join("index");
    for args in [&["read-tree", "HEAD"][..], &["add", "-A", "--"][..]] {
        checked(output(command(cwd).env("GIT_INDEX_FILE", &index).args(args)).await?)?;
    }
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
    if !target.is_dir() {
        checked(
            output(
                command(cwd)
                    .args(["worktree", "add", "--detach", "--"])
                    .arg(target)
                    .arg("HEAD"),
            )
            .await?,
        )?;
    }
    git(target, &["read-tree", "--reset", "-u", base]).await?;
    Ok(())
}

pub(crate) async fn apply_slice(
    cwd: &Path,
    worker: &Path,
    base: &str,
    paths: &[String],
) -> Result<String> {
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
    let changed = String::from_utf8_lossy(&changed);
    let paths_changed: Vec<_> = changed.split_terminator('\0').collect();
    for &path in &paths_changed {
        if !is_owned(path, paths) {
            return Err(Error::Conflict(format!(
                "worktree changed unowned path '{path}'"
            )));
        }
    }
    if end == base {
        return Ok(end);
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
    let mut child = command(cwd)
        .args(["apply", "--binary", "--whitespace=nowarn", "-"])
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
    let applied = tokio::time::timeout(Duration::from_secs(45), apply)
        .await
        .map_err(|_| Error::Upstream("integrating flow slice timed out".into()))?;
    if let Err(error) = applied {
        let current = tree(cwd).await?;
        let mut diff = command(cwd);
        diff.args(["diff", "--quiet", "--no-ext-diff", &current, &end, "--"])
            .args(paths_changed);
        if !output(&mut diff).await?.status.success() {
            return Err(error);
        }
    }
    Ok(end)
}

pub(crate) async fn delta_review(
    cwd: &Path,
    prior: &str,
    now: &str,
    full_base: &str,
) -> Result<(String, u64)> {
    let delta = git(
        cwd,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--unified=3",
            prior,
            now,
            "--",
        ],
    )
    .await?;
    let paths = git(cwd, &["diff", "--name-only", "-z", prior, now, "--"]).await?;
    let paths = String::from_utf8_lossy(&paths);
    let mut callers = HashSet::new();
    for stem in paths
        .split_terminator('\0')
        .filter_map(|p| Path::new(p).file_stem().and_then(OsStr::to_str))
        .filter(|s| s.len() > 3)
        .take(10)
    {
        // A grep exit of 1 means no direct references.
        let refs = output(command(cwd).args(["grep", "-l", "-F", "-e", stem, now, "--"])).await?;
        if refs.status.success() {
            for line in String::from_utf8_lossy(&refs.stdout).lines().take(20) {
                if let Some((_, path)) = line.split_once(':') {
                    callers.insert(path.to_string());
                }
            }
        }
    }
    let full = git(
        cwd,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            full_base,
            now,
            "--",
        ],
    )
    .await?;
    let mut callers: Vec<_> = callers.into_iter().collect();
    callers.sort_unstable();
    let brief = format!(
        "Changes since the preceding review:\n{}\nDirect reference candidates: {}",
        clip(&String::from_utf8_lossy(&delta), 20_000),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Severity;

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
