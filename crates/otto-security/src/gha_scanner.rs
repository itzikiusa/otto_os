//! Fast, deterministic, zero-external-dependency GitHub Actions CI/CD
//! supply-chain and injection scanner.
//!
//! Scans `.github/workflows/*.{yml,yaml}`, composite actions
//! (`.github/actions/**/action.{yml,yaml}`), and root `action.{yml,yaml}` files and catches:
//! 1. **Script injection (`otto-gha-script-injection`, CWE-78 / CWE-94)**:
//!    untrusted `${{ github.event.* }}` / `${{ github.head_ref }}` expressions
//!    interpolated directly inside `run:` blocks.
//! 2. **Pwn request (`otto-gha-pwn-request`, CWE-829 / CWE-94)**:
//!    `pull_request_target` combined with `actions/checkout` checking out an
//!    untrusted PR head ref (`github.event.pull_request.head.sha/ref`).
//! 3. **Excessive permissions (`otto-gha-excessive-permissions`, CWE-250 / CWE-732)**:
//!    `permissions: write-all` or write permissions (`contents: write`, etc.)
//!    combined with `pull_request_target`.
//! 4. **Unpinned actions (`otto-gha-unpinned-action`, CWE-829)**:
//!    external `uses: owner/repo@ref` not pinned to an immutable 40-char hex
//!    commit SHA (or `docker://` without `@sha256:` digest).
//! 5. **Environment/PATH injection (`otto-gha-env-injection`, CWE-94)**:
//!    writing untrusted event expressions or untrusted `env:` variables into
//!    `$GITHUB_ENV` or `$GITHUB_PATH`.
//! 6. **Hardcoded secrets in `env:` (`otto-gha-hardcoded-secret`, CWE-798)**:
//!    literal credentials assigned to sensitive `env:` keys instead of
//!    `${{ secrets.* }}`.
//!
//! **Security invariant:** raw secret values are NEVER persisted in finding
//! titles, descriptions, fixes, rules, or fingerprints.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ignore::WalkBuilder;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::governor::cancelled;
use crate::report::relative_path;
use crate::{
    Check, EngineRun, EngineVersion, Finding, ScanMetrics, ScanMode, ScanSettings, Severity,
};

pub const ENGINE_NAME: &str = "otto-gha";
pub const ENGINE_VERSION: &str = "1.0.0";

const MAX_WORKFLOW_BYTES: u64 = 1024 * 1024;
const MAX_ACTION_DEPTH: usize = 8;
const MAX_WORKFLOW_FILES_PER_ROOT: usize = 2_000;
const MAX_GHA_FINDINGS: usize = crate::report::MAX_FINDINGS;

/// Untrusted GitHub Actions expression prefixes/paths controlled by external
/// contributors (PR authors, issue/comment authors, fork branches, commit msgs).
const UNTRUSTED_EXPR_PATHS: &[&str] = &[
    "github.event.pull_request.title",
    "github.event.pull_request.body",
    "github.event.pull_request.head.ref",
    "github.event.pull_request.head.label",
    "github.event.pull_request.head.repo.default_branch",
    "github.event.pull_request.head.repo.full_name",
    "github.event.issue.title",
    "github.event.issue.body",
    "github.event.comment.body",
    "github.event.review.body",
    "github.event.review_comment.body",
    "github.event.discussion.title",
    "github.event.discussion.body",
    "github.event.head_commit.message",
    "github.event.head_commit.author.name",
    "github.event.head_commit.author.email",
    "github.event.commits",
    "github.event.pages",
    "github.head_ref",
    "github.event.workflow_run.head_branch",
    "github.event.workflow_run.head_commit.message",
    "github.event.workflow_run.head_commit.author",
];

const SENSITIVE_ENV_KEY_TOKENS: &[&str] = &[
    "SECRET",
    "TOKEN",
    "API_KEY",
    "APIKEY",
    "PASSWORD",
    "PASSWD",
    "PRIVATE_KEY",
    "ACCESS_KEY",
    "AUTH_KEY",
    "SIGNING_KEY",
    "CREDENTIAL",
    "DATABASE_URL",
    "DB_PASS",
    "STRIPE_KEY",
    "AWS_SECRET",
    "NPM_AUTH",
];

const PRIVILEGED_WRITE_SCOPES: &[&str] = &[
    "contents",
    "packages",
    "actions",
    "id-token",
    "security-events",
    "deployments",
    "pull-requests",
    "issues",
    "checks",
    "statuses",
];

#[derive(Debug, Clone)]
struct GhaHit {
    rule: &'static str,
    title: &'static str,
    description: &'static str,
    fix: &'static str,
    severity: Severity,
    line: u64,
    cwe_ids: &'static [&'static str],
}

fn leading_indent(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

/// Strip YAML inline comment outside single/double quotes.
fn strip_yaml_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut in_quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q == b'"' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else if matches!(b, b'"' | b'\'') {
            in_quote = Some(b);
        } else if b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            return s[..i].trim_end();
        }
        i += 1;
    }
    s.trim_end()
}

/// Unquote a YAML scalar value (`"..."` or `'...'`), preserving inner text.
fn unquote_yaml_scalar(raw: &str) -> &str {
    let trimmed = strip_yaml_comment(raw).trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        if (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
        {
            return &trimmed[1..trimmed.len() - 1];
        }
    }
    trimmed
}

/// Extract all `${{ ... }}` GitHub Actions expressions on `line`.
fn extract_gha_expressions(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_open) = line[cursor..].find("${{") {
        let start = cursor + rel_open + 3;
        if let Some(rel_close) = line[start..].find("}}") {
            out.push(line[start..start + rel_close].trim());
            cursor = start + rel_close + 2;
        } else {
            break;
        }
    }
    out
}

