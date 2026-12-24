//! Provider CLI flag expansion helpers split out of `manager.rs` (LOC ratchet).
//!
//! Pure over `(provider, meta, external_sandbox)` — expands `meta.extra_dirs`,
//! `meta.model`, `meta.effort`, `meta.interaction_mode`, `meta.lean_turn`, and
//! `meta.read_only` into provider-specific CLI argv flags.

/// Normalize a provider slug (including custom aliases like `"claudework"` or
/// `"codex-fast"`) to its CLI family when inferred, falling back to `provider`.
pub(super) fn effective_cli_family(provider: &str) -> String {
    crate::providers::infer_model_family(None, "", provider).unwrap_or_else(|| provider.to_string())
}

/// Removes provider flags a **read-only** session must not carry, from argv the
/// provider registry built. Codex's `--search` (the model-side live web-search
/// tool) is dropped: a read-only run has no business browsing, and on an
/// untrusted checkout it is an exfiltration channel a prompt injection can
/// steer.
pub(super) fn read_only_strip(provider: &str, meta: &serde_json::Value, args: &mut Vec<String>) {
    let fam = effective_cli_family(provider);
    if fam == "codex" && meta.get("read_only").and_then(|v| v.as_bool()) == Some(true) {
        args.retain(|a| a != "--search");
    }
}

/// Build `["--add-dir", path, ...]` args for providers that support `--add-dir`
/// (claude, codex, agy — NOT shell). Returns an empty vec for unknown/shell
/// providers or when `meta` has no `extra_dirs` array.
pub(super) fn add_dir_args(provider: &str, meta: &serde_json::Value) -> Vec<String> {
    if provider == "shell" {
        return vec![];
    }
    let Some(arr) = meta.get("extra_dirs").and_then(|v| v.as_array()) else {
        return vec![];
    };
    let mut out = Vec::with_capacity(arr.len() * 2);
    for item in arr {
        if let Some(dir) = item.as_str() {
            if !dir.is_empty() {
                out.push("--add-dir".to_string());
                out.push(dir.to_string());
            }
        }
    }
    out
}

/// Expand a provider's model-flag TEMPLATE (its `ProviderSpec.model_args`,
/// e.g. `["--model","{model}"]` for claude/codex/agy, `["-m","{model}"]` for a
/// custom provider) against `meta.model`.
pub(super) fn model_args(template: Option<&[String]>, meta: &serde_json::Value) -> Vec<String> {
    let Some(template) = template else {
        return vec![];
    };
    let Some(model) = meta.get("model").and_then(|v| v.as_str()) else {
        return vec![];
    };
    let model = model.trim();
    if model.is_empty() {
        return vec![];
    }
    template
        .iter()
        .map(|a| a.replace("{model}", model))
        .collect()
}

/// Expand `meta.effort` into the CLI's reasoning flags. Pi and Codex support
/// minimal reasoning and Pi accepts `off` for the shared `none` choice.
/// Unknown or blank values are ignored.
pub(super) fn effort_args(provider: &str, meta: &serde_json::Value) -> Vec<String> {
    let Some(raw) = meta.get("effort").and_then(|v| v.as_str()) else {
        return vec![];
    };
    let effort = raw.trim().to_ascii_lowercase();
    let fam = effective_cli_family(provider);
    if !matches!(
        effort.as_str(),
        "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
    ) && !matches!(
        (fam.as_str(), effort.as_str()),
        ("codex", "minimal" | "persistent") | ("pi", "minimal" | "none" | "off")
    ) {
        return vec![];
    }
    match fam.as_str() {
        "claude" | "agy" => {
            let mapped = if effort == "ultra" {
                "max"
            } else {
                effort.as_str()
            };
            vec!["--effort".to_string(), mapped.to_string()]
        }
        "codex" => vec![
            "-c".to_string(),
            format!("model_reasoning_effort=\"{effort}\""),
        ],
        // pi 1.5: `--thinking off|minimal|low|medium|high|xhigh|max`.
        "pi" => {
            let mapped = match effort.as_str() {
                "ultra" => "max",
                "none" => "off",
                level => level,
            };
            vec!["--thinking".to_string(), mapped.to_string()]
        }
        _ => vec![],
    }
}

