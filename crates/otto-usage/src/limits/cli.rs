//! ACTIVE Claude check, opt-in per login: run that login's own `claude` CLI
//! and ask it for plan usage over its stream-json control protocol. Otto never
//! reads the login; the CLI calls Anthropic's usage endpoint itself.
//!
//! The exchange is the Agent SDK's, from `@anthropic-ai/claude-agent-sdk`
//! 0.3.322 `sdk.mjs` (`ProcessTransport.initialize` builds the argv; `Query.
//! request` frames a control request as `{request_id, type:"control_request",
//! request}` + `\n` and resolves on the `control_response` whose
//! `response.request_id` matches, rejecting when `response.subtype` is not
//! `success`; `usage_EXPERIMENTAL_…` sends `{subtype:"get_usage",
//! skip_behaviors:true}` and returns `response.response`):
//!   1. spawn `claude --output-format stream-json --verbose --input-format
//!      stream-json --tools= --setting-sources= --strict-mcp-config
//!      --no-session-persistence` (no tools, no settings / hooks, no MCP
//!      servers, no transcript) with the login's `CLAUDE_CONFIG_DIR`;
//!   2. write `initialize`, wait for its success;
//!   3. write `get_usage`, wait for its answer; no prompt is ever sent;
//!   4. kill the child. The whole exchange has a hard timeout.
//!
//! Answers are cached for [`CHECK_TTL`] and one check per login runs at a time.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use otto_core::keyed_lock::KeyedLocks;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::claude::{self, UsageAnswer};

/// How long a check's answer (or failure) is reused.
pub const CHECK_TTL: Duration = Duration::from_secs(5 * 60);
/// The hard limit on one CLI exchange.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

const INIT_ID: &str = "otto-init";
const USAGE_ID: &str = "otto-usage";
/// Lines read before giving up on an answer (a CLI that floods stdout).
const MAX_LINES: usize = 10_000;

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:=+@".contains(&b))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn direct_exe_exists(exe: &str) -> bool {
    if exe.contains('/') {
        return std::path::Path::new(exe).is_file();
    }
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|v| std::env::split_paths(&v).collect::<Vec<_>>())
        .any(|dir| dir.join(exe).is_file())
}