/// Returns true when a `${{ ... }}` expression references an attacker-controlled
/// GitHub event property (PR title/body/head.ref, issue title/body, comment body, etc.).
fn is_untrusted_gha_expr(expr: &str) -> bool {
    let compact: String = expr
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    for &path in UNTRUSTED_EXPR_PATHS {
        if let Some(idx) = compact.find(path) {
            let before_ok = idx == 0
                || !compact.as_bytes()[idx - 1].is_ascii_alphanumeric()
                    && compact.as_bytes()[idx - 1] != b'_';
            let after = idx + path.len();
            let after_ok = after == compact.len()
                || !compact.as_bytes()[after].is_ascii_alphanumeric()
                    && compact.as_bytes()[after] != b'_';
            if before_ok && after_ok {
                // For `github.event.commits`, require `.message` or `.author`.
                if path == "github.event.commits" {
                    if compact.contains("message") || compact.contains("author") {
                        return true;
                    }
                    continue;
                }
                if path == "github.event.pages" {
                    if compact.contains("page_name") {
                        return true;
                    }
                    continue;
                }
                return true;
            }
        }
    }
    false
}

/// Returns true when a `with.ref:` value checks out untrusted PR head code.
fn is_untrusted_checkout_ref(val: &str) -> bool {
    let lower = val.to_ascii_lowercase();
    if lower.contains("refs/pull/")
        && (lower.contains("pull_request") || lower.contains("github.event.issue.number"))
    {
        return true;
    }
    for expr in extract_gha_expressions(val) {
        let compact: String = expr
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if compact.contains("github.event.pull_request.head.sha")
            || compact.contains("github.event.pull_request.head.ref")
            || compact.contains("github.event.pull_request.merge_commit_sha")
            || compact.contains("github.head_ref")
        {
            return true;
        }
    }
    false
}

fn is_40_char_hex_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_64_char_hex_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Checks if a `uses:` target is an unpinned external action or Docker image.
fn is_unpinned_uses(raw_val: &str) -> bool {
    let val = unquote_yaml_scalar(raw_val).trim();
    if val.is_empty() || val.starts_with("./") || val.starts_with("../") {
        return false;
    }
    if let Some(rest) = val.strip_prefix("docker://") {
        return !rest
            .rsplit_once("@sha256:")
            .is_some_and(|(_, digest)| is_64_char_hex_sha(digest));
    }
    // External GitHub action `owner/repo@ref` or `owner/repo/subpath@ref`.
    let Some((action_path, ref_part)) = val.rsplit_once('@') else {
        return false;
    };
    if !action_path.contains('/') {
        return false;
    }
    !is_40_char_hex_sha(ref_part.trim())
}

/// Returns true when a shell line writes to `$GITHUB_ENV` or `$GITHUB_PATH`.
fn writes_to_github_env_or_path(line: &str) -> bool {
    let has_target = line.contains("GITHUB_ENV") || line.contains("GITHUB_PATH");
    if !has_target {
        return false;
    }
    line.contains(">>")
        || line.contains('>')
        || line.contains("tee ")
        || line.contains("Out-File")
        || line.contains("Add-Content")
}

/// Returns true when `line` references `$VAR` or `${VAR}` for any name in `vars`.
fn references_any_shell_var(line: &str, vars: &HashSet<String>) -> bool {
    if vars.is_empty() {
        return false;
    }
    let bytes = line.as_bytes();
    for var in vars {
        let dollar = format!("${var}");
        let braced = format!("${{{var}}}");
        let ps = format!("$env:{var}");
        if line.contains(&braced) || line.contains(&ps) {
            return true;
        }
        let mut cursor = 0usize;
        while let Some(pos) = line[cursor..].find(&dollar) {
            let abs_end = cursor + pos + dollar.len();
            let right_ok = abs_end >= bytes.len()
                || !(bytes[abs_end].is_ascii_alphanumeric() || bytes[abs_end] == b'_');
            if right_ok {
                return true;
            }
            cursor += pos + dollar.len();
        }
    }
    false
}

/// Checks if a workflow `env:` key name indicates a secret/credential.
fn is_sensitive_env_key(key: &str) -> bool {
    let upper = key.trim().to_ascii_uppercase();
    if upper.is_empty()
        || upper == "GITHUB_TOKEN_PERMISSIONS"
        || upper.ends_with("_URL_PATH")
        || upper.ends_with("_HEADER")
        || upper.ends_with("_NAME")
        || upper.ends_with("_FILE")
        || upper.ends_with("_PATH")
        || upper.ends_with("_ENABLED")
    {
        return false;
    }
    SENSITIVE_ENV_KEY_TOKENS
        .iter()
        .any(|tok| upper.contains(tok))
}

/// Checks whether an `env:` literal value looks like a hardcoded credential
/// (as opposed to a `${{ secrets.* }}` expression, placeholder, or boolean/int).
fn is_hardcoded_env_secret_value(raw_val: &str) -> bool {
    let stripped = strip_yaml_comment(raw_val).trim();
    if stripped.is_empty() || stripped.contains("${{") {
        return false;
    }
    let val = unquote_yaml_scalar(stripped).trim();
    if val.len() < 6 || val.len() > 512 {
        return false;
    }
    if val.starts_with('$') || val.starts_with('/') || val.starts_with("./") {
        return false;
    }
    if val.eq_ignore_ascii_case("true")
        || val.eq_ignore_ascii_case("false")
        || val.eq_ignore_ascii_case("null")
        || val.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    !crate::secrets_scanner::is_placeholder_value(val)
}

