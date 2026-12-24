//! End-to-end test of the embedded ClickHouse usage engine against a *real*
//! local `clickhouse` binary.
//!
//! Exercises the full path the daemon uses: locate the binary → create the
//! schema → record usage events (buffered + synchronous) → sample & store
//! system metrics → run every dashboard aggregate → verify retention TTL
//! changes apply → verify data survives an engine restart (on-disk
//! persistence).
//!
//! Skips (does not fail) when no `clickhouse` binary is present, so it's safe
//! in CI that lacks one.

// Test harness: blocking std calls (ps, kill, read_dir) are fine here.
#![allow(clippy::disallowed_methods)]

use std::time::Duration;

use otto_usage::{
    AttributionDimension, ClickHouse, ForecastReq, MetricsSampler, ReportOptions, UsageConfig,
    UsageEngine, UsageEvent, UsageScope,
};

fn event(
    provider: &str,
    session: &str,
    model: &str,
    kind: &str,
    inp: u64,
    out: u64,
    cost: f64,
) -> UsageEvent {
    UsageEvent {
        workspace_id: "ws1".into(),
        session_id: session.into(),
        provider: provider.into(),
        model: model.into(),
        kind: kind.into(),
        input_tokens: inp,
        output_tokens: out,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_usd: cost,
        duration_ms: 1200,
        ..Default::default()
    }
}

/// Build a usage event with work-graph dims populated (B1).
fn event_with_dims(
    provider: &str,
    session: &str,
    cost: f64,
    origin: &str,
    repo_id: &str,
    branch: &str,
) -> UsageEvent {
    UsageEvent {
        workspace_id: "ws1".into(),
        session_id: session.into(),
        provider: provider.into(),
        model: "claude-opus-4".into(),
        kind: "completion".into(),
        input_tokens: 100,
        output_tokens: 200,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_usd: cost,
        duration_ms: 500,
        origin: origin.to_string(),
        repo_id: repo_id.to_string(),
        branch: branch.to_string(),
        ..Default::default()
    }
}

/// Tests that boot a *real* ClickHouse server are serialized: several servers
/// starting at once (install checks, dir adoption, port hunting) slow each
/// other past the `wait_ready` windows and flake.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn serial() -> tokio::sync::MutexGuard<'static, ()> {
    SERIAL.lock().await
}

#[tokio::test]
async fn usage_engine_end_to_end() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no `clickhouse` binary found on this machine");
        return;
    }
    let _serial = serial().await;

    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().to_path_buf();

    let config = UsageConfig {
        retain_session_titles: true,
        enabled: true,
        retention_days: 180,
        metrics_interval_secs: 60,
        clickhouse_path: None,
    };

    let engine = UsageEngine::start(config, data_dir.clone()).await;
    engine.wait_ready(Duration::from_secs(30)).await;
    assert!(
        engine.available(),
        "engine should be available with a real clickhouse"
    );

    // ── Record usage (synchronous insert for determinism) ──────────────────
    engine
        .insert_events(&[
            event("claude", "s1", "claude-opus-4", "prompt", 1000, 500, 0.0),
            event("claude", "s1", "claude-opus-4", "completion", 0, 800, 0.06),
            event("claude", "s2", "claude-sonnet-4", "prompt", 400, 200, 0.0),
            event("codex", "s3", "gpt-5-codex", "prompt", 1200, 900, 0.02),
            event("codex", "s3", "gpt-5-codex", "tool", 0, 0, 0.0),
        ])
        .await
        .expect("insert events");

    // ── Also exercise the buffered fire-and-forget path ─────────────────────
    engine.record(event(
        "claude",
        "s2",
        "claude-sonnet-4",
        "completion",
        0,
        300,
        0.01,
    ));
    // The background writer flushes FLUSH_INTERVAL after the first buffered
    // event, or as soon as a read pokes it (each `summary` below does): wait
    // for the row to land (condition, not a fixed sleep).
    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    while engine
        .summary(30, false)
        .await
        .expect("summary")
        .total_events
        < 6
    {
        assert!(
            std::time::Instant::now() < deadline,
            "buffered event never flushed"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // ── Provider rollup ─────────────────────────────────────────────────────
    let providers = engine
        .provider_usage(30, false)
        .await
        .expect("provider usage");
    assert_eq!(providers.len(), 2, "two providers recorded");
    let claude = providers
        .iter()
        .find(|p| p.provider == "claude")
        .expect("claude row");
    // 3 claude events: (1000+500) + (800) + (400+200) + buffered (300) = 4 events total now.
    assert_eq!(claude.events, 4, "claude events (incl. buffered)");
    assert_eq!(
        claude.input_tokens, 1400,
        "claude input tokens (1000+0+400+0)"
    );
    assert_eq!(
        claude.output_tokens, 1800,
        "claude output tokens (500+800+200+300)"
    );
    assert_eq!(claude.total_tokens, 3200, "claude total tokens");
    assert!(
        (claude.cost_usd - 0.07).abs() < 1e-9,
        "claude cost = 0.06 + 0.01"
    );

    let codex = providers
        .iter()
        .find(|p| p.provider == "codex")
        .expect("codex row");
    assert_eq!(codex.events, 2);
    assert_eq!(codex.total_tokens, 2100);

    // ── Summary totals ────────────────────────────────────────────────────────
    let summary = engine.summary(30, false).await.expect("summary");
    assert_eq!(summary.total_events, 6);
    assert_eq!(summary.total_tokens, 5300);
    assert!((summary.total_cost_usd - 0.09).abs() < 1e-9);
    assert_eq!(summary.providers.len(), 2);

    // ── Daily rollup (everything lands on today) ──────────────────────────────
    let daily = engine.daily_usage(30, false).await.expect("daily");
    assert_eq!(daily.len(), 1, "all events are from today");
    assert_eq!(daily[0].total_tokens, 5300);

    // ── Session leaderboard ───────────────────────────────────────────────────
    let sessions = engine.session_usage(30, 50, false).await.expect("sessions");
    assert_eq!(sessions.len(), 3, "three distinct sessions");
    let top = &sessions[0];
    assert_eq!(top.session_id, "s1", "s1 has the most tokens (2300)");
    assert_eq!(top.total_tokens, 2300);

    // ── System metrics ────────────────────────────────────────────────────────
    let metric = tokio::task::spawn_blocking(|| MetricsSampler::new().sample(7))
        .await
        .expect("sample");
    assert!(metric.mem_total_mb > 0.0, "should read total memory");
    assert_eq!(metric.active_sessions, 7);
    engine.store_metric(&metric).await.expect("store metric");

    // Buffered (R1a): served from memory before the 5-minute batch insert…
    let points = engine.metrics(60).await.expect("metrics query");
    assert_eq!(points.len(), 1, "one metric point stored");
    assert_eq!(points[0].active_sessions, 7);
    assert!(points[0].mem_total_mb > 0.0);
    // …and exactly once after it (no duplicate of the flushed tail).
    assert_eq!(engine.flush_metrics().await.expect("flush metrics"), 1);
    let points = engine.metrics(60).await.expect("metrics after flush");
    assert_eq!(points.len(), 1, "flushed sample not double-counted");
    assert_eq!(points[0].active_sessions, 7);

    // ── Status ────────────────────────────────────────────────────────────────
    let status = engine.status().await;
    assert!(status.available);
    assert_eq!(status.usage_rows, 6);
    assert_eq!(status.metric_rows, 1);
    assert!(status.version.is_some());
    assert!(status.disk_bytes > 0);
    assert_eq!(status.retention_days, 180);

    // ── Retention change applies live ─────────────────────────────────────────
    engine.set_retention(90).await.expect("set retention");
    assert_eq!(engine.status().await.retention_days, 90);

    // ── Persistence: a fresh engine over the same dir sees prior data ──────────
    drop(engine);
    let engine2 = UsageEngine::start(
        UsageConfig {
            retain_session_titles: true,
            enabled: true,
            retention_days: 90,
            metrics_interval_secs: 60,
            clickhouse_path: None,
        },
        data_dir.clone(),
    )
    .await;
    engine2.wait_ready(Duration::from_secs(30)).await;
    assert!(engine2.available());
    let reopened = engine2
        .summary(30, false)
        .await
        .expect("summary after reopen");
    assert_eq!(reopened.total_events, 6, "data persisted across restart");
    assert_eq!(reopened.total_tokens, 5300);
    engine2.shutdown().await; // stop the server (no orphan when the test exits)
}

#[tokio::test]
async fn disabled_engine_is_a_noop() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let engine = UsageEngine::start(
        UsageConfig {
            enabled: false,
            ..Default::default()
        },
        tmp.path().to_path_buf(),
    )
    .await;
    assert!(!engine.available());
    // Recording / querying a disabled engine must not error.
    engine.record(event("claude", "s1", "m", "prompt", 1, 1, 0.0));
    engine
        .insert_events(&[event("claude", "s1", "m", "prompt", 1, 1, 0.0)])
        .await
        .unwrap();
    assert_eq!(engine.summary(7, false).await.unwrap().total_events, 0);
    assert!(!engine.status().await.available);
}