/// Build a `tokio::process::Command` from a raw provider `program` string
/// (supporting leading `KEY=VAL`, `~/` paths, multi-token wrapper commands,
/// deduplicating `tail_args`, and falling back to a login shell for `~/.zshrc`
/// aliases/functions).
pub(super) fn build_cli_command(
    program: &str,
    tail_args: &[&str],
    strip_session_flags: bool,
) -> tokio::process::Command {
    let home = otto_transcript::roots::home_dir();
    let trimmed = program.trim();
    if trimmed.contains('/') && !trimmed.contains('=') && std::path::Path::new(trimmed).is_file() {
        let mut cmd = tokio::process::Command::new(trimmed);
        cmd.kill_on_drop(true);
        cmd.args(tail_args);
        #[cfg(unix)]
        cmd.process_group(0);
        return cmd;
    }
    let tokens = otto_transcript::claude_config::split_command_tokens(trimmed);
    let mut env_pairs: Vec<(String, String)> = Vec::new();
    let mut idx = 0;
    while idx < tokens.len() {
        if let Some((k, v)) = otto_transcript::claude_config::parse_env_assignment(&tokens[idx]) {
            let expanded = if v.starts_with("~/") || v == "~" {
                otto_transcript::claude_config::expand_home_path(v, &home)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| v.to_string())
            } else {
                v.to_string()
            };
            env_pairs.push((k.to_string(), expanded));
            idx += 1;
        } else {
            break;
        }
    }
    let exe_raw = tokens.get(idx).map(String::as_str).unwrap_or(trimmed);
    let exe = if exe_raw.starts_with("~/") || exe_raw == "~" {
        otto_transcript::claude_config::expand_home_path(exe_raw, &home)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| exe_raw.to_string())
    } else {
        exe_raw.to_string()
    };
    let mut prefix_args: Vec<String> = Vec::new();
    let rest = if idx < tokens.len() {
        &tokens[idx + 1..]
    } else {
        &[]
    };
    let mut ri = 0;
    while ri < rest.len() {
        let a = &rest[ri];
        if strip_session_flags && (a == "--session-id" || a == "--resume" || a == "--conversation")
        {
            ri += 2;
            continue;
        }
        if strip_session_flags
            && (a.starts_with("--session-id=")
                || a.starts_with("--resume=")
                || a.starts_with("--conversation="))
        {
            ri += 1;
            continue;
        }
        let expanded = if a.starts_with("~/") || a == "~" {
            otto_transcript::claude_config::expand_home_path(a, &home)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| a.clone())
        } else {
            a.clone()
        };
        prefix_args.push(expanded);
        ri += 1;
    }
    let has_tail = !tail_args.is_empty()
        && prefix_args.len() >= tail_args.len()
        && prefix_args
            .windows(tail_args.len())
            .any(|w| w.iter().map(String::as_str).eq(tail_args.iter().copied()));
    if direct_exe_exists(&exe) {
        let mut cmd = tokio::process::Command::new(&exe);
        cmd.kill_on_drop(true);
        cmd.envs(env_pairs);
        cmd.args(&prefix_args);
        if !has_tail {
            cmd.args(tail_args);
        }
        #[cfg(unix)]
        cmd.process_group(0);
        return cmd;
    }
    // Login-shell fallback for `~/.zshrc` aliases/functions (e.g. `claude-work`).
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/zsh".to_string());
    let mut script_parts = Vec::new();
    for (k, v) in &env_pairs {
        script_parts.push(format!("{k}={}", shell_quote(v)));
    }
    script_parts.push(shell_quote(&exe));
    for a in &prefix_args {
        script_parts.push(shell_quote(a));
    }
    script_parts.push("\"$@\"".to_string());
    let script = script_parts.join(" ");
    let mut cmd = tokio::process::Command::new(shell);
    cmd.kill_on_drop(true);
    cmd.args(["-lic", &script, "otto-cli-probe"]);
    if !has_tail {
        cmd.args(tail_args);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    cmd
}

#[cfg(unix)]
pub(super) struct KillGroup(Option<u32>);

#[cfg(unix)]
impl KillGroup {
    pub(super) fn new(pid: Option<u32>) -> Self {
        Self(pid)
    }

    pub(super) fn kill_now(&mut self) {
        if let Some(pid) = self.0.take() {
            if let Ok(pgid) = i32::try_from(pid) {
                if pgid > 0 {
                    // SAFETY: child was spawned with `process_group(0)` so `pgid == child_pid`.
                    unsafe {
                        libc::killpg(pgid, libc::SIGKILL);
                    }
                }
            }
        }
    }
}

#[cfg(unix)]
impl Drop for KillGroup {
    fn drop(&mut self) {
        self.kill_now();
    }
}

#[cfg(not(unix))]
pub(super) struct KillGroup;

#[cfg(not(unix))]
impl KillGroup {
    pub(super) fn new(_pid: Option<u32>) -> Self {
        Self
    }

    pub(super) fn kill_now(&mut self) {}
}