/// Parse a YAML mapping entry `key: value`, handling optional leading `- ` list item marker.
/// Returns `(effective_key_indent, is_list_item, key, value_rest)`.
fn parse_yaml_kv(line: &str) -> Option<(usize, bool, &str, &str)> {
    let raw_indent = leading_indent(line);
    let trimmed = &line[raw_indent..];
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (key_indent, is_list_item, body) = if let Some(rest) = trimmed.strip_prefix("- ") {
        let extra = rest.bytes().take_while(|b| *b == b' ').count();
        (raw_indent + 2 + extra, true, &rest[extra..])
    } else if trimmed == "-" {
        return None;
    } else {
        (raw_indent, false, trimmed)
    };

    // Find `:` followed by whitespace or end-of-line (avoid matching URLs or `::` inside scalars).
    let bytes = body.as_bytes();
    let mut colon_idx = None;
    for i in 0..bytes.len() {
        if bytes[i] == b':' && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace()) {
            colon_idx = Some(i);
            break;
        }
    }
    let idx = colon_idx?;
    let key = body[..idx].trim().trim_matches('"').trim_matches('\'');
    if key.is_empty() || key.contains(' ') {
        return None;
    }
    let val = body[idx + 1..].trim();
    Some((key_indent, is_list_item, key, val))
}

/// Pre-scan the workflow's top-level `on:` trigger block to identify
/// `pull_request_target` and other privileged triggers (`issue_comment`, `workflow_run`).
fn detect_workflow_triggers(lines: &[&str]) -> (bool, bool) {
    let mut has_pr_target = false;
    let mut has_untrusted_trigger = false;
    let mut in_on_block = false;
    let mut on_indent = 0usize;

    for &line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = leading_indent(line);
        if in_on_block {
            if indent <= on_indent {
                in_on_block = false;
            } else {
                let lower = strip_yaml_comment(trimmed).to_ascii_lowercase();
                let token = lower
                    .trim_start_matches('-')
                    .trim()
                    .trim_end_matches(':')
                    .trim();
                if token == "pull_request_target" {
                    has_pr_target = true;
                    has_untrusted_trigger = true;
                } else if matches!(token, "issue_comment" | "workflow_run") {
                    has_untrusted_trigger = true;
                }
                continue;
            }
        }
        if indent == 0 {
            if let Some((_, _, key, val)) = parse_yaml_kv(line) {
                if key == "on" {
                    let clean_val = strip_yaml_comment(val).trim().to_ascii_lowercase();
                    if clean_val.is_empty() {
                        in_on_block = true;
                        on_indent = indent;
                    } else {
                        if clean_val.contains("pull_request_target") {
                            has_pr_target = true;
                            has_untrusted_trigger = true;
                        }
                        if clean_val.contains("issue_comment") || clean_val.contains("workflow_run")
                        {
                            has_untrusted_trigger = true;
                        }
                    }
                }
            }
        }
    }

    (has_pr_target, has_untrusted_trigger)
}