/// Apply `meta.interaction_mode` (`plan | accept-edits | auto | full`) to the
/// provider CLI's launch argv. Never touches read-only sessions
/// (`meta.read_only = true`), and avoids enabling Codex's inner Seatbelt when
/// Otto's own outer `process_sandbox` (`external_sandbox`) wraps the process.
pub(super) fn interaction_mode_apply(
    provider: &str,
    meta: &serde_json::Value,
    external_sandbox: bool,
    args: &mut Vec<String>,
) {
    if meta.get("read_only").and_then(|v| v.as_bool()) == Some(true) {
        return;
    }
    let Some(mode) = meta
        .get("interaction_mode")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let strip_opt = |args: &mut Vec<String>, flag: &str| {
        let eq = format!("{flag}=");
        let mut out = Vec::with_capacity(args.len());
        let mut i = 0;
        while i < args.len() {
            if args[i] == flag {
                i += 2;
                continue;
            }
            if args[i].starts_with(&eq) {
                i += 1;
                continue;
            }
            out.push(args[i].clone());
            i += 1;
        }
        *args = out;
    };
    let fam = effective_cli_family(provider);
    match (fam.as_str(), mode) {
        ("claude", "plan") => {
            args.retain(|a| a != "--dangerously-skip-permissions");
            strip_opt(args, "--permission-mode");
            args.extend(["--permission-mode".to_string(), "plan".to_string()]);
        }
        ("claude", "accept-edits" | "standard") => {
            args.retain(|a| a != "--dangerously-skip-permissions");
            strip_opt(args, "--permission-mode");
            args.extend(["--permission-mode".to_string(), "acceptEdits".to_string()]);
        }
        ("claude", "auto") => {
            args.retain(|a| a != "--dangerously-skip-permissions");
            strip_opt(args, "--permission-mode");
            args.extend(["--permission-mode".to_string(), "auto".to_string()]);
        }
        ("agy", "plan") => {
            args.retain(|a| a != "--dangerously-skip-permissions");
            strip_opt(args, "--mode");
            args.extend(["--mode".to_string(), "plan".to_string()]);
        }
        ("agy", "accept-edits" | "standard") => {
            args.retain(|a| a != "--dangerously-skip-permissions");
            strip_opt(args, "--mode");
            args.extend(["--mode".to_string(), "accept-edits".to_string()]);
        }
        ("agy", "auto") => {
            args.retain(|a| a != "--dangerously-skip-permissions");
            strip_opt(args, "--mode");
            args.extend(["--mode".to_string(), "auto".to_string()]);
        }
        ("codex", "plan") => {
            if external_sandbox {
                args.extend(["-c".to_string(), "approval_policy=\"never\"".to_string()]);
            } else {
                args.retain(|a| a != "--dangerously-bypass-approvals-and-sandbox");
                args.extend([
                    "--sandbox".to_string(),
                    "read-only".to_string(),
                    "--ask-for-approval".to_string(),
                    "never".to_string(),
                ]);
            }
        }
        ("codex", "accept-edits" | "standard") if !external_sandbox => {
            args.retain(|a| a != "--dangerously-bypass-approvals-and-sandbox");
            args.extend([
                "--sandbox".to_string(),
                "workspace-write".to_string(),
                "--ask-for-approval".to_string(),
                "on-request".to_string(),
            ]);
        }
        ("codex", "auto") if !external_sandbox => {
            args.retain(|a| a != "--dangerously-bypass-approvals-and-sandbox");
            args.push("--approve-for-me".to_string());
        }
        _ => {}
    }
}

/// Muse's own shell sandbox cannot nest inside Otto's Seatbelt (macOS refuses
/// the nested `sandbox_apply`), so a confined Muse turns it off, as its thread
/// launch does.
pub(super) fn nested_sandbox_args(provider: &str, external_sandbox: bool) -> Vec<String> {
    if external_sandbox && effective_cli_family(provider) == "muse" {
        vec!["--disable-sandbox".to_string()]
    } else {
        vec![]
    }
}

/// Extra argv for a **lean turn** (`meta.lean_turn = true`, Claude-only).
pub(super) fn lean_turn_args(provider: &str, meta: &serde_json::Value) -> Vec<String> {
    let fam = effective_cli_family(provider);
    if fam != "claude" || meta.get("lean_turn").and_then(|v| v.as_bool()) != Some(true) {
        return vec![];
    }
    vec![
        "--strict-mcp-config".to_string(),
        "--disallowed-tools".to_string(),
        "Bash Edit Write NotebookEdit WebFetch WebSearch Task".to_string(),
    ]
}

/// An untrusted read-only session that still gets the `otto` tool server
/// ([`otto_core::agent_runtime::OTTO_READS_META_KEY`]). What it reads may be
/// production data, so it must be Claude: another CLI keeps a shell with the
/// network open.
pub(super) fn otto_reads(family: &str, meta: &serde_json::Value) -> bool {
    let flag = |key: &str| meta.get(key).and_then(|v| v.as_bool());
    family == "claude"
        && flag("read_only") == Some(true)
        && flag("project_settings") == Some(false)
        && flag(otto_core::agent_runtime::OTTO_READS_META_KEY) == Some(true)
}

