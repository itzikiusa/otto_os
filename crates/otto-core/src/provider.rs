//! Default-agent resolution shared across the daemon.
//!
//! The "which agent CLI should we spawn?" decision follows one precedence chain
//! everywhere a provider isn't explicitly chosen by the user:
//!
//! ```text
//! explicit pick  ->  per-workspace default  ->  global default  ->  "claude"
//! ```
//!
//! Channel replies, the ⌘K orchestrator, and the PR-review default config all
//! resolve through [`resolve_provider`] so the behaviour stays consistent.

use serde_json::Value;

/// The ultimate fallback agent when nothing is configured anywhere.
pub const FALLBACK_PROVIDER: &str = "claude";

/// The field of a workspace's `settings` JSON object holding its per-workspace
/// default provider. (The global setting key has the same spelling:
/// `otto_state::settings::DEFAULT_PROVIDER_KEY`.)
pub const WORKSPACE_DEFAULT_PROVIDER_FIELD: &str = "default_provider";

/// Resolve a provider name from an ordered list of candidate strings: the first
/// non-blank candidate wins; if every candidate is blank, returns
/// [`FALLBACK_PROVIDER`]. Whitespace-only candidates count as blank.
///
/// Pass candidates highest-precedence first, e.g.
/// `resolve_provider(&[explicit_pick, workspace_default, global_default])`.
pub fn resolve_provider(candidates: &[&str]) -> String {
    candidates
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or(FALLBACK_PROVIDER)
        .to_string()
}

/// Read the `default_provider` field out of a workspace's `settings` JSON
/// object. Returns `""` when absent or not a string (i.e. "no workspace
/// default"), which [`resolve_provider`] treats as unset.
pub fn workspace_default(settings: &Value) -> &str {
    settings
        .get(WORKSPACE_DEFAULT_PROVIDER_FIELD)
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// Interpret a global setting value (the `default_provider` settings key is
/// stored as a bare JSON string) as a provider name. Returns `""` when the
/// value is absent or not a string.
pub fn global_default(setting: Option<&Value>) -> &str {
    setting.and_then(Value::as_str).unwrap_or("")
}

/// Families with a model catalog (`provider_models`) and a `--model` flag.
pub const MODEL_FAMILIES: [&str; 8] = [
    "claude", "codex", "agy", "gemini", "grok", "opencode", "pi", "muse",
];

fn matches_family_token(candidate: &str, fam: &str) -> bool {
    let lower = candidate.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower == fam
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|tok| tok == fam)
    {
        return true;
    }
    // Short 2-char names like `"pi"` must match on token/word boundaries only
    // (`pi`, `pi-fast`, `my-pi`, `/usr/bin/pi`), never substrings/prefixes like
    // `"api-agent"`, `"pipeline"`, or `"pilot"`.
    if fam.len() <= 2 {
        return false;
    }
    // Custom Claude logins also use unseparated aliases like claudeoffice.
    // Match the config-dir resolver so the launcher supplies a session ID
    // even when that alias is the executable as well as the provider slug.
    if fam == "claude" && lower.starts_with("claude") {
        return true;
    }
    // Other longer names: the family glued to `work` (`agywork`) or
    // followed by a non-letter (`claude2`) — never a bare prefix: `museum-cli`
    // is not Muse, `codexify` is not Codex.
    lower.starts_with(fam)
        && (lower.ends_with("work")
            || lower
                .as_bytes()
                .get(fam.len())
                .is_some_and(|b| !b.is_ascii_alphabetic()))
}

/// The catalog family a custom provider belongs to: its explicit
/// `model_family` when that names a known family, else the first known family
/// that its command's basename or its own name matches (`claude-work`,
/// `claudework`, `/opt/bin/claude`, `claude-advisor` → `claude`).
pub fn infer_model_family(explicit: Option<&str>, cmd: &str, name: &str) -> Option<String> {
    let known = |s: &str| {
        MODEL_FAMILIES
            .iter()
            .find(|f| s.eq_ignore_ascii_case(f))
            .map(|f| (*f).to_string())
    };
    if let Some(f) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return known(f);
    }
    // The registry and the usage scanner already isolated the executable.
    // Splitting again loses the basename of paths such as /My Tools/claude.
    let base = cmd.rsplit('/').next().unwrap_or("");
    [base, name].into_iter().find_map(|s| {
        MODEL_FAMILIES
            .iter()
            .find(|f| matches_family_token(s, f))
            .map(|f| (*f).to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn explicit_pick_wins_then_workspace_then_global_then_claude() {
        assert_eq!(resolve_provider(&["codex", "agy", "shell"]), "codex");
        assert_eq!(resolve_provider(&["", "agy", "shell"]), "agy");
        assert_eq!(resolve_provider(&["", "", "shell"]), "shell");
        assert_eq!(resolve_provider(&["", "", ""]), "claude");
        assert_eq!(resolve_provider(&[]), "claude");
    }

    #[test]
    fn blank_and_whitespace_candidates_are_skipped() {
        assert_eq!(resolve_provider(&["   ", "codex"]), "codex");
        assert_eq!(resolve_provider(&["  codex  "]), "codex");
        assert_eq!(resolve_provider(&["   ", "  "]), "claude");
    }

    #[test]
    fn workspace_default_reads_string_field_only() {
        assert_eq!(
            workspace_default(&json!({"default_provider": "codex"})),
            "codex"
        );
        assert_eq!(workspace_default(&json!({"default_provider": 42})), "");
        assert_eq!(workspace_default(&json!({"notes": "hi"})), "");
        assert_eq!(workspace_default(&json!({})), "");
    }

    #[test]
    fn global_default_reads_bare_string_value() {
        assert_eq!(global_default(Some(&json!("agy"))), "agy");
        assert_eq!(global_default(Some(&json!(true))), "");
        assert_eq!(global_default(None), "");
    }
}
