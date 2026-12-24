//! One text-in/text-out Claude turn run HEADLESS (`claude -p`, stream-json)
//! — the commit and PR drafts. No TUI, so no start-up screen (an MCP approval
//! dialog, a login notice, onboarding) can swallow the prompt; no MCP
//! servers, tools, hooks, plugins or settings (`--strict-mcp-config`,
//! `--tools=`, `--setting-sources=`); no session file; and it runs in the
//! temp dir, so nothing is read from or written into the repository. The
//! prompt carries everything the model needs (the diff).

use std::process::Stdio;
use std::time::Duration;

use otto_core::economy::ONE_SHOT_ENV;
use otto_core::{Error, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// A draft that has not answered by now is not coming: say so instead of
/// leaving the card spinning (the CLI answers a one-file draft in seconds).
pub const DRAFT_TIMEOUT: Duration = Duration::from_secs(30);

/// The argv after the program: print mode, streamed, nothing attached.
pub fn draft_args(model: &str) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--strict-mcp-config",
        "--tools=",
        "--setting-sources=",
        "--no-session-persistence",
        "--disable-slash-commands",
    ]
    .map(String::from)
    .into();
    if !model.trim().is_empty() {
        args.extend(["--model".to_string(), model.trim().to_string()]);
    }
    args
}

/// Draft with the `claude` provider as Settings › Providers configures it
/// (its command and env; a shell alias goes through the login shell, as
/// sessions do). `on_text` gets each streamed piece of the reply.
pub async fn claude_draft(
    providers: &otto_sessions::ProviderRegistry,
    model: &str,
    prompt: &str,
    on_text: impl FnMut(&str) + Send,
) -> Result<String> {
    claude_draft_metered(providers, model, prompt, on_text)
        .await
        .0
}

/// A single non-persistent CLI turn. Only terminal result counters are
/// authoritative: assistant frames and stream deltas overlap those totals.
#[derive(Default, Debug, PartialEq)]
pub struct DraftUsage {
    pub model: String,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost_usd: Option<f64>,
    pub duration_ms: u64,
}

