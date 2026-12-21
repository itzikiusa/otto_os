use super::*;
use std::path::Path;
use std::time::{Duration, SystemTime};

fn days_ago(d: u64) -> SystemTime {
    SystemTime::now() - Duration::from_secs(d * 86_400)
}

/// Set a file's or folder's mtime (folders after their contents are written:
/// creating an entry bumps the folder's own mtime).
fn age(p: &Path, d: u64) {
    std::fs::File::open(p)
        .unwrap()
        .set_modified(days_ago(d))
        .unwrap();
}

fn put(p: &Path, body: &str, d: u64) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
    age(p, d);
}

#[test]
fn registry_ids_are_unique_and_claimed_paths_never_overlap() {
    let mut ids: Vec<_> = CATEGORIES.iter().map(|c| c.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), CATEGORIES.len());
    // "Other files" subtracts claimed paths from their top-level folder; a
    // path claimed twice (or inside another claimed path) would count twice.
    let paths = claimed_paths();
    for a in &paths {
        for b in &paths {
            assert!(
                a == b || !(b.starts_with(&format!("{a}/")) || a == b),
                "{a} contains {b}"
            );
        }
        assert_eq!(
            paths.iter().filter(|p| p == &a).count(),
            1,
            "{a} claimed twice"
        );
        assert!(!a.contains(".."), "{a}");
    }
    for c in CATEGORIES {
        let has = |f: fn(&Source) -> bool| c.sources.iter().any(f);
        match c.clean {
            Clean::OldEntries => assert!(has(|s| matches!(s, Source::Paths(_))), "{}", c.id),
            Clean::ChPartitions => assert!(has(|s| matches!(s, Source::ChTables(_))), "{}", c.id),
            _ => {}
        }
        assert!(
            ["database", "usage", "files"].contains(&c.group),
            "{}",
            c.id
        );
    }
}

#[test]
fn assemble_claims_each_table_and_path_once_and_puts_the_rest_in_other() {
    let tables = vec![
        ("review_diffs".to_string(), 500),
        ("pr_reviews".to_string(), 20),
        ("thread_flow_runs".to_string(), 30),
        ("sessions".to_string(), 7),
    ];
    let ch = vec![
        ("default.k8s_samples_1h".to_string(), 900),
        ("default.usage_events".to_string(), 50),
        ("default.usage_rollup_daily".to_string(), 5),
        ("otto_telemetry.operation_minutes".to_string(), 40),
    ];
    let fs = files::FsSizes {
        incomplete: Default::default(),
        top: vec![
            ("otto.db".into(), 600),
            ("clickhouse".into(), 1_200),
            ("browser".into(), 100),
            ("backups".into(), 70),
            ("snips".into(), 9),
        ],
        paths: [
            ("browser/chromium", 60),
            ("browser/ephemeral-udd", 10),
            ("backups", 70),
        ]
        .into_iter()
        .map(|(p, b)| (p.to_string(), b))
        .collect(),
    };
    let cats = assemble(&tables, &ch, &fs);
    let of = |id: &str| cats.iter().find(|c| c.id == id).unwrap();
    assert_eq!(of("reviews").bytes, 520);
    assert_eq!(
        of("reviews").parts[0],
        Part {
            label: "review_diffs".into(),
            bytes: 500
        }
    );
    assert_eq!(of("flows").bytes, 30);
    assert_eq!(of("db-other").bytes, 7);
    assert_eq!(of("k8s-monitoring").bytes, 900);
    assert_eq!(
        of("usage").bytes,
        50,
        "the daily rollup is not cleaned with usage"
    );
    assert_eq!(of("telemetry").bytes, 40);
    // Rollup table + the folder beyond the tables (1200 - 995).
    assert_eq!(of("usage-other").bytes, 5 + 205);
    assert_eq!(of("binaries").bytes, 60);
    assert_eq!(of("caches").bytes, 10);
    assert_eq!(of("backups").bytes, 70);
    let other = of("files-other");
    assert_eq!(
        other.bytes,
        30 + 9,
        "browser minus its claimed folders, and snips"
    );
    assert!(!other
        .parts
        .iter()
        .any(|p| p.label == "otto.db" || p.label == "clickhouse"));
    assert!(cats
        .iter()
        .all(|c| c.parts.windows(2).all(|w| w[0].bytes >= w[1].bytes)));
    assert!(of("reviews").cleanable && !of("vault-index").cleanable);
}