/// Scan a single GitHub Actions workflow YAML buffer and return normalized [`Finding`]s.
///
/// Pure, deterministic, zero I/O — ideal for both workspace scanning and unit tests.
pub fn scan_content(root: &Path, rel_path: &str, content: &str) -> Vec<Finding> {
    if content.is_empty() {
        return Vec::new();
    }

    let lines: Vec<&str> = content.lines().collect();
    let (has_pr_target, has_untrusted_trigger) = detect_workflow_triggers(&lines);

    let mut hits: Vec<GhaHit> = Vec::new();
    let mut seen: HashSet<(&'static str, u64)> = HashSet::new();
    let mut push_hit = |hits: &mut Vec<GhaHit>, hit: GhaHit| {
        if hits.len() < MAX_GHA_FINDINGS && seen.insert((hit.rule, hit.line)) {
            hits.push(hit);
        }
    };

    // Block state machines driven strictly by YAML indentation.
    let mut in_run_block: Option<usize> = None; // parent key indent of `run:`
    let mut in_env_block: Option<usize> = None; // parent key indent of `env:`
    let mut in_perms_block: Option<usize> = None; // parent key indent of `permissions:`
    let mut in_checkout_step: Option<usize> = None; // list-item indent of `- uses: actions/checkout`
    let mut in_checkout_with: Option<usize> = None; // indent of `with:` under checkout step

    // Track env variable names populated from untrusted GitHub event expressions
    // (for `$GITHUB_ENV` / `$GITHUB_PATH` newline-injection detection).
    let mut untrusted_env_vars: HashSet<String> = HashSet::new();

    let script_inj_sev = if has_untrusted_trigger {
        Severity::Critical
    } else {
        Severity::High
    };

    for (idx, &raw_line) in lines.iter().enumerate() {
        if hits.len() >= MAX_GHA_FINDINGS {
            break;
        }
        let line_no = idx as u64 + 1;
        let trimmed = raw_line.trim();
        let indent = leading_indent(raw_line);

        // 1. Inside a multi-line `run:` block scalar (`|`, `|-`, `>`, `>-`).
        if let Some(run_indent) = in_run_block {
            if !trimmed.is_empty() && indent <= run_indent {
                in_run_block = None;
            } else {
                if !trimmed.is_empty() {
                    let has_untrusted_expr = extract_gha_expressions(raw_line)
                        .into_iter()
                        .any(is_untrusted_gha_expr);
                    let writes_env_file = writes_to_github_env_or_path(raw_line);
                    if writes_env_file
                        && (has_untrusted_expr
                            || references_any_shell_var(raw_line, &untrusted_env_vars))
                    {
                        push_hit(&mut hits, GhaHit {
                            rule: "otto-gha-env-injection",
                            title: "GitHub Actions $GITHUB_ENV / $GITHUB_PATH injection",
                            description: "Untrusted GitHub event data is written into $GITHUB_ENV or $GITHUB_PATH, enabling arbitrary environment variable injection or PATH hijacking in subsequent steps.",
                            fix: "Validate/sanitize values (strip newlines and reject unexpected characters) or use heredoc EOF delimiters with a random boundary before writing to $GITHUB_ENV.",
                            severity: Severity::High,
                            line: line_no,
                            cwe_ids: &["CWE-94"],
                        });
                    }
                    if has_untrusted_expr {
                        push_hit(&mut hits, GhaHit {
                            rule: "otto-gha-script-injection",
                            title: "GitHub Actions script injection via untrusted event expression",
                            description: "An attacker-controlled GitHub event expression (${{ github.event.* }} / ${{ github.head_ref }}) is interpolated directly into a shell run: block, allowing arbitrary command execution.",
                            fix: "Pass the untrusted expression through a step env: variable and reference it safely as a quoted shell variable (\"$VAR\") instead of direct ${{ ... }} interpolation.",
                            severity: script_inj_sev,
                            line: line_no,
                            cwe_ids: &["CWE-78", "CWE-94"],
                        });
                    }
                }
                continue;
            }
        }

        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        // Close indentation-scoped blocks when dedenting.
        if let Some(env_indent) = in_env_block {
            if indent <= env_indent {
                in_env_block = None;
            }
        }
        if let Some(perms_indent) = in_perms_block {
            if indent <= perms_indent {
                in_perms_block = None;
            }
        }
        if let Some(with_indent) = in_checkout_with {
            if indent <= with_indent {
                in_checkout_with = None;
            }
        }
        if let Some(step_indent) = in_checkout_step {
            let starts_new_list_item = trimmed.starts_with("- ") || trimmed == "-";
            if indent < step_indent || (indent == step_indent && starts_new_list_item) {
                in_checkout_step = None;
                in_checkout_with = None;
            }
        }

        let Some((key_indent, is_list_item, key, val)) = parse_yaml_kv(raw_line) else {
            continue;
        };

        // 2. Inside an `env:` block: detect hardcoded secrets & track untrusted env vars.
        if in_env_block.is_some() && !is_list_item {
            if extract_gha_expressions(val)
                .into_iter()
                .any(is_untrusted_gha_expr)
            {
                untrusted_env_vars.insert(key.to_owned());
            } else if is_sensitive_env_key(key) && is_hardcoded_env_secret_value(val) {
                push_hit(&mut hits, GhaHit {
                    rule: "otto-gha-hardcoded-secret",
                    title: "Hardcoded secret in GitHub Actions workflow env: block",
                    description: "A sensitive workflow env: variable is assigned a hardcoded literal value instead of referencing ${{ secrets.* }}. Secret values are redacted and never persisted.",
                    fix: "Store the credential in GitHub Actions Secrets and reference it via ${{ secrets.SECRET_NAME }} instead of committing it in the workflow YAML.",
                    severity: Severity::High,
                    line: line_no,
                    cwe_ids: &["CWE-798"],
                });
            }
            continue;
        }

        // 3. Inside a `permissions:` block: detect privileged write scopes under `pull_request_target`.
        if in_perms_block.is_some() && !is_list_item {
            let key_lower = key.to_ascii_lowercase();
            let val_lower = unquote_yaml_scalar(val).trim().to_ascii_lowercase();
            if has_pr_target
                && val_lower == "write"
                && PRIVILEGED_WRITE_SCOPES.contains(&key_lower.as_str())
            {
                push_hit(&mut hits, GhaHit {
                    rule: "otto-gha-excessive-permissions",
                    title: "Overly permissive write permission with pull_request_target",
                    description: "A workflow triggered by pull_request_target grants write permissions (such as contents: write), exposing repository write tokens to untrusted pull requests.",
                    fix: "Restrict permissions to read-only (contents: read) or switch to the unprivileged pull_request trigger.",
                    severity: Severity::High,
                    line: line_no,
                    cwe_ids: &["CWE-250", "CWE-732"],
                });
            }
            continue;
        }

        // 4. Inside `actions/checkout` -> `with:` block: check `ref:` for pwn-request.
        if in_checkout_with.is_some() && !is_list_item {
            if key == "ref" && has_pr_target && is_untrusted_checkout_ref(val) {
                push_hit(&mut hits, GhaHit {
                    rule: "otto-gha-pwn-request",
                    title: "Dangerous pull_request_target checkout of untrusted PR head",
                    description: "Workflow triggered by pull_request_target checks out untrusted pull request head code via actions/checkout with ref:, granting untrusted code access to repository secrets and write GITHUB_TOKEN.",
                    fix: "Avoid checking out PR head refs inside pull_request_target workflows, or use the unprivileged pull_request trigger instead.",
                    severity: Severity::Critical,
                    line: line_no,
                    cwe_ids: &["CWE-829", "CWE-94"],
                });
            }
            continue;
        }

        // 5. Top-level / job-level / step-level keys.
        match key {
            "permissions" => {
                let clean_val = unquote_yaml_scalar(val).trim().to_ascii_lowercase();
                if clean_val == "write-all" {
                    push_hit(&mut hits, GhaHit {
                        rule: "otto-gha-excessive-permissions",
                        title: "Overly permissive GitHub Actions permissions: write-all",
                        description: "The workflow grants write-all permissions to GITHUB_TOKEN, violating the principle of least privilege.",
                        fix: "Replace permissions: write-all with explicit minimal scopes (e.g. contents: read).",
                        severity: Severity::High,
                        line: line_no,
                        cwe_ids: &["CWE-250", "CWE-732"],
                    });
                } else if clean_val.is_empty() {
                    in_perms_block = Some(key_indent);
                }
            }
            "env" => {
                let clean_val = strip_yaml_comment(val).trim();
                if clean_val.is_empty() {
                    in_env_block = Some(key_indent);
                }
            }
            "uses" => {
                let target = unquote_yaml_scalar(val).trim();
                if target.starts_with("actions/checkout@") || target == "actions/checkout" {
                    // Remember the enclosing step's indentation so a subsequent `with:` belongs to it.
                    let step_ind = if is_list_item {
                        indent
                    } else {
                        key_indent.saturating_sub(2)
                    };
                    in_checkout_step = Some(step_ind);
                }
                if is_unpinned_uses(val) {
                    push_hit(&mut hits, GhaHit {
                        rule: "otto-gha-unpinned-action",
                        title: "Unpinned third-party GitHub Action (mutable tag or branch)",
                        description: "This workflow references an external GitHub Action by mutable tag or branch (e.g. @v3, @main) instead of an immutable 40-character commit SHA, creating a CI/CD supply-chain risk.",
                        fix: "Pin the action to a full 40-character commit SHA (e.g. uses: owner/repo@<40-char-sha> # v3).",
                        severity: Severity::Medium,
                        line: line_no,
                        cwe_ids: &["CWE-829"],
                    });
                }
            }
            "with" => {
                if in_checkout_step.is_some() && strip_yaml_comment(val).trim().is_empty() {
                    in_checkout_with = Some(key_indent);
                }
            }
            "run" => {
                let clean_val = strip_yaml_comment(val).trim();
                let is_block_scalar = matches!(clean_val, "|" | "|-" | "|+" | ">" | ">-" | ">+")
                    || clean_val.starts_with("| ")
                    || clean_val.starts_with("> ");
                if is_block_scalar {
                    in_run_block = Some(key_indent);
                } else if !clean_val.is_empty() {
                    let has_untrusted_expr = extract_gha_expressions(val)
                        .into_iter()
                        .any(is_untrusted_gha_expr);
                    let writes_env_file = writes_to_github_env_or_path(val);
                    if writes_env_file
                        && (has_untrusted_expr
                            || references_any_shell_var(val, &untrusted_env_vars))
                    {
                        push_hit(&mut hits, GhaHit {
                            rule: "otto-gha-env-injection",
                            title: "GitHub Actions $GITHUB_ENV / $GITHUB_PATH injection",
                            description: "Untrusted GitHub event data is written into $GITHUB_ENV or $GITHUB_PATH, enabling arbitrary environment variable injection or PATH hijacking in subsequent steps.",
                            fix: "Validate/sanitize values (strip newlines and reject unexpected characters) or use heredoc EOF delimiters with a random boundary before writing to $GITHUB_ENV.",
                            severity: Severity::High,
                            line: line_no,
                            cwe_ids: &["CWE-94"],
                        });
                    }
                    if has_untrusted_expr {
                        push_hit(&mut hits, GhaHit {
                            rule: "otto-gha-script-injection",
                            title: "GitHub Actions script injection via untrusted event expression",
                            description: "An attacker-controlled GitHub event expression (${{ github.event.* }} / ${{ github.head_ref }}) is interpolated directly into a shell run: command, allowing arbitrary command execution.",
                            fix: "Pass the untrusted expression through a step env: variable and reference it safely as a quoted shell variable (\"$VAR\") instead of direct ${{ ... }} interpolation.",
                            severity: script_inj_sev,
                            line: line_no,
                            cwe_ids: &["CWE-78", "CWE-94"],
                        });
                    }
                }
            }
            _ => {}
        }
    }

    if hits.is_empty() {
        return Vec::new();
    }

    let root_str = root.to_string_lossy().into_owned();
    hits.into_iter()
        .map(|hit| {
            let identity = format!(
                "{ENGINE_NAME}\0{root_str}\0{rel_path}\0{}\0{:?}",
                hit.rule,
                Some(hit.line)
            );
            Finding {
                sarif_source: None,
                fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
                engine: ENGINE_NAME.into(),
                check: Check::Misconfiguration,
                severity: hit.severity,
                root: root_str.clone(),
                path: rel_path.to_owned(),
                line: Some(hit.line),
                end_line: Some(hit.line),
                rule: hit.rule.into(),
                title: hit.title.into(),
                description: hit.description.into(),
                fix: hit.fix.into(),
                cve_ids: Vec::new(),
                cwe_ids: hit.cwe_ids.iter().map(|s| (*s).into()).collect(),
                package_name: None,
                installed_version: None,
                fixed_version: None,
                references: Vec::new(),
                original_severity: None,
                relevance: None,
                mitigation_reason: None,
                reachability: None,
                suppressions: Vec::new(),
            }
        })
        .collect()
}

fn is_action_manifest_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("action.yml") || name.eq_ignore_ascii_case("action.yaml")
        })
}