/// Run one `get_usage` exchange. `Err` carries a sentence the page shows.
pub(crate) async fn query_usage(
    program: &str,
    config_dir: &Path,
    default_login: bool,
    timeout: Duration,
) -> Result<Value, String> {
    let mut cmd = build_cli_command(
        program,
        &[
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
            "--tools=",
            "--setting-sources=",
            "--strict-mcp-config",
            "--no-session-persistence",
        ],
        true,
    );
    cmd.current_dir(std::env::temp_dir())
        // The subscription login, never an API key that happens to be exported.
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env_remove("CLAUDE_CODE_OAUTH_TOKEN")
        .env_remove("NODE_OPTIONS")
        .env("CLAUDE_CODE_ENTRYPOINT", "sdk-ts")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if default_login {
        cmd.env_remove("CLAUDE_CONFIG_DIR");
    } else {
        cmd.env("CLAUDE_CONFIG_DIR", config_dir);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Couldn’t start the Claude CLI ({program}): {e}"))?;
    let mut pg = KillGroup::new(child.id());
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        pg.kill_now();
        let _ = child.start_kill();
        return Err("Couldn’t talk to the Claude CLI.".into());
    };
    let exchange = async {
        let mut lines = BufReader::new(stdout).lines();
        send(
            &mut stdin,
            INIT_ID,
            json!({"subtype": "initialize", "hooks": null}),
        )
        .await?;
        let init = await_response(&mut lines, INIT_ID).await?;
        if signed_out(&init) {
            return Err(not_signed_in(config_dir, default_login));
        }
        send(
            &mut stdin,
            USAGE_ID,
            json!({"subtype": "get_usage", "skip_behaviors": true}),
        )
        .await?;
        await_response(&mut lines, USAGE_ID).await
    };
    let out = tokio::time::timeout(timeout, exchange).await;
    pg.kill_now();
    let _ = child.start_kill();
    let _ = child.wait().await;
    match out {
        Ok(r) => r,
        Err(_) => Err(format!(
            "The Claude CLI didn’t answer within {} s.",
            timeout.as_secs().max(1)
        )),
    }
}

/// `initialize` says the login has no sign-in at all: an Anthropic backend,
/// no claude.ai plan, no API key, and `tokenSource: "none"` (what `claude
/// auth status` reports as `loggedIn: false`). Older CLIs without `account`
/// are not judged.
fn signed_out(init: &Value) -> bool {
    let Some(a) = init.get("account") else {
        return false;
    };
    a.get("apiProvider").and_then(Value::as_str) == Some("firstParty")
        && a.get("tokenSource").and_then(Value::as_str) == Some("none")
        && a.get("subscriptionType").is_none()
        && a.get("apiKeySource").is_none()
}

/// What to run to sign the login in.
fn not_signed_in(config_dir: &Path, default_login: bool) -> String {
    let cmd = if default_login {
        "claude".to_string()
    } else {
        let home = otto_transcript::roots::home_dir();
        format!(
            "CLAUDE_CONFIG_DIR={} claude",
            super::tilde(config_dir, &home)
        )
    };
    format!("This login isn’t signed in. Run `{cmd}` and /login.")
}

async fn send(
    stdin: &mut tokio::process::ChildStdin,
    id: &str,
    request: Value,
) -> Result<(), String> {
    let line = json!({"request_id": id, "type": "control_request", "request": request});
    stdin
        .write_all(format!("{line}\n").as_bytes())
        .await
        .map_err(|_| "The Claude CLI exited before answering.".to_string())?;
    stdin
        .flush()
        .await
        .map_err(|_| "The Claude CLI exited before answering.".to_string())
}

async fn await_response(
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    id: &str,
) -> Result<Value, String> {
    for _ in 0..MAX_LINES {
        let Ok(Some(line)) = lines.next_line().await else {
            return Err(
                "The Claude CLI exited before answering (is this login signed in?).".into(),
            );
        };
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v.get("type").and_then(Value::as_str) != Some("control_response") {
            continue;
        }
        let Some(resp) = v.get("response") else {
            continue;
        };
        if resp.get("request_id").and_then(Value::as_str) != Some(id) {
            continue;
        }
        if resp.get("subtype").and_then(Value::as_str) == Some("success") {
            return Ok(resp.get("response").cloned().unwrap_or(Value::Null));
        }
        let why = resp
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        let why: String = why.chars().take(200).collect();
        return Err(format!("The Claude CLI refused the usage request: {why}"));
    }
    Err("The Claude CLI never answered the usage request.".into())
}

/// One lock per login: a second caller waits for the first check, then finds
/// its answer cached instead of starting another CLI.
static FLIGHTS: KeyedLocks<PathBuf> = KeyedLocks::new();

/// Whether a check for `dir` is running now.
pub(crate) fn in_flight(dir: &Path) -> bool {
    FLIGHTS.try_lock(dir).is_none()
}