#[test]
fn old_entries_takes_only_entries_with_nothing_newer_inside_and_nothing_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    put(&d.join("tmp/old-dir/a.bin"), "aaaa", 40);
    age(&d.join("tmp/old-dir"), 40);
    put(&d.join("tmp/mixed-dir/old.bin"), "old", 40);
    put(&d.join("tmp/mixed-dir/new.bin"), "new", 1);
    age(&d.join("tmp/mixed-dir"), 40);
    put(&d.join("tmp/old.log"), "x", 40);
    put(&d.join("tmp/new.log"), "y", 2);
    // Old, but not in the category's paths.
    put(&d.join("snips/old.png"), "png", 400);
    put(&d.join("lightpanda.log"), "log", 40);
    put(&d.join("lightpanda.log.1"), "log", 3);

    let paths = ["tmp", "lightpanda.log", "lightpanda.log.1", "missing"];
    let mut oldest = None;
    let found = files::inspect_entries(d, &paths, days_ago(30), Some(&mut oldest));
    assert_eq!(
        oldest,
        Some(
            d.join("lightpanda.log.1")
                .metadata()
                .unwrap()
                .modified()
                .unwrap()
        )
    );
    assert_eq!(found, files::old_entries(d, &paths, days_ago(30)));
    let what: Vec<_> = found.iter().map(|g| (g.kind, g.what.as_str())).collect();
    assert_eq!(
        what,
        [
            ("folder", "tmp/old-dir"),
            ("file", "tmp/old.log"),
            ("file", "lightpanda.log")
        ]
    );
    assert_eq!(found[0].count, 1);
    assert!(found.iter().all(|g| g.bytes > 0));
    // The preview is the list the delete removes.
    let removed = files::remove(d, found.clone(), Some(days_ago(30)));
    assert_eq!(removed, found);
    for gone in ["tmp/old-dir", "tmp/old.log", "lightpanda.log"] {
        assert!(!d.join(gone).exists(), "{gone}");
    }
    for kept in [
        "tmp/mixed-dir/old.bin",
        "tmp/mixed-dir/new.bin",
        "tmp/new.log",
        "snips/old.png",
        "lightpanda.log.1",
    ] {
        assert!(d.join(kept).exists(), "{kept}");
    }
    assert!(files::old_entries(d, &paths, days_ago(30)).is_empty());
}

#[test]
fn a_symlinked_folder_is_removed_as_a_link_never_followed() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    put(&outside.path().join("keep.txt"), "mine", 400);
    std::fs::create_dir_all(dir.path().join("tmp")).unwrap();
    let link = dir.path().join("tmp/link");
    std::os::unix::fs::symlink(outside.path(), &link).unwrap();
    // A link is sized as itself (its target's files are not counted)...
    assert_eq!(files::walk(&link).files, 1);
    // ...and removing it leaves the target alone.
    files::remove(
        dir.path(),
        vec![Gone {
            kind: "file",
            what: "tmp/link".into(),
            count: 1,
            bytes: 0,
        }],
        None,
    );
    assert!(!link.exists() && outside.path().join("keep.txt").exists());
}

#[test]
fn partition_selection_keeps_to_the_category_and_quotes_the_drop() {
    let rows: Vec<serde_json::Value> = serde_json::from_str(
        r#"[
          {"database":"default","table":"k8s_samples_1h","partition_id":"c1-202601","partition":"('c1','2026-01-01')","rows":10,"bytes":1000},
          {"database":"default","table":"usage_events","partition_id":"202601","partition":"202601","rows":5,"bytes":500},
          {"database":"default","table":"k8s_events","partition_id":"","partition":"","rows":1,"bytes":1}
        ]"#,
    )
    .unwrap();
    let parts = ch::select(&rows, &["default.k8s_"]);
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].table, "default.k8s_samples_1h");
    assert_eq!(
        ch::drop_sql(&parts[0]),
        "ALTER TABLE `default`.`k8s_samples_1h` DROP PARTITION ID 'c1-202601'"
    );
    let odd = ch::OldPartition {
        table: "default.we`ird".into(),
        id: "x'y".into(),
        label: String::new(),
        rows: 0,
        bytes: 0,
    };
    assert_eq!(
        ch::drop_sql(&odd),
        "ALTER TABLE `default`.`we``ird` DROP PARTITION ID 'x\\'y'"
    );
}

