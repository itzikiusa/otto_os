//! Live Codex plan limits via `codex app-server` JSON-RPC over stdio.
//!
//! Without this, Otto only sees Codex limits passively from rollout `.jsonl`
//! files (`scan.rs`), so an idle login turns `stale` after [`super::STALE_AFTER_SECS`]
//! even though `codex` knows the live limits.
//!
//! Protocol (verified against `codex-cli 0.173.0`; spends zero tokens, Otto
//! never reads `auth.json`):
//!   1. spawn `codex app-server` with `CODEX_HOME=<codex_home>` (a subscription
//!      profile's home also with its Keychain-login `-c` overrides,
//!      [`otto_core::provider_accounts::CODEX_ACCOUNT_CONFIG`], as its sessions);
//!   2. send `initialize` (`clientInfo: {name: "otto", version}`);
//!   3. send `account/rateLimits/read` (`params: {}`);
//!   4. kill the child.
//!
//! Answers (and failures) are cached per `codex_home` for [`CODEX_PROBE_TTL`]
//! with single-flight locking via [`KeyedLocks`]. Expired entries refresh in
//! the background without blocking; cold probes wait briefly
//! ([`COLD_INLINE_BUDGET`]); explicit `invalidate_response_cache()` (`?refresh=1`)
//! clears the cache and gives the next refresh [`FORCE_REFRESH_INLINE_BUDGET`]
//! so clicking Refresh updates immediately.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeZone, Utc};
use otto_core::keyed_lock::KeyedLocks;
use otto_transcript::limits::{LimitCredits, LimitSnapshot, LimitWindow};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::oneshot;

/// How long a live `codex app-server` answer (or failure) is reused per `CODEX_HOME`.
pub const CODEX_PROBE_TTL: Duration = Duration::from_secs(5 * 60);
/// Hard limit on one `codex app-server` exchange.
pub const CODEX_PROBE_TIMEOUT: Duration = Duration::from_secs(15);
/// Short inline wait on a cold probe so normal page loads stay non-blocking.
const COLD_INLINE_BUDGET: Duration = Duration::from_millis(200);
/// Inline wait after an explicit `invalidate_response_cache()` (`?refresh=1`)
/// so clicking Refresh returns fresh live limits immediately.
const FORCE_REFRESH_INLINE_BUDGET: Duration = Duration::from_secs(5);
/// How long a forced-refresh hint from `invalidate_response_cache()` stays active.
const FORCE_REFRESH_WINDOW: Duration = Duration::from_secs(5);

/// Parsed result of `account/rateLimits/read`.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ParsedCodexLimits {
    /// The main allowance (`limitId: "codex"` or top-level `rateLimits`).
    pub main: Option<LimitSnapshot>,
    /// Additional model-specific buckets from `rateLimitsByLimitId`.
    pub extra: Vec<LimitSnapshot>,
}

/// One `CODEX_HOME`'s newest live probe answer (or error).
#[derive(Debug, Clone)]
pub(crate) struct CodexReading {
    pub taken_at: DateTime<Utc>,
    pub epoch: u64,
    pub answer: Result<ParsedCodexLimits, String>,
}

pub(crate) type CodexReadings = HashMap<PathBuf, CodexReading>;

fn cache() -> &'static Mutex<CodexReadings> {
    static CACHE: OnceLock<Mutex<CodexReadings>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// One in-flight `codex app-server` probe per `CODEX_HOME`.
static FLIGHTS: KeyedLocks<PathBuf> = KeyedLocks::new();

/// Bumped on [`invalidate_cache`] so probes started before an invalidation
/// cannot satisfy a forced refresh that started after it.
static CACHE_EPOCH: AtomicU64 = AtomicU64::new(0);

static FORCE_REFRESH_AT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static FORCE_REFRESH_PROFILES_AT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static LAST_PROGRAM: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn force_refresh_slot() -> &'static Mutex<Option<Instant>> {
    FORCE_REFRESH_AT.get_or_init(|| Mutex::new(None))
}

fn force_refresh_profiles_slot() -> &'static Mutex<Option<Instant>> {
    FORCE_REFRESH_PROFILES_AT.get_or_init(|| Mutex::new(None))
}

fn last_program_slot() -> &'static Mutex<Option<String>> {
    LAST_PROGRAM.get_or_init(|| Mutex::new(None))
}

