//! ottod — the Otto daemon binary.
//!
//! Opens the SQLite store, wires secrets + RBAC + the event bus into
//! `otto_server::build_router`, and serves on 127.0.0.1:<port> (plus an
//! optional 0.0.0.0 listener controlled by the `network_listener` setting).

// The MCP tool catalog (`mcp_tools::tool_catalog`) is one large `json!` literal;
// it outgrew the default macro recursion limit as tools were added.
#![recursion_limit = "512"]

mod cases;
mod config;
mod context_sweep;
mod housekeeping;
mod mcp_server;
mod mcp_tools;
mod profile_lock;
#[cfg(feature = "embed-ui")]
mod ui_assets;

use std::future::IntoFuture;
use std::process::ExitCode;
use std::sync::Arc;

use otto_server::boot::{self, BootConfig, BootPhases, BuiltCtx};
use otto_server::modules::module_routers;
use otto_server::{build_router_with_assets, ServerCtx};
use otto_state::SettingsRepo;
use tokio::sync::watch;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Layer;

use crate::config::Config;

fn main() -> ExitCode {
    // `ottod prewarm-exec`: zero-work exit used by the desktop supervisor to
    // warm macOS's per-inode AMFI/syspolicyd code-signature verification cache
    // on a freshly cloned binary BEFORE `launchctl bootout` stops the old daemon.
    if std::env::args().nth(1).as_deref() == Some("prewarm-exec") {
        return ExitCode::SUCCESS;
    }
    // `ottod lsp jenkinsfile`: the Jenkinsfile language server (otto_jenkins::lsp),
    // spawned over stdio by the IDE's language-server pool. It needs none of the
    // daemon's setup and stays small (design jenkins-devops.md §6: under 60 MiB).
    if std::env::args().nth(1).as_deref() == Some("lsp")
        && std::env::args().nth(2).as_deref() == Some("jenkinsfile")
    {
        return ExitCode::from(otto_jenkins::lsp::run_stdio().clamp(0, 255) as u8);
    }
    // `ottod pty-holder`: a detached process that owns ONE session's PTY so the
    // session survives a daemon restart (otto_pty::holder). Dispatched before
    // anything else — it inherits the daemon's already-augmented environment,
    // must not open the daemon's logs, and talks to its launcher on stdout.
    if std::env::args().nth(1).as_deref() == Some("pty-holder") {
        return ExitCode::from(otto_sessions::pty_holder::run_from_stdin().clamp(0, 255) as u8);
    }
    if std::env::args().nth(1).as_deref() == Some("runtime-holder") {
        return ExitCode::from(
            otto_agent_protocol::holder::run_from_args_and_stdin().clamp(0, 255) as u8,
        );
    }
    // `ottod cases record|replay`: the Thread Flows record/replay gate (cases.rs).
    // A plain std CLI: no daemon, no runtime, no network; the exit code is the verdict.
    if std::env::args().nth(1).as_deref() == Some("cases") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        return ExitCode::from(cases::run(&args));
    }
    if std::env::args().nth(1).as_deref() == Some("room-ocr") {
        return if otto_server::run_room_ocr_helper() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    // `ottod apiclient-script`: one API-client pre/post script, out of
    // process so a runaway / OOM script never takes the daemon down.
    if std::env::args().nth(1).as_deref() == Some(otto_server::API_SCRIPT_HELPER_ARG) {
        return if otto_server::run_api_script_helper() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    // Subcommand dispatch. `ottod mcp-tools` runs the first-party read-only MCP
    // tool server (Task B2b) over stdio instead of starting the daemon. It is
    // spawned as a child of an agent's CLI via the workspace `.mcp.json`, talks
    // JSON-RPC on stdin/stdout, and calls back into the running daemon. No
    // tracing-to-stderr setup or PATH augmentation here — stdout/stdin are the
    // MCP transport and neither MCP subcommand spawns external CLIs.
    // Only `mcp-tools` is intercepted; any other argv falls through to the
    // daemon (back-compat: the daemon historically ignores extra argv, and a
    // leading flag like `--version` should keep the daemon's behaviour).
    if std::env::args().nth(1).as_deref() == Some("mcp-tools") {
        // One stdio relay per agent session: a current-thread runtime, not a
        // worker per core (a multi-thread runtime started ~18 threads and
        // ~12 MB RSS in every per-session bridge). Blocking work (stdin, DB
        // file I/O) still goes to tokio's on-demand blocking pool.
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                eprintln!("ottod mcp-tools: tokio runtime: {e}");
                return ExitCode::FAILURE;
            }
        };
        return match runtime.block_on(mcp_tools::run()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("ottod mcp-tools: {e}");
                ExitCode::FAILURE
            }
        };
    }

    // `ottod mcp-server` runs the OUTWARD "Otto as an MCP server" over stdio: an
    // external agent (Claude Code, Copilot, …) launches it with an `OTTO_API_TOKEN`
    // (a restricted `kind='mcp'` token) and calls the eight `otto.*` tools, every
    // one governed by the control plane (design §7).
    if std::env::args().nth(1).as_deref() == Some("mcp-server") {
        // One stdio relay per agent session: a current-thread runtime, not a
        // worker per core (a multi-thread runtime started ~18 threads and
        // ~12 MB RSS in every per-session bridge). Blocking work (stdin, DB
        // file I/O) still goes to tokio's on-demand blocking pool.
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                eprintln!("ottod mcp-server: tokio runtime: {e}");
                return ExitCode::FAILURE;
            }
        };
        return match runtime.block_on(mcp_server::run()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("ottod mcp-server: {e}");
                ExitCode::FAILURE
            }
        };
    }

    if let Ok(exe) = std::env::current_exe() {
        otto_server::register_api_script_host(exe);
    }
    augment_path();

    let cfg = Config::load();
    // Hold ownership through runtime shutdown too: a blocking task can outlive
    // run() while the runtime drains. Acquire before profile/log mutations.
    let _profile_lock = match profile_lock::acquire(&cfg.data_dir) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("ottod: {error}");
            return ExitCode::FAILURE;
        }
    };

    // Tracing: daily-rolling file in ~/Library/Logs/Otto/ AND stderr.
    let log_dir = cfg.log_dir();
    if let Err(e) = std::fs::create_dir_all(&log_dir) {
        eprintln!("ottod: cannot create log dir {}: {e}", log_dir.display());
        return ExitCode::FAILURE;
    }
    // Daily files, the newest MAX_LOG_FILES kept (the appender prunes older
    // `ottod.log.*` on rotation — they used to accumulate forever).
    let file_appender = match tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("ottod.log")
        .max_log_files(MAX_LOG_FILES)
        .build(&log_dir)
    {
        Ok(a) => a,
        Err(e) => {
            eprintln!("ottod: cannot open log file in {}: {e}", log_dir.display());
            return ExitCode::FAILURE;
        }
    };
    let (file_writer, _guard) = tracing_appender::non_blocking(file_appender);
    // Under launchd, stderr is an append-only file (StandardErrorPath) that
    // nothing rotates: mirror only warnings and errors there — the full log
    // is in the rotating file. A terminal / test harness still gets it all.
    let stderr_level = if std::env::var("XPC_SERVICE_NAME").as_deref() == Ok("com.otto.daemon") {
        tracing_subscriber::filter::LevelFilter::WARN
    } else {
        tracing_subscriber::filter::LevelFilter::TRACE
    };
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=warn".into()),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_filter(stderr_level),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(file_writer),
        )
        .init();
    install_panic_hook();

    raise_nofile_limit();

    // Cap worker threads (4..=6 by default, overridable via OTTO_TOKIO_WORKERS)
    // and blocking pool (64) so an idle daemon on high-core Macs doesn't hold
    // dozens of idle thread stacks in RSS.
    let workers = std::env::var("OTTO_TOKIO_WORKERS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get().clamp(4, 6))
                .unwrap_or(4)
        });
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .max_blocking_threads(64)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!("tokio runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let code = match runtime.block_on(run(cfg)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("ottod failed: {e}");
            ExitCode::FAILURE
        }
    };
    // Dropping a Runtime waits, unbounded, for in-flight `spawn_blocking`
    // work (a usage-tailer transcript rebuild, a long `git` call): a stop
    // during one would hang past "ottod stopped" until launchd's SIGKILL.
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN_CAP);
    code
}