fn model_name(name: &str) -> Option<&str> {
    (!name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_:/".contains(&c)))
    .then_some(name)
}

fn result_usage(msg: &Value, model: &str) -> Option<DraftUsage> {
    // Prefer canonical aggregate counts. A few wrappers emit only the
    // per-model breakdown. In print mode one model normally does all the work.
    let models = msg.get("modelUsage").and_then(Value::as_object);
    let reported_model = models.and_then(|m| {
        if m.len() > 1 {
            Some("mixed")
        } else {
            model_name(m.keys().next()?)
        }
    });
    let reported_cost = |value: &Value| value.as_f64().filter(|v| v.is_finite() && *v >= 0.0);
    let counter = |key: &str, alt: &str| {
        msg.get("usage")
            .and_then(|v| v.get(key))
            .and_then(Value::as_u64)
            .or_else(|| {
                models.map(|m| {
                    m.values()
                        .filter_map(|v| v.get(alt)?.as_u64())
                        .fold(0u64, u64::saturating_add)
                })
            })
            .unwrap_or_default()
    };
    let usage = DraftUsage {
        model: reported_model
            .or_else(|| model_name(model))
            .unwrap_or_default()
            .to_owned(),
        input: counter("input_tokens", "inputTokens"),
        output: counter("output_tokens", "outputTokens"),
        cache_read: counter("cache_read_input_tokens", "cacheReadInputTokens"),
        cache_write: counter("cache_creation_input_tokens", "cacheCreationInputTokens"),
        cost_usd: msg
            .get("total_cost_usd")
            .and_then(reported_cost)
            .or_else(|| {
                let rows = models.filter(|m| !m.is_empty())?;
                let total = rows.values().try_fold(0.0, |sum, row| {
                    Some(sum + reported_cost(row.get("costUSD")?)?)
                })?;
                total.is_finite().then_some(total)
            }),
        duration_ms: msg
            .get("duration_ms")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
    };
    (usage.input != 0
        || usage.output != 0
        || usage.cache_read != 0
        || usage.cache_write != 0
        || usage.cost_usd.unwrap_or_default() > 0.0)
        .then_some(usage)
}

/// Preserve billed usage even if the terminal result contains an error.
pub async fn claude_draft_metered(
    providers: &otto_sessions::ProviderRegistry,
    model: &str,
    prompt: &str,
    on_text: impl FnMut(&str) + Send,
) -> (Result<String>, Option<DraftUsage>) {
    let spec = providers.get("claude");
    let program = spec
        .as_ref()
        .map_or("claude", |s| s.cmd.as_str())
        .to_string();
    // `~` expanded as a session spawn does (`CLAUDE_CONFIG_DIR=~/.claude-work`).
    let home = otto_transcript::roots::home_dir();
    let env: Vec<(String, String)> = spec
        .as_ref()
        .map(|s| {
            s.env
                .iter()
                .map(|(k, v)| {
                    let v = (v == "~" || v.starts_with("~/"))
                        .then(|| otto_transcript::claude_config::expand_home_path(v, &home))
                        .flatten()
                        .map_or_else(|| v.clone(), |p| p.to_string_lossy().into_owned());
                    (k.clone(), v)
                })
                .collect()
        })
        .unwrap_or_default();
    let (program, args) = if otto_sessions::providers::resolves_on_path(&program) {
        (program, draft_args(model))
    } else {
        otto_sessions::providers::shell_wrapped(&program, draft_args(model))
    };
    let mut usage = None;
    let result = metered_turn(
        &program,
        &args,
        &env,
        prompt,
        DRAFT_TIMEOUT,
        on_text,
        &mut usage,
    )
    .await;
    (result, usage)
}

/// Run `program args` as one stream-json turn: send `prompt` as the user
/// message, forward text deltas to `on_text`, return the reply. Dropping the
/// future kills the CLI and everything it started (Stop): a login-shell
/// wrapper that runs a shell function or an EXIT trap doesn't exec into it.
pub async fn text_turn(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    prompt: &str,
    timeout: Duration,
    on_text: impl FnMut(&str) + Send,
) -> Result<String> {
    metered_turn(program, args, env, prompt, timeout, on_text, &mut None).await
}

async fn metered_turn(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    prompt: &str,
    timeout: Duration,
    mut on_text: impl FnMut(&str) + Send,
    usage: &mut Option<DraftUsage>,
) -> Result<String> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .env(ONE_SHOT_ENV.0, ONE_SHOT_ENV.1)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0)
        .spawn()
        .map_err(|e| Error::Upstream(format!("couldn’t start the Claude CLI ({program}): {e}")))?;
    // Declared after `child`, so it drops first: the leader is not reaped
    // yet, so its pid still names this group.
    let _group = KillGroup(child.id());
    let (Some(mut stdin), Some(stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(Error::Internal("the Claude CLI has no stdio".into()));
    };
    // Drained alongside stdout: a CLI blocked on a full stderr pipe would
    // never finish its stdout. Only its tail is kept (the error is its last
    // line); the set aborts the drain when the turn ends.
    let mut drain = tokio::task::JoinSet::new();
    drain.spawn(async move {
        let (mut tail, mut chunk) = (Vec::new(), [0u8; 8192]);
        while let Ok(n @ 1..) = stderr.read(&mut chunk).await {
            tail.extend_from_slice(&chunk[..n]);
            tail.drain(..tail.len().saturating_sub(16 * 1024));
        }
        String::from_utf8_lossy(&tail).into_owned()
    });
    let turn = async {
        let user = json!({
            "type": "user",
            "session_id": "",
            "message": {"role": "user", "content": [{"type": "text", "text": prompt}]},
            "parent_tool_use_id": null,
        });
        // A CLI that died at start-up closes stdin; its stderr says why.
        if let Ok(mut wire) = serde_json::to_vec(&user) {
            wire.push(b'\n');
            if let Err(e) = stdin.write_all(&wire).await {
                tracing::debug!(error = %e, "headless claude: stdin write failed (child may have exited early)");
            } else if let Err(e) = stdin.flush().await {
                tracing::debug!(error = %e, "headless claude: stdin flush failed (child may have exited early)");
            }
        }
        let mut streamed = String::new();
        let mut model = String::new();
        // Bytes, not `lines()`: one non-UTF-8 byte must not end the read.
        let (mut out, mut buf) = (BufReader::new(stdout), Vec::with_capacity(4096));
        // A line is capped: past it, the rest reads as junk lines and is skipped.
        while (&mut out)
            .take(MAX_LINE)
            .read_until(b'\n', &mut buf)
            .await
            .is_ok_and(|n| n > 0)
        {
            let msg = match std::str::from_utf8(&buf) {
                Ok(s) => serde_json::from_str::<Value>(s),
                Err(_) => serde_json::from_str::<Value>(&String::from_utf8_lossy(&buf)),
            };
            buf.clear();
            let Ok(msg) = msg else {
                continue;
            };
            match msg.get("type").and_then(Value::as_str) {
                Some("stream_event") => {
                    let delta = msg.pointer("/event/delta");
                    if delta.and_then(|d| d.get("type")).and_then(Value::as_str)
                        == Some("text_delta")
                    {
                        if let Some(t) = delta.and_then(|d| d.get("text")).and_then(Value::as_str) {
                            streamed.push_str(t);
                            on_text(t);
                        }
                    }
                }
                Some("system") | Some("assistant") => {
                    if let Some(name) = msg
                        .pointer("/message/model")
                        .or_else(|| msg.get("model"))
                        .and_then(Value::as_str)
                        .and_then(model_name)
                    {
                        model = name.to_owned();
                    }
                }
                Some("result") => {
                    *usage = result_usage(&msg, &model);
                    let text = msg
                        .get("result")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if msg.get("is_error").and_then(Value::as_bool) == Some(true) {
                        return Err(Error::Upstream(format!("Claude: {}", one_line(text))));
                    }
                    return Ok(if text.trim().is_empty() {
                        streamed
                    } else {
                        text.to_string()
                    });
                }
                _ => {}
            }
        }
        let err = drain
            .join_next()
            .await
            .and_then(|r| r.ok())
            .unwrap_or_default();
        let why = err
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("it exited without a reply");
        Err(Error::Upstream(format!(
            "the Claude CLI stopped: {}",
            one_line(why)
        )))
    };
    match tokio::time::timeout(timeout, turn).await {
        Ok(r) => r,
        Err(_) => Err(Error::Upstream(format!(
            "Claude didn’t answer within {} s",
            timeout.as_secs()
        ))),
    }
}