fn collect_workflow_files(
    root: &Path,
    settings: &ScanSettings,
    cancel: &CancellationToken,
) -> otto_core::Result<Vec<(String, PathBuf)>> {
    let workflows_dir = root.join(".github").join("workflows");
    let actions_dir = root.join(".github").join("actions");
    let root_action_yml = root.join("action.yml");
    let root_action_yaml = root.join("action.yaml");

    let has_root_action = std::fs::symlink_metadata(&root_action_yml).is_ok_and(|m| m.is_file())
        || std::fs::symlink_metadata(&root_action_yaml).is_ok_and(|m| m.is_file());
    if !workflows_dir.is_dir() && !actions_dir.is_dir() && !has_root_action {
        return Ok(Vec::new());
    }

    let effective_excludes = settings.effective_excludes_for_root(root);
    let exclude_set = crate::incremental::exclude_globs_for_patterns(&effective_excludes)?;
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut seen_rel: HashSet<String> = HashSet::new();
    let mut try_push = |files: &mut Vec<(String, PathBuf)>, abs: PathBuf| {
        if files.len() >= MAX_WORKFLOW_FILES_PER_ROOT {
            return;
        }
        let Some(rel) = relative_path(&abs.to_string_lossy(), root) else {
            return;
        };
        if exclude_set.is_match(Path::new(&rel)) {
            return;
        }
        if seen_rel.insert(rel.clone()) {
            files.push((rel, abs));
        }
    };

    // 1. `.github/workflows/*.{yml,yaml}` (top level only, per GitHub Actions spec).
    if workflows_dir.is_dir() {
        let mut builder = WalkBuilder::new(&workflows_dir);
        builder
            .hidden(false)
            .git_ignore(false)
            .git_global(false)
            .git_exclude(false)
            .follow_links(false)
            .max_depth(Some(1));
        for entry in builder.build().flatten() {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            if files.len() >= MAX_WORKFLOW_FILES_PER_ROOT {
                break;
            }
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let abs = entry.path().to_path_buf();
            let is_yaml = abs.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
                ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml")
            });
            if !is_yaml {
                continue;
            }
            try_push(&mut files, abs);
        }
    }

    // 2. Composite actions under `.github/actions/**/action.{yml,yaml}`.
    if actions_dir.is_dir() && files.len() < MAX_WORKFLOW_FILES_PER_ROOT {
        let mut builder = WalkBuilder::new(&actions_dir);
        builder
            .hidden(false)
            .git_ignore(false)
            .git_global(false)
            .git_exclude(false)
            .follow_links(false)
            .max_depth(Some(MAX_ACTION_DEPTH));
        for entry in builder.build().flatten() {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            if files.len() >= MAX_WORKFLOW_FILES_PER_ROOT {
                break;
            }
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let abs = entry.path().to_path_buf();
            if is_action_manifest_name(&abs) {
                try_push(&mut files, abs);
            }
        }
    }

    // 3. Repository-root composite action (`action.yml` / `action.yaml`).
    for candidate in [root_action_yml, root_action_yaml] {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        if std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.is_file()) {
            try_push(&mut files, candidate);
        }
    }

    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