/// Remember the resolved `codex` CLI binary seen by `refresh_cli_limits` so
/// per-profile Codex homes (`<data_dir>/provider-accounts/<id>`) can also probe.
pub(crate) fn remember_program(program: &str) {
    let trimmed = program.trim();
    if trimmed.is_empty() {
        return;
    }
    *last_program_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(trimmed.to_string());
}

pub(crate) fn last_program() -> Option<String> {
    last_program_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Clear every cached Codex probe reading and arm a short-lived forced-refresh
/// window so the immediately following `refresh_cli_limits` / `remaining_limits`
/// waits for the fresh `codex app-server` reply (`?refresh=1`).
pub(crate) fn invalidate_cache() {
    CACHE_EPOCH.fetch_add(1, Ordering::AcqRel);
    cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
    let now = Instant::now();
    *force_refresh_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(now);
    *force_refresh_profiles_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(now);
}

fn take_recent(slot: &Mutex<Option<Instant>>) -> bool {
    let prev = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    prev.is_some_and(|at| at.elapsed() < FORCE_REFRESH_WINDOW)
}

/// Consume the forced-refresh hint for the default Codex home.
pub(crate) fn take_force_refresh() -> bool {
    take_recent(force_refresh_slot())
}

/// Consume the forced-refresh hint for per-profile Codex homes.
pub(crate) fn take_force_refresh_profiles() -> bool {
    take_recent(force_refresh_profiles_slot())
}

/// Snapshot of every cached live Codex reading, keyed by `CODEX_HOME`.
pub(crate) fn readings() -> CodexReadings {
    let current = CACHE_EPOCH.load(Ordering::Acquire);
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, r)| r.epoch >= current)
        .map(|(k, r)| (k.clone(), r.clone()))
        .collect()
}

pub(crate) fn reading(codex_home: &Path) -> Option<CodexReading> {
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(codex_home)
        .filter(|r| r.epoch >= CACHE_EPOCH.load(Ordering::Acquire))
        .cloned()
}

/// Map a Codex `sessions` directory (`~/.codex/sessions`,
/// `<data_dir>/provider-accounts/<id>/sessions`) to its `CODEX_HOME` parent.
/// Explicit flat roots in tests (`<tmp>/codex`) stay as-is so they never alias
/// the test tempdir root.
pub(crate) fn home_for_sessions(sessions: &Path) -> PathBuf {
    if sessions.file_name().and_then(|n| n.to_str()) == Some("sessions") {
        if let Some(parent) = sessions.parent() {
            return parent.to_path_buf();
        }
    }
    sessions.to_path_buf()
}

/// Resolve the default `CODEX_HOME` to probe for `home`, returning `None` when
/// isolated/overridden or when that directory does not exist on disk yet.
pub(crate) fn default_codex_home_for_probe(home: &Path) -> Option<PathBuf> {
    let real_home = otto_transcript::roots::home_dir();
    let codex_home = if home == real_home {
        let env = otto_transcript::roots::RootsEnv::from_process();
        if env.isolated || env.explicit.is_some() {
            return None;
        }
        env.codex_home.unwrap_or_else(|| home.join(".codex"))
    } else {
        home.join(".codex")
    };
    codex_home.is_dir().then_some(codex_home)
}

/// Schedule a live probe for `codex_home` according to TTL & single-flight rules:
///   * Fresh (< [`CODEX_PROBE_TTL`]) and `!force`: returns `None`.
///   * Expired and `!force`: spawns a background refresh (if none is in flight)
///     and returns `None` so callers never block.
///   * Cold or `force`: spawns the probe and returns `(rx, budget)` for a
///     bounded inline wait.
pub(crate) fn schedule_refresh(
    program: String,
    codex_home: PathBuf,
    force: bool,
    profile: bool,
) -> Option<(oneshot::Receiver<()>, Duration)> {
    let now = Utc::now();
    let held = reading(&codex_home);
    match held {
        Some(r)
            if !force
                && (now - r.taken_at)
                    .to_std()
                    .is_ok_and(|age| age < CODEX_PROBE_TTL) =>
        {
            None
        }
        Some(_) if !force => {
            if FLIGHTS.try_lock(&codex_home).is_some() {
                tokio::spawn(probe_home(program, codex_home, profile));
            }
            None
        }
        _ => {
            let (tx, rx) = oneshot::channel();
            tokio::spawn(async move {
                probe_home(program, codex_home, profile).await;
                let _ = tx.send(());
            });
            let budget = if force {
                FORCE_REFRESH_INLINE_BUDGET
            } else {
                COLD_INLINE_BUDGET
            };
            Some((rx, budget))
        }
    }
}