// ---------------------------------------------------------------------------
// Work-ref attribution tests (B1)
// ---------------------------------------------------------------------------

/// Verify that a `UsageEvent` with work-graph dims round-trips through JSON
/// serialization and that absent dims are omitted (matching the column DEFAULT).
#[test]
fn usage_event_workref_round_trip() {
    let ev = UsageEvent {
        workspace_id: "ws1".into(),
        session_id: "s1".into(),
        provider: "claude".into(),
        model: "claude-opus-4".into(),
        kind: "completion".into(),
        input_tokens: 100,
        output_tokens: 200,
        cost_usd: 0.05,
        origin: "review".into(),
        repo_id: "repo-abc".into(),
        branch: "feature/b1".into(),
        // All other dims left as empty string (default) → omitted in JSON.
        ..Default::default()
    };

    let json = serde_json::to_string(&ev).expect("serialize");
    // Set dims must be present.
    assert!(json.contains("\"origin\":\"review\""), "origin present");
    assert!(json.contains("\"repo_id\":\"repo-abc\""), "repo_id present");
    assert!(json.contains("\"branch\":\"feature/b1\""), "branch present");
    // Unset dims must be absent (skip_serializing_if = is_empty).
    assert!(!json.contains("\"pr_number\""), "pr_number absent");
    assert!(!json.contains("\"story_id\""), "story_id absent");
    assert!(!json.contains("\"swarm_task_id\""), "swarm_task_id absent");

    // Round-trip.
    let back: UsageEvent = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back.origin, "review");
    assert_eq!(back.repo_id, "repo-abc");
    assert_eq!(back.branch, "feature/b1");
    assert_eq!(back.pr_number, ""); // defaulted to empty on missing key
    assert_eq!(back.story_id, "");
}

/// End-to-end attribution query: insert events with origin dims, then group by
/// origin and verify the aggregates.
#[tokio::test]
async fn attribution_groups_by_dimension() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no `clickhouse` binary found on this machine");
        return;
    }
    let _serial = serial().await;

    let tmp = tempfile::tempdir().expect("tempdir");
    let engine = UsageEngine::start(
        UsageConfig {
            enabled: true,
            ..Default::default()
        },
        tmp.path().to_path_buf(),
    )
    .await;
    engine.wait_ready(Duration::from_secs(30)).await;
    assert!(engine.available());

    // Insert 3 events across 2 origins.
    engine
        .insert_events(&[
            event_with_dims("claude", "s1", 0.05, "review", "repo-1", "main"),
            event_with_dims("claude", "s2", 0.03, "review", "repo-1", "feature"),
            event_with_dims("claude", "s3", 0.08, "product", "repo-2", "main"),
        ])
        .await
        .expect("insert with dims");

    // Group by origin.
    let rows = engine
        .attribution(&AttributionDimension::Origin, 30)
        .await
        .expect("attribution by origin");

    assert_eq!(rows.len(), 2, "two distinct origins");
    let review = rows.iter().find(|r| r.key == "review").expect("review row");
    assert_eq!(review.sessions, 2, "review: 2 distinct sessions");
    assert!(
        (review.cost_usd - 0.08).abs() < 1e-6,
        "review cost = 0.05 + 0.03 = {:.6}",
        review.cost_usd
    );

    let product = rows
        .iter()
        .find(|r| r.key == "product")
        .expect("product row");
    assert_eq!(product.sessions, 1, "product: 1 session");
    assert!((product.cost_usd - 0.08).abs() < 1e-6);

    // Group by repo_id.
    let by_repo = engine
        .attribution(&AttributionDimension::Repo, 30)
        .await
        .expect("attribution by repo");
    assert_eq!(by_repo.len(), 2, "two distinct repos");
    let repo1 = by_repo.iter().find(|r| r.key == "repo-1").expect("repo-1");
    assert_eq!(repo1.sessions, 2);

    // Empty dim (no events without origin) should not appear.
    assert!(
        by_repo.iter().all(|r| !r.key.is_empty()),
        "empty keys must be filtered"
    );
    engine.shutdown().await; // stop the server (no orphan when the test exits)
}

/// Forecast returns a no-data response when the engine has no history for the
/// requested feature/provider (and must not panic or error).
#[tokio::test]
async fn forecast_no_history_returns_zero() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no `clickhouse` binary found on this machine");
        return;
    }
    let _serial = serial().await;

    let tmp = tempfile::tempdir().expect("tempdir");
    let engine = UsageEngine::start(
        UsageConfig {
            enabled: true,
            ..Default::default()
        },
        tmp.path().to_path_buf(),
    )
    .await;
    engine.wait_ready(Duration::from_secs(30)).await;
    assert!(engine.available());

    let resp = engine
        .forecast(&ForecastReq {
            feature: "review".to_string(),
            provider: "claude".to_string(),
            est_tokens: None,
        })
        .await;

    assert_eq!(resp.projected_cost_usd, 0.0);
    assert!(
        resp.basis.contains("no recent"),
        "basis explains no history: {}",
        resp.basis
    );
    engine.shutdown().await; // stop the server (no orphan when the test exits)
}

