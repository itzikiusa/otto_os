//! Diff and style text for AI commit / PR drafts: what of a diff a drafting
//! prompt may carry, and the subject-line rule the repository's history asks for.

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
        left -= allot[i];
    }
    let mut cut = false;
    let mut out = String::new();
    for (chunk, mut end) in chunks.iter().zip(allot) {
        cut |= end < chunk.len();
        while !chunk.is_char_boundary(end) {
            end -= 1;
        }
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
}
