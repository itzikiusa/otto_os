//! The jobs graph, the dispatch form and the History numbers on invented
//! workflow files and API rows.

use super::*;
use serde_json::json;

fn j(id: i64, name: &str, status: &str, conclusion: Option<&str>) -> Job {
    job(
        &json!({"id":id,"name":name,"status":status,"conclusion":conclusion,
        "started_at":"2026-01-02T03:04:05Z","completed_at":"2026-01-02T03:05:05Z","steps":[]}),
    )
}

const FILE: &str = r#"
name: CI
on:
  push:
  workflow_dispatch:
    inputs:
      env:
        type: choice
        options: [staging, prod]
        required: true
      dry:
        type: boolean
        default: false
      count:
        type: number
      note:
        description: Free text
jobs:
  build:
    runs-on: ubuntu-latest
  test:
    needs: build
    strategy:
      matrix:
        os: [linux, mac]
  lint:
    name: Lint ${{ matrix.tool }}
    needs: [build]
  deploy:
    needs: [test, lint]
    uses: acme/shared/.github/workflows/deploy.yml@main
"#;

#[test]
fn the_graph_follows_needs_and_groups_matrix_and_reusable_jobs() {
    let mut jobs = vec![
        j(1, "build", "completed", Some("success")),
        j(2, "test (linux)", "completed", Some("success")),
        j(3, "test (mac)", "completed", Some("failure")),
        j(4, "Lint clippy", "completed", Some("success")),
        j(5, "deploy / release", "in_progress", None),
        j(6, "deploy / notify", "queued", None),
        j(7, "something else", "completed", Some("success")),
    ];
    let g = graph(Ok(FILE), &mut jobs, false);
    assert_eq!(g.source, "workflow_file");
    let by = |k: &str| g.nodes.iter().find(|n| n.key == k).unwrap();
    assert_eq!(by("build").needs, Vec::<String>::new());
    assert_eq!(by("test").needs, vec!["build"]);
    assert_eq!(by("deploy").needs, vec!["test", "lint"]);
    assert_eq!(by("test").jobs, vec![2, 3]);
    assert!(by("test").matrix && !by("build").matrix);
    assert_eq!(
        (by("test").status.as_str(), by("test").conclusion.as_deref()),
        ("completed", Some("failure"))
    );
    assert_eq!(by("lint").name, "Lint");
    assert_eq!(by("lint").jobs, vec![4]);
    assert_eq!(by("deploy").jobs, vec![5, 6]);
    assert_eq!(by("deploy").status, "in_progress");
    assert_eq!(
        by("deploy").uses.as_deref(),
        Some("acme/shared/.github/workflows/deploy.yml@main")
    );
    // The stray job is its own node, and the graph says so.
    assert_eq!(by("7").name, "something else");
    assert!(g.error.as_deref().unwrap().contains("1 job(s)"));
    assert_eq!(jobs[2].node.as_deref(), Some("test"));
    assert_eq!(jobs[6].node.as_deref(), Some("7"));
}

#[test]
fn a_job_that_never_ran_is_skipped_once_the_run_is_done() {
    let mut jobs = vec![j(1, "build", "completed", Some("failure"))];
    let g = graph(Ok(FILE), &mut jobs, true);
    let test = g.nodes.iter().find(|n| n.key == "test").unwrap();
    assert_eq!(
        (test.status.as_str(), test.conclusion.as_deref()),
        ("completed", Some("skipped"))
    );
    let g = graph(Ok(FILE), &mut jobs, false);
    let test = g.nodes.iter().find(|n| n.key == "test").unwrap();
    assert_eq!(
        (test.status.as_str(), test.conclusion.as_deref()),
        ("queued", None)
    );
    assert!(g.error.is_none());
}

#[test]
fn an_unreadable_file_draws_the_jobs_without_edges() {
    for file in [
        Err("404".to_string()),
        Ok("jobs: [unclosed"),
        Ok("name: x\non: push\n"),
    ] {
        let mut jobs = vec![
            j(1, "build", "completed", Some("success")),
            j(2, "test", "queued", None),
        ];
        let g = graph(file.as_deref().map_err(Clone::clone), &mut jobs, false);
        assert_eq!(g.source, "jobs");
        assert_eq!(g.nodes.len(), 2);
        assert!(g.error.is_some());
        assert!(g.nodes.iter().all(|n| n.needs.is_empty()));
        assert_eq!(jobs[1].node.as_deref(), Some("2"));
    }
}

