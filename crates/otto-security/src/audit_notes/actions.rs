//! GitHub Actions used by tag. A tag can be moved, so this is worth knowing, but a project has one
//! such line for nearly every step, and they hide everything else in the report. Each action of
//! another publisher is shown once, where it is used first.

use std::collections::{HashMap, HashSet};

use super::{demote, Sources};
use crate::{Finding, FindingRelevance};

const PLATFORM: &str =
    "GitHub publishes this action itself. Whoever can move its tags also runs the workflow.";
const REPEATED: &str =
    "The same action is already reported where this project uses it first. Pin all its uses together.";
/// Accounts of GitHub.
const PLATFORM_OWNERS: &[&str] = &["actions", "github"];

/// `owner/repo` in `uses: owner/repo/path@tag`.
fn action_name(line: &str) -> Option<String> {
    let (_, value) = line.split_once("uses:")?;
    let value = value.trim().trim_start_matches(['"', '\'']);
    let (name, _) = value.split_once('@')?;
    let mut parts = name.split('/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    (!owner.is_empty() && !repo.is_empty() && !name.starts_with("docker:"))
        .then(|| format!("{owner}/{repo}").to_ascii_lowercase())
}

pub(super) fn mark(src: &mut Sources<'_>, findings: &mut [Finding]) {
    let mut found: Vec<_> = findings
        .iter_mut()
        .filter(|f| {
            f.relevance != Some(FindingRelevance::LowConfidence)
                && (f.rule.ends_with("-mutable-action-tag") || f.rule.ends_with("-unpinned-action"))
        })
        .filter_map(|f| {
            let line = f.line?;
            let action = action_name(&src.line(&f.path, line))?;
            Some((f, line, action))
        })
        .collect();
    found.sort_by(|a, b| (&a.0.path, a.1).cmp(&(&b.0.path, b.1)));
    let mut seen = HashSet::new();
    let mut lines: HashMap<(String, u64), Option<&str>> = HashMap::new();
    for (f, line, action) in found {
        let owner = action.split('/').next().unwrap_or("");
        let reason = *lines.entry((f.path.clone(), line)).or_insert_with(|| {
            if PLATFORM_OWNERS.contains(&owner) {
                Some(PLATFORM)
            } else {
                (!seen.insert(action.clone())).then_some(REPEATED)
            }
        });
        if let Some(reason) = reason {
            demote(f, reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{mark_actions, tests::finding, tests::shown};
    use crate::consensus::cluster_and_deduplicate;

    const FLOW: &str = "jobs:
  build:
    steps:
      - uses: actions/checkout@v4
      - uses: docker/login-action@v3
      - uses: \"Docker/login-action@v3\"
      - uses: docker/build-push-action@v6
      - uses: github/codeql-action/init@v3
      - uses: docker://alpine:3
";

    #[test]
    fn an_action_of_another_publisher_is_shown_once() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.yml", "b.yml"] {
            std::fs::write(dir.path().join(name), FLOW).unwrap();
        }
        let mut all = Vec::new();
        for path in ["b.yml", "a.yml"] {
            for line in 4..=9 {
                let rule = "yaml.github-actions-mutable-action-tag";
                all.push(finding("opengrep", path, line, rule, "CWE-1357"));
                let rule = "otto-gha-unpinned-action";
                all.push(finding("otto-gha", path, line, rule, "CWE-829"));
            }
        }
        mark_actions(dir.path(), &mut all);
        assert_eq!(shown(&all), [9, 9, 5, 5, 7, 7, 9, 9]);
        // Both engines report the line, the person sees it once.
        cluster_and_deduplicate(&mut all);
        let mut left = shown(&all);
        left.sort_unstable();
        assert_eq!(left, [5, 7, 9, 9]);
    }
}