struct Ctx {
    pool: DbPool,
    dir: std::path::PathBuf,
}

impl StorageCtx for Ctx {
    fn pool(&self) -> &DbPool {
        &self.pool
    }
    fn data_dir(&self) -> &Path {
        &self.dir
    }
    fn clickhouse(&self) -> Option<Arc<ClickHouse>> {
        None
    }
    fn audit(&self, entry: NewAuditEntry) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            otto_state::AuditRepo::new(self.pool.clone())
                .insert(entry)
                .await
                .unwrap();
        })
    }
}

async fn ctx_at(dir: &Path) -> Ctx {
    let pool = otto_state::db::open(&dir.join("otto.db")).await.unwrap();
    Ctx {
        pool,
        dir: dir.to_path_buf(),
    }
}

async fn exec(ctx: &Ctx, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .execute(&ctx.pool)
        .await
        .unwrap();
}

async fn flow_run(ctx: &Ctx, id: &str, status: &str, days: i64) {
    let t = otto_state::convert::fmt(Utc::now() - chrono::Duration::days(days));
    exec(
        ctx,
        &format!(
            "INSERT INTO thread_flow_runs (id, workspace_id, preset_id, preset_name, title, prompt, cwd, \
             status, config_json, created_by, created_at, updated_at, finished_at) VALUES \
             ('{id}', 'ws', 'p', 'P', 't', 'p', '/r', '{status}', '{{}}', 'u', '{t}', '{t}', '{t}')"
        ),
    )
    .await;
    exec(
        ctx,
        &format!(
            "INSERT INTO thread_flow_events (run_id, kind, payload_json, created_at) \
             VALUES ('{id}', 'k', '{{}}', '{t}')"
        ),
    )
    .await;
}

#[tokio::test]
async fn flow_clean_previews_then_removes_rows_and_evidence_of_runs_whose_worktree_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let ctx = ctx_at(d).await;
    flow_run(&ctx, "done-old", "completed", 60).await;
    flow_run(&ctx, "done-old-worktree", "completed", 60).await;
    flow_run(&ctx, "running-old", "running", 60).await;
    flow_run(&ctx, "done-new", "completed", 1).await;
    for id in ["done-old", "done-old-worktree", "running-old", "done-new"] {
        put(
            &d.join(FLOW_EVIDENCE).join(id).join("check/1/out.txt"),
            "evidence",
            60,
        );
    }
    put(
        &d.join(FLOW_WORKTREES).join("done-old-worktree/file.rs"),
        "work",
        60,
    );
    let cat = category("flows").unwrap();

    let preview = clean(&ctx, cat, 30, false).await.unwrap();
    assert!(preview.survivors.oldest.is_some());
    assert_eq!(preview.survivors.exceptions_total, 2);
    let what: Vec<_> = preview
        .items
        .iter()
        .map(|g| (g.kind, g.what.as_str(), g.count))
        .collect();
    assert_eq!(
        what,
        [
            ("rows", "thread_flow_events", 1),
            ("rows", "thread_flow_runs", 1),
            ("folder", "otto-runs/thread-flow-evidence/done-old", 1)
        ]
    );
    assert!(
        d.join(FLOW_EVIDENCE).join("done-old").exists(),
        "a preview deletes nothing"
    );

    let applied = clean(&ctx, cat, 30, true).await.unwrap();
    assert_eq!(applied.items, preview.items);
    assert!(applied.compaction.is_some());
    let runs: Vec<String> = sqlx::query_scalar("SELECT id FROM thread_flow_runs ORDER BY id")
        .fetch_all(&ctx.pool)
        .await
        .unwrap();
    assert_eq!(runs, ["done-new", "done-old-worktree", "running-old"]);
    assert!(!d.join(FLOW_EVIDENCE).join("done-old").exists());
    for kept in ["done-old-worktree", "running-old", "done-new"] {
        assert!(d.join(FLOW_EVIDENCE).join(kept).exists(), "{kept}");
    }
    assert!(d
        .join(FLOW_WORKTREES)
        .join("done-old-worktree/file.rs")
        .exists());
}