/// Forecast with an explicit token estimate prices it directly (no ClickHouse needed).
#[tokio::test]
async fn forecast_with_est_tokens_prices_directly() {
    let tmp = tempfile::tempdir().expect("tempdir");
    // Engine can be disabled — forecast with est_tokens doesn't need ClickHouse.
    let engine = UsageEngine::start(
        UsageConfig {
            enabled: false,
            ..Default::default()
        },
        tmp.path().to_path_buf(),
    )
    .await;

    let resp = engine
        .forecast(&ForecastReq {
            feature: "agent".to_string(),
            provider: "claude".to_string(),
            est_tokens: Some(2_000),
        })
        .await;

    // Must price 1000 in + 1000 out at claude rates (whatever that comes to;
    // we just check it's non-zero and the basis explains it).
    assert!(
        resp.projected_cost_usd > 0.0,
        "should produce a non-zero estimate"
    );
    assert!(
        resp.basis.contains("2000"),
        "basis must mention token count: {}",
        resp.basis
    );
}

/// Explicit `ts` on an event must date it at that time (not "now"), and the
/// dedup-rebuild purge must remove exactly the tailer-shaped rows (claude +
/// completion + no work dims) on/after the given date — nothing else.
#[tokio::test]
async fn explicit_ts_inserts_and_tailer_purge() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no `clickhouse` binary found on this machine");
        return;
    }
    let _serial = serial().await;

    let tmp = tempfile::tempdir().expect("tempdir");
    let engine = UsageEngine::start(
        UsageConfig {
            retain_session_titles: true,
            enabled: true,
            retention_days: 180,
            metrics_interval_secs: 60,
            clickhouse_path: None,
        },
        tmp.path().to_path_buf(),
    )
    .await;
    engine.wait_ready(Duration::from_secs(30)).await;
    assert!(engine.available());

    let day = |back: i64| (chrono::Utc::now() - chrono::Duration::days(back)).date_naive();
    let ts = |back: i64| Some(format!("{}T10:00:00.000Z", day(back)));

    // Tailer-shaped (claude + completion + dim-less): purged.
    let mut tailer_old = event("claude", "s1", "claude-opus-4", "completion", 100, 10, 0.01);
    tailer_old.ts = ts(5);
    let tailer_now = event("claude", "s1", "claude-opus-4", "completion", 200, 20, 0.02);
    // Same shape but dim-carrying (e.g. `/ingest/usage` stamps origin): kept.
    let mut ingest = event("claude", "s2", "claude-opus-4", "completion", 400, 40, 0.04);
    ingest.ts = ts(5);
    ingest.origin = "ingest".to_string();
    // Other provider / other kind: kept.
    let mut codex = event("codex", "s3", "gpt-5-codex", "completion", 800, 80, 0.08);
    codex.ts = ts(5);
    let prompt = event("claude", "s1", "claude-opus-4", "prompt", 1600, 160, 0.16);

    engine
        .insert_events(&[tailer_old, tailer_now, ingest, codex, prompt])
        .await
        .expect("insert events");

    // The explicit-ts rows must land on their historical date.
    let daily = engine.daily_usage(30, false).await.expect("daily");
    let hist = daily
        .iter()
        .find(|d| d.day == day(5).to_string())
        .expect("a bucket on the backdated day");
    assert_eq!(
        hist.total_tokens,
        110 + 440 + 880,
        "backdated rows on that day"
    );

    // Purge from 10 days back: both tailer-shaped rows go, everything else stays.
    engine
        .purge_claude_tailer_rows(&day(10).to_string())
        .await
        .expect("purge");
    let summary = engine.summary(30, false).await.expect("summary");
    assert_eq!(summary.total_events, 3, "ingest + codex + prompt survive");
    assert_eq!(summary.total_tokens, 440 + 880 + 1760);

    // A malformed date must error out, not reach SQL.
    assert!(engine.purge_claude_tailer_rows("junk';--").await.is_err());

    engine.shutdown().await;
}

/// Seed `n` usage rows spread over the last 20 days / 500 sessions / 4 models
/// in one server-side INSERT…SELECT (fast, no client payload), then warm the
/// daily rollup so steady-state read budgets measure queries, not raw seeding.
async fn seed_rows(engine: &UsageEngine, n: u64) {
    engine
        .exec_sql(&format!(
            "INSERT INTO usage_events (ts, workspace_id, session_id, provider, model, kind, \
             input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd, duration_ms) \
             SELECT now64(3) - toIntervalDay(number % 20), 'ws1', concat('s', toString(number % 500)), \
             if(number % 3 = 0, 'codex', 'claude'), concat('m', toString(number % 4)), 'completion', \
             number % 100, number % 50, number % 7, 0, (number % 7) / 1000.0, 0 FROM numbers({n})"
        ))
        .await
        .expect("seed rows");
    engine.refresh_rollup().await.expect("seed rollup");
}

fn test_config() -> UsageConfig {
    UsageConfig {
        retain_session_titles: true,
        enabled: true,
        retention_days: 180,
        metrics_interval_secs: 60,
        clickhouse_path: None,
    }
}

/// Perf guard (R3/R4/R6): a dashboard summary is at most TWO ClickHouse
/// statements (the grouped scan + the memoised per-session totals) and a
/// report at most two, each reading no more than the table once; the
/// by-kind rollup and budgets that follow a summary reuse its totals (zero
/// statements). The report's re-aggregated tables match the old per-table
/// queries.
#[tokio::test]
async fn summary_and_report_query_budget() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no `clickhouse` binary found on this machine");
        return;
    }
    let _serial = serial().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    // A fresh data dir runs the one-time compaction (count, ALTER TTL,
    // OPTIMIZE FINAL ×2, count) in the background once the server is up; on a
    // slow runner those statements land inside the measured windows below and
    // the counts go flaky. Its marker says "already compacted", so the
    // handle's counters see only the reads under test.
    let ch_dir = tmp.path().join("clickhouse");
    std::fs::create_dir_all(&ch_dir).expect("clickhouse dir");
    std::fs::write(ch_dir.join(".usage_compacted_v2"), "ok").expect("compaction marker");
    let engine = UsageEngine::start(test_config(), tmp.path().to_path_buf()).await;
    assert!(engine.wait_ready(Duration::from_secs(30)).await);
    const N: u64 = 50_000;
    seed_rows(&engine, N).await;
    let ch = engine.clickhouse().expect("clickhouse handle");
    let rows_cap = N + N / 10; // ≤ 1.1 × the table per statement

    let (q0, r0) = ch.query_stats();
    let summary = engine.summary(30, false).await.expect("summary");
    let (q1, r1) = ch.query_stats();
    assert_eq!(summary.total_events, N);
    assert_eq!(summary.sessions.len(), 50, "top-50 from the folded totals");
    assert!(
        q1 - q0 <= 2,
        "summary ran {} statements (budget 2)",
        q1 - q0
    );
    assert!(r1 > r0, "X-ClickHouse-Summary read_rows must be reported");
    assert!(
        r1 - r0 <= 2 * rows_cap,
        "summary read {} rows for a {N}-row table",
        r1 - r0
    );
    // By-kind + budgets right after: the single-flight memo serves both.
    let (fa, fb) = tokio::join!(
        engine.feature_usage(30, false, |_| "agent".to_string()),
        engine.session_totals(30, false)
    );
    assert_eq!(fa.expect("by kind")[0].events, N);
    assert_eq!(fb.expect("totals").len(), 500);
    assert_eq!(ch.query_stats().0, q1, "memoised totals: no new statements");

    // The page's slim report: two statements, capped sessions, no day×model.
    let (q2, r2) = ch.query_stats();
    let slim = engine
        .report_with(
            30,
            false,
            UsageScope::All,
            ReportOptions {
                sessions_limit: 100,
                daily_models: false,
                ..Default::default()
            },
        )
        .await
        .expect("slim report");
    let (q3, r3) = ch.query_stats();
    assert!(q3 - q2 <= 2, "report ran {} statements (budget 2)", q3 - q2);
    assert!(r3 - r2 <= 2 * rows_cap, "report read {} rows", r3 - r2);
    assert_eq!(slim.sessions.len(), 100);
    assert!(slim.daily_models.is_empty());

    // Full (export) report == the old per-table queries.
    let full = engine
        .report(30, false, UsageScope::All)
        .await
        .expect("report");
    assert_eq!(full.sessions.len(), 500);
    let daily = engine.daily_usage(30, false).await.expect("daily");
    assert_eq!(full.daily.len(), daily.len());
    for (a, b) in full.daily.iter().zip(&daily) {
        assert_eq!(
            (&a.day, a.events, a.total_tokens),
            (&b.day, b.events, b.total_tokens)
        );
        assert!((a.cost_usd - b.cost_usd).abs() < 1e-6, "{} cost", a.day);
    }
    assert_eq!(full.totals.total_tokens, summary.total_tokens);
    let months = engine
        .query_rows(
            "SELECT formatDateTime(event_date, '%Y-%m') AS month, count() AS events, \
             sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS t \
             FROM usage_events WHERE event_date >= today() - 29 GROUP BY month ORDER BY month",
        )
        .await
        .expect("months");
    assert_eq!(full.monthly.len(), months.len());
    for (m, row) in full.monthly.iter().zip(&months) {
        assert_eq!(m.month, row["month"].as_str().unwrap());
        assert_eq!(m.events, row["events"].as_u64().unwrap());
        assert_eq!(m.total_tokens, row["t"].as_u64().unwrap());
    }
    let models_tokens: u64 = full.models.iter().map(|m| m.total_tokens).sum();
    assert_eq!(models_tokens, summary.total_tokens);
    assert_eq!(full.models.len(), 8, "2 providers × 4 models");
    assert!(!full.daily_models.is_empty());
    engine.shutdown().await;
}

