//! Resolve workflow review targets and repository-specific PRs before launch.
use crate::context::RunContextFiles;
use crate::run_refs::{RunPr, PRS_FILE};
use otto_core::{paths::expand_tilde, Result};
#[cfg(test)]
use serde_json::json;
use serde_json::Value;
/// One review target: `(repo_id, worktree, want_base, label)`.
pub type ReviewTarget = (String, String, Option<String>, String);

pub fn declared(
    p: &Value,
    input: &Value,
    files: &RunContextFiles,
) -> Result<(Vec<ReviewTarget>, Vec<String>)> {
    let params_explicit = p
        .get("repo_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some()
        || p.get("worktree_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some();
    // Notes emitted while resolving targets, before the per-target log
    // buffer below exists; folded into it verbatim.
    let mut logs_pre: Vec<String> = Vec::new();
    let input_repo_targets: Vec<(String, String, Option<String>, String)> = input
        .get("repos")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    let rid = t
                        .get("repo_id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    let wt = t
                        .get("worktree")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    let base = t
                        .get("base")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    Some((rid.to_string(), expand_tilde(wt), base, String::new()))
                })
                .collect()
        })
        .unwrap_or_default();
    let input_worktree_ref = input
        .get("worktree")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some()
        || input
            .get("worktree_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some();
    let mut targets: Vec<(String, String, Option<String>, String)> = Vec::new();
    if !params_explicit && !input_repo_targets.is_empty() {
        // `repos[]` is threaded VERBATIM from node to node (every
        // agent_prompt copies it into its output), so it is a snapshot of
        // what the run started with. `repos.json` is the live registry —
        // run-brief.md calls it "the authoritative list", and a checkout
        // step that discovers the PR's real destination branch corrects it
        // there. Let the registry win on `base` for an entry it also
        // declares, or that correction is silently discarded and the
        // review diffs against the stale branch anyway.
        let declared = files.repos();
        targets = input_repo_targets
            .into_iter()
            .map(|(rid, wt, base, label)| {
                let live = declared
                    .iter()
                    .find(|e| e.repo_id.as_deref() == Some(rid.as_str()))
                    .or_else(|| {
                        declared
                            .iter()
                            .find(|e| e.worktree.as_deref() == Some(wt.as_str()))
                    })
                    .and_then(|e| e.base.clone())
                    .filter(|b| !b.trim().is_empty());
                match live {
                    Some(b) if Some(&b) != base.as_ref() => {
                        logs_pre.push(format!(
                            "review_run: base for {rid} taken from repos.json ({b}), \
                                     not the value threaded through the run input ({})",
                            base.as_deref().unwrap_or("unset")
                        ));
                        (rid, wt, Some(b), label)
                    }
                    _ => (rid, wt, base, label),
                }
            })
            .collect();
    } else if !params_explicit && !input_worktree_ref {
        // Declarations: EVERY entry failed to resolve → fail with the
        // reasons. Falling through to the run-cwd path would review
        // whatever happens to be checked out — and an empty diff there
        // reads as a false-green "score 100" on a run whose declared
        // target never resolved.
        let declared = files.repos();
        if let Some(msg) = crate::context::all_declared_errored(&declared) {
            return Err(otto_core::Error::Invalid(format!(
                "review_run: no declared repos[] entry resolved — {msg}"
            )));
        }
        for e in declared
            .iter()
            .filter(|e| e.error.is_none() && e.repo_id.is_some() && e.worktree.is_some())
        {
            targets.push((
                e.repo_id.clone().unwrap_or_default(),
                e.worktree.clone().unwrap_or_default(),
                // Declared source, else per-repo default-branch
                // detection inside run_review_for_branch.
                e.base.clone(),
                e.repo.clone(),
            ));
        }
    }
    // An explicit node `base` wins over every declared / threaded entry's (DR-103).
    explicit_base(&mut targets, p);

    Ok((targets, logs_pre))
}
pub fn single(
    p: &Value,
    input: &Value,
    run_cwd: &str,
    run_base: Option<&str>,
) -> (String, Option<String>) {
    // The directory the implementer worked in (the run's
    // working_directory) IS what we review — fall back to it
    // (run_cwd), not the bare repo checkout, so the reviewer sees the
    // same place the agent changed. A prior step's published
    // `worktree` (e.g. another review) wins first.
    let worktree = p
        .get("worktree_path")
        .and_then(Value::as_str)
        .or_else(|| input.get("worktree").and_then(Value::as_str))
        .or_else(|| input.get("worktree_path").and_then(Value::as_str))
        .or_else(|| input.get("working_directory").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .map(expand_tilde)
        .unwrap_or_else(|| run_cwd.to_string());
    // The DESIRED base: node params → input → the run's ambient base.
    // `None` ⇒ run_review_for_branch resolves the repo's default
    // branch; a named branch that doesn't exist falls back the same
    // way instead of exiting 128.
    let want_base = p
        .get("base")
        .and_then(Value::as_str)
        .or_else(|| input.get("base").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| run_base.map(str::to_owned));

    (worktree, want_base)
}
pub fn pinned(files: &RunContextFiles, repo_id: &str, label: &str) -> Result<Option<RunPr>> {
    let prs: Vec<RunPr> = files
        .read_confined(PRS_FILE)
        .map(|raw| {
            serde_json::from_str(&raw)
                .map_err(|e| otto_core::Error::Invalid(format!("Invalid PR registry: {e}")))
        })
        .transpose()?
        .unwrap_or_default();
    let mut candidates = prs.iter().filter(|pr| pr.repo_id == *repo_id);
    let pr = candidates.next().filter(|pr| pr.head_sha.is_some());
    if candidates.next().is_some() {
        return Err(otto_core::Error::Conflict(format!(
            "Ambiguous PR for {label}"
        )));
    }

    Ok(pr.cloned())
}
/// Every target takes the node's explicit `params.base` when it sets one.
fn explicit_base(targets: &mut [ReviewTarget], p: &Value) {
    let base = p.get("base").and_then(Value::as_str).map(str::trim);
    if let Some(b) = base.filter(|s| !s.is_empty()) {
        targets.iter_mut().for_each(|t| t.2 = Some(b.to_string()));
    }
}

#[cfg(test)]
#[test]
fn an_explicit_base_overrides_every_declared_entry() {
    let mut t: Vec<ReviewTarget> = vec![
        (
            "r1".into(),
            "/w1".into(),
            Some("develop".into()),
            String::new(),
        ),
        ("r2".into(), "/w2".into(), None, String::new()),
    ];
    explicit_base(&mut t, &json!({}));
    assert_eq!(t[0].2.as_deref(), Some("develop"), "absent = today");
    explicit_base(&mut t, &json!({"base": "release/2"}));
    assert!(t.iter().all(|t| t.2.as_deref() == Some("release/2")));
}