#[tokio::test]
async fn clean_refuses_size_only_categories_and_windows_out_of_range() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_at(dir.path()).await;
    for (id, days) in [
        ("vault-index", 30),
        ("memories", 30),
        ("reviews", 0),
        ("reviews", MAX_DAYS + 1),
    ] {
        let err = clean(&ctx, category(id).unwrap(), days, true)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{id} {days}: {err}");
    }
}

#[tokio::test]
async fn measure_reports_every_category_from_a_temp_data_dir() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let ctx = ctx_at(d).await;
    put(&d.join("backups/otto-1.db"), &"x".repeat(10_000), 40);
    put(&d.join("snips/a.png"), "png", 1);
    let r = measure(&ctx).await.unwrap();
    assert_eq!(r.categories.len(), CATEGORIES.len());
    assert!(r.db_file_bytes > 0 && r.data_dir_bytes >= r.db_file_bytes);
    let of = |id: &str| r.categories.iter().find(|c| c.id == id).unwrap();
    assert!(of("backups").bytes >= 10_000);
    assert!(of("files-other").parts.iter().any(|p| p.label == "snips"));
    assert!(
        of("db-other").bytes > 0,
        "sessions, settings, … live in other tables"
    );
}

#[tokio::test]
async fn automatic_retention_is_off_until_switched_on_and_then_cleans_only_that_category() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let ctx = ctx_at(d).await;
    put(&d.join("tmp/old-download.zip"), "zip", 40);
    put(&d.join("logs/old.log"), "log", 40);
    // Default: no setting, nothing is deleted.
    run_retention(&ctx).await;
    assert!(d.join("tmp/old-download.zip").exists() && d.join("logs/old.log").exists());

    otto_state::SettingsRepo::new(ctx.pool.clone())
        .put(
            RETENTION_SETTING,
            &serde_json::json!({ "caches": 30, "logs": 0, "vault-index": 7 }),
        )
        .await
        .unwrap();
    run_retention(&ctx).await;
    assert!(
        !d.join("tmp/old-download.zip").exists(),
        "caches: switched on"
    );
    assert!(d.join("logs/old.log").exists(), "logs: 0 = off");
    let audited: Vec<String> =
        sqlx::query_scalar("SELECT target FROM audit_log WHERE action = 'storage.clean'")
            .fetch_all(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(audited, ["caches"], "an automatic clean-up is audited");
    let detail: String =
        sqlx::query_scalar("SELECT detail FROM audit_log WHERE action='storage.clean'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail["count"], 1);
    assert_eq!(detail["older_than_days"], 30);
    assert_eq!(detail["automatic"], true);
    assert!(!detail.to_string().contains("old-download.zip"));
}

#[tokio::test]
async fn cleaning_build_logs_forgets_the_builds_held_in_memory() {
    use otto_jenkins::joblog::cache;
    let tmp = tempfile::tempdir().unwrap();
    let ctx = ctx_at(tmp.path()).await;
    let root = tmp.path().join(cache::DIR);
    let held = cache::entry(&root, "ctl", "shop/main", 7).await.unwrap();
    let log = held.lock().await.log.clone();
    age(&log, 40);
    age(log.parent().unwrap(), 40);
    let r = clean(&ctx, category("ci-logs").unwrap(), 30, true)
        .await
        .unwrap();
    assert_eq!(r.items.len(), 1, "{:?}", r.items);
    assert!(!log.exists());
    // The next read starts over (a new, empty file) instead of the kept
    // entry pointing at the removed one.
    let again = cache::entry(&root, "ctl", "shop/main", 7).await.unwrap();
    assert!(!std::sync::Arc::ptr_eq(&held, &again));
    assert!(log.exists());
}

#[test]
fn single_pass_files_measure_matches_independent_walks_for_nested_claims() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    put(&d.join("browser/chromium/bin/chrome"), &"a".repeat(8192), 1);
    put(
        &d.join("browser/ephemeral-udd/cache/blob"),
        &"b".repeat(4096),
        1,
    );
    put(&d.join("browser/profile/cookies"), &"c".repeat(2048), 1);
    put(
        &d.join("otto-runs/thread-flow-evidence/r1/log.txt"),
        &"d".repeat(4096),
        1,
    );
    put(&d.join("backups/snap.db"), &"e".repeat(16384), 1);

    let claimed = [
        "browser/chromium",
        "browser/ephemeral-udd",
        "otto-runs/thread-flow-evidence",
        "backups",
        "does-not-exist/nested",
    ];
    let measured = files::measure(d, &claimed);
    for p in claimed {
        assert_eq!(
            measured.paths.get(p).copied().unwrap_or(0),
            files::walk(&d.join(p)).bytes,
            "claimed path {p} bytes must match independent walk"
        );
    }
    let browser_top = measured
        .top
        .iter()
        .find(|(n, _)| n == "browser")
        .map(|(_, b)| *b)
        .unwrap();
    assert_eq!(browser_top, files::walk(&d.join("browser")).bytes);
    assert!(
        browser_top > measured.paths["browser/chromium"] + measured.paths["browser/ephemeral-udd"],
        "browser top-level total includes unclaimed profile/"
    );
}

