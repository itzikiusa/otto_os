//! Diff and style text for AI commit / PR drafts: what of a diff a drafting
//! prompt may carry, and the subject-line rule the repository's history asks for.

use otto_core::Error;

/// Fit a unified diff into `max` bytes for a drafting prompt (G-141):
/// secret-looking files are withheld and lockfiles/generated files reduced to
/// their header line, and the budget is shared across files so one big file
/// that sorts first cannot crowd out the rest. Returns the prompt diff, whether
/// any file was cut, and the files reduced to one line.
pub fn prompt_diff(diff: &str, max: usize) -> (String, bool, Vec<String>) {
    let starts: Vec<usize> = std::iter::once(0)
        .chain(diff.match_indices("\ndiff --git ").map(|(i, _)| i + 1))
        .collect();
    let mut summarised = Vec::new();
    let chunks: Vec<std::borrow::Cow<str>> = starts
        .iter()
        .zip(starts.iter().skip(1).chain([&diff.len()]))
        .map(|(&a, &b)| {
            let chunk = &diff[a..b];
            let header = chunk.lines().next().unwrap_or_default();
            let path = header
                .rsplit(" b/")
                .next()
                .unwrap_or_default()
                .trim_matches('"');
            let leaf = path.rsplit('/').next().unwrap_or_default();
            let ext = leaf.rsplit('.').next().unwrap_or_default();
            let note = if leaf == ".env"
                || leaf.starts_with(".env.")
                || matches!(ext, "pem" | "key" | "p12" | "pfx")
                || matches!(
                    leaf,
                    "id_rsa" | "id_ed25519" | "credentials.json" | ".npmrc" | ".netrc"
                ) {
                "(secret-looking file: contents withheld)"
            } else if matches!(
                leaf,
                "Cargo.lock"
                    | "package-lock.json"
                    | "yarn.lock"
                    | "pnpm-lock.yaml"
                    | "go.sum"
                    | "poetry.lock"
                    | "Gemfile.lock"
                    | "composer.lock"
            ) || leaf.ends_with(".min.js")
                || leaf.ends_with(".min.css")
                || ext == "map"
            {
                "(lockfile or generated file: contents omitted)"
            } else {
                return chunk.into();
            };
            summarised.push(path.to_string());
            format!("{header}\n{note}\n").into()
        })
        .collect();
    // Fair share: the smallest files take what they need, the rest split what is left.
    let mut order: Vec<usize> = (0..chunks.len()).collect();
    order.sort_by_key(|&i| chunks[i].len());
    let mut allot = vec![0; chunks.len()];
    let mut left = max;
    for (n, &i) in order.iter().enumerate() {
        allot[i] = chunks[i].len().min(left / (chunks.len() - n));
        left = left.saturating_sub(allot[i]);
    }
    let mut cut = false;
    let mut out = String::with_capacity(max);
    for (chunk, end) in chunks.iter().zip(allot) {
        cut |= end < chunk.len();
        let end = chunk.floor_char_boundary(end);
        out.push_str(&chunk[..end]);
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    }
    (out, cut, summarised)
}