/// P1-037: a usage read flushes the rows recorded before it and waits for
/// that insert. ClickHouse 26 makes inserts async by default, and each one
/// waited out the server's >= 50 ms busy timeout (a session meter read took
/// 88 ms instead of 32 ms). Synchronous inserts: the fastest of five reads
/// stays far below that floor.
#[tokio::test]
async fn a_read_after_a_recorded_event_does_not_wait_out_an_insert_buffer() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no `clickhouse` binary found on this machine");
        return;
    }
    let _serial = serial().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let ch_dir = tmp.path().join("clickhouse");
    std::fs::create_dir_all(&ch_dir).expect("clickhouse dir");
    std::fs::write(ch_dir.join(".usage_compacted_v2"), "ok").expect("compaction marker");
    let engine = UsageEngine::start(test_config(), tmp.path().to_path_buf()).await;
    assert!(engine.wait_ready(Duration::from_secs(30)).await);
    // Warm ClickHouse's query plan / HTTP keep-alive connection once so cold
    // startup jitter does not skew the measured read-after-write latency.
    engine.record(event("claude", "s1", "m", "completion", 10, 5, 0.01));
    let warm = engine.session_totals_for("s1", None).await.expect("warm");
    assert_eq!(
        warm.events, 1,
        "warmup read sees the row recorded before it"
    );

    let mut fastest = Duration::MAX;
    for n in 2..=6 {
        engine.record(event("claude", "s1", "m", "completion", 10, 5, 0.01));
        let started = std::time::Instant::now();
        let totals = engine.session_totals_for("s1", None).await.expect("totals");
        fastest = fastest.min(started.elapsed());
        assert_eq!(totals.events, n, "the read sees the row recorded before it");
    }
    eprintln!("a_read_after_a_recorded_event fastest={fastest:?}");
    assert!(
        fastest < Duration::from_secs(2),
        "read-after-write stalled: fastest={fastest:?}"
    );
    if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
        assert!(
            fastest < Duration::from_millis(40),
            "fastest read {fastest:?}"
        );
    }
    engine.shutdown().await;
}

/// Real-shaped summary (U1/U2): 300 sessions over six providers, half of
/// them outside Otto, muse with tokens but no cost and shell with neither.
/// The count is every session with usage (not the 50 listed), a provider
/// with no tokens and no cost is not listed, the totals are the providers'
/// sums, and "All" holds every provider "Otto" has, each at least as large.
#[tokio::test]
async fn summary_counts_every_session_and_all_contains_otto() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no `clickhouse` binary found on this machine");
        return;
    }
    let _serial = serial().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let engine = UsageEngine::start(test_config(), tmp.path().to_path_buf()).await;
    assert!(engine.wait_ready(Duration::from_secs(30)).await);
    // Session k (0..300): k < 20 are shell (no tokens, no cost); the rest
    // cycle claude, codex, agy, grok, muse (muse: tokens, no cost). Even k
    // ran outside Otto.
    engine
        .exec_sql(
            "INSERT INTO usage_events (ts, workspace_id, session_id, provider, model, kind, \
             input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd, duration_ms) \
             SELECT now64(3) - toIntervalDay(number % 10), if(number % 300 % 2 = 0, 'external', 'ws1'), \
             concat('s', toString(number % 300)), p, 'm', 'completion', if(p = 'shell', 0, 100), 0, 0, 0, \
             if(p IN ('shell', 'muse'), 0, 0.01), 0 FROM numbers(3000) \
             ARRAY JOIN [if(number % 300 < 20, 'shell', \
               ['claude', 'codex', 'agy', 'grok', 'muse'][number % 300 % 5 + 1])] AS p",
        )
        .await
        .expect("seed rows");

    let all = engine.summary(30, false).await.expect("all");
    let otto = engine.summary(30, true).await.expect("otto");
    assert_eq!(
        all.session_count, 280,
        "every session with usage, not the 50 listed"
    );
    assert_eq!(otto.session_count, 140);
    assert_eq!(all.sessions.len(), 50);
    for s in [&all, &otto] {
        let names: Vec<&str> = s.providers.iter().map(|p| p.provider.as_str()).collect();
        assert!(
            !names.contains(&"shell"),
            "no tokens, no cost: not listed ({names:?})"
        );
        assert!(names.contains(&"muse"), "tokens without cost still count");
        assert_eq!(s.providers.len(), 5);
        let tokens: u64 = s.providers.iter().map(|p| p.total_tokens).sum();
        let cost: f64 = s.providers.iter().map(|p| p.cost_usd).sum();
        assert_eq!(s.total_tokens, tokens);
        assert!((s.total_cost_usd - cost).abs() < 1e-9);
    }
    for p in &otto.providers {
        let a = all
            .providers
            .iter()
            .find(|a| a.provider == p.provider)
            .unwrap_or_else(|| panic!("{} missing from All", p.provider));
        assert!(a.total_tokens >= p.total_tokens && a.cost_usd >= p.cost_usd);
    }

    // A scoped (non-root) read counts its own sessions the same way.
    let own: Vec<String> = (0..60).map(|k| format!("s{k}")).collect();
    let scoped = engine
        .summary_scoped(30, false, UsageScope::Sessions(&own))
        .await
        .expect("scoped");
    assert_eq!(scoped.session_count, 40, "s20..s59 have usage");
    assert_eq!(
        scoped.sessions.len(),
        40,
        "a session with no usage is not listed"
    );
    // A 50k owner list exceeds the SQL parser's size budget if interpolated.
    // Keep the same matching sessions and include adversarial text as data.
    let mut large = own.clone();
    large.extend((0..50_000).map(|i| format!("unused-{i:026}")));
    large.push("s85' OR 1\n".to_owned());
    let many = UsageScope::Sessions(&large);
    let long = engine.summary_scoped(30, false, many).await.unwrap();
    assert_eq!(long.session_count, scoped.session_count);
    let report = engine.report(30, false, many).await.unwrap();
    assert_eq!(report.sessions.len(), 40);
    assert!(report.sessions.iter().all(|s| own.contains(&s.session_id)));
    for history in [false, true] {
        let (page, _) = engine
            .report_snapshot(
                30,
                false,
                many,
                ReportOptions {
                    sessions_limit: 10,
                    daily_models: false,
                    ..Default::default()
                },
                history,
                30,
            )
            .await
            .unwrap();
        assert_eq!(
            page.sessions
                .iter()
                .map(|s| &s.session_id)
                .collect::<Vec<_>>(),
            report.sessions[30..]
                .iter()
                .map(|s| &s.session_id)
                .collect::<Vec<_>>()
        );
    }
    engine.shutdown().await;
}

