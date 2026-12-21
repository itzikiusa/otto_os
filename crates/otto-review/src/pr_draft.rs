//! PR draft provider selection, revision checks, prompt scope, and headless Codex execution.
//! The HTTP host authorizes each request and accounts for metered usage.

use otto_core::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftProvider {
    Claude,
    Codex,
}

impl DraftProvider {
    pub fn parse(raw: Option<&str>) -> Result<Self> {
        match raw.map(str::trim).filter(|s| !s.is_empty()) {
            None => Ok(Self::Claude),
            Some(s) if s.eq_ignore_ascii_case("default") || s.eq_ignore_ascii_case("claude") => {
                Ok(Self::Claude)
            }
            Some(s) if s.eq_ignore_ascii_case("codex") => Ok(Self::Codex),
            Some(other) => Err(Error::Invalid(format!(
                "unsupported PR draft provider '{other}' (expected 'claude' or 'codex')"
            ))),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
}

/// Prefix-aware head SHA check (7-char minimum floor) so a branch moving
/// between preview and draft invocation is refused with 409 Conflict (OT-14.27).
pub fn verify_draft_head_pin(actual: Option<&str>, expected: &str) -> Result<()> {
    let want = expected.trim().to_ascii_lowercase();
    let have = actual.unwrap_or("").trim().to_ascii_lowercase();
    let ok =
        want.len() >= 7 && have.len() >= 7 && (have.starts_with(&want) || want.starts_with(&have));
    if ok {
        return Ok(());
    }
    let short = |s: &str| s.chars().take(12).collect::<String>();
    Err(Error::Conflict(format!(
        "PR head changed — re-check before drafting: live head is {} (expected {})",
        if have.is_empty() {
            "unknown".to_string()
        } else {
            short(&have)
        },
        short(&want),
    )))
}

/// Append explicit included-path & complete known-omission constraints to the
/// draft prompt so the chosen provider describes ONLY the budgeted included
/// diff and never fabricates details about omitted files (OT-14.27).
pub fn apply_draft_scope_directive(
    prompt: &str,
    included_paths: Option<&[String]>,
    omitted_paths: Option<&[String]>,
) -> String {
    let included: Vec<&str> = included_paths
        .unwrap_or(&[])
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let omitted: Vec<&str> = omitted_paths
        .unwrap_or(&[])
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if included.is_empty() && omitted.is_empty() {
        return prompt.to_string();
    }
    let mut out = String::with_capacity(prompt.len() + 256);
    out.push_str(prompt);
    out.push_str("\n\n## Budgeted Diff Scope\n");
    if !included.is_empty() {
        out.push_str("Focus the narrative on these included paths:\n");
        for p in &included {
            out.push_str("- ");
            out.push_str(p);
            out.push('\n');
        }
    }
    if !omitted.is_empty() {
        out.push_str(
            "Do NOT claim to have inspected the following omitted paths; list them explicitly as omitted:\n",
        );
        for p in &omitted {
            out.push_str("- ");
            out.push_str(p);
            out.push('\n');
        }
    }
    out
}

/// Build the argv for headless Codex drafting (`codex exec -`, reading prompt
/// from stdin with no interactive TUI).
fn build_codex_draft_args(extra_args: &[String]) -> Vec<String> {
    let mut args = Vec::with_capacity(extra_args.len() + 2);
    args.extend(extra_args.iter().cloned());
    args.push("exec".to_string());
    args.push("-".to_string());
    args
}

pub async fn run_codex_draft(
    providers: &otto_sessions::ProviderRegistry,
    prompt: &str,
) -> Result<String> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let spec = providers.get(DraftProvider::Codex.as_str());
    let program = spec
        .as_ref()
        .map_or("codex", |s| s.cmd.as_str())
        .to_string();
    let args = build_codex_draft_args(spec.as_ref().map_or(&[], |s| s.args.as_slice()));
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

    let mut cmd = tokio::process::Command::new(&program);
    cmd.args(&args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd
        .spawn()
        .map_err(|e| Error::Upstream(format!("couldn't start the Codex CLI ({program}): {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(prompt.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }
    let output = tokio::time::timeout(
        otto_agent_run::headless::DRAFT_TIMEOUT,
        child.wait_with_output(),
    )
    .await
    .map_err(|_| Error::Upstream("Codex draft timed out".into()))?
    .map_err(|e| Error::Upstream(format!("Codex draft failed: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        return Err(Error::Upstream(if msg.is_empty() {
            format!("Codex CLI exited with status {}", output.status)
        } else {
            format!("Codex CLI failed: {msg}")
        }));
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        return Err(Error::Upstream("Codex CLI returned an empty draft".into()));
    }
    Ok(text)
}

#[cfg(test)]
mod ot14_27_tests {
    use super::*;

    #[test]
    fn provider_selection_supports_claude_codex_and_rejects_unknown() {
        assert_eq!(DraftProvider::parse(None).unwrap(), DraftProvider::Claude);
        assert_eq!(
            DraftProvider::parse(Some("default")).unwrap(),
            DraftProvider::Claude
        );
        assert_eq!(
            DraftProvider::parse(Some("Claude")).unwrap(),
            DraftProvider::Claude
        );
        assert_eq!(
            DraftProvider::parse(Some("codex")).unwrap(),
            DraftProvider::Codex
        );
        assert_eq!(DraftProvider::Codex.as_str(), "codex");
        assert!(DraftProvider::parse(Some("unknown-model")).is_err());
    }

    #[test]
    fn head_pin_accepts_prefix_match_and_refuses_drift() {
        verify_draft_head_pin(Some("abcdef1234567890"), "abcdef1").unwrap();
        let err = verify_draft_head_pin(Some("9999999abcdef0"), "abcdef1").unwrap_err();
        assert!(
            err.to_string().contains("PR head changed"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn scope_directive_preserves_more_than_50_named_omissions() {
        let included = vec!["src/core.rs".to_string()];
        let omitted: Vec<String> = (1..=65).map(|i| format!("pkg/omitted_{i}.ts")).collect();
        let out = apply_draft_scope_directive("BASE", Some(&included), Some(&omitted));
        assert!(out.contains("- src/core.rs"));
        assert!(out.contains("- pkg/omitted_1.ts"));
        assert!(out.contains("- pkg/omitted_65.ts"));
    }

    #[test]
    fn codex_args_run_headless_stdin_mode() {
        let args = build_codex_draft_args(&["--profile".into(), "fast".into()]);
        assert_eq!(args, vec!["--profile", "fast", "exec", "-"]);
    }
}
