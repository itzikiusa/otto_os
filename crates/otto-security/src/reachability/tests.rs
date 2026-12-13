use super::go::{apply_govulncheck_reachability as apply, parse_govulncheck_stream as parse};
use super::*;
use crate::{report::parse_report, Finding, Severity};
use serde_json::json;

const ROOT: &str = "/project";
const CFG: &str = r#"{"config":{"scan_mode":"source","scan_level":"symbol"}}"#;
const OSV: &str = r#"{"osv":{"id":"GO-1","aliases":["GHSA-a","cve-2025-10001"]}}"#;
const MODULE: &str = r#"{"finding":{"osv":"GO-1","trace":[{"module":"demo","version":"v1.0.0"}]}}"#;
const CALLED: &str = r#"{"finding":{"osv":"GO-1","trace":[{"module":"demo","version":"v1.0.0","function":"Paint","package":"demo"},{"module":"app","function":"Entry","position":{"filename":"/private/file"}}]}}"#;

fn dependency() -> Finding {
    parse_report(br#"{"Results":[{"Target":"go.mod","Vulnerabilities":[{"VulnerabilityID":"CVE-2025-10001","PkgName":"demo","InstalledVersion":"1.0.0","Severity":"CRITICAL"}]}]}"#,Path::new(ROOT)).unwrap().remove(0)
}

#[test]
fn catalogue_or_partial_output_cannot_demote() {
    for raw in [
        format!("{CFG}{OSV}"),
        format!("{OSV}{MODULE}"),
        format!("{CFG}{CFG}{OSV}{MODULE}"),
        format!("{CFG}{OSV}{MODULE}{{"),
        format!("{CFG}{OSV}{MODULE}{{\"error\":\"interrupted\"}}"),
        format!("{CFG}{OSV}{MODULE}{{\"finding\":{{}}}}"),
        format!("{CFG}{OSV}{MODULE}").replace("source", "binary"),
        format!("{CFG}{OSV}{MODULE}").replace("symbol", "package"),
        format!("{CFG}{OSV}{MODULE}").replace("symbol", "module"),
        format!("{CFG}{OSV}{MODULE}").replace("v1.0.0", ""),
        format!("{CFG}{OSV}{MODULE}").replace("demo", "another"),
        format!("{CFG}{OSV}{MODULE}").replace("v1.0.0", "v1.0.1"),
    ] {
        let mut rows = [dependency()];
        assert_eq!(
            apply(&mut rows, Path::new(ROOT), &parse(raw.as_bytes())),
            0,
            "{raw}"
        );
        assert_eq!(rows[0].severity, Severity::Critical);
        assert_eq!(
            rows[0].reachability.as_ref().unwrap().state,
            ReachState::DependencyOnly
        );
    }
}

#[test]
fn scope_and_priority_changes_are_per_occurrence_and_idempotent() {
    let report = parse(format!("{CFG}{MODULE}{OSV}").as_bytes());
    let mut rows = vec![dependency(); 9];
    rows[1].root = "/other".into();
    rows[2].path = "other/go.mod".into();
    rows[3].installed_version = None;
    rows[4].path = "pom.xml".into();
    rows[5].engine = "external".into();
    rows[6].severity = Severity::High;
    rows[6].path = "go.sum".into();
    rows[7].severity = Severity::Medium;
    rows[8].severity = Severity::Low;
    assert_eq!(apply(&mut rows, Path::new(ROOT), &report), 3);
    assert_eq!(apply(&mut rows, Path::new(ROOT), &report), 0);
    assert_eq!(rows[0].severity, Severity::High);
    assert_eq!(rows[0].original_severity, Some(Severity::Critical));
    assert_eq!(
        rows[0].reachability.as_ref().unwrap().state,
        ReachState::NoCallFound
    );
    assert!(rows[1..6].iter().all(|f| f.severity == Severity::Critical));
    assert_eq!(rows[6].severity, Severity::Medium);
    assert_eq!(rows[7].severity, Severity::Low);
    assert_eq!(rows[8].original_severity, None);
}

#[test]
fn called_wins_in_either_order_and_displays_from_caller() {
    for raw in [
        format!("{CFG}{OSV}{MODULE}{CALLED}"),
        format!("{CFG}{CALLED}{MODULE}{OSV}"),
    ] {
        let mut rows = [dependency()];
        assert_eq!(apply(&mut rows, Path::new(ROOT), &parse(raw.as_bytes())), 0);
        let r = rows[0].reachability.as_ref().unwrap();
        assert_eq!(r.state, ReachState::Called);
        assert_eq!(r.steps[0].symbol.as_deref(), Some("Entry"));
        assert_eq!(r.steps[1].symbol.as_deref(), Some("demo.Paint"));
        assert!(!serde_json::to_string(r).unwrap().contains("private"));
    }
}

#[test]
fn wrapper_steps_stay_ordered_and_do_not_store_content() {
    for name in ["http", "query", "logging", "render"] {
        let node = |path: &str, line: u32| json!({"location":{"path":path,"start":{"line":line}},"content":"omit-this"});
        let mut wrapper = node("helper", 3);
        wrapper["children"] = json!([node(name, 6)]);
        let trace = json!([
            node("/project/main", 1),
            node("./main", 1),
            wrapper,
            node("end", 9)
        ]);
        let r = opengrep(&trace, Path::new(ROOT)).unwrap();
        assert_eq!(
            r.steps
                .iter()
                .map(|s| s.path.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["main", "helper", name, "end"]
        );
        assert!(!serde_json::to_string(&r).unwrap().contains("omit-this"));
    }
}

#[test]
fn bounded_paths_and_separate_sarif_threads() {
    let loc = |uri: &str| json!({"location":{"physicalLocation":{"artifactLocation":{"uri":uri,"uriBaseId":"ROOT_1"},"region":{"startLine":7}}}});
    let flow = |locations: Vec<Value>| json!({"codeFlows":[{"threadFlows":[{"locations":[loc("other")]},{"locations":locations}]}]});
    let read = |v: &Value| sarif(v, Path::new(ROOT), 1);
    assert!(read(&flow(vec![loc("one")])).is_none());
    for path in [
        "../file",
        "%2E%2E/file",
        "/project/file",
        "file:///root",
        "x%00y",
        "a%5Cb",
        "",
    ] {
        assert!(
            read(&flow(vec![loc("ok"), loc(path), loc("end")])).is_none(),
            "{path}"
        );
    }
    let long = flow(vec![loc("a%20b"); 50]);
    let r = read(&long).unwrap();
    assert!(r.truncated);
    assert_eq!(r.steps.len(), MAX_STEPS);
    assert_eq!(r.steps[0].path.as_deref(), Some("a b"));
    assert!(sarif(&long, Path::new(ROOT), 0).is_none());
}

#[test]
fn repeated_advisory_at_report_limit() {
    let mut rows = vec![dependency(); 10_000];
    let stream = format!("{CFG}{OSV}{}", MODULE.repeat(rows.len()));
    let start = std::time::Instant::now();
    let report = parse(stream.as_bytes());
    assert_eq!(apply(&mut rows, Path::new(ROOT), &report), rows.len());
    eprintln!("10k diagnostics + 10k dependencies: {:?}", start.elapsed());
}