/// Daily `ottod.log.*` files kept (≈ a month).
const MAX_LOG_FILES: usize = 30;

/// How long the HTTP servers may drain in-flight requests after the shutdown
/// signal. launchd SIGKILLs at `ExitTimeOut` (30 s in the plist); the drain
/// plus the bounded teardown steps below must fit well inside it.
const HTTP_DRAIN_CAP: std::time::Duration = std::time::Duration::from_secs(3);

/// The whole post-drain teardown (sessions, live browser, telemetry,
/// ClickHouse) shares this one deadline. Worst case from SIGTERM: the 3 s
/// drain, 1 s of secondary listeners, this 18 s and the 2 s runtime shutdown
/// make 24 s, leaving ≥6 s of launchd's 30 s `ExitTimeOut` for the log flush.
/// The deadline is also capped at [`STOP_BUDGET`] after the SIGNAL (see
/// [`teardown_deadline`]): a signal that landed mid-boot already spent part
/// of launchd's clock before the teardown started.
const TEARDOWN_BUDGET: std::time::Duration = std::time::Duration::from_secs(18);

/// Signal → end of teardown, at most. launchd's `ExitTimeOut` (30 s) is
/// measured from the SIGTERM, not from the end of boot; this plus
/// [`RUNTIME_SHUTDOWN_CAP`] keeps ≥3 s of it for the log flush.
const STOP_BUDGET: std::time::Duration = std::time::Duration::from_secs(25);

/// Reserved out of [`TEARDOWN_BUDGET`] for the ClickHouse stop (SIGTERM →
/// flush → release the data-dir lock): the earlier steps can never eat it.
const CLICKHOUSE_RESERVE: std::time::Duration = std::time::Duration::from_secs(6);

/// How long the tokio runtime may wait for blocking tasks after `run`.
const RUNTIME_SHUTDOWN_CAP: std::time::Duration = std::time::Duration::from_secs(2);

/// Route panics through tracing (file log, with a backtrace) and straight to
/// stderr (unbuffered — launchd's StandardErrorPath), then chain the default
/// hook. Before this a panicking worker left no trace in ottod.log: tokio
/// caught it and the default hook wrote one line to a stderr nobody kept.
fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        let thread = std::thread::current()
            .name()
            .unwrap_or("<unnamed>")
            .to_string();
        tracing::error!(target: "panic", %thread, "PANIC: {info}\nbacktrace:\n{backtrace}");
        // The file writer is non-blocking (a background thread): if this panic
        // is about to abort the process that line may never land — stderr is
        // written synchronously, so the backtrace survives either way.
        eprintln!("ottod PANIC on thread {thread}: {info}\nbacktrace:\n{backtrace}");
        default_hook(info);
    }));
}

/// Raise the soft `RLIMIT_NOFILE` as far as the hard limit allows (capped at
/// 65536). launchd starts agents with a 256-descriptor soft limit, and every
/// live PTY session costs ~3 descriptors on top of sockets, SQLite and
/// ClickHouse — a daemon carrying a fleet of agent sessions hit the cap and
/// EVERYTHING failed at once: `accept()` (the UI's "slow keystrokes"), spawns
/// ("spawn claude: Too many open files (os error 24)"), state writes. Raising
/// the soft limit needs no privileges. On macOS `setrlimit` rejects values
/// above `OPEN_MAX` when the hard limit is unlimited, so fall back to that.
fn raise_nofile_limit() {
    use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};
    let lim = getrlimit(Resource::Nofile);
    let target = lim.maximum.map_or(65536, |h| h.min(65536));
    match lim.current {
        None => return,                       // already unlimited
        Some(cur) if cur >= target => return, // already high enough
        _ => {}
    }
    let try_set = |cur: u64| {
        setrlimit(
            Resource::Nofile,
            Rlimit {
                current: Some(cur),
                maximum: lim.maximum,
            },
        )
        .is_ok()
    };
    // macOS rejects soft values above OPEN_MAX (10240) when the hard limit is
    // reported unlimited — retry at that ceiling.
    let new = if try_set(target) {
        target
    } else if target > 10240 && try_set(10240) {
        10240
    } else {
        tracing::warn!(
            "could not raise open-file limit past {:?}; heavy agent load may hit it",
            lim.current
        );
        return;
    };
    tracing::info!("raised open-file soft limit {:?} -> {new}", lim.current);
}

