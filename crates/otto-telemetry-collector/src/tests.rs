use super::*;
use serde_json::json;

#[test]
fn config_requires_finite_bounded_thresholds() {
    let mut c = TelemetryConfig::default();
    assert!(c.validate().is_ok());
    c.slow_threshold_ms = f64::NAN;
    assert!(c.validate().is_err());
    c.slow_threshold_ms = 0.01;
    assert!(c.validate().is_err());
    c = TelemetryConfig::default();
    c.analysis_window_hours = 25;
    assert!(c.validate().is_err());
}
#[test]
fn span_rejects_content_and_invalid_numbers() {
    let mut s = SpanRecord::new("http.server", "server", 12.0);
    assert!(s.validate().is_ok());
    s.attributes.insert("prompt".into(), json!("secret"));
    assert!(s.validate().is_err());
    s.attributes.clear();
    s.duration_ms = f64::INFINITY;
    assert!(s.validate().is_err());
    s.duration_ms = 1.0;
    s.trace_id = "0".repeat(32);
    assert!(s.validate().is_err());
}
#[test]
fn navigation_device_class_is_a_closed_set() {
    let mut s = SpanRecord::new("ui.navigation", "git", 3.0);
    for device in ["desktop", "phone", "tablet"] {
        s.attributes.insert("otto.device".into(), json!(device));
        assert!(s.validate().is_ok(), "{device}");
    }
    for bad in [json!("watch"), json!("iPhone 15 Pro"), json!(1)] {
        s.attributes.insert("otto.device".into(), bad);
        assert!(s.validate().is_err());
    }
}
#[test]
fn navigation_reads_the_daily_rollup_within_thirty_days() {
    let sql = schema::navigation(90);
    assert!(sql.contains("FROM otto_telemetry.navigation_days"));
    assert!(sql.contains("today()-30"));
    assert!(schema::navigation(0).contains("today()-1"));
    assert!(sql.contains("GROUP BY module,device"));
}
#[test]
fn nanoseconds_accept_decimal_string() {
    let mut value = serde_json::to_value(SpanRecord::new("http.server", "server", 1.0)).unwrap();
    value["start_unix_nano"] = json!(now_nanos().to_string());
    assert!(serde_json::from_value::<SpanRecord>(value)
        .unwrap()
        .validate()
        .is_ok());
}
#[test]
fn ranking_excludes_fast_high_volume_operations() {
    let fast = OperationSummary {
        count: 1_000_000,
        p95_ms: 0.05,
        max_ms: 0.09,
        total_ms: 50000.0,
        ..Default::default()
    };
    let slow = OperationSummary {
        component: "database".into(),
        name: "http.server".into(),
        count: 10,
        p95_ms: 120.0,
        max_ms: 300.0,
        total_ms: 1800.0,
        ..Default::default()
    };
    let found = analysis::rank(
        &[fast, slow],
        &Default::default(),
        &TelemetryConfig::default(),
        1,
    );
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].component, "database");
}
#[test]
fn otlp_is_standard_json_and_does_not_export_error_bodies() {
    let mut s = SpanRecord::new("http.server", "server", 12.5);
    s.status = "error".into();
    let value = otlp::traces(&[s.clone()]);
    assert_eq!(
        value["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["startTimeUnixNano"],
        s.start_unix_nano.to_string()
    );
    assert_eq!(
        value["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["status"]["code"],
        2
    );
    assert_eq!(
        otlp::errors(&[s])["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0]["body"]
            ["stringValue"],
        "operation.error"
    );
}
#[test]
fn profile_redacts_paths_addresses_and_headers() {
    let text="Process: ottod [123]\nPath: /Users/private/otto\n    + 9 tokio::runtime::park (in ottod) + 10 [0xABC]\nBinary Images:\n /private/secrets";
    let frames = resource::sanitize_profile(text);
    assert_eq!(frames, vec!["    + 9 tokio::runtime::park"]);
    let weighted =
        resource::sanitize_profile("100 hot (in ottod)\n  + 1 cold (in ottod)\n1 hot (in ottod)");
    assert_eq!(weighted, vec!["100 hot", "  + 1 cold", "1 hot"]);
}

#[tokio::test]
async fn consent_disable_clears_bounded_queue_without_starting_collector() {
    let temp = tempfile::tempdir().unwrap();
    let usage = UsageEngine::start(
        otto_usage::UsageConfig {
            enabled: false,
            ..Default::default()
        },
        temp.path().join("usage"),
    )
    .await;
    let service = TelemetryService::start(
        usage.clone(),
        temp.path().join("telemetry"),
        TelemetryConfig::default(),
    )
    .await;
    tokio::task::yield_now().await;
    assert!(!service.record(SpanRecord::new("http.server", "server", 12.0)));
    assert!(!temp.path().join("telemetry").exists());
    // Enable only the ingestion gate to isolate the queue test from downloads.
    service.enabled.store(true, Ordering::SeqCst);
    for _ in 0..QUEUE_LIMIT {
        assert!(service.record(SpanRecord::new("http.server", "server", 12.0)));
    }
    assert!(!service.record(SpanRecord::new("http.server", "server", 12.0)));
    assert_eq!(service.status().dropped, 1);
    service.configure(TelemetryConfig::default()).await.unwrap();
    assert_eq!(service.status().queued, 0);
    assert!(!service.status().collector_ready);
    service.shutdown().await;
    usage.shutdown().await;
}

#[tokio::test]
async fn dismissed_suggestions_and_daily_schedule_survive_restart() {
    let temp = tempfile::tempdir().unwrap();
    let usage = UsageEngine::start(
        otto_usage::UsageConfig {
            enabled: false,
            ..Default::default()
        },
        temp.path().join("usage"),
    )
    .await;
    let service = TelemetryService::start(
        usage.clone(),
        temp.path().join("telemetry"),
        TelemetryConfig::default(),
    )
    .await;
    let op = OperationSummary {
        name: "http.server".into(),
        component: "server".into(),
        count: 10,
        p95_ms: 200.0,
        total_ms: 3000.0,
        ..Default::default()
    };
    let suggestions = analysis::rank(&[op], &Default::default(), &TelemetryConfig::default(), 42);
    let id = suggestions[0].id.clone();
    {
        let mut state = service.persisted.write().unwrap();
        state.suggestions = suggestions;
        state.last_analysis_at = Some(42);
    }
    service.dismiss(&id).await.unwrap();
    // An operation disappearing from one analysis must not forget dismissal.
    service.persisted.write().unwrap().suggestions.clear();
    service.save().await.unwrap();
    service.shutdown().await;
    let restarted = TelemetryService::start(
        usage.clone(),
        temp.path().join("telemetry"),
        TelemetryConfig::default(),
    )
    .await;
    assert!(restarted.suggestions().is_empty());
    assert!(restarted
        .persisted
        .read()
        .unwrap()
        .dismissed_ids
        .contains(&id));
    assert_eq!(restarted.status().last_analysis_at, Some(42));
    restarted.shutdown().await;
    usage.shutdown().await;
}

/// `OTTO_COLLECTOR_CACHE` (CI caches it): reuse a previously downloaded
/// pinned collector instead of fetching ~100 MB per run. The copy is still
/// re-hashed against the pinned checksum by `collector::install`.
fn seed_collector(telemetry_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let cache = std::path::PathBuf::from(std::env::var_os("OTTO_COLLECTOR_CACHE")?)
        .join(format!("collector-{}", collector::VERSION));
    // `TelemetryService::start(dir)` keeps its state under `dir/telemetry`.
    let target = telemetry_dir
        .join("telemetry")
        .join(format!("collector-{}", collector::VERSION));
    if cache.join("otelcol-contrib").is_file() && cache.join("binary.sha256").is_file() {
        std::fs::create_dir_all(&target).ok()?;
        for name in ["otelcol-contrib", "binary.sha256"] {
            std::fs::copy(cache.join(name), target.join(name)).ok()?;
        }
    }
    Some(cache)
}

/// Save the verified install for the next run (no-op when already cached).
fn save_collector(telemetry_dir: &std::path::Path, cache: &std::path::Path) {
    let source = telemetry_dir
        .join("telemetry")
        .join(format!("collector-{}", collector::VERSION));
    if cache.join("otelcol-contrib").is_file() || !source.join("binary.sha256").is_file() {
        return;
    }
    if std::fs::create_dir_all(cache).is_ok() {
        for name in ["otelcol-contrib", "binary.sha256"] {
            let _ = std::fs::copy(source.join(name), cache.join(name));
        }
    }
}

#[tokio::test]
#[ignore = "downloads pinned collector and starts an isolated ClickHouse; run serially"]
async fn real_collector_delivers_all_signals_and_recovers() {
    // Fail in milliseconds, naming the cause, instead of timing out 30 s later:
    // without a `clickhouse` binary the usage engine can never become ready.
    assert!(
        otto_usage::ClickHouse::locate(None).is_some(),
        "no `clickhouse` binary on PATH or in the known install locations; \
         this test needs one (CI installs the pinned LTS release)"
    );
    // Per-phase wall time on stderr: the CI log shows where a slow run went.
    let t0 = Instant::now();
    let phase = |name: &str| eprintln!("[{:>6.1}s] {name}", t0.elapsed().as_secs_f64());
    let temp = tempfile::tempdir().unwrap();
    let usage = UsageEngine::start(
        otto_usage::UsageConfig::default(),
        temp.path().join("usage"),
    )
    .await;
    if !usage.wait_ready(Duration::from_secs(30)).await {
        let status = usage.status().await;
        panic!(
            "isolated ClickHouse must become ready within 30 s: start_error={:?} binary={:?} version={:?} data_dir={}",
            usage.start_error(),
            status.binary,
            status.version,
            status.data_dir
        );
    }
    phase("clickhouse ready");
    let c = TelemetryConfig {
        enabled: true,
        sample_interval_secs: 2,
        ..Default::default()
    };
    let collector_cache = seed_collector(&temp.path().join("telemetry"));
    let service =
        TelemetryService::start(usage.clone(), temp.path().join("telemetry"), c.clone()).await;
    // The recovery below fails one flush on purpose; retry it in seconds, not
    // after the production minute of backoff.
    service.set_flush_backoff(Duration::from_secs(2));
    let start = Instant::now();
    while !service.status().collector_ready && start.elapsed() < Duration::from_secs(360) {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert!(service.status().collector_ready, "{:?}", service.status());
    phase("collector ready");
    let id = uuid::Uuid::new_v4().simple().to_string();
    for _ in 0..4 {
        let mut span = SpanRecord::new("http.server", "server", 250.0);
        span.trace_id = id.clone();
        span.status = "error".into();
        assert!(service.record(span));
    }
    service.request_flush();
    let start = Instant::now();
    loop {
        let rows = usage
            .query_rows("SELECT count() n FROM otto_telemetry.otel_traces")
            .await
            .unwrap();
        if number(&rows[0], "n") >= 4.0 {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "traces not delivered"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    phase("traces delivered");
    for table in [
        "otel_logs",
        "otel_metrics_gauge",
        "operation_minutes",
        "resource_minutes",
    ] {
        // Poll instead of a fixed pause: logs, gauges and the minute MVs land
        // a moment after the traces.
        let start = Instant::now();
        loop {
            let rows = usage
                .query_rows(&format!("SELECT count() n FROM otto_telemetry.{table}"))
                .await
                .unwrap();
            if number(&rows[0], "n") > 0.0 {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "empty signal or rollup: {table}"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    let trace = service.trace(&id).await.unwrap();
    assert_eq!(trace.len(), 4);
    let overview = service.overview(24).await.unwrap();
    assert_eq!(overview.operations[0].count, 4);
    assert_eq!(overview.operations[0].errors, 4);
    assert!(!overview.resources.is_empty());
    // This test samples real processes. Startup can also produce resource
    // spikes, which must survive dismissal of the one injected slow operation.
    let recommendations = service.analyze().await.unwrap();
    let (latency, spikes): (Vec<_>, Vec<_>) =
        recommendations.iter().partition(|s| s.kind == "latency");
    assert_eq!(latency.len(), 1, "{recommendations:?}");
    assert_eq!(latency[0].name, "http.server");
    assert_eq!(latency[0].component, "server");
    assert_eq!(latency[0].count, 4);
    assert_eq!(latency[0].trace_id, id);
    service.dismiss(&latency[0].id).await.unwrap();
    let remaining = service.analyze().await.unwrap();
    assert!(remaining
        .iter()
        .all(|s| s.kind == "resource" && s.name == "resource.spike"));
    for spike in spikes {
        assert!(remaining.iter().any(|s| s.id == spike.id));
    }
    phase("signals+analysis verified");
    // Between flushes telemetry holds no lease: the engine may idle-stop.
    let ch = usage.clickhouse().unwrap();
    let start = Instant::now();
    while !ch.maybe_park(Duration::ZERO).await {
        assert!(
            start.elapsed() < Duration::from_secs(40),
            "telemetry must release ClickHouse between flushes"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let delivered = |name: &'static str| {
        let usage = usage.clone();
        async move {
            usage
                .query_rows(&format!(
                    "SELECT count() n FROM otto_telemetry.otel_traces WHERE SpanName='{name}'"
                ))
                .await
                .is_ok_and(|rows| number(&rows[0], "n") > 0.0)
        }
    };
    phase("engine parked");
    // Sampling a parked engine never wakes it; a requested flush does, once.
    assert!(service.record(SpanRecord::new("after.park", "server", 120.0)));
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(ch.is_parked(), "buffering must not wake ClickHouse");
    service.request_flush();
    let start = Instant::now();
    while !(service.status().last_error.is_none() && delivered("after.park").await) {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "{:?}",
            service.status()
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    phase("flush woke parked engine");
    // Replacing the shared engine changes its HTTP endpoint. The next flush
    // must lease the replacement and deliver to the recovered engine.
    ch.shutdown().await;
    assert!(service.record(SpanRecord::new("after.recovery", "server", 120.0)));
    service.request_flush();
    let start = Instant::now();
    while !delivered("after.recovery").await {
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "ClickHouse replacement did not recover telemetry: {:?}",
            service.status()
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    phase("recovered after replacement");
    #[cfg(target_os = "macos")]
    {
        let mut profiling = c.clone();
        profiling.native_profiling = true;
        service.configure(profiling).await.unwrap();
        let profile = service.profile().await.unwrap();
        assert!(!profile.frames.is_empty());
        assert!(profile
            .frames
            .iter()
            .all(|frame| !frame.contains('/') && !frame.contains("0x")));
        assert_eq!(
            service.latest_profile().unwrap().captured_at,
            profile.captured_at
        );
        assert!(
            service.profile().await.is_err(),
            "profile cooldown must be enforced"
        );
    }
    phase("profiling verified");
    let mut new_config = c.clone();
    new_config.traces_days = 2;
    new_config.logs_days = 3;
    new_config.metrics_days = 8;
    service.configure(new_config).await.unwrap();
    // The previous export may have drained every sample. A requested flush
    // needs buffered data, so supply it without relying on a sampling tick.
    assert!(service.record(SpanRecord::new("after.retention", "server", 1.0)));
    service.request_flush();
    // Poll the five tables' DDL until every TTL matches (was a fixed 30 s).
    let expected_ttl = |name: &str| match name {
        "otel_traces" | "operation_minutes" => "toIntervalDay(2)",
        "otel_logs" => "toIntervalDay(3)",
        "otel_metrics_gauge" => "toIntervalDay(1)",
        _ => "toIntervalDay(8)",
    };
    let start = Instant::now();
    loop {
        let rows=usage.query_rows("SELECT name,create_table_query FROM system.tables WHERE database='otto_telemetry' AND name IN ('otel_traces','otel_logs','otel_metrics_gauge','operation_minutes','resource_minutes')").await.unwrap();
        let stale: Vec<_> = rows
            .iter()
            .filter(|row| {
                !string(row, "create_table_query").contains(expected_ttl(&string(row, "name")))
            })
            .collect();
        if rows.len() == 5 && stale.is_empty() && delivered("after.retention").await {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "retention flush failed: {stale:?}, {:?}",
            service.status()
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    phase("retention ttl verified");
    service.configure(TelemetryConfig::default()).await.unwrap();
    assert!(!service.status().collector_ready);
    // The retention flush above may still be draining its collector; once it
    // ends, disabled telemetry must hold no lease.
    let ch = usage.clickhouse().unwrap();
    let start = Instant::now();
    while !ch.maybe_park(Duration::ZERO).await {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "disable must release lease"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    service.shutdown().await;
    usage.shutdown().await;
    if let Some(cache) = &collector_cache {
        save_collector(&temp.path().join("telemetry"), cache);
    }
    eprintln!("Verified OTLP traces/logs/gauges, minute MVs, merged latency quantiles, trace drilldown, persisted dismissal, collector recovery, TTL updates and parking lease in {}",temp.path().display());
}

#[test]
fn spikes_require_sustained_cpu_or_an_abrupt_memory_increase() {
    let mut detector = resource::SpikeDetector::default();
    let config = TelemetryConfig::default();
    let mut point = ResourcePoint {
        timestamp: 100,
        process: "daemon".into(),
        cpu_percent: Some(90.0),
        rss_mb: Some(100.0),
        host_load: None,
    };
    assert!(!detector.observe(&point, &config));
    point.timestamp = 105;
    assert!(detector.observe(&point, &config));
    point.timestamp = 110;
    assert!(!detector.observe(&point, &config));
    point.timestamp = 200;
    point.cpu_percent = Some(0.0);
    point.rss_mb = Some(400.0);
    assert!(detector.observe(&point, &config));
}
#[test]
fn slow_query_filters_before_limiting() {
    let sql = schema::slow_operations(&TelemetryConfig::default());
    assert!(
        sql.find("HAVING count >= 3 AND p95_ms >= 100").unwrap() < sql.find("LIMIT 500").unwrap()
    );
    assert!(!sql.contains("LIMIT 1000"));
}
#[test]
fn ranking_uses_self_time_and_collapses_shared_traces() {
    let op = |name: &str, total: f64, trace: &str| OperationSummary {
        component: "git".into(),
        name: name.into(),
        count: 10,
        p95_ms: 500.0,
        max_ms: 900.0,
        total_ms: total,
        trace_id: trace.into(),
        ..Default::default()
    };
    // The handler only waits on fetch (same slowest trace); the status call is
    // an independent, smaller cost with its own trace.
    let handler = op("http.post.repos.fetch", 9000.0, "a");
    let fetch = op("git.fetch", 8800.0, "a");
    let status = op("git.status", 3000.0, "b");
    let self_ms: std::collections::HashMap<_, _> = [
        (("git".into(), "http.post.repos.fetch".into()), 200.0),
        (("git".into(), "git.fetch".into()), 8800.0),
        (("git".into(), "git.status".into()), 3000.0),
    ]
    .into();
    let found = analysis::rank(
        &[handler, fetch, status],
        &self_ms,
        &TelemetryConfig::default(),
        1,
    );
    let names: Vec<_> = found.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["git.fetch", "git.status"]);
    assert_eq!(found[0].self_ms, Some(8800.0));
    // Without self times, inclusive ranking still collapses the shared trace.
    let fallback = analysis::rank(
        &[op("parent", 9000.0, "a"), op("child", 8800.0, "a")],
        &Default::default(),
        &TelemetryConfig::default(),
        1,
    );
    assert_eq!(fallback.len(), 1);
    assert_eq!(fallback[0].name, "parent");
}
#[test]
fn trace_drilldown_is_bounded_by_the_trace_id_lookup() {
    let id = "0123456789abcdef0123456789abcdef";
    let sql = schema::trace(id, 1);
    assert!(sql.contains("FROM otto_telemetry.otel_traces_trace_id_ts WHERE TraceId="));
    assert!(sql.contains("Timestamp>=(SELECT min(Start)"));
    assert!(sql.contains("Timestamp<=(SELECT max(End)+1"));
}
#[test]
fn flush_waits_for_the_interval_and_wakes_only_when_urgent() {
    let minute = Duration::from_secs(60);
    // Nothing buffered: never flush.
    assert!(!flush_decision(false, false, None, 0).0);
    // First flush after enabling validates the pipeline and may wake.
    assert_eq!(flush_decision(true, false, None, 1), (true, true));
    // Within the interval: keep buffering.
    assert!(!flush_decision(true, false, Some(minute), 10).0);
    // Interval elapsed: flush, but do not wake an idle-stopped engine.
    assert_eq!(
        flush_decision(true, false, Some(6 * minute), 10),
        (true, false)
    );
    // Deferred too long, or queue pressure, or an explicit request: wake.
    assert_eq!(
        flush_decision(true, false, Some(31 * minute), 10),
        (true, true)
    );
    assert_eq!(
        flush_decision(true, false, Some(minute), QUEUE_LIMIT * 3 / 4),
        (true, true)
    );
    assert_eq!(flush_decision(true, true, Some(minute), 1), (true, true));
}
#[test]
fn resource_samples_collapse_to_bounded_per_minute_maxima() {
    let dropped = AtomicU64::new(0);
    let mut buffer = BTreeMap::new();
    let point = |t: i64, cpu: f64, rss: Option<f64>| ResourcePoint {
        timestamp: t,
        process: "daemon".into(),
        cpu_percent: Some(cpu),
        rss_mb: rss,
        host_load: None,
    };
    merge_point(&mut buffer, &point(120, 5.0, Some(100.0)), &dropped);
    merge_point(&mut buffer, &point(150, 40.0, None), &dropped);
    merge_point(&mut buffer, &point(179, 10.0, Some(90.0)), &dropped);
    merge_point(&mut buffer, &point(180, 1.0, Some(1.0)), &dropped);
    assert_eq!(buffer.len(), 2);
    let first = &buffer[&(120, "daemon".to_string())];
    assert_eq!(first.cpu_percent, Some(40.0));
    assert_eq!(first.rss_mb, Some(100.0));
    for minute in 0..(POINT_LIMIT as i64 + 5) {
        merge_point(
            &mut buffer,
            &point(10_000 + minute * 60, 1.0, None),
            &dropped,
        );
    }
    assert_eq!(buffer.len(), POINT_LIMIT);
    assert_eq!(dropped.load(Ordering::Relaxed), 7);
    assert!(
        !buffer.contains_key(&(120, "daemon".to_string())),
        "oldest evicted first"
    );
}
#[test]
fn collector_exporter_stats_parse_failures_and_queue_depth() {
    let text = "# HELP otelcol_exporter_queue_size Current size\n\
otelcol_exporter_queue_size{exporter=\"clickhouse/traces\",data_type=\"traces\"} 12\n\
otelcol_exporter_queue_size{exporter=\"clickhouse/logs\",data_type=\"logs\"} 3\n\
otelcol_exporter_send_failed_spans_total{exporter=\"clickhouse/traces\"} 7\n\
otelcol_exporter_send_failed_log_records_total{exporter=\"clickhouse/logs\"} 1\n\
otelcol_exporter_send_failed_metric_points_total{exporter=\"clickhouse/metrics\"} 2\n\
otelcol_exporter_sent_spans_total{exporter=\"clickhouse/traces\"} 900\n\
otelcol_exporter_sent_log_records_total{exporter=\"clickhouse/logs\"} 14\n\
otelcol_exporter_sent_metric_points_total{exporter=\"clickhouse/metrics\"} 48\n";
    assert_eq!(
        collector::parse_exporter_stats(text),
        Some(collector::ExporterStats {
            send_failed: 10,
            queue_size: 15,
            sent_spans: 900,
            failed_spans: 7,
            sent_logs: 14,
            failed_logs: 1,
            sent_metrics: 48,
            failed_metrics: 2,
        })
    );
    assert_eq!(collector::parse_exporter_stats("# nothing yet\n"), None);
}
#[tokio::test]
async fn enable_persists_a_stable_first_analysis_deadline() {
    let temp = tempfile::tempdir().unwrap();
    let usage = UsageEngine::start(
        otto_usage::UsageConfig {
            enabled: false,
            ..Default::default()
        },
        temp.path().join("usage"),
    )
    .await;
    let service = TelemetryService::start(
        usage.clone(),
        temp.path().to_path_buf(),
        TelemetryConfig::default(),
    )
    .await;
    assert!(service.overview(24).await.unwrap().operations.is_empty());
    let config = TelemetryConfig {
        enabled: true,
        ..Default::default()
    };
    tokio::time::timeout(Duration::from_secs(2), service.configure(config.clone()))
        .await
        .unwrap()
        .unwrap();
    let deadline = service.status().next_analysis_at.unwrap();
    let started = service
        .persisted
        .read()
        .unwrap()
        .schedule_started_at
        .unwrap();
    assert_eq!(
        deadline - started,
        3600,
        "first analysis runs an hour after enabling, not a day"
    );
    service.shutdown().await;
    let restarted = TelemetryService::start(usage.clone(), temp.path().to_path_buf(), config).await;
    assert_eq!(restarted.status().next_analysis_at, Some(deadline));
    restarted.shutdown().await;
    usage.shutdown().await;
}

#[tokio::test]
#[cfg(target_os = "macos")]
async fn opt_out_during_profile_setup_cannot_launch_sample() {
    let temp = tempfile::tempdir().unwrap();
    let usage = UsageEngine::start(
        otto_usage::UsageConfig {
            enabled: false,
            ..Default::default()
        },
        temp.path().into(),
    )
    .await;
    let service = TelemetryService::start(
        usage.clone(),
        temp.path().into(),
        TelemetryConfig::default(),
    )
    .await;
    // Isolate the profile gate from collector installation.
    service.enabled.store(true, Ordering::SeqCst);
    service.config.write().unwrap().native_profiling = true;
    let arrived = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    *service.profile_setup_hook.lock().unwrap() = Some((arrived.clone(), resume.clone()));
    let worker = service.clone();
    let capture = tokio::spawn(async move { worker.profile().await });
    arrived.notified().await;
    service.configure(TelemetryConfig::default()).await.unwrap();
    resume.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(1), capture)
        .await
        .expect("must reject before the three-second native sampler starts")
        .unwrap();
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("disabled during setup"));
    assert!(service.latest_profile().is_none());
    service.shutdown().await;
    usage.shutdown().await;
}

#[tokio::test]
async fn canceled_pending_export_is_accounted_without_claiming_acceptance() {
    let discarded = Arc::new(AtomicU64::new(0));
    let count = discarded.clone();
    let task = tokio::spawn(async move {
        let _pending = PendingExport {
            discarded: &count,
            count: 17,
            accepted: false,
        };
        std::future::pending::<()>().await;
    });
    tokio::task::yield_now().await;
    task.abort();
    let _ = task.await;
    assert_eq!(discarded.load(Ordering::Relaxed), 17);
    {
        let _ack = PendingExport {
            discarded: &discarded,
            count: 8,
            accepted: true,
        };
    }
    assert_eq!(discarded.load(Ordering::Relaxed), 17);
}

/// S9-03: a flush is only confirmed when the exporter counters were read and
/// every queue drained. Records still queued at the deadline (a slow / waking
/// ClickHouse) or unreadable counters are a failure: nothing counts as
/// exported and status carries an error.
#[test]
fn drain_settlement_never_claims_unconfirmed_exports() {
    use collector::ExporterStats;
    let stalled = settle(
        Some(ExporterStats {
            queue_size: 40,
            ..Default::default()
        }),
        40,
    );
    assert_eq!(
        stalled.exported, 0,
        "queued records were counted as exported"
    );
    assert_eq!(stalled.failed, 40);
    assert!(stalled.error.as_deref().is_some_and(|e| e.contains("40")));

    let unknown = settle(None, 12);
    assert_eq!((unknown.exported, unknown.failed), (0, 12));
    assert!(
        unknown.error.is_some(),
        "missing counters must not read as success"
    );

    let partial = settle(
        Some(ExporterStats {
            send_failed: 3,
            failed_spans: 3,
            sent_spans: 7,
            queue_size: 0,
            ..Default::default()
        }),
        10,
    );
    assert_eq!((partial.exported, partial.failed), (7, 3));
    assert!(partial.error.is_some());

    // S9-307: queues empty, but 4 accepted spans are neither sent nor failed
    // (a batch mid-retry when the collector stopped) — not a clean run.
    let mid_retry = ExporterStats {
        sent_spans: 6,
        ..Default::default()
    };
    assert!(!drained(&mid_retry, 10), "the drain must keep waiting");
    let settled = settle(Some(mid_retry), 10);
    assert_eq!((settled.exported, settled.failed), (6, 4));
    assert!(settled.error.as_deref().is_some_and(|e| e.contains('4')));

    let done = ExporterStats {
        sent_spans: 10,
        ..Default::default()
    };
    assert!(drained(&done, 10));
    let clean = settle(Some(done), 10);
    assert_eq!(
        clean,
        Settlement {
            exported: 10,
            failed: 0,
            error: None
        }
    );
}

/// S9-05: cancelled spans are filed under their own operation name (so they
/// neither feed the real operation's quantiles nor vanish) and keep their
/// status through the drill-down; `Unset` is not shown as "ok".
#[test]
fn cancelled_and_unset_spans_stay_distinguishable() {
    let mut s = SpanRecord::new("GET /api/v1/x", "server", 900.0);
    s.status = "cancelled".into();
    let span = &otlp::traces(&[s])["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
    assert_eq!(span["name"], "GET /api/v1/x [cancelled]");
    assert_eq!(span["status"]["code"], 0);
    assert_eq!(span["status"]["message"], "cancelled");
    assert!(span["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["key"] == "otto.status" && a["value"]["stringValue"] == "cancelled"));
    assert_eq!(span_status("Unset", Some("cancelled")), "cancelled");
    assert_eq!(span_status("Unset", None), "unset");
    assert_eq!(span_status("Error", None), "error");
    assert_eq!(span_status("Ok", None), "ok");
}

/// S9-08: resource points taken for an export that is cancelled (dropped
/// mid-send by a config change) go back into the buffer instead of vanishing.
#[tokio::test]
async fn cancelled_export_requeues_unsent_points() {
    let buffer = Arc::new(Mutex::new(BTreeMap::new()));
    let dropped = Arc::new(AtomicU64::new(0));
    let point = |t: i64| ResourcePoint {
        timestamp: t,
        process: "daemon".into(),
        cpu_percent: Some(1.0),
        rss_mb: None,
        host_load: None,
    };
    let (b, d) = (buffer.clone(), dropped.clone());
    let task = tokio::spawn(async move {
        let mut pending = PendingPoints {
            buffer: &b,
            dropped: &d,
            points: vec![point(60), point(120), point(180)],
            sent: 0,
        };
        pending.sent = 1; // first chunk acknowledged
        std::future::pending::<()>().await;
    });
    tokio::task::yield_now().await;
    task.abort();
    let _ = task.await;
    let keys: Vec<i64> = buffer.lock().unwrap().keys().map(|k| k.0).collect();
    assert_eq!(keys, vec![120, 180], "unsent points were lost on cancel");
    assert_eq!(dropped.load(Ordering::Relaxed), 0);
}

/// S9-04: the collector binary's verified digest is reused only for the
/// exact same file identity; any rewrite (new ctime/size) re-hashes.
#[tokio::test]
async fn verified_digest_cache_is_keyed_by_file_identity() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("bin");
    std::fs::write(&path, b"one").unwrap();
    let key = collector::file_key(&path).await;
    assert!(key.is_some());
    collector::remember_digest(key, "d1".into());
    assert_eq!(collector::verified_digest(key).as_deref(), Some("d1"));
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&path, b"other").unwrap();
    let changed = collector::file_key(&path).await;
    assert_ne!(changed, key);
    assert_eq!(collector::verified_digest(changed), None);
    assert_eq!(collector::verified_digest(None), None);
}

#[tokio::test]
async fn resource_sampling_continues_while_export_worker_is_blocked() {
    let temp = tempfile::tempdir().unwrap();
    let usage = UsageEngine::start(
        otto_usage::UsageConfig {
            enabled: false,
            ..Default::default()
        },
        temp.path().join("usage"),
    )
    .await;
    let service = TelemetryService::start(
        usage.clone(),
        temp.path().join("telemetry"),
        TelemetryConfig::default(),
    )
    .await;
    // The export worker needs this lock before flushing. Hold it across more
    // than two sampling periods; no collector/download/database is involved.
    let blocked_export = service.runtime.lock().await;
    service
        .configure(TelemetryConfig {
            enabled: true,
            sample_interval_secs: 2,
            ..Default::default()
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while service.last_sample.lock().unwrap().is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let first = *service.last_sample.lock().unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let subsequent = *service.last_sample.lock().unwrap();
    // Release before assertions so both passing and failing tests tear down.
    drop(blocked_export);
    service.configure(TelemetryConfig::default()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let stopped_sampling = service.last_sample.lock().unwrap().is_none();
    service.shutdown().await;
    usage.shutdown().await;
    assert!(
        stopped_sampling,
        "sampling continued after disabling collection"
    );
    assert!(
        subsequent > first,
        "sampling stopped behind the export worker"
    );
    assert!(
        service.points.lock().unwrap().is_empty(),
        "disable clears samples"
    );
    assert!(service.last_sample.lock().unwrap().is_none());
}

#[tokio::test]
async fn resource_sample_from_revoked_consent_cannot_publish_after_reenable() {
    let temp = tempfile::tempdir().unwrap();
    let usage = UsageEngine::start(
        otto_usage::UsageConfig {
            enabled: false,
            ..Default::default()
        },
        temp.path().join("usage"),
    )
    .await;
    let service = TelemetryService::start(
        usage.clone(),
        temp.path().join("telemetry"),
        TelemetryConfig::default(),
    )
    .await;
    // Drive one real sample directly so the assertion cannot be satisfied by
    // a newer background sample. No exporter or download runs in this fixture.
    for task in [&service.worker, &service.sampling_worker] {
        let task = task.lock().unwrap().take().unwrap();
        task.abort();
        let _ = task.await;
    }
    let enabled = TelemetryConfig {
        enabled: true,
        ..Default::default()
    };
    service.configure(enabled.clone()).await.unwrap();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *service.sample_publish_hook.lock().unwrap() = Some((entered.clone(), release.clone()));
    let sampling = {
        let service = service.clone();
        tokio::spawn(async move { service.sample().await.unwrap() })
    };
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    service.configure(TelemetryConfig::default()).await.unwrap();
    service.configure(enabled).await.unwrap();
    release.notify_one();
    sampling.await.unwrap();
    assert!(
        service.points.lock().unwrap().is_empty(),
        "stale sample published under renewed consent"
    );
    service.sample().await.unwrap();
    assert!(
        !service.points.lock().unwrap().is_empty(),
        "new consent cannot sample"
    );
    service.shutdown().await;
    usage.shutdown().await;
}

#[test]
fn otlp_encodes_integers_error_operation_grouped_metrics_and_batched_logs() {
    let mut s = SpanRecord::new("http.get.repos", "git", 12.5);
    s.status = "error".into();
    s.attributes
        .insert("http.response.status_code".into(), json!(502));
    s.attributes.insert("otto.cpu.percent".into(), json!(12.5));
    let trace_attrs = otlp::traces(&[s.clone()])["resourceSpans"][0]["scopeSpans"][0]["spans"][0]
        ["attributes"]
        .as_array()
        .unwrap()
        .clone();
    assert!(trace_attrs.iter().any(
        |a| a["key"] == "http.response.status_code" && a["value"] == json!({"intValue": "502"})
    ));
    assert!(trace_attrs
        .iter()
        .any(|a| a["key"] == "otto.cpu.percent" && a["value"] == json!({"doubleValue": 12.5})));

    let err_attrs = otlp::errors(&[s])["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0]
        ["attributes"]
        .as_array()
        .unwrap()
        .clone();
    assert!(err_attrs
        .iter()
        .any(|a| a["key"] == "otto.operation" && a["value"]["stringValue"] == "http.get.repos"));

    let p1 = ResourcePoint {
        timestamp: 120,
        process: "daemon".into(),
        cpu_percent: Some(5.0),
        rss_mb: Some(100.0),
        host_load: None,
    };
    let p2 = ResourcePoint {
        timestamp: 180,
        process: "host".into(),
        cpu_percent: None,
        rss_mb: None,
        host_load: Some(1.5),
    };
    let p3 = ResourcePoint {
        timestamp: 180,
        process: "daemon".into(),
        cpu_percent: Some(10.0),
        rss_mb: Some(110.0),
        host_load: None,
    };
    let m = otlp::metrics(&[p1.clone(), p2, p3.clone()]);
    let metrics = m["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
        .as_array()
        .unwrap();
    assert_eq!(
        metrics.len(),
        3,
        "grouped into at most 3 Metric descriptors"
    );
    assert_eq!(
        metrics[0]["gauge"]["dataPoints"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        metrics[1]["gauge"]["dataPoints"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        metrics[2]["gauge"]["dataPoints"].as_array().unwrap().len(),
        1
    );

    let (batched, count) = otlp::batch_logs(&[otlp::spike(&p1), otlp::spike(&p3)]);
    assert_eq!(count, 2);
    assert_eq!(batched["resourceLogs"].as_array().unwrap().len(), 1);
    assert_eq!(
        batched["resourceLogs"][0]["scopeLogs"][0]["logRecords"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn self_times_filters_candidate_names_and_skips_empty() {
    let c = TelemetryConfig::default();
    assert!(schema::self_times(&c, &[]).is_none());
    assert!(schema::self_times(&c, &["bad'; DROP TABLE"]).is_none());
    let sql = schema::self_times(
        &c,
        &[
            "http.get.repos",
            "git.fetch [cancelled]",
            "http.get.repos",
            "bad'; DROP TABLE",
        ],
    )
    .unwrap();
    assert!(sql.contains("AND p.SpanName IN ('http.get.repos','git.fetch [cancelled]')"));
    assert!(sql.contains("AND TraceId IN (SELECT DISTINCT TraceId FROM otto_telemetry.otel_traces"));
    assert!(sql.contains("quantileExact(0.99)(toFloat64(p.Duration))/1e6 p99_ms"));
    assert!(!sql.contains("DROP TABLE"));
}

#[test]
fn span_child_and_otto_route_validation() {
    let parent = SpanRecord::new("http.get.repos", "git", 10.0);
    let mut child = SpanRecord::child("git.status", "git", &parent.trace_id, &parent.span_id);
    assert_eq!(child.trace_id, parent.trace_id);
    assert_eq!(
        child.parent_span_id.as_deref(),
        Some(parent.span_id.as_str())
    );
    assert!(valid_id(&child.span_id, 16));
    assert!(child.validate().is_ok());

    for good in [
        "/agents",
        "/settings/self-improvement",
        "/skills-eval/bundled",
    ] {
        child.attributes.insert("otto.route".into(), json!(good));
        assert!(child.validate().is_ok(), "{good}");
    }
    for bad in [
        "/",
        "agents",
        "/agents/",
        "/agents//sub",
        "/git?foo=1",
        "/git#frag",
        "/Git/Repo",
        "/git/0195f7a0-1234-7000-8000-abcdef123456",
        "/git/deadbeef",
        "/git/12345",
        "/a/b/c/d",
    ] {
        child.attributes.insert("otto.route".into(), json!(bad));
        assert!(child.validate().is_err(), "accepted {bad}");
    }
}

#[test]
fn all_drained_waits_for_logs_and_metric_points() {
    let exported = ExportedCounts {
        spans: 5,
        logs: 2,
        metric_points: 6,
    };
    let mut stats = collector::ExporterStats {
        sent_spans: 5,
        sent_logs: 1,
        sent_metrics: 6,
        ..Default::default()
    };
    assert!(!all_drained(&stats, exported));
    stats.failed_logs = 1;
    assert!(all_drained(&stats, exported));
    stats.sent_metrics = 4;
    assert!(!all_drained(&stats, exported));
    stats.failed_metrics = 2;
    assert!(all_drained(&stats, exported));
}

#[tokio::test]
async fn record_validated_batch_enqueues_once_and_respects_queue_limit() {
    let temp = tempfile::tempdir().unwrap();
    let usage = UsageEngine::start(
        otto_usage::UsageConfig {
            enabled: false,
            ..Default::default()
        },
        temp.path().join("usage"),
    )
    .await;
    let service = TelemetryService::start(
        usage.clone(),
        temp.path().join("telemetry"),
        TelemetryConfig::default(),
    )
    .await;
    service.enable_ingestion_for_tests();
    let batch: Vec<_> = (0..10)
        .map(|_| SpanRecord::new("ui.render", "agents", 2.0))
        .collect();
    assert_eq!(service.record_validated_batch(batch), 10);
    assert_eq!(service.status().queued, 10);
    let overflow: Vec<_> = (0..QUEUE_LIMIT)
        .map(|_| SpanRecord::new("ui.render", "agents", 2.0))
        .collect();
    assert_eq!(service.record_validated_batch(overflow), QUEUE_LIMIT - 10);
    assert_eq!(service.status().queued, QUEUE_LIMIT);
    assert_eq!(service.status().dropped, 10);
    service.shutdown().await;
    usage.shutdown().await;
}