/// The longest stdout line read whole (a reply line carries the draft).
const MAX_LINE: u64 = 4 << 20;

/// SIGKILLs the CLI's process group on drop.
struct KillGroup(Option<u32>);

impl Drop for KillGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            if let Ok(pgid) = i32::try_from(pid) {
                if pgid > 1 {
                    // SAFETY: plain syscall; a group that is already gone is ESRCH.
                    unsafe { libc::killpg(pgid, libc::SIGKILL) };
                }
            }
        }
    }
}

fn one_line(s: &str) -> String {
    const MAX: usize = 240;
    let mut out = String::with_capacity(MAX.min(s.len()));
    let mut chars = 0usize;
    for word in s.split_whitespace() {
        if chars > 0 {
            if chars == MAX {
                break;
            }
            out.push(' ');
            chars += 1;
        }
        for ch in word.chars() {
            if chars == MAX {
                return out;
            }
            out.push(ch);
            chars += 1;
        }
    }
    out
}

/// An NDJSON body for a streamed draft: `{"delta": …}` per piece of text,
/// then the single line `run` returns (`{"done": …}` / `{"error": …}`).
/// Dropping the stream (the client went away, Stop) drops `run`, which
/// kills the CLI.
pub fn ndjson_lines<F, Fut>(run: F) -> impl futures_util::Stream<Item = String> + Send
where
    F: FnOnce(Box<dyn FnMut(&str) + Send>) -> Fut,
    Fut: std::future::Future<Output = Value> + Send + 'static,
{
    use futures_util::StreamExt;
    #[derive(serde::Serialize)]
    struct DeltaLine<'a> {
        delta: &'a str,
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let deltas = tx.clone();
    let turn = run(Box::new(move |t: &str| {
        if let Ok(mut s) = serde_json::to_string(&DeltaLine { delta: t }) {
            s.push('\n');
            let _ = deltas.send(s);
        }
    }));
    let last = async move {
        let line = turn.await;
        if let Ok(mut s) = serde_json::to_string(&line) {
            s.push('\n');
            let _ = tx.send(s);
        }
        None
    };
    let rx = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|l| (Some(l), rx))
    });
    futures_util::stream::select(rx, futures_util::stream::once(last))
        .filter_map(std::future::ready)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(dir: &std::path::Path, body: &str) -> String {
        let path = dir.join("claude");
        std::fs::write(&path, format!("#!/bin/sh\nread -r _prompt\n{body}\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn one_terminal_usage_total_for_a_headless_draft() {
        let dir = tempfile::tempdir().unwrap();
        let p = fake(
            dir.path(),
            r#"printf '%s\n' '{"type":"assistant","message":{"model":"claude-haiku","usage":{"input_tokens":6,"output_tokens":2}}}'
printf '%s\n' '{"type":"result","result":"draft","duration_ms":231,"total_cost_usd":0.123,"usage":{"input_tokens":6,"output_tokens":2,"cache_creation_input_tokens":7,"cache_read_input_tokens":8},"modelUsage":{"claude-haiku":{"inputTokens":6,"outputTokens":2}}}'
printf '%s\n' '{"type":"result","usage":{"input_tokens":100}}'"#,
        );
        let mut usage = None;
        let draft = metered_turn(&p, &[], &[], "secret", DRAFT_TIMEOUT, |_| {}, &mut usage)
            .await
            .unwrap();
        assert_eq!(draft, "draft");
        assert_eq!(
            usage,
            Some(DraftUsage {
                model: "claude-haiku".into(),
                input: 6,
                output: 2,
                cache_read: 8,
                cache_write: 7,
                cost_usd: Some(0.123),
                duration_ms: 231
            })
        );
        let fallback = result_usage(
            &json!({"modelUsage":{"claude-v2":{"inputTokens":9,"costUSD":0.0}}}),
            "",
        )
        .unwrap();
        assert_eq!((fallback.input, fallback.cost_usd), (9, Some(0.0)));
        let mut mixed = json!({"modelUsage":{
            "claude-a":{"inputTokens":3,"costUSD":1},
            "claude-b":{"inputTokens":7,"costUSD":2}
        }});
        let totals = result_usage(&mixed, "claude-a").unwrap();
        assert_eq!(totals.model, "mixed");
        assert_eq!((totals.input, totals.cost_usd), (10, Some(3.0)));
        mixed["modelUsage"]["claude-b"]["costUSD"] = json!(-1);
        assert_eq!(result_usage(&mixed, "").unwrap().cost_usd, None);
        mixed["total_cost_usd"] = json!(0);
        assert_eq!(result_usage(&mixed, "").unwrap().cost_usd, Some(0.0));
        assert_eq!(result_usage(&json!({"result":"no counters"}), ""), None);
    }

    #[tokio::test]
    async fn streams_the_reply_and_returns_the_result() {
        let dir = tempfile::tempdir().unwrap();
        let p = fake(
            dir.path(),
            r#"printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"fix: a"}}}'
printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"\n\n- b"}}}'
printf '%s\n' '{"type":"result","is_error":false,"result":"fix: a\n\n- b"}'"#,
        );
        let mut got = Vec::new();
        let reply = text_turn(&p, &[], &[], "draft", DRAFT_TIMEOUT, |t| {
            got.push(t.to_string())
        })
        .await
        .unwrap();
        assert_eq!(reply, "fix: a\n\n- b");
        assert_eq!(got, ["fix: a", "\n\n- b"]);
    }

    #[tokio::test]
    async fn an_error_result_or_a_dead_cli_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let p = fake(
            dir.path(),
            r#"echo '{"type":"result","is_error":true,"result":"Not logged in · Please run /login"}'"#,
        );
        let e = text_turn(&p, &[], &[], "x", DRAFT_TIMEOUT, |_| {})
            .await
            .unwrap_err();
        assert!(e.to_string().contains("Not logged in"), "{e}");
        let p = fake(
            dir.path(),
            "echo 'error: unknown option --tools=' >&2; exit 1",
        );
        let e = text_turn(&p, &[], &[], "x", DRAFT_TIMEOUT, |_| {})
            .await
            .unwrap_err();
        assert!(e.to_string().contains("unknown option --tools="), "{e}");
    }

    /// R1-076: dropping the turn (Stop, the client went away) kills the CLI.
    #[tokio::test]
    #[allow(clippy::disallowed_methods)] // a blocking `ps` probe in a test
    async fn dropping_the_turn_kills_the_cli() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let p = fake(
            dir.path(),
            &format!("echo $$ > '{}'; exec sleep 30", pid_file.display()),
        );
        let turn = text_turn(&p, &[], &[], "x", DRAFT_TIMEOUT, |_| {});
        let wait_pid = async {
            loop {
                if let Some(pid) = std::fs::read_to_string(&pid_file)
                    .ok()
                    .filter(|s| s.ends_with('\n'))
                {
                    break pid.trim().to_string();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let pid = tokio::select! {
            _ = turn => panic!("the turn ended on its own"),
            pid = wait_pid => pid,
        };
        let alive = || {
            let out = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid])
                .output()
                .unwrap();
            let stat = String::from_utf8_lossy(&out.stdout).trim().to_string();
            !stat.is_empty() && !stat.starts_with('Z')
        };
        for _ in 0..200 {
            if !alive() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the CLI (pid {pid}) outlived its dropped turn");
    }

    /// R1-038: a login-shell wrapper that doesn't exec (a shell function, an
    /// EXIT trap) leaves the CLI a grandchild; dropping the turn kills it too.
    #[tokio::test]
    #[allow(clippy::disallowed_methods)] // a blocking `ps` probe in a test
    async fn dropping_the_turn_kills_the_clis_children() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let p = fake(
            dir.path(),
            &format!(
                "trap 'true' EXIT; sleep 30 & echo $! > '{}'; wait",
                pid_file.display()
            ),
        );
        let turn = text_turn(&p, &[], &[], "x", DRAFT_TIMEOUT, |_| {});
        let wait_pid = async {
            loop {
                if let Some(pid) = std::fs::read_to_string(&pid_file)
                    .ok()
                    .filter(|s| s.ends_with('\n'))
                {
                    break pid.trim().to_string();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let pid = tokio::select! {
            _ = turn => panic!("the turn ended on its own"),
            pid = wait_pid => pid,
        };
        for _ in 0..200 {
            let out = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid])
                .output()
                .unwrap();
            let stat = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if stat.is_empty() || stat.starts_with('Z') {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid])
            .status();
        panic!("the CLI's child (pid {pid}) outlived its dropped turn");
    }

    /// R2-009: the stderr drain keeps only the tail, which still ends with the
    /// CLI's last line.
    #[tokio::test]
    async fn a_dead_clis_error_is_the_tail_of_a_huge_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let p = fake(
            dir.path(),
            "head -c 300000 /dev/zero | tr '\\0' x >&2; echo >&2; echo 'error: last words' >&2; exit 1",
        );
        let e = text_turn(&p, &[], &[], "x", Duration::from_secs(5), |_| {})
            .await
            .unwrap_err();
        assert!(e.to_string().ends_with("error: last words"), "{e}");
    }

    /// R1-038: a CLI that writes more than a pipe holds (64 KiB) to stderr
    /// before its reply no longer deadlocks the turn, and a non-UTF-8 byte on
    /// stdout no longer drops the reply.
    #[tokio::test]
    async fn a_loud_stderr_or_a_non_utf8_line_still_returns_the_reply() {
        let dir = tempfile::tempdir().unwrap();
        let p = fake(
            dir.path(),
            r#"head -c 200000 /dev/zero | tr '\0' x >&2
printf '\377\n'
printf '%s\n' '{"type":"result","is_error":false,"result":"fix: a"}'"#,
        );
        let reply = text_turn(&p, &[], &[], "x", Duration::from_secs(5), |_| {})
            .await
            .unwrap();
        assert_eq!(reply, "fix: a");
    }

    /// R1-025: `~` in the provider's env is expanded as a session spawn does.
    #[tokio::test]
    async fn the_draft_expands_home_in_the_provider_env() {
        let dir = tempfile::tempdir().unwrap();
        let p = fake(
            dir.path(),
            r#"printf '{"type":"result","is_error":false,"result":"%s"}\n' "$CLAUDE_CONFIG_DIR""#,
        );
        let providers = otto_sessions::ProviderRegistry::new(Some(&json!({
            "claude": { "cmd": p, "env": { "CLAUDE_CONFIG_DIR": "~/.claude-work" } }
        })));
        let reply = claude_draft(&providers, "", "x", |_| {}).await.unwrap();
        let home = otto_transcript::roots::home_dir();
        assert_eq!(reply, home.join(".claude-work").to_string_lossy());
    }

    #[tokio::test]
    async fn a_silent_cli_times_out_with_a_clear_error() {
        let dir = tempfile::tempdir().unwrap();
        let p = fake(dir.path(), "sleep 30");
        let started = std::time::Instant::now();
        let e = text_turn(&p, &[], &[], "x", Duration::from_millis(300), |_| {})
            .await
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(e.to_string().contains("didn’t answer within"), "{e}");
    }

    #[tokio::test]
    async fn ndjson_keeps_deltas_before_the_last_line() {
        use futures_util::StreamExt;
        let lines: Vec<String> = ndjson_lines(|mut on_text| async move {
            on_text("a");
            tokio::task::yield_now().await;
            on_text("b");
            json!({"done": {"message": "ab"}})
        })
        .collect()
        .await;
        assert_eq!(
            lines,
            [
                "{\"delta\":\"a\"}\n",
                "{\"delta\":\"b\"}\n",
                "{\"done\":{\"message\":\"ab\"}}\n"
            ]
        );
    }
}