async fn run(cfg: Config) -> Result<(), String> {
    tracing::info!(
        "ottod {} starting (data dir {})",
        env!("CARGO_PKG_VERSION"),
        cfg.data_dir.display()
    );

    // Graceful shutdown signal (ctrl_c or SIGTERM) fanned out via watch —
    // installed FIRST, before any boot step: with the default action a
    // SIGTERM mid-boot (a deploy kickstart, the supervisor, a user quit)
    // killed the process inside the pre-migration snapshot or a compaction.
    // A signal during boot is remembered WITH its instant: boot finishes
    // only the step it is in (the snapshot / migration / compaction in
    // `open_state` must never be cut short), then skips everything after —
    // schedulers, channel bridges, serving — and tears down against a
    // deadline anchored at the signal, since launchd's ExitTimeOut is too.
    let (shutdown_tx, shutdown_rx) = watch::channel::<Option<std::time::Instant>>(None);
    let signals = ShutdownSignals::install();
    #[cfg(target_os = "macos")]
    spawn_malloc_pressure_relief();
    tokio::spawn(async move {
        signals.recv().await;
        let at = std::time::Instant::now();
        tracing::info!("shutdown signal received");
        // Wake the long-poll handlers first so the drain below has nothing
        // left that would otherwise hold it for 25–30 s.
        otto_server::shutdown::begin();
        let _ = shutdown_tx.send(Some(at));
    });
    let stop_requested = |phase: &str| -> Option<std::time::Instant> {
        let at = *shutdown_rx.borrow();
        if at.is_some() {
            tracing::info!("shutdown requested during boot — stopping after {phase}");
        }
        at
    };

    // The profile lock above proves exclusive data-directory ownership, even
    // with another OTTO_PORT. Bind before boot side effects as well —
    // the usage engine's reclaim_dir kills whatever ClickHouse server holds the
    // data dir, plugin supervisors spawn sidecars, schedulers fire. A second
    // instance (launchd respawn racing a still-running daemon) used to get all
    // the way through those side effects — murdering the live daemon's
    // ClickHouse — before dying on this very bind. Losers must exit HERE, first.
    let loopback = tokio::net::TcpListener::bind(("127.0.0.1", cfg.port))
        .await
        .map_err(|e| format!("bind 127.0.0.1:{}: {e}", cfg.port))?;
    let alt_loopback = bind_alt_loopback(cfg.port).await;

    // Per-phase boot timing (perf2/03 N4/N7): one `boot: ready` line with the
    // breakdown, read by scripts/perf/daemon-budget.mjs.
    let mut boot = BootPhases::start();

    // Unclean-shutdown detection: the marker is removed only at the end of a
    // clean stop, so finding one means the last run crashed, was SIGKILLed
    // (launchd ExitTimeOut, OOM) or the machine lost power.
    if let Some(prev) = housekeeping::mark_running(
        &cfg.data_dir,
        std::process::id(),
        std::time::SystemTime::now(),
    ) {
        tracing::warn!("previous run did not shut down cleanly ({prev})");
    }

    // Composition root (otto_server::boot): state DB → modules + ServerCtx →
    // crash recovery → background tasks. Every step is awaited in order, so
    // all reaps finish before the router serves.
    let boot_cfg = BootConfig {
        data_dir: cfg.data_dir.clone(),
        db_path: cfg.db_path(),
        port: cfg.port,
        version: env!("CARGO_PKG_VERSION").to_string(),
        pty_holders: pty_holder_config(&cfg.data_dir),
    };
    let pool = boot::open_state(&boot_cfg, &mut boot).await?;
    if stop_requested("open_state").is_some() {
        // Nothing but the pool exists yet (no ClickHouse, no sessions, no
        // task): a clean stop is closing it and clearing the marker.
        pool.writer().close().await;
        pool.reader().close().await;
        housekeeping::clear_running(&cfg.data_dir);
        tracing::info!("ottod stopped");
        return Ok(());
    }
    let secrets = otto_keychain::from_env(&cfg.data_dir);
    // build_ctx and recovery are abandoned when a stop lands mid-phase and
    // they outlast BOOT_PHASE_STOP_GRACE (open_state above never is: its
    // snapshot / migration must finish). An abandoned build_ctx leaves the
    // running marker (not a clean stop); abandoned recovery tears down.
    let Some(built) = unless_stopped(
        "modules",
        &shutdown_rx,
        boot::build_ctx(&boot_cfg, pool, secrets),
    )
    .await
    else {
        tracing::info!("ottod stopped (boot abandoned)");
        return Ok(());
    };
    let BuiltCtx { ctx, root_user_id } = built?;
    boot.mark("modules");
    // Session restore (respawns, holder adoption) is skipped on a stop:
    // holders keep running and the next start adopts them.
    let mut early_stop = stop_requested("modules");
    if early_stop.is_none() {
        let recovered = unless_stopped(
            "recovery",
            &shutdown_rx,
            boot::recover_before_serve(&ctx, &mut boot),
        )
        .await;
        if let Some(result) = recovered {
            result?;
        }
        early_stop = stop_requested("recovery");
    }
    if let Some(signal_at) = early_stop {
        let (rt_res, ctr_res) = tokio::join!(
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                ctx.agent_runtime.shutdown_for_restart(),
            ),
            tokio::time::timeout(std::time::Duration::from_secs(3), ctx.containers.shutdown()),
        );
        let _ = (rt_res, ctr_res);
        let telemetry = ctx.telemetry.clone();
        teardown(
            &ctx.manager,
            &ctx.plugins,
            &ctx.browser,
            &ctx.ide,
            telemetry.as_deref(),
            &ctx.usage,
            teardown_deadline(std::time::Instant::now(), Some(signal_at)),
        )
        .await;
        housekeeping::clear_running(&cfg.data_dir);
        tracing::info!("ottod stopped");
        return Ok(());
    }
    let listen_ready = Arc::new(tokio::sync::Notify::new());
    // Cap launchd's append-only stderr log on a blocking worker once the
    // loopback listener is serving, then hourly (never before Tokio starts).
    housekeeping::spawn_stderr_log_cap_after(
        cfg.log_dir().join("ottod.stderr.log"),
        housekeeping::STDERR_LOG_MAX_BYTES,
        housekeeping::STDERR_LOG_CHECK_EVERY,
        Arc::clone(&listen_ready),
    );
    boot::spawn_post_listen_work(&ctx, Arc::clone(&listen_ready), post_listen_housekeeping);
    // Daily: workflow-context folders whose run row is gone (bounded, logged).
    context_sweep::spawn(ctx.pool.clone(), &cfg.data_dir);
    let mut background =
        boot::spawn_background(&ctx, root_user_id, Arc::clone(&listen_ready)).await;
    background.keep(spawn_usage_tailer_after(
        &cfg,
        &ctx,
        Arc::clone(&listen_ready),
    ));
    // Stop supervisor admission as soon as shutdown begins, including while
    // HTTP drains. Dropping cancellation guards stops their next tick; already
    // running jobs are handled separately by engine/session teardown.
    let background_stop = background.stop_on(otto_server::shutdown::cancelled());

    // Kept past `build_router` (which takes the ctx) for the listeners and
    // the teardown.
    let pool = ctx.pool.clone();
    let manager = Arc::clone(&ctx.manager);
    let plugins = Arc::clone(&ctx.plugins);
    let usage = Arc::clone(&ctx.usage);
    let telemetry = ctx.telemetry.clone();
    // Shutdown stops the remote live browser's Chromium processes.
    let browser_handle = ctx.browser.clone();
    // …and IDE LSP/DAP/network-bridge subprocesses.
    let ide = Arc::clone(&ctx.ide);
    // …and the structured agent runtime (detached into runtime-holders across restart).
    let agent_runtime = ctx.agent_runtime.clone();
    // …and Otto-managed embedded container runtimes (kiri daemon).
    let containers = Arc::clone(&ctx.containers);
    let (api_extras, root_extras) = module_routers(&ctx);
    #[cfg(feature = "embed-ui")]
    let assets: Option<otto_server::spa::AssetLoader> = Some(ui_assets::load);
    #[cfg(not(feature = "embed-ui"))]
    let assets = None;
    let router = build_router_with_assets(ctx, api_extras, root_extras, assets);

    // (Bound at the very top of `run` — the single-instance lock.)
    tracing::info!("listening on http://127.0.0.1:{}", cfg.port);
    otto_netguard::register_daemon_port(cfg.port);
    // Start loopback and alt-loopback immediately; optional LAN TLS setup runs
    // concurrently so cert load / DB read never delays `:7700` readiness.
    let alt_task = alt_loopback.map(|l| serve_alt_loopback(l, cfg.port, &router, &shutdown_rx));
    let network_task = {
        let data_dir = cfg.data_dir.clone();
        let default_port = cfg.port;
        let pool = pool.clone();
        let router = router.clone();
        let shutdown_rx = shutdown_rx.clone();
        Some(tokio::spawn(async move {
            match serve_network_listener(&data_dir, default_port, &pool, &router, &shutdown_rx)
                .await
            {
                Ok(Some(task)) => {
                    let _ = task.await;
                }
                Ok(None) => {}
                Err(error) => tracing::error!("network listener startup failed: {error}"),
            }
        }))
    };
    boot.finish();
    let serve_result = serve_loopback(loopback, router, &shutdown_rx, listen_ready).await;
    // Also stop supervisors if serving ended without a signal. Await the
    // aborted task so its captured guards are dropped before teardown starts.
    background_stop.abort();
    let _ = background_stop.await;

    // The other listeners got the same signal; drain them concurrently so two
    // listeners never stack two 500 ms waits in series.
    let drain_one = |task: Option<tokio::task::JoinHandle<()>>| async move {
        if let Some(task) = task {
            if tokio::time::timeout(std::time::Duration::from_millis(500), task)
                .await
                .is_err()
            {
                tracing::warn!("secondary listener did not drain in time — abandoned");
            }
        }
    };
    tokio::join!(drain_one(network_task), drain_one(alt_task));

    let signal_at = *shutdown_rx.borrow();
    let deadline = teardown_deadline(std::time::Instant::now(), signal_at);
    let slot = |cap: std::time::Duration| {
        step_budget(
            deadline.saturating_duration_since(std::time::Instant::now()),
            cap,
            CLICKHOUSE_RESERVE,
        )
    };
    let rt_slot = slot(std::time::Duration::from_secs(4));
    let ctr_slot = slot(std::time::Duration::from_secs(3));
    tokio::join!(
        async {
            if tokio::time::timeout(rt_slot, agent_runtime.shutdown_for_restart())
                .await
                .is_err()
            {
                tracing::warn!(
                    "agent runtime restart detach exceeded {} ms — continuing teardown",
                    rt_slot.as_millis()
                );
            }
        },
        async {
            if tokio::time::timeout(ctr_slot, containers.shutdown())
                .await
                .is_err()
            {
                tracing::warn!(
                    "managed container runtime shutdown exceeded {} ms — continuing teardown",
                    ctr_slot.as_millis()
                );
            }
        },
        teardown_subsystems(
            &manager,
            &plugins,
            &browser_handle,
            &ide,
            telemetry.as_deref(),
            deadline
        ),
    );
    teardown_usage(&usage, deadline).await;
    housekeeping::clear_running(&cfg.data_dir);
    tracing::info!("ottod stopped");
    serve_result
}