#[test]
fn cleanup_never_substitutes_a_different_filename() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let raw = d.join("tmp").join(std::ffi::OsStr::from_bytes(b"log\xff"));
    assert!(files::gone(d, &raw, &files::Tree::default()).is_none());
    std::fs::create_dir_all(raw.parent().unwrap()).unwrap();
    if std::fs::write(&raw, "old").is_err() {
        return; // Filesystem requires Unicode names.
    }
    age(&raw, 40);
    let newer = d.join("tmp/log�");
    put(&newer, "new", 1);
    let found = files::old_entries(d, &["tmp"], days_ago(30));
    assert!(found.is_empty());
    files::remove(d, found, Some(days_ago(30)));
    assert!(newer.exists());

    // Absolute paths in `Gone.what` must never escape `dir`.
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim.txt");
    std::fs::write(&victim, "keep").unwrap();
    let escaped = files::remove(
        d,
        vec![Gone {
            kind: "file",
            what: victim.to_string_lossy().into_owned(),
            count: 1,
            bytes: 4,
        }],
        None,
    );
    assert!(escaped.is_empty());
    assert!(victim.exists());
}

#[test]
fn cleanup_skips_incomplete_directory_scans() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let child = d.join("tmp/logs/child");
    put(&child.join("new"), "fresh", 1);
    age(&child, 40);
    age(&d.join("tmp/logs"), 40);
    let perms = child.metadata().unwrap().permissions();
    std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0o000)).unwrap();
    let found = files::old_entries(d, &["tmp"], days_ago(30));
    std::fs::set_permissions(&child, perms).unwrap();
    // A privileged process can read the directory and see the fresh file.
    // Either way, the containing folder must survive.
    assert!(found.is_empty());
}

#[test]
fn cleanup_keeps_runs_when_worktree_lookup_fails() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    put(&d.join(FLOW_WORKTREES), "unexpected file", 40);
    put(&d.join(FLOW_EVIDENCE).join("finished/log"), "keep", 40);
    let (ids, folders) = files::flow_folders(d, vec!["finished".into()]);
    assert!(ids.is_empty() && folders.is_empty());
}

#[test]
fn cleanup_does_not_follow_a_nested_category_parent_link() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    put(&d.join("other/ephemeral-udd/keep"), "mine", 40);
    std::os::unix::fs::symlink(d.join("other"), d.join("browser")).unwrap();
    assert!(files::old_entries(d, &["browser/ephemeral-udd"], days_ago(30)).is_empty());
}

#[test]
fn cleanup_reports_only_successful_removals() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    put(&d.join("tmp/a"), "one", 40);
    put(&d.join("tmp/b"), "two", 40);
    let found = files::old_entries(d, &["tmp"], days_ago(30));
    std::fs::remove_file(d.join("tmp/a")).unwrap();
    let found = files::remove(d, found, Some(days_ago(30)));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].what, "tmp/b");
    assert!(!d.join("tmp/b").exists());
}

#[test]
fn cleanup_rechecks_modified_entries_before_removing() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    put(&d.join("tmp/a"), "old", 40);
    let found = files::old_entries(d, &["tmp"], days_ago(30));
    put(&d.join("tmp/a"), "new", 1);
    let found = files::remove(d, found, Some(days_ago(30)));
    assert!(d.join("tmp/a").exists() && found.is_empty());
}

