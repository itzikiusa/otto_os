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
    let roots = [PathBuf::from("/other"), PathBuf::from(ROOT)];
    let read = |v: &Value| sarif(v, &roots, 1);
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
    for count in [24, 25, 60, MAX_SAVED_LOCATIONS] {
        let saved = read(&flow(vec![loc("a%20b"); count])).unwrap();
        assert_eq!(saved.steps.len(), count);
        assert!(!saved.truncated);
    }
    let long = flow(vec![loc("a%20b"); MAX_SAVED_LOCATIONS + 1]);
    let r = read(&long).unwrap();
    assert!(r.truncated);
    assert_eq!(r.steps.len(), MAX_SAVED_LOCATIONS);
    assert_eq!(r.steps[0].path.as_deref(), Some("a b"));
    assert!(sarif(&long, &roots[..1], 0).is_none());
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

#[test]
fn ambiguous_messages_never_lower_priority() {
    for invalid in [
        // A message can contain only one event. In particular, a progress
        // field cannot hide a second event or an error.
        r#"{"progress":{},"error":"incomplete"}"#,
        r#"{"progress":{},"finding":{}}"#,
        r#"{"osv":{"id":"GO-2","aliases":[3]}}"#,
        r#"{"osv":{"id":"GO-2","aliases":"invalid"}}"#,
        r#"{"finding":{"osv":"GO-2","trace":[{"module":"demo","version":4}]}}"#,
        r#"{"finding":{"osv":"GO-2","trace":[{"module":"demo","function":"Paint"},null]}}"#,
    ] {
        let mut rows = [dependency()];
        let report = parse(format!("{CFG}{OSV}{MODULE}{invalid}").as_bytes());
        assert_eq!(apply(&mut rows, Path::new(ROOT), &report), 0, "{invalid}");
        assert_eq!(rows[0].severity, Severity::Critical);
    }
}

#[test]
fn a_later_call_replaces_the_build_specific_reduction() {
    let mut rows = [dependency()];
    let first = parse(format!("{CFG}{OSV}{MODULE}").as_bytes());
    let second = parse(format!("{CFG}{OSV}{CALLED}").as_bytes());
    assert_eq!(apply(&mut rows, Path::new(ROOT), &first), 1);
    assert_eq!(apply(&mut rows, Path::new(ROOT), &second), 0);
    assert_eq!(rows[0].severity, Severity::Critical);
    assert!(rows[0].original_severity.is_none());
    assert!(rows[0].mitigation_reason.is_none());
    assert_eq!(
        rows[0].reachability.as_ref().unwrap().state,
        ReachState::Called
    );
}

#[test]
fn every_truncated_record_and_every_wrong_version_preserves_severity() {
    let input = format!("{CFG}{OSV}{MODULE}");
    for len in 0..input.len() {
        let mut rows = [dependency()];
        assert_eq!(
            apply(&mut rows, Path::new(ROOT), &parse(&input.as_bytes()[..len])),
            0
        );
        assert_eq!(rows[0].severity, Severity::Critical);
    }
    let report = parse(input.as_bytes());
    let mut rows = vec![dependency(); 100];
    for (i, row) in rows.iter_mut().enumerate() {
        row.installed_version = Some(format!("1.0.{}", i + 1));
    }
    assert_eq!(apply(&mut rows, Path::new(ROOT), &report), 0);
    assert!(rows.iter().all(|f| f.severity == Severity::Critical));
}

#[test]
fn no_cross_root_trace_with_invented_root_ids_or_invalid_lines() {
    let roots = [PathBuf::from("/left"), PathBuf::from("/right")];
    let site = |root: &str, line: Value| json!({"location":{"physicalLocation":{"artifactLocation":{"uri":"paint.rs","uriBaseId":root},"region":{"startLine":line}}}});
    for invalid in [
        site("ROOT_+1", json!(1)),
        site("ROOT_01", json!(1)),
        site("ROOT_1", json!(0)),
        site("ROOT_1", json!(-1)),
        site("ROOT_1", json!(4294967296_u64)),
        site("ROOT_1", json!("3")),
    ] {
        let item = json!({"codeFlows":[{"threadFlows":[{"locations":[site("ROOT_0",json!(1)),invalid,site("ROOT_0",json!(2))]}]}]});
        assert!(sarif(&item, &roots, 0).is_none());
    }
}

#[test]
fn govulncheck_enriches_nested_monorepo_module_across_all_sca_engines() {
    use super::go::apply_govulncheck_reachability_for_module as apply_mod;

    let report = parse(format!("{CFG}{OSV}{CALLED}").as_bytes());
    let no_call_report = parse(format!("{CFG}{OSV}{MODULE}").as_bytes());
    let mod_dir = Path::new("/project/services/api");

    let mut osv = dependency();
    osv.engine = "osv-scanner".into();
    osv.path = "services/api/go.mod".into();

    let mut grype = dependency();
    grype.engine = "grype".into();
    grype.path = "services/api/go.sum".into();

    let mut root_mod = dependency();
    root_mod.engine = "trivy".into();
    root_mod.path = "go.mod".into();

    let mut rows = vec![osv, grype, root_mod];
    assert_eq!(apply_mod(&mut rows, Path::new(ROOT), mod_dir, &report), 0);
    assert_eq!(
        rows[0].reachability.as_ref().unwrap().state,
        ReachState::Called
    );
    assert_eq!(
        rows[1].reachability.as_ref().unwrap().state,
        ReachState::Called
    );
    // Root `go.mod` must remain untouched by a nested `services/api` govulncheck run.
    assert_eq!(
        rows[2].reachability.as_ref().unwrap().state,
        ReachState::DependencyOnly
    );

    // NoCallFound also applies to `osv-scanner` / `grype` in nested modules.
    let mut osv_nc = dependency();
    osv_nc.engine = "osv-scanner".into();
    osv_nc.path = "services/api/go.mod".into();
    let mut grype_nc = dependency();
    grype_nc.engine = "grype".into();
    grype_nc.path = "services/api/go.sum".into();
    let mut nc_rows = vec![osv_nc, grype_nc];
    assert_eq!(
        apply_mod(&mut nc_rows, Path::new(ROOT), mod_dir, &no_call_report),
        2
    );
    assert_eq!(
        nc_rows[0].reachability.as_ref().unwrap().state,
        ReachState::NoCallFound
    );
    assert_eq!(
        nc_rows[1].reachability.as_ref().unwrap().state,
        ReachState::NoCallFound
    );
}
