//! Reproducible empirical benchmark for multi-agent (>3 panes) PTY resize,
//! `vt100::Grid::rewrap()`, and concurrent snapshot/resync attaches.
//!
//! Gated behind `OTTO_PERF=1` so normal `cargo test` runs stay fast and hermetic:
//!
//!     OTTO_PERF=1 cargo test --release -p otto-pty --test perf_resize_snapshot_bench -- --nocapture

use std::num::NonZeroU16;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use otto_pty::holder::{self, HolderConfig, HolderLauncher};
use otto_pty::{CommandSpec, PtyHandle, EMULATOR_SCROLLBACK_LINES, SHALLOW_MIRROR_SCROLLBACK};

/// Holder entry point when this test binary re-execs itself as a pty-holder.
#[test]
fn holder_entry() {
    holder::run_if_holder_process();
}

fn holder_config(dir: &Path) -> HolderConfig {
    let launcher = HolderLauncher::current_exe(vec![
        "holder_entry".into(),
        "--exact".into(),
        "--nocapture".into(),
        "--test-threads=1".into(),
    ])
    .expect("current exe");
    let mut cfg = HolderConfig::new(dir.join("h"), launcher);
    cfg.exit_linger = Duration::from_secs(10);
    cfg
}

fn short_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("pb")
        .tempdir_in("/tmp")
        .expect("tempdir")
}

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v).unwrap()
}

fn sh(script: &str) -> CommandSpec {
    CommandSpec {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: Some("/tmp".into()),
        env: vec![],
    }
}

fn wait_until(what: &str, within: Duration, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {what}");
}

/// 15 rapid width steps from 160 down to 120 cols (simulating drag / sidebar toggle).
const RESIZE_STEPS: [u16; 15] = [
    158, 155, 152, 149, 146, 143, 140, 137, 134, 131, 128, 125, 123, 121, 120,
];

fn build_4000_row_parser() -> vt100::Parser {
    let row: String = (0..19)
        .map(|k| format!("\x1b[{}m{:08}", 31 + (k % 7), k * 1000))
        .collect();
    let mut parser = vt100::Parser::new(nz(40), nz(160), EMULATOR_SCROLLBACK_LINES);
    for i in 0..(EMULATOR_SCROLLBACK_LINES + 40) {
        parser.process(format!("{i:05} {row}\x1b[0m\r\n").as_bytes());
    }
    parser
}