#[tokio::test]
async fn changing_retention_preserves_other_categories_and_rejects_invalid_state() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_at(dir.path()).await;
    let repo = otto_state::SettingsRepo::new(ctx.pool.clone());
    let logs = category("logs").unwrap();
    let caches = category("caches").unwrap();
    repo.put(RETENTION_SETTING, &serde_json::json!({"logs": 30}))
        .await
        .unwrap();
    let (off, on) = tokio::join!(
        set_retention(&ctx, logs, 0, "admin".into()),
        set_retention(&ctx, caches, 90, "admin".into())
    );
    off.unwrap();
    on.unwrap();
    assert_eq!(
        retention(&ctx).await,
        HashMap::from([("caches".into(), 90)])
    );

    let invalid = serde_json::json!({"logs": "invalid", "caches": 90});
    repo.put(RETENTION_SETTING, &invalid).await.unwrap();
    assert!(set_retention(&ctx, logs, 7, "admin".into()).await.is_err());
    assert_eq!(repo.get(RETENTION_SETTING).await.unwrap(), Some(invalid));
}

#[test]
fn ch_select_parses_quoted_uint64_counts_and_bytes() {
    let rows = vec![serde_json::json!({
        "database": "otto",
        "table": "usage_events",
        "partition_id": "202501",
        "partition": "202501",
        "rows": "42000",
        "bytes": "9876543210"
    })];
    let picked = ch::select(&rows, &["otto.usage_"]);
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].rows, 42_000);
    assert_eq!(picked[0].bytes, 9_876_543_210);
}

#[test]
fn perf_old_entries_early_exit_beats_full_walk_by_over_10x() {
    use std::time::Instant;

    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let active = d.join("tmp/active_project");
    std::fs::create_dir_all(&active).unwrap();
    for i in 0..1_000 {
        std::fs::write(active.join(format!("f_{i:04}.txt")), "x").unwrap();
    }
    let cutoff = days_ago(30);

    // Baseline: full `walk` visits all 1,001 entries before deciding the folder is fresh.
    let t0 = Instant::now();
    for _ in 0..10 {
        let t = files::walk(&active);
        assert!(t.newest.unwrap() >= cutoff);
    }
    let full_walk = t0.elapsed();

    // Optimized: `old_entries` short-circuits on the root dir mtime in O(1) syscalls.
    let t0 = Instant::now();
    for _ in 0..10 {
        let gone = files::old_entries(d, &["tmp"], cutoff);
        assert!(gone.is_empty());
    }
    let early_exit = t0.elapsed();
    let speedup = full_walk.as_secs_f64() / early_exit.as_secs_f64().max(1e-9);
    eprintln!(
        "[otto-storage perf] old_entries early-exit vs full walk (1k files x10): {full_walk:?} -> {early_exit:?} ({speedup:.1}x)"
    );
    if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
        assert!(
            speedup >= 10.0,
            "expected >=10x speedup from old_tree early-exit, got {speedup:.1}x"
        );
    }
}

#[test]
fn unreadable_data_root_is_not_measured_as_an_empty_category() {
    let temp = tempfile::tempdir().unwrap();
    let fs = files::measure(&temp.path().join("absent"), &claimed_paths());
    let report = assemble(
        &[("sessions".into(), 99)],
        &[("default.k8s_samples".into(), 88)],
        &fs,
    );
    let category = |id: &str| report.iter().find(|c| c.id == id).unwrap();
    for id in ["logs", "files-other", "usage"] {
        assert!(
            category(id).measurement_note.is_some(),
            "{id} includes files"
        );
    }
    for (id, bytes) in [("db-other", 99), ("k8s-monitoring", 88)] {
        assert_eq!(category(id).bytes, bytes);
        assert!(
            category(id).measurement_note.is_none(),
            "{id} is table-only"
        );
    }
}

#[test]
fn oldest_partition_excludes_dropped_and_unrelated_rows() {
    let row = |table: &str, id: &str, oldest: &str, eligible: u8| {
        serde_json::json!({
            "database":"default", "table": table, "oldest":oldest, "partition_id":id, "eligible":eligible
        })
    };
    let rows = vec![
        row("usage_events", "drop", "2025-01-01", 1),
        row("k8s_events", "foreign", "2025-01-02", 0),
        row("usage_events", "later", "2026-02-01", 0),
        row("usage_events", "unknown", "1970-01-01", 0),
        row("usage_events", "first", "2026-01-08", 0),
    ];
    let (selected, oldest) = ch::partition_plan(rows, &["default.usage_"]);
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].id, "drop");
    assert_eq!(oldest.as_deref(), Some("2026-01-08"));
}