/// Check `dir` unless an answer younger than [`CHECK_TTL`] exists; record the
/// answer (windows replace the stored ones) or the failure. `program`: the
/// `claude` binary (`None`: not installed → a failure, not a spawn).
pub(crate) async fn check(
    program: Option<&str>,
    dir: &Path,
    default_login: bool,
    timeout: Duration,
    now: impl Fn() -> DateTime<Utc>,
) {
    let _held = FLIGHTS.lock(dir).await;
    let fresh = claude::entry(dir)
        .and_then(|e| e.checked_at)
        .is_some_and(|at| (now() - at).to_std().is_ok_and(|age| age < CHECK_TTL));
    if fresh {
        return;
    }
    let result = match program {
        None => Err("The Claude CLI isn’t installed (Settings ▸ Providers).".to_string()),
        Some(p) => query_usage(p, dir, default_login, timeout).await,
    };
    let at = now();
    let answer = result.and_then(|resp| {
        claude::parse_get_usage(&resp, at)
            .ok_or_else(|| "The Claude CLI answered in a shape Otto doesn’t know.".to_string())
    });
    claude::update(dir, |e| {
        e.checked_at = Some(at);
        match answer {
            Ok(UsageAnswer::Windows {
                plan,
                windows,
                scoped_name,
            }) => {
                e.check_error = None;
                e.plan = plan.or(e.plan.take());
                e.scoped_name = scoped_name.or(e.scoped_name.take());
                e.windows = windows;
            }
            Ok(UsageAnswer::Unavailable) => {
                e.check_error = Some(
                    "This login reports no plan limits (an API key, Bedrock or Vertex login)."
                        .into(),
                );
            }
            Ok(UsageAnswer::NotFetched) => {
                e.check_error = Some(
                    "Anthropic didn’t return this login’s usage (offline, rate-limited, or the sign-in expired). Try again later; if it keeps failing, sign in again with /login."
                        .into(),
                );
            }
            Err(why) => e.check_error = Some(why),
        }
    });
    super::bump_write_generation();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A fake `claude`: logs its argv, CLAUDE_CONFIG_DIR and every stdin line
    /// to `<dir>/log`, counts runs in `<dir>/runs`, and answers the two
    /// control requests with `usage_json` (an SDK-shaped get_usage reply).
    fn fake_cli(dir: &Path, usage_json: &str) -> PathBuf {
        fake_cli_with(dir, "{}", usage_json)
    }

    /// [`fake_cli`] whose `initialize` answers `init_json`.
    fn fake_cli_with(dir: &Path, init_json: &str, usage_json: &str) -> PathBuf {
        let p = dir.join("claude");
        let log = dir.join("log");
        let runs = dir.join("runs");
        let script = format!(
            r#"#!/bin/sh
echo run >> '{runs}'
echo "argv: $*" >> '{log}'
echo "config: $CLAUDE_CONFIG_DIR" >> '{log}'
echo "apikey: ${{ANTHROPIC_API_KEY:-none}}" >> '{log}'
echo 'not json, a warning'
read line; echo "in: $line" >> '{log}'
echo '{{"type":"system","subtype":"init","session_id":"s"}}'
echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"otto-init","response":{init}}}}}'
read line; echo "in: $line" >> '{log}'
echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"other","response":{{}}}}}}'
echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"otto-usage","response":{usage}}}}}'
read line
"#,
            runs = runs.display(),
            log = log.display(),
            usage = usage_json,
            init = init_json,
        );
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    const USAGE: &str = r#"{"subscription_type":"max","rate_limits_available":true,"rate_limits":{"five_hour":{"utilization":23.5,"resets_at":"2099-01-01T00:00:00Z"},"seven_day":{"utilization":41.0,"resets_at":"2099-01-05T00:00:00Z"}}}"#;

    fn runs(dir: &Path) -> usize {
        std::fs::read_to_string(dir.join("runs"))
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }

    #[tokio::test]
    async fn the_exchange_is_initialize_then_get_usage_with_the_login_dir() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_cli(dir.path(), USAGE);
        let cfg = dir.path().join("account-home");
        let resp = query_usage(cli.to_str().unwrap(), &cfg, false, CHECK_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(resp["subscription_type"], "max");
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert!(log.contains("--input-format stream-json"), "{log}");
        assert!(
            log.contains("--tools= --setting-sources= --strict-mcp-config"),
            "{log}"
        );
        assert!(log.contains(&format!("config: {}", cfg.display())), "{log}");
        let ins: Vec<Value> = log
            .lines()
            .filter_map(|l| l.strip_prefix("in: "))
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(ins.len(), 2, "no prompt is ever sent");
        assert_eq!(ins[0]["type"], "control_request");
        assert_eq!(ins[0]["request_id"], "otto-init");
        assert_eq!(ins[0]["request"]["subtype"], "initialize");
        assert_eq!(ins[1]["request_id"], "otto-usage");
        assert_eq!(ins[1]["request"]["subtype"], "get_usage");
        assert_eq!(ins[1]["request"]["skip_behaviors"], true);
    }

    #[tokio::test]
    async fn an_error_response_is_a_reason_not_a_number() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("claude");
        std::fs::write(
            &p,
            "#!/bin/sh\nread l\necho '{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"otto-init\",\"response\":{}}}'\nread l\necho '{\"type\":\"control_response\",\"response\":{\"subtype\":\"error\",\"request_id\":\"otto-usage\",\"error\":\"not logged in\"}}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = query_usage(p.to_str().unwrap(), dir.path(), false, CHECK_TIMEOUT)
            .await
            .expect_err("an error subtype");
        assert!(err.contains("not logged in"), "{err}");
    }

    #[tokio::test]
    async fn a_silent_cli_times_out_and_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("claude");
        std::fs::write(&p, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = std::time::Instant::now();
        let err = query_usage(
            p.to_str().unwrap(),
            dir.path(),
            false,
            Duration::from_millis(300),
        )
        .await
        .expect_err("timeout");
        assert!(err.contains("didn’t answer"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_check_is_cached_and_failures_are_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_cli(dir.path(), USAGE);
        let cfg = dir.path().join("cfg");
        let now = Utc::now();
        check(
            Some(cli.to_str().unwrap()),
            &cfg,
            false,
            CHECK_TIMEOUT,
            || now,
        )
        .await;
        check(
            Some(cli.to_str().unwrap()),
            &cfg,
            false,
            CHECK_TIMEOUT,
            || now,
        )
        .await;
        assert_eq!(runs(dir.path()), 1, "the second check reused the answer");
        let e = claude::entry(&cfg).unwrap();
        assert_eq!(e.plan.as_deref(), Some("max"));
        assert_eq!(e.windows["five_hour"].used_percent, 23.5);
        assert_eq!(e.check_error, None);
        // Past the TTL it runs again.
        let later = now + chrono::Duration::minutes(6);
        check(
            Some(cli.to_str().unwrap()),
            &cfg,
            false,
            CHECK_TIMEOUT,
            || later,
        )
        .await;
        assert_eq!(runs(dir.path()), 2);
        // No CLI: recorded as a failure, the old windows stay with their age.
        let missing = dir.path().join("missing");
        check(None, &missing, false, CHECK_TIMEOUT, || now).await;
        let e = claude::entry(&missing).unwrap();
        assert!(e.check_error.unwrap().contains("isn’t installed"));
        assert!(e.windows.is_empty());
    }

    /// What CLI 2.1.326 answers for a config dir with no sign-in.
    const SIGNED_OUT_INIT: &str =
        r#"{"account":{"tokenSource":"none","apiProvider":"firstParty"}}"#;
    const SIGNED_OUT_USAGE: &str = r#"{"session":{"total_cost_usd":0},"subscription_type":null,"rate_limits_available":false,"rate_limits":null,"behaviors":null}"#;

    #[tokio::test]
    async fn a_signed_out_login_says_how_to_sign_in_and_an_api_key_login_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_cli_with(dir.path(), SIGNED_OUT_INIT, SIGNED_OUT_USAGE);
        let home = otto_transcript::roots::home_dir();
        let cfg = home.join(format!(".claude-otto-test-{}", std::process::id()));
        let now = Utc::now();
        check(
            Some(cli.to_str().unwrap()),
            &cfg,
            false,
            CHECK_TIMEOUT,
            || now,
        )
        .await;
        let why = claude::entry(&cfg).unwrap().check_error.unwrap();
        assert_eq!(
            why,
            format!(
                "This login isn’t signed in. Run `CLAUDE_CONFIG_DIR=~/.claude-otto-test-{} claude` and /login.",
                std::process::id()
            )
        );
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert!(!log.contains("get_usage"), "nothing more is asked: {log}");
        assert!(!cfg.exists(), "the fake CLI never touched the dir");

        // The default login names plain `claude`.
        let other = tempfile::tempdir().unwrap();
        let cli = fake_cli_with(other.path(), SIGNED_OUT_INIT, SIGNED_OUT_USAGE);
        let default_dir = other.path().join("default");
        check(
            Some(cli.to_str().unwrap()),
            &default_dir,
            true,
            CHECK_TIMEOUT,
            || now,
        )
        .await;
        let why = claude::entry(&default_dir).unwrap().check_error.unwrap();
        assert!(why.contains("Run `claude` and /login"), "{why}");

        // An API-key login answers the same get_usage but is signed in.
        let keyed = tempfile::tempdir().unwrap();
        let cli = fake_cli_with(
            keyed.path(),
            r#"{"account":{"apiKeySource":"/login managed key","apiProvider":"firstParty"}}"#,
            SIGNED_OUT_USAGE,
        );
        let cfg = keyed.path().join("cfg");
        check(
            Some(cli.to_str().unwrap()),
            &cfg,
            false,
            CHECK_TIMEOUT,
            || now,
        )
        .await;
        let why = claude::entry(&cfg).unwrap().check_error.unwrap();
        assert!(why.contains("no plan limits"), "{why}");
    }

    #[tokio::test]
    async fn a_failed_usage_fetch_is_not_an_unknown_shape() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_cli(
            dir.path(),
            r#"{"subscription_type":"max","rate_limits_available":true,"rate_limits":null}"#,
        );
        let cfg = dir.path().join("cfg");
        let now = Utc::now();
        check(
            Some(cli.to_str().unwrap()),
            &cfg,
            false,
            CHECK_TIMEOUT,
            || now,
        )
        .await;
        let why = claude::entry(&cfg).unwrap().check_error.unwrap();
        assert!(why.starts_with("Anthropic didn’t return"), "{why}");
    }

    #[tokio::test]
    async fn concurrent_checks_share_one_cli_run() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_cli(dir.path(), USAGE);
        let cfg = dir.path().join("cfg");
        let program = cli.to_str().unwrap().to_string();
        let now = Utc::now();
        let a = check(Some(program.as_str()), &cfg, false, CHECK_TIMEOUT, || now);
        let b = check(Some(program.as_str()), &cfg, false, CHECK_TIMEOUT, || now);
        tokio::join!(a, b);
        assert_eq!(runs(dir.path()), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn usage_probe_kills_grandchild_process_group_on_timeout() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let script = dir.path().join("fake-probe.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nsleep 30 >/dev/null 2>&1 &\necho $! > {}\nexec sleep 30\n",
                shell_quote(&pid_file.to_string_lossy())
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let res = query_usage(
            script.to_str().unwrap(),
            dir.path(),
            false,
            Duration::from_millis(300),
        )
        .await;
        assert!(res.is_err());

        let child_pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("grandchild pid recorded")
            .trim()
            .parse()
            .expect("numeric pid");
        // Give the kernel a short moment to reap SIGKILLed grandchild.
        let mut dead = false;
        for _ in 0..40 {
            // SAFETY: signal 0 only probes process existence.
            if unsafe { libc::kill(child_pid, 0) } == -1 {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(dead, "grandchild pid {child_pid} survived probe timeout");
    }
}
