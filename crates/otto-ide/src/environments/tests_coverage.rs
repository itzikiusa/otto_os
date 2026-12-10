//! Coverage reports (Go coverprofile, lcov, JaCoCo, Cobertura), "Rerun Failed Tests" selection
//! and the per-configuration test history.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use otto_core::domain::User;
use tokio::sync::{broadcast, watch};

use super::coverage::{collect_report, request_reports};
use super::rerun_failed::select_failed;
use super::runner::{append_run_line, execute_run_task, ActiveRunHandle, RunStateInner};
use super::test_history::{TestHistory, SESSIONS_PER_CONFIG};
use crate::target::TargetManager;
use crate::types::{
    IdeCoverageFile, IdeRunConfig, IdeRunState, IdeRunStatus, IdeRunnerKind, IdeTargetSpec,
    IdeTestCaseResult, IdeTestCaseStatus,
};

#[allow(clippy::disallowed_methods)] // a test's scratch directory
fn scratch(name: &str) -> PathBuf {
    // One fixed directory per test (recreated each run), so runs leave nothing growing.
    let dir = std::env::temp_dir().join(format!("otto-cov-test-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn file<'a>(files: &'a [IdeCoverageFile], path: &str) -> &'a IdeCoverageFile {
    files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("{path} not in {files:?}"))
}

fn since_long_ago() -> SystemTime {
    SystemTime::now() - Duration::from_secs(3600)
}

#[test]
fn go_coverprofile_maps_import_paths_and_marks_partly_run_lines() {
    let root = scratch("go");
    write(&root.join("go.mod"), "module example.com/m\n\ngo 1.22\n");
    write(&root.join("calc/calc.go"), "package calc\n");
    let out = root.join("out");
    write(
        &out.join("go.coverprofile"),
        "mode: set\n\
         example.com/m/calc/calc.go:3.24,5.2 1 1\n\
         example.com/m/calc/calc.go:7.24,8.12 1 1\n\
         example.com/m/calc/calc.go:8.12,10.3 1 0\n\
         example.com/m/calc/calc.go:12.2,12.10 1 0\n\
         example.com/other/x.go:1.1,2.2 1 1\n",
    );
    let report = collect_report(
        IdeRunnerKind::GoTest,
        &[],
        &root,
        &root,
        &out,
        since_long_ago(),
    )
    .expect("a report");
    let f = file(&report.files, "calc/calc.go");
    assert_eq!(f.covered, vec![3, 4, 5, 7]);
    assert_eq!(f.partial, vec![8]);
    assert_eq!(f.missed, vec![9, 10, 12]);
    assert_eq!(
        report.files.len(),
        1,
        "a dependency module's file is dropped"
    );
    assert_eq!((report.covered_lines, report.total_lines), (5, 8));
    assert_eq!(report.pct, 62.5);
}

#[test]
fn go_coverprofile_counts_a_block_repeated_by_another_test_binary_once() {
    let root = scratch("go-dup");
    write(&root.join("go.mod"), "module example.com/m\n");
    write(&root.join("a.go"), "package a\n");
    let prof = root.join("cover.out");
    write(
        &prof,
        "mode: set\nexample.com/m/a.go:3.1,4.2 1 0\nexample.com/m/a.go:3.1,4.2 1 1\n",
    );
    // A user's own `-coverprofile` (relative to the run's directory) is read too.
    let args = vec!["test".to_string(), "-coverprofile=cover.out".to_string()];
    let empty = root.join("none");
    let report = collect_report(
        IdeRunnerKind::GoTest,
        &args,
        &root,
        &root,
        &empty,
        since_long_ago(),
    )
    .unwrap();
    let f = file(&report.files, "a.go");
    assert_eq!(f.covered, vec![3, 4]);
    assert!(f.partial.is_empty() && f.missed.is_empty());
}

#[test]
fn lcov_reads_lines_and_untaken_branches() {
    let root = scratch("lcov");
    write(&root.join("src/sum.ts"), "export {}\n");
    let out = root.join("out");
    write(
        &out.join("lcov.info"),
        "TN:\nSF:src/sum.ts\nDA:1,3\nDA:2,0\nDA:3,1\nBRDA:3,0,0,1\nBRDA:3,0,1,-\nend_of_record\n",
    );
    let report = collect_report(
        IdeRunnerKind::Vitest,
        &[],
        &root,
        &root,
        &out,
        since_long_ago(),
    )
    .unwrap();
    let f = file(&report.files, "src/sum.ts");
    assert_eq!(
        (f.covered.clone(), f.partial.clone(), f.missed.clone()),
        (vec![1], vec![3], vec![2])
    );
}

#[test]
fn jacoco_xml_finds_sources_under_the_maven_module() {
    let root = scratch("jacoco");
    write(&root.join("pom.xml"), "<project/>");
    write(
        &root.join("src/main/java/com/acme/Calc.java"),
        "class Calc {}\n",
    );
    write(
        &root.join("target/site/jacoco/jacoco.xml"),
        r#"<?xml version="1.0"?><!DOCTYPE report PUBLIC "-//JACOCO//DTD Report 1.1//EN" "report.dtd"><report name="demo"><package name="com/acme"><class name="com/acme/Calc" sourcefilename="Calc.java"><method name="add" desc="(II)I" line="3"><counter type="LINE" missed="0" covered="1"/></method></class><sourcefile name="Calc.java"><line nr="3" mi="0" ci="4" mb="0" cb="0"/><line nr="5" mi="1" ci="3" mb="1" cb="1"/><line nr="8" mi="2" ci="0" mb="0" cb="0"/></sourcefile></package></report>"#,
    );
    let none = root.join("none");
    let report = collect_report(
        IdeRunnerKind::Maven,
        &[],
        &root,
        &root,
        &none,
        since_long_ago(),
    )
    .unwrap();
    let f = file(&report.files, "src/main/java/com/acme/Calc.java");
    assert_eq!(
        (f.covered.clone(), f.partial.clone(), f.missed.clone()),
        (vec![3], vec![5], vec![8])
    );
}

#[test]
fn cobertura_xml_resolves_filenames_against_its_sources() {
    let root = scratch("cobertura");
    write(&root.join("pkg/calc.py"), "x = 1\n");
    write(
        &root.join("coverage.xml"),
        &format!(
            r#"<?xml version="1.0" ?><coverage version="7.6" line-rate="0.5"><sources><source>{}</source></sources><packages><package name="pkg"><classes><class name="calc.py" filename="pkg/calc.py"><methods/><lines><line number="1" hits="1"/><line number="2" hits="1" branch="true" condition-coverage="50% (1/2)"/><line number="4" hits="0"/></lines></class></classes></package></packages></coverage>"#,
            root.display()
        ),
    );
    let none = root.join("none");
    let report = collect_report(
        IdeRunnerKind::Pytest,
        &[],
        &root,
        &root,
        &none,
        since_long_ago(),
    )
    .unwrap();
    let f = file(&report.files, "pkg/calc.py");
    assert_eq!(
        (f.covered.clone(), f.partial.clone(), f.missed.clone()),
        (vec![1], vec![2], vec![4])
    );
}

#[test]
fn a_report_left_by_an_earlier_run_is_not_read() {
    let root = scratch("stale");
    write(&root.join("a.py"), "x = 1\n");
    write(
        &root.join("coverage/lcov.info"),
        "SF:a.py\nDA:1,1\nend_of_record\n",
    );
    let none = root.join("none");
    let future = SystemTime::now() + Duration::from_secs(60);
    assert!(collect_report(IdeRunnerKind::Jest, &[], &root, &root, &none, future).is_none());
    assert!(collect_report(
        IdeRunnerKind::Jest,
        &[],
        &root,
        &root,
        &none,
        since_long_ago()
    )
    .is_some());
}

#[test]
fn coverage_flags_write_their_reports_to_the_run_directory() {
    let dir = scratch("flags").join("run_1");
    let d = dir.to_string_lossy().into_owned();
    let mut go = vec!["test".into(), "-v".into(), "-cover".into(), "./...".into()];
    request_reports(IdeRunnerKind::GoTest, &mut go, &dir);
    assert_eq!(go[2], format!("-coverprofile={d}/go.coverprofile"));
    assert!(
        dir.is_dir(),
        "go test does not create the profile's directory"
    );

    let mut cargo = vec!["llvm-cov".into(), "my_test".into()];
    request_reports(IdeRunnerKind::CargoTest, &mut cargo, &dir);
    let lcov = format!("{d}/lcov.info");
    assert_eq!(
        cargo,
        [
            "llvm-cov",
            "--lcov",
            "--output-path",
            &lcov,
            "--ignore-run-fail",
            "my_test"
        ]
    );

    let mut py = vec![
        "-v".into(),
        "--cov=.".into(),
        "--cov-report=term-missing:skip-covered".into(),
    ];
    request_reports(IdeRunnerKind::Pytest, &mut py, &dir);
    assert_eq!(py.last().unwrap(), &format!("--cov-report=lcov:{lcov}"));

    let mut vt = vec!["vitest".into(), "run".into(), "--coverage".into()];
    request_reports(IdeRunnerKind::Vitest, &mut vt, &dir);
    // Vitest's defaults (the project's coverage/index.html stays) plus lcov, in its own folder.
    assert_eq!(
        vt,
        [
            "vitest",
            "run",
            "--coverage.enabled=true",
            "--coverage.reportOnFailure=true",
            "--coverage.reporter=text",
            "--coverage.reporter=html",
            "--coverage.reporter=clover",
            "--coverage.reporter=json",
            "--coverage.reporter=lcov",
        ]
    );
}

fn handle(id: &str, runner: IdeRunnerKind) -> Arc<ActiveRunHandle> {
    let (stop_tx, _) = watch::channel(false);
    let (events_tx, _) = broadcast::channel(16);
    Arc::new(ActiveRunHandle {
        security_audit: None,
        seq: 0,
        owner_user_id: "alice".into(),
        state: Mutex::new(RunStateInner::new(
            id.into(),
            "Go tests (Coverage)".into(),
            runner,
            "2026-01-01T00:00:00Z".into(),
        )),
        stop_tx,
        events_tx,
    })
}

/// The console's percentage stands in until a report is read (SSH targets, c8, a Vitest
/// npm script without lcov), then the report's wins.
#[test]
fn the_report_percentage_wins_over_the_console_one() {
    let h = handle("run_pct", IdeRunnerKind::GoTest);
    append_run_line(
        &h,
        "ok  \texample.com/m\t0.1s\tcoverage: 80.0% of statements".into(),
    );
    let snap = h.snapshot();
    assert_eq!(snap.coverage_pct, Some(80.0));
    assert_eq!(snap.coverage_summary.as_deref(), Some("80.0% statements"));
    assert!(!snap.coverage_report, "no per-file report to open");

    let root = scratch("pct");
    write(&root.join("a.ts"), "x\n");
    write(
        &root.join("out/lcov.info"),
        "SF:a.ts\nDA:1,1\nDA:2,1\nDA:3,0\nend_of_record\n",
    );
    let report = collect_report(
        IdeRunnerKind::Vitest,
        &[],
        &root,
        &root,
        &root.join("out"),
        since_long_ago(),
    )
    .unwrap();
    h.set_coverage(report);
    let snap = h.snapshot();
    assert_eq!(snap.coverage_pct, Some(66.7));
    assert_eq!(snap.coverage_summary.as_deref(), Some("66.7% lines"));
    assert!(snap.coverage_report);
    assert_eq!(h.coverage().unwrap().files[0].missed, vec![3]);
}

fn failed(name: &str, suite: Option<&str>) -> IdeTestCaseResult {
    IdeTestCaseResult {
        name: name.into(),
        suite: suite.map(str::to_string),
        status: IdeTestCaseStatus::Failed,
        duration_ms: None,
        file: None,
        line: None,
        message: None,
    }
}

fn cfg(runner: IdeRunnerKind, args: &[&str]) -> IdeRunConfig {
    IdeRunConfig {
        runner,
        args: args.iter().map(|a| a.to_string()).collect(),
        test_filter: Some("old".into()),
        ..Default::default()
    }
}

#[test]
fn rerun_failed_selects_only_the_failed_tests_per_runner() {
    let mut go = cfg(
        IdeRunnerKind::GoTest,
        &["test", "-v", "-run", "^TestOne$", "."],
    );
    select_failed(
        &mut go,
        &[
            failed("TestDiv", None),
            failed("TestDiv/by_zero", None),
            failed("TestSub", None),
        ],
    )
    .unwrap();
    assert_eq!(go.test_filter.as_deref(), Some("^(TestDiv|TestSub)$"));
    assert_eq!(go.args, ["test", "-v", "."]);

    let mut cargo = cfg(IdeRunnerKind::CargoTest, &["--lib"]);
    select_failed(
        &mut cargo,
        &[failed("tests::a", None), failed("tests::b", None)],
    )
    .unwrap();
    assert_eq!(cargo.test_filter, None);
    assert_eq!(
        cargo.args,
        ["--lib", "--", "tests::a", "tests::b", "--exact"]
    );

    let mut py = cfg(IdeRunnerKind::Pytest, &["-k", "x", "tests"]);
    select_failed(
        &mut py,
        &[
            failed("test_div[2]", Some("tests/test_calc.py")),
            failed("TestCalc::test_sub", Some("tests/test_calc.py")),
        ],
    )
    .unwrap();
    assert_eq!(
        py.test_filter.as_deref(),
        Some("test_div or (TestCalc and test_sub)")
    );
    assert_eq!(py.args, ["tests"]);

    let mut vt = cfg(IdeRunnerKind::Vitest, &[]);
    select_failed(
        &mut vt,
        &[failed("src/sum.test.ts > sum > divides (1+1) 3ms", None)],
    )
    .unwrap();
    assert_eq!(vt.test_filter.as_deref(), Some(r"(sum divides \(1\+1\))"));

    let mut jest = cfg(IdeRunnerKind::Jest, &[]);
    select_failed(&mut jest, &[failed("divides (3 ms)", None)]).unwrap();
    assert_eq!(jest.test_filter.as_deref(), Some("(divides)"));

    let mut mvn = cfg(IdeRunnerKind::Maven, &["test", "-Dtest=Old"]);
    select_failed(
        &mut mvn,
        &[
            failed("divides()", Some("com.acme.CalcTest")),
            failed("subtracts", Some("com.acme.CalcTest")),
            failed("com.acme.OtherTest", Some("com.acme.OtherTest")),
        ],
    )
    .unwrap();
    assert_eq!(
        mvn.test_filter.as_deref(),
        Some("com.acme.CalcTest#divides+subtracts,com.acme.OtherTest")
    );
    assert_eq!(mvn.args, ["test"]);
}

#[test]
fn rerun_failed_refuses_an_unsupported_runner_and_a_run_without_failures() {
    let mut zig = cfg(IdeRunnerKind::ZigTest, &[]);
    assert!(select_failed(&mut zig, &[failed("t", None)]).is_err());
    let mut go = cfg(IdeRunnerKind::GoTest, &[]);
    assert!(select_failed(&mut go, &[]).is_err());
    assert_eq!(
        go.test_filter.as_deref(),
        Some("old"),
        "a refused rerun changes nothing"
    );
}

fn user(id: &str, is_root: bool) -> User {
    User {
        id: id.into(),
        username: id.into(),
        display_name: id.into(),
        is_root,
        disabled: false,
        created_at: chrono::Utc::now(),
    }
}

fn finished(id: &str, title: &str, tests: usize) -> IdeRunState {
    IdeRunState {
        id: id.into(),
        title: title.into(),
        runner: IdeRunnerKind::GoTest,
        status: IdeRunStatus::Passed,
        exit_code: Some(0),
        started_at: "2026-01-01T00:00:00Z".into(),
        duration_ms: Some(5),
        output_seq: 0,
        output_from_seq: None,
        output_delta: false,
        output: Vec::new(),
        tests_seq: tests as u64,
        tests_delta: false,
        tests_omitted: false,
        tests: (0..tests).map(|i| failed(&format!("T{i}"), None)).collect(),
        coverage_pct: None,
        coverage_summary: None,
        coverage_report: false,
        config_id: None,
        stopping: false,
    }
}

#[test]
fn test_history_keeps_the_last_ten_sessions_of_each_configuration() {
    let h = TestHistory::default();
    let alice = user("alice", false);
    for i in 0..(SESSIONS_PER_CONFIG + 3) {
        let id = format!("run_{i}");
        let title = if i % 2 == 0 {
            "Go tests"
        } else {
            "Go tests (Coverage)"
        };
        h.begin(&id, "alice", "local:/p", title);
        h.record(&finished(&id, title, 1));
    }
    h.begin("other", "alice", "local:/p", "Unit");
    h.record(&finished("other", "Unit", 1));
    h.begin("no_tests", "alice", "local:/p", "Go tests");
    h.record(&finished("no_tests", "Go tests", 0));

    let s = h.sessions_for(&alice, "run_12").unwrap();
    assert_eq!(s.len(), SESSIONS_PER_CONFIG);
    assert_eq!(s[0].run_id, "run_12", "newest first");
    assert_eq!(s.last().unwrap().run_id, "run_3");
    assert_eq!(h.sessions_for(&alice, "other").unwrap().len(), 1);

    // A running run already shows its configuration's earlier sessions.
    h.begin("live", "alice", "local:/p", "Go tests");
    assert_eq!(h.sessions_for(&alice, "live").unwrap()[0].run_id, "run_12");
    assert!(h.sessions_for(&alice, "unknown").unwrap().is_empty());
    assert!(h.sessions_for(&user("bob", false), "run_12").is_err());
    assert_eq!(
        h.sessions_for(&user("root", true), "run_12").unwrap().len(),
        SESSIONS_PER_CONFIG
    );
}

/// An executable stand-in for the runner's tool (it ignores the arguments Otto adds).
fn fake_tool(root: &Path, script: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = root.join("fake-tool");
    write(&path, &format!("#!/bin/sh\n{script}\n"));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_string_lossy().into_owned()
}

/// Run `script` as one local step of `runner` with `args`.
async fn run_sh(id: &str, runner: IdeRunnerKind, script: &str, args: &[&str]) -> IdeRunState {
    let root = scratch(id);
    let h = handle(id, runner);
    let runs = Arc::new(dashmap::DashMap::new());
    runs.insert(id.to_string(), Arc::clone(&h));
    let cfg = IdeRunConfig {
        runner,
        command: Some(fake_tool(&root, script)),
        args: args.iter().map(|a| a.to_string()).collect(),
        ..Default::default()
    };
    let (_stop_tx, stop_rx) = watch::channel(false);
    execute_run_task(
        runs,
        Arc::clone(&h),
        TargetManager::new(),
        IdeTargetSpec::local(root.to_string_lossy().into_owned()),
        None,
        vec![(cfg, BTreeMap::new())],
        None,
        stop_rx,
    )
    .await;
    h.snapshot()
}

/// `cargo llvm-cov --ignore-run-fail` exits 0 so it can write the report: that run fails
/// when its tests failed. Any other exit 0 stays the runner's word (a Playwright test that
/// passed on retry, a Node script printing "✖ …").
#[tokio::test]
async fn only_an_ignore_run_fail_run_that_exits_0_with_failed_tests_fails() {
    let cargo = run_sh(
        "exit0-cargo",
        IdeRunnerKind::CargoTest,
        "echo 'test t::ok ... ok'; echo 'test t::bad ... FAILED'; exit 0",
        &["--ignore-run-fail"],
    )
    .await;
    assert_eq!(cargo.tests.len(), 2);
    assert_eq!(cargo.exit_code, Some(0));
    assert_eq!(cargo.status, IdeRunStatus::Failed);

    let pytest = run_sh(
        "exit0-pytest",
        IdeRunnerKind::Pytest,
        "echo 'tests/t.py::test_ok PASSED'; echo 'tests/t.py::test_bad FAILED'; exit 0",
        &[],
    )
    .await;
    assert_eq!(pytest.tests.len(), 2);
    assert_eq!(pytest.status, IdeRunStatus::Passed);
}

/// A stopped coverage run leaves no report folder behind.
#[tokio::test]
async fn a_stopped_coverage_run_removes_its_report_folder() {
    let root = scratch("stopped");
    let h = handle("run_stopped_cov", IdeRunnerKind::GoTest);
    let runs = Arc::new(dashmap::DashMap::new());
    let cfg = IdeRunConfig {
        runner: IdeRunnerKind::GoTest,
        command: Some(fake_tool(&root, "sleep 30")),
        coverage: true,
        ..Default::default()
    };
    let dir = super::coverage::report_dir("run_stopped_cov");
    let _ = tokio::fs::remove_dir_all(&dir).await; // an earlier failed run's
    let (stop_tx, stop_rx) = watch::channel(false);
    let task = tokio::spawn(execute_run_task(
        runs,
        Arc::clone(&h),
        TargetManager::new(),
        IdeTargetSpec::local(root.to_string_lossy().into_owned()),
        None,
        vec![(cfg, BTreeMap::new())],
        None,
        stop_rx,
    ));
    for _ in 0..500 {
        if dir.is_dir() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        dir.is_dir(),
        "the coverage step asked for its report folder"
    );
    stop_tx.send(true).unwrap();
    task.await.unwrap();
    assert_eq!(h.snapshot().status, IdeRunStatus::Stopped);
    assert!(!dir.exists());
}

/// A report too big to read (a `-coverpkg=./...` profile of a huge module) is skipped.
#[test]
fn a_report_over_256_mib_is_not_read() {
    let root = scratch("huge");
    write(&root.join("go.mod"), "module example.com/m\n");
    write(&root.join("a.go"), "package a\n");
    let out = root.join("out");
    let prof = out.join("go.coverprofile");
    write(&prof, "mode: set\nexample.com/m/a.go:3.1,4.2 1 1\n");
    let read = || {
        collect_report(
            IdeRunnerKind::GoTest,
            &[],
            &root,
            &root,
            &out,
            since_long_ago(),
        )
    };
    assert!(read().is_some());
    // Sparse: no 256 MiB written to disk.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&prof)
        .unwrap()
        .set_len((256 << 20) + 1)
        .unwrap();
    assert!(read().is_none());
}