#[test]
fn bench_8_agents_4000_rows_15_rapid_width_resizes() {
    if std::env::var("OTTO_PERF").ok().as_deref() != Some("1") {
        eprintln!("skipped: set OTTO_PERF=1 to run perf_resize_snapshot_bench");
        return;
    }

    const AGENTS: usize = 8;

    // ── Part A: 8 concurrent vt100::Parser instances (4,000 rows × 160 cols) ──
    let parsers: Vec<vt100::Parser> = (0..AGENTS).map(|_| build_4000_row_parser()).collect();
    let (sample_rows, sample_cells) = parsers[0].screen().scrollback_stats();
    let cell_bytes = std::mem::size_of::<vt100::Cell>();
    eprintln!(
        "[bench-resize-vt100] setup: {AGENTS} agents, {sample_rows} scrollback rows, {sample_cells} cells ({:.2} MiB/agent, {cell_bytes} B/cell)",
        (sample_cells * cell_bytes) as f64 / (1024.0 * 1024.0)
    );

    let barrier = Arc::new(Barrier::new(AGENTS));
    let total_rewrap_ns = Arc::new(AtomicUsize::new(0));
    let start_all = Instant::now();
    let threads: Vec<_> = parsers
        .into_iter()
        .map(|mut parser| {
            let barrier = Arc::clone(&barrier);
            let total_rewrap_ns = Arc::clone(&total_rewrap_ns);
            std::thread::spawn(move || {
                barrier.wait();
                let t0 = Instant::now();
                for &cols in &RESIZE_STEPS {
                    parser.screen_mut().set_size(nz(40), nz(cols));
                }
                let elapsed = t0.elapsed();
                total_rewrap_ns.fetch_add(elapsed.as_nanos() as usize, Ordering::Relaxed);
                // Verify scrollback formatting still intact after narrowing to 120 cols.
                let formatted = parser
                    .screen()
                    .scrollback_rows_formatted(EMULATOR_SCROLLBACK_LINES);
                assert!(formatted.contains("03900 "));
                assert!(formatted.contains("03999 "));
                elapsed
            })
        })
        .collect();
    let per_agent: Vec<Duration> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    let wall_vt100 = start_all.elapsed();
    let cpu_total_ms = total_rewrap_ns.load(Ordering::Relaxed) as f64 / 1e6;
    let avg_agent_ms = per_agent.iter().map(|d| d.as_secs_f64() * 1e3).sum::<f64>() / AGENTS as f64;
    let max_agent_ms = per_agent
        .iter()
        .map(|d| d.as_secs_f64() * 1e3)
        .fold(0.0f64, f64::max);
    eprintln!(
        "[bench-resize-vt100] 8 agents × {} steps = {} rewraps: wall={:.2} ms, avg/agent={:.2} ms, max/agent={:.2} ms, sum_cpu={:.2} ms",
        RESIZE_STEPS.len(),
        AGENTS * RESIZE_STEPS.len(),
        wall_vt100.as_secs_f64() * 1e3,
        avg_agent_ms,
        max_agent_ms,
        cpu_total_ms,
    );

    // Also measure 8 agents × 1 coalesced width resize (160→120) — what pty-holder executes
    // when a rapid burst of 15 queued ControlOp::Resize frames coalesces into the final size.
    let parsers_coalesced: Vec<vt100::Parser> =
        (0..AGENTS).map(|_| build_4000_row_parser()).collect();
    let barrier_c = Arc::new(Barrier::new(AGENTS));
    let coal_ns = Arc::new(AtomicUsize::new(0));
    let t_coal_all = Instant::now();
    let coal_threads: Vec<_> = parsers_coalesced
        .into_iter()
        .map(|mut parser| {
            let barrier = Arc::clone(&barrier_c);
            let coal_ns = Arc::clone(&coal_ns);
            std::thread::spawn(move || {
                barrier.wait();
                let t0 = Instant::now();
                parser
                    .screen_mut()
                    .set_size(nz(40), nz(*RESIZE_STEPS.last().unwrap()));
                let elapsed = t0.elapsed();
                coal_ns.fetch_add(elapsed.as_nanos() as usize, Ordering::Relaxed);
                elapsed
            })
        })
        .collect();
    let coal_per: Vec<Duration> = coal_threads
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect();
    let coal_wall = t_coal_all.elapsed();
    let coal_cpu_ms = coal_ns.load(Ordering::Relaxed) as f64 / 1e6;
    let coal_avg_ms = coal_per.iter().map(|d| d.as_secs_f64() * 1e3).sum::<f64>() / AGENTS as f64;
    eprintln!(
        "[bench-resize-vt100-coalesced] 8 agents × 1 coalesced step = {} rewraps: wall={:.2} ms, avg/agent={:.2} ms, sum_cpu={:.2} ms",
        AGENTS,
        coal_wall.as_secs_f64() * 1e3,
        coal_avg_ms,
        coal_cpu_ms,
    );

    // ── Part B: 8 real pty-holder processes receiving 15 rapid width resizes + SIGWINCH count ──
    let dir = short_tempdir();
    let cfg = holder_config(dir.path());
    // Emit 4,000 ~155-col ANSI-styled rows, then install a SIGWINCH counter and wait for "R\n".
    let script = r#"
awk 'BEGIN{
  s="";
  for(k=0;k<18;k++) s=s sprintf("\033[%dmseg%02d___", 31+(k%7), k);
  for(i=0;i<4040;i++) printf "%05d %s\033[0m\n", i, s;
}'
w=0
trap 'w=$((w+1))' WINCH
printf 'BENCH_READY\n'
while :; do
  if read line; then
    case "$line" in
      REPORT) printf 'WINCH_TOTAL=%d\n' "$w"; break ;;
    esac
  fi