/// Extra argv for a **read-only** session (`meta.read_only = true`).
pub(super) fn read_only_args(provider: &str, meta: &serde_json::Value) -> Vec<String> {
    if meta.get("read_only").and_then(|v| v.as_bool()) != Some(true) {
        return vec![];
    }
    let untrusted = meta.get("project_settings").and_then(|v| v.as_bool()) == Some(false);
    let fam = effective_cli_family(provider);
    match fam.as_str() {
        "claude" => {
            let subagents = meta.get("allow_subagents").and_then(|v| v.as_bool()) == Some(true);
            let mut denied = vec!["Bash", "NotebookEdit"];
            if !subagents {
                denied.push("Task");
            }
            if untrusted {
                denied.extend(["WebFetch", "WebSearch"]);
            }
            let mut args = vec!["--disallowed-tools".to_string(), denied.join(" ")];
            if untrusted {
                args.push("--setting-sources".to_string());
                args.push("user".to_string());
                args.push("--strict-mcp-config".to_string());
            }
            args
        }
        "codex" => {
            let mut args = Vec::new();
            if untrusted {
                // No project docs, and none of the user's own MCP servers either.
                args.extend(["-c", "project_doc_max_bytes=0", "-c", "mcp_servers={}"]);
            }
            let collects = otto_core::agent_runtime::FACT_COLLECTOR_META_KEY;
            if meta.get(collects).and_then(|v| v.as_bool()) == Some(true) {
                // Without `--search` Codex still searches its cached web index.
                args.extend(["-c", r#"web_search="disabled""#]);
            }
            args.into_iter().map(String::from).collect()
        }
        _ => vec![],
    }
}

/// Whether a TERMINAL session of CLI `family` can carry `meta.effort`: its
/// CLI has an effort flag ([`effort_args`] emits one). Muse, opencode
/// and grok have none, so a respawn would silently ignore the choice.
pub(super) fn terminal_takes_effort(family: &str) -> bool {
    !effort_args(family, &serde_json::json!({"effort": "high"})).is_empty()
}

impl super::SessionManager {
    /// `/meta.provider_terminal_effort`: per enabled provider, whether its
    /// terminal session takes an effort (pickers hide the control when not).
    pub fn provider_terminal_effort(&self) -> std::collections::HashMap<String, bool> {
        self.providers()
            .names()
            .into_iter()
            .map(|p| {
                let takes = terminal_takes_effort(&self.cli_family(&p));
                (p, takes)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// I-01: only families whose CLI has an effort flag offer effort on a
    /// terminal session.
    #[test]
    fn terminal_effort_follows_the_cli_flag() {
        for fam in ["claude", "codex", "agy", "pi"] {
            assert!(terminal_takes_effort(fam), "{fam}");
        }
        for fam in ["muse", "opencode", "grok", "shell"] {
            assert!(!terminal_takes_effort(fam), "{fam}");
        }
    }

    #[test]
    fn terminal_preserves_the_lowest_supported_thread_efforts() {
        for (level, wire) in [("none", "off"), ("off", "off"), ("minimal", "minimal")] {
            let meta = json!({"effort":level});
            assert_eq!(effort_args("pi", &meta), ["--thinking", wire]);
            assert!(effort_args("claude", &meta).is_empty());
            assert!(effort_args("agy", &meta).is_empty());
        }
        assert_eq!(
            effort_args("codex", &json!({"effort":"minimal"})),
            ["-c", "model_reasoning_effort=\"minimal\""]
        );
        assert!(effort_args("codex", &json!({"effort":"none"})).is_empty());
    }

    #[test]
    fn claudework_expands_effort_interaction_lean_and_read_only_flags() {
        let meta = json!({
            "effort": "high",
            "interaction_mode": "plan",
            "lean_turn": true,
        });
        assert_eq!(effort_args("claudework", &meta), vec!["--effort", "high"]);

        let mut args = vec!["--dangerously-skip-permissions".to_string()];
        interaction_mode_apply("claudework", &meta, false, &mut args);
        assert!(!args.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(args.windows(2).any(|w| w == ["--permission-mode", "plan"]));

        let lean = lean_turn_args("claudework", &meta);
        assert!(lean.contains(&"--strict-mcp-config".to_string()));
        assert!(lean.contains(&"--disallowed-tools".to_string()));

        let ro_meta = json!({
            "read_only": true,
            "project_settings": false,
        });
        let ro = read_only_args("claudework", &ro_meta);
        assert!(ro.contains(&"--disallowed-tools".to_string()));
        assert!(ro.contains(&"--strict-mcp-config".to_string()));
    }

    #[test]
    fn confined_muse_turns_its_own_sandbox_off() {
        assert_eq!(nested_sandbox_args("muse", true), ["--disable-sandbox"]);
        assert!(nested_sandbox_args("muse", false).is_empty());
        assert!(nested_sandbox_args("claude", true).is_empty());
    }

    #[test]
    fn codex_custom_alias_strips_search_when_read_only() {
        let mut args = vec!["--search".to_string(), "--full-auto".to_string()];
        read_only_strip("codex-work", &json!({"read_only": true}), &mut args);
        assert_eq!(args, vec!["--full-auto".to_string()]);
    }
}