/// R1d: an idle server is stopped (no process, no threads) and transparently
/// restarted by the next query or insert, data intact; while parked it
/// counts as alive (no self-heal reinit).
#[tokio::test]
async fn idle_stop_parks_and_wakes_on_demand() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no `clickhouse` binary found on this machine");
        return;
    }
    let _serial = serial().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let engine = UsageEngine::start(test_config(), tmp.path().to_path_buf()).await;
    assert!(engine.wait_ready(Duration::from_secs(30)).await);
    engine
        .insert_events(&[event(
            "claude",
            "s1",
            "claude-opus-4",
            "prompt",
            10,
            5,
            0.01,
        )])
        .await
        .expect("insert");
    let ch = engine.clickhouse().expect("clickhouse handle");
    let pid = ch.server_pid().expect("server pid");

    engine.set_idle_stop(Some(Duration::from_secs(1)));
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !ch.is_parked() {
        assert!(std::time::Instant::now() < deadline, "never idle-stopped");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    engine.set_idle_stop(None);
    assert!(ch.server_pid().is_none());
    assert!(ch.server_alive(), "parked is not dead (no heal)");
    // `parked` flips before the SIGTERM shutdown finishes: wait for the exit.
    let alive = || {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .is_ok_and(|s| s.success())
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while alive() {
        assert!(std::time::Instant::now() < deadline, "server never exited");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // A read wakes it; data survived.
    let started = std::time::Instant::now();
    let s = engine.summary(30, false).await.expect("summary after wake");
    eprintln!("wake + summary: {} ms", started.elapsed().as_millis());
    assert_eq!(s.total_events, 1);
    assert!(!ch.is_parked());
    assert_eq!(ch.park_stats(), (1, 1));
    // An insert while running lands normally.
    engine
        .insert_events(&[event("codex", "s2", "gpt-5", "prompt", 1, 1, 0.0)])
        .await
        .expect("insert after wake");
    assert_eq!(engine.summary(30, false).await.unwrap().total_events, 2);
    engine.shutdown().await;
}

/// perf3 N1/G2: background metrics writes must not keep the server up. With
/// samples stored + flushed every 300 ms (a live session's cadence, sped up)
/// and no real query, the server still idle-stops; samples taken while it is
/// parked stay buffered without waking it, and the next real request wakes it
/// and writes them — every sample lands exactly once.
#[tokio::test]
async fn idle_stop_fires_under_a_metrics_cadence_and_keeps_every_sample() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no `clickhouse` binary found on this machine");
        return;
    }
    let _serial = serial().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let engine = UsageEngine::start(test_config(), tmp.path().to_path_buf()).await;
    assert!(engine.wait_ready(Duration::from_secs(30)).await);
    let gen0 = engine.usage_generation();
    engine
        .insert_events(&[event(
            "claude",
            "s1",
            "claude-opus-4",
            "prompt",
            10,
            5,
            0.01,
        )])
        .await
        .expect("insert");
    assert_eq!(
        engine.usage_generation(),
        gen0 + 1,
        "usage write bumps the generation"
    );
    let ch = engine.clickhouse().expect("clickhouse handle");

    let mut stored: u32 = 0;
    let store = |n: u32| {
        let engine = std::sync::Arc::clone(&engine);
        async move {
            let m = otto_usage::Metric {
                mem_total_mb: 1.0,
                active_sessions: n,
                ..Default::default()
            };
            engine.store_metric(&m).await.expect("store metric");
            engine.flush_metrics().await.expect("background flush")
        }
    };

    engine.set_idle_stop(Some(Duration::from_secs(2)));
    let mut written = 0;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !ch.is_parked() {
        assert!(
            std::time::Instant::now() < deadline,
            "metrics writes kept clickhouse awake ({stored} samples, {written} written)"
        );
        written += store(stored).await;
        stored += 1;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert!(written > 0, "samples were written while the server ran");

    // Parked: more samples buffer without waking it.
    for _ in 0..5 {
        assert_eq!(store(stored).await, 0, "nothing written while parked");
        stored += 1;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert!(ch.is_parked(), "a metrics write woke the server");
    assert_eq!(ch.park_stats(), (1, 0));
    engine.set_idle_stop(None);

    // A real request wakes it; the held samples follow right after.
    let s = engine.summary(30, false).await.expect("summary after wake");
    assert_eq!(s.total_events, 1);
    assert!(!ch.is_parked());
    assert_eq!(ch.park_stats(), (1, 1));
    assert_eq!(
        engine.usage_generation(),
        gen0 + 1,
        "a read is not a usage write"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let n = engine
            .query_rows("SELECT count() AS n FROM system_metrics")
            .await
            .expect("count")[0]["n"]
            .as_u64()
            .unwrap();
        if n == u64::from(stored) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "held samples never written after wake ({n}/{stored})"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut seen: Vec<u32> = engine
        .metrics(5)
        .await
        .expect("metrics after wake")
        .iter()
        .map(|p| p.active_sessions)
        .collect();
    seen.sort_unstable();
    assert_eq!(
        seen,
        (0..stored).collect::<Vec<_>>(),
        "every sample exactly once"
    );
    engine.shutdown().await;
}

/// S9-02: usage events recorded while the server is idle-stopped are held
/// by the writer (a background write) instead of waking it — an always-on
/// agent no longer keeps ClickHouse up 24/7. The next foreground read wakes
/// it and the held events land exactly once.
#[tokio::test]
async fn usage_writes_do_not_wake_a_parked_server() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no `clickhouse` binary found on this machine");
        return;
    }
    let _serial = serial().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let engine = UsageEngine::start(test_config(), tmp.path().to_path_buf()).await;
    assert!(engine.wait_ready(Duration::from_secs(30)).await);
    let ch = engine.clickhouse().expect("clickhouse handle");

    engine.set_idle_stop(Some(Duration::from_secs(1)));
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !ch.is_parked() {
        assert!(std::time::Instant::now() < deadline, "never idle-stopped");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    engine.set_idle_stop(None);

    for i in 0..3 {
        engine.record(event("claude", "s1", "claude-opus-4", "prompt", i, 1, 0.0));
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(ch.is_parked(), "a usage write woke the idle-stopped server");
    assert_eq!(ch.park_stats(), (1, 0));

    // A read wakes it and pokes the writer; the held rows follow.
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let n = engine
            .summary(30, false)
            .await
            .expect("summary")
            .total_events;
        if n == 3 {
            break;
        }
        assert!(n < 3, "held events written more than once ({n})");
        assert!(
            std::time::Instant::now() < deadline,
            "held usage events never written after wake ({n}/3)"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(ch.park_stats(), (1, 1));
    engine.shutdown().await;
}

/// `OTTO_PERF=1` budget (R6): the embedded server's idle thread count with
/// Otto's config. Measured 58 on macOS with the bundled build (70 before the
/// R1c pool cut); budget 62, override with `OTTO_PERF_CH_THREADS`. Prints
/// idle CPU over the window for the perf report.
#[tokio::test]
async fn budget_clickhouse_idle_threads() {
    if std::env::var("OTTO_PERF").ok().as_deref() != Some("1") {
        eprintln!("SKIP: set OTTO_PERF=1 to run the ClickHouse idle budget");
        return;
    }
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no `clickhouse` binary found on this machine");
        return;
    }
    let _serial = serial().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    // The real bring-up (schema, partitioning, writer) with idle-stop off.
    let engine = UsageEngine::start(test_config(), tmp.path().to_path_buf()).await;
    assert!(engine.wait_ready(Duration::from_secs(30)).await);
    engine.set_idle_stop(None);
    let ch = engine.clickhouse().expect("clickhouse handle");
    let pid = ch.server_pid().expect("pid");
    let cpu_secs = |pid: u32| -> f64 {
        let out = std::process::Command::new("ps")
            .args(["-o", "time=", "-p", &pid.to_string()])
            .output()
            .expect("ps");
        let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
        // [[dd-]hh:]mm:ss[.cc]
        t.rsplit(['-', ':'])
            .zip([1.0, 60.0, 3600.0, 86400.0])
            .map(|(v, m)| v.parse::<f64>().unwrap_or(0.0) * m)
            .sum()
    };
    tokio::time::sleep(Duration::from_secs(10)).await; // settle after boot
    let c0 = cpu_secs(pid);
    tokio::time::sleep(Duration::from_secs(20)).await;
    let c1 = cpu_secs(pid);
    let threads = if cfg!(target_os = "linux") {
        std::fs::read_dir(format!("/proc/{pid}/task"))
            .map(|d| d.count())
            .unwrap_or(0)
    } else {
        let out = std::process::Command::new("ps")
            .args(["-M", "-p", &pid.to_string()])
            .output()
            .expect("ps -M");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .count()
            .saturating_sub(1)
    };
    let budget: usize = std::env::var("OTTO_PERF_CH_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(62);
    eprintln!(
        "clickhouse idle: {threads} threads (budget {budget}), cpu {:.2}% over 20 s",
        (c1 - c0) / 20.0 * 100.0
    );
    assert!(threads > 0, "could not count server threads");
    assert!(
        threads <= budget,
        "{threads} idle threads > budget {budget}"
    );
    engine.shutdown().await;
}

/// E18: the real sink accepts retries with original IDs exactly once, leaves
/// legacy rows intact, and an enforcing background read includes pending spend.
#[tokio::test]
async fn durable_replay_and_parked_budget_include_pending_spend() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no clickhouse binary; durable replay was NOT verified");
        return;
    }
    let _serial = serial().await;
    let tmp = tempfile::tempdir().unwrap();
    let engine = UsageEngine::start(test_config(), tmp.path().to_path_buf()).await;
    assert!(engine.wait_ready(Duration::from_secs(30)).await);
    let ch = engine.clickhouse().unwrap();
    engine
        .insert_events(&[event("codex", "s", "gpt", "completion", 900, 0, 9.0)])
        .await
        .unwrap();
    assert_eq!(
        engine.session_totals_background(30, true).await.unwrap()[0].cost_usd,
        9.0
    );
    // The engine's own background requests can still be in flight, and the
    // sink never parks under one: park as soon as it is idle.
    tokio::time::timeout(Duration::from_secs(10), async {
        while !ch.maybe_park(Duration::ZERO).await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the sink parks once it is idle");
    assert!(ch.is_parked());
    engine
        .commit_ingestion(
            serde_json::json!({"version":1,"offset":123}),
            &[event("codex", "s", "gpt", "completion", 100, 0, 2.0)],
        )
        .await
        .unwrap();
    assert!(ch.is_parked(), "enqueue must not wake the sink");
    // Same path consumed by server budget gates: no foreground dashboard read.
    let totals = engine.session_totals_for_budget(30, true).await.unwrap();
    assert_eq!(totals[0].cost_usd, 11.0);
    assert!(
        totals[0].cost_usd >= 10.0,
        "the configured $10 cap is exceeded"
    );
    assert_eq!(totals[0].total_tokens, 1000);
    assert_eq!(
        engine.session_totals_background(30, true).await.unwrap()[0].cost_usd,
        11.0
    );

    // Emulate INSERT success followed by a crash/failure before durable ack.
    let journal = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            sqlx::sqlite::SqliteConnectOptions::new()
                .filename(tmp.path().join("usage-ingestion.sqlite3")),
        )
        .await
        .unwrap();
    sqlx::query("CREATE TRIGGER fail_ack BEFORE DELETE ON outbox BEGIN SELECT RAISE(ABORT, 'crash before ack'); END")
        .execute(&journal).await.unwrap();
    engine
        .commit_ingestion(
            serde_json::json!({"version":1,"offset":456}),
            &[event("codex", "s", "gpt", "completion", 200, 0, 3.0)],
        )
        .await
        .unwrap();
    let original: String = sqlx::query_scalar("SELECT event_id FROM outbox")
        .fetch_one(&journal)
        .await
        .unwrap();
    assert!(engine.flush_ingestion().await.is_err());
    assert!(engine.session_totals_for_budget(30, true).await.is_err());
    assert_eq!(
        original,
        sqlx::query_scalar::<_, String>("SELECT event_id FROM outbox")
            .fetch_one(&journal)
            .await
            .unwrap()
    );
    sqlx::query("DROP TRIGGER fail_ack")
        .execute(&journal)
        .await
        .unwrap();
    let totals = engine.session_totals_for_budget(30, true).await.unwrap();
    assert_eq!(totals[0].total_tokens, 1200);
    assert_eq!(totals[0].cost_usd, 14.0);
    let legacy = ch
        .query_rows("SELECT sum(input_tokens) AS n FROM usage_events")
        .await
        .unwrap();
    assert_eq!(legacy[0]["n"].as_u64(), Some(900), "legacy data untouched");
    // Repeated additive schema initialization cannot lose or duplicate data.
    engine.reinit(test_config()).await;
    assert_eq!(
        engine.session_totals_background(30, true).await.unwrap()[0].total_tokens,
        1200
    );
    journal.close().await;
    engine.shutdown().await;
}

/// Verifies `usage_rollup_daily` end to end against a real ClickHouse server:
/// 1. `usage_rollup_daily` enforces a minimum 180-day TTL (`toIntervalDay(180)`)
///    even when `retention_days = 30`.
/// 2. Duplicate `event_id` replays in `usage_events_durable` are counted once
///    in `usage_rollup_daily` (exact parity with `usage_accounted`).
/// 3. Historical rows already in `usage_rollup_daily` survive raw-table expiry /
///    deletion untouched when today's new events flush and refresh the rollup
///    (and across engine `reinit`).
/// 4. `summary_scoped`, `report`, `session_totals`, `provider_usage`, and
///    `daily_usage` all serve exact combined totals from `usage_rollup_daily`
///    (zero `FINAL`).
#[tokio::test]
async fn usage_rollup_daily_dedups_preserves_history_and_enforces_min_ttl() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no `clickhouse` binary found on this machine");
        return;
    }
    let _serial = serial().await;

    let tmp = tempfile::tempdir().expect("tempdir");
    let short_cfg = UsageConfig {
        retain_session_titles: true,
        enabled: true,
        retention_days: 30,
        metrics_interval_secs: 60,
        clickhouse_path: None,
    };
    let engine = UsageEngine::start(short_cfg.clone(), tmp.path().to_path_buf()).await;
    assert!(engine.wait_ready(Duration::from_secs(30)).await);

    // 1. Verify TTLs in system.tables: raw tables get 30d, rollup gets 180d.
    let assert_ttls = |rows: &[serde_json::Value]| {
        let engine_full_of = |name: &str| -> String {
            rows.iter()
                .find(|r| r.get("name").and_then(|v| v.as_str()) == Some(name))
                .and_then(|r| r.get("engine_full").and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string()
        };
        let rollup_ef = engine_full_of("usage_rollup_daily");
        assert!(
            rollup_ef.contains("TTL event_date + toIntervalDay(180)"),
            "usage_rollup_daily must keep 180-day TTL when retention_days=30, got: {rollup_ef}"
        );
        let raw_ef = engine_full_of("usage_events");
        assert!(
            raw_ef.contains("TTL event_date + toIntervalDay(30)"),
            "usage_events should use 30-day TTL, got: {raw_ef}"
        );
    };
    let ttl_rows = engine
        .query_rows(
            "SELECT name, engine_full FROM system.tables \
             WHERE database = currentDatabase() \
               AND name IN ('usage_events', 'usage_events_durable', 'usage_rollup_daily')",
        )
        .await
        .expect("read system.tables TTLs");
    assert_ttls(&ttl_rows);

    // Live set_retention(30) must also keep usage_rollup_daily at 180 days.
    engine.set_retention(30).await.expect("set retention 30");
    let ttl_rows_after = engine
        .query_rows(
            "SELECT name, engine_full FROM system.tables \
             WHERE database = currentDatabase() \
               AND name IN ('usage_events', 'usage_events_durable', 'usage_rollup_daily')",
        )
        .await
        .expect("read system.tables TTLs after set_retention");
    assert_ttls(&ttl_rows_after);

    // 2. Seed a historical date (15 days ago) and roll it up into usage_rollup_daily.
    let hist_day = (chrono::Utc::now() - chrono::Duration::days(15))
        .format("%Y-%m-%d")
        .to_string();
    let mut hist_ev = event(
        "claude",
        "s-hist",
        "claude-opus-4",
        "completion",
        500,
        250,
        0.25,
    );
    hist_ev.ts = Some(format!("{hist_day}T12:00:00.000Z"));
    engine
        .insert_events(&[hist_ev])
        .await
        .expect("insert historical event");
    engine.refresh_rollup().await.expect("initial rollup");

    // Simulate raw-table TTL expiry: delete the historical date's raw rows from
    // usage_events (and usage_events_durable) while leaving usage_rollup_daily intact.
    engine
        .exec_sql(&format!(
            "ALTER TABLE usage_events DELETE WHERE event_date = toDate('{hist_day}') \
             SETTINGS mutations_sync = 2"
        ))
        .await
        .expect("delete historical raw rows");
    let raw_hist_count = engine
        .query_rows(&format!(
            "SELECT count() AS n FROM usage_accounted WHERE event_date = toDate('{hist_day}')"
        ))
        .await
        .expect("check raw hist count")[0]["n"]
        .as_u64()
        .unwrap();
    assert_eq!(raw_hist_count, 0, "historical raw rows should be gone");

    // 3. Insert today's durable event TWICE with the EXACT same event_id (replay)
    //    and also flush a second distinct event through commit_ingestion.
    let today_ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let dup_ev = UsageEvent {
        ts: Some(today_ts.clone()),
        workspace_id: "ws1".into(),
        session_id: "s-today".into(),
        provider: "codex".into(),
        model: "gpt-5-codex".into(),
        kind: "completion".into(),
        input_tokens: 300,
        output_tokens: 100,
        cost_usd: 0.15,
        duration_ms: 400,
        ..Default::default()
    };
    let dup_line = serde_json::json!({
        "event_id": "dup-replay-event-1",
        "ts": dup_ev.ts,
        "workspace_id": dup_ev.workspace_id,
        "session_id": dup_ev.session_id,
        "provider": dup_ev.provider,
        "model": dup_ev.model,
        "kind": dup_ev.kind,
        "input_tokens": dup_ev.input_tokens,
        "output_tokens": dup_ev.output_tokens,
        "cache_read_tokens": 0,
        "cache_write_tokens": 0,
        "cost_usd": dup_ev.cost_usd,
        "duration_ms": dup_ev.duration_ms,
    })
    .to_string();
    // Write the same event_id twice into usage_events_durable to emulate a replay.
    engine
        .insert_ndjson("usage_events_durable", &format!("{dup_line}\n"))
        .await
        .expect("first durable insert");
    engine
        .insert_ndjson("usage_events_durable", &format!("{dup_line}\n"))
        .await
        .expect("duplicate durable replay insert");

    // Now write another event for today via the normal durable journal path so
    // today is marked dirty and triggers incremental rollup refresh on read.
    let mut fresh_ev = event(
        "codex",
        "s-today",
        "gpt-5-codex",
        "completion",
        200,
        50,
        0.10,
    );
    fresh_ev.ts = Some(today_ts);
    engine
        .commit_ingestion(serde_json::json!({"offset": 1}), &[fresh_ev])
        .await
        .expect("commit fresh event");

    // Expected totals:
    // - Historical (only in usage_rollup_daily): 1 event, 750 tokens, $0.25 (claude / s-hist)
    // - Today (deduped replay + fresh):          2 events, 650 tokens, $0.25 (codex  / s-today)
    // - Combined:                                3 events, 1400 tokens, $0.50
    let summary = engine
        .summary_scoped(30, false, UsageScope::All)
        .await
        .expect("summary_scoped");
    assert_eq!(
        summary.total_events, 3,
        "replay counted once + historical preserved"
    );
    assert_eq!(summary.total_tokens, 1400);
    assert!((summary.total_cost_usd - 0.50).abs() < 1e-6);

    // Verify exact parity for today between usage_rollup_daily and usage_accounted.
    let today_accounted = engine
        .query_rows(
            "SELECT count() AS events, \
                    sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS tokens \
             FROM usage_accounted WHERE session_id = 's-today'",
        )
        .await
        .expect("today accounted");
    let today_rollup = engine
        .query_rows(
            "SELECT sum(events) AS events, \
                    sum(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens) AS tokens \
             FROM usage_rollup_daily WHERE session_id = 's-today'",
        )
        .await
        .expect("today rollup");
    assert_eq!(today_rollup[0]["events"], today_accounted[0]["events"]);
    assert_eq!(today_rollup[0]["tokens"], today_accounted[0]["tokens"]);
    assert_eq!(today_rollup[0]["events"].as_u64(), Some(2));
    assert_eq!(today_rollup[0]["tokens"].as_u64(), Some(650));

    // Verify all other dashboard/report/budget read APIs serve exact totals from usage_rollup_daily.
    let report = engine
        .report(30, false, UsageScope::All)
        .await
        .expect("report");
    assert_eq!(report.totals.total_tokens, 1400);
    assert!((report.totals.cost_usd - 0.50).abs() < 1e-6);
    assert_eq!(report.sessions.len(), 2);

    let totals = engine
        .session_totals(30, false)
        .await
        .expect("session_totals");
    assert_eq!(totals.len(), 2);
    let hist_tot = totals
        .iter()
        .find(|t| t.session_id == "s-hist")
        .expect("historical session preserved in session_totals");
    assert_eq!((hist_tot.events, hist_tot.total_tokens), (1, 750));
    let today_tot = totals
        .iter()
        .find(|t| t.session_id == "s-today")
        .expect("today session in session_totals");
    assert_eq!((today_tot.events, today_tot.total_tokens), (2, 650));

    let providers = engine
        .provider_usage(30, false)
        .await
        .expect("provider_usage");
    assert_eq!(providers.len(), 2);
    let claude = providers
        .iter()
        .find(|p| p.provider == "claude")
        .expect("claude");
    assert_eq!((claude.events, claude.total_tokens), (1, 750));
    let codex = providers
        .iter()
        .find(|p| p.provider == "codex")
        .expect("codex");
    assert_eq!((codex.events, codex.total_tokens), (2, 650));

    let daily = engine.daily_usage(30, false).await.expect("daily_usage");
    assert_eq!(daily.len(), 2, "both historical day and today present");
    let hist_daily = daily
        .iter()
        .find(|d| d.day == hist_day)
        .expect("historical day in daily_usage");
    assert_eq!((hist_daily.events, hist_daily.total_tokens), (1, 750));

    // 4. Simulate a crash before dirty dates were recorded. Yesterday exists
    // only in the legacy source, today only in the durable source. Reinit must
    // discover both and leave the expired historical rollup untouched.
    engine
        .exec_sql(
            "INSERT INTO usage_events (ts, session_id, provider, input_tokens)
             VALUES (toDateTime(today() - 1), 's-yesterday', 'claude', 50),
                    (toDateTime(today() - 1), 's-yesterday', 'claude', 50)",
        )
        .await
        .expect("legacy rows without a dirty date");
    // A replacement can share the original timestamp and reduce the count.
    let mut corrected: serde_json::Value = serde_json::from_str(&dup_line).unwrap();
    corrected["input_tokens"] = serde_json::json!(100);
    engine
        .insert_ndjson("usage_events_durable", &format!("{corrected}\n"))
        .await
        .expect("durable correction without a dirty date");
    engine.reinit(short_cfg).await;
    assert!(engine.available());
    let after_reinit = engine
        .summary_scoped(30, false, UsageScope::All)
        .await
        .expect("summary after reinit");
    assert_eq!(
        after_reinit.total_events, 5,
        "historical row + two legacy rows + two distinct durable rows"
    );
    // Historical 750, legacy 100, corrected durable 200 plus fresh 250.
    assert_eq!(after_reinit.total_tokens, 1300);
    assert!((after_reinit.total_cost_usd - 0.50).abs() < 1e-6);

    engine.shutdown().await;
}

#[tokio::test]
async fn feature_rollup_reuses_only_owned_totals_among_50k_active_sessions() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no clickhouse binary found");
        return;
    }
    let _serial = serial().await;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("clickhouse");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".usage_compacted_v2"), "ok").unwrap();
    let engine = UsageEngine::start(test_config(), tmp.path().to_path_buf()).await;
    assert!(engine.wait_ready(Duration::from_secs(30)).await);
    engine.exec_sql("INSERT INTO usage_events (ts,workspace_id,session_id,provider,model,kind,input_tokens,output_tokens,cost_usd,duration_ms)
        SELECT now64(3), 'w', concat('s',toString(number)), 'pi','m','completion', 10, 2, 0, 0 FROM numbers(50000)").await.unwrap();
    engine.refresh_rollup().await.unwrap();
    let ch = engine.clickhouse().unwrap();
    for n in [5, 75] {
        let ids: Vec<_> = (0..n).map(|i| format!("s{}", i * 500)).collect();
        let before = ch.query_stats().0;
        let (summary, totals) = engine
            .summary_with_totals(30, true, UsageScope::Sessions(&ids))
            .await
            .unwrap();
        let calls = std::cell::Cell::new(0);
        let features = UsageEngine::classify_features(&totals, |row| {
            assert!(ids.contains(&row.session_id));
            calls.set(calls.get() + 1);
            "thread".into()
        });
        assert_eq!(calls.get(), n);
        assert_eq!(summary.sessions.len(), n.min(50));
        assert_eq!(features[0].total_tokens, n as u64 * 12);
        assert_eq!(features[0].total_tokens, summary.total_tokens);
        assert_eq!(
            ch.query_stats().0 - before,
            2,
            "grouped and scoped scans only"
        );
    }
    engine.shutdown().await;
}