#[test]
fn dispatch_inputs_in_order_with_types() {
    let (on, inputs) = dispatch_inputs(FILE).unwrap();
    assert!(on);
    let names: Vec<_> = inputs
        .iter()
        .map(|i| (i.name.as_str(), i.kind.as_str(), i.required))
        .collect();
    assert_eq!(
        names,
        vec![
            ("env", "choice", true),
            ("dry", "boolean", false),
            ("count", "number", false),
            ("note", "string", false)
        ]
    );
    assert_eq!(
        inputs[0].options.as_deref(),
        Some(&["staging".to_string(), "prod".to_string()][..])
    );
    assert_eq!(inputs[1].default, Some(json!(false)));
    assert_eq!(inputs[3].description.as_deref(), Some("Free text"));
    for (text, want) in [
        ("on: workflow_dispatch\njobs: {}", true),
        ("on: [push, workflow_dispatch]\njobs: {}", true),
        ("on: push\njobs: {}", false),
        ("on:\n  push:\njobs: {}", false),
        ("true:\n  workflow_dispatch:\njobs: {}", true),
    ] {
        assert_eq!(dispatch_inputs(text).unwrap().0, want, "{text}");
    }
    assert!(dispatch_inputs("on: [").is_err());
}

#[test]
fn inputs_are_checked_and_sent_as_strings() {
    let (_, decl) = dispatch_inputs(FILE).unwrap();
    let m = |v: Value| v.as_object().unwrap().clone();
    assert_eq!(
        check_inputs(&decl, &m(json!({"env":"prod","dry":true,"count":3}))).unwrap(),
        m(json!({"env":"prod","dry":"true","count":"3"}))
    );
    for (bad, says) in [
        (json!({"env":"dev"}), "one of staging, prod"),
        (json!({"env":"prod","dry":"maybe"}), "true or false"),
        (json!({"env":"prod","count":"many"}), "a number"),
        (json!({"env":"prod","other":"x"}), "no input \"other\""),
        (json!({"env":["prod"]}), "single value"),
        (json!({"dry":true}), "\"env\" needs a value"),
        (json!({"env":""}), "one of"),
    ] {
        let e = check_inputs(&decl, &m(bad.clone()))
            .unwrap_err()
            .to_string();
        assert!(e.contains(says), "{bad}: {e}");
    }
}

fn summary(n: i64, conclusion: Option<&str>, branch: &str, who: &str, secs: i64) -> RunSummary {
    run_summary(
        "acme/shop",
        &json!({"id":n,"run_number":n,"status": if conclusion.is_some() {"completed"} else {"in_progress"},
            "conclusion":conclusion,"head_branch":branch,"head_sha":format!("abc{n}"),"event":"push",
            "actor":{"login":who},"display_title":format!("Change {n}"),
            "run_started_at":"2026-01-02T03:00:00Z",
            "updated_at":format!("2026-01-02T03:{:02}:{:02}Z", secs / 60, secs % 60)}),
    )
}