/// Second LOOPBACK host for the same port (TRANSPORT_PLAN §3d). Browsers
/// cap HTTP/1.1 sockets per host (~6, shared by every Otto window), so the
/// UI sends background polls + known-slow calls to `[::1]` and keeps
/// `127.0.0.1` for what the user clicked. Still loopback-only; fail-soft
/// (IPv6 off / port taken → no alias, and `/meta` advertises none, so the
/// UI never sends its token to an address this daemon does not hold).
/// `OTTO_ALT_LOOPBACK=0` turns it off.
async fn bind_alt_loopback(port: u16) -> Option<tokio::net::TcpListener> {
    if std::env::var("OTTO_ALT_LOOPBACK").as_deref() == Ok("0") {
        return None;
    }
    match tokio::net::TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, port)).await {
        Ok(l) => Some(l),
        Err(e) => {
            tracing::warn!("alt loopback [::1]:{port} not bound ({e}) — single-host transport");
            None
        }
    }
}

/// Periodically ask macOS libmalloc to return freed heap pages to the OS so
/// RSS drops back down after large diffs, searches, or transcripts.
#[cfg(target_os = "macos")]
fn spawn_malloc_pressure_relief() {
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    tokio::spawn(async {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(5 * 60));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await; // skip immediate tick at boot
        loop {
            tick.tick().await;
            let _ = tokio::task::spawn_blocking(|| {
                // SAFETY: NULL zone tells libmalloc to relieve pressure across all
                // zones; goal = 0 purges free pages opportunistically.
                unsafe {
                    malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
                }
            })
            .await;
        }
    });
}

/// The binary's own post-listen sweeps, run on the blocking pool by
/// `boot::spawn_post_listen_work` once plugins are up.
fn post_listen_housekeeping(data_dir: std::path::PathBuf) {
    // Sweep stray `com.otto.deploy.*` launchd jobs. deploy.sh's own
    // finish job is `com.otto.deploy-finish` (a hyphen — not matched), so
    // any job under the dotted prefix is an agent's improvisation, and
    // launchd re-runs a submitted job every time it exits: build → app
    // swap → daemon restart → script exits → launchd runs it again,
    // forever (seen 2026-07-16 as `com.otto.deploy.okfv3`). Removing them
    // here caps any such loop at the first restart it causes.
    sweep_stray_deploy_jobs();
    // Dead files earlier versions left in the data dir (exact
    // patterns only — see housekeeping::sweep_data_dir).
    for path in housekeeping::sweep_data_dir(&data_dir, std::time::SystemTime::now()) {
        tracing::info!("boot sweep: removed dead file {}", path.display());
    }
}

/// Delay after `listen_ready` before launching the usage tailer so its startup
/// SQLite `PRAGMA quick_check` (~1.4 s on large ingestion DBs) and FSEvents
/// scan never contend with the UI's first-paint HTTP/WS burst.
const USAGE_TAILER_POST_LISTEN_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

/// Handle for a usage tailer whose startup is deferred until `:7700` is
/// serving. Dropping it cancels either the pending wait or the running tailer.
struct DeferredUsageTailer {
    cancel: Arc<std::sync::atomic::AtomicBool>,
    task: tokio::task::JoinHandle<()>,
    handle: Arc<std::sync::Mutex<Option<otto_usage::tailer::UsageTailerHandle>>>,
}

impl Drop for DeferredUsageTailer {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
        self.task.abort();
        if let Ok(mut slot) = self.handle.lock() {
            let _ = slot.take();
        }
    }
}

/// Start the usage tailer once `listen_ready` fires (plus a short settle),
/// keeping its startup disk/SQLite work off the pre-listen critical path.
fn spawn_usage_tailer_after(
    cfg: &Config,
    ctx: &ServerCtx,
    listen_ready: Arc<tokio::sync::Notify>,
) -> DeferredUsageTailer {
    let settle = if std::env::var("OTTO_E2E_FAST_TIMERS").is_ok() {
        std::time::Duration::ZERO
    } else {
        USAGE_TAILER_POST_LISTEN_SETTLE
    };
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let handle = Arc::new(std::sync::Mutex::new(None));
    let mut ready = Box::pin(listen_ready.notified_owned());
    ready.as_mut().enable();
    let cfg = cfg.clone();
    let ctx = ctx.clone();
    let cancel_task = Arc::clone(&cancel);
    let handle_task = Arc::clone(&handle);
    let task = tokio::spawn(async move {
        ready.await;
        if !settle.is_zero() {
            tokio::time::sleep(settle).await;
        }
        if cancel_task.load(std::sync::atomic::Ordering::Acquire)
            || otto_server::shutdown::is_shutting_down()
        {
            return;
        }
        let started = start_usage_tailer(&cfg, &ctx);
        if cancel_task.load(std::sync::atomic::Ordering::Acquire) {
            drop(started);
            return;
        }
        if let Ok(mut slot) = handle_task.lock() {
            *slot = Some(started);
        }
    });
    DeferredUsageTailer {
        cancel,
        task,
        handle,
    }
}

/// Import local CLI usage through the durable source checkpoint/outbox.
/// Claude (including custom account roots), Codex, Grok, and Antigravity keep
/// their source timestamps; newly supported roots backfill historical usage.
fn start_usage_tailer(cfg: &Config, ctx: &ServerCtx) -> otto_usage::tailer::UsageTailerHandle {
    // An isolated E2E daemon must not import the developer's real provider
    // history. Besides privacy, that startup scan distorts load baselines.
    // `otto_transcript::roots` points the Claude/Codex roots at the one e2e
    // fixture dir; that dir is also the "home" for the native (Grok /
    // Antigravity) roots, so nothing under the real home is read.
    let isolated = otto_core::e2e::isolated();
    let transcript_home = if isolated {
        otto_transcript::roots::isolated_dir(&cfg.data_dir)
    } else {
        dirs::home_dir().unwrap_or_else(|| cfg.data_dir.clone())
    };
    let tailer = otto_usage::tailer::UsageTailer::new(
        Arc::clone(&ctx.usage),
        ctx.pool.clone(),
        cfg.data_dir.clone(),
        transcript_home,
    )
    .with_roots_env(otto_transcript::roots::RootsEnv::from_process());
    let tailer = if isolated {
        tailer
    } else {
        tailer.with_native_roots(
            std::env::var_os("GROK_HOME")
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from),
            std::env::var_os("ANTIGRAVITY_DATA_DIR")
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from),
        )
    };
    let handle = tailer.start();
    tracing::info!("usage tailer: started (claude accounts, codex, grok, agy)");
    handle
}

/// Optional network listener from the settings table. Unlike loopback, the
/// 0.0.0.0 listener is reachable from the LAN, so it is served over TLS
/// (rustls) — never plain HTTP (audit S3). The cert+key live under
/// <data_dir>/tls and are auto-generated (self-signed) on first use.
async fn serve_network_listener(
    data_dir: &std::path::Path,
    default_port: u16,
    pool: &otto_state::DbPool,
    router: &axum::Router,
    shutdown_rx: &ShutdownRx,
) -> Result<Option<tokio::task::JoinHandle<()>>, String> {
    if shutdown_rx.borrow().is_some() {
        return Ok(None);
    }
    let Some(value) = SettingsRepo::new(pool.clone())
        .get("network_listener")
        .await
        .map_err(|e| format!("read network_listener setting: {e}"))?
    else {
        return Ok(None);
    };
    let enabled = value
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if !enabled {
        return Ok(None);
    }
    let port = value
        .get("port")
        .and_then(serde_json::Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(default_port);
    let tls = match load_or_make_tls_config(data_dir).await {
        Ok(tls) => tls,
        Err(e) => {
            tracing::error!("network listener TLS setup failed: {e}");
            return Ok(None);
        }
    };
    if shutdown_rx.borrow().is_some() {
        return Ok(None);
    }
    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], port));
    // Bind HERE (not inside `serve`) so a taken port is known before anything
    // advertises the listener: share links read the recorded port, never the
    // setting (S20-303).
    let listener = match std::net::TcpListener::bind(addr).and_then(|l| {
        l.set_nonblocking(true)?;
        Ok(l)
    }) {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("network listener: bind {addr} failed: {e}");
            return Ok(None);
        }
    };
    let acceptor = axum_server::tls_rustls::RustlsAcceptor::new(tls)
        .acceptor(axum_server::accept::NoDelayAcceptor::new());
    let server = match axum_server::from_tcp(listener).map(|s| s.acceptor(acceptor)) {
        Ok(server) => server,
        Err(e) => {
            tracing::error!("network listener: {e}");
            return Ok(None);
        }
    };
    tracing::info!("network listener on https://0.0.0.0:{port} (TLS)");
    otto_server::transport::set_network_listener_port(Some(port));
    otto_netguard::register_daemon_port(port);
    let router = router.clone();
    // axum-server drives shutdown via its own Handle; bridge the watch signal
    // into a graceful_shutdown so the TLS listener drains in step with the
    // loopback one.
    let handle = axum_server::Handle::new();
    let mut rx = shutdown_rx.clone();
    let shutdown_handle = handle.clone();
    tokio::spawn(async move {
        let _ = rx.changed().await;
        shutdown_handle.graceful_shutdown(Some(HTTP_DRAIN_CAP));
    });
    Ok(Some(tokio::spawn(async move {
        // `into_make_service_with_connect_info::<SocketAddr>` makes each
        // request's real socket peer available to handlers via
        // `ConnectInfo<SocketAddr>` (used by the login throttle, S5).
        if let Err(e) = server
            .handle(handle)
            .serve(router.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .await
        {
            tracing::error!("network listener: {e}");
        }
        // No longer serving: stop advertising it.
        otto_server::transport::set_network_listener_port(None);
    })))
}