/// Returns `true` when at least one `.github/workflows/*.{yml,yaml}`,
/// `.github/actions/**/action.{yml,yaml}`, or root `action.{yml,yaml}` file exists
/// under any of `roots` (async, non-blocking via `tokio::fs`).
pub async fn has_workflow_files(roots: &[PathBuf]) -> bool {
    for root in roots {
        // Root composite action (`action.yml` / `action.yaml`).
        for name in ["action.yml", "action.yaml"] {
            if tokio::fs::symlink_metadata(root.join(name))
                .await
                .is_ok_and(|m| m.is_file())
            {
                return true;
            }
        }

        // `.github/workflows/*.{yml,yaml}`
        let dir = root.join(".github").join("workflows");
        if let Ok(mut entries) = tokio::fs::read_dir(&dir).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                let is_yaml = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml")
                    });
                if is_yaml && entry.file_type().await.is_ok_and(|ft| ft.is_file()) {
                    return true;
                }
            }
        }

        // `.github/actions/**/action.{yml,yaml}` (bounded BFS)
        let actions_dir = root.join(".github").join("actions");
        if tokio::fs::metadata(&actions_dir)
            .await
            .is_ok_and(|m| m.is_dir())
        {
            let mut queue: std::collections::VecDeque<(PathBuf, usize)> =
                std::collections::VecDeque::new();
            queue.push_back((actions_dir, 0));
            let mut visited_dirs = 0usize;
            while let Some((cur, depth)) = queue.pop_front() {
                if visited_dirs >= 256 {
                    break;
                }
                visited_dirs += 1;
                let Ok(mut entries) = tokio::fs::read_dir(&cur).await else {
                    continue;
                };
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let Ok(ft) = entry.file_type().await else {
                        continue;
                    };
                    let path = entry.path();
                    if ft.is_file() && is_action_manifest_name(&path) {
                        return true;
                    } else if ft.is_dir() && depth + 1 < MAX_ACTION_DEPTH {
                        queue.push_back((path, depth + 1));
                    }
                }
            }
        }
    }
    false
}