#[test]
fn history_filters_and_stats() {
    let all = vec![
        summary(1, Some("success"), "main", "dev1", 60),
        summary(2, Some("failure"), "main", "dev2", 120),
        summary(3, Some("cancelled"), "feature", "dev1", 10),
        summary(4, None, "main", "dev1", 0),
        summary(5, Some("success"), "main", "dev2", 180),
    ];
    let keep = |f: HistoryFilter| {
        all.iter()
            .filter(|r| f.keeps(r))
            .map(|r| r.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(keep(HistoryFilter::default()), vec![1, 2, 3, 4, 5]);
    assert_eq!(
        keep(HistoryFilter {
            status: Some("running".into()),
            ..Default::default()
        }),
        vec![4]
    );
    assert_eq!(
        keep(HistoryFilter {
            status: Some("failure".into()),
            ..Default::default()
        }),
        vec![2]
    );
    assert_eq!(
        keep(HistoryFilter {
            branch: Some("feature".into()),
            ..Default::default()
        }),
        vec![3]
    );
    assert_eq!(
        keep(HistoryFilter {
            actor: Some("dev2".into()),
            ..Default::default()
        }),
        vec![2, 5]
    );
    assert_eq!(
        keep(HistoryFilter {
            q: Some("#3".into()),
            ..Default::default()
        }),
        vec![3]
    );
    assert_eq!(
        keep(HistoryFilter {
            q: Some("CHANGE 5".into()),
            ..Default::default()
        }),
        vec![5]
    );
    let kept: Vec<&RunSummary> = all.iter().collect();
    let st = stats(&all, &kept);
    // Cancelled and running runs are neither success nor failure.
    assert_eq!(st.success_rate, Some(2.0 / 3.0));
    assert_eq!(st.median_duration_ms, Some(120_000));
    assert_eq!(st.branches, vec!["feature", "main"]);
    assert_eq!(st.actors, vec!["dev1", "dev2"]);
    assert_eq!(st.events, vec!["push"]);
    let none = stats(&all, &[]);
    assert_eq!((none.success_rate, none.median_duration_ms), (None, None));
}

#[test]
fn a_running_job_has_no_log_yet() {
    assert_eq!(j(1, "build", "in_progress", None).log, "pending");
    assert_eq!(j(1, "build", "completed", Some("success")).log, "available");
    assert_eq!(
        j(1, "build", "completed", Some("success")).duration_ms,
        Some(60_000)
    );
}

#[test]
fn history_averages_the_middle_pair() {
    let a = summary(1, Some("success"), "main", "a", 60);
    let b = summary(2, Some("failure"), "main", "b", 120);
    assert_eq!(stats(&[], &[&a, &b]).median_duration_ms, Some(90_000));
}

#[test]
fn history_failed_includes_timeouts_and_startup_errors() {
    let f = HistoryFilter {
        status: Some("failure".into()),
        ..Default::default()
    };
    for conclusion in ["failure", "timed_out", "startup_failure"] {
        assert!(
            f.keeps(&summary(1, Some(conclusion), "main", "a", 60)),
            "{conclusion}"
        );
    }
}

#[test]
fn history_search_matches_part_of_a_run_number() {
    let f = HistoryFilter {
        q: Some("23".into()),
        ..Default::default()
    };
    let mut r = summary(1, Some("success"), "main", "a", 60);
    r.run_number = 1234;
    assert!(f.keeps(&r));
}

#[test]
fn graph_does_not_promote_neutral_or_stale_jobs_to_success() {
    for c in ["neutral", "stale"] {
        let mut jobs = [j(1, "build", "completed", Some(c))];
        let g = graph(Ok(FILE), &mut jobs, true);
        assert_eq!(g.nodes[0].conclusion.as_deref(), Some(c));
    }
}

#[test]
fn literal_job_name_beats_equal_length_dynamic_prefix() {
    let mut jobs = [j(1, "Build", "completed", Some("success"))];
    graph(
        Ok("jobs:\n  base: {name: Build}\n  matrix:\n    name: Build ${{ matrix.os }}"),
        &mut jobs,
        true,
    );
    assert_eq!(jobs[0].node.as_deref(), Some("base"));
}

#[test]
fn dispatch_rejects_nonfinite_numbers() {
    let (_, decl) = dispatch_inputs(FILE).unwrap();
    for invalid in ["NaN", "inf", "1e999"] {
        let input = json!({"env":"prod","count":invalid});
        assert!(
            check_inputs(&decl, input.as_object().unwrap()).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn unreadable_jobs_do_not_dilute_failure_rate() {
    let reads = vec![
        Ok(vec![j(1, "test", "completed", Some("failure"))]),
        Err(Error::Invalid("unavailable".into())),
    ];
    assert_eq!(most_failing_job(reads), Some(("test".into(), 1, 1)));
}

#[test]
fn repeated_job_names_count_once_per_run() {
    let reads = vec![Ok(vec![
        j(1, "test", "completed", Some("failure")),
        j(2, "test", "completed", Some("timed_out")),
    ])];
    assert_eq!(most_failing_job(reads), Some(("test".into(), 1, 1)));
}

#[test]
fn pending_deployments_mark_production() {
    let p = pending(
        &json!([{"environment":{"id":9,"name":"production"},"wait_timer":0,"current_user_can_approve":true,
            "reviewers":[{"type":"User","reviewer":{"login":"dev1"}},{"type":"Team","reviewer":{"name":"ops"}}]},
            {"environment":{"id":8,"name":"staging"}}]),
        "prod",
    );
    assert_eq!(p.len(), 2);
    assert!(p[0].production && !p[1].production);
    assert!(p[0].current_user_can_approve && !p[1].current_user_can_approve);
    assert_eq!(
        p[0].reviewers
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        vec!["dev1", "ops"]
    );
}