/// Serve the `[::1]` alias lane (see [`bind_alt_loopback`]).
fn serve_alt_loopback(
    listener: tokio::net::TcpListener,
    port: u16,
    router: &axum::Router,
    shutdown_rx: &ShutdownRx,
) -> tokio::task::JoinHandle<()> {
    // Advertised as `localhost`, not `[::1]`: a distinct pool key from
    // `127.0.0.1` either way, CSP host-sources cannot express IPv6
    // literals (the Tauri CSP already allows `localhost:7700`), and with
    // BOTH loopback addresses held by this process `localhost` reaches
    // this daemon whichever one the resolver picks.
    let base = format!("http://localhost:{port}");
    tracing::info!("alt loopback lane on {base} ([::1] + 127.0.0.1 both held)");
    otto_server::transport::set_alt_loopback_base(base);
    let router = router.clone();
    let mut rx = shutdown_rx.clone();
    tokio::spawn(async move {
        use axum::serve::ListenerExt as _;
        let listener = listener.tap_io(|stream| {
            let _ = stream.set_nodelay(true);
        });
        let shutdown = async move {
            let _ = rx.changed().await;
        };
        if let Err(e) = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown)
        .await
        {
            tracing::error!("alt loopback listener: {e}");
        }
    })
}

/// Serve the primary loopback listener until the shutdown signal, with the
/// graceful drain capped at [`HTTP_DRAIN_CAP`]. Triggers `listen_ready` right
/// as the accept loop starts so post-listen work and warmups don't contend with
/// the first `/health` + `/meta` probes.
async fn serve_loopback(
    loopback: tokio::net::TcpListener,
    router: axum::Router,
    shutdown_rx: &ShutdownRx,
    listen_ready: Arc<tokio::sync::Notify>,
) -> Result<(), String> {
    use axum::serve::ListenerExt as _;
    let loopback = loopback.tap_io(|stream| {
        let _ = stream.set_nodelay(true);
    });
    let mut rx = shutdown_rx.clone();
    let shutdown = async move {
        let _ = rx.changed().await;
    };
    // `into_make_service_with_connect_info::<SocketAddr>` exposes the real socket
    // peer to handlers via `ConnectInfo<SocketAddr>` — the login throttle keys on
    // it instead of a spoofable `X-Forwarded-For` header (audit S5).
    let serve = axum::serve(
        loopback,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .into_future();
    tokio::spawn(async move {
        tokio::task::yield_now().await;
        listen_ready.notify_waiters();
    });
    // The graceful drain waits for EVERY in-flight request, unbounded. Cap it
    // once the signal fires: long-polls already return early (shutdown::begin),
    // and anything still running after HTTP_DRAIN_CAP is abandoned so the
    // teardown finishes inside launchd's ExitTimeOut.
    let mut drain_rx = shutdown_rx.clone();
    let drain_deadline = async move {
        let _ = drain_rx.wait_for(|stop| stop.is_some()).await;
        tokio::time::sleep(HTTP_DRAIN_CAP).await;
    };
    tokio::select! {
        res = serve => res.map_err(|e| format!("serve: {e}"))?,
        _ = drain_deadline => tracing::warn!(
            "http drain exceeded {} s — abandoning in-flight requests",
            HTTP_DRAIN_CAP.as_secs()
        ),
    }
    Ok(())
}

/// Terminate every live PTY so a daemon stop / system shutdown never leaves
/// orphaned agent processes behind — except the sessions running in PTY
/// holders (setting `session_persistence`, default on): those are detached
/// and re-adopted, still running, by the next daemon start. Then stop the
/// live browser, telemetry and the embedded ClickHouse.
/// Every step shares one `deadline` ([`teardown_deadline`]) with the
/// ClickHouse flush's slot reserved ([`CLICKHOUSE_RESERVE`]): a hung step can
/// neither push the stop past launchd's SIGKILL nor cost the flush after it.
async fn teardown(
    manager: &otto_sessions::SessionManager,
    plugins: &otto_server::plugins::PluginManager,
    browser: &otto_server::routes::browser::BrowserEngineHandle,
    ide: &otto_server::otto_ide::IdeEngine,
    telemetry: Option<&otto_telemetry::TelemetryService>,
    usage: &otto_usage::UsageEngine,
    deadline: std::time::Instant,
) {
    teardown_subsystems(manager, plugins, browser, ide, telemetry, deadline).await;
    teardown_usage(usage, deadline).await;
}

async fn teardown_subsystems(
    manager: &otto_sessions::SessionManager,
    plugins: &otto_server::plugins::PluginManager,
    browser: &otto_server::routes::browser::BrowserEngineHandle,
    ide: &otto_server::otto_ide::IdeEngine,
    telemetry: Option<&otto_telemetry::TelemetryService>,
    deadline: std::time::Instant,
) {
    use std::time::Duration;
    let slot = |cap: Duration, reserve: Duration| {
        step_budget(
            deadline.saturating_duration_since(std::time::Instant::now()),
            cap,
            reserve,
        )
    };
    let plugins_slot = slot(Duration::from_secs(2), CLICKHOUSE_RESERVE);
    let sessions_slot = slot(Duration::from_secs(12), CLICKHOUSE_RESERVE);
    let browser_slot = slot(Duration::from_secs(3), CLICKHOUSE_RESERVE);
    let ide_slot = slot(Duration::from_secs(3), CLICKHOUSE_RESERVE);
    let telemetry_slot = slot(Duration::from_secs(3), CLICKHOUSE_RESERVE);
    let ((), (killed, kept), (), (), ()) = tokio::join!(
        async {
            if tokio::time::timeout(plugins_slot, plugins.stop_all())
                .await
                .is_err()
            {
                tracing::warn!("plugin sidecar shutdown exceeded its slot");
            }
        },
        async {
            match tokio::time::timeout(sessions_slot, manager.shutdown_for_restart()).await {
                Ok(counts) => counts,
                Err(_) => {
                    tracing::warn!(
                        "session shutdown exceeded {} ms — continuing teardown",
                        sessions_slot.as_millis()
                    );
                    (0, 0)
                }
            }
        },
        // Close remote live sessions and stop their Chromium processes (no-op when
        // the remote live view was never used this run).
        async {
            if tokio::time::timeout(browser_slot, browser.shutdown_live())
                .await
                .is_err()
            {
                tracing::warn!("live browser shutdown exceeded its slot");
            }
        },
        async {
            if tokio::time::timeout(ide_slot, ide.shutdown())
                .await
                .is_err()
            {
                tracing::warn!("ide engine shutdown exceeded its slot");
            }
        },
        async {
            if let Some(telemetry) = telemetry {
                if tokio::time::timeout(telemetry_slot, telemetry.shutdown())
                    .await
                    .is_err()
                {
                    tracing::warn!("telemetry shutdown exceeded its slot");
                }
            }
        },
    );
    if kept > 0 {
        tracing::info!(
            "left {kept} session(s) running in their pty holders for the next daemon start"
        );
    }
    if killed > 0 {
        tracing::info!("terminated {killed} live session(s) on shutdown");
    }
}

async fn teardown_usage(usage: &otto_usage::UsageEngine, deadline: std::time::Instant) {
    use std::time::Duration;
    // Stop the embedded ClickHouse server cleanly (SIGTERM → flush) so its data
    // dir lock is released and the next daemon start doesn't have to reclaim it.
    // Whatever is left of the budget (never less than its reserve, which
    // the steps above could not touch).
    let ch_slot = step_budget(
        deadline.saturating_duration_since(std::time::Instant::now()),
        TEARDOWN_BUDGET,
        Duration::ZERO,
    );
    if tokio::time::timeout(ch_slot, usage.shutdown())
        .await
        .is_err()
    {
        tracing::warn!(
            "usage (clickhouse) shutdown exceeded {} ms",
            ch_slot.as_millis()
        );
    }
}

/// The shared teardown deadline: [`TEARDOWN_BUDGET`] from `now`, but never
/// later than [`STOP_BUDGET`] after the shutdown signal (`None` = no signal,
/// e.g. the listener died on its own). A signal at boot start followed by a
/// 10 s boot leaves the teardown 15 s, not 18 — launchd counts from the signal.
fn teardown_deadline(
    now: std::time::Instant,
    signal_at: Option<std::time::Instant>,
) -> std::time::Instant {
    let own = now + TEARDOWN_BUDGET;
    signal_at.map_or(own, |at| own.min(at + STOP_BUDGET))
}

/// How long a boot phase may keep running after a stop signal before it is
/// abandoned. launchd SIGKILLs [`STOP_BUDGET`]-plus seconds after SIGTERM
/// anyway; abandoning here leaves the rest of that budget for the teardown.
/// Recovery passes are idempotent (the next start redoes them).
const BOOT_PHASE_STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// Run one boot phase to completion unless a stop signal lands while it runs
/// AND it is still running [`BOOT_PHASE_STOP_GRACE`] after that signal —
/// then it is dropped (`None`). A signal that arrived before the phase
/// started counts from its own instant.
async fn unless_stopped<T>(
    phase: &str,
    shutdown_rx: &ShutdownRx,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    let mut rx = shutdown_rx.clone();
    tokio::pin!(work);
    let signal_at = tokio::select! {
        out = &mut work => return Some(out),
        at = rx.wait_for(Option::is_some) => match at.map(|at| *at) {
            Ok(Some(at)) => at,
            // The signal task is gone: no stop can come, finish the phase.
            _ => return Some(work.await),
        },
    };
    let deadline = tokio::time::Instant::from_std(signal_at + BOOT_PHASE_STOP_GRACE);
    match tokio::time::timeout_at(deadline, work).await {
        Ok(out) => Some(out),
        Err(_) => {
            tracing::warn!(
                "boot phase {phase} still running {}s after the stop signal — abandoned",
                BOOT_PHASE_STOP_GRACE.as_secs()
            );
            None
        }
    }
}

/// One teardown step's timeout: its own `cap`, but never more than what is
/// left of the shared deadline (`remaining`) after keeping `reserve` back for
/// the steps behind it.
fn step_budget(
    remaining: std::time::Duration,
    cap: std::time::Duration,
    reserve: std::time::Duration,
) -> std::time::Duration {
    cap.min(remaining.saturating_sub(reserve))
}

/// Where this daemon's PTY holders live (`<data_dir>/pty-holders`, or a
/// per-user temp fallback when that path is too long for a unix socket) and
/// how to start one: this very binary, `ottod pty-holder`. `None` (logged)
/// disables session persistence for this run.
fn pty_holder_config(
    data_dir: &std::path::Path,
) -> Option<otto_sessions::pty_holder::HolderConfig> {
    use otto_sessions::pty_holder::{HolderConfig, HolderLauncher};
    let launcher = match HolderLauncher::current_exe(vec!["pty-holder".into()]) {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("session persistence off: cannot locate the ottod binary: {e}");
            return None;
        }
    };
    let config = HolderConfig::for_data_dir(data_dir, launcher);
    if config.is_none() {
        tracing::warn!(
            data_dir = %data_dir.display(),
            "session persistence off: no pty-holder socket directory fits the unix socket path limit"
        );
    }
    config
}