#[tokio::test]
async fn a_picked_day_reads_only_that_day() {
    if ClickHouse::locate(None).is_none() {
        eprintln!("SKIP: no clickhouse binary found");
        return;
    }
    let _serial = serial().await;
    let tmp = tempfile::tempdir().unwrap();
    let engine = UsageEngine::start(test_config(), tmp.path().to_path_buf()).await;
    assert!(engine.wait_ready(Duration::from_secs(30)).await);
    engine.exec_sql("INSERT INTO usage_events (ts,workspace_id,session_id,provider,model,kind,input_tokens,output_tokens,cost_usd,duration_ms)
        SELECT toDateTime64(today() - 3, 3) + INTERVAL 12 HOUR, 'w', 'old', 'codex','m','completion', 40, 2, 0, 0
        UNION ALL SELECT now64(3), 'w', 'new', 'claude','m','completion', 10, 1, 0, 0").await.unwrap();
    engine.refresh_rollup().await.unwrap();
    let (window, _) = engine
        .summary_in(30, None, true, UsageScope::All)
        .await
        .unwrap();
    assert_eq!((window.total_tokens, window.daily.len()), (53, 2));
    // The day's name comes from the window's own rows, as in the chart.
    let day = window.daily[0].day.parse().unwrap();
    let (one, totals) = engine
        .summary_in(30, Some(day), true, UsageScope::All)
        .await
        .unwrap();
    assert_eq!((one.days, one.total_tokens, one.session_count), (1, 42, 1));
    assert_eq!(one.providers[0].provider, "codex");
    assert_eq!(totals[0].session_id, "old");
    engine.shutdown().await;
}