/// Refresh subscription-profile Codex homes concurrently,
/// respecting the same TTL, single-flight, and bounded inline wait rules.
pub(crate) async fn refresh_homes(program: &str, homes: &[PathBuf], force: bool) {
    let mut handles = Vec::with_capacity(homes.len());
    let mut seen: std::collections::HashSet<&std::path::Path> =
        std::collections::HashSet::with_capacity(homes.len());
    for home in homes {
        if !seen.insert(home.as_path()) {
            continue;
        }
        let is_dir = tokio::fs::metadata(home).await.is_ok_and(|m| m.is_dir());
        if !is_dir {
            continue;
        }
        if let Some((rx, _)) = schedule_refresh(program.to_string(), home.clone(), force, true) {
            handles.push(rx);
        }
    }
    if !handles.is_empty() {
        let budget = if force {
            FORCE_REFRESH_INLINE_BUDGET
        } else {
            COLD_INLINE_BUDGET
        };
        let _ = tokio::time::timeout(budget, futures_util::future::join_all(handles)).await;
    }
}

async fn probe_home(program: String, codex_home: PathBuf, profile: bool) {
    let start_epoch = CACHE_EPOCH.load(Ordering::Acquire);
    let _held = FLIGHTS.lock(&codex_home).await;
    if let Some(existing) = reading(&codex_home) {
        let fresh = (Utc::now() - existing.taken_at)
            .to_std()
            .is_ok_and(|age| age < CODEX_PROBE_TTL);
        if fresh && existing.epoch >= start_epoch {
            return;
        }
    }
    let raw = query_codex(&program, &codex_home, profile, CODEX_PROBE_TIMEOUT).await;
    let taken_at = Utc::now();
    let answer = raw.map(|v| parse_rate_limits(&v, taken_at));
    store_reading(codex_home, taken_at, start_epoch, answer);
    // Evict any 15s HTTP response cache entry that served a stale fallback while
    // this probe was running in the background.
    super::bump_write_generation();
}

/// Insert a probe answer unless an [`invalidate_cache`] ran since the probe
/// started (its epoch is stale): a pre-invalidation probe must never repopulate
/// the cache the caller just cleared. Returns whether it was stored.
fn store_reading(
    codex_home: PathBuf,
    taken_at: DateTime<Utc>,
    epoch: u64,
    answer: Result<ParsedCodexLimits, String>,
) -> bool {
    let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
    if epoch < CACHE_EPOCH.load(Ordering::Acquire) {
        return false;
    }
    if map.len() > 64 {
        map.retain(|_, r| {
            (taken_at - r.taken_at)
                .to_std()
                .is_ok_and(|age| age < CODEX_PROBE_TTL)
        });
    }
    map.insert(
        codex_home,
        CodexReading {
            taken_at,
            epoch,
            answer,
        },
    );
    true
}

/// Spawn `codex app-server` with `CODEX_HOME=<codex_home>`, send `initialize`
/// then `account/rateLimits/read`, and return the JSON-RPC `result`. A
/// `profile` home is run as `otto_sessions::accounts::apply_account` runs its
/// sessions: its Keychain login, never an exported API key.
pub(crate) async fn query_codex(
    program: &str,
    codex_home: &Path,
    profile: bool,
    timeout: Duration,
) -> Result<Value, String> {
    use otto_core::provider_accounts::{ALTERNATE_AUTH_ENV, CODEX_ACCOUNT_CONFIG};
    let config: &[&str] = if profile { &CODEX_ACCOUNT_CONFIG } else { &[] };
    let args: Vec<&str> = config.iter().copied().chain(["app-server"]).collect();
    let mut cmd = super::cli::build_cli_command(program, &args, true);
    if profile {
        for key in ALTERNATE_AUTH_ENV {
            cmd.env_remove(key);
        }
    }
    let mut child = cmd
        .current_dir(std::env::temp_dir())
        .env("CODEX_HOME", codex_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Couldn’t start codex ({program}): {e}"))?;
    let mut pg = super::cli::KillGroup::new(child.id());
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        pg.kill_now();
        let _ = child.start_kill();
        return Err("Couldn’t talk to codex.".into());
    };
    let exchange = async {
        let mut lines = BufReader::new(stdout).lines();
        let init = json!({
            "clientInfo": {
                "name": "otto",
                "version": env!("CARGO_PKG_VERSION"),
            }
        });
        super::probes::rpc("codex", &mut stdin, &mut lines, 1, "initialize", init).await?;
        super::probes::rpc(
            "codex",
            &mut stdin,
            &mut lines,
            2,
            "account/rateLimits/read",
            json!({}),
        )
        .await
    };
    let out = tokio::time::timeout(timeout, exchange).await;
    pg.kill_now();
    let _ = child.start_kill();
    let _ = child.wait().await;
    out.unwrap_or_else(|_| {
        Err(format!(
            "codex didn’t answer within {} s.",
            timeout.as_secs().max(1)
        ))
    })
}

