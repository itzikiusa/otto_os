use std::collections::BTreeMap;
use std::fmt::Write as _;

use otto_core::api::{DiffResp, FileDiff};
use otto_core::domain::{
    Review, ReviewAgentState, ReviewFinding, ReviewScopeLens, ReviewScopePlan, ReviewStatus,
};

use super::*;
use crate::diff::LineRange;

fn agent(
    name: &str,
    lens: &str,
    provider: &str,
    status: &str,
    note: &str,
    findings: usize,
) -> ReviewAgentState {
    ReviewAgentState {
        name: name.to_string(),
        provider: provider.to_string(),
        model: String::new(),
        status: status.to_string(),
        note: note.to_string(),
        comment_count: findings as u32,
        session_id: None,
        findings: (0..findings)
            .map(|i| ReviewFinding {
                path: Some("src/auth.rs".into()),
                line: Some((i + 1) as u32),
                line_end: None,
                severity: "warn".into(),
                body: format!("finding {i}"),
                lens: Some(lens.to_string()),
            })
            .collect(),
        fallback: false,
        lens: lens.to_string(),
        lens_slugs: Vec::new(),
        score: None,
        score_reason: String::new(),
        ..Default::default()
    }
}

fn scope_plan_with_lenses(lenses: &[&str], size: &str, changed_lines: u64) -> ReviewScopePlan {
    ReviewScopePlan {
        base_sha: "base111".into(),
        head_sha: "head222".into(),
        summary: "Scope plan".into(),
        related_modules: vec![],
        risks: vec![],
        lenses: lenses
            .iter()
            .map(|l| ReviewScopeLens {
                name: (*l).to_string(),
                reason: format!("check {l}"),
                instructions: format!("review via {l}"),
            })
            .collect(),
        prior_findings: vec![],
        verification_notes: vec![],
        source: "scope assessment".into(),
        all_providers: false,
        size: size.into(),
        changed_lines,
    }
}

/// Assert every mathematical and structural invariant on a [`ReviewCoverageMap`].
fn assert_invariants(map: &ReviewCoverageMap) {
    let r = &map.rollup;
    assert_eq!(r.total_files, map.files.len(), "total_files == files.len()");
    assert_eq!(
        r.total_files,
        r.files_covered + r.files_partial + r.files_omitted,
        "file counts partition total_files"
    );
    assert_eq!(
        r.lines_fully_covered + r.lines_partially_covered,
        r.lines_covered,
        "fully + partially covered == lines_covered"
    );
    assert_eq!(
        r.lines_covered + r.lines_omitted,
        r.total_changed_lines,
        "lines_covered + lines_omitted == total_changed_lines"
    );

    // Files are sorted strictly ascending by normalized path.
    for pair in map.files.windows(2) {
        assert!(
            pair[0].path < pair[1].path,
            "files must be sorted deterministically: {} vs {}",
            pair[0].path,
            pair[1].path
        );
    }

    let mut sum_changed = 0u64;
    let mut sum_covered = 0u64;
    let mut sum_omitted = 0u64;
    for f in &map.files {
        assert_eq!(
            f.changed_lines,
            f.added_lines + f.deleted_lines,
            "file {} changed_lines",
            f.path
        );
        assert_eq!(
            f.covered_lines + f.omitted_lines,
            f.changed_lines,
            "file {} covered + omitted == changed",
            f.path
        );
        match f.status {
            CoverageStatus::Covered => {
                assert!(
                    f.omissions.is_empty(),
                    "covered file {} has omissions",
                    f.path
                );
                assert_eq!(
                    f.omitted_lines, 0,
                    "covered file {} has omitted lines",
                    f.path
                );
            }
            CoverageStatus::Partial => {
                assert!(
                    !f.omissions.is_empty(),
                    "partial file {} must explain why",
                    f.path
                );
            }
            CoverageStatus::Omitted => {
                assert!(
                    !f.omissions.is_empty(),
                    "omitted file {} must explain why",
                    f.path
                );
                assert_eq!(
                    f.covered_lines, 0,
                    "omitted file {} has covered lines",
                    f.path
                );
                assert_eq!(
                    f.omitted_lines, f.changed_lines,
                    "omitted file {} omitted_lines != changed_lines",
                    f.path
                );
            }
        }
        sum_changed += f.changed_lines;
        sum_covered += f.covered_lines;
        sum_omitted += f.omitted_lines;
    }

    assert_eq!(sum_changed, r.total_changed_lines);
    assert_eq!(sum_covered, r.lines_covered);
    assert_eq!(sum_omitted, r.lines_omitted);

    for rev in &map.reviewers {
        assert_eq!(
            rev.files_assigned,
            rev.files_covered + rev.files_partial + rev.files_omitted,
            "reviewer {} file partition",
            rev.reviewer
        );
    }
}