done
sleep 0.2
"#;

    let handles: Vec<Arc<PtyHandle>> = (0..AGENTS)
        .map(|i| {
            Arc::new(
                PtyHandle::spawn_held(&cfg, &sh(script), 160, 40, serde_json::json!({ "idx": i }))
                    .expect("spawn held"),
            )
        })
        .collect();

    for (i, h) in handles.iter().enumerate() {
        wait_until(&format!("agent {i} ready"), Duration::from_secs(20), || {
            h.screen_rows().iter().any(|r| r.contains("BENCH_READY"))
        });
    }
    // Give the shell a moment to settle in `read`.
    std::thread::sleep(Duration::from_millis(100));

    let barrier = Arc::new(Barrier::new(AGENTS));
    let t_burst_start = Instant::now();
    let resize_threads: Vec<_> = handles
        .iter()
        .map(|h| {
            let h = Arc::clone(h);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                let t0 = Instant::now();
                for &cols in &RESIZE_STEPS {
                    h.resize(cols, 40).expect("resize");
                }
                t0.elapsed()
            })
        })
        .collect();
    let resize_durs: Vec<Duration> = resize_threads
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect();
    let burst_wall = t_burst_start.elapsed();

    // Wait briefly so all holders finish applying queued resizes and children process SIGWINCH.
    std::thread::sleep(Duration::from_millis(400));

    let mut total_winch = 0usize;
    let mut per_winch = Vec::with_capacity(AGENTS);
    for (i, h) in handles.iter().enumerate() {
        assert_eq!(h.size(), (120, 40), "agent {i} final size");
        h.write(b"REPORT\n").expect("report");
        wait_until(
            &format!("agent {i} WINCH_TOTAL"),
            Duration::from_secs(10),
            || h.screen_rows().iter().any(|r| r.contains("WINCH_TOTAL=")),
        );
        let count = h
            .screen_rows()
            .iter()
            .find_map(|r| {
                r.split("WINCH_TOTAL=")
                    .nth(1)
                    .and_then(|rest| rest.trim().parse::<usize>().ok())
            })
            .unwrap_or(0);
        total_winch += count;
        per_winch.push(count);
    }

    let max_resize_ms = resize_durs
        .iter()
        .map(|d| d.as_secs_f64() * 1e3)
        .fold(0.0f64, f64::max);
    eprintln!(
        "[bench-resize-held] 8 real pty-holders × {} steps: burst_wall={:.2} ms, max_agent={:.2} ms, total_SIGWINCH={} (per_agent={:?})",
        RESIZE_STEPS.len(),
        burst_wall.as_secs_f64() * 1e3,
        max_resize_ms,
        total_winch,
        per_winch,
    );

    // ── Part C: 8 concurrent agent snapshot attaches with mid-flight grid_revision tick ──
    // Reset all 8 agents to 160×40 cleanly (spawn fresh or reuse alive? Wait: script broke after REPORT,
    // so spawn 8 fresh long-lived holders for snapshot bench).
    for h in handles {
        let _ = h.kill();
    }

    let snap_script = r#"