/// Parse the `result` object of `account/rateLimits/read` into main + extra
/// [`LimitSnapshot`]s stamped with `taken_at`.
pub(crate) fn parse_rate_limits(result: &Value, taken_at: DateTime<Utc>) -> ParsedCodexLimits {
    let mut main = result
        .get("rateLimits")
        .or_else(|| result.get("rate_limits"))
        .and_then(|v| parse_one_snapshot(v, None, taken_at));
    let mut extra: Vec<LimitSnapshot> = Vec::new();
    if let Some(by_id) = result
        .get("rateLimitsByLimitId")
        .or_else(|| result.get("rate_limits_by_limit_id"))
        .and_then(Value::as_object)
    {
        for (map_key, val) in by_id {
            let Some(snap) = parse_one_snapshot(val, Some(map_key), taken_at) else {
                continue;
            };
            if main.is_none() && snap.is_main() {
                main = Some(snap);
                continue;
            }
            if main.as_ref().is_some_and(|m| same_bucket(m, &snap)) {
                continue;
            }
            if !extra.iter().any(|e| e.limit_id == snap.limit_id) {
                extra.push(snap);
            }
        }
    }
    extra.sort_by(|a, b| a.limit_id.cmp(&b.limit_id));
    if main.is_none() && !extra.is_empty() {
        main = Some(extra.remove(0));
    }
    ParsedCodexLimits { main, extra }
}

fn same_bucket(a: &LimitSnapshot, b: &LimitSnapshot) -> bool {
    (a.is_main() && b.is_main()) || (a.limit_id.is_some() && a.limit_id == b.limit_id)
}

fn parse_one_snapshot(
    obj: &Value,
    fallback_limit_id: Option<&str>,
    taken_at: DateTime<Utc>,
) -> Option<LimitSnapshot> {
    if !obj.is_object() {
        return None;
    }
    let windows: Vec<LimitWindow> = ["primary", "secondary"]
        .into_iter()
        .filter_map(|slot| parse_window(slot, obj.get(slot)?, taken_at))
        .collect();
    if windows.is_empty() {
        return None;
    }
    let credits = obj
        .get("credits")
        .filter(|c| c.is_object())
        .map(|c| LimitCredits {
            has_credits: c
                .get("hasCredits")
                .or_else(|| c.get("has_credits"))
                .and_then(Value::as_bool)
                == Some(true),
            unlimited: c.get("unlimited").and_then(Value::as_bool) == Some(true),
            balance: match c.get("balance") {
                Some(Value::String(s)) => Some(s.clone()),
                Some(Value::Number(n)) => Some(n.to_string()),
                _ => None,
            },
        });
    let limit_id = str_field(obj, "limitId", "limit_id").or_else(|| {
        fallback_limit_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });
    Some(LimitSnapshot {
        limit_id,
        limit_name: str_field(obj, "limitName", "limit_name"),
        plan: str_field(obj, "planType", "plan_type"),
        taken_at,
        windows,
        credits,
        reached: str_field(obj, "rateLimitReachedType", "rate_limit_reached_type"),
    })
}