/// Remove any `com.otto.deploy.*` launchd jobs left by a previous run. Otto's
/// own deploy path (packaging/deploy.sh) only registers `com.otto.deploy-finish`
/// (a hyphen, not matched here; packaging/deploy.sh also boots out exited
/// `com.otto.deploy-once.*` leftovers), so a job under this prefix can only be a coding agent's ad-hoc
/// `launchctl submit` — and launchd relaunches a submitted job on every exit,
/// turning one deploy into an endless build → swap → restart loop that
/// outlives the session that started it. Best-effort and macOS-only by
/// construction (launchctl is absent elsewhere, and probe_cmd just fails).
// Sync by design: spawned on the blocking pool after the listener starts.
#[allow(clippy::disallowed_methods)]
fn sweep_stray_deploy_jobs() {
    let Some(list) = probe_cmd("launchctl", &["list"]) else {
        return;
    };
    // `launchctl list` rows are "PID\tStatus\tLabel"; the label is column 3.
    for label in list
        .lines()
        .filter_map(|l| l.split_whitespace().nth(2))
        .filter(|l| l.starts_with("com.otto.deploy."))
    {
        match std::process::Command::new("launchctl")
            .args(["remove", label])
            .status()
        {
            Ok(st) if st.success() => {
                tracing::warn!(%label, "removed stray deploy launchd job (would re-run deploy.sh on every exit)")
            }
            Ok(st) => tracing::warn!(%label, "stray deploy launchd job: remove exited {st}"),
            Err(e) => tracing::warn!(%label, "stray deploy launchd job: remove failed: {e}"),
        }
    }
}

/// launchd starts agents with a bare PATH (`/usr/bin:/bin:...`), which hides
/// user-installed CLIs (claude in ~/.local/bin, codex in ~/.bun/bin, homebrew
/// git, language servers in ~/go/bin or a custom npm prefix, ...). Prepend the
/// usual tool directories — plus npm-global and Go bins discovered purely from
/// env vars and config files (zero subprocess spawns on boot) — so detection
/// and PTY spawns see the same commands the user's shell does.
fn augment_path() {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut dirs = vec![
        format!("{home}/.local/bin"),
        format!("{home}/.bun/bin"),
        format!("{home}/.claude/local"),
        format!("{home}/.cargo/bin"),
        format!("{home}/bin"),
        // opencode's installer puts its binary here (not on a bare PATH).
        format!("{home}/.opencode/bin"),
        // Go binaries (gopls, etc.) install here by default.
        format!("{home}/go/bin"),
        // Common user-local npm global prefix.
        format!("{home}/.npm-global/bin"),
        // Otto's own bin dir, where the usage feature installs `clickhouse`.
        format!("{home}/Library/Application Support/Otto/bin"),
        "/opt/homebrew/bin".to_string(),
        "/usr/local/bin".to_string(),
    ];
    dirs.extend(discover_npm_global_bins(&home));
    dirs.extend(discover_go_bins(&home));
    prepend_path(&dirs);
}

/// Expand a leading `~` or `~/` using `home`.
fn expand_tilde(raw: &str, home: &str) -> String {
    if home.is_empty() {
        return raw.to_string();
    }
    if raw == "~" {
        return home.to_string();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return format!("{home}/{rest}");
    }
    raw.to_string()
}

/// Parse `prefix=...` from an `.npmrc` file body (ignoring `#`/`;` comments
/// and stripping optional surrounding quotes).
fn parse_npmrc_prefix(contents: &str, home: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() == "prefix" {
            let unquoted = val.trim().trim_matches(|c| c == '"' || c == '\'').trim();
            if !unquoted.is_empty() {
                return Some(expand_tilde(unquoted, home));
            }
        }
    }
    None
}