/// The commit draft's subject-line rule (G-152): Conventional Commits unless
/// most of the repository's recent subjects are not, with those subjects given
/// as style examples either way.
pub fn commit_subject_rule(recent: &[String]) -> String {
    // `type(scope)!: summary`, optionally after one leading token (an emoji).
    let conventional = |s: &str| {
        let s = match s.split_once(' ') {
            Some((lead, rest)) if !lead.contains(':') => rest,
            _ => s,
        };
        let Some((head, _)) = s.split_once(": ") else {
            return false;
        };
        let ty = head
            .trim_end_matches('!')
            .split('(')
            .next()
            .unwrap_or_default();
        !ty.is_empty() && ty.bytes().all(|b| b.is_ascii_lowercase())
    };
    let rule = if recent.iter().filter(|s| conventional(s)).count() * 2 >= recent.len() {
        "a Conventional Commits subject line: `type(scope): summary` (type ∈ feat, fix, docs, \
         style, refactor, perf, test, build, ci, chore; scope optional; imperative mood; \
         ≤72 chars; no trailing period)"
    } else {
        "a subject line in the style of this repository's recent subjects below (imperative \
         mood; ≤72 chars; no trailing period)"
    };
    if recent.is_empty() {
        return rule.to_string();
    }
    format!(
        "{rule}. Match the style of these recent subjects (prefixes, emoji, scope names):\n{}",
        recent
            .iter()
            .map(|s| format!("  {s}"))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

/// The prompt line naming files [`prompt_diff`] reduced to one line.
pub fn summarised_note(files: &[String]) -> String {
    if files.is_empty() {
        return String::new();
    }
    format!(
        "(contents left out of the diff, mention only that they changed: {})\n",
        files.join(", ")
    )
}

/// First `[A-Z]+-[0-9]+` token in a branch name (e.g. `feature/PROJ-16232-x` →
/// `PROJ-16232`). Seeds the Jira key into commit/PR drafts. Returns `None` when the
/// branch carries no such token — we never fabricate a key.
pub fn jira_key_from_branch(branch: &str) -> Option<String> {
    let b = branch.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_uppercase() {
            let start = i;
            while i < b.len() && b[i].is_ascii_uppercase() {
                i += 1;
            }
            // …immediately followed by `-` and at least one digit.
            if i < b.len() && b[i] == b'-' {
                let mut j = i + 1;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
                if j > i + 1 {
                    return Some(branch[start..j].to_string());
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

/// Guarantee the Jira `key` appears in `subject` (a PR title or a commit subject
/// line). If it's already present anywhere in the subject, return it unchanged;
/// otherwise prefix `"{key} "`. Deterministic — the drafting agent is *asked* to
/// include the key, but LLMs forget (especially under the Conventional-Commits
/// format), so this makes the reference always present, identically for PRs and
/// commits.
pub fn ensure_jira_in_subject(subject: &str, key: &str) -> String {
    if subject.contains(key) {
        subject.to_string()
    } else {
        format!("{key} {subject}")
    }
}

/// Apply [`ensure_jira_in_subject`] to the FIRST LINE of a (possibly multi-line)
/// commit message, leaving the body untouched.
pub fn ensure_jira_in_commit(message: &str, key: &str) -> String {
    match message.split_once('\n') {
        Some((subject, rest)) => format!("{}\n{}", ensure_jira_in_subject(subject, key), rest),
        None => ensure_jira_in_subject(message, key),
    }
}

/// Prepend an installed skill (its body + `references/`, via `resolve_skill_inline`)
/// ahead of a built-in draft prompt — the same shape `run_review_core` uses to
/// inline its review lenses, so the method travels in the prompt on any provider.
/// An empty skill string ⇒ the prompt is returned byte-for-byte unchanged, so an
/// un-installed skill is a no-op (identical to the prior drafting behaviour).
pub fn compose_draft_prompt(skill_text: &str, base_prompt: &str) -> String {
    if skill_text.is_empty() {
        base_prompt.to_string()
    } else {
        format!("{skill_text}\n\n---\n\n{base_prompt}")
    }
}

/// Tolerantly pull `{title, description}` out of an agent reply (which may wrap
/// the JSON in prose or a markdown fence). Falls back to using the branch name
/// as the title and the whole reply as the description.
pub fn parse_pr_draft(text: &str, fallback_title: &str) -> (String, String) {
    let field = |v: &serde_json::Value, k: &str| -> String {
        v.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    // The shared string-aware extractor, taking the first object that carries
    // a title or description: a brace in the preamble (`fn x() {}`) or a lone
    // `{` in prose no longer breaks a first-`{`…last-`}` slice.
    let draft = otto_core::text::extract_json_where(text, |v| {
        !field(v, "title").is_empty() || !field(v, "description").is_empty()
    });
    if let Some(v) = draft {
        let title = field(&v, "title");
        let title = if title.is_empty() {
            fallback_title.to_string()
        } else {
            title
        };
        return (title, field(&v, "description"));
    }
    (fallback_title.to_string(), text.trim().to_string())
}

/// The PR-draft "nothing to draft" error. `uncommitted`: the source is the
/// checked-out branch and its working tree has changes that are not in any
/// commit yet — the PR would carry none of them.
pub fn no_pr_changes_message(source: &str, base: &str, uncommitted: bool) -> String {
    if uncommitted {
        format!(
            "no commits between '{source}' and '{base}' — your changes are not committed yet. \
             Commit your changes first: the PR includes commits only"
        )
    } else {
        format!("no changes between '{source}' and '{base}'")
    }
}

/// Tolerantly extract a commit message from an agent reply. The agent is asked
/// to reply with ONLY the message, but it may still wrap it in a markdown fence
/// or add a stray preamble — strip a leading/trailing ``` fence and trim.
pub fn parse_commit_draft(text: &str) -> String {
    let trimmed = text.trim();
    // Strip a surrounding ```…``` fence if present (with or without a language
    // tag on the opening line).
    if let Some(rest) = trimmed.strip_prefix("```") {
        if let Some(end) = rest.rfind("```") {
            let inner = &rest[..end];
            // Drop the (possibly empty) language tag on the first line.
            let body = inner.split_once('\n').map(|(_, b)| b).unwrap_or(inner);
            return body.trim().to_string();
        }
    }
    trimmed.to_string()
}

/// Scoped result from [`pr_draft_base_scoped`] carrying the exact included and
/// omitted path lists derived from the pinned diff before byte limits (OT-14.27).
#[derive(Debug, Clone)]
pub struct ScopedPrDraftBase {
    pub prompt: String,
    pub source: String,
    pub base: String,
    pub included_paths: Vec<String>,
    pub omitted_paths: Vec<String>,
}

/// Build the base prompt from a pull request's diff. The host can add a skill
/// before invoking the drafting provider. Returns (prompt, source, target).
pub async fn pr_draft_base(
    repo_path: &str,
    base: Option<&str>,
    head: Option<&str>,
) -> otto_core::Result<(String, String, String)> {
    let scoped = pr_draft_base_scoped(repo_path, base, head, None, None, None).await?;
    Ok((scoped.prompt, scoped.source, scoped.base))
}

/// Build a revision-pinned, path-scoped PR draft base prompt (OT-14.27).
///
/// Filters the pinned diff by `included_paths` at the `git diff` layer BEFORE
/// applying the 320 KB stdout cap and 40 KB prompt budget so an oversized
/// omitted file alphabetically ahead of a small included file never starves the
/// included patch. Returns the actual included and omitted path lists.
pub async fn pr_draft_base_scoped(
    repo_path: &str,
    base: Option<&str>,
    head: Option<&str>,
    head_pin: Option<&str>,
    included_paths: Option<&[String]>,
    omitted_paths: Option<&[String]>,
) -> otto_core::Result<ScopedPrDraftBase> {
    let git = crate::LocalGit::new(repo_path);
    let source = match head {
        Some(h) => h.to_string(),
        None => git.current_branch().await?,
    };
    let resolved = git.resolve_base(base).await?;
    let base = resolved.branch.as_str();
    let diff_head = head_pin.map(str::trim).filter(|s| !s.is_empty()).or(head);

    let clean_included: Vec<String> = included_paths
        .unwrap_or(&[])
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let path_filter = (!clean_included.is_empty()).then_some(clean_included.as_slice());

    // Capture the full changed-path list on the pinned revision so actual
    // omissions reflect every changed file excluded from the scoped diff.
    let all_changed_paths: Vec<String> = match diff_head {
        Some(h) => git
            .range_diff_paths(&resolved.diff_ref, h)
            .await
            .unwrap_or_default(),
        None => Vec::new(),
    };

    // Cap the diff fed to the drafting agent — a title/description doesn't need
    // every line, and a huge prompt is slow + can exceed input limits. Filtering
    // by `path_filter` BEFORE the cap guarantees oversized omitted files never
    // consume the 8 * MAX_DIFF (320 KB) budget ahead of included files.
    const MAX_DIFF: usize = 40_000;
    let (diff, git_cut) = match diff_head {
        Some(h) => {
            git.range_diff_text_capped_paths(&resolved.diff_ref, h, 8 * MAX_DIFF, path_filter)
                .await?
        }
        None => {
            git.diff_text_capped_paths(Some(&resolved.diff_ref), 8 * MAX_DIFF, path_filter)
                .await?
        }
    };
    if diff.trim().is_empty() {
        // An explicit head drafts from COMMITS only. When that head is the
        // checked-out branch and the work is still in the working tree, say so
        // — a bare "no changes" reads as a bug to someone looking at their
        // edits (S15-307).
        let uncommitted = match head {
            Some(h) => {
                git.current_branch().await.is_ok_and(|cur| cur == h)
                    && git.status().await.is_ok_and(|st| !st.changes.is_empty())
            }
            None => false,
        };
        return Err(Error::Invalid(no_pr_changes_message(
            &source,
            base,
            uncommitted,
        )));
    }
    let (diff_slice, cut, summarised) = prompt_diff(&diff, MAX_DIFF);
    let truncated = cut || git_cut;

    // Extract actual paths that made it into the budgeted diff slice.
    let mut actual_included: Vec<String> = Vec::new();
    let mut included_seen = std::collections::HashSet::new();
    for line in diff_slice.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some((_, b_part)) = rest.split_once(" b/") {
                let p = b_part.trim().to_string();
                if !p.is_empty() && !summarised.contains(&p) && included_seen.insert(p.clone()) {
                    actual_included.push(p);
                }
            }
        }
    }

    // Actual omissions = caller-omitted paths + any changed paths not included
    // + any files summarised/withheld by `prompt_diff`.
    let mut actual_omitted: Vec<String> = Vec::new();
    let mut omitted_seen = std::collections::HashSet::new();
    for p in omitted_paths
        .unwrap_or(&[])
        .iter()
        .map(|s| s.trim().to_string())
        .chain(
            all_changed_paths
                .into_iter()
                .filter(|p| !included_seen.contains(p)),
        )
        .chain(summarised.iter().cloned())
    {
        if !p.is_empty() && !included_seen.contains(&p) && omitted_seen.insert(p.clone()) {
            actual_omitted.push(p);
        }
    }

    // Seed the Jira key from the branch (best-effort). It belongs in the PR
    // TITLE only — a key in the body auto-links in some clients (GitKraken) and
    // can crash them. Enrichment (issue summary) is left to the installed skill.
    let jira = match jira_key_from_branch(&source) {
        Some(key) => format!(
            "This branch is for Jira issue {key}. Use `{key}` as the PR title prefix \
             (e.g. `{key} <summary>`); do NOT put the key, a Jira link, or a Jira \
             hostname anywhere in the description body.\n"
        ),
        None => String::new(),
    };

    let base_prompt = format!(
        "You are preparing a pull request from branch `{source}` into `{base}`. Based ONLY on \
         the diff below, write:\n\
         - a concise, imperative PR title (max ~72 chars, no trailing period)\n\
         - a clear PR description in Markdown: a one-line summary, then a \"What changed\" bullet \
         list, then \"Testing\" notes if any are evident from the diff.\n\
         {jira}\
         Reply with ONLY a JSON object, no prose and no markdown fence: \
         {{\"title\": \"...\", \"description\": \"...\"}}.\n\n\
         {trunc}{summarised}DIFF:\n{diff}",
        summarised = summarised_note(&summarised),
        source = source,
        base = base,
        jira = jira,
        trunc = if truncated {
            "(diff truncated for brevity)\n\n"
        } else {
            ""
        },
        diff = diff_slice,
    );
    Ok(ScopedPrDraftBase {
        prompt: base_prompt,
        source,
        base: base.to_string(),
        included_paths: actual_included,
        omitted_paths: actual_omitted,
    })
}

/// Build the base prompt from the staged or working diff. Returns the prompt,
/// branch for subject attribution and whether the staged diff was used.
pub async fn commit_draft_base(repo_path: &str) -> otto_core::Result<(String, String, bool)> {
    let git = crate::LocalGit::new(repo_path);
    // Prefer the staged diff (what's actually about to be committed). When the
    // index is empty, fall back to the full working diff so the button is still
    // useful before staging.
    //
    // Cap the diff fed to the drafting agent — a commit message doesn't need
    // every line, and a huge prompt is slow + can exceed input limits. git is
    // stopped at a bounded multiple of the cap instead of buffering the whole
    // patch; [`prompt_diff`] then shares the cap across files.
    const MAX_DIFF: usize = 40_000;
    let (staged, staged_cut) = git.staged_diff_text_capped(8 * MAX_DIFF).await?;
    let ((diff, git_cut), from_staged) = if staged.trim().is_empty() {
        let working = git.diff_text_capped(None, 8 * MAX_DIFF).await?;
        (working, false)
    } else {
        ((staged, staged_cut), true)
    };
    if diff.trim().is_empty() {
        return Err(Error::Invalid(
            "nothing to commit — no staged or unstaged changes".into(),
        ));
    }
    let (diff_slice, cut, summarised) = prompt_diff(&diff, MAX_DIFF);
    let truncated = cut || git_cut;

    let scope = if from_staged {
        "the STAGED changes (what is about to be committed)"
    } else {
        "the working-tree changes (nothing is staged yet)"
    };
    // Seed the Jira key from the current branch (best-effort) so the subject
    // carries it. Enrichment (issue summary) is left to the installed skill.
    let branch = git.current_branch().await.unwrap_or_default();
    let recent: Vec<String> = git
        .log(15, 0, false)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.subject)
        .collect();
    let jira = match jira_key_from_branch(&branch) {
        Some(key) => format!(
            "This change is for Jira issue {key}. Prefix the subject line with `{key}` \
             (e.g. `{key} type(scope): summary`); do NOT repeat the key in the body. "
        ),
        None => String::new(),
    };
    let base_prompt = format!(
        "You are writing a git commit message for {scope}. Based ONLY on the diff below, write:\n\
         - {subject_rule}\n\
         - an optional body (blank line, then a short bullet list of WHAT changed and WHY) when \
         the change is non-trivial; omit the body for tiny changes.\n\
         Infer and honor any repo convention you can see in the diff (e.g. an emoji prefix or a \
         scope naming style). {jira}Reply with ONLY the raw commit message text — no prose, no \
         explanation, and no markdown code fence.\n\n\
         {trunc}{summarised}DIFF:\n{diff}",
        summarised = summarised_note(&summarised),
        subject_rule = commit_subject_rule(&recent),
        scope = scope,
        jira = jira,
        trunc = if truncated {
            "(diff truncated for brevity)\n\n"
        } else {
            ""
        },
        diff = diff_slice,
    );
    Ok((base_prompt, branch, from_staged))
}

#[cfg(test)]
mod commit_pr_draft_tests {
    use super::{compose_draft_prompt, jira_key_from_branch, parse_pr_draft};

    #[test]
    fn jira_key_parsed_from_branch() {
        assert_eq!(
            jira_key_from_branch("feature/PROJ-16232-rate-limit").as_deref(),
            Some("PROJ-16232")
        );
        assert_eq!(
            jira_key_from_branch("PROJ-445").as_deref(),
            Some("PROJ-445")
        );
        assert_eq!(
            jira_key_from_branch("bugfix/PROJ-7").as_deref(),
            Some("PROJ-7")
        );
        assert_eq!(jira_key_from_branch("main"), None);
        assert_eq!(jira_key_from_branch("hotfix/no-key-here"), None);
        // An uppercase run without a numeric suffix is not a key.
        assert_eq!(jira_key_from_branch("release/NOTES-final"), None);
    }

    #[test]
    fn jira_prefixed_when_missing_left_alone_when_present() {
        use super::{ensure_jira_in_commit, ensure_jira_in_subject};
        // Subject: prefix when absent, untouched when already referenced anywhere.
        assert_eq!(
            ensure_jira_in_subject("feat(bonus): add id column", "PROJ-16519"),
            "PROJ-16519 feat(bonus): add id column"
        );
        assert_eq!(
            ensure_jira_in_subject("PROJ-16519 feat: add id", "PROJ-16519"),
            "PROJ-16519 feat: add id"
        );
        assert_eq!(
            ensure_jira_in_subject("feat: add id (PROJ-16519)", "PROJ-16519"),
            "feat: add id (PROJ-16519)"
        );
        // Commit: only the subject line is touched; the body is preserved verbatim.
        assert_eq!(
            ensure_jira_in_commit("fix: thing\n\n- detail one\n- detail two", "PROJ-7"),
            "PROJ-7 fix: thing\n\n- detail one\n- detail two"
        );
        // Single-line commit message.
        assert_eq!(
            ensure_jira_in_commit("chore: bump", "AB-1"),
            "AB-1 chore: bump"
        );
    }

    #[test]
    fn compose_passthrough_when_no_skill() {
        assert_eq!(compose_draft_prompt("", "BASE PROMPT"), "BASE PROMPT");
    }

    #[test]
    fn parse_pr_draft_skips_braces_before_the_draft() {
        // backend-correctness-3-03: a balanced `{}` in the preamble made the
        // first-`{`…last-`}` slice unparseable, and a lone `{` did the same.
        let reply =
            "Drafted from the `fn x() {}` change: {\"title\":\"Fix x\",\"description\":\"Body\"}";
        assert_eq!(
            parse_pr_draft(reply, "branch"),
            ("Fix x".to_string(), "Body".to_string())
        );
        let lone = "The `if a {` guard moved. {\"title\":\"T\",\"description\":\"D\"}";
        assert_eq!(
            parse_pr_draft(lone, "branch"),
            ("T".to_string(), "D".to_string())
        );
        // No draft object: the branch title and the whole reply.
        assert_eq!(
            parse_pr_draft("just prose {}", "branch"),
            ("branch".to_string(), "just prose {}".to_string())
        );
    }

    #[test]
    fn compose_prepends_skill() {
        assert_eq!(
            compose_draft_prompt("SKILL", "BASE"),
            "SKILL\n\n---\n\nBASE"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_diff_shares_the_budget_and_withholds_secrets() {
        let lock = format!(
            "diff --git a/Cargo.lock b/Cargo.lock\n--- a/Cargo.lock\n+++ b/Cargo.lock\n{}",
            "+name = \"x\"\n".repeat(5000)
        );
        let env = "diff --git a/.env b/.env\n+++ b/.env\n+API_TOKEN=hunter2\n";
        let big = format!(
            "diff --git a/src/big.rs b/src/big.rs\n{}",
            "+let a = 1;\n".repeat(5000)
        );
        let small = "diff --git a/src/a.rs b/src/a.rs\n@@ -1 +1 @@\n-old\n+new_line_here\n";
        let diff = format!("{lock}{env}{big}{small}");
        let (out, cut, summarised) = prompt_diff(&diff, 4000);
        assert!(out.len() <= 4000 + 4, "{}", out.len());
        assert!(cut, "the big file was cut");
        assert!(
            out.contains("+new_line_here"),
            "the file after a big lockfile keeps its hunk"
        );
        assert!(out.contains("+let a = 1;"), "the big file keeps its share");
        assert!(!out.contains("hunter2"), "secret content withheld");
        assert!(!out.contains("name = "), "lockfile reduced to its header");
        assert_eq!(summarised, ["Cargo.lock", ".env"]);
        // Fits whole: unchanged.
        assert_eq!(prompt_diff(small, 4000), (small.to_string(), false, vec![]));
    }

    #[test]
    fn commit_subject_rule_follows_recent_subjects() {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let emoji = own(&[
            "🐛 fix(dbviewer): keep tabs",
            "♻️ refactor(git): split",
            "Merge x",
        ]);
        let rule = commit_subject_rule(&emoji);
        assert!(rule.starts_with("a Conventional Commits"), "{rule}");
        assert!(rule.contains("🐛 fix(dbviewer): keep tabs"), "{rule}");
        let plain = own(&["Add login page", "Fix crash on save", "chore: bump"]);
        let rule = commit_subject_rule(&plain);
        assert!(rule.starts_with("a subject line in the style"), "{rule}");
        assert!(rule.contains("Fix crash on save"), "{rule}");
        assert!(commit_subject_rule(&[]).starts_with("a Conventional Commits"));
    }

    #[tokio::test]
    async fn ot_14_27_oversized_omitted_file_before_small_included_file_preserves_included_patch() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        let git_run = |args: &[&str]| {
            let out = otto_git_cmd::test_git()
                .current_dir(&dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git_run(&["init", "-q", "-b", "main"]);
        git_run(&["config", "user.email", "otto@test.local"]);
        git_run(&["config", "user.name", "Otto Test"]);
        git_run(&["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.join("README.md"), "base\n").unwrap();
        git_run(&["add", "README.md"]);
        git_run(&["commit", "-qm", "initial"]);

        git_run(&["checkout", "-qb", "feat/scoped"]);
        // Put an omitted file larger than 320 KB alphabetically BEFORE a small included file.
        let huge_payload = "omitted_huge_line_payload_0123456789abcdef\n".repeat(9_000);
        assert!(huge_payload.len() > 350_000);
        std::fs::write(dir.join("a_huge_omitted.txt"), &huge_payload).unwrap();
        std::fs::write(
            dir.join("z_small_included.rs"),
            "pub fn real_included_change() -> u32 { 42 }\n",
        )
        .unwrap();
        git_run(&["add", "."]);
        git_run(&["commit", "-qm", "add huge omitted and small included"]);
        let pinned_sha = git_run(&["rev-parse", "HEAD"]);

        let included = vec!["z_small_included.rs".to_string()];
        let omitted = vec!["a_huge_omitted.txt".to_string()];
        let scoped = pr_draft_base_scoped(
            dir.to_str().unwrap(),
            Some("main"),
            Some("feat/scoped"),
            Some(&pinned_sha),
            Some(&included),
            Some(&omitted),
        )
        .await
        .unwrap();

        assert!(
            scoped.prompt.contains("real_included_change"),
            "provider prompt MUST receive the small included patch even after a >320KB omitted file"
        );
        assert!(
            !scoped.prompt.contains("omitted_huge_line_payload"),
            "oversized omitted file content MUST NOT consume the provider diff"
        );
        assert_eq!(
            scoped.included_paths,
            vec!["z_small_included.rs".to_string()]
        );
        assert_eq!(scoped.omitted_paths, vec!["a_huge_omitted.txt".to_string()]);
    }
}