fn parse_window(slot: &str, w: &Value, taken_at: DateTime<Utc>) -> Option<LimitWindow> {
    let used = w
        .get("usedPercent")
        .or_else(|| w.get("used_percent"))
        .and_then(Value::as_f64)?;
    if !used.is_finite() {
        return None;
    }
    let resets_at =
        parse_resets_at(w.get("resetsAt").or_else(|| w.get("resets_at"))).or_else(|| {
            let secs = w
                .get("resetsInSeconds")
                .or_else(|| w.get("resets_in_seconds"))
                .and_then(Value::as_i64)?;
            chrono::Duration::try_seconds(secs).and_then(|d| taken_at.checked_add_signed(d))
        });
    let window_minutes = w
        .get("windowDurationMins")
        .or_else(|| w.get("window_duration_mins"))
        .or_else(|| w.get("windowMinutes"))
        .or_else(|| w.get("window_minutes"))
        .and_then(|v| {
            v.as_u64().or_else(|| {
                v.as_f64()
                    .filter(|f| f.is_finite() && *f > 0.0 && *f < u64::MAX as f64)
                    .map(|f| f.round() as u64)
            })
        })
        .filter(|m| *m > 0);
    Some(LimitWindow {
        slot: slot.to_string(),
        window_minutes,
        used_percent: used.clamp(0.0, 100.0),
        resets_at,
    })
}

fn parse_resets_at(v: Option<&Value>) -> Option<DateTime<Utc>> {
    match v {
        Some(Value::Number(n)) => {
            let raw = n.as_i64()?;
            if raw <= 0 {
                return None;
            }
            if raw >= 100_000_000_000 {
                DateTime::from_timestamp_millis(raw)
            } else {
                Utc.timestamp_opt(raw, 0).single()
            }
        }
        Some(Value::String(s)) => DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|t| t.with_timezone(&Utc)),
        _ => None,
    }
}