/// Discover npm global `bin` directories via env/config/nvm without spawning Node.
fn discover_npm_global_bins(home: &str) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["NPM_CONFIG_PREFIX", "npm_config_prefix"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                out.push(format!("{}/bin", expand_tilde(trimmed, home)));
            }
        }
    }
    if !home.is_empty() {
        let npmrc = std::path::Path::new(home).join(".npmrc");
        if let Ok(contents) = std::fs::read_to_string(&npmrc) {
            if let Some(prefix) = parse_npmrc_prefix(&contents, home) {
                out.push(format!("{prefix}/bin"));
            }
        }
        if let Some(nvm_bin) = discover_nvm_bin(home) {
            out.push(nvm_bin);
        }
    }
    out
}

/// Best-effort `~/.nvm/versions/node/<ver>/bin` lookup (preferring
/// `~/.nvm/alias/default`, else highest installed `v<major>.<minor>.<patch>`).
// Sync by design: called from `augment_path` before the tokio runtime starts.
#[allow(clippy::disallowed_methods)]
fn discover_nvm_bin(home: &str) -> Option<String> {
    let node_root = std::path::Path::new(home).join(".nvm/versions/node");
    let entries = std::fs::read_dir(&node_root).ok()?;
    let mut versions: Vec<((u32, u32, u32), String)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let ver = parse_node_semver(&name)?;
            Some((ver, name))
        })
        .collect();
    if versions.is_empty() {
        return None;
    }
    versions.sort_by_key(|a| std::cmp::Reverse(a.0));
    if let Ok(alias) =
        std::fs::read_to_string(std::path::Path::new(home).join(".nvm/alias/default"))
    {
        let alias = alias.trim().trim_start_matches('v');
        if alias.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            let prefix = format!("v{alias}");
            if let Some((_, name)) = versions
                .iter()
                .find(|(_, n)| n == &prefix || n.starts_with(&format!("{prefix}.")))
            {
                return Some(
                    node_root
                        .join(name)
                        .join("bin")
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    let (_, best) = &versions[0];
    Some(
        node_root
            .join(best)
            .join("bin")
            .to_string_lossy()
            .into_owned(),
    )
}

fn parse_node_semver(name: &str) -> Option<(u32, u32, u32)> {
    let mut parts = name.strip_prefix('v')?.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    Some((major, minor, patch))
}

/// Discover Go `bin` directories from `GOBIN` / `GOPATH` without spawning `go`.
fn discover_go_bins(home: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(gobin) = std::env::var("GOBIN") {
        let trimmed = gobin.trim();
        if !trimmed.is_empty() {
            out.push(expand_tilde(trimmed, home));
        }
    }
    if let Some(gopath) = std::env::var_os("GOPATH") {
        for entry in std::env::split_paths(&gopath) {
            if let Some(s) = entry.to_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.push(format!("{}/bin", expand_tilde(s, home)));
            }
        }
    }
    out
}

/// Prepend `dirs` (those that exist and aren't already present) to `$PATH`.
fn prepend_path(dirs: &[String]) {
    let current = std::env::var("PATH").unwrap_or_default();
    let mut parts: Vec<String> = Vec::new();
    for p in dirs {
        if !current.split(':').any(|c| c == p.as_str())
            && !parts.iter().any(|c| c == p)
            && std::path::Path::new(p).is_dir()
        {
            parts.push(p.clone());
        }
    }
    if parts.is_empty() {
        return;
    }
    parts.push(current);
    std::env::set_var("PATH", parts.join(":"));
}

/// Run `cmd args`, returning trimmed stdout on success (best-effort; `None` if
/// the command is missing or fails).
// Sync by design: called from `sweep_stray_deploy_jobs`, which runs on the
// blocking pool after the listener starts.
#[allow(clippy::disallowed_methods)]
fn probe_cmd(cmd: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(cmd).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Build the rustls config for the 0.0.0.0 network listener from a PEM cert+key
/// under `<data_dir>/tls`. On first use (no cert present) a self-signed cert is
/// generated, persisted, and its SHA-256 fingerprint logged so operators can pin
/// it. Errors (bad/unreadable PEM, generation failure) abort the network
/// listener rather than silently falling back to plain HTTP.
async fn load_or_make_tls_config(
    data_dir: &std::path::Path,
) -> Result<axum_server::tls_rustls::RustlsConfig, String> {
    use axum_server::tls_rustls::RustlsConfig;

    // Both `ring` and `aws-lc-rs` are linked into rustls in this tree, so the
    // process-default crypto provider is ambiguous. Install `ring` explicitly
    // (idempotent: a no-op if a provider is already installed) before building
    // any TLS config, otherwise rustls panics at first use.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let tls_dir = data_dir.join("tls");
    let cert_path = tls_dir.join("cert.pem");
    let key_path = tls_dir.join("key.pem");

    if !cert_path.exists() || !key_path.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&tls_dir)
                .map_err(|e| format!("create {}: {e}", tls_dir.display()))?;
            std::fs::set_permissions(&tls_dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("chmod {}: {e}", tls_dir.display()))?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(&tls_dir)
            .map_err(|e| format!("create {}: {e}", tls_dir.display()))?;
        // Self-signed cert valid for loopback + LAN hostnames. The listener is
        // reachable by IP on the LAN, so include both names and the loopback IP.
        let sans = vec![
            "localhost".to_string(),
            "otto.local".to_string(),
            "127.0.0.1".to_string(),
        ];
        let cert = rcgen::generate_simple_self_signed(sans)
            .map_err(|e| format!("generate self-signed cert: {e}"))?;
        let cert_pem = cert.cert.pem();
        let key_pem = cert.signing_key.serialize_pem();
        std::fs::write(&cert_path, &cert_pem)
            .map_err(|e| format!("write {}: {e}", cert_path.display()))?;
        // Create key.pem directly with mode 0600 (no 0644 TOCTOU window).
        write_private_key_0600(&key_path, key_pem.as_bytes())?;
        tracing::info!(
            "network TLS: generated self-signed cert at {} (fingerprint {})",
            cert_path.display(),
            cert_fingerprint(cert.cert.der())
        );
    } else if let Ok(der) = std::fs::read(&cert_path) {
        // Log the fingerprint of the existing cert too, so it's discoverable.
        if let Some(fp) = pem_cert_fingerprint(&der) {
            tracing::info!("network TLS: using cert at {} ({fp})", cert_path.display());
        }
    }

    RustlsConfig::from_pem_file(&cert_path, &key_path)
        .await
        .map_err(|e| format!("load TLS cert/key: {e}"))
}