awk 'BEGIN{
  s="";
  for(k=0;k<18;k++) s=s sprintf("\033[%dmseg%02d___", 31+(k%7), k);
  for(i=0;i<4040;i++) printf "%05d %s\033[0m\n", i, s;
}'
printf 'SNAP_READY\n'
exec cat
"#;
    let snap_handles: Vec<Arc<PtyHandle>> = (0..AGENTS)
        .map(|i| {
            Arc::new(
                PtyHandle::spawn_held(
                    &cfg,
                    &sh(snap_script),
                    160,
                    40,
                    serde_json::json!({ "s": i }),
                )
                .expect("spawn snap held"),
            )
        })
        .collect();
    for (i, h) in snap_handles.iter().enumerate() {
        wait_until(
            &format!("snap agent {i} ready"),
            Duration::from_secs(20),
            || h.screen_rows().iter().any(|r| r.contains("SNAP_READY")),
        );
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();

    // Measure BEFORE pattern: SNAPSHOT_CONCURRENCY=4, 4,000-line IPC, mid-flight grid_revision discard+retry.
    let (before_ms, before_ipcs, before_bytes) = rt.block_on(async {
        let sem = Arc::new(tokio::sync::Semaphore::new(4));
        let ipcs = Arc::new(AtomicUsize::new(0));
        let bytes = Arc::new(AtomicUsize::new(0));
        let t0 = Instant::now();
        let mut tasks = Vec::new();
        for h in &snap_handles {
            let h = Arc::clone(h);
            let sem = Arc::clone(&sem);
            let ipcs = Arc::clone(&ipcs);
            let bytes = Arc::clone(&bytes);
            tasks.push(tokio::spawn(async move {
                // Attempt 1 (mid-flight grid_revision tick invalidates it -> discarded!)
                let permit = sem.clone().acquire_owned().await.unwrap();
                let h1 = Arc::clone(&h);
                let rev1 = h1.grid_revision();
                let (d1, _rx) = tokio::task::spawn_blocking(move || {
                    let _p = permit;
                    let (cap, rx) = h1.capture_and_subscribe_lines(EMULATOR_SCROLLBACK_LINES);
                    (cap.format(EMULATOR_SCROLLBACK_LINES), rx)
                })
                .await
                .unwrap();
                ipcs.fetch_add(1, Ordering::Relaxed);
                bytes.fetch_add(d1.len(), Ordering::Relaxed);
                // Simulate mid-flight resize ticking grid_revision.
                let _ = h.resize(150, 40);
                if h.grid_revision() != rev1 {
                    // Old behavior: discard d1 and re-request full 4,000-line IPC!
                    let permit2 = sem.clone().acquire_owned().await.unwrap();
                    let h2 = Arc::clone(&h);
                    let (d2, _rx2) = tokio::task::spawn_blocking(move || {
                        let _p = permit2;
                        let (cap, rx) = h2.capture_and_subscribe_lines(EMULATOR_SCROLLBACK_LINES);
                        (cap.format(EMULATOR_SCROLLBACK_LINES), rx)
                    })
                    .await
                    .unwrap();
                    ipcs.fetch_add(1, Ordering::Relaxed);
                    bytes.fetch_add(d2.len(), Ordering::Relaxed);
                }
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        (
            t0.elapsed().as_secs_f64() * 1e3,
            ipcs.load(Ordering::Relaxed),
            bytes.load(Ordering::Relaxed),
        )
    });
    eprintln!(
        "[bench-snap-before] 8 concurrent attaches (conc=4, 4000-line IPC + mid-flight discard): wall={before_ms:.2} ms, holder_ipcs={before_ipcs}, total_ansi_bytes={before_bytes} ({:.2} MiB)",
        before_bytes as f64 / (1024.0 * 1024.0)
    );

    // Measure AFTER deep attach pattern: SNAPSHOT_CONCURRENCY=12, 4,000-line zero-copy IPC,
    // mid-flight grid_revision emits 0-line Mirror repaint (0 second holder IPC, 0 discard!).
    let (after_deep_ms, after_deep_ipcs, after_deep_bytes) = rt.block_on(async {
        let sem = Arc::new(tokio::sync::Semaphore::new(12));
        let ipcs = Arc::new(AtomicUsize::new(0));
        let bytes = Arc::new(AtomicUsize::new(0));
        let t0 = Instant::now();
        let mut tasks = Vec::new();
        for h in &snap_handles {
            let h = Arc::clone(h);
            let sem = Arc::clone(&sem);
            let ipcs = Arc::clone(&ipcs);
            let bytes = Arc::clone(&bytes);
            tasks.push(tokio::spawn(async move {
                let permit = sem.clone().acquire_owned().await.unwrap();
                let h1 = Arc::clone(&h);
                let rev1 = h1.grid_revision();
                let (d1, _rx) = tokio::task::spawn_blocking(move || {
                    let _p = permit;
                    let (cap, rx) = h1.capture_and_subscribe_lines(EMULATOR_SCROLLBACK_LINES);
                    (cap.into_formatted_bytes(EMULATOR_SCROLLBACK_LINES), rx)
                })
                .await
                .unwrap();
                ipcs.fetch_add(1, Ordering::Relaxed);
                bytes.fetch_add(d1.len(), Ordering::Relaxed);
                // Mid-flight resize ticks grid_revision.
                let _ = h.resize(140, 40);
                if h.grid_revision() != rev1 {
                    // W2-A1: keep d1, emit 0-line screen repaint straight from Mirror (0 IPC!).
                    let (cap, _rx2) = h.capture_mirror_and_subscribe();
                    let repaint = cap.into_formatted_bytes(0);
                    bytes.fetch_add(repaint.len(), Ordering::Relaxed);
                }
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        (
            t0.elapsed().as_secs_f64() * 1e3,
            ipcs.load(Ordering::Relaxed),
            bytes.load(Ordering::Relaxed),
        )
    });
    eprintln!(
        "[bench-snap-after-deep] 8 concurrent attaches (conc=12, 4000-line zero-copy + 0-line mirror repaint on tick): wall={after_deep_ms:.2} ms, holder_ipcs={after_deep_ipcs}, total_ansi_bytes={after_deep_bytes} ({:.2} MiB)",
        after_deep_bytes as f64 / (1024.0 * 1024.0)
    );

    // Measure AFTER viewport-first shallow attach/resync: SNAPSHOT_CONCURRENCY=12,
    // SHALLOW_MIRROR_SCROLLBACK (64 lines) from Mirror + 0-line Mirror repaint on tick -> 0 IPC!
    let (after_shallow_ms, after_shallow_ipcs, after_shallow_bytes) = rt.block_on(async {
        let sem = Arc::new(tokio::sync::Semaphore::new(12));
        let bytes = Arc::new(AtomicUsize::new(0));
        let t0 = Instant::now();
        let mut tasks = Vec::new();
        for h in &snap_handles {
            let h = Arc::clone(h);
            let sem = Arc::clone(&sem);
            let bytes = Arc::clone(&bytes);
            tasks.push(tokio::spawn(async move {
                let permit = sem.clone().acquire_owned().await.unwrap();
                let h1 = Arc::clone(&h);
                let rev1 = h1.grid_revision();
                let (d1, _rx) = tokio::task::spawn_blocking(move || {
                    let _p = permit;
                    let (cap, rx) = h1.capture_mirror_and_subscribe();
                    (cap.into_formatted_bytes(SHALLOW_MIRROR_SCROLLBACK), rx)
                })
                .await
                .unwrap();
                bytes.fetch_add(d1.len(), Ordering::Relaxed);
                // Mid-flight resize ticks grid_revision.
                let _ = h.resize(130, 40);
                if h.grid_revision() != rev1 {
                    let permit2 = sem.clone().acquire_owned().await.unwrap();
                    let h2 = Arc::clone(&h);
                    let (d2, _rx2) = tokio::task::spawn_blocking(move || {
                        let _p = permit2;
                        let (cap, rx) = h2.capture_mirror_and_subscribe();
                        (cap.into_formatted_bytes(0), rx)
                    })
                    .await
                    .unwrap();
                    bytes.fetch_add(d2.len(), Ordering::Relaxed);
                }
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        (
            t0.elapsed().as_secs_f64() * 1e3,
            0usize,
            bytes.load(Ordering::Relaxed),
        )
    });
    eprintln!(
        "[bench-snap-after-shallow] 8 concurrent attaches/resyncs (conc=12, 64-line Mirror + 0-line mirror repaint on tick): wall={after_shallow_ms:.2} ms, holder_ipcs={after_shallow_ipcs}, total_ansi_bytes={after_shallow_bytes} ({:.2} KiB)",
        after_shallow_bytes as f64 / 1024.0
    );

    for h in snap_handles {
        let _ = h.kill();
    }
}