fn str_field(obj: &Value, camel: &str, snake: &str) -> Option<String> {
    obj.get(camel)
        .or_else(|| obj.get(snake))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Serialize tests that touch the process-global Codex probe cache /
    /// invalidation state so parallel test threads never clear each other.
    static CACHE_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn script(dir: &Path, name: &str, body: &str) -> String {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.display().to_string()
    }

    #[test]
    fn parses_live_codex_app_server_payload() {
        // Exact shape returned by `codex-cli 0.173.0` (`account/rateLimits/read`).
        let result = json!({
            "rateLimits": {
                "limitId": "codex",
                "limitName": null,
                "primary": {
                    "usedPercent": 5,
                    "windowDurationMins": 10080,
                    "resetsAt": 1796896943
                },
                "secondary": null,
                "credits": {
                    "hasCredits": false,
                    "unlimited": false,
                    "balance": "0"
                },
                "planType": "pro",
                "rateLimitReachedType": null
            },
            "rateLimitsByLimitId": {
                "codex": {
                    "limitId": "codex",
                    "limitName": null,
                    "primary": {
                        "usedPercent": 5,
                        "windowDurationMins": 10080,
                        "resetsAt": 1796896943
                    },
                    "secondary": null,
                    "credits": {
                        "hasCredits": false,
                        "unlimited": false,
                        "balance": "0"
                    },
                    "planType": "pro",
                    "rateLimitReachedType": null
                }
            }
        });
        let now = t("2026-12-03T17:00:00Z");
        let parsed = parse_rate_limits(&result, now);
        let main = parsed.main.expect("main snapshot");
        assert!(
            parsed.extra.is_empty(),
            "main codex bucket is not duplicated"
        );
        assert!(main.is_main());
        assert_eq!(main.limit_id.as_deref(), Some("codex"));
        assert_eq!(main.plan.as_deref(), Some("pro"));
        assert_eq!(main.taken_at, now);
        assert_eq!(main.reached, None);
        assert_eq!(main.windows.len(), 1);
        assert_eq!(main.windows[0].slot, "primary");
        assert_eq!(main.windows[0].used_percent, 5.0);
        assert_eq!(main.windows[0].window_minutes, Some(10080));
        assert_eq!(main.windows[0].resets_at.unwrap().timestamp(), 1796896943);
        let credits = main.credits.unwrap();
        assert!(!credits.has_credits);
        assert!(!credits.unlimited);
        assert_eq!(credits.balance.as_deref(), Some("0"));
    }

    #[test]
    fn parses_secondary_extra_buckets_credits_and_limit_reached() {
        let result = json!({
            "rateLimits": {
                "limitId": "codex",
                "limitName": null,
                "primary": {
                    "usedPercent": 100,
                    "windowDurationMins": 300,
                    "resetsAt": 1796896943
                },
                "secondary": {
                    "usedPercent": 42.5,
                    "windowDurationMins": 10080,
                    "resetsAt": "2026-12-10T00:00:00Z"
                },
                "credits": {
                    "hasCredits": true,
                    "unlimited": false,
                    "balance": 62500.5
                },
                "planType": "plus",
                "rateLimitReachedType": "primary"
            },
            "rateLimitsByLimitId": {
                "codex": {
                    "limitId": "codex",
                    "primary": { "usedPercent": 100, "windowDurationMins": 300 }
                },
                "codex_spark": {
                    "limitName": "Codex Spark",
                    "primary": {
                        "usedPercent": 18,
                        "windowDurationMins": 300,
                        "resetsAt": 1796900000
                    },
                    "secondary": null,
                    "planType": "plus"
                },
                "codex_empty": {
                    "limitId": "codex_empty",
                    "primary": null,
                    "secondary": null
                }
            }
        });
        let now = t("2026-12-03T17:00:00Z");
        let parsed = parse_rate_limits(&result, now);
        let main = parsed.main.expect("main snapshot");
        assert_eq!(main.plan.as_deref(), Some("plus"));
        assert_eq!(main.reached.as_deref(), Some("primary"));
        assert_eq!(main.windows.len(), 2);
        assert_eq!(main.windows[0].slot, "primary");
        assert_eq!(main.windows[0].used_percent, 100.0);
        assert_eq!(main.windows[1].slot, "secondary");
        assert_eq!(main.windows[1].used_percent, 42.5);
        assert_eq!(main.windows[1].resets_at, Some(t("2026-12-10T00:00:00Z")));
        let credits = main.credits.unwrap();
        assert!(credits.has_credits);
        assert!(!credits.unlimited);
        assert_eq!(credits.balance.as_deref(), Some("62500.5"));

        assert_eq!(parsed.extra.len(), 1, "windowless extra bucket is skipped");
        let spark = &parsed.extra[0];
        assert_eq!(spark.limit_id.as_deref(), Some("codex_spark"));
        assert_eq!(spark.limit_name.as_deref(), Some("Codex Spark"));
        assert_eq!(spark.windows[0].used_percent, 18.0);
    }

    #[test]
    fn parses_rate_limits_by_id_when_top_level_is_null_and_handles_empty() {
        let now = t("2026-12-03T17:00:00Z");
        let map_only = json!({
            "rateLimits": null,
            "rateLimitsByLimitId": {
                "codex": {
                    "primary": { "usedPercent": 23.0, "windowDurationMins": 300 }
                }
            }
        });
        let parsed = parse_rate_limits(&map_only, now);
        let main = parsed.main.expect("promoted from rateLimitsByLimitId");
        assert_eq!(main.limit_id.as_deref(), Some("codex"));
        assert_eq!(main.windows[0].used_percent, 23.0);
        assert!(parsed.extra.is_empty());

        let empty = json!({ "rateLimits": null, "rateLimitsByLimitId": {} });
        let parsed_empty = parse_rate_limits(&empty, now);
        assert!(parsed_empty.main.is_none());
        assert!(parsed_empty.extra.is_empty());
    }

    #[tokio::test]
    async fn query_codex_talks_app_server_sets_codex_home_and_handles_errors() {
        let dir = tempfile::tempdir().unwrap();
        let codex_home = dir.path().join("custom-codex-home");
        std::fs::create_dir_all(&codex_home).unwrap();
        let log = dir.path().join("log");
        let fake = script(
            dir.path(),
            "codex",
            &format!(
                r#"[ "$1" = 'app-server' ] || exit 2
echo "CODEX_HOME=$CODEX_HOME" >> '{log}'
while read -r l; do
  echo "IN=$l" >> '{log}'
  case "$l" in
    *'"initialize"'*)
      echo '{{"id":1,"result":{{"userAgent":"codex/test"}}}}'
      echo '{{"method":"account/updated","params":{{}}}}'
      ;;
    *'"account/rateLimits/read"'*)
      echo '{{"id":2,"result":{{"rateLimits":{{"limitId":"codex","primary":{{"usedPercent":11,"windowDurationMins":10080,"resetsAt":1796896943}},"secondary":null,"planType":"pro","rateLimitReachedType":null}}}}}}'
      ;;
  esac
done"#,
                log = log.display()
            ),
        );
        let res = query_codex(&fake, &codex_home, false, CODEX_PROBE_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(res["rateLimits"]["primary"]["usedPercent"], 11);
        let recorded = std::fs::read_to_string(&log).unwrap();
        assert!(
            recorded.contains(&format!("CODEX_HOME={}", codex_home.display())),
            "{recorded}"
        );
        assert!(recorded.contains(r#""method":"initialize""#), "{recorded}");
        assert!(
            recorded.contains(r#""method":"account/rateLimits/read""#),
            "{recorded}"
        );

        // Signed-out JSON-RPC error.
        let signed_out = script(
            dir.path(),
            "codex-out",
            r#"while read -r l; do
  case "$l" in
    *'"initialize"'*) echo '{"id":1,"result":{}}' ;;
    *'"account/rateLimits/read"'*) echo '{"id":2,"error":{"code":-32600,"message":"codex account authentication required to read rate limits"}}' ;;
  esac
done"#,
        );
        let err = query_codex(&signed_out, &codex_home, false, CODEX_PROBE_TIMEOUT)
            .await
            .unwrap_err();
        assert!(err.contains("authentication required"), "{err}");

        // Hung CLI times out and is killed.
        let silent = script(dir.path(), "codex-silent", "sleep 30");
        let err = query_codex(&silent, &codex_home, false, Duration::from_millis(250))
            .await
            .unwrap_err();
        assert!(err.contains("didn’t answer"), "{err}");
    }

    /// A subscription profile keeps its login in the Keychain, not in
    /// `auth.json` (`otto_sessions::accounts::apply_account`): Codex answers
    /// `account/rateLimits/read` for that home only with the same `-c`
    /// overrides its sessions run with (codex-cli 0.175 answers -32600
    /// "authentication required" without them), and an exported API key must
    /// not stand in for the profile's own login.
    #[tokio::test]
    async fn profile_probe_uses_the_profile_keychain_login() {
        let _g = CACHE_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("provider-accounts").join("acct-1");
        std::fs::create_dir_all(&profile).unwrap();
        let log = dir.path().join("argv");
        let fake = script(
            dir.path(),
            "codex",
            &format!(
                r#"echo "$* key=$OPENAI_API_KEY" >> '{log}'
case "$*" in
  *'cli_auth_credentials_store="keyring"'*app-server*) signed_in=1 ;;
  *) signed_in=0 ;;
esac
while read -r l; do
  case "$l" in
    *'"initialize"'*) echo '{{"id":1,"result":{{}}}}' ;;
    *'"account/rateLimits/read"'*)
      if [ $signed_in = 1 ]; then
        echo '{{"id":2,"result":{{"rateLimits":{{"limitId":"codex","primary":{{"usedPercent":100,"windowDurationMins":10080,"resetsAt":1796896943}},"secondary":null,"credits":{{"hasCredits":true,"unlimited":false,"balance":"120.5"}},"individualLimit":null,"spendControlReached":null,"planType":"pro","rateLimitReachedType":null}}}}}}'
      else
        echo '{{"id":2,"error":{{"code":-32600,"message":"codex account authentication required to read rate limits"}}}}'
      fi
      ;;
  esac