/// Write a TLS private key directly with mode `0600` (no default-umask
/// creation window) and propagate permission errors instead of ignoring them.
fn write_private_key_0600(key_path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(key_path)
        .map_err(|e| format!("open {}: {e}", key_path.display()))?;
    f.write_all(bytes)
        .map_err(|e| format!("write {}: {e}", key_path.display()))?;
    f.sync_all()
        .map_err(|e| format!("sync {}: {e}", key_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(key_path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod {}: {e}", key_path.display()))?;
    }
    Ok(())
}

/// SHA-256 fingerprint of a DER cert, formatted as colon-separated hex.
fn cert_fingerprint(der: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(der);
    digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Fingerprint the first certificate in a PEM file's bytes, if parseable.
fn pem_cert_fingerprint(pem_bytes: &[u8]) -> Option<String> {
    let mut reader = std::io::BufReader::new(pem_bytes);
    let certs: Vec<_> = rustls_pemfile::certs(&mut reader)
        .filter_map(|c| c.ok())
        .collect();
    certs.first().map(|c| cert_fingerprint(c.as_ref()))
}

/// The shutdown fan-out: `Some(instant the signal arrived)` once stopping.
type ShutdownRx = watch::Receiver<Option<std::time::Instant>>;

/// SIGTERM/SIGINT listeners, registered synchronously by [`install`] — the
/// default (terminate) action is replaced the moment this returns, not when a
/// spawned task first gets polled.
///
/// [`install`]: ShutdownSignals::install
struct ShutdownSignals {
    #[cfg(unix)]
    sigterm: tokio::signal::unix::Signal,
    #[cfg(unix)]
    sigint: tokio::signal::unix::Signal,
}

impl ShutdownSignals {
    fn install() -> Self {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            Self {
                sigterm: signal(SignalKind::terminate()).expect("install SIGTERM handler"),
                sigint: signal(SignalKind::interrupt()).expect("install SIGINT handler"),
            }
        }
        #[cfg(not(unix))]
        Self {}
    }

    async fn recv(self) {
        #[cfg(unix)]
        {
            let Self {
                mut sigterm,
                mut sigint,
            } = self;
            tokio::select! {
                _ = sigterm.recv() => {}
                _ = sigint.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

#[cfg(test)]
mod shutdown_budget_tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn a_boot_phase_with_no_stop_runs_to_completion() {
        let (_tx, rx) = watch::channel(None);
        assert_eq!(unless_stopped("t", &rx, async { 7 }).await, Some(7));
    }

    #[tokio::test]
    async fn a_phase_still_running_past_the_grace_after_a_stop_is_abandoned() {
        // The signal landed longer ago than the grace: no more waiting.
        let at = std::time::Instant::now()
            .checked_sub(BOOT_PHASE_STOP_GRACE + Duration::from_secs(1))
            .expect("monotonic clock is past the grace");
        let (_tx, rx) = watch::channel(Some(at));
        let out = tokio::time::timeout(
            Duration::from_secs(5),
            unless_stopped("t", &rx, std::future::pending::<()>()),
        )
        .await
        .expect("abandoned promptly, not after the phase");
        assert_eq!(out, None);
    }

    #[tokio::test]
    async fn a_phase_that_ends_inside_the_grace_after_a_stop_still_completes() {
        let (tx, rx) = watch::channel(None);
        let work = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            "done"
        };
        let stop = async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let _ = tx.send(Some(std::time::Instant::now()));
        };
        let (out, ()) = tokio::join!(unless_stopped("t", &rx, work), stop);
        assert_eq!(out, Some("done"));
    }

    #[tokio::test]
    async fn a_gone_signal_task_never_abandons_a_phase() {
        let (tx, rx) = watch::channel(None);
        drop(tx);
        assert_eq!(unless_stopped("t", &rx, async { 1 }).await, Some(1));
    }

    #[test]
    fn the_boot_phase_grace_leaves_the_teardown_budget_inside_exit_timeout() {
        // A stop abandoned at the grace still has STOP_BUDGET - grace left.
        assert!(BOOT_PHASE_STOP_GRACE + Duration::from_secs(10) <= STOP_BUDGET);
    }

    #[test]
    fn steps_never_eat_the_clickhouse_reserve() {
        let s = Duration::from_secs;
        // Plenty left: the step's own cap.
        assert_eq!(step_budget(s(18), s(12), CLICKHOUSE_RESERVE), s(12));
        // A slow first step left 8 s: the next gets 2 s, keeping 6 back.
        assert_eq!(step_budget(s(8), s(3), CLICKHOUSE_RESERVE), s(2));
        // Nothing beyond the reserve: zero, never negative.
        assert_eq!(step_budget(s(5), s(3), CLICKHOUSE_RESERVE), Duration::ZERO);
        // The last step takes what is left.
        assert_eq!(step_budget(s(7), TEARDOWN_BUDGET, Duration::ZERO), s(7));
    }

    #[test]
    fn worst_case_stop_fits_inside_launchd_exit_timeout() {
        // drain + two secondary listeners at 500 ms + teardown + runtime.
        let worst =
            HTTP_DRAIN_CAP + Duration::from_millis(1000) + TEARDOWN_BUDGET + RUNTIME_SHUTDOWN_CAP;
        let exit_timeout = Duration::from_secs(30);
        assert!(
            worst + Duration::from_secs(5) <= exit_timeout,
            "worst-case stop {worst:?} leaves <5 s of ExitTimeOut"
        );
        assert!(CLICKHOUSE_RESERVE < TEARDOWN_BUDGET);
        // Measured from the SIGNAL (however long boot ran): the teardown
        // deadline is capped at STOP_BUDGET after it, then the runtime cap.
        assert!(
            STOP_BUDGET + RUNTIME_SHUTDOWN_CAP + Duration::from_secs(3) <= exit_timeout,
            "signal-anchored stop leaves <3 s of ExitTimeOut"
        );
        assert!(STOP_BUDGET >= HTTP_DRAIN_CAP + Duration::from_millis(1000) + TEARDOWN_BUDGET);
    }

    #[test]
    fn teardown_deadline_is_anchored_at_the_signal() {
        let s = Duration::from_secs;
        let t0 = std::time::Instant::now();
        // No signal (listener ended by itself): the full budget from now.
        assert_eq!(teardown_deadline(t0, None), t0 + TEARDOWN_BUDGET);
        // Signal just now (a normal stop): the own budget is the tighter one.
        assert_eq!(teardown_deadline(t0, Some(t0)), t0 + TEARDOWN_BUDGET);
        // Signal at boot start, a 12 s boot (snapshot + migrations): the
        // deadline is signal + 25 s, i.e. 13 s from now — not 18.
        let now = t0 + s(12);
        assert_eq!(teardown_deadline(now, Some(t0)), t0 + STOP_BUDGET);
        assert_eq!(teardown_deadline(now, Some(t0)) - now, s(13));
        // A boot that outlasted the whole stop budget: the deadline is already
        // past, so every step but ClickHouse gets zero (step_budget saturates).
        let late = t0 + s(40);
        let d = teardown_deadline(late, Some(t0));
        assert_eq!(d.saturating_duration_since(late), Duration::ZERO);
    }

    #[cfg(unix)]
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn write_private_key_0600_creates_owner_only_key_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("otto-tls-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key_path = dir.join("key.pem");
        write_private_key_0600(&key_path, b"PRIVATE-KEY-TEST").unwrap();
        assert_eq!(std::fs::read(&key_path).unwrap(), b"PRIVATE-KEY-TEST");
        let mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_npmrc_prefix_handles_comments_quotes_and_tilde() {
        let rc = "\n# comment\n; semicolon\nregistry=https://registry.npmjs.org/\nprefix = \"~/.npm-custom\"\n";
        assert_eq!(
            parse_npmrc_prefix(rc, "/Users/alice").as_deref(),
            Some("/Users/alice/.npm-custom")
        );
        assert_eq!(
            parse_npmrc_prefix("prefix='/opt/node-global'\n", "/Users/alice").as_deref(),
            Some("/opt/node-global")
        );
        assert_eq!(
            parse_npmrc_prefix("# prefix=~/ignored\n", "/Users/alice"),
            None
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn discover_nvm_bin_prefers_default_alias_or_highest_semver() {
        let dir = std::env::temp_dir().join(format!("otto-nvm-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let versions = dir.join(".nvm/versions/node");
        std::fs::create_dir_all(versions.join("v20.11.0/bin")).unwrap();
        std::fs::create_dir_all(versions.join("v22.14.0/bin")).unwrap();
        std::fs::create_dir_all(versions.join("v22.2.0/bin")).unwrap();
        let home = dir.to_string_lossy().into_owned();
        assert_eq!(
            discover_nvm_bin(&home),
            Some(versions.join("v22.14.0/bin").to_string_lossy().into_owned())
        );
        std::fs::create_dir_all(dir.join(".nvm/alias")).unwrap();
        std::fs::write(dir.join(".nvm/alias/default"), "20\n").unwrap();
        assert_eq!(
            discover_nvm_bin(&home),
            Some(versions.join("v20.11.0/bin").to_string_lossy().into_owned())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn deferred_usage_tailer_drop_aborts_before_listen_ready() {
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handle = Arc::new(std::sync::Mutex::new(None));
        let (started_tx, mut started_rx) = tokio::sync::oneshot::channel::<()>();
        let ready = Arc::new(tokio::sync::Notify::new());
        let mut notified = Box::pin(ready.clone().notified_owned());
        notified.as_mut().enable();
        let task = tokio::spawn(async move {
            notified.await;
            let _ = started_tx.send(());
        });
        let guard = DeferredUsageTailer {
            cancel: Arc::clone(&cancel),
            task,
            handle,
        };
        drop(guard);
        assert!(cancel.load(std::sync::atomic::Ordering::Acquire));
        ready.notify_waiters();
        tokio::task::yield_now().await;
        assert!(
            matches!(
                started_rx.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed)
            ),
            "dropped deferred tailer must never start after listen_ready"
        );
    }
}
