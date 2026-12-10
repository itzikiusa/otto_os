//! The tools against the real Go toolchain on a generated module. Skipped
//! (passing) when `go` is not on PATH.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::super::escape::{run_escape, GoEscapeKind};
use super::super::layout::{run_structs, struct_size};
use super::super::pprof::{self, GoProfileKind, GoProfileSource};
use super::super::{go_binary, plan_modules};

const ORDER_GO: &str = "package shop

import \"strings\"

// Order wastes 16 bytes as declared.
type Order struct {
\tPaid  bool
\tID    int64
\tOk    bool
\tName  string
\tCount int32
}

type Tight struct {
\tID   int64
\tName string
\tOk   bool
}

type withZero struct {
\tx int64
\tz struct{}
}

func New(n string) *Order {
\to := Order{Name: n}
\treturn &o
}

func Join(xs []string) string {
\treturn strings.Join(xs, \",\")
}

var _ = withZero{}
";

const BENCH_GO: &str = "package shop

import \"testing\"

var sink []*Order

func BenchmarkNew(b *testing.B) {
\tfor i := 0; i < b.N; i++ {
\t\tsink = append(sink, New(\"x\"))
\t\tif len(sink) > 1000 {
\t\t\tsink = sink[:0]
\t\t}
\t}
}
";

#[allow(clippy::disallowed_methods)]
fn module() -> Option<(
    tempfile::TempDir,
    PathBuf,
    BTreeMap<String, String>,
    PathBuf,
)> {
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let go = go_binary(&env);
    if !go.is_absolute() {
        eprintln!("go not on PATH: skipping");
        return None;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    std::fs::write(root.join("go.mod"), "module example.com/shop\n\ngo 1.21\n").unwrap();
    std::fs::write(root.join("order.go"), ORDER_GO).unwrap();
    std::fs::write(root.join("order_test.go"), BENCH_GO).unwrap();
    Some((tmp, root, env, go))
}

#[tokio::test]
async fn escape_analysis_on_a_real_module() {
    let Some((_t, root, env, go)) = module() else {
        return;
    };
    // The inlined log.Printf brings a note at GOROOT's log.go, which is not listed.
    std::fs::write(
        root.join("say.go"),
        "package shop\n\nimport \"log\"\n\nfunc Say(s string) { log.Printf(\"%s\", s) }\n",
    )
    .unwrap();
    let plans = plan_modules(std::slice::from_ref(&root), &[]).unwrap();
    let resp = run_escape(&go, &plans, &env).await.unwrap();
    assert!(resp.error.is_none(), "{:?}", resp.error);
    assert!(resp
        .items
        .iter()
        .all(|i| i.path.starts_with(&*root.to_string_lossy())));
    assert!(resp.items.iter().any(|i| i.path.ends_with("say.go")));
    let file = root.join("order.go").to_string_lossy().into_owned();
    let moved = resp
        .items
        .iter()
        .find(|i| i.kind == GoEscapeKind::Moved)
        .expect("o moves to heap");
    assert_eq!(
        (moved.path.as_str(), moved.line, moved.message.as_str()),
        (file.as_str(), 26, "moved to heap: o")
    );
    assert!(resp
        .items
        .iter()
        .any(|i| i.kind == GoEscapeKind::Leak && i.message.contains("param")));
    assert!(resp.items.iter().any(|i| i.kind == GoEscapeKind::Inline));

    // A file scope keeps that file only; a second run replays the cached diagnostics.
    let plans = plan_modules(std::slice::from_ref(&root), &["order.go".into()]).unwrap();
    let again = run_escape(&go, &plans, &env).await.unwrap();
    assert!(!again.items.is_empty() && again.items.iter().all(|i| i.path == file));
}

#[tokio::test]
async fn escape_analysis_reports_a_broken_build() {
    let Some((_t, root, env, go)) = module() else {
        return;
    };
    std::fs::write(
        root.join("broken.go"),
        "package shop\n\nfunc f() { undefinedThing() }\n",
    )
    .unwrap();
    let plans = plan_modules(std::slice::from_ref(&root), &[]).unwrap();
    let err = run_escape(&go, &plans, &env).await.unwrap_err();
    assert!(err.to_string().contains("undefinedThing"), "{err}");
}

#[tokio::test]
async fn struct_layout_on_a_real_module() {
    let Some((_t, root, env, go)) = module() else {
        return;
    };
    let probe_dir = tempfile::tempdir().unwrap();
    let plans = plan_modules(std::slice::from_ref(&root), &[]).unwrap();
    let resp = run_structs(&go, &plans, &env, probe_dir.path())
        .await
        .unwrap();
    assert_eq!(resp.scanned, 3, "Order, Tight, withZero");
    let names: Vec<&str> = resp.items.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(
        names,
        ["Order", "withZero"],
        "Tight is already optimal; biggest saving first"
    );
    let order = &resp.items[0];
    assert_eq!((order.size, order.optimal_size), (48, 32));
    // Our gc arithmetic agrees with go/types on the declared order.
    for it in &resp.items {
        let dims: Vec<(u64, u64)> = it.fields.iter().map(|f| (f.size, f.align)).collect();
        assert_eq!(struct_size(&dims), it.size, "{}", it.name);
    }
    assert_eq!(order.optimal_order, ["ID", "Name", "Count", "Paid", "Ok"]);
    let edit = order.edit.as_ref().unwrap();
    assert_eq!((edit.start_line, edit.end_line), (7, 11));
    assert_eq!(
        edit.new_text,
        "\tID    int64\n\tName  string\n\tCount int32\n\tPaid  bool\n\tOk    bool\n"
    );
    let zero = &resp.items[1];
    assert_eq!((zero.size, zero.optimal_size), (16, 8));
}

#[tokio::test]
async fn pprof_capture_view_list_delete() {
    let Some((_t, root, env, go)) = module() else {
        return;
    };
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("profiles");
    let plans = plan_modules(std::slice::from_ref(&root), &[".".into()]).unwrap();
    let source = GoProfileSource::Test {
        package: ".".into(),
        run: None,
        bench: Some("BenchmarkNew".into()),
        // ~10 MB of Orders: ~19 samples at the default 512 KB sampling rate.
        benchtime: Some("200000x".into()),
    };
    let meta = pprof::capture(
        &go,
        &env,
        &dir,
        GoProfileKind::Allocs,
        source,
        Some(&plans[0].dir),
        Some("."),
        1,
    )
    .await
    .unwrap();
    assert!(meta.bytes > 0);
    assert_eq!(meta.label, "BenchmarkNew · .");
    assert!(
        !root
            .read_dir()
            .unwrap()
            .flatten()
            .any(|e| e.path().extension().is_some_and(|x| x == "test")),
        "the test binary stays out of the project"
    );
    let listed = pprof::list_profiles(&dir);
    assert_eq!(listed, vec![meta.clone()]);

    let view = pprof::view(&go, &env, &dir, &meta.id, Some("alloc_space"))
        .await
        .unwrap();
    assert_eq!(view.sample_index, "alloc_space");
    assert_eq!(view.unit, "bytes");
    assert!(view.sample_types.contains(&"inuse_space/bytes".to_string()));
    assert_eq!(view.flame.value, view.total);
    assert!(view.total > 0);
    assert!(
        view.top
            .iter()
            .any(|r| r.name.contains("shop.") && r.file.ends_with(".go")),
        "{:?}",
        view.top
    );
    let dflt = pprof::view(&go, &env, &dir, &meta.id, None).await.unwrap();
    assert_eq!(
        dflt.sample_index, "alloc_space",
        "go test's memprofile defaults to alloc_space"
    );

    // go test can't write a goroutine profile: refused, nothing recorded.
    let bad = GoProfileSource::Test {
        package: ".".into(),
        run: Some("NoSuchTest".into()),
        bench: None,
        benchtime: None,
    };
    let err = pprof::capture(
        &go,
        &env,
        &dir,
        GoProfileKind::Goroutine,
        bad,
        Some(&plans[0].dir),
        Some("."),
        2,
    )
    .await;
    assert!(err.is_err());
    assert_eq!(pprof::list_profiles(&dir).len(), 1);

    pprof::delete_profile(&dir, &meta.id).unwrap();
    assert!(pprof::list_profiles(&dir).is_empty());
    assert!(pprof::delete_profile(&dir, "../x").is_err());
    assert!(pprof::view(&go, &env, &dir, &meta.id, None).await.is_err());
}

#[tokio::test]
async fn prune_keeps_the_newest_profiles() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path();
    for i in 0..(pprof::MAX_PROFILES + 3) {
        let meta = pprof::GoProfileMeta {
            id: format!("p{i}"),
            kind: GoProfileKind::Cpu,
            source: GoProfileSource::Url {
                url: "http://127.0.0.1:6060".into(),
                seconds: Some(5),
            },
            created_at: i as i64,
            bytes: 10,
            label: "127.0.0.1:6060".into(),
        };
        std::fs::write(
            dir.join(format!("p{i}.json")),
            serde_json::to_vec(&meta).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join(format!("p{i}.pb.gz")), b"x").unwrap();
    }
    pprof::prune(dir);
    let left = pprof::list_profiles(dir);
    assert_eq!(left.len(), pprof::MAX_PROFILES);
    assert_eq!(left[0].id, format!("p{}", pprof::MAX_PROFILES + 2));
    assert!(!dir.join("p0.pb.gz").exists());
}