done"#,
                log = log.display()
            ),
        );
        std::env::set_var("OPENAI_API_KEY", "fixture-key");
        refresh_homes(&fake, std::slice::from_ref(&profile), true).await;
        std::env::remove_var("OPENAI_API_KEY");
        let argv = std::fs::read_to_string(&log).unwrap();
        assert!(
            argv.starts_with(
                r#"-c forced_login_method="chatgpt" -c cli_auth_credentials_store="keyring" app-server"#
            ),
            "{argv}"
        );
        assert!(!argv.contains("fixture-key"), "{argv}");
        let main = reading(&profile)
            .expect("a reading")
            .answer
            .expect("the profile's login answered")
            .main
            .expect("main bucket");
        assert_eq!(main.windows[0].used_percent, 100.0);
        let credits = main.credits.expect("credits");
        assert!(credits.has_credits);
        assert_eq!(credits.balance.as_deref(), Some("120.5"));
    }

    #[tokio::test]
    async fn probe_started_before_invalidation_cannot_repopulate_cache() {
        let _g = CACHE_TEST_LOCK.lock().await;
        let home = PathBuf::from("/tmp/otto-usage-stale-epoch-home");
        let started = CACHE_EPOCH.load(Ordering::Acquire);
        let now = Utc::now();
        // Invalidation lands while the probe is in flight.
        invalidate_cache();
        assert!(
            !store_reading(home.clone(), now, started, Ok(Default::default())),
            "stale-epoch probe answer must be rejected"
        );
        assert!(reading(&home).is_none());
        assert!(!readings().contains_key(&home));
        // A probe that started after the invalidation is accepted.
        let fresh = CACHE_EPOCH.load(Ordering::Acquire);
        assert!(store_reading(
            home.clone(),
            now,
            fresh,
            Ok(Default::default())
        ));
        assert!(reading(&home).is_some());
        // An entry that predates a later invalidation is hidden even if present.
        invalidate_cache();
        assert!(reading(&home).is_none());
    }

    #[tokio::test]
    async fn cache_ttl_single_flight_and_invalidate_response_cache_force_refresh() {
        let _guard = CACHE_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let codex_home = home.join(".codex");
        std::fs::create_dir_all(&codex_home).unwrap();
        let runs = dir.path().join("runs");
        let fake = script(
            dir.path(),
            "codex",
            &format!(
                r#"echo 1 >> '{runs}'
n=$(wc -l < '{runs}' | tr -d ' ')
pct=$((n * 10))
while read -r l; do
  case "$l" in
    *'"initialize"'*) echo '{{"id":1,"result":{{}}}}' ;;
    *'"account/rateLimits/read"'*)
      echo '{{"id":2,"result":{{"rateLimits":{{"limitId":"codex","primary":{{"usedPercent":'"$pct"',"windowDurationMins":10080,"resetsAt":1796896943}},"planType":"pro"}}}}}}'
      ;;
  esac
done"#,
                runs = runs.display()
            ),
        );

        // Initial probe populates cache (10%).
        refresh_homes(&fake, std::slice::from_ref(&codex_home), true).await;
        let first = reading(&codex_home).expect("cached after cold probe");
        assert_eq!(
            first
                .answer
                .as_ref()
                .unwrap()
                .main
                .as_ref()
                .unwrap()
                .windows[0]
                .used_percent,
            10.0
        );
        assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 1);

        // Second refresh within 5-min TTL reuses cache without spawning codex.
        refresh_homes(&fake, std::slice::from_ref(&codex_home), false).await;
        assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 1);

        // `invalidate_response_cache()` (called by `GET /usage/limits?refresh=1`)
        // clears the cached entry and arms the immediate forced refresh so
        // `probes::refresh` probes codex again and returns 20% immediately.
        super::super::invalidate_response_cache();
        assert!(reading(&codex_home).is_none(), "cache cleared");
        super::super::probes::refresh(&home, |cli| (cli == "codex").then(|| fake.clone())).await;
        let refreshed = reading(&codex_home).expect("fresh reading immediately after ?refresh=1");
        assert_eq!(
            refreshed
                .answer
                .as_ref()
                .unwrap()
                .main
                .as_ref()
                .unwrap()
                .windows[0]
                .used_percent,
            20.0
        );
        assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 2);

        // Concurrent cold probes for a second home share ONE codex run (single-flight).
        let home2 = dir.path().join("account-2");
        std::fs::create_dir_all(&home2).unwrap();
        let runs2 = dir.path().join("runs2");
        let slow_fake = script(
            dir.path(),
            "codex-slow",
            &format!(
                r#"echo 1 >> '{runs2}'
sleep 0.15
while read -r l; do
  case "$l" in
    *'"initialize"'*) echo '{{"id":1,"result":{{}}}}' ;;
    *'"account/rateLimits/read"'*)
      echo '{{"id":2,"result":{{"rateLimits":{{"limitId":"codex","primary":{{"usedPercent":7,"windowDurationMins":300}},"planType":"pro"}}}}}}'
      ;;
  esac
done"#,
                runs2 = runs2.display()
            ),
        );
        tokio::join!(
            refresh_homes(&slow_fake, std::slice::from_ref(&home2), true),
            refresh_homes(&slow_fake, std::slice::from_ref(&home2), true),
        );
        assert_eq!(
            std::fs::read_to_string(&runs2).unwrap().lines().count(),
            1,
            "concurrent probes for the same CODEX_HOME share a single CLI run"
        );
        assert_eq!(
            reading(&home2)
                .unwrap()
                .answer
                .unwrap()
                .main
                .unwrap()
                .windows[0]
                .used_percent,
            7.0
        );
    }

    #[test]
    fn parse_window_extreme_resets_in_seconds_returns_none_instead_of_panicking() {
        let now = Utc::now();
        let w = serde_json::json!({
            "usedPercent": 42.0,
            "resetsInSeconds": i64::MAX
        });
        let parsed = parse_window("5h", &w, now).expect("valid window");
        assert_eq!(parsed.used_percent, 42.0);
        assert_eq!(parsed.resets_at, None);
    }
}