#[test]
fn normal_pr_maps_exact_files_line_ranges_and_reviewers() {
    let diff = "\
diff --git a/src/auth.rs b/src/auth.rs
index 111..222 100644
--- a/src/auth.rs
+++ b/src/auth.rs
@@ -10,4 +10,5 @@ fn verify() {
     let ok = true;
-    if !ok {
-        return false;
+    if !ok || expired {
+        tracing::warn!(\"rejected\");
+        return false;
     }
@@ -40,2 +41,3 @@ fn logout() {
     clear_cookie();
+    revoke_session();
 }
diff --git a/src/handler.rs b/src/handler.rs
new file mode 100644
--- /dev/null
+++ b/src/handler.rs
@@ -0,0 +1,3 @@
+pub fn handle() -> bool {
+    true
+}
diff --git a/src/legacy.rs b/src/legacy.rs
deleted file mode 100644
--- a/src/legacy.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-pub fn old_a() {}
-pub fn old_b() {}
diff --git a/src/old.rs b/src/renamed.rs
similarity index 100%
rename from src/old.rs
rename to src/renamed.rs
";
    let reviewers = vec![
        agent(
            "Correctness & bugs (claude)",
            "Correctness & bugs",
            "claude",
            "done",
            "2 findings",
            2,
        ),
        agent(
            "Security & error handling (codex)",
            "Security & error handling",
            "codex",
            "done",
            "1 finding",
            1,
        ),
    ];
    let plan = scope_plan_with_lenses(
        &["Correctness & bugs", "Security & error handling"],
        "small",
        11,
    );

    let map = build_coverage_map(diff, &reviewers, Some(&plan));
    assert_invariants(&map);

    assert_eq!(map.base_sha, "base111");
    assert_eq!(map.head_sha, "head222");
    assert_eq!(map.pr_size, "small");
    assert!(map.rollup.fully_covered);
    assert!(map.rollup.reviewable_fully_covered);
    assert_eq!(map.rollup.total_files, 4);
    assert_eq!(map.rollup.files_covered, 4);
    assert_eq!(map.rollup.total_changed_lines, 11);
    assert_eq!(map.rollup.lines_fully_covered, 11);
    assert_eq!(map.rollup.lines_partially_covered, 0);
    assert_eq!(map.rollup.lines_omitted, 0);
    assert!(map.omission_notes().is_empty());

    let auth = map.file("src/auth.rs").expect("auth.rs");
    assert_eq!(auth.status, CoverageStatus::Covered);
    assert_eq!(
        auth.added_ranges,
        vec![LineRange::new(11, 13), LineRange::new(42, 42)]
    );
    assert_eq!(auth.deleted_ranges, vec![LineRange::new(11, 12)]);
    assert_eq!(auth.added_lines, 4);
    assert_eq!(auth.deleted_lines, 2);
    assert_eq!(auth.changed_lines, 6);
    assert_eq!(auth.covered_lines, 6);
    assert_eq!(auth.assigned_reviewers.len(), 2);
    assert_eq!(auth.completed_reviewers.len(), 2);
    assert_eq!(
        auth.completed_lenses,
        vec!["Correctness & bugs", "Security & error handling"]
    );

    let handler = map.file("src/handler.rs").expect("handler.rs");
    assert_eq!(handler.added_ranges, vec![LineRange::new(1, 3)]);
    assert_eq!(handler.changed_lines, 3);

    let legacy = map.file("src/legacy.rs").expect("legacy.rs");
    assert_eq!(legacy.deleted_ranges, vec![LineRange::new(1, 2)]);
    assert_eq!(legacy.changed_lines, 2);

    let renamed = map.file("src/renamed.rs").expect("renamed.rs");
    assert_eq!(renamed.old_path.as_deref(), Some("src/old.rs"));
    assert_eq!(renamed.changed_lines, 0);
    assert_eq!(renamed.status, CoverageStatus::Covered);

    // Per-reviewer summary exactness.
    assert_eq!(map.reviewers.len(), 2);
    assert_eq!(map.reviewers[0].files_assigned, 4);
    assert_eq!(map.reviewers[0].files_covered, 4);
    assert_eq!(map.reviewers[0].lines_covered, 11);
    assert_eq!(map.reviewers[0].lines_omitted, 0);
    assert_eq!(map.reviewers[0].findings_count, 2);
    assert_eq!(map.reviewers[1].findings_count, 1);
    assert!(map.summary_line().contains("4/4 files covered"));
    assert!(map.summary_line().contains("11/11 changed lines covered"));
}

#[test]
fn large_pr_with_lockfiles_generated_binary_and_truncated_files() {
    let mut diff = String::from(
        "diff --git a/src/service.rs b/src/service.rs\n\
         --- a/src/service.rs\n\
         +++ b/src/service.rs\n\
         @@ -1,5 +1,25 @@\n",
    );
    for i in 1..=5 {
        let _ = writeln!(diff, "-old line {i}");
    }
    for i in 1..=25 {
        let _ = writeln!(diff, "+new line {i}");
    }

    // Untracked new file clipped at 50 of 400 lines.
    diff.push_str(
        "diff --git a/src/clipped.rs b/src/clipped.rs\n\
         new file mode 100644\n\
         --- /dev/null\n\
         +++ b/src/clipped.rs\n\
         @@ -0,0 +1,400 @@\n",
    );
    for i in 1..=50 {
        let _ = writeln!(diff, "+fn clipped_{i}() {{}}");
    }
    diff.push_str(
        "(diff omitted: untracked file clipped at the review size cap — read src/clipped.rs on disk)\n",
    );

    // Lockfile with 6,000 lines (would blow past 5,000-line cliff if counted).
    diff.push_str(
        "diff --git a/Cargo.lock b/Cargo.lock\n\
         --- /dev/null\n\
         +++ b/Cargo.lock\n\
         @@ -0,0 +1,6000 @@\n",
    );
    for i in 1..=6_000 {
        let _ = writeln!(diff, "+name = \"dep-{i}\"");
    }

    // Machine-generated Go mock detected via top-of-file header.
    diff.push_str(
        "diff --git a/internal/mock/repo_mock.go b/internal/mock/repo_mock.go\n\
         new file mode 100644\n\
         --- /dev/null\n\
         +++ b/internal/mock/repo_mock.go\n\
         @@ -0,0 +1,500 @@\n\
         +// Code generated by mockery v2.42.0. DO NOT EDIT.\n\
         +package mock\n",
    );
    for i in 3..=500 {
        let _ = writeln!(diff, "+// generated line {i}");
    }

    // Binary file.
    diff.push_str(
        "diff --git a/assets/banner.png b/assets/banner.png\n\
         new file mode 100644\n\
         Binary files /dev/null and b/assets/banner.png differ\n",
    );

    // Completely omitted file due to file-diff cap + global truncation trailer.
    diff.push_str(
        "--- a/src/huge.rs\n\
         +++ b/src/huge.rs\n\
         (diff omitted: file diff too large — read the file on disk)\n\
         (diff omitted: 18 more untracked files not shown — review size cap reached)\n",
    );

    // 1. Lockfiles & generated files MUST NOT inflate the 5,000-line cliff.
    let cfg = crate::engine::default_review_config("claude");
    assert_eq!(crate::scope::changed_lines(&diff), 430);
    assert_eq!(crate::scope::raw_changed_lines(&diff), 6_930);
    assert_eq!(crate::scope::pr_size_for_diff(&diff, &cfg), "small");

    // 2. Coverage map accounts for every file and every omission explicitly.
    let reviewers = vec![agent(
        "Correctness & bugs (claude)",
        "Correctness & bugs",
        "claude",
        "done",
        "3 findings",
        3,
    )];
    let map = build_coverage_map(&diff, &reviewers, None);
    assert_invariants(&map);

    assert_eq!(map.rollup.total_files, 6);
    assert_eq!(map.rollup.files_covered, 1);
    assert_eq!(map.rollup.files_partial, 1);
    assert_eq!(map.rollup.files_omitted, 4);
    assert_eq!(map.rollup.unlisted_omitted_files, 18);
    assert!(map.rollup.diff_truncated);
    assert!(!map.rollup.fully_covered);
    assert!(!map.rollup.reviewable_fully_covered);

    assert_eq!(map.rollup.total_changed_lines, 6_930);
    assert_eq!(map.rollup.reviewable_changed_lines, 430);
    assert_eq!(map.rollup.generated_or_lockfile_lines, 6_500);
    assert_eq!(map.rollup.lines_fully_covered, 30);
    assert_eq!(map.rollup.lines_partially_covered, 50);
    assert_eq!(map.rollup.lines_covered, 80);
    assert_eq!(map.rollup.lines_omitted, 6_850);

    assert_eq!(
        map.rollup
            .omissions_by_reason
            .get(&OmissionReason::GeneratedOrLockfile),
        Some(&2)
    );
    assert_eq!(
        map.rollup.omissions_by_reason.get(&OmissionReason::Binary),
        Some(&1)
    );
    assert_eq!(
        map.rollup
            .omissions_by_reason
            .get(&OmissionReason::ExceededDiffBudget),
        Some(&2)
    );

    let lock = map.file("Cargo.lock").unwrap();
    assert_eq!(lock.status, CoverageStatus::Omitted);
    assert_eq!(
        lock.primary_omission(),
        Some(OmissionReason::GeneratedOrLockfile)
    );
    assert_eq!(lock.omitted_lines, 6_000);
    assert!(lock.assigned_reviewers.is_empty());

    let gen = map.file("internal/mock/repo_mock.go").unwrap();
    assert_eq!(gen.status, CoverageStatus::Omitted);
    assert_eq!(
        gen.primary_omission(),
        Some(OmissionReason::GeneratedOrLockfile)
    );
    assert_eq!(gen.omitted_lines, 500);

    let bin = map.file("assets/banner.png").unwrap();
    assert_eq!(bin.status, CoverageStatus::Omitted);
    assert_eq!(bin.primary_omission(), Some(OmissionReason::Binary));

    let clipped = map.file("src/clipped.rs").unwrap();
    assert_eq!(clipped.status, CoverageStatus::Partial);
    assert_eq!(
        clipped.primary_omission(),
        Some(OmissionReason::ExceededDiffBudget)
    );
    assert_eq!(clipped.changed_lines, 400);
    assert_eq!(clipped.covered_lines, 50);
    assert_eq!(clipped.omitted_lines, 350);
    assert_eq!(clipped.added_ranges, vec![LineRange::new(1, 50)]);

    let huge = map.file("src/huge.rs").unwrap();
    assert_eq!(huge.status, CoverageStatus::Omitted);
    assert_eq!(
        huge.primary_omission(),
        Some(OmissionReason::ExceededDiffBudget)
    );

    assert_eq!(map.global_omissions.len(), 1);
    assert_eq!(
        map.global_omissions[0].reason,
        OmissionReason::ExceededDiffBudget
    );

    // Reviewer summary covers only the 3 reviewable files (service, clipped, huge).
    let rev = &map.reviewers[0];
    assert_eq!(rev.files_assigned, 3);
    assert_eq!(rev.files_covered, 1);
    assert_eq!(rev.files_partial, 1);
    assert_eq!(rev.files_omitted, 1);
    assert_eq!(rev.lines_covered, 80);
    assert_eq!(rev.lines_omitted, 350);

    let notes = map.omission_notes();
    assert!(notes.iter().any(|n| n.contains("generated_or_lockfile")));
    assert!(notes.iter().any(|n| n.contains("exceeded_diff_budget")));
    assert!(notes.iter().any(|n| n.contains("binary")));
    assert!(notes.iter().any(|n| n.contains("18 more untracked files")));
}

#[test]
fn truly_large_pr_over_5000_reviewable_lines_triggers_large_tier() {
    let mut cfg = crate::engine::default_review_config("claude");
    cfg.agents[0].providers = vec!["claude".into(), "codex".into()];
    cfg.agents[1].providers = vec!["claude".into(), "codex".into()];

    let mut diff = String::from(
        "diff --git a/src/engine_a.rs b/src/engine_a.rs\n\
         new file mode 100644\n\
         --- /dev/null\n\
         +++ b/src/engine_a.rs\n\
         @@ -0,0 +1,2600 @@\n",
    );
    for i in 1..=2_600 {
        let _ = writeln!(diff, "+pub const A_{i}: usize = {i};");
    }
    diff.push_str(
        "diff --git a/src/engine_b.rs b/src/engine_b.rs\n\
         new file mode 100644\n\
         --- /dev/null\n\
         +++ b/src/engine_b.rs\n\
         @@ -0,0 +1,2405 @@\n",
    );
    for i in 1..=2_405 {
        let _ = writeln!(diff, "+pub const B_{i}: usize = {i};");
    }
    diff.push_str(
        "diff --git a/ui/package-lock.json b/ui/package-lock.json\n\
         --- /dev/null\n\
         +++ b/ui/package-lock.json\n\
         @@ -0,0 +1,3000 @@\n",
    );
    for i in 1..=3_000 {
        let _ = writeln!(diff, "+  \"pkg-{i}\": \"1.0.0\",");
    }

    assert_eq!(crate::scope::changed_lines(&diff), 5_005);
    assert_eq!(crate::scope::pr_size_for_diff(&diff, &cfg), "large");

    let mut plan = crate::scope::large_pr_plan(&cfg, &[], 5_005);
    plan.size = "large".into();
    plan.changed_lines = 5_005;

    let reviewers = vec![
        agent(
            "Correctness (claude)",
            "Correctness & bugs",
            "claude",
            "done",
            "",
            0,
        ),
        agent(
            "Correctness (codex)",
            "Correctness & bugs",
            "codex",
            "done",
            "",
            0,
        ),
        agent(
            "Security (claude)",
            "Security & error handling",
            "claude",
            "done",
            "",
            0,
        ),
        agent(
            "Security (codex)",
            "Security & error handling",
            "codex",
            "done",
            "",
            0,
        ),
    ];

    let map = build_coverage_map(&diff, &reviewers, Some(&plan));
    assert_invariants(&map);

    assert_eq!(map.pr_size, "large");
    assert_eq!(map.rollup.files_covered, 2);
    assert_eq!(map.rollup.files_omitted, 1);
    assert_eq!(map.rollup.reviewable_changed_lines, 5_005);
    assert_eq!(map.rollup.generated_or_lockfile_lines, 3_000);
    assert_eq!(map.rollup.lines_fully_covered, 5_005);
    assert_eq!(map.rollup.lines_omitted, 3_000);
    // All reviewable code was 100% covered; only package-lock.json was omitted.
    assert!(!map.rollup.fully_covered);
    assert!(map.rollup.reviewable_fully_covered);
}

#[test]
fn partial_reviewer_failure_and_total_reviewer_failure() {
    let mut diff = String::from(
        "diff --git a/src/a.rs b/src/a.rs\n\
         --- /dev/null\n\
         +++ b/src/a.rs\n\
         @@ -0,0 +1,40 @@\n",
    );
    for i in 1..=40 {
        let _ = writeln!(diff, "+let a_{i} = {i};");
    }
    diff.push_str(
        "diff --git a/src/b.rs b/src/b.rs\n\
         --- /dev/null\n\
         +++ b/src/b.rs\n\
         @@ -0,0 +1,60 @@\n",
    );
    for i in 1..=60 {
        let _ = writeln!(diff, "+let b_{i} = {i};");
    }

    // 1 of 2 reviewers fails -> files are Partial, per-reviewer counts diverge.
    let partial_reviewers = vec![
        agent(
            "Correctness (claude)",
            "Correctness",
            "claude",
            "done",
            "1 finding",
            1,
        ),
        agent(
            "Security (codex)",
            "Security",
            "codex",
            "error",
            "timed out after 20m",
            0,
        ),
    ];
    let map = build_coverage_map(&diff, &partial_reviewers, None);
    assert_invariants(&map);

    assert_eq!(map.rollup.files_covered, 0);
    assert_eq!(map.rollup.files_partial, 2);
    assert_eq!(map.rollup.files_omitted, 0);
    assert_eq!(map.rollup.lines_fully_covered, 0);
    assert_eq!(map.rollup.lines_partially_covered, 100);
    assert_eq!(map.rollup.lines_covered, 100);
    assert_eq!(map.rollup.lines_omitted, 0);
    assert!(!map.rollup.reviewable_fully_covered);
    assert_eq!(
        map.rollup
            .omissions_by_reason
            .get(&OmissionReason::ReviewerFailed),
        Some(&2)
    );

    let a = map.file("src/a.rs").unwrap();
    assert_eq!(a.status, CoverageStatus::Partial);
    assert_eq!(a.assigned_lenses, vec!["Correctness", "Security"]);
    assert_eq!(a.completed_lenses, vec!["Correctness"]);
    assert!(a.has_omission(OmissionReason::ReviewerFailed));
    assert!(a.omissions[0].explanation.contains("timed out after 20m"));

    assert!(map.reviewers[0].completed);
    assert_eq!(map.reviewers[0].files_covered, 2);
    assert_eq!(map.reviewers[0].lines_covered, 100);
    assert_eq!(map.reviewers[0].lines_omitted, 0);

    assert!(!map.reviewers[1].completed);
    assert_eq!(map.reviewers[1].files_omitted, 2);
    assert_eq!(map.reviewers[1].lines_covered, 0);
    assert_eq!(map.reviewers[1].lines_omitted, 100);

    // All reviewers fail -> files are Omitted with 0 lines covered and 100 omitted.
    let all_failed = vec![
        agent(
            "Correctness (claude)",
            "Correctness",
            "claude",
            "error",
            "crash",
            0,
        ),
        agent(
            "Security (codex)",
            "Security",
            "codex",
            "waiting",
            "stuck on prompt",
            0,
        ),
    ];
    let map_failed = build_coverage_map(&diff, &all_failed, None);
    assert_invariants(&map_failed);

    assert_eq!(map_failed.rollup.files_covered, 0);
    assert_eq!(map_failed.rollup.files_partial, 0);
    assert_eq!(map_failed.rollup.files_omitted, 2);
    assert_eq!(map_failed.rollup.lines_covered, 0);
    assert_eq!(map_failed.rollup.lines_omitted, 100);
    assert_eq!(map_failed.file("src/a.rs").unwrap().omissions.len(), 2);
}

#[test]
fn skipped_lenses_sibling_covered_vs_unmatched_and_partial_orchestrator() {
    let diff = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,1 +1,4 @@
 pub fn root() {}
+pub fn one() {}
+pub fn two() {}
+pub fn three() {}
";

    // Case 1: Cross-provider sibling covered a skipped row -> file stays Covered.
    let sibling_covered = vec![
        agent(
            "Correctness (claude)",
            "Correctness",
            "claude",
            "done",
            "",
            0,
        ),
        agent(
            "Correctness (codex)",
            "Correctness",
            "codex",
            "skipped",
            "covered by claude",
            0,
        ),
    ];
    let map_sib = build_coverage_map(diff, &sibling_covered, None);
    assert_invariants(&map_sib);
    assert!(map_sib.rollup.fully_covered);
    assert!(map_sib.skipped_lenses.is_empty());
    let f = map_sib.file("src/lib.rs").unwrap();
    assert_eq!(f.status, CoverageStatus::Covered);
    assert_eq!(f.assigned_reviewers.len(), 2);
    assert_eq!(f.completed_reviewers.len(), 1);
    assert_eq!(f.completed_lenses, vec!["Correctness"]);

    // Case 2: Uncovered skipped lens + missing planned lens -> Partial with LensSkipped
    // and zero duplicate entries per lens.
    let plan = scope_plan_with_lenses(&["Correctness", "Security", "Concurrency"], "small", 3);
    let partial_skipped = vec![
        agent(
            "Correctness (claude)",
            "Correctness",
            "claude",
            "done",
            "",
            0,
        ),
        agent(
            "Security (codex)",
            "Security",
            "codex",
            "skipped",
            "rate limited",
            0,
        ),
    ];
    let map_skip = build_coverage_map(diff, &partial_skipped, Some(&plan));
    assert_invariants(&map_skip);
    assert_eq!(map_skip.skipped_lenses.len(), 2);
    let f = map_skip.file("src/lib.rs").unwrap();
    assert_eq!(f.status, CoverageStatus::Partial);
    assert_eq!(
        f.assigned_lenses,
        vec!["Correctness", "Security", "Concurrency"]
    );
    assert_eq!(f.completed_lenses, vec!["Correctness"]);
    // Exactly one LensSkipped detail for Security and one for Concurrency.
    assert_eq!(f.omissions.len(), 2);
    assert!(f
        .omissions
        .iter()
        .all(|o| o.reason == OmissionReason::LensSkipped));

    // Case 3: Partial orchestrator row (`status = "done"`, `note` starts with `"partial"`).
    let partial_orch = vec![agent(
        "Orchestrator (claude)",
        "Orchestrator",
        "claude",
        "done",
        "partial (2/4 lenses)",
        1,
    )];
    let map_orch = build_coverage_map(diff, &partial_orch, None);
    assert_invariants(&map_orch);
    assert_eq!(map_orch.rollup.files_partial, 1);
    assert_eq!(map_orch.rollup.lines_fully_covered, 0);
    assert_eq!(map_orch.rollup.lines_partially_covered, 3);
    assert!(!map_orch.reviewers[0].completed);
    assert_eq!(map_orch.reviewers[0].status, "partial");
    assert_eq!(map_orch.reviewers[0].files_partial, 1);
}

#[test]
fn out_of_scope_paths_and_per_file_lens_assignment() {
    let diff = "\
diff --git a/docs/guide.md b/docs/guide.md
--- /dev/null
+++ b/docs/guide.md
@@ -0,0 +1,2 @@
+# Guide
+Updated instructions.
diff --git a/src/auth.rs b/src/auth.rs
--- /dev/null
+++ b/src/auth.rs
@@ -0,0 +1,3 @@
+pub fn allow() -> bool {
+    false
+}
diff --git a/fixtures/sample.json b/fixtures/sample.json
--- /dev/null
+++ b/fixtures/sample.json
@@ -0,0 +1,4 @@
+{
+  \"a\": 1,
+  \"b\": 2
+}
";
    let parsed = crate::diff::parse_unified_diff(diff);
    let reviewers = vec![
        agent(
            "Docs (claude)",
            "Documentation accuracy",
            "claude",
            "done",
            "",
            0,
        ),
        agent(
            "Security (codex)",
            "Security",
            "codex",
            "error",
            "spawn failed",
            0,
        ),
    ];

    let mut out_of_scope = BTreeMap::new();
    out_of_scope.insert(
        "./fixtures/sample.json".into(),
        "test fixture excluded by review filter".into(),
    );
    let mut file_lenses = BTreeMap::new();
    file_lenses.insert(
        "docs/guide.md".into(),
        vec!["Documentation accuracy".into()],
    );
    file_lenses.insert("src/auth.rs".into(), vec!["Security".into()]);

    let options = CoverageOptions {
        scope_plan: None,
        out_of_scope,
        skipped_lenses: vec![],
        file_lenses,
    };

    let map = build_coverage_map_with_options(&parsed, &reviewers, &options);
    assert_invariants(&map);

    // docs/guide.md was only assigned Documentation accuracy (done) -> Covered!
    let guide = map.file("docs/guide.md").unwrap();
    assert_eq!(guide.status, CoverageStatus::Covered);
    assert_eq!(guide.covered_lines, 2);

    // src/auth.rs was only assigned Security (error) -> Omitted(ReviewerFailed)!
    let auth = map.file("src/auth.rs").unwrap();
    assert_eq!(auth.status, CoverageStatus::Omitted);
    assert_eq!(
        auth.primary_omission(),
        Some(OmissionReason::ReviewerFailed)
    );
    assert_eq!(auth.omitted_lines, 3);

    // fixtures/sample.json -> Omitted(OutOfScope)!
    let fixture = map.file("fixtures/sample.json").unwrap();
    assert_eq!(fixture.status, CoverageStatus::Omitted);
    assert_eq!(fixture.primary_omission(), Some(OmissionReason::OutOfScope));
    assert_eq!(fixture.omitted_lines, 4);
    assert!(fixture.assigned_reviewers.is_empty());

    assert_eq!(map.rollup.lines_covered, 2);
    assert_eq!(map.rollup.lines_omitted, 7);
}

#[test]
fn diff_resp_with_cap_preserves_exact_omitted_line_counts() {
    let make_file = |path: &str,
                     is_binary: bool,
                     too_large: Option<bool>,
                     hunks_omitted: Option<bool>,
                     added: Option<u32>,
                     deleted: Option<u32>,
                     hunk_lines: usize|
     -> FileDiff {
        let lines: Vec<serde_json::Value> = (0..hunk_lines)
            .map(|i| {
                serde_json::json!({
                    "origin": "add",
                    "content": format!("let line_{i} = \"payload-{i}\";\n"),
                    "old_line": null,
                    "new_line": i + 1
                })
            })
            .collect();
        let hunks = if hunk_lines == 0 {
            serde_json::json!([])
        } else {
            serde_json::json!([{"header": format!("@@ -0,0 +1,{hunk_lines} @@"), "lines": lines}])
        };
        serde_json::from_value(serde_json::json!({
            "path": path,
            "old_path": null,
            "is_binary": is_binary,
            "too_large": too_large,
            "hunks_omitted": hunks_omitted,
            "added": added,
            "deleted": deleted,
            "hunks": hunks,
        }))
        .unwrap()
    };

    let diff = DiffResp {
        files: vec![
            make_file("a.rs", false, None, None, Some(3), Some(0), 3),
            make_file("img.png", true, None, None, None, None, 0),
            make_file(
                "huge.rs",
                false,
                Some(true),
                Some(true),
                Some(1_200),
                Some(300),
                0,
            ),
            make_file("budget.rs", false, None, Some(true), Some(450), Some(50), 0),
            make_file("overflow.rs", false, None, None, Some(200), Some(0), 200),
        ],
        truncated: Some(true),
        ..Default::default()
    };

    let reviewers = vec![agent("Correctness", "Correctness", "claude", "done", "", 0)];
    let map = build_coverage_map_from_diff_resp(&diff, Some(500), &reviewers, None);
    assert_invariants(&map);

    assert_eq!(map.file("a.rs").unwrap().status, CoverageStatus::Covered);
    assert_eq!(map.file("a.rs").unwrap().covered_lines, 3);

    assert_eq!(
        map.file("img.png").unwrap().primary_omission(),
        Some(OmissionReason::Binary)
    );

    let huge = map.file("huge.rs").unwrap();
    assert_eq!(huge.status, CoverageStatus::Omitted);
    assert_eq!(
        huge.primary_omission(),
        Some(OmissionReason::ExceededDiffBudget)
    );
    assert_eq!(huge.changed_lines, 1_500);
    assert_eq!(huge.omitted_lines, 1_500);

    let budget = map.file("budget.rs").unwrap();
    assert_eq!(budget.status, CoverageStatus::Omitted);
    assert_eq!(
        budget.primary_omission(),
        Some(OmissionReason::ExceededDiffBudget)
    );
    assert_eq!(budget.changed_lines, 500);

    let overflow = map.file("overflow.rs").unwrap();
    assert_eq!(overflow.status, CoverageStatus::Omitted);
    assert_eq!(
        overflow.primary_omission(),
        Some(OmissionReason::ExceededDiffBudget)
    );
    assert_eq!(overflow.changed_lines, 200);

    assert_eq!(map.rollup.lines_covered, 3);
    assert_eq!(map.rollup.lines_omitted, 2_200);
    assert_eq!(map.rollup.total_changed_lines, 2_203);
    assert!(map.rollup.diff_truncated);
}

#[test]
fn build_coverage_map_for_review_excludes_summarizer_and_serializes_deterministically() {
    let diff = "\
diff --git a/src/z.rs b/src/z.rs
--- /dev/null
+++ b/src/z.rs
@@ -0,0 +1,2 @@
+pub fn z1() {}
+pub fn z2() {}
diff --git a/Cargo.lock b/Cargo.lock
--- /dev/null
+++ b/Cargo.lock
@@ -0,0 +1,2 @@
+name = \"a\"
+version = \"1.0.0\"
";
    let review = Review {
        id: "rev-1".into(),
        repo_id: "repo-1".into(),
        pr_number: 42,
        status: ReviewStatus::Done,
        error: None,
        comments: vec![],
        agents: vec![
            agent(
                "Correctness (claude)",
                "Correctness",
                "claude",
                "done",
                "",
                0,
            ),
            ReviewAgentState {
                name: "Summarizer".into(),
                provider: "claude".into(),
                model: String::new(),
                status: "done".into(),
                note: "0 comments".into(),
                comment_count: 0,
                session_id: None,
                findings: vec![],
                fallback: false,
                lens: String::new(),
                lens_slugs: vec![],
                score: Some(10),
                score_reason: "clean".into(),
                ..Default::default()
            },
        ],
        created_at: chrono::Utc::now(),
        verdict: Some("approved".into()),
        blocker_count: Some(0),
        summary_md: None,
        summary_fallback: None,
        scope_plan: Some(scope_plan_with_lenses(&["Correctness"], "small", 2)),
    };

    let map1 = build_coverage_map_for_review(diff, &review);
    let map2 = build_coverage_map_for_review(diff, &review);
    assert_invariants(&map1);

    // Summarizer row must NOT appear as a reviewer.
    assert_eq!(map1.reviewers.len(), 1);
    assert_eq!(map1.reviewers[0].lens, "Correctness");

    // Deterministic JSON serialization + snake_case enum contract.
    let json1 = serde_json::to_string(&map1).expect("serialize");
    let json2 = serde_json::to_string(&map2).expect("serialize");
    assert_eq!(json1, json2);
    assert!(json1.contains("\"status\":\"covered\""));
    assert!(json1.contains("\"status\":\"omitted\""));
    assert!(json1.contains("\"generated_or_lockfile\""));

    let roundtrip: ReviewCoverageMap = serde_json::from_str(&json1).expect("deserialize");
    assert_eq!(roundtrip, map1);

    // Lone "Scope assessment" row yields zero reviewers (not miscounted as a reviewer).
    let scope_only = vec![crate::scope::scope_row(
        &crate::engine::default_review_config("claude").summarizer,
    )];
    assert!(extract_reviewer_rows(&scope_only).is_empty());
}