pub(crate) fn collect_workflow_files_from_index(
    root_idx: &crate::incremental::RootFileIndex,
) -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    for f in &root_idx.files {
        if files.len() >= MAX_WORKFLOW_FILES_PER_ROOT {
            break;
        }
        let norm = crate::consensus::normalize_path(&f.rel_path);
        let is_wf = if let Some(rest) = norm.strip_prefix(".github/workflows/") {
            !rest.contains('/')
                && (rest.to_ascii_lowercase().ends_with(".yml")
                    || rest.to_ascii_lowercase().ends_with(".yaml"))
        } else if norm.starts_with(".github/actions/") {
            let depth = norm.matches('/').count();
            depth <= MAX_ACTION_DEPTH + 1 && is_action_manifest_name(&f.abs_path)
        } else {
            norm.eq_ignore_ascii_case("action.yml") || norm.eq_ignore_ascii_case("action.yaml")
        };
        if is_wf {
            files.push((norm, f.abs_path.clone()));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

/// Scan `.github/workflows/*.{yml,yaml}`, `.github/actions/**/action.{yml,yaml}`,
/// and root `action.{yml,yaml}` across all `roots`.
///
/// Returns `Ok(None)` when no workflow or action files exist across `roots` so callers
/// do not emit a spurious `otto-gha` `EngineRun` for repositories without
/// GitHub Actions workflows or composite actions.
pub fn scan_roots_blocking(
    roots: &[PathBuf],
    settings: &ScanSettings,
    cancel: &CancellationToken,
) -> otto_core::Result<Option<(EngineRun, Vec<Finding>)>> {
    scan_roots_with_index_blocking(roots, settings, None, cancel)
}

pub(crate) fn scan_roots_with_index_blocking(
    roots: &[PathBuf],
    settings: &ScanSettings,
    index: Option<&crate::incremental::WorkspaceFileIndex>,
    cancel: &CancellationToken,
) -> otto_core::Result<Option<(EngineRun, Vec<Finding>)>> {
    let started = Instant::now();
    let mut scanned_any = false;
    let mut findings = Vec::new();

    for root in roots {
        let first = findings.len();
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        if findings.len() >= MAX_GHA_FINDINGS {
            break;
        }
        let files = match index.and_then(|idx| idx.get(root)) {
            Some(root_idx) => collect_workflow_files_from_index(root_idx),
            None => collect_workflow_files(root, settings, cancel)?,
        };
        if files.is_empty() {
            continue;
        }
        scanned_any = true;
        for (rel, abs) in files {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            if findings.len() >= MAX_GHA_FINDINGS {
                break;
            }
            let Ok(meta) = std::fs::metadata(&abs) else {
                continue;
            };
            if meta.len() == 0 || meta.len() > MAX_WORKFLOW_BYTES {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&abs) else {
                continue;
            };
            let remaining = MAX_GHA_FINDINGS.saturating_sub(findings.len());
            findings.extend(
                scan_content(root, &rel, &content)
                    .into_iter()
                    .take(remaining),
            );
        }
        crate::audit_notes::mark_actions(root, &mut findings[first..]);
    }

    if !scanned_any {
        return Ok(None);
    }

    let now = crate::store::now();
    let run = EngineRun {
        name: ENGINE_NAME.into(),
        version: EngineVersion {
            version: ENGINE_VERSION.into(),
            updated_at: now.clone(),
            checked_at: now,
        },
        metrics: ScanMetrics {
            wall_ms: started.elapsed().as_millis() as u64,
            peak_cpu_percent: 0.0,
            peak_rss_bytes: 0,
        },
        mode: ScanMode::Full,
    };

    Ok(Some((run, findings)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(yml: &str) -> Vec<Finding> {
        scan_content(Path::new("/repo"), ".github/workflows/ci.yml", yml)
    }

    #[test]
    fn detects_script_injection_and_accepts_safe_env_indirection() {
        let vulnerable = r#"
name: PR Greeting
on:
  pull_request_target:
jobs:
  greet:
    runs-on: ubuntu-latest
    steps:
      - name: Print title
        run: |
          echo "PR: ${{ github.event.pull_request.title }}"
      - name: Inline body
        run: echo "${{ github.event.comment.body }}"
"#;
        let hits = scan(vulnerable);
        let inj: Vec<&Finding> = hits
            .iter()
            .filter(|f| f.rule == "otto-gha-script-injection")
            .collect();
        assert_eq!(
            inj.len(),
            2,
            "expected 2 script injection findings: {hits:?}"
        );
        assert_eq!(inj[0].severity, Severity::Critical);
        assert!(inj[0].cwe_ids.contains(&"CWE-78".into()));
        assert!(inj[0].cwe_ids.contains(&"CWE-94".into()));

        // Safe TN: untrusted expression passed via step env: and quoted shell var.
        let safe = r#"
name: Safe PR Greeting
on:
  pull_request:
permissions:
  contents: read
jobs:
  greet:
    runs-on: ubuntu-latest
    steps:
      - name: Print title safely
        env:
          PR_TITLE: ${{ github.event.pull_request.title }}
        run: |
          echo "PR: $PR_TITLE"
"#;
        let safe_hits = scan(safe);
        assert!(
            safe_hits.is_empty(),
            "safe env indirection must produce 0 findings, got: {safe_hits:?}"
        );
    }

    #[test]
    fn detects_pwn_request_and_excessive_permissions() {
        let vulnerable = r#"
name: Vulnerable PRT
on:
  pull_request_target:
    types: [opened, synchronize]
permissions:
  contents: write
jobs:
  build:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@b4ffde65f46336ab88eb53be808477a3936bae11
        with:
          ref: ${{ github.event.pull_request.head.sha }}
      - run: npm test
"#;
        let hits = scan(vulnerable);
        assert!(
            hits.iter()
                .any(|f| f.rule == "otto-gha-pwn-request" && f.severity == Severity::Critical),
            "expected pwn-request finding: {hits:?}"
        );
        assert!(
            hits.iter()
                .any(|f| f.rule == "otto-gha-excessive-permissions"
                    && f.severity == Severity::High),
            "expected excessive permissions finding: {hits:?}"
        );

        let write_all = r#"
name: Write All
on: push
permissions: write-all
jobs:
  ci:
    runs-on: ubuntu-latest
    steps:
      - run: echo ok
"#;
        assert!(scan(write_all)
            .iter()
            .any(|f| f.rule == "otto-gha-excessive-permissions"));

        // Safe TN: pull_request_target without checking out PR head ref, read-only permissions.
        let safe = r#"
name: Safe PRT
on:
  pull_request_target:
permissions:
  contents: read
jobs:
  label:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@b4ffde65f46336ab88eb53be808477a3936bae11
      - run: echo "labeling PR"
"#;
        assert!(scan(safe).is_empty());
    }

    #[test]
    fn detects_unpinned_actions_and_accepts_40_char_sha_and_local() {
        let yml = r#"
name: Supply Chain
on: push
jobs:
  ci:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@b4ffde65f46336ab88eb53be808477a3936bae11
      - uses: ./local-action
      - uses: third-party/deploy-action@v3
      - uses: another-org/tool@main
"#;
        let hits = scan(yml);
        let unpinned: Vec<&Finding> = hits
            .iter()
            .filter(|f| f.rule == "otto-gha-unpinned-action")
            .collect();
        assert_eq!(unpinned.len(), 2, "expected 2 unpinned actions: {hits:?}");
        assert!(unpinned.iter().all(|f| f.severity == Severity::Medium));
        assert!(unpinned.iter().all(|f| f.cwe_ids == vec!["CWE-829"]));
    }

    #[test]
    fn detects_github_env_injection_and_hardcoded_env_secrets_without_leaking_value() {
        let secret_val = "live_prod_deploy_secret_89a7bc12d4e5f6";
        let yml = format!(
            r#"
name: Deploy
on:
  pull_request:
env:
  DEPLOY_API_KEY: "{secret_val}"
  SAFE_SECRET: ${{{{ secrets.DEPLOY_API_KEY }}}}
jobs:
  deploy:
    runs-on: ubuntu-latest
    steps:
      - name: Env inject direct
        run: |
          echo "TITLE=${{{{ github.event.pull_request.title }}}}" >> "$GITHUB_ENV"
      - name: Env inject via untrusted var
        env:
          PR_BRANCH: ${{{{ github.head_ref }}}}
        run: |
          echo "BRANCH=$PR_BRANCH" >> "$GITHUB_PATH"
      - name: Safe static env write
        run: |
          echo "NODE_ENV=production" >> "$GITHUB_ENV"
"#
        );
        let hits = scan(&yml);
        let env_inj: Vec<&Finding> = hits
            .iter()
            .filter(|f| f.rule == "otto-gha-env-injection")
            .collect();
        assert_eq!(
            env_inj.len(),
            2,
            "expected 2 GITHUB_ENV/PATH injections: {hits:?}"
        );

        let secrets: Vec<&Finding> = hits
            .iter()
            .filter(|f| f.rule == "otto-gha-hardcoded-secret")
            .collect();
        assert_eq!(
            secrets.len(),
            1,
            "expected 1 hardcoded env secret: {hits:?}"
        );
        // Security invariant: raw secret MUST NEVER appear in any Finding field.
        for f in &hits {
            assert!(!f.title.contains(secret_val));
            assert!(!f.description.contains(secret_val));
            assert!(!f.fix.contains(secret_val));
            assert!(!f.rule.contains(secret_val));
            assert!(!f.fingerprint.contains(secret_val));
        }
    }

    #[test]
    fn scan_roots_returns_none_when_no_workflows_exist() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.rs"), "fn main() {}\n").unwrap();
        let settings = ScanSettings::default();
        let cancel = CancellationToken::new();
        let res = scan_roots_blocking(&[dir.path().to_path_buf()], &settings, &cancel).unwrap();
        assert!(
            res.is_none(),
            "must not emit EngineRun when no .github/workflows exist"
        );
    }

    #[tokio::test]
    async fn scans_nested_github_composite_actions_and_root_action_yaml() {
        let dir = tempfile::tempdir().unwrap();
        let nested_dir = dir.path().join(".github").join("actions").join("release");
        std::fs::create_dir_all(&nested_dir).unwrap();
        std::fs::write(
            nested_dir.join("action.yml"),
            r#"
name: Release Composite Action
runs:
  using: composite
  steps:
    - uses: third-party/upload-action@v2
    - shell: bash
      run: echo "${{ github.event.pull_request.title }}"
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("action.yaml"),
            r#"
name: Root Action
runs:
  using: composite
  steps:
    - uses: acme/setup-tool@main
"#,
        )
        .unwrap();

        let roots = vec![dir.path().to_path_buf()];
        assert!(
            has_workflow_files(&roots).await,
            "has_workflow_files must detect composite actions without .github/workflows"
        );

        let settings = ScanSettings::default();
        let cancel = CancellationToken::new();
        let (_run, findings) = scan_roots_blocking(&roots, &settings, &cancel)
            .unwrap()
            .expect("must scan composite actions");
        assert!(
            findings
                .iter()
                .any(|f| f.path == ".github/actions/release/action.yml"
                    && f.rule == "otto-gha-script-injection"),
            "expected script injection in nested composite action: {findings:?}"
        );
        assert!(
            findings
                .iter()
                .any(|f| f.path == ".github/actions/release/action.yml"
                    && f.rule == "otto-gha-unpinned-action"),
            "expected unpinned action in nested composite action: {findings:?}"
        );
        assert!(
            findings
                .iter()
                .any(|f| f.path == "action.yaml" && f.rule == "otto-gha-unpinned-action"),
            "expected unpinned action in root action.yaml: {findings:?}"
        );
    }

    #[test]
    fn enforces_max_findings_cap_on_pathological_workflow() {
        let mut yml = String::from(
            "name: Huge\non: push\njobs:\n  ci:\n    runs-on: ubuntu-latest\n    steps:\n",
        );
        for i in 0..(MAX_GHA_FINDINGS + 500) {
            yml.push_str(&format!("      - uses: org/action-{i}@v1\n"));
        }
        let hits = scan(&yml);
        assert_eq!(
            hits.len(),
            MAX_GHA_FINDINGS,
            "pathological workflow must be capped at MAX_GHA_FINDINGS"
        );
    }
}
